//! Bruno: JSON exports, environment exports, `.bru` and OpenCollection YAML files and folders.
use super::Imported;
use crate::bruno::{auth_key, bru, oc};
use crate::scripts::{Dir, translate};
use crate::util::*;
use anyhow::{Result, bail};
use indexmap::IndexMap;
use packet_core::*;
use serde_json::Value;

/// A collection export (`{version, name, items}`).
pub fn json(v: &Value) -> Result<Imported> {
    let mut w = vec![];
    let c = collection(v, &mut w);
    Ok(Imported::one("bruno-json", c, w))
}

/// `{info: {type: "bruno-environment"}, …}`: one environment or a list.
pub fn environment_export(v: &Value) -> Result<Imported> {
    let mut out = Imported::new("bruno-environment");
    let list: Vec<&Value> = match (v.get("environments").and_then(Value::as_array), v.as_array()) {
        (Some(a), _) | (None, Some(a)) => a.iter().collect(),
        _ => vec![v],
    };
    out.environments = environments(&list, &mut out.warnings);
    if out.environments.is_empty() {
        bail!("no environment was found");
    }
    Ok(out)
}

/// A bundled OpenCollection document, or a lone request, folder or environment YAML.
pub fn opencollection(name: &str, v: &Value) -> Result<Imported> {
    let mut w = vec![];
    if v.get("opencollection").is_some() {
        let mut c = oc::collection_in(v, &mut w);
        let items: Vec<Value> = arr(v, "items").iter().map(|i| oc::item_in(i, 0, &mut w)).collect();
        c["items"] = items.into();
        let c = collection(&c, &mut w);
        return Ok(Imported::one("opencollection", c, w));
    }
    let item = oc::item_in(v, 0, &mut w);
    let c = Collection { name: name.into(), items: self::item(&item, &mut w).into_iter().collect(), ..Default::default() };
    Ok(Imported::one("opencollection", c, w))
}

pub fn looks_like_oc_item(v: &Value) -> bool {
    matches!(s(&v["info"], "type"), "http" | "graphql" | "grpc" | "websocket" | "folder") && v["info"].get("name").is_some()
}

/// The text of one `.bru` file: a request or an environment.
pub fn bru_file(name: &str, text: &str) -> Result<Imported> {
    let first = text.lines().map(str::trim_end).find(|l| !l.is_empty()).unwrap_or("");
    let mut w = vec![];
    if ["vars {", "vars:secret [", "color:", "extends"].iter().any(|p| first.starts_with(p)) {
        let mut env = bru::parse_env(text)?;
        env["name"] = name.into();
        let mut out = Imported::new("bru-environment");
        out.environments = environments(&[&env], &mut out.warnings);
        return Ok(out);
    }
    let v = bru::parse(text)?;
    if v["request"].get("url").is_none() && v.get("type").is_none() {
        bail!("this .bru file has no request; import the whole collection folder to use collection.bru or folder.bru");
    }
    let c = Collection { name: name.into(), items: item(&v, &mut w).into_iter().collect(), ..Default::default() };
    Ok(Imported::one("bru", c, w))
}

// ---- folders ----

#[derive(Default)]
struct Dir_<'a> {
    files: IndexMap<&'a str, &'a str>,
    dirs: indexmap::IndexSet<&'a str>,
}
type Tree<'a> = IndexMap<String, Dir_<'a>>;

fn tree(files: &IndexMap<String, String>) -> Tree<'_> {
    let mut t = Tree::new();
    for (path, text) in files {
        let mut dir = String::new();
        let mut rest = path.as_str();
        let mut depth = 0;
        while let Some((d, r)) = rest.split_once('/') {
            t.entry(dir.clone()).or_default().dirs.insert(d);
            dir.push_str(d);
            dir.push('/');
            rest = r;
            depth += 1;
            if depth > 40 {
                break;
            }
        }
        t.entry(dir).or_default().files.insert(rest, text);
    }
    t
}

/// True when the file set contains a collection or workspace folder.
pub fn is_folder(files: &IndexMap<String, String>) -> bool {
    files.keys().any(|p| matches!(p.rsplit('/').next(), Some("bruno.json" | "opencollection.yml" | "opencollection.yaml")))
}

/// Collection folders (any depth) plus, for a workspace, its global environments.
pub fn folder(name: &str, files: &IndexMap<String, String>, mut w: Vec<String>) -> Result<Imported> {
    let t = tree(files);
    let mut roots = vec![];
    for (dir, d) in &t {
        let kind = if d.files.contains_key("opencollection.yml") || d.files.contains_key("opencollection.yaml") { Some(true) } else if d.files.contains_key("bruno.json") { Some(false) } else { None };
        if let Some(yml) = kind {
            // a collection inside a collection belongs to the outer one
            if !roots.iter().any(|(r, _): &(String, bool)| dir.starts_with(r.as_str())) {
                roots.push((dir.clone(), yml));
            }
        }
    }
    roots.sort();
    let mut out = Imported::new("bruno-folder");
    for (root, yml) in &roots {
        let fallback = root.trim_end_matches('/').rsplit('/').next().filter(|x| !x.is_empty()).unwrap_or(name);
        out.collections.push(one_folder(&t, root, *yml, fallback, &mut w));
    }
    if let Some((ws, _)) = t.iter().find(|(_, d)| d.files.contains_key("workspace.yml")) {
        out.format = "bruno-workspace".into();
        if !roots.iter().any(|r| &r.0 == ws) {
            let envs = env_files(&t, ws, &mut w);
            out.environments = environments(&envs.iter().collect::<Vec<_>>(), &mut w);
        }
    }
    if out.collections.is_empty() && out.environments.is_empty() {
        bail!("no Bruno collection was found in the folder");
    }
    out.warnings = w;
    Ok(out)
}

fn env_files(t: &Tree, root: &str, w: &mut Vec<String>) -> Vec<Value> {
    let dir = format!("{root}environments/");
    let mut out = vec![];
    for (file, text) in t.get(&dir).map(|d| &d.files).into_iter().flatten() {
        let (stem, ext) = file.rsplit_once('.').unwrap_or((file, ""));
        let env = match ext {
            "bru" => bru::parse_env(text),
            "yml" | "yaml" => parse_doc(text).map(|v| oc::env_in(&v)),
            _ => {
                w.push(format!("{dir}{file}: not imported"));
                continue;
            }
        };
        match env {
            Ok(mut e) => {
                if s(&e, "name").is_empty() {
                    e["name"] = stem.into();
                }
                out.push(e);
            }
            Err(e) => w.push(format!("{dir}{file}: {e}")),
        }
    }
    out
}

fn one_folder(t: &Tree, root: &str, yml: bool, fallback: &str, w: &mut Vec<String>) -> Collection {
    let here = &t[root];
    let read = |file: &str| here.files.get(file).copied();
    let mut c = if yml {
        match parse_doc(read("opencollection.yml").or_else(|| read("opencollection.yaml")).unwrap_or("")) {
            Ok(v) => oc::collection_in(&v, w),
            Err(e) => {
                w.push(format!("{root}opencollection.yml: {e}"));
                serde_json::json!({})
            }
        }
    } else {
        let config: Value = read("bruno.json").and_then(|t| serde_json::from_str(t).ok()).unwrap_or_else(|| {
            w.push(format!("{root}bruno.json is not valid JSON"));
            serde_json::json!({})
        });
        let mut c = serde_json::json!({ "name": s(&config, "name"), "brunoConfig": config });
        if let Some(text) = read("collection.bru") {
            match bru::parse(text) {
                Ok(v) => c["root"] = root_of(&v),
                Err(e) => w.push(format!("{root}collection.bru: {e}")),
            }
        }
        c
    };
    if s(&c, "name").is_empty() {
        c["name"] = fallback.into();
    }
    c["items"] = dir_items(t, root, yml, 0, w).into();
    let mut envs: Vec<Value> = arr(&c, "environments").to_vec();
    envs.extend(env_files(t, root, w));
    c["environments"] = envs.into();
    collection(&c, w)
}

/// A parsed `folder.bru`/`collection.bru` as a `{request, docs, meta}` root.
fn root_of(v: &Value) -> Value {
    let mut req = v["request"].clone();
    let docs = req.as_object_mut().and_then(|m| m.remove("docs")).unwrap_or_default();
    let mut root = serde_json::json!({ "request": req, "docs": docs, "meta": { "name": s(v, "name"), "tags": v["tags"] } });
    if let Some(u) = v.get("unsupported") {
        root["unsupported"] = u.clone();
    }
    root
}

fn dir_items(t: &Tree, dir: &str, yml: bool, depth: usize, w: &mut Vec<String>) -> Vec<Value> {
    let Some(here) = t.get(dir) else { return vec![] };
    if depth > 32 {
        w.push(format!("{dir}: folders nested too deeply"));
        return vec![];
    }
    let mut out: Vec<(f64, &str, Value)> = vec![];
    for (file, text) in &here.files {
        let (stem, ext) = file.rsplit_once('.').unwrap_or((file, ""));
        let special = matches!(*file, "bruno.json" | "opencollection.yml" | "opencollection.yaml" | "collection.bru" | "folder.bru" | "folder.yml" | "folder.yaml" | "workspace.yml" | ".gitignore");
        if special {
            continue;
        }
        let item = match ext {
            "bru" if !yml => bru::parse(text),
            "yml" | "yaml" if yml => parse_doc(text).map(|v| oc::item_in(&v, depth, w)),
            _ => {
                w.push(format!("{dir}{file}: not imported{}", if *file == ".env" { " (add its values to the workspace .env)" } else { "" }));
                continue;
            }
        };
        match item {
            Ok(mut i) if !i.is_null() => {
                if s(&i, "name").is_empty() {
                    i["name"] = stem.into();
                }
                out.push((i["seq"].as_f64().unwrap_or(f64::MAX), file, i));
            }
            Ok(_) => {}
            Err(e) => w.push(format!("{dir}{file}: {e}")),
        }
    }
    for d in &here.dirs {
        if matches!(*d, "environments" | "node_modules" | ".git") && (*d != "environments" || depth == 0) {
            continue;
        }
        let sub = format!("{dir}{d}/");
        let files = t.get(&sub).map(|x| &x.files);
        let file = |n: &str| files.and_then(|f| f.get(n).copied());
        let (root, seq) = if yml {
            match file("folder.yml").or_else(|| file("folder.yaml")).map(parse_doc) {
                Some(Ok(v)) => {
                    let mut root = oc::root_in(&v, w);
                    root["meta"] = serde_json::json!({ "name": s(&v["info"], "name"), "tags": v["info"]["tags"] });
                    (root, v["info"]["seq"].as_f64())
                }
                Some(Err(e)) => {
                    w.push(format!("{sub}folder.yml: {e}"));
                    (Value::Null, None)
                }
                None => (Value::Null, None),
            }
        } else {
            match file("folder.bru").map(bru::parse) {
                Some(Ok(v)) => (root_of(&v), v["seq"].as_f64()),
                Some(Err(e)) => {
                    w.push(format!("{sub}folder.bru: {e}"));
                    (Value::Null, None)
                }
                None => (Value::Null, None),
            }
        };
        let name = match s(&root["meta"], "name") { "" => d, n => n };
        let item = serde_json::json!({ "type": "folder", "name": name, "seq": seq, "root": root, "items": dir_items(t, &sub, yml, depth + 1, w) });
        out.push((seq.unwrap_or(f64::MAX), d, item));
    }
    out.sort_by(|a, b| a.0.total_cmp(&b.0).then_with(|| a.1.cmp(b.1)));
    out.into_iter().map(|x| x.2).collect()
}

// ---- Bruno shape -> model ----

fn enabled(v: &Value) -> bool {
    v.get("enabled").and_then(Value::as_bool).unwrap_or(true)
}
fn kv(v: &Value) -> KeyValue {
    KeyValue { enabled: enabled(v), key: st(v, "name"), value: st(v, "value"), description: st(v, "description") }
}
fn kvs(v: &Value, key: &str) -> Vec<KeyValue> {
    arr(v, key).iter().map(kv).collect()
}
fn var_of(v: &Value) -> Variable {
    let secret = flag(v, "secret");
    let value = match v.get("value") { Some(x @ (Value::Object(_) | Value::Array(_))) => x.to_string(), x => x.map(scalar).unwrap_or_default() };
    Variable { enabled: enabled(v), key: st(v, "name"), initial: value.clone(), value, secret, description: st(v, "description") }
}

fn unsupported(v: &Value, what: &str, w: &mut Vec<String>) {
    w.extend(arr(v, "unsupported").iter().map(|x| format!("{what}: {}", scalar(x))));
}

fn expression(e: &str, what: &str, w: &mut Vec<String>) -> String {
    let e = e.trim();
    let e = e.strip_prefix("res.responseTime").map_or_else(|| e.to_owned(), |r| format!("res.time{r}"));
    if !(e.starts_with("res.") || e.starts_with('$') || e.starts_with("//")) {
        w.push(format!("{what}: expression `{e}` is not a response selector and may not work"));
    }
    e
}

fn captures(vars: &Value, what: &str, w: &mut Vec<String>) -> Vec<Capture> {
    arr(vars, "res").iter().map(|v| Capture { enabled: enabled(v), name: st(v, "name"), expr: expression(s(v, "value"), what, w), scope: CaptureScope::Local }).collect()
}

fn assertion(v: &Value, what: &str, w: &mut Vec<String>) -> Assertion {
    let text = st(v, "value");
    let (first, rest) = text.split_once(' ').unwrap_or((&text, ""));
    let explicit = s(v, "operator");
    let (op, value) = if !explicit.is_empty() {
        (explicit.to_owned(), text.clone())
    } else if ASSERT_OPS.contains(&first) {
        (first.to_owned(), rest.to_owned())
    } else {
        ("eq".to_owned(), text.clone())
    };
    Assertion { enabled: enabled(v), expr: expression(s(v, "name"), what, w), op, value }
}

fn script(code: &str, what: &str, w: &mut Vec<String>) -> String {
    let (out, left) = translate(code, Dir::ToPm);
    w.extend(left.into_iter().map(|call| format!("{what}: `{call}` has no equivalent; the script keeps it as written")));
    out
}

fn scripts(req: &Value, what: &str, w: &mut Vec<String>) -> Scripts {
    let s_ = &req["script"];
    let post: Vec<&str> = [s(s_, "res"), s(req, "tests")].into_iter().filter(|c| !c.is_empty()).collect();
    Scripts { pre_request: script(s(s_, "req"), what, w), post_response: script(&post.join("\n"), what, w) }
}

fn auth(a: &Value, missing: Auth, what: &str, w: &mut Vec<String>) -> Auth {
    let mode = s(a, "mode");
    let c = &a[auth_key(mode)];
    let take = |names: &[(&str, &str)]| -> IndexMap<String, String> {
        names.iter().filter_map(|(from, to)| c.get(*from).map(scalar).filter(|x| !x.is_empty() && x != "null").map(|x| ((*to).to_owned(), x))).collect()
    };
    match mode {
        "" => missing,
        "inherit" => Auth::Inherit,
        "none" => Auth::None,
        "basic" => Auth::Basic { username: st_or(c, "username"), password: st_or(c, "password") },
        "bearer" => Auth::Bearer { token: st_or(c, "token") },
        "apikey" => Auth::ApiKey { key: st_or(c, "key"), value: st_or(c, "value"), placement: if s(c, "placement").starts_with("query") { Placement::Query } else { Placement::Header } },
        "digest" => Auth::Digest { params: take(&[("username", "username"), ("password", "password")]) },
        "ntlm" => Auth::Ntlm { params: take(&[("username", "username"), ("password", "password"), ("domain", "domain")]) },
        "awsv4" => {
            if !s(c, "profileName").is_empty() {
                w.push(format!("{what}: AWS profile name is not supported; enter the keys"));
            }
            Auth::AwsV4 { params: take(&[("accessKeyId", "accessKey"), ("secretAccessKey", "secretKey"), ("sessionToken", "sessionToken"), ("service", "service"), ("region", "region")]) }
        }
        "akamai-edgegrid" => Auth::EdgeGrid { params: take(&["accessToken", "clientToken", "clientSecret", "baseURL", "nonce", "timestamp", "headersToSign", "maxBodySize"].map(|k| (k, k))) },
        "oauth1" => {
            let mut p = take(&[("consumerKey", "consumerKey"), ("consumerSecret", "consumerSecret"), ("accessToken", "token"), ("accessTokenSecret", "tokenSecret"), ("callbackUrl", "callback"), ("verifier", "verifier"), ("signatureMethod", "signatureMethod"), ("privateKey", "privateKey"), ("timestamp", "timestamp"), ("nonce", "nonce"), ("version", "version"), ("realm", "realm")]);
            match s(c, "placement") {
                "" => {}
                "header" => { p.insert("addParamsToHeader".into(), "true".into()); }
                other => {
                    if other == "body" {
                        w.push(format!("{what}: OAuth 1.0 parameters in the body are sent like query parameters"));
                    }
                    p.insert("addParamsToHeader".into(), "false".into());
                }
            }
            if flag(c, "includeBodyHash") {
                p.insert("includeBodyHash".into(), "true".into());
            }
            if s(c, "privateKeyType") == "file" {
                w.push(format!("{what}: OAuth 1.0 private key file path was kept; paste the key itself"));
            }
            Auth::OAuth1 { params: p }
        }
        "oauth2" => Auth::OAuth2 { config: Box::new(oauth2(c, what, w)) },
        other => {
            w.push(format!("{what}: {other} authentication is not supported and was replaced by no auth"));
            Auth::None
        }
    }
}

fn st_or(v: &Value, key: &str) -> String {
    v.get(key).filter(|x| !x.is_null()).map(scalar).unwrap_or_default()
}

fn oauth2(c: &Value, what: &str, w: &mut Vec<String>) -> OAuth2 {
    let mut o = OAuth2 { client_auth_in_body: true, auto_refresh: flag(c, "autoRefreshToken"), auto_fetch: c["autoFetchToken"].as_bool().unwrap_or(true), ..Default::default() };
    o.grant = match s(c, "grantType") {
        "implicit" => Grant::Implicit,
        "password" => Grant::Password,
        "client_credentials" => Grant::ClientCredentials,
        _ if flag(c, "pkce") => Grant::AuthorizationCodePkce,
        _ => Grant::AuthorizationCode,
    };
    for (key, slot) in [("authorizationUrl", &mut o.auth_url), ("accessTokenUrl", &mut o.token_url), ("refreshTokenUrl", &mut o.refresh_url), ("clientId", &mut o.client_id), ("clientSecret", &mut o.client_secret), ("username", &mut o.username), ("password", &mut o.password), ("scope", &mut o.scope), ("state", &mut o.state)] {
        *slot = st_or(c, key);
    }
    if !s(c, "callbackUrl").is_empty() {
        o.redirect_uri = st(c, "callbackUrl");
    }
    if !s(c, "credentialsPlacement").is_empty() {
        o.client_auth_in_body = s(c, "credentialsPlacement") == "body";
    }
    o.placement = if matches!(s(c, "tokenPlacement"), "url" | "query") { Placement::Query } else { Placement::Header };
    if let Some(p) = c.get("tokenHeaderPrefix").filter(|p| !p.is_null()) {
        o.header_prefix = scalar(p);
    }
    if o.placement == Placement::Query && !matches!(s(c, "tokenQueryKey"), "" | "access_token") {
        w.push(format!("{what}: OAuth 2.0 token query key `{}` is not supported; `access_token` is used", s(c, "tokenQueryKey")));
    }
    o.use_id_token = s(c, "tokenSource") == "id_token";
    if !matches!(s(c, "credentialsId"), "" | "credentials") {
        o.credentials_id = st(c, "credentialsId");
    }
    let extra = &c["additionalParameters"];
    for p in arr(extra, "authorization") {
        if s(p, "sendIn") == "headers" {
            w.push(format!("{what}: OAuth 2.0 authorization header `{}` is not supported", s(p, "name")));
        } else {
            o.auth_params.push(kv(p));
        }
    }
    for (kind, list, prefix) in [("token", &mut o.token_params, "token"), ("refresh", &mut o.refresh_params, "refresh")] {
        for p in arr(extra, kind) {
            let place = match s(p, "sendIn") { "headers" => Some(Placement::Header), "queryparams" => Some(Placement::Query), _ => None };
            if let Some(place) = place {
                o.param_places.insert(format!("{prefix}:{}", st(p, "name")), place);
            }
            list.push(kv(p));
        }
    }
    o
}

fn body(b: &Value, what: &str, w: &mut Vec<String>) -> Body {
    let raw = |lang, key: &str| Body::Raw { lang, text: st_or(b, key) };
    match s(b, "mode") {
        "" | "none" => Body::None,
        "json" => raw(RawLang::Json, "json"),
        "text" => raw(RawLang::Text, "text"),
        "xml" => raw(RawLang::Xml, "xml"),
        "sparql" => {
            w.push(format!("{what}: SPARQL body imported as plain text"));
            raw(RawLang::Text, "sparql")
        }
        "formUrlEncoded" | "form-urlencoded" => Body::UrlEncoded { fields: kvs(b, "formUrlEncoded") },
        "multipartForm" | "multipart-form" => Body::FormData { parts: arr(b, "multipartForm").iter().map(|p| {
            let is_file = s(p, "type") == "file";
            let files = match p.get("value") {
                Some(Value::Array(a)) if is_file => a.iter().map(scalar).collect(),
                Some(x) if is_file => vec![scalar(x)],
                _ => vec![],
            };
            FormPart { enabled: enabled(p), key: st(p, "name"), value: if is_file { String::new() } else { st_or(p, "value") }, files, is_file, content_type: st_or(p, "contentType"), description: st_or(p, "description"), ..Default::default() }
        }).collect() },
        "file" => {
            let files = arr(b, "file");
            if files.len() > 1 {
                w.push(format!("{what}: only one of the {} body files was kept", files.len()));
            }
            let f = files.iter().find(|f| flag(f, "selected")).or(files.first());
            Body::Binary { path: f.map(|f| st_or(f, "filePath")).unwrap_or_default() }
        }
        "graphql" => Body::GraphQl { query: st_or(&b["graphql"], "query"), variables: st_or(&b["graphql"], "variables"), operation: String::new() },
        other => {
            w.push(format!("{what}: body mode `{other}` is not supported"));
            Body::None
        }
    }
}

fn settings(v: &Value, what: &str, w: &mut Vec<String>) -> RequestSettings {
    let mut out = RequestSettings::default();
    for (k, x) in v.as_object().into_iter().flatten() {
        match k.as_str() {
            // `true` is the default and is in every Bruno file
            "encodeUrl" => out.encode_url = x.as_bool().filter(|on| !on),
            "followRedirects" => out.follow_redirects = x.as_bool(),
            "maxRedirects" => out.max_redirects = x.as_u64().and_then(|n| u32::try_from(n).ok()),
            // 0 is "no limit"; "inherit" leaves it unset
            "timeout" => out.timeout_ms = x.as_u64().filter(|n| *n > 0),
            "forwardAuthorizationHeader" => out.keep_auth_on_redirect = x.as_bool(),
            "omitHeaders" => out.disabled_auto_headers = x.as_array().map(|a| a.iter().map(|h| scalar(h).to_ascii_lowercase()).collect()).unwrap_or_default(),
            "keepAliveInterval" if x.as_u64() == Some(0) => {}
            other => w.push(format!("{what}: setting `{other}` is not supported")),
        }
    }
    out
}

fn example(e: &Value, what: &str, w: &mut Vec<String>) -> Example {
    let (req, res) = (&e["request"], &e["response"]);
    let b = &req["body"];
    let request_body = match s(b, "mode") {
        "" | "none" => ["json", "text", "xml"].iter().map(|k| s(b, k)).find(|x| !x.is_empty()).unwrap_or("").to_owned(),
        "formUrlEncoded" => form_body(&kvs(b, "formUrlEncoded")),
        "multipartForm" | "file" | "graphql" => {
            w.push(format!("{what}: the request body of example `{}` was not imported", s(e, "name")));
            String::new()
        }
        mode => st_or(b, mode),
    };
    Example {
        id: new_id(),
        name: st(e, "name"),
        description: st_or(e, "description"),
        method: st_or(req, "method"),
        url: st_or(req, "url"),
        request_body,
        status: res["status"].as_u64().or_else(|| s(res, "status").parse().ok()).and_then(|c| u16::try_from(c).ok()).unwrap_or(0),
        reason: st_or(res, "statusText"),
        headers: kvs(res, "headers"),
        body: st_or(&res["body"], "content"),
        ..Default::default()
    }
}

pub(crate) fn item(v: &Value, w: &mut Vec<String>) -> Option<Item> {
    go(v, 0, w)
}

fn go(v: &Value, depth: usize, w: &mut Vec<String>) -> Option<Item> {
    let name = st(v, "name");
    let kind = s(v, "type");
    let req = &v["request"];
    unsupported(v, &name, w);
    if kind == "folder" {
        let root = &v["root"];
        let r = &root["request"];
        unsupported(root, &name, w);
        unsupported(r, &name, w);
        let items = if depth < 32 {
            arr(v, "items").iter().filter_map(|i| go(i, depth + 1, w)).collect()
        } else {
            w.push(format!("{name}: folders nested too deeply"));
            vec![]
        };
        let tags = [&v["tags"], &root["meta"]["tags"]].into_iter().find_map(|t| t.as_array()).map(|a| a.iter().map(scalar).collect()).unwrap_or_default();
        return Some(Item::Folder(Folder {
            name,
            docs: st_or(root, "docs"),
            auth: auth(&r["auth"], Auth::Inherit, &st(v, "name"), w),
            scripts: scripts(r, &st(v, "name"), w),
            headers: kvs(r, "headers"),
            variables: arr(&r["vars"], "req").iter().map(var_of).collect(),
            captures: captures(&r["vars"], &st(v, "name"), w),
            tags,
            items: sorted(items, arr(v, "items")),
            ..Default::default()
        }));
    }
    if !matches!(kind, "http-request" | "graphql-request" | "grpc-request" | "ws-request" | "http" | "graphql" | "") || !req.is_object() {
        w.push(format!("{name}: item type `{kind}` was not imported"));
        return None;
    }
    unsupported(req, &name, w);
    if v["app"].as_object().is_some_and(|a| a.values().any(|x| !x.is_null() && x != &Value::Bool(false))) {
        w.push(format!("{name}: the request's app was not imported"));
    }
    let (url, inline) = split_url(s(req, "url"));
    let params = arr(req, "params");
    let query: Vec<KeyValue> = params.iter().filter(|p| s(p, "type") != "path").map(kv).collect();
    let mut r = Request {
        name: name.clone(),
        method: match s(req, "method") { "" => "GET".into(), m => m.into() },
        url,
        params: if query.is_empty() { inline } else { query },
        path_vars: params.iter().filter(|p| s(p, "type") == "path").map(kv).collect(),
        headers: kvs(req, "headers"),
        auth: auth(&req["auth"], Auth::None, &name, w),
        scripts: scripts(req, &name, w),
        settings: settings(&v["settings"], &name, w),
        docs: st_or(req, "docs"),
        tags: arr(v, "tags").iter().map(scalar).collect(),
        variables: arr(&req["vars"], "req").iter().map(var_of).collect(),
        captures: captures(&req["vars"], &name, w),
        asserts: arr(req, "assertions").iter().map(|a| assertion(a, &name, w)).collect(),
        examples: arr(v, "examples").iter().map(|e| example(e, &name, w)).collect(),
        ..Default::default()
    };
    if !s(v, "description").is_empty() && r.docs.is_empty() {
        r.docs = st(v, "description");
    }
    if !matches!(kind, "grpc-request" | "ws-request") {
        r.body = body(&req["body"], &name, w);
    }
    match kind {
        "grpc-request" => {
            let messages = arr(&req["body"], "grpc");
            if messages.len() > 1 {
                w.push(format!("{name}: only the first of {} gRPC messages was kept", messages.len()));
            }
            let proto = s(req, "protoPath");
            let lower = r.url.to_ascii_lowercase();
            r.protocol = Protocol::Grpc {
                proto_files: if proto.is_empty() { vec![] } else { vec![proto.into()] },
                import_paths: vec![],
                use_reflection: proto.is_empty(),
                method: s(req, "method").trim_start_matches('/').into(),
                message: messages.first().map(|m| st_or(m, "content")).unwrap_or_default(),
                metadata: std::mem::take(&mut r.headers),
                tls: lower.starts_with("grpcs://") || lower.starts_with("https://"),
            };
            r.method = "POST".into();
        }
        "ws-request" => {
            let messages = arr(&req["body"], "ws");
            if messages.len() > 1 {
                w.push(format!("{name}: only one of {} WebSocket messages was kept", messages.len()));
            }
            let m = messages.iter().find(|m| flag(m, "selected")).or(messages.first());
            let mut subprotocols = String::new();
            if let Some(at) = r.headers.iter().position(|h| h.enabled && h.key.eq_ignore_ascii_case("sec-websocket-protocol")) {
                subprotocols = r.headers.remove(at).value;
            }
            r.protocol = Protocol::WebSocket { message: m.map(|m| st_or(m, "content")).unwrap_or_default(), subprotocols };
            r.method = "GET".into();
        }
        _ => {}
    }
    Some(Item::Request(Box::new(r)))
}

/// Applies `seq`; `sources` are the raw items the parsed ones came from.
fn sorted(items: Vec<Item>, sources: &[Value]) -> Vec<Item> {
    if items.len() != sources.len() {
        return items;
    }
    let mut both: Vec<(f64, Item)> = sources.iter().map(|s| s["seq"].as_f64().unwrap_or(f64::MAX)).zip(items).collect();
    both.sort_by(|a, b| a.0.total_cmp(&b.0));
    both.into_iter().map(|x| x.1).collect()
}

fn proxy(p: &Value) -> Option<ProxySettings> {
    if !p.is_object() {
        return None;
    }
    let off = || Some(ProxySettings { use_system: false, respect_env: false, custom: false, ..Default::default() });
    let c = if p.get("config").is_some() {
        if flag(p, "disabled") {
            return off();
        }
        if p["inherit"].as_bool().unwrap_or(true) {
            return None;
        }
        &p["config"]
    } else {
        // the older bruno.json layout
        match &p["enabled"] {
            Value::Bool(true) => p,
            Value::Bool(false) => return off(),
            _ => return None,
        }
    };
    let auth = &c["auth"];
    let use_auth = !flag(auth, "disabled") && auth["enabled"].as_bool() != Some(false);
    Some(ProxySettings {
        use_system: false,
        respect_env: false,
        custom: true,
        scheme: match s(c, "protocol") { "" => "http".into(), x => x.into() },
        host: st_or(c, "hostname"),
        port: st_or(c, "port").parse().unwrap_or(8080),
        username: if use_auth { st_or(auth, "username") } else { String::new() },
        password: if use_auth { st_or(auth, "password") } else { String::new() },
        bypass: st_or(c, "bypassProxy"),
        ..Default::default()
    })
}

fn client_certs(config: &Value, w: &mut Vec<String>) -> Vec<ClientCert> {
    arr(&config["clientCertificates"], "certs").iter().map(|c| {
        let domain = s(c, "domain");
        let (host, port) = match domain.rsplit_once(':') {
            Some((h, p)) if p.parse::<u16>().is_ok() => (h, p.parse().ok()),
            _ => (domain, None),
        };
        if flag(c, "disabled") {
            w.push(format!("the disabled client certificate for `{domain}` was imported as enabled"));
        }
        let pfx = s(c, "type") == "pfx";
        ClientCert { host: host.into(), port, crt: if pfx { String::new() } else { st_or(c, "certFilePath") }, key: if pfx { String::new() } else { st_or(c, "keyFilePath") }, pfx: if pfx { st_or(c, "pfxFilePath") } else { String::new() }, passphrase: st_or(c, "passphrase") }
    }).collect()
}

fn environments(list: &[&Value], w: &mut Vec<String>) -> Vec<Environment> {
    let mut out: Vec<Environment> = list.iter().map(|e| {
        let name = st(e, "name");
        unsupported(e, &name, w);
        if e.get("externalSecrets").is_some_and(|x| !x.is_null()) {
            w.push(format!("{name}: external secrets were not imported"));
        }
        Environment { name, color: st_or(e, "color"), variables: arr(e, "variables").iter().map(var_of).collect(), ..Default::default() }
    }).collect();
    let mut by_name: IndexMap<String, Id> = IndexMap::new();
    for e in &out {
        by_name.entry(e.name.clone()).or_insert_with(|| e.id.clone());
    }
    for (i, e) in list.iter().enumerate() {
        let parents: Vec<String> = match &e["extends"] {
            Value::String(s) => vec![s.clone()],
            Value::Array(a) => a.iter().map(scalar).collect(),
            _ => vec![],
        };
        let Some(first) = parents.first().filter(|p| !p.is_empty()) else { continue };
        if parents.len() > 1 {
            w.push(format!("{}: only the first parent environment `{first}` is inherited", out[i].name));
        }
        let parent = by_name.get(first).cloned();
        if parent.is_none() {
            w.push(format!("{}: parent environment `{first}` is not part of this import", out[i].name));
        }
        out[i].extends = parent;
    }
    out
}

pub(crate) fn collection(v: &Value, w: &mut Vec<String>) -> Collection {
    let name = match s(v, "name") { "" => "Imported".to_owned(), n => n.to_owned() };
    let root = &v["root"];
    let r = &root["request"];
    unsupported(root, &name, w);
    unsupported(r, &name, w);
    let config = &v["brunoConfig"];
    for key in ["protobuf", "presets", "scripts", "openapi"] {
        if config.get(key).is_some_and(|x| x.as_object().is_some_and(|o| !o.is_empty()) || x.as_array().is_some_and(|a| !a.is_empty())) {
            w.push(format!("{name}: collection setting `{key}` was not imported"));
        }
    }
    let items: Vec<Item> = arr(v, "items").iter().filter_map(|i| item(i, w)).collect();
    let envs: Vec<&Value> = arr(v, "environments").iter().collect();
    Collection {
        docs: st_or(root, "docs"),
        auth: match auth(&r["auth"], Auth::None, &name, w) { Auth::Inherit => Auth::None, a => a },
        scripts: scripts(r, &name, w),
        headers: kvs(r, "headers"),
        variables: arr(&r["vars"], "req").iter().map(var_of).collect(),
        captures: captures(&r["vars"], &name, w),
        tags: arr(&root["meta"], "tags").iter().map(scalar).collect(),
        environments: environments(&envs, w),
        proxy: proxy(&config["proxy"]),
        client_certs: client_certs(config, w),
        items: sorted(items, arr(v, "items")),
        name,
        ..Default::default()
    }
}
