//! Long-lived protocols. All share one session shape.
use packet_core::*;
use std::sync::Arc;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
pub mod ai;
pub mod common;
pub mod graphql;
pub mod grpc;
pub mod kafka;
pub mod mcp;
pub mod mqtt;
mod proxy;
pub mod socketio;
pub mod tls;
pub mod ws;
use common::Ctx;

pub struct Session { pub tx: UnboundedSender<SessionCmd>, pub rx: UnboundedReceiver<SessionEvent> }

/// Everything resolved (variables, auth headers/params) by the caller. Must run inside a tokio runtime.
/// Never panics: failures arrive as `SessionEvent::Error` followed by `Closed`.
pub fn connect(req: Request, rs: RequestSettings, app: Arc<AppSettings>, api_key: Option<String>) -> anyhow::Result<Session> {
    let runtime = tokio::runtime::Handle::try_current().map_err(|_| anyhow::anyhow!("connect needs a tokio runtime"))?;
    let (tx, cmd) = unbounded_channel();
    let (out, rx) = unbounded_channel();
    let (ev, mut inner) = unbounded_channel();
    let ctx = Ctx { req, rs, app, api_key, cmd, ev };
    runtime.spawn(async move {
        // A separate task so that a panic surfaces as an error event.
        let mut task = tokio::spawn(dispatch(ctx));
        let mut closed = false;
        let mut forward = |e: SessionEvent| {
            closed |= matches!(e, SessionEvent::Closed { .. });
            let _ = out.send(e);
        };
        let result = loop {
            tokio::select! {
                biased;
                Some(e) = inner.recv() => forward(e),
                r = &mut task => break r,
            }
        };
        while let Ok(e) = inner.try_recv() { forward(e); }
        let failure = match result {
            Ok(Ok(())) => None,
            Ok(Err(e)) => Some(format!("{e:#}")),
            Err(e) => Some(format!("internal error: {e}")),
        };
        if let Some(f) = failure {
            forward(SessionEvent::Error(f.clone()));
            if !closed { let _ = out.send(SessionEvent::Closed { reason: f }); }
        } else if !closed {
            let _ = out.send(SessionEvent::Closed { reason: "closed".into() });
        }
    });
    Ok(Session { tx, rx })
}

async fn dispatch(ctx: Ctx) -> anyhow::Result<()> {
    match &ctx.req.protocol {
        // Plain HTTP is one-shot; only GraphQL (subscriptions) needs a session.
        Protocol::Http => graphql::run(ctx).await,
        Protocol::WebSocket { .. } => ws::run(ctx).await,
        Protocol::SocketIo { .. } => socketio::run(ctx).await,
        Protocol::Grpc { .. } => grpc::run(ctx).await,
        Protocol::Mqtt { .. } => mqtt::run(ctx).await,
        Protocol::Kafka { .. } => kafka::run(ctx).await,
        Protocol::Mcp { .. } => mcp::run(ctx).await,
        Protocol::Ai { .. } => ai::run(ctx).await,
    }
}
