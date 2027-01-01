//! Insomnia v4 JSON exports and v5 YAML collections and environments.
use super::Imported;
use crate::scripts::rename_root;
use crate::util::*;
use anyhow::{Result, bail};
use indexmap::IndexMap;
use packet_core::*;
use serde_json::Value;

pub fn looks_like(v: &Value) -> bool {
    s(v, "type").contains(".insomnia.rest/5") || (s(v, "_type") == "export" && v.get("resources").is_some_and(Value::is_array))
}

pub fn import(name: &str, v: &Value) -> Result<Imported> {
    if s(v, "type").contains(".insomnia.rest/5") { v5(name, v) } else { v4(v) }
}

/// `{{ _.name }}` and `{{ _['name'] }}` become `{{name}}`. Anything else in `{% %}` or `{{ }}` is reported.
fn template(text: &str, what: &str, w: &mut Vec<String>) -> String {
    static SIMPLE: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r#"\{\{\s*(?:_\.|_\[\s*['"])?([A-Za-z0-9_$][\w.\-$]*)(?:['"]\s*\])?\s*\}\}"#).expect("valid pattern")
    });
    let out = SIMPLE.replace_all(text, "{{$1}}").into_owned();
    // linear: each piece ends where the next `{{` starts
    let complex = out.contains("{%") || out.split("{{").skip(1).any(|part| part.split_once("}}").is_some_and(|(inner, _)| inner.contains(['|', '(', '['])));
    if complex {
        let msg = format!("{what}: a template tag or expression is not supported and was left as text");
        if w.len() < 500 && !w.contains(&msg) {
            w.push(msg);
        }
    }
    out
}

fn text(v: &Value, key: &str, what: &str, w: &mut Vec<String>) -> String {
    template(&st(v, key), what, w)
}

fn rows(v: &Value, key: &str, what: &str, w: &mut Vec<String>) -> Vec<KeyValue> {
    arr(v, key).iter().map(|x| KeyValue { enabled: !flag(x, "disabled"), key: text(x, "name", what, w), value: text(x, "value", what, w), description: st(x, "description") }).collect()
}

fn auth(a: &Value, what: &str, w: &mut Vec<String>) -> Auth {
    let kind = s(a, "type").to_owned();
    if kind.is_empty() {
        return Auth::Inherit;
    }
    if flag(a, "disabled") {
        return Auth::None;
    }
    let mut tw = vec![];
    let mut t = |k: &str| a.get(k).map(|x| template(&scalar(x), what, &mut tw)).unwrap_or_default();
    let mut params = |names: &[(&str, &str)]| -> IndexMap<String, String> { names.iter().map(|(from, to)| ((*to).to_owned(), t(from))).filter(|x| !x.1.is_empty()).collect() };
    let out = match kind.as_str() {
        "none" => Auth::None,
        "basic" => Auth::Basic { username: t("username"), password: t("password") },
        "bearer" => {
            if !matches!(s(a, "prefix"), "" | "Bearer") {
                w.push(format!("{what}: bearer prefix `{}` is not supported", s(a, "prefix")));
            }
            Auth::Bearer { token: t("token") }
        }
        "apikey" => {
            if s(a, "addTo") == "cookie" {
                w.push(format!("{what}: API key in a cookie is not supported; sent as a header"));
            }
            Auth::ApiKey { key: t("key"), value: t("value"), placement: if s(a, "addTo") == "queryParams" { Placement::Query } else { Placement::Header } }
        }
        "digest" => Auth::Digest { params: params(&[("username", "username"), ("password", "password")]) },
        "ntlm" => Auth::Ntlm { params: params(&[("username", "username"), ("password", "password"), ("domain", "domain"), ("workstation", "workstation")]) },
        "iam" => Auth::AwsV4 { params: params(&[("accessKeyId", "accessKey"), ("secretAccessKey", "secretKey"), ("sessionToken", "sessionToken"), ("region", "region"), ("service", "service")]) },
        "hawk" => Auth::Hawk { params: params(&[("id", "authId"), ("key", "authKey"), ("algorithm", "algorithm"), ("ext", "extraData")]) },
        "asap" => Auth::Asap { params: params(&[("issuer", "iss"), ("subject", "sub"), ("audience", "aud"), ("keyId", "kid"), ("privateKey", "privateKey"), ("additionalClaims", "claims")]) },
        "oauth1" => Auth::OAuth1 { params: params(&[("signatureMethod", "signatureMethod"), ("consumerKey", "consumerKey"), ("consumerSecret", "consumerSecret"), ("tokenKey", "token"), ("tokenSecret", "tokenSecret"), ("privateKey", "privateKey"), ("version", "version"), ("nonce", "nonce"), ("timestamp", "timestamp"), ("callback", "callback"), ("realm", "realm"), ("verifier", "verifier")]) },
        "oauth2" => {
            let mut o = OAuth2 { client_auth_in_body: flag(a, "credentialsInBody"), ..Default::default() };
            o.grant = match s(a, "grantType") {
                "implicit" => Grant::Implicit,
                "password" => Grant::Password,
                "client_credentials" => Grant::ClientCredentials,
                _ if flag(a, "usePkce") => Grant::AuthorizationCodePkce,
                _ => Grant::AuthorizationCode,
            };
            o.auth_url = t("authorizationUrl");
            o.token_url = t("accessTokenUrl");
            o.refresh_url = t("refreshTokenUrl");
            o.client_id = t("clientId");
            o.client_secret = t("clientSecret");
            o.username = t("username");
            o.password = t("password");
            o.scope = t("scope");
            o.state = t("state");
            o.code_verifier = t("codeVerifier");
            if !t("redirectUrl").is_empty() {
                o.redirect_uri = t("redirectUrl");
            }
            if !t("tokenPrefix").is_empty() {
                o.header_prefix = t("tokenPrefix");
            }
            if !t("audience").is_empty() {
                o.audiences = vec![t("audience")];
            }
            if !t("resource").is_empty() {
                o.resources = vec![t("resource")];
            }
            o.pkce_plain = s(a, "pkceMethod") == "plain";
            Auth::OAuth2 { config: Box::new(o) }
        }
        other => {
            w.push(format!("{what}: {other} authentication is not supported and was replaced by no auth"));
            Auth::None
        }
    };
    w.extend(tw);
    out
}

fn body(b: &Value, what: &str, w: &mut Vec<String>) -> Body {
    let mime = s(b, "mimeType").split(';').next().unwrap_or("").to_ascii_lowercase();
    let content = || st(b, "text");
    match mime.as_str() {
        "application/x-www-form-urlencoded" => Body::UrlEncoded { fields: rows(b, "params", what, w) },
        "multipart/form-data" => Body::FormData { parts: arr(b, "params").iter().map(|p| {
            let is_file = s(p, "type") == "file";
            FormPart { enabled: !flag(p, "disabled"), key: text(p, "name", what, w), value: if is_file { String::new() } else { text(p, "value", what, w) }, files: if is_file { vec![st(p, "fileName")] } else { vec![] }, is_file, description: st(p, "description"), ..Default::default() }
        }).collect() },
        "application/graphql" => {
            let g: Value = serde_json::from_str(&content()).unwrap_or_else(|_| {
                w.push(format!("{what}: the GraphQL body was not JSON; kept as the query"));
                serde_json::json!({ "query": content() })
            });
            let variables = match g.get("variables") { Some(Value::String(s)) => s.clone(), Some(Value::Null) | None => String::new(), Some(o) => pretty(o) };
            Body::GraphQl { query: template(s(&g, "query"), what, w), variables: template(&variables, what, w), operation: st(&g, "operationName") }
        }
        _ if !s(b, "fileName").is_empty() => Body::Binary { path: st(b, "fileName") },
        _ if content().is_empty() => Body::None,
        m => Body::Raw { lang: if m.is_empty() { RawLang::Text } else { lang_for_mime(m) }, text: template(&content(), what, w) },
    }
}

fn code(v: &Value, what: &str, w: &mut Vec<String>) -> String {
    let code = v.as_str().unwrap_or("");
    let out = rename_root(code, "insomnia", "pm");
    if out.contains("{%") {
        w.push(format!("{what}: a script contains a template tag"));
    }
    out
}

fn variables(data: &Value, what: &str, w: &mut Vec<String>) -> Vec<Variable> {
    let mut out = vec![];
    fn walk(prefix: &str, v: &Value, depth: usize, what: &str, out: &mut Vec<Variable>, w: &mut Vec<String>) {
        match v.as_object() {
            // nested objects are addressed as `a.b` in templates
            Some(o) if depth < 16 => o.iter().for_each(|(k, x)| walk(&if prefix.is_empty() { k.clone() } else { format!("{prefix}.{k}") }, x, depth + 1, what, out, w)),
            _ if !prefix.is_empty() => out.push(var(prefix, template(&scalar(v), what, w))),
            _ => {}
        }
    }
    walk("", data, 0, what, &mut out, w);
    out
}

fn websocket(url: String, message: String) -> Request {
    Request { url, protocol: Protocol::WebSocket { message, subprotocols: String::new() }, ..Default::default() }
}

// ---- v5 ----

fn v5(name: &str, v: &Value) -> Result<Imported> {
    let mut w = vec![];
    let title = match s(v, "name") { "" => name, n => n };
    let environments = v.get("environments").filter(|e| e.is_object()).map(|base| v5_environments(base, &mut w)).unwrap_or_default();
    if s(v, "type").starts_with("environment.") {
        let mut out = Imported::new("insomnia-environment");
        out.environments = environments;
        out.warnings = w;
        return Ok(out);
    }
    let items = arr(v, "collection").iter().filter_map(|i| v5_item(i, 0, &mut w)).collect();
    if v.get("cookieJar").is_some_and(|c| !arr(c, "cookies").is_empty()) {
        w.push("cookies were not imported".into());
    }
    if s(v, "type").starts_with("mock.") || s(v, "type").starts_with("spec.") {
        w.push(format!("`{}` content beyond requests and environments was not imported", s(v, "type")));
    }
    let c = Collection { name: title.into(), docs: st(&v["meta"], "description"), environments, items, ..Default::default() };
    Ok(Imported::one("insomnia-v5", c, w))
}

fn v5_environments(base: &Value, w: &mut Vec<String>) -> Vec<Environment> {
    let named = |e: &Value, fallback: &str, w: &mut Vec<String>| {
        let name = match s(e, "name") { "" => fallback.to_owned(), n => n.to_owned() };
        Environment { color: st(e, "color"), variables: variables(&e["data"], &name, w), name, ..Default::default() }
    };
    let subs = arr(base, "subEnvironments");
    if subs.is_empty() && base["data"].as_object().is_none_or(|o| o.is_empty()) {
        return vec![];
    }
    let root = named(base, "Base Environment", w);
    let parent = root.id.clone();
    let mut out = vec![root];
    for (i, sub) in subs.iter().enumerate() {
        out.push(Environment { extends: Some(parent.clone()), ..named(sub, &format!("Environment {}", i + 1), w) });
    }
    out
}

fn v5_item(v: &Value, depth: usize, w: &mut Vec<String>) -> Option<Item> {
    let name = match s(v, "name") { "" => "Untitled", n => n }.to_owned();
    let docs = st(&v["meta"], "description");
    let scripts = Scripts { pre_request: code(&v["scripts"]["preRequest"], &name, w), post_response: code(&v["scripts"]["afterResponse"], &name, w) };
    if v.get("children").is_some() {
        let items = if depth < 32 {
            arr(v, "children").iter().filter_map(|c| v5_item(c, depth + 1, w)).collect()
        } else {
            w.push(format!("{name}: folders nested too deeply"));
            vec![]
        };
        return Some(Item::Folder(Folder { docs, auth: auth(&v["authentication"], &name, w), scripts, headers: rows(v, "headers", &name, w), variables: variables(&v["environment"], &name, w), items, name, ..Default::default() }));
    }
    let url = text(v, "url", &name, w);
    let mut r = if v.get("protoFileId").is_some() || v.get("protoMethodName").is_some() {
        w.push(format!("{name}: gRPC proto files are not part of the export; server reflection is assumed"));
        let tls = url.starts_with("grpcs://") || url.starts_with("https://");
        Request { url, method: "POST".into(), protocol: Protocol::Grpc { proto_files: vec![], import_paths: vec![], use_reflection: true, method: s(v, "protoMethodName").trim_start_matches('/').into(), message: template(s(&v["body"], "text"), &name, w), metadata: rows(v, "metadata", &name, w), tls }, ..Default::default() }
    } else if s(v, "method").is_empty() && (url.starts_with("ws") || s(&v["meta"], "id").starts_with("ws-req")) {
        websocket(url, String::new())
    } else if v.get("url").is_some() || v.get("method").is_some() {
        Request { method: match s(v, "method") { "" => "GET".into(), m => m.to_owned() }, url, body: body(&v["body"], &name, w), ..Default::default() }
    } else {
        w.push(format!("{name}: unknown entry was not imported"));
        return None;
    };
    common(v, &name, &mut r, w);
    r.docs = docs;
    r.scripts = scripts;
    r.name = name;
    Some(Item::Request(Box::new(r)))
}

/// Parameters, headers, authentication and settings, which v4 and v5 spell alike apart from setting names.
fn common(v: &Value, name: &str, r: &mut Request, w: &mut Vec<String>) {
    let (url, inline) = split_url(&r.url);
    r.url = url;
    r.params = inline;
    r.params.extend(rows(v, "parameters", name, w));
    r.path_vars = rows(v, "pathParameters", name, w);
    r.headers = rows(v, "headers", name, w);
    r.auth = auth(&v["authentication"], name, w);
    let get = |v5: &str, v4: &str| v["settings"].get(v5).or_else(|| v.get(v4)).cloned().unwrap_or_default();
    if get("encodeUrl", "settingEncodeUrl") == Value::Bool(false) {
        r.settings.encode_url = Some(false);
    }
    match get("followRedirects", "settingFollowRedirects").as_str() {
        Some("on") => r.settings.follow_redirects = Some(true),
        Some("off") => r.settings.follow_redirects = Some(false),
        _ => {}
    }
    let cookies_off = |v5: &str, sub: &str, v4: &str| v["settings"].get(v5).and_then(|c| c.get(sub)).or_else(|| v.get(v4)) == Some(&Value::Bool(false));
    if cookies_off("cookies", "send", "settingSendCookies") || cookies_off("cookies", "store", "settingStoreCookies") {
        r.settings.disable_cookies = Some(true);
    }
}

// ---- v4 ----

fn v4(v: &Value) -> Result<Imported> {
    let mut w = vec![];
    // every id once: parents then form trees, and a cycle or repeated id cannot multiply anything
    let mut ids = std::collections::HashSet::new();
    let mut repeated = 0usize;
    let resources: Vec<&Value> = arr(v, "resources").iter().filter(|r| {
        let first = s(r, "_id").is_empty() || ids.insert(s(r, "_id"));
        repeated += usize::from(!first);
        first
    }).collect();
    if repeated > 0 {
        w.push(format!("{repeated} resources repeating an earlier id were skipped"));
    }
    let mut children: IndexMap<&str, Vec<&Value>> = IndexMap::new();
    for &r in &resources {
        children.entry(s(r, "parentId")).or_default().push(r);
    }
    for list in children.values_mut() {
        list.sort_by(|a, b| a["metaSortKey"].as_f64().unwrap_or(0.0).total_cmp(&b["metaSortKey"].as_f64().unwrap_or(0.0)));
    }
    let known = ["workspace", "request_group", "request", "environment", "websocket_request", "grpc_request", "websocket_payload", "cookie_jar", "api_spec"];
    for &r in &resources {
        let kind = s(r, "_type");
        if !known.contains(&kind) {
            w.push(format!("{}: `{kind}` was not imported", s(r, "name")));
        } else if kind == "cookie_jar" && !arr(r, "cookies").is_empty() {
            w.push("cookies were not imported".into());
        } else if kind == "api_spec" && !s(r, "contents").is_empty() {
            w.push(format!("{}: the API spec was not imported", s(r, "fileName")));
        }
    }
    let mut out = Imported::new("insomnia-v4");
    let mut seen = std::collections::HashSet::new();
    for ws in resources.iter().filter(|r| s(r, "_type") == "workspace" && !s(r, "_id").is_empty()) {
        let id = s(ws, "_id");
        let items = v4_items(id, &children, &mut seen, 0, &mut w);
        let mut environments = vec![];
        let env = |e: &Value, w: &mut Vec<String>| {
            let name = match s(e, "name") { "" => "Environment".to_owned(), n => n.to_owned() };
            Environment { color: st(e, "color"), variables: variables(&e["data"], &name, w), name, ..Default::default() }
        };
        for base in children.get(id).into_iter().flatten().filter(|r| s(r, "_type") == "environment") {
            let root = env(base, &mut w);
            let parent = root.id.clone();
            let subs: Vec<Environment> = children.get(s(base, "_id")).into_iter().flatten().filter(|r| s(r, "_type") == "environment").map(|e| Environment { extends: Some(parent.clone()), ..env(e, &mut w) }).collect();
            if !subs.is_empty() || !root.variables.is_empty() {
                environments.push(root);
                environments.extend(subs);
            }
        }
        out.collections.push(Collection { name: st(ws, "name"), docs: st(ws, "description"), environments, items, ..Default::default() });
    }
    if out.collections.is_empty() {
        bail!("the Insomnia export contains no workspace");
    }
    out.warnings = w;
    Ok(out)
}

fn v4_items(parent: &str, children: &IndexMap<&str, Vec<&Value>>, seen: &mut std::collections::HashSet<*const Value>, depth: usize, w: &mut Vec<String>) -> Vec<Item> {
    let mut out = vec![];
    for &v in children.get(parent).into_iter().flatten() {
        if !seen.insert(std::ptr::from_ref::<Value>(v)) {
            continue;
        }
        let name = match s(v, "name") { "" => "Untitled", n => n }.to_owned();
        let scripts = Scripts { pre_request: code(&v["preRequestScript"], &name, w), post_response: code(&v["afterResponseScript"], &name, w) };
        let docs = st(v, "description");
        let mut r = match s(v, "_type") {
            "request_group" => {
                // a cycle in parent ids would otherwise recurse forever
                let items = if s(v, "_id").is_empty() { vec![] } else if depth < 32 { v4_items(s(v, "_id"), children, seen, depth + 1, w) } else { w.push(format!("{name}: folders nested too deeply")); vec![] };
                out.push(Item::Folder(Folder { docs, auth: auth(&v["authentication"], &name, w), scripts, headers: rows(v, "headers", &name, w), variables: variables(&v["environment"], &name, w), items, name, ..Default::default() }));
                continue;
            }
            "request" => Request { method: match s(v, "method") { "" => "GET".into(), m => m.to_owned() }, url: text(v, "url", &name, w), body: body(&v["body"], &name, w), ..Default::default() },
            "websocket_request" => {
                let message = children.get(s(v, "_id")).and_then(|p| p.first()).map(|p| template(s(p, "value"), &name, w)).unwrap_or_default();
                websocket(text(v, "url", &name, w), message)
            }
            "grpc_request" => {
                w.push(format!("{name}: gRPC proto files are not imported; server reflection is assumed"));
                let url = text(v, "url", &name, w);
                let tls = url.starts_with("grpcs://") || url.starts_with("https://");
                Request { url, method: "POST".into(), protocol: Protocol::Grpc { proto_files: vec![], import_paths: vec![], use_reflection: true, method: s(v, "protoMethodName").trim_start_matches('/').into(), message: template(s(&v["body"], "text"), &name, w), metadata: rows(v, "metadata", &name, w), tls }, ..Default::default() }
            }
            _ => continue,
        };
        common(v, &name, &mut r, w);
        r.docs = docs;
        r.scripts = scripts;
        r.name = name;
        out.push(Item::Request(Box::new(r)));
    }
    out
}
