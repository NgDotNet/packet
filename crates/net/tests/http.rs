use std::convert::Infallible;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use packet_core::*;
use packet_net::{cookies::Jar, http::Client, oauth2};
use bytes::Bytes;
use http_body_util::{BodyExt, Full, StreamBody};
use hyper::body::{Frame, Incoming};
use hyper::service::service_fn;
use hyper_util::rt::{TokioExecutor, TokioIo};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio_util::sync::CancellationToken;

type Req = hyper::Request<Incoming>;
type Res = hyper::Response<Full<Bytes>>;

fn fixture(n: &str) -> String { format!("{}/tests/fixtures/{n}", env!("CARGO_MANIFEST_DIR")) }

fn settings() -> AppSettings {
    let mut s = AppSettings::default();
    s.proxy.use_system = false;
    s.proxy.respect_env = false;
    s
}
fn client() -> Client { Client::new(settings(), Jar::default()) }
fn get(url: impl Into<String>) -> Request { Request { url: url.into(), ..Default::default() } }
async fn send(c: &Client, r: &Request) -> anyhow::Result<Response> { c.send(r, &Auth::None, &RequestSettings::default(), CancellationToken::new()).await }

fn res(status: u16, body: impl Into<Bytes>) -> Res { hyper::Response::builder().status(status).body(Full::new(body.into())).unwrap() }
fn with(mut r: Res, name: &'static str, value: &str) -> Res { r.headers_mut().append(name, value.parse().unwrap()); r }
fn header(r: &Req, n: &str) -> String { r.headers().get(n).and_then(|v| v.to_str().ok()).unwrap_or_default().to_string() }

fn tls_acceptor(require_client: bool) -> tokio_rustls::TlsAcceptor {
    use rustls::pki_types::{CertificateDer, PrivateKeyDer, pem::PemObject};
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let certs = |f: &str| CertificateDer::pem_file_iter(fixture(f)).unwrap().map(Result::unwrap).collect::<Vec<_>>();
    let builder = rustls::ServerConfig::builder_with_provider(provider.clone()).with_safe_default_protocol_versions().unwrap();
    let builder = if require_client {
        let mut roots = rustls::RootCertStore::empty();
        roots.add(certs("ca.pem").remove(0)).unwrap();
        builder.with_client_cert_verifier(rustls::server::WebPkiClientVerifier::builder_with_provider(Arc::new(roots), provider).build().unwrap())
    } else {
        builder.with_no_client_auth()
    };
    let mut cfg = builder.with_single_cert(certs("server.pem"), PrivateKeyDer::from_pem_file(fixture("server.key")).unwrap()).unwrap();
    cfg.alpn_protocols = vec![b"h2".to_vec(), b"http/1.1".to_vec()];
    Arc::new(cfg).into()
}

/// Returns "127.0.0.1:port" and a counter of accepted connections.
async fn serve<F, Fut>(tls: Option<tokio_rustls::TlsAcceptor>, f: F) -> (String, Arc<AtomicUsize>)
where F: Fn(Req) -> Fut + Clone + Send + 'static, Fut: Future<Output = Res> + Send + 'static {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap().to_string();
    let count = Arc::new(AtomicUsize::new(0));
    let counter = count.clone();
    tokio::spawn(async move {
        loop {
            let (s, _) = l.accept().await.unwrap();
            counter.fetch_add(1, Ordering::SeqCst);
            let (f, tls) = (f.clone(), tls.clone());
            tokio::spawn(async move {
                let svc = service_fn(move |r| { let fut = f(r); async move { Ok::<_, Infallible>(fut.await) } });
                let server = hyper_util::server::conn::auto::Builder::new(TokioExecutor::new());
                match tls {
                    None => { let _ = server.serve_connection(TokioIo::new(s), svc).await; }
                    Some(a) => if let Ok(s) = a.accept(s).await { let _ = server.serve_connection(TokioIo::new(s), svc).await; },
                }
            });
        }
    });
    (addr, count)
}

/// Echoes the request head and body exactly as received.
async fn raw_echo() -> String {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap().to_string();
    tokio::spawn(async move {
        loop {
            let (mut s, _) = l.accept().await.unwrap();
            tokio::spawn(async move {
                let data = read_request(&mut s).await;
                let head = format!("HTTP/1.1 200 OK\r\nX-MiXed: Yes\r\nConnection: close\r\nContent-Length: {}\r\n\r\n", data.len());
                s.write_all(head.as_bytes()).await.unwrap();
                s.write_all(&data).await.unwrap();
            });
        }
    });
    addr
}

async fn read_request(s: &mut TcpStream) -> Vec<u8> {
    let mut data = vec![];
    let mut buf = [0; 4096];
    loop {
        let n = s.read(&mut buf).await.unwrap();
        data.extend_from_slice(&buf[..n]);
        if let Some(end) = data.windows(4).position(|w| w == b"\r\n\r\n") {
            let head = String::from_utf8_lossy(&data[..end]).to_ascii_lowercase();
            let len = head.lines().find_map(|l| l.strip_prefix("content-length: ")).map_or(0, |v| v.parse::<usize>().unwrap());
            if data.len() >= end + 4 + len { return data; }
        }
        if n == 0 { return data; }
    }
}

#[tokio::test]
async fn wire_format_headers_url_and_auto_headers() {
    let addr = raw_echo().await;
    let mut r = get(format!("{addr}/users/:id/a b"));
    r.path_vars = vec![KeyValue::new("id", "x/y")];
    r.params = vec![KeyValue::new("q", "a&b c"), KeyValue { enabled: false, ..KeyValue::new("off", "1") }, KeyValue::new("p", "%41%")];
    r.headers = vec![KeyValue::new("X-API-key", "K"), KeyValue::new("user-agent", "me")];
    r.settings.disabled_auto_headers = vec![];
    let c = client();
    let rs = RequestSettings { disabled_auto_headers: vec!["accept".into()], ..Default::default() };
    let out = c.send(&r, &Auth::Bearer { token: "t".into() }, &rs, CancellationToken::new()).await.unwrap();
    let text = out.text();
    assert!(text.starts_with("GET /users/x%2Fy/a%20b?q=a%26b%20c&p=%41%25 HTTP/1.1\r\nHost: "), "{text}");
    for want in ["X-API-key: K\r\n", "user-agent: me\r\n", "Authorization: Bearer t\r\n", "Accept-Encoding: gzip, deflate, br\r\n", "Cache-Control: no-cache\r\n", "Packet-Token: ", "Connection: keep-alive\r\n"] {
        assert!(text.contains(want), "missing {want} in {text}");
    }
    assert!(!text.contains("Accept: */*") && !text.contains("User-Agent: Packet") && !text.contains("Content-Length"));
    assert_eq!(out.headers[0].key, "X-MiXed");
    assert_eq!((out.net.http_version.as_str(), out.status, out.reason.as_str()), ("HTTP/1.1", 200, "OK"));
    assert!(out.timings.total_ms > 0.0 && out.request_header_bytes > 0 && out.net.remote_addr.starts_with("127.0.0.1"));
    assert!(c.auto_headers(&r, &rs).iter().any(|h| h.key == "Host"));
    assert!(c.auto_headers(&r, &rs).iter().all(|h| h.key != "User-Agent" && h.key != "Accept"));

    r.url = format!("{addr}/p|{{x}}");
    r.params = vec![KeyValue::new("q", "{a}")];
    let rs = RequestSettings { encode_url: Some(false), ..Default::default() };
    let out = c.send(&r, &Auth::None, &rs, CancellationToken::new()).await.unwrap();
    assert!(out.text().starts_with("GET /p|{x}?q={a} HTTP/1.1"), "{}", out.text());
}

#[tokio::test]
async fn body_modes_and_file_sandbox() {
    let addr = raw_echo().await;
    let dir = std::env::temp_dir().join(format!("packet-net-{}", std::process::id()));
    std::fs::create_dir_all(dir.join("work")).unwrap();
    let big = vec![b'z'; 300_000];
    std::fs::write(dir.join("work/a.txt"), &big).unwrap();
    std::fs::write(dir.join("secret.txt"), "s").unwrap();
    let mut s = settings();
    s.working_dir = dir.join("work").to_string_lossy().into_owned();
    let c = Client::new(s.clone(), Jar::default());
    let mut r = Request { method: "POST".into(), url: addr.clone(), ..Default::default() };

    r.body = Body::Binary { path: "a.txt".into() };
    let t = send(&c, &r).await.unwrap().text();
    assert!(t.contains("Content-Type: text/plain\r\nContent-Length: 300000\r\n") && t.ends_with("zzz"), "{}", &t[..300]);

    r.body = Body::FormData { parts: vec![FormPart { key: "k".into(), value: "v".into(), ..Default::default() }, FormPart { key: "f".into(), is_file: true, files: vec!["a.txt".into()], ..Default::default() }] };
    let out = send(&c, &r).await.unwrap();
    let t = out.text();
    assert!(t.contains("multipart/form-data; boundary=---") && t.contains("name=\"k\"\r\n\r\nv\r\n") && t.contains("name=\"f\"; filename=\"a.txt\"\r\nContent-Type: text/plain"));
    assert!(out.sent.body_preview.contains("<file "));

    r.body = Body::UrlEncoded { fields: vec![KeyValue::new("a", "1 2"), KeyValue::new("b", "&")] };
    assert!(send(&c, &r).await.unwrap().text().ends_with("\r\n\r\na=1+2&b=%26"));
    r.body = Body::GraphQl { query: "{ a }".into(), variables: "{\"x\": 1}".into(), operation: String::new() };
    assert!(send(&c, &r).await.unwrap().text().ends_with("{\"query\":\"{ a }\",\"variables\":{\"x\": 1}}"));
    r.body = Body::Raw { lang: RawLang::Xml, text: "<a/>".into() };
    assert!(send(&c, &r).await.unwrap().text().contains("Content-Type: application/xml\r\nContent-Length: 4\r\n"));
    r.method = "GET".into();
    assert!(!send(&c, &r).await.unwrap().text().contains("<a/>"));

    r.method = "POST".into();
    r.body = Body::Binary { path: "../secret.txt".into() };
    assert!(send(&c, &r).await.unwrap_err().to_string().contains("outside the working directory"));
    s.read_outside_working_dir = true;
    assert!(send(&Client::new(s, Jar::default()), &r).await.unwrap().text().ends_with("\r\n\r\ns"));
    std::fs::remove_dir_all(dir).ok();
}

async fn compress(enc: &str, data: &[u8]) -> Vec<u8> {
    use async_compression::tokio::bufread::*;
    let mut out = vec![];
    match enc {
        "gzip" => GzipEncoder::new(data).read_to_end(&mut out).await,
        "br" => BrotliEncoder::new(data).read_to_end(&mut out).await,
        "zstd" => ZstdEncoder::new(data).read_to_end(&mut out).await,
        _ => ZlibEncoder::new(data).read_to_end(&mut out).await,
    }.unwrap();
    out
}

#[tokio::test]
async fn decompression_chunked_and_size_cap() {
    let (addr, _) = serve(None, |r: Req| async move {
        let enc = r.uri().path().trim_start_matches('/').to_string();
        let data = "hello ".repeat(1000);
        with(res(200, compress(&enc, data.as_bytes()).await), "content-encoding", &enc)
    }).await;
    let c = client();
    for enc in ["gzip", "br", "zstd", "deflate"] {
        let out = send(&c, &get(format!("{addr}/{enc}"))).await.unwrap();
        assert_eq!(out.body.len(), 6000, "{enc}");
        assert!(out.response_body_bytes < 1000 && !out.truncated);
        let rs = RequestSettings { max_response_bytes: Some(100), ..Default::default() };
        let out = c.send(&get(format!("{addr}/{enc}")), &Auth::None, &rs, CancellationToken::new()).await.unwrap();
        assert!(out.truncated && out.body.len() <= 100, "{enc}");
    }
    let (addr, _) = serve_stream(vec!["ab", "cd", "ef"], "text/plain").await;
    assert_eq!(send(&c, &get(addr)).await.unwrap().text(), "abcdef");
}

/// A chunked response delivered piece by piece; never ends when `pieces` ends with "HANG".
async fn serve_stream(pieces: Vec<&'static str>, content_type: &'static str) -> (String, ()) {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap().to_string();
    tokio::spawn(async move {
        loop {
            let (s, _) = l.accept().await.unwrap();
            let pieces = pieces.clone();
            tokio::spawn(async move {
                let svc = service_fn(move |_: Req| {
                    let pieces = pieces.clone();
                    async move {
                        let body = futures_util::stream::unfold(pieces.into_iter(), |mut it| async move {
                            let p = it.next()?;
                            tokio::time::sleep(std::time::Duration::from_millis(if p == "HANG" { 60_000 } else { 5 })).await;
                            Some((Ok::<_, Infallible>(Frame::data(Bytes::from(p))), it))
                        });
                        Ok::<_, Infallible>(hyper::Response::builder().header("content-type", content_type).body(StreamBody::new(Box::pin(body)).boxed()).unwrap())
                    }
                });
                let _ = hyper::server::conn::http1::Builder::new().serve_connection(TokioIo::new(s), svc).await;
            });
        }
    });
    (addr, ())
}

#[tokio::test]
async fn sse_events_and_cancel() {
    let (addr, _) = serve_stream(vec!["data: one\n\n", "event: e\ndata: two\n\n", "HANG"], "text/event-stream").await;
    let cancel = CancellationToken::new();
    let mut rx = client().send_streaming(get(addr), Auth::None, Default::default(), cancel.clone());
    assert!(matches!(rx.recv().await, Some(SessionEvent::Connected { .. })));
    let Some(SessionEvent::Received(a)) = rx.recv().await else { panic!() };
    let Some(SessionEvent::Received(b)) = rx.recv().await else { panic!() };
    assert_eq!((a.text.as_str(), b.label.as_str(), b.text.as_str()), ("one", "e", "two"));
    cancel.cancel();
    assert!(matches!(rx.recv().await, Some(SessionEvent::Closed { reason }) if reason == "cancelled"));
}

#[tokio::test]
async fn timeout_and_cancel() {
    let (addr, _) = serve(None, |_| async { tokio::time::sleep(std::time::Duration::from_secs(60)).await; res(200, "") }).await;
    let c = client();
    let rs = RequestSettings { timeout_ms: Some(50), ..Default::default() };
    let e = c.send(&get(addr.clone()), &Auth::None, &rs, CancellationToken::new()).await.unwrap_err();
    assert!(e.to_string().contains("timed out"), "{e}");
    let cancel = CancellationToken::new();
    cancel.cancel();
    assert!(c.send(&get(addr), &Auth::None, &Default::default(), cancel).await.unwrap_err().to_string().contains("cancelled"));
}

#[tokio::test]
async fn redirects_and_cookies() {
    let (other, _) = serve(None, |r: Req| async move { res(200, format!("{} auth={} cookie={}", r.method(), header(&r, "authorization"), header(&r, "cookie"))) }).await;
    let other2 = other.replace("127.0.0.1", "localhost");
    let (addr, _) = serve(None, move |r: Req| {
        let other = other2.clone();
        async move {
            let echo = format!("{} auth={} cookie={} referer={}", r.method(), header(&r, "authorization"), header(&r, "cookie"), header(&r, "referer"));
            match r.uri().path() {
                "/302" => with(with(res(302, "x"), "location", "/end"), "set-cookie", "sid=1; Path=/"),
                "/307" => with(res(307, ""), "location", "/end"),
                "/loop" => with(res(302, ""), "location", "/loop"),
                "/cross" => with(res(302, ""), "location", &format!("http://{other}/")),
                _ => res(200, echo),
            }
        }
    }).await;
    let auth = Auth::Bearer { token: "t".into() };
    let go = async |c: &Client, path: &str, rs: RequestSettings| {
        let r = Request { method: "POST".into(), url: format!("http://{addr}{path}"), ..Default::default() };
        c.send(&r, &auth, &rs, CancellationToken::new()).await
    };
    let c = client();
    let out = go(&c, "/302", Default::default()).await.unwrap();
    assert_eq!(out.text(), format!("GET auth=Bearer t cookie=sid=1 referer=http://{addr}/302"));
    assert_eq!((out.redirects.len(), out.redirects[0].status, out.cookies.len()), (1, 302, 1));
    assert!(go(&c, "/307", Default::default()).await.unwrap().text().starts_with("POST "));
    let keep = RequestSettings { keep_method_on_redirect: Some(true), strip_referer_on_redirect: Some(true), ..Default::default() };
    let t = go(&c, "/302", keep).await.unwrap().text();
    assert!(t.starts_with("POST ") && t.ends_with("referer="), "{t}");
    assert!(go(&c, "/loop", RequestSettings { max_redirects: Some(3), ..Default::default() }).await.unwrap_err().to_string().contains("maximum number"));
    assert_eq!(go(&c, "/302", RequestSettings { follow_redirects: Some(false), ..Default::default() }).await.unwrap().status, 302);
    assert_eq!(go(&c, "/cross", Default::default()).await.unwrap().text(), "GET auth= cookie=");
    let keep = RequestSettings { keep_auth_on_redirect: Some(true), ..Default::default() };
    assert!(go(&c, "/cross", keep).await.unwrap().text().contains("auth=Bearer t"));
    let off = client();
    let no_jar = RequestSettings { disable_cookies: Some(true), ..Default::default() };
    assert!(go(&off, "/302", no_jar).await.unwrap().text().contains("cookie= "));
    assert!(off.jar.0.read().is_empty());
}

#[tokio::test]
async fn digest_and_ntlm_handshakes_reuse_the_connection() {
    let (addr, conns) = serve(None, |r: Req| async move {
        let auth = header(&r, "authorization");
        if auth.starts_with("Digest ") && auth.contains("uri=\"/d?x=1\"") && auth.contains("qop=auth") { return res(200, "digest ok"); }
        if let Some(t) = auth.strip_prefix("NTLM ") {
            use base64::Engine;
            let b64 = base64::engine::general_purpose::STANDARD;
            let msg = b64.decode(t).unwrap();
            if msg[8] == 3 { return res(200, "ntlm ok"); }
            let mut type2 = b"NTLMSSP\0\x02\0\0\0".to_vec();
            type2.extend([0; 8]);
            type2.extend(0x0088_0201u32.to_le_bytes());
            type2.extend([1, 2, 3, 4, 5, 6, 7, 8]);
            type2.extend([0; 8]);
            type2.extend([4, 0, 4, 0, 48, 0, 0, 0]);
            type2.extend([0; 4]);
            return with(res(401, "no"), "www-authenticate", &format!("NTLM {}", b64.encode(type2)));
        }
        if r.uri().path() == "/n" { return with(res(401, "no"), "www-authenticate", "NTLM"); }
        with(res(401, "no"), "www-authenticate", "Digest realm=\"r\", nonce=\"n\", qop=\"auth\"")
    }).await;
    let c = client();
    let params = |v: &[(&str, &str)]| v.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect::<indexmap::IndexMap<_, _>>();
    let auth = Auth::Digest { params: params(&[("username", "u"), ("password", "p")]) };
    let out = c.send(&get(format!("{addr}/d?x=1")), &auth, &Default::default(), CancellationToken::new()).await.unwrap();
    assert_eq!((out.text().as_str(), conns.load(Ordering::SeqCst)), ("digest ok", 1));
    let auth = Auth::Digest { params: params(&[("disableRetryRequest", "true")]) };
    assert_eq!(c.send(&get(format!("{addr}/d?x=1")), &auth, &Default::default(), CancellationToken::new()).await.unwrap().status, 401);
    let before = conns.load(Ordering::SeqCst);
    let auth = Auth::Ntlm { params: params(&[("username", "DOM\\u"), ("password", "p")]) };
    let out = c.send(&get(format!("{addr}/n")), &auth, &Default::default(), CancellationToken::new()).await.unwrap();
    assert_eq!((out.text().as_str(), conns.load(Ordering::SeqCst) - before), ("ntlm ok", 1));
}

#[tokio::test]
async fn tls_verification_versions_and_h2() {
    let (addr, _) = serve(Some(tls_acceptor(false)), |r: Req| async move { res(200, format!("{:?} {}", r.version(), header(&r, "user-agent").len() > 0)) }).await;
    let url = format!("https://{addr}/");
    let e = send(&client(), &get(url.clone())).await.unwrap_err().to_string();
    assert!(e.contains("Self-signed") || e.contains("unknown certificate authority"), "{e}");

    let off = RequestSettings { verify_tls: Some(false), ..Default::default() };
    let out = client().send(&get(url.clone()), &Auth::None, &off, CancellationToken::new()).await.unwrap();
    assert!(out.net.tls_error.is_some());

    let mut s = settings();
    s.ca_enabled = true;
    s.ca_file = fixture("ca.pem");
    let c = Client::new(s, Jar::default());
    let out = send(&c, &get(url.clone())).await.unwrap();
    assert_eq!((out.text().as_str(), out.net.http_version.as_str(), out.net.tls_protocol.as_str()), ("HTTP/2.0 true", "HTTP/2", "TLSv1.3"));
    assert_eq!((out.net.cert_cn.as_str(), out.net.issuer_cn.as_str()), ("localhost", "Packet Test CA"));
    assert!(out.net.tls_error.is_none() && out.timings.tls_ms > 0.0 && !out.net.cipher.is_empty() && !out.net.cert_expires.is_empty());

    let rs = RequestSettings { version: Some(HttpVersion::Http1), disabled_tls: Some(vec!["TLSv1_3".into()]), ciphers: Some(vec!["ECDHE-ECDSA-AES256-GCM-SHA384".into()]), ..Default::default() };
    let out = c.send(&get(url.clone()), &Auth::None, &rs, CancellationToken::new()).await.unwrap();
    assert_eq!((out.net.http_version.as_str(), out.net.tls_protocol.as_str()), ("HTTP/1.1", "TLSv1.2"));
    assert!(out.net.cipher.contains("AES_256_GCM"), "{}", out.net.cipher);
    let rs = RequestSettings { disabled_tls: Some(vec!["TLSv1_2".into(), "TLSv1_3".into()]), ..Default::default() };
    assert!(c.send(&get(url), &Auth::None, &rs, CancellationToken::new()).await.unwrap_err().to_string().contains("1.0 and 1.1"));
}

#[tokio::test]
async fn client_certificates() {
    let (addr, _) = serve(Some(tls_acceptor(true)), |_| async { res(200, "in") }).await;
    let port: u16 = addr.rsplit(':').next().unwrap().parse().unwrap();
    let base = ClientCert { host: "127.0.0.1".into(), port: Some(port), ..Default::default() };
    let pem = ClientCert { crt: fixture("client.pem"), key: fixture("client.key"), ..base.clone() };
    let enc = ClientCert { key: fixture("client-enc.key"), passphrase: "secret".into(), ..pem.clone() };
    let pfx = ClientCert { pfx: fixture("client.pfx"), passphrase: "secret".into(), ..base.clone() };
    let run = async |certs: Vec<ClientCert>| {
        let mut s = settings();
        (s.ca_enabled, s.ca_file, s.client_certs) = (true, fixture("ca.pem"), certs);
        send(&Client::new(s, Jar::default()), &get(format!("https://{addr}/"))).await
    };
    for cert in [pem.clone(), enc, pfx] { assert_eq!(run(vec![cert]).await.unwrap().text(), "in"); }
    assert!(run(vec![]).await.is_err());
    assert!(run(vec![ClientCert { port: Some(port.wrapping_add(1)), ..pem }]).await.is_err());
}

/// HTTP proxy (absolute-form and CONNECT) and SOCKS5, each recording what it saw.
async fn proxy(socks: bool) -> (u16, Arc<parking_lot::Mutex<Vec<String>>>) {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    let log = Arc::new(parking_lot::Mutex::new(vec![]));
    let seen = log.clone();
    tokio::spawn(async move {
        loop {
            let (mut s, _) = l.accept().await.unwrap();
            let seen = seen.clone();
            tokio::spawn(async move {
                if socks {
                    let mut h = [0; 2];
                    s.read_exact(&mut h).await.unwrap();
                    s.read_exact(&mut vec![0; h[1] as usize]).await.unwrap();
                    s.write_all(&[5, 0]).await.unwrap();
                    let mut head = [0; 4];
                    s.read_exact(&mut head).await.unwrap();
                    let host = if head[3] == 3 {
                        let mut name = vec![0; s.read_u8().await.unwrap() as usize];
                        s.read_exact(&mut name).await.unwrap();
                        String::from_utf8(name).unwrap()
                    } else {
                        let mut ip = [0; 4];
                        s.read_exact(&mut ip).await.unwrap();
                        std::net::Ipv4Addr::from(ip).to_string()
                    };
                    let port = s.read_u16().await.unwrap();
                    seen.lock().push(format!("SOCKS {host}:{port}"));
                    let mut up = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
                    s.write_all(&[5, 0, 0, 1, 127, 0, 0, 1, 0, 0]).await.unwrap();
                    let _ = tokio::io::copy_bidirectional(&mut s, &mut up).await;
                    return;
                }
                let data = read_request(&mut s).await;
                let text = String::from_utf8_lossy(&data).into_owned();
                seen.lock().push(text.clone());
                if let Some(rest) = text.strip_prefix("CONNECT ") {
                    let target = rest.split_whitespace().next().unwrap().to_string();
                    let mut up = TcpStream::connect(target).await.unwrap();
                    s.write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n").await.unwrap();
                    let _ = tokio::io::copy_bidirectional(&mut s, &mut up).await;
                } else {
                    s.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 7\r\nConnection: close\r\n\r\nproxied").await.unwrap();
                }
            });
        }
    });
    (port, log)
}

#[tokio::test]
async fn proxies() {
    let (port, log) = proxy(false).await;
    let mut s = settings();
    s.proxy = ProxySettings { custom: true, host: "127.0.0.1".into(), port, username: "u".into(), password: "p".into(), ..Default::default() };
    let c = Client::new(s.clone(), Jar::default());
    assert_eq!(send(&c, &get("http://upstream.invalid/x?y=1")).await.unwrap().text(), "proxied");
    let seen = log.lock()[0].clone();
    assert!(seen.starts_with("GET http://upstream.invalid/x?y=1 HTTP/1.1") && seen.contains("Proxy-Authorization: Basic dTpw"), "{seen}");

    let (tls, _) = serve(Some(tls_acceptor(false)), |_| async { res(200, "secure") }).await;
    let off = RequestSettings { verify_tls: Some(false), ..Default::default() };
    let out = c.send(&get(format!("https://{tls}/")), &Auth::None, &off, CancellationToken::new()).await.unwrap();
    assert_eq!(out.text(), "secure");
    assert!(log.lock()[1].starts_with(&format!("CONNECT {tls} HTTP/1.1")));

    let (plain, _) = serve(None, |_| async { res(200, "via socks") }).await;
    let (sport, slog) = proxy(true).await;
    s.proxy = ProxySettings { custom: true, scheme: "socks5h".into(), host: "127.0.0.1".into(), port: sport, ..Default::default() };
    let url = format!("http://{}/", plain.replace("127.0.0.1", "localhost"));
    assert_eq!(send(&Client::new(s.clone(), Jar::default()), &get(url.clone())).await.unwrap().text(), "via socks");
    assert!(slog.lock()[0].starts_with("SOCKS localhost:"));
    s.proxy.bypass = "localhost".into();
    send(&Client::new(s, Jar::default()), &get(url)).await.unwrap();
    assert_eq!(slog.lock().len(), 1);
}

#[tokio::test]
async fn oauth2_grants_and_refresh() {
    let (addr, _) = serve(None, |r: Req| async move {
        let auth = header(&r, "authorization");
        let body = String::from_utf8(r.into_body().collect().await.unwrap().to_bytes().to_vec()).unwrap();
        if body.contains("grant_type=bad") || body.contains("refresh_token=stale") { return res(400, r#"{"error":"invalid_grant","error_description":"nope"}"#); }
        let grant = body.split('&').find_map(|p| p.strip_prefix("grant_type=")).unwrap().to_string();
        let ok = match grant.as_str() {
            "client_credentials" => auth.starts_with("Basic "),
            "password" => body.contains("username=u") && body.contains("client_id=id"),
            "authorization_code" => body.contains("code=C") && body.contains("code_verifier="),
            _ => body.contains("refresh_token=R"),
        };
        let refresh = if grant == "refresh_token" { "" } else { r#","refresh_token":"R""# };
        res(if ok { 200 } else { 400 }, format!(r#"{{"access_token":"A-{grant}","token_type":"Bearer","expires_in":"30"{refresh}}}"#))
    }).await;
    let c = client();
    let mut cfg = OAuth2 { grant: Grant::ClientCredentials, token_url: format!("http://{addr}/token"), auth_url: format!("http://{addr}/auth"), client_id: "id".into(), client_secret: "s".into(), redirect_uri: "http://127.0.0.1:0/callback".into(), ..Default::default() };
    let no_browser = |_: &str| {};
    let t = oauth2::acquire(&c, &cfg, no_browser, CancellationToken::new()).await.unwrap();
    assert_eq!((t.access_token.as_str(), t.expires_in), ("A-client_credentials", Some(30)));
    assert!(oauth2::needs_refresh(&t));
    cfg.token = t;
    let r = oauth2::refresh(&c, &cfg).await.unwrap();
    assert_eq!((r.access_token.as_str(), r.refresh_token.as_str()), ("A-refresh_token", "R"));
    cfg.token.refresh_token = "stale".into();
    assert!(oauth2::refresh(&c, &cfg).await.unwrap_err().to_string().contains("invalid_grant: nope"));

    (cfg.grant, cfg.client_auth_in_body, cfg.username) = (Grant::Password, true, "u".into());
    assert_eq!(oauth2::acquire(&c, &cfg, no_browser, CancellationToken::new()).await.unwrap().access_token, "A-password");

    // The fake browser follows the authorization URL straight back to the loopback listener.
    let browser = |implicit: bool| move |u: &str| {
        let u = url::Url::parse(u).unwrap();
        let q: std::collections::HashMap<_, _> = u.query_pairs().into_owned().collect();
        let redirect = url::Url::parse(&q["redirect_uri"]).unwrap();
        let answer = if implicit { "access_token=I".to_string() } else { "code=C".to_string() };
        let (port, target) = (redirect.port().unwrap(), format!("{}?{answer}&state={}", redirect.path(), q["state"]));
        if !implicit { assert_eq!(q["code_challenge_method"], "S256"); }
        tokio::spawn(async move {
            let mut s = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
            s.write_all(format!("GET {target} HTTP/1.1\r\nHost: x\r\n\r\n").as_bytes()).await.unwrap();
            let _ = s.read_to_end(&mut vec![]).await;
        });
    };
    cfg.grant = Grant::AuthorizationCodePkce;
    assert_eq!(oauth2::acquire(&c, &cfg, browser(false), CancellationToken::new()).await.unwrap().access_token, "A-authorization_code");
    cfg.grant = Grant::Implicit;
    assert_eq!(oauth2::acquire(&c, &cfg, browser(true), CancellationToken::new()).await.unwrap().access_token, "I");
    cfg.redirect_uri = "https://example.com/cb".into();
    assert!(oauth2::acquire(&c, &cfg, no_browser, CancellationToken::new()).await.unwrap_err().to_string().contains("loopback"));
}

#[test]
fn asymmetric_signing_keys() {
    use packet_net::auth::{Outgoing, apply, fields};
    let params = |v: &[(&str, &str)]| v.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect::<indexmap::IndexMap<_, _>>();
    let pem = |n: &str| std::fs::read_to_string(fixture(n)).unwrap();
    let sign = |a: Auth| {
        let mut url = url::Url::parse("http://h.test/p").unwrap();
        let mut headers = vec![];
        apply(&a, &mut Outgoing { method: "GET", url: &mut url, headers: &mut headers, body: b"" }).unwrap();
        headers.pop().map(|h| h.value).unwrap_or_else(|| url.to_string())
    };
    let (rsa, ec) = (pem("rsa.key"), pem("server.key"));
    for m in ["RSA-SHA1", "RSA-SHA256", "RSA-SHA512"] {
        assert!(sign(Auth::OAuth1 { params: params(&[("signatureMethod", m), ("privateKey", &rsa)]) }).contains("oauth_signature="));
    }
    for (alg, key) in [("RS256", &rsa), ("PS384", &rsa), ("ES256", &ec)] {
        let v = sign(Auth::Asap { params: params(&[("alg", alg), ("privateKey", key), ("iss", "i"), ("aud", "a"), ("kid", "k")]) });
        assert!(v.starts_with("Bearer ey") && v.split('.').count() == 3, "{v}");
    }
    let der: String = ec.lines().filter(|l| !l.starts_with("-----")).collect();
    let uri = format!("data:application/pkcs8;kid=k;base64,{}", der.replace('+', "%2B").replace('=', "%3D"));
    assert!(sign(Auth::Asap { params: params(&[("alg", "ES256"), ("privateKey", &uri)]) }).starts_with("Bearer ey"));
    let v = sign(Auth::Jwt { params: params(&[("secret", "c2VjcmV0"), ("isSecretBase64Encoded", "true"), ("addTokenTo", "query")]) });
    assert!(v.starts_with("http://h.test/p?token=ey"), "{v}");
    let key = Auth::ApiKey { key: "k".into(), value: "a b".into(), placement: Placement::Query };
    assert_eq!(sign(key), "http://h.test/p?k=a%20b");
    assert!(!fields("oauth1").is_empty() && fields("basic").is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn pool_reuses_connections() {
    let (addr, conns) = serve(None, |_| async { res(200, "ok") }).await;
    let c = client();
    let first = send(&c, &get(addr.clone())).await.unwrap();
    for _ in 0..2999 {
        let out = send(&c.clone(), &get(addr.clone())).await.unwrap();
        assert_eq!((out.timings.dns_ms, out.timings.tcp_ms, out.net.remote_addr.as_str()), (0.0, 0.0, first.net.remote_addr.as_str()));
    }
    assert_eq!(conns.load(Ordering::SeqCst), 1);
    // Ramp up: a burst of 200 new connects would overflow the listen backlog on macOS.
    for n in [50, 100, 150, 200, 200, 200] {
        let all = (0..n).map(|_| { let (c, r) = (c.clone(), get(addr.clone())); tokio::spawn(async move { send(&c, &r).await.unwrap() }) });
        for t in futures_util::future::join_all(all).await { assert_eq!(t.unwrap().status, 200); }
    }
    assert!(conns.load(Ordering::SeqCst) <= 200, "{}", conns.load(Ordering::SeqCst));
    let before = conns.load(Ordering::SeqCst);
    let fresh = c.clone().without_pool();
    for _ in 0..3 { assert!(send(&fresh, &get(addr.clone())).await.unwrap().timings.tcp_ms > 0.0); }
    assert_eq!(conns.load(Ordering::SeqCst) - before, 3);
}

#[tokio::test]
async fn pool_isolates_tls_settings_and_multiplexes_h2() {
    let (addr, conns) = serve(Some(tls_acceptor(false)), |_| async { res(200, "ok") }).await;
    let mut s = settings();
    (s.ca_enabled, s.ca_file) = (true, fixture("ca.pem"));
    let trusted = Client::new(s, Jar::default());
    let url = format!("https://{addr}/");
    for _ in 0..5 { assert_eq!(send(&trusted, &get(url.clone())).await.unwrap().net.cert_cn, "localhost"); }
    assert_eq!(conns.load(Ordering::SeqCst), 1);
    let off = RequestSettings { verify_tls: Some(false), ..Default::default() };
    trusted.send(&get(url.clone()), &Auth::None, &off, CancellationToken::new()).await.unwrap();
    assert_eq!(conns.load(Ordering::SeqCst), 2);
    // Same pool, but the CA is no longer trusted: a verified request must not ride on it.
    let mut distrusting = trusted.clone();
    distrusting.settings = Arc::new(settings());
    let loose = distrusting.send(&get(url.clone()), &Auth::None, &off, CancellationToken::new()).await.unwrap();
    assert!(loose.net.tls_error.is_some());
    assert!(send(&distrusting, &get(url.clone())).await.is_err());
    let h1 = RequestSettings { version: Some(HttpVersion::Http1), ..Default::default() };
    assert_eq!(trusted.send(&get(url), &Auth::None, &h1, CancellationToken::new()).await.unwrap().net.http_version, "HTTP/1.1");
}

/// Answers the first request on each connection, then drops the connection on the second.
async fn one_shot_keepalive() -> (String, Arc<AtomicUsize>) {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap().to_string();
    let count = Arc::new(AtomicUsize::new(0));
    let seen = count.clone();
    tokio::spawn(async move {
        loop {
            let (mut s, _) = l.accept().await.unwrap();
            seen.fetch_add(1, Ordering::SeqCst);
            tokio::spawn(async move {
                read_request(&mut s).await;
                s.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok").await.unwrap();
                read_request(&mut s).await;
            });
        }
    });
    (addr, count)
}

#[tokio::test]
async fn stale_connection_retry_only_when_safe() {
    let (addr, conns) = one_shot_keepalive().await;
    let c = client();
    send(&c, &get(addr.clone())).await.unwrap();
    assert_eq!(send(&c, &get(addr.clone())).await.unwrap().text(), "ok");
    assert_eq!(conns.load(Ordering::SeqCst), 2);
    let post = Request { method: "POST".into(), url: addr, ..Default::default() };
    assert!(send(&c, &post).await.unwrap_err().to_string().contains("without a response"));
    assert_eq!(conns.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn header_limit_and_strictness() {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap().to_string();
    tokio::spawn(async move {
        loop {
            let (mut s, _) = l.accept().await.unwrap();
            read_request(&mut s).await;
            s.write_all(b"HTTP/1.1 200 OK\r\nX-Spaced : 1\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok").await.unwrap();
        }
    });
    let c = client();
    assert!(send(&c, &get(addr.clone())).await.is_err());
    let lenient = RequestSettings { strict_http: Some(false), ..Default::default() };
    assert_eq!(c.send(&get(addr.clone()), &Auth::None, &lenient, CancellationToken::new()).await.unwrap().text(), "ok");
    let small = RequestSettings { max_header_bytes: Some(20), ..lenient };
    assert!(c.send(&get(addr), &Auth::None, &small, CancellationToken::new()).await.unwrap_err().to_string().contains("exceed 20 bytes"));
}

#[tokio::test]
async fn collection_certificates_do_not_share_pooled_connections() {
    let (addr, count) = serve(Some(tls_acceptor(true)), |_| async { res(200, "in") }).await;
    let mut s = settings();
    (s.ca_enabled, s.ca_file) = (true, fixture("ca.pem"));
    let app = Client::new(s, Jar::default());
    let cert = ClientCert { host: "127.0.0.1".into(), crt: fixture("client.pem"), key: fixture("client.key"), ..Default::default() };
    let with_cert = app.for_collection(std::slice::from_ref(&cert), None);
    let url = format!("https://{addr}/");
    assert_eq!(send(&with_cert, &get(url.clone())).await.unwrap().text(), "in");
    assert_eq!(send(&with_cert, &get(url.clone())).await.unwrap().text(), "in");
    assert_eq!(count.load(Ordering::SeqCst), 1);
    // The same pool, but without the certificate the authenticated connection must not be reused.
    assert!(send(&app, &get(url.clone())).await.is_err());
    // A collection certificate wins over an app-wide one for the same host.
    let mut broken = (*app.settings).clone();
    broken.client_certs = vec![ClientCert { crt: "/nonexistent".into(), ..cert.clone() }];
    assert_eq!(send(&Client::new(broken, Jar::default()).for_collection(&[cert], None), &get(url)).await.unwrap().text(), "in");
}
