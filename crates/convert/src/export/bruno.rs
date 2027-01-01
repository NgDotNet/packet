//! Bruno writers: JSON export, `.bru` folder (also zipped) and single-file OpenCollection YAML.
use crate::bruno::{auth_key, bru, oc, put};
use crate::scripts::{Dir, translate};
use crate::util::{arr, pretty, s};
use anyhow::Result;
use packet_core::*;
use serde_json::{Value, json};
use std::collections::HashSet;
use std::io::Write;

/// A single JSON file that Bruno imports, plus what could not be expressed.
pub fn bruno_json(c: &Collection, environments: &[Environment]) -> (String, Vec<String>) {
    let (v, w) = shape(c, environments);
    (pretty(&v), w)
}

/// Bundled single-file OpenCollection YAML.
pub fn opencollection(c: &Collection, environments: &[Environment]) -> (String, Vec<String>) {
    let (v, mut w) = shape(c, environments);
    let text = serde_yaml_ng::to_string(&oc::collection_out(&v, true)).unwrap_or_else(|e| {
        w.push(format!("YAML could not be written: {e}"));
        String::new()
    });
    (text, w)
}

pub type Files = Vec<(String, Vec<u8>)>;

/// A `.bru` collection folder as relative paths and contents.
pub fn bruno_folder(c: &Collection, environments: &[Environment]) -> (Files, Vec<String>) {
    let (v, mut w) = shape(c, environments);
    let mut files = Files::new();
    let mut config = json!({ "version": "1", "name": s(&v, "name"), "type": "collection", "ignore": ["node_modules", ".git"] });
    for k in ["proxy", "clientCertificates"] {
        put(&mut config, k, v["brunoConfig"].get(k).cloned().unwrap_or_default());
    }
    files.push(("bruno.json".into(), pretty(&config).into_bytes()));
    files.push(("collection.bru".into(), bru::write_root(&v["root"], None).into_bytes()));
    let mut taken: HashSet<String> = ["bruno.json", "collection", "folder", "environments"].map(str::to_owned).into();
    write_items(arr(&v, "items"), "", &mut taken, &mut files);
    let mut taken = HashSet::new();
    for e in arr(&v, "environments") {
        let file = unique(&mut taken, s(e, "name"));
        if file != s(e, "name") {
            w.push(format!("environment `{}` is named `{file}` in the folder (file name rules)", s(e, "name")));
        }
        files.push((format!("environments/{file}.bru"), bru::write_env(e).into_bytes()));
    }
    (files, w)
}

/// The same folder as a ZIP archive.
pub fn bruno_zip(c: &Collection, environments: &[Environment]) -> Result<(Vec<u8>, Vec<String>)> {
    let (files, w) = bruno_folder(c, environments);
    let mut z = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let options = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
    let root = unique(&mut HashSet::new(), &c.name);
    for (path, bytes) in files {
        z.start_file(format!("{root}/{path}"), options)?;
        z.write_all(&bytes)?;
    }
    Ok((z.finish()?.into_inner(), w))
}

fn write_items(items: &[Value], dir: &str, taken: &mut HashSet<String>, files: &mut Files) {
    for item in items {
        let name = unique(taken, s(item, "name"));
        if s(item, "type") == "folder" {
            let sub = format!("{dir}{name}/");
            let meta = json!({ "name": s(item, "name"), "seq": item["seq"], "tags": item["tags"] });
            files.push((format!("{sub}folder.bru"), bru::write_root(&item["root"], Some(&meta)).into_bytes()));
            write_items(arr(item, "items"), &sub, &mut ["folder".to_owned()].into(), files);
        } else {
            // Bruno turns URL encoding off when a settings block does not mention it
            let mut item = item.clone();
            if let Some(m) = item["settings"].as_object_mut() {
                m.entry("encodeUrl").or_insert(true.into());
            }
            files.push((format!("{dir}{name}.bru"), bru::write_request(&item).into_bytes()));
        }
    }
}

/// A file name valid on every system and not yet used (ignoring case) in its directory.
fn unique(taken: &mut HashSet<String>, name: &str) -> String {
    let clean: String = name.chars().map(|c| if c.is_control() || "<>:\"/\\|?*".contains(c) { '-' } else { c }).take(80).collect();
    let mut clean = clean.trim_matches([' ', '.']).to_owned();
    if clean.is_empty() || clean.starts_with('-') {
        clean = format!("_{clean}");
    }
    let stem = clean.split('.').next().unwrap_or("").to_ascii_uppercase();
    let numbered = stem.len() == 4 && (stem.starts_with("COM") || stem.starts_with("LPT")) && stem.ends_with(|c: char| c.is_ascii_digit());
    if matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL") || numbered {
        clean = format!("_{clean}");
    }
    let mut out = clean.clone();
    let mut n = 2;
    while !taken.insert(out.to_lowercase()) {
        out = format!("{clean} {n}");
        n += 1;
    }
    out
}

// ---- model -> Bruno shape ----

fn row(k: &KeyValue) -> Value {
    let mut o = json!({ "name": k.key, "value": k.value, "enabled": k.enabled });
    put(&mut o, "description", k.description.as_str());
    o
}
fn rows(list: &[KeyValue]) -> Vec<Value> {
    list.iter().map(row).collect()
}

struct Out {
    w: Vec<String>,
}

impl Out {
    fn warn(&mut self, message: String) {
        if !self.w.contains(&message) {
            self.w.push(message);
        }
    }

    fn variables(&mut self, list: &[Variable], what: &str) -> Vec<Value> {
        list.iter().map(|v| {
            if v.secret {
                self.warn(format!("{what}: Bruno has no secret variables here; `{}` is exported without its value", v.key));
            }
            let value = if v.secret { "" } else { shared(v) };
            let mut o = json!({ "name": v.key, "value": value, "enabled": v.enabled, "local": false });
            put(&mut o, "description", v.description.as_str());
            o
        }).collect()
    }

    fn captures(&mut self, list: &[Capture], what: &str) -> Vec<Value> {
        list.iter().map(|c| {
            if c.scope != CaptureScope::Local {
                self.warn(format!("{what}: capture `{}` stores a runtime variable in Bruno, not a {:?} one", c.name, c.scope));
            }
            json!({ "name": c.name, "value": selector(&c.expr), "enabled": c.enabled, "local": false })
        }).collect()
    }

    fn code(&mut self, code: &str, what: &str) -> String {
        let (out, left) = translate(code, Dir::ToBru);
        if left.is_empty() {
            return out;
        }
        for call in &left {
            self.warn(format!("{what}: `{call}` has no Bruno equivalent; the script keeps it as written"));
        }
        let note = format!("// Packet: no Bruno equivalent for {}", left.join(", "));
        if out.starts_with(&note) { out } else { format!("{note}\n{out}") }
    }

    fn scripts(&mut self, sc: &Scripts, req: &mut Value, what: &str) {
        let pre = self.code(&sc.pre_request, what);
        let post = self.code(&sc.post_response, what);
        let mut script = json!({});
        put(&mut script, "req", pre);
        if post.contains("test(") {
            put(req, "tests", post);
        } else {
            put(&mut script, "res", post);
        }
        put(req, "script", script);
    }

    fn auth(&mut self, a: &Auth, what: &str) -> Value {
        let map = |p: &indexmap::IndexMap<String, String>, names: &[(&str, &str)], out: &mut Out| -> Value {
            let mut o = json!({});
            for (k, v) in p {
                match names.iter().find(|n| n.0 == k) {
                    Some(n) => put(&mut o, n.1, v.as_str()),
                    None => out.warn(format!("{what}: authentication option `{k}` is not supported by Bruno")),
                }
            }
            o
        };
        let (mode, config) = match a {
            Auth::Inherit => ("inherit", None),
            Auth::None => ("none", None),
            Auth::Basic { username, password } => ("basic", Some(json!({ "username": username, "password": password }))),
            Auth::Bearer { token } => ("bearer", Some(json!({ "token": token }))),
            Auth::ApiKey { key, value, placement } => ("apikey", Some(json!({ "key": key, "value": value, "placement": if *placement == Placement::Query { "queryparams" } else { "header" } }))),
            Auth::Digest { params } => ("digest", Some(map(params, &[("username", "username"), ("password", "password")], self))),
            Auth::Ntlm { params } => ("ntlm", Some(map(params, &[("username", "username"), ("password", "password"), ("domain", "domain")], self))),
            Auth::AwsV4 { params } => ("awsv4", Some(map(params, &[("accessKey", "accessKeyId"), ("secretKey", "secretAccessKey"), ("sessionToken", "sessionToken"), ("service", "service"), ("region", "region")], self))),
            Auth::EdgeGrid { params } => {
                let mut o = map(params, &["accessToken", "clientToken", "clientSecret", "baseURL", "nonce", "timestamp", "headersToSign", "maxBodySize"].map(|k| (k, k)), self);
                if let Some(n) = params.get("maxBodySize").and_then(|v| v.parse::<u64>().ok()) {
                    o["maxBodySize"] = n.into();
                }
                ("akamai-edgegrid", Some(o))
            }
            Auth::OAuth1 { params } => {
                let mut rest = params.clone();
                let header = rest.shift_remove("addParamsToHeader");
                let hash = rest.shift_remove("includeBodyHash");
                let mut o = map(&rest, &[("consumerKey", "consumerKey"), ("consumerSecret", "consumerSecret"), ("token", "accessToken"), ("tokenSecret", "accessTokenSecret"), ("callback", "callbackUrl"), ("verifier", "verifier"), ("signatureMethod", "signatureMethod"), ("privateKey", "privateKey"), ("timestamp", "timestamp"), ("nonce", "nonce"), ("version", "version"), ("realm", "realm")], self);
                if let Some(h) = header {
                    put(&mut o, "placement", if h == "true" { "header" } else { "query" });
                }
                if hash.as_deref() == Some("true") {
                    o["includeBodyHash"] = true.into();
                }
                if o.get("privateKey").is_some() {
                    o["privateKeyType"] = "text".into();
                }
                ("oauth1", Some(o))
            }
            Auth::OAuth2 { config } => ("oauth2", Some(self.oauth2(config, what))),
            Auth::Hawk { .. } | Auth::Asap { .. } | Auth::Jwt { .. } => {
                let kind = match a { Auth::Hawk { .. } => "Hawk", Auth::Asap { .. } => "ASAP", _ => "JWT" };
                self.warn(format!("{what}: Bruno has no {kind} authentication; exported as no auth"));
                ("none", None)
            }
        };
        let mut o = json!({ "mode": mode });
        if let Some(c) = config {
            if has_literal_secret(a) {
                self.warn(format!("{what}: the export contains authentication credentials in plain text"));
            }
            o[auth_key(mode)] = c;
        }
        o
    }

    fn oauth2(&mut self, c: &OAuth2, what: &str) -> Value {
        let d = OAuth2::default();
        let grant = match c.grant { Grant::AuthorizationCode | Grant::AuthorizationCodePkce => "authorization_code", Grant::Implicit => "implicit", Grant::Password => "password", Grant::ClientCredentials => "client_credentials" };
        let mut o = json!({ "grantType": grant });
        for (k, v) in [("authorizationUrl", &c.auth_url), ("accessTokenUrl", &c.token_url), ("refreshTokenUrl", &c.refresh_url), ("clientId", &c.client_id), ("clientSecret", &c.client_secret), ("username", &c.username), ("password", &c.password), ("scope", &c.scope), ("state", &c.state), ("credentialsId", &c.credentials_id)] {
            put(&mut o, k, v.as_str());
        }
        if c.redirect_uri != d.redirect_uri || matches!(c.grant, Grant::AuthorizationCode | Grant::AuthorizationCodePkce | Grant::Implicit) {
            put(&mut o, "callbackUrl", c.redirect_uri.as_str());
        }
        if matches!(c.grant, Grant::AuthorizationCode | Grant::AuthorizationCodePkce) {
            o["pkce"] = (c.grant == Grant::AuthorizationCodePkce).into();
        }
        o["credentialsPlacement"] = if c.client_auth_in_body { "body" } else { "basic_auth_header" }.into();
        o["tokenPlacement"] = if c.placement == Placement::Query { "url" } else { "header" }.into();
        if c.placement == Placement::Query {
            o["tokenQueryKey"] = "access_token".into();
        } else {
            o["tokenHeaderPrefix"] = c.header_prefix.as_str().into();
        }
        o["tokenSource"] = if c.use_id_token { "id_token" } else { "access_token" }.into();
        o["autoFetchToken"] = c.auto_fetch.into();
        o["autoRefreshToken"] = c.auto_refresh.into();
        let send = |p: Option<&Placement>| match p { Some(Placement::Header) => "headers", Some(Placement::Query) => "queryparams", _ => "body" };
        let list = |rows: &[KeyValue], prefix: &str| rows.iter().map(|k| {
            let mut r = row(k);
            r["sendIn"] = if prefix.is_empty() { "queryparams" } else { send(c.param_places.get(&format!("{prefix}:{}", k.key))) }.into();
            r
        }).collect::<Vec<_>>();
        let mut extra = json!({});
        put(&mut extra, "authorization", list(&c.auth_params, ""));
        put(&mut extra, "token", list(&c.token_params, "token"));
        put(&mut extra, "refresh", list(&c.refresh_params, "refresh"));
        put(&mut o, "additionalParameters", extra);
        for (lost, name) in [(c.placement == Placement::Body, "token in body"), (c.pkce_plain, "plain PKCE challenge"), (!c.code_verifier.is_empty(), "code verifier"), (!c.resources.is_empty(), "resource"), (!c.audiences.is_empty(), "audience"), (!c.token_name.is_empty(), "token name"), (c.token != OAuth2Token::default(), "stored token")] {
            if lost {
                self.warn(format!("{what}: OAuth 2.0 {name} is not exported to Bruno"));
            }
        }
        o
    }

    fn settings(&mut self, st: &RequestSettings, what: &str) -> Value {
        let mut o = json!({});
        if let Some(b) = st.encode_url {
            o["encodeUrl"] = b.into();
        }
        if let Some(b) = st.follow_redirects {
            o["followRedirects"] = b.into();
        }
        if let Some(n) = st.max_redirects {
            o["maxRedirects"] = n.into();
        }
        if let Some(n) = st.timeout_ms {
            o["timeout"] = n.into();
        }
        if let Some(b) = st.keep_auth_on_redirect {
            o["forwardAuthorizationHeader"] = b.into();
        }
        put(&mut o, "omitHeaders", st.disabled_auto_headers.clone());
        let rest = RequestSettings { encode_url: None, follow_redirects: None, max_redirects: None, timeout_ms: None, keep_auth_on_redirect: None, disabled_auto_headers: vec![], ..st.clone() };
        if rest != RequestSettings::default() {
            let names: Vec<String> = serde_json::to_value(&rest).ok().and_then(|v| v.as_object().map(|m| m.iter().filter(|(_, x)| !x.is_null() && x.as_array().is_none_or(|a| !a.is_empty())).map(|(k, _)| k.clone()).collect())).unwrap_or_default();
            self.warn(format!("{what}: Bruno has no setting for {}", names.join(", ")));
        }
        o
    }

    fn body(&mut self, r: &Request, what: &str) -> Value {
        match &r.body {
            Body::None => json!({ "mode": "none" }),
            Body::Raw { lang, text } => {
                let mode = match lang { RawLang::Json => "json", RawLang::Xml => "xml", RawLang::Text => "text", _ => {
                    self.warn(format!("{what}: Bruno has no HTML or JavaScript body type; exported as text"));
                    "text"
                } };
                let mut o = json!({ "mode": mode });
                o[mode] = text.as_str().into();
                o
            }
            Body::UrlEncoded { fields } => json!({ "mode": "formUrlEncoded", "formUrlEncoded": rows(fields) }),
            Body::FormData { parts } => {
                let list: Vec<Value> = parts.iter().map(|p| {
                    if !p.file_name.is_empty() {
                        self.warn(format!("{what}: the file name override of form field `{}` is not supported by Bruno", p.key));
                    }
                    let mut o = json!({ "name": p.key, "type": if p.is_file { "file" } else { "text" }, "enabled": p.enabled });
                    o["value"] = if p.is_file { json!(p.files) } else { p.value.as_str().into() };
                    put(&mut o, "contentType", p.content_type.as_str());
                    put(&mut o, "description", p.description.as_str());
                    o
                }).collect();
                json!({ "mode": "multipartForm", "multipartForm": list })
            }
            Body::Binary { path } => json!({ "mode": "file", "file": [{ "filePath": path, "contentType": "", "selected": true }] }),
            Body::GraphQl { query, variables, operation } => {
                if !operation.is_empty() {
                    self.warn(format!("{what}: Bruno has no GraphQL operation name"));
                }
                json!({ "mode": "graphql", "graphql": { "query": query, "variables": variables } })
            }
        }
    }

    fn example(&mut self, e: &Example, what: &str) -> Value {
        if !e.rules.is_empty() {
            self.warn(format!("{what}: mock rules of example `{}` are not exported", e.name));
        }
        let mode = if e.request_body.is_empty() { "none" } else if serde_json::from_str::<Value>(&e.request_body).is_ok() { "json" } else { "text" };
        let mut body = json!({ "mode": mode });
        if mode != "none" {
            body[mode] = e.request_body.as_str().into();
        }
        let content_type = e.headers.iter().find(|h| h.key.eq_ignore_ascii_case("content-type")).map_or("", |h| &h.value);
        let kind = ["json", "xml", "html"].into_iter().find(|k| content_type.contains(k)).unwrap_or("text");
        let mut o = json!({
            "name": if e.name.is_empty() { "Example" } else { &e.name }, "type": "http-request",
            "request": { "url": e.url, "method": if e.method.is_empty() { "GET" } else { &e.method }, "headers": [], "params": [], "body": body },
            "response": { "status": e.status, "statusText": e.reason, "headers": rows(&e.headers), "body": { "type": kind, "content": e.body } },
        });
        put(&mut o, "description", e.description.as_str());
        o
    }

    fn request(&mut self, r: &Request, what: &str) -> Option<Value> {
        let kind = match &r.protocol {
            Protocol::Http if matches!(r.body, Body::GraphQl { .. }) => "graphql-request",
            Protocol::Http => "http-request",
            Protocol::Grpc { .. } => "grpc-request",
            Protocol::WebSocket { .. } => "ws-request",
            other => {
                let name = match other { Protocol::SocketIo { .. } => "Socket.IO", Protocol::Mqtt { .. } => "MQTT", Protocol::Kafka { .. } => "Kafka", Protocol::Mcp { .. } => "MCP", _ => "AI" };
                self.warn(format!("{what}: Bruno has no {name} requests; not exported"));
                return None;
            }
        };
        let mut req = json!({});
        put(&mut req, "docs", r.docs.as_str());
        let auth = self.auth(&r.auth, what);
        req["auth"] = auth;
        let mut vars = json!({});
        put(&mut vars, "req", self.variables(&r.variables, what));
        put(&mut vars, "res", self.captures(&r.captures, what));
        put(&mut req, "vars", vars);
        put(&mut req, "assertions", r.asserts.iter().map(|a| json!({ "name": selector(&a.expr), "value": if a.value.is_empty() { a.op.clone() } else { format!("{} {}", a.op, a.value) }, "enabled": a.enabled })).collect::<Vec<_>>());
        if !r.options.is_empty() {
            self.warn(format!("{what}: protocol options are not exported ({})", r.options.keys().cloned().collect::<Vec<_>>().join(", ")));
        }
        let mut headers = rows(&r.headers);
        match &r.protocol {
            Protocol::Grpc { proto_files, import_paths, use_reflection, method, message, metadata, tls } => {
                if proto_files.len() > 1 || !import_paths.is_empty() || (*use_reflection && !proto_files.is_empty()) {
                    self.warn(format!("{what}: only one proto file and no import paths can be exported"));
                }
                if !r.scripts.pre_request.is_empty() || !r.scripts.post_response.is_empty() {
                    self.warn(format!("{what}: gRPC scripts are not exported"));
                }
                let lower = r.url.to_ascii_lowercase();
                let secure = lower.starts_with("grpcs://") || lower.starts_with("https://");
                let url = if *tls && !secure { format!("grpcs://{}", r.url.strip_prefix("grpc://").unwrap_or(&r.url)) } else { r.url.clone() };
                req["url"] = url.into();
                req["method"] = if method.is_empty() { String::new() } else { format!("/{}", method.trim_start_matches('/')) }.into();
                put(&mut req, "protoPath", proto_files.first().cloned().unwrap_or_default());
                req["headers"] = json!(rows(metadata));
                req["body"] = json!({ "mode": "grpc", "grpc": [{ "name": "message 1", "content": message }] });
            }
            Protocol::WebSocket { message, subprotocols } => {
                if !subprotocols.is_empty() {
                    headers.push(json!({ "name": "Sec-WebSocket-Protocol", "value": subprotocols, "enabled": true }));
                }
                req["url"] = with_query(r).into();
                req["headers"] = headers.into();
                req["body"] = json!({ "mode": "ws", "ws": [{ "name": "message 1", "type": if serde_json::from_str::<Value>(message).is_ok() { "json" } else { "text" }, "content": message }] });
                if r.params.iter().any(|p| !p.enabled) || !r.path_vars.is_empty() {
                    self.warn(format!("{what}: disabled and path parameters of a WebSocket request are not exported"));
                }
                self.scripts(&r.scripts, &mut req, what);
            }
            _ => {
                req["url"] = with_query(r).into();
                req["method"] = r.method.as_str().into();
                req["headers"] = headers.into();
                let params: Vec<Value> = r.params.iter().map(|p| (p, "query")).chain(r.path_vars.iter().map(|p| (p, "path"))).map(|(p, kind)| {
                    let mut o = row(p);
                    o["type"] = kind.into();
                    o
                }).collect();
                req["params"] = params.into();
                req["body"] = self.body(r, what);
                self.scripts(&r.scripts, &mut req, what);
            }
        }
        let unreadable = |v: &str| v.contains("'''") && (v.contains('\n') || v.starts_with("'''") || v != v.trim());
        if r.headers.iter().chain(&r.params).chain(&r.path_vars).any(|k| unreadable(&k.value)) {
            self.warn(format!("{what}: a multi-line value containing ''' cannot be written in a .bru file"));
        }
        let mut item = json!({ "type": kind, "name": r.name, "request": req });
        put(&mut item, "tags", r.tags.clone());
        put(&mut item, "settings", self.settings(&r.settings, what));
        put(&mut item, "examples", r.examples.iter().map(|e| self.example(e, what)).collect::<Vec<_>>());
        Some(item)
    }

    #[allow(clippy::too_many_arguments)]
    fn defaults(&mut self, headers: &[KeyValue], auth: &Auth, sc: &Scripts, vars: &[Variable], captures: &[Capture], docs: &str, what: &str) -> Value {
        let mut req = json!({});
        put(&mut req, "headers", rows(headers));
        if *auth != Auth::Inherit {
            req["auth"] = self.auth(auth, what);
        }
        self.scripts(sc, &mut req, what);
        let mut v = json!({});
        put(&mut v, "req", self.variables(vars, what));
        put(&mut v, "res", self.captures(captures, what));
        put(&mut req, "vars", v);
        let mut root = json!({});
        put(&mut root, "request", req);
        put(&mut root, "docs", docs);
        root
    }

    fn items(&mut self, items: &[Item], path: &str) -> Vec<Value> {
        let mut out = vec![];
        for i in items {
            let what = format!("{path}{}", i.name());
            let item = match i {
                Item::Request(r) => self.request(r, &what),
                Item::Folder(f) => {
                    if f.settings != RequestSettings::default() {
                        self.warn(format!("{what}: folder settings are not supported by Bruno"));
                    }
                    let root = self.defaults(&f.headers, &f.auth, &f.scripts, &f.variables, &f.captures, &f.docs, &what);
                    let mut o = json!({ "type": "folder", "name": f.name, "root": root });
                    put(&mut o, "tags", f.tags.clone());
                    o["items"] = self.items(&f.items, &format!("{what}/")).into();
                    Some(o)
                }
            };
            if let Some(mut item) = item {
                item["seq"] = (out.len() + 1).into();
                out.push(item);
            }
        }
        out
    }

    fn environments(&mut self, c: &Collection, extra: &[Environment]) -> Vec<Value> {
        let all: Vec<&Environment> = c.environments.iter().chain(extra.iter().filter(|e| !c.environments.iter().any(|x| x.id == e.id))).collect();
        all.iter().map(|e| {
            let vars: Vec<Value> = e.variables.iter().map(|v| {
                if v.secret && !v.value.is_empty() {
                    self.warn(format!("environment {}: secret values are not exported", e.name));
                }
                let mut o = json!({ "name": v.key, "value": if v.secret { "" } else { shared(v) }, "enabled": v.enabled, "secret": v.secret, "type": "text" });
                put(&mut o, "description", v.description.as_str());
                o
            }).collect();
            let mut o = json!({ "name": e.name, "variables": vars });
            put(&mut o, "color", e.color.as_str());
            if let Some(parent) = &e.extends {
                match all.iter().find(|x| &x.id == parent) {
                    Some(p) => put(&mut o, "extends", p.name.as_str()),
                    None => self.warn(format!("environment {}: its parent is not part of the export", e.name)),
                }
            }
            o
        }).collect()
    }
}

/// The value meant to leave the machine.
fn shared(v: &Variable) -> &str {
    if v.initial.is_empty() { &v.value } else { &v.initial }
}

fn selector(expr: &str) -> String {
    expr.strip_prefix("res.time").map_or_else(|| expr.to_owned(), |r| format!("res.responseTime{r}"))
}

fn with_query(r: &Request) -> String {
    let q: Vec<String> = r.params.iter().filter(|p| p.enabled).map(|p| if p.value.is_empty() { p.key.clone() } else { format!("{}={}", p.key, p.value) }).collect();
    if q.is_empty() { r.url.clone() } else { format!("{}?{}", r.url, q.join("&")) }
}

pub(super) fn has_literal_secret(a: &Auth) -> bool {
    let literal = |s: &str| !s.is_empty() && !s.contains("{{");
    match a {
        Auth::Basic { password, .. } => literal(password),
        Auth::Bearer { token } => literal(token),
        Auth::ApiKey { value, .. } => literal(value),
        Auth::OAuth2 { config } => literal(&config.client_secret) || literal(&config.password),
        Auth::Digest { params } | Auth::Ntlm { params } | Auth::AwsV4 { params } | Auth::EdgeGrid { params } | Auth::OAuth1 { params } => {
            ["password", "secretKey", "sessionToken", "clientSecret", "accessToken", "consumerSecret", "tokenSecret", "privateKey"].iter().any(|k| params.get(*k).is_some_and(|v| literal(v)))
        }
        _ => false,
    }
}

fn shape(c: &Collection, environments: &[Environment]) -> (Value, Vec<String>) {
    let mut out = Out { w: vec![] };
    let what = c.name.clone();
    let auth = if c.auth == Auth::Inherit { Auth::None } else { c.auth.clone() };
    let root = out.defaults(&c.headers, &auth, &c.scripts, &c.variables, &c.captures, &c.docs, &what);
    if c.settings != RequestSettings::default() {
        out.warn(format!("{what}: collection settings are not supported by Bruno"));
    }
    if !c.tags.is_empty() {
        out.warn(format!("{what}: collection tags are not exported"));
    }
    if c.spec.is_some() {
        out.warn(format!("{what}: the OpenAPI link is not exported"));
    }
    let mut config = json!({});
    if let Some(p) = &c.proxy {
        let proxy = if p.custom {
            let mut auth = json!({ "username": p.username, "password": p.password });
            if p.username.is_empty() && p.password.is_empty() {
                auth["disabled"] = true.into();
            }
            if !p.password.is_empty() && !p.password.contains("{{") {
                out.warn(format!("{what}: the export contains the proxy password in plain text"));
            }
            if p.use_system || p.respect_env || !p.for_http || !p.for_https {
                out.warn(format!("{what}: proxy options for system, environment or scheme selection are not exported"));
            }
            json!({ "inherit": false, "config": { "protocol": p.scheme, "hostname": p.host, "port": p.port, "auth": auth, "bypassProxy": p.bypass } })
        } else if p.use_system || p.respect_env {
            json!({ "inherit": true, "config": { "protocol": "http", "hostname": "" } })
        } else {
            json!({ "inherit": false, "disabled": true, "config": { "protocol": "http", "hostname": "" } })
        };
        config["proxy"] = proxy;
    }
    let certs: Vec<Value> = c.client_certs.iter().map(|x| {
        let domain = x.port.map_or_else(|| x.host.clone(), |p| format!("{}:{p}", x.host));
        let mut o = if x.pfx.is_empty() { json!({ "domain": domain, "type": "cert", "certFilePath": x.crt, "keyFilePath": x.key }) } else { json!({ "domain": domain, "type": "pfx", "pfxFilePath": x.pfx }) };
        if !x.passphrase.is_empty() {
            out.warn(format!("{what}: the export contains a certificate passphrase"));
            o["passphrase"] = x.passphrase.as_str().into();
        }
        o
    }).collect();
    if !certs.is_empty() {
        config["clientCertificates"] = json!({ "enabled": true, "certs": certs });
    }
    let items = out.items(&c.items, "");
    let envs = out.environments(c, environments);
    let mut v = json!({ "version": "1", "name": c.name, "items": items, "root": root });
    put(&mut v, "environments", envs);
    put(&mut v, "brunoConfig", config);
    (v, out.w)
}
