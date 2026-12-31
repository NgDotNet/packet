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
