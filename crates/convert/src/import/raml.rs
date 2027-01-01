//! The commonly used subset of RAML 1.0.
use super::Imported;
use crate::util::*;
use anyhow::{Result, bail};
use packet_core::*;
use serde_json::{Map, Value, json};

struct Ctx<'a> {
    types: &'a Value,
    warnings: Vec<String>,
    budget: usize,
    /// Text copied out of the document: one example can be referred to any number of times.
    bytes: usize,
    requests: usize,
}

impl Ctx<'_> {
    fn warn(&mut self, m: String) {
        if !self.warnings.contains(&m) && self.warnings.len() < 500 {
            self.warnings.push(m);
        }
    }
    fn copy(&mut self, v: &Value) -> Value {
        match self.bytes.checked_sub(weight(v, self.bytes)) {
            Some(left) => {
                self.bytes = left;
                v.clone()
            }
            None => {
                self.bytes = 0;
                self.warn("some examples were left out (document expands too far)".into());
                Value::Null
            }
        }
    }
    /// Turns a RAML type declaration into an example value.
    fn example(&mut self, decl: &Value, depth: usize) -> Value {
        if depth > 6 || self.budget == 0 {
            return Value::Null;
        }
        self.budget -= 1;
        if let Some(e) = decl.get("example") {
            return self.copy(e.get("value").unwrap_or(e));
        }
        if let Some(e) = decl.get("examples").and_then(Value::as_object).and_then(|o| o.values().next()) {
            return self.copy(e.get("value").unwrap_or(e));
        }
        if let Some(d) = decl.get("default").or_else(|| decl.get("enum").and_then(|e| e.get(0))) {
            return self.copy(d);
        }
        let props = decl.get("properties").and_then(Value::as_object);
        let ty = match decl {
            Value::String(s) => s.as_str(),
            _ => decl.get("type").or_else(|| decl.get("schema")).and_then(Value::as_str).unwrap_or(if props.is_some() { "object" } else { "string" }),
        }
        .trim();
        if let Some(item) = ty.strip_suffix("[]") {
            return json!([self.example(&Value::String(item.into()), depth + 1)]);
        }
        if ty.starts_with('{') || ty.starts_with('<') {
            self.warn("inline JSON/XML schema types are not expanded".into());
            return Value::Null;
        }
        match ty.split('|').next().unwrap_or("").trim() {
            "string" => json!("string"),
            "number" => json!(0),
            "integer" => json!(0),
            "boolean" => json!(true),
            "array" => {
                let default = json!("string");
                json!([self.example(decl.get("items").unwrap_or(&default), depth + 1)])
            }
            "date-only" => json!("2024-01-01"),
            "datetime" => json!("2024-01-01T00:00:00Z"),
            "file" => json!(""),
            other => {
                let mut o = Map::new();
                if other != "object" {
                    let types = self.types;
                    match types.get(other) {
                        Some(t) => {
                            if let Value::Object(base) = self.example(t, depth + 1) {
                                o = base;
                            } else if props.is_none() {
                                return self.example(t, depth + 1);
                            }
                        }
                        None => self.warn(format!("unknown RAML type `{other}`")),
                    }
                }
                for (k, p) in props.into_iter().flatten() {
                    o.insert(k.trim_end_matches('?').to_owned(), self.example(p, depth + 1));
                }
                Value::Object(o)
            }
        }
    }
    fn rows(&mut self, decl: Option<&Value>) -> Vec<KeyValue> {
        let mut out = vec![];
        for (k, v) in decl.and_then(Value::as_object).into_iter().flatten().take(500) {
            let optional = k.ends_with('?') || v.get("required") == Some(&Value::Bool(false));
            let value = match self.example(v, 0) { Value::Null => String::new(), x => scalar(&x) };
            out.push(KeyValue { enabled: !optional, key: k.trim_end_matches('?').into(), value, description: st(v, "description") });
        }
        out
    }
}

fn text_of(v: Value) -> String {
    match v {
        Value::String(s) => s,
        Value::Null => String::new(),
        other => pretty(&other),
    }
}

#[allow(clippy::too_many_arguments)]
fn walk(ctx: &mut Ctx, c: &mut Collection, node: &Value, path: &str, uri_params: &[KeyValue], folders: &[String], default_mime: &str, depth: usize) {
    if depth > 16 {
        ctx.warn("resources nested too deeply".into());
        return;
    }
    let mut params = uri_params.to_vec();
    params.extend(ctx.rows(node.get("uriParameters")));
    params.truncate(100);
    for (key, val) in node.as_object().into_iter().flatten() {
        if key.starts_with('/') {
            let mut f = folders.to_vec();
            f.push(key.clone());
            walk(ctx, c, val, &format!("{path}{key}"), &params, &f, default_mime, depth + 1);
            continue;
        }
        if ctx.requests >= 3_000 {
            ctx.warn("only the first 3000 methods were imported".into());
            return;
        }
        let method = key.trim_end_matches('?');
        if !super::openapi::METHODS.contains(&method) || path.is_empty() {
            continue;
        }
        let templated: String = path.split('/').map(|s| match s.strip_prefix('{').and_then(|x| x.strip_suffix('}')) { Some(n) => format!(":{n}"), None => s.to_owned() }).collect::<Vec<_>>().join("/");
        let mut r = Request { method: method.to_ascii_uppercase(), url: format!("{{{{baseUrl}}}}{templated}"), ..Default::default() };
        r.name = val.get("displayName").map(scalar).unwrap_or_else(|| format!("{} {path}", r.method));
        r.docs = st(val, "description");
        for s in templated.split('/') {
            if let Some(n) = s.strip_prefix(':') {
                r.path_vars.push(params.iter().find(|p| p.key == n).cloned().unwrap_or_else(|| KeyValue::new(n, "")));
                if let Some(p) = r.path_vars.last_mut() {
                    p.enabled = true;
                }
            }
        }
        r.params = ctx.rows(val.get("queryParameters"));
        r.headers = ctx.rows(val.get("headers"));
        if let Some(body) = val.get("body") {
            let by_mime = body.as_object().and_then(|o| o.iter().find(|(k, _)| k.contains('/')));
            let (mime, decl) = by_mime.map_or((default_mime.to_owned(), body), |(k, v)| (k.clone(), v));
            if mime.contains("form-data") || mime.contains("x-www-form-urlencoded") {
                let rows = ctx.rows(decl.get("properties").or_else(|| decl.get("formParameters")));
                r.body = if mime.contains("form-data") {
                    Body::FormData { parts: rows.into_iter().map(|k| FormPart { enabled: k.enabled, key: k.key, value: k.value, description: k.description, ..Default::default() }).collect() }
                } else {
                    Body::UrlEncoded { fields: rows }
                };
            } else {
                let text = text_of(ctx.example(decl, 0));
                r.body = Body::Raw { lang: lang_for_mime(&mime), text };
                r.headers.push(KeyValue::new("Content-Type", mime));
            }
        }
        for (code, resp) in obj(val, "responses") {
            let body = resp.get("body");
            let by_mime = body.and_then(Value::as_object).and_then(|o| o.iter().find(|(k, _)| k.contains('/')));
            let (mime, decl) = by_mime.map_or((default_mime.to_owned(), body), |(k, v)| (k.clone(), Some(v)));
            let text = decl.map(|d| text_of(ctx.example(d, 0))).unwrap_or_default();
            let headers = if decl.is_some() { vec![KeyValue::new("Content-Type", mime)] } else { vec![] };
            r.examples.push(Example { id: new_id(), name: code.clone(), method: r.method.clone(), url: r.url.clone(), status: code.parse().unwrap_or(0), headers, body: text, ..Default::default() });
        }
        for k in ["is", "securedBy"] {
            if val.get(k).or_else(|| node.get(k)).is_some() {
                ctx.warn(format!("`{k}` annotations are not applied"));
            }
        }
        ctx.requests += 1;
        insert_at(&mut c.items, folders, Item::Request(Box::new(r)));
    }
}

pub fn import(name: &str, text: &str) -> Result<Imported> {
    let first = text.trim_start().lines().next().unwrap_or("");
    if first.starts_with("#%RAML 0.8") {
        bail!("RAML 0.8 is not supported; only RAML 1.0");
    }
    if !first.starts_with("#%RAML 1.0") {
        bail!("missing `#%RAML 1.0` header");
    }
    if first.trim_end() != "#%RAML 1.0" {
        bail!("RAML fragments cannot be imported on their own");
    }
    let doc = parse_doc(text)?;
    let types = doc.get("types").cloned().unwrap_or_default();
    let mut ctx = Ctx { types: &types, warnings: vec![], budget: 100_000, bytes: 32 << 20, requests: 0 };
    let mut c = Collection { name: doc.get("title").map(scalar).unwrap_or_else(|| name.into()), docs: st(&doc, "description"), ..Default::default() };
    let version = st(&doc, "version");
    let mut base = st(&doc, "baseUri").replace("{version}", &version);
    base = base.trim_end_matches('/').replace('{', "{{").replace('}', "}}");
    add_var(&mut c.variables, "baseUrl", &base);
    let mime = doc.get("mediaType").map(|m| m.get(0).map_or_else(|| scalar(m), scalar)).unwrap_or_else(|| "application/json".into());
    for k in ["traits", "resourceTypes", "uses", "securitySchemes", "securedBy", "annotationTypes"] {
        if doc.get(k).is_some() {
            ctx.warn(format!("`{k}` is not supported and was skipped"));
        }
    }
    if text.contains("!include") {
        ctx.warn("!include files are not read".into());
    }
    walk(&mut ctx, &mut c, &doc, "", &[], &[], &mime, 0);
    if c.items.is_empty() {
        bail!("the RAML document declares no resources");
    }
    Ok(Imported::one("raml-1.0", c, ctx.warnings))
}
