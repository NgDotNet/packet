//! Nothing secret may reach an AI provider through tool results.
use packet_core::{store::Workspace, vault::{Secret, Vault}, *};
use packet_engine::{Engine, tools};
use serde_json::json;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const VAULT: &str = "vault-Value-9000";
const ENV: &str = "env/secret+value";

/// Echoes the request, plus a login-style body and a session cookie.
async fn echo() -> String {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    tokio::spawn(async move {
        while let Ok((mut s, _)) = l.accept().await {
            tokio::spawn(async move {
                let mut buf = vec![0; 16384];
                let n = s.read(&mut buf).await.unwrap_or(0);
                let body = json!({"echo": String::from_utf8_lossy(&buf[..n]), "access_token": "server-issued-abc", "user": "ada"}).to_string();
                let _ = s.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nSet-Cookie: sid=cookie-value-77\r\nX-Plain: visible\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}", body.len()).as_bytes()).await;
            });
        }
    });
    format!("http://{addr}")
}

#[tokio::test]
async fn tool_results_and_errors_are_scrubbed() {
    let base = echo().await;
    let path = std::env::temp_dir().join(format!("bm-scrub-{}", new_id()));
    let mut vault = Vault::unlock(&path, "p").unwrap();
    vault.secrets.push(Secret { name: "k".into(), value: VAULT.into(), domains: vec![], enabled: true });
    let engine = Engine::new(AppSettings::default(), Default::default(), std::sync::Arc::new(parking_lot::Mutex::new(Some(vault))));
    let request = |id: &str, url: String| Item::Request(Box::new(Request {
        id: id.into(), name: id.into(), url, params: vec![KeyValue::new("q", "{{env_secret}}"), KeyValue::new("api_key", "literal-key-55")],
        headers: vec![KeyValue::new("X-Vault", "{{vault:k}}")], auth: Auth::Basic { username: "ada".into(), password: "basic-pass-1".into() }, ..Default::default()
    }));
    let collection = Collection { id: "c".into(), items: vec![request("ok", format!("{base}/x")), request("down", "http://user:userinfo-pw@127.0.0.1:1/".into())], ..Default::default() };
    let env = Environment { id: "e".into(), variables: vec![Variable { key: "env_secret".into(), value: ENV.into(), secret: true, ..Default::default() }], ..Default::default() };
    let mut ws = Workspace { collections: vec![collection], environments: vec![env], active_env: Some("e".into()), ..Default::default() };
    let mut seen = String::new();
    for (tool, args) in [("send_request", json!({"id": "ok"})), ("send_request", json!({"id": "down"})), ("run_collection", json!({"collection": "c"})), ("read_request", json!({"id": "ok"})), ("list_requests", json!({})), ("list_environments", json!({})), ("read_request", json!({"id": VAULT}))] {
        let text = match tools::call(&engine, &mut ws, tool, &args, Default::default()).await { Ok((v, _)) => v.to_string(), Err(e) => format!("{e:#}") };
        for secret in [VAULT, ENV, "env%2Fsecret%2Bvalue", "literal-key-55", "basic-pass-1", "YWRhOmJhc2ljLXBhc3MtMQ==", "server-issued-abc", "cookie-value-77", "userinfo-pw"] {
            assert!(!text.contains(secret), "{tool} leaked {secret}: {text}");
        }
        seen += &text;
    }
    assert!(seen.contains("visible") && seen.contains("ada") && seen.contains("\"status\":200"), "useful data must survive: {seen}");
    let _ = std::fs::remove_file(path);
}

#[tokio::test]
async fn masked_values_never_overwrite_real_ones() {
    let engine = Engine::new(AppSettings::default(), Default::default(), Default::default());
    let request = Request { id: "r".into(), url: "http://h/x".into(), params: vec![KeyValue::new("api_key", "real-key-123")], headers: vec![KeyValue::new("X-Token", "real-token-1")], ..Default::default() };
    let mut ws = Workspace { collections: vec![Collection { id: "c".into(), items: vec![Item::Request(Box::new(request))], ..Default::default() }], ..Default::default() };
    let mut edit = async |args: serde_json::Value| {
        let ok = tools::call(&engine, &mut ws, "edit_request", &args, Default::default()).await.is_ok();
        let Some(Item::Request(r)) = ws.collections[0].find("r") else { panic!() };
        (ok, r.params[0].value.clone(), r.headers[0].value.clone())
    };
    let kept = |ok| (ok, "real-key-123".to_owned(), "real-token-1".to_owned());
    assert_eq!(edit(json!({"id": "r", "url": "http://h/y?api_key=***", "headers": {"X-Token": "***"}})).await, kept(true));
    assert_eq!(edit(json!({"id": "r", "headers": {"X-Token": "Bearer ***"}})).await, kept(false));
    assert_eq!(edit(json!({"id": "r", "body": "{\"password\":\"***\"}"})).await, kept(false));
}

/// Answers every request with `body`, where `{echo}` is replaced by the JSON-escaped request.
async fn answer(kind: &'static str, body: &'static str) -> String {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    tokio::spawn(async move {
        while let Ok((mut s, _)) = l.accept().await {
            tokio::spawn(async move {
                let mut buf = vec![0; 16384];
                let n = s.read(&mut buf).await.unwrap_or(0);
                let echo = serde_json::to_string(&String::from_utf8_lossy(&buf[..n])).unwrap();
                let body = body.replace("{echo}", echo.trim_matches('"'));
                let _ = s.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: {kind}\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}", body.len()).as_bytes()).await;
            });
        }
    });
    format!("http://{addr}")
}

fn plain_engine() -> Engine { Engine::new(AppSettings::default(), Default::default(), Default::default()) }
fn workspace_of(r: Request) -> Workspace {
    Workspace { collections: vec![Collection { id: "c".into(), items: vec![Item::Request(Box::new(r))], ..Default::default() }], ..Default::default() }
}
async fn result_of(tool: &str, r: Request) -> String {
    let args = json!({"id": "r", "collection": "c"});
    match tools::call(&plain_engine(), &mut workspace_of(r), tool, &args, Default::default()).await { Ok((v, _)) => v.to_string(), Err(e) => format!("{e:#}") }
}
fn check(text: &str, hidden: &[&str], kept: &[&str]) {
    for s in hidden { assert!(!text.contains(s), "leaked {s}: {text}"); }
    for s in kept { assert!(text.contains(s), "lost {s}: {text}"); }
}

#[tokio::test]
async fn lists_and_numbers_under_secret_names_are_masked() {
    let url = answer("application/json", r#"{"tokens":["list-value-1"],"password":90817263,"total_tokens":4242,"user":"ada"}"#).await;
    let text = result_of("send_request", Request { id: "r".into(), url, ..Default::default() }).await;
    check(&text, &["list-value-1", "90817263"], &["ada", "4242"]);
}

#[tokio::test]
async fn credentials_inside_text_are_masked() {
    let url = answer("application/json", r#"{"log":"{\"password\":\"nested \\\"pw\\\" one\",\"user\":\"ada\"}"}"#).await;
    check(&result_of("send_request", Request { id: "r".into(), url, ..Default::default() }).await, &["nested", "pw", "one"], &["ada"]);
    let url = answer("application/xml", "<r><AccessToken>xml-value-1</AccessToken><user>ada</user></r>").await;
    check(&result_of("send_request", Request { id: "r".into(), url, ..Default::default() }).await, &["xml-value-1"], &["ada"]);
    let url = answer("text/event-stream", "data: {\"access_token\": \"sse-value-1\", \"user\": \"ada\"}\n\n").await;
    check(&result_of("send_request", Request { id: "r".into(), url, ..Default::default() }).await, &["sse-value-1"], &["ada"]);
    let r = Request { id: "r".into(), url: "http://h/".into(), body: Body::Raw { lang: RawLang::Json, text: r#"{"password":"body-value-1","user":"ada","ref":{"token":"{{tok}}"}}"#.into() }, ..Default::default() };
    check(&result_of("read_request", r).await, &["body-value-1"], &["ada", "{{tok}}"]);
}

#[tokio::test]
async fn literal_and_script_credentials_are_masked_when_echoed() {
    let url = answer("application/json", r#"{"echo":"{echo}","user":"ada"}"#).await;
    let r = Request {
        id: "r".into(), url: format!("{url}/p/{{{{auth_token}}}}"), headers: vec![KeyValue::new("X-Api-Key", "literal-value-1")],
        scripts: Scripts { pre_request: "pm.environment.set('auth_token', 'script' + '-value-' + '1');".into(), ..Default::default() }, ..Default::default()
    };
    check(&result_of("send_request", r).await, &["literal-value-1", "script-value-1"], &["ada", "/p/"]);
}

#[tokio::test]
async fn http_mcp_results_hide_known_secrets() {
    use packet_engine::mcp_http;
    let url = answer("application/json", r#"{"echo":"{echo}","access_token":"issued-value-1"}"#).await;
    let mut ws = workspace_of(Request { id: "r".into(), name: "go".into(), url, headers: vec![KeyValue::new("X-Env", "{{env_secret}}")], ..Default::default() });
    ws.globals = vec![Variable { key: "env_secret".into(), value: "known \"value\" 1".into(), secret: true, ..Default::default() }];
    let source = mcp_http::Source::Collection { collection: Box::new(ws.collections[0].clone()), exclude: vec![], names: Default::default() };
    let cancel = tokio_util::sync::CancellationToken::new();
    let (addr, _) = mcp_http::serve(plain_engine(), std::sync::Arc::new(ws), source, Default::default(), cancel.clone()).await.unwrap();
    let body = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": "go", "arguments": {}}}).to_string();
    let mut s = tokio::net::TcpStream::connect(addr).await.unwrap();
    s.write_all(format!("POST /mcp HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}", body.len()).as_bytes()).await.unwrap();
    let mut text = String::new();
    s.read_to_string(&mut text).await.unwrap();
    cancel.cancel();
    // What the API itself issues is the tool's result; only the user's stored secrets are hidden.
    check(&text, &["known "], &["issued-value-1", "x-env"].map(|s| if s == "x-env" { "X-Env" } else { s }));
}
