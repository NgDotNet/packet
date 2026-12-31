//! MCP servers over loopback HTTP (`POST /mcp`): one tool per request of a collection
//! (an imported OpenAPI spec is just such a collection), or a user-authored toolset.
use super::*;
use crate::mcp_server::{failure, initialize, result, tool_result};
use crate::server::{self, Body as HttpBody, full};
use packet_script::{Host, Info, Input, Phase};
use futures_util::future::BoxFuture;
use http_body_util::{BodyExt, Limited};
use parking_lot::Mutex;
use serde_json::{Map, Value, json};
use std::{collections::VecDeque, net::SocketAddr, sync::OnceLock, time::Duration};

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub enum Implementation { /** JavaScript body; `input` holds the arguments, `return` the result */ Script(String), /** fixed text or JSON */ Static(String) }
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct UserTool { pub name: String, pub description: String, pub input_schema: Value, pub implementation: Implementation }
#[derive(Clone, Debug)]
pub enum Source {
    Collection { collection: Box<Collection>, exclude: Vec<Id>, /** request id -> tool name */ names: indexmap::IndexMap<Id, String> },
    Toolset(Vec<UserTool>),
}
#[derive(Clone, Debug)]
pub struct Options { /** 0 picks a free port */ pub port: u16, pub timeout_ms: u64 }
impl Default for Options { fn default() -> Self { Self { port: 0, timeout_ms: 30_000 } } }
#[derive(Clone, Debug)]
pub struct Call { pub at_ms: i64, pub tool: String, pub arguments: String, pub result: String, pub is_error: bool }
pub type CallLog = Arc<Mutex<VecDeque<Call>>>;

enum Kind { Request(Box<Located>), User(UserTool) }
struct Served { name: String, description: String, schema: Value, annotations: Value, kind: Kind }

fn tool_name(s: &str) -> String {
    let mut out = String::new();
    for c in s.chars() {
        if c.is_ascii_alphanumeric() || c == '-' { out.push(c.to_ascii_lowercase()) } else if !out.ends_with('_') && !out.is_empty() { out.push('_') }
    }
    let out: String = out.trim_end_matches('_').chars().take(120).collect();
    if out.is_empty() { "tool".into() } else { out }
}

fn json_type(v: &Value) -> Value {
    match v {
        Value::Bool(_) => json!({"type": "boolean"}),
        Value::Number(n) => json!({"type": if n.is_f64() { "number" } else { "integer" }}),
        Value::Array(_) => json!({"type": "array"}),
        Value::Object(_) => json!({"type": "object"}),
        _ => json!({"type": "string"}),
    }
}
/// `:name` segments of a URL path.
fn path_names(url: &str) -> Vec<String> {
    let rest = url.split_once("://").map_or(url, |x| x.1);
    rest.split('/').skip(1).filter_map(|s| s.strip_prefix(':')).map(str::to_owned).collect()
}
const AUTO: [&str; 4] = ["content-type", "content-length", "authorization", "cookie"];

fn schema_of(r: &Request) -> Value {
    let mut props = Map::new();
    let mut required = vec![];
    let described = |d: &str, mut s: Value| { if !d.is_empty() { s["description"] = d.into(); } s };
    for name in path_names(&r.url) {
        let d = r.path_vars.iter().find(|p| p.key == name).map_or("", |p| &p.description);
        props.insert(name.clone(), described(d, json!({"type": "string"})));
        required.push(name);
    }
    for p in r.params.iter().filter(|p| p.enabled && !p.key.is_empty()) { props.insert(p.key.clone(), described(&p.description, json!({"type": "string"}))); }
    for h in r.headers.iter().filter(|h| h.enabled && !AUTO.contains(&h.key.to_ascii_lowercase().as_str())) { props.insert(h.key.clone(), described(&h.description, json!({"type": "string"}))); }
    match &r.body {
        Body::Raw { text, .. } => match serde_json::from_str::<Value>(text) {
            Ok(Value::Object(o)) => for (k, v) in o { props.entry(k).or_insert_with(|| json_type(&v)); },
            _ if !text.is_empty() => { props.insert("body".into(), json!({"type": "string"})); }
            _ => {}
        },
        Body::UrlEncoded { fields } => for f in fields.iter().filter(|f| f.enabled) { props.entry(f.key.clone()).or_insert_with(|| described(&f.description, json!({"type": "string"}))); },
        Body::FormData { parts } => for f in parts.iter().filter(|f| f.enabled && !f.is_file) { props.entry(f.key.clone()).or_insert_with(|| described(&f.description, json!({"type": "string"}))); },
        _ => {}
    }
    json!({"type": "object", "properties": props, "required": required})
}

/// Fills a request with tool arguments. Files cannot be chosen by the caller.
fn fill(r: &mut Request, args: &Map<String, Value>) {
    let text = |v: &Value| v.as_str().map_or_else(|| v.to_string(), str::to_owned);
    // Argument values are data: they must not expand workspace variables or secrets.
    let safe = |v: &Value| text(v).replace("{{", "{ {");
    for name in path_names(&r.url) {
        if let Some(v) = args.get(&name) {
            r.path_vars.retain(|p| p.key != name);
            r.path_vars.push(KeyValue::new(&name, safe(v)));
        }
    }
    for p in r.params.iter_mut().chain(&mut r.headers) { if let Some(v) = args.get(&p.key) { p.value = safe(v); p.enabled = true; } }
    match &mut r.body {
        Body::Raw { text: raw, .. } => match serde_json::from_str::<Value>(raw) {
            Ok(Value::Object(mut o)) => {
                for (k, v) in o.iter_mut() {
                    if let Some(a) = args.get(k) { *v = match a { Value::String(_) => safe(a).into(), other => other.clone() }; }
                }
                *raw = Value::Object(o).to_string();
            }
            _ => if let Some(v) = args.get("body") { *raw = safe(v); },
        },
        Body::UrlEncoded { fields } => for f in fields { if let Some(v) = args.get(&f.key) { f.value = safe(v); } },
        Body::FormData { parts } => for f in parts.iter_mut().filter(|f| !f.is_file) { if let Some(v) = args.get(&f.key) { f.value = safe(v); } },
        _ => {}
    }
}

fn build(source: Source) -> anyhow::Result<Vec<Served>> {
    let mut out: Vec<Served> = vec![];
    let mut push = |mut t: Served| {
        let base = t.name.clone();
        let mut n = 2;
        while out.iter().any(|x| x.name == t.name) { t.name = format!("{base}_{n}"); n += 1; }
        out.push(t);
    };
    match source {
        Source::Collection { collection, exclude, names } => {
            for id in runner::select(&collection, &[])? {
                if exclude.contains(&id) { continue; }
                let Some(l) = collection.locate(&id) else { continue };
                if !matches!(l.request.protocol, Protocol::Http) { continue; }
                let m = l.request.method.to_ascii_uppercase();
                let annotations = json!({"readOnlyHint": matches!(m.as_str(), "GET" | "HEAD" | "OPTIONS"), "idempotentHint": matches!(m.as_str(), "GET" | "HEAD" | "OPTIONS" | "PUT" | "DELETE"), "destructiveHint": m == "DELETE"});
                let name = names.get(&id).cloned().unwrap_or_else(|| tool_name(&l.request.name));
                let description = if l.request.docs.is_empty() { format!("{m} {}", l.request.url) } else { l.request.docs.chars().take(8192).collect() };
                push(Served { name, description, schema: schema_of(&l.request), annotations, kind: Kind::Request(Box::new(l)) });
            }
        }
        Source::Toolset(tools) => {
            anyhow::ensure!((1..=100).contains(&tools.len()), "a toolset needs between 1 and 100 tools");
            anyhow::ensure!(serde_json::to_vec(&tools)?.len() <= 1 << 20, "toolset is larger than 1 MiB");
            for t in &tools {
                anyhow::ensure!(!t.name.is_empty() && t.name.len() <= 128 && tools.iter().filter(|x| x.name == t.name).count() == 1, "tool names must be unique and 1-128 bytes");
                anyhow::ensure!(t.description.len() <= 8192 && t.input_schema["type"] == "object", "tool '{}' needs a description up to 8 KiB and an object input schema", t.name);
                push(Served { name: t.name.clone(), description: t.description.clone(), schema: t.input_schema.clone(), annotations: json!({}), kind: Kind::User(t.clone()) });
            }
        }
    }
    anyhow::ensure!(!out.is_empty(), "there are no tools to serve");
    Ok(out)
}

/// Toolset scripts get no cookies, vault or request running.
struct Sandbox(Engine);
impl Host for Sandbox {
    fn send_request(&self, req: Request) -> BoxFuture<'static, anyhow::Result<Response>> {
        let client = self.0.client.clone();
        Box::pin(async move {
            let auth = if req.auth == Auth::Inherit { Auth::None } else { req.auth.clone() };
            client.send(&req, &auth, &req.settings.over(&client.settings.request), CancellationToken::new()).await
        })
    }
    fn run_request(&self, _: String) -> BoxFuture<'static, anyhow::Result<Response>> { Box::pin(async { anyhow::bail!("runRequest is disabled here") }) }
    fn cookies(&self, _: &str) -> anyhow::Result<Vec<Cookie>> { anyhow::bail!("cookies are disabled here") }
    fn set_cookie(&self, _: &str, _: &str) -> anyhow::Result<()> { anyhow::bail!("cookies are disabled here") }
    fn delete_cookie(&self, _: &str, _: Option<&str>) -> anyhow::Result<()> { anyhow::bail!("cookies are disabled here") }
    fn vault_get(&self, _: &str) -> anyhow::Result<Option<String>> { anyhow::bail!("the vault is disabled here") }
    fn vault_set(&self, _: &str, _: Option<&str>) -> anyhow::Result<()> { anyhow::bail!("the vault is disabled here") }
}

const MARK: &str = "__mcp_result__";

struct State { engine: Engine, ws: Arc<Workspace>, tools: Vec<Served>, log: CallLog, options: Options, port: OnceLock<u16>, slots: tokio::sync::Semaphore }

impl State {
    async fn invoke(&self, tool: &Served, args: &Map<String, Value>) -> anyhow::Result<String> {
        let cancel = CancellationToken::new();
        let _guard = cancel.clone().drop_guard();
        match &tool.kind {
            Kind::Request(l) => {
                let mut l = (**l).clone();
                fill(&mut l.request, args);
                let mut scopes = scopes_for(&self.ws, None);
                if let Some(c) = self.ws.collections.iter().find(|c| c.find(&l.request.id).is_some()) { scopes.collection = vars::to_map(&c.variables); }
                let info = Info { request_name: l.request.name.clone(), request_id: l.request.id.clone(), iteration_count: 1, location: l.path.clone(), ..Default::default() };
                let r = self.engine.send(l, scopes, info, self.ws.clone(), cancel).await;
                // The API's answer is the tool's result, but the user's own secrets must not travel with it.
                let mut scrubber = crate::scrub::Scrubber::new(&self.engine, &self.ws);
                scrubber.add_result(&r);
                match r.response {
                    Some(x) => Ok(json!({"status": x.status, "content_type": x.header("content-type"), "body": scrubber.known(&x.text()).chars().take(100_000).collect::<String>()}).to_string()),
                    None => anyhow::bail!(scrubber.text(&r.error.unwrap_or_else(|| "request was skipped".into()))),
                }
            }
            Kind::User(t) => match &t.implementation {
                Implementation::Static(s) => Ok(s.clone()),
                Implementation::Script(code) => {
                    anyhow::ensure!(code.len() <= 256 << 10, "script is larger than 256 KiB");
                    let code = format!("const input = {};\nconst __out = await (async () => {{\n{code}\n}})();\nconsole.log({MARK:?} + JSON.stringify(__out === undefined ? null : __out));", Value::Object(args.clone()));
                    let input = Input { phase: Phase::PreRequest, code, scopes: Scopes::default(), request: Request::default(), response: None, info: Info::default(), packages: (*self.engine.packages).clone(), timeout_ms: 5000 };
                    let out = packet_script::run(input, Arc::new(Sandbox(self.engine.clone()))).await;
                    if let Some(e) = out.error { anyhow::bail!(e); }
                    out.console.iter().rev().find_map(|c| c.text.strip_prefix(MARK).map(str::to_owned)).ok_or_else(|| anyhow::anyhow!("the script produced no result"))
                }
            },
        }
    }

    async fn rpc(&self, msg: Value) -> Option<Value> {
        let id = msg.get("id")?.clone();
        let params = &msg["params"];
        Some(match msg["method"].as_str()? {
            "initialize" => result(&id, initialize(params)),
            "ping" => result(&id, json!({})),
            "tools/list" => result(&id, json!({"tools": self.tools.iter().map(|t| json!({"name": t.name, "description": t.description, "inputSchema": t.schema, "annotations": t.annotations})).collect::<Vec<_>>()})),
            "tools/call" => {
                let name = params["name"].as_str().unwrap_or_default();
                let Some(tool) = self.tools.iter().find(|t| t.name == name) else { return Some(failure(&id, -32602, "unknown tool")) };
                let args = params["arguments"].as_object().cloned().unwrap_or_default();
                let outcome = tokio::time::timeout(Duration::from_millis(self.options.timeout_ms), self.invoke(tool, &args)).await
                    .unwrap_or_else(|_| Err(anyhow::anyhow!("Request timed out after {} ms", self.options.timeout_ms)));
                let (text, is_error) = match outcome { Ok(t) => (t, false), Err(e) => (format!("{e:#}"), true) };
                let mut log = self.log.lock();
                if log.len() >= 50 { log.pop_front(); }
                let clip = |s: &str| s.chars().take(16_000).collect::<String>();
                log.push_back(Call { at_ms: chrono::Utc::now().timestamp_millis(), tool: name.to_owned(), arguments: clip(&Value::Object(args).to_string()), result: clip(&text), is_error });
                result(&id, tool_result(text, is_error))
            }
            _ => failure(&id, -32601, "method not found"),
        })
    }

    async fn handle(&self, req: hyper::Request<hyper::body::Incoming>) -> hyper::Response<HttpBody> {
        let reply = |status: u16, body: String| hyper::Response::builder().status(status).header("content-type", "application/json").body(full(body)).unwrap_or_else(|_| hyper::Response::new(full("")));
        let port = *self.port.get().unwrap_or(&0);
        let allowed = [format!("127.0.0.1:{port}"), format!("localhost:{port}")];
        // Host and Origin checks stop web pages from reaching the server through DNS rebinding.
        let header = |n: &str| req.headers().get(n).and_then(|v| v.to_str().ok());
        if !header("host").is_some_and(|h| allowed.iter().any(|a| a == h)) { return reply(403, "Invalid Host header".into()); }
        if header("origin").is_some_and(|o| !allowed.iter().any(|a| o == format!("http://{a}"))) { return reply(403, "Invalid Origin header".into()); }
        if req.uri().path() != "/mcp" { return reply(404, "not found".into()); }
        if req.method() != hyper::Method::POST { return reply(405, "use POST".into()); }
        let Ok(body) = Limited::new(req.into_body(), 1 << 20).collect().await else { return reply(413, "request body too large".into()) };
        let Ok(msg) = serde_json::from_slice::<Value>(&body.to_bytes()) else { return reply(400, failure(&Value::Null, -32700, "parse error").to_string()) };
        // 2 running plus 4 queued.
        let Ok(_slot) = self.slots.try_acquire() else { return reply(429, "too many concurrent calls".into()) };
        static RUNNING: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(2);
        let _running = RUNNING.acquire().await;
        match self.rpc(msg).await { Some(r) => reply(200, r.to_string()), None => reply(202, String::new()) }
    }
}

/// Serves `http://127.0.0.1:<port>/mcp` until cancelled.
pub async fn serve(e: Engine, ws: Arc<Workspace>, source: Source, options: Options, cancel: CancellationToken) -> anyhow::Result<(SocketAddr, CallLog)> {
    let state = Arc::new(State { engine: e, ws, tools: build(source)?, log: Default::default(), options, port: OnceLock::new(), slots: tokio::sync::Semaphore::new(6) });
    let log = state.log.clone();
    let s = state.clone();
    let addr = server::serve(state.options.port, cancel, Arc::new(move |req| { let s = s.clone(); Box::pin(async move { s.handle(req).await }) })).await?;
    let _ = state.port.set(addr.port());
    Ok((addr, log))
}
