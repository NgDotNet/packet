//! Loopback hyper server shared by mock, capture and MCP.
use bytes::Bytes;
use futures_util::future::BoxFuture;
use http_body_util::{BodyExt, Full, combinators::BoxBody};
use hyper::{Request, Response, body::Incoming, service::service_fn};
use hyper_util::rt::{TokioIo, TokioTimer};
use std::{convert::Infallible, net::SocketAddr, sync::Arc};
use tokio_util::sync::CancellationToken;

pub(crate) type Body = BoxBody<Bytes, hyper::Error>;
pub(crate) fn full(b: impl Into<Bytes>) -> Body { Full::new(b.into()).map_err(|e| match e {}).boxed() }

pub(crate) type Handler = Arc<dyn Fn(Request<Incoming>) -> BoxFuture<'static, Response<Body>> + Send + Sync>;

/// Binds 127.0.0.1 only and serves until cancelled.
pub(crate) async fn serve(port: u16, cancel: CancellationToken, handler: Handler) -> anyhow::Result<SocketAddr> {
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", port)).await.map_err(|e| anyhow::anyhow!("cannot listen on 127.0.0.1:{port}: {e}"))?;
    let addr = listener.local_addr()?;
    tokio::spawn(async move {
        loop {
            let stream = tokio::select! {
                s = listener.accept() => match s { Ok((s, _)) => s, Err(_) => { tokio::time::sleep(std::time::Duration::from_millis(50)).await; continue } },
                _ = cancel.cancelled() => break,
            };
            let (handler, cancel) = (handler.clone(), cancel.clone());
            tokio::spawn(async move {
                let service = service_fn(move |req| {
                    let f = handler(req);
                    async move { Ok::<_, Infallible>(f.await) }
                });
                let conn = hyper::server::conn::http1::Builder::new().timer(TokioTimer::new()).preserve_header_case(true).serve_connection(TokioIo::new(stream), service).with_upgrades();
                tokio::select! { _ = conn => {}, _ = cancel.cancelled() => {} }
            });
        }
    });
    Ok(addr)
}
