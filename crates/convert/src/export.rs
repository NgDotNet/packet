//! Collection v2.1, environment and OpenAPI 3.0 writers.
use crate::declare;
use crate::util::*;
mod bruno;
pub use bruno::{Files, bruno_folder, bruno_json, bruno_zip, opencollection};
use packet_core::*;
use serde_json::{Map, Value, json};

fn put(o: &mut Value, key: &str, v: impl Into<Value>) {
    if let Value::Object(m) = o {
        m.insert(key.into(), v.into());
    }
}
fn put_str(o: &mut Value, key: &str, v: &str) {
    if !v.is_empty() {
        put(o, key, v);
    }
}

fn kv(k: &KeyValue) -> Value {
    let mut o = json!({ "key": k.key, "value": k.value });
    if !k.enabled {
        put(&mut o, "disabled", true);
    }
    put_str(&mut o, "description", &k.description);
    o
}
fn kvs(v: &[KeyValue]) -> Vec<Value> {
    v.iter().map(kv).collect()
}

fn variable(v: &Variable) -> Value {
    // only the shareable value leaves the machine
    // a secret's local value never leaves the machine
    let value = if v.initial.is_empty() && !v.secret { &v.value } else { &v.initial };
    let mut o = json!({ "key": v.key, "value": value, "type": if v.secret { "secret" } else { "default" } });
    if !v.enabled {
        put(&mut o, "disabled", true);
    }
    put_str(&mut o, "description", &v.description);
    o
}

fn auth_rows<'a>(kind: &str, rows: impl IntoIterator<Item = (&'a str, Value)>) -> Value {
    let list: Vec<Value> = rows
        .into_iter()
        .map(|(k, v)| {
            let ty = if v.is_boolean() { "boolean" } else if v.is_string() { "string" } else { "any" };
            json!({ "key": k, "value": v, "type": ty })
        })
        .collect();
    let mut o = json!({ "type": kind });
    put(&mut o, kind, list);
    o
}

fn auth(a: &Auth) -> Option<Value> {
    let v = |s: &str| Value::String(s.to_owned());
    let params = |kind: &str, p: &indexmap::IndexMap<String, String>| {
        auth_rows(kind, p.iter().map(|(k, x)| (k.as_str(), match x.as_str() { "true" => Value::Bool(true), "false" => Value::Bool(false), _ => v(x) })))
    };
    Some(match a {
        Auth::Inherit => return None,
        Auth::None => json!({ "type": "noauth" }),
        Auth::Basic { username, password } => auth_rows("basic", [("username", v(username)), ("password", v(password))]),
        Auth::Bearer { token } => auth_rows("bearer", [("token", v(token))]),
        Auth::ApiKey { key, value, placement } => auth_rows("apikey", [("key", v(key)), ("value", v(value)), ("in", v(if *placement == Placement::Query { "query" } else { "header" }))]),
        Auth::OAuth2 { config } => oauth2(config),
        Auth::Digest { params: p } => params("digest", p),
        Auth::OAuth1 { params: p } => params("oauth1", p),
        Auth::Hawk { params: p } => params("hawk", p),
        Auth::AwsV4 { params: p } => params("awsv4", p),
        Auth::Ntlm { params: p } => params("ntlm", p),
        Auth::EdgeGrid { params: p } => params("edgegrid", p),
        Auth::Asap { params: p } => params("asap", p),
        Auth::Jwt { params: p } => params("jwt", p),
    })
}

fn oauth2(c: &OAuth2) -> Value {
    let d = OAuth2::default();
    let grant = match c.grant {
        Grant::AuthorizationCode => "authorization_code",
        Grant::AuthorizationCodePkce => "authorization_code_with_pkce",
        Grant::Implicit => "implicit",
        Grant::Password => "password_credentials",
        Grant::ClientCredentials => "client_credentials",
    };
    let mut rows: Vec<(&str, Value)> = vec![("grant_type", grant.into())];
    for (k, v) in [("tokenName", &c.token_name), ("authUrl", &c.auth_url), ("accessTokenUrl", &c.token_url), ("refreshTokenUrl", &c.refresh_url), ("clientId", &c.client_id), ("clientSecret", &c.client_secret), ("username", &c.username), ("password", &c.password), ("scope", &c.scope), ("state", &c.state), ("code_verifier", &c.code_verifier), ("accessToken", &c.token.access_token), ("refreshToken", &c.token.refresh_token)] {
        if !v.is_empty() {
            rows.push((k, v.clone().into()));
        }
    }
    if c.redirect_uri != d.redirect_uri {
        rows.push(("redirect_uri", c.redirect_uri.clone().into()));
    }
    if c.header_prefix != d.header_prefix {
        rows.push(("headerPrefix", c.header_prefix.clone().into()));
    }
    if c.client_auth_in_body {
        rows.push(("client_authentication", "body".into()));
    }
    if c.pkce_plain {
        rows.push(("challengeAlgorithm", "plain".into()));
    }
    match c.placement {
        Placement::Header => {}
        Placement::Query => rows.push(("addTokenTo", "queryParams".into())),
        Placement::Body => rows.push(("addTokenTo", "body".into())),
    }
    if c.use_id_token {
        rows.push(("useIdToken", "true".into()));
    }
    if !c.auto_refresh {
        rows.push(("autoRefreshToken", "false".into()));
    }
    for (k, list) in [("authRequestParams", &c.auth_params), ("tokenRequestParams", &c.token_params), ("refreshRequestParams", &c.refresh_params)] {
        if !list.is_empty() {
            let prefix = if k == "tokenRequestParams" { "token" } else { "refresh" };
            let v: Vec<Value> = list.iter().map(|x| {
                let mut o = json!({ "key": x.key, "value": x.value, "enabled": x.enabled, "description": x.description });
                match c.param_places.get(&format!("{prefix}:{}", x.key)).filter(|_| k != "authRequestParams") {
                    Some(Placement::Header) => put(&mut o, "send_as", "request_header"),
                    Some(Placement::Query) => put(&mut o, "send_as", "request_url"),
                    _ => {}
                }
                o
            }).collect();
            rows.push((k, Value::Array(v).to_string().into()));
        }
    }
    for (k, list) in [("resource", &c.resources), ("audience", &c.audiences)] {
        if !list.is_empty() {
            rows.push((k, json!(list).to_string().into()));
        }
    }
    // no counterpart elsewhere; other tools ignore unknown rows
    if !c.credentials_id.is_empty() {
        rows.push(("credentialsId", c.credentials_id.clone().into()));
    }
    if !c.auto_fetch {
        rows.push(("autoFetchToken", "false".into()));
    }
    auth_rows("oauth2", rows)
}

fn events(s: &Scripts) -> Option<Value> {
    let mut out = vec![];
    for (listen, code) in [("prerequest", &s.pre_request), ("test", &s.post_response)] {
        if !code.is_empty() {
            out.push(json!({ "listen": listen, "script": { "type": "text/javascript", "exec": code.split('\n').collect::<Vec<_>>() } }));
        }
    }
    (!out.is_empty()).then_some(Value::Array(out))
}

fn settings(s: &RequestSettings) -> Option<Value> {
    let mut o = Map::new();
    let mut set = |k: &str, v: Option<Value>| {
        if let Some(v) = v {
            o.insert(k.into(), v);
        }
    };
    set("followRedirects", s.follow_redirects.map(Value::from));
    set("maxRedirects", s.max_redirects.map(Value::from));
    set("followOriginalHttpMethod", s.keep_method_on_redirect.map(Value::from));
    set("followAuthorizationHeader", s.keep_auth_on_redirect.map(Value::from));
    set("removeRefererHeaderOnRedirect", s.strip_referer_on_redirect.map(Value::from));
    set("strictSSL", s.verify_tls.map(Value::from));
    set("disableUrlEncoding", s.encode_url.map(|b| (!b).into()));
    set("disableCookies", s.disable_cookies.map(Value::from));
    set("disableBodyPruning", s.send_body_always.map(Value::from));
    set("requestTimeout", s.timeout_ms.map(Value::from));
    set("maxResponseSize", s.max_response_bytes.map(Value::from));
    set("protocolVersion", s.version.map(|v| match v { HttpVersion::Auto => "auto", HttpVersion::Http1 => "http1", HttpVersion::Http2 => "http2" }.into()));
    set("tlsDisabledProtocols", s.disabled_tls.as_ref().map(|v| json!(v)));
    set("tlsCipherSelection", s.ciphers.as_ref().map(|v| json!(v)));
    set("disabledSystemHeaders", (!s.disabled_auto_headers.is_empty()).then(|| Value::Object(s.disabled_auto_headers.iter().map(|h| (h.replace("packet-token", "postman-token"), true.into())).collect())));
    (!o.is_empty()).then_some(Value::Object(o))
}

fn url(base: &str, params: &[KeyValue], path_vars: &[KeyValue]) -> Value {
    let q: Vec<String> = params.iter().filter(|p| p.enabled).map(|p| if p.value.is_empty() { p.key.clone() } else { format!("{}={}", p.key, p.value) }).collect();
    let raw = if q.is_empty() { base.to_owned() } else { format!("{base}?{}", q.join("&")) };
    let mut o = json!({ "raw": raw });
    let (protocol, rest) = match base.split_once("://") {
        Some((p, r)) => (Some(p), r),
        None => (None, base),
    };
    if let Some(p) = protocol {
        put(&mut o, "protocol", p);
    }
    if !rest.is_empty() {
        let (host, path) = match rest.split_once('/') {
            Some((h, p)) => (h, Some(p)),
            None => (rest, None),
        };
        let (host, port) = match host.rsplit_once(':') {
            Some((h, p)) if !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()) => (h, Some(p)),
            _ => (host, None),
        };
        put(&mut o, "host", json!(host.split('.').collect::<Vec<_>>()));
        if let Some(p) = port {
            put(&mut o, "port", p);
        }
        if let Some(p) = path {
            put(&mut o, "path", json!(p.split('/').collect::<Vec<_>>()));
        }
    }
    if !params.is_empty() {
        put(&mut o, "query", kvs(params));
    }
    if !path_vars.is_empty() {
        put(&mut o, "variable", kvs(path_vars));
    }
    o
}

fn body(b: &Body) -> Option<Value> {
    Some(match b {
        Body::None => return None,
        Body::Raw { lang, text } => {
            let l = match lang { RawLang::Text => "text", RawLang::Json => "json", RawLang::Xml => "xml", RawLang::Html => "html", RawLang::Javascript => "javascript" };
            json!({ "mode": "raw", "raw": text, "options": { "raw": { "language": l } } })
        }
        Body::UrlEncoded { fields } => json!({ "mode": "urlencoded", "urlencoded": kvs(fields) }),
        Body::FormData { parts } => {
            let list: Vec<Value> = parts.iter().map(|p| {
                let mut o = json!({ "key": p.key, "type": if p.is_file { "file" } else { "text" } });
                if p.is_file {
                    put(&mut o, "src", if p.files.len() == 1 { json!(p.files[0]) } else { json!(p.files) });
                }
                if !p.is_file || !p.value.is_empty() {
                    put(&mut o, "value", p.value.clone());
                }
                if !p.enabled {
                    put(&mut o, "disabled", true);
                }
                put_str(&mut o, "contentType", &p.content_type);
                put_str(&mut o, "fileName", &p.file_name);
                put_str(&mut o, "description", &p.description);
                o
            }).collect();
            json!({ "mode": "formdata", "formdata": list })
        }
        Body::Binary { path } => json!({ "mode": "file", "file": { "src": path } }),
        Body::GraphQl { query, variables, operation } => {
            let mut g = json!({ "query": query, "variables": variables });
            put_str(&mut g, "operationName", operation);
            json!({ "mode": "graphql", "graphql": g })
        }
    })
}

fn example(e: &Example) -> Value {
    let mut o = json!({ "id": e.id, "name": e.name, "status": e.reason, "code": e.status, "header": kvs(&e.headers), "body": e.body });
    if !e.method.is_empty() || !e.url.is_empty() || !e.request_body.is_empty() {
        let mut orig = json!({ "method": e.method, "url": { "raw": e.url } });
        if !e.request_body.is_empty() {
            put(&mut orig, "body", json!({ "mode": "raw", "raw": e.request_body }));
        }
        put(&mut o, "originalRequest", orig);
    }
    o
}

fn item(i: &Item) -> Value {
    match i {
        Item::Folder(f) => {
            let mut o = json!({ "id": f.id, "name": f.name, "item": f.items.iter().map(item).collect::<Vec<_>>() });
            put_str(&mut o, "description", &f.docs);
            if let Some(a) = auth(&f.auth) {
                put(&mut o, "auth", a);
            }
            if let Some(e) = events(&f.scripts) {
                put(&mut o, "event", e);
            }
            if let Some(s) = settings(&f.settings) {
                put(&mut o, "protocolProfileBehavior", s);
            }
            o
        }
        Item::Request(r) => {
            let mut q = json!({ "method": r.method, "header": kvs(&r.headers), "url": url(&r.url, &r.params, &r.path_vars) });
            if let Some(b) = body(&r.body) {
                put(&mut q, "body", b);
            }
            if let Some(a) = auth(&r.auth) {
                put(&mut q, "auth", a);
            }
            put_str(&mut q, "description", &r.docs);
            let mut o = json!({ "id": r.id, "name": r.name, "request": q, "response": r.examples.iter().map(example).collect::<Vec<_>>() });
            if let Some(e) = events(&r.scripts) {
                put(&mut o, "event", e);
            }
            if let Some(s) = settings(&r.settings) {
                put(&mut o, "protocolProfileBehavior", s);
            }
            // the v2.1 format has no slot for other protocols
            if r.protocol != Protocol::Http
                && let Ok(p) = serde_json::to_value(&r.protocol)
            {
                put(&mut o, "x-packet-protocol", p);
            }
            if !r.options.is_empty() {
                put(&mut o, "x-packet-options", json!(r.options));
            }
            o
        }
    }
}

/// Adds what v2.1 has no field for to the exported items, walking them alongside the model.
fn extend(out: &mut [Value], items: &[Item], inherited: &[KeyValue], path: &str, w: &mut Vec<String>) {
    for (o, i) in out.iter_mut().zip(items) {
        let what = format!("{path}{}", i.name());
        match i {
            Item::Folder(f) => {
                if !f.variables.is_empty() {
                    o["variable"] = f.variables.iter().map(variable).collect::<Vec<_>>().into();
                }
                let x = declare::Extra { captures: &f.captures, asserts: &[], variables: &f.variables, tags: &f.tags, headers: &f.headers };
                declare::apply(o, &x, &[], true, &what, w);
                let all: Vec<KeyValue> = inherited.iter().chain(&f.headers).cloned().collect();
                if let Some(children) = o["item"].as_array_mut() {
                    extend(children, &f.items, &all, &format!("{what}/"), w);
                }
            }
            Item::Request(r) => {
                let located = Located { headers: inherited.to_vec(), request: (**r).clone(), ..Default::default() };
                let merged = located.merged_headers();
                let added = &merged[..merged.len() - r.headers.len()];
                if !added.is_empty() {
                    o["request"]["header"] = kvs(&merged).into();
                }
                if !r.variables.is_empty() {
                    o["variable"] = r.variables.iter().map(variable).collect::<Vec<_>>().into();
                }
                let x = declare::Extra { captures: &r.captures, asserts: &r.asserts, variables: &r.variables, tags: &r.tags, headers: &[] };
                declare::apply(o, &x, added, true, &what, w);
                if r.examples.iter().any(|e| !e.rules.is_empty() || !e.description.is_empty()) {
                    w.push(format!("{what}: mock rules and descriptions of examples are not exported"));
                }
                if bruno::has_literal_secret(&r.auth) {
                    w.push(format!("{what}: the export contains authentication credentials in plain text"));
                }
            }
        }
    }
}

/// Collection v2.1 JSON, importable by other tools.
pub fn collection_v21(c: &Collection) -> String {
    collection_v21_with_warnings(c).0
}

/// [`collection_v21`] plus what the format could not express.
pub fn collection_v21_with_warnings(c: &Collection) -> (String, Vec<String>) {
    let mut w = vec![];
    let mut info = json!({ "_postman_id": c.id, "name": c.name, "schema": "https://schema.getpostman.com/json/collection/v2.1.0/collection.json" });
    put_str(&mut info, "description", &c.docs);
    let mut o = json!({ "info": info, "item": c.items.iter().map(item).collect::<Vec<_>>() });
    if c.auth != Auth::None
        && let Some(a) = auth(&c.auth)
    {
        put(&mut o, "auth", a);
    }
    if let Some(e) = events(&c.scripts) {
        put(&mut o, "event", e);
    }
    if !c.variables.is_empty() {
        put(&mut o, "variable", c.variables.iter().map(variable).collect::<Vec<_>>());
    }
    if let Some(s) = settings(&c.settings) {
        put(&mut o, "protocolProfileBehavior", s);
    }
    if let Some(items) = o["item"].as_array_mut() {
        extend(items, &c.items, &c.headers, "", &mut w);
    }
    let x = declare::Extra { captures: &c.captures, asserts: &[], variables: &[], tags: &c.tags, headers: &c.headers };
    declare::apply(&mut o, &x, &[], false, &c.name, &mut w);
    if bruno::has_literal_secret(&c.auth) {
        w.push(format!("{}: the export contains authentication credentials in plain text", c.name));
    }
    for (lost, what) in [(!c.environments.is_empty(), "collection environments (export each one separately)"), (!c.client_certs.is_empty(), "client certificates"), (c.proxy.is_some(), "proxy settings"), (c.spec.is_some(), "the OpenAPI link")] {
        if lost {
            w.push(format!("{}: {what} are not part of a v2.1 collection", c.name));
        }
    }
    (tab_json(&o), w)
}

fn env_values(vars: &[Variable]) -> Vec<Value> {
    vars.iter().map(|v| {
        let mut o = variable(v);
        if let Value::Object(m) = &mut o {
            m.remove("disabled");
            m.insert("enabled".into(), v.enabled.into());
        }
        o
    }).collect()
}

pub fn environment(e: &Environment) -> String {
    tab_json(&json!({ "id": e.id, "name": e.name, "values": env_values(&e.variables), "_postman_variable_scope": "environment" }))
}

/// Globals in the environment file layout.
pub fn globals(vars: &[Variable]) -> String {
    tab_json(&json!({ "id": new_id(), "name": "Globals", "values": env_values(vars), "_postman_variable_scope": "globals" }))
}

fn schema_of(v: &Value, depth: usize) -> Value {
    if depth > 16 {
        return json!({});
    }
    match v {
        Value::Null => json!({ "nullable": true }),
        Value::Bool(_) => json!({ "type": "boolean" }),
        Value::Number(n) => json!({ "type": if n.is_f64() { "number" } else { "integer" } }),
        Value::String(_) => json!({ "type": "string" }),
        Value::Array(a) => json!({ "type": "array", "items": a.first().map(|x| schema_of(x, depth + 1)).unwrap_or(json!({})) }),
        Value::Object(o) => json!({ "type": "object", "properties": o.iter().map(|(k, x)| (k.clone(), schema_of(x, depth + 1))).collect::<Map<_, _>>() }),
    }
}

fn media(mime: &str, text: &str) -> Value {
    match serde_json::from_str::<Value>(text) {
        Ok(v) if mime.contains("json") => json!({ mime: { "schema": schema_of(&v, 0), "example": v } }),
        _ => json!({ mime: { "schema": { "type": "string" }, "example": text } }),
    }
}

/// `{{x}}` in a path becomes an OpenAPI `{x}` template.
fn template_segment(seg: &str) -> (String, Option<String>) {
    if let Some(n) = seg.strip_prefix(':').filter(|n| !n.is_empty()) {
        return (format!("{{{n}}}"), Some(n.to_owned()));
    }
    if let Some(n) = seg.strip_prefix("{{").and_then(|x| x.strip_suffix("}}")) {
        return (format!("{{{n}}}"), Some(n.to_owned()));
    }
    (seg.to_owned(), None)
}

fn security(a: &Auth) -> Option<(&'static str, Value)> {
    Some(match a {
        Auth::Basic { .. } => ("basicAuth", json!({ "type": "http", "scheme": "basic" })),
        Auth::Bearer { .. } => ("bearerAuth", json!({ "type": "http", "scheme": "bearer" })),
        Auth::Jwt { .. } | Auth::Asap { .. } => ("bearerAuth", json!({ "type": "http", "scheme": "bearer", "bearerFormat": "JWT" })),
        Auth::Digest { .. } => ("digestAuth", json!({ "type": "http", "scheme": "digest" })),
        Auth::ApiKey { key, placement, .. } => ("apiKeyAuth", json!({ "type": "apiKey", "name": key, "in": if *placement == Placement::Query { "query" } else { "header" } })),
        Auth::OAuth2 { config } => {
            let flow = match config.grant { Grant::Implicit => "implicit", Grant::Password => "password", Grant::ClientCredentials => "clientCredentials", _ => "authorizationCode" };
            let scopes: Map<String, Value> = config.scope.split_whitespace().map(|s| (s.to_owned(), "".into())).collect();
            let mut f = json!({ "scopes": scopes });
            if matches!(config.grant, Grant::Implicit | Grant::AuthorizationCode | Grant::AuthorizationCodePkce) {
                put(&mut f, "authorizationUrl", config.auth_url.clone());
            }
            if config.grant != Grant::Implicit {
                put(&mut f, "tokenUrl", config.token_url.clone());
            }
            ("oauth2", json!({ "type": "oauth2", "flows": { flow: f } }))
        }
        _ => return None,
    })
}

pub fn openapi(c: &Collection) -> String {
    let mut paths: Map<String, Value> = Map::new();
    let mut servers: Vec<String> = vec![];
    let mut schemes: Map<String, Value> = Map::new();
    let mut tags: Vec<String> = vec![];
    let mut op_ids = std::collections::HashSet::new();
    let vars: indexmap::IndexMap<&str, &str> = c.variables.iter().filter(|v| v.enabled).map(|v| (v.key.as_str(), if v.initial.is_empty() { v.value.as_str() } else { v.initial.as_str() })).collect();

    let mut requests = vec![];
    c.walk(&mut |folders, i| {
        if let Item::Request(r) = i {
            requests.push((folders.first().copied(), r.as_ref()));
        }
    });
    for (tag, r) in requests {
        if !matches!(r.protocol, Protocol::Http) {
            continue;
        }
        let method = r.method.to_ascii_lowercase();
        if !["get", "put", "post", "delete", "options", "head", "patch", "trace"].contains(&method.as_str()) {
            continue;
        }
        let (mut base, inline) = split_url(&r.url);
        // expand a leading {{baseUrl}}-style variable
        if let Some(rest) = base.strip_prefix("{{")
            && let Some((name, tail)) = rest.split_once("}}")
            && let Some(value) = vars.get(name)
            && !value.is_empty()
        {
            base = format!("{}{tail}", value.trim_end_matches('/'));
        }
        let (server, path) = match base.split_once("://") {
            Some((scheme, rest)) => {
                let (host, path) = rest.split_once('/').unwrap_or((rest, ""));
                (format!("{scheme}://{host}"), path.to_owned())
            }
            None if base.starts_with("{{") => {
                let (host, path) = base.split_once('/').unwrap_or((&base, ""));
                (host.to_owned(), path.to_owned())
            }
            None if base.starts_with('/') => (String::new(), base.trim_start_matches('/').to_owned()),
            None => {
                let (host, path) = base.split_once('/').unwrap_or((&base, ""));
                (format!("http://{host}"), path.to_owned())
            }
        };
        if !server.is_empty() && !servers.contains(&server) {
            servers.push(server);
        }
        let mut params = vec![];
        let segs: Vec<String> = path.split('/').map(|seg| {
            let (out, name) = template_segment(seg);
            if let Some(n) = name {
                let row = r.path_vars.iter().find(|p| p.key == n);
                let mut p = json!({ "name": n, "in": "path", "required": true, "schema": { "type": "string" } });
                if let Some(row) = row {
                    put_str(&mut p, "description", &row.description);
                    put_str(&mut p, "example", &row.value);
                }
                params.push(p);
            }
            out
        }).collect();
        let path = format!("/{}", segs.join("/"));
        for (place, rows) in [("query", if r.params.is_empty() { &inline } else { &r.params }), ("header", &r.headers)] {
            for row in rows {
                let k = row.key.to_ascii_lowercase();
                if row.key.is_empty() || (place == "header" && ["content-type", "accept", "authorization", "cookie"].contains(&k.as_str())) {
                    continue;
                }
                let mut p = json!({ "name": row.key, "in": place, "schema": { "type": "string" } });
                put_str(&mut p, "description", &row.description);
                // header values are often credentials, so they are not exported
                if place == "query" && crate::lint::scan_secrets(&format!("{}={}", row.key, row.value)).is_empty() {
                    put_str(&mut p, "example", &row.value);
                }
                params.push(p);
            }
        }
        let item = paths.entry(path.clone()).or_insert_with(|| json!({}));
        if item.get(&method).is_some() {
            continue;
        }
        let base_id: String = r.name.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '_' }).collect();
        let mut id = base_id.clone();
        let mut n = 2;
        while !op_ids.insert(id.clone()) {
            id = format!("{base_id}_{n}");
            n += 1;
        }
        let mut op = json!({ "summary": r.name, "operationId": id });
        put_str(&mut op, "description", &r.docs);
        if let Some(t) = tag {
            put(&mut op, "tags", json!([t]));
            if !tags.iter().any(|x| x == t) {
                tags.push(t.to_owned());
            }
        }
        if !params.is_empty() {
            put(&mut op, "parameters", params);
        }
        let content = match &r.body {
            Body::None => None,
            Body::Raw { lang, text } => Some(media(header(&r.headers, "content-type").unwrap_or(lang.mime()), text)),
            Body::UrlEncoded { fields } => {
                let props: Map<String, Value> = fields.iter().filter(|f| f.enabled).map(|f| (f.key.clone(), json!({ "type": "string" }))).collect();
                Some(json!({ "application/x-www-form-urlencoded": { "schema": { "type": "object", "properties": props } } }))
            }
            Body::FormData { parts } => {
                let props: Map<String, Value> = parts.iter().filter(|f| f.enabled).map(|f| (f.key.clone(), if f.is_file { json!({ "type": "string", "format": "binary" }) } else { json!({ "type": "string" }) })).collect();
                Some(json!({ "multipart/form-data": { "schema": { "type": "object", "properties": props } } }))
            }
            Body::Binary { .. } => Some(json!({ "application/octet-stream": { "schema": { "type": "string", "format": "binary" } } })),
            Body::GraphQl { query, variables, .. } => {
                let v: Value = serde_json::from_str(variables).unwrap_or(json!({}));
                Some(media("application/json", &json!({ "query": query, "variables": v }).to_string()))
            }
        };
        if let Some(content) = content {
            put(&mut op, "requestBody", json!({ "content": content }));
        }
        let mut responses = Map::new();
        for e in &r.examples {
            let code = if (100..600).contains(&e.status) { e.status.to_string() } else { "default".into() };
            let mut resp = json!({ "description": if e.name.is_empty() { &e.reason } else { &e.name } });
            if !e.body.is_empty() {
                let mime = header(&e.headers, "content-type").map(|m| m.split(';').next().unwrap_or(m).trim()).unwrap_or("application/json");
                put(&mut resp, "content", media(mime, &e.body));
            }
            responses.entry(code).or_insert(resp);
        }
        if responses.is_empty() {
            responses.insert("200".into(), json!({ "description": "Successful response" }));
        }
        put(&mut op, "responses", Value::Object(responses));
        let effective = c.locate(&r.id).map(|l| l.auth).unwrap_or_default();
        if let Some((name, scheme)) = security(&effective) {
            let mut name = name.to_owned();
            let mut n = 2;
            while schemes.get(&name).is_some_and(|s| s != &scheme) {
                name = format!("{}{n}", name.trim_end_matches(char::is_numeric));
                n += 1;
            }
            put(&mut op, "security", json!([{ &name: [] }]));
            schemes.insert(name, scheme);
        }
        put(item, &method, op);
    }
    let mut info = json!({ "title": c.name, "version": "1.0.0" });
    put_str(&mut info, "description", &c.docs);
    let mut doc = json!({ "openapi": "3.0.3", "info": info });
    if !servers.is_empty() {
        let list: Vec<Value> = servers.iter().map(|s| {
            if let Some(n) = s.strip_prefix("{{").and_then(|x| x.strip_suffix("}}")) {
                json!({ "url": format!("{{{n}}}"), "variables": { n: { "default": "http://localhost" } } })
            } else {
                json!({ "url": s })
            }
        }).collect();
        put(&mut doc, "servers", list);
    }
    if !tags.is_empty() {
        put(&mut doc, "tags", tags.iter().map(|t| json!({ "name": t })).collect::<Vec<_>>());
    }
    put(&mut doc, "paths", Value::Object(paths));
    if !schemes.is_empty() {
        put(&mut doc, "components", json!({ "securitySchemes": schemes }));
    }
    pretty(&doc)
}
