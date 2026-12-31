//! Shared session context handed to every protocol module.
use packet_core::*;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender};

pub struct Ctx {
    pub req: Request,
    pub rs: RequestSettings,
    pub app: Arc<AppSettings>,
    pub api_key: Option<String>,
    pub cmd: UnboundedReceiver<SessionCmd>,
    pub ev: UnboundedSender<SessionEvent>,
}

pub fn now_ms() -> i64 { chrono::Utc::now().timestamp_millis() }

pub fn msg(label: impl Into<String>, text: impl Into<String>, binary: Option<Vec<u8>>, meta: Vec<KeyValue>) -> StreamMsg {
    StreamMsg { at_ms: now_ms(), label: label.into(), text: text.into(), binary, meta }
}

/// Text view of a payload; non-UTF-8 data is also kept as binary.
pub fn payload(data: &[u8]) -> (String, Option<Vec<u8>>) {
    match std::str::from_utf8(data) {
        Ok(s) => (s.to_string(), None),
        Err(_) => (String::from_utf8_lossy(data).into_owned(), Some(data.to_vec())),
    }
}

impl Ctx {
    // A dropped receiver only means the UI went away; the command channel then closes too.
    pub fn emit(&self, e: SessionEvent) { let _ = self.ev.send(e); }
    /// Moves the command channel out so `self` can stay borrowed while watching for Close; put it back after.
    pub fn take_cmd(&mut self) -> UnboundedReceiver<SessionCmd> { std::mem::replace(&mut self.cmd, tokio::sync::mpsc::unbounded_channel().1) }
    pub fn connected(&self, detail: impl Into<String>) { self.emit(SessionEvent::Connected { detail: detail.into() }) }
    pub fn info(&self, s: impl Into<String>) { self.emit(SessionEvent::Info(s.into())) }
    pub fn error(&self, s: impl Into<String>) { self.emit(SessionEvent::Error(s.into())) }
    pub fn closed(&self, reason: impl Into<String>) { self.emit(SessionEvent::Closed { reason: reason.into() }) }
    pub fn sent(&self, m: StreamMsg) { self.emit(SessionEvent::Sent(m)) }
    pub fn received(&self, m: StreamMsg) { self.emit(SessionEvent::Received(m)) }
    /// Request settings with the app defaults filling the gaps.
    pub fn settings(&self) -> RequestSettings { self.rs.over(&self.app.request) }
    /// Handshake timeout; `None` when the setting is 0 or unset.
    pub fn timeout(&self) -> Option<Duration> { self.settings().timeout_ms.filter(|t| *t > 0).map(Duration::from_millis) }
    /// Non-empty entry of `Request::options`.
    pub fn option(&self, name: &str) -> Option<&str> { option(&self.req, name) }
    pub fn option_num<T: std::str::FromStr>(&self, name: &str) -> anyhow::Result<Option<T>> { option_num(&self.req, name) }
    /// `handshake_timeout_ms` (0 = none), else the request timeout.
    pub fn handshake_timeout(&self) -> anyhow::Result<Option<Duration>> {
        Ok(match self.option_num::<u64>("handshake_timeout_ms")? {
            Some(ms) => (ms > 0).then(|| Duration::from_millis(ms)),
            None => self.timeout(),
        })
    }
    /// `max_message_bytes` (0 = unlimited), else the response size setting.
    pub fn max_message_bytes(&self) -> anyhow::Result<Option<usize>> {
        let max = match self.option_num::<usize>("max_message_bytes")? { Some(m) => m, None => self.settings().max_response_bytes.unwrap_or(0) as usize };
        Ok((max > 0).then_some(max))
    }
}

pub fn option<'a>(req: &'a Request, name: &str) -> Option<&'a str> {
    req.options.get(name).map(|v| v.trim()).filter(|v| !v.is_empty())
}
pub fn option_num<T: std::str::FromStr>(req: &Request, name: &str) -> anyhow::Result<Option<T>> {
    option(req, name).map(|v| v.parse().map_err(|_| anyhow::anyhow!("option {name}: invalid number {v:?}"))).transpose()
}
pub fn option_bool(req: &Request, name: &str) -> anyhow::Result<Option<bool>> {
    option(req, name).map(|v| match v.to_ascii_lowercase().as_str() {
        "true" | "1" | "yes" => Ok(true),
        "false" | "0" | "no" => Ok(false),
        _ => Err(anyhow::anyhow!("option {name}: expected true or false, got {v:?}")),
    }).transpose()
}

/// Runs `fut` under the handshake timeout, if any.
pub async fn with_timeout<T>(limit: Option<Duration>, fut: impl std::future::Future<Output = T>) -> anyhow::Result<T> {
    match limit {
        None => Ok(fut.await),
        Some(d) => tokio::time::timeout(d, fut).await.map_err(|_| anyhow::anyhow!("timed out after {} ms", d.as_millis())),
    }
}

/// Request URL with the enabled `params` appended and `:name` path variables filled in.
pub fn request_url(req: &Request, default_scheme: &str) -> anyhow::Result<url::Url> {
    let mut raw = req.url.trim().to_string();
    anyhow::ensure!(!raw.is_empty(), "URL is empty");
    if !raw.contains("://") { raw = format!("{default_scheme}://{raw}"); }
    let mut u = url::Url::parse(&raw).map_err(|e| anyhow::anyhow!("invalid URL: {e}"))?;
    if req.path_vars.iter().any(|v| v.enabled) {
        let path = u.path().split('/').map(|seg| {
            seg.strip_prefix(':').and_then(|n| req.path_vars.iter().find(|v| v.enabled && v.key == n))
                .map_or_else(|| seg.to_string(), |v| percent_encoding::utf8_percent_encode(&v.value, percent_encoding::NON_ALPHANUMERIC).to_string())
        }).collect::<Vec<_>>().join("/");
        u.set_path(&path);
    }
    if req.params.iter().any(|p| p.enabled && !p.key.is_empty()) {
        let mut q = u.query_pairs_mut();
        for p in req.params.iter().filter(|p| p.enabled && !p.key.is_empty()) { q.append_pair(&p.key, &p.value); }
    }
    Ok(u)
}

/// Enabled headers plus the simple auth types. Signature schemes are expected to arrive already resolved.
pub fn request_headers(req: &Request) -> anyhow::Result<http::HeaderMap> {
    use base64::{Engine, engine::general_purpose::STANDARD};
    let mut h = http::HeaderMap::new();
    let mut add = |k: &str, v: &str| -> anyhow::Result<()> {
        let n = http::HeaderName::from_bytes(k.trim().as_bytes()).map_err(|_| anyhow::anyhow!("invalid header name {k:?}"))?;
        let v = http::HeaderValue::from_str(v).map_err(|_| anyhow::anyhow!("invalid value for header {k}"))?;
        h.append(n, v);
        Ok(())
    };
    for kv in req.headers.iter().filter(|k| k.enabled && !k.key.trim().is_empty()) { add(&kv.key, &kv.value)?; }
    let has = |n: &str| req.headers.iter().any(|k| k.enabled && k.key.eq_ignore_ascii_case(n));
    match &req.auth {
        Auth::Basic { username, password } if !has("authorization") => add("authorization", &format!("Basic {}", STANDARD.encode(format!("{username}:{password}"))))?,
        Auth::Bearer { token } if !has("authorization") && !token.is_empty() => add("authorization", &format!("Bearer {token}"))?,
        Auth::ApiKey { key, value, placement: Placement::Header } if !key.is_empty() && !has(key) => add(key, value)?,
        Auth::OAuth2 { config } if !has("authorization") && !config.token.access_token.is_empty() && config.placement == Placement::Header =>
            add("authorization", format!("{} {}", config.header_prefix, config.token.access_token).trim())?,
        _ => {}
    }
    Ok(h)
}

/// Adds query-placed auth to an URL built by `request_url`.
pub fn apply_query_auth(u: &mut url::Url, auth: &Auth) {
    let (k, v) = match auth {
        Auth::ApiKey { key, value, placement: Placement::Query } if !key.is_empty() => (key.as_str(), value.as_str()),
        Auth::OAuth2 { config } if config.placement == Placement::Query && !config.token.access_token.is_empty() => ("access_token", config.token.access_token.as_str()),
        _ => return,
    };
    if !u.query_pairs().any(|(n, _)| n == k) { u.query_pairs_mut().append_pair(k, v); }
}

/// Decodes a hex string, ignoring whitespace.
pub fn from_hex(s: &str) -> anyhow::Result<Vec<u8>> {
    let c: Vec<u8> = s.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
    anyhow::ensure!(c.len() % 2 == 0, "hex payload has an odd number of digits");
    c.chunks(2).map(|p| {
        let t = std::str::from_utf8(p).unwrap_or("");
        anyhow::ensure!(p.iter().all(u8::is_ascii_hexdigit), "invalid hex digits {t:?}");
        Ok(u8::from_str_radix(t, 16)?)
    }).collect()
}

pub trait Io: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send {}
impl<T: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send> Io for T {}
pub type BoxIo = Box<dyn Io>;

/// TCP (optionally TLS) connection to `host:port`, through the app's proxy if one applies.
/// `host` may be a bracketed IPv6 literal; `sni` overrides the name used to verify the server.
pub async fn dial(app: &AppSettings, host: &str, port: u16, tls: Option<Arc<rustls::ClientConfig>>, sni: Option<&str>) -> anyhow::Result<BoxIo> {
    let host = host.trim_matches(['[', ']']);
    let io = crate::proxy::open(app, host, port, tls.is_some()).await?;
    let Some(cfg) = tls else { return Ok(io) };
    handshake(io, cfg, sni.unwrap_or(host)).await
}

pub(crate) async fn handshake(io: BoxIo, cfg: Arc<rustls::ClientConfig>, name: &str) -> anyhow::Result<BoxIo> {
    use anyhow::Context;
    let server = rustls::pki_types::ServerName::try_from(name.trim_matches(['[', ']']).to_string()).context("invalid TLS server name")?;
    let stream = tokio_rustls::TlsConnector::from(cfg).connect(server, io).await.with_context(|| format!("TLS handshake with {name} failed"))?;
    Ok(Box::new(stream))
}

/// Automatic reconnection (`reconnect.attempts`, `reconnect.delay_ms`); off unless attempts > 0.
pub struct Retry { max: u32, used: u32, delay: Duration }

impl Retry {
    pub fn new(ctx: &Ctx) -> anyhow::Result<Self> {
        Ok(Self {
            max: ctx.option_num("reconnect.attempts")?.unwrap_or(0),
            used: 0,
            delay: Duration::from_millis(ctx.option_num("reconnect.delay_ms")?.unwrap_or(5000)),
        })
    }
    /// A successful connection restores the full number of attempts.
    pub fn reset(&mut self) { self.used = 0; }
    pub fn left(&self) -> bool { self.used < self.max }

    /// Call after a lost connection. `Ok(true)`: try again. `Ok(false)`: the user closed
    /// while we waited (`Closed` already emitted). `Err`: no attempts left.
    pub async fn wait(&mut self, ctx: &mut Ctx, lost: anyhow::Error) -> anyhow::Result<bool> {
        if !self.left() { return Err(lost); }
        self.used += 1;
        ctx.info(format!("{lost:#}; reconnecting in {} ms (attempt {} of {})", self.delay.as_millis(), self.used, self.max));
        let sleep = tokio::time::sleep(self.delay);
        tokio::pin!(sleep);
        loop {
            tokio::select! {
                _ = &mut sleep => return Ok(true),
                cmd = ctx.cmd.recv() => match cmd {
                    Some(SessionCmd::Close) | None => { ctx.closed("cancelled while reconnecting"); return Ok(false) }
                    Some(SessionCmd::Send { .. }) => ctx.error("not connected: message was not sent"),
                    Some(_) => ctx.info("ignored while reconnecting"),
                },
            }
        }
    }
}
