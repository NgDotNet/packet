//! What a running mock remembers: rate windows, stateful resources and handler state.
use super::*;
use packet_script::{Host, Info, Input, Phase};
use futures_util::future::BoxFuture;
use parking_lot::Mutex;
use serde_json::{Map, Value, json};
use std::collections::{HashMap, VecDeque};
use std::time::Instant;

const MAX_SESSIONS: usize = 100;
const MAX_ITEMS: usize = 10_000;
const MARK: &str = "__mock_reply__";

#[derive(Default)]
struct Session { resources: HashMap<String, Vec<Value>>, script: Value, next_id: u64 }

#[derive(Default)]
pub(super) struct Runtime {
    windows: Mutex<HashMap<String, VecDeque<Instant>>>,
    sessions: Mutex<HashMap<String, Session>>,
    /// Handler runs are serialised so that state updates are not lost.
    handler: tokio::sync::Mutex<()>,
}

pub(super) struct Reply { pub status: u16, pub headers: Vec<KeyValue>, pub body: String }

fn id_of(v: &Value) -> Option<String> {
    v.get("id").map(|i| i.as_str().map_or_else(|| i.to_string(), str::to_owned))
}

impl Runtime {
    /// Seconds to wait when the 60 s window is full.
    pub fn limited(&self, scenario: &str, per_minute: u32) -> Option<u64> {
        if per_minute == 0 { return None; }
        let mut windows = self.windows.lock();
        let window = windows.entry(scenario.to_owned()).or_default();
        let now = Instant::now();
        while window.front().is_some_and(|t| now.duration_since(*t).as_secs() >= 60) { window.pop_front(); }
        if window.len() < per_minute as usize {
            window.push_back(now);
            return None;
        }
        Some(window.front().map_or(60, |t| 60 - now.duration_since(*t).as_secs()).max(1))
    }

    /// CRUD on `/…/things` and `/…/things/{id}`. `None` leaves the request to the saved examples.
    pub fn crud(&self, session: &str, method: &str, segments: &[String], body: &str) -> Option<(u16, String)> {
        let mut sessions = self.sessions.lock();
        if !sessions.contains_key(session) && sessions.len() >= MAX_SESSIONS { return Some((429, json!({"error": "too many sessions"}).to_string())); }
        let s = sessions.entry(session.to_owned()).or_default();
        let path = segments.join("/");
        let parsed = serde_json::from_str::<Value>(body).ok().filter(Value::is_object);
        let method = method.to_ascii_uppercase();
        let not_found = || Some((404, json!({"error": "not found"}).to_string()));
        if method == "POST" {
            let mut item = parsed?;
            if item.get("id").is_none() {
                s.next_id += 1;
                item["id"] = s.next_id.into();
            }
            let items = s.resources.entry(path).or_default();
            if items.len() >= MAX_ITEMS { return Some((507, json!({"error": "resource is full"}).to_string())); }
            if items.iter().any(|x| id_of(x) == id_of(&item)) { return Some((409, json!({"error": "id already exists"}).to_string())); }
            items.push(item.clone());
            return Some((201, item.to_string()));
        }
        if let Some(items) = s.resources.get(&path) {
            return (method == "GET").then(|| (200, Value::Array(items.clone()).to_string()));
        }
        let (id, parent) = segments.split_last()?;
        let items = s.resources.get_mut(&parent.join("/"))?;
        let at = items.iter().position(|x| id_of(x).as_deref() == Some(id));
        match (method.as_str(), at) {
            ("GET", Some(i)) => Some((200, items[i].to_string())),
            ("DELETE", Some(i)) => { items.remove(i); Some((204, String::new())) }
            ("PUT", _) => {
                let mut item = parsed?;
                // The path decides the id; the stored type is kept when it already exists.
                item["id"] = at.and_then(|i| items[i].get("id").cloned()).unwrap_or_else(|| id.parse::<u64>().map_or_else(|_| Value::from(id.clone()), Value::from));
                let status = match at {
                    Some(i) => { items[i] = item.clone(); 200 }
                    None if items.len() < MAX_ITEMS => { items.push(item.clone()); 201 }
                    None => return Some((507, json!({"error": "resource is full"}).to_string())),
                };
                Some((status, item.to_string()))
            }
            ("PATCH", Some(i)) => {
                let Value::Object(patch) = parsed? else { return None };
                if let Value::Object(target) = &mut items[i] {
                    for (k, v) in patch { if k != "id" { target.insert(k, v); } }
                }
                Some((200, items[i].to_string()))
            }
            ("GET" | "DELETE" | "PATCH", None) => not_found(),
            _ => None,
        }
    }

    /// Runs the handler; `Ok(None)` when it returns nothing.
    pub async fn run_handler(&self, code: &str, session: &str, incoming: &Incoming_, path: &str, routes: &[Route], scopes: &Scopes) -> anyhow::Result<Option<Reply>> {
        let _serial = self.handler.lock().await;
        let state = self.sessions.lock().get(session).map(|s| s.script.clone()).filter(|v| v.is_object()).unwrap_or_else(|| json!({}));
        let pairs = |it: &[(String, String)]| it.iter().map(|(k, v)| (k.clone(), Value::from(v.clone()))).collect::<Map<_, _>>();
        let headers: Map<String, Value> = incoming.headers.iter().map(|(k, v)| (k.to_string(), String::from_utf8_lossy(v.as_bytes()).into_owned().into())).collect();
        let examples: Map<String, Value> = routes.iter().map(|r| (r.name.clone(), json!({
            "status": r.example.status, "body": r.example.body,
            "headers": r.example.headers.iter().filter(|h| h.enabled).map(|h| (h.key.clone(), Value::from(h.value.clone()))).collect::<Map<_, _>>(),
        }))).collect();
        let data = json!({"request": {"method": incoming.method, "path": path, "query": pairs(&incoming.query), "headers": headers, "body": incoming.body,
            "json": serde_json::from_str::<Value>(&incoming.body).unwrap_or(Value::Null)}, "state": state, "examples": examples});
        // Request data goes through JSON.parse so that it can never be read as code.
        let literal = serde_json::to_string(&data.to_string())?;
        let code = format!("const __data = JSON.parse({literal});\nconst mock = {{ request: __data.request, state: __data.state, example: (n) => __data.examples[n] }};\nconst __out = await (async () => {{\n{code}\n}})();\nconsole.log({MARK:?} + JSON.stringify({{ out: __out === undefined ? null : __out, state: mock.state }}));");
        let input = Input { phase: Phase::PreRequest, code, scopes: scopes.clone(), request: Request::default(), response: None, info: Info::default(), packages: Default::default(), timeout_ms: 5000 };
        let out = packet_script::run(input, Arc::new(Isolated)).await;
        if let Some(e) = out.error { anyhow::bail!(e); }
        let line = out.console.iter().rev().find_map(|c| c.text.strip_prefix(MARK)).ok_or_else(|| anyhow::anyhow!("the handler produced no result"))?;
        let mut value: Value = serde_json::from_str(line)?;
        {
            let mut sessions = self.sessions.lock();
            if sessions.contains_key(session) || sessions.len() < MAX_SESSIONS { sessions.entry(session.to_owned()).or_default().script = value["state"].take(); }
        }
        let reply = value["out"].take();
        if reply.is_null() { return Ok(None); }
        anyhow::ensure!(reply.is_object(), "a handler returns {{status, headers, body}} or nothing");
        let status = reply["status"].as_u64().unwrap_or(200).try_into()?;
        let mut headers: Vec<KeyValue> = reply["headers"].as_object().into_iter().flatten().map(|(k, v)| KeyValue::new(k, v.as_str().map_or_else(|| v.to_string(), str::to_owned))).collect();
        let body = match &reply["body"] {
            Value::Null => String::new(),
            Value::String(s) => s.clone(),
            other => {
                if !headers.iter().any(|h| h.key.eq_ignore_ascii_case("content-type")) { headers.push(KeyValue::new("Content-Type", "application/json")); }
                other.to_string()
            }
        };
        Ok(Some(Reply { status, headers, body }))
    }
}

/// Handlers cannot reach the network, cookies or the vault.
struct Isolated;
impl Host for Isolated {
    fn send_request(&self, _: Request) -> BoxFuture<'static, anyhow::Result<Response>> { Box::pin(async { anyhow::bail!("sendRequest is disabled in mock handlers") }) }
    fn run_request(&self, _: String) -> BoxFuture<'static, anyhow::Result<Response>> { Box::pin(async { anyhow::bail!("runRequest is disabled in mock handlers") }) }
    fn cookies(&self, _: &str) -> anyhow::Result<Vec<Cookie>> { anyhow::bail!("cookies are disabled in mock handlers") }
    fn set_cookie(&self, _: &str, _: &str) -> anyhow::Result<()> { anyhow::bail!("cookies are disabled in mock handlers") }
    fn delete_cookie(&self, _: &str, _: Option<&str>) -> anyhow::Result<()> { anyhow::bail!("cookies are disabled in mock handlers") }
    fn vault_get(&self, _: &str) -> anyhow::Result<Option<String>> { anyhow::bail!("the vault is disabled in mock handlers") }
    fn vault_set(&self, _: &str, _: Option<&str>) -> anyhow::Result<()> { anyhow::bail!("the vault is disabled in mock handlers") }
}
