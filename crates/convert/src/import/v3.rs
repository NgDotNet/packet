//! Directory-style YAML collections (`*.request.yaml`, `.resources/definition.yaml`), alone or zipped.
use super::{Imported, collection};
use crate::util::*;
use anyhow::{Result, anyhow, bail};
use packet_core::*;
use indexmap::IndexMap;
use serde_json::Value;
use std::io::Read;

pub fn single(name: &str, v: &Value) -> Result<Imported> {
    let mut w = vec![];
    let kind = s(v, "$kind");
    if kind == "collection" {
        let c = definition(name, v, &mut w);
        w.push("only the collection definition was given; import a zip of the folder to include requests".into());
        return Ok(Imported::one("collection-v3", c, w));
    }
    if !kind.ends_with("-request") {
        bail!("unsupported $kind `{kind}`");
    }
    let r = request(name, v, &mut w);
    let c = Collection { name: name.into(), items: vec![Item::Request(Box::new(r))], ..Default::default() };
    Ok(Imported::one("collection-v3", c, w))
}

fn pairs(v: Option<&Value>) -> Vec<KeyValue> {
    match v {
        Some(Value::Array(a)) => a.iter().map(|x| KeyValue { enabled: !flag(x, "disabled"), key: st(x, "key"), value: st(x, "value"), description: st(x, "description") }).collect(),
        Some(Value::Object(o)) => o.iter().map(|(k, x)| KeyValue::new(k.clone(), scalar(x))).collect(),
        _ => vec![],
    }
}

fn auth_of(v: Option<&Value>, w: &mut Vec<String>) -> Auth {
    let Some(a) = v.filter(|a| a.is_object()) else { return Auth::Inherit };
    let kind = s(a, "type");
    let creds = a.get("credentials").or_else(|| a.get(kind));
    let p: IndexMap<String, String> = pairs(creds).into_iter().map(|k| (k.key, k.value)).collect();
    collection::build_auth(kind, p, w)
}

fn scripts_of(v: &Value) -> Scripts {
    let mut out = Scripts::default();
    for e in arr(v, "scripts") {
        let kind = s(e, "type").to_ascii_lowercase();
        let slot = if kind.contains("before") || kind == "prerequest" { &mut out.pre_request } else { &mut out.post_response };
        if !slot.is_empty() {
            slot.push('\n');
        }
        slot.push_str(s(e, "code"));
    }
    out
}

fn definition(name: &str, v: &Value, w: &mut Vec<String>) -> Collection {
    let vars = pairs(v.get("variables")).into_iter().map(|k| Variable { enabled: k.enabled, key: k.key, initial: k.value.clone(), value: k.value, description: k.description, ..Default::default() }).collect();
    let n = s(v, "name");
    Collection {
        name: if n.is_empty() { name.into() } else { n.into() },
        docs: st(v, "description"),
        auth: match auth_of(v.get("auth"), w) { Auth::Inherit => Auth::None, a => a },
        scripts: scripts_of(v),
        variables: vars,
        ..Default::default()
    }
}

fn request(name: &str, v: &Value, w: &mut Vec<String>) -> Request {
    let kind = s(v, "$kind");
    let n = s(v, "name");
    let mut r = Request { name: if n.is_empty() { name.into() } else { n.into() }, docs: st(v, "description"), ..Default::default() };
    if !s(v, "method").is_empty() {
        r.method = st(v, "method");
    }
    let (url, q) = split_url(s(v, "url"));
    r.url = url;
    r.params = if v.get("queryParams").is_some() { pairs(v.get("queryParams")) } else { q };
    r.path_vars = pairs(v.get("pathVariables"));
    r.headers = pairs(v.get("headers"));
    r.auth = auth_of(v.get("auth"), w);
    r.scripts = scripts_of(v);
    if let Some(b) = v.get("body").filter(|b| !b.is_null()) {
        let content = b.get("content");
        let text = content.map(|c| if c.is_object() || c.is_array() { pretty(c) } else { scalar(c) }).unwrap_or_default();
        r.body = match s(b, "type") {
            "json" => Body::Raw { lang: RawLang::Json, text },
            "xml" => Body::Raw { lang: RawLang::Xml, text },
            "html" => Body::Raw { lang: RawLang::Html, text },
            "javascript" => Body::Raw { lang: RawLang::Javascript, text },
            "text" | "raw" => Body::Raw { lang: RawLang::Text, text },
            "urlencoded" => Body::UrlEncoded { fields: pairs(content) },
            "formdata" => Body::FormData { parts: content.and_then(Value::as_array).map(|a| a.iter().map(|x| FormPart {
                enabled: !flag(x, "disabled"), key: st(x, "key"), value: st(x, "value"), is_file: s(x, "type") == "file",
                files: x.get("src").map(|p| match p { Value::Array(a) => a.iter().map(scalar).collect(), p => vec![scalar(p)] }).unwrap_or_default(),
                content_type: st(x, "contentType"), ..Default::default()
            }).collect()).unwrap_or_default() },
            "graphql" => {
                let g = content.cloned().unwrap_or_default();
                Body::GraphQl { query: st(&g, "query"), variables: g.get("variables").map(|x| if x.is_string() { scalar(x) } else { pretty(x) }).unwrap_or_default(), operation: st(&g, "operationName") }
            }
            "file" | "binary" => Body::Binary { path: text },
            "" | "none" => Body::None,
            other => {
                w.push(format!("{}: unknown body type `{other}` imported as text", r.name));
                Body::Raw { lang: RawLang::Text, text }
            }
        };
    }
    let message = v.pointer("/message/content").or_else(|| v.get("message")).map(|m| if m.is_string() { scalar(m) } else { pretty(m) }).unwrap_or_default();
    match kind {
        "http-request" => {}
        "graphql-request" => {
            if matches!(r.body, Body::None) {
                r.body = Body::GraphQl { query: st(v, "query"), variables: st(v, "variables"), operation: String::new() };
                r.method = "POST".into();
            }
        }
        "websocket-request" => r.protocol = Protocol::WebSocket { message, subprotocols: st(v, "subprotocols") },
        "grpc-request" => {
            r.protocol = Protocol::Grpc { proto_files: vec![], import_paths: vec![], use_reflection: true, method: [s(v, "methodPath"), s(v, "method")].into_iter().find(|m| !m.is_empty()).unwrap_or("").into(), message, metadata: pairs(v.get("metadata")), tls: false };
            r.method = "POST".into();
            w.push(format!("{}: gRPC schema references are not imported; server reflection is assumed", r.name));
        }
        other => w.push(format!("{}: `{other}` is imported as a plain HTTP request; protocol settings are lost", r.name)),
    }
    for k in v.as_object().into_iter().flatten().map(|x| x.0) {
        if !matches!(k.as_str(), "$kind" | "name" | "description" | "method" | "url" | "queryParams" | "pathVariables" | "headers" | "auth" | "scripts" | "body" | "order" | "message" | "metadata" | "methodPath" | "subprotocols" | "query" | "variables") {
            w.push(format!("{}: field `{k}` was not imported", r.name));
        }
    }
    r
}

const MAX_ENTRIES: usize = 10_000;
const MAX_TOTAL: u64 = 128 << 20;
/// Text compresses well, but not this well; beyond it the archive is a bomb.
const MAX_RATIO: u64 = 200;

/// Entries are only read into memory; nothing is extracted to disk.
pub fn zip(name: &str, bytes: &[u8]) -> Result<Imported> {
    let mut z = zip::ZipArchive::new(std::io::Cursor::new(bytes)).map_err(|e| anyhow!("invalid zip: {e}"))?;
    if z.len() > MAX_ENTRIES {
        bail!("zip has too many entries");
    }
    let mut contents = IndexMap::new();
    let mut warnings = vec![];
    let mut total = 0u64;
    let limit = MAX_TOTAL.min((bytes.len() as u64).saturating_mul(MAX_RATIO).max(8 << 20));
    for i in 0..z.len() {
        let f = z.by_index(i).map_err(|e| anyhow!("invalid zip entry: {e}"))?;
        if f.is_dir() {
            continue;
        }
        let path = f.name().map_err(|e| anyhow!("invalid zip entry name: {e}"))?.replace('\\', "/");
        let path = path.strip_prefix("./").unwrap_or(&path).to_owned();
        if path.starts_with("__MACOSX/") || path.ends_with(".DS_Store") || path.split('/').any(|p| p == ".git" || p == "node_modules") {
            continue;
        }
        if path.starts_with('/') || path.split('/').any(|p| p == ".." || p.ends_with(':')) {
            warnings.push(format!("{path}: unsafe path skipped"));
            continue;
        }
        // a symlink entry holds its target, not content
        if f.unix_mode().is_some_and(|m| m & 0o170000 == 0o120000) {
            warnings.push(format!("{path}: symbolic link skipped"));
            continue;
        }
        if path == ".env" || path.ends_with("/.env") {
            contents.insert(path, String::new());
            continue;
        }
        let mut buf = Vec::new();
        f.take(limit - total + 1).read_to_end(&mut buf).map_err(|e| anyhow!("cannot read {path}: {e}"))?;
        total += buf.len() as u64;
        if total > limit {
            bail!("zip contents are too large for the archive (possible zip bomb)");
        }
        match String::from_utf8(buf) {
            Ok(t) => { contents.insert(path, t); }
            Err(_) => warnings.push(format!("{path}: binary file skipped")),
        }
    }
    files(name, contents, warnings).map(|mut i| {
        if i.format == "files" {
            i.format = "zip".into();
        }
        i
    })
}

/// A set of text files, keyed by relative path: a collection folder or several exports.
pub fn files(name: &str, files: IndexMap<String, String>, warnings: Vec<String>) -> Result<Imported> {
    if super::bruno::is_folder(&files) || files.keys().any(|p| p == "workspace.yml" || p.ends_with("/workspace.yml")) {
        return super::bruno::folder(name, &files, warnings);
    }
    if files.keys().any(|p| p.ends_with(".request.yaml") || p.ends_with(".resources/definition.yaml")) {
        return tree(name, &files, warnings);
    }
    let mut out = Imported::new("files");
    out.warnings = warnings;
    for (path, text) in &files {
        match super::import(path, text) {
            Ok(i) => {
                out.collections.extend(i.collections);
                out.environments.extend(i.environments);
                out.globals.extend(i.globals);
                out.warnings.extend(i.warnings);
            }
            Err(e) => out.warnings.push(format!("{path}: {e}")),
        }
    }
    if out.collections.is_empty() && out.environments.is_empty() && out.globals.is_empty() {
        bail!("nothing importable was found");
    }
    Ok(out)
}

struct Node {
    order: f64,
    item: Item,
}

fn tree(name: &str, files: &IndexMap<String, String>, mut w: Vec<String>) -> Result<Imported> {
    // collection roots are directories with a definition of $kind collection
    let mut roots: Vec<String> = vec![];
    let mut docs: IndexMap<String, Value> = IndexMap::new();
    for (p, t) in files {
        if p.ends_with(".yaml") || p.ends_with(".yml") {
            match parse_doc(t) {
                Ok(v) => { docs.insert(p.clone(), v); }
                Err(e) => w.push(format!("{p}: {e}")),
            }
        }
    }
    for (p, v) in &docs {
        if let Some(dir) = p.strip_suffix(".resources/definition.yaml")
            && s(v, "$kind") == "collection"
        {
            roots.push(dir.to_owned());
        }
    }
    if roots.is_empty() {
        roots.push(String::new());
    }
    let mut used = std::collections::HashSet::new();
    let mut collections = vec![];
    for root in &roots {
        let def = format!("{root}.resources/definition.yaml");
        let dir_name = root.trim_end_matches('/').rsplit('/').next().filter(|x| !x.is_empty()).unwrap_or(name).to_owned();
        let mut c = match docs.get(&def) {
            Some(v) => { used.insert(def.clone()); definition(&dir_name, v, &mut w) }
            None => Collection { name: dir_name, ..Default::default() },
        };
        c.items = dir_items(root, &docs, &mut used, &mut w, 0);
        collections.push(c);
    }
    for p in files.keys() {
        if !used.contains(p) {
            w.push(format!("{p}: not imported (examples, messages and other files are not supported)"));
        }
    }
    let mut out = Imported::new("collection-v3");
    out.collections = collections;
    out.warnings = w;
    Ok(out)
}

fn dir_items(dir: &str, docs: &IndexMap<String, Value>, used: &mut std::collections::HashSet<String>, w: &mut Vec<String>, depth: usize) -> Vec<Item> {
    if depth > 32 {
        w.push(format!("{dir}: folders nested too deeply"));
        return vec![];
    }
    let mut nodes = vec![];
    let mut subdirs: indexmap::IndexSet<String> = Default::default();
    for (p, v) in docs {
        let Some(rest) = p.strip_prefix(dir) else { continue };
        match rest.split_once('/') {
            Some((d, _)) if !d.ends_with(".resources") => { subdirs.insert(d.to_owned()); }
            Some(_) => {}
            None => {
                if let Some(n) = rest.strip_suffix(".request.yaml") {
                    used.insert(p.clone());
                    let order = v.get("order").and_then(Value::as_f64).unwrap_or(f64::MAX);
                    nodes.push(Node { order, item: Item::Request(Box::new(request(n, v, w))) });
                }
            }
        }
    }
    for d in subdirs {
        let sub = format!("{dir}{d}/");
        let def = format!("{sub}.resources/definition.yaml");
        let v = docs.get(&def).cloned().unwrap_or_default();
        if docs.contains_key(&def) {
            used.insert(def);
        }
        let items = dir_items(&sub, docs, used, w, depth + 1);
        let n = s(&v, "name");
        let folder = Folder { name: if n.is_empty() { d } else { n.into() }, docs: st(&v, "description"), auth: auth_of(v.get("auth"), w), scripts: scripts_of(&v), items, ..Default::default() };
        nodes.push(Node { order: v.get("order").and_then(Value::as_f64).unwrap_or(f64::MAX), item: Item::Folder(folder) });
    }
    nodes.sort_by(|a, b| a.order.total_cmp(&b.order));
    nodes.into_iter().map(|n| n.item).collect()
}
