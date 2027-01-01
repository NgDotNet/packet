#![allow(dead_code)]
use packet_core::*;

pub const NASTY: &str = "q\"uote 'single' back\\slash $HOME ${x} #{y} `tick` %s ??= \u{e9}\u{2028}\u{2019}\nline2\ttab \\u0041 end\\";

fn example() -> Example {
    Example { id: "e1".into(), name: "ok".into(), method: "POST".into(), url: "https://a.test/x?y=1".into(), request_body: "{}".into(), status: 200, reason: "OK".into(), headers: vec![KeyValue::new("Content-Type", "application/json")], body: "{\"a\":1}".into(), ..Default::default() }
}

pub fn bodies() -> Vec<Body> {
    vec![
        Body::None,
        Body::Raw { lang: RawLang::Json, text: NASTY.into() },
        Body::UrlEncoded { fields: vec![KeyValue::new("a b", NASTY), KeyValue::new("c", "&=")] },
        Body::FormData { parts: vec![
            FormPart { key: "te\"xt".into(), value: NASTY.into(), ..Default::default() },
            FormPart { key: "f".into(), is_file: true, files: vec!["/tmp/it's a.txt".into(), "/tmp/b.bin".into()], content_type: "text/plain".into(), ..Default::default() },
        ] },
        Body::Binary { path: "/tmp/it's \"x\".bin".into() },
        Body::GraphQl { query: "query Q($a: String) { x(a: $a) }".into(), variables: "{\"a\":\"b\"}".into(), operation: "Q".into() },
    ]
}

pub fn collection() -> Collection {
    let req = |id: &str, body: Body, auth: Auth| Request {
        id: id.into(), name: format!("req {id}"), method: "POST".into(), url: "{{baseUrl}}/users/:uid".into(),
        params: vec![KeyValue::new("a", "1"), KeyValue { enabled: false, key: "b".into(), value: "x".into(), description: "off".into() }],
        path_vars: vec![KeyValue::new("uid", "5")], headers: vec![KeyValue::new("X-A", "1"), KeyValue { enabled: false, ..KeyValue::new("X-B", "2") }],
        body, auth, scripts: Scripts { pre_request: "let a = 1;\n\nconsole.log(a);".into(), post_response: "pm.test('x', () => {});".into() },
        settings: RequestSettings { follow_redirects: Some(false), verify_tls: Some(false), encode_url: Some(true), max_redirects: Some(3), timeout_ms: Some(10), version: Some(HttpVersion::Http2), disabled_auto_headers: vec!["user-agent".into()], ..Default::default() },
        docs: "Docs **bold** <script>alert(1)</script>".into(), examples: vec![example()], ..Default::default()
    };
    let params = |k: &str| [(k.to_owned(), "v".to_owned()), ("addAuthDataToQuery".to_owned(), "true".to_owned())].into_iter().collect::<indexmap::IndexMap<_, _>>();
    let oauth = OAuth2 { grant: Grant::AuthorizationCodePkce, token_name: "t".into(), auth_url: "https://a.test/auth".into(), token_url: "https://a.test/token".into(), client_id: "id".into(), scope: "a b".into(), client_auth_in_body: true, placement: Placement::Query, auto_refresh: false, auto_fetch: false, header_prefix: "Tok".into(), auth_params: vec![KeyValue::new("p", "1")], resources: vec!["r".into()], token: OAuth2Token { access_token: "{{at}}".into(), ..Default::default() }, ..Default::default() };
    let auths = vec![
        Auth::Inherit, Auth::None,
        Auth::Basic { username: "u".into(), password: "{{pw}}".into() },
        Auth::Bearer { token: "{{tok}}".into() },
        Auth::ApiKey { key: "k".into(), value: "{{v}}".into(), placement: Placement::Query },
        Auth::OAuth2 { config: Box::new(oauth) },
        Auth::Digest { params: params("username") }, Auth::OAuth1 { params: params("consumerKey") }, Auth::Hawk { params: params("authId") },
        Auth::AwsV4 { params: params("accessKey") }, Auth::Ntlm { params: params("username") }, Auth::EdgeGrid { params: params("accessToken") },
        Auth::Asap { params: params("iss") }, Auth::Jwt { params: params("algorithm") },
    ];
    let bodies = bodies();
    let mut items: Vec<Item> = auths.into_iter().enumerate().map(|(i, a)| Item::Request(Box::new(req(&format!("r{i}"), bodies[i % bodies.len()].clone(), a)))).collect();
    let mut grpc = req("g", Body::None, Auth::Inherit);
    grpc.options.insert("grpc.server_name".into(), "h".into());
    grpc.protocol = Protocol::Grpc { proto_files: vec!["a.proto".into()], import_paths: vec![], use_reflection: false, method: "S/M".into(), message: "{}".into(), metadata: vec![], tls: true };
    items.push(Item::Folder(Folder { id: "f".into(), name: "Folder".into(), docs: "fdocs".into(), auth: Auth::Bearer { token: "{{t}}".into() }, scripts: Scripts { post_response: "x".into(), ..Default::default() }, settings: Default::default(), items: vec![Item::Request(Box::new(grpc))], ..Default::default() }));
    let mut base = Variable { key: "baseUrl".into(), value: "https://api.test/v1".into(), ..Default::default() };
    base.initial = base.value.clone();
    Collection {
        id: "c".into(), name: "Round <trip>".into(), docs: "# Title\n- a\n- [l](https://x.test/\"onmouseover=1)".into(), auth: Auth::Basic { username: "u".into(), password: "p".into() },
        scripts: Scripts { pre_request: "a".into(), post_response: "b".into() }, settings: RequestSettings { follow_redirects: Some(true), ..Default::default() },
        variables: vec![base, Variable { key: "s".into(), value: "v".into(), initial: "v".into(), secret: true, enabled: false, description: "d".into() }], items, ..Default::default()
    }
}
