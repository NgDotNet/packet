//! Workspace tools shared by the MCP server and the AI agent.
use super::*;
use crate::agent::Edit;
use crate::scrub::{self, Scrubber, mask};
use serde_json::{Value, json};

pub struct Tool { pub name: &'static str, pub description: &'static str, pub schema: Value, /** sends traffic or changes data */ pub needs_approval: bool }

pub fn catalog() -> Vec<Tool> {
    let request_fields = json!({
        "name": {"type": "string"}, "method": {"type": "string"}, "url": {"type": "string"},
        "params": {"type": "object", "additionalProperties": {"type": "string"}}, "headers": {"type": "object", "additionalProperties": {"type": "string"}},
        "body": {"type": "string"}, "body_lang": {"type": "string", "enum": ["text", "json", "xml", "html", "javascript"]},
        "pre_request_script": {"type": "string"}, "test_script": {"type": "string"}, "docs": {"type": "string"}
    });
    let object = |mut props: Value, extra: Value, required: &[&str]| {
        if let (Some(p), Some(e)) = (props.as_object_mut(), extra.as_object()) { p.extend(e.clone()); }
        json!({"type": "object", "properties": props, "required": required})
    };
    let none = || json!({});
    let t = |name, description, schema, needs_approval| Tool { name, description, schema, needs_approval };
    vec![
        t("list_requests", "List collections with their folders and requests (ids, names, methods, URLs).", object(none(), none(), &[]), false),
        t("read_request", "Read one request by id or name. Secrets are masked.", object(json!({"id": {"type": "string"}}), none(), &["id"]), false),
        t("list_environments", "List environments and their variables. Secret values are masked.", object(none(), none(), &[]), false),
        t("lint_collection", "Report leaked secrets, missing tests or docs and similar problems in a collection.", object(json!({"collection": {"type": "string"}}), none(), &["collection"]), false),
        t("create_request", "Create a request in a collection (optionally inside a folder).", object(request_fields.clone(), json!({"collection": {"type": "string"}, "folder": {"type": "string"}}), &["collection", "name", "url"]), true),
        t("edit_request", "Change fields of an existing request. Omitted fields are kept.", object(request_fields, json!({"id": {"type": "string"}}), &["id"]), true),
        t("set_variable", "Set an environment variable, or a global one when no environment is given.", object(json!({"environment": {"type": "string"}, "key": {"type": "string"}, "value": {"type": "string"}}), none(), &["key", "value"]), true),
        t("send_request", "Send a saved request and return status, headers, body and test results.", object(json!({"id": {"type": "string"}, "environment": {"type": "string"}}), none(), &["id"]), true),
        t("run_collection", "Run every request of a collection and return the report.", object(json!({"collection": {"type": "string"}, "environment": {"type": "string"}, "iterations": {"type": "integer"}}), none(), &["collection"]), true),
    ]
}

fn arg<'a>(a: &'a Value, k: &str) -> anyhow::Result<&'a str> {
    a.get(k).and_then(Value::as_str).filter(|s| !s.is_empty()).ok_or_else(|| anyhow::anyhow!("missing argument '{k}'"))
}
fn collection<'a>(ws: &'a Workspace, key: &str) -> anyhow::Result<&'a Collection> {
    ws.collections.iter().find(|c| c.id == key).or_else(|| ws.collections.iter().find(|c| c.name == key)).ok_or_else(|| anyhow::anyhow!("no collection '{key}'"))
}
/// Finds a request by id, then by unique name.
pub fn find_request<'a>(ws: &'a Workspace, key: &str) -> anyhow::Result<(&'a Collection, Id)> {
    for c in &ws.collections { if matches!(c.find(key), Some(Item::Request(_))) { return Ok((c, key.to_owned())); } }
    let mut found = vec![];
    for c in &ws.collections { c.walk(&mut |_, i| if matches!(i, Item::Request(_)) && i.name() == key { found.push((c, i.id().to_owned())); }); }
    anyhow::ensure!(found.len() <= 1, "several requests are named '{key}'; use an id");
    found.pop().ok_or_else(|| anyhow::anyhow!("no request '{key}'"))
}
fn environment<'a>(ws: &'a Workspace, key: &str) -> anyhow::Result<&'a Environment> {
    ws.environments.iter().find(|e| e.id == key || e.name == key).ok_or_else(|| anyhow::anyhow!("no environment '{key}'"))
}
fn with_env(ws: &Workspace, a: &Value) -> anyhow::Result<Workspace> {
    let mut ws = ws.clone();
    if let Ok(k) = arg(a, "environment") { ws.active_env = Some(environment(&ws, k)?.id.clone()); }
    Ok(ws)
}

fn clip(s: String, max: usize) -> String {
    match s.char_indices().nth(max) { Some((i, _)) => format!("{}... [truncated]", &s[..i]), None => s }
}

fn patch(r: &mut Request, a: &Value) {
    let text = |k: &str| a.get(k).and_then(Value::as_str).map(str::to_owned);
    let rows = |k: &str, old: &[KeyValue]| a.get(k).and_then(Value::as_object).map(|o| {
        o.iter().map(|(key, v)| {
            let mut value = v.as_str().map_or_else(|| v.to_string(), str::to_owned);
            // A masked value echoed back means "unchanged".
            if value == "***" { if let Some(prev) = old.iter().find(|x| &x.key == key) { value = prev.value.clone(); } }
            KeyValue::new(key, value)
        }).collect::<Vec<_>>()
    });
    if let Some(v) = text("name") { r.name = v; }
    if let Some(v) = text("method") { r.method = v.to_ascii_uppercase(); }
    if let Some(v) = text("url") {
        match v.split_once('?') {
            Some((base, query)) => { r.url = base.to_owned(); let old = std::mem::take(&mut r.params); r.params = query.split('&').filter(|p| !p.is_empty()).map(|p| { let (k, v) = p.split_once('=').unwrap_or((p, "")); KeyValue::new(k, if v == "***" { old.iter().find(|x| x.key == k).map_or(v, |x| &x.value) } else { v }) }).collect(); }
            None => r.url = v,
        }
    }
    if let Some(v) = rows("params", &r.params) { r.params = v; }
    if let Some(v) = rows("headers", &r.headers) { r.headers = v; }
    if let Some(v) = text("body") {
        let lang = match text("body_lang").as_deref() {
            Some("text") => RawLang::Text, Some("xml") => RawLang::Xml, Some("html") => RawLang::Html, Some("javascript") => RawLang::Javascript,
            Some("json") => RawLang::Json, _ => if v.trim_start().starts_with(['{', '[']) { RawLang::Json } else { RawLang::Text },
        };
        r.body = if v.is_empty() { Body::None } else { Body::Raw { lang, text: v } };
    }
    if let Some(v) = text("pre_request_script") { r.scripts.pre_request = v; }
    if let Some(v) = text("test_script") { r.scripts.post_response = v; }
    if let Some(v) = text("docs") { r.docs = v; }
}

/// The model only ever sees `***` in place of a secret; writing that back would destroy the real value.
fn reject_masks(before: Option<&Request>, after: &Request) -> anyhow::Result<()> {
    let count = |r: &Request| {
        let r = Request { docs: String::new(), ..r.clone() };
        serde_json::to_string(&r).map_or(0, |s| s.matches("***").count())
    };
    anyhow::ensure!(count(after) <= before.map_or(0, count), "'***' stands for a hidden secret and cannot be written; leave that field out or use a {{{{variable}}}}");
    Ok(())
}

/// Applies an edit to an in-memory workspace.
pub fn apply(ws: &mut Workspace, edit: &Edit) -> anyhow::Result<()> {
    match edit {
        Edit::UpsertCollection(c) => match ws.collections.iter_mut().find(|x| x.id == c.id) { Some(x) => *x = (**c).clone(), None => ws.collections.push((**c).clone()) },
        Edit::UpsertRequest { collection, folder, request } => {
            let c = ws.collections.iter_mut().find(|c| &c.id == collection).ok_or_else(|| anyhow::anyhow!("no collection '{collection}'"))?;
            if let Some(Item::Request(r)) = c.find_mut(&request.id) { **r = (**request).clone(); return Ok(()); }
            let item = Item::Request(request.clone());
            match folder {
                Some(f) => match c.find_mut(f) { Some(Item::Folder(d)) => d.items.push(item), _ => anyhow::bail!("no folder '{f}'") },
                None => c.items.push(item),
            }
        }
        Edit::SetVariable { env, key, value } => {
            let vars = match env {
                Some(id) => &mut ws.environments.iter_mut().find(|e| &e.id == id).ok_or_else(|| anyhow::anyhow!("no environment '{id}'"))?.variables,
                None => &mut ws.globals,
            };
            match vars.iter_mut().find(|v| &v.key == key) {
                Some(v) => { v.value = value.clone(); v.enabled = true; }
                None => vars.push(Variable { key: key.clone(), value: value.clone(), ..Default::default() }),
            }
        }
    }
    Ok(())
}

/// Runs a tool and removes credentials from its result or error: both leave the machine.
/// Edits are returned, already applied to `ws`, for the caller to publish or persist.
/// The caller is responsible for approval of tools with `needs_approval`.
pub async fn call(e: &Engine, ws: &mut Workspace, name: &str, a: &Value, cancel: CancellationToken) -> anyhow::Result<(Value, Option<Edit>)> {
    let result = run_tool(e, ws, name, a, cancel).await;
    // Built afterwards, so cookies the call just received are covered too.
    let scrubber = Scrubber::new(e, ws);
    match result {
        Ok((mut v, edit)) => { mask(&mut v); scrubber.value(&mut v); Ok((v, edit)) }
        Err(err) => Err(anyhow::anyhow!(scrubber.text(&format!("{err:#}")))),
    }
}
async fn run_tool(e: &Engine, ws: &mut Workspace, name: &str, a: &Value, cancel: CancellationToken) -> anyhow::Result<(Value, Option<Edit>)> {
    let mut edit = None;
    let out = match name {
        "list_requests" => Value::Array(ws.collections.iter().map(|c| {
            let mut items = vec![];
            c.walk(&mut |path, i| match i {
                Item::Request(r) => items.push(json!({"id": r.id, "name": r.name, "method": r.method, "url": r.url, "folder": path.join("/")})),
                Item::Folder(f) => { let folder = [path, &[f.name.as_str()]].concat().join("/"); items.push(json!({"id": f.id, "folder": folder})) }
            });
            json!({"id": c.id, "name": c.name, "items": items})
        }).collect()),
        "read_request" => {
            let (c, id) = find_request(ws, arg(a, "id")?)?;
            let mut l = c.locate(&id).ok_or_else(|| anyhow::anyhow!("request disappeared"))?;
            // Scrubbed before clipping: a cut could leave part of a secret unrecognised.
            let scrubber = Scrubber::new(e, ws);
            for x in &mut l.request.examples { x.body = clip(scrubber.text(&scrub::body(std::mem::take(&mut x.body))), 2000); }
            let mut v = json!({"collection": c.id, "request": l.request, "effective_auth": l.auth});
            mask(&mut v);
            v
        }
        "list_environments" => {
            let mut v = json!(ws.environments.iter().map(|e| json!({"id": e.id, "name": e.name, "active": ws.active_env.as_ref() == Some(&e.id),
                "variables": e.variables.iter().filter(|v| v.enabled).map(|v| json!({"key": v.key, "value": (if v.secret { "***" } else { &v.value })})).collect::<Vec<_>>()})).collect::<Vec<_>>());
            mask(&mut v);
            v
        }
        "lint_collection" => {
            let c = collection(ws, arg(a, "collection")?)?;
            json!(packet_convert::lint::collection(c).iter().map(|f| json!({"rule": f.rule, "severity": format!("{:?}", f.severity), "message": f.message, "path": f.path})).collect::<Vec<_>>())
        }
        "create_request" => {
            let c = collection(ws, arg(a, "collection")?)?;
            let folder = match arg(a, "folder") {
                Ok(key) => {
                    let mut found = None;
                    c.walk(&mut |_, i| if matches!(i, Item::Folder(_)) && (i.id() == key || i.name() == key) { found.get_or_insert(i.id().to_owned()); });
                    Some(found.ok_or_else(|| anyhow::anyhow!("no folder '{key}'"))?)
                }
                Err(_) => None,
            };
            arg(a, "name")?;
            arg(a, "url")?;
            let mut request = Request::default();
            patch(&mut request, a);
            reject_masks(None, &request)?;
            let id = request.id.clone();
            edit = Some(Edit::UpsertRequest { collection: c.id.clone(), folder, request: Box::new(request) });
            json!({"created": id})
        }
        "edit_request" => {
            let (c, id) = find_request(ws, arg(a, "id")?)?;
            let Some(Item::Request(r)) = c.find(&id) else { anyhow::bail!("request disappeared") };
            let mut request = r.clone();
            patch(&mut request, a);
            reject_masks(Some(r), &request)?;
            edit = Some(Edit::UpsertRequest { collection: c.id.clone(), folder: None, request });
            json!({"updated": id})
        }
        "set_variable" => {
            let env = match arg(a, "environment") { Ok(k) => Some(environment(ws, k)?.id.clone()), Err(_) => None };
            let value = a.get("value").and_then(Value::as_str).ok_or_else(|| anyhow::anyhow!("missing argument 'value'"))?;
            anyhow::ensure!(!value.contains("***"), "'***' stands for a hidden secret and cannot be written");
            edit = Some(Edit::SetVariable { env, key: arg(a, "key")?.to_owned(), value: value.to_owned() });
            json!({"ok": true})
        }
        "send_request" => {
            let run_ws = Arc::new(with_env(ws, a)?);
            let (c, id) = find_request(&run_ws, arg(a, "id")?)?;
            let l = c.locate(&id).ok_or_else(|| anyhow::anyhow!("request disappeared"))?;
            let info = packet_script::Info { request_name: l.request.name.clone(), request_id: id, iteration_count: 1, location: l.path.clone(), ..Default::default() };
            let r = e.send(l, scopes_for(&run_ws, Some(c)), info, run_ws.clone(), cancel).await;
            let mut scrubber = Scrubber::new(e, &run_ws);
            scrubber.add_result(&r);
            let response = r.response.as_ref().map(|x| json!({"status": x.status, "reason": x.reason, "headers": x.headers.iter().map(|h| json!({"key": h.key, "value": h.value})).collect::<Vec<_>>(), "time_ms": x.timings.total_ms, "body": clip(scrubber.text(&scrub::body(x.text())), 20_000)}));
            let mut v = json!({"response": response, "error": r.error, "tests": r.tests});
            scrubber.value(&mut v);
            v
        }
        "run_collection" => {
            let run_ws = Arc::new(with_env(ws, a)?);
            let c = collection(&run_ws, arg(a, "collection")?)?.clone();
            let iterations = a.get("iterations").and_then(Value::as_u64).unwrap_or(1).clamp(1, 1000) as u32;
            let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
            let report = runner::run(e.clone(), run_ws.clone(), c, runner::Options { iterations, save_responses: false, ..Default::default() }, tx, cancel).await?;
            let mut v = serde_json::to_value(report)?;
            if let Some(steps) = v["steps"].as_array_mut() { steps.truncate(100); }
            v
        }
        other => anyhow::bail!("unknown tool '{other}'"),
    };
    if let Some(edit) = &edit { apply(ws, edit)?; }
    Ok((out, edit))
}
