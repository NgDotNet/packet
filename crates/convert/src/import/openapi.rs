//! OpenAPI 3.x and Swagger 2.0.
use super::Imported;
use crate::util::*;
use anyhow::{Result, bail};
use packet_core::*;
use indexmap::IndexMap;
use serde_json::{Map, Value, json};
use std::cell::{Cell, RefCell};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FolderStrategy { #[default] Paths, Tags }

#[derive(Clone, Debug)]
pub struct OpenApiOptions {
    pub folders: FolderStrategy,
    /// Name requests by URL path instead of summary/operationId.
    pub name_from_url: bool,
    /// Fill parameters and bodies from examples/defaults; otherwise `<type>` placeholders.
    pub use_examples: bool,
    /// Media type to prefer when an operation accepts several; empty takes the first listed.
    pub preferred_body: String,
    pub include_deprecated: bool,
    pub include_webhooks: bool,
    pub enable_optional_parameters: bool,
    pub always_inherit_auth: bool,
}
impl Default for OpenApiOptions {
    fn default() -> Self {
        Self { folders: FolderStrategy::Paths, name_from_url: false, use_examples: true, preferred_body: String::new(), include_deprecated: true, include_webhooks: false, enable_optional_parameters: true, always_inherit_auth: false }
    }
}

pub(crate) const METHODS: [&str; 8] = ["get", "put", "post", "delete", "options", "head", "patch", "trace"];
const SAMPLE_BUDGET: usize = 2_000;
const SAMPLE_DEPTH: usize = 8;
const MAX_COPIED: usize = 48 << 20;
const MAX_PARAMS: usize = 500;

/// A parsed spec with `$ref` resolution.
pub(crate) struct Spec<'a> {
    pub root: &'a Value,
    pub warnings: RefCell<Vec<String>>,
    budget: Cell<usize>,
    total: Cell<usize>,
    /// Text copied out of the document: one example can be referred to any number of times.
    bytes: Cell<usize>,
}

impl<'a> Spec<'a> {
    pub fn new(root: &'a Value) -> Self {
        Self { root, warnings: Default::default(), budget: Cell::new(SAMPLE_BUDGET), total: Cell::new(400_000), bytes: Cell::new(MAX_COPIED) }
    }
    pub fn warn(&self, m: String) {
        let mut w = self.warnings.borrow_mut();
        if w.len() < 500 && !w.contains(&m) {
            w.push(m);
        }
    }
    /// Takes `bytes` from the copy budget.
    fn charge(&self, bytes: usize) -> bool {
        match self.bytes.get().checked_sub(bytes) {
            Some(left) => {
                self.bytes.set(left);
                true
            }
            None => {
                self.bytes.set(0);
                self.warn("some values were left out (document expands too far)".into());
                false
            }
        }
    }
    fn copy(&self, v: &Value) -> Value {
        if self.charge(weight(v, self.bytes.get())) { v.clone() } else { Value::Null }
    }
    fn text(&self, v: &Value, key: &str) -> String {
        match v.get(key) {
            Some(x) if self.charge(weight(x, self.bytes.get())) => scalar(x),
            _ => String::new(),
        }
    }
    /// Follows a `$ref` chain; returns `None` for external, dangling or cyclic references.
    pub fn deref(&self, mut v: &'a Value) -> Option<&'a Value> {
        for _ in 0..32 {
            let Some(r) = v.get("$ref").and_then(Value::as_str) else { return Some(v) };
            let Some(ptr) = r.strip_prefix('#') else {
                self.warn(format!("external reference `{r}` was not followed"));
                return None;
            };
            let ptr = percent_encoding::percent_decode_str(ptr).decode_utf8_lossy();
            let Some(next) = self.root.pointer(&ptr) else {
                self.warn(format!("unresolved reference `{r}`"));
                return None;
            };
            v = next;
        }
        self.warn("circular $ref chain".into());
        None
    }
    fn get(&self, v: &'a Value, key: &str) -> Option<&'a Value> {
        v.get(key).and_then(|x| self.deref(x))
    }

    /// An example instance for `schema`.
    pub fn sample(&self, schema: &'a Value, use_examples: bool) -> Value {
        self.budget.set(SAMPLE_BUDGET);
        self.build(schema, use_examples, 0, &mut vec![])
    }
    fn spend(&self) -> bool {
        if self.budget.get() == 0 || self.total.get() == 0 {
            self.warn("some example values were truncated (schema too large)".into());
            return false;
        }
        self.budget.set(self.budget.get() - 1);
        self.total.set(self.total.get() - 1);
        true
    }
    fn build(&self, schema: &'a Value, ex: bool, depth: usize, seen: &mut Vec<*const Value>) -> Value {
        if !self.spend() || depth > SAMPLE_DEPTH {
            return Value::Null;
        }
        let Some(s) = self.deref(schema) else { return Value::Null };
        if seen.contains(&(s as *const Value)) {
            return Value::Null;
        }
        if ex {
            for k in ["example", "const", "default"] {
                if let Some(v) = s.get(k) {
                    return self.copy(v);
                }
            }
            if let Some(v) = s.get("examples").and_then(Value::as_array).and_then(|a| a.first()) {
                return self.copy(v);
            }
        } else if let Some(v) = s.get("const") {
            return self.copy(v);
        }
        if let Some(v) = s.get("enum").and_then(Value::as_array).and_then(|a| a.first()) {
            return self.copy(v);
        }
        seen.push(s as *const Value);
        let out = self.build_inner(s, ex, depth, seen);
        seen.pop();
        out
    }
    fn build_inner(&self, s: &'a Value, ex: bool, depth: usize, seen: &mut Vec<*const Value>) -> Value {
        if let Some(all) = s.get("allOf").and_then(Value::as_array) {
            let mut merged = Map::new();
            let mut last = Value::Null;
            for part in all {
                match self.build(part, ex, depth + 1, seen) {
                    Value::Object(o) => merged.extend(o),
                    Value::Null => {}
                    other => last = other,
                }
            }
            for (k, p) in obj(s, "properties") {
                if self.budget.get() == 0 {
                    break;
                }
                merged.insert(k.clone(), self.build(p, ex, depth + 1, seen));
            }
            return if merged.is_empty() { last } else { Value::Object(merged) };
        }
        for k in ["oneOf", "anyOf"] {
            if let Some(first) = s.get(k).and_then(Value::as_array).and_then(|a| a.iter().find(|x| x.get("type").and_then(Value::as_str) != Some("null"))) {
                return self.build(first, ex, depth + 1, seen);
            }
        }
        let ty = match s.get("type") {
            Some(Value::String(t)) => t.as_str(),
            Some(Value::Array(a)) => a.iter().filter_map(Value::as_str).find(|t| *t != "null").unwrap_or("null"),
            _ if s.get("properties").is_some() => "object",
            _ if s.get("items").is_some() => "array",
            _ => "",
        };
        match ty {
            "object" => {
                let mut o = Map::new();
                for (k, p) in obj(s, "properties") {
                    if self.budget.get() == 0 {
                        break;
                    }
                    if self.deref(p).is_some_and(|p| flag(p, "readOnly")) {
                        continue;
                    }
                    o.insert(k.clone(), self.build(p, ex, depth + 1, seen));
                }
                if o.is_empty()
                    && let Some(a) = s.get("additionalProperties").filter(|a| a.is_object())
                {
                    o.insert("key".into(), self.build(a, ex, depth + 1, seen));
                }
                Value::Object(o)
            }
            "array" => {
                let v = s.get("items").map(|i| self.build(i, ex, depth + 1, seen)).unwrap_or(Value::Null);
                if v.is_null() { json!([]) } else { json!([v]) }
            }
            "string" => json!(if !ex { "<string>" } else { match s["format"].as_str().unwrap_or("") {
                "date" => "2024-01-01",
                "date-time" => "2024-01-01T00:00:00Z",
                "uuid" => "3fa85f64-5717-4562-b3fc-2c963f66afa6",
                "email" => "user@example.com",
                "uri" | "url" => "https://example.com",
                "hostname" => "example.com",
                "ipv4" => "192.0.2.1",
                "byte" => "c3RyaW5n",
                _ => "string",
            } }),
            "integer" => if ex { s.get("minimum").filter(|m| m.is_number()).cloned().unwrap_or(json!(0)) } else { json!("<integer>") },
            "number" => if ex { s.get("minimum").filter(|m| m.is_number()).cloned().unwrap_or(json!(0)) } else { json!("<number>") },
            "boolean" => if ex { json!(true) } else { json!("<boolean>") },
            _ => Value::Null,
        }
    }

    /// Explicit example of a parameter/media-type object, if any.
    fn example_of(&self, o: &'a Value) -> Option<Value> {
        if let Some(e) = o.get("example") {
            return Some(self.copy(e));
        }
        let first = o.get("examples").and_then(Value::as_object)?.values().next()?;
        self.deref(first)?.get("value").map(|v| self.copy(v))
    }
}

fn param_text(v: &Value) -> String {
    match v {
        Value::Array(a) => a.iter().map(scalar).collect::<Vec<_>>().join(","),
        other => scalar(other),
    }
}

struct Server {
    url: String,
    vars: Vec<(String, String)>,
}

fn server_of(v: &Value) -> Server {
    let mut url = st(v, "url");
    let mut vars = vec![];
    for (k, d) in obj(v, "variables").take(50) {
        url = url.replace(&format!("{{{k}}}"), &format!("{{{{{k}}}}}"));
        vars.push((k.clone(), st(d, "default")));
    }
    Server { url: url.trim_end_matches('/').to_owned(), vars }
}

fn placeholder(vars: &mut Vec<Variable>, name: &str, secret: bool) -> String {
    add_var(vars, name, "");
    if secret && let Some(v) = vars.iter_mut().find(|v| v.key == name) {
        v.secret = true;
    }
    format!("{{{{{name}}}}}")
}

fn scheme_auth(spec: &Spec, name: &str, scopes: &[String], v2: bool, vars: &mut Vec<Variable>) -> Option<Auth> {
    let schemes = if v2 { spec.root.pointer("/securityDefinitions") } else { spec.root.pointer("/components/securitySchemes") };
    let Some(s) = schemes.and_then(|x| x.get(name)).and_then(|x| spec.deref(x)) else {
        spec.warn(format!("security scheme `{name}` is not defined"));
        return None;
    };
    let ty = s["type"].as_str().unwrap_or("");
    let http = s["scheme"].as_str().unwrap_or("").to_ascii_lowercase();
    Some(match (ty, http.as_str()) {
        ("basic", _) | ("http", "basic") => Auth::Basic { username: placeholder(vars, "username", false), password: placeholder(vars, "password", true) },
        ("http", "bearer") => Auth::Bearer { token: placeholder(vars, "bearerToken", true) },
        ("http", "digest") => Auth::Digest { params: [("username".to_owned(), placeholder(vars, "username", false)), ("password".to_owned(), placeholder(vars, "password", true))].into_iter().collect::<IndexMap<_, _>>() },
        ("apiKey", _) => {
            let place = s["in"].as_str().unwrap_or("header");
            let key = st(s, "name");
            let value = placeholder(vars, "apiKey", true);
            match place {
                "query" => Auth::ApiKey { key, value, placement: Placement::Query },
                "cookie" => Auth::ApiKey { key: "Cookie".into(), value: format!("{key}={value}"), placement: Placement::Header },
                _ => Auth::ApiKey { key, value, placement: Placement::Header },
            }
        }
        ("oauth2", _) => {
            let mut c = OAuth2 { client_id: placeholder(vars, "clientId", false), client_secret: placeholder(vars, "clientSecret", true), ..Default::default() };
            // 3.x nests flows; 2.0 has a single `flow` field on the scheme itself
            let (flow_name, flow) = if v2 {
                (s["flow"].as_str().unwrap_or("").to_owned(), Some(s))
            } else {
                let order = ["authorizationCode", "clientCredentials", "password", "implicit"];
                let found = order.iter().find_map(|k| s.pointer(&format!("/flows/{k}")).map(|f| (k.to_string(), f)));
                match found { Some((n, f)) => (n, Some(f)), None => (String::new(), None) }
            };
            c.grant = match flow_name.as_str() {
                "clientCredentials" | "application" => Grant::ClientCredentials,
                "password" => Grant::Password,
                "implicit" => Grant::Implicit,
                _ => Grant::AuthorizationCode,
            };
            if let Some(f) = flow {
                c.auth_url = st(f, "authorizationUrl");
                c.token_url = st(f, "tokenUrl");
                c.refresh_url = st(f, "refreshUrl");
                c.scope = if scopes.is_empty() { obj(f, "scopes").map(|x| x.0.clone()).take(200).collect::<Vec<_>>().join(" ") } else { scopes.join(" ") };
                if !spec.charge(c.scope.len()) {
                    c.scope.clear();
                }
            }
            Auth::OAuth2 { config: Box::new(c) }
        }
        ("openIdConnect", _) => {
            spec.warn(format!("OpenID Connect scheme `{name}` imported as a bearer token; discovery URL: {}", st(s, "openIdConnectUrl")));
            Auth::Bearer { token: placeholder(vars, "bearerToken", true) }
        }
        _ => {
            spec.warn(format!("security scheme `{name}` of type `{ty}` is not supported"));
            return None;
        }
    })
}

fn security_auth(spec: &Spec, req: &Value, v2: bool, vars: &mut Vec<Variable>) -> Option<Auth> {
    let list = req.as_array()?;
    if list.is_empty() {
        return Some(Auth::None);
    }
    let first = list.iter().filter_map(Value::as_object).find(|o| !o.is_empty())?;
    if first.len() > 1 {
        spec.warn(format!("combined security ({}) is reduced to the first scheme", first.keys().cloned().collect::<Vec<_>>().join(" + ")));
    }
    let (name, scopes) = first.iter().next()?;
    let scopes: Vec<String> = scopes.as_array().map(|a| a.iter().map(scalar).collect()).unwrap_or_default();
    scheme_auth(spec, name, &scopes, v2, vars)
}

pub fn import(name: &str, doc: &Value, opt: &OpenApiOptions) -> Result<Imported> {
    let v2 = doc.get("swagger").is_some();
    let version = st(doc, if v2 { "swagger" } else { "openapi" });
    if !(version.starts_with('2') || version.starts_with('3')) {
        bail!("unsupported OpenAPI version `{version}`");
    }
    if doc.get("paths").is_none() && doc.get("webhooks").is_none() {
        bail!("the document has no paths");
    }
    let spec = Spec::new(doc);
    let title = doc.pointer("/info/title").map(scalar).filter(|t| !t.is_empty()).unwrap_or_else(|| name.to_owned());
    let mut c = Collection { name: title, docs: doc.pointer("/info/description").map(scalar).unwrap_or_default(), ..Default::default() };

    let servers: Vec<Server> = if v2 {
        let scheme = arr(doc, "schemes").iter().filter_map(Value::as_str).find(|s| *s == "https").or_else(|| arr(doc, "schemes").first().and_then(Value::as_str)).unwrap_or("https");
        let host = s(doc, "host");
        let base = s(doc, "basePath").trim_end_matches('/');
        let url = if host.is_empty() { base.to_owned() } else { format!("{scheme}://{host}{base}") };
        vec![Server { url, vars: vec![] }]
    } else {
        if arr(doc, "servers").len() > 50 {
            spec.warn("only the first 50 servers were imported".into());
        }
        arr(doc, "servers").iter().take(50).map(server_of).collect()
    };
    let base = servers.first().map(|s| s.url.clone()).unwrap_or_default();
    add_var(&mut c.variables, "baseUrl", &base);
    for s in &servers {
        for (k, d) in &s.vars {
            add_var(&mut c.variables, k, d);
        }
    }
    for (i, s) in servers.iter().enumerate().skip(1) {
        add_var(&mut c.variables, &format!("baseUrl{}", i + 1), &s.url);
    }
    if !base.contains("://") {
        spec.warn("no absolute server URL; set the `baseUrl` variable".into());
    }
    let global = doc.get("security").and_then(|s| security_auth(&spec, s, v2, &mut c.variables));
    if let Some(a) = &global {
        c.auth = a.clone();
    }

    let mut ops: Vec<(String, &Value, bool)> = obj(doc, "paths").filter(|(p, _)| !p.starts_with("x-")).map(|(p, v)| (p.clone(), v, false)).collect();
    if opt.include_webhooks {
        ops.extend(obj(doc, "webhooks").map(|(p, v)| (p.clone(), v, true)));
    } else if doc.get("webhooks").is_some() {
        spec.warn("webhooks were skipped".into());
    }
    let mut count = 0usize;
    for (path, item, webhook) in ops {
        let Some(item) = spec.deref(item) else { continue };
        for method in METHODS {
            let Some(op) = item.get(method) else { continue };
            if !opt.include_deprecated && flag(op, "deprecated") {
                continue;
            }
            count += 1;
            if count > 3_000 {
                spec.warn("only the first 3000 operations were imported".into());
                break;
            }
            let mut r = operation(&spec, opt, &path, method, item, op, v2, webhook);
            if !opt.always_inherit_auth
                && let Some(a) = op.get("security").and_then(|s| security_auth(&spec, s, v2, &mut c.variables))
                && Some(&a) != global.as_ref()
            {
                r.auth = a;
            }
            let folders: Vec<String> = if webhook {
                vec!["Webhooks".into()]
            } else {
                match opt.folders {
                    FolderStrategy::Tags => arr(op, "tags").first().map(|t| vec![scalar(t)]).unwrap_or_default(),
                    FolderStrategy::Paths => path.split('/').filter(|s| !s.is_empty() && !s.starts_with('{')).take(8).map(str::to_owned).collect(),
                }
            };
            insert_at(&mut c.items, &folders, Item::Request(Box::new(r)));
        }
    }
    if doc.pointer("/components/callbacks").is_some() {
        spec.warn("callbacks were not imported".into());
    }
    if opt.folders == FolderStrategy::Tags {
        let described: IndexMap<&str, &Value> = arr(doc, "tags").iter().map(|t| (s(t, "name"), t)).collect();
        for i in &mut c.items {
            if let Item::Folder(f) = i
                && let Some(t) = described.get(f.name.as_str())
            {
                f.docs = spec.text(t, "description");
            }
        }
    }
    let format = if v2 { "swagger-2.0".to_owned() } else { format!("openapi-{}", version.chars().take(3).collect::<String>()) };
    Ok(Imported::one(&format, c, spec.warnings.into_inner()))
}

/// A spec path as it appears in request URLs: `{id}` segments become `:id`.
pub(crate) fn templated(path: &str) -> String {
    path.split('/')
        .map(|seg| match seg.strip_prefix('{').and_then(|s| s.strip_suffix('}')) {
            Some(n) if !n.contains('{') => format!(":{n}"),
            _ => seg.replace('{', "{{").replace('}', "}}"),
        })
        .collect::<Vec<_>>()
        .join("/")
}

/// Records which operation a request came from, so that later syncs find it after renames and moves.
fn mark(r: &mut Request, path: &str, op: &Value, webhook: bool) {
    let prefix = if webhook { "webhook:" } else { "" };
    r.options.insert("openapi.operation".into(), format!("{prefix}{} {path}", r.method));
    let id = s(op, "operationId");
    if !id.is_empty() {
        r.options.insert("openapi.operationId".into(), id.to_owned());
    }
    let mut fields: Vec<String> = [("query", &r.params), ("path", &r.path_vars), ("header", &r.headers)].iter().flat_map(|(kind, rows)| rows.iter().map(move |x| format!("{kind}:{}", x.key))).collect();
    match &r.body {
        Body::UrlEncoded { fields: f } => fields.extend(f.iter().map(|x| format!("form:{}", x.key))),
        Body::FormData { parts } => fields.extend(parts.iter().map(|x| format!("form:{}", x.key))),
        _ => {}
    }
    r.options.insert("openapi.fields".into(), fields.join("\n"));
}

#[allow(clippy::too_many_arguments)]
fn operation<'a>(spec: &Spec<'a>, opt: &OpenApiOptions, path: &str, method: &str, item: &'a Value, op: &'a Value, v2: bool, webhook: bool) -> Request {
    let templated = templated(path);
    let url = if webhook { "{{webhookUrl}}".to_owned() } else { format!("{{{{baseUrl}}}}{templated}") };
    let mut r = Request { method: method.to_ascii_uppercase(), url, docs: spec.text(op, "description"), ..Default::default() };
    let summary = [s(op, "summary"), s(op, "operationId")].into_iter().find(|x| !x.is_empty()).unwrap_or("");
    r.name = if opt.name_from_url || summary.is_empty() { format!("{} {path}", r.method) } else { summary.to_owned() };

    // operation parameters override path-level ones with the same (in, name)
    let mut params: IndexMap<(String, String), &Value> = IndexMap::new();
    for p in arr(item, "parameters").iter().take(MAX_PARAMS).chain(arr(op, "parameters").iter().take(MAX_PARAMS)) {
        if let Some(p) = spec.deref(p) {
            params.insert((st(p, "in"), st(p, "name")), p);
        }
    }
    let mut v2_form = vec![];
    let mut v2_body = None;
    let mut cookies = vec![];
    for ((place, name), p) in &params {
        let schema = spec.get(p, "schema").unwrap_or(*p);
        let explicit = if opt.use_examples { spec.example_of(p).or_else(|| p.get("x-example").map(|v| spec.copy(v))) } else { None };
        let value = explicit.unwrap_or_else(|| spec.sample(schema, opt.use_examples));
        let row = KeyValue { enabled: flag(p, "required") || place == "path" || opt.enable_optional_parameters, key: name.clone(), value: param_text(&value), description: spec.text(p, "description") };
        match place.as_str() {
            "query" => r.params.push(row),
            "path" => r.path_vars.push(row),
            "header" => {
                if !["accept", "content-type", "authorization"].contains(&name.to_ascii_lowercase().as_str()) {
                    r.headers.push(row);
                }
            }
            "cookie" => cookies.push(format!("{name}={}", row.value)),
            "formData" => v2_form.push((row, p.get("type").and_then(Value::as_str) == Some("file"))),
            "body" => v2_body = Some(*p),
            other => spec.warn(format!("parameter `{name}` in unsupported location `{other}`")),
        }
    }
    for seg in templated.split('/') {
        if let Some(n) = seg.strip_prefix(':')
            && !r.path_vars.iter().any(|v| v.key == n)
        {
            r.path_vars.push(KeyValue::new(n, ""));
        }
    }
    if !cookies.is_empty() {
        r.headers.push(KeyValue::new("Cookie", cookies.join("; ")));
    }

    let consumes: Vec<String> = if v2 {
        let own = arr(op, "consumes");
        if own.is_empty() { arr(spec.root, "consumes") } else { own }.iter().map(scalar).collect()
    } else {
        vec![]
    };
    let produces = if v2 { arr(op, "produces").first().or_else(|| arr(spec.root, "produces").first()).map(scalar) } else { None };

    if let Some(p) = v2_body {
        let schema = spec.get(p, "schema").unwrap_or(p);
        let mime = consumes.first().cloned().unwrap_or_else(|| "application/json".into());
        body_for(spec, opt, &mut r, &mime, None, schema);
    } else if !v2_form.is_empty() {
        let multipart = v2_form.iter().any(|f| f.1) || consumes.iter().any(|c| c.starts_with("multipart/"));
        r.body = if multipart {
            Body::FormData { parts: v2_form.into_iter().map(|(k, file)| FormPart { enabled: k.enabled, key: k.key, value: if file { String::new() } else { k.value }, is_file: file, description: k.description, ..Default::default() }).collect() }
        } else {
            Body::UrlEncoded { fields: v2_form.into_iter().map(|f| f.0).collect() }
        };
    } else if let Some(content) = spec.get(op, "requestBody").and_then(|b| b.get("content")).and_then(Value::as_object) {
        let chosen = content.iter().find(|(m, _)| !opt.preferred_body.is_empty() && m.contains(&opt.preferred_body)).or_else(|| content.iter().next());
        if let Some((mime, media)) = chosen {
            let example = if opt.use_examples { spec.example_of(media) } else { None };
            let empty = &Value::Null;
            body_for(spec, opt, &mut r, mime, example, media.get("schema").unwrap_or(empty));
        }
    }

    // responses become saved examples
    let mut accept = produces;
    for (code, resp) in obj(op, "responses").take(100) {
        let Some(resp) = spec.deref(resp) else { continue };
        let status: u16 = code.parse().unwrap_or_else(|_| if code.starts_with('2') { 200 } else { 0 });
        let mut headers: Vec<KeyValue> = vec![];
        let mut body = String::new();
        let media = if v2 {
            let mime = accept.clone().unwrap_or_else(|| "application/json".into());
            let ex = resp.pointer("/examples").and_then(Value::as_object).and_then(|o| o.values().next()).map(|v| spec.copy(v))
                .or_else(|| resp.get("schema").map(|s| spec.sample(s, opt.use_examples)));
            ex.map(|e| (mime, e))
        } else {
            resp.get("content").and_then(Value::as_object).and_then(|c| c.iter().next()).map(|(mime, m)| {
                let e = spec.example_of(m).or_else(|| m.get("schema").map(|s| spec.sample(s, opt.use_examples))).unwrap_or(Value::Null);
                (mime.clone(), e)
            })
        };
        if let Some((mime, e)) = media {
            if accept.is_none() && code.starts_with('2') {
                accept = Some(mime.clone());
            }
            headers.push(KeyValue::new("Content-Type", mime));
            body = match e { Value::Null => String::new(), Value::String(s) => s, other => pretty(&other) };
        }
        for (h, def) in obj(resp, "headers").take(100) {
            if let Some(def) = spec.deref(def) {
                let schema = def.get("schema").unwrap_or(def);
                headers.push(KeyValue::new(h.clone(), param_text(&spec.sample(schema, true))));
            }
        }
        let request_body = match &r.body { Body::Raw { text, .. } => text.clone(), Body::UrlEncoded { fields } => form_body(fields), _ => String::new() };
        let desc = spec.text(resp, "description");
        // each example repeats the request body
        let request_body = if spec.charge(request_body.len()) { request_body } else { String::new() };
        r.examples.push(Example { id: new_id(), name: if desc.is_empty() { code.clone() } else { desc.lines().next().unwrap_or("").to_owned() }, method: r.method.clone(), url: r.url.clone(), request_body, status, reason: String::new(), headers, body, ..Default::default() });
    }
    if let Some(a) = accept {
        r.headers.push(KeyValue::new("Accept", a));
    }
    if op.get("callbacks").is_some() {
        spec.warn(format!("callbacks of {} {path} were not imported", r.method));
    }
    mark(&mut r, path, op, webhook);
    r
}

fn body_for<'a>(spec: &Spec<'a>, opt: &OpenApiOptions, r: &mut Request, mime: &str, example: Option<Value>, schema: &'a Value) {
    let value = example.unwrap_or_else(|| spec.sample(schema, opt.use_examples));
    let lower = mime.to_ascii_lowercase();
    let resolved = spec.deref(schema).unwrap_or(schema);
    if lower.contains("x-www-form-urlencoded") {
        r.body = Body::UrlEncoded { fields: value.as_object().map(|o| o.iter().map(|(k, v)| KeyValue::new(k.clone(), param_text(v))).collect()).unwrap_or_default() };
    } else if lower.starts_with("multipart/") {
        let parts = value.as_object().map(|o| o.iter().map(|(k, v)| {
            let prop = resolved.pointer(&format!("/properties/{}", k.replace('~', "~0").replace('/', "~1"))).and_then(|p| spec.deref(p));
            let file = prop.map(|p| p.get("items").and_then(|i| spec.deref(i)).unwrap_or(p)).is_some_and(|p| matches!(p["format"].as_str(), Some("binary" | "base64")) || p.get("contentMediaType").is_some());
            FormPart { key: k.clone(), value: if file { String::new() } else { param_text(v) }, is_file: file, ..Default::default() }
        }).collect()).unwrap_or_default();
        r.body = Body::FormData { parts };
    } else if lower == "application/octet-stream" {
        r.body = Body::Binary { path: String::new() };
    } else {
        let lang = lang_for_mime(mime);
        let text = match value {
            Value::String(s) => s,
            Value::Null => String::new(),
            v if lang == RawLang::Xml => {
                let root = spec.deref(schema).and_then(|s| s.pointer("/xml/name")).and_then(Value::as_str).unwrap_or("root");
                let mut out = String::new();
                to_xml(&mut out, root, &v, 0);
                out
            }
            v => pretty(&v),
        };
        r.body = Body::Raw { lang, text };
        r.headers.push(KeyValue::new("Content-Type", mime));
    }
}

fn to_xml(out: &mut String, tag: &str, v: &Value, depth: usize) {
    let tag: String = tag.chars().filter(|c| c.is_alphanumeric() || "_-.".contains(*c)).collect();
    let tag = if tag.is_empty() || tag.starts_with(|c: char| c.is_ascii_digit()) { "item".into() } else { tag };
    let pad = "  ".repeat(depth);
    match v {
        Value::Array(a) => a.iter().for_each(|x| to_xml(out, &tag, x, depth)),
        Value::Object(o) if depth < 32 => {
            out.push_str(&format!("{pad}<{tag}>\n"));
            o.iter().for_each(|(k, x)| to_xml(out, k, x, depth + 1));
            out.push_str(&format!("{pad}</{tag}>\n"));
        }
        other => out.push_str(&format!("{pad}<{tag}>{}</{tag}>\n", scalar(other).replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;"))),
    }
}
