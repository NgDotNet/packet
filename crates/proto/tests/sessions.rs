//! WebSocket, Socket.IO, MQTT and Kafka sessions against in-process servers.
use packet_core::*;
use packet_proto::{Session, connect};
use bytes::BytesMut;
use futures_util::{SinkExt, StreamExt};
use rumqttc::mqttbytes::v4;
use rumqttc::v5::mqttbytes::v5;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio_tungstenite::tungstenite::{Message, protocol::{CloseFrame, frame::coding::CloseCode}};
use tokio_tungstenite::tungstenite::handshake::server::{Request as Upgrade, Response as Accept};

fn start(url: String, protocol: Protocol, edit: impl FnOnce(&mut Request)) -> Session {
    start_in(AppSettings::default(), url, protocol, edit)
}

fn start_in(app: AppSettings, url: String, protocol: Protocol, edit: impl FnOnce(&mut Request)) -> Session {
    let mut req = Request { url, protocol, ..Default::default() };
    edit(&mut req);
    let rs = RequestSettings { timeout_ms: Some(5000), ..Default::default() };
    connect(req, rs, Arc::new(app), None).unwrap()
}

async fn next(s: &mut Session) -> SessionEvent {
    tokio::time::timeout(Duration::from_secs(8), s.rx.recv()).await.expect("no event").expect("session ended")
}

/// Skips informational events.
async fn expect(s: &mut Session) -> SessionEvent {
    loop { let e = next(s).await; if !matches!(e, SessionEvent::Info(_)) { return e; } }
}
async fn connected(s: &mut Session) -> String {
    match expect(s).await { SessionEvent::Connected { detail } => detail, e => panic!("{e:?}") }
}
async fn sent(s: &mut Session) -> StreamMsg { match expect(s).await { SessionEvent::Sent(m) => m, e => panic!("{e:?}") } }
async fn received(s: &mut Session) -> StreamMsg { match expect(s).await { SessionEvent::Received(m) => m, e => panic!("{e:?}") } }
async fn closed(s: &mut Session) -> String { match expect(s).await { SessionEvent::Closed { reason } => reason, e => panic!("{e:?}") } }
fn send(s: &Session, label: &str, text: &str, binary: Option<Vec<u8>>) {
    s.tx.send(SessionCmd::Send { label: label.into(), text: text.into(), binary }).unwrap();
}

async fn listen() -> (TcpListener, u16) {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    (l, port)
}

/// Echo that reports the request line and headers on "who", closes with 4001 on "bye"
/// and drops the TCP connection on "drop".
#[allow(clippy::result_large_err)]
async fn echo<S: AsyncRead + AsyncWrite + Unpin>(io: S) {
    let mut seen = String::new();
    let callback = |req: &Upgrade, mut res: Accept| {
        let header = |n: &str| req.headers().get(n).and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
        seen = format!("{}|{}|{}", req.uri(), header("x-test"), header("authorization"));
        if let Some(p) = header("sec-websocket-protocol").split(',').next().filter(|p| !p.is_empty()) {
            res.headers_mut().insert("sec-websocket-protocol", p.parse().unwrap());
        }
        Ok(res)
    };
    let Ok(mut ws) = tokio_tungstenite::accept_hdr_async(io, callback).await else { return };
    while let Some(Ok(m)) = ws.next().await {
        match m {
            Message::Text(t) if t.as_str() == "who" => ws.send(Message::Text(seen.clone().into())).await.unwrap(),
            Message::Text(t) if t.as_str() == "drop" => return,
            Message::Text(t) if t.as_str() == "bye" => {
                let f = CloseFrame { code: CloseCode::from(4001), reason: "done".into() };
                ws.send(Message::Close(Some(f))).await.unwrap();
            }
            Message::Text(_) | Message::Binary(_) => { if ws.send(m).await.is_err() { return; } }
            _ => {}
        }
    }
}

async fn echo_server() -> u16 {
    let (l, port) = listen().await;
    tokio::spawn(async move { while let Ok((tcp, _)) = l.accept().await { tokio::spawn(echo(tcp)); } });
    port
}

fn websocket() -> Protocol { Protocol::WebSocket { message: String::new(), subprotocols: "chat, other".into() } }

#[tokio::test]
async fn websocket_echo_ping_headers_and_close() {
    let port = echo_server().await;
    let mut s = start(format!("ws://127.0.0.1:{port}/a/:id"), websocket(), |r| {
        r.params = vec![KeyValue::new("q", "1 2")];
        r.path_vars = vec![KeyValue::new("id", "7")];
        r.headers = vec![KeyValue::new("X-Test", "yes")];
        r.auth = Auth::Bearer { token: "tok".into() };
    });
    assert!(connected(&mut s).await.to_lowercase().contains("sec-websocket-protocol: chat"));

    send(&s, "", "who", None);
    sent(&mut s).await;
    assert_eq!(received(&mut s).await.text, "/a/7?q=1+2|yes|Bearer tok");

    send(&s, "hex", "00 ff 10", None);
    assert_eq!(sent(&mut s).await.binary.unwrap(), [0, 255, 16]);
    assert_eq!(received(&mut s).await.binary.unwrap(), [0, 255, 16]);
    send(&s, "base64", "aGk=", None);
    assert_eq!(sent(&mut s).await.binary.unwrap(), b"hi");
    received(&mut s).await;

    send(&s, "ping", "p", None);
    assert_eq!(sent(&mut s).await.label, "ping");
    let pong = received(&mut s).await;
    assert_eq!((pong.label.as_str(), pong.text.as_str()), ("pong", "p"));

    send(&s, "hex", "zz", None);
    assert!(matches!(expect(&mut s).await, SessionEvent::Error(_)));

    s.tx.send(SessionCmd::Close).unwrap();
    assert!(closed(&mut s).await.starts_with("1000"));
}

#[tokio::test]
async fn websocket_server_close_and_failures() {
    let port = echo_server().await;
    let mut s = start(format!("127.0.0.1:{port}"), websocket(), |_| {});
    connected(&mut s).await;
    send(&s, "text", "bye", None);
    sent(&mut s).await;
    assert_eq!(closed(&mut s).await, "4001 Private application code: done");

    let (l, port) = listen().await;
    drop(l);
    let mut s = start(format!("ws://127.0.0.1:{port}"), websocket(), |_| {});
    assert!(matches!(expect(&mut s).await, SessionEvent::Error(e) if e.contains("cannot connect")));
    closed(&mut s).await;
}

/// Minimal Engine.IO + Socket.IO server speaking protocol `eio` on namespace `nsp`.
async fn socketio_server(eio: u8, nsp: &'static str) -> u16 {
    let (l, port) = listen().await;
    tokio::spawn(async move {
        let (tcp, _) = l.accept().await.unwrap();
        #[allow(clippy::result_large_err)]
        let check = |req: &Upgrade, res: Accept| {
            let uri = req.uri().to_string();
            assert!(uri.starts_with("/custom/?") && uri.contains(&format!("EIO={eio}&transport=websocket")), "{uri}");
            Ok(res)
        };
        let mut ws = tokio_tungstenite::accept_hdr_async(tcp, check).await.unwrap();
        let text = |t: String| Message::Text(t.into());
        let bin = |mut b: Vec<u8>| { if eio == 3 { b.insert(0, 4); } Message::Binary(b.into()) };
        let prefix = if nsp == "/" { String::new() } else { format!("{nsp},") };
        ws.send(text(r#"0{"sid":"e1","upgrades":[],"pingInterval":200,"pingTimeout":2000}"#.into())).await.unwrap();
        if eio == 3 && nsp == "/" {
            ws.send(text("40".into())).await.unwrap();
        } else {
            assert_eq!(ws.next().await.unwrap().unwrap(), text(format!("40{prefix}")));
            ws.send(text(format!("40{prefix}{{\"sid\":\"s1\"}}"))).await.unwrap();
        }
        // v4 servers ping; v3 servers answer the client's pings.
        if eio == 4 { ws.send(text("2".into())).await.unwrap(); }
        let mut heartbeat = false;
        while let Some(Ok(m)) = ws.next().await {
            let Message::Text(t) = m else { continue };
            let t = t.as_str();
            if eio == 3 && t == "2" {
                ws.send(text("3".into())).await.unwrap();
                if !heartbeat { ws.send(text(format!("42{prefix}[\"beat\",1]"))).await.unwrap(); }
                heartbeat = true;
            } else if eio == 4 && t == "3" {
                ws.send(text(format!("42{prefix}[\"beat\",1]"))).await.unwrap();
            } else if let Some(rest) = t.strip_prefix("42") {
                let rest = rest.strip_prefix(&prefix).unwrap();
                let split = rest.find('[').unwrap();
                let (id, json) = rest.split_at(split);
                ws.send(text(format!("42{prefix}[\"skipped\",0]"))).await.unwrap();
                let mut args: Vec<serde_json::Value> = serde_json::from_str(json).unwrap();
                args[0] = "reply".into();
                ws.send(text(format!("42{prefix}{}", serde_json::Value::from(args)))).await.unwrap();
                if !id.is_empty() { ws.send(text(format!("43{prefix}{id}[\"ok\",2]"))).await.unwrap(); }
            } else if let Some(rest) = t.strip_prefix("451-") {
                let rest = rest.strip_prefix(&prefix).unwrap();
                let Message::Binary(b) = ws.next().await.unwrap().unwrap() else { panic!("no attachment") };
                let data = if eio == 3 { assert_eq!(b[0], 4); b[1..].to_vec() } else { b.to_vec() };
                let json = &rest[rest.find('[').unwrap()..];
                ws.send(text(format!("451-{prefix}{json}"))).await.unwrap();
                ws.send(bin(data)).await.unwrap();
            } else if t.starts_with("41") {
                break;
            }
        }
    });
    port
}

async fn socketio_round_trip(version: u8, nsp: &'static str) {
    let port = socketio_server(if version == 2 { 3 } else { 4 }, nsp).await;
    let path = if nsp == "/" { "" } else { nsp };
    let protocol = Protocol::SocketIo {
        version, path: "/custom".into(), event: "greet".into(), message: String::new(),
        listen: vec!["reply".into(), "beat".into()], ack: true,
    };
    let mut s = start(format!("http://127.0.0.1:{port}{path}"), protocol, |_| {});
    assert!(connected(&mut s).await.contains(&format!("namespace {nsp}")));
    // Heartbeat round trip completed.
    assert_eq!(received(&mut s).await.label, "beat");

    send(&s, "", r#"["a",{"b":1}]"#, None);
    let m = sent(&mut s).await;
    assert_eq!((m.label.as_str(), m.text.as_str()), ("greet", r#"["a",{"b":1}]"#));
    let echo = loop { let m = received(&mut s).await; if m.label != "beat" { break m; } };
    assert_eq!((echo.label.as_str(), echo.text.as_str()), ("reply", r#"["a",{"b":1}]"#));
    let ack = received(&mut s).await;
    assert_eq!((ack.label.as_str(), ack.text.as_str()), ("ack greet", r#"["ok",2]"#));

    s.tx.send(SessionCmd::Unsubscribe { topic: "reply".into() }).unwrap();
    s.tx.send(SessionCmd::Subscribe { topic: "blob".into(), qos: 0 }).unwrap();
    send(&s, "blob", "", Some(vec![1, 2, 3]));
    sent(&mut s).await;
    let m = loop { let m = received(&mut s).await; if m.label != "beat" { break m; } };
    assert_eq!((m.label.as_str(), m.binary.as_deref()), ("blob", Some(&[1u8, 2, 3][..])));

    s.tx.send(SessionCmd::Close).unwrap();
    loop { if let SessionEvent::Closed { reason } = expect(&mut s).await { assert_eq!(reason, "io client disconnect"); break; } }
}

#[tokio::test]
async fn socketio_v2() { socketio_round_trip(2, "/").await }
#[tokio::test]
async fn socketio_v3_namespace() { socketio_round_trip(3, "/admin").await }
#[tokio::test]
async fn socketio_v4() { socketio_round_trip(4, "/").await }

/// Single-client broker: echoes publishes on subscribed topics with the same QoS.
/// Refuses the user "bad" and the topic "forbidden".
async fn broker<S: AsyncRead + AsyncWrite + Unpin>(mut io: S, version: u8) {
    let mut buf = BytesMut::new();
    let mut subscribed: Vec<String> = vec![];
    loop {
        let mut out = BytesMut::new();
        if version == 4 {
            loop {
                let Ok(p) = v4::Packet::read(&mut buf, 1 << 20) else { break };
                match p {
                    v4::Packet::Connect(c) => {
                        let code = if c.login.is_some_and(|l| l.username == "bad") { v4::ConnectReturnCode::NotAuthorized } else { v4::ConnectReturnCode::Success };
                        v4::Packet::ConnAck(v4::ConnAck::new(code, false)).write(&mut out, 1 << 20).unwrap();
                    }
                    v4::Packet::Subscribe(s) => {
                        let f = &s.filters[0];
                        let code = if f.path == "forbidden" { v4::SubscribeReasonCode::Failure } else { v4::SubscribeReasonCode::Success(f.qos) };
                        subscribed.push(f.path.clone());
                        v4::Packet::SubAck(v4::SubAck::new(s.pkid, vec![code])).write(&mut out, 1 << 20).unwrap();
                    }
                    v4::Packet::Unsubscribe(u) => {
                        subscribed.retain(|t| *t != u.topics[0]);
                        v4::Packet::UnsubAck(v4::UnsubAck::new(u.pkid)).write(&mut out, 1 << 20).unwrap();
                    }
                    v4::Packet::Publish(m) => {
                        match m.qos as u8 {
                            1 => v4::Packet::PubAck(v4::PubAck::new(m.pkid)),
                            2 => v4::Packet::PubRec(v4::PubRec::new(m.pkid)),
                            _ => v4::Packet::PingResp,
                        }.write(&mut out, 1 << 20).unwrap();
                        if subscribed.contains(&m.topic) { v4::Packet::Publish(m).write(&mut out, 1 << 20).unwrap(); }
                    }
                    v4::Packet::PubRel(r) => { v4::Packet::PubComp(v4::PubComp { pkid: r.pkid }).write(&mut out, 1 << 20).unwrap(); }
                    v4::Packet::PubRec(r) => { v4::Packet::PubRel(v4::PubRel { pkid: r.pkid }).write(&mut out, 1 << 20).unwrap(); }
                    v4::Packet::PingReq => { v4::Packet::PingResp.write(&mut out, 1 << 20).unwrap(); }
                    v4::Packet::Disconnect => return,
                    _ => {}
                }
            }
        } else {
            loop {
                let Ok(p) = v5::Packet::read(&mut buf, None) else { break };
                match p {
                    v5::Packet::Connect(..) => {
                        v5::Packet::ConnAck(v5::ConnAck { session_present: false, code: v5::ConnectReturnCode::Success, properties: None }).write(&mut out, None).unwrap();
                    }
                    v5::Packet::Subscribe(s) => {
                        subscribed.push(s.filters[0].path.clone());
                        let ack = v5::SubAck { pkid: s.pkid, return_codes: vec![v5::SubscribeReasonCode::Success(s.filters[0].qos)], properties: None };
                        v5::Packet::SubAck(ack).write(&mut out, None).unwrap();
                    }
                    v5::Packet::Publish(mut m) => {
                        v5::Packet::PubAck(v5::PubAck::new(m.pkid, None)).write(&mut out, None).unwrap();
                        let topic = String::from_utf8_lossy(&m.topic).into_owned();
                        if subscribed.contains(&topic) {
                            // Properties sent by the client are echoed; otherwise the broker adds some.
                            m.properties.get_or_insert_with(|| v5::PublishProperties { content_type: Some("text/x".into()), user_properties: vec![("a".into(), "b".into())], ..Default::default() });
                            v5::Packet::Publish(m).write(&mut out, None).unwrap();
                        }
                    }
                    v5::Packet::Disconnect(_) => return,
                    _ => {}
                }
            }
        }
        if io.write_all(&out).await.is_err() { return; }
        if io.read_buf(&mut buf).await.unwrap_or(0) == 0 { return; }
    }
}

async fn tcp_broker(version: u8) -> u16 {
    let (l, port) = listen().await;
    tokio::spawn(async move { while let Ok((s, _)) = l.accept().await { tokio::spawn(broker::<TcpStream>(s, version)); } });
    port
}

fn mqtt(version: u8, qos: u8, user: &str) -> Protocol {
    Protocol::Mqtt {
        version, client_id: String::new(), username: user.into(), password: String::new(), keep_alive_s: 1, clean: true,
        topics: vec![MqttTopic { topic: "t/a".into(), qos, subscribed: true }, MqttTopic { topic: "off".into(), qos: 0, subscribed: false }],
        publish_topic: "t/a".into(), message: String::new(), qos, retain: false,
    }
}

async fn mqtt_round_trip(s: &mut Session) -> StreamMsg {
    assert!(matches!(next(s).await, SessionEvent::Connected { .. }));
    assert!(matches!(next(s).await, SessionEvent::Info(i) if i.starts_with("subscribed to t/a")));
    send(s, "", "hello", None);
    // For QoS 2 the echo may overtake the completion of our publish.
    let (mut out, mut echo) = (None, None);
    while out.is_none() || echo.is_none() {
        match expect(s).await {
            SessionEvent::Sent(m) => out = Some(m),
            SessionEvent::Received(m) => echo = Some(m),
            e => panic!("{e:?}"),
        }
    }
    let echo = echo.unwrap();
    assert_eq!((echo.label.as_str(), echo.text.as_str()), ("t/a", "hello"));
    echo
}

#[tokio::test]
async fn mqtt_311_all_qos_and_subscriptions() {
    for qos in 0..=2 {
        let port = tcp_broker(4).await;
        let mut s = start(format!("mqtt://127.0.0.1:{port}"), mqtt(4, qos, ""), |_| {});
        let echo = mqtt_round_trip(&mut s).await;
        assert!(echo.meta.contains(&KeyValue::new("qos", qos.to_string())));

        s.tx.send(SessionCmd::Subscribe { topic: "forbidden".into(), qos: 0 }).unwrap();
        assert!(matches!(next(&mut s).await, SessionEvent::Error(e) if e.starts_with("forbidden")));
        s.tx.send(SessionCmd::Unsubscribe { topic: "t/a".into() }).unwrap();
        assert!(matches!(next(&mut s).await, SessionEvent::Info(i) if i == "unsubscribed from t/a"));
        send(&s, "a/+", "x", None);
        assert!(matches!(next(&mut s).await, SessionEvent::Error(_)));
        // Outlive a keep-alive period.
        tokio::time::sleep(Duration::from_millis(if qos == 0 { 1200 } else { 0 })).await;
        s.tx.send(SessionCmd::Close).unwrap();
        assert_eq!(closed(&mut s).await, "disconnected");
    }
}

#[tokio::test]
async fn mqtt_5_properties_and_refusal() {
    let port = tcp_broker(5).await;
    let mut s = start(format!("tcp://127.0.0.1:{port}"), mqtt(5, 1, ""), |_| {});
    let echo = mqtt_round_trip(&mut s).await;
    assert!(echo.meta.contains(&KeyValue::new("contentType", "text/x")));
    assert!(echo.meta.contains(&KeyValue::new("user:a", "b")));

    let port = tcp_broker(4).await;
    let mut s = start(format!("mqtt://127.0.0.1:{port}"), mqtt(4, 0, "bad"), |_| {});
    assert!(matches!(next(&mut s).await, SessionEvent::Error(e) if e.contains("NotAuthorized")));
    closed(&mut s).await;
}

#[tokio::test]
async fn mqtt_over_websocket() {
    let (l, port) = listen().await;
    tokio::spawn(async move {
        let (tcp, _) = l.accept().await.unwrap();
        #[allow(clippy::result_large_err)]
        let callback = |req: &Upgrade, mut res: Accept| {
            assert_eq!(req.headers()["sec-websocket-protocol"], "mqtt");
            res.headers_mut().insert("sec-websocket-protocol", "mqtt".parse().unwrap());
            Ok(res)
        };
        let ws = tokio_tungstenite::accept_hdr_async(tcp, callback).await.unwrap();
        // Pipe WebSocket binary frames into the byte-stream broker.
        let (ours, theirs) = tokio::io::duplex(4096);
        tokio::spawn(broker(theirs, 4));
        let (mut sink, mut stream) = ws.split();
        let (mut read, mut write) = tokio::io::split(ours);
        tokio::spawn(async move {
            while let Some(Ok(m)) = stream.next().await {
                if let Message::Binary(b) = m { write.write_all(&b).await.unwrap(); }
            }
        });
        let mut chunk = [0; 3];
        // Tiny chunks exercise reassembly of split packets.
        while let Ok(n @ 1..) = read.read(&mut chunk).await {
            if sink.send(Message::Binary(chunk[..n].to_vec().into())).await.is_err() { break; }
        }
    });
    let mut s = start(format!("ws://127.0.0.1:{port}/mqtt"), mqtt(4, 1, ""), |_| {});
    mqtt_round_trip(&mut s).await;
    s.tx.send(SessionCmd::Close).unwrap();
    assert_eq!(closed(&mut s).await, "disconnected");
}

// No Kafka broker is available: only the failure path is exercised end to end.
#[tokio::test]
async fn kafka_unreachable_broker() {
    let (l, port) = listen().await;
    drop(l);
    let protocol = Protocol::Kafka { brokers: format!("127.0.0.1:{port}"), topic: "t".into(), group: String::new(), key: String::new(), message: String::new(), partition: None };
    let mut req = Request { protocol, ..Default::default() };
    req.url = String::new();
    let rs = RequestSettings { timeout_ms: Some(1000), ..Default::default() };
    let mut s = connect(req, rs, Arc::new(AppSettings::default()), None).unwrap();
    assert!(matches!(expect(&mut s).await, SessionEvent::Error(_)));
    closed(&mut s).await;
}

// ---- TLS (fixtures: a throwaway CA, a server leaf for 127.0.0.1 and a client leaf) ----

fn fixture(name: &str) -> String { format!("{}/tests/fixtures/{name}", env!("CARGO_MANIFEST_DIR")) }

fn trusting() -> AppSettings { AppSettings { ca_enabled: true, ca_file: fixture("ca.pem"), ..Default::default() } }

fn with_client_cert() -> AppSettings {
    let mut app = trusting();
    app.client_certs = vec![ClientCert { host: "127.0.0.1".into(), crt: fixture("client.pem"), key: fixture("client.key"), ..Default::default() }];
    app
}

fn acceptor(require_client_cert: bool) -> tokio_rustls::TlsAcceptor {
    use rustls::pki_types::{CertificateDer, PrivateKeyDer, pem::PemObject};
    let certs = |n| CertificateDer::pem_file_iter(fixture(n)).unwrap().map(Result::unwrap).collect::<Vec<_>>();
    let provider = Arc::new(#[allow(deprecated)] rustls::crypto::ring::default_provider());
    let builder = rustls::ServerConfig::builder_with_provider(provider.clone()).with_safe_default_protocol_versions().unwrap();
    let builder = if require_client_cert {
        let mut roots = rustls::RootCertStore::empty();
        for c in certs("ca.pem") { roots.add(c).unwrap(); }
        let verifier = rustls::server::WebPkiClientVerifier::builder_with_provider(Arc::new(roots), provider).build().unwrap();
        builder.with_client_cert_verifier(verifier)
    } else {
        builder.with_no_client_auth()
    };
    let key = PrivateKeyDer::from_pem_file(fixture("server.key")).unwrap();
    tokio_rustls::TlsAcceptor::from(Arc::new(builder.with_single_cert(certs("server.pem"), key).unwrap()))
}

async fn tls_server(require_client_cert: bool, mqtt: bool) -> u16 {
    let (l, port) = listen().await;
    let tls = acceptor(require_client_cert);
    tokio::spawn(async move {
        while let Ok((tcp, _)) = l.accept().await {
            let tls = tls.clone();
            tokio::spawn(async move {
                let Ok(io) = tls.accept(tcp).await else { return };
                if mqtt { broker(io, 4).await } else { echo(io).await }
            });
        }
    });
    port
}

async fn fails_with(mut s: Session, needle: &str) {
    match expect(&mut s).await { SessionEvent::Error(e) => assert!(e.contains(needle), "{e}"), e => panic!("{e:?}") }
    closed(&mut s).await;
}

async fn echo_once(s: &mut Session) {
    connected(s).await;
    send(s, "", "hi", None);
    sent(s).await;
    assert_eq!(received(s).await.text, "hi");
}

#[tokio::test]
async fn wss_custom_ca_and_verification() {
    let port = tls_server(false, false).await;
    let url = format!("wss://127.0.0.1:{port}");
    echo_once(&mut start_in(trusting(), url.clone(), websocket(), |_| {})).await;
    fails_with(start(url.clone(), websocket(), |_| {}), "TLS handshake").await;

    let mut app = AppSettings::default();
    app.request.verify_tls = Some(false);
    echo_once(&mut start_in(app, url, websocket(), |_| {})).await;
}

#[tokio::test]
async fn client_certificate_pem() {
    let port = tls_server(true, false).await;
    let url = format!("wss://127.0.0.1:{port}");
    echo_once(&mut start_in(with_client_cert(), url.clone(), websocket(), |_| {})).await;
    let mut s = start_in(trusting(), url, websocket(), |_| {});
    // TLS 1.3 reports the missing certificate only after the client's side of the handshake.
    assert!(matches!(expect(&mut s).await, SessionEvent::Error(_)));
    closed(&mut s).await;
}

#[tokio::test]
async fn mqtts() {
    let port = tls_server(false, true).await;
    let mut s = start_in(trusting(), format!("mqtts://127.0.0.1:{port}"), mqtt(4, 1, ""), |_| {});
    mqtt_round_trip(&mut s).await;
}

// ---- Proxies ----

type Log = Arc<std::sync::Mutex<Vec<String>>>;

/// HTTP CONNECT proxy that records each request head.
async fn http_proxy() -> (u16, Log) {
    let (l, port) = listen().await;
    let log = Log::default();
    let seen = log.clone();
    tokio::spawn(async move {
        while let Ok((mut client, _)) = l.accept().await {
            let seen = seen.clone();
            tokio::spawn(async move {
                let mut head = vec![];
                while !head.ends_with(b"\r\n\r\n") { head.push(client.read_u8().await.unwrap()); }
                let head = String::from_utf8(head).unwrap();
                let target = head.split_whitespace().nth(1).unwrap().to_string();
                seen.lock().unwrap().push(head);
                let mut server = TcpStream::connect(target).await.unwrap();
                client.write_all(b"HTTP/1.1 200 Connection established\r\n\r\n").await.unwrap();
                let _ = tokio::io::copy_bidirectional(&mut client, &mut server).await;
            });
        }
    });
    (port, log)
}

/// SOCKS5 proxy (RFC 1928, username/password per RFC 1929) for IPv4 targets.
async fn socks_proxy() -> (u16, Log) {
    let (l, port) = listen().await;
    let log = Log::default();
    let seen = log.clone();
    tokio::spawn(async move {
        while let Ok((mut c, _)) = l.accept().await {
            let seen = seen.clone();
            tokio::spawn(async move {
                let mut two = [0; 2];
                c.read_exact(&mut two).await.unwrap();
                let mut methods = vec![0; two[1] as usize];
                c.read_exact(&mut methods).await.unwrap();
                let auth = methods.contains(&2);
                c.write_all(&[5, if auth { 2 } else { 0 }]).await.unwrap();
                if auth {
                    assert_eq!(c.read_u8().await.unwrap(), 1);
                    let n = c.read_u8().await.unwrap();
                    let mut user = vec![0; n as usize];
                    c.read_exact(&mut user).await.unwrap();
                    let n = c.read_u8().await.unwrap();
                    let mut password = vec![0; n as usize];
                    c.read_exact(&mut password).await.unwrap();
                    seen.lock().unwrap().push(format!("{}:{}", String::from_utf8_lossy(&user), String::from_utf8_lossy(&password)));
                    c.write_all(&[1, 0]).await.unwrap();
                }
                let mut request = [0; 10];
                c.read_exact(&mut request).await.unwrap();
                assert_eq!(request[..4], [5, 1, 0, 1]);
                let ip = std::net::Ipv4Addr::new(request[4], request[5], request[6], request[7]);
                let target = format!("{ip}:{}", u16::from_be_bytes([request[8], request[9]]));
                seen.lock().unwrap().push(target.clone());
                let mut server = TcpStream::connect(target).await.unwrap();
                c.write_all(&[5, 0, 0, 1, 0, 0, 0, 0, 0, 0]).await.unwrap();
                let _ = tokio::io::copy_bidirectional(&mut c, &mut server).await;
            });
        }
    });
    (port, log)
}

fn proxied(scheme: &str, port: u16, user: &str, mut app: AppSettings) -> AppSettings {
    app.proxy = ProxySettings { custom: true, scheme: scheme.into(), host: "127.0.0.1".into(), port, username: user.into(), password: "pw".into(), ..Default::default() };
    app
}

#[tokio::test]
async fn http_connect_proxy_and_bypass() {
    let (proxy, log) = http_proxy().await;
    let port = tls_server(false, false).await;
    echo_once(&mut start_in(proxied("http", proxy, "u", trusting()), format!("wss://127.0.0.1:{port}"), websocket(), |_| {})).await;
    {
        let log = log.lock().unwrap();
        assert!(log[0].starts_with(&format!("CONNECT 127.0.0.1:{port} HTTP/1.1")), "{log:?}");
        assert!(log[0].contains("Proxy-Authorization: Basic dTpwdw=="), "{log:?}");
    }
    let broker_port = tcp_broker(4).await;
    let mut s = start_in(proxied("http", proxy, "", AppSettings::default()), format!("mqtt://127.0.0.1:{broker_port}"), mqtt(4, 0, ""), |_| {});
    mqtt_round_trip(&mut s).await;
    assert_eq!(log.lock().unwrap().len(), 2);

    let mut app = proxied("http", proxy, "", trusting());
    app.proxy.bypass = "example.com, 127.0.0.1".into();
    echo_once(&mut start_in(app, format!("wss://127.0.0.1:{port}"), websocket(), |_| {})).await;
    assert_eq!(log.lock().unwrap().len(), 2, "bypassed host went through the proxy");
}

#[tokio::test]
async fn socks5_proxy() {
    let (proxy, log) = socks_proxy().await;
    let port = echo_server().await;
    echo_once(&mut start_in(proxied("socks5", proxy, "u", AppSettings::default()), format!("ws://127.0.0.1:{port}"), websocket(), |_| {})).await;
    echo_once(&mut start_in(proxied("socks5", proxy, "", AppSettings::default()), format!("ws://127.0.0.1:{port}"), websocket(), |_| {})).await;
    let target = format!("127.0.0.1:{port}");
    assert_eq!(*log.lock().unwrap(), ["u:pw".to_string(), target.clone(), target]);
}

// ---- Request.options ----

fn options(r: &mut Request, list: &[(&str, &str)]) {
    r.options = list.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
}

async fn until_connected(s: &mut Session) {
    loop { match next(s).await { SessionEvent::Connected { .. } => return, SessionEvent::Info(_) => {} e => panic!("{e:?}") } }
}

#[tokio::test]
async fn websocket_reconnects_until_attempts_run_out() {
    let port = echo_server().await;
    let mut s = start(format!("ws://127.0.0.1:{port}"), websocket(), |r| options(r, &[("reconnect.attempts", "1"), ("reconnect.delay_ms", "20")]));
    connected(&mut s).await;
    // Both a dropped socket and an abnormal close are retried; success restores the budget.
    for trigger in ["drop", "bye", "drop"] {
        send(&s, "", trigger, None);
        sent(&mut s).await;
        assert!(matches!(next(&mut s).await, SessionEvent::Info(i) if i.contains("reconnecting in 20 ms (attempt 1 of 1)")));
        until_connected(&mut s).await;
    }
    s.tx.send(SessionCmd::Close).unwrap();
    assert!(closed(&mut s).await.starts_with("1000"));

    let (l, port) = listen().await;
    drop(l);
    let mut s = start(format!("ws://127.0.0.1:{port}"), websocket(), |r| options(r, &[("reconnect.attempts", "2"), ("reconnect.delay_ms", "10")]));
    for _ in 0..2 { let e = next(&mut s).await; assert!(matches!(e, SessionEvent::Info(_)), "{e:?}"); }
    fails_with(s, "cannot connect").await;

    let mut s = start(format!("ws://127.0.0.1:{port}"), websocket(), |r| options(r, &[("reconnect.attempts", "9"), ("reconnect.delay_ms", "60000")]));
    assert!(matches!(next(&mut s).await, SessionEvent::Info(_)));
    s.tx.send(SessionCmd::Close).unwrap();
    assert_eq!(closed(&mut s).await, "cancelled while reconnecting");
}

/// Windows takes about two seconds to refuse a connection, so there a short timeout ends first.
#[tokio::test]
async fn kafka_timeout_names_kafka() {
    let (l, port) = listen().await;
    tokio::spawn(async move { let _held = l.accept().await; std::future::pending::<()>().await });
    let protocol = Protocol::Kafka { brokers: format!("127.0.0.1:{port}"), topic: "t".into(), group: String::new(), key: String::new(), message: String::new(), partition: None };
    let s = start(String::new(), protocol, |r| options(r, &[("handshake_timeout_ms", "100")]));
    fails_with(s, "cannot reach Kafka: timed out after 100 ms").await;
}

#[tokio::test]
async fn handshake_timeout_and_message_limit() {
    // Accepts and then says nothing.
    let (l, port) = listen().await;
    tokio::spawn(async move { let _held = l.accept().await; std::future::pending::<()>().await });
    let s = start(format!("ws://127.0.0.1:{port}"), websocket(), |r| options(r, &[("handshake_timeout_ms", "100")]));
    fails_with(s, "timed out after 100 ms").await;

    let port = echo_server().await;
    let mut s = start(format!("ws://127.0.0.1:{port}"), websocket(), |r| options(r, &[("max_message_bytes", "8")]));
    connected(&mut s).await;
    send(&s, "", "123456789", None);
    sent(&mut s).await;
    assert!(matches!(expect(&mut s).await, SessionEvent::Error(e) if e.contains("too long")));
    closed(&mut s).await;

    let port = tcp_broker(4).await;
    let mut s = start(format!("mqtt://127.0.0.1:{port}"), mqtt(4, 0, ""), |r| options(r, &[("max_message_bytes", "64")]));
    mqtt_round_trip(&mut s).await;
    send(&s, "", &"x".repeat(100), None);
    assert!(matches!(expect(&mut s).await, SessionEvent::Error(e) if e.contains("max_message_bytes")));
}

#[tokio::test]
async fn socketio_reconnects() {
    let (l, port) = listen().await;
    tokio::spawn(async move {
        for round in 0..2 {
            let (tcp, _) = l.accept().await.unwrap();
            let mut ws = tokio_tungstenite::accept_async(tcp).await.unwrap();
            ws.send(Message::Text(r#"0{"sid":"e","pingInterval":5000,"pingTimeout":5000}"#.into())).await.unwrap();
            ws.next().await;
            ws.send(Message::Text("40{}".into())).await.unwrap();
            if round == 1 { while ws.next().await.is_some() {} }
        }
    });
    let protocol = Protocol::SocketIo { version: 4, path: String::new(), event: String::new(), message: String::new(), listen: vec![], ack: false };
    let mut s = start(format!("http://127.0.0.1:{port}"), protocol, |r| options(r, &[("reconnect.attempts", "3"), ("reconnect.delay_ms", "10")]));
    connected(&mut s).await;
    until_connected(&mut s).await;
}

#[tokio::test]
async fn mqtt_reconnect_restores_subscriptions() {
    let (l, port) = listen().await;
    tokio::spawn(async move {
        // The first connection drops right after acknowledging the second subscription.
        let (mut tcp, _) = l.accept().await.unwrap();
        let mut buf = BytesMut::new();
        let mut subscriptions = 0;
        while subscriptions < 2 {
            tcp.read_buf(&mut buf).await.unwrap();
            while let Ok(p) = v4::Packet::read(&mut buf, 1 << 20) {
                let mut out = BytesMut::new();
                match p {
                    v4::Packet::Connect(_) => { v4::Packet::ConnAck(v4::ConnAck::new(v4::ConnectReturnCode::Success, false)).write(&mut out, 1 << 20).unwrap(); }
                    v4::Packet::Subscribe(s) => {
                        subscriptions += 1;
                        v4::Packet::SubAck(v4::SubAck::new(s.pkid, vec![v4::SubscribeReasonCode::Success(s.filters[0].qos)])).write(&mut out, 1 << 20).unwrap();
                    }
                    _ => {}
                }
                tcp.write_all(&out).await.unwrap();
            }
        }
        drop(tcp);
        let (tcp, _) = l.accept().await.unwrap();
        broker(tcp, 4).await;
    });
    let mut s = start(format!("mqtt://127.0.0.1:{port}"), mqtt(4, 0, ""), |r| options(r, &[("reconnect.attempts", "3"), ("reconnect.delay_ms", "10")]));
    until_connected(&mut s).await;
    s.tx.send(SessionCmd::Subscribe { topic: "later".into(), qos: 0 }).unwrap();
    until_connected(&mut s).await;
    let mut restored = vec![];
    while restored.len() < 2 {
        if let SessionEvent::Info(i) = next(&mut s).await && i.starts_with("subscribed to") { restored.push(i); }
    }
    send(&s, "later", "back", None);
    sent(&mut s).await;
    assert_eq!(received(&mut s).await.text, "back");
}

/// Reports the raw CONNECT packet it was sent.
async fn connect_capture() -> (u16, tokio::sync::oneshot::Receiver<BytesMut>) {
    let (l, port) = listen().await;
    let (tx, rx) = tokio::sync::oneshot::channel();
    tokio::spawn(async move {
        let (mut tcp, _) = l.accept().await.unwrap();
        let mut buf = BytesMut::new();
        tcp.read_buf(&mut buf).await.unwrap();
        let _ = tx.send(buf);
    });
    (port, rx)
}

#[tokio::test]
async fn mqtt_will_and_v5_properties() {
    let will = [("mqtt.will.topic", "gone"), ("mqtt.will.payload", "bye"), ("mqtt.will.qos", "1"), ("mqtt.will.retain", "true")];
    let (port, rx) = connect_capture().await;
    let _s = start(format!("mqtt://127.0.0.1:{port}"), mqtt(4, 0, ""), |r| options(r, &will));
    let mut raw = rx.await.unwrap();
    let Ok(v4::Packet::Connect(c)) = v4::Packet::read(&mut raw, 1 << 20) else { panic!("no CONNECT") };
    let w = c.last_will.unwrap();
    assert_eq!((w.topic.as_str(), &w.message[..], w.qos as u8, w.retain), ("gone", &b"bye"[..], 1, true));

    let (port, rx) = connect_capture().await;
    let _s = start(format!("mqtt://127.0.0.1:{port}"), mqtt(5, 0, ""), |r| {
        options(r, &will);
        r.options.insert("mqtt.session_expiry".into(), "60".into());
    });
    let mut raw = rx.await.unwrap();
    let Ok(v5::Packet::Connect(c, Some(w), _)) = v5::Packet::read(&mut raw, None) else { panic!("no CONNECT with will") };
    assert_eq!(c.properties.unwrap().session_expiry_interval, Some(60));
    assert_eq!((&w.topic[..], &w.message[..]), (&b"gone"[..], &b"bye"[..]));

    let port = tcp_broker(5).await;
    let mut s = start(format!("mqtt://127.0.0.1:{port}"), mqtt(5, 1, ""), |r| options(r, &[
        ("mqtt.content_type", "application/x"), ("mqtt.response_topic", "re"), ("mqtt.message_expiry", "30"),
        ("mqtt.payload_format", "1"), ("mqtt.user_properties", r#"{"k":"v"}"#),
    ]));
    let echo = mqtt_round_trip(&mut s).await;
    for (k, v) in [("contentType", "application/x"), ("responseTopic", "re"), ("messageExpiryInterval", "30"), ("payloadFormatIndicator", "1"), ("user:k", "v")] {
        assert!(echo.meta.contains(&KeyValue::new(k, v)), "{k}: {:?}", echo.meta);
    }

    let s = start(format!("mqtt://127.0.0.1:{port}"), mqtt(4, 0, ""), |r| options(r, &[("mqtt.content_type", "x")]));
    fails_with(s, "requires MQTT 5").await;
}
