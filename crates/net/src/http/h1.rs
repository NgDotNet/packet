//! Minimal HTTP/1.1 client. hyper cannot send header names with caller-chosen case, so the
//! head is written here byte for byte.
use anyhow::{Context, bail};
use packet_core::KeyValue;
use bytes::{Bytes, BytesMut};
use futures_util::FutureExt;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use super::body::{Chunk, Payload};
use super::connect::Io;

pub(crate) struct Conn {
    io: Box<dyn Io>,
    buf: BytesMut,
    /// State of the current exchange, for the retry and reuse decisions.
    pub wrote: bool,
    pub received: bool,
    pub broken: bool,
}

pub(crate) struct Head {
    pub status: u16,
    pub reason: String,
    pub version: u8,
    pub headers: Vec<KeyValue>,
    pub bytes: u64,
}

pub(crate) enum Framing { Empty, Length(u64), Chunked { left: u64, done: bool }, Eof }

fn get<'a>(h: &'a [KeyValue], name: &str) -> impl Iterator<Item = &'a str> {
    h.iter().filter(move |k| k.key.eq_ignore_ascii_case(name)).map(|k| k.value.as_str())
}

impl Conn {
    pub fn new(io: Box<dyn Io>) -> Self { Self { io, buf: BytesMut::new(), wrote: false, received: false, broken: false } }

    /// Nothing unread is left over.
    pub fn clean(&self) -> bool { !self.broken && self.buf.is_empty() }

    /// An idle connection must have nothing to say; EOF or data means it is unusable.
    pub fn stale(&mut self) -> bool {
        self.buf.reserve(64);
        !self.buf.is_empty() || self.io.read_buf(&mut self.buf).now_or_never().is_some()
    }

    async fn write_all(&mut self, data: &[u8], chunked: bool) -> std::io::Result<()> {
        if chunked {
            if data.is_empty() { return Ok(()); }
            self.io.write_all(format!("{:x}\r\n", data.len()).as_bytes()).await?;
            self.io.write_all(data).await?;
            self.io.write_all(b"\r\n").await
        } else {
            self.io.write_all(data).await
        }
    }

    /// Writes head and body. Returns the head size.
    pub async fn send(&mut self, method: &str, target: &str, headers: &[KeyValue], body: &Payload) -> anyhow::Result<u64> {
        let mut head = format!("{method} {target} HTTP/1.1\r\n").into_bytes();
        for h in headers {
            head.extend_from_slice(h.key.as_bytes());
            head.extend_from_slice(b": ");
            head.extend_from_slice(h.value.as_bytes());
            head.extend_from_slice(b"\r\n");
        }
        head.extend_from_slice(b"\r\n");
        let chunked = get(headers, "transfer-encoding").any(|v| v.to_ascii_lowercase().contains("chunked"));
        (self.wrote, self.received, self.broken) = (false, false, false);
        self.io.write_all(&head).await.context("failed to send request")?;
        self.wrote = true;
        // A server may reject early and close; the response still has to be read.
        if let Err(e) = self.send_body(body, chunked).await {
            if e.downcast_ref::<std::io::Error>().is_none_or(|e| !matches!(e.kind(), std::io::ErrorKind::BrokenPipe | std::io::ErrorKind::ConnectionReset)) {
                return Err(e);
            }
            self.broken = true;
        }
        Ok(head.len() as u64)
    }

    async fn send_body(&mut self, body: &Payload, chunked: bool) -> anyhow::Result<()> {
        for c in &body.chunks {
            match c {
                Chunk::Data(d) => self.write_all(d, chunked).await?,
                Chunk::File(path, len) => {
                    let mut f = tokio::fs::File::open(path).await.with_context(|| format!("cannot open {}", path.display()))?.take(*len);
                    let mut buf = vec![0; 64 << 10];
                    let mut sent = 0;
                    loop {
                        let n = f.read(&mut buf).await.with_context(|| format!("cannot read {}", path.display()))?;
                        if n == 0 { break; }
                        sent += n as u64;
                        self.write_all(&buf[..n], chunked).await?;
                    }
                    anyhow::ensure!(sent == *len, "file {} changed while being sent", path.display());
                }
            }
        }
        if chunked { self.io.write_all(b"0\r\n\r\n").await?; }
        self.io.flush().await?;
        Ok(())
    }

    /// Reads more into the buffer; 0 means the peer closed.
    async fn fill(&mut self) -> anyhow::Result<usize> {
        self.buf.reserve(16 << 10);
        match self.io.read_buf(&mut self.buf).await {
            Ok(n) => { self.received |= n > 0; Ok(n) }
            // TLS peers often close without close_notify.
            Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => Ok(0),
            Err(e) => Err(e).context("failed to read response"),
        }
    }

    /// `strict` rejects malformed headers and ambiguous framing.
    pub async fn read_head(&mut self, max: usize, strict: bool) -> anyhow::Result<Head> {
        let mut config = httparse::ParserConfig::default();
        if !strict {
            config.allow_spaces_after_header_name_in_responses(true)
                .allow_obsolete_multiline_headers_in_responses(true)
                .allow_multiple_spaces_in_response_status_delimiters(true)
                .allow_space_before_first_header_name(true)
                .ignore_invalid_headers_in_responses(true);
        }
        loop {
            let mut headers = [httparse::EMPTY_HEADER; 256];
            let mut res = httparse::Response::new(&mut headers);
            let parsed = config.parse_response(&mut res, &self.buf).context("server sent an invalid HTTP response")?;
            if let httparse::Status::Complete(n) = parsed {
                anyhow::ensure!(n <= max, "response headers exceed {max} bytes");
                let status = res.code.context("response has no status code")?;
                let head = Head {
                    status,
                    reason: res.reason.unwrap_or_default().to_string(),
                    version: res.version.unwrap_or(1),
                    headers: res.headers.iter().map(|h| KeyValue::new(h.name, latin1(h.value).replace("\r\n", " "))).collect(),
                    bytes: n as u64,
                };
                let _ = self.buf.split_to(n);
                if (100..200).contains(&status) && status != 101 { continue; }
                if strict { check_framing(&head)?; }
                return Ok(head);
            }
            anyhow::ensure!(self.buf.len() < max, "response headers exceed {max} bytes");
            if self.fill().await? == 0 {
                bail!(if self.buf.is_empty() { "server closed the connection without a response" } else { "server closed the connection inside the response headers" });
            }
        }
    }

    async fn line(&mut self) -> anyhow::Result<Bytes> {
        loop {
            if let Some(i) = self.buf.iter().position(|&b| b == b'\n') {
                let mut l = self.buf.split_to(i + 1).freeze();
                l.truncate(if i > 0 && l[i - 1] == b'\r' { i - 1 } else { i });
                return Ok(l);
            }
            anyhow::ensure!(self.buf.len() < 64 << 10, "chunk header is too long");
            anyhow::ensure!(self.fill().await? > 0, "server closed the connection inside a chunked body");
        }
    }

    /// Next piece of the body, `None` at its end.
    pub async fn chunk(&mut self, f: &mut Framing) -> anyhow::Result<Option<Bytes>> {
        match f {
            Framing::Empty => Ok(None),
            Framing::Length(left) => {
                if *left == 0 { return Ok(None); }
                if self.buf.is_empty() { anyhow::ensure!(self.fill().await? > 0, "server closed the connection before the body was complete"); }
                let n = (self.buf.len() as u64).min(*left);
                *left -= n;
                Ok(Some(self.buf.split_to(n as usize).freeze()))
            }
            Framing::Eof => {
                if self.buf.is_empty() && self.fill().await? == 0 { return Ok(None); }
                Ok(Some(self.buf.split().freeze()))
            }
            Framing::Chunked { left, done } => {
                if *done { return Ok(None); }
                if *left == 0 {
                    let l = self.line().await?;
                    let l = if l.is_empty() { self.line().await? } else { l };
                    let hex = std::str::from_utf8(&l).ok().and_then(|s| s.split(';').next()).map(str::trim).unwrap_or_default();
                    *left = u64::from_str_radix(hex, 16).context("invalid chunk size")?;
                    if *left == 0 {
                        while !self.line().await?.is_empty() {}
                        *done = true;
                        return Ok(None);
                    }
                }
                if self.buf.is_empty() { anyhow::ensure!(self.fill().await? > 0, "server closed the connection inside a chunked body"); }
                let n = (self.buf.len() as u64).min(*left);
                *left -= n;
                Ok(Some(self.buf.split_to(n as usize).freeze()))
            }
        }
    }
}

/// Length headers that two parsers could read differently.
fn check_framing(head: &Head) -> anyhow::Result<()> {
    let lengths: Vec<&str> = get(&head.headers, "content-length").map(str::trim).collect();
    anyhow::ensure!(lengths.iter().all(|v| v.parse::<u64>().is_ok() && *v == lengths[0]), "invalid or conflicting Content-Length in response");
    anyhow::ensure!(lengths.is_empty() || get(&head.headers, "transfer-encoding").next().is_none(), "response has both Content-Length and Transfer-Encoding");
    Ok(())
}

pub(crate) fn framing(method: &str, head: &Head) -> Framing {
    if method.eq_ignore_ascii_case("HEAD") || matches!(head.status, 101 | 204 | 304) { return Framing::Empty; }
    if method.eq_ignore_ascii_case("CONNECT") && head.status / 100 == 2 { return Framing::Empty; }
    if get(&head.headers, "transfer-encoding").any(|v| v.to_ascii_lowercase().contains("chunked")) {
        return Framing::Chunked { left: 0, done: false };
    }
    match get(&head.headers, "content-length").next().and_then(|v| v.trim().parse().ok()) {
        Some(n) => Framing::Length(n),
        None => Framing::Eof,
    }
}

pub(crate) fn keep_alive(head: &Head, f: &Framing) -> bool {
    let conn = get(&head.headers, "connection").collect::<Vec<_>>().join(",").to_ascii_lowercase();
    let persistent = if head.version == 1 { !conn.contains("close") } else { conn.contains("keep-alive") };
    let ambiguous = get(&head.headers, "content-length").next().is_some() && get(&head.headers, "transfer-encoding").next().is_some();
    persistent && !ambiguous && head.status != 101 && !matches!(f, Framing::Eof)
}

/// Header bytes map one-to-one so that non-UTF-8 values survive.
fn latin1(v: &[u8]) -> String {
    std::str::from_utf8(v).map(str::to_string).unwrap_or_else(|_| v.iter().map(|&b| b as char).collect())
}
