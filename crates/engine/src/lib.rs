//! Orchestration: single send, runner, load tests, mocks, capture proxy, AI agent, MCP server, git.
use packet_core::{store::Workspace, vars::Scopes, *};
use std::sync::Arc;
use tokio::sync::mpsc::UnboundedSender;
use tokio_util::sync::CancellationToken;
pub mod agent;
pub mod capture;
pub mod cron;
pub mod declare;
pub mod fetch;
pub mod git;
mod host;
pub mod mcp_http;
pub mod mcp_server;
pub mod mock;
pub mod monitor;
pub mod perf;
mod prepare;
mod redact;
mod report;
pub mod runner;
pub mod secretmgr;
pub mod scrub;
mod datasets;
mod send;
pub use send::{Browser, EnvWrite, write_environment};
mod server;
pub mod tools;
pub mod updates;
pub mod webhook;

pub type SharedVault = Arc<parking_lot::Mutex<Option<vault::Vault>>>;
#[derive(Clone)]
pub struct Engine { pub client: packet_net::http::Client, pub vault: SharedVault, /** pm.require packages */ pub packages: Arc<vars::Map>, /** configured data sources */ pub datasets: Arc<Vec<packet_data::Source>>, /** set only by interactive callers, see `with_browser` */ pub browser: Option<Browser>, state: Arc<send::State> }
#[derive(Clone, Debug, Default)]
pub struct SendResult { /** after variable/script changes */ pub request: Request, pub response: Option<Response>, pub error: Option<String>, pub tests: Vec<TestResult>, pub console: Vec<ConsoleEntry>, pub scopes: Scopes, pub visualizer: Option<String>, pub next_request: Option<Option<String>>, pub skipped: bool, /** refreshed OAuth2 token to persist */ pub token: Option<OAuth2Token>, /** a script called `pm.execution.stopRun()` */ pub stop_run: bool, /** where scripts failed */ pub script_errors: Vec<packet_script::ScriptError> }

impl Engine {
    pub fn new(settings: AppSettings, jar: packet_net::cookies::Jar, vault: SharedVault) -> Self { Self { client: packet_net::http::Client::new(settings, jar), vault, packages: Default::default(), datasets: Default::default(), browser: None, state: Default::default() } }
    /// Pre-request scripts (outermost first) → variables → OAuth2 refresh → auth → send → tests. Never fails; see `error`.
    pub async fn send(&self, located: Located, scopes: Scopes, info: packet_script::Info, ws: Arc<Workspace>, cancel: CancellationToken) -> SendResult {
        send::send(self.clone(), located, scopes, info, ws, cancel, 0).await
    }
    /// Variables substituted and auth applied, for codegen and protocol sessions.
    pub fn prepare(&self, located: &Located, scopes: &Scopes) -> anyhow::Result<Request> { prepare::prepare(self, located, scopes) }
    /// Opens a WebSocket/gRPC/MQTT/… session for a non-HTTP request.
    pub fn connect(&self, located: &Located, scopes: &Scopes) -> anyhow::Result<packet_proto::Session> {
        let missing = self.missing_prompts(located, scopes);
        anyhow::ensure!(missing.is_empty(), "no value was given for the prompt {}", missing.join(", "));
        let req = self.prepare(located, scopes)?;
        let settings = Arc::new(self.settings_for(located, scopes)?);
        let api_key = match &req.protocol { Protocol::Ai { provider, .. } => self.api_key(provider), _ => None };
        packet_proto::connect(req, located.settings.over(&settings.request), settings, api_key)
    }
    /// The user's AI provider key, stored in the vault as `ai:<provider>`.
    pub fn api_key(&self, provider: &str) -> Option<String> {
        let name = format!("ai:{provider}");
        self.vault.lock().as_ref()?.secrets.iter().find(|s| s.enabled && s.name == name).map(|s| s.value.clone())
    }
    /// Vault entries a request (or script) talking to `host` may read. AI keys are never exposed.
    pub(crate) fn vault_for(&self, host: &str) -> vars::Map {
        let mut m = self.vault.lock().as_ref().map(|v| v.for_host(host)).unwrap_or_default();
        m.retain(|k, _| !k.starts_with("ai:") && !k.starts_with("sm:"));
        m
    }
    /// Same engine with its own cookie jar (virtual users, cookie-less runs).
    pub(crate) fn with_fresh_jar(&self) -> Engine {
        let mut e = self.clone();
        e.client.jar = Default::default();
        e
    }
}
pub fn scopes_for(ws: &Workspace, collection: Option<&Collection>) -> Scopes {
    let mut environment = ws.active_env.as_ref().map(|id| vars::to_map(&effective_variables(&ws.environments, id))).unwrap_or_default();
    let mut process = ws.dotenv.clone();
    if let Some(c) = collection {
        // The collection's own environment wins over the workspace one.
        if let Some(id) = ws.collection_envs.get(&c.id) { environment.extend(vars::to_map(&effective_variables(&c.environments, id))); }
        if let Some(m) = ws.collection_dotenv.get(&c.id) { process.extend(m.clone()); }
    }
    Scopes { secret_names: send::secret_names(ws, collection), environment, process, globals: vars::to_map(&ws.globals), collection: collection.map(|c| vars::to_map(&c.variables)).unwrap_or_default(), ..Default::default() }
}
pub(crate) type Events<T> = UnboundedSender<T>;
