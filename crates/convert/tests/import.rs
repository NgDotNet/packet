use packet_convert::import::{self, FolderStrategy, Imported, OpenApiOptions};
use packet_core::*;

fn fixture(name: &str) -> String {
    std::fs::read_to_string(format!("{}/tests/fixtures/{name}", env!("CARGO_MANIFEST_DIR"))).unwrap()
}
fn load(name: &str) -> Imported {
    import::import(name, &fixture(name)).unwrap_or_else(|e| panic!("{name}: {e}"))
}
fn requests(c: &Collection) -> Vec<Request> {
    let mut out = vec![];
    c.walk(&mut |_, i| if let Item::Request(r) = i { out.push((**r).clone()) });
    out
}
fn find(c: &Collection, name: &str) -> Request {
    requests(c).into_iter().find(|r| r.name == name).unwrap_or_else(|| panic!("no request {name}: {:?}", requests(c).iter().map(|r| r.name.clone()).collect::<Vec<_>>()))
}
fn hdr<'a>(r: &'a Request, k: &str) -> &'a str {
    r.headers.iter().find(|h| h.key.eq_ignore_ascii_case(k)).map_or("", |h| &h.value)
}

#[test]
fn curl_bash_quoting_and_flags() {
    let r = import::curl("curl -sSL -XPUT 'https://u:p%40ss@api.test/a b?x=1&y=%20' \\\n  -H 'X-Q: it'\\''s' -H \"X-D: say \\\"hi\\\" \\$HOME\" -H 'Content-Type: application/json' --data-raw $'{\"a\":\"line\\n\\u00e9\"}' -k -m 2.5").unwrap();
    assert_eq!(r.method, "PUT");
    assert_eq!(r.url, "https://api.test/a b");
    assert_eq!(r.params, vec![KeyValue::new("x", "1"), KeyValue::new("y", "%20")]);
    assert_eq!(hdr(&r, "x-q"), "it's");
    assert_eq!(hdr(&r, "x-d"), "say \"hi\" $HOME");
    assert_eq!(r.body, Body::Raw { lang: RawLang::Json, text: "{\"a\":\"line\né\"}".into() });
    assert_eq!(r.auth, Auth::Basic { username: "u".into(), password: "p@ss".into() });
    assert_eq!((r.settings.verify_tls, r.settings.timeout_ms, r.settings.follow_redirects), (Some(false), Some(2500), Some(true)));
}

#[test]
fn curl_cmd_quoting() {
    let cmd = "curl ^\"https://api.test/p?a=1^&b=2^\" ^\n  -H ^\"accept: */*^\" ^\n  --data-raw ^\"^{^\\^\"k^\\^\":^\\^\"v^%^\\^\"^}^\"";
    let r = import::curl(cmd).unwrap();
    assert_eq!(r.url, "https://api.test/p");
    assert_eq!(r.params.len(), 2);
    assert_eq!(hdr(&r, "accept"), "*/*");
    assert!(matches!(&r.body, Body::Raw { text, .. } if text == "{\"k\":\"v%\"}"), "{:?}", r.body);
}

#[test]
fn curl_body_modes() {
    let r = import::curl("curl api.test -d a=1 -d 'b=x+y%21' --data-urlencode 'c=a&b'").unwrap();
    assert_eq!((r.method.as_str(), r.url.as_str()), ("POST", "http://api.test"));
    assert_eq!(r.body, Body::UrlEncoded { fields: vec![KeyValue::new("a", "1"), KeyValue::new("b", "x y!"), KeyValue::new("c", "a&b")] });
    let r = import::curl("curl -G https://a.test/s --data-urlencode 'q=a b'").unwrap();
    assert_eq!((r.method.as_str(), &r.params[0].value), ("GET", &"a+b".to_owned()));
    let r = import::curl("curl https://a.test -F 'f=@/tmp/a b.png;type=image/png' -F \"t=hi;there\" --form-string 's=@lit'").unwrap();
    let Body::FormData { parts } = &r.body else { panic!() };
    assert_eq!((parts[0].files[0].as_str(), parts[0].content_type.as_str()), ("/tmp/a b.png", "image/png"));
    assert_eq!((parts[1].value.as_str(), parts[2].value.as_str(), parts[2].is_file), ("hi;there", "@lit", false));
    let r = import::curl("curl -T ./f.bin https://a.test/u").unwrap();
    assert_eq!((r.method.as_str(), r.body), ("PUT", Body::Binary { path: "./f.bin".into() }));
    let i = import::import("x", "curl --frobnicate https://a.test; curl https://b.test -I").unwrap();
    assert_eq!(requests(&i.collections[0]).len(), 2);
    assert!(i.warnings.iter().any(|w| w.contains("frobnicate")));
    assert!(import::curl("curl 'unterminated").is_err());
    assert!(import::curl("curl -s").is_err());
}

#[test]
fn collection_v1_v20_dump_and_environment() {
    let i = load("v1.json");
    assert_eq!(i.format, "collection-v1");
    let c = &i.collections[0];
    assert_eq!(c.items.len(), 2);
    let r = find(c, "In folder");
    assert_eq!(r.body, Body::UrlEncoded { fields: vec![KeyValue::new("a", "1")] });
    assert!(!r.headers[1].enabled && r.scripts.post_response.contains("tests"));
    assert_eq!(find(c, "Root").auth, Auth::Basic { username: "u".into(), password: "p".into() });

    let i = load("v20.json");
    assert_eq!(i.format, "collection-v2.0");
    assert_eq!(i.collections[0].auth, Auth::Bearer { token: "{{t}}".into() });
    assert_eq!(find(&i.collections[0], "s").url, "https://x.test/s");

    let i = load("dump.json");
    assert_eq!((i.collections.len(), i.environments.len(), i.globals.len()), (1, 1, 1));
    assert!(i.environments[0].variables[0].secret && !i.globals[0].enabled);

    let i = import::import("g.json", r#"{"values":[{"key":"a","value":"b"}],"_postman_variable_scope":"globals"}"#).unwrap();
    assert_eq!((i.format.as_str(), i.globals.len()), ("globals", 1));
}

#[test]
fn openapi3_with_refs_auth_and_folders() {
    let i = load("petstore.yaml");
    assert_eq!(i.format, "openapi-3.0");
    let c = &i.collections[0];
    assert_eq!(c.variables[0].value, "https://{{env}}.example.com/v1");
    assert!(matches!(&c.auth, Auth::ApiKey { key, .. } if key == "X-Key"));
    let Item::Folder(f) = &c.items[0] else { panic!() };
    assert_eq!(f.name, "pets");
    let get = find(c, "Get a pet");
    assert_eq!(get.url, "{{baseUrl}}/pets/:petId");
    assert_eq!(get.path_vars[0].value, "7");
    assert_eq!(get.auth, Auth::Inherit);
    assert_eq!(get.examples.len(), 2);
    assert!(get.examples[0].body.contains("\"Rex\""));
    let post = find(c, "updatePet");
    assert!(matches!(&post.auth, Auth::OAuth2 { config } if config.grant == Grant::ClientCredentials && config.scope == "write:pets"));
    assert!(matches!(&post.body, Body::Raw { lang: RawLang::Json, text } if text.contains("Rex")));
    assert!(i.warnings.iter().any(|w| w.contains("other.yaml")), "{:?}", i.warnings);

    let by_tag = import::openapi_with("p.yaml", &fixture("petstore.yaml"), &OpenApiOptions { folders: FolderStrategy::Tags, ..Default::default() }).unwrap();
    assert!(matches!(&by_tag.collections[0].items[0], Item::Folder(f) if f.docs == "Pet things"));
}

#[test]
fn swagger2() {
    let i = load("swagger.json");
    let c = &i.collections[0];
    assert_eq!(i.format, "swagger-2.0");
    assert_eq!(c.variables[0].value, "https://old.example.com/api");
    assert!(matches!(c.auth, Auth::Basic { .. }));
    let up = find(c, "POST /upload");
    assert!(matches!(&up.body, Body::FormData { parts } if parts[0].is_file && parts.len() == 2));
    assert!(matches!(&find(c, "POST /items").body, Body::Raw { text, .. } if text.contains("\"kids\"")));
}

#[test]
fn har() {
    let i = load("sample.har");
    let r = requests(&i.collections[0]).remove(0);
    assert_eq!(r.headers.len(), 1);
    assert_eq!(r.body, Body::UrlEncoded { fields: vec![KeyValue::new("u", "a b"), KeyValue::new("p", "1")] });
    assert_eq!(r.examples[0].body, "{\"ok\":true}");
}

#[test]
fn graphql_sdl() {
    let i = load("schema.graphql");
    let c = &i.collections[0];
    assert_eq!(c.items.len(), 2);
    let Body::GraphQl { query, variables, .. } = find(c, "user").body else { panic!() };
    assert!(query.starts_with("query User($id: ID!)") && query.contains("user(id: $id)") && !query.contains("secret"), "{query}");
    graphql_parser::query::parse_query::<String>(&query).unwrap();
    assert!(variables.contains("\"id\""));
    for r in requests(c) {
        let Body::GraphQl { query, .. } = r.body else { panic!() };
        graphql_parser::query::parse_query::<String>(&query).unwrap_or_else(|e| panic!("{e}\n{query}"));
    }
}

#[test]
fn wsdl_does_not_expand_entities() {
    let i = load("calc.wsdl");
    let r = find(&i.collections[0], "Add");
    assert_eq!(hdr(&r, "SOAPAction"), "\"urn:calc/Add\"");
    let Body::Raw { text, .. } = &r.body else { panic!() };
    assert!(text.contains("<tns:Add>") && text.contains("<a>0</a>"), "{text}");
    assert!(!r.docs.contains("root:"), "{}", r.docs);
    assert!(i.warnings.iter().any(|w| w.contains("xxe")), "{:?}", i.warnings);
    assert_eq!(i.collections[0].variables[0].value, "http://calc.test/soap");
}

#[test]
fn raml() {
    let i = load("api.raml");
    let c = &i.collections[0];
    assert_eq!(c.variables[0].value, "https://books.test/v2");
    let get = find(c, "GET /books");
    assert!(!get.params[0].enabled && get.examples[0].body.contains("title"));
    assert_eq!(find(c, "DELETE /books/{id}").path_vars[0].key, "id");
    assert!(i.warnings.iter().any(|w| w.contains("traits")));
}

#[test]
fn proto() {
    let i = load("greet.proto");
    assert!(i.warnings.is_empty(), "{:?}", i.warnings);
    let r = find(&i.collections[0], "SayHello");
    let Protocol::Grpc { method, message, .. } = &r.protocol else { panic!() };
    assert_eq!(method, "demo.v1.Greeter/SayHello");
    assert!(message.contains("\"ids\"") && message.contains("2024-01-01T00:00:00Z"));
    assert!(find(&i.collections[0], "Chat").docs.contains("Bidirectional"));
    // missing imports fall back to a textual scan
    let i = import::import("x.proto", "syntax = \"proto3\"; import \"nope.proto\"; package p; service S { rpc M(a.B) returns (stream a.C); }").unwrap();
    assert!(!i.warnings.is_empty());
    assert_eq!(requests(&i.collections[0])[0].name, "M");
}

#[test]
fn http_file() {
    let i = load("requests.http");
    let c = &i.collections[0];
    assert_eq!(c.variables[0].key, "host");
    let r = find(c, "listThings");
    assert_eq!((r.url.as_str(), r.params.len()), ("{{host}}/things", 2));
    let r = find(c, "Create");
    assert_eq!(r.auth, Auth::Basic { username: "alice".into(), password: "secret".into() });
    assert_eq!(r.body, Body::Raw { lang: RawLang::Json, text: "{\"a\": 1}".into() });
    assert!(i.warnings.iter().any(|w| w.contains("response handlers")));
}

#[test]
fn zipped_yaml_collection() {
    use std::io::Write;
    let mut z = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let opt = zip::write::SimpleFileOptions::default();
    for (path, text) in [
        ("My API/.resources/definition.yaml", "$kind: collection\nname: My API\nvariables:\n  base: https://v3.test\n"),
        ("My API/users/list.request.yaml", "$kind: http-request\nmethod: GET\nurl: '{{base}}/users'\norder: 1\nscripts:\n  - type: http:afterResponse\n    code: pm.test('a', () => {})\n"),
        ("My API/create.request.yaml", "$kind: http-request\nmethod: POST\nurl: '{{base}}/users'\nbody:\n  type: json\n  content: '{}'\nmystery: 1\n"),
        ("My API/notes.txt", "x"),
    ] {
        z.start_file(path, opt).unwrap();
        z.write_all(text.as_bytes()).unwrap();
    }
    let bytes = z.finish().unwrap().into_inner();
    let i = import::import_bytes("c.zip", &bytes).unwrap();
    let c = &i.collections[0];
    assert_eq!((c.name.as_str(), c.items.len()), ("My API", 2));
    assert_eq!(find(c, "list").scripts.post_response, "pm.test('a', () => {})");
    assert!(i.warnings.iter().any(|w| w.contains("mystery")) && i.warnings.iter().any(|w| w.contains("notes.txt")));
}

#[test]
fn hostile_input_is_rejected_without_panics() {
    let deep = format!("{}{}", "[".repeat(100_000), "]".repeat(100_000));
    let bomb = "openapi: 3.0.0\na: &a [x,x,x,x,x,x,x,x,x]\nb: &b [*a,*a,*a,*a,*a,*a,*a,*a,*a]\nc: &c [*b,*b,*b,*b,*b,*b,*b,*b,*b]\nd: &d [*c,*c,*c,*c,*c,*c,*c,*c,*c]\ne: &e [*d,*d,*d,*d,*d,*d,*d,*d,*d]\nf: &f [*e,*e,*e,*e,*e,*e,*e,*e,*e]\ng: &g [*f,*f,*f,*f,*f,*f,*f,*f,*f]\nh: &h [*g,*g,*g,*g,*g,*g,*g,*g,*g]\npaths: {}\n";
    let cyclic = r##"{"openapi":"3.0.0","paths":{"/a":{"$ref":"#/paths/~1a"},"/b":{"post":{"requestBody":{"content":{"application/json":{"schema":{"$ref":"#/components/schemas/A"}}}}}}},"components":{"schemas":{"A":{"allOf":[{"$ref":"#/components/schemas/A"},{"$ref":"#/components/schemas/A"}]}}}}"##;
    let wide = format!(r##"{{"openapi":"3.0.0","paths":{{"/b":{{"post":{{"requestBody":{{"content":{{"application/json":{{"schema":{{"$ref":"#/c/0"}}}}}}}}}}}}}},"c":[{}{{}}]}}"##, (1..40).map(|n| format!(r##"{{"type":"object","properties":{{"a":{{"$ref":"#/c/{n}"}},"b":{{"$ref":"#/c/{n}"}}}}}},"##)).collect::<String>());
    let xml = "<a>".repeat(100_000);
    let gql = format!("type Query {{ a: {}Int{} }}", "[".repeat(100_000), "]".repeat(100_000));
    let proto = format!("syntax = \"proto3\"; {}", "message A {".repeat(100_000));
    for (n, t) in [("a.json", deep.as_str()), ("b.yaml", bomb), ("c.json", cyclic), ("d.json", &wide), ("e.wsdl", &xml), ("f.graphql", &gql), ("g.proto", &proto), ("h", "\u{0}\u{1}garbage"), ("i", ""), ("j.json", "{"), ("k.raml", "#%RAML 1.0\n- a")] {
        let _ = import::import(n, t);
    }
    assert!(import::import("e.wsdl", &xml).is_err());
    assert!(import::import_bytes("z.zip", b"PK\x03\x04junk").is_err());
    for cmd in ["curl", "curl -", "curl ^\"", "curl $'\\u", "curl -H", "curl \\"] {
        let _ = import::curl(cmd);
    }
}
