//! `--demo` scenes for the protocol editors, filled with realistic traffic.
use super::{Conn, Page, Sec, Status, messages::Saved};
use crate::state::{AppState, protocols};
use packet_core::*;
use std::time::Instant;

fn m(label: &str, text: &str, meta: &[(&str, &str)], at: i64) -> StreamMsg {
    StreamMsg { at_ms: at, label: label.into(), text: text.into(), binary: None, meta: meta.iter().map(|(k, v)| KeyValue::new(*k, *v)).collect() }
}

fn protocol(name: &str) -> Protocol { protocols().into_iter().find(|p| p.0 == name).map(|p| p.1).unwrap_or(Protocol::Http) }

/// Opens a tab for `request` and feeds it `events` as if it were connected.
fn scene(app: &mut AppState, request: Request, events: Vec<SessionEvent>, sec: Sec) -> u64 {
    let tab = app.new_request(request.clone());
    let (tx, _) = tokio::sync::mpsc::unbounded_channel();
    let mut page = Box::new(Page { conn: Some(Conn { tx, generation: 0, snapshot: request }), status: Status::Connecting { since: Instant::now() }, ..Default::default() });
    for e in events { page.on_event(e); }
    page.sec = sec;
    app.stream.pages.insert(tab, page);
    tab
}

/// Returns false for names that are not one of these scenes.
pub fn demo(app: &mut AppState, view: &str) -> bool {
    let now = chrono::Utc::now().timestamp_millis();
    let t = |i: i64| now - 20_000 + i * 700;
    let connected = |s: &str| SessionEvent::Connected { detail: s.into() };
    let sent = SessionEvent::Sent;
    let got = SessionEvent::Received;
    let req = |name: &str, url: &str, protocol: Protocol| Request { name: name.into(), url: url.into(), method: String::new(), protocol, ..Default::default() };
    match view {
        "websocket" => {
            let mut r = req("Order updates", "wss://stream.example.com/orders", Protocol::WebSocket {
                message: "{\n  \"type\": \"subscribe\",\n  \"channel\": \"orders\",\n  \"customer\": \"{{customer_id}}\"\n}".into(), subprotocols: String::new() });
            r.options.insert("send.format".into(), "json".into());
            super::messages::store_saved(&mut r, &[Saved { name: "Subscribe to orders".into(), label: String::new(), text: "{}".into() }]);
            let events = vec![
                connected("wss://stream.example.com/orders\nHTTP 101 Switching Protocols"),
                sent(m("text", r#"{"type":"subscribe","channel":"orders","customer":"cus_8812"}"#, &[], t(1))),
                got(m("text", r#"{"type":"subscribed","channel":"orders"}"#, &[], t(2))),
                got(m("text", r#"{"type":"order.created","id":"ord_1017","total":4890,"currency":"EUR"}"#, &[], t(5))),
                got(StreamMsg { binary: Some((0u8..40).collect()), ..m("binary", "AAECAwQF", &[("bytes", "40")], t(7)) }),
                sent(m("ping", "", &[], t(9))),
                got(m("pong", "", &[], t(9))),
                got(m("text", r#"{"type":"order.paid","id":"ord_1017"}"#, &[], t(12))),
            ];
            let tab = scene(app, r, events, Sec::Main);
            if let Some(page) = app.stream.pages.get_mut(&tab) { let seq = page.log.entries[3].seq; page.log.expanded.insert(seq); }
        }
        "socketio" => {
            let mut r = req("Chat room", "http://localhost:3000/chat", protocol("Socket.IO"));
            if let Protocol::SocketIo { event, message, ack, listen, .. } = &mut r.protocol {
                *event = "chat message".into();
                *message = "lobby".into();
                *ack = true;
                *listen = vec!["chat message".into(), "typing".into()];
            }
            r.options.insert("sio.args".into(), r#"[{"kind":"text","value":"lobby"},{"kind":"json","value":"{\n  \"text\": \"hello\",\n  \"urgent\": false\n}"}]"#.into());
            scene(app, r, vec![
                connected("ws://localhost:3000/socket.io/\nnamespace /chat, sid 8fk2Lq"),
                sent(m("chat message", r#"["lobby",{"text":"hello"}]"#, &[("ackId", "0")], t(1))),
                got(m("ack chat message", r#"{"delivered":true}"#, &[("ackId", "0")], t(2))),
                got(m("typing", "maria", &[], t(4))),
                got(m("chat message", r#"{"from":"maria","text":"hi there"}"#, &[], t(6))),
            ], Sec::Main);
        }
        "grpc" => {
            let mut r = req("Greet", "grpc.example.com:443", protocol("gRPC"));
            if let Protocol::Grpc { method, message, tls, .. } = &mut r.protocol {
                *method = "helloworld.v1.Greeter/Chat".into();
                *message = "{\n  \"name\": \"Ada\",\n  \"language\": \"EN\"\n}".into();
                *tls = true;
            }
            let tab = scene(app, r, vec![
                connected("https://grpc.example.com:443 helloworld.v1.Greeter/Chat"),
                sent(m("helloworld.v1.Greeter/Chat", "{\"name\":\"Ada\"}", &[], t(1))),
                got(m("metadata", "", &[("content-type", "application/grpc"), ("x-request-id", "a81f")], t(2))),
                got(m("helloworld.v1.Greeter/Chat", "{\"greeting\":\"Hello Ada\",\"count\":1}", &[], t(3))),
                sent(m("helloworld.v1.Greeter/Chat", "{\"name\":\"Grace\"}", &[], t(5))),
                got(m("helloworld.v1.Greeter/Chat", "{\"greeting\":\"Hello Grace\",\"count\":2}", &[], t(6))),
            ], Sec::Main);
            if let Some(page) = app.stream.pages.get_mut(&tab) {
                let method = |name: &str, c, s| packet_proto::grpc::Method { full: format!("helloworld.v1.Greeter/{name}"), client_streaming: c, server_streaming: s, sample: "{\n  \"name\": \"string\"\n}".into() };
                page.grpc.methods = vec![method("SayHello", false, false), method("Chat", true, true)];
            }
        }
        "mqtt" => {
            let mut r = req("Greenhouse sensors", "mqtt://broker.example.com:1883", protocol("MQTT"));
            if let Protocol::Mqtt { topics, publish_topic, message, qos, .. } = &mut r.protocol {
                *topics = vec![MqttTopic { topic: "greenhouse/+/temperature".into(), qos: 1, subscribed: true }, MqttTopic { topic: "greenhouse/alerts/#".into(), qos: 2, subscribed: true }, MqttTopic { topic: "greenhouse/debug".into(), qos: 0, subscribed: false }];
                *publish_topic = "greenhouse/north/setpoint".into();
                *message = "{ \"celsius\": 21.5 }".into();
                *qos = 1;
            }
            r.options.insert("send.format".into(), "json".into());
            scene(app, r, vec![
                connected("mqtt://broker.example.com:1883\nMQTT 5 as packet-4af1, session present: false"),
                SessionEvent::Info("subscribed to greenhouse/+/temperature (QoS 1)".into()),
                got(m("greenhouse/north/temperature", r#"{"celsius":19.8,"battery":0.92}"#, &[("qos", "1"), ("retain", "true")], t(1))),
                got(m("greenhouse/south/temperature", r#"{"celsius":23.1,"battery":0.88}"#, &[("qos", "1"), ("retain", "false")], t(3))),
                sent(m("greenhouse/north/setpoint", r#"{"celsius":21.5}"#, &[("qos", "1"), ("retain", "false")], t(8))),
            ], Sec::Listen);
        }
        "kafka" => {
            let mut r = req("Order events", "", protocol("Kafka"));
            if let Protocol::Kafka { topic, key, message, .. } = &mut r.protocol {
                *topic = "orders.events".into();
                *key = "ord_1017".into();
                *message = "{\n  \"type\": \"order.shipped\",\n  \"id\": \"ord_1017\"\n}".into();
            }
            r.options.insert("send.format".into(), "json".into());
            scene(app, r, vec![
                connected("localhost:9092 (plaintext)"),
                SessionEvent::Info("consuming orders.events (3 partition(s))".into()),
                got(m("orders.events", r#"{"type":"order.created","id":"ord_1016"}"#, &[("partition", "0"), ("offset", "418"), ("key", "ord_1016")], t(2))),
                sent(m("orders.events", r#"{"type":"order.shipped","id":"ord_1017"}"#, &[("partition", "2"), ("offset", "377"), ("key", "ord_1017")], t(6))),
                got(m("orders.events", r#"{"type":"order.shipped","id":"ord_1017"}"#, &[("partition", "2"), ("offset", "377"), ("key", "ord_1017")], t(6))),
            ], Sec::Main);
        }
        "mcp" | "mcp-request" => {
            let mut r = req("Docs server", "http://localhost:8931/mcp", protocol("MCP"));
            if let Protocol::Mcp { method, arguments, .. } = &mut r.protocol { method.clear(); arguments.clear(); }
            let tools = r#"{"tools":[{"name":"search_docs","description":"Full-text search over the product documentation.","inputSchema":{"type":"object","properties":{"query":{"type":"string","description":"Words to look for"},"limit":{"type":"integer","default":10},"section":{"type":"string","enum":["guides","reference","changelog"]},"include_drafts":{"type":"boolean"}},"required":["query"]}},{"name":"read_page","inputSchema":{"type":"object","properties":{"path":{"type":"string"}}}},{"name":"list_versions","inputSchema":{"type":"object"}}]}"#;
            let mut events = vec![
                connected("docs-server 1.4.0 (protocol 2025-06-18) via http://localhost:8931/mcp"),
                got(m("tools/list", tools, &[], t(1))),
                got(m("prompts/list", r#"{"prompts":[{"name":"summarise"}]}"#, &[], t(2))),
                got(m("resources/list", r#"{"resources":[{"name":"Changelog","uri":"docs://changelog"}]}"#, &[], t(2))),
                sent(m("tools/call", r#"{"name":"search_docs","arguments":{"query":"webhooks"}}"#, &[], t(5))),
                got(m("tools/call", r#"{"content":[{"type":"text","text":"3 pages mention webhooks."}]}"#, &[("id", "5")], t(6))),
            ];
            if view == "mcp-request" {
                events.push(got(m("elicitation/create", r#"{"message":"Which workspace should be searched?","requestedSchema":{"type":"object","properties":{"workspace":{"type":"string","description":"Workspace slug"},"archived":{"type":"boolean"}},"required":["workspace"]}}"#, &[("id", "1")], t(8))));
            }
            let sec = if view == "mcp-request" { Sec::Requests } else { Sec::Tools };
            scene(app, r, events, sec);
        }
        "ai-request" => {
            let mut r = req("Release notes", "", protocol("AI request"));
            if let Protocol::Ai { system, prompt, temperature, .. } = &mut r.protocol {
                *system = "You write short, plain release notes.".into();
                *prompt = "Summarise these changes for customers:\n- orders can be cancelled\n- faster search".into();
                *temperature = Some(0.4);
            }
            let reply = "## What's new\n\n- **Cancel orders** yourself from the order page.\n- **Search** is noticeably faster.\n\n```json\n{ \"version\": \"2.4.0\" }\n```";
            scene(app, r, vec![
                connected("anthropic claude-opus-5-6 at https://api.anthropic.com/v1/messages"),
                sent(m("prompt", "Summarise these changes for customers:\n- orders can be cancelled\n- faster search", &[], t(1))),
                got(m("thinking", "Two changes, both customer facing.", &[], t(2))),
                got(m("delta", reply, &[], t(3))),
                got(m("message", reply, &[("input_tokens", "64"), ("output_tokens", "51"), ("stop_reason", "end_turn")], t(4))),
            ], Sec::Main);
        }
        "graphql" => crate::views::graphql::demo(app),
        _ => return false,
    }
    true
}
