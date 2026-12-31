//! Mock server replaying saved examples.
use super::*;
use crate::server::{self, Body as HttpBody, full};
use http_body_util::{BodyExt, Limited};
use hyper::body::Incoming;
use rand::RngExt;
use std::time::Duration;

mod state;
use state::Runtime;

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Options { pub port: u16, pub delay_ms: u64, pub jitter_ms: u64, /** 0-100 */ pub error_rate_pct: f32, pub error_status: u16, pub match_body: bool, pub match_headers: Vec<String>, pub cors: bool,
    pub scenarios: Vec<Scenario>, /** used when the request names none */ pub default_scenario: String, /** let `x-mock-scenario` choose */ pub honor_scenario_header: bool,
    /** in-memory CRUD per resource path */ pub stateful: bool, /** JavaScript handler source; empty = none */ pub handler: String }
impl Default for Options { fn default() -> Self { Self { port: 4010, delay_ms: 0, jitter_ms: 0, error_rate_pct: 0.0, error_status: 503, match_body: false, match_headers: vec![], cors: true, scenarios: vec![], default_scenario: String::new(), honor_scenario_header: true, stateful: false, handler: String::new() } } }
/// Failure simulation. Zero or empty fields are inactive.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Scenario { pub name: String, pub latency_ms: u64, pub rate_limit_per_minute: u32, pub error_status: u16, /** 0-100 */ pub chaos_rate_pct: f32, pub chaos_status: u16, /** replaces `Options::handler` */ pub handler: String }
impl Default for Scenario { fn default() -> Self { Self { name: String::new(), latency_ms: 0, rate_limit_per_minute: 0, error_status: 0, chaos_rate_pct: 0.0, chaos_status: 500, handler: String::new() } } }
#[derive(Clone, Debug)]
pub struct Hit { pub at_ms: i64, pub method: String, pub path: String, pub status: u16, pub matched: Option<String> }

#[derive(Clone)]
struct Route { method: String, segments: Vec<String>, query: Vec<(String, String)>, headers: Vec<KeyValue>, example: Example, name: String }

/// Path and query of an example URL, ignoring scheme, host and a leading `{{baseUrl}}`.
fn split_url(url: &str) -> (Vec<String>, Vec<(String, String)>) {
    let url = url.split('#').next().unwrap_or_default();
    let (path, query) = url.split_once('?').unwrap_or((url, ""));
    let path = match path.split_once("://") {
        Some((_, rest)) => rest.find('/').map_or("", |i| &rest[i..]),
        None if path.starts_with('/') => path,
        None => path.find('/').map_or("", |i| &path[i..]),
    };
    let segments = path.split('/').filter(|s| !s.is_empty()).map(str::to_owned).collect();
    let query = url::form_urlencoded::parse(query.as_bytes()).map(|(k, v)| (k.into_owned(), v.into_owned())).collect();
    (segments, query)
}
fn wildcard(s: &str) -> bool { s.starts_with(':') || s.contains("{{") }
fn matches_template(want: &str, got: &str) -> bool { if want.contains("{{") { !got.is_empty() } else { want == got } }

/// JSON deep equality where a templated expected string matches anything.
fn body_matches(want: &str, got: &str) -> bool {
    use serde_json::Value;
    fn eq(a: &Value, b: &Value) -> bool {
        match (a, b) {
            (Value::String(s), _) if s.contains("{{") => true,
            (Value::Object(x), Value::Object(y)) => x.len() == y.len() && x.iter().all(|(k, v)| y.get(k).is_some_and(|w| eq(v, w))),
            (Value::Array(x), Value::Array(y)) => x.len() == y.len() && x.iter().zip(y).all(|(v, w)| eq(v, w)),
            _ => a == b,
        }
    }
    match (serde_json::from_str::<Value>(want), serde_json::from_str::<Value>(got)) {
        (Ok(a), Ok(b)) => eq(&a, &b),
        _ => want.trim() == got.trim(),
    }
}

fn routes(c: &Collection, scopes: &Scopes) -> Vec<Route> {
    let mut out = vec![];
    c.walk(&mut |_, item| {
        let Item::Request(r) = item else { return };
        for ex in &r.examples {
            let raw = if ex.url.is_empty() { &r.url } else { &ex.url };
            let method = if ex.method.is_empty() { &r.method } else { &ex.method };
            let (segments, query) = split_url(raw);
            let headers: Vec<KeyValue> = r.headers.iter().filter(|h| h.enabled).cloned().collect();
            let route = Route { method: method.clone(), segments, query, headers, example: ex.clone(), name: ex.name.clone() };
            // A base-URL variable may carry a path prefix, so register the resolved form as well.
            let (resolved, _) = split_url(&scopes.resolve(raw));
            if resolved != route.segments { out.push(Route { segments: resolved, ..route.clone() }); }
            out.push(route);
        }
    });
    out
}

struct Incoming_ { method: String, segments: Vec<String>, query: Vec<(String, String)>, headers: hyper::HeaderMap, body: String }
impl Incoming_ {
    fn header(&self, name: &str) -> Option<&str> { self.headers.get(name).and_then(|v| v.to_str().ok()) }
}

fn pick<'a>(routes: &'a [Route], req: &Incoming_, o: &Options) -> Option<&'a Route> {
    let code: Option<u16> = req.header("x-mock-response-code").and_then(|v| v.trim().parse().ok());
    let name = req.header("x-mock-response-name");
    let id = req.header("x-mock-response-id");
    let flag = |h: &str| req.header(h).is_some_and(|v| v.eq_ignore_ascii_case("true"));
    let match_body = o.match_body || flag("x-mock-match-request-body");
    let mut match_headers: Vec<String> = o.match_headers.clone();
    if let Some(list) = req.header("x-mock-match-request-headers") { match_headers.extend(list.split(',').map(|s| s.trim().to_owned())); }

    routes.iter()
        .filter(|r| r.method.eq_ignore_ascii_case(&req.method) && r.segments.len() == req.segments.len())
        .filter(|r| r.segments.iter().zip(&req.segments).all(|(w, g)| wildcard(w) || w == g))
        .filter(|r| r.query.iter().all(|(k, v)| req.query.iter().any(|(gk, gv)| gk == k && matches_template(v, gv))))
        .filter(|r| code.is_none_or(|c| r.example.status == c) && name.is_none_or(|n| r.name == n) && id.is_none_or(|i| r.example.id == i))
        .filter(|r| !match_body || body_matches(&r.example.request_body, &req.body))
        .filter(|r| match_headers.iter().all(|h| r.headers.iter().filter(|x| x.key.eq_ignore_ascii_case(h)).all(|x| req.header(h).is_some_and(|g| matches_template(&x.value, g)))))
        // Most literal path first, then most specific query, then success responses; ties keep collection order.
        .enumerate()
        .max_by_key(|(i, r)| (r.segments.iter().filter(|s| !wildcard(s)).count(), r.query.len(), (200..300).contains(&r.example.status), std::cmp::Reverse(*i)))
        .map(|(_, r)| r)
}

fn respond(status: u16, headers: &[KeyValue], body: String, cors: bool) -> hyper::Response<HttpBody> {
    let mut b = hyper::Response::builder().status(hyper::StatusCode::from_u16(status).unwrap_or(hyper::StatusCode::OK));
    for h in headers.iter().filter(|h| h.enabled) {
        let k = h.key.to_ascii_lowercase();
        // Framing headers must describe what is actually sent now.
        if matches!(k.as_str(), "content-length" | "transfer-encoding" | "content-encoding" | "connection" | "keep-alive") || (cors && k.starts_with("access-control-")) { continue; }
        if let (Ok(n), Ok(v)) = (hyper::header::HeaderName::from_bytes(h.key.as_bytes()), hyper::header::HeaderValue::from_str(&h.value)) { b = b.header(n, v); }
    }
    if cors { b = b.header("access-control-allow-origin", "*").header("access-control-expose-headers", "*"); }
    b.body(full(body)).unwrap_or_else(|_| hyper::Response::new(full("invalid mock response")))
}

struct Server { routes: Vec<Route>, scopes: Scopes, o: Options, tx: Events<Hit>, runtime: Runtime }

async fn handle(server: Arc<Server>, req: hyper::Request<Incoming>) -> hyper::Response<HttpBody> {
    let Server { routes, scopes, o, tx, runtime } = &*server;
    let (parts, body) = req.into_parts();
    let path = parts.uri.path().to_owned();
    let method = parts.method.to_string();
    let hit = |status: u16, matched: Option<String>| { let _ = tx.send(Hit { at_ms: chrono::Utc::now().timestamp_millis(), method: method.clone(), path: path.clone(), status, matched }); };
    if o.cors && parts.method == hyper::Method::OPTIONS && parts.headers.contains_key("access-control-request-method") {
        let headers = parts.headers.get("access-control-request-headers").and_then(|v| v.to_str().ok()).unwrap_or("*");
        hit(204, None);
        return hyper::Response::builder().status(204)
            .header("access-control-allow-origin", "*")
            .header("access-control-allow-methods", "GET, POST, PUT, PATCH, DELETE, HEAD, OPTIONS")
            .header("access-control-allow-headers", headers)
            .body(full("")).unwrap_or_else(|_| hyper::Response::new(full("")));
    }
    let Ok(body) = Limited::new(body, 10 << 20).collect().await else {
        hit(413, None);
        return respond(413, &[], "request body too large".into(), o.cors);
    };
    let incoming = Incoming_ {
        method: method.clone(),
        segments: path.split('/').filter(|s| !s.is_empty()).map(str::to_owned).collect(),
        query: url::form_urlencoded::parse(parts.uri.query().unwrap_or_default().as_bytes()).map(|(k, v)| (k.into_owned(), v.into_owned())).collect(),
        headers: parts.headers,
        body: String::from_utf8_lossy(&body.to_bytes()).into_owned(),
    };
    let jitter = if o.jitter_ms > 0 { rand::rng().random_range(0..=o.jitter_ms) } else { 0 };
    let delay = incoming.header("x-mock-response-delay").and_then(|v| v.trim().parse::<u64>().ok()).map_or(o.delay_ms + jitter, |d| d.min(300_000));
    if delay > 0 { tokio::time::sleep(Duration::from_millis(delay)).await; }
    let json = [KeyValue::new("Content-Type", "application/json")];
    if o.error_rate_pct > 0.0 && rand::rng().random_range(0.0..100.0f32) < o.error_rate_pct {
        hit(o.error_status, None);
        return respond(o.error_status, &json, r#"{"error":"simulated failure"}"#.into(), o.cors);
    }
    let chosen = incoming.header("x-mock-scenario").filter(|_| o.honor_scenario_header).unwrap_or(&o.default_scenario);
    let scenario = o.scenarios.iter().find(|s| s.name == chosen);
    if let Some(s) = scenario {
        if let Some(wait) = runtime.limited(&s.name, s.rate_limit_per_minute) {
            hit(429, None);
            let headers = [json[0].clone(), KeyValue::new("Retry-After", wait.to_string())];
            return respond(429, &headers, r#"{"error":"rate limit exceeded"}"#.into(), o.cors);
        }
        if s.latency_ms > 0 { tokio::time::sleep(Duration::from_millis(s.latency_ms)).await; }
        let failure = if s.error_status > 0 { Some(s.error_status) } else { (s.chaos_rate_pct > 0.0 && rand::rng().random_range(0.0..100.0f32) < s.chaos_rate_pct).then_some(s.chaos_status) };
        if let Some(status) = failure {
            hit(status, Some(s.name.clone()));
            return respond(status, &json, serde_json::json!({ "error": "simulated failure", "scenario": s.name }).to_string(), o.cors);
        }
    }
    let session = incoming.header("x-mock-session").filter(|v| (1..=128).contains(&v.len()) && v.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')).unwrap_or_default().to_owned();
    let handler = scenario.map(|s| &s.handler).filter(|h| !h.is_empty()).unwrap_or(&o.handler);
    if !handler.is_empty() {
        match runtime.run_handler(handler, &session, &incoming, &path, routes, scopes).await {
            Ok(Some(r)) => { hit(r.status, Some("handler".into())); return respond(r.status, &r.headers, r.body, o.cors); }
            Ok(None) => {}
            Err(e) => {
                hit(500, Some("handler".into()));
                return respond(500, &json, serde_json::json!({ "error": "mock handler failed", "detail": format!("{e:#}") }).to_string(), o.cors);
            }
        }
    }
    if o.stateful {
        if let Some((status, body)) = runtime.crud(&session, &incoming.method, &incoming.segments, &incoming.body) {
            hit(status, Some("state".into()));
            return respond(status, &json, body, o.cors);
        }
    }
    let Some(route) = pick(routes, &incoming, o) else {
        hit(404, None);
        let body = serde_json::json!({ "error": "no matching example", "method": incoming.method, "path": path }).to_string();
        return respond(404, &json, body, o.cors);
    };
    let mut scopes = scopes.clone();
    for (want, got) in route.segments.iter().zip(&incoming.segments) {
        if let Some(name) = want.strip_prefix(':').or_else(|| want.strip_prefix("{{").and_then(|w| w.strip_suffix("}}"))) {
            scopes.local.insert(name.to_owned(), got.clone());
        }
    }
    hit(route.example.status, Some(route.name.clone()));
    respond(route.example.status, &route.example.headers, scopes.resolve(&route.example.body), o.cors)
}

/// Serves saved examples on 127.0.0.1; templating with dynamic variables in bodies. Returns the bound address.
pub async fn start(c: Collection, scopes: Scopes, o: Options, tx: Events<Hit>, cancel: CancellationToken) -> anyhow::Result<std::net::SocketAddr> {
    let routes = routes(&c, &scopes);
    let scripted = !o.handler.is_empty() || o.scenarios.iter().any(|s| !s.handler.is_empty());
    anyhow::ensure!(!routes.is_empty() || o.stateful || scripted, "collection '{}' has no saved examples to serve", c.name);
    anyhow::ensure!(o.default_scenario.is_empty() || o.scenarios.iter().any(|s| s.name == o.default_scenario), "no mock scenario '{}'", o.default_scenario);
    let port = o.port;
    let server = Arc::new(Server { routes, scopes, o, tx, runtime: Default::default() });
    server::serve(port, cancel, Arc::new(move |req| Box::pin(handle(server.clone(), req)))).await
}
