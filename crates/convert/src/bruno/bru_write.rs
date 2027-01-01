//! Writer of `.bru` files.
use super::bru::{METHODS, OAUTH1_KEYS};
use super::{OAUTH_EXTRA, auth_key};
use crate::util::{arr, flag, s, scalar};
use serde_json::{Value, json};


fn indent(text: &str, n: usize) -> String {
    let pad = " ".repeat(n);
    text.split('\n').map(|l| format!("{pad}{l}")).collect::<Vec<_>>().join("\n")
}

fn value_text(v: &str) -> String {
    // Bruno trims single-line values, and reads these two forms as something else
    if v.contains(['\n', '\r']) || v != v.trim() || v.starts_with("'''") || v == "[" {
        format!("'''\n{}\n'''", indent(&v.replace("\r\n", "\n"), 2))
    } else {
        v.to_owned()
    }
}

fn key_text(k: &str) -> String {
    let k = k.replace(['\n', '\r'], " ");
    if k.is_empty() || k.contains([':', '"', '{', '}', ' ']) || k.starts_with(['~', '@', '\'']) { format!("\"{}\"", k.replace('"', "\\\"")) } else { k }
}

fn annotation(description: &str) -> String {
    if description.is_empty() {
        String::new()
    } else if description.contains('\n') {
        format!("@description('''\n{}\n''')\n", indent(&description.replace("'''", "\\'\\'\\'"), 2))
    } else if description.contains('\'') {
        format!("@description(\"{}\")\n", description.replace('\\', "\\\\").replace('"', "\\\""))
    } else {
        format!("@description('{description}')\n")
    }
}

fn pair_line(row: &Value, prefix: &str) -> String {
    let off = if row.get("enabled").and_then(Value::as_bool) == Some(false) { "~" } else { "" };
    let mut line = format!("{}{off}{prefix}{}: ", annotation(s(row, "description")), key_text(s(row, "name")));
    match row.get("value") {
        Some(Value::Array(files)) => line.push_str(&format!("@file({})", files.iter().map(scalar).collect::<Vec<_>>().join("|"))),
        v => line.push_str(&value_text(&v.map(scalar).unwrap_or_default())),
    }
    let content_type = s(row, "contentType");
    if !content_type.is_empty() {
        line.push_str(&format!(" @contentType({content_type})"));
    }
    line
}

fn block(out: &mut String, name: &str, lines: &[String]) {
    if !lines.is_empty() {
        out.push_str(&format!("{name} {{\n{}\n}}\n\n", indent(&lines.join("\n"), 2)));
    }
}
fn text_block(out: &mut String, name: &str, text: &str) {
    if !text.is_empty() {
        out.push_str(&format!("{name} {{\n{}\n}}\n\n", indent(&text.replace("\r\n", "\n"), 2)));
    }
}
fn row_block(out: &mut String, name: &str, list: &[Value]) {
    block(out, name, &list.iter().map(|r| pair_line(r, "")).collect::<Vec<_>>());
}
fn kv_block(out: &mut String, name: &str, pairs: &[(&str, String)]) {
    block(out, name, &pairs.iter().map(|(k, v)| format!("{k}: {}", value_text(v))).collect::<Vec<_>>());
}

fn snake(camel: &str) -> String {
    camel.chars().flat_map(|c| if c.is_ascii_uppercase() { vec!['_', c.to_ascii_lowercase()] } else { vec![c] }).collect()
}

fn write_meta(out: &mut String, item: &Value, kind: &str) {
    let mut lines = vec![format!("name: {}", s(item, "name").replace(['\n', '\r'], " "))];
    if !kind.is_empty() {
        lines.push(format!("type: {kind}"));
    }
    if let Some(seq) = item.get("seq").and_then(Value::as_u64) {
        lines.push(format!("seq: {seq}"));
    }
    let tags = arr(item, "tags");
    if !tags.is_empty() {
        lines.push(format!("tags: [\n{}\n]", tags.iter().map(|t| format!("  {}", scalar(t))).collect::<Vec<_>>().join("\n")));
    }
    block(out, "meta", &lines);
}

fn write_auth(out: &mut String, auth: &Value) {
    let mode = s(auth, "mode");
    let Some(o) = auth.get(auth_key(mode)).and_then(Value::as_object) else { return };
    let mut pairs = vec![];
    for (k, v) in o {
        if k == "additionalParameters" || (mode == "oauth1" && k == "privateKeyType") {
            continue;
        }
        let key = match mode {
            "oauth2" => snake(k),
            "oauth1" => OAUTH1_KEYS.iter().find(|x| x.1 == k).map_or_else(|| snake(k), |x| x.0.to_owned()),
            _ => k.clone(),
        };
        let mut value = scalar(v);
        if mode == "oauth1" && k == "privateKey" && o.get("privateKeyType").and_then(Value::as_str) == Some("file") {
            value = format!("@file({value})");
        }
        pairs.push((key, value));
    }
    block(out, &format!("auth:{mode}"), &pairs.iter().map(|(k, v)| format!("{k}: {}", value_text(v))).collect::<Vec<_>>());
    for (key, name) in OAUTH_EXTRA {
        let list = o.get("additionalParameters").map(|a| arr(a, key)).unwrap_or_default();
        for send_in in ["headers", "queryparams", "body"] {
            let rows: Vec<Value> = list.iter().filter(|r| s(r, "sendIn") == send_in).cloned().collect();
            row_block(out, &format!("auth:oauth2:additional_params:{name}:{send_in}"), &rows);
        }
    }
}

fn write_defaults(out: &mut String, req: &Value) {
    for (which, name) in [("req", "vars:pre-request"), ("res", "vars:post-response")] {
        let list = req.get("vars").map(|v| arr(v, which)).unwrap_or_default();
        block(out, name, &list.iter().map(|r| pair_line(r, if flag(r, "local") { "@" } else { "" })).collect::<Vec<_>>());
    }
}
fn write_scripts(out: &mut String, req: &Value) {
    let script = &req["script"];
    text_block(out, "script:pre-request", s(script, "req"));
    text_block(out, "script:post-response", s(script, "res"));
    text_block(out, "tests", s(req, "tests"));
}

/// `folder.bru` or `collection.bru`.
pub fn write_root(root: &Value, meta: Option<&Value>) -> String {
    let mut out = String::new();
    if let Some(m) = meta {
        write_meta(&mut out, m, "");
    }
    let req = &root["request"];
    row_block(&mut out, "headers", arr(req, "headers"));
    let mode = s(&req["auth"], "mode");
    if !mode.is_empty() {
        kv_block(&mut out, "auth", &[("mode", mode.into())]);
        write_auth(&mut out, &req["auth"]);
    }
    write_defaults(&mut out, req);
    write_scripts(&mut out, req);
    text_block(&mut out, "docs", s(root, "docs"));
    finish(out)
}

fn finish(mut out: String) -> String {
    out.truncate(out.trim_end_matches('\n').len());
    out.push('\n');
    out
}

/// A request file from a Bruno JSON item.
pub fn write_request(item: &Value) -> String {
    let mut out = String::new();
    let kind = match s(item, "type") { "graphql-request" => "graphql", "grpc-request" => "grpc", "ws-request" => "ws", _ => "http" };
    write_meta(&mut out, item, kind);
    let req = &item["request"];
    let body = &req["body"];
    let mode = s(body, "mode");
    let auth_mode = match s(&req["auth"], "mode") { "" => "none", m => m };
    let url = value_text(s(req, "url"));
    match kind {
        "grpc" | "ws" => {
            let mut pairs = vec![("url", s(req, "url").to_owned())];
            for k in ["method", "methodType", "protoPath"] {
                if !s(req, k).is_empty() {
                    pairs.push((k, s(req, k).to_owned()));
                }
            }
            pairs.push(("body", kind.into()));
            pairs.push(("auth", auth_mode.into()));
            kv_block(&mut out, kind, &pairs);
        }
        _ => {
            let method = match s(req, "method") { "" => "GET", m => m };
            let lower = method.to_ascii_lowercase();
            let (name, mut lines) = if METHODS.contains(&lower.as_str()) && method == lower.to_ascii_uppercase() { (lower, vec![]) } else { ("http".to_owned(), vec![format!("method: {method}")]) };
            lines.push(format!("url: {url}"));
            lines.push(format!("body: {}", if mode.is_empty() { "none" } else { mode }));
            lines.push(format!("auth: {auth_mode}"));
            block(&mut out, &name, &lines);
        }
    }
    for (kind_of, name) in [("query", "params:query"), ("path", "params:path")] {
        let list: Vec<Value> = arr(req, "params").iter().filter(|p| s(p, "type") == kind_of).cloned().collect();
        row_block(&mut out, name, &list);
    }
    row_block(&mut out, if kind == "grpc" { "metadata" } else { "headers" }, arr(req, "headers"));
    write_auth(&mut out, &req["auth"]);
    for k in ["json", "text", "xml", "sparql"] {
        text_block(&mut out, &format!("body:{k}"), s(body, k));
    }
    text_block(&mut out, "body:graphql", s(&body["graphql"], "query"));
    text_block(&mut out, "body:graphql:vars", s(&body["graphql"], "variables"));
    row_block(&mut out, "body:form-urlencoded", arr(body, "formUrlEncoded"));
    row_block(&mut out, "body:multipart-form", arr(body, "multipartForm"));
    let files: Vec<String> = arr(body, "file").iter().map(|f| {
        let ct = s(f, "contentType");
        format!("{}file: @file({}){}", if flag(f, "selected") { "" } else { "~" }, s(f, "filePath"), if ct.is_empty() { String::new() } else { format!(" @contentType({ct})") })
    }).collect();
    block(&mut out, "body:file", &files);
    for which in ["grpc", "ws"] {
        for m in arr(body, which) {
            let mut lines = vec![format!("name: {}", value_text(s(m, "name")))];
            if !s(m, "type").is_empty() {
                lines.push(format!("type: {}", s(m, "type")));
            }
            if flag(m, "selected") {
                lines.push("selected: true".into());
            }
            lines.push(format!("content: '''\n{}\n'''", indent(s(m, "content"), 2)));
            block(&mut out, &format!("body:{which}"), &lines);
        }
    }
    write_defaults(&mut out, req);
    row_block(&mut out, "assert", arr(req, "assertions"));
    write_scripts(&mut out, req);
    if let Some(settings) = item["settings"].as_object() {
        let lines: Vec<String> = settings.iter().map(|(k, v)| match v {
            Value::Array(a) => format!("{k}: [\n{}\n]", a.iter().map(|x| format!("  {}", scalar(x))).collect::<Vec<_>>().join("\n")),
            v => format!("{k}: {}", scalar(v)),
        }).collect();
        block(&mut out, "settings", &lines);
    }
    text_block(&mut out, "docs", s(req, "docs"));
    for e in arr(item, "examples") {
        block(&mut out, "example", &[write_example(e)]);
    }
    finish(out)
}

fn write_example(e: &Value) -> String {
    let mut out = format!("name: {}\n", s(e, "name").replace(['\n', '\r'], " "));
    if !s(e, "description").is_empty() {
        out.push_str(&format!("description: {}\n", value_text(s(e, "description"))));
    }
    let req = &e["request"];
    let body = &req["body"];
    let mut inner = vec![format!("url: {}", value_text(s(req, "url"))), format!("method: {}", s(req, "method"))];
    if !s(body, "mode").is_empty() {
        inner.push(format!("mode: {}", s(body, "mode")));
    }
    let nested = |name: &str, text: &str| format!("{name}: {{\n{}\n}}", indent(text, 2));
    let row_lines = |list: &[Value]| list.iter().map(|r| pair_line(r, "")).collect::<Vec<_>>().join("\n");
    for (kind, name) in [("query", "params:query"), ("path", "params:path")] {
        let list: Vec<Value> = arr(req, "params").iter().filter(|p| s(p, "type") == kind).cloned().collect();
        if !list.is_empty() {
            inner.push(nested(name, &row_lines(&list)));
        }
    }
    if !arr(req, "headers").is_empty() {
        inner.push(nested("headers", &row_lines(arr(req, "headers"))));
    }
    for k in ["json", "text", "xml", "sparql"] {
        if !s(body, k).is_empty() {
            inner.push(nested(&format!("body:{k}"), s(body, k)));
        }
    }
    if !arr(body, "formUrlEncoded").is_empty() {
        inner.push(nested("body:form-urlencoded", &row_lines(arr(body, "formUrlEncoded"))));
    }
    out.push_str(&format!("\n{}\n", nested("request", &inner.join("\n"))));
    let res = &e["response"];
    let mut inner = vec![];
    if !arr(res, "headers").is_empty() {
        inner.push(nested("headers", &row_lines(arr(res, "headers"))));
    }
    let status = res.get("status").map(scalar).unwrap_or_default();
    if !status.is_empty() {
        inner.push(nested("status", &format!("code: {status}\ntext: {}", s(res, "statusText"))));
    }
    let content = res["body"].get("content").map(scalar).unwrap_or_default();
    if !content.is_empty() {
        inner.push(nested("body", &format!("type: {}\ncontent: '''\n{}\n'''", s(&res["body"], "type"), indent(&content, 2))));
    }
    if !inner.is_empty() {
        out.push_str(&format!("\n{}\n", nested("response", &inner.join("\n"))));
    }
    out.trim_end().to_owned()
}

/// An environment file.
pub fn write_env(env: &Value) -> String {
    let mut out = String::new();
    match env.get("extends") {
        Some(Value::String(e)) if !e.is_empty() => out.push_str(&format!("extends: {e}\n")),
        _ => {}
    }
    let (secret, plain): (Vec<&Value>, Vec<&Value>) = arr(env, "variables").iter().partition(|v| flag(v, "secret"));
    block(&mut out, "vars", &plain.iter().map(|r| pair_line(r, "")).collect::<Vec<_>>());
    if !secret.is_empty() {
        let names: Vec<String> = secret.iter().map(|r| format!("{}{}", if r["enabled"] == json!(false) { "~" } else { "" }, s(r, "name"))).collect();
        out.push_str(&format!("vars:secret [\n{}\n]\n", indent(&names.join(",\n"), 2)));
    }
    if !s(env, "color").is_empty() {
        out.push_str(&format!("color: {}\n", s(env, "color")));
    }
    finish(out)
}
