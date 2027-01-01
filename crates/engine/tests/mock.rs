mod common;
use common::*;
use packet_core::{store::Workspace, *};
use packet_engine::mock::{self, Definition, Hit, ManualRoute, Source};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};
use tokio_util::sync::CancellationToken;

async fn call(addr: std::net::SocketAddr, method: &str, path: &str, body: &str, extra: &str) -> (u16, String) {
    let mut s = tokio::net::TcpStream::connect(addr).await.unwrap();
    s.write_all(format!("{method} {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\nContent-Length: {}\r\n{extra}\r\n{body}", body.len()).as_bytes()).await.unwrap();
    let mut out = String::new();
    s.read_to_string(&mut out).await.unwrap();
    (out[9..12].parse().unwrap(), out.split_once("\r\n\r\n").unwrap().1.to_owned())
}
fn rule(target: &str, key: &str, op: &str, value: &str) -> MockRule { MockRule { target: target.into(), key: key.into(), op: op.into(), value: value.into() } }
fn reply(name: &str, status: u16, rules: Vec<MockRule>, any: bool) -> Example { Example { name: name.into(), status, body: name.into(), rules, rules_any: any, ..Default::default() } }
async fn trace(rx: &mut UnboundedReceiver<Hit>) -> String { rx.recv().await.unwrap().trace.join("\n") }

#[tokio::test]
async fn rules_choose_responses_and_explain_why() {
    let dir = std::env::temp_dir().join(format!("packet-mock-{}", new_id()));
    std::fs::create_dir_all(&dir).unwrap();
    let responses = vec![
        reply("plain", 200, vec![], false),
        reply("admin", 201, vec![rule("header", "X-Role", "equals", "admin"), rule("query", "v", "not_equals", "1")], false),
        reply("big", 202, vec![rule("body", "order.total", "matches", "^[0-9]{3,}$"), rule("path", "id", "equals", "vip")], true),
        reply("tagged", 203, vec![rule("body", "$.tags", "contains", "red"), rule("header", "x-trace", "exists", "")], false),
        reply("broken", 500, vec![rule("header", "x-role", "matches", "(")], false),
    ];
    let d = Definition { name: "orders".into(), port: 0, source: Source::Routes { routes: vec![
        ManualRoute { method: "POST".into(), path: "/orders/{id}".into(), responses },
        ManualRoute { method: "GET".into(), path: "orders/:id".into(), responses: vec![Example { name: "echo".into(), status: 200, body: "id={{id}}".into(), ..Default::default() }] },
    ] }, ..Default::default() };
    mock::save(&dir, std::slice::from_ref(&d)).unwrap();
    let loaded = mock::load(&dir).unwrap();
    assert_eq!((loaded.len(), loaded[0].name.as_str()), (1, "orders"));

    let (tx, mut rx) = unbounded_channel();
    let cancel = CancellationToken::new();
    let addr = mock::start_definition(&loaded[0], &dir, &Workspace::default(), tx, cancel.clone()).await.unwrap();
    assert!(addr.ip().is_loopback());

    assert_eq!(call(addr, "POST", "/orders/7", "{}", "").await, (200, "plain".into()));
    let t = trace(&mut rx).await;
    assert!(t.starts_with("chose POST /orders/{id} \"plain\" (200)") && t.contains("\"admin\" (201): rule header X-Role equals \"admin\" not met"), "{t}");
    assert!(t.contains("invalid or oversized regular expression"), "{t}");

    assert_eq!(call(addr, "POST", "/orders/7?v=2", "{}", "x-role: admin\r\n").await.1, "admin");
    assert!(trace(&mut rx).await.contains("its rules are met"));
    assert_eq!(call(addr, "POST", "/orders/7?v=1", "{}", "x-role: admin\r\n").await.1, "plain");
    assert_eq!(call(addr, "POST", "/orders/7", r#"{"order":{"total":1200}}"#, "").await.1, "big");
    assert_eq!(call(addr, "POST", "/orders/vip", "not json", "").await.1, "big");
    assert_eq!(call(addr, "POST", "/orders/7", r#"{"tags":["red"]}"#, "x-trace: 1\r\n").await.1, "tagged");
    assert_eq!(call(addr, "GET", "/orders/42", "", "").await.1, "id=42");

    while rx.try_recv().is_ok() {}
    assert_eq!(call(addr, "DELETE", "/orders/42", "", "").await.0, 404);
    assert!(trace(&mut rx).await.contains("the method is GET"));
    assert_eq!(call(addr, "GET", "/nothing", "", "").await.0, 404);
    assert!(trace(&mut rx).await.contains("no route has this path"));
    cancel.cancel();
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn mock_from_an_openapi_file_and_from_a_collection() {
    let dir = std::env::temp_dir().join(format!("packet-mock-{}", new_id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("api.yaml"), "openapi: 3.0.0\ninfo: {title: Pets, version: '1'}\nservers: [{url: 'https://example.com/v1'}]\npaths:\n  /pets/{petId}:\n    get:\n      responses:\n        '200':\n          description: found\n          content:\n            application/json:\n              schema: {type: object, properties: {name: {type: string, example: Rex}}}\n        default: {description: other}\n").unwrap();
    let d = Definition { port: 0, source: Source::OpenApi { path: "api.yaml".into() }, ..Default::default() };
    let (tx, _rx) = unbounded_channel();
    let cancel = CancellationToken::new();
    let addr = mock::start_definition(&d, &dir, &Workspace::default(), tx.clone(), cancel.clone()).await.unwrap();
    for path in ["/v1/pets/3", "/pets/3"] {
        let (status, body) = call(addr, "GET", path, "", "").await;
        assert!(status == 200 && body.contains("Rex"), "{path} {status} {body}");
    }
    assert_eq!(call(addr, "POST", "/pets/3", "", "").await.0, 404);

    let mut r = request("a", "{{base}}/x");
    r.examples.push(reply("ok", 200, vec![], false));
    let c = collection(vec![r]);
    let ws = Workspace { collections: vec![c.clone()], ..Default::default() };
    let by_id = Definition { port: 0, source: Source::Collection { id: c.id.clone() }, ..Default::default() };
    let addr = mock::start_definition(&by_id, &dir, &ws, tx.clone(), cancel.clone()).await.unwrap();
    assert_eq!(call(addr, "GET", "/x", "", "").await.1, "ok");

    let gone = Definition { source: Source::Collection { id: "nope".into() }, ..Default::default() };
    assert!(mock::start_definition(&gone, &dir, &ws, tx.clone(), cancel.clone()).await.unwrap_err().to_string().contains("no longer exists"));
    assert!(mock::start_definition(&Definition::default(), &dir, &ws, tx, cancel.clone()).await.is_err());
    std::fs::write(dir.join("mock-servers.json"), "{").unwrap();
    assert!(mock::load(&dir).unwrap_err().to_string().contains("damaged"));
    cancel.cancel();
    let _ = std::fs::remove_dir_all(dir);
}
