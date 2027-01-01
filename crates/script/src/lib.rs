//! QuickJS sandbox exposing the `pm.*` API.
use packet_core::{vars::Scopes, *};
use futures_util::{future::BoxFuture, stream::{FuturesUnordered, StreamExt}, FutureExt};
use std::sync::{Arc, atomic::{AtomicBool, Ordering}};

mod api;
mod native;
mod sandbox;
mod visualizer;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Phase { #[default] PreRequest, PostResponse }
pub use api::{ApiItem, api};

/// Where a script failed, for the editor. Lines and columns are 1-based positions in the script as written.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ScriptError {
    /// The other position fields are 1-based; `phase` and `script` are filled in by the caller.
    pub phase: Phase,
    pub line: u32, pub column: u32, pub message: String,
    /// `pm.test` name when the failure happened inside a test.
    pub test: Option<String>,
    /// Which script of the chain (index into `Located::scripts`); filled in by the caller.
    pub script: usize,
}
#[derive(Clone, Debug, Default)]
pub struct Info { pub request_name: String, pub request_id: String, pub iteration: u32, pub iteration_count: u32, /** ancestors, outermost first */ pub location: Vec<String>, /** empty = no environment selected */ pub environment_name: String }
pub struct Input { pub phase: Phase, pub code: String, pub scopes: Scopes, pub request: Request, pub response: Option<Response>, pub info: Info, /** pm.require packages: name -> source */ pub packages: vars::Map, pub timeout_ms: u64 }
#[derive(Clone, Debug, Default)]
pub struct Output {
    pub scopes: Scopes, /** possibly mutated by the script */ pub request: Request, pub tests: Vec<TestResult>, pub console: Vec<ConsoleEntry>,
    /// `Some(None)` stops a run; `Some(Some(name_or_id))` jumps.
    pub next_request: Option<Option<String>>, pub skip_request: bool, /** rendered HTML */ pub visualizer: Option<String>, pub error: Option<String>,
    /// `pm.execution.stopRun()` was called.
    pub stop_run: bool,
    /// Positions of `error` and of failed tests.
    pub errors: Vec<ScriptError>,
}
/// Services scripts may call back into; the engine crate implements this.
pub trait Host: Send + Sync {
    fn send_request(&self, req: Request) -> BoxFuture<'static, anyhow::Result<Response>>;
    fn run_request(&self, id: String) -> BoxFuture<'static, anyhow::Result<Response>>;
    /// Errors when the domain is not allow-listed for scripts.
    fn cookies(&self, url: &str) -> anyhow::Result<Vec<Cookie>>;
    fn set_cookie(&self, url: &str, set_cookie: &str) -> anyhow::Result<()>;
    fn delete_cookie(&self, url: &str, name: Option<&str>) -> anyhow::Result<()>;
    fn vault_get(&self, key: &str) -> anyhow::Result<Option<String>>;
    fn vault_set(&self, key: &str, value: Option<&str>) -> anyhow::Result<()>;
    /// Value of a `.env` / process variable, read with `pm.processEnv.get`.
    fn process_env(&self, _key: &str) -> Option<String> { None }
    /// Runs `sql` against a configured dataset; returns column names and rows.
    fn dataset_query(&self, dataset: String, sql: String, params: Vec<serde_json::Value>) -> BoxFuture<'static, anyhow::Result<(Vec<String>, Vec<Vec<serde_json::Value>>)>> {
        let _ = (sql, params);
        async move { anyhow::bail!("no datasets configured (cannot query '{dataset}')") }.boxed()
    }
}

/// Stops the sandbox thread when the caller gives up on `run`.
struct CancelOnDrop(Arc<AtomicBool>);
impl Drop for CancelOnDrop { fn drop(&mut self) { self.0.store(true, Ordering::Relaxed); } }

/// Runs on a blocking thread internally; safe to await from any runtime. Script failures land in `Output::error`.
pub async fn run(input: Input, host: Arc<dyn Host>) -> Output {
    let mut fallback = Output { scopes: input.scopes.clone(), request: input.request.clone(), ..Default::default() };
    if input.code.trim().is_empty() { return fallback; }

    // Host futures are polled here, in the caller's runtime; the script thread only waits for results.
    let (call_tx, mut call_rx) = tokio::sync::mpsc::unbounded_channel::<(u64, BoxFuture<'static, anyhow::Result<serde_json::Value>>)>();
    let (reply_tx, reply_rx) = std::sync::mpsc::channel();
    let (done_tx, mut done_rx) = tokio::sync::oneshot::channel();
    let cancel = CancelOnDrop(Arc::new(AtomicBool::new(false)));
    let flag = cancel.0.clone();
    let runtime = tokio::runtime::Handle::try_current().ok();
    let thread = std::thread::Builder::new().name("packet-script".into()).stack_size(16 << 20).spawn(move || {
        let _enter = runtime.as_ref().map(|h| h.enter());
        let _ = done_tx.send(sandbox::execute(input, host, call_tx, reply_rx, flag));
    });
    if let Err(e) = thread {
        fallback.error = Some(format!("could not start the script thread: {e}"));
        return fallback;
    }

    let mut calls = FuturesUnordered::new();
    loop {
        tokio::select! {
            out = &mut done_rx => return out.unwrap_or_else(|_| {
                fallback.error = Some("the script sandbox crashed".into());
                fallback
            }),
            Some((id, call)) = call_rx.recv() => calls.push(std::panic::AssertUnwindSafe(call).catch_unwind().map(move |r| (id, r))),
            Some((id, result)) = calls.next(), if !calls.is_empty() => {
                let _ = reply_tx.send((id, result.unwrap_or_else(|_| Err(anyhow::anyhow!("request failed unexpectedly")))));
            }
        }
    }
}
