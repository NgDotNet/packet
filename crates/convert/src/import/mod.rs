use crate::util::*;
use anyhow::{Result, anyhow, bail};
use packet_core::*;
use serde_json::Value;

mod curl;
mod graphql;
mod har;
mod httpfile;
mod openapi;
pub mod bruno;
pub mod insomnia;
mod collection;
mod proto;
mod raml;
mod v3;
mod wsdl;
pub(crate) mod xml;

pub use openapi::{FolderStrategy, OpenApiOptions};
pub(crate) use openapi::{Spec, templated};

#[derive(Clone, Debug, Default)]
pub struct Imported { pub format: String, pub collections: Vec<Collection>, pub environments: Vec<Environment>, pub globals: Vec<Variable>, pub warnings: Vec<String> }

impl Imported {
    fn new(format: &str) -> Self {
        Self { format: format.into(), ..Default::default() }
    }
    fn one(format: &str, c: Collection, warnings: Vec<String>) -> Self {
        Self { format: format.into(), collections: vec![c], warnings, ..Default::default() }
    }
}

fn stem(file_name: &str) -> String {
    let base = file_name.rsplit(['/', '\\']).next().unwrap_or(file_name);
    let s = base.rsplit_once('.').map_or(base, |x| x.0);
    if s.is_empty() { "Imported".into() } else { s.into() }
}

/// Detects the format from content (cURL, collection v1/v2.0/v2.1, environment/globals, data dump, OpenAPI 2/3.x, HAR, GraphQL SDL, WSDL, RAML, .proto, .http) and converts.
pub fn import(file_name: &str, text: &str) -> Result<Imported> {
    detect(file_name, text).map(settle)
}

fn detect(file_name: &str, text: &str) -> Result<Imported> {
    if text.len() > MAX_INPUT {
        bail!("input is larger than {} MiB", MAX_INPUT >> 20);
    }
    let text = text.trim_start_matches('\u{feff}');
    let t = text.trim();
    if t.is_empty() {
        bail!("nothing to import: the input is empty");
    }
    let lower = file_name.to_ascii_lowercase();
    let ext = lower.rsplit_once('.').map_or("", |x| x.1);
    let name = stem(file_name);
    if curl::looks_like(t) {
        return curl::import(t);
    }
    match ext {
        "proto" => return proto::import(file_name, text),
        "http" | "rest" => return httpfile::import(&name, text),
        "graphql" | "gql" | "graphqls" => return graphql::import(&name, text),
        "raml" => return raml::import(&name, text),
        _ => {}
    }
    if t.starts_with("#%RAML") {
        return raml::import(&name, text);
    }
    if t.starts_with('<') {
        return wsdl::import(&name, text);
    }
    if lower.ends_with(".request.yaml") || lower.ends_with(".request.yml") {
        return v3::single(&name, &parse_doc(text)?);
    }
    if ext == "bru" || looks_like_bru(t) {
        return bruno::bru_file(&name, text);
    }
    let json_like = t.starts_with('{') || t.starts_with('[');
    let openapi_like = t.lines().any(|l| l.starts_with("openapi:") || l.starts_with("swagger:") || l.starts_with("$kind:"));
    if json_like || openapi_like || matches!(ext, "json" | "yaml" | "yml" | "har") {
        return structured(&name, &parse_doc(text)?);
    }
    if proto::looks_like(t) {
        return proto::import(file_name, text);
    }
    if graphql::looks_like(t) {
        return graphql::import(&name, text);
    }
    if httpfile::looks_like(t) {
        return httpfile::import(&name, text);
    }
    match parse_doc(text) {
        Ok(v) if v.is_object() => structured(&name, &v),
        _ => Err(anyhow!("unrecognised format: expected cURL, a collection, environment, OpenAPI, HAR, GraphQL, WSDL, RAML, .proto or .http")),
    }
}

fn looks_like_bru(t: &str) -> bool {
    let first = t.lines().next().unwrap_or("").trim_end();
    matches!(first, "meta {" | "vars {" | "vars:secret [")
}

const MAX_DIR_ENTRIES: usize = 10_000;
const MAX_DIR_BYTES: u64 = 128 << 20;

/// Imports a folder on disk: a Bruno or OpenCollection collection or workspace, or a folder of exports.
/// Symlinks are not followed and version-control and dependency folders are skipped.
pub fn import_dir(path: &std::path::Path) -> Result<Imported> {
    let name = path.file_name().map_or_else(|| "Imported".into(), |n| n.to_string_lossy().into_owned());
    let mut files = indexmap::IndexMap::new();
    let mut warnings = vec![];
    let (mut count, mut total) = (0usize, 0u64);
    let mut stack = vec![(path.to_path_buf(), String::new(), 0usize)];
    while let Some((dir, prefix, depth)) = stack.pop() {
        let mut entries: Vec<_> = std::fs::read_dir(&dir)?.collect::<std::io::Result<_>>()?;
        entries.sort_by_key(std::fs::DirEntry::file_name);
        for e in entries {
            count += 1;
            if count > MAX_DIR_ENTRIES {
                bail!("the folder has more than {MAX_DIR_ENTRIES} entries");
            }
            let file = e.file_name().to_string_lossy().into_owned();
            let kind = e.file_type()?;
            if matches!(file.as_str(), ".git" | "node_modules" | ".DS_Store") {
                continue;
            }
            if kind.is_symlink() {
                warnings.push(format!("{prefix}{file}: symbolic link skipped"));
            } else if kind.is_dir() {
                if depth < 40 {
                    stack.push((e.path(), format!("{prefix}{file}/"), depth + 1));
                } else {
                    warnings.push(format!("{prefix}{file}: folders nested too deeply"));
                }
            } else if kind.is_file() {
                total += e.metadata()?.len();
                if total > MAX_DIR_BYTES {
                    bail!("the folder holds more than {} MiB", MAX_DIR_BYTES >> 20);
                }
                // secrets in `.env` are never read into an import
                if file == ".env" {
                    files.insert(format!("{prefix}{file}"), String::new());
                    continue;
                }
                match String::from_utf8(std::fs::read(e.path())?) {
                    Ok(t) => { files.insert(format!("{prefix}{file}"), t); }
                    Err(_) => warnings.push(format!("{prefix}{file}: binary file skipped")),
                }
            }
        }
    }
    v3::files(&name, files, warnings).map(settle)
}

/// Like [`import`], but also accepts a zip archive (collection directory, or several exports).
pub fn import_bytes(file_name: &str, bytes: &[u8]) -> Result<Imported> {
    if bytes.starts_with(b"PK\x03\x04") {
        return v3::zip(&stem(file_name), bytes).map(settle);
    }
    let text = std::str::from_utf8(bytes).map_err(|_| anyhow!("the file is not UTF-8 text"))?;
    import(file_name, text)
}

/// What every import gets: nothing in it acts on its own, and every id is unique.
pub fn settle(mut imported: Imported) -> Imported {
    fn auth(a: &mut Auth, fetched: &mut bool) {
        if let Auth::OAuth2 { config } = a {
            *fetched |= std::mem::replace(&mut config.auto_fetch, false);
        }
    }
    fn unique(id: &mut Id, seen: &mut std::collections::HashSet<Id>) -> bool {
        if !id.is_empty() && seen.insert(id.clone()) {
            return false;
        }
        *id = new_id();
        seen.insert(id.clone());
        true
    }
    fn walk(items: &mut [Item], seen: &mut std::collections::HashSet<Id>, fetched: &mut bool) {
        for item in items {
            match item {
                Item::Folder(f) => {
                    unique(&mut f.id, seen);
                    auth(&mut f.auth, fetched);
                    walk(&mut f.items, seen, fetched);
                }
                Item::Request(r) => {
                    unique(&mut r.id, seen);
                    auth(&mut r.auth, fetched);
                }
            }
        }
    }
    let mut seen = Default::default();
    let mut fetched = false;
    for c in &mut imported.collections {
        unique(&mut c.id, &mut seen);
        c.spec = None;
        auth(&mut c.auth, &mut fetched);
        walk(&mut c.items, &mut seen, &mut fetched);
        // `extends` points at these; only repeated ids are replaced
        for e in &mut c.environments {
            unique(&mut e.id, &mut seen);
        }
    }
    for e in &mut imported.environments {
        unique(&mut e.id, &mut seen);
    }
    if fetched {
        imported.warnings.push("OAuth 2.0: automatic token fetching is off for imported requests; check the URLs, then enable it".into());
    }
    imported
}

fn structured(name: &str, v: &Value) -> Result<Imported> {
    if v.get("openapi").is_some() || v.get("swagger").is_some() {
        return openapi::import(name, v, &OpenApiOptions::default());
    }
    if v.get("swaggerVersion").is_some() {
        bail!("Swagger 1.x is not supported; convert it to Swagger 2 or OpenAPI 3 first");
    }
    if v.get("$kind").is_some() {
        return v3::single(name, v);
    }
    if insomnia::looks_like(v) {
        return insomnia::import(name, v);
    }
    if v.get("opencollection").is_some() || bruno::looks_like_oc_item(v) {
        return bruno::opencollection(name, v);
    }
    if s(&v["info"], "type") == "bruno-environment" || v.as_array().is_some_and(|a| a.iter().any(|e| s(&e["info"], "type") == "bruno-environment")) {
        return bruno::environment_export(v);
    }
    if v.get("items").is_some_and(Value::is_array) && v.get("name").is_some() && v.get("version").is_some() {
        return bruno::json(v);
    }
    // an environment exported on its own has no marker
    if v.get("variables").is_some_and(Value::is_array) && v.get("name").is_some() && v.get("item").is_none() && arr(v, "variables").iter().any(|x| x.get("enabled").is_some() && x.get("name").is_some()) {
        return bruno::environment_export(v);
    }
    if v.pointer("/log/entries").is_some() {
        return har::import(name, v);
    }
    collection::import(name, v)
}

/// OpenAPI/Swagger import with explicit options.
pub fn openapi_with(file_name: &str, text: &str, options: &OpenApiOptions) -> Result<Imported> {
    openapi::import(&stem(file_name), &parse_doc(text)?, options).map(settle)
}

/// Converts one cURL command; extra commands and ignored flags are reported by [`import`].
pub fn curl(cmd: &str) -> Result<Request> {
    let (mut reqs, _) = curl::parse(cmd)?;
    if reqs.is_empty() {
        bail!("no URL found in the cURL command");
    }
    Ok(reqs.remove(0))
}
