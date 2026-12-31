mod common;
use packet_core::{store::{Store, Workspace}, *};
use packet_engine::{agent, mcp_http, mcp_server};
use common::*;
use serde_json::{Value, json};
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::mpsc::unbounded_channel;
use tokio_util::sync::CancellationToken;

/// Runs a chat against a scripted model, answering every approval with `approve`.
async fn chat(provider: &str, approve: bool, turns: impl Fn(usize, &str) -> Value + Send + Sync + 'static) -> (Vec<agent::Event>, Vec<Seen>, usize) {
    let (api, hits) = server(|_| None).await;
    let target = api.clone();
    let count = std::sync::atomic::AtomicUsize::new(0);
    let (base, seen) = server(move |s| Some((200, turns(count.fetch_add(1, std::sync::atomic::Ordering::SeqCst), &s.body)))).await;
    let c = collection(vec![request("ping", &target)]);
    let mut s = settings();
    s.ai_provider = provider.into();
    s.ai_endpoints.insert(provider.into(), base);
    let (tx, mut rx) = unbounded_channel();
    let task = tokio::spawn(agent::chat(engine_with(s, Default::default()), workspace(&c), "key-123".into(), vec![agent::Turn { user: true, text: "ping it".into() }], tx, CancellationToken::new()));
    let mut events = vec![];
    while let Some(e) = rx.recv().await {
        if let agent::Event::Approve { reply, .. } = &e { reply.send(approve).unwrap(); }
        events.push(e);
    }
    task.await.unwrap();
    let requests = seen.lock().clone();
    let sent = hits.lock().len();
    (events, requests, sent)
}

#[tokio::test]
async fn anthropic_tool_loop_requires_approval() {
    let turns = |n: usize, body: &str| match n {
        0 => json!({"stop_reason": "tool_use", "content": [{"type": "text", "text": "sending"}, {"type": "tool_use", "id": "t1", "name": "send_request", "input": {"id": "ping"}}]}),
        _ => { assert!(body.contains("tool_result")); json!({"stop_reason": "end_turn", "content": [{"type": "text", "text": "done"}]}) }
    };
    let (events, seen, sent) = chat("anthropic", true, turns).await;
    assert_eq!(sent, 1);
    assert_eq!(seen[0].path, "/v1/messages");
    assert_eq!(seen[0].headers["x-api-key"], "key-123");
    assert!(seen[1].body.contains("\"tool_use_id\":\"t1\""));
    assert!(matches!(events.last(), Some(agent::Event::Done)), "{events:?}");

    let (events, seen, sent) = chat("anthropic", false, turns).await;
    assert_eq!(sent, 0);
    assert!(seen[1].body.contains("declined"));
    assert!(matches!(events.last(), Some(agent::Event::Done)));
}

#[tokio::test]
async fn openai_compatible_edit_is_published() {
    let (events, seen, _) = chat("local", true, |n, _| match n {
        0 => json!({"choices": [{"message": {"role": "assistant", "content": null, "tool_calls": [{"id": "c1", "type": "function", "function": {"name": "edit_request", "arguments": "{\"id\":\"ping\",\"method\":\"post\"}"}}]}}]}),
        _ => json!({"choices": [{"message": {"role": "assistant", "content": "edited"}}]}),
    }).await;
    assert_eq!(seen[0].path, "/chat/completions");
    assert_eq!(seen[0].headers["authorization"], "Bearer key-123");
    assert!(events.iter().any(|e| matches!(e, agent::Event::Edit(agent::Edit::UpsertRequest { request, .. }) if request.method == "POST")), "{events:?}");
}

#[tokio::test]
async fn mcp_stdio_lists_masks_and_persists() {
    let mut r = request("secretive", "http://localhost/");
    r.auth = Auth::Bearer { token: "tok-very-secret".into() };
    r.headers = vec![KeyValue::new("Authorization", "Basic abcdef")];
    let c = collection(vec![r]);
    let dir = std::env::temp_dir().join(format!("packet-mcp-{}", new_id()));
    std::fs::create_dir_all(&dir).unwrap();
    let store = Store { root: dir.clone() };
    let ws = Workspace { collections: vec![c.clone()], ..Default::default() };
    let input = [
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18"}}),
        json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
        json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}),
        json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"read_request","arguments":{"id":"secretive"}}}),
        json!({"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"create_request","arguments":{"collection":"C","name":"new","url":"http://localhost/n?a=1"}}}),
    ].map(|v| v.to_string()).join("\n") + "\n";
    let mut out = vec![];
    mcp_server::serve(engine(), store, ws, input.as_bytes(), &mut out).await.unwrap();
    let text = String::from_utf8(out).unwrap();
    let replies: Vec<Value> = text.lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    assert_eq!(replies.len(), 4);
    assert_eq!(replies[0]["result"]["serverInfo"]["name"], "packet");
    assert!(replies[1]["result"]["tools"].as_array().unwrap().len() >= 8);
    assert!(!text.contains("tok-very-secret") && !text.contains("Basic abcdef"), "{text}");
    assert_eq!(replies[3]["result"]["isError"], false, "{text}");
    let saved = std::fs::read_to_string(dir.join("collections").join(format!("{}.json", c.id))).unwrap();
    assert!(saved.contains("\"new\""), "{saved}");
    let _ = std::fs::remove_dir_all(dir);
}

async fn post(addr: std::net::SocketAddr, host: &str, body: Value) -> (String, Value) {
    let body = body.to_string();
    let mut s = tokio::net::TcpStream::connect(addr).await.unwrap();
    s.write_all(format!("POST /mcp HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}", body.len()).as_bytes()).await.unwrap();
    let mut out = String::new();
    s.read_to_string(&mut out).await.unwrap();
    let json = out.split_once("\r\n\r\n").and_then(|(_, b)| serde_json::from_str(b).ok()).unwrap_or(Value::Null);
    (out, json)
}
fn call(name: &str, args: Value) -> Value { json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":name,"arguments":args}}) }

#[tokio::test]
async fn mcp_http_serves_collection_and_toolset() {
    let (base, seen) = server(|_| None).await;
    let mut r = request("Delete User", &format!("{base}/users/:id"));
    r.method = "DELETE".into();
    let c = collection(vec![r]);
    let cancel = CancellationToken::new();
    let source = mcp_http::Source::Collection { collection: Box::new(c.clone()), exclude: vec![], names: Default::default() };
    let (addr, log) = mcp_http::serve(engine(), workspace(&c), source, Default::default(), cancel.clone()).await.unwrap();
    let host = addr.to_string();
    let (_, list) = post(addr, &host, json!({"jsonrpc":"2.0","id":1,"method":"tools/list"})).await;
    let tool = &list["result"]["tools"][0];
    assert_eq!((tool["name"].as_str(), tool["annotations"]["destructiveHint"].as_bool()), (Some("delete_user"), Some(true)));
    assert_eq!(tool["inputSchema"]["required"][0], "id");
    let (_, out) = post(addr, &host, call("delete_user", json!({"id": "{{secret}}9"}))).await;
    assert_eq!(out["result"]["isError"], false, "{out}");
    assert!(seen.lock()[0].path.ends_with("9") && seen.lock()[0].method == "DELETE");
    assert_eq!(log.lock().len(), 1);
    assert!(post(addr, "evil.test", json!({})).await.0.starts_with("HTTP/1.1 403"));

    let tool = |name: &str, implementation| mcp_http::UserTool { name: name.into(), description: "d".into(), input_schema: json!({"type": "object"}), implementation };
    let source = mcp_http::Source::Toolset(vec![
        tool("fixed", mcp_http::Implementation::Static("hello".into())),
        tool("add", mcp_http::Implementation::Script("return {sum: input.a + input.b};".into())),
    ]);
    let (addr, _) = mcp_http::serve(engine(), Arc::new(Workspace::default()), source, Default::default(), cancel.clone()).await.unwrap();
    let host = addr.to_string();
    assert_eq!(post(addr, &host, call("fixed", json!({}))).await.1["result"]["content"][0]["text"], "hello");
    let (_, out) = post(addr, &host, call("add", json!({"a": 2, "b": 3}))).await;
    assert_eq!(out["result"]["content"][0]["text"], "{\"sum\":5}", "{out}");
    cancel.cancel();
}
