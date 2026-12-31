//! MQTT 3.1.1 / 5 client over TCP, TLS or WebSocket. rumqttc supplies the packet codec; the
//! transport is ours so that every scheme shares the app's TLS, header and timeout handling.
use crate::common::{self, BoxIo, Ctx, Retry, msg, payload};
use crate::ws;
use anyhow::{Context, anyhow, bail};
use packet_core::*;
use bytes::BytesMut;
use futures_util::{SinkExt, StreamExt};
use std::collections::HashMap;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::time::Instant;
use tokio_tungstenite::tungstenite::Message;

mod codec;
use codec::{Hello, Incoming, Outgoing, PublishProps, Will};

enum Transport { Stream(BoxIo), Ws(Box<ws::Ws>) }

struct Wire { transport: Transport, v5: bool, buf: BytesMut, max: usize }

impl Wire {
    async fn send(&mut self, p: Outgoing<'_>) -> anyhow::Result<()> {
        let bytes = codec::encode(self.v5, p)?;
        anyhow::ensure!(bytes.len() <= self.max, "packet of {} bytes exceeds max_message_bytes", bytes.len());
        match &mut self.transport {
            Transport::Stream(s) => { s.write_all(&bytes).await.context("send failed")?; s.flush().await.context("send failed") }
            Transport::Ws(w) => w.send(Message::Binary(bytes.freeze())).await.context("send failed"),
        }
    }

    /// Cancel safe: partial input stays in `buf`.
    async fn recv(&mut self) -> anyhow::Result<Incoming> {
        loop {
            if let Some(p) = codec::decode(self.v5, &mut self.buf, self.max)? { return Ok(p); }
            match &mut self.transport {
                Transport::Stream(s) => {
                    self.buf.reserve(4096);
                    if s.read_buf(&mut self.buf).await.context("connection failed")? == 0 { bail!("connection closed by broker"); }
                }
                Transport::Ws(w) => match w.next().await {
                    Some(Ok(Message::Binary(b))) => self.buf.extend_from_slice(&b),
                    Some(Ok(Message::Close(f))) => bail!("connection closed by broker: {}", ws::close_text(f.as_ref())),
                    Some(Ok(_)) => {}
                    Some(Err(e)) => bail!("connection failed: {e}"),
                    None => bail!("connection closed by broker"),
                },
            }
        }
    }
}

async fn open(ctx: &Ctx, v5: bool) -> anyhow::Result<(Wire, String)> {
    let mut url = common::request_url(&ctx.req, "mqtt")?;
    let scheme = url.scheme().to_string();
    let transport = match scheme.as_str() {
        "mqtt" | "tcp" | "mqtts" | "ssl" | "tls" => {
            let secure = !matches!(scheme.as_str(), "mqtt" | "tcp");
            let host = url.host_str().filter(|h| !h.is_empty()).context("URL has no host")?.to_string();
            let port = url.port().unwrap_or(if secure { 8883 } else { 1883 });
            let tls = if secure { Some(crate::tls::client_config(&ctx.rs, &ctx.app, &host, &[])?) } else { None };
            Transport::Stream(common::with_timeout(ctx.handshake_timeout()?, common::dial(&ctx.app, &host, port, tls, None)).await??)
        }
        // wxs/alis are the mini-program spellings of a secure WebSocket.
        "ws" | "wss" | "wxs" | "alis" => {
            common::apply_query_auth(&mut url, &ctx.req.auth);
            let mut headers = common::request_headers(&ctx.req)?;
            // Basic auth belongs in CONNECT, not the upgrade request.
            if matches!(ctx.req.auth, Auth::Basic { .. }) { headers.remove(http::header::AUTHORIZATION); }
            let (socket, _) = ws::open(ctx, &url, &headers, "mqtt").await?;
            Transport::Ws(Box::new(socket))
        }
        other => bail!("unsupported MQTT scheme {other:?}"),
    };
    let max = ctx.max_message_bytes()?.map_or(codec::MAX_PACKET, |m| m.min(codec::MAX_PACKET));
    Ok((Wire { transport, v5, buf: BytesMut::new(), max }, url.to_string()))
}

enum Waiting { Publish(StreamMsg), Subscribe(String), Unsubscribe(String) }

#[derive(Default)]
struct Session {
    last_id: u16,
    waiting: HashMap<u16, Waiting>,
    /// QoS 2 ids received but not yet released, to drop redeliveries.
    inbound: std::collections::HashSet<u16>,
}

impl Session {
    fn next_id(&mut self) -> anyhow::Result<u16> {
        for _ in 0..u16::MAX {
            self.last_id = self.last_id.checked_add(1).unwrap_or(1);
            if !self.waiting.contains_key(&self.last_id) { return Ok(self.last_id); }
        }
        Err(anyhow!("too many unacknowledged MQTT messages"))
    }

    async fn subscribe(&mut self, wire: &mut Wire, topic: String, qos: u8) -> anyhow::Result<()> {
        let pkid = self.next_id()?;
        wire.send(Outgoing::Subscribe { topic: &topic, qos: qos.min(2), pkid }).await?;
        self.waiting.insert(pkid, Waiting::Subscribe(topic));
        Ok(())
    }

    async fn handle(&mut self, ctx: &Ctx, wire: &mut Wire, p: Incoming) -> anyhow::Result<()> {
        match p {
            Incoming::Publish { topic, payload: data, qos, retain, dup, pkid, mut meta } => {
                let fresh = qos != 2 || self.inbound.insert(pkid);
                if fresh {
                    let (text, binary) = payload(&data);
                    meta.insert(0, KeyValue::new("qos", qos.to_string()));
                    meta.insert(1, KeyValue::new("retain", retain.to_string()));
                    if dup { meta.push(KeyValue::new("dup", "true")); }
                    ctx.received(msg(topic, text, binary, meta));
                }
                match qos {
                    1 => wire.send(Outgoing::PubAck(pkid)).await?,
                    2 => wire.send(Outgoing::PubRec(pkid)).await?,
                    _ => {}
                }
            }
            Incoming::PubRel(id) => { self.inbound.remove(&id); wire.send(Outgoing::PubComp(id)).await?; }
            // A publish counts as sent once the broker has taken responsibility for it.
            Incoming::PubAck { pkid, error } => if let Some(Waiting::Publish(m)) = self.waiting.remove(&pkid) {
                match error { None => ctx.sent(m), Some(e) => ctx.error(format!("publish to {} failed: {e}", m.label)) }
            },
            Incoming::PubRec { pkid, error } => match error {
                None => wire.send(Outgoing::PubRel(pkid)).await?,
                Some(e) => if let Some(Waiting::Publish(m)) = self.waiting.remove(&pkid) { ctx.error(format!("publish to {} failed: {e}", m.label)) },
            },
            Incoming::PubComp(id) => if let Some(Waiting::Publish(m)) = self.waiting.remove(&id) { ctx.sent(m) },
            Incoming::SubAck { pkid, result } => if let Some(Waiting::Subscribe(topic)) = self.waiting.remove(&pkid) {
                match result {
                    Ok(q) => ctx.info(format!("subscribed to {topic} (QoS {})", q.first().copied().unwrap_or(0))),
                    Err(e) => ctx.error(format!("{topic}: {e}")),
                }
            },
            Incoming::UnsubAck(id) => if let Some(Waiting::Unsubscribe(topic)) = self.waiting.remove(&id) { ctx.info(format!("unsubscribed from {topic}")) },
            Incoming::PingReq | Incoming::PingResp => {}
            Incoming::ConnAck { .. } => bail!("broker sent a second CONNACK"),
            Incoming::Disconnect(why) => bail!("{why}"),
        }
        Ok(())
    }
}

type Extras = (Option<Will>, Option<u32>, PublishProps);

/// The `mqtt.*` request options. Properties other than the will itself need MQTT 5.
fn extras(req: &Request, v5: bool) -> anyhow::Result<Extras> {
    let opt = |n: &str| common::option(req, n);
    if !v5 && let Some(name) = ["mqtt.session_expiry", "mqtt.content_type", "mqtt.response_topic", "mqtt.message_expiry", "mqtt.payload_format", "mqtt.user_properties"].into_iter().find(|n| opt(n).is_some()) {
        bail!("{name} requires MQTT 5");
    }
    let will = match opt("mqtt.will.topic") {
        None => None,
        Some(topic) => {
            anyhow::ensure!(!topic.contains(['+', '#']), "mqtt.will.topic cannot contain wildcards");
            let qos = common::option_num::<u8>(req, "mqtt.will.qos")?.unwrap_or(0);
            anyhow::ensure!(qos <= 2, "mqtt.will.qos must be 0, 1 or 2");
            // Not trimmed: the payload is data.
            let payload = req.options.get("mqtt.will.payload").cloned().unwrap_or_default().into_bytes();
            Some(Will { topic: topic.into(), payload, qos, retain: common::option_bool(req, "mqtt.will.retain")?.unwrap_or(false) })
        }
    };
    let payload_format = common::option_num::<u8>(req, "mqtt.payload_format")?;
    anyhow::ensure!(payload_format.is_none_or(|f| f <= 1), "mqtt.payload_format must be 0 or 1");
    let publish = PublishProps {
        content_type: opt("mqtt.content_type").map(str::to_string),
        response_topic: opt("mqtt.response_topic").map(str::to_string),
        message_expiry: common::option_num(req, "mqtt.message_expiry")?,
        payload_format,
        user_properties: opt("mqtt.user_properties").map(user_properties).transpose()?.unwrap_or_default(),
    };
    Ok((will, common::option_num(req, "mqtt.session_expiry")?, publish))
}

/// Accepts `{"k":"v"}`, `[["k","v"]]` or `[{"key":"k","value":"v"}]`.
fn user_properties(json: &str) -> anyhow::Result<Vec<(String, String)>> {
    use serde_json::Value;
    let text = |v: &Value| v.as_str().map_or_else(|| v.to_string(), str::to_string);
    let bad = || anyhow!("mqtt.user_properties must be a JSON object or a list of key/value pairs");
    match serde_json::from_str::<Value>(json).map_err(|_| bad())? {
        Value::Object(map) => Ok(map.iter().map(|(k, v)| (k.clone(), text(v))).collect()),
        Value::Array(items) => items.iter().map(|i| {
            let (k, v) = match i {
                Value::Array(p) if p.len() == 2 => (&p[0], &p[1]),
                Value::Object(o) => (o.get("key").ok_or_else(bad)?, o.get("value").ok_or_else(bad)?),
                _ => return Err(bad()),
            };
            Ok((text(k), text(v)))
        }).collect(),
        _ => Err(bad()),
    }
}

pub async fn run(mut ctx: Ctx) -> anyhow::Result<()> {
    let Protocol::Mqtt { version, client_id, mut username, mut password, keep_alive_s, clean, topics, publish_topic, qos, retain, .. } = ctx.req.protocol.clone() else {
        bail!("not an MQTT request")
    };
    let v5 = match version {
        0 | 5 => true,
        3 | 4 => false,
        v => bail!("unsupported MQTT version {v} (use 3.1.1 = 4, or 5)"),
    };
    if username.is_empty() && let Auth::Basic { username: u, password: p } = &ctx.req.auth {
        (username, password) = (u.clone(), p.clone());
    }
    let client_id = if client_id.is_empty() { format!("packet-{:08x}", rand::random::<u32>()) } else { client_id };
    let (will, session_expiry, publish) = extras(&ctx.req, v5)?;
    let hello = Hello { client_id, keep_alive: keep_alive_s, clean, username, password, will, session_expiry };

    // Kept across reconnects, so that subscriptions made while connected are restored.
    let mut subscriptions: indexmap::IndexMap<String, u8> =
        topics.into_iter().filter(|t| t.subscribed && !t.topic.is_empty()).map(|t| (t.topic, t.qos)).collect();
    let spec = Spec { v5, hello, publish_topic, qos: qos.min(2), retain, publish, keep_alive_s };
    let mut retry = Retry::new(&ctx)?;
    loop {
        let Err(lost) = connection(&mut ctx, &mut retry, &spec, &mut subscriptions).await else { return Ok(()) };
        if !retry.wait(&mut ctx, lost).await? { return Ok(()) }
    }
}

struct Spec { v5: bool, hello: Hello, publish_topic: String, qos: u8, retain: bool, publish: PublishProps, keep_alive_s: u16 }

/// One connection. `Ok` means the session is over (and `Closed` was emitted); `Err` may be retried.
async fn connection(ctx: &mut Ctx, retry: &mut Retry, spec: &Spec, subscriptions: &mut indexmap::IndexMap<String, u8>) -> anyhow::Result<()> {
    let Spec { v5, ref hello, ref publish_topic, qos, retain, ref publish, keep_alive_s } = *spec;
    let mut cmd = ctx.take_cmd();
    let connect = async {
        let (mut wire, url) = open(ctx, v5).await?;
        let answer = common::with_timeout(ctx.handshake_timeout()?, async {
            wire.send(Outgoing::Connect(hello)).await?;
            wire.recv().await
        }).await??;
        match answer {
            Incoming::ConnAck { refused: None, session_present, server_keep_alive } => Ok((wire, url, session_present, server_keep_alive)),
            Incoming::ConnAck { refused: Some(why), .. } => Err(anyhow!("connection refused: {why}")),
            Incoming::Disconnect(why) => Err(anyhow!("{why}")),
            other => Err(anyhow!("expected CONNACK, got {other:?}")),
        }
    };
    let connected = tokio::select! {
        r = connect => Some(r),
        _ = ws::closed_by_user(&mut cmd) => None,
    };
    ctx.cmd = cmd;
    let connected = connected.transpose()?;
    let Some((mut wire, url, session_present, server_keep_alive)) = connected else { ctx.closed("cancelled while connecting"); return Ok(()) };
    retry.reset();
    ctx.connected(format!("{url}\nMQTT {} as {}, session present: {session_present}", if v5 { "5" } else { "3.1.1" }, hello.client_id));

    let mut s = Session::default();
    for (topic, qos) in subscriptions.iter() {
        s.subscribe(&mut wire, topic.clone(), *qos).await?;
    }

    let keep_alive = Duration::from_secs(server_keep_alive.unwrap_or(keep_alive_s).into());
    let period = if keep_alive.is_zero() { Duration::from_secs(3600) } else { keep_alive };
    let mut ping = tokio::time::interval_at(Instant::now() + period, period);
    let mut heard = Instant::now();
    loop {
        tokio::select! {
            cmd = ctx.cmd.recv() => match cmd {
                Some(SessionCmd::Send { label, text, binary }) => {
                    let topic = if label.is_empty() { publish_topic.to_string() } else { label };
                    if topic.is_empty() || topic.contains(['+', '#']) {
                        ctx.error("publish needs a topic without wildcards");
                        continue;
                    }
                    let data = binary.unwrap_or_else(|| text.into_bytes());
                    let (shown, raw) = payload(&data);
                    let row = msg(topic.clone(), shown, raw, vec![KeyValue::new("qos", qos.to_string()), KeyValue::new("retain", retain.to_string())]);
                    let pkid = if qos == 0 { 0 } else { s.next_id()? };
                    wire.send(Outgoing::Publish { topic: &topic, payload: &data, qos, retain, pkid, props: publish }).await?;
                    if qos == 0 { ctx.sent(row) } else { s.waiting.insert(pkid, Waiting::Publish(row)); }
                }
                Some(SessionCmd::Subscribe { topic, qos }) => {
                    subscriptions.insert(topic.clone(), qos);
                    s.subscribe(&mut wire, topic, qos).await?;
                }
                Some(SessionCmd::Unsubscribe { topic }) => {
                    subscriptions.shift_remove(&topic);
                    let pkid = s.next_id()?;
                    wire.send(Outgoing::Unsubscribe { topic: &topic, pkid }).await?;
                    s.waiting.insert(pkid, Waiting::Unsubscribe(topic));
                }
                Some(SessionCmd::EndStream) => {}
                Some(SessionCmd::Close) | None => {
                    // Best effort: the broker may already be gone.
                    let _ = tokio::time::timeout(Duration::from_secs(2), async {
                        wire.send(Outgoing::Disconnect).await?;
                        match &mut wire.transport {
                            Transport::Stream(st) => st.shutdown().await?,
                            Transport::Ws(w) => ws::Ws::close(w, None).await?,
                        }
                        anyhow::Ok(())
                    }).await;
                    ctx.closed("disconnected");
                    return Ok(());
                }
            },
            packet = wire.recv() => {
                heard = Instant::now();
                s.handle(ctx, &mut wire, packet?).await?;
            }
            _ = ping.tick(), if !keep_alive.is_zero() => {
                // Two silent intervals means our pings are not being answered.
                if heard.elapsed() > keep_alive * 2 + Duration::from_secs(1) { bail!("keep-alive timeout"); }
                wire.send(Outgoing::PingReq).await?;
            }
        }
    }
}
