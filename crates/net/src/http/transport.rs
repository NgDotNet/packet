//! One connection, HTTP/1.1 (own codec) or HTTP/2 (hyper).
use std::time::Instant;
use anyhow::Context;
use packet_core::*;
use bytes::Bytes;
use futures_util::StreamExt;
use http_body_util::{BodyExt, StreamBody, combinators::UnsyncBoxBody};
use hyper::body::{Frame, Incoming};
use hyper::client::conn::http2::SendRequest;
use hyper_util::rt::{TokioExecutor, TokioIo};
use tokio::io::AsyncReadExt;
use super::body::{Chunk, Payload};
use super::{connect, h1, proxy::Proxy};

type H2Body = UnsyncBoxBody<Bytes, std::io::Error>;

enum Wire { H1(h1::Conn), H2(SendRequest<H2Body>) }

pub(crate) struct Link {
    wire: Wire,
    /// Pool key: connections are interchangeable only within one.
    pub key: String,
    pub used: bool,
    /// Carries connection-bound authentication, so it must never be shared.
    pub private: bool,
    net: NetInfo,
    /// Connection phases, reported for the first exchange only.
    opened: Option<Timings>,
    absolute_form: bool,
    proxy_auth: Option<String>,
}

pub(crate) enum Pending { H1(h1::Framing, bool), H2(Incoming) }

pub(crate) struct Exchange {
    pub head: h1::Head,
    pub body: Pending,
    pub net: NetInfo,
    pub timings: Timings,
    pub sent_headers: Vec<KeyValue>,
    pub request_header_bytes: u64,
}

pub(crate) struct Failed {
    pub error: anyhow::Error,
    /// Whether the server may have seen the request.
    pub sent: bool,
    pub received: bool,
}

pub(crate) struct BodyReader { link: Link, pending: Pending }

impl BodyReader {
    pub async fn chunk(&mut self) -> anyhow::Result<Option<Bytes>> {
        match (&mut self.link.wire, &mut self.pending) {
            (Wire::H1(c), Pending::H1(f, _)) => c.chunk(f).await,
            (_, Pending::H2(b)) => loop {
                match b.frame().await {
                    None => return Ok(None),
                    Some(f) => if let Ok(d) = f.context("failed to read response body")?.into_data() { return Ok(Some(d)) },
                }
            },
            _ => unreachable!("a response body always matches its connection"),
        }
    }

    /// Call only after `chunk` returned `None`. Yields the connection if it may be pooled.
    /// HTTP/2 connections are pooled when opened.
    pub fn reusable(mut self) -> Option<Link> {
        let ok = matches!((&self.link.wire, &self.pending), (Wire::H1(c), Pending::H1(_, true)) if c.clean());
        self.link.used = true;
        (ok && !self.link.private).then_some(self.link)
    }
}

fn max_head(rs: &RequestSettings) -> usize {
    match rs.max_header_bytes { None | Some(0) => 512 << 10, Some(n) => n as usize }
}

fn ms(t: Instant) -> f64 { t.elapsed().as_secs_f64() * 1000.0 }

fn h2_body(p: &Payload) -> H2Body {
    let chunks = futures_util::stream::iter(p.chunks.clone()).flat_map(|c| match c {
        Chunk::Data(d) => futures_util::stream::once(async move { Ok(d) }).boxed(),
        Chunk::File(path, len) => futures_util::stream::once(async move { tokio::fs::File::open(path).await })
            .flat_map(move |f| match f {
                Ok(f) => futures_util::stream::try_unfold(f.take(len), |mut f| async move {
                    let mut buf = vec![0; 16 << 10];
                    let n = f.read(&mut buf).await?;
                    buf.truncate(n);
                    Ok::<_, std::io::Error>((n > 0).then(|| (Bytes::from(buf), f)))
                }).boxed(),
                Err(e) => futures_util::stream::once(async move { Err(e) }).boxed(),
            })
            .boxed(),
    });
    StreamBody::new(chunks.map(|r: std::io::Result<Bytes>| r.map(Frame::data))).boxed_unsync()
}

impl Link {
    pub async fn open(settings: &AppSettings, rs: &RequestSettings, url: &url::Url, proxy: Option<&Proxy>, key: String, start: Instant) -> anyhow::Result<Link> {
        let prepare_ms = ms(start);
        let c = connect::connect(settings, rs, url, proxy).await?;
        let mut timings = c.timings;
        timings.prepare_ms = prepare_ms;
        let wire = if c.h2 {
            let t = Instant::now();
            let (tx, conn) = hyper::client::conn::http2::Builder::new(TokioExecutor::new())
                .max_header_list_size(max_head(rs).min(u32::MAX as usize) as u32)
                .handshake(TokioIo::new(c.io)).await.context("HTTP/2 handshake failed")?;
            tokio::spawn(async move { let _: Result<(), _> = conn.await; });
            timings.tcp_ms += ms(t);
            Wire::H2(tx)
        } else {
            Wire::H1(h1::Conn::new(c.io))
        };
        Ok(Link { wire, key, used: false, private: false, net: c.net, opened: Some(timings), absolute_form: c.absolute_form, proxy_auth: c.proxy_auth })
    }

    /// Marks a pooled connection as taken over for a new request.
    pub fn resume(&mut self, start: Instant) {
        self.used = true;
        self.opened = Some(Timings { prepare_ms: ms(start), ..Default::default() });
    }

    /// Another handle on a multiplexed connection.
    pub fn share(&self) -> Option<Link> {
        match &self.wire {
            Wire::H2(tx) => Some(Link { wire: Wire::H2(tx.clone()), key: self.key.clone(), used: self.used, private: self.private, net: self.net.clone(), opened: None, absolute_form: self.absolute_form, proxy_auth: self.proxy_auth.clone() }),
            Wire::H1(_) => None,
        }
    }

    pub fn alive(&mut self) -> bool {
        match &mut self.wire {
            Wire::H1(c) => !c.stale(),
            Wire::H2(tx) => !tx.is_closed(),
        }
    }

    pub fn version(&self) -> &'static str { match self.wire { Wire::H1(_) => "HTTP/1.1", Wire::H2(_) => "HTTP/2" } }

    pub async fn exchange(&mut self, rs: &RequestSettings, method: &str, url: &url::Url, target: &str, headers: &[KeyValue], body: &Payload) -> Result<Exchange, Failed> {
        let mut sent = false;
        self.try_exchange(rs, method, url, target, headers, body, &mut sent).await.map_err(|error| {
            let received = matches!(&self.wire, Wire::H1(c) if c.received);
            let sent = match &self.wire { Wire::H1(c) => c.wrote, Wire::H2(_) => sent };
            Failed { error, sent, received }
        })
    }

    #[allow(clippy::too_many_arguments)]
    async fn try_exchange(&mut self, rs: &RequestSettings, method: &str, url: &url::Url, target: &str, headers: &[KeyValue], body: &Payload, h2_sent: &mut bool) -> anyhow::Result<Exchange> {
        let mut timings = self.opened.take().unwrap_or_default();
        let net = self.net.clone();
        let mut sent = headers.to_vec();
        match &mut self.wire {
            Wire::H1(conn) => {
                let mut target = target.to_string();
                if self.absolute_form {
                    target = format!("{}{target}", url.origin().ascii_serialization());
                    if let Some(a) = &self.proxy_auth
                        && !sent.iter().any(|h| h.key.eq_ignore_ascii_case("proxy-authorization")) {
                        sent.push(KeyValue::new("Proxy-Authorization", a.clone()));
                    }
                }
                let start = Instant::now();
                let request_header_bytes = conn.send(method, &target, &sent, body).await?;
                let head = conn.read_head(max_head(rs), rs.strict_http.unwrap_or(true)).await?;
                timings.ttfb_ms = ms(start);
                let framing = h1::framing(method, &head);
                let keep = h1::keep_alive(&head, &framing) && !sent.iter().any(|h| h.key.eq_ignore_ascii_case("connection") && h.value.eq_ignore_ascii_case("close"));
                Ok(Exchange { head, body: Pending::H1(framing, keep), net, timings, sent_headers: sent, request_header_bytes })
            }
            Wire::H2(tx) => {
                let mut authority = url.host_str().unwrap_or_default().to_string();
                if let Some(p) = url.port() { authority = format!("{authority}:{p}"); }
                let mut b = http::Request::builder().method(http::Method::from_bytes(method.as_bytes())?);
                sent.clear();
                for h in headers {
                    let name = h.key.to_ascii_lowercase();
                    match name.as_str() {
                        "host" => authority = h.value.clone(),
                        "connection" | "keep-alive" | "transfer-encoding" | "upgrade" | "proxy-connection" => {}
                        _ => {
                            b = b.header(&name, http::HeaderValue::from_bytes(h.value.as_bytes()).with_context(|| format!("invalid value for header '{}'", h.key))?);
                            sent.push(KeyValue::new(name, h.value.clone()));
                        }
                    }
                }
                let uri = format!("{}://{authority}{target}", url.scheme());
                let req = b.uri(uri).body(h2_body(body)).context("cannot build HTTP/2 request")?;
                let request_header_bytes = sent.iter().map(|h| h.key.len() + h.value.len() + 4).sum::<usize>() as u64;
                let start = Instant::now();
                tx.ready().await.context("HTTP/2 connection closed")?;
                *h2_sent = true;
                let res = tx.send_request(req).await.map_err(|e| anyhow::anyhow!("HTTP/2 request failed: {e}; try switching the HTTP version to HTTP/1.x"))?;
                timings.ttfb_ms = ms(start);
                let (parts, incoming) = res.into_parts();
                let headers: Vec<KeyValue> = parts.headers.iter().map(|(k, v)| KeyValue::new(k.as_str(), String::from_utf8_lossy(v.as_bytes()))).collect();
                let bytes = headers.iter().map(|h| h.key.len() + h.value.len() + 4).sum::<usize>() as u64;
                anyhow::ensure!(bytes <= max_head(rs) as u64, "response headers exceed {} bytes", max_head(rs));
                let head = h1::Head { status: parts.status.as_u16(), reason: parts.status.canonical_reason().unwrap_or_default().into(), version: 2, headers, bytes };
                Ok(Exchange { head, body: Pending::H2(incoming), net, timings, sent_headers: sent, request_header_bytes })
            }
        }
    }

    pub fn into_body(self, pending: Pending) -> BodyReader { BodyReader { link: self, pending } }

    /// Discards a response body. Returns the connection if it can be used again.
    pub async fn finish(mut self, pending: Pending) -> Option<Link> {
        match (&mut self.wire, pending) {
            (Wire::H1(c), Pending::H1(mut f, keep)) => {
                if !keep { return None; }
                if c.broken { return None; }
                let mut total = 0;
                loop {
                    match c.chunk(&mut f).await {
                        Ok(Some(b)) => { total += b.len(); if total > 1 << 20 { return None; } }
                        Ok(None) => break,
                        Err(_) => return None,
                    }
                }
            }
            (_, Pending::H2(mut b)) => while let Some(Ok(_)) = b.frame().await {},
            _ => return None,
        }
        self.used = true;
        Some(self)
    }
}
