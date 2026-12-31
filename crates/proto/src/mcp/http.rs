//! Minimal HTTP/1.1 client with an SSE reader, used by MCP and AI sessions.
use crate::common::{self, Ctx};
use anyhow::{Context, anyhow, bail};
use packet_core::*;
use bytes::Bytes;
use http::{HeaderMap, HeaderValue, Method, Response, header};
use http_body_util::{BodyExt, Full};
use hyper::body::Incoming;
use hyper_util::rt::TokioIo;
use std::sync::Arc;
use std::time::Duration;

#[derive(Clone)]
pub(crate) struct Client {
    rs: RequestSettings,
    app: Arc<AppSettings>,
    /// Limit for connecting and receiving response headers.
    pub timeout: Option<Duration>,
    pub max_bytes: usize,
}

impl Client {
    pub fn new(ctx: &Ctx) -> Self {
        let max = ctx.settings().max_response_bytes.filter(|m| *m > 0).map_or(usize::MAX, |m| m as usize);
        Client { rs: ctx.rs.clone(), app: ctx.app.clone(), timeout: ctx.timeout(), max_bytes: max }
    }

    pub async fn send(&self, method: Method, url: &url::Url, mut headers: HeaderMap, body: Vec<u8>) -> anyhow::Result<Response<Incoming>> {
        let tls = match url.scheme() {
            "http" => false,
            "https" => true,
            other => bail!("unsupported URL scheme {other:?}"),
        };
        let host = url.host_str().context("URL has no host")?.to_string();
        let port = url.port_or_known_default().context("URL has no port")?;
        let config = if tls { Some(crate::tls::client_config(&self.rs, &self.app, host.trim_matches(['[', ']']), &["http/1.1"])?) } else { None };
        if !headers.contains_key(header::HOST) {
            let value = url.port().map_or_else(|| host.clone(), |p| format!("{host}:{p}"));
            headers.insert(header::HOST, HeaderValue::from_str(&value)?);
        }
        if !headers.contains_key(header::USER_AGENT) {
            headers.insert(header::USER_AGENT, HeaderValue::from_static(concat!("Packet/", env!("CARGO_PKG_VERSION"))));
        }
        let target = match url.query() { Some(q) => format!("{}?{q}", url.path()), None => url.path().to_string() };
        let mut request = http::Request::builder().method(method).uri(target).body(Full::new(Bytes::from(body)))?;
        *request.headers_mut() = headers;
        let exchange = async {
            let io = common::dial(&self.app, &host, port, config, None).await?;
            let (mut sender, connection) = hyper::client::conn::http1::handshake(TokioIo::new(io)).await?;
            tokio::spawn(connection);
            sender.send_request(request).await.map_err(|e| anyhow!("request failed: {e}"))
        };
        common::with_timeout(self.timeout, exchange).await?
    }

    pub async fn text(&self, response: Response<Incoming>) -> anyhow::Result<String> {
        let body = http_body_util::Limited::new(response.into_body(), self.max_bytes).collect().await
            .map_err(|e| anyhow!("cannot read response: {e}"))?;
        Ok(String::from_utf8_lossy(&body.to_bytes()).into_owned())
    }
}

pub(crate) fn is_event_stream(response: &Response<Incoming>) -> bool {
    response.headers().get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).is_some_and(|v| v.starts_with("text/event-stream"))
}

/// Short, printable form of an error body.
pub(crate) fn snippet(body: &str) -> String {
    let body = body.trim();
    body.char_indices().nth(600).map_or_else(|| body.to_string(), |(i, _)| format!("{}...", &body[..i]))
}

/// Incremental `text/event-stream` parser yielding `(event, data)`.
#[derive(Default)]
pub(crate) struct SseParser { buffer: Vec<u8>, event: String, data: String, has_data: bool }

impl SseParser {
    pub fn push(&mut self, chunk: &[u8]) -> Vec<(String, String)> {
        self.buffer.extend_from_slice(chunk);
        let mut out = vec![];
        let mut start = 0;
        while let Some(n) = self.buffer[start..].iter().position(|b| *b == b'\n') {
            let line = String::from_utf8_lossy(&self.buffer[start..start + n]).trim_end_matches('\r').to_string();
            start += n + 1;
            if line.is_empty() {
                let event = std::mem::take(&mut self.event);
                if std::mem::take(&mut self.has_data) {
                    out.push((if event.is_empty() { "message".into() } else { event }, std::mem::take(&mut self.data)));
                }
                continue;
            }
            let (field, value) = line.split_once(':').unwrap_or((&line, ""));
            let value = value.strip_prefix(' ').unwrap_or(value);
            match field {
                "event" => self.event = value.to_string(),
                "data" => {
                    if self.has_data { self.data.push('\n'); }
                    self.data.push_str(value);
                    self.has_data = true;
                }
                _ => {}
            }
        }
        self.buffer.drain(..start);
        out
    }

    pub fn pending(&self) -> usize { self.buffer.len() + self.data.len() }
}

pub(crate) struct SseStream { body: Incoming, parser: SseParser, queue: std::collections::VecDeque<(String, String)>, limit: usize }

impl SseStream {
    pub fn new(response: Response<Incoming>, limit: usize) -> Self {
        SseStream { body: response.into_body(), parser: Default::default(), queue: Default::default(), limit }
    }

    /// Next event, `None` at end of stream. Cancel safe.
    pub async fn next(&mut self) -> anyhow::Result<Option<(String, String)>> {
        loop {
            if let Some(e) = self.queue.pop_front() { return Ok(Some(e)); }
            let Some(frame) = self.body.frame().await else { return Ok(None) };
            if let Ok(data) = frame.context("stream interrupted")?.into_data() {
                self.queue.extend(self.parser.push(&data));
                if self.parser.pending() > self.limit { bail!("event larger than the response size limit"); }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::SseParser;

    #[test]
    fn parses_split_events() {
        let mut p = SseParser::default();
        assert!(p.push(b": hi\nevent: endpoint\r\ndata: /mes").is_empty());
        assert_eq!(p.push(b"sages\r\n\r\ndata:a\ndata:b\n\n\n"), [("endpoint".to_string(), "/messages".to_string()), ("message".into(), "a\nb".into())]);
        assert_eq!(p.pending(), 0);
    }
}
