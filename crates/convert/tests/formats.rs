//! Bruno, OpenCollection, Insomnia and v2.1 import/export.
mod common;

use packet_convert::export;
use packet_convert::import::{self, Imported};
use packet_core::*;
use std::io::Write;

fn dir(name: &str) -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures").join(name)
}
fn load(name: &str) -> Imported {
    let bytes = std::fs::read(dir(name)).unwrap();
    import::import_bytes(name.rsplit('/').next().unwrap(), &bytes).unwrap_or_else(|e| panic!("{name}: {e}"))
}
fn find<'a>(items: &'a [Item], name: &str) -> &'a Item {
    items.iter().find(|i| i.name() == name).unwrap_or_else(|| panic!("no item {name}: {:?}", items.iter().map(Item::name).collect::<Vec<_>>()))
}
fn request<'a>(items: &'a [Item], name: &str) -> &'a Request {
    match find(items, name) { Item::Request(r) => r, _ => panic!("{name} is a folder") }
}
fn folder<'a>(items: &'a [Item], name: &str) -> &'a Folder {
    match find(items, name) { Item::Folder(f) => f, _ => panic!("{name} is a request") }
}
fn has(w: &[String], text: &str) -> bool {
    w.iter().any(|w| w.contains(text))
}
fn values(v: &[Variable]) -> Vec<(&str, &str, bool)> {
    v.iter().map(|v| (v.key.as_str(), v.value.as_str(), v.secret)).collect()
}

fn check_shop(i: &Imported) {
    let c = &i.collections[0];
    assert_eq!(c.name, "Shop");
    assert_eq!(c.auth, Auth::Bearer { token: "{{token}}".into() });
    assert_eq!(c.docs, "# Shop API");
    assert_eq!(c.headers.len(), 2);
    assert!(!c.headers[1].enabled);
    assert_eq!(c.scripts.pre_request, "pm.variables.set(\"at\", Date.now());");
    assert_eq!(values(&c.variables), [("base", "https://api.test", false)]);
    let proxy = c.proxy.as_ref().unwrap();
    assert_eq!((proxy.host.as_str(), proxy.port, proxy.custom, proxy.username.as_str()), ("proxy.test", 3128, true, ""));
    assert_eq!((c.client_certs[0].host.as_str(), c.client_certs[0].port, c.client_certs[0].key.as_str()), ("api.test", Some(8443), "k.pem"));

    let names: Vec<&str> = c.items.iter().map(Item::name).collect();
    assert_eq!(names, ["All users", "Ping"]);
    let users = folder(&c.items, "All users");
    assert_eq!((users.auth.clone(), users.captures[0].expr.as_str()), (Auth::Inherit, "res.body.id"));
    let r = request(&users.items, "Create user");
    assert_eq!((r.method.as_str(), r.url.as_str(), r.auth.clone()), ("POST", "{{base}}/users/:org", Auth::Inherit));
    assert_eq!(r.tags, ["smoke", "users"]);
    assert_eq!(r.params, [KeyValue::new("dry", "1"), KeyValue { enabled: false, ..KeyValue::new("trace", "{{?Trace id}}") }]);
    assert_eq!(r.path_vars, [KeyValue::new("org", "acme")]);
    assert_eq!(r.headers, [KeyValue { description: "who asks".into(), ..KeyValue::new("X Who", "{{process.env.WHO}}") }]);
    assert_eq!(r.body, Body::Raw { lang: RawLang::Json, text: "{\n  \"name\": \"A {b} 'c'\",\n  \"nested\": {\n  }\n}".into() });
    assert_eq!(r.asserts.len(), 3);
    assert_eq!((r.asserts[1].op.as_str(), r.asserts[1].value.as_str()), ("isNumber", ""));
    assert_eq!((r.asserts[2].expr.as_str(), r.asserts[2].enabled), ("res.time", false));
    assert!(r.scripts.post_response.contains("const { id } = pm.response.json(); // res.getBody stays"));
    assert!(r.scripts.post_response.contains("pm.environment.set(\"id\", id);\nbru.sleep(10);"));
    assert!(r.scripts.post_response.contains("pm.test(\"created\", () => pm.expect(pm.response.code).to.equal(201));"));
    assert!(has(&i.warnings, "Create user: `bru.sleep`"), "{:?}", i.warnings);
    assert_eq!((r.settings.encode_url, r.settings.timeout_ms), (None, None));
    assert_eq!(r.docs, "Creates a user.\n\nSecond paragraph.");
    let e = &r.examples[0];
    assert_eq!((e.name.as_str(), e.status, e.reason.as_str(), e.body.as_str(), e.request_body.as_str()), ("created", 201, "Created", "{\"id\": 7}", "{\"a\":1}"));
    assert_eq!((e.description.as_str(), e.headers[0].value.as_str(), e.method.as_str()), ("two\nlines", "application/json", "post"));

    let staging = c.environments.iter().find(|e| e.name == "Staging").unwrap();
    assert_eq!(staging.color, "#ff0000");
    assert_eq!(values(&staging.variables), [("base", "https://staging.test", false), ("multi", "one\ntwo", false), ("apiKey", "", true), ("old", "", true)]);
    assert!(!staging.variables[3].enabled);
    let local = c.environments.iter().find(|e| e.name == "Local").unwrap();
    assert_eq!(local.extends.as_ref(), Some(&staging.id));
    assert!(has(&i.warnings, ".env: not imported"));
}

#[test]
fn bru_collection_folder_from_disk_and_zip() {
    let i = import::import_dir(&dir("bruno/shop")).unwrap();
    assert_eq!(i.format, "bruno-folder");
    check_shop(&i);

    let mut z = zip::ZipWriter::new(std::io::Cursor::new(vec![]));
    let options = zip::write::SimpleFileOptions::default();
    for f in ["bruno.json", "collection.bru", "ping.bru", "Users/folder.bru", "Users/create.bru", "environments/Staging.bru", "environments/Local.bru", ".env"] {
        z.start_file(format!("shop/{f}"), options).unwrap();
        z.write_all(&std::fs::read(dir("bruno/shop").join(f)).unwrap()).unwrap();
    }
    z.start_file("shop/../../evil.bru", options).unwrap();
    z.write_all(b"meta {\n  name: evil\n}\n").unwrap();
    let i = import::import_bytes("shop.zip", &z.finish().unwrap().into_inner()).unwrap();
    assert!(has(&i.warnings, "unsafe path"));
    check_shop(&i);

    // one request or environment file on its own
    let one = load("bruno/shop/ping.bru");
    assert_eq!(request(&one.collections[0].items, "Ping").url, "{{base}}/ping");
    assert_eq!(load("bruno/shop/environments/Staging.bru").environments[0].variables.len(), 4);
    assert!(import::import("collection.bru", "headers {\n  a: 1\n}\n").is_err());
}

#[test]
fn bruno_json_and_environment_exports() {
    let i = load("bruno/export.json");
    assert_eq!(i.format, "bruno-json");
    let c = &i.collections[0];
    let q = request(&c.items, "Q");
    assert_eq!(q.body, Body::GraphQl { query: "{ me }".into(), variables: "{}".into(), operation: String::new() });
    let Auth::AwsV4 { params } = &q.auth else { panic!("{:?}", q.auth) };
    assert_eq!(params.keys().collect::<Vec<_>>(), ["accessKey", "secretKey", "service", "region"]);
    let Protocol::Grpc { proto_files, use_reflection, method, message, metadata, tls, .. } = &request(&c.items, "G").protocol else { panic!() };
    assert_eq!((proto_files[0].as_str(), *use_reflection, method.as_str(), message.as_str(), metadata.len(), *tls), ("svc.proto", false, "pkg.Svc/Do", "{}", 1, true));
    assert_eq!(request(&c.items, "W").protocol, Protocol::WebSocket { message: "{\"hi\":1}".into(), subprotocols: "v1".into() });
    assert!(request(&c.items, "W").headers.is_empty());
    assert_eq!(c.environments[0].name, "Dev");
    for w in ["profile name", "wsse", "helpers.js", "presets"] {
        assert!(has(&i.warnings, w), "{w}: {:?}", i.warnings);
    }

    let i = load("bruno/environments.json");
    assert_eq!(i.environments.len(), 2);
    assert_eq!(i.environments[1].extends.as_ref(), Some(&i.environments[0].id));
    assert!(i.environments[1].variables[0].secret && i.environments[0].color == "#00ff00");
}

#[test]
fn opencollection_single_file() {
    let i = load("bruno/opencollection.yml");
    assert_eq!(i.format, "opencollection");
    let c = &i.collections[0];
    assert_eq!((c.name.as_str(), c.headers.len()), ("Open", 1));
    assert_eq!(c.auth, Auth::Basic { username: "u".into(), password: "{{p}}".into() });
    assert_eq!(values(&c.environments[0].variables), [("host", "https://a.test", false), ("key", "", true)]);
    let f = folder(&c.items, "Folder");
    assert_eq!(values(&f.variables), [("fv", "2", false)]);
    let r = request(&f.items, "Form");
    assert_eq!(r.body, Body::UrlEncoded { fields: vec![KeyValue::new("a", "b"), KeyValue { enabled: false, ..KeyValue::new("c", "d") }] });
    assert_eq!((r.asserts[0].op.as_str(), r.asserts[0].value.as_str(), r.captures[0].name.as_str(), r.tags[0].as_str()), ("eq", "200", "t", "a"));
    assert_eq!(r.scripts.pre_request, "pm.request.headers.upsert({ key: \"X-T\", value: pm.environment.get(\"t\") });");
    assert!(r.scripts.post_response.starts_with("pm.test(\"ok\""));
    assert_eq!((r.settings.encode_url, r.settings.timeout_ms, r.settings.follow_redirects, r.docs.as_str()), (Some(false), Some(500), Some(false), "Some docs"));
    let Auth::OAuth2 { config } = &request(&c.items, "OAuth").auth else { panic!() };
    assert_eq!((config.grant, config.client_id.as_str(), config.header_prefix.as_str(), config.client_auth_in_body, config.redirect_uri.as_str()), (Grant::AuthorizationCodePkce, "id", "Token", false, "http://localhost/cb"));
    assert!(!config.auto_fetch && i.warnings.len() == 1 && has(&i.warnings, "automatic token fetching"), "{:?}", i.warnings);
}

#[test]
fn opencollection_folder_and_workspace() {
    let mut z = zip::ZipWriter::new(std::io::Cursor::new(vec![]));
    let options = zip::write::SimpleFileOptions::default();
    for (path, text) in [
        ("workspace.yml", "opencollection: 1.0.0\ninfo:\n  name: W\n  type: workspace\ncollections:\n  - name: A\n    path: collections/A\n"),
        ("environments/Global.yml", "name: Global\nvariables:\n  - name: g\n    value: '1'\n"),
        ("collections/A/opencollection.yml", "opencollection: 1.0.0\ninfo:\n  name: A\n"),
        ("collections/A/sub/folder.yml", "info:\n  name: Sub\n  type: folder\n  seq: 2\n"),
        ("collections/A/sub/r.yml", "info:\n  name: Inner\n  type: http\nhttp:\n  method: GET\n  url: https://a.test?x=1\n"),
        ("collections/A/top.yml", "info:\n  name: Top\n  type: graphql\n  seq: 1\ngraphql:\n  method: POST\n  url: https://a.test/g\n  body:\n    query: '{ a }'\n"),
        ("collections/A/broken.yml", "info: ["),
    ] {
        z.start_file(path, options).unwrap();
        z.write_all(text.as_bytes()).unwrap();
    }
    let i = import::import_bytes("w.zip", &z.finish().unwrap().into_inner()).unwrap();
    assert_eq!((i.format.as_str(), i.collections.len(), i.environments[0].name.as_str()), ("bruno-workspace", 1, "Global"));
    let c = &i.collections[0];
    assert_eq!(c.items.iter().map(Item::name).collect::<Vec<_>>(), ["Top", "Sub"]);
    assert_eq!(request(&folder(&c.items, "Sub").items, "Inner").params, [KeyValue::new("x", "1")]);
    assert!(has(&i.warnings, "broken.yml"));
}

#[test]
fn insomnia_v4() {
    let i = load("insomnia-v4.json");
    assert_eq!(i.format, "insomnia-v4");
    let c = &i.collections[0];
    assert_eq!(c.name, "Petstore");
    assert_eq!(c.items.iter().map(Item::name).collect::<Vec<_>>(), ["Pets", "Upload", "Socket"]);
    let pets = folder(&c.items, "Pets");
    assert_eq!(pets.auth, Auth::Basic { username: "u".into(), password: "{{pw}}".into() });
    assert_eq!(values(&pets.variables), [("petId", "7", false)]);
    let r = request(&pets.items, "Get pet");
    assert_eq!((r.url.as_str(), r.path_vars[0].value.as_str()), ("{{base_url}}/pets/:id", "{{petId}}"));
    assert_eq!((r.params.len(), r.headers[0].enabled, r.scripts.post_response.as_str()), (2, false, "pm.environment.set('a', 1);"));
    assert!(has(&i.warnings, "Get pet: a template tag") && has(&i.warnings, "unit_test_suite"), "{:?}", i.warnings);
    let u = request(&c.items, "Upload");
    assert!(matches!(&u.body, Body::FormData { parts } if parts[0].is_file && parts[0].files == ["/tmp/a.png"] && parts[1].value == "v"));
    assert!(matches!(&u.auth, Auth::OAuth2 { config } if config.grant == Grant::ClientCredentials));
    assert_eq!(u.settings.encode_url, Some(false));
    assert!(matches!(request(&c.items, "Socket").protocol, Protocol::WebSocket { .. }));
    assert_eq!(values(&c.environments[0].variables), [("base_url", "https://a.test", false), ("nested.k", "1", false)]);
    assert_eq!(c.environments[1].extends.as_ref(), Some(&c.environments[0].id));
    assert!(import::import("x.json", r#"{"_type":"export","resources":[]}"#).is_err());
}

#[test]
fn insomnia_v5() {
    let i = load("insomnia-v5.yaml");
    let c = &i.collections[0];
    assert_eq!((i.format.as_str(), c.name.as_str()), ("insomnia-v5", "Five"));
    let g = folder(&c.items, "Group");
    assert_eq!(g.headers, [KeyValue::new("X-G", "1")]);
    let r = request(&g.items, "List");
    assert_eq!((r.url.as_str(), r.docs.as_str(), r.scripts.pre_request.as_str()), ("{{host}}/items", "lists", "pm.variables.set('p', 'insomnia.')"));
    assert_eq!(r.auth, Auth::Bearer { token: "{{token}}".into() });
    assert!(matches!(&request(&c.items, "Query").body, Body::GraphQl { query, variables, .. } if query == "{ a }" && variables.contains("\"x\": 1")));
    assert!(matches!(request(&c.items, "Socket").protocol, Protocol::WebSocket { .. }));
    assert!(has(&i.warnings, "wsse"));
    assert_eq!(c.environments[1].extends.as_ref(), Some(&c.environments[0].id));
    assert_eq!(c.environments[1].variables[0].value, "https://prod.test");
}

#[test]
fn hostile_input_is_rejected_or_contained() {
    // truncated
    let text = std::fs::read_to_string(dir("bruno/shop/Users/create.bru")).unwrap();
    for cut in (1..text.len()).step_by(37).filter(|&i| text.is_char_boundary(i)) {
        let _ = import::import("x.bru", &text[..cut]);
    }
    assert!(import::import("x.bru", "meta {\n  name: a\n").is_err());
    let json = std::fs::read_to_string(dir("bruno/export.json")).unwrap();
    assert!(import::import("x.json", &json[..json.len() / 2]).is_err());
    // huge numbers
    let i = import::import("x.bru", "meta {\n  name: n\n  seq: 1e999\n}\n\nget {\n  url: u\n}\n\nsettings {\n  timeout: 999999999999999999999999\n  maxRedirects: 99999999999\n}\n").unwrap();
    assert_eq!(request(&i.collections[0].items, "n").settings.timeout_ms, None);
    // deep nesting
    let deep = format!("{{\"version\":\"1\",\"name\":\"d\",\"items\":[{}{}]}}", "{\"type\":\"folder\",\"name\":\"f\",\"items\":[".repeat(2000), "]}".repeat(2000));
    let _ = import::import("d.json", &deep);
    let deep_yaml = format!("opencollection: 1.0.0\nitems: {}{}", "[".repeat(5000), "]".repeat(5000));
    assert!(import::import("d.yml", &deep_yaml).is_err());
    let mut z = zip::ZipWriter::new(std::io::Cursor::new(vec![]));
    let options = zip::write::SimpleFileOptions::default();
    z.start_file("c/bruno.json", options).unwrap();
    z.write_all(b"{\"name\":\"z\"}").unwrap();
    z.start_file(format!("c/{}r.bru", "d/".repeat(60)), options).unwrap();
    z.write_all(b"get {\n  url: u\n}\n").unwrap();
    import::import_bytes("deep.zip", &z.finish().unwrap().into_inner()).unwrap();
    // zip bomb
    let mut z = zip::ZipWriter::new(std::io::Cursor::new(vec![]));
    let deflated = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
    z.start_file("bomb.bru", deflated).unwrap();
    let zeros = vec![b'a'; 1 << 20];
    for _ in 0..40 {
        z.write_all(&zeros).unwrap();
    }
    let e = import::import_bytes("bomb.zip", &z.finish().unwrap().into_inner()).unwrap_err();
    assert!(e.to_string().contains("too large"), "{e}");
    assert!(import::import_bytes("x.zip", b"PK\x03\x04 garbage").is_err());
}

// ---- round trips ----
// `.bru` groups secret variables after plain ones and extra OAuth parameters by where they are sent,
// so the fixtures already use that order.

fn kv(k: &str, v: &str) -> KeyValue {
    KeyValue::new(k, v)
}
fn off(k: &str, v: &str) -> KeyValue {
    KeyValue { enabled: false, description: "off: \"it's\" {x}".into(), ..kv(k, v) }
}
fn var(k: &str, v: &str) -> Variable {
    Variable { key: k.into(), value: v.into(), initial: v.into(), ..Default::default() }
}

const HARD: &str = "a {b} }\n}\n'quoted' \"double\" back\\slash\n  indented\n\n{{var}} \u{e9}\u{2028} end";

/// Everything every supported format can hold.
fn rich() -> Collection {
    let pre = "pm.variables.set(\"a\", 1);\n// bru.setVar stays\npm.environment.set('k', pm.variables.get(\"a\"));".to_owned();
    let post = "pm.test('ok', () => {\n  pm.expect(pm.response.code).to.equal(200);\n  const t = `v=${pm.response.json().id}`;\n});".to_owned();
    let scripts = Scripts { pre_request: pre, post_response: post };
    let capture = |n: &str, e: &str| Capture { name: n.into(), expr: e.into(), ..Default::default() };
    let assert = |e: &str, op: &str, v: &str| Assertion { expr: e.into(), op: op.into(), value: v.into(), ..Default::default() };
    let mut items = vec![];
    let params = |pairs: &[(&str, &str)]| pairs.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect();
    let oauth = OAuth2 { grant: Grant::AuthorizationCodePkce, auth_url: "https://a.test/auth".into(), token_url: "https://a.test/token".into(), refresh_url: "https://a.test/r".into(), client_id: "id".into(), client_secret: "{{cs}}".into(), scope: "a b".into(), state: "s".into(), header_prefix: "Tok".into(), auto_refresh: false, auto_fetch: false, credentials_id: "shared".into(), auth_params: vec![kv("p", "1")], token_params: vec![kv("h", "3"), kv("q", "2")], param_places: [("token:h".to_owned(), Placement::Header)].into_iter().collect(), ..Default::default() };
    let auths = [
        Auth::Inherit, Auth::None,
        Auth::Basic { username: "u".into(), password: "{{pw}}".into() },
        Auth::Bearer { token: "{{tok}}".into() },
        Auth::ApiKey { key: "k".into(), value: "{{v}}".into(), placement: Placement::Query },
        Auth::OAuth2 { config: Box::new(oauth) },
        Auth::OAuth2 { config: Box::new(OAuth2 { grant: Grant::ClientCredentials, token_url: "https://a.test/t".into(), client_id: "c".into(), client_auth_in_body: true, placement: Placement::Query, auto_fetch: false, ..Default::default() }) },
        Auth::Digest { params: params(&[("username", "u"), ("password", "{{p}}")]) },
        Auth::Ntlm { params: params(&[("username", "u"), ("password", "{{p}}"), ("domain", "d")]) },
        Auth::AwsV4 { params: params(&[("accessKey", "a"), ("secretKey", "{{s}}"), ("service", "s3"), ("region", "eu")]) },
        Auth::OAuth1 { params: params(&[("consumerKey", "k"), ("consumerSecret", "{{s}}"), ("token", "t"), ("signatureMethod", "HMAC-SHA1"), ("addParamsToHeader", "true")]) },
        Auth::EdgeGrid { params: params(&[("accessToken", "{{a}}"), ("clientToken", "c"), ("clientSecret", "{{s}}"), ("maxBodySize", "1024")]) },
    ];
    let bodies = [
        Body::None,
        Body::Raw { lang: RawLang::Json, text: HARD.into() },
        Body::Raw { lang: RawLang::Xml, text: "<a>\n  <b/>\n</a>\n".into() },
        Body::Raw { lang: RawLang::Text, text: common::NASTY.into() },
        Body::UrlEncoded { fields: vec![kv("a b", "c&d=e"), off("x:y", "  padded  "), kv("m", HARD)] },
        Body::FormData { parts: vec![
            FormPart { key: "te\"xt".into(), value: "line1\nline2".into(), content_type: "text/plain".into(), ..Default::default() },
            FormPart { key: "f".into(), is_file: true, files: vec!["/tmp/it's a.txt".into(), "/tmp/b".into()], enabled: false, ..Default::default() },
        ] },
        Body::Binary { path: "/tmp/x y.bin".into() },
    ];
    for (i, auth) in auths.into_iter().enumerate() {
        items.push(Item::Request(Box::new(Request {
            name: format!("req {i} /:?*"), method: if i == 1 { "PURGE".into() } else { "POST".into() }, url: "{{base}}/users/:uid".into(),
            params: vec![kv("a", "1"), off("b", "x y"), kv("c", "{{process.env.C}}")], path_vars: vec![kv("uid", "{{?User}}")],
            headers: vec![kv("X-A", "{ \"j\": 1 }"), off("X B: C", "{{x}}"), kv("~tilde", "x ''' y"), kv("X-Multi", "one\ntwo")],
            body: bodies[i % bodies.len()].clone(), auth, ..Default::default()
        })));
    }
    let full = Request {
        name: "full".into(), url: "https://a.test/f".into(), tags: vec!["smoke".into(), "slow-1".into()], docs: HARD.into(), scripts: scripts.clone(),
        settings: RequestSettings { encode_url: Some(false), follow_redirects: Some(false), max_redirects: Some(0), timeout_ms: Some(1500), keep_auth_on_redirect: Some(true), disabled_auto_headers: vec!["user-agent".into()], ..Default::default() },
        variables: vec![var("rv", "{\"a\":1}"), Variable { enabled: false, description: "multi\nline '''".into(), ..var("rv2", HARD) }],
        captures: vec![capture("id", "res.body.items[0].id"), Capture { enabled: false, ..capture("t", "res.time") }],
        asserts: vec![assert("res.status", "eq", "200"), assert("res.body.a", "contains", "x y"), Assertion { enabled: false, ..assert("res.body", "isJson", "") }, assert("res.body.n", "between", "1, 5"), assert("res.time", "lt", "900")],
        examples: vec![Example { name: "ok".into(), method: "GET".into(), url: "https://a.test/f".into(), request_body: "{\"q\":1}".into(), status: 200, reason: "OK".into(), headers: vec![kv("Content-Type", "application/json")], body: "{\n  \"id\": 1\n}".into(), description: "first\nsecond".into(), ..Default::default() }],
        ..Default::default()
    };
    items.insert(0, Item::Folder(Folder {
        name: "Folder".into(), docs: "folder docs".into(), auth: Auth::Bearer { token: "{{t}}".into() }, scripts: scripts.clone(),
        headers: vec![kv("X-Folder", "1")], variables: vec![var("fv", "2")], captures: vec![capture("fc", "res.headers.etag")], tags: vec!["api".into()],
        items: vec![Item::Request(Box::new(full)), Item::Folder(Folder { name: "folder".into(), auth: Auth::None, ..Default::default() })],
        ..Default::default()
    }));
    items.push(Item::Request(Box::new(Request { name: "graph".into(), method: "POST".into(), url: "https://a.test/g".into(), body: Body::GraphQl { query: "query Q($a: Int) {\n  x(a: $a) { y }\n}".into(), variables: "{\n  \"a\": 1\n}".into(), operation: String::new() }, ..Default::default() })));
    // same name as another request, ignoring case
    items.push(Item::Request(Box::new(Request { name: "Graph".into(), url: "https://a.test/2".into(), ..Default::default() })));
    let dev = Environment { name: "Dev".into(), color: "#ff8800".into(), variables: vec![var("host", "https://a.test"), Variable { enabled: false, description: "d".into(), ..var("multi", "a\nb") }, Variable { secret: true, ..var("key", "") }], ..Default::default() };
    let local = Environment { name: "Local dev".into(), extends: Some(dev.id.clone()), variables: vec![var("host", "http://127.0.0.1")], ..Default::default() };
    Collection {
        name: "Rich {collection}".into(), docs: "# Title\n\n}\ntext".into(), auth: Auth::Basic { username: "u".into(), password: "{{pw}}".into() }, scripts,
        headers: vec![kv("X-Root", "r"), off("X-No", "n")], variables: vec![var("base", "https://a.test")], captures: vec![capture("rc", "res.status")],
        environments: vec![dev, local],
        items, ..Default::default()
    }
}

fn network(c: &mut Collection) {
    c.proxy = Some(ProxySettings { use_system: false, respect_env: false, custom: true, scheme: "socks5".into(), host: "p.test".into(), port: 1080, username: "u".into(), password: "{{pp}}".into(), bypass: "localhost".into(), ..Default::default() });
    c.client_certs = vec![ClientCert { host: "a.test".into(), port: Some(443), crt: "c.pem".into(), key: "k.pem".into(), ..Default::default() }, ClientCert { host: "b.test".into(), pfx: "b.p12".into(), passphrase: "{{ph}}".into(), ..Default::default() }];
    c.items.push(Item::Request(Box::new(Request { name: "rpc".into(), method: "POST".into(), url: "grpcs://a.test".into(), protocol: Protocol::Grpc { proto_files: vec!["a.proto".into()], import_paths: vec![], use_reflection: false, method: "pkg.S/M".into(), message: "{\n  \"a\": 1\n}".into(), metadata: vec![kv("x", "1"), off("y", "2")], tls: true }, ..Default::default() })));
    c.items.push(Item::Request(Box::new(Request { name: "sock".into(), url: "wss://a.test/s".into(), params: vec![kv("r", "1")], headers: vec![kv("X", "1")], protocol: Protocol::WebSocket { message: "hello\nworld".into(), subprotocols: "a, b".into() }, ..Default::default() })));
}

/// Ids are not carried by any foreign format.
fn normalize(mut c: Collection) -> Collection {
    fn go(items: &mut [Item]) {
        for i in items {
            match i {
                Item::Folder(f) => { f.id.clear(); go(&mut f.items) }
                Item::Request(r) => { r.id.clear(); r.examples.iter_mut().for_each(|e| e.id.clear()) }
            }
        }
    }
    c.id.clear();
    go(&mut c.items);
    let names: Vec<(String, String)> = c.environments.iter().map(|e| (e.id.clone(), e.name.clone())).collect();
    for e in &mut c.environments {
        e.id.clear();
        e.extends = e.extends.take().map(|p| names.iter().find(|n| n.0 == p).map_or(p, |n| n.1.clone()));
    }
    c.environments.sort_by(|a, b| a.name.cmp(&b.name));
    c
}

#[track_caller]
fn same(a: &Collection, b: &Collection) {
    let (a, b) = (normalize(a.clone()), normalize(b.clone()));
    fn items(a: &[Item], b: &[Item]) {
        assert_eq!(a.iter().map(Item::name).collect::<Vec<_>>(), b.iter().map(Item::name).collect::<Vec<_>>());
        for (a, b) in a.iter().zip(b) {
            match (a, b) {
                (Item::Folder(a), Item::Folder(b)) => { items(&a.items, &b.items); assert_eq!(a, b) }
                _ => assert_eq!(a, b),
            }
        }
    }
    items(&a.items, &b.items);
    assert_eq!(a, b);
}

fn only_expected(w: &[String]) {
    let extra: Vec<&String> = w.iter().filter(|w| !w.contains("credentials in plain text") && !w.contains("certificate passphrase") && !w.contains("proxy password")).collect();
    assert!(extra.is_empty(), "{extra:#?}");
}

#[test]
fn bruno_json_round_trip() {
    let mut c = rich();
    network(&mut c);
    let (text, w) = export::bruno_json(&c, &[]);
    only_expected(&w);
    let i = import::import("c.json", &text).unwrap();
    assert!(i.warnings.is_empty(), "{:#?}", i.warnings);
    same(&c, &i.collections[0]);
}

#[test]
fn bru_folder_and_zip_round_trip() {
    let mut c = rich();
    network(&mut c);
    let (files, w) = export::bruno_folder(&c, &[]);
    only_expected(&w);
    let mut seen = std::collections::HashSet::new();
    for (path, bytes) in &files {
        assert!(seen.insert(path.to_lowercase()), "duplicate {path}");
        assert!(!path.split('/').any(|p| p.contains(['\\', ':', '*', '?', '"', '<', '>', '|']) || p == ".."), "{path}");
        if path.ends_with(".bru") {
            grammar(std::str::from_utf8(bytes).unwrap());
        }
    }
    let tmp = std::env::temp_dir().join(format!("packet-bru-{}", new_id()));
    for (path, bytes) in &files {
        let p = tmp.join(path);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, bytes).unwrap();
    }
    let i = import::import_dir(&tmp);
    std::fs::remove_dir_all(&tmp).unwrap();
    let i = i.unwrap();
    assert!(i.warnings.is_empty(), "{:#?}", i.warnings);
    same(&c, &i.collections[0]);

    let (zip, _) = export::bruno_zip(&c, &[]).unwrap();
    same(&c, &import::import_bytes("c.zip", &zip).unwrap().collections[0]);
}

/// The block structure Bruno's grammar requires: known block names at column 0, closed by a
/// bracket at column 0, indented content, and dictionary lines that are pairs or annotations.
fn grammar(text: &str) {
    const TEXT: [&str; 12] = ["body:json", "body:text", "body:xml", "body:graphql", "body:graphql:vars", "script:pre-request", "script:post-response", "tests", "docs", "example", "vars:secret", "body:sparql"];
    let mut block: Option<(String, char)> = None;
    let mut quoted = false;
    for line in text.lines() {
        match &block {
            None if line.is_empty() || line.starts_with("color: ") || line.starts_with("extends: ") => {}
            None => {
                let (name, close) = line.strip_suffix(" {").map(|n| (n, '}')).or_else(|| line.strip_suffix(" [").map(|n| (n, ']'))).unwrap_or_else(|| panic!("bad block line {line:?}"));
                assert!(name.chars().all(|c| c.is_ascii_alphanumeric() || ":-_".contains(c)), "{name}");
                block = Some((name.to_owned(), close));
            }
            Some((_, close)) if !quoted && line == close.to_string() => block = None,
            Some((name, _)) => {
                assert!(line.is_empty() || line.starts_with("  "), "unindented {line:?} in {name}");
                if TEXT.contains(&name.as_str()) {
                    continue;
                }
                let t = line.trim();
                if quoted {
                    quoted = !t.starts_with("'''");
                } else if t.ends_with("'''") && (t.ends_with(": '''") || t.ends_with("('''")) {
                    quoted = true;
                } else if !(t.starts_with('@') || t == "]" || t.ends_with('[') || name == "meta" && !t.contains(':') || name == "settings" && !t.contains(':')) {
                    assert!(t.contains(':'), "not a pair: {line:?} in {name}");
                }
            }
        }
    }
    assert!(block.is_none() && !quoted, "unterminated block");
}

#[test]
fn opencollection_round_trip() {
    let mut c = rich();
    network(&mut c);
    let (text, w) = export::opencollection(&c, &[]);
    only_expected(&w);
    let i = import::import("c.yml", &text).unwrap();
    assert!(i.warnings.is_empty(), "{:#?}", i.warnings);
    same(&c, &i.collections[0]);
}

#[test]
fn postman_v21_round_trip_keeps_new_fields() {
    let mut c = rich();
    c.environments.clear();
    // scopes and expressions that only Packet and the v2.1 extension keep
    c.captures.push(Capture { name: "g".into(), expr: "res.body.x".into(), scope: CaptureScope::Globals, ..Default::default() });
    c.tags = vec!["all".into()];
    let (text, w) = export::collection_v21_with_warnings(&c);
    assert!(w.iter().all(|w| w.contains("tags have no counterpart") || w.contains("credentials") || w.contains("descriptions of examples")), "{w:#?}");
    let v: serde_json::Value = serde_json::from_str(&text).unwrap();
    valid_v21(&v);
    // what other tools run: merged headers and generated checks
    let full = &v["item"][0]["item"][0];
    let headers: Vec<&str> = full["request"]["header"].as_array().unwrap().iter().map(|h| h["key"].as_str().unwrap()).collect();
    assert_eq!(headers, ["X-Root", "X-Folder"]);
    let test = full["event"].as_array().unwrap().iter().find(|e| e["listen"] == "test").unwrap();
    let test: Vec<&str> = test["script"]["exec"].as_array().unwrap().iter().map(|l| l.as_str().unwrap()).collect();
    let test = test.join("\n");
    assert!(test.contains("pm.variables.set(\"id\", pm.response.json()?.items?.[0]?.id);"), "{test}");
    assert!(test.contains("pm.expect(pm.response.code).to.eql(200)") && test.contains("to.be.within(1, 5)") && !test.contains("isJson"));

    let i = import::import("c.json", &text).unwrap();
    let mut expected = c.clone();
    // example descriptions have no v2.1 field
    if let Item::Folder(f) = &mut expected.items[0]
        && let Item::Request(r) = &mut f.items[0]
    {
        r.examples[0].description.clear();
    }
    assert!(i.warnings.is_empty(), "{:#?}", i.warnings);
    same(&expected, &i.collections[0]);
    // a second export is identical, so nothing is doubled
    let again = export::collection_v21(&i.collections[0]);
    assert_eq!(again.matches("packet:generated:start").count(), text.matches("packet:generated:start").count());
}

/// The parts of the public v2.1 schema that can be checked offline.
fn valid_v21(v: &serde_json::Value) {
    assert!(v["info"]["name"].is_string() && v["info"]["schema"].as_str().unwrap().contains("v2.1.0"));
    fn items(list: &serde_json::Value) {
        for i in list.as_array().expect("item array") {
            if i.get("item").is_some() {
                items(&i["item"]);
            } else {
                let r = &i["request"];
                assert!(r["method"].is_string() && r["url"]["raw"].is_string(), "{i}");
                for h in r["header"].as_array().unwrap() {
                    assert!(h["key"].is_string() && h["value"].is_string());
                }
                if let Some(m) = r["body"]["mode"].as_str() {
                    assert!(["raw", "urlencoded", "formdata", "file", "graphql"].contains(&m), "{m}");
                }
            }
            for e in i["event"].as_array().into_iter().flatten() {
                assert!(["prerequest", "test"].contains(&e["listen"].as_str().unwrap()) && e["script"]["exec"].is_array());
            }
            for x in i["variable"].as_array().into_iter().flatten() {
                assert!(x["key"].is_string());
            }
        }
    }
    items(&v["item"]);
}

#[test]
fn exports_report_what_they_cannot_hold_and_leak_no_secrets() {
    let secret = |k: &str| Variable { secret: true, ..var(k, "s3cr3t-value") };
    let mut c = Collection { name: "c".into(), variables: vec![secret("cv")], environments: vec![Environment { name: "a/b".into(), variables: vec![secret("ev")], ..Default::default() }], ..Default::default() };
    let r = |name: &str, f: fn(&mut Request)| { let mut r = Request { name: name.into(), ..Default::default() }; f(&mut r); Item::Request(Box::new(r)) };
    c.items = vec![
        r("mqtt", |r| r.protocol = Protocol::Mcp { transport: McpTransport::Http, command: String::new(), method: String::new(), arguments: String::new() }),
        r("hawk", |r| r.auth = Auth::Hawk { params: Default::default() }),
        r("html", |r| r.body = Body::Raw { lang: RawLang::Html, text: "<p>".into() }),
        r("script", |r| r.scripts.post_response = "pm.sendRequest('x');".into()),
        r("tls", |r| r.settings.verify_tls = Some(false)),
    ];
    for (text, w) in [export::bruno_json(&c, &[]), export::opencollection(&c, &[])] {
        assert!(!text.contains("s3cr3t-value"));
        for expect in ["MCP", "Hawk", "HTML", "pm.sendRequest", "verify_tls", "secret"] {
            assert!(has(&w, expect), "{expect}: {w:#?}");
        }
        assert!(text.contains("// Packet: no Bruno equivalent for pm.sendRequest"));
    }
    let (files, w) = export::bruno_folder(&c, &[]);
    assert!(files.iter().all(|f| !String::from_utf8_lossy(&f.1).contains("s3cr3t-value")));
    assert!(files.iter().any(|f| f.0 == "environments/a-b.bru") && has(&w, "a-b"));
    let (_, w) = export::collection_v21_with_warnings(&c);
    assert!(has(&w, "collection environments"));
}
