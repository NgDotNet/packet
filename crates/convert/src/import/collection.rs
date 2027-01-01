//! Collection-format JSON: collections v1/v2.0/v2.1, environments, globals and data dumps.
use super::Imported;
use crate::declare;
use crate::util::*;
use anyhow::{Result, bail};
use packet_core::*;
use indexmap::IndexMap;
use serde_json::Value;

pub fn import(name: &str, v: &Value) -> Result<Imported> {
    if let Some(c) = v.get("collection").filter(|c| c.is_object()) {
        return import(name, c);
    }
    if let Some(e) = v.get("environment").filter(|e| e.is_object()) {
        return import(name, e);
    }
    let mut w = vec![];
    if v.get("item").is_some() && v.get("info").is_some() {
        let schema = s(&v["info"], "schema");
        let format = if schema.contains("v2.0") { "collection-v2.0" } else { "collection-v2.1" };
        let c = v2(v, &mut w);
        return Ok(Imported::one(format, c, w));
    }
    if v.get("requests").is_some_and(Value::is_array) && (v.get("name").is_some() || v.get("order").is_some()) {
        let c = v1(v, &mut w);
        return Ok(Imported::one("collection-v1", c, w));
    }
    if v.get("collections").is_some() || v.get("environments").is_some() {
        return Ok(dump(v));
    }
    if v.get("values").is_some_and(Value::is_array) {
        let vars = variables(arr(v, "values"));
        if s(v, "_postman_variable_scope") == "globals" {
            let mut i = Imported::new("globals");
            i.globals = vars;
            return Ok(i);
        }
        let mut i = Imported::new("environment");
        let n = s(v, "name");
        let mut e = Environment { name: if n.is_empty() { name.into() } else { n.into() }, variables: vars, ..Default::default() };
        if !s(v, "id").is_empty() {
            e.id = s(v, "id").into();
        }
        i.environments.push(e);
        return Ok(i);
    }
    bail!("unrecognised document: not a collection, environment, data dump, OpenAPI or HAR file")
}

fn dump(v: &Value) -> Imported {
    let mut out = Imported::new("data-dump");
    for c in arr(v, "collections") {
        if c.get("item").is_some() {
            out.collections.push(v2(c, &mut out.warnings));
        } else {
            out.collections.push(v1(c, &mut out.warnings));
        }
    }
    for e in arr(v, "environments") {
        let vars = variables(arr(e, "values"));
        if s(e, "_postman_variable_scope") == "globals" {
            out.globals.extend(vars);
        } else {
            out.environments.push(Environment { name: st(e, "name"), variables: vars, ..Default::default() });
        }
    }
    let globals = match v.get("globals") {
        Some(g) if g.get("values").is_some() => arr(g, "values"),
        _ => arr(v, "globals"),
    };
    out.globals.extend(variables(globals));
    if !arr(v, "headerPresets").is_empty() {
        out.warnings.push("header presets are not supported and were skipped".into());
    }
    out
}

fn variables(list: &[Value]) -> Vec<Variable> {
    list.iter()
        .filter(|x| x.is_object())
        .map(|x| {
            let value = st(x, "value");
            let key = if x.get("key").is_some() { st(x, "key") } else { st(x, "id") };
            Variable {
                enabled: !flag(x, "disabled") && x.get("enabled").and_then(Value::as_bool).unwrap_or(true),
                key,
                initial: value.clone(),
                value,
                secret: s(x, "type") == "secret",
                description: description(x.get("description")),
            }
        })
        .collect()
}

fn description(v: Option<&Value>) -> String {
    match v {
        Some(Value::String(s)) => s.clone(),
        Some(o @ Value::Object(_)) => st(o, "content"),
        _ => String::new(),
    }
}

fn kv(x: &Value) -> KeyValue {
    KeyValue { enabled: !flag(x, "disabled") && x.get("enabled").and_then(Value::as_bool).unwrap_or(true), key: st(x, "key"), value: st(x, "value"), description: description(x.get("description")) }
}

fn scripts(v: &Value) -> Scripts {
    let mut out = Scripts::default();
    for e in arr(v, "event") {
        let exec = e.pointer("/script/exec");
        let code = match exec {
            Some(Value::Array(lines)) => lines.iter().map(scalar).collect::<Vec<_>>().join("\n"),
            Some(other) => scalar(other),
            None => String::new(),
        };
        let slot = match s(e, "listen") {
            "prerequest" => &mut out.pre_request,
            "test" => &mut out.post_response,
            _ => continue,
        };
        if !slot.is_empty() && !code.is_empty() {
            slot.push('\n');
        }
        slot.push_str(&code);
    }
    out
}

/// v2.1 stores auth settings as `[{key,value}]`, v2.0 as an object.
fn auth_params(a: &Value, kind: &str) -> IndexMap<String, String> {
    match a.get(kind) {
        Some(Value::Array(rows)) => rows.iter().map(|r| (st(r, "key"), r.get("value").map(scalar).unwrap_or_default())).filter(|(k, _)| !k.is_empty()).collect(),
        Some(Value::Object(o)) => o.iter().map(|(k, v)| (k.clone(), scalar(v))).collect(),
        _ => IndexMap::new(),
    }
}

pub(super) fn auth(a: Option<&Value>, w: &mut Vec<String>) -> Auth {
    let Some(a) = a.filter(|a| a.is_object()) else { return Auth::Inherit };
    let kind = s(a, "type");
    let p = auth_params(a, kind);
    build_auth(kind, p, w)
}

pub(super) fn build_auth(kind: &str, mut p: IndexMap<String, String>, w: &mut Vec<String>) -> Auth {
    let mut take = |k: &str| p.shift_remove(k).unwrap_or_default();
    match kind {
        "" | "inherit" => Auth::Inherit,
        "noauth" | "none" => Auth::None,
        "basic" => Auth::Basic { username: take("username"), password: take("password") },
        "bearer" => Auth::Bearer { token: take("token") },
        "apikey" => Auth::ApiKey { key: take("key"), value: take("value"), placement: if take("in") == "query" { Placement::Query } else { Placement::Header } },
        "oauth2" => Auth::OAuth2 { config: Box::new(oauth2(p, w)) },
        "digest" => Auth::Digest { params: p },
        "oauth1" => Auth::OAuth1 { params: p },
        "hawk" => Auth::Hawk { params: p },
        "awsv4" => Auth::AwsV4 { params: p },
        "ntlm" => Auth::Ntlm { params: p },
        "edgegrid" => Auth::EdgeGrid { params: p },
        "asap" => Auth::Asap { params: p },
        "jwt" => Auth::Jwt { params: p },
        other => {
            w.push(format!("unsupported auth type `{other}` was replaced by no auth"));
            Auth::None
        }
    }
}

fn oauth2(p: IndexMap<String, String>, w: &mut Vec<String>) -> OAuth2 {
    let mut o = OAuth2::default();
    for (k, v) in p {
        match k.as_str() {
            "grant_type" => o.grant = match v.as_str() {
                "authorization_code_with_pkce" => Grant::AuthorizationCodePkce,
                "implicit" => Grant::Implicit,
                "password_credentials" | "password" => Grant::Password,
                "client_credentials" => Grant::ClientCredentials,
                _ => Grant::AuthorizationCode,
            },
            "tokenName" => o.token_name = v,
            "authUrl" => o.auth_url = v,
            "accessTokenUrl" => o.token_url = v,
            "refreshTokenUrl" => o.refresh_url = v,
            "clientId" => o.client_id = v,
            "clientSecret" => o.client_secret = v,
            "username" => o.username = v,
            "password" => o.password = v,
            "scope" => o.scope = v,
            "state" => o.state = v,
            "redirect_uri" | "callBackUrl" => o.redirect_uri = v,
            "client_authentication" => o.client_auth_in_body = v == "body",
            "challengeAlgorithm" => o.pkce_plain = v.eq_ignore_ascii_case("plain"),
            "code_verifier" => o.code_verifier = v,
            "headerPrefix" => o.header_prefix = v,
            "addTokenTo" => o.placement = match v.as_str() { "queryParams" | "query" => Placement::Query, "body" => Placement::Body, _ => Placement::Header },
            "tokenType" => o.use_id_token = v == "id_token" || o.use_id_token,
            "useIdToken" => o.use_id_token = v == "true",
            "credentialsId" => o.credentials_id = v,
            "autoFetchToken" => o.auto_fetch = v == "true",
            "autoRefreshToken" => o.auto_refresh = v == "true",
            "accessToken" => o.token.access_token = v,
            "refreshToken" => o.token.refresh_token = v,
            "authRequestParams" | "tokenRequestParams" | "refreshRequestParams" => {
                let parsed = serde_json::from_str::<Vec<Value>>(&v).unwrap_or_default();
                for x in &parsed {
                    let place = match s(x, "send_as") { "request_header" => Placement::Header, "request_url" => Placement::Query, _ => continue };
                    let prefix = if k == "tokenRequestParams" { "token" } else { "refresh" };
                    o.param_places.insert(format!("{prefix}:{}", st(x, "key")), place);
                }
                let rows: Vec<KeyValue> = parsed
                    .iter()
                    .map(|x| KeyValue { enabled: x.get("enabled").and_then(Value::as_bool).unwrap_or(true), ..kv(x) })
                    .collect();
                match k.as_str() { "authRequestParams" => o.auth_params = rows, "tokenRequestParams" => o.token_params = rows, _ => o.refresh_params = rows }
            }
            "resource" | "audience" => {
                let list: Vec<String> = serde_json::from_str(&v).unwrap_or_else(|_| if v.is_empty() { vec![] } else { vec![v.clone()] });
                if k == "resource" { o.resources = list } else { o.audiences = list }
            }
            _ => w.push(format!("OAuth 2.0 setting `{k}` has no equivalent and was dropped")),
        }
    }
    o
}

pub(super) fn settings(v: Option<&Value>, w: &mut Vec<String>) -> RequestSettings {
    let mut s = RequestSettings::default();
    let Some(o) = v.and_then(Value::as_object) else { return s };
    for (k, v) in o {
        let b = v.as_bool();
        match k.as_str() {
            "followRedirects" => s.follow_redirects = b,
            "maxRedirects" => s.max_redirects = v.as_u64().and_then(|x| u32::try_from(x).ok()),
            "followOriginalHttpMethod" => s.keep_method_on_redirect = b,
            "followAuthorizationHeader" => s.keep_auth_on_redirect = b,
            "removeRefererHeaderOnRedirect" => s.strip_referer_on_redirect = b,
            "strictSSL" => s.verify_tls = b,
            "disableUrlEncoding" => s.encode_url = b.map(|x| !x),
            "disableCookies" => s.disable_cookies = b,
            "disableBodyPruning" => s.send_body_always = b,
            "requestTimeout" => s.timeout_ms = v.as_u64(),
            "maxResponseSize" => s.max_response_bytes = v.as_u64(),
            "protocolVersion" => s.version = match scalar(v).as_str() { "http1" => Some(HttpVersion::Http1), "http2" => Some(HttpVersion::Http2), "auto" => Some(HttpVersion::Auto), _ => None },
            "tlsDisabledProtocols" => s.disabled_tls = v.as_array().map(|a| a.iter().map(scalar).collect()),
            "tlsCipherSelection" => s.ciphers = v.as_array().map(|a| a.iter().map(scalar).collect()),
            "disabledSystemHeaders" => s.disabled_auto_headers = v.as_object().map(|m| m.iter().filter(|(_, on)| on.as_bool() == Some(true)).map(|(k, _)| k.to_ascii_lowercase().replace("postman-token", "packet-token")).collect()).unwrap_or_default(),
            other => w.push(format!("setting `{other}` is not supported")),
        }
    }
    s
}

fn url_of(u: Option<&Value>) -> (String, Vec<KeyValue>, Vec<KeyValue>) {
    match u {
        Some(Value::String(raw)) => {
            let (base, q) = split_url(raw);
            (base, q, vec![])
        }
        Some(o @ Value::Object(_)) => {
            let raw = s(o, "raw");
            let (mut base, mut query) = split_url(raw);
            if raw.is_empty() {
                let join = |v: Option<&Value>, sep: &str| match v {
                    Some(Value::Array(a)) => a.iter().map(|x| if x.is_object() { st(x, "value") } else { scalar(x) }).collect::<Vec<_>>().join(sep),
                    Some(x) => scalar(x),
                    None => String::new(),
                };
                let host = join(o.get("host"), ".");
                let path = join(o.get("path"), "/");
                if !s(o, "protocol").is_empty() {
                    base = format!("{}://", s(o, "protocol"));
                }
                base.push_str(&host);
                if !st(o, "port").is_empty() {
                    base = format!("{base}:{}", st(o, "port"));
                }
                if !path.is_empty() {
                    base = format!("{base}/{path}");
                }
            }
            if o.get("query").is_some_and(Value::is_array) {
                query = arr(o, "query").iter().map(kv).collect();
            }
            let vars = arr(o, "variable").iter().map(|x| {
                let mut p = kv(x);
                if p.key.is_empty() {
                    p.key = st(x, "id");
                }
                p
            }).collect();
            (base, query, vars)
        }
        _ => Default::default(),
    }
}

fn headers_of(v: Option<&Value>) -> Vec<KeyValue> {
    match v {
        Some(Value::Array(a)) => a.iter().filter_map(|h| match h {
            Value::String(line) => header_line(line),
            h => Some(kv(h)),
        }).collect(),
        Some(Value::String(block)) => block.lines().filter_map(header_line).collect(),
        _ => vec![],
    }
}

fn header_line(line: &str) -> Option<KeyValue> {
    let line = line.trim();
    if line.is_empty() {
        return None;
    }
    let (enabled, line) = match line.strip_prefix("//") {
        Some(l) => (false, l.trim()),
        None => (true, line),
    };
    let (k, v) = line.split_once(':').unwrap_or((line, ""));
    Some(KeyValue { enabled, ..KeyValue::new(k.trim(), v.trim()) })
}

fn body_of(b: Option<&Value>, w: &mut Vec<String>) -> Body {
    let Some(b) = b.filter(|b| b.is_object()) else { return Body::None };
    if flag(b, "disabled") {
        w.push("a disabled body was not imported".into());
        return Body::None;
    }
    match s(b, "mode") {
        "raw" => {
            let lang = match b.pointer("/options/raw/language").and_then(Value::as_str) {
                Some("json") => RawLang::Json,
                Some("xml") => RawLang::Xml,
                Some("html") => RawLang::Html,
                Some("javascript") => RawLang::Javascript,
                _ => RawLang::Text,
            };
            Body::Raw { lang, text: st(b, "raw") }
        }
        "urlencoded" => Body::UrlEncoded { fields: arr(b, "urlencoded").iter().map(kv).collect() },
        "formdata" => Body::FormData { parts: arr(b, "formdata").iter().map(part).collect() },
        "file" => Body::Binary { path: b.get("file").map(|f| st(f, "src")).unwrap_or_default() },
        "graphql" => {
            let g = &b["graphql"];
            let variables = match g.get("variables") {
                Some(Value::String(s)) => s.clone(),
                Some(Value::Null) | None => String::new(),
                Some(o) => pretty(o),
            };
            Body::GraphQl { query: st(g, "query"), variables, operation: st(g, "operationName") }
        }
        "" => Body::None,
        other => {
            w.push(format!("unsupported body mode `{other}`"));
            Body::None
        }
    }
}

fn part(x: &Value) -> FormPart {
    let is_file = s(x, "type") == "file";
    let files = match x.get("src") {
        Some(Value::Array(a)) => a.iter().map(scalar).collect(),
        Some(Value::String(p)) if !p.is_empty() => vec![p.clone()],
        _ => vec![],
    };
    FormPart { enabled: !flag(x, "disabled"), key: st(x, "key"), value: st(x, "value"), files, is_file, content_type: st(x, "contentType"), file_name: st(x, "fileName"), description: description(x.get("description")) }
}

fn example(x: &Value) -> Example {
    let orig = x.get("originalRequest");
    let (mut url, query, _) = url_of(orig.and_then(|o| o.get("url")));
    // examples keep the query inline, as they have no param table
    if let Some(raw) = orig.and_then(|o| o.pointer("/url/raw")).and_then(Value::as_str) {
        url = raw.into();
    } else if !query.is_empty() {
        url = format!("{url}?{}", query.iter().filter(|q| q.enabled).map(|q| format!("{}={}", q.key, q.value)).collect::<Vec<_>>().join("&"));
    }
    let request_body = match orig.and_then(|o| o.get("body")) {
        Some(b) if b.get("raw").is_some() => st(b, "raw"),
        Some(b) if b.get("urlencoded").is_some() => form_body(&arr(b, "urlencoded").iter().map(kv).collect::<Vec<_>>()),
        _ => String::new(),
    };
    Example {
        id: if s(x, "id").is_empty() { new_id() } else { st(x, "id") },
        name: st(x, "name"),
        method: orig.map(|o| st(o, "method")).unwrap_or_default(),
        url,
        request_body,
        status: x.get("code").and_then(Value::as_u64).and_then(|c| u16::try_from(c).ok()).unwrap_or(0),
        reason: st(x, "status"),
        headers: headers_of(x.get("header")),
        body: st(x, "body"), ..Default::default()
    }
}

fn item(v: &Value, w: &mut Vec<String>) -> Item {
    let id = || [s(v, "id"), s(v, "_postman_id")].into_iter().find(|i| !i.is_empty()).map(str::to_owned).unwrap_or_else(new_id);
    let name = st(v, "name");
    if let Some(children) = v.get("item").and_then(Value::as_array) {
        let mut f = Folder {
            id: id(),
            name,
            docs: description(v.get("description")),
            auth: auth(v.get("auth"), w),
            scripts: scripts(v),
            settings: settings(v.get("protocolProfileBehavior"), w),
            variables: variables(arr(v, "variable")),
            items: children.iter().map(|c| item(c, w)).collect(), ..Default::default()
        };
        if let Some(k) = declare::restore(v, &mut f.scripts, w) {
            f.headers = k.headers;
            f.captures = k.captures;
            f.tags = k.tags;
            f.variables = k.variables.unwrap_or_default();
        }
        return Item::Folder(f);
    }
    let mut r = Request { id: id(), name, scripts: scripts(v), settings: settings(v.get("protocolProfileBehavior"), w), ..Default::default() };
    match v.get("request") {
        Some(Value::String(url)) => {
            (r.url, r.params) = split_url(url);
        }
        Some(q) => {
            if !s(q, "method").is_empty() {
                r.method = st(q, "method");
            }
            (r.url, r.params, r.path_vars) = url_of(q.get("url"));
            r.headers = headers_of(q.get("header"));
            r.body = body_of(q.get("body"), w);
            r.auth = auth(q.get("auth"), w);
            r.docs = description(q.get("description"));
        }
        None => w.push(format!("item `{}` has neither request nor children", r.name)),
    }
    if let Some(p) = v.get("x-packet-protocol") {
        match serde_json::from_value(p.clone()) {
            Ok(p) => r.protocol = p,
            Err(_) => w.push(format!("item `{}`: unknown protocol data ignored", r.name)),
        }
    }
    r.options = obj(v, "x-packet-options").map(|(k, x)| (k.clone(), scalar(x))).collect();
    r.examples = arr(v, "response").iter().map(example).collect();
    r.variables = variables(arr(v, "variable"));
    if let Some(k) = declare::restore(v, &mut r.scripts, w) {
        k.strip_headers(&mut r.headers);
        r.captures = k.captures;
        r.asserts = k.asserts;
        r.tags = k.tags;
        r.variables = k.variables.unwrap_or_default();
    }
    Item::Request(Box::new(r))
}

fn v2(v: &Value, w: &mut Vec<String>) -> Collection {
    let info = &v["info"];
    let root_auth = match auth(v.get("auth"), w) {
        Auth::Inherit => Auth::None,
        a => a,
    };
    let mut root_scripts = scripts(v);
    let (headers, captures, tags) = declare::restore(v, &mut root_scripts, w).map(|k| (k.headers, k.captures, k.tags)).unwrap_or_default();
    Collection {
        headers,
        captures,
        tags,
        id: if s(info, "_postman_id").is_empty() { new_id() } else { st(info, "_postman_id") },
        name: if s(info, "name").is_empty() { st(v, "name") } else { st(info, "name") },
        docs: description(info.get("description")),
        auth: root_auth,
        scripts: root_scripts,
        settings: settings(v.get("protocolProfileBehavior"), w),
        variables: variables(arr(v, "variable")),
        items: arr(v, "item").iter().map(|i| item(i, w)).collect(), ..Default::default()
    }
}

fn v1_scripts(v: &Value) -> Scripts {
    if !arr(v, "events").is_empty() {
        return scripts(&serde_json::json!({ "event": v["events"] }));
    }
    Scripts { pre_request: st(v, "preRequestScript"), post_response: st(v, "tests") }
}

fn v1_auth(v: &Value, w: &mut Vec<String>) -> Auth {
    if v.get("auth").is_some_and(Value::is_object) {
        return auth(v.get("auth"), w);
    }
    let helper = s(v, "currentHelper");
    if helper.is_empty() || helper == "normal" {
        return Auth::Inherit;
    }
    let kind = match helper {
        "basicAuth" => "basic", "bearerAuth" => "bearer", "digestAuth" => "digest", "oAuth1" => "oauth1", "oAuth2" => "oauth2",
        "hawkAuth" => "hawk", "awsSigV4" => "awsv4", "ntlmAuth" => "ntlm", other => other,
    };
    let p = v.get("helperAttributes").and_then(Value::as_object).map(|o| o.iter().filter(|(k, _)| *k != "id").map(|(k, v)| (k.clone(), scalar(v))).collect()).unwrap_or_default();
    build_auth(kind, p, w)
}

fn v1_request(v: &Value, w: &mut Vec<String>) -> Request {
    let mut r = Request { id: if s(v, "id").is_empty() { new_id() } else { st(v, "id") }, name: st(v, "name"), docs: description(v.get("description")), ..Default::default() };
    if !s(v, "method").is_empty() {
        r.method = st(v, "method");
    }
    (r.url, r.params) = split_url(s(v, "url"));
    if !arr(v, "queryParams").is_empty() {
        r.params = arr(v, "queryParams").iter().map(kv).collect();
    }
    r.path_vars = if arr(v, "pathVariableData").is_empty() {
        obj(v, "pathVariables").map(|(k, x)| KeyValue::new(k.clone(), scalar(x))).collect()
    } else {
        arr(v, "pathVariableData").iter().map(kv).collect()
    };
    r.headers = if arr(v, "headerData").is_empty() { headers_of(v.get("headers")) } else { arr(v, "headerData").iter().map(kv).collect() };
    let data = arr(v, "data");
    r.body = match s(v, "dataMode") {
        "raw" => {
            let text = if v.get("rawModeData").is_some() { st(v, "rawModeData") } else { st(v, "data") };
            let lang = header(&r.headers, "content-type").map(lang_for_mime).unwrap_or(RawLang::Text);
            if text.is_empty() { Body::None } else { Body::Raw { lang, text } }
        }
        "urlencoded" => Body::UrlEncoded { fields: data.iter().map(kv).collect() },
        "params" => Body::FormData { parts: data.iter().map(|d| {
            let mut p = part(d);
            if p.is_file && p.files.is_empty() && !p.value.is_empty() {
                p.files = vec![std::mem::take(&mut p.value)];
            }
            p.enabled = d.get("enabled").and_then(Value::as_bool).unwrap_or(true);
            p
        }).collect() },
        "binary" => Body::Binary { path: st(v, "rawModeData") },
        "graphql" => body_of(Some(&serde_json::json!({ "mode": "graphql", "graphql": v["graphqlModeData"] })), w),
        _ => Body::None,
    };
    r.auth = v1_auth(v, w);
    r.scripts = v1_scripts(v);
    r.examples = arr(v, "responses").iter().map(|x| Example {
        id: new_id(),
        name: st(x, "name"),
        method: x.pointer("/requestObject/method").map(scalar).unwrap_or_default(),
        url: x.pointer("/requestObject/url").map(scalar).unwrap_or_default(),
        request_body: String::new(),
        status: x.pointer("/responseCode/code").and_then(Value::as_u64).and_then(|c| u16::try_from(c).ok()).unwrap_or(0),
        reason: x.pointer("/responseCode/name").map(scalar).unwrap_or_default(),
        headers: headers_of(x.get("headers")),
        body: st(x, "text"), ..Default::default()
    }).collect();
    r
}

fn v1(v: &Value, w: &mut Vec<String>) -> Collection {
    // a missing or repeated id must not make a request disappear
    let mut requests: IndexMap<String, &Value> = IndexMap::new();
    for (i, r) in arr(v, "requests").iter().enumerate() {
        let mut id = st(r, "id");
        if id.is_empty() || requests.contains_key(&id) {
            id = format!("\u{1}{i}");
        }
        requests.insert(id, r);
    }
    let folders: IndexMap<String, &Value> = arr(v, "folders").iter().map(|f| (st(f, "id"), f)).collect();
    let mut used_r = std::collections::HashSet::new();
    let mut used_f = std::collections::HashSet::new();

    #[allow(clippy::too_many_arguments)]
    fn folder<'a>(id: &str, depth: usize, folders: &IndexMap<String, &'a Value>, requests: &IndexMap<String, &'a Value>, used_r: &mut std::collections::HashSet<String>, used_f: &mut std::collections::HashSet<String>, w: &mut Vec<String>) -> Option<Item> {
        let f = folders.get(id)?;
        if depth > 64 || !used_f.insert(id.to_owned()) {
            return None;
        }
        let mut items = vec![];
        for child in arr(f, "folders_order") {
            items.extend(folder(&scalar(child), depth + 1, folders, requests, used_r, used_f, w));
        }
        for rid in arr(f, "order") {
            let rid = scalar(rid);
            if let Some(r) = requests.get(&rid)
                && used_r.insert(rid)
            {
                items.push(Item::Request(Box::new(v1_request(r, w))));
            }
        }
        Some(Item::Folder(Folder { id: id.to_owned(), name: st(f, "name"), docs: description(f.get("description")), auth: v1_auth(f, w), scripts: v1_scripts(f), items, ..Default::default() }))
    }

    let child: std::collections::HashSet<String> = folders.values().flat_map(|f| arr(f, "folders_order").iter().map(scalar)).collect();
    let mut roots: Vec<String> = arr(v, "folders_order").iter().map(scalar).collect();
    roots.extend(folders.keys().filter(|k| !child.contains(*k)).cloned());
    roots.extend(folders.keys().cloned());
    let mut items = vec![];
    for id in roots {
        items.extend(folder(&id, 0, &folders, &requests, &mut used_r, &mut used_f, w));
    }
    let mut ordered: Vec<String> = arr(v, "order").iter().map(scalar).collect();
    ordered.extend(requests.keys().cloned());
    for id in ordered {
        if let Some(r) = requests.get(&id)
            && used_r.insert(id)
        {
            items.push(Item::Request(Box::new(v1_request(r, w))));
        }
    }
    let root_auth = match v1_auth(v, w) {
        Auth::Inherit => Auth::None,
        a => a,
    };
    Collection {
        id: if s(v, "id").is_empty() { new_id() } else { st(v, "id") },
        name: st(v, "name"),
        docs: description(v.get("description")),
        auth: root_auth,
        scripts: v1_scripts(v),
        variables: variables(arr(v, "variables")),
        items,
        ..Default::default()
    }
}
