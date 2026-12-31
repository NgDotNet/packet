use crate::util::*;
use anyhow::{Result, anyhow, bail};
use packet_core::*;
use serde_json::Value;

mod curl;
mod graphql;
mod har;
mod httpfile;
mod openapi;
mod collection;
mod proto;
mod raml;
mod v3;
mod wsdl;
pub(crate) mod xml;

pub use openapi::{FolderStrategy, OpenApiOptions};
pub(crate) use openapi::Spec;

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

/// Like [`import`], but also accepts a zip archive (collection directory, or several exports).
pub fn import_bytes(file_name: &str, bytes: &[u8]) -> Result<Imported> {
    if bytes.starts_with(b"PK\x03\x04") {
        return v3::zip(&stem(file_name), bytes);
    }
    let text = std::str::from_utf8(bytes).map_err(|_| anyhow!("the file is not UTF-8 text"))?;
    import(file_name, text)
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
    if v.pointer("/log/entries").is_some() {
        return har::import(name, v);
    }
    collection::import(name, v)
}

/// OpenAPI/Swagger import with explicit options.
pub fn openapi_with(file_name: &str, text: &str, options: &OpenApiOptions) -> Result<Imported> {
    openapi::import(&stem(file_name), &parse_doc(text)?, options)
}

/// Converts one cURL command; extra commands and ignored flags are reported by [`import`].
pub fn curl(cmd: &str) -> Result<Request> {
    let (mut reqs, _) = curl::parse(cmd)?;
    if reqs.is_empty() {
        bail!("no URL found in the cURL command");
    }
    Ok(reqs.remove(0))
}
