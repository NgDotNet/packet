//! Subscriptions over WebSocket: graphql-transport-ws, or the legacy subscriptions-transport-ws.
use crate::common::{self, Ctx, msg};
use crate::ws;
use anyhow::{Context, bail};
use packet_core::*;
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio_tungstenite::tungstenite::Message;

const MODERN: &str = "graphql-transport-ws";
const LEGACY: &str = "graphql-ws";

fn payload(body: &Body) -> anyhow::Result<Value> {
    let Body::GraphQl { query, variables, operation } = body else { bail!("only GraphQL subscriptions use a session; send this request over HTTP") };
    let mut p = json!({ "query": query });
    if !variables.trim().is_empty() {
        p["variables"] = serde_json::from_str(variables).context("variables are not valid JSON")?;
    }
    if !operation.trim().is_empty() { p["operationName"] = json!(operation); }
    Ok(p)
}

/// `connection_init` carries the request headers, since many servers authenticate from it.
pub async fn run(mut ctx: Ctx) -> anyhow::Result<()> {
    // owned separately so that `ctx` can be borrowed while commands are awaited
    let mut cmd = std::mem::replace(&mut ctx.cmd, tokio::sync::mpsc::unbounded_channel().1);
    let subscribe = payload(&ctx.req.body)?;
    let mut url = common::request_url(&ctx.req, "ws")?;
    common::apply_query_auth(&mut url, &ctx.req.auth);
    let headers = common::request_headers(&ctx.req)?;
    let offered = format!("{MODERN}, {LEGACY}");
    let (socket, response) = tokio::select! {
        r = ws::open(&ctx, &url, &headers, &offered) => r?,
        _ = ws::closed_by_user(&mut cmd) => { ctx.closed("cancelled while connecting"); return Ok(()) }
    };
    let legacy = response.headers().get("sec-websocket-protocol").is_some_and(|v| v == LEGACY);
    let init: serde_json::Map<String, Value> = headers.iter()
        .filter_map(|(k, v)| Some((k.to_string(), json!(v.to_str().ok()?)))).collect();
    let (mut sink, mut stream) = socket.split();
    let send = |v: Value| Message::Text(v.to_string().into());
    sink.send(send(json!({ "type": "connection_init", "payload": init }))).await?;

    let wait = async {
        while let Some(m) = stream.next().await {
            let Message::Text(t) = m? else { continue };
            let v: Value = serde_json::from_str(&t).context("server sent invalid JSON")?;
            match v["type"].as_str() {
                Some("connection_ack") => return Ok(()),
                Some("connection_error") => bail!("connection refused: {}", v["payload"]),
                _ => {}
            }
        }
        bail!("closed before connection_ack")
    };
    common::with_timeout(ctx.timeout(), wait).await??;
    ctx.connected(format!("{url} ({})", if legacy { "subscriptions-transport-ws" } else { MODERN }));
    let start = json!({ "id": "1", "type": if legacy { "start" } else { "subscribe" }, "payload": subscribe });
    ctx.sent(msg("subscribe", serde_json::to_string_pretty(&start["payload"])?, None, vec![]));
    sink.send(send(start)).await?;

    loop {
        tokio::select! {
            command = cmd.recv() => match command {
                Some(SessionCmd::Close | SessionCmd::EndStream) | None => {
                    let stop = if legacy { "stop" } else { "complete" };
                    let _ = sink.send(send(json!({ "id": "1", "type": stop }))).await;
                    let _ = sink.close().await;
                    ctx.closed("unsubscribed");
                    return Ok(());
                }
                Some(_) => ctx.info("a running subscription takes no further messages"),
            },
            incoming = stream.next() => match incoming {
                Some(Ok(Message::Text(t))) => {
                    let v: Value = serde_json::from_str(&t).context("server sent invalid JSON")?;
                    let body = serde_json::to_string_pretty(&v["payload"])?;
                    match v["type"].as_str() {
                        Some("next" | "data") => ctx.received(msg("next", body, None, vec![])),
                        Some("error") => { ctx.received(msg("error", body.clone(), None, vec![])); bail!("subscription error: {}", v["payload"]) }
                        Some("complete") => { let _ = sink.close().await; ctx.closed("complete"); return Ok(()) }
                        Some("ping") => sink.send(send(json!({ "type": "pong" }))).await?,
                        Some("ka" | "pong" | "connection_ack") => {}
                        other => ctx.info(format!("unknown message type {other:?}")),
                    }
                }
                Some(Ok(Message::Close(f))) => { ctx.closed(ws::close_text(f.as_ref())); return Ok(()) }
                Some(Ok(_)) => {}
                Some(Err(e)) => return Err(e.into()),
                None => { ctx.closed("connection closed"); return Ok(()) }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::time::Duration;
    use tokio_tungstenite::tungstenite::handshake::server::{Request as Upgrade, Response};

    #[tokio::test]
    async fn subscribes_with_both_protocols() {
        for protocol in [MODERN, LEGACY] {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let url = format!("http://{}", listener.local_addr().unwrap());
            tokio::spawn(async move {
                let (tcp, _) = listener.accept().await.unwrap();
                #[allow(clippy::result_large_err)]
                let choose = |_: &Upgrade, mut r: Response| { r.headers_mut().insert("sec-websocket-protocol", protocol.parse().unwrap()); Ok(r) };
                let mut ws = tokio_tungstenite::accept_hdr_async(tcp, choose).await.unwrap();
                let mut got = vec![];
                while got.len() < 2 {
                    if let Some(Ok(Message::Text(t))) = ws.next().await {
                        let v: Value = serde_json::from_str(&t).unwrap();
                        if v["type"] == "connection_init" {
                            assert_eq!(v["payload"]["authorization"], "Bearer t");
                            ws.send(Message::Text(r#"{"type":"connection_ack"}"#.into())).await.unwrap();
                        }
                        got.push(v);
                    }
                }
                let kind = if protocol == LEGACY { "start" } else { "subscribe" };
                assert_eq!(got[1]["type"], kind);
                let next = if protocol == LEGACY { "data" } else { "next" };
                ws.send(Message::Text(json!({"id":"1","type":next,"payload":{"data":{"n":1}}}).to_string().into())).await.unwrap();
                ws.send(Message::Text(r#"{"id":"1","type":"complete"}"#.into())).await.unwrap();
                while ws.next().await.is_some() {}
            });
            let req = Request {
                url, auth: Auth::Bearer { token: "t".into() },
                body: Body::GraphQl { query: "subscription { n }".into(), variables: "{\"a\":1}".into(), operation: String::new() },
                ..Default::default()
            };
            let mut s = crate::connect(req, Default::default(), Arc::new(AppSettings::default()), None).unwrap();
            let mut events = vec![];
            while let Ok(Some(e)) = tokio::time::timeout(Duration::from_secs(10), s.rx.recv()).await {
                events.push(e);
                if matches!(events.last(), Some(SessionEvent::Closed { .. })) { break; }
            }
            assert!(events.iter().any(|e| matches!(e, SessionEvent::Received(m) if m.label == "next" && m.text.contains("\"n\": 1"))), "{events:?}");
            assert!(matches!(events.last(), Some(SessionEvent::Closed { reason }) if reason == "complete"), "{events:?}");
        }
    }
}
