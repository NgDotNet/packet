//! Recording forward proxy.
use super::*;
use crate::server::{self, Body as HttpBody, full};
use bytes::Bytes;
use http_body_util::{BodyExt, Full, Limited, StreamBody};
use hyper::{body::{Frame, Incoming}, header};
use hyper_util::rt::TokioIo;
use std::{net::SocketAddr, sync::OnceLock, time::Instant};
use tokio::net::TcpStream;

#[derive(Clone, Debug)]
pub struct Options { pub port: u16, pub url_include: String, pub url_exclude: String, pub methods: Vec<String>, pub skip_static: bool }
impl Default for Options { fn default() -> Self { Self { port: 5005, url_include: String::new(), url_exclude: String::new(), methods: vec![], skip_static: true } } }

const BODY_LIMIT: usize = 5 << 20;
const HOP: [&str; 7] = ["connection", "proxy-connection", "keep-alive", "proxy-authorization", "te", "trailer", "upgrade"];

impl Options {
    fn wants(&self, method: &str, url: &str) -> bool {
        (self.url_include.is_empty() || url.contains(&self.url_include))
            && (self.url_exclude.is_empty() || !url.contains(&self.url_exclude))
            && (self.methods.is_empty() || self.methods.iter().any(|m| m.eq_ignore_ascii_case(method)))
    }
}
fn is_static(path: &str, content_type: &str) -> bool {
    const EXT: [&str; 14] = ["css", "js", "png", "jpg", "jpeg", "gif", "svg", "ico", "woff", "woff2", "ttf", "mp4", "webp", "map"];
    let ext = path.rsplit('/').next().and_then(|f| f.rsplit_once('.')).map(|x| x.1.to_ascii_lowercase());
    ext.is_some_and(|e| EXT.contains(&e.as_str()))
        || ["image/", "font/", "video/", "audio/", "text/css", "javascript"].iter().any(|t| content_type.contains(t))
}

fn key_values(h: &hyper::HeaderMap) -> Vec<KeyValue> {
    h.iter().map(|(k, v)| KeyValue::new(k.as_str(), String::from_utf8_lossy(v.as_bytes()))).collect()
}
fn error(status: u16, msg: &str) -> hyper::Response<HttpBody> {
    hyper::Response::builder().status(status).body(full(msg.to_owned())).unwrap_or_else(|_| hyper::Response::new(full("")))
}
fn entry(request: Request, response: Option<Response>, started: Instant) -> HistoryEntry {
    HistoryEntry { id: new_id(), at_ms: chrono::Utc::now().timestamp_millis(), status: response.as_ref().map(|r| r.status), total_ms: started.elapsed().as_secs_f64() * 1000.0, request, response }
}

/// CONNECT: bytes are relayed untouched, so only the host is known.
async fn tunnel(o: Arc<Options>, tx: Events<HistoryEntry>, mut req: hyper::Request<Incoming>, cancel: CancellationToken) -> hyper::Response<HttpBody> {
    let started = Instant::now();
    let Some(authority) = req.uri().authority().map(|a| a.to_string()) else { return error(400, "CONNECT needs host:port") };
    let upstream = match TcpStream::connect(&authority).await { Ok(s) => s, Err(e) => return error(502, &format!("cannot reach {authority}: {e}")) };
    let url = format!("https://{authority}");
    if o.wants("CONNECT", &url) {
        let request = Request { name: url.clone(), method: "CONNECT".into(), url, ..Default::default() };
        let _ = tx.send(entry(request, None, started));
    }
    tokio::spawn(async move {
        let mut upstream = upstream;
        if let Ok(upgraded) = hyper::upgrade::on(&mut req).await {
            let mut client = TokioIo::new(upgraded);
            tokio::select! { _ = tokio::io::copy_bidirectional(&mut client, &mut upstream) => {}, _ = cancel.cancelled() => {} }
        }
    });
    hyper::Response::new(full(""))
}

async fn forward(o: Arc<Options>, tx: Events<HistoryEntry>, req: hyper::Request<Incoming>, own_port: u16) -> hyper::Response<HttpBody> {
    let started = Instant::now();
    let (mut parts, body) = req.into_parts();
    let Some(host) = parts.uri.host().map(str::to_owned) else { return error(400, "this is a proxy: send absolute http:// URLs") };
    let port = parts.uri.port_u16().unwrap_or(80);
    let bare = host.trim_start_matches('[').trim_end_matches(']').to_owned();
    if port == own_port && matches!(bare.as_str(), "127.0.0.1" | "localhost" | "::1") { return error(400, "proxy loop"); }
    let url = parts.uri.to_string();
    let Ok(body) = Limited::new(body, 50 << 20).collect().await else { return error(413, "request body too large") };
    let body = body.to_bytes();
    let request_headers = key_values(&parts.headers);

    let stream = match TcpStream::connect((bare.as_str(), port)).await { Ok(s) => s, Err(e) => return error(502, &format!("cannot reach {host}:{port}: {e}")) };
    let (mut sender, conn) = match hyper::client::conn::http1::Builder::new().preserve_header_case(true).handshake(TokioIo::new(stream)).await {
        Ok(x) => x,
        Err(e) => return error(502, &e.to_string()),
    };
    tokio::spawn(conn);
    if !parts.headers.contains_key(header::HOST) {
        if let Some(a) = parts.uri.authority().and_then(|a| header::HeaderValue::from_str(a.as_str()).ok()) { parts.headers.insert(header::HOST, a); }
    }
    for h in HOP { parts.headers.remove(h); }
    parts.uri = parts.uri.path_and_query().map(|p| p.as_str()).unwrap_or("/").parse().unwrap_or_default();
    parts.version = hyper::Version::HTTP_11;
    let method = parts.method.to_string();
    let response = match sender.send_request(hyper::Request::from_parts(parts, Full::new(body.clone()))).await {
        Ok(r) => r,
        Err(e) => return error(502, &e.to_string()),
    };

    let (mut head, mut upstream) = response.into_parts();
    let response_headers = key_values(&head.headers);
    let content_type = head.headers.get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).unwrap_or_default().to_ascii_lowercase();
    let path = url.split('?').next().unwrap_or_default();
    let record = o.wants(&method, &url) && !(o.skip_static && is_static(path, &content_type));
    for h in HOP { head.headers.remove(h); }

    let (frames, rx) = tokio::sync::mpsc::channel::<Result<Frame<Bytes>, hyper::Error>>(16);
    let status = head.status;
    // Tee: the client gets every byte as it arrives, the recording keeps at most BODY_LIMIT.
    tokio::spawn(async move {
        let mut kept = Vec::new();
        let mut truncated = false;
        let mut wire = 0u64;
        while let Some(frame) = upstream.frame().await {
            if let Ok(f) = &frame {
                if let Some(data) = f.data_ref() {
                    wire += data.len() as u64;
                    let room = BODY_LIMIT - kept.len();
                    truncated |= data.len() > room;
                    kept.extend_from_slice(&data[..data.len().min(room)]);
                }
            }
            if frames.send(frame).await.is_err() { break; }
        }
        if !record { return; }
        let (base, query) = url.split_once('?').unwrap_or((&url, ""));
        let text = String::from_utf8_lossy(&body[..body.len().min(BODY_LIMIT)]).into_owned();
        let lang = match text.trim_start().chars().next() { Some('{' | '[') => RawLang::Json, Some('<') => RawLang::Xml, _ => RawLang::Text };
        let request = Request {
            name: base.to_owned(), method: method.clone(), url: base.to_owned(),
            params: url::form_urlencoded::parse(query.as_bytes()).map(|(k, v)| KeyValue::new(k, v)).collect(),
            headers: request_headers.iter().filter(|h| !HOP.contains(&h.key.as_str()) && h.key != "host" && h.key != "content-length").cloned().collect(),
            body: if text.is_empty() { Body::None } else { Body::Raw { lang, text: text.clone() } },
            ..Default::default()
        };
        let response = Response {
            status: status.as_u16(), reason: status.canonical_reason().unwrap_or_default().into(), headers: response_headers,
            body: kept, truncated, response_body_bytes: wire, request_body_bytes: body.len() as u64,
            sent: SentRequest { method, url: url.clone(), headers: request_headers, body_preview: text.chars().take(4096).collect() },
            ..Default::default()
        };
        let _ = tx.send(entry(request, Some(response), started));
    });
    let stream = futures_util::stream::unfold(rx, |mut rx| async move { rx.recv().await.map(|f| (f, rx)) });
    hyper::Response::from_parts(head, HttpBody::new(StreamBody::new(stream)))
}

/// Forward proxy on 127.0.0.1. Plain HTTP is recorded; CONNECT is tunnelled and recorded as host only.
pub async fn start(o: Options, tx: Events<HistoryEntry>, cancel: CancellationToken) -> anyhow::Result<SocketAddr> {
    let port = o.port;
    let o = Arc::new(o);
    let own = Arc::new(OnceLock::new());
    let (own2, stop) = (own.clone(), cancel.clone());
    let addr = server::serve(port, cancel, Arc::new(move |req| {
        let (o, tx, stop) = (o.clone(), tx.clone(), stop.clone());
        let own_port = *own2.get().unwrap_or(&0);
        Box::pin(async move {
            if req.method() == hyper::Method::CONNECT { tunnel(o, tx, req, stop).await } else { forward(o, tx, req, own_port).await }
        })
    })).await?;
    let _ = own.set(addr.port());
    Ok(addr)
}
