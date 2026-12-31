//! Headless tests: the protocol pages drive real sessions against in-process servers.
use super::*;
use crate::{demo, theme, views};
use packet_core::store::Store;
use bytes::Bytes;
use futures_util::{SinkExt, StreamExt};
use http_body_util::{BodyExt, Full, StreamBody, combinators::BoxBody};
use std::convert::Infallible;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio_tungstenite::tungstenite::Message;

struct Harness { app: AppState, ctx: egui::Context, rt: tokio::runtime::Runtime, dir: std::path::PathBuf, nodes: Vec<(String, egui::Rect)> }
impl Drop for Harness { fn drop(&mut self) { let _ = std::fs::remove_dir_all(&self.dir); } }

impl Harness {
    fn new() -> Self {
        let dir = std::env::temp_dir().join(format!("packet-stream-{}", new_id()));
        std::fs::create_dir_all(&dir).unwrap();
        let rt = tokio::runtime::Runtime::new().unwrap();
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let app = AppState::new(Store { root: dir.clone() }, demo::workspace(), AppSettings::default(), rt.handle().clone(), ctx.clone(), false);
        Self { app, ctx, rt, dir, nodes: vec![] }
    }
    fn frame(&mut self, events: Vec<egui::Event>) {
        let input = egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(Default::default(), egui::vec2(1440.0, 900.0))), events, focused: true, ..Default::default() };
        self.app.drain();
        self.app.apply_theme(&self.ctx);
        let app = &mut self.app;
        let mut out = self.ctx.run_ui(input, |ui| views::root(ui, app));
        out.textures_delta.clear();
        if let Some(update) = out.platform_output.accesskit_update {
            self.nodes = update.nodes.iter().filter_map(|(_, n)| {
                let b = n.bounds()?;
                let label = n.label().or_else(|| n.value())?.to_string();
                Some((label, egui::Rect::from_min_max(egui::pos2(b.x0 as f32, b.y0 as f32), egui::pos2(b.x1 as f32, b.y1 as f32))))
            }).collect();
        }
    }
    fn frames(&mut self) { for _ in 0..3 { self.frame(vec![]); } }
    fn has(&self, label: &str) -> bool { self.nodes.iter().any(|n| n.0 == label) }
    /// A real pointer click on the widget with this label.
    fn click(&mut self, label: &str) {
        self.frames();
        let at = self.nodes.iter().find(|n| n.0 == label).unwrap_or_else(|| panic!("no widget {label:?} in {:?}", self.nodes.iter().map(|n| &n.0).collect::<Vec<_>>())).1.center();
        let button = |pressed| egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() };
        self.frame(vec![egui::Event::PointerMoved(at)]);
        self.frame(vec![button(true)]);
        self.frame(vec![button(false)]);
        self.frames();
    }
    fn wait(&mut self, what: &str, done: impl Fn(&AppState) -> bool) {
        let start = Instant::now();
        while !done(&self.app) {
            assert!(start.elapsed() < Duration::from_secs(10), "timed out waiting for {what}: {:?}", self.app.stream.pages.values().flat_map(|p| p.log.entries.iter()).collect::<Vec<_>>());
            std::thread::sleep(Duration::from_millis(10));
            self.frame(vec![]);
        }
        self.frames();
    }
    fn open(&mut self, url: &str, protocol: Protocol, edit: impl FnOnce(&mut Request)) -> u64 {
        let mut r = Request { url: url.into(), protocol, method: String::new(), ..Default::default() };
        edit(&mut r);
        let tab = self.app.new_request(r);
        self.frames();
        tab
    }
    fn listen(&self) -> (TcpListener, u16) {
        let l = self.rt.block_on(TcpListener::bind("127.0.0.1:0")).unwrap();
        let port = l.local_addr().unwrap().port();
        (l, port)
    }
}

fn page(app: &AppState) -> &Page { app.stream.pages.values().next().expect("no page") }
fn got(app: &AppState, kind: messages::Kind, needle: &str) -> bool {
    app.stream.pages.values().any(|p| p.log.entries.iter().any(|e| e.kind == kind && (e.text.contains(needle) || e.label.contains(needle))))
}
use messages::Kind;

fn protocol(name: &str) -> Protocol { crate::state::protocols().into_iter().find(|p| p.0 == name).unwrap().1 }

#[test]
fn websocket_connect_send_disconnect_and_tab_close() {
    let mut h = Harness::new();
    let (l, port) = h.listen();
    let (gone, closed) = std::sync::mpsc::channel();
    h.rt.spawn(async move {
        while let Ok((tcp, _)) = l.accept().await {
            let gone = gone.clone();
            tokio::spawn(async move {
                let mut ws = tokio_tungstenite::accept_async(tcp).await.unwrap();
                while let Some(Ok(m)) = ws.next().await { if m.is_text() || m.is_binary() { let _ = ws.send(m).await; } }
                let _ = gone.send(());
            });
        }
    });
    h.app.ws.environments[0].variables.push(Variable { key: "who".into(), value: "ada".into(), ..Default::default() });
    let tab = h.open(&format!("ws://127.0.0.1:{port}"), protocol("WebSocket"), |r| {
        r.protocol = Protocol::WebSocket { message: "hello {{who}}".into(), subprotocols: String::new() };
    });
    h.click("Connect");
    h.wait("connection", |a| page(a).open());
    h.click("Send");
    h.wait("echo", |a| got(a, Kind::Received, "hello ada"));
    assert!(got(&h.app, Kind::Sent, "hello ada"));
    // Expanding a row and exporting keeps the text.
    assert!(page(&h.app).log.export_json().contains("hello ada"));
    h.click("Disconnect");
    h.wait("close", |a| matches!(page(a).status, Status::Closed { .. }) && !page(a).live());
    closed.recv_timeout(Duration::from_secs(5)).unwrap();

    h.click("Connect");
    h.wait("reconnection", |a| page(a).open());
    h.app.close_tab(tab, true);
    assert!(h.app.stream.pages.is_empty());
    closed.recv_timeout(Duration::from_secs(5)).expect("closing the tab must close the socket");
}

#[test]
fn socketio_emits_ordered_arguments() {
    let mut h = Harness::new();
    let (l, port) = h.listen();
    h.rt.spawn(async move {
        let (tcp, _) = l.accept().await.unwrap();
        let mut ws = tokio_tungstenite::accept_async(tcp).await.unwrap();
        ws.send(Message::Text(r#"0{"sid":"s","pingInterval":25000,"pingTimeout":20000}"#.into())).await.unwrap();
        while let Some(Ok(Message::Text(t))) = ws.next().await {
            if t.starts_with("40") { ws.send(Message::Text(r#"40{"sid":"n"}"#.into())).await.unwrap(); }
            else if let Some(rest) = t.strip_prefix("42") { ws.send(Message::Text(format!("42{rest}").into())).await.unwrap(); }
        }
    });
    h.open(&format!("http://127.0.0.1:{port}"), protocol("Socket.IO"), |r| {
        r.options.insert("sio.args".into(), r#"[{"kind":"text","value":"lobby"},{"kind":"json","value":"{\"n\":1}"}]"#.into());
    });
    h.click("Connect");
    h.wait("connection", |a| page(a).open());
    h.click("Emit");
    h.wait("echo", |a| got(a, Kind::Received, r#"["lobby",{"n":1}]"#));
}

#[test]
fn socketio_argument_encoding() {
    let arg = |kind: &str, value: &str| socketio::Arg { kind: kind.into(), value: value.into() };
    let (text, binary) = socketio::encode(&[arg("text", "a"), arg("json", "2"), arg("hex", "00ff")]).unwrap();
    assert_eq!((text.as_str(), binary), (r#"["a",2]"#, Some(vec![0, 255])));
    assert!(socketio::encode(&[arg("hex", "00"), arg("text", "after")]).is_err());
    assert!(socketio::encode(&[arg("json", "{")]).is_err());
}

type Body_ = BoxBody<Bytes, Infallible>;

/// Cleartext HTTP/2 server answering every call with one `Res{greeting}` message.
async fn grpc_server(l: TcpListener) {
    while let Ok((tcp, _)) = l.accept().await {
        tokio::spawn(async move {
            let service = hyper::service::service_fn(|req: hyper::Request<hyper::body::Incoming>| async move {
                let _ = req.into_body().collect().await;
                let text = b"hi ada";
                let mut msg = vec![0x0a, text.len() as u8];
                msg.extend_from_slice(text);
                let mut frame = vec![0, 0, 0, 0, msg.len() as u8];
                frame.extend(msg);
                let mut trailers = hyper::HeaderMap::new();
                trailers.insert("grpc-status", "0".parse().unwrap());
                let frames = [Ok::<_, Infallible>(hyper::body::Frame::data(Bytes::from(frame))), Ok(hyper::body::Frame::trailers(trailers))];
                let body: Body_ = BodyExt::boxed(StreamBody::new(futures_util::stream::iter(frames)));
                Ok::<_, Infallible>(hyper::Response::builder().header("content-type", "application/grpc").body(body).unwrap())
            });
            let _ = hyper::server::conn::http2::Builder::new(hyper_util::rt::TokioExecutor::new()).serve_connection(hyper_util::rt::TokioIo::new(tcp), service).await;
        });
    }
}

#[test]
fn grpc_loads_methods_from_proto_and_invokes() {
    let mut h = Harness::new();
    let (l, port) = h.listen();
    h.rt.spawn(grpc_server(l));
    let proto = h.dir.join("greet.proto");
    std::fs::write(&proto, "syntax = \"proto3\";\npackage t;\nmessage Req { string name = 1; }\nmessage Res { string greeting = 1; }\nservice G { rpc Hello(Req) returns (Res); rpc Chat(stream Req) returns (stream Res); }\n").unwrap();
    h.open(&format!("127.0.0.1:{port}"), protocol("gRPC"), |r| {
        if let Protocol::Grpc { proto_files, use_reflection, .. } = &mut r.protocol {
            *proto_files = vec![proto.display().to_string()];
            *use_reflection = false;
        }
    });
    h.click("Load methods");
    h.wait("methods", |a| page(a).grpc.methods.len() == 2);
    h.click("Select a method  ▾");
    h.click("t.G/Hello   Unary");
    let TabKind::Request(r) = &h.app.tabs[h.app.active].kind else { panic!() };
    let Protocol::Grpc { method, message, .. } = &r.draft.protocol else { panic!() };
    assert_eq!(method, "t.G/Hello");
    assert!(message.contains("\"name\""), "sample message: {message}");
    h.click("Invoke");
    h.wait("reply", |a| got(a, Kind::Received, "hi ada"));
    h.wait("status", |a| matches!(&page(a).status, Status::Closed { reason, .. } if reason.starts_with("OK")));
}

/// MQTT 5 broker: acknowledges, echoes publishes and reports the CONNECT bytes.
async fn mqtt_broker(l: TcpListener, connect: std::sync::mpsc::Sender<Vec<u8>>) {
    let (mut tcp, _) = l.accept().await.unwrap();
    let mut buf = vec![0u8; 4096];
    loop {
        let Ok(n) = tcp.read(&mut buf).await else { return };
        if n == 0 { return; }
        let mut rest = &buf[..n];
        while rest.len() >= 2 {
            let len = rest[1] as usize; // test packets stay below 128 bytes
            let (packet, tail) = rest.split_at(2 + len);
            rest = tail;
            match packet[0] >> 4 {
                1 => { let _ = connect.send(packet.to_vec()); tcp.write_all(&[0x20, 3, 0, 0, 0]).await.unwrap(); }
                3 => tcp.write_all(packet).await.unwrap(),
                8 => tcp.write_all(&[0x90, 4, packet[2], packet[3], 0, 0]).await.unwrap(),
                14 => return,
                _ => {}
            }
        }
    }
}

#[test]
fn mqtt_subscribes_publishes_and_keeps_basic_auth() {
    let mut h = Harness::new();
    let (l, port) = h.listen();
    let (tx, connect) = std::sync::mpsc::channel();
    h.rt.spawn(mqtt_broker(l, tx));
    h.open(&format!("mqtt://127.0.0.1:{port}"), protocol("MQTT"), |r| {
        r.auth = Auth::Basic { username: "ada".into(), password: "s3cret".into() };
        if let Protocol::Mqtt { topics, publish_topic, message, .. } = &mut r.protocol {
            *topics = vec![MqttTopic { topic: "a/#".into(), qos: 0, subscribed: true }];
            *publish_topic = "a/b".into();
            *message = "21.5".into();
        }
    });
    h.click("Connect");
    h.wait("subscription", |a| got(a, Kind::Info, "subscribed to a/#"));
    let hello = connect.recv_timeout(Duration::from_secs(5)).unwrap();
    assert!(hello.windows(6).any(|w| w == b"s3cret"), "password must reach CONNECT");
    h.click("Publish");
    h.wait("publish", |a| got(a, Kind::Received, "21.5") && got(a, Kind::Sent, "21.5"));
    h.click("Disconnect");
    h.wait("close", |a| !page(a).live());
}

#[test]
fn kafka_reports_an_unreachable_broker() {
    let mut h = Harness::new();
    let (l, port) = h.listen();
    drop(l);
    h.open("", protocol("Kafka"), |r| {
        r.options.insert("handshake_timeout_ms".into(), "700".into());
        if let Protocol::Kafka { brokers, topic, .. } = &mut r.protocol { *brokers = format!("127.0.0.1:{port}"); *topic = "t".into(); }
    });
    h.click("Connect");
    h.wait("error", |a| !page(a).live() && page(a).error.as_deref().is_some_and(|e| e.contains("Kafka")));
}

const MCP_SERVER: &str = r#"#!/bin/sh
while read -r line; do
  id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
  case "$line" in
    *'"method":"initialize"'*) echo "{\"jsonrpc\":\"2.0\",\"id\":$id,\"result\":{\"protocolVersion\":\"2025-06-18\",\"serverInfo\":{\"name\":\"sh\",\"version\":\"1\"},\"capabilities\":{\"tools\":{}}}}" ;;
    *'"method":"tools/list"'*) echo "{\"jsonrpc\":\"2.0\",\"id\":$id,\"result\":{\"tools\":[{\"name\":\"greet\",\"inputSchema\":{\"type\":\"object\",\"properties\":{\"who\":{\"type\":\"string\",\"default\":\"ada\"}},\"required\":[\"who\"]}}]}}" ;;
    *'"method":"tools/call"'*) call=$id
      echo '{"jsonrpc":"2.0","id":"q1","method":"elicitation/create","params":{"message":"Sure?","requestedSchema":{"type":"object","properties":{"ok":{"type":"boolean","default":true}},"required":["ok"]}}}' ;;
    *'"action":"accept"'*) echo "{\"jsonrpc\":\"2.0\",\"id\":$call,\"result\":{\"content\":[{\"type\":\"text\",\"text\":\"greeted\"}]}}" ;;
  esac
done
"#;

#[test]
fn mcp_lists_tools_calls_one_and_answers_elicitation() {
    let mut h = Harness::new();
    let script = h.dir.join("server.sh");
    std::fs::write(&script, MCP_SERVER).unwrap();
    h.open("", protocol("MCP"), |r| {
        r.protocol = Protocol::Mcp { transport: McpTransport::Stdio, command: format!("sh '{}'", script.display()), method: String::new(), arguments: String::new() };
    });
    h.click("Connect");
    h.wait("tools", |a| page(a).mcp.tools.len() == 1);
    h.click("Call tool");
    h.wait("elicitation", |a| page(a).mcp.pending.len() == 1 && page(a).sec == Sec::Requests);
    h.click("Reply");
    h.wait("result", |a| got(a, Kind::Received, "greeted"));
    assert!(page(&h.app).mcp.pending.is_empty());
}

#[test]
fn mcp_schema_arguments_are_typed() {
    let schema = serde_json::json!({ "type": "object", "properties": { "n": { "type": "integer" }, "f": { "type": "boolean" }, "tags": { "type": "array" }, "s": { "type": "string" } }, "required": ["n"] });
    let values = [("n", "3"), ("f", "true"), ("tags", "[1]"), ("s", "")];
    let value = |k: &str| values.iter().find(|v| v.0 == k).map(|v| v.1.to_string()).unwrap_or_default();
    assert_eq!(mcp::arguments(&schema, value).unwrap(), serde_json::json!({ "n": 3, "f": true, "tags": [1] }));
    assert!(mcp::arguments(&schema, |_| String::new()).is_err());
    assert!(mcp::arguments(&schema, |_| "x".into()).is_err());
}

#[test]
fn ai_request_streams_a_reply_with_usage() {
    let mut h = Harness::new();
    let (l, port) = h.listen();
    h.rt.spawn(async move {
        while let Ok((tcp, _)) = l.accept().await {
            tokio::spawn(async move {
                let service = hyper::service::service_fn(|req: hyper::Request<hyper::body::Incoming>| async move {
                    assert_eq!(req.headers()["x-api-key"], "k");
                    let _ = req.into_body().collect().await;
                    let events = [
                        r#"{"type":"message_start","message":{"usage":{"input_tokens":7}}}"#,
                        r#"{"type":"content_block_delta","delta":{"type":"text_delta","text":"**Hel"}}"#,
                        r#"{"type":"content_block_delta","delta":{"type":"text_delta","text":"lo**"}}"#,
                        r#"{"type":"message_delta","delta":{"stop_reason":"end_turn"},"usage":{"output_tokens":3}}"#,
                        r#"{"type":"message_stop"}"#,
                    ];
                    let body: String = events.iter().map(|e| format!("data: {e}\n\n")).collect();
                    let body: Body_ = BodyExt::boxed(Full::new(Bytes::from(body)));
                    Ok::<_, Infallible>(hyper::Response::builder().header("content-type", "text/event-stream").body(body).unwrap())
                });
                let _ = hyper::server::conn::http1::Builder::new().serve_connection(hyper_util::rt::TokioIo::new(tcp), service).await;
            });
        }
    });
    h.open(&format!("http://127.0.0.1:{port}"), protocol("AI request"), |r| {
        r.headers = vec![KeyValue::new("x-api-key", "k")];
        if let Protocol::Ai { prompt, .. } = &mut r.protocol { *prompt = "Say hello".into(); }
    });
    h.click("Send");
    h.wait("reply", |a| page(a).ai.turns.last().is_some_and(|t| t.done));
    let turn = &page(&h.app).ai.turns[0];
    assert_eq!((turn.reply.as_str(), turn.error.as_deref()), ("**Hello**", None));
    assert!(turn.usage.iter().any(|m| m.key == "output_tokens" && m.value == "3"));
    h.click("End chat");
    h.wait("close", |a| !page(a).live());
}

#[test]
fn graphql_explorer_builds_and_subscribes() {
    let mut h = Harness::new();
    let (l, port) = h.listen();
    h.rt.spawn(async move {
        let (tcp, _) = l.accept().await.unwrap();
        #[allow(clippy::result_large_err)]
        let choose = |_: &tokio_tungstenite::tungstenite::handshake::server::Request, mut r: tokio_tungstenite::tungstenite::handshake::server::Response| {
            r.headers_mut().insert("sec-websocket-protocol", "graphql-transport-ws".parse().unwrap());
            Ok(r)
        };
        let mut ws = tokio_tungstenite::accept_hdr_async(tcp, choose).await.unwrap();
        while let Some(Ok(Message::Text(t))) = ws.next().await {
            if t.contains("connection_init") { ws.send(Message::Text(r#"{"type":"connection_ack"}"#.into())).await.unwrap(); }
            if t.contains("\"subscribe\"") { ws.send(Message::Text(r#"{"id":"1","type":"next","payload":{"data":{"tick":42}}}"#.into())).await.unwrap(); }
        }
    });
    let url = format!("http://127.0.0.1:{port}/graphql");
    let tab = h.app.new_request(Request { url, method: "POST".into(), body: Body::GraphQl { query: String::new(), variables: String::new(), operation: String::new() }, ..Default::default() });
    let schema = packet_proto::graphql::parse_sdl("type Query { a: Int } type Subscription { tick: Int }").unwrap();
    let r = h.app.request_tab_mut(tab).unwrap();
    r.schema = Some(std::sync::Arc::new(schema.clone()));
    r.section = crate::state::ReqSection::Body;
    h.click("Explorer");
    let e = h.app.stream.graphql.tabs.get_mut(&tab).unwrap();
    e.toggle("subscription", "tick", "", true);
    e.rebuild(&schema);
    h.click("Subscribe");
    h.wait("event", |a| a.stream.graphql.tabs[&tab].log_text().contains("42"));
    let TabKind::Request(r) = &h.app.tabs[0].kind else { panic!() };
    assert!(matches!(&r.draft.body, Body::GraphQl { query, .. } if query.starts_with("subscription Tick")));
    h.click("Close");
    assert!(h.app.stream.graphql.tabs[&tab].stopped());
}

#[test]
fn every_scene_draws_in_light_and_dark() {
    for view in ["websocket", "socketio", "grpc", "mqtt", "kafka", "mcp", "mcp-request", "ai-request", "graphql"] {
        let mut h = Harness::new();
        theme::install_fonts(&h.ctx);
        demo::setup(&mut h.app, view);
        for t in ["light", "dark"] {
            h.app.settings.theme = t.into();
            h.frames();
        }
        // Every section of the page draws as well.
        if view == "graphql" { assert!(h.has("Use in request")); continue; }
        let tab = h.app.tabs[h.app.active].id;
        for sec in [Sec::Main, Sec::Define, Sec::Tools, Sec::Prompts, Sec::Resources, Sec::Requests, Sec::Raw, Sec::Listen, Sec::Params, Sec::Auth, Sec::Headers, Sec::Options, Sec::Settings] {
            if let Some(p) = h.app.stream.pages.get_mut(&tab) { p.sec = sec; }
            h.frames();
        }
    }
}
