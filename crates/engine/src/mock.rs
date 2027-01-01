//! Mock server replaying saved examples.
use super::*;
use crate::server::{self, Body as HttpBody, full};
use http_body_util::{BodyExt, Limited};
use hyper::body::Incoming;
use rand::RngExt;
use std::time::Duration;

mod state;
mod rules;
mod definition;
use state::Runtime;
pub use definition::{Definition, ManualRoute, Source, from_openapi, load, save, start_definition};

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
pub struct Hit { pub at_ms: i64, pub method: String, pub path: String, pub status: u16, pub matched: Option<String>, /** why this answer was given, and why others were not */ pub trace: Vec<String> }
const MAX_TRACE: usize = 60;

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
/// The name of a `:name`, `{name}` or `{{name}}` segment.
fn param(s: &str) -> Option<&str> {
    s.strip_prefix(':').or_else(|| s.strip_prefix("{{").and_then(|w| w.strip_suffix("}}"))).or_else(|| s.strip_prefix('{').and_then(|w| w.strip_suffix('}')))
}
fn wildcard(s: &str) -> bool { param(s).is_some() || s.contains("{{") }
fn params(route: &Route, req: &Incoming_) -> Vec<(String, String)> {
    route.segments.iter().zip(&req.segments).filter_map(|(w, g)| param(w).map(|n| (n.to_owned(), g.clone()))).collect()
}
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
            // OpenAPI's `default` response has no status; use it only when nothing else exists.
            if ex.status == 0 && r.examples.iter().any(|x| x.status != 0) { continue; }
            let mut ex = ex.clone();
            if ex.status == 0 { ex.status = 200; }
            let route = Route { method: method.clone(), segments, query, headers, name: ex.name.clone(), example: ex };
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

/// The response to serve, and the reasoning for the log.
fn pick<'a>(routes: &'a [Route], req: &Incoming_, o: &Options, scopes: &Scopes) -> (Option<&'a Route>, Vec<String>) {
    let code: Option<u16> = req.header("x-mock-response-code").and_then(|v| v.trim().parse().ok());
    let name = req.header("x-mock-response-name");
    let id = req.header("x-mock-response-id");
    let flag = |h: &str| req.header(h).is_some_and(|v| v.eq_ignore_ascii_case("true"));
    let match_body = o.match_body || flag("x-mock-match-request-body");
    let mut match_headers: Vec<String> = o.match_headers.clone();
    if let Some(list) = req.header("x-mock-match-request-headers") { match_headers.extend(list.split(',').map(|s| s.trim().to_owned())); }

    let mut trace: Vec<String> = vec![];
    let mut eligible = vec![];
    for (i, r) in routes.iter().enumerate() {
        if r.segments.len() != req.segments.len() || !r.segments.iter().zip(&req.segments).all(|(w, g)| wildcard(w) || w == g) { continue; }
        let rejected = if !r.method.eq_ignore_ascii_case(&req.method) {
            Some(format!("the method is {}", r.method.to_ascii_uppercase()))
        } else if let Some((k, _)) = r.query.iter().find(|(k, v)| !req.query.iter().any(|(gk, gv)| gk == k && matches_template(v, gv))) {
            Some(format!("query parameter '{k}' does not match the example"))
        } else if code.is_some_and(|c| r.example.status != c) || name.is_some_and(|n| r.name != n) || id.is_some_and(|i| r.example.id != i) {
            Some("another response was asked for with x-mock-response headers".into())
        } else if match_body && !body_matches(&r.example.request_body, &req.body) {
            Some("the request body differs from the example".into())
        } else if let Some(h) = match_headers.iter().find(|h| !r.headers.iter().filter(|x| x.key.eq_ignore_ascii_case(h)).all(|x| req.header(h).is_some_and(|g| matches_template(&x.value, g)))) {
            Some(format!("header '{h}' differs from the example"))
        } else {
            rules::check(&r.example, &rules::Context { request: req, params: params(r, req), scopes }).err()
        };
        let label = format!("{} /{} \"{}\" ({})", r.method.to_ascii_uppercase(), r.segments.join("/"), r.name, r.example.status);
        match rejected {
            Some(why) => trace.push(format!("rejected {label}: {why}")),
            None => eligible.push((i, r, label)),
        }
    }
    // Most literal path, then matched rules, then the most specific query and success; ties keep collection order.
    let chosen = eligible.iter().max_by_key(|(i, r, _)| (r.segments.iter().filter(|s| !wildcard(s)).count(), !r.example.rules.is_empty(), r.example.rules.len(), r.query.len(), (200..300).contains(&r.example.status), std::cmp::Reverse(*i)));
    trace.dedup();
    trace.truncate(MAX_TRACE);
    match chosen {
        Some((at, route, label)) => {
            let why = if route.example.rules.is_empty() { "it has no rules and no better match exists" } else { "its rules are met" };
            trace.insert(0, format!("chose {label}: {why}"));
            trace.extend(eligible.iter().filter(|(i, ..)| i != at).take(10).map(|(_, _, l)| format!("passed over {l}: a more specific or earlier response won")));
            (Some(route), trace)
        }
        None => {
            if trace.is_empty() { trace.push(format!("no route has this path ({} routes)", routes.len())); }
            (None, trace)
        }
    }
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
    let hit = |status: u16, matched: Option<String>, trace: Vec<String>| { let _ = tx.send(Hit { at_ms: chrono::Utc::now().timestamp_millis(), method: method.clone(), path: path.clone(), status, matched, trace }); };
    let say = |why: &str| vec![why.to_owned()];
    if o.cors && parts.method == hyper::Method::OPTIONS && parts.headers.contains_key("access-control-request-method") {
        let headers = parts.headers.get("access-control-request-headers").and_then(|v| v.to_str().ok()).unwrap_or("*");
        hit(204, None, say("CORS preflight"));
        return hyper::Response::builder().status(204)
            .header("access-control-allow-origin", "*")
            .header("access-control-allow-methods", "GET, POST, PUT, PATCH, DELETE, HEAD, OPTIONS")
            .header("access-control-allow-headers", headers)
            .body(full("")).unwrap_or_else(|_| hyper::Response::new(full("")));
    }
    let Ok(body) = Limited::new(body, 10 << 20).collect().await else {
        hit(413, None, say("the request body is larger than 10 MiB"));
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
        hit(o.error_status, None, say("simulated failure (error rate)"));
        return respond(o.error_status, &json, r#"{"error":"simulated failure"}"#.into(), o.cors);
    }
    let chosen = incoming.header("x-mock-scenario").filter(|_| o.honor_scenario_header).unwrap_or(&o.default_scenario);
    let scenario = o.scenarios.iter().find(|s| s.name == chosen);
    if let Some(s) = scenario {
        if let Some(wait) = runtime.limited(&s.name, s.rate_limit_per_minute) {
            hit(429, None, vec![format!("rate limit of scenario '{}'", s.name)]);
            let headers = [json[0].clone(), KeyValue::new("Retry-After", wait.to_string())];
            return respond(429, &headers, r#"{"error":"rate limit exceeded"}"#.into(), o.cors);
        }
        if s.latency_ms > 0 { tokio::time::sleep(Duration::from_millis(s.latency_ms)).await; }
        let failure = if s.error_status > 0 { Some(s.error_status) } else { (s.chaos_rate_pct > 0.0 && rand::rng().random_range(0.0..100.0f32) < s.chaos_rate_pct).then_some(s.chaos_status) };
        if let Some(status) = failure {
            hit(status, Some(s.name.clone()), vec![format!("simulated failure of scenario '{}'", s.name)]);
            return respond(status, &json, serde_json::json!({ "error": "simulated failure", "scenario": s.name }).to_string(), o.cors);
        }
    }
    let session = incoming.header("x-mock-session").filter(|v| (1..=128).contains(&v.len()) && v.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')).unwrap_or_default().to_owned();
    let handler = scenario.map(|s| &s.handler).filter(|h| !h.is_empty()).unwrap_or(&o.handler);
    if !handler.is_empty() {
        match runtime.run_handler(handler, &session, &incoming, &path, routes, scopes).await {
            Ok(Some(r)) => { hit(r.status, Some("handler".into()), say("answered by the handler script")); return respond(r.status, &r.headers, r.body, o.cors); }
            Ok(None) => {}
            Err(e) => {
                hit(500, Some("handler".into()), say("the handler script failed"));
                return respond(500, &json, serde_json::json!({ "error": "mock handler failed", "detail": format!("{e:#}") }).to_string(), o.cors);
            }
        }
    }
    if o.stateful {
        if let Some((status, body)) = runtime.crud(&session, &incoming.method, &incoming.segments, &incoming.body) {
            hit(status, Some("state".into()), say("answered from the in-memory state"));
            return respond(status, &json, body, o.cors);
        }
    }
    let (found, trace) = pick(routes, &incoming, o, scopes);
    let Some(route) = found else {
        hit(404, None, trace);
        let body = serde_json::json!({ "error": "no matching example", "method": incoming.method, "path": path }).to_string();
        return respond(404, &json, body, o.cors);
    };
    let mut scopes = scopes.clone();
    scopes.local.extend(params(route, &incoming));
    hit(route.example.status, Some(route.name.clone()), trace);
    respond(route.example.status, &route.example.headers, scopes.resolve(&route.example.body), o.cors)
}

/// Serves saved examples on 127.0.0.1; templating with dynamic variables in bodies. Returns the bound address.
pub async fn start(c: Collection, scopes: Scopes, o: Options, tx: Events<Hit>, cancel: CancellationToken) -> anyhow::Result<std::net::SocketAddr> {
    serve(routes(&c, &scopes), scopes, o, tx, cancel, &c.name).await
}

async fn serve(routes: Vec<Route>, scopes: Scopes, o: Options, tx: Events<Hit>, cancel: CancellationToken, name: &str) -> anyhow::Result<std::net::SocketAddr> {
    let scripted = !o.handler.is_empty() || o.scenarios.iter().any(|s| !s.handler.is_empty());
    anyhow::ensure!(!routes.is_empty() || o.stateful || scripted, "'{name}' has no saved examples to serve");
    anyhow::ensure!(o.default_scenario.is_empty() || o.scenarios.iter().any(|s| s.name == o.default_scenario), "no mock scenario '{}'", o.default_scenario);
    let port = o.port;
    let server = Arc::new(Server { routes, scopes, o, tx, runtime: Default::default() });
    server::serve(port, cancel, Arc::new(move |req| Box::pin(handle(server.clone(), req)))).await
}
