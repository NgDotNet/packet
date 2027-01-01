//! The send pipeline: headers, auth, cookies, redirects, challenge handshakes and limits.
mod body;
mod connect;
mod decode;
mod h1;
mod pool;
pub mod proxy;
mod sse;
mod tls;
mod transport;
mod url;

use std::sync::Arc;
use std::time::Instant;
use anyhow::{Context, bail};
use packet_core::*;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use crate::auth::{self, Outgoing};
use body::Payload;
use transport::{BodyReader, Link};

const USER_AGENT: &str = concat!("PacketRuntime/", env!("CARGO_PKG_VERSION"));

#[derive(Clone)]
pub struct Client {
    pub settings: Arc<AppSettings>,
    pub jar: crate::cookies::Jar,
    /// Keep-alive connections, shared by clones.
    pool: Option<Arc<pool::Pool>>,
    guard: Option<RedirectGuard>,
}

/// For a redirect target, the values (secrets) that must not be sent there.
pub type RedirectGuard = Arc<dyn Fn(&::url::Url) -> Vec<String> + Send + Sync>;

/// App settings as seen by requests of a collection with its own certificates or proxy.
pub fn collection_settings(app: &AppSettings, certs: &[ClientCert], proxy: Option<&ProxySettings>) -> AppSettings {
    let mut s = app.clone();
    s.client_certs.splice(0..0, certs.iter().cloned());
    if let Some(p) = proxy { s.proxy = p.clone(); }
    s
}

/// Final URL with params and path variables applied.
pub fn build_url(req: &Request, encode: bool) -> anyhow::Result<::url::Url> { Ok(url::assemble(req, encode)?.url) }

fn has(headers: &[KeyValue], name: &str) -> bool { headers.iter().any(|h| h.key.eq_ignore_ascii_case(name)) }
fn find<'a>(headers: &'a [KeyValue], name: &str) -> Option<&'a str> {
    headers.iter().find(|h| h.key.eq_ignore_ascii_case(name)).map(|h| h.value.as_str())
}
fn drop_header(headers: &mut Vec<KeyValue>, name: &str) { headers.retain(|h| !h.key.eq_ignore_ascii_case(name)); }

fn user_headers(req: &Request) -> anyhow::Result<Vec<KeyValue>> {
    let mut out = vec![];
    for h in req.headers.iter().filter(|h| h.enabled && !h.key.trim().is_empty()) {
        let key = h.key.trim();
        http::HeaderName::from_bytes(key.as_bytes()).map_err(|_| anyhow::anyhow!("invalid header name '{key}'"))?;
        anyhow::ensure!(!h.value.contains(['\r', '\n', '\0']), "header '{key}' contains a line break");
        out.push(KeyValue::new(key, h.value.trim()));
    }
    Ok(out)
}

/// Drops headers and auth that carry a forbidden value; a body or URL that does cannot be edited, so it stops there.
async fn withhold(st: &mut State, next: &::url::Url, forbidden: &[String]) -> anyhow::Result<()> {
    if forbidden.is_empty() { return Ok(()); }
    let holds = |s: &str| forbidden.iter().any(|f| s.contains(f.as_str()));
    st.headers.retain(|h| !holds(&h.value));
    let auth = serde_json::to_string(&st.auth)?;
    if forbidden.iter().any(|f| serde_json::to_string(f).is_ok_and(|q| auth.contains(&q[1..q.len() - 1]))) { st.auth = Auth::None; }
    let body = st.payload.bytes().await?;
    let text = String::from_utf8_lossy(&body);
    let form = || ::url::form_urlencoded::parse(&body).any(|(k, v)| holds(&k) || holds(&v));
    let url = percent_encoding::percent_decode_str(next.as_str()).decode_utf8_lossy();
    anyhow::ensure!(!holds(&text) && !form() && !holds(&url), "redirect to '{}' refused: it would send a secret that is not allowed for that host", next.host_str().unwrap_or_default());
    Ok(())
}

/// Everything about one outgoing exchange that can change between redirects.
struct State {
    method: String,
    url: ::url::Url,
    raw: Option<String>,
    headers: Vec<KeyValue>,
    payload: Payload,
    auth: Auth,
}

pub(crate) struct Opened {
    head: h1::Head,
    version: &'static str,
    body: BodyReader,
    net: NetInfo,
    timings: Timings,
    sent: SentRequest,
    redirects: Vec<Hop>,
    set_cookies: Vec<Cookie>,
    url: ::url::Url,
    request_header_bytes: u64,
    request_body_bytes: u64,
}

impl Client {
    pub fn new(settings: AppSettings, jar: crate::cookies::Jar) -> Self { Self { settings: settings.into(), jar, pool: Some(Default::default()), guard: None } }

    /// This client with a collection's certificates (tried before the app-wide ones) and proxy. The cookie jar and
    /// pool stay shared: pool keys include the certificate and proxy, so connections never cross between them.
    pub fn for_collection(&self, certs: &[ClientCert], proxy: Option<&ProxySettings>) -> Self {
        let mut out = self.clone();
        if !certs.is_empty() || proxy.is_some() { out.settings = Arc::new(collection_settings(&self.settings, certs, proxy)); }
        out
    }

    pub fn with_redirect_guard(mut self, guard: RedirectGuard) -> Self {
        self.guard = Some(guard);
        self
    }

    /// Opens a new connection for every send, so that timings include DNS, TCP and TLS.
    pub fn without_pool(mut self) -> Self {
        self.pool = None;
        self
    }

    fn effective(&self, rs: &RequestSettings) -> RequestSettings { rs.over(&self.settings.request) }

    /// Automatic headers not already set by the user and not switched off.
    fn generated(&self, st: &State, rs: &RequestSettings) -> Vec<KeyValue> {
        let off = |n: &str| rs.disabled_auto_headers.iter().any(|d| d.eq_ignore_ascii_case(n));
        let mut out: Vec<KeyValue> = vec![];
        let mut add = |name: &str, value: String| {
            if !off(name) && !has(&st.headers, name) { out.push(KeyValue::new(name, value)); }
        };
        if let Some(host) = st.url.host_str() {
            add("Host", st.url.port().map_or_else(|| host.to_string(), |p| format!("{host}:{p}")));
        }
        add("User-Agent", USER_AGENT.into());
        add("Accept", "*/*".into());
        if self.settings.send_no_cache { add("Cache-Control", "no-cache".into()); }
        if self.settings.send_request_id { add("Packet-Token", uuid::Uuid::new_v4().to_string()); }
        add("Accept-Encoding", "gzip, deflate, br".into());
        add("Connection", "keep-alive".into());
        if !rs.disable_cookies.unwrap_or(false) {
            let jar = self.jar.for_url(&st.url);
            if !jar.is_empty() {
                let v = jar.iter().map(|c| if c.name.is_empty() { c.value.clone() } else { format!("{}={}", c.name, c.value) }).collect::<Vec<_>>().join("; ");
                add("Cookie", v);
            }
        }
        if let Some(ct) = &st.payload.content_type { add("Content-Type", ct.clone()); }
        out
    }

    fn content_length(&self, st: &State, rs: &RequestSettings, headers: &mut Vec<KeyValue>) {
        let off = rs.disabled_auto_headers.iter().any(|d| d.eq_ignore_ascii_case("content-length"));
        let needed = st.payload.len() > 0 || ["POST", "PUT", "PATCH"].iter().any(|m| st.method.eq_ignore_ascii_case(m));
        if needed && !off && !has(headers, "content-length") && !has(headers, "transfer-encoding") {
            headers.push(KeyValue::new("Content-Length", st.payload.len().to_string()));
        }
    }

    /// Automatic headers that `send` would add, for the UI preview.
    pub fn auto_headers(&self, req: &Request, rs: &RequestSettings) -> Vec<KeyValue> {
        let rs = self.effective(rs);
        let headers = user_headers(req).unwrap_or_default();
        let payload = if body::pruned(&req.method, &rs) { Payload::default() } else {
            body::build(&req.body, &self.settings, find(&headers, "content-type")).unwrap_or_default()
        };
        let target = url::assemble(req, rs.encode_url.unwrap_or(true)).ok();
        let has_url = target.is_some();
        let url = target.map(|t| t.url).unwrap_or_else(|| ::url::Url::parse("http://invalid.invalid/").unwrap());
        let st = State { method: req.method.clone(), url, raw: None, headers, payload, auth: Auth::None };
        let mut out = self.generated(&st, &rs);
        out.iter_mut().filter(|h| h.key == "Packet-Token").for_each(|h| h.value = "<calculated when sent>".into());
        if !has_url { out.retain(|h| h.key != "Host" && h.key != "Cookie"); }
        let mut all = st.headers.clone();
        let before = all.len();
        self.content_length(&st, &rs, &mut all);
        out.extend(all.drain(before..));
        out
    }

    fn prepare(&self, req: &Request, auth: &Auth, rs: &RequestSettings) -> anyhow::Result<State> {
        let mut t = url::assemble(req, rs.encode_url.unwrap_or(true))?;
        let method = if req.method.trim().is_empty() { "GET".to_string() } else { req.method.trim().to_string() };
        http::Method::from_bytes(method.as_bytes()).map_err(|_| anyhow::anyhow!("invalid HTTP method '{method}'"))?;
        let headers = user_headers(req)?;
        let payload = if body::pruned(&method, rs) { Payload::default() } else {
            body::build(&req.body, &self.settings, find(&headers, "content-type"))?
        };
        let mut auth = auth.clone();
        if !t.url.username().is_empty() || t.url.password().is_some() {
            let dec = |s: &str| percent_encoding::percent_decode_str(s).decode_utf8_lossy().into_owned();
            if matches!(auth, Auth::None | Auth::Inherit) {
                auth = Auth::Basic { username: dec(t.url.username()), password: dec(t.url.password().unwrap_or_default()) };
            }
            let _ = t.url.set_username("");
            let _ = t.url.set_password(None);
        }
        Ok(State { method, url: t.url, raw: t.raw, headers, payload, auth })
    }

    /// `req` has variables already substituted; `auth` and `rs` are already inherited (Collection::locate).
    /// Handles auto headers, auth (incl. digest/NTLM challenge), cookies, redirects, proxy, TLS, decompression, limits.
    pub async fn send(&self, req: &Request, auth: &Auth, rs: &RequestSettings, cancel: CancellationToken) -> anyhow::Result<Response> {
        let rs = self.effective(rs);
        let timeout = rs.timeout_ms.unwrap_or(0);
        let work = async {
            let start = Instant::now();
            let opened = self.open(req, auth, &rs).await?;
            self.collect(opened, &rs, start).await
        };
        let timed = async {
            if timeout == 0 { return work.await; }
            tokio::time::timeout(std::time::Duration::from_millis(timeout), work).await
                .unwrap_or_else(|_| Err(anyhow::anyhow!("request timed out after {timeout} ms")))
        };
        tokio::select! {
            biased;
            _ = cancel.cancelled() => bail!("request cancelled"),
            r = timed => r,
        }
    }

    /// Runs the exchange up to the final response head.
    async fn open(&self, req: &Request, auth: &Auth, rs: &RequestSettings) -> anyhow::Result<Opened> {
        let start = Instant::now();
        let mut st = self.prepare(req, auth, rs)?;
        let jar_on = !rs.disable_cookies.unwrap_or(false);
        let mut rs = rs.clone();
        // NTLM authenticates a connection, which HTTP/2 multiplexing cannot express.
        if matches!(st.auth, Auth::Ntlm { .. }) { rs.version = Some(HttpVersion::Http1); }
        let max_redirects = rs.max_redirects.unwrap_or(10) as usize;
        let mut redirects = vec![];
        let mut set_cookies = vec![];
        // A connection kept for this send only: unpooled, or bound to an authentication.
        let mut held: Option<Link> = None;
        let mut handshake = auth::Handshake::default();
        let mut challenge_header: Option<String> = None;

        loop {
            let mut headers = st.headers.clone();
            headers.extend(self.generated(&st, &rs));
            // Host goes first on the wire, whoever set it.
            if let Some(i) = headers.iter().position(|h| h.key.eq_ignore_ascii_case("host")) {
                let h = headers.remove(i);
                headers.insert(0, h);
            }
            let mut url = st.url.clone();
            let query_before = url.query().map(str::to_string);
            let mut payload = st.payload.clone();
            let signed_body = if auth::needs_body(&st.auth) { payload.bytes().await? } else { vec![] };
            let replaced = auth::apply_with_body(&st.auth, &mut Outgoing { method: &st.method, url: &mut url, headers: &mut headers, body: &signed_body })?;
            if let Some(b) = replaced {
                payload.chunks = vec![body::Chunk::Data(b.into())];
                drop_header(&mut headers, "content-length");
            }
            if let Some(v) = &challenge_header {
                drop_header(&mut headers, "authorization");
                headers.push(KeyValue::new("Authorization", v.clone()));
            }
            let sized = State { method: st.method.clone(), url: url.clone(), raw: None, headers: vec![], payload: payload.clone(), auth: Auth::None };
            self.content_length(&sized, &rs, &mut headers);

            let proxy = proxy::select(&self.settings.proxy, &url, &|n| std::env::var(n).ok(), &proxy::system);
            let key = pool::key(&self.settings, &rs, &url, proxy.as_ref());
            let exclusive = matches!(st.auth, Auth::Ntlm { .. }) || find(&headers, "authorization").is_some_and(|v| {
                let v = v.to_ascii_lowercase();
                v.starts_with("ntlm") || v.starts_with("negotiate")
            });
            let reused = held.take().filter(|l| l.key == key).or_else(|| {
                let mut l = self.pool.as_ref().filter(|_| !exclusive)?.take(&key)?;
                l.resume(start);
                Some(l)
            });
            let mut link_now = match reused {
                Some(l) => l,
                None => self.connect(&rs, &url, proxy.as_ref(), key.clone(), exclusive, start).await?,
            };
            link_now.private |= exclusive;
            let target = url::origin_form(&url, query_before.as_deref(), st.raw.as_deref());
            let exchange = match link_now.exchange(&rs, &st.method, &url, &target, &headers, &payload).await {
                Ok(x) => x,
                Err(f) => {
                    if let Some(p) = &self.pool { p.evict(&key); }
                    // A stale keep-alive connection; resend only where that cannot repeat an effect.
                    let idempotent = ["GET", "HEAD", "OPTIONS", "TRACE", "PUT", "DELETE"].iter().any(|m| st.method.eq_ignore_ascii_case(m));
                    if !link_now.used || f.received || (f.sent && !idempotent) { return Err(f.error); }
                    link_now = self.connect(&rs, &url, proxy.as_ref(), key, exclusive, start).await?;
                    link_now.private |= exclusive;
                    link_now.exchange(&rs, &st.method, &url, &target, &headers, &payload).await.map_err(|f| f.error)?
                }
            };
            let head = exchange.head;
            let status = head.status;
            let sent = SentRequest { method: st.method.clone(), url: url.to_string(), headers: exchange.sent_headers, body_preview: payload.preview() };

            for h in head.headers.iter().filter(|h| h.key.eq_ignore_ascii_case("set-cookie")) {
                let c = if jar_on { self.jar.store(&url, &h.value) } else { crate::cookies::parse_set_cookie(url.host_str().unwrap_or_default(), &h.value) };
                set_cookies.extend(c);
            }

            let location = find(&head.headers, "location").map(str::to_string);
            let redirect = rs.follow_redirects.unwrap_or(true) && matches!(status, 301 | 302 | 303 | 307 | 308) && location.is_some();
            let next_auth = if !redirect && matches!(status, 401 | 403) {
                let mut u = url.clone();
                let mut h = headers.clone();
                handshake.respond(&st.auth, &mut Outgoing { method: &st.method, url: &mut u, headers: &mut h, body: &signed_body }, &target, &head.headers)?
            } else { None };

            if !redirect && next_auth.is_none() {
                return Ok(Opened {
                    version: link_now.version(), body: link_now.into_body(exchange.body), net: exchange.net, timings: exchange.timings,
                    head, sent, redirects, set_cookies, url,
                    request_header_bytes: exchange.request_header_bytes, request_body_bytes: payload.len(),
                });
            }

            // Drain so the connection can carry the next request.
            if let Some(l) = link_now.finish(exchange.body).await {
                match &self.pool {
                    // Multiplexed connections are in the pool already.
                    Some(p) if !l.private => p.put(l),
                    _ => held = Some(l),
                }
            }
            if let Some(v) = next_auth {
                challenge_header = Some(v);
                continue;
            }
            anyhow::ensure!(redirects.len() < max_redirects, "maximum number of redirects ({max_redirects}) exceeded");
            redirects.push(Hop { status, sent, headers: head.headers });
            challenge_header = None;
            handshake = Default::default();

            let location = location.unwrap_or_default();
            let next = url.join(&location).with_context(|| format!("invalid redirect location '{location}'"))?;
            anyhow::ensure!(matches!(next.scheme(), "http" | "https"), "redirect to unsupported scheme '{}'", next.scheme());
            let cross = next.host_str() != url.host_str()
                || next.port_or_known_default() != url.port_or_known_default() && !(url.scheme() == "http" && next.scheme() == "https" && url.port().is_none() && next.port().is_none())
                || url.scheme() == "https" && next.scheme() == "http";
            drop_header(&mut st.headers, "host");
            if cross {
                drop_header(&mut st.headers, "cookie");
                if !rs.keep_auth_on_redirect.unwrap_or(false) {
                    drop_header(&mut st.headers, "authorization");
                    st.auth = Auth::None;
                }
            }
            if !rs.keep_method_on_redirect.unwrap_or(false) && !matches!(status, 307 | 308) && !st.method.eq_ignore_ascii_case("HEAD") {
                st.method = "GET".into();
                st.payload = Payload::default();
                for h in ["content-type", "content-length", "transfer-encoding"] { drop_header(&mut st.headers, h); }
            }
            drop_header(&mut st.headers, "referer");
            if !rs.strip_referer_on_redirect.unwrap_or(false) && !(url.scheme() == "https" && next.scheme() == "http") {
                // Another origin learns where the request came from, not the path or query.
                let referer = if url.origin() == next.origin() { url.to_string() } else { format!("{}/", url.origin().ascii_serialization()) };
                st.headers.push(KeyValue::new("Referer", referer));
            }
            if let Some(guard) = &self.guard { withhold(&mut st, &next, &guard(&next)).await?; }
            st.url = next;
            st.raw = None;
        }
    }

    async fn connect(&self, rs: &RequestSettings, url: &::url::Url, proxy: Option<&proxy::Proxy>, key: String, exclusive: bool, start: Instant) -> anyhow::Result<Link> {
        let link = Link::open(&self.settings, rs, url, proxy, key, start).await?;
        if !exclusive && let (Some(p), Some(shared)) = (&self.pool, link.share()) { p.put(shared); }
        Ok(link)
    }

    fn recycle(&self, body: BodyReader) {
        if let (Some(p), Some(l)) = (&self.pool, body.reusable()) { p.put(l); }
    }

    async fn collect(&self, mut o: Opened, rs: &RequestSettings, start: Instant) -> anyhow::Result<Response> {
        let limit = match rs.max_response_bytes.unwrap_or(0) { 0 => u64::MAX, n => n };
        let download = Instant::now();
        let mut wire = Vec::new();
        let mut truncated = false;
        while let Some(c) = o.body.chunk().await? {
            wire.extend_from_slice(&c);
            if wire.len() as u64 > limit {
                truncated = true;
                wire.truncate(limit as usize);
                break;
            }
        }
        if !truncated { self.recycle(o.body); }
        let wire_len = wire.len() as u64;
        let encodings = o.head.headers.iter().filter(|h| h.key.eq_ignore_ascii_case("content-encoding")).map(|h| h.value.as_str()).collect::<Vec<_>>().join(",");
        let (body, cut) = decode::decode(wire, &encodings, limit, truncated).await?;
        o.timings.download_ms = download.elapsed().as_secs_f64() * 1000.0;
        o.timings.total_ms = start.elapsed().as_secs_f64() * 1000.0;
        let cookies = if rs.disable_cookies.unwrap_or(false) { o.set_cookies } else { self.jar.for_url(&o.url) };
        let mut net = o.net;
        net.http_version = o.version.into();
        Ok(Response {
            status: o.head.status, reason: o.head.reason, headers: o.head.headers, body, truncated: truncated || cut,
            timings: o.timings, net, cookies, request_header_bytes: o.request_header_bytes, request_body_bytes: o.request_body_bytes,
            response_header_bytes: o.head.bytes, response_body_bytes: wire_len, sent: o.sent, redirects: o.redirects,
        })
    }

    /// Response is a live stream (SSE): emits a `Received` per event until closed or cancelled.
    pub fn send_streaming(&self, mut req: Request, auth: Auth, rs: RequestSettings, cancel: CancellationToken) -> mpsc::UnboundedReceiver<SessionEvent> {
        let (tx, rx) = mpsc::unbounded_channel();
        let client = self.clone();
        let mut rs = client.effective(&rs);
        // Events must arrive as written, so no compression is asked for.
        rs.disabled_auto_headers.push("accept-encoding".into());
        if !has(&req.headers, "accept") { req.headers.push(KeyValue::new("Accept", "text/event-stream")); }
        tokio::spawn(async move {
            let reason = tokio::select! {
                biased;
                _ = cancel.cancelled() => "cancelled".to_string(),
                _ = tx.closed() => return,
                r = client.stream(&req, &auth, &rs, &tx) => match r {
                    Ok(()) => "stream ended".to_string(),
                    Err(e) => { let _ = tx.send(SessionEvent::Error(format!("{e:#}"))); "error".to_string() }
                }
            };
            let _ = tx.send(SessionEvent::Closed { reason });
        });
        rx
    }

    async fn stream(&self, req: &Request, auth: &Auth, rs: &RequestSettings, tx: &mpsc::UnboundedSender<SessionEvent>) -> anyhow::Result<()> {
        let start = Instant::now();
        let open = self.open(req, auth, rs);
        let mut o = match rs.timeout_ms.unwrap_or(0) {
            0 => open.await?,
            t => tokio::time::timeout(std::time::Duration::from_millis(t), open).await.map_err(|_| anyhow::anyhow!("request timed out after {t} ms"))??,
        };
        let is_sse = find(&o.head.headers, "content-type").is_some_and(|c| c.split(';').next().unwrap_or_default().trim().eq_ignore_ascii_case("text/event-stream"));
        let _ = tx.send(SessionEvent::Connected { detail: format!("{} {} {}", o.version, o.head.status, o.head.reason) });
        if !is_sse {
            let res = self.collect(o, rs, start).await?;
            let _ = tx.send(SessionEvent::Received(StreamMsg { at_ms: chrono::Utc::now().timestamp_millis(), label: "response".into(), text: res.text(), binary: None, meta: res.headers }));
            return Ok(());
        }
        let mut parser = sse::Parser::default();
        while let Some(c) = o.body.chunk().await? {
            for m in parser.push(&c) { let _ = tx.send(SessionEvent::Received(m)); }
        }
        self.recycle(o.body);
        Ok(())
    }
}
