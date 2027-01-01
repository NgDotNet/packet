//! Sending: resolve inheritance, run the engine off-thread, fold results back into the workspace.
use super::{AppState, Msg, RequestTab, TabKind};
use packet_core::{vars::{Map, Scopes}, *};
use packet_engine::{SendResult, write_environment};
use crate::views::{prompts::Pending, reqvars};
use std::{sync::Arc, time::Instant};
use tokio_util::sync::CancellationToken;

impl AppState {
    /// The draft with everything it inherits from its collection and folders.
    pub fn located(&self, collection: Option<&str>, draft: &Request) -> Located {
        if let Some(mut c) = collection.and_then(|id| self.collection(id)).cloned()
            && let Some(Item::Request(r)) = c.find_mut(&draft.id)
        {
            **r = draft.clone();
            if let Some(l) = c.locate(&draft.id) { return l; }
        }
        let auth = if draft.auth == Auth::Inherit { Auth::None } else { draft.auth.clone() };
        Located { request: draft.clone(), auth, settings: draft.settings.clone(), scripts: vec![draft.scripts.clone()], path: vec![], ..Default::default() }
    }

    pub fn scopes_of(&self, collection: Option<&str>, url: &str) -> Scopes {
        let mut scopes = packet_engine::scopes_for(&self.ws, collection.and_then(|id| self.collection(id)));
        if let Some(v) = self.engine.vault.lock().as_ref() {
            let resolved = scopes.resolve(url);
            let host = url::Url::parse(&resolved).ok().and_then(|u| u.host_str().map(str::to_owned));
            scopes.vault = v.for_host(&host.unwrap_or_default());
        }
        // Answers and fetched secrets of the action being resumed, never kept afterwards.
        scopes.prompts.extend(self.asks.active.clone());
        scopes.external.extend(self.asks.external.clone());
        scopes
    }

    pub fn send(&mut self, tab_id: u64, download: bool) {
        let Some(TabKind::Request(r)) = self.tabs.iter().find(|t| t.id == tab_id).map(|t| &t.kind) else { return };
        if r.cancel.is_some() || r.draft.protocol != Protocol::Http { return; }
        if r.draft.url.trim().is_empty() { self.toasts.info("Enter a request URL first"); return; }
        let located = self.located(r.collection.as_deref(), &r.draft);
        let scopes = self.scopes_of(r.collection.as_deref(), &r.draft.url);
        let streaming = r.draft.headers.iter().any(|h| h.enabled && h.key.eq_ignore_ascii_case("accept") && h.value.contains("text/event-stream"));
        // A normal send fetches secret-manager values itself; a stream is prepared here.
        if self.hold_for_references(Pending::Send { tab: tab_id, download }, &located, &scopes, streaming) { return; }
        let Some(TabKind::Request(r)) = self.tabs.iter().find(|t| t.id == tab_id).map(|t| &t.kind) else { return };
        let info = packet_script::Info { request_name: r.draft.name.clone(), request_id: r.draft.id.clone(), iteration: 0, iteration_count: 1, location: located.path.clone(), environment_name: self.active_env().map(|e| e.name.clone()).unwrap_or_default() };
        let cancel = CancellationToken::new();
        let (engine, ws, bg) = (self.engine.clone(), Arc::new(self.ws.clone()), self.bg.clone());
        let token = cancel.clone();
        if streaming {
            match engine.prepare(&located, &scopes) {
                Ok(req) => {
                    let settings = located.settings.clone();
                    let t = token.clone();
                    self.bg.handle.spawn(async move {
                        let mut rx = engine.client.send_streaming(req, Auth::None, settings, t);
                        while let Some(event) = rx.recv().await { bg.send(Msg::Stream { tab: tab_id, event }); }
                        bg.send(Msg::Stream { tab: tab_id, event: SessionEvent::Closed { reason: String::new() } });
                    });
                }
                Err(e) => return self.toasts.error(format!("{e:#}")),
            }
        } else {
            let before = scopes.clone();
            // Only a send someone is watching may open the browser to sign in. Not in demo and test mode.
            let engine = if self.persist { engine.with_browser(Arc::new(|url| { let _ = webbrowser::open(url); })) } else { engine };
            self.bg.handle.spawn(async move {
                let request = located.request.clone();
                // A separate task so that a panic below still ends the "sending" state.
                let captures = if located.captures.is_empty() { request.captures.clone() } else { located.captures.clone() };
                let run = tokio::spawn(async move { engine.send(located, scopes, info, ws, token).await });
                let result = run.await.unwrap_or_else(|e| SendResult { request, scopes: before.clone(), error: Some(format!("Internal error while sending: {e}")), ..Default::default() });
                let captured = reqvars::captured(&captures, &result);
                bg.send(Msg::Sent { tab: tab_id, before: Box::new(before), result: Box::new(result) });
                bg.apply(move |app| if let Some(r) = app.request_tab_mut(tab_id) && r.result.is_some() { r.view.captured = captured; });
            });
        }
        if let Some(r) = self.request_tab_mut(tab_id) {
            r.cancel = Some(cancel);
            r.started = Instant::now();
            r.download_after = download;
            r.events.clear();
            if streaming { r.result = None; }
        }
    }

    /// Generate-code with prompts asked and secret-manager values fetched first.
    pub fn code_snippet(&mut self) {
        use crate::views::dialogs::Dialog;
        if let Some((tab, TabKind::Request(r))) = self.tabs.get(self.active).map(|t| (t.id, &t.kind)) && r.draft.protocol == Protocol::Http {
            let located = self.located(r.collection.as_deref(), &r.draft);
            let scopes = self.scopes_of(r.collection.as_deref(), &r.draft.url);
            if self.hold_for_references(Pending::Code { tab }, &located, &scopes, true) { return; }
        }
        match Dialog::code_snippet(self) { Some(d) => self.dialog = Some(d), None => self.toasts.info("Open an HTTP request to generate code") }
    }

    pub fn cancel_send(&mut self, tab_id: u64) {
        if self.request_tab_mut(tab_id).is_some_and(RequestTab::cancel_now) { self.toasts.info("Request cancelled"); }
    }

    pub(super) fn on_stream(&mut self, tab_id: u64, event: SessionEvent) {
        let Some(r) = self.request_tab_mut(tab_id) else { return };
        if matches!(event, SessionEvent::Closed { .. }) { r.cancel = None; }
        r.events.push(event);
    }

    pub(super) fn on_sent(&mut self, tab_id: u64, before: Scopes, result: SendResult) {
        let Some(r) = self.request_tab_mut(tab_id) else { return };
        // Cancelled sends are discarded.
        if r.cancel.take().is_none() { return; }
        let collection = r.collection.clone();
        let download = std::mem::take(&mut r.download_after);
        r.view.reset();
        self.apply_variables(collection.as_deref(), &before, &result.scopes);
        for c in &result.console { self.log(c.clone()); }
        self.log_network(&result);
        if let Some(token) = &result.token { self.store_token(tab_id, token.clone()); }
        if result.response.is_some() { self.save_cookies(); }
        if self.settings.save_history && !result.skipped {
            let entry = HistoryEntry {
                id: new_id(), at_ms: chrono::Utc::now().timestamp_millis(), request: result.request.clone(),
                status: result.response.as_ref().map(|r| r.status), total_ms: result.response.as_ref().map_or(0.0, |r| r.timings.total_ms),
                response: result.response.clone().filter(|_| self.settings.save_history_responses),
            };
            if !self.files.read_only && !self.files.old_layout && let Err(e) = self.store.append_history(&entry) { self.toasts.error(format!("History not saved: {e}")); }
            self.history.insert(0, entry);
        }
        if download && let Some(resp) = &result.response { self.bg.save_as(&crate::views::response::suggested_name(resp), resp.body.clone()); }
        if let Some(r) = self.request_tab_mut(tab_id) { r.result = Some(Arc::new(result)); }
    }

    fn log_network(&mut self, result: &SendResult) {
        let req = &result.request;
        let mut entry = match (&result.response, &result.error) {
            (Some(resp), _) => {
                let url = if resp.sent.url.is_empty() { &req.url } else { &resp.sent.url };
                let mut e = ConsoleEntry::new(Level::Network, format!("{} {url}  {}  {:.0} ms", req.method, resp.status, resp.timings.total_ms));
                e.detail = Some(serde_json::json!({
                    "Request headers": header_map(&resp.sent.headers),
                    "Request body": resp.sent.body_preview,
                    "Response headers": header_map(&resp.headers),
                    "Redirects": resp.redirects.iter().map(|h| format!("{} {}", h.status, h.sent.url)).collect::<Vec<_>>(),
                    "Network": { "http": resp.net.http_version, "remote": resp.net.remote_addr, "tls": resp.net.tls_protocol, "cipher": resp.net.cipher },
                }));
                e
            }
            (None, Some(err)) => ConsoleEntry::new(Level::Error, format!("{} {}: {err}", req.method, req.url)),
            _ => return,
        };
        entry.at_ms = chrono::Utc::now().timestamp_millis();
        self.log(entry);
    }

    /// Applies only what scripts changed, so edits made during the send are kept.
    fn apply_variables(&mut self, collection: Option<&str>, before: &Scopes, after: &Scopes) {
        fn apply(vars: &mut Vec<Variable>, before: &Map, after: &Map) -> bool {
            let mut changed = false;
            for (k, v) in after {
                if before.get(k) == Some(v) { continue; }
                changed = true;
                match vars.iter_mut().find(|x| x.enabled && &x.key == k) { Some(x) => x.value = v.clone(), None => vars.push(Variable { key: k.clone(), value: v.clone(), ..Default::default() }) }
            }
            for k in before.keys().filter(|k| !after.contains_key(*k)) {
                changed = true;
                vars.retain(|x| !(x.enabled && &x.key == k));
            }
            changed
        }
        let written = write_environment(&mut self.ws, collection, &before.environment, &after.environment);
        if let Some(id) = &written.workspace {
            self.save_environment(id);
            self.refresh_env_tab(Some(id));
        }
        if apply(&mut self.ws.globals, &before.globals, &after.globals) {
            self.save_misc();
            self.refresh_env_tab(None);
        }
        let Some(id) = collection.map(str::to_owned) else { return };
        let changed = self.collection_mut(&id).is_some_and(|c| apply(&mut c.variables, &before.collection, &after.collection));
        if changed || written.collection.is_some() {
            self.save_collection(&id);
            self.refresh_collection_tab(&id);
        }
    }

    /// An open collection editor must not later save stale values over what a send wrote.
    fn refresh_collection_tab(&mut self, id: &str) {
        let Some((vars, envs)) = self.collection(id).map(|c| (c.variables.clone(), c.environments.clone())) else { return };
        for t in &mut self.tabs {
            if let TabKind::Container(c) = &mut t.kind && c.collection == id && c.folder.is_none() {
                if c.draft.variables == c.saved.variables { c.draft.variables = vars.clone(); c.saved.variables = vars.clone(); }
                if c.draft.environments == c.saved.environments { c.draft.environments = envs.clone(); c.saved.environments = envs.clone(); }
            }
        }
    }

    /// Updates an open, unmodified editor after the underlying variables changed.
    fn refresh_env_tab(&mut self, env: Option<&str>) {
        let vars = match env { Some(id) => self.ws.environments.iter().find(|e| e.id == id).map(|e| e.variables.clone()), None => Some(self.ws.globals.clone()) };
        let Some(vars) = vars else { return };
        for t in &mut self.tabs {
            if let TabKind::Env(e) = &mut t.kind && e.env.as_deref() == env && e.draft == e.saved {
                e.draft.variables = vars.clone();
                e.saved.variables = vars.clone();
            }
        }
    }

    pub fn fetch_token(&mut self, tab_id: u64, cfg: OAuth2, collection: Option<String>, refresh: bool, cancel: CancellationToken) {
        let cfg = self.scopes_of(collection.as_deref(), "").resolve_all(&cfg).unwrap_or(cfg);
        let engine = self.engine.clone();
        let client = engine.client.clone();
        let bg = self.bg.clone();
        let leaving = self.files.leaving.clone();
        let stop = cancel.clone();
        self.bg.handle.spawn(async move { leaving.cancelled().await; stop.cancel(); });
        self.bg.handle.spawn(async move {
            let result = if refresh {
                packet_net::oauth2::refresh(&client, &cfg).await
            } else {
                packet_net::oauth2::acquire(&client, &cfg, |u| { let _ = webbrowser::open(u); }, cancel).await
            };
            if let Ok(t) = &result { engine.set_shared_token_for(collection.as_deref(), &cfg, t.clone()); }
            bg.send(Msg::Token { tab: tab_id, token: result.map_err(|e| format!("{e:#}")) });
        });
    }

    pub(super) fn on_token(&mut self, tab_id: u64, token: Result<OAuth2Token, String>) {
        match token {
            Ok(t) => { self.store_token(tab_id, t); self.toasts.success("Access token received"); }
            Err(e) => { self.log(ConsoleEntry::new(Level::Error, format!("OAuth 2.0: {e}"))); self.toasts.error(format!("Token request failed: {e}")); }
        }
    }

    /// Writes a token into whichever editor or ancestor owns the OAuth2 auth.
    fn store_token(&mut self, tab_id: u64, token: OAuth2Token) {
        let Some(i) = self.tab_index(tab_id) else { return };
        match &mut self.tabs[i].kind {
            TabKind::Container(c) => if let Auth::OAuth2 { config } = &mut c.draft.auth { config.token = token; },
            TabKind::Request(r) => {
                if let Auth::OAuth2 { config } = &mut r.draft.auth { config.token = token; return; }
                let (Some(coll), id) = (r.collection.clone(), r.draft.id.clone()) else { return };
                if let Some(c) = self.collection_mut(&coll) && set_inherited_token(c, &id, &token) { self.save_collection(&coll); }
            }
            _ => {}
        }
    }
}

fn set_inherited_token(c: &mut Collection, request: &str, token: &OAuth2Token) -> bool {
    fn go(items: &mut [Item], request: &str, token: &OAuth2Token) -> Option<bool> {
        for i in items {
            match i {
                Item::Request(r) if r.id == request => return Some(false),
                Item::Folder(f) => if let Some(done) = go(&mut f.items, request, token) {
                    if done { return Some(true); }
                    if let Auth::OAuth2 { config } = &mut f.auth { config.token = token.clone(); return Some(true); }
                    return Some(f.auth != Auth::Inherit);
                },
                _ => {}
            }
        }
        None
    }
    match go(&mut c.items, request, token) {
        Some(false) => match &mut c.auth { Auth::OAuth2 { config } => { config.token = token.clone(); true } _ => false },
        Some(true) => true,
        None => false,
    }
}

/// Header list as a JSON object with credentials masked.
pub fn header_map(h: &[KeyValue]) -> serde_json::Value {
    h.iter().map(|x| (x.key.clone(), serde_json::Value::String(mask_header(&x.key, &x.value)))).collect::<serde_json::Map<_, _>>().into()
}
pub fn mask_header(key: &str, value: &str) -> String {
    let k = key.to_ascii_lowercase();
    if matches!(k.as_str(), "authorization" | "proxy-authorization" | "cookie" | "set-cookie" | "x-api-key" | "x-vault-token") { "••••••••".into() } else { value.into() }
}
