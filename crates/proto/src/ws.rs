//! Raw WebSocket sessions, plus the handshake shared by Socket.IO and MQTT-over-WebSocket.
use crate::common::{self, BoxIo, Ctx, Retry, msg, payload};
use anyhow::{Context, anyhow};
use base64::{Engine, engine::general_purpose::STANDARD};
use packet_core::*;
use futures_util::{SinkExt, StreamExt};
use std::time::Duration;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::{self, Message, client::IntoClientRequest, handshake::client::Response};
use tokio_tungstenite::tungstenite::protocol::{CloseFrame, WebSocketConfig, frame::coding::CloseCode};

pub(crate) type Ws = WebSocketStream<BoxIo>;
const CLOSE_WAIT: Duration = Duration::from_secs(2);

/// Plain-English meaning of an RFC 6455 close code.
pub fn close_reason(code: u16) -> &'static str {
    match code {
        1000 => "Normal Closure",
        1001 => "Going Away",
        1002 => "Protocol Error",
        1003 => "Unsupported Data",
        1005 => "No Status Received",
        1006 => "Abnormal Closure (connection dropped without a close frame)",
        1007 => "Invalid Frame Payload Data",
        1008 => "Policy Violation",
        1009 => "Message Too Big",
        1010 => "Mandatory Extension",
        1011 => "Internal Server Error",
        1012 => "Service Restart",
        1013 => "Try Again Later",
        1014 => "Bad Gateway",
        1015 => "TLS Handshake Failure",
        3000..=3999 => "Registered application code",
        4000..=4999 => "Private application code",
        _ => "Unknown code",
    }
}

pub(crate) fn close_text(frame: Option<&CloseFrame>) -> String {
    let code = frame.map_or(1005, |f| u16::from(f.code));
    let reason = frame.map(|f| f.reason.as_str()).filter(|r| !r.is_empty());
    match reason {
        Some(r) => format!("{code} {}: {r}", close_reason(code)),
        None => format!("{code} {}", close_reason(code)),
    }
}

/// Opens a WebSocket for a ws/wss (or http/https) URL, honouring headers, subprotocols, TLS and timeout.
pub(crate) async fn open(ctx: &Ctx, url: &url::Url, headers: &http::HeaderMap, subprotocols: &str) -> anyhow::Result<(Ws, Response)> {
    let mut url = url.clone();
    let secure = match url.scheme() {
        "ws" | "http" => false,
        "wss" | "https" | "wxs" | "alis" => true,
        other => return Err(anyhow!("unsupported WebSocket scheme {other:?}")),
    };
    let wanted = if secure { "wss" } else { "ws" };
    if url.scheme() != wanted {
        let rest = &url.as_str()[url.scheme().len()..];
        url = url::Url::parse(&format!("{wanted}{rest}"))?;
    }
    let host = url.host_str().context("URL has no host")?.to_string();
    let port = url.port_or_known_default().context("URL has no port")?;

    let mut request = url.as_str().into_client_request().context("invalid WebSocket request")?;
    let h = request.headers_mut();
    for name in headers.keys() { h.remove(name); }
    for (name, value) in headers { h.append(name.clone(), value.clone()); }
    let list = subprotocols.split(',').map(str::trim).filter(|s| !s.is_empty()).collect::<Vec<_>>().join(", ");
    if !list.is_empty() {
        h.insert("Sec-WebSocket-Protocol", list.parse().context("invalid subprotocol name")?);
    }

    let tls = if secure { Some(crate::tls::client_config(&ctx.rs, &ctx.app, &host, &["http/1.1"])?) } else { None };
    let limit = ctx.max_message_bytes()?;
    let cfg = WebSocketConfig::default().max_message_size(limit).max_frame_size(limit);
    let handshake = async {
        let io = common::dial(&ctx.app, &host, port, tls, None).await?;
        tokio_tungstenite::client_async_with_config(request, io, Some(cfg)).await.map_err(handshake_error)
    };
    common::with_timeout(ctx.handshake_timeout()?, handshake).await?
}

fn handshake_error(e: tungstenite::Error) -> anyhow::Error {
    match e {
        tungstenite::Error::Http(r) => {
            let body = r.body().as_deref().map(|b| String::from_utf8_lossy(&b[..b.len().min(500)]).into_owned()).unwrap_or_default();
            anyhow!("server refused the upgrade: HTTP {} {body}", r.status())
        }
        e => anyhow!("WebSocket handshake failed: {e}"),
    }
}

/// Turns a composer command into a frame. `label` selects the format: text (default), binary, hex, base64 or ping.
fn frame(label: &str, text: String, binary: Option<Vec<u8>>) -> anyhow::Result<Message> {
    let kind = label.to_ascii_lowercase();
    if kind == "ping" {
        let data = binary.unwrap_or_else(|| text.into_bytes());
        anyhow::ensure!(data.len() <= 125, "ping payload is limited to 125 bytes");
        return Ok(Message::Ping(data.into()));
    }
    if let Some(b) = binary { return Ok(Message::Binary(b.into())); }
    Ok(match kind.as_str() {
        "hex" => Message::Binary(common::from_hex(&text)?.into()),
        "base64" => Message::Binary(STANDARD.decode(text.trim()).context("invalid base64")?.into()),
        "binary" => Message::Binary(text.into_bytes().into()),
        _ => Message::Text(text.into()),
    })
}

fn describe(m: &Message) -> Option<StreamMsg> {
    let (label, data): (&str, &[u8]) = match m {
        Message::Text(t) => return Some(msg("text", t.as_str(), None, vec![])),
        Message::Binary(b) => return Some(msg("binary", STANDARD.encode(b), Some(b.to_vec()), vec![KeyValue::new("bytes", b.len().to_string())])),
        Message::Ping(b) => ("ping", b),
        Message::Pong(b) => ("pong", b),
        _ => return None,
    };
    let (text, binary) = payload(data);
    Some(msg(label, text, binary, vec![]))
}

pub async fn run(mut ctx: Ctx) -> anyhow::Result<()> {
    let mut retry = Retry::new(&ctx)?;
    loop {
        let Err(lost) = session(&mut ctx, &mut retry).await else { return Ok(()) };
        if !retry.wait(&mut ctx, lost).await? { return Ok(()) }
    }
}

/// One connection. `Ok` means the session is over (and `Closed` was emitted); `Err` may be retried.
async fn session(ctx: &mut Ctx, retry: &mut Retry) -> anyhow::Result<()> {
    let Protocol::WebSocket { subprotocols, .. } = &ctx.req.protocol else { anyhow::bail!("not a WebSocket request") };
    let subprotocols = subprotocols.clone();
    let mut url = common::request_url(&ctx.req, "ws")?;
    common::apply_query_auth(&mut url, &ctx.req.auth);
    let headers = common::request_headers(&ctx.req)?;
    let mut cmd = ctx.take_cmd();
    let opened = tokio::select! {
        r = open(ctx, &url, &headers, &subprotocols) => r,
        _ = closed_by_user(&mut cmd) => { ctx.closed("cancelled while connecting"); return Ok(()) }
    };
    ctx.cmd = cmd;
    let (ws, response) = opened?;
    let head = response.headers().iter().map(|(k, v)| format!("\n{k}: {}", String::from_utf8_lossy(v.as_bytes()))).collect::<String>();
    retry.reset();
    ctx.connected(format!("{url}\nHTTP {}{head}", response.status()));

    let (mut sink, mut stream) = ws.split();
    loop {
        tokio::select! {
            cmd = ctx.cmd.recv() => match cmd {
                Some(SessionCmd::Send { label, text, binary }) => match frame(&label, text, binary) {
                    Ok(m) => {
                        let shown = describe(&m);
                        sink.send(m).await.context("send failed")?;
                        if let Some(s) = shown { ctx.sent(s); }
                    }
                    Err(e) => ctx.error(format!("{e:#}")),
                },
                Some(SessionCmd::Subscribe { .. } | SessionCmd::Unsubscribe { .. }) => ctx.info("WebSocket has no subscriptions"),
                Some(SessionCmd::EndStream) => {}
                Some(SessionCmd::Close) | None => {
                    let close = CloseFrame { code: CloseCode::Normal, reason: "".into() };
                    let mut reply = format!("1000 {}", close_reason(1000));
                    let wait = async {
                        sink.send(Message::Close(Some(close))).await?;
                        while let Some(m) = stream.next().await {
                            if let Message::Close(f) = m? { reply = close_text(f.as_ref()); }
                        }
                        Ok::<_, tungstenite::Error>(())
                    };
                    // The connection is going away either way, so errors and a silent peer are ignored.
                    let _ = tokio::time::timeout(CLOSE_WAIT, wait).await;
                    ctx.closed(reply);
                    return Ok(());
                }
            },
            incoming = stream.next() => match incoming {
                Some(Ok(Message::Close(f))) => {
                    // Keep polling so the close reply is flushed.
                    let _ = tokio::time::timeout(CLOSE_WAIT, async { while stream.next().await.is_some() {} }).await;
                    let normal = f.as_ref().is_some_and(|f| f.code == CloseCode::Normal);
                    if !normal && retry.left() { anyhow::bail!("closed by server: {}", close_text(f.as_ref())); }
                    ctx.closed(close_text(f.as_ref()));
                    return Ok(());
                }
                Some(Ok(m)) => if let Some(s) = describe(&m) { ctx.received(s) },
                Some(Err(e)) => anyhow::bail!("1006 {}: {e}", close_reason(1006)),
                None if retry.left() => anyhow::bail!("1006 {}", close_reason(1006)),
                None => { ctx.closed(format!("1006 {}", close_reason(1006))); return Ok(()) }
            },
        }
    }
}

/// Resolves when the user asks to close before the connection is up. Other commands are dropped.
pub(crate) async fn closed_by_user(cmd: &mut tokio::sync::mpsc::UnboundedReceiver<SessionCmd>) {
    while !matches!(cmd.recv().await, Some(SessionCmd::Close) | None) {}
}
