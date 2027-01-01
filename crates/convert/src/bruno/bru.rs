//! `.bru` files: the reader (the writer is in `bru_write`).
pub use super::bru_write::{write_env, write_request, write_root};
use super::{OAUTH_EXTRA, append, auth_key, object, put};
use crate::util::scalar;
use anyhow::{Result, bail};
use serde_json::{Map, Value, json};

pub(super) const METHODS: [&str; 9] = ["get", "post", "put", "delete", "patch", "options", "head", "connect", "trace"];

struct Block<'a> {
    name: &'a str,
    list: bool,
    body: Vec<&'a str>,
}

/// `name {` … `}` (or `[` … `]`) with the closing bracket in the first column, and bare `key: value` lines.
fn blocks<'a>(lines: &[&'a str]) -> Result<Vec<Block<'a>>> {
    let mut out = vec![];
    let mut i = 0;
    while i < lines.len() {
        let line = lines[i].trim_end();
        i += 1;
        if line.is_empty() {
            continue;
        }
        let open = line.strip_suffix('{').map(|n| (n, "}")).or_else(|| line.strip_suffix('[').map(|n| (n, "]")));
        if let Some((name, close)) = open {
            let name = name.trim().trim_end_matches(':');
            let start = i;
            while i < lines.len() && lines[i].trim_end() != close {
                i += 1;
            }
            if i == lines.len() {
                bail!("block `{name}` is not closed (truncated file?)");
            }
            out.push(Block { name, list: close == "]", body: lines[start..i].to_vec() });
            i += 1;
        } else if let Some((name, value)) = line.split_once(':') {
            out.push(Block { name: name.trim(), list: false, body: vec![value.trim()] });
        } else if !line.ends_with("{}") {
            bail!("line {i}: expected a block, found `{}`", line.chars().take(40).collect::<String>());
        }
    }
    Ok(out)
}

fn lines_of(text: &str) -> Vec<&str> {
    text.trim_start_matches('\u{feff}').split('\n').map(|l| l.strip_suffix('\r').unwrap_or(l)).collect()
}

fn dedent(line: &str, n: usize) -> &str {
    let cut = line.bytes().take(n).take_while(|b| *b == b' ').count();
    &line[cut..]
}

fn text_of(b: &Block) -> String {
    b.body.iter().map(|l| dedent(l, 2)).collect::<Vec<_>>().join("\n")
}

struct Pair {
    name: String,
    value: Value,
    enabled: bool,
    description: String,
    content_type: String,
}

impl Pair {
    fn json(&self) -> Value {
        let mut o = json!({ "name": self.name, "value": self.value, "enabled": self.enabled });
        put(&mut o, "description", self.description.as_str());
        put(&mut o, "contentType", self.content_type.as_str());
        o
    }
    fn text(&self) -> String {
        scalar(&self.value)
    }
}

fn split_content_type(value: &str) -> (&str, &str) {
    match value.rsplit_once(" @contentType(") {
        Some((v, t)) if t.ends_with(')') => (v.trim_end(), &t[..t.len() - 1]),
        _ => (value, ""),
    }
}

fn unquote_annotation(arg: &str) -> String {
    let arg = arg.trim();
    if let Some(a) = arg.strip_prefix('\'').and_then(|a| a.strip_suffix('\'')) {
        return a.to_owned();
    }
    let Some(a) = arg.strip_prefix('"').and_then(|a| a.strip_suffix('"')) else { return arg.to_owned() };
    let mut out = String::new();
    let mut chars = a.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('n') => out.push('\n'),
            Some('r') => out.push('\r'),
            Some('t') => out.push('\t'),
            Some(o) => out.push(o),
            None => out.push('\\'),
        }
    }
    out
}

/// `@name` or `@name(...)` alone on a line. A `@` followed by `:` is a local variable instead.
fn annotation_name(t: &str) -> Option<&str> {
    let rest = t.strip_prefix('@')?;
    let end = rest.find(|c: char| !(c.is_alphanumeric() || c == '_' || c == '-')).unwrap_or(rest.len());
    let after = &rest[end..];
    (end > 0 && (after.is_empty() || after.starts_with('('))).then_some(&rest[..end])
}

fn dictionary(lines: &[&str]) -> Vec<Pair> {
    let mut out = vec![];
    let mut description = String::new();
    let mut i = 0;
    while i < lines.len() {
        let raw = lines[i];
        i += 1;
        let t = raw.trim();
        if t.is_empty() {
            continue;
        }
        let indent = raw.len() - raw.trim_start().len();
        if let Some(name) = annotation_name(t) {
            let rest = &t[name.len() + 1..];
            let value = if rest.starts_with("('''") && !(rest.len() >= 7 && rest.ends_with("''')")) {
                let mut body = vec![];
                while i < lines.len() && lines[i].trim() != "''')" {
                    body.push(dedent(lines[i], indent + 2));
                    i += 1;
                }
                i += 1;
                body.join("\n").replace("\\'\\'\\'", "'''")
            } else {
                let arg = rest.strip_prefix('(').and_then(|a| a.strip_suffix(')')).unwrap_or("");
                match arg.strip_prefix("'''").and_then(|a| a.strip_suffix("'''")) {
                    Some(a) => a.to_owned(),
                    None => unquote_annotation(arg),
                }
            };
            if name == "description" {
                description = value;
            }
            continue;
        }
        let (enabled, t) = match t.strip_prefix('~') {
            Some(r) => (false, r),
            None => (true, t),
        };
        let quoted = t.strip_prefix('"').and_then(|r| {
            let mut key = String::new();
            let mut chars = r.char_indices().peekable();
            while let Some((at, c)) = chars.next() {
                match c {
                    '\\' if chars.peek().is_some_and(|x| x.1 == '"') => {
                        chars.next();
                        key.push('"');
                    }
                    '"' => return Some((key, r[at + 1..].trim_start().strip_prefix(':').unwrap_or(""))),
                    c => key.push(c),
                }
            }
            None
        });
        let (name, value) = quoted.unwrap_or_else(|| {
            let (k, v) = t.split_once(':').unwrap_or((t, ""));
            (k.trim().to_owned(), v)
        });
        let value = value.trim();
        let mut content_type = String::new();
        let value = if value == "'''" {
            let mut body = vec![];
            // the closing quotes sit at the pair's own indentation, the content deeper
            let close = format!("{}'''", &raw[..indent]);
            while i < lines.len() && !lines[i].starts_with(&close) {
                body.push(dedent(lines[i], indent + 2));
                i += 1;
            }
            if let Some(end) = lines.get(i) {
                content_type = split_content_type(&format!("x{}", end.trim_start().trim_start_matches('\''))).1.to_owned();
            }
            i += 1;
            Value::String(body.join("\n"))
        } else if value == "[" {
            let mut items = vec![];
            while i < lines.len() && lines[i].trim() != "]" {
                if !lines[i].trim().is_empty() {
                    items.push(Value::String(lines[i].trim().trim_end_matches(',').to_owned()));
                }
                i += 1;
            }
            i += 1;
            Value::Array(items)
        } else {
            let (v, ct) = split_content_type(value);
            content_type = ct.to_owned();
            Value::String(v.to_owned())
        };
        out.push(Pair { name, value, enabled, description: std::mem::take(&mut description), content_type });
    }
    out
}

fn map_of(pairs: &[Pair]) -> Map<String, Value> {
    pairs.iter().map(|p| (p.name.clone(), p.value.clone())).collect()
}
fn rows(pairs: &[Pair]) -> Vec<Value> {
    pairs.iter().map(Pair::json).collect()
}

fn camel(snake: &str) -> String {
    let mut up = false;
    let mut out = String::new();
    for c in snake.chars() {
        if c == '_' {
            up = true;
        } else if up {
            out.extend(c.to_uppercase());
            up = false;
        } else {
            out.push(c);
        }
    }
    out
}

pub(super) const OAUTH1_KEYS: [(&str, &str); 7] = [("consumer_key", "consumerKey"), ("consumer_secret", "consumerSecret"), ("access_token", "accessToken"), ("token_secret", "accessTokenSecret"), ("callback_url", "callbackUrl"), ("signature_method", "signatureMethod"), ("include_body_hash", "includeBodyHash")];

fn auth_block(mode: &str, pairs: &[Pair]) -> Value {
    let mut o = json!({});
    for p in pairs {
        let mut value = p.text();
        let key = match mode {
            "oauth2" => camel(&p.name),
            "oauth1" if p.name == "private_key" => {
                if let Some(path) = value.strip_prefix("@file(").and_then(|v| v.strip_suffix(')')) {
                    value = path.to_owned();
                    put(&mut o, "privateKeyType", "file");
                }
                "privateKey".into()
            }
            "oauth1" => OAUTH1_KEYS.iter().find(|k| k.0 == p.name).map_or(p.name.as_str(), |k| k.1).to_owned(),
            _ => p.name.clone(),
        };
        if matches!(key.as_str(), "pkce" | "autoFetchToken" | "autoRefreshToken" | "includeBodyHash") {
            put(&mut o, &key, value == "true");
        } else {
            put(&mut o, &key, value);
        }
    }
    o
}

/// A request, folder or collection file as a Bruno JSON item. Folder and collection files yield
/// their request defaults under `request`.
pub fn parse(text: &str) -> Result<Value> {
    let lines = lines_of(text);
    let mut item = json!({});
    let mut req = json!({});
    let mut body = json!({});
    let mut auth = json!({});
    let mut examples = vec![];
    let mut mode_seen = None;
    for b in blocks(&lines)? {
        let pairs = || dictionary(&b.body);
        match b.name {
            "meta" => {
                for p in pairs() {
                    match p.name.as_str() {
                        "seq" => put(&mut item, "seq", p.text().parse::<f64>().ok()),
                        "type" => put(&mut item, "type", match p.text().as_str() { "graphql" => "graphql-request", "grpc" => "grpc-request", "ws" => "ws-request", "http" => "http-request", "folder" => "folder", _ => "" }),
                        k @ ("name" | "tags") => put(&mut item, k, p.value),
                        _ => {}
                    }
                }
            }
            m if METHODS.contains(&m) || m == "http" => {
                let d = map_of(&pairs());
                let method = if m == "http" { d.get("method").map(scalar).unwrap_or_default() } else { m.to_ascii_uppercase() };
                put(&mut req, "method", method);
                put(&mut req, "url", d.get("url").cloned().unwrap_or_default());
                put(&mut body, "mode", d.get("body").cloned().unwrap_or_default());
                mode_seen = d.get("auth").map(scalar);
            }
            m @ ("grpc" | "ws") => {
                let d = map_of(&pairs());
                for k in ["url", "method", "methodType", "protoPath"] {
                    put(&mut req, k, d.get(k).cloned().unwrap_or_default());
                }
                put(&mut body, "mode", m);
                mode_seen = d.get("auth").map(scalar);
            }
            "headers" | "metadata" => put(&mut req, "headers", rows(&pairs())),
            "params:query" | "query" | "params:path" => {
                let kind = if b.name == "params:path" { "path" } else { "query" };
                let list = rows(&pairs()).into_iter().map(|mut r| {
                    put(&mut r, "type", kind);
                    r
                });
                append(&mut req, "params", list);
            }
            "auth" => mode_seen = map_of(&pairs()).get("mode").map(scalar),
            n if n.starts_with("auth:oauth2:additional_params:") => {
                let rest = &n["auth:oauth2:additional_params:".len()..];
                let Some((kind, send_in)) = rest.split_once(':') else { continue };
                let Some((key, _)) = OAUTH_EXTRA.iter().find(|x| x.1 == kind) else { continue };
                let oauth = &mut object(&mut auth).expect("object").entry("oauth2").or_insert_with(|| json!({}));
                let extra = object(oauth).map(|o| o.entry("additionalParameters").or_insert_with(|| json!({})));
                if let Some(list) = extra.and_then(object).map(|e| e.entry(*key).or_insert_with(|| json!([])))
                    && let Some(list) = list.as_array_mut()
                {
                    list.extend(rows(&pairs()).into_iter().map(|mut r| {
                        put(&mut r, "sendIn", if send_in == "body" { "body" } else { send_in });
                        r
                    }));
                }
            }
            n if n.starts_with("auth:") => {
                let mode = &n[5..];
                let mut value = auth_block(mode, &pairs());
                let slot = object(&mut auth).expect("object").entry(auth_key(mode)).or_insert_with(|| json!({}));
                if let (Some(v), Some(old)) = (object(&mut value), object(slot)) {
                    old.extend(std::mem::take(v));
                }
            }
            "body" | "body:json" => put(&mut body, "json", text_of(&b)),
            n @ ("body:text" | "body:xml" | "body:sparql") => put(&mut body, &n[5..], text_of(&b)),
            "body:graphql" => {
                let g = object(&mut body).expect("object").entry("graphql").or_insert_with(|| json!({}));
                put(g, "query", text_of(&b));
            }
            "body:graphql:vars" => {
                let g = object(&mut body).expect("object").entry("graphql").or_insert_with(|| json!({}));
                put(g, "variables", text_of(&b));
            }
            "body:form-urlencoded" => put(&mut body, "formUrlEncoded", rows(&pairs())),
            "body:multipart-form" => {
                let list: Vec<Value> = pairs().iter().map(|p| {
                    let mut o = p.json();
                    let file = p.value.as_str().and_then(|v| v.strip_prefix("@file(")).and_then(|v| v.strip_suffix(')'));
                    match (file, object(&mut o)) {
                        (Some(f), Some(m)) => {
                            m.insert("type".into(), "file".into());
                            m.insert("value".into(), f.split('|').filter(|x| !x.is_empty()).collect::<Vec<_>>().into());
                        }
                        (None, Some(m)) => { m.insert("type".into(), "text".into()); }
                        _ => {}
                    }
                    o
                }).collect();
                put(&mut body, "multipartForm", list);
            }
            "body:file" => {
                let list: Vec<Value> = pairs().iter().map(|p| {
                    let v = p.text();
                    let path = v.strip_prefix("@file(").and_then(|v| v.strip_suffix(')')).unwrap_or(&v);
                    json!({ "filePath": path, "contentType": p.content_type, "selected": p.enabled })
                }).collect();
                put(&mut body, "file", list);
            }
            n @ ("body:grpc" | "body:ws") => {
                let d = map_of(&pairs());
                let kind = &n[5..];
                let m = object(&mut body).expect("object").entry(kind).or_insert_with(|| json!([]));
                if let Some(list) = m.as_array_mut() {
                    let mut o = json!({});
                    for k in ["name", "content", "type"] {
                        put(&mut o, k, d.get(k).cloned().unwrap_or_default());
                    }
                    if d.get("selected").is_some_and(|v| scalar(v) == "true") {
                        put(&mut o, "selected", true);
                    }
                    list.push(o);
                }
            }
            n @ ("vars:pre-request" | "vars:post-response" | "vars") => {
                let which = if n == "vars:post-response" { "res" } else { "req" };
                let list: Vec<Value> = pairs().iter().map(|p| {
                    let mut o = p.json();
                    if let Some(local) = p.name.strip_prefix('@') {
                        put(&mut o, "name", local);
                        put(&mut o, "local", true);
                    }
                    o
                }).collect();
                put(object(&mut req).expect("object").entry("vars").or_insert_with(|| json!({})), which, list);
            }
            "assert" => put(&mut req, "assertions", rows(&pairs())),
            n @ ("script:pre-request" | "script:post-response") => {
                let key = if n == "script:pre-request" { "req" } else { "res" };
                put(object(&mut req).expect("object").entry("script").or_insert_with(|| json!({})), key, text_of(&b));
            }
            "tests" => put(&mut req, "tests", text_of(&b)),
            "docs" => put(&mut req, "docs", text_of(&b)),
            "settings" => {
                let mut o = json!({});
                for p in pairs() {
                    let t = p.text();
                    let v = match p.value {
                        Value::Array(a) => Value::Array(a),
                        _ if t == "true" || t == "false" => (t == "true").into(),
                        _ => t.parse::<u64>().map(Value::from).unwrap_or(t.into()),
                    };
                    put(&mut o, &p.name, v);
                }
                put(&mut item, "settings", o);
            }
            "example" => {
                let inner: Vec<&str> = b.body.iter().map(|l| dedent(l, 2)).collect();
                match parse_example(&inner) {
                    Ok(e) => examples.push(e),
                    Err(e) => put(&mut item, "unsupported", vec![Value::String(format!("an example could not be read: {e}"))]),
                }
            }
            other => {
                append(&mut item, "unsupported", [format!("block `{other}` was not imported").into()]);
            }
        }
    }
    if let Some(mode) = mode_seen {
        put(&mut auth, "mode", mode);
    }
    if !auth.as_object().is_some_and(Map::is_empty) {
        put(&mut req, "auth", auth);
    }
    put(&mut req, "body", body);
    put(&mut item, "request", req);
    put(&mut item, "examples", examples);
    Ok(item)
}

fn parse_example(lines: &[&str]) -> Result<Value> {
    let mut out = json!({});
    // top level: `name:`, `description:` (possibly a multiline block), `request: {`, `response: {`
    let mut i = 0;
    while i < lines.len() && !lines[i].trim_end().ends_with('{') {
        let end = if lines[i].trim_end().ends_with("'''") {
            lines[i + 1..].iter().position(|l| l.trim() == "'''").map_or(lines.len(), |p| i + p + 2)
        } else {
            i + 1
        };
        for p in dictionary(&lines[i..end]) {
            put(&mut out, &p.name, p.value);
        }
        i = end;
    }
    for b in blocks(&lines[i..])? {
        let inner: Vec<&str> = b.body.iter().map(|l| dedent(l, 2)).collect();
        let mut o = json!({});
        let mut body = json!({});
        let mut j = 0;
        while j < inner.len() {
            let line = inner[j].trim_end();
            if let Some(name) = line.strip_suffix('{') {
                let name = name.trim().trim_end_matches(':');
                let end = inner[j + 1..].iter().position(|l| l.trim_end() == "}").map(|p| j + 1 + p);
                let Some(end) = end else { bail!("block `{name}` in an example is not closed") };
                let sub = Block { name, list: false, body: inner[j + 1..end].to_vec() };
                match (b.name, name) {
                    (_, "headers") => put(&mut o, "headers", rows(&dictionary(&sub.body))),
                    ("request", "params:query" | "params:path") => {
                        let list = rows(&dictionary(&sub.body)).into_iter().map(|mut r| {
                            put(&mut r, "type", &name[7..]);
                            r
                        });
                        append(&mut o, "params", list);
                    }
                    ("request", "body:json" | "body:text" | "body:xml" | "body:sparql") => put(&mut body, &name[5..], text_of(&sub)),
                    ("request", "body:form-urlencoded") => put(&mut body, "formUrlEncoded", rows(&dictionary(&sub.body))),
                    ("request", "body:graphql") => put(object(&mut body).expect("object").entry("graphql").or_insert_with(|| json!({})), "query", text_of(&sub)),
                    ("response", "status") => {
                        let d = map_of(&dictionary(&sub.body));
                        put(&mut o, "status", d.get("code").and_then(|c| scalar(c).parse::<u64>().ok()));
                        put(&mut o, "statusText", d.get("text").cloned().unwrap_or_default());
                    }
                    ("response", "body") => {
                        let d = map_of(&dictionary(&sub.body));
                        let mut rb = json!({});
                        put(&mut rb, "type", d.get("type").cloned().unwrap_or_default());
                        put(&mut rb, "content", d.get("content").cloned().unwrap_or_default());
                        put(&mut o, "body", rb);
                    }
                    _ => {}
                }
                j = end + 1;
                continue;
            }
            for p in dictionary(&inner[j..=j]) {
                if p.name == "mode" {
                    put(&mut body, "mode", p.value);
                } else {
                    put(&mut o, &p.name, p.value);
                }
            }
            j += 1;
        }
        if b.name == "request" {
            put(&mut o, "body", body);
        }
        put(&mut out, b.name, o);
    }
    Ok(out)
}

/// An environment file.
pub fn parse_env(text: &str) -> Result<Value> {
    let lines = lines_of(text);
    let mut out = json!({});
    let mut vars = vec![];
    for b in blocks(&lines)? {
        match b.name {
            "vars" => vars.extend(rows(&dictionary(&b.body))),
            "vars:secret" => {
                for entry in b.body.iter().flat_map(|l| l.split(',')).map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('@')) {
                    let (enabled, name) = match entry.strip_prefix('~') {
                        Some(n) => (false, n),
                        None => (true, entry),
                    };
                    vars.push(json!({ "name": name, "value": "", "enabled": enabled, "secret": true }));
                }
            }
            "color" => put(&mut out, "color", b.body.first().copied().unwrap_or_default()),
            "extends" if !b.list => put(&mut out, "extends", b.body.first().copied().unwrap_or_default()),
            "extends" => put(&mut out, "extends", b.body.iter().flat_map(|l| l.split(',')).map(|l| unquote_annotation(l.trim())).filter(|l| !l.is_empty()).collect::<Vec<_>>()),
            other => {
                append(&mut out, "unsupported", [format!("block `{other}` was not imported").into()]);
            }
        }
    }
    put(&mut out, "variables", vars);
    Ok(out)
}
