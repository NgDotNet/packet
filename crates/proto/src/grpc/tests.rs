use super::*;
use crate::{Session, connect};
use prost_reflect::{ReflectMessage, Value as PValue};
use std::sync::Arc;
use std::time::Duration;
use tonic::body::Body;
use tonic::{Response, Status};

const PROTO: &str = r#"
syntax = "proto3";
package test.v1;
import "google/protobuf/timestamp.proto";
enum Mood { MOOD_UNSET = 0; HAPPY = 1; }
message Req { string name = 1; int64 big = 2; Mood mood = 3; repeated Req kids = 4; map<string, int32> tags = 5;
  oneof pick { string a = 6; int32 b = 7; } google.protobuf.Timestamp at = 8; }
message Res { string greeting = 1; int32 count = 2; }
service Greeter {
  rpc Unary(Req) returns (Res);
  rpc Collect(stream Req) returns (Res);
  rpc Expand(Req) returns (stream Res);
  rpc Chat(stream Req) returns (stream Res);
}
"#;

fn proto_dir() -> (std::path::PathBuf, String) {
    let dir = std::env::temp_dir().join(format!("packet-grpc-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("greeter.proto");
    std::fs::write(&file, PROTO).unwrap();
    (dir, file.to_string_lossy().into_owned())
}

#[derive(Clone)]
struct Server { pool: DescriptorPool, reflection: &'static str }

type BoxStream<T> = std::pin::Pin<Box<dyn futures_util::Stream<Item = Result<T, Status>> + Send>>;
struct Greet(Server, String);

fn res(pool: &DescriptorPool, greeting: String, count: i32) -> DynamicMessage {
    let mut m = DynamicMessage::new(pool.get_message_by_name("test.v1.Res").unwrap());
    m.set_field_by_name("greeting", PValue::String(greeting));
    m.set_field_by_name("count", PValue::I32(count));
    m
}
fn name_of(m: &DynamicMessage) -> String { m.get_field_by_name("name").unwrap().as_str().unwrap().to_string() }

impl tonic::server::StreamingService<DynamicMessage> for Greet {
    type Response = DynamicMessage;
    type ResponseStream = BoxStream<DynamicMessage>;
    type Future = std::pin::Pin<Box<dyn std::future::Future<Output = Result<Response<Self::ResponseStream>, Status>> + Send>>;
    fn call(&mut self, request: tonic::Request<tonic::Streaming<DynamicMessage>>) -> Self::Future {
        let (server, method) = (self.0.clone(), self.1.clone());
        Box::pin(async move {
            let echo = request.metadata().get("x-echo").cloned();
            let mut input = request.into_inner();
            let pool = server.pool.clone();
            let stream: BoxStream<DynamicMessage> = match method.as_str() {
                "Unary" => {
                    let m = input.message().await?.unwrap();
                    if name_of(&m) == "missing" { return Err(Status::not_found("no such name")); }
                    Box::pin(futures_util::stream::iter([Ok(res(&pool, format!("hi {}", name_of(&m)), 1))]))
                }
                "Collect" => {
                    let mut names = vec![];
                    while let Some(m) = input.message().await? { names.push(name_of(&m)); }
                    Box::pin(futures_util::stream::iter([Ok(res(&pool, names.join(","), names.len() as i32))]))
                }
                "Expand" => {
                    let m = input.message().await?.unwrap();
                    let items: Vec<_> = (0..3).map(|i| Ok(res(&pool, name_of(&m), i))).collect();
                    Box::pin(futures_util::stream::iter(items))
                }
                _ => Box::pin(futures_util::stream::unfold((input, 0), move |(mut input, n)| {
                    let pool = pool.clone();
                    async move {
                        match input.message().await {
                            Ok(Some(m)) => Some((Ok(res(&pool, name_of(&m), n)), (input, n + 1))),
                            _ => None,
                        }
                    }
                })),
            };
            let mut response = Response::new(stream);
            if let Some(e) = echo { response.metadata_mut().insert("x-echoed", e); }
            Ok(response)
        })
    }
}

struct Reflect(Server);
impl tonic::server::StreamingService<reflection::wire::Request> for Reflect {
    type Response = reflection::wire::Response;
    type ResponseStream = BoxStream<reflection::wire::Response>;
    type Future = std::pin::Pin<Box<dyn std::future::Future<Output = Result<Response<Self::ResponseStream>, Status>> + Send>>;
    fn call(&mut self, request: tonic::Request<tonic::Streaming<reflection::wire::Request>>) -> Self::Future {
        use reflection::wire::*;
        let pool = self.0.pool.clone();
        Box::pin(async move {
            let stream = futures_util::stream::unfold(request.into_inner(), move |mut input| {
                let pool = pool.clone();
                async move {
                    let q = input.message().await.ok()??.query?;
                    // only the asked file, so that the client has to chase imports itself
                    let file = |f: prost_reflect::FileDescriptor| Answer::Files(Files { file_descriptor_proto: vec![prost::Message::encode_to_vec(f.file_descriptor_proto())] });
                    let answer = match q {
                        Query::ListServices(_) => Answer::Services(Services { service: pool.services().map(|s| Service { name: s.full_name().into() }).collect() }),
                        Query::FileContainingSymbol(s) => file(pool.get_service_by_name(&s).unwrap().parent_file()),
                        Query::FileByFilename(n) => file(pool.get_file_by_name(&n).unwrap()),
                    };
                    Some((Ok(reflection::wire::Response { answer: Some(answer) }), input))
                }
            });
            Ok(tonic::Response::new(Box::pin(stream) as BoxStream<_>))
        })
    }
}

async fn route(server: Server, request: http::Request<hyper::body::Incoming>) -> Result<http::Response<Body>, std::convert::Infallible> {
    let path = request.uri().path().to_string();
    let request = request.map(Body::new);
    let response = if path == format!("/grpc.reflection.{}.ServerReflection/ServerReflectionInfo", server.reflection) {
        tonic::server::Grpc::new(codec::ProstCodec::<reflection::wire::Response, reflection::wire::Request>::default()).streaming(Reflect(server), request).await
    } else if let Some(method) = path.strip_prefix("/test.v1.Greeter/") {
        let input = server.pool.get_message_by_name("test.v1.Req").unwrap();
        tonic::server::Grpc::new(codec::DynamicCodec::new(input)).streaming(Greet(server, method.to_string()), request).await
    } else {
        Status::unimplemented("nope").into_http()
    };
    Ok(response)
}

async fn serve(reflection: &'static str) -> (String, Server) {
    let (_, file) = proto_dir();
    let server = Server { pool: schema::compile(&[file], &[]).unwrap(), reflection };
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap().to_string();
    let s = server.clone();
    tokio::spawn(async move {
        while let Ok((tcp, _)) = listener.accept().await {
            let s = s.clone();
            tokio::spawn(async move {
                let service = hyper::service::service_fn(move |r| route(s.clone(), r));
                let _ = hyper::server::conn::http2::Builder::new(hyper_util::rt::TokioExecutor::new())
                    .serve_connection(hyper_util::rt::TokioIo::new(tcp), service).await;
            });
        }
    });
    (address, server)
}

fn request(url: &str, method: &str, message: &str, files: Vec<String>) -> Request {
    Request {
        url: url.into(),
        protocol: Protocol::Grpc { use_reflection: files.is_empty(), proto_files: files, import_paths: vec![], method: method.into(), message: message.into(), metadata: vec![KeyValue::new("x-echo", "yes")], tls: false },
        ..Default::default()
    }
}

async fn open(req: Request) -> Session { connect(req, Default::default(), Arc::new(AppSettings::default()), None).unwrap() }

async fn drain(s: &mut Session) -> Vec<SessionEvent> {
    let mut all = vec![];
    while let Some(e) = tokio::time::timeout(Duration::from_secs(10), s.rx.recv()).await.expect("event timeout") {
        let done = matches!(e, SessionEvent::Closed { .. });
        all.push(e);
        if done { break; }
    }
    all
}

fn messages(events: &[SessionEvent], label: &str) -> Vec<StreamMsg> {
    events.iter().filter_map(|e| match e { SessionEvent::Received(m) if m.label == label => Some(m.clone()), _ => None }).collect()
}
fn closed(events: &[SessionEvent]) -> &str {
    match events.last() { Some(SessionEvent::Closed { reason }) => reason, other => panic!("not closed: {other:?}") }
}
fn send(s: &Session, text: &str) { s.tx.send(SessionCmd::Send { label: String::new(), text: text.into(), binary: None }).unwrap(); }

#[tokio::test]
async fn reflection_lists_methods_on_v1_and_v1alpha() {
    for version in ["v1", "v1alpha"] {
        let (address, _) = serve(version).await;
        let req = request(&address, "", "", vec![]);
        let methods = list_methods(&req, &Default::default(), &Default::default()).await.unwrap();
        let names: Vec<_> = methods.iter().map(|m| (m.full.as_str(), m.client_streaming, m.server_streaming)).collect();
        assert_eq!(names, [("test.v1.Greeter/Unary", false, false), ("test.v1.Greeter/Collect", true, false), ("test.v1.Greeter/Expand", false, true), ("test.v1.Greeter/Chat", true, true)]);
    }
}

#[tokio::test]
async fn sample_round_trips() {
    let (_, server) = serve("v1").await;
    let input = server.pool.get_message_by_name("test.v1.Req").unwrap();
    let sample = sample_json(&input);
    assert!(sample.contains("\"HAPPY\"") || sample.contains("\"MOOD_UNSET\""), "{sample}");
    assert!(sample.contains("\"a\"") && !sample.contains("\"b\""), "{sample}");
    let method = find_method(&server.pool, "test.v1.Greeter/Unary").unwrap();
    assert_eq!(parse_message(&method, &sample).unwrap().descriptor(), input);
}

#[tokio::test]
async fn unary_with_metadata_and_status() {
    let (address, _) = serve("v1").await;
    let events = drain(&mut open(request(&address, "test.v1.Greeter/Unary", r#"{"name":"bo"}"#, vec![])).await).await;
    assert!(messages(&events, "test.v1.Greeter/Unary")[0].text.contains("hi bo"), "{events:?}");
    assert!(messages(&events, "metadata")[0].meta.iter().any(|m| m.key == "x-echoed" && m.value == "yes"));
    assert_eq!(messages(&events, "trailers").len(), 1);
    assert_eq!(closed(&events), "OK (0)");

    let events = drain(&mut open(request(&address, "test.v1.Greeter/Unary", r#"{"name":"missing"}"#, vec![])).await).await;
    assert_eq!(closed(&events), "NOT_FOUND (5): no such name");

    let events = drain(&mut open(request(&address, "test.v1.Greeter/Unary", r#"{"nope":1}"#, vec![])).await).await;
    assert!(closed(&events).contains("does not match test.v1.Req"), "{events:?}");
}

#[tokio::test]
async fn streaming_kinds_from_proto_file() {
    let (address, _) = serve("v1").await;
    let (_, file) = proto_dir();
    let url = format!("grpc://{address}");

    let mut s = open(request(&url, "test.v1.Greeter/Collect", "", vec![file.clone()])).await;
    send(&s, r#"{"name":"a"}"#);
    send(&s, r#"{"name":"b"}"#);
    s.tx.send(SessionCmd::EndStream).unwrap();
    let events = drain(&mut s).await;
    assert!(messages(&events, "test.v1.Greeter/Collect")[0].text.contains("a,b"), "{events:?}");

    let events = drain(&mut open(request(&url, "test.v1.Greeter/Expand", r#"{"name":"x"}"#, vec![file.clone()])).await).await;
    assert_eq!(messages(&events, "test.v1.Greeter/Expand").len(), 3);

    let mut s = open(request(&url, "test.v1.Greeter.Chat", "", vec![file.clone()])).await;
    for name in ["one", "two"] {
        send(&s, &format!(r#"{{"name":"{name}"}}"#));
        loop {
            let e = tokio::time::timeout(Duration::from_secs(10), s.rx.recv()).await.unwrap().unwrap();
            if let SessionEvent::Received(m) = e && m.label == "test.v1.Greeter/Chat" { assert!(m.text.contains(name)); break; }
        }
    }
    s.tx.send(SessionCmd::EndStream).unwrap();
    assert_eq!(closed(&drain(&mut s).await), "OK (0)");

    let mut s = open(request(&url, "test.v1.Greeter/Chat", "", vec![file])).await;
    s.tx.send(SessionCmd::Close).unwrap();
    assert!(closed(&drain(&mut s).await).starts_with("CANCELLED"));
}

fn fixture(name: &str) -> String { format!("{}/tests/fixtures/{name}", env!("CARGO_MANIFEST_DIR")) }

/// The test server behind TLS with the fixture certificate.
async fn serve_tls() -> String {
    use rustls::pki_types::{CertificateDer, PrivateKeyDer, pem::PemObject};
    let certs = CertificateDer::pem_file_iter(fixture("server.pem")).unwrap().map(Result::unwrap).collect();
    let key = PrivateKeyDer::from_pem_file(fixture("server.key")).unwrap();
    #[allow(deprecated)]
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let mut config = rustls::ServerConfig::builder_with_provider(provider).with_safe_default_protocol_versions().unwrap()
        .with_no_client_auth().with_single_cert(certs, key).unwrap();
    config.alpn_protocols = vec![b"h2".to_vec()];
    let tls = tokio_rustls::TlsAcceptor::from(Arc::new(config));
    let (_, file) = proto_dir();
    let server = Server { pool: schema::compile(&[file], &[]).unwrap(), reflection: "v1" };
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap().to_string();
    tokio::spawn(async move {
        while let Ok((tcp, _)) = listener.accept().await {
            let (s, tls) = (server.clone(), tls.clone());
            tokio::spawn(async move {
                let Ok(io) = tls.accept(tcp).await else { return };
                let service = hyper::service::service_fn(move |r| route(s.clone(), r));
                let _ = hyper::server::conn::http2::Builder::new(hyper_util::rt::TokioExecutor::new())
                    .serve_connection(hyper_util::rt::TokioIo::new(io), service).await;
            });
        }
    });
    address
}

#[tokio::test]
async fn unary_over_tls_with_options() {
    let address = serve_tls().await;
    let app = Arc::new(AppSettings { ca_enabled: true, ca_file: fixture("ca.pem"), ..Default::default() });
    let call = async |options: &[(&str, &str)]| {
        let mut req = request(&format!("grpcs://{address}"), "test.v1.Greeter/Unary", r#"{"name":"tls"}"#, vec![]);
        req.options = options.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
        drain(&mut connect(req, Default::default(), app.clone(), None).unwrap()).await
    };
    let events = call(&[]).await;
    assert_eq!(closed(&events), "OK (0)", "{events:?}");
    assert!(messages(&events, "test.v1.Greeter/Unary")[0].text.contains("hi tls"));
    // the certificate also names grpc.test, but not other.test
    assert_eq!(closed(&call(&[("grpc.server_name", "grpc.test")]).await), "OK (0)");
    assert!(closed(&call(&[("grpc.server_name", "other.test")]).await).contains("TLS handshake"));
    // count = 1 is set by the server; the request echo shows that unset fields can be left out
    let sent = |events: &[SessionEvent]| events.iter().find_map(|e| match e { SessionEvent::Sent(m) => Some(m.text.clone()), _ => None }).unwrap();
    assert!(sent(&events).contains("\"big\""));
    assert!(!sent(&call(&[("grpc.include_defaults", "false")]).await).contains("\"big\""));
    assert_eq!(closed(&call(&[("grpc.max_message_mb", "1")]).await), "OK (0)");
}
