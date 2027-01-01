//! OpenCollection YAML documents.
use super::{append, auth_key, object, put};
use crate::util::{arr, flag, s, scalar};
use serde_json::{Value, json};

fn description(v: &Value) -> String {
    match v.get("description") {
        Some(Value::String(s)) => s.clone(),
        Some(o) => s(o, "content").to_owned(),
        None => String::new(),
    }
}
fn docs_text(v: &Value) -> String {
    match v.get("docs") {
        Some(Value::String(s)) => s.clone(),
        Some(o) => s(o, "content").to_owned(),
        None => String::new(),
    }
}

fn row(v: &Value) -> Value {
    let mut o = json!({ "name": v.get("name").map(scalar).unwrap_or_default(), "value": v.get("value").cloned().unwrap_or_default(), "enabled": !flag(v, "disabled") });
    if o["value"].is_null() {
        o["value"] = "".into();
    }
    put(&mut o, "description", description(v));
    for k in ["type", "contentType"] {
        put(&mut o, k, s(v, k));
    }
    o
}
fn rows(v: &Value, key: &str) -> Vec<Value> {
    arr(v, key).iter().map(row).collect()
}
fn oc_row(v: &Value, keep_type: bool) -> Value {
    let mut o = json!({ "name": v.get("name").map(scalar).unwrap_or_default(), "value": v.get("value").cloned().unwrap_or_default() });
    put(&mut o, "description", s(v, "description"));
    for k in ["type", "contentType"] {
        if keep_type {
            put(&mut o, k, s(v, k));
        }
    }
    if v.get("enabled").and_then(Value::as_bool) == Some(false) {
        put(&mut o, "disabled", true);
    }
    o
}
fn oc_rows(list: &[Value], keep_type: bool) -> Vec<Value> {
    list.iter().map(|r| oc_row(r, keep_type)).collect()
}

// ---- auth ----

const FLOWS: [(&str, &str); 4] = [("client_credentials", "client_credentials"), ("password", "resource_owner_password_credentials"), ("authorization_code", "authorization_code"), ("implicit", "implicit")];
const SEND_IN: [(&str, &str); 3] = [("headers", "header"), ("queryparams", "query"), ("body", "body")];
const REQUESTS: [(&str, &str); 3] = [("authorization", "authorizationRequest"), ("token", "accessTokenRequest"), ("refresh", "refreshTokenRequest")];

fn auth_in(a: &Value, w: &mut Vec<String>) -> Value {
    if a.as_str() == Some("inherit") {
        return json!({ "mode": "inherit" });
    }
    let kind = s(a, "type");
    let mode = match kind { "" => return Value::Null, k => k };
    let mut c = a.clone();
    if let Some(m) = c.as_object_mut() {
        m.remove("type");
    }
    match mode {
        "apikey" if s(&c, "placement") == "query" => c["placement"] = "queryparams".into(),
        "oauth1" if c["privateKey"].is_object() => {
            let key = c["privateKey"].clone();
            c["privateKeyType"] = s(&key, "type").into();
            c["privateKey"] = s(&key, "value").into();
        }
        "oauth2" => c = oauth_in(a, w),
        _ => {}
    }
    let mut out = json!({ "mode": mode });
    if let Some(m) = object(&mut out) {
        m.insert(auth_key(mode).into(), c);
    }
    out
}

fn oauth_in(a: &Value, w: &mut Vec<String>) -> Value {
    let flow = s(a, "flow");
    let grant = FLOWS.iter().find(|f| f.1 == flow).map_or_else(|| { w.push(format!("unsupported OAuth 2.0 flow `{flow}`")); "authorization_code" }, |f| f.0);
    let mut o = json!({ "grantType": grant });
    for k in ["authorizationUrl", "accessTokenUrl", "refreshTokenUrl", "callbackUrl", "scope", "state"] {
        put(&mut o, k, s(a, k));
    }
    let c = &a["credentials"];
    put(&mut o, "clientId", s(c, "clientId"));
    put(&mut o, "clientSecret", s(c, "clientSecret"));
    put(&mut o, "credentialsPlacement", s(c, "placement"));
    put(&mut o, "username", s(&a["resourceOwner"], "username"));
    put(&mut o, "password", s(&a["resourceOwner"], "password"));
    if a["pkce"].is_object() {
        o["pkce"] = (!flag(&a["pkce"], "disabled")).into();
    }
    let t = &a["tokenConfig"];
    put(&mut o, "credentialsId", s(t, "id"));
    put(&mut o, "tokenSource", s(t, "source"));
    if let Some(p) = t["placement"].get("header") {
        o["tokenPlacement"] = "header".into();
        put(&mut o, "tokenHeaderPrefix", scalar(p));
    } else if let Some(p) = t["placement"].get("query") {
        o["tokenPlacement"] = "url".into();
        put(&mut o, "tokenQueryKey", scalar(p));
    }
    for k in ["autoFetchToken", "autoRefreshToken"] {
        if let Some(b) = a["settings"].get(k).filter(|b| b.is_boolean()) {
            o[k] = b.clone();
        }
    }
    let mut extra = json!({});
    for (key, name) in REQUESTS {
        let list: Vec<Value> = arr(&a["additionalParameters"], name).iter().map(|p| {
            let mut r = row(p);
            r["sendIn"] = SEND_IN.iter().find(|x| x.1 == s(p, "placement")).map_or("headers", |x| x.0).into();
            r
        }).collect();
        put(&mut extra, key, list);
    }
    put(&mut o, "additionalParameters", extra);
    o
}

fn auth_out(auth: &Value) -> Option<Value> {
    let mode = s(auth, "mode");
    match mode {
        "" => return None,
        "inherit" => return Some("inherit".into()),
        "none" => return Some(json!({ "type": "none" })),
        _ => {}
    }
    let mut c = auth.get(auth_key(mode)).cloned().unwrap_or_else(|| json!({}));
    match mode {
        "apikey" if s(&c, "placement") == "queryparams" => c["placement"] = "query".into(),
        "oauth1" => {
            let kind = match s(&c, "privateKeyType") { "" => "text", k => k }.to_owned();
            if let Some(m) = c.as_object_mut() {
                m.remove("privateKeyType");
                if let Some(k) = m.remove("privateKey") {
                    m.insert("privateKey".into(), json!({ "type": kind, "value": k }));
                }
            }
        }
        "oauth2" => c = oauth_out(&c),
        _ => {}
    }
    let mut out = json!({ "type": mode });
    if let (Some(o), Some(c)) = (object(&mut out), c.as_object()) {
        o.extend(c.clone());
    }
    Some(out)
}

fn oauth_out(o: &Value) -> Value {
    let grant = s(o, "grantType");
    let mut a = json!({ "flow": FLOWS.iter().find(|f| f.0 == grant).map_or("authorization_code", |f| f.1) });
    for k in ["authorizationUrl", "accessTokenUrl", "refreshTokenUrl", "callbackUrl", "scope", "state"] {
        put(&mut a, k, s(o, k));
    }
    let mut c = json!({});
    put(&mut c, "clientId", s(o, "clientId"));
    put(&mut c, "clientSecret", s(o, "clientSecret"));
    put(&mut c, "placement", s(o, "credentialsPlacement"));
    put(&mut a, "credentials", c);
    let mut r = json!({});
    put(&mut r, "username", s(o, "username"));
    put(&mut r, "password", s(o, "password"));
    put(&mut a, "resourceOwner", r);
    if let Some(p) = o["pkce"].as_bool() {
        a["pkce"] = if p { json!({}) } else { json!({ "disabled": true }) };
    }
    let mut t = json!({});
    put(&mut t, "id", s(o, "credentialsId"));
    put(&mut t, "source", s(o, "tokenSource"));
    match s(o, "tokenPlacement") {
        "header" => t["placement"] = json!({ "header": s(o, "tokenHeaderPrefix") }),
        "url" => t["placement"] = json!({ "query": s(o, "tokenQueryKey") }),
        _ => {}
    }
    put(&mut a, "tokenConfig", t);
    let mut settings = json!({});
    for k in ["autoFetchToken", "autoRefreshToken"] {
        if let Some(b) = o[k].as_bool() {
            settings[k] = b.into();
        }
    }
    put(&mut a, "settings", settings);
    let mut extra = json!({});
    for (key, name) in REQUESTS {
        let list: Vec<Value> = arr(&o["additionalParameters"], key).iter().map(|p| {
            let mut r = oc_row(p, false);
            r["placement"] = SEND_IN.iter().find(|x| x.0 == s(p, "sendIn")).map_or("header", |x| x.1).into();
            r
        }).collect();
        put(&mut extra, name, list);
    }
    put(&mut a, "additionalParameters", extra);
    a
}

// ---- variables, actions, assertions, scripts ----

/// `variables`, `actions`, `assertions` and `scripts` of a runtime or request-defaults block into a Bruno request.
fn runtime_in(r: &Value, req: &mut Value) {
    let req_vars: Vec<Value> = arr(r, "variables").iter().map(|v| {
        let mut o = row(v);
        if v["value"].is_object() {
            o["value"] = scalar(&v["value"]["data"]).into();
        } else if flag(v, "secret") {
            o["secret"] = true.into();
        }
        o
    }).collect();
    let res_vars: Vec<Value> = arr(r, "actions").iter().filter(|a| s(a, "type") == "set-variable" && s(a, "phase") == "after-response").map(|a| {
        let mut o = json!({ "name": s(&a["variable"], "name"), "value": s(&a["selector"], "expression"), "enabled": !flag(a, "disabled") });
        put(&mut o, "description", description(a));
        o
    }).collect();
    let mut vars = json!({});
    put(&mut vars, "req", req_vars);
    put(&mut vars, "res", res_vars);
    put(req, "vars", vars);
    let asserts: Vec<Value> = arr(r, "assertions").iter().map(|a| {
        let op = s(a, "operator");
        let value = match a.get("value").filter(|v| !v.is_null()) { Some(v) => format!("{op} {}", scalar(v)), None => op.to_owned() };
        let mut o = json!({ "name": s(a, "expression"), "value": value, "enabled": !flag(a, "disabled") });
        put(&mut o, "description", description(a));
        o
    }).collect();
    put(req, "assertions", asserts);
    let mut script = json!({});
    for x in arr(r, "scripts") {
        match s(x, "type") {
            "before-request" => put(&mut script, "req", s(x, "code")),
            "after-response" => put(&mut script, "res", s(x, "code")),
            "tests" => put(req, "tests", s(x, "code")),
            other => {
                append(req, "unsupported", [format!("script `{other}` was not imported").into()]);
            }
        }
    }
    put(req, "script", script);
}

fn runtime_out(req: &Value, out: &mut Value, assertions: bool) {
    let vars: Vec<Value> = arr(&req["vars"], "req").iter().map(|v| oc_row(v, false)).collect();
    put(out, "variables", vars);
    let mut scripts = vec![];
    for (kind, code) in [("before-request", s(&req["script"], "req")), ("after-response", s(&req["script"], "res")), ("tests", s(req, "tests"))] {
        if !code.is_empty() {
            scripts.push(json!({ "type": kind, "code": code }));
        }
    }
    put(out, "scripts", scripts);
    if assertions {
        let list: Vec<Value> = arr(req, "assertions").iter().map(|a| {
            let text = s(a, "value");
            let (op, value) = match text.split_once(' ') { Some((o, v)) => (o, Some(v)), None => (text, None) };
            let mut o = json!({ "expression": s(a, "name"), "operator": op });
            if let Some(v) = value {
                o["value"] = v.into();
            }
            put(&mut o, "description", s(a, "description"));
            if a["enabled"] == json!(false) {
                o["disabled"] = true.into();
            }
            o
        }).collect();
        put(out, "assertions", list);
    }
    let actions: Vec<Value> = arr(&req["vars"], "res").iter().map(|v| {
        let mut o = json!({ "type": "set-variable", "phase": "after-response", "selector": { "expression": s(v, "value"), "method": "jsonq" }, "variable": { "name": s(v, "name"), "scope": if flag(v, "local") { "request" } else { "runtime" } } });
        put(&mut o, "description", s(v, "description"));
        if v["enabled"] == json!(false) {
            o["disabled"] = true.into();
        }
        o
    }).collect();
    put(out, "actions", actions);
}

// ---- body ----

/// A body that may be given as selectable variants.
fn variant<'a>(v: &'a Value, key: &str) -> &'a Value {
    match v.as_array() {
        Some(a) => a.iter().find(|x| flag(x, "selected")).or(a.first()).map_or(&Value::Null, |x| &x[key]),
        None => v,
    }
}

fn body_in(b: &Value) -> Value {
    let b = variant(b, "body");
    let data = || scalar(b.get("data").unwrap_or(&Value::Null));
    match s(b, "type") {
        "" => json!({ "mode": "none" }),
        k @ ("json" | "text" | "xml" | "sparql") => {
            let mut o = json!({ "mode": k });
            o[k] = data().into();
            o
        }
        "form-urlencoded" => json!({ "mode": "formUrlEncoded", "formUrlEncoded": rows(b, "data") }),
        "multipart-form" => json!({ "mode": "multipartForm", "multipartForm": rows(b, "data") }),
        "file" => json!({ "mode": "file", "file": arr(b, "data") }),
        other => json!({ "mode": other }),
    }
}

fn body_out(b: &Value) -> Option<Value> {
    let mode = s(b, "mode");
    Some(match mode {
        "json" | "text" | "xml" | "sparql" => json!({ "type": mode, "data": s(b, mode) }),
        "formUrlEncoded" => json!({ "type": "form-urlencoded", "data": oc_rows(arr(b, "formUrlEncoded"), false) }),
        "multipartForm" => json!({ "type": "multipart-form", "data": oc_rows(arr(b, "multipartForm"), true) }),
        "file" => json!({ "type": "file", "data": arr(b, "file") }),
        _ => return None,
    })
}

// ---- items ----

fn example_in(e: &Value) -> Value {
    let mut out = json!({ "name": s(e, "name") });
    put(&mut out, "description", description(e));
    let r = &e["request"];
    let mut req = json!({});
    put(&mut req, "url", s(r, "url"));
    put(&mut req, "method", s(r, "method"));
    put(&mut req, "headers", rows(r, "headers"));
    put(&mut req, "params", rows(r, "params"));
    if r.get("body").is_some() {
        put(&mut req, "body", body_in(&r["body"]));
    }
    put(&mut out, "request", req);
    let r = &e["response"];
    let mut res = json!({});
    put(&mut res, "status", r.get("status").cloned().unwrap_or_default());
    put(&mut res, "statusText", s(r, "statusText"));
    put(&mut res, "headers", rows(r, "headers"));
    if r["body"].is_object() {
        res["body"] = json!({ "type": s(&r["body"], "type"), "content": scalar(&r["body"]["data"]) });
    }
    put(&mut out, "response", res);
    out
}

fn example_out(e: &Value) -> Value {
    let mut out = json!({ "name": s(e, "name") });
    put(&mut out, "description", s(e, "description"));
    let r = &e["request"];
    let mut req = json!({});
    put(&mut req, "url", s(r, "url"));
    put(&mut req, "method", s(r, "method"));
    put(&mut req, "headers", oc_rows(arr(r, "headers"), false));
    put(&mut req, "params", oc_rows(arr(r, "params"), true));
    if let Some(b) = body_out(&r["body"]) {
        put(&mut req, "body", b);
    }
    put(&mut out, "request", req);
    let r = &e["response"];
    let mut res = json!({});
    put(&mut res, "status", r.get("status").cloned().unwrap_or_default());
    put(&mut res, "statusText", s(r, "statusText"));
    put(&mut res, "headers", oc_rows(arr(r, "headers"), false));
    if r["body"].is_object() {
        res["body"] = json!({ "type": s(&r["body"], "type"), "data": s(&r["body"], "content") });
    }
    put(&mut out, "response", res);
    out
}

/// A request or folder document (folders may carry `items`).
pub fn item_in(v: &Value, depth: usize, w: &mut Vec<String>) -> Value {
    let info = &v["info"];
    let kind = match s(info, "type") {
        "" if v.get("items").is_some() => "folder",
        k => k,
    };
    let mut item = json!({ "name": s(info, "name") });
    put(&mut item, "seq", info.get("seq").cloned().unwrap_or_default());
    put(&mut item, "tags", info.get("tags").cloned().unwrap_or_default());
    if kind == "folder" {
        item["type"] = "folder".into();
        item["root"] = root_in(v, w);
        let items: Vec<Value> = if depth < 32 {
            arr(v, "items").iter().map(|i| item_in(i, depth + 1, w)).collect()
        } else {
            w.push(format!("{}: folders nested too deeply", s(info, "name")));
            vec![]
        };
        item["items"] = items.into();
        return item;
    }
    let (block, ty) = match kind {
        "" | "http" => ("http", "http-request"),
        "graphql" => ("graphql", "graphql-request"),
        "grpc" => ("grpc", "grpc-request"),
        "websocket" => ("websocket", "ws-request"),
        other => {
            w.push(format!("{}: item type `{other}` was not imported", s(info, "name")));
            return Value::Null;
        }
    };
    item["type"] = ty.into();
    let d = &v[block];
    let mut req = json!({});
    put(&mut req, "url", s(d, "url"));
    put(&mut req, "method", s(d, "method"));
    put(&mut req, "methodType", s(d, "methodType"));
    put(&mut req, "protoPath", s(d, "protoFilePath"));
    put(&mut req, "headers", rows(d, if block == "grpc" { "metadata" } else { "headers" }));
    put(&mut req, "params", rows(d, "params"));
    put(&mut req, "auth", auth_in(&d["auth"], w));
    let body = match block {
        "graphql" => {
            let g = variant(&d["body"], "body");
            json!({ "mode": "graphql", "graphql": { "query": s(g, "query"), "variables": g.get("variables").map(scalar).unwrap_or_default() } })
        }
        "grpc" => {
            let list: Vec<Value> = match &d["message"] {
                Value::Array(a) => a.iter().map(|m| json!({ "name": s(m, "title"), "content": s(m, "message") })).collect(),
                Value::String(m) => vec![json!({ "content": m })],
                _ => vec![],
            };
            json!({ "mode": "grpc", "grpc": list })
        }
        "websocket" => {
            let list: Vec<Value> = match &d["message"] {
                Value::Array(a) => a.iter().map(|m| json!({ "name": s(m, "title"), "selected": flag(m, "selected"), "type": s(&m["message"], "type"), "content": s(&m["message"], "data") })).collect(),
                m @ Value::Object(_) => vec![json!({ "type": s(m, "type"), "content": s(m, "data") })],
                _ => vec![],
            };
            json!({ "mode": "ws", "ws": list })
        }
        _ => body_in(&d["body"]),
    };
    req["body"] = body;
    runtime_in(&v["runtime"], &mut req);
    put(&mut req, "docs", docs_text(v));
    if let Some(u) = req.as_object_mut().and_then(|m| m.remove("unsupported")) {
        put(&mut item, "unsupported", u);
    }
    item["request"] = req;
    if let Some(st) = v.get("settings").and_then(Value::as_object) {
        let st: serde_json::Map<_, _> = st.iter().filter(|(_, x)| x.as_str() != Some("inherit")).map(|(k, x)| (k.clone(), x.clone())).collect();
        put(&mut item, "settings", Value::Object(st));
    }
    put(&mut item, "examples", arr(v, "examples").iter().map(example_in).collect::<Vec<_>>());
    item
}

/// Request defaults and docs of a folder or collection document.
pub fn root_in(v: &Value, w: &mut Vec<String>) -> Value {
    let d = &v["request"];
    let mut req = json!({});
    put(&mut req, "headers", rows(d, "headers"));
    put(&mut req, "auth", auth_in(&d["auth"], w));
    runtime_in(d, &mut req);
    let mut root = json!({});
    put(&mut root, "request", req);
    put(&mut root, "docs", docs_text(v));
    root
}

pub fn env_in(v: &Value) -> Value {
    let vars: Vec<Value> = arr(v, "variables").iter().map(|x| {
        let mut o = row(x);
        if x["value"].is_object() {
            o["value"] = scalar(&x["value"]["data"]).into();
        }
        if flag(x, "secret") {
            o["secret"] = true.into();
        }
        o
    }).collect();
    let mut o = json!({ "name": s(v, "name"), "variables": vars });
    put(&mut o, "color", s(v, "color"));
    put(&mut o, "extends", v.get("extends").cloned().unwrap_or_default());
    if v.get("externalSecrets").is_some() {
        put(&mut o, "unsupported", vec![Value::from("external secrets were not imported")]);
    }
    o
}

/// Collection-level fields of `opencollection.yml` or a bundled single file (items excluded).
pub fn collection_in(v: &Value, w: &mut Vec<String>) -> Value {
    let mut out = json!({ "name": s(&v["info"], "name"), "root": root_in(v, w) });
    let config = &v["config"];
    let mut bc = json!({});
    put(&mut bc, "proxy", config.get("proxy").cloned().unwrap_or_default());
    let certs: Vec<Value> = arr(config, "clientCertificates").iter().map(|c| {
        let mut o = json!({ "domain": s(c, "domain"), "type": if s(c, "type") == "pkcs12" { "pfx" } else { "cert" } });
        for (from, to) in [("certificateFilePath", "certFilePath"), ("privateKeyFilePath", "keyFilePath"), ("pkcs12FilePath", "pfxFilePath"), ("passphrase", "passphrase")] {
            put(&mut o, to, s(c, from));
        }
        o
    }).collect();
    if !certs.is_empty() {
        bc["clientCertificates"] = json!({ "certs": certs });
    }
    put(&mut out, "brunoConfig", bc);
    put(&mut out, "environments", arr(config, "environments").iter().map(env_in).collect::<Vec<_>>());
    if config.get("protobuf").is_some() {
        w.push("protobuf settings of the collection were not imported".into());
    }
    out
}

// ---- writing ----

pub fn env_out(env: &Value) -> Value {
    let vars: Vec<Value> = arr(env, "variables").iter().map(|v| {
        let mut o = oc_row(v, false);
        if flag(v, "secret") {
            o["secret"] = true.into();
            if let Some(m) = o.as_object_mut() {
                m.remove("value");
            }
        }
        o
    }).collect();
    let mut o = json!({ "name": s(env, "name") });
    put(&mut o, "extends", env.get("extends").cloned().unwrap_or_default());
    put(&mut o, "color", s(env, "color"));
    put(&mut o, "variables", vars);
    o
}

fn root_out(root: &Value, doc: &mut Value) {
    let req = &root["request"];
    let mut d = json!({});
    put(&mut d, "headers", oc_rows(arr(req, "headers"), false));
    if let Some(a) = auth_out(&req["auth"]) {
        put(&mut d, "auth", a);
    }
    runtime_out(req, &mut d, false);
    put(doc, "request", d);
    if !s(root, "docs").is_empty() {
        doc["docs"] = json!({ "content": s(root, "docs"), "type": "text/markdown" });
    }
}

pub fn item_out(item: &Value) -> Value {
    let kind = match s(item, "type") { "graphql-request" => "graphql", "grpc-request" => "grpc", "ws-request" => "websocket", "folder" => "folder", _ => "http" };
    let mut info = json!({ "name": s(item, "name"), "type": kind });
    put(&mut info, "seq", item.get("seq").cloned().unwrap_or_default());
    put(&mut info, "tags", item.get("tags").cloned().unwrap_or_default());
    let mut doc = json!({ "info": info });
    if kind == "folder" {
        root_out(&item["root"], &mut doc);
        put(&mut doc, "items", arr(item, "items").iter().map(item_out).collect::<Vec<_>>());
        return doc;
    }
    let req = &item["request"];
    let body = &req["body"];
    let mut d = json!({});
    put(&mut d, "method", s(req, "method"));
    d["url"] = s(req, "url").into();
    put(&mut d, if kind == "grpc" { "metadata" } else { "headers" }, oc_rows(arr(req, "headers"), false));
    put(&mut d, "params", oc_rows(arr(req, "params"), true));
    match kind {
        "graphql" => {
            let mut g = json!({});
            put(&mut g, "query", s(&body["graphql"], "query"));
            put(&mut g, "variables", s(&body["graphql"], "variables"));
            put(&mut d, "body", g);
        }
        "grpc" => {
            put(&mut d, "methodType", s(req, "methodType"));
            put(&mut d, "protoFilePath", s(req, "protoPath"));
            put(&mut d, "message", arr(body, "grpc").iter().enumerate().map(|(i, m)| {
                let title = match s(m, "name") { "" => format!("message {}", i + 1), n => n.into() };
                json!({ "title": title, "message": s(m, "content") })
            }).collect::<Vec<_>>());
        }
        "websocket" => put(&mut d, "message", arr(body, "ws").iter().enumerate().map(|(i, m)| {
            let title = match s(m, "name") { "" => format!("message {}", i + 1), n => n.into() };
            json!({ "title": title, "selected": flag(m, "selected"), "message": { "type": match s(m, "type") { "" => "text", t => t }, "data": s(m, "content") } })
        }).collect::<Vec<_>>()),
        _ => {
            if let Some(b) = body_out(body) {
                put(&mut d, "body", b);
            }
        }
    }
    if let Some(a) = auth_out(&req["auth"]) {
        put(&mut d, "auth", a);
    }
    doc[kind] = d;
    let mut runtime = json!({});
    runtime_out(req, &mut runtime, true);
    put(&mut doc, "runtime", runtime);
    put(&mut doc, "settings", item.get("settings").cloned().unwrap_or_default());
    put(&mut doc, "examples", arr(item, "examples").iter().map(example_out).collect::<Vec<_>>());
    put(&mut doc, "docs", s(req, "docs"));
    doc
}

/// `opencollection.yml`, or the bundled single file when `bundled`.
pub fn collection_out(c: &Value, bundled: bool) -> Value {
    let mut doc = json!({ "opencollection": "1.0.0", "info": { "name": s(c, "name") } });
    let mut config = json!({});
    put(&mut config, "proxy", c["brunoConfig"].get("proxy").cloned().unwrap_or_default());
    let certs: Vec<Value> = arr(&c["brunoConfig"]["clientCertificates"], "certs").iter().map(|x| {
        let mut o = json!({ "domain": s(x, "domain"), "type": if s(x, "type") == "pfx" { "pkcs12" } else { "pem" } });
        for (to, from) in [("certificateFilePath", "certFilePath"), ("privateKeyFilePath", "keyFilePath"), ("pkcs12FilePath", "pfxFilePath"), ("passphrase", "passphrase")] {
            put(&mut o, to, s(x, from));
        }
        o
    }).collect();
    put(&mut config, "clientCertificates", certs);
    if bundled {
        put(&mut config, "environments", arr(c, "environments").iter().map(env_out).collect::<Vec<_>>());
    }
    put(&mut doc, "config", config);
    root_out(&c["root"], &mut doc);
    if bundled {
        put(&mut doc, "items", arr(c, "items").iter().map(item_out).collect::<Vec<_>>());
    }
    doc["bundled"] = bundled.into();
    doc
}
