//! The send pipeline.
use super::*;
use crate::host::ScriptHost;
use packet_net::oauth2;
use packet_script::{Info, Input, Output, Phase};
use futures_util::future::BoxFuture;

/// Boxed so `pm.execution.runRequest` can re-enter it.
pub(crate) fn send(engine: Engine, located: Located, scopes: Scopes, info: Info, ws: Arc<Workspace>, cancel: CancellationToken, depth: u8) -> BoxFuture<'static, SendResult> {
    Box::pin(async move {
        let mut r = SendResult { request: located.request.clone(), scopes, ..Default::default() };
        r.scopes.vault.clear();
        let mut info = info;
        if info.environment_name.is_empty() {
            info.environment_name = ws.active_env.as_ref().and_then(|id| ws.environments.iter().find(|e| &e.id == id)).map(|e| e.name.clone()).unwrap_or_default();
        }
        let ctx = Ctx { engine, ws, info, cancel, depth };
        let mut failures = vec![];
        for s in located.scripts.iter().filter(|s| !s.pre_request.trim().is_empty()) {
            if let Some(e) = ctx.script(Phase::PreRequest, &s.pre_request, None, &mut r).await { failures.push(format!("pre-request script: {e}")); }
            if r.skipped || ctx.cancel.is_cancelled() { break; }
        }
        if !r.skipped {
            match ctx.exchange(&located, &mut r).await {
                Ok(()) => {
                    let response = r.response.clone();
                    for s in located.scripts.iter().filter(|s| !s.post_response.trim().is_empty()) {
                        if ctx.cancel.is_cancelled() { break; }
                        if let Some(e) = ctx.script(Phase::PostResponse, &s.post_response, response.clone(), &mut r).await { failures.push(format!("post-response script: {e}")); }
                    }
                }
                Err(e) => {
                    let msg = format!("{e:#}");
                    r.console.push(ConsoleEntry::new(Level::Error, msg.clone()));
                    failures.insert(0, msg);
                }
            }
        }
        if !failures.is_empty() { r.error = Some(failures.join("; ")); }
        r
    })
}

struct Ctx { engine: Engine, ws: Arc<Workspace>, info: Info, cancel: CancellationToken, depth: u8 }

impl Ctx {
    async fn script(&self, phase: Phase, code: &str, response: Option<Response>, r: &mut SendResult) -> Option<String> {
        let host = Arc::new(ScriptHost {
            engine: self.engine.clone(), ws: self.ws.clone(), scopes: r.scopes.clone(), info: self.info.clone(), cancel: self.cancel.clone(), depth: self.depth,
            request_host: prepare::host_of(&r.request.url, &r.scopes),
        });
        let input = Input {
            phase, code: code.to_owned(), scopes: r.scopes.clone(), request: r.request.clone(), response, info: self.info.clone(),
            packages: (*self.engine.packages).clone(), timeout_ms: self.engine.client.settings.script_timeout_ms,
        };
        let out: Output = tokio::select! {
            o = packet_script::run(input, host) => o,
            _ = self.cancel.cancelled() => return Some("cancelled".into()),
        };
        r.scopes = out.scopes;
        r.scopes.vault.clear();
        r.request = out.request;
        r.tests.extend(out.tests);
        r.console.extend(out.console);
        if out.next_request.is_some() { r.next_request = out.next_request; }
        if phase == Phase::PreRequest { r.skipped |= out.skip_request; }
        if out.visualizer.is_some() { r.visualizer = out.visualizer; }
        if let Some(e) = &out.error { r.console.push(ConsoleEntry::new(Level::Error, e.clone())); }
        out.error
    }

    async fn exchange(&self, located: &Located, r: &mut SendResult) -> anyhow::Result<()> {
        let engine = &self.engine;
        let settings = located.settings.over(&engine.client.settings.request);
        let mut secrets = r.scopes.clone();
        secrets.vault = engine.vault_for(&prepare::host_of(&r.request.url, &r.scopes));

        // Two passes: the kept copy never contains vault values, the sent one reuses its dynamic values.
        let mut public = r.scopes.clone();
        public.vault.clear();
        let scripted_auth = r.request.auth != located.request.auth && r.request.auth != Auth::Inherit;
        let kept: Request = public.resolve_all(&r.request)?;
        let auth_template = if scripted_auth { r.request.auth.clone() } else { located.auth.clone() };
        r.request = kept;
        let wire: Request = secrets.resolve_all(&r.request)?;
        let mut auth: Auth = secrets.resolve_all(&auth_template)?;
        if let Auth::OAuth2 { config } = &mut auth { self.ensure_token(config, r).await; }

        let response = engine.client.send(&wire, &auth, &settings, self.cancel.clone()).await;
        let mut response = response.map_err(|e| anyhow::anyhow!(redact(&format!("{e:#}"), &secrets.vault)))?;
        redact_sent(&mut response.sent, &secrets.vault);
        for hop in &mut response.redirects { redact_sent(&mut hop.sent, &secrets.vault); }
        let mut entry = ConsoleEntry::new(Level::Network, format!("{} {} {} ({:.0} ms)", response.sent.method, response.sent.url, response.status, response.timings.total_ms));
        entry.detail = Some(serde_json::json!({ "request_headers": response.sent.headers, "response_headers": response.headers, "net": response.net, "timings": response.timings }));
        r.console.push(entry);
        r.response = Some(response);
        Ok(())
    }

    /// Refreshes an expiring token; grants without a browser step can also fetch the first one.
    async fn ensure_token(&self, config: &mut OAuth2, r: &mut SendResult) {
        let fetched = if config.auto_refresh && oauth2::needs_refresh(&config.token) {
            Some(oauth2::refresh(&self.engine.client, config).await)
        } else if config.token.access_token.is_empty() && matches!(config.grant, Grant::ClientCredentials | Grant::Password) && !config.token_url.is_empty() {
            Some(oauth2::acquire(&self.engine.client, config, |_| {}, self.cancel.clone()).await)
        } else {
            None
        };
        match fetched {
            Some(Ok(mut token)) => {
                if token.refresh_token.is_empty() { token.refresh_token = config.token.refresh_token.clone(); }
                if token.name.is_empty() { token.name = config.token_name.clone(); }
                config.token = token.clone();
                r.token = Some(token);
            }
            Some(Err(e)) => r.console.push(ConsoleEntry::new(Level::Warn, format!("OAuth2 token refresh failed: {e:#}"))),
            None => {}
        }
    }
}

fn redact(s: &str, secrets: &vars::Map) -> String {
    secrets.values().filter(|v| v.len() >= 4).fold(s.to_owned(), |s, v| s.replace(v.as_str(), "***"))
}
fn redact_sent(sent: &mut SentRequest, secrets: &vars::Map) {
    if secrets.is_empty() { return; }
    sent.url = redact(&sent.url, secrets);
    sent.body_preview = redact(&sent.body_preview, secrets);
    for h in &mut sent.headers { h.value = redact(&h.value, secrets); }
}
