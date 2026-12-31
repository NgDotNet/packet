//! What leaves the machine: redaction of attached context and previews of tool calls.
use crate::{state::AppState, views::git::unified};
use packet_core::{store::Workspace, *};
use packet_engine::{agent::Edit, tools};
use serde_json::Value;

const MASK: &str = "[redacted]";

/// Removes known secret values and anything that looks like a credential.
pub fn redact(text: &str, known: &[String]) -> String {
    let mut out = text.to_owned();
    for k in known { out = out.replace(k.as_str(), MASK); }
    for hit in packet_convert::lint::scan_secrets(&out).into_iter().rev() { out.replace_range(hit.start..hit.end, MASK); }
    out
}

fn sensitive(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    ["password", "secret", "token", "authorization", "cookie", "api-key", "api_key", "apikey", "accesskey", "private"].iter().any(|k| n.contains(k)) && !n.ends_with("_url") && !n.ends_with("_name")
}

/// Masks literal credentials by field name; `{{variable}}` references stay.
fn mask(v: &mut Value) {
    match v {
        Value::Object(o) => {
            let row = o.get("key").and_then(Value::as_str).is_some_and(sensitive) || o.get("type").and_then(Value::as_str) == Some("apikey");
            for (k, x) in o.iter_mut() {
                match x {
                    Value::String(s) if (sensitive(k) || (row && (k == "value" || k == "initial"))) && !s.is_empty() && !s.contains("{{") => *s = MASK.into(),
                    _ => mask(x),
                }
            }
        }
        Value::Array(a) => a.iter_mut().for_each(mask),
        _ => {}
    }
}

pub fn request_json(r: &Request) -> String {
    let mut r = r.clone();
    r.examples.clear();
    let mut v = serde_json::to_value(&r).unwrap_or_default();
    mask(&mut v);
    serde_json::to_string_pretty(&v).unwrap_or_default()
}

pub fn response_text(r: &Response, known: &[String]) -> String {
    let headers = r.headers.iter().map(|h| format!("{}: {}", h.key, if sensitive(&h.key) { MASK } else { &h.value })).collect::<Vec<_>>().join("\n");
    let body: String = r.text().chars().take(12_000).collect();
    let body = match serde_json::from_str::<Value>(&body) { Ok(mut v) => { mask(&mut v); v.to_string() } Err(_) => body };
    redact(&format!("{} {} in {:.0} ms\n{headers}\n\n{body}", r.status, r.reason, r.timings.total_ms), known)
}

/// Readable form of a request: scripts and body keep their line breaks.
fn describe(r: &Request) -> String {
    let rows = |rows: &[KeyValue]| rows.iter().filter(|h| h.enabled).map(|h| format!("  {}: {}\n", h.key, if sensitive(&h.key) && !h.value.contains("{{") { MASK } else { &h.value })).collect::<String>();
    let mut out = format!("name: {}\n{} {}\n", r.name, r.method, r.url);
    if !r.params.is_empty() { out.push_str(&format!("params:\n{}", rows(&r.params))); }
    if !r.headers.is_empty() { out.push_str(&format!("headers:\n{}", rows(&r.headers))); }
    match &r.body {
        Body::None => {}
        Body::Raw { text, .. } => out.push_str(&format!("body:\n{text}\n")),
        other => out.push_str(&format!("body:\n{}\n", serde_json::to_string_pretty(other).unwrap_or_default())),
    }
    for (label, text) in [("pre-request script", &r.scripts.pre_request), ("test script", &r.scripts.post_response), ("docs", &r.docs)] {
        if !text.is_empty() { out.push_str(&format!("{label}:\n{text}\n")); }
    }
    out
}

fn find(ws: &Workspace, id: &str) -> Option<Request> {
    ws.collections.iter().find_map(|c| match c.find(id) { Some(Item::Request(r)) => Some((**r).clone()), _ => None })
}

pub fn edit_diff(before: &Workspace, edit: &Edit, known: &[String]) -> String {
    let (old, new) = match edit {
        Edit::UpsertRequest { request, .. } => (find(before, &request.id).map(|r| describe(&r)).unwrap_or_default(), describe(request)),
        Edit::UpsertCollection(c) => (String::new(), format!("collection: {}\n", c.name)),
        Edit::SetVariable { env, key, value } => {
            let (scope, vars) = match env.as_ref().and_then(|id| before.environments.iter().find(|e| &e.id == id)) { Some(e) => (e.name.as_str(), &e.variables), None => ("globals", &before.globals) };
            let old = vars.iter().find(|v| &v.key == key);
            let hide = old.is_some_and(|v| v.secret) || sensitive(key);
            let show = |s: &str| if hide { MASK.to_string() } else { s.to_string() };
            (old.map(|v| format!("{scope}.{key} = {}\n", show(&v.value))).unwrap_or_default(), format!("{scope}.{key} = {}\n", if hide { format!("{MASK} (new value)") } else { value.clone() }))
        }
    };
    redact(&unified(&old, &new), known)
}

/// What a send or run will put on the wire.
pub fn traffic_facts(app: &AppState, tool: &str, args: &Value, known: &[String]) -> Vec<(String, String)> {
    let text = |k: &str| args.get(k).and_then(Value::as_str).unwrap_or_default();
    let env = match text("environment") { "" => app.active_env(), k => app.ws.environments.iter().find(|e| e.id == k || e.name == k) };
    let mut facts = vec![("Environment".to_string(), env.map_or("none".into(), |e| e.name.clone()))];
    match tool {
        "send_request" => match tools::find_request(&app.ws, text("id")) {
            Err(e) => facts.push(("This call would fail".into(), format!("{e:#}"))),
            Ok((c, id)) => {
                let Some(l) = c.locate(&id) else { return facts };
                let mut scopes = packet_engine::scopes_for(&app.ws, Some(c));
                if let Some(e) = env { scopes.environment = packet_core::vars::to_map(&e.variables); }
                facts.push(("Request".into(), format!("{} {}", l.request.method, redact(&l.request.url, known))));
                facts.push(("Goes to".into(), redact(&scopes.resolve(&l.request.url), known)));
                facts.push(("Content".into(), redact(&describe(&l.request), known)));
                let used: Vec<String> = app.engine.vault.lock().as_ref().map(|v| {
                    let all = format!("{}{}", serde_json::to_string(&l.request).unwrap_or_default(), serde_json::to_string(&l.auth).unwrap_or_default());
                    v.secrets.iter().filter(|s| all.contains(&format!("{{{{vault:{}}}}}", s.name))).map(|s| s.name.clone()).collect()
                }).unwrap_or_default();
                if !used.is_empty() { facts.push(("Vault secrets used".into(), used.join(", "))); }
                if l.auth != Auth::None { facts.push(("Authorization".into(), "the request's configured authentication is added".into())); }
                if l.scripts.iter().any(|s| !s.pre_request.is_empty() || !s.post_response.is_empty()) { facts.push(("Scripts".into(), "pre-request and test scripts will run".into())); }
            }
        },
        "run_collection" => {
            let key = text("collection");
            match app.ws.collections.iter().find(|c| c.id == key || c.name == key) {
                None => facts.push(("This call would fail".into(), format!("no collection '{key}'"))),
                Some(c) => {
                    let mut list = vec![];
                    c.walk(&mut |_, i| if let Item::Request(r) = i { list.push(format!("{} {}", r.method, r.url)); });
                    facts.push((format!("Runs “{}”", c.name), redact(&list.join("\n"), known)));
                    facts.push(("Iterations".into(), args.get("iterations").and_then(Value::as_u64).unwrap_or(1).to_string()));
                }
            }
        }
        _ => facts.push(("Arguments".into(), redact(&args.to_string(), known))),
    }
    facts
}
