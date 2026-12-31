//! One HTTP/2 connection (h2c or TLS) usable as a tonic transport.
use crate::common;
use anyhow::{Context as _, anyhow};
use packet_core::*;
use hyper::client::conn::http2::SendRequest;
use hyper_util::rt::{TokioExecutor, TokioIo};
use std::task::{Context, Poll};
use tokio::io::{AsyncRead, AsyncWrite};
use tonic::body::Body;
use tonic::codegen::Service;

#[derive(Clone)]
pub struct Transport(SendRequest<Body>);

impl Service<http::Request<Body>> for Transport {
    type Response = http::Response<hyper::body::Incoming>;
    type Error = hyper::Error;
    type Future = std::pin::Pin<Box<dyn std::future::Future<Output = Result<Self::Response, Self::Error>> + Send>>;
    fn poll_ready(&mut self, cx: &mut Context<'_>) -> Poll<Result<(), hyper::Error>> { self.0.poll_ready(cx) }
    fn call(&mut self, request: http::Request<Body>) -> Self::Future { Box::pin(self.0.send_request(request)) }
}

pub struct Channel {
    transport: Transport,
    pub origin: http::Uri,
    /// Path in front of `/package.Service/Method` (usually empty).
    pub prefix: String,
}

async fn handshake<S: AsyncRead + AsyncWrite + Send + Unpin + 'static>(stream: S) -> anyhow::Result<Transport> {
    let (sender, connection) = hyper::client::conn::http2::handshake(TokioExecutor::new(), TokioIo::new(stream)).await.context("HTTP/2 handshake failed")?;
    // ends on its own once every sender is dropped
    tokio::spawn(connection);
    Ok(Transport(sender))
}

impl Channel {
    pub async fn connect(req: &Request, tls: bool, rs: &RequestSettings, app: &AppSettings) -> anyhow::Result<Channel> {
        let raw = req.url.trim();
        anyhow::ensure!(!raw.is_empty(), "URL is empty");
        let (scheme, rest) = raw.split_once("://").unwrap_or(("", raw));
        let tls = tls || matches!(scheme, "https" | "grpcs");
        let url = url::Url::parse(&format!("{}://{rest}", if tls { "https" } else { "http" })).map_err(|e| anyhow!("invalid URL: {e}"))?;
        let host = url.host_str().context("URL has no host")?.to_string();
        let port = url.port_or_known_default().unwrap_or(if tls { 443 } else { 80 });
        let bare = host.trim_start_matches('[').trim_end_matches(']').to_string();
        // `grpc.server_name` replaces the host in certificate checks, SNI and `:authority`.
        let server_name = common::option(req, "grpc.server_name");
        let origin: http::Uri = format!("{}://{}:{port}", url.scheme(), server_name.unwrap_or(&host)).parse().context("invalid grpc.server_name")?;
        let settings = rs.over(&app.request);
        let handshake_ms = common::option_num(req, "handshake_timeout_ms")?.or(settings.timeout_ms);
        let limit = handshake_ms.filter(|t| *t > 0).map(std::time::Duration::from_millis);
        let config = if tls { Some(crate::tls::client_config(rs, app, &bare, &["h2"])?) } else { None };
        let transport = common::with_timeout(limit, async {
            handshake(common::dial(app, &host, port, config, server_name).await?).await
        }).await??;
        Ok(Channel { transport, origin, prefix: url.path().trim_end_matches('/').to_string() })
    }

    pub fn client(&self, max_bytes: Option<u64>) -> tonic::client::Grpc<Transport> {
        let max = max_bytes.filter(|m| *m > 0).map_or(usize::MAX, |m| m as usize);
        tonic::client::Grpc::with_origin(self.transport.clone(), self.origin.clone()).max_decoding_message_size(max)
    }
}
