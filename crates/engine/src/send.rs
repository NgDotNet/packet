//! The send pipeline: inherited headers and variables → prompts and secrets → pre-request scripts → OAuth2 → send →
//! captures → post-response scripts → assertions.
//!
//! Values from `{{vault:…}}`, `{{process.env.…}}`, `{{secret:…}}` and `{{?…}}` only ever go on the wire: the kept
//! request, sent-request preview, console, errors, test messages and `SendResult.scopes` never contain them.
use super::*;
use crate::{declare, host::ScriptHost, redact::redact};
use anyhow::Context as _;
use packet_net::oauth2;
use packet_script::{Info, Input, Output, Phase};
use futures_util::future::BoxFuture;
use parking_lot::Mutex;
use std::collections::{BTreeSet, HashMap};

/// Opens a URL in the user's browser for an OAuth 2.0 sign-in.
pub type Browser = Arc<dyn Fn(&str) + Send + Sync>;

#[derive(Default)]
pub(crate) struct State {
    /// `credentials_id` tokens. Each has its own lock so concurrent sends refresh once.
    tokens: Mutex<HashMap<TokenKey, Arc<tokio::sync::Mutex<OAuth2Token>>>>,
    /// `.env`, secret-manager and prompt values used by sends, for the AI and MCP scrubbers.
    seen: Mutex<BTreeSet<String>>,
}
/// Bound to the collection (empty = none) so an imported one that names the same ids never gets the token and sends
/// it to its own URLs. Token URL and client keep an id reused inside a collection apart.
#[derive(Clone, PartialEq, Eq, Hash)]
struct TokenKey { collection: Id, credentials_id: String, token_url: String, client_id: String }
fn token_key(collection: &str, c: &OAuth2) -> TokenKey {
    TokenKey { collection: collection.into(), credentials_id: c.credentials_id.clone(), token_url: c.token_url.clone(), client_id: c.client_id.clone() }
}

/// Names of the secret variables visible to a collection's requests; folder and request ones are added per send.
pub(crate) fn secret_names(ws: &Workspace, collection: Option<&Collection>) -> BTreeSet<String> {
    let mut all = ws.globals.clone();
    if let Some(id) = &ws.active_env { all.extend(effective_variables(&ws.environments, id)); }
    if let Some(c) = collection {
        all.extend(c.variables.iter().cloned());
        if let Some(id) = ws.collection_envs.get(&c.id) { all.extend(effective_variables(&c.environments, id)); }
    }
    all.into_iter().filter(|v| v.secret && !v.key.is_empty()).map(|v| v.key).collect()
}

impl State {
    pub(crate) fn seen(&self) -> Vec<String> { self.seen.lock().iter().cloned().collect() }
    fn remember(&self, s: &Scopes) { self.seen.lock().extend([&s.process, &s.external, &s.prompts].into_iter().flat_map(|m| m.values()).filter(|v| !v.is_empty()).cloned()); }
}

impl Engine {
    /// Opts this engine into browser sign-in for `auto_fetch`. Only interactive callers should: runner, CLI, load
    /// tests and monitors leave it unset.
    pub fn with_browser(&self, open: Browser) -> Engine { Engine { browser: Some(open), ..self.clone() } }
    /// The newest cached token of a `credentials_id` config (pass it with variables resolved), for display.
    pub fn shared_token(&self, config: &OAuth2) -> Option<OAuth2Token> {
        let wanted = token_key("", config);
        let entries: Vec<_> = self.state.tokens.lock().iter().filter(|(k, _)| k.credentials_id == wanted.credentials_id && k.token_url == wanted.token_url && k.client_id == wanted.client_id).map(|x| x.1.clone()).collect();
        entries.iter().filter_map(|e| e.try_lock().ok().map(|t| t.clone())).filter(|t| !t.access_token.is_empty() || !t.id_token.is_empty()).max_by_key(|t| t.obtained_at)
    }
    /// Puts a token obtained outside a send into the cache of requests that belong to no collection.
    pub fn set_shared_token(&self, config: &OAuth2, token: OAuth2Token) { self.set_shared_token_for(None, config, token) }
    /// The same for the requests of `collection` (the "Get token" button). Other collections never see it.
    pub fn set_shared_token_for(&self, collection: Option<&str>, config: &OAuth2, token: OAuth2Token) {
        if !config.credentials_id.is_empty() { self.state.tokens.lock().insert(token_key(collection.unwrap_or_default(), config), Arc::new(tokio::sync::Mutex::new(token))); }
    }
    pub fn forget_shared_tokens(&self, credentials_id: &str) { self.state.tokens.lock().retain(|k, _| k.credentials_id != credentials_id); }

    /// Labels of `{{?Label}}` references this send would need and `scopes.prompts` does not answer yet.
    pub fn missing_prompts(&self, located: &Located, scopes: &Scopes) -> Vec<String> {
        let located = effective(located.clone());
        let mut scopes = scopes.clone();
        enter(&mut scopes, &located);
        unanswered(&pending(&scopes, &template(&located), "?"), &scopes)
    }

    /// `{{secret:…}}` values this request needs, to put into `scopes.external` before `prepare` or `connect`.
    pub async fn external_secrets(&self, located: &Located, scopes: &Scopes) -> anyhow::Result<vars::Map> {
        let located = effective(located.clone());
        let mut scopes = scopes.clone();
        enter(&mut scopes, &located);
        let host = prepare::host_of(&located.request.url, &scopes);
        self.fill_external(&template(&located), &mut scopes, &host).await?;
        Ok(scopes.external)
    }

    /// `host` is where the values are about to go; a manager's `allowed_hosts` is checked against it.
    pub(crate) async fn fill_external<T: serde::Serialize + serde::de::DeserializeOwned>(&self, template: &T, scopes: &mut Scopes, host: &str) -> anyhow::Result<()> {
        scopes.external.retain(|reference, _| secretmgr::allowed(self, reference, host));
        let refs: Vec<String> = pending(scopes, template, "secret:").into_iter().filter(|r| !scopes.external.contains_key(r)).collect();
        if !refs.is_empty() { scopes.external.extend(secretmgr::fetch_for(self, &refs, host).await?); }
        Ok(())
    }

    /// The app settings a request is sent with: its collection's certificates and proxy applied.
    pub(crate) fn settings_for(&self, located: &Located, scopes: &Scopes) -> anyhow::Result<AppSettings> {
        let (certs, proxy) = network(located, scopes)?;
        Ok(packet_net::http::collection_settings(&self.client.settings, &certs, proxy.as_ref()))
    }
}

/// The collection's certificates and proxy, with variables substituted.
fn network(located: &Located, scopes: &Scopes) -> anyhow::Result<(Vec<ClientCert>, Option<ProxySettings>)> {
    scopes.resolve_all(&(located.client_certs.clone(), located.proxy.clone()))
}

/// Inherited headers merged into the request, once.
pub(crate) fn effective(mut located: Located) -> Located {
    located.request.headers = located.merged_headers();
    located.headers.clear();
    located
}

/// The request-level and folder variables of this request replace whatever the caller carried over.
pub(crate) fn enter(scopes: &mut Scopes, located: &Located) {
    scopes.request = vars::to_map(&located.request.variables);
    scopes.folder = vars::to_map(&located.folder_vars);
    scopes.secret_names.extend(located.request.variables.iter().chain(&located.folder_vars).filter(|v| v.secret && !v.key.is_empty()).map(|v| v.key.clone()));
}

/// The parts of a request that are actually sent, for finding references.
pub(crate) fn probe(request: &Request) -> Request {
    let mut r = request.clone();
    (r.docs, r.scripts, r.auth) = Default::default();
    r.examples.clear();
    r.variables.clear();
    r.captures.clear();
    r.asserts.clear();
    r.headers.retain(|h| h.enabled);
    r.params.retain(|h| h.enabled);
    r.path_vars.retain(|h| h.enabled);
    match &mut r.body {
        Body::UrlEncoded { fields } => fields.retain(|f| f.enabled),
        Body::FormData { parts } => parts.retain(|p| p.enabled),
        _ => {}
    }
    r
}

/// Every part of a located request that may hold references.
fn template(l: &Located) -> (Request, Auth, Vec<ClientCert>, Option<ProxySettings>) { (probe(&l.request), l.auth.clone(), l.client_certs.clone(), l.proxy.clone()) }

/// Names still unresolved after substitution, so references nested inside variables count and unused ones do not.
fn pending<T: serde::Serialize + serde::de::DeserializeOwned>(scopes: &Scopes, template: &T, prefix: &str) -> Vec<String> {
    match scopes.resolve_all(template) { Ok(v) => vars::references(&v, prefix), Err(_) => vars::references(template, prefix) }
}
fn unanswered(labels: &[String], scopes: &Scopes) -> Vec<String> { labels.iter().filter(|l| !scopes.prompts.contains_key(*l)).cloned().collect() }

/// `.env` values the caller did not carry over, and OS variables when the setting allows.
fn fill_process(engine: &Engine, ws: &Workspace, collection: Option<&Collection>, located: &Located, scopes: &mut Scopes) {
    let own = collection.and_then(|c| ws.collection_dotenv.get(&c.id));
    for (k, v) in own.into_iter().flatten().chain(&ws.dotenv) { scopes.process.entry(k.clone()).or_insert_with(|| v.clone()); }
    if !engine.client.settings.use_os_env { return; }
    let template = (probe(&located.request), located.auth.clone());
    for name in pending(scopes, &template, "process.env.") {
        if let Ok(v) = std::env::var(&name) { scopes.process.insert(name, v); }
    }
}

/// Boxed so `pm.execution.runRequest` can re-enter it.
pub(crate) fn send(engine: Engine, located: Located, scopes: Scopes, info: Info, ws: Arc<Workspace>, cancel: CancellationToken, depth: u8) -> BoxFuture<'static, SendResult> {
    Box::pin(async move {
        let mut located = effective(located);
        // A draft outside any collection has nothing to inherit from.
        if located.captures.is_empty() { located.captures = located.request.captures.clone(); }
        let mut r = SendResult { request: located.request.clone(), scopes, ..Default::default() };
        enter(&mut r.scopes, &located);
        r.scopes.vault.clear();
        let owner = ws.collections.iter().find(|c| c.find(&located.request.id).is_some());
        r.scopes.secret_names.extend(secret_names(&ws, owner));
        fill_process(&engine, &ws, owner, &located, &mut r.scopes);
        let collection = owner.map(|c| c.id.clone()).unwrap_or_default();
        let mut info = info;
        if info.environment_name.is_empty() {
            info.environment_name = ws.active_env.as_ref().and_then(|id| ws.environments.iter().find(|e| &e.id == id)).map(|e| e.name.clone()).unwrap_or_default();
        }
        let mut hidden = vec![];
        let mut failures = vec![];
        let mut ctx = Ctx { client: engine.client.clone(), engine, ws, info, cancel, depth, collection };
        match ctx.gather(&located, &mut r).await {
            Ok(()) => ctx.run(&located, &mut r, &mut failures, &mut hidden).await,
            Err(e) => {
                let msg = format!("{e:#}");
                r.console.push(ConsoleEntry::new(Level::Error, msg.clone()));
                failures.push(msg);
            }
        }
        if !failures.is_empty() { r.error = Some(failures.join("; ")); }
        scrub_result(&located, &mut r, hidden);
        r
    })
}

const EVALUATION_LIMIT: std::time::Duration = std::time::Duration::from_secs(15);

struct Ctx { engine: Engine, /** with the collection's certificates and proxy */ client: packet_net::http::Client, ws: Arc<Workspace>, info: Info, cancel: CancellationToken, depth: u8, /** owning collection id, empty for none */ collection: Id }

impl Ctx {
    /// Everything that must be known before anything runs or is sent.
    async fn gather(&mut self, located: &Located, r: &mut SendResult) -> anyhow::Result<()> {
        let template = template(located);
        let missing = unanswered(&pending(&r.scopes, &template, "?"), &r.scopes);
        anyhow::ensure!(missing.is_empty(), "no value was given for the prompt{} {}", if missing.len() == 1 { "" } else { "s" }, missing.join(", "));
        let host = prepare::host_of(&located.request.url, &r.scopes);
        tokio::select! {
            x = self.engine.fill_external(&template, &mut r.scopes, &host) => x?,
            _ = self.cancel.cancelled() => anyhow::bail!("request cancelled"),
        }
        self.engine.state.remember(&r.scopes);
        let mut secrets = r.scopes.clone();
        secrets.vault = self.engine.vault_for(&prepare::host_of(&located.request.url, &r.scopes));
        let (certs, proxy) = network(located, &secrets)?;
        self.client = self.engine.client.for_collection(&certs, proxy.as_ref());
        Ok(())
    }

    async fn run(&self, located: &Located, r: &mut SendResult, failures: &mut Vec<String>, hidden: &mut Vec<String>) {
        hidden.extend(secret_values(&r.scopes));
        for (i, s) in located.scripts.iter().enumerate().filter(|(_, s)| !s.pre_request.trim().is_empty()) {
            if let Some(e) = self.script(Phase::PreRequest, i, &s.pre_request, None, r, hidden).await { failures.push(format!("pre-request script: {e}")); }
            if r.skipped || self.cancel.is_cancelled() { break; }
        }
        if r.skipped { return; }
        if let Err(e) = self.exchange(located, r, hidden).await {
            let msg = format!("{e:#}");
            r.console.push(ConsoleEntry::new(Level::Error, msg.clone()));
            failures.insert(0, msg);
            return;
        }
        let Some(response) = r.response.clone() else { return };
        if located.captures.iter().any(|c| c.enabled) {
            let (captures, response, mut scopes) = (located.captures.clone(), response.clone(), r.scopes.clone());
            match self.evaluate(move || { let warnings = declare::capture(&captures, &response, &mut scopes); (scopes, warnings) }).await {
                Ok((scopes, warnings)) => { r.scopes = scopes; r.console.extend(warnings); }
                Err(e) => r.console.push(ConsoleEntry::new(Level::Warn, format!("captures: {e}"))),
            }
        }
        for (i, s) in located.scripts.iter().enumerate().filter(|(_, s)| !s.post_response.trim().is_empty()) {
            if self.cancel.is_cancelled() { break; }
            if let Some(e) = self.script(Phase::PostResponse, i, &s.post_response, Some(response.clone()), r, hidden).await { failures.push(format!("post-response script: {e}")); }
        }
        if located.request.asserts.iter().any(|a| a.enabled) {
            let mut known = crate::scrub::secret_variables(&self.ws);
            known.extend(hidden.iter().cloned());
            known.extend(secret_values(&r.scopes));
            let (asserts, scopes) = (located.request.asserts.clone(), r.scopes.clone());
            match self.evaluate(move || declare::assert_all(&asserts, &response, &scopes, &|s| redact(s, &known))).await {
                Ok(tests) => r.tests.extend(tests),
                Err(e) => r.tests.push(TestResult { name: "assertions".into(), passed: false, skipped: false, error: Some(e.to_string()) }),
            }
        }
    }

    /// Response data is untrusted: evaluating it must neither block the runtime nor outlast a cancelled send.
    async fn evaluate<T: Send + 'static>(&self, work: impl FnOnce() -> T + Send + 'static) -> anyhow::Result<T> {
        tokio::select! {
            x = tokio::task::spawn_blocking(work) => x.context("evaluating the response failed"),
            _ = tokio::time::sleep(EVALUATION_LIMIT) => anyhow::bail!("evaluating the response took too long"),
            _ = self.cancel.cancelled() => anyhow::bail!("request cancelled"),
        }
    }

    async fn script(&self, phase: Phase, index: usize, code: &str, response: Option<Response>, r: &mut SendResult, hidden: &mut Vec<String>) -> Option<String> {
        let log: Arc<Mutex<Vec<ConsoleEntry>>> = Default::default();
        let host = Arc::new(ScriptHost {
            engine: self.engine.clone(), client: self.client.clone(), ws: self.ws.clone(), scopes: r.scopes.clone(), info: self.info.clone(), cancel: self.cancel.clone(), depth: self.depth,
            request_host: prepare::host_of(&r.request.url, &r.scopes), log: log.clone(), hidden: Default::default(),
        });
        let input = Input {
            phase, code: code.to_owned(), scopes: r.scopes.clone(), request: r.request.clone(), response, info: self.info.clone(),
            packages: (*self.engine.packages).clone(), timeout_ms: self.engine.client.settings.script_timeout_ms,
        };
        let out: Output = tokio::select! {
            o = packet_script::run(input, host.clone()) => o,
            _ = self.cancel.cancelled() => return Some("cancelled".into()),
        };
        hidden.extend(host.hidden.lock().drain(..));
        r.scopes = out.scopes;
        r.scopes.vault.clear();
        r.request = out.request;
        r.tests.extend(out.tests);
        // Requests the script made are logged where they happened.
        let mut console = out.console;
        console.extend(std::mem::take(&mut *log.lock()));
        console.sort_by_key(|c| c.at_ms);
        r.console.extend(console);
        r.script_errors.extend(out.errors.into_iter().map(|e| packet_script::ScriptError { phase, script: index, ..e }));
        if out.next_request.is_some() { r.next_request = out.next_request; }
        if phase == Phase::PreRequest { r.skipped |= out.skip_request; }
        r.stop_run |= out.stop_run;
        if out.visualizer.is_some() { r.visualizer = out.visualizer; }
        if let Some(e) = &out.error { r.console.push(ConsoleEntry::new(Level::Error, e.clone())); }
        out.error
    }

    async fn exchange(&self, located: &Located, r: &mut SendResult, hidden: &mut Vec<String>) -> anyhow::Result<()> {
        let settings = located.settings.over(&self.engine.client.settings.request);
        let mut secrets = r.scopes.clone();
        secrets.vault = self.engine.vault_for(&prepare::host_of(&r.request.url, &r.scopes));

        // Two passes: the kept copy never contains secret values, the sent one reuses its dynamic values.
        let mut public = r.scopes.clone();
        public.vault.clear();
        public.process.clear();
        public.external.clear();
        public.prompts.clear();
        for m in [&mut public.local, &mut public.data, &mut public.request, &mut public.folder, &mut public.environment, &mut public.collection, &mut public.globals] {
            m.retain(|k, _| !r.scopes.secret_names.contains(k));
        }
        let scripted_auth = r.request.auth != located.request.auth && r.request.auth != Auth::Inherit;
        let kept: Request = public.resolve_all(&r.request)?;
        let auth_template = if scripted_auth { r.request.auth.clone() } else { located.auth.clone() };
        r.request = kept;
        // Scripts may have introduced references of their own.
        let template = (probe(&r.request), auth_template.clone());
        let host = prepare::host_of(&r.request.url, &secrets);
        self.engine.fill_external(&template, &mut secrets, &host).await?;
        let missing = unanswered(&pending(&secrets, &template, "?"), &secrets);
        anyhow::ensure!(missing.is_empty(), "no value was given for the prompt {}", missing.join(", "));
        self.engine.state.remember(&secrets);
        hidden.extend(secret_values(&secrets));
        let wire: Request = secrets.resolve_all(&r.request)?;
        let mut auth: Auth = secrets.resolve_all(&auth_template)?;
        if let Auth::OAuth2 { config } = &mut auth { self.ensure_token(config, r).await; }

        let mut response = self.engine.guarded(&self.client, &secrets).send(&wire, &auth, &settings, self.cancel.clone()).await.map_err(|e| anyhow::anyhow!(redact(&format!("{e:#}"), hidden)))?;
        redact_sent(&mut response.sent, hidden);
        for hop in &mut response.redirects {
            redact_sent(&mut hop.sent, hidden);
            for h in &mut hop.headers { h.value = redact(&h.value, hidden); }
        }
        let mut entry = ConsoleEntry::new(Level::Network, format!("{} {} {} ({:.0} ms)", response.sent.method, response.sent.url, response.status, response.timings.total_ms));
        entry.detail = Some(serde_json::json!({ "request_headers": response.sent.headers, "response_headers": response.headers, "net": response.net, "timings": response.timings }));
        r.console.push(entry);
        r.response = Some(response);
        Ok(())
    }

    /// Uses the shared token of `credentials_id`, and refreshes or fetches one when needed.
    async fn ensure_token(&self, config: &mut OAuth2, r: &mut SendResult) {
        let work = async {
            if config.credentials_id.is_empty() { return self.obtain_token(config).await; }
            let entry = self.engine.state.tokens.lock().entry(token_key(&self.collection, config)).or_default().clone();
            let mut cached = entry.lock().await;
            if (!cached.access_token.is_empty() || !cached.id_token.is_empty()) && cached.obtained_at >= config.token.obtained_at { config.token = cached.clone(); }
            let fetched = self.obtain_token(config).await;
            if !config.token.access_token.is_empty() || !config.token.id_token.is_empty() { *cached = config.token.clone(); }
            fetched
        };
        let fetched = tokio::select! {
            f = work => f,
            _ = self.cancel.cancelled() => return,
        };
        match fetched {
            Ok(Some(token)) => r.token = Some(token),
            Ok(None) => {}
            Err(e) => r.console.push(ConsoleEntry::new(Level::Warn, format!("OAuth2: {e:#}"))),
        }
    }

    /// `Some` when a new token was stored in `config`.
    async fn obtain_token(&self, config: &mut OAuth2) -> anyhow::Result<Option<OAuth2Token>> {
        let t = &config.token;
        let have = if config.use_id_token { !t.id_token.is_empty() } else { !t.access_token.is_empty() };
        let expired = t.expires_in.is_some_and(|e| t.obtained_at.saturating_add(e) - 60 <= chrono::Utc::now().timestamp());
        if have && !expired { return Ok(None); }
        let mut token = if have && !t.refresh_token.is_empty() {
            if !config.auto_refresh { return Ok(None); }
            oauth2::refresh(&self.client, config).await.context("token refresh failed")?
        } else {
            if !config.auto_fetch { return Ok(None); }
            let interactive = matches!(config.grant, Grant::AuthorizationCode | Grant::AuthorizationCodePkce | Grant::Implicit);
            let url = if config.grant == Grant::Implicit { &config.auth_url } else { &config.token_url };
            if url.is_empty() { return Ok(None); }
            let open = match &self.engine.browser {
                _ if !interactive => None,
                Some(open) => Some(open.clone()),
                None => anyhow::bail!("no valid access token; get one in the Auth tab (a browser sign-in is not started from here)"),
            };
            oauth2::acquire(&self.client, config, |u| if let Some(open) = &open { open(u) }, self.cancel.clone()).await.context("could not get a token")?
        };
        if token.refresh_token.is_empty() { token.refresh_token = config.token.refresh_token.clone(); }
        if token.name.is_empty() { token.name = config.token_name.clone(); }
        config.token = token.clone();
        Ok(Some(token))
    }
}

pub(crate) fn secret_values(s: &Scopes) -> Vec<String> {
    let mut out: Vec<String> = [&s.vault, &s.process, &s.external, &s.prompts].into_iter().flat_map(|m| m.values().cloned()).collect();
    for m in [&s.local, &s.data, &s.request, &s.folder, &s.environment, &s.collection, &s.globals] {
        for (_, v) in m.iter().filter(|(k, _)| s.secret_names.contains(*k)) {
            if v.contains("{{") { out.push(s.resolve(v)); }
            out.push(v.clone());
        }
    }
    out.retain(|v| !v.contains("{{"));
    out
}

impl Engine {
    /// The client for one request: a redirect to a host a used vault entry or secret manager does not allow goes
    /// without that value.
    pub(crate) fn guarded(&self, client: &packet_net::http::Client, scopes: &Scopes) -> packet_net::http::Client {
        let mut limited: Vec<(String, vault::Secret)> = vec![];
        if let Some(v) = self.vault.lock().as_ref() {
            limited.extend(v.secrets.iter().filter(|s| scopes.vault.get(&s.name) == Some(&s.value) && s.domains.iter().any(|d| !d.trim().is_empty())).map(|s| (s.value.clone(), s.clone())));
        }
        limited.extend(scopes.external.iter().filter_map(|(reference, value)| Some((value.clone(), secretmgr::host_rule(self, reference)?))));
        limited.retain(|(value, _)| !value.is_empty());
        if limited.is_empty() { return client.clone(); }
        client.clone().with_redirect_guard(Arc::new(move |next| {
            let host = next.host_str().unwrap_or_default();
            limited.iter().filter(|(_, rule)| !rule.allows(host)).map(|(value, _)| value.clone()).collect()
        }))
    }
}

pub(crate) fn redact_sent(sent: &mut SentRequest, secrets: &[String]) {
    if secrets.is_empty() { return; }
    sent.url = redact(&sent.url, secrets);
    sent.body_preview = redact(&sent.body_preview, secrets);
    for h in &mut sent.headers { h.value = redact(&h.value, secrets); }
}
fn redact_json(v: &mut serde_json::Value, secrets: &[String], keep: &BTreeSet<String>) {
    match v {
        serde_json::Value::String(s) => if !keep.contains(s.as_str()) { *s = redact(s, secrets) },
        serde_json::Value::Array(a) => a.iter_mut().for_each(|x| redact_json(x, secrets, keep)),
        serde_json::Value::Object(o) => o.values_mut().for_each(|x| redact_json(x, secrets, keep)),
        _ => {}
    }
}
fn strings(v: &serde_json::Value, out: &mut BTreeSet<String>) {
    match v {
        serde_json::Value::String(s) => { out.insert(s.clone()); }
        serde_json::Value::Array(a) => a.iter().for_each(|x| strings(x, out)),
        serde_json::Value::Object(o) => o.values().for_each(|x| strings(x, out)),
        _ => {}
    }
}

/// Removes secret values from everything that leaves the pipeline.
fn scrub_result(located: &Located, r: &mut SendResult, mut hidden: Vec<String>) {
    hidden.extend(secret_values(&r.scopes));
    r.scopes.vault.clear();
    r.scopes.process.clear();
    r.scopes.external.clear();
    r.scopes.prompts.clear();
    r.scopes.request.clear();
    r.scopes.folder.clear();
    hidden.retain(|v| v.len() >= 4);
    hidden.sort();
    hidden.dedup();
    if hidden.is_empty() { return; }
    let clean = |s: &mut String| *s = redact(s, &hidden);
    let none = BTreeSet::new();
    for c in &mut r.console {
        clean(&mut c.text);
        if let Some(d) = &mut c.detail { redact_json(d, &hidden, &none); }
    }
    for t in &mut r.tests { clean(&mut t.name); if let Some(e) = &mut t.error { clean(e); } }
    for e in &mut r.script_errors { clean(&mut e.message); if let Some(t) = &mut e.test { clean(t); } }
    if let Some(e) = &mut r.error { clean(e); }
    if let Some(v) = &mut r.visualizer { clean(v); }
    // Only what a script put into the request: text the user typed stays as typed.
    let (Ok(original), Ok(mut kept)) = (serde_json::to_value(&located.request), serde_json::to_value(&r.request)) else { return };
    let mut typed = BTreeSet::new();
    strings(&original, &mut typed);
    redact_json(&mut kept, &hidden, &typed);
    if let Ok(request) = serde_json::from_value(kept) { r.request = request; }
}

/// Environments `write_environment` changed, by id, so the caller can save them.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct EnvWrite { /** in `Workspace.environments` */ pub workspace: Option<Id>, /** in the collection's `environments` */ pub collection: Option<Id> }

/// Writes what a send or run changed in `scopes.environment` (`before` → `after`) back to the environment that owns
/// each key: the collection's active environment if it has the key (own or inherited) or is the only active one,
/// else the active workspace environment. Inherited values are only copied into a child when they changed; unsetting
/// removes the child's own row and leaves the parent alone.
pub fn write_environment(ws: &mut Workspace, collection_id: Option<&str>, before: &vars::Map, after: &vars::Map) -> EnvWrite {
    let mut out = EnvWrite::default();
    let changed: Vec<&String> = after.iter().filter(|(k, v)| before.get(*k) != Some(*v)).map(|x| x.0).chain(before.keys().filter(|k| !after.contains_key(*k))).collect();
    if changed.is_empty() { return out; }
    let shared = ws.active_env.clone().filter(|id| ws.environments.iter().any(|e| &e.id == id));
    let own = collection_id.and_then(|c| {
        let env = ws.collection_envs.get(c)?.clone();
        let i = ws.collections.iter().position(|x| x.id == c && x.environments.iter().any(|e| e.id == env))?;
        Some((i, env))
    });
    for key in changed {
        let to_collection = own.as_ref().is_some_and(|(i, env)| shared.is_none() || effective_variables(&ws.collections[*i].environments, env).iter().any(|v| v.enabled && &v.key == key));
        let (list, id, mark) = match (&own, &shared) {
            (Some((i, env)), _) if to_collection => (&mut ws.collections[*i].environments, env, &mut out.collection),
            (_, Some(env)) => (&mut ws.environments, env, &mut out.workspace),
            _ => continue,
        };
        // Carries over `secret` and the description when a parent's variable is overridden.
        let inherited = effective_variables(list, id).into_iter().find(|v| v.enabled && &v.key == key);
        let Some(env) = list.iter_mut().find(|e| &e.id == id) else { continue };
        let row = env.variables.iter().position(|v| v.enabled && &v.key == key);
        match (after.get(key), row) {
            (Some(v), Some(i)) => env.variables[i].value = v.clone(),
            (Some(v), None) => env.variables.push(Variable { key: key.clone(), value: v.clone(), initial: String::new(), ..inherited.unwrap_or_default() }),
            (None, Some(_)) => env.variables.retain(|v| !(v.enabled && &v.key == key)),
            (None, None) => continue,
        }
        *mark = Some(id.clone());
    }
    out
}
