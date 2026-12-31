//! Orchestration: single send, runner, load tests, mocks, capture proxy, AI agent, MCP server, git.
use packet_core::{store::Workspace, vars::Scopes, *};
use std::sync::Arc;
use tokio::sync::mpsc::UnboundedSender;
use tokio_util::sync::CancellationToken;
pub mod agent;
pub mod capture;
pub mod cron;
pub mod git;
mod host;
pub mod mcp_http;
pub mod mcp_server;
pub mod mock;
pub mod monitor;
pub mod perf;
mod prepare;
mod report;
pub mod runner;
pub mod scrub;
mod datasets;
mod send;
mod server;
pub mod tools;
pub mod webhook;

pub type SharedVault = Arc<parking_lot::Mutex<Option<vault::Vault>>>;
#[derive(Clone)]
pub struct Engine { pub client: packet_net::http::Client, pub vault: SharedVault, /** pm.require packages */ pub packages: Arc<vars::Map>, /** configured data sources */ pub datasets: Arc<Vec<packet_data::Source>> }
#[derive(Clone, Debug, Default)]
pub struct SendResult { /** after variable/script changes */ pub request: Request, pub response: Option<Response>, pub error: Option<String>, pub tests: Vec<TestResult>, pub console: Vec<ConsoleEntry>, pub scopes: Scopes, pub visualizer: Option<String>, pub next_request: Option<Option<String>>, pub skipped: bool, /** refreshed OAuth2 token to persist */ pub token: Option<OAuth2Token> }

impl Engine {
    pub fn new(settings: AppSettings, jar: packet_net::cookies::Jar, vault: SharedVault) -> Self { Self { client: packet_net::http::Client::new(settings, jar), vault, packages: Default::default(), datasets: Default::default() } }
    /// Pre-request scripts (outermost first) → variables → OAuth2 refresh → auth → send → tests. Never fails; see `error`.
    pub async fn send(&self, located: Located, scopes: Scopes, info: packet_script::Info, ws: Arc<Workspace>, cancel: CancellationToken) -> SendResult {
        send::send(self.clone(), located, scopes, info, ws, cancel, 0).await
    }
    /// Variables substituted and auth applied, for codegen and protocol sessions.
    pub fn prepare(&self, located: &Located, scopes: &Scopes) -> anyhow::Result<Request> { prepare::prepare(self, located, scopes) }
    /// Opens a WebSocket/gRPC/MQTT/… session for a non-HTTP request.
    pub fn connect(&self, located: &Located, scopes: &Scopes) -> anyhow::Result<packet_proto::Session> {
        let req = self.prepare(located, scopes)?;
        let settings = self.client.settings.clone();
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
        m.retain(|k, _| !k.starts_with("ai:"));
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
    Scopes { environment: ws.active_env.as_ref().and_then(|id| ws.environments.iter().find(|e| &e.id == id)).map(|e| vars::to_map(&e.variables)).unwrap_or_default(), globals: vars::to_map(&ws.globals), collection: collection.map(|c| vars::to_map(&c.variables)).unwrap_or_default(), ..Default::default() }
}
pub(crate) type Events<T> = UnboundedSender<T>;
