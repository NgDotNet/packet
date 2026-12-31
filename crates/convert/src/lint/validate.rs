//! Responses and collections against an OpenAPI description.
use super::{Finding, Severity, finding, ptr};
use crate::import::Spec;
use crate::util::*;
use anyhow::{Result, anyhow, bail};
use packet_core::*;
use serde_json::{Map, Value, json};
use std::collections::HashSet;

const METHODS: [&str; 8] = ["get", "put", "post", "delete", "options", "head", "patch", "trace"];

fn path_of(url: &str) -> String {
    let u = url.split(['?', '#']).next().unwrap_or("");
    if let Some((_, rest)) = u.split_once("://") {
        return rest.find('/').map_or("/".into(), |i| rest[i..].to_owned());
    }
    match u.strip_prefix("{{").and_then(|r| r.split_once("}}")) {
        Some((_, tail)) => tail.to_owned(),
        None if u.starts_with('/') => u.to_owned(),
        None => u.find('/').map_or("/".into(), |i| u[i..].to_owned()),
    }
}

fn base_paths(doc: &Value) -> Vec<String> {
    let mut out: Vec<String> = arr(doc, "servers").iter().map(|x| path_of(&st(x, "url")).trim_end_matches('/').to_owned()).collect();
    out.push(s(doc, "basePath").trim_end_matches('/').to_owned());
    out.push(String::new());
    out
}

fn segment_matches(template: &str, seg: &str) -> bool {
    if template.contains('{') {
        return !seg.is_empty();
    }
    // request-side placeholders stand for anything
    template == seg
}

/// Best matching path template: the one with the fewest parameters.
fn find_path<'a>(doc: &'a Value, url: &str) -> Option<(&'a String, &'a Value)> {
    let path = path_of(url);
    let mut best: Option<(usize, &String, &Value)> = None;
    for base in base_paths(doc) {
        let Some(rest) = path.strip_prefix(&base) else { continue };
        let want: Vec<&str> = rest.trim_matches('/').split('/').collect();
        for (t, item) in obj(doc, "paths") {
            let have: Vec<&str> = t.trim_matches('/').split('/').collect();
            let ok = have.len() == want.len() && have.iter().zip(&want).all(|(h, w)| segment_matches(h, w) || ((w.starts_with(':') || w.starts_with("{{")) && h.contains('{')));
            if ok {
                let params = t.matches('{').count();
                if best.is_none_or(|b| params < b.0) {
                    best = Some((params, t, item));
                }
            }
        }
        if best.is_some() {
            break;
        }
    }
    best.map(|b| (b.1, b.2))
}

/// 3.0 `nullable` expressed as a type the validator understands.
fn normalise(v: &mut Value) {
    match v {
        Value::Object(o) => {
            if o.get("nullable") == Some(&Value::Bool(true)) {
                if let Some(Value::String(t)) = o.get("type").cloned() {
                    o.insert("type".into(), json!([t, "null"]));
                    if let Some(Value::Array(e)) = o.get_mut("enum") {
                        e.push(Value::Null);
                    }
                } else if o.contains_key("$ref") || o.contains_key("allOf") {
                    let inner = Value::Object(std::mem::take(o).into_iter().filter(|x| x.0 != "nullable").collect());
                    o.insert("anyOf".into(), json!([inner, { "type": "null" }]));
                }
            }
            o.values_mut().for_each(normalise);
        }
        Value::Array(a) => a.iter_mut().for_each(normalise),
        _ => {}
    }
}

/// `$ref`/combinator cycles that never consume input would recurse forever.
fn has_ref_loop<'a>(root: &'a Value, v: &'a Value, stack: &mut Vec<*const Value>, done: &mut HashSet<*const Value>) -> bool {
    let p = v as *const Value;
    if done.contains(&p) {
        return false;
    }
    if stack.contains(&p) || stack.len() > 64 {
        return true;
    }
    stack.push(p);
    let mut next: Vec<&Value> = vec![];
    if let Some(r) = v.get("$ref").and_then(Value::as_str).and_then(|r| r.strip_prefix('#')) {
        next.extend(root.pointer(r));
    }
    for k in ["allOf", "anyOf", "oneOf"] {
        next.extend(arr(v, k));
    }
    next.extend(v.get("not"));
    let looped = next.into_iter().any(|n| has_ref_loop(root, n, stack, done));
    stack.pop();
    done.insert(p);
    looped
}

fn check_body(doc: &Value, schema: &Value, instance: &Value, out: &mut Vec<Finding>) {
    let mut root = Map::new();
    root.insert("allOf".into(), json!([schema]));
    for k in ["components", "definitions"] {
        if let Some(v) = doc.get(k) {
            root.insert(k.into(), v.clone());
        }
    }
    let mut root = Value::Object(root);
    let v31 = s(doc, "openapi").starts_with("3.1");
    if !v31 {
        normalise(&mut root);
    }
    // only schemas reachable from the one being checked matter
    let mut done = HashSet::new();
    let mut seen = HashSet::new();
    let mut queue = vec![&root["allOf"][0]];
    while let Some(node) = queue.pop() {
        if !seen.insert(node as *const Value) {
            continue;
        }
        if has_ref_loop(&root, node, &mut vec![], &mut done) {
            out.push(finding("schema", Severity::Warning, "body not checked: the schema has a circular $ref", ""));
            return;
        }
        if let Some(r) = node.get("$ref").and_then(Value::as_str).and_then(|r| r.strip_prefix('#')) {
            queue.extend(root.pointer(r));
        }
        match node {
            Value::Object(o) => queue.extend(o.values()),
            Value::Array(a) => queue.extend(a),
            _ => {}
        }
    }
    let draft = if v31 { jsonschema::Draft::Draft202012 } else { jsonschema::Draft::Draft4 };
    match jsonschema::options().with_draft(draft).build(&root) {
        Err(e) => out.push(finding("schema", Severity::Warning, format!("body not checked: {e}"), "")),
        Ok(v) => {
            for e in v.iter_errors(instance).take(50) {
                let at = e.instance_path().to_string();
                // the message of a type error quotes the value, which may be sensitive
                let msg: String = e.to_string().chars().take(200).collect();
                out.push(finding("response-schema", Severity::Error, msg, format!("body{at}")));
            }
        }
    }
}

/// Collection vs. spec drift, and response body vs. schema.
pub fn validate_response(spec: &str, method: &str, url: &str, r: &Response) -> Result<Vec<Finding>> {
    let doc = parse_doc(spec)?;
    if doc.get("paths").is_none() {
        bail!("the specification has no paths");
    }
    let resolver = Spec::new(&doc);
    let method = method.to_ascii_lowercase();
    let mut out = vec![];
    let Some((template, item)) = find_path(&doc, url) else {
        return Ok(vec![finding("undocumented-path", Severity::Error, "the URL does not match any path in the specification", "/paths")]);
    };
    let base = ptr("/paths", template);
    let item = resolver.deref(item).ok_or_else(|| anyhow!("path item cannot be resolved"))?;
    let Some(op) = item.get(&method).filter(|_| METHODS.contains(&method.as_str())) else {
        return Ok(vec![finding("undocumented-method", Severity::Error, format!("{} is not defined for this path", method.to_ascii_uppercase()), base)]);
    };
    let responses = ptr(&ptr(&base, &method), "responses");
    let status = r.status.to_string();
    let class = format!("{}XX", r.status / 100);
    let found = [status.as_str(), &class, "default"].into_iter().find_map(|k: &str| op.pointer(&ptr("/responses", k)).map(|v| (k.to_owned(), v)));
    let Some((key, resp)) = found else {
        return Ok(vec![finding("undocumented-status", Severity::Error, format!("status {status} is not documented"), responses)]);
    };
    let at = ptr(&responses, &key);
    let Some(resp) = resolver.deref(resp) else {
        return Ok(vec![finding("invalid-ref", Severity::Warning, "response definition cannot be resolved", at)]);
    };
    for (name, def) in obj(resp, "headers") {
        let required = resolver.deref(def).is_some_and(|d| flag(d, "required"));
        if required && r.header(name).is_none() {
            out.push(finding("missing-header", Severity::Error, format!("required header `{name}` is missing"), at.clone()));
        }
    }
    let mime = r.header("content-type").unwrap_or("").split(';').next().unwrap_or("").trim().to_ascii_lowercase();
    let schema = if doc.get("swagger").is_some() {
        resp.get("schema")
    } else {
        match resp.get("content").and_then(Value::as_object) {
            None => None,
            Some(content) if r.body.is_empty() => content.values().next().and_then(|m| m.get("schema")).filter(|_| method != "head"),
            Some(content) => {
                let major = format!("{}/*", mime.split('/').next().unwrap_or(""));
                let m = content.iter().find(|(k, _)| k.split(';').next().unwrap_or("").trim().eq_ignore_ascii_case(&mime)).or_else(|| content.iter().find(|(k, _)| **k == major || *k == "*/*"));
                match m {
                    Some((_, m)) => m.get("schema"),
                    None => {
                        out.push(finding("content-type", Severity::Error, format!("content type `{mime}` is not documented"), at.clone()));
                        None
                    }
                }
            }
        }
    };
    let Some(schema) = schema else { return Ok(out) };
    if method == "head" {
        return Ok(out);
    }
    if r.truncated {
        out.push(finding("schema", Severity::Info, "body was truncated and not checked", at));
        return Ok(out);
    }
    let instance = if mime.is_empty() || mime.contains("json") {
        match serde_json::from_slice::<Value>(&r.body) {
            Ok(v) => v,
            Err(e) => {
                out.push(finding("response-json", Severity::Error, format!("body is not valid JSON: {e}"), "body"));
                return Ok(out);
            }
        }
    } else if resolver.deref(schema).is_some_and(|s| s["type"] == "string") {
        Value::String(r.text())
    } else {
        return Ok(out);
    };
    check_body(&doc, schema, &instance, &mut out);
    Ok(out)
}

/// Requests missing from the specification, and operations missing from the collection.
pub fn drift(spec: &str, c: &Collection) -> Result<Vec<Finding>> {
    let doc = parse_doc(spec)?;
    if doc.get("paths").is_none() {
        bail!("the specification has no paths");
    }
    let mut out = vec![];
    let mut covered = HashSet::new();
    c.walk(&mut |_, i| {
        let Item::Request(r) = i else { return };
        if !matches!(r.protocol, Protocol::Http) {
            return;
        }
        let m = r.method.to_ascii_lowercase();
        match find_path(&doc, &r.url) {
            Some((t, item)) if item.get(&m).is_some() || item.get("$ref").is_some() => {
                covered.insert((t.clone(), m));
            }
            _ => out.push(finding("not-in-spec", Severity::Warning, format!("`{}` ({} {}) is not in the specification", r.name, r.method, path_of(&r.url)), r.id.clone())),
        }
    });
    for (t, item) in obj(&doc, "paths") {
        for m in METHODS {
            if item.get(m).is_some() && !covered.contains(&(t.clone(), m.to_owned())) {
                out.push(finding("not-in-collection", Severity::Info, format!("{} {t} has no request", m.to_ascii_uppercase()), ptr(&ptr("/paths", t), m)));
            }
        }
    }
    Ok(out)
}
