use super::transport::split_command;
use super::*;
use crate::{Session, connect};
use ::http::{Request as HttpRequest, Response, header};
use http_body_util::{BodyExt, Full, StreamBody, combinators::BoxBody};
use hyper::body::{Bytes, Frame, Incoming as Body};
use std::convert::Infallible;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};

fn respond(req: &Value) -> Option<Value> {
    let id = req.get("id")?;
    let method = req["method"].as_str()?;
    let result = match method {
        "initialize" => json!({ "protocolVersion": PROTOCOL_VERSION, "serverInfo": { "name": "fake", "version": "1" }, "capabilities": { "tools": {}, "prompts": {} } }),
        "tools/list" if req["params"]["cursor"].is_null() => json!({ "tools": [{ "name": "a" }], "nextCursor": "2" }),
        "tools/list" => json!({ "tools": [{ "name": "b" }] }),
        "prompts/list" => json!({ "prompts": [] }),
        "tools/call" => json!({ "content": [{ "type": "text", "text": req["params"]["name"] }] }),
        _ => return Some(json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32601, "message": "nope" } })),
    };
    Some(json!({ "jsonrpc": "2.0", "id": id, "result": result }))
}

type Out = Response<BoxBody<Bytes, Infallible>>;
fn full(status: u16, content_type: &str, body: String) -> Out {
    Response::builder().status(status).header(header::CONTENT_TYPE, content_type).header("mcp-session-id", "s1").body(Full::new(Bytes::from(body)).boxed()).unwrap()
}

#[derive(Default)]
struct State { events: parking_lot::Mutex<Option<UnboundedSender<String>>>, deleted: parking_lot::Mutex<bool> }

async fn route(state: Arc<State>, req: HttpRequest<Body>) -> Result<Out, Infallible> {
    let (parts, body) = req.into_parts();
    let body = body.collect().await.unwrap().to_bytes();
    let json: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    assert_eq!(parts.headers["authorization"], "Bearer k");
    Ok(match (parts.method.as_str(), parts.uri.path()) {
        ("POST", "/mcp") => {
            if json["method"] != "initialize" {
                assert_eq!(parts.headers["mcp-session-id"], "s1");
                assert_eq!(parts.headers["mcp-protocol-version"], PROTOCOL_VERSION);
            }
            match respond(&json) {
                // tools/call answers as an event stream
                Some(r) if json["method"] == "tools/call" => full(200, "text/event-stream", format!("event: message\ndata: {}\n\nevent: message\ndata: {r}\n\n", json!({"jsonrpc":"2.0","method":"notifications/progress","params":{"progress":1}}))),
                Some(r) => full(200, "application/json", r.to_string()),
                None => full(202, "text/plain", String::new()),
            }
        }
        ("GET", "/mcp") => full(405, "text/plain", String::new()),
        ("DELETE", "/mcp") => { *state.deleted.lock() = true; full(200, "text/plain", String::new()) }
        ("GET", "/sse") => {
            let (tx, rx) = unbounded_channel::<String>();
            tx.send("event: endpoint\ndata: /messages?s=1\n\n".into()).unwrap();
            *state.events.lock() = Some(tx);
            let stream = futures_util::stream::unfold(rx, |mut rx| async move { rx.recv().await.map(|s| (Ok::<_, Infallible>(Frame::data(Bytes::from(s))), rx)) });
            Response::builder().header(header::CONTENT_TYPE, "text/event-stream").body(BodyExt::boxed(StreamBody::new(stream))).unwrap()
        }
        ("POST", "/messages") => {
            if let (Some(r), Some(tx)) = (respond(&json), state.events.lock().as_ref()) {
                let _ = tx.send(format!("event: message\ndata: {r}\n\n"));
            }
            full(202, "text/plain", String::new())
        }
        _ => full(404, "text/plain", "missing".into()),
    })
}

async fn serve() -> (String, Arc<State>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let state = Arc::new(State::default());
    let s = state.clone();
    tokio::spawn(async move {
        while let Ok((tcp, _)) = listener.accept().await {
            let s = s.clone();
            tokio::spawn(async move {
                let service = hyper::service::service_fn(move |r| route(s.clone(), r));
                let _ = hyper::server::conn::http1::Builder::new().serve_connection(hyper_util::rt::TokioIo::new(tcp), service).await;
            });
        }
    });
    (url, state)
}

fn open_session(url: &str, transport: McpTransport, command: &str, method: &str, arguments: &str) -> Session {
    let req = Request {
        url: url.into(), auth: Auth::Bearer { token: "k".into() },
        protocol: Protocol::Mcp { transport, command: command.into(), method: method.into(), arguments: arguments.into() },
        ..Default::default()
    };
    connect(req, Default::default(), Arc::new(AppSettings::default()), None).unwrap()
}

async fn until(s: &mut Session, events: &mut Vec<SessionEvent>, stop: impl Fn(&SessionEvent) -> bool) {
    loop {
        let e = tokio::time::timeout(Duration::from_secs(10), s.rx.recv()).await.unwrap_or_else(|_| panic!("timeout: {events:?}")).expect("session ended");
        let done = stop(&e);
        events.push(e);
        if done { return; }
    }
}
fn got(label: &'static str, needle: &'static str) -> impl Fn(&SessionEvent) -> bool {
    move |e| matches!(e, SessionEvent::Received(m) if m.label == label && m.text.contains(needle))
}
fn closed(e: &SessionEvent) -> bool { matches!(e, SessionEvent::Closed { .. }) }

async fn exercise(mut s: Session) -> Vec<SessionEvent> {
    let mut events = vec![];
    until(&mut s, &mut events, got("tools/call", "a")).await;
    assert!(events.iter().any(got("tools/list", "\"b\"")), "{events:?}");
    assert!(events.iter().any(got("prompts/list", "prompts")));
    assert!(!events.iter().any(|e| matches!(e, SessionEvent::Received(m) if m.label == "resources/list")));
    s.tx.send(SessionCmd::Send { label: "bogus/method".into(), text: String::new(), binary: None }).unwrap();
    until(&mut s, &mut events, got("bogus/method", "nope")).await;
    s.tx.send(SessionCmd::Close).unwrap();
    until(&mut s, &mut events, closed).await;
    events
}

#[tokio::test]
async fn streamable_http() {
    let (url, state) = serve().await;
    let events = exercise(open_session(&format!("{url}/mcp"), McpTransport::Http, "", "tools/call", r#"{"name":"a"}"#)).await;
    assert!(events.iter().any(got("notifications/progress", "1")), "{events:?}");
    assert!(*state.deleted.lock(), "session not terminated");
}

#[tokio::test]
async fn http_sse() {
    let (url, _) = serve().await;
    exercise(open_session(&format!("{url}/sse"), McpTransport::Sse, "", "tools/call", r#"{"name":"a"}"#)).await;
}

#[tokio::test]
async fn http_errors_are_reported() {
    let (url, _) = serve().await;
    let mut s = open_session(&format!("{url}/nothing"), McpTransport::Http, "", "", "");
    let mut events = vec![];
    until(&mut s, &mut events, closed).await;
    assert!(events.iter().any(|e| matches!(e, SessionEvent::Error(m) if m.contains("404"))), "{events:?}");
}

#[cfg(unix)]
#[tokio::test]
async fn stdio_script() {
    // replies by request order: initialize, initialized, tools/list, call, bogus
    let script = r#"
while IFS= read -r line; do
  id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
  case "$line" in
    *'"method":"initialize"'*) echo "starting $GREETING" >&2
      printf '{"jsonrpc":"2.0","id":%s,"result":{"protocolVersion":"2025-06-18","capabilities":{"tools":{},"prompts":{}},"serverInfo":{"name":"sh","version":"1"}}}\n' "$id" ;;
    *'"method":"tools/list"'*) printf '{"jsonrpc":"2.0","id":%s,"result":{"tools":[{"name":"b"}]}}\n' "$id" ;;
    *'"method":"prompts/list"'*) printf '{"jsonrpc":"2.0","id":%s,"result":{"prompts":[]}}\n' "$id" ;;
    *'"method":"tools/call"'*) printf '{"jsonrpc":"2.0","id":%s,"result":{"content":"a"}}\n' "$id" ;;
    *'"method":"bogus/method"'*) printf '{"jsonrpc":"2.0","id":%s,"error":{"code":-32601,"message":"nope"}}\n' "$id" ;;
  esac
done
"#;
    let path = std::env::temp_dir().join(format!("packet-mcp-{}.sh", uuid::Uuid::new_v4()));
    std::fs::write(&path, script).unwrap();
    let command = format!("GREETING=hello /bin/sh '{}'", path.display());
    let events = exercise(open_session("", McpTransport::Stdio, &command, "tools/call", "{}")).await;
    assert!(events.iter().any(|e| matches!(e, SessionEvent::Info(s) if s.contains("starting hello"))), "{events:?}");
    let _ = std::fs::remove_file(path);
}

#[test]
fn command_splitting() {
    assert_eq!(split_command(r#"A=1 npx -y "my server" '--x=a b' """#).unwrap(), ["A=1", "npx", "-y", "my server", "--x=a b", ""]);
    assert!(split_command("a 'b").is_err());
}
