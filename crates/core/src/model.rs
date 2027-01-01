//! The contract every other crate builds on. Extend with `#[serde(default)]` fields only.
use indexmap::IndexMap;
use serde::{Deserialize, Serialize};

pub type Id = String;
pub fn new_id() -> Id { uuid::Uuid::now_v7().to_string() }
fn yes() -> bool { true }

/// Row in any key/value table (params, headers, urlencoded, metadata, variables).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct KeyValue { pub enabled: bool, pub key: String, pub value: String, pub description: String }
impl Default for KeyValue { fn default() -> Self { Self { enabled: true, key: String::new(), value: String::new(), description: String::new() } } }
impl KeyValue { pub fn new(k: impl Into<String>, v: impl Into<String>) -> Self { Self { key: k.into(), value: v.into(), ..Default::default() } } }

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Variable { pub enabled: bool, pub key: String, pub value: String, pub initial: String, pub secret: bool, pub description: String }
impl Default for Variable { fn default() -> Self { Self { enabled: true, key: String::new(), value: String::new(), initial: String::new(), secret: false, description: String::new() } } }

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct FormPart { pub enabled: bool, pub key: String, pub value: String, pub files: Vec<String>, pub is_file: bool, pub content_type: String, pub file_name: String, pub description: String }
impl Default for FormPart { fn default() -> Self { Self { enabled: true, key: String::new(), value: String::new(), files: vec![], is_file: false, content_type: String::new(), file_name: String::new(), description: String::new() } } }

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RawLang { Text, #[default] Json, Xml, Html, Javascript }
impl RawLang {
    pub const ALL: [RawLang; 5] = [Self::Text, Self::Json, Self::Xml, Self::Html, Self::Javascript];
    pub fn mime(self) -> &'static str { match self { Self::Text => "text/plain", Self::Json => "application/json", Self::Xml => "application/xml", Self::Html => "text/html", Self::Javascript => "application/javascript" } }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "lowercase")]
pub enum Body {
    #[default] None,
    FormData { parts: Vec<FormPart> },
    UrlEncoded { fields: Vec<KeyValue> },
    Raw { lang: RawLang, text: String },
    Binary { path: String },
    GraphQl { query: String, variables: String, operation: String },
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Placement { #[default] Header, Query, Body }

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Grant { #[default] AuthorizationCode, AuthorizationCodePkce, Implicit, Password, ClientCredentials }

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct OAuth2Token { pub name: String, pub access_token: String, pub token_type: String, pub refresh_token: String, pub id_token: String, pub scope: String, pub expires_in: Option<i64>, pub obtained_at: i64 }

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct OAuth2 {
    pub grant: Grant, pub token_name: String, pub auth_url: String, pub token_url: String, pub refresh_url: String,
    pub client_id: String, pub client_secret: String, pub username: String, pub password: String, pub scope: String,
    pub state: String, pub redirect_uri: String, pub client_auth_in_body: bool, pub pkce_plain: bool, pub code_verifier: String,
    pub header_prefix: String, pub placement: Placement, pub use_id_token: bool, pub auto_refresh: bool,
    pub auth_params: Vec<KeyValue>, pub token_params: Vec<KeyValue>, pub refresh_params: Vec<KeyValue>,
    pub resources: Vec<String>, pub audiences: Vec<String>, pub token: OAuth2Token,
    /// Where extra token/refresh parameters go when not in the body. Keys: `token:<name>`, `refresh:<name>`.
    pub param_places: IndexMap<String, Placement>,
    /// Non-empty: every auth config with the same id shares one token (held by the engine, not in the file).
    pub credentials_id: String,
    /// Get a token when sending without one, including browser grants (interactive callers only).
    pub auto_fetch: bool,
}
impl Default for OAuth2 { fn default() -> Self { Self {
    grant: Grant::default(), token_name: String::new(), auth_url: String::new(), token_url: String::new(), refresh_url: String::new(),
    client_id: String::new(), client_secret: String::new(), username: String::new(), password: String::new(), scope: String::new(),
    state: String::new(), redirect_uri: "http://127.0.0.1:8765/callback".into(), client_auth_in_body: false, pkce_plain: false, code_verifier: String::new(),
    header_prefix: "Bearer".into(), placement: Placement::Header, use_id_token: false, auto_refresh: true,
    auth_params: vec![], token_params: vec![], refresh_params: vec![], resources: vec![], audiences: vec![], token: OAuth2Token::default(),
    param_places: IndexMap::new(), credentials_id: String::new(), auto_fetch: true,
} } }

/// `Params` variants hold string fields keyed by parameter name;
/// `net::auth::fields` lists the names and describes them for the UI.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum Auth {
    #[default] Inherit,
    None,
    Basic { username: String, password: String },
    Bearer { token: String },
    ApiKey { key: String, value: String, placement: Placement },
    OAuth2 { config: Box<OAuth2> },
    Digest { params: IndexMap<String, String> },
    OAuth1 { params: IndexMap<String, String> },
    Hawk { params: IndexMap<String, String> },
    AwsV4 { params: IndexMap<String, String> },
    Ntlm { params: IndexMap<String, String> },
    EdgeGrid { params: IndexMap<String, String> },
    Asap { params: IndexMap<String, String> },
    Jwt { params: IndexMap<String, String> },
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum HttpVersion { #[default] Auto, Http1, Http2 }

/// `None` = inherit from folder, collection, then app settings.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct RequestSettings {
    pub version: Option<HttpVersion>, pub verify_tls: Option<bool>, pub follow_redirects: Option<bool>, pub max_redirects: Option<u32>,
    pub keep_method_on_redirect: Option<bool>, pub keep_auth_on_redirect: Option<bool>, pub strip_referer_on_redirect: Option<bool>,
    pub encode_url: Option<bool>, pub disable_cookies: Option<bool>, pub timeout_ms: Option<u64>, pub max_response_bytes: Option<u64>,
    pub disabled_tls: Option<Vec<String>>, pub ciphers: Option<Vec<String>>, pub send_body_always: Option<bool>,
    /// Cap on the response head; `None` = 512 KiB.
    pub max_header_bytes: Option<u64>,
    /// `None` = strict. `Some(false)` tolerates malformed response headers.
    pub strict_http: Option<bool>,
    /// Lowercase names of automatic headers to suppress.
    pub disabled_auto_headers: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Scripts { pub pre_request: String, pub post_response: String }

/// Stores a value from the response in a variable, without a script.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Capture { pub enabled: bool, /** variable to set */ pub name: String, /** see `engine::declare::value`: `res.status`, `res.headers.<name>`, `res.body.<path>`, `$.json.path`, `//xpath`, `res.time`, `res.size` */ pub expr: String, pub scope: CaptureScope }
impl Default for Capture { fn default() -> Self { Self { enabled: true, name: String::new(), expr: String::new(), scope: CaptureScope::default() } } }
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CaptureScope { #[default] Local, Environment, Collection, Globals }

/// A test without a script. `expr` uses the same syntax as `Capture`; `op` is one of `ASSERT_OPS`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Assertion { pub enabled: bool, pub expr: String, pub op: String, pub value: String }
impl Default for Assertion { fn default() -> Self { Self { enabled: true, expr: "res.status".into(), op: "eq".into(), value: String::new() } } }
pub const ASSERT_OPS: [&str; 28] = ["eq", "neq", "gt", "gte", "lt", "lte", "in", "notIn", "contains", "notContains", "length", "matches", "notMatches", "startsWith", "endsWith", "between",
    "isEmpty", "isNotEmpty", "isNull", "isUndefined", "isDefined", "isTruthy", "isFalsy", "isJson", "isNumber", "isString", "isBoolean", "isArray"];

/// Condition for serving an example from the mock server.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct MockRule { /** header, query, body (JSON path), path */ pub target: String, pub key: String, /** equals, not_equals, contains, matches, exists */ pub op: String, pub value: String }

/// Link between a collection and the OpenAPI document it follows.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SpecLink { /** URL or file path */ pub source: String, /** 0 = only on request */ pub poll_minutes: u32, pub preserve_values: bool, /** sha256 of the last applied document */ pub applied_hash: String }
impl Default for SpecLink { fn default() -> Self { Self { source: String::new(), poll_minutes: 0, preserve_values: true, applied_hash: String::new() } } }

/// What kind of request; HTTP/GraphQL-over-HTTP use the common fields of `Request`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(tag = "protocol", rename_all = "lowercase")]
pub enum Protocol {
    #[default] Http,
    WebSocket { #[serde(default)] message: String, #[serde(default)] subprotocols: String },
    SocketIo { version: u8, path: String, event: String, message: String, listen: Vec<String>, #[serde(default)] ack: bool },
    Grpc { proto_files: Vec<String>, import_paths: Vec<String>, use_reflection: bool, method: String, message: String, metadata: Vec<KeyValue>, tls: bool },
    Mqtt { version: u8, client_id: String, username: String, password: String, keep_alive_s: u16, clean: bool, topics: Vec<MqttTopic>, publish_topic: String, message: String, qos: u8, retain: bool },
    Kafka { brokers: String, topic: String, group: String, key: String, message: String, partition: Option<i32> },
    Mcp { transport: McpTransport, command: String, method: String, arguments: String },
    Ai { provider: String, model: String, system: String, prompt: String, temperature: Option<f32>, max_tokens: Option<u32> },
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum McpTransport { #[default] Http, Sse, Stdio }
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct MqttTopic { pub topic: String, pub qos: u8, pub subscribed: bool }

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Request {
    pub id: Id, pub name: String, pub protocol: Protocol, pub method: String,
    /// Without the query string; `params` is the source of truth. `:name` segments use `path_vars`.
    pub url: String,
    pub params: Vec<KeyValue>, pub path_vars: Vec<KeyValue>, pub headers: Vec<KeyValue>, pub body: Body, pub auth: Auth,
    pub scripts: Scripts, pub settings: RequestSettings, pub docs: String, pub examples: Vec<Example>,
    /// Protocol-specific options, dotted keys (e.g. `reconnect.attempts`, `mqtt.will.topic`, `grpc.server_name`). See docs/PROTOCOL_OPTIONS.md.
    pub options: IndexMap<String, String>,
    pub tags: Vec<String>, pub variables: Vec<Variable>, pub captures: Vec<Capture>, pub asserts: Vec<Assertion>,
}
impl Default for Request { fn default() -> Self { Self {
    id: new_id(), name: "Untitled Request".into(), protocol: Protocol::Http, method: "GET".into(), url: String::new(), params: vec![], path_vars: vec![],
    headers: vec![], body: Body::None, auth: Auth::Inherit, scripts: Scripts::default(), settings: RequestSettings::default(), docs: String::new(), examples: vec![], options: IndexMap::new(),
    tags: vec![], variables: vec![], captures: vec![], asserts: vec![],
} } }

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Example { pub id: Id, pub name: String, pub method: String, pub url: String, pub request_body: String, pub status: u16, pub reason: String, pub headers: Vec<KeyValue>, pub body: String, pub description: String, /** empty = always eligible */ pub rules: Vec<MockRule>, /** any rule is enough; otherwise all must match */ pub rules_any: bool }

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Folder { pub id: Id, pub name: String, pub docs: String, pub auth: Auth, pub scripts: Scripts, pub settings: RequestSettings, pub headers: Vec<KeyValue>, pub variables: Vec<Variable>, pub captures: Vec<Capture>, pub tags: Vec<String>, pub items: Vec<Item> }
impl Default for Folder { fn default() -> Self { Self { id: new_id(), name: "New Folder".into(), docs: String::new(), auth: Auth::Inherit, scripts: Scripts::default(), settings: Default::default(), headers: vec![], variables: vec![], captures: vec![], tags: vec![], items: vec![] } } }

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum Item { Folder(Folder), Request(Box<Request>) }
impl Item {
    pub fn id(&self) -> &str { match self { Self::Folder(f) => &f.id, Self::Request(r) => &r.id } }
    pub fn name(&self) -> &str { match self { Self::Folder(f) => &f.name, Self::Request(r) => &r.name } }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Collection { pub id: Id, pub name: String, pub docs: String, pub auth: Auth, pub scripts: Scripts, pub settings: RequestSettings, pub variables: Vec<Variable>, pub headers: Vec<KeyValue>, pub captures: Vec<Capture>, pub tags: Vec<String>,
    /// Environments that belong to this collection; they override the active workspace environment.
    pub environments: Vec<Environment>,
    /// Tried before the app-wide certificates.
    pub client_certs: Vec<ClientCert>,
    /// `None` = app-wide proxy settings.
    pub proxy: Option<ProxySettings>, pub spec: Option<SpecLink>,
    pub items: Vec<Item> }
impl Default for Collection { fn default() -> Self { Self { id: new_id(), name: "New Collection".into(), docs: String::new(), auth: Auth::None, scripts: Scripts::default(), settings: Default::default(), variables: vec![], headers: vec![], captures: vec![], tags: vec![], environments: vec![], client_certs: vec![], proxy: None, spec: None, items: vec![] } } }

/// A request plus everything inherited from its ancestors.
#[derive(Clone, Debug, Default)]
pub struct Located { pub request: Request, pub auth: Auth, pub settings: RequestSettings, /** outermost first */ pub scripts: Vec<Scripts>, /** collection/folder names */ pub path: Vec<String>,
    /// Inherited headers, outermost first; the request's own headers are not included. Apply with `merged_headers`.
    pub headers: Vec<KeyValue>,
    /// Folder variables, outermost first, so later rows win.
    pub folder_vars: Vec<Variable>,
    /// Own and inherited captures, outermost first.
    pub captures: Vec<Capture>,
    /// Own and inherited tags.
    pub tags: Vec<String>, pub client_certs: Vec<ClientCert>, pub proxy: Option<ProxySettings> }
impl Located {
    /// Inherited headers plus the request's own. A closer header replaces an outer one of the same name
    /// (any case); a disabled own row also removes the inherited header.
    pub fn merged_headers(&self) -> Vec<KeyValue> {
        let own = &self.request.headers;
        let mut out: Vec<KeyValue> = vec![];
        for h in self.headers.iter().filter(|h| h.enabled && !h.key.is_empty() && !own.iter().any(|o| o.key.eq_ignore_ascii_case(&h.key))) {
            out.retain(|x| !x.key.eq_ignore_ascii_case(&h.key));
            out.push(h.clone());
        }
        out.extend(own.iter().cloned());
        out
    }
}

impl Collection {
    pub fn walk<'a>(&'a self, f: &mut dyn FnMut(&[&'a str], &'a Item)) {
        fn go<'a>(items: &'a [Item], path: &mut Vec<&'a str>, f: &mut dyn FnMut(&[&'a str], &'a Item)) {
            for i in items { f(path, i); if let Item::Folder(d) = i { path.push(&d.name); go(&d.items, path, f); path.pop(); } }
        }
        go(&self.items, &mut vec![], f)
    }
    pub fn find(&self, id: &str) -> Option<&Item> { fn go<'a>(v: &'a [Item], id: &str) -> Option<&'a Item> { v.iter().find_map(|i| if i.id() == id { Some(i) } else if let Item::Folder(d) = i { go(&d.items, id) } else { None }) } go(&self.items, id) }
    pub fn find_mut(&mut self, id: &str) -> Option<&mut Item> {
        fn go<'a>(v: &'a mut [Item], id: &str) -> Option<&'a mut Item> {
            for i in v { if i.id() == id { return Some(i); } if let Item::Folder(d) = i { if let Some(x) = go(&mut d.items, id) { return Some(x); } } } None
        }
        go(&mut self.items, id)
    }
    pub fn remove(&mut self, id: &str) -> Option<Item> {
        fn go(v: &mut Vec<Item>, id: &str) -> Option<Item> {
            if let Some(p) = v.iter().position(|i| i.id() == id) { return Some(v.remove(p)); }
            v.iter_mut().find_map(|i| if let Item::Folder(d) = i { go(&mut d.items, id) } else { None })
        }
        go(&mut self.items, id)
    }
    /// Resolves everything a request inherits from its folders and the collection.
    pub fn locate(&self, request_id: &str) -> Option<Located> {
        fn add_tags(to: &mut Vec<String>, from: &[String]) { for t in from { if !to.contains(t) { to.push(t.clone()); } } }
        fn go(items: &[Item], id: &str, acc: &Located) -> Option<Located> {
            for i in items { match i {
                Item::Request(r) if r.id == id => {
                    let mut a = acc.clone(); a.request = (**r).clone(); a.scripts.push(r.scripts.clone());
                    a.captures.extend(r.captures.iter().cloned()); add_tags(&mut a.tags, &r.tags);
                    if r.auth != Auth::Inherit { a.auth = r.auth.clone(); }
                    a.settings = r.settings.over(&a.settings); return Some(a);
                }
                Item::Folder(f) => {
                    let mut a = acc.clone(); a.scripts.push(f.scripts.clone()); a.path.push(f.name.clone());
                    a.headers.extend(f.headers.iter().cloned()); a.folder_vars.extend(f.variables.iter().cloned());
                    a.captures.extend(f.captures.iter().cloned()); add_tags(&mut a.tags, &f.tags);
                    if f.auth != Auth::Inherit { a.auth = f.auth.clone(); }
                    a.settings = f.settings.over(&a.settings);
                    if let Some(x) = go(&f.items, id, &a) { return Some(x); }
                }
                _ => {}
            } } None
        }
        go(&self.items, request_id, &Located { auth: if self.auth == Auth::Inherit { Auth::None } else { self.auth.clone() }, settings: self.settings.clone(), scripts: vec![self.scripts.clone()], path: vec![self.name.clone()],
            headers: self.headers.clone(), captures: self.captures.clone(), tags: self.tags.clone(), client_certs: self.client_certs.clone(), proxy: self.proxy.clone(), ..Default::default() })
    }
}
impl RequestSettings {
    /// `self` wins, `base` fills the gaps.
    pub fn over(&self, base: &Self) -> Self { Self {
        version: self.version.or(base.version), verify_tls: self.verify_tls.or(base.verify_tls), follow_redirects: self.follow_redirects.or(base.follow_redirects),
        max_redirects: self.max_redirects.or(base.max_redirects), keep_method_on_redirect: self.keep_method_on_redirect.or(base.keep_method_on_redirect),
        keep_auth_on_redirect: self.keep_auth_on_redirect.or(base.keep_auth_on_redirect), strip_referer_on_redirect: self.strip_referer_on_redirect.or(base.strip_referer_on_redirect),
        encode_url: self.encode_url.or(base.encode_url), disable_cookies: self.disable_cookies.or(base.disable_cookies), timeout_ms: self.timeout_ms.or(base.timeout_ms),
        max_response_bytes: self.max_response_bytes.or(base.max_response_bytes), disabled_tls: self.disabled_tls.clone().or_else(|| base.disabled_tls.clone()),
        ciphers: self.ciphers.clone().or_else(|| base.ciphers.clone()), send_body_always: self.send_body_always.or(base.send_body_always),
        max_header_bytes: self.max_header_bytes.or(base.max_header_bytes), strict_http: self.strict_http.or(base.strict_http),
        disabled_auto_headers: self.disabled_auto_headers.iter().chain(&base.disabled_auto_headers).cloned().collect(),
    } }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Environment { pub id: Id, pub name: String, pub variables: Vec<Variable>, /** `#rrggbb`, empty = none */ pub color: String, /** id of an environment in the same list whose variables are inherited */ pub extends: Option<Id> }
impl Default for Environment { fn default() -> Self { Self { id: new_id(), name: "New Environment".into(), variables: vec![], color: String::new(), extends: None } } }
/// Variables of an environment including the ones it extends; its own rows win. Cycles and missing parents end the chain.
pub fn effective_variables(all: &[Environment], id: &str) -> Vec<Variable> {
    let (mut chain, mut next) = (vec![], Some(id));
    while let Some(e) = next.and_then(|n| all.iter().find(|e| e.id == n)) {
        if chain.iter().any(|c: &&Environment| c.id == e.id) { break; }
        chain.push(e); next = e.extends.as_deref();
    }
    let mut out: Vec<Variable> = vec![];
    for v in chain.iter().rev().flat_map(|e| &e.variables) {
        if v.enabled && !v.key.is_empty() { out.retain(|x| x.key != v.key); }
        out.push(v.clone());
    }
    out
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Cookie { pub domain: String, pub path: String, pub name: String, pub value: String, pub expires: Option<i64>, pub secure: bool, pub http_only: bool, pub host_only: bool, pub same_site: String }

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Timings { pub prepare_ms: f64, pub dns_ms: f64, pub tcp_ms: f64, pub tls_ms: f64, pub ttfb_ms: f64, pub download_ms: f64, pub total_ms: f64 }
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct NetInfo { pub http_version: String, pub local_addr: String, pub remote_addr: String, pub tls_protocol: String, pub cipher: String, pub cert_cn: String, pub issuer_cn: String, pub cert_expires: String, pub tls_error: Option<String> }

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Response {
    pub status: u16, pub reason: String, pub headers: Vec<KeyValue>,
    #[serde(with = "b64")] pub body: Vec<u8>, pub truncated: bool,
    pub timings: Timings, pub net: NetInfo, pub cookies: Vec<Cookie>,
    pub request_header_bytes: u64, pub request_body_bytes: u64, pub response_header_bytes: u64, /** on the wire, before decompression */ pub response_body_bytes: u64,
    /// What was actually sent, for the console and "headers" preview.
    pub sent: SentRequest, pub redirects: Vec<Hop>,
}
impl Response {
    pub fn header(&self, name: &str) -> Option<&str> { self.headers.iter().find(|h| h.key.eq_ignore_ascii_case(name)).map(|h| h.value.as_str()) }
    pub fn text(&self) -> String { String::from_utf8_lossy(&self.body).into_owned() }
}
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct SentRequest { pub method: String, pub url: String, pub headers: Vec<KeyValue>, pub body_preview: String }
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Hop { pub status: u16, pub sent: SentRequest, pub headers: Vec<KeyValue> }

mod b64 {
    use base64::{Engine, engine::general_purpose::STANDARD};
    use serde::{Deserialize, Deserializer, Serializer};
    pub fn serialize<S: Serializer>(v: &[u8], s: S) -> Result<S::Ok, S::Error> { s.serialize_str(&STANDARD.encode(v)) }
    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<u8>, D::Error> { STANDARD.decode(String::deserialize(d)?).map_err(serde::de::Error::custom) }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct TestResult { pub name: String, pub passed: bool, pub skipped: bool, pub error: Option<String> }

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Level { #[default] Log, Info, Warn, Error, Debug, Network }
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ConsoleEntry { pub at_ms: i64, pub level: Level, pub text: String, pub detail: Option<serde_json::Value> }
impl ConsoleEntry { pub fn new(level: Level, text: impl Into<String>) -> Self { Self { at_ms: chrono::Utc::now().timestamp_millis(), level, text: text.into(), detail: None } } }

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct HistoryEntry { pub id: Id, pub at_ms: i64, pub request: Request, pub status: Option<u16>, pub total_ms: f64, #[serde(default)] pub response: Option<Response> }

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ClientCert { pub host: String, pub port: Option<u16>, pub crt: String, pub key: String, pub pfx: String, pub passphrase: String }
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ProxySettings { pub use_system: bool, pub respect_env: bool, pub custom: bool, /** http, https, socks5 */ pub scheme: String, pub host: String, pub port: u16, pub for_http: bool, pub for_https: bool, pub username: String, pub password: String, pub bypass: String }
impl Default for ProxySettings { fn default() -> Self { Self { use_system: true, respect_env: true, custom: false, scheme: "http".into(), host: String::new(), port: 8080, for_http: true, for_https: true, username: String::new(), password: String::new(), bypass: String::new() } } }

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppSettings {
    pub request: RequestSettings, pub send_no_cache: bool, #[serde(default = "yes")] pub send_request_id: bool, pub save_history: bool, pub save_history_responses: bool,
    pub ca_enabled: bool, pub ca_file: String, pub client_certs: Vec<ClientCert>, pub proxy: ProxySettings, pub working_dir: String, pub read_outside_working_dir: bool,
    pub theme: String, pub zoom: f32, pub editor_font_size: f32, pub indent: u8, pub indent_tabs: bool, pub wrap_lines: bool, pub two_pane: bool, pub variable_autocomplete: bool,
    pub confirm_close_unsaved: bool, pub cookie_script_domains: Vec<String>, pub custom_methods: Vec<String>, pub script_timeout_ms: u64,
    /// provider name -> base URL; API keys live in the vault as `ai:<provider>`.
    pub ai_endpoints: IndexMap<String, String>, pub ai_provider: String, pub ai_model: String,
    /// Action name -> shortcut such as `Cmd+Shift+K`; an empty value disables it. Missing = default.
    pub keybindings: IndexMap<String, String>,
    pub auto_save: bool, pub auto_save_ms: u64,
    /// Off by default: Packet makes no background requests unless asked to.
    pub check_updates: bool,
    /// Also resolve `{{process.env.X}}` from the operating system, not only from `.env` files.
    pub use_os_env: bool,
    /// Workspace folders outside the app directory, kept in the switcher.
    pub workspace_dirs: Vec<String>,
    /// External secret managers; their credentials live in the vault as `sm:<name>`.
    pub secret_managers: Vec<SecretManager>,
}
/// `provider`: hashicorp, aws, azure, gcp, 1password. `config` holds non-secret fields only.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SecretManager { pub name: String, pub provider: String, pub config: IndexMap<String, String> }
impl Default for AppSettings { fn default() -> Self { Self {
    request: RequestSettings { version: Some(HttpVersion::Auto), verify_tls: Some(true), follow_redirects: Some(true), max_redirects: Some(10), keep_method_on_redirect: Some(false), keep_auth_on_redirect: Some(false), strip_referer_on_redirect: Some(false), encode_url: Some(true), disable_cookies: Some(false), timeout_ms: Some(0), max_response_bytes: Some(50 << 20), ..Default::default() },
    send_no_cache: true, send_request_id: true, save_history: true, save_history_responses: false, ca_enabled: false, ca_file: String::new(), client_certs: vec![], proxy: Default::default(), working_dir: String::new(), read_outside_working_dir: false,
    theme: "system".into(), zoom: 1.0, editor_font_size: 13.0, indent: 4, indent_tabs: false, wrap_lines: true, two_pane: false, variable_autocomplete: true, confirm_close_unsaved: true,
    cookie_script_domains: vec![], custom_methods: vec![], script_timeout_ms: 30_000, ai_endpoints: IndexMap::new(), ai_provider: "anthropic".into(), ai_model: "claude-opus-5-6".into(),
    keybindings: IndexMap::new(), auto_save: false, auto_save_ms: 1000, check_updates: false, use_os_env: false, workspace_dirs: vec![], secret_managers: vec![],
} } }

/// Events from every long-lived connection (WebSocket, Socket.IO, MQTT, Kafka, SSE, gRPC streams, MCP, AI).
#[derive(Clone, Debug)]
pub enum SessionEvent { Connected { detail: String }, Sent(StreamMsg), Received(StreamMsg), Info(String), Error(String), Closed { reason: String } }
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct StreamMsg { pub at_ms: i64, /** event/topic/method */ pub label: String, pub text: String, pub binary: Option<Vec<u8>>, pub meta: Vec<KeyValue> }
#[derive(Clone, Debug)]
pub enum SessionCmd { Send { label: String, text: String, binary: Option<Vec<u8>> }, Subscribe { topic: String, qos: u8 }, Unsubscribe { topic: String }, EndStream, Close }
