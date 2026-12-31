//! Socket.IO v2/v3/v4 client over a WebSocket-only Engine.IO transport.
use crate::common::{self, Ctx, Retry, msg};
use crate::ws::{self, Ws};
use anyhow::{Context, anyhow, bail};
use base64::{Engine, engine::general_purpose::STANDARD};
use packet_core::*;
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::time::Duration;
use tokio::time::Instant;
use tokio_tungstenite::tungstenite::Message;

mod packet;
use packet::{Kind, Packet};

struct Client {
    ws: Ws,
    /// Engine.IO 3 (socket.io v2) instead of 4: the client pings and binary frames carry a type byte.
    eio3: bool,
    nsp: String,
}

impl Client {
    async fn send(&mut self, m: Message) -> anyhow::Result<()> { self.ws.send(m).await.context("send failed") }

    async fn send_packet(&mut self, p: Packet) -> anyhow::Result<()> {
        let (text, attachments) = p.encode();
        self.send(Message::Text(format!("4{text}").into())).await?;
        for mut a in attachments {
            if self.eio3 { a.insert(0, 4); }
            self.send(Message::Binary(a.into())).await?;
        }
        Ok(())
    }

    async fn frame(&mut self) -> anyhow::Result<Message> {
        match self.ws.next().await {
            Some(Ok(m)) => Ok(m),
            Some(Err(e)) => Err(anyhow!("connection failed: {e}")),
            None => bail!("connection closed by server"),
        }
    }
}

/// Event arguments from composer text: a JSON array is the argument list, other JSON is one
/// argument, anything else one string. A binary payload is appended as a further argument.
fn arguments(text: &str, binary: Option<Vec<u8>>) -> (Vec<Value>, Vec<Vec<u8>>) {
    let mut args = match serde_json::from_str::<Value>(text) {
        Ok(Value::Array(a)) => a,
        Ok(v) => vec![v],
        Err(_) if text.is_empty() => vec![],
        Err(_) => vec![Value::String(text.to_string())],
    };
    let mut attachments = vec![];
    if let Some(b) = binary {
        args.push(json!({"_placeholder": true, "num": 0}));
        attachments.push(b);
    }
    (args, attachments)
}

/// Stream row for an event or ack. A single string argument is shown unquoted.
fn row(label: String, args: &[Value], attachments: &[Vec<u8>], meta: Vec<KeyValue>) -> StreamMsg {
    let mut meta = meta;
    for (i, a) in attachments.iter().enumerate() {
        meta.push(KeyValue::new(format!("attachment {i} (base64)"), STANDARD.encode(a)));
    }
    let text = match args {
        [Value::String(s)] => s.clone(),
        [v] => v.to_string(),
        v => Value::Array(v.to_vec()).to_string(),
    };
    msg(label, text, attachments.first().cloned(), meta)
}

struct Session {
    /// `None` shows every event; set once the user names events to listen to.
    listen: Option<HashSet<String>>,
    want_ack: bool,
    default_event: String,
    next_id: u64,
    acks: HashMap<u64, String>,
}

impl Session {
    fn deliver(&mut self, ctx: &Ctx, p: Packet, attachments: Vec<Vec<u8>>) {
        let Value::Array(mut args) = p.data else { return ctx.info("ignored a packet without an argument list") };
        let mut meta = vec![];
        if let Some(id) = p.id { meta.push(KeyValue::new("ackId", id.to_string())); }
        match p.kind {
            Kind::Event | Kind::BinaryEvent => {
                if args.is_empty() { return ctx.info("ignored an event without a name"); }
                let name = match args.remove(0) { Value::String(s) => s, v => v.to_string() };
                if self.listen.as_ref().is_some_and(|l| !l.contains(&name)) { return; }
                ctx.received(row(name, &args, &attachments, meta));
            }
            _ => {
                let event = p.id.and_then(|id| self.acks.remove(&id)).unwrap_or_default();
                ctx.received(row(format!("ack {event}").trim_end().to_string(), &args, &attachments, meta));
            }
        }
    }

    async fn emit(&mut self, ctx: &Ctx, client: &mut Client, label: String, text: String, binary: Option<Vec<u8>>) -> anyhow::Result<()> {
        let event = if label.is_empty() { self.default_event.clone() } else { label };
        let (args, attachments) = arguments(&text, binary);
        let id = self.want_ack.then(|| { self.next_id += 1; self.next_id - 1 });
        if let Some(id) = id { self.acks.insert(id, event.clone()); }
        let mut data = vec![Value::String(event.clone())];
        data.extend(args.iter().cloned());
        let kind = if attachments.is_empty() { Kind::Event } else { Kind::BinaryEvent };
        let meta = id.map(|i| vec![KeyValue::new("ackId", i.to_string())]).unwrap_or_default();
        let shown = row(event, &args, &attachments, meta);
        client.send_packet(Packet { kind, nsp: client.nsp.clone(), id, data: Value::Array(data), attachments, count: 0 }).await?;
        ctx.sent(shown);
        Ok(())
    }
}

/// Splits the URL into the namespace (its path) and the Engine.IO endpoint (`path` setting).
fn endpoint(mut url: url::Url, path: &str, eio: u8) -> (url::Url, String) {
    let nsp = match url.path().trim_end_matches('/') { "" => "/".to_string(), p => p.to_string() };
    let path = path.trim_matches('/');
    url.set_path(&format!("/{}/", if path.is_empty() { "socket.io" } else { path }));
    url.query_pairs_mut().append_pair("EIO", &eio.to_string()).append_pair("transport", "websocket");
    (url, nsp)
}

/// Engine.IO open packet, then the namespace CONNECT exchange.
async fn handshake(ctx: &Ctx, url: &url::Url, nsp: String, eio3: bool) -> anyhow::Result<(Client, String, Duration, Duration)> {
    let headers = common::request_headers(&ctx.req)?;
    let (ws, _) = ws::open(ctx, url, &headers, "").await?;
    let mut client = Client { ws, eio3, nsp };
    let exchange = async {
        let open: Value = match client.frame().await? {
            Message::Text(t) if t.as_str().starts_with('0') => serde_json::from_str(&t.as_str()[1..]).context("bad Engine.IO open packet")?,
            other => bail!("expected an Engine.IO open packet, got {other:?} (check the client version and handshake path)"),
        };
        let ms = |k: &str, d: u64| Duration::from_millis(open[k].as_u64().unwrap_or(d));
        let (interval, timeout) = (ms("pingInterval", 25_000), ms("pingTimeout", 20_000));
        let mut sid = open["sid"].as_str().unwrap_or_default().to_string();
        // v2 servers connect the root namespace by themselves; everything else is explicit.
        if !eio3 || client.nsp != "/" {
            client.send_packet(Packet::control(Kind::Connect, &client.nsp)).await?;
        }
        loop {
            match client.frame().await? {
                Message::Text(t) => match t.as_str().split_at_checked(1) {
                    Some(("2", rest)) => client.send(Message::Text(format!("3{rest}").into())).await?,
                    Some(("4", rest)) => {
                        let p = Packet::decode(rest)?;
                        if p.nsp != client.nsp { continue; }
                        match p.kind {
                            Kind::Connect => {
                                if let Some(s) = p.data["sid"].as_str() { sid = s.to_string(); }
                                break;
                            }
                            Kind::Error => bail!("connection to namespace {} rejected: {}", client.nsp, p.data),
                            _ => bail!("unexpected packet before the namespace was connected"),
                        }
                    }
                    Some(("1", _)) => bail!("server closed the Engine.IO session"),
                    _ => {}
                },
                Message::Close(f) => bail!("server closed the connection: {}", ws::close_text(f.as_ref())),
                _ => {}
            }
        }
        Ok((sid, interval, timeout))
    };
    let (sid, interval, timeout) = common::with_timeout(ctx.handshake_timeout()?, exchange).await??;
    Ok((client, sid, interval, timeout))
}

pub async fn run(mut ctx: Ctx) -> anyhow::Result<()> {
    let Protocol::SocketIo { version, path, event, listen, ack, .. } = ctx.req.protocol.clone() else { bail!("not a Socket.IO request") };
    let version = if version == 0 { 3 } else { version };
    if !(2..=4).contains(&version) { bail!("unsupported Socket.IO client version {version}"); }
    let eio3 = version == 2;
    let mut url = common::request_url(&ctx.req, "http")?;
    common::apply_query_auth(&mut url, &ctx.req.auth);
    let (url, nsp) = endpoint(url, &path, if eio3 { 3 } else { 4 });

    let listen: HashSet<String> = listen.into_iter().filter(|l| !l.is_empty()).collect();
    let mut s = Session {
        listen: (!listen.is_empty()).then_some(listen),
        want_ack: ack,
        default_event: if event.is_empty() { "message".into() } else { event },
        next_id: 0,
        acks: HashMap::new(),
    };
    let mut retry = Retry::new(&ctx)?;
    loop {
        let Err(lost) = connection(&mut ctx, &mut retry, &mut s, &url, nsp.clone(), eio3).await else { return Ok(()) };
        // Acks of the old connection can no longer arrive.
        s.acks.clear();
        if !retry.wait(&mut ctx, lost).await? { return Ok(()) }
    }
}

/// One connection. `Ok` means the session is over (and `Closed` was emitted); `Err` may be retried.
async fn connection(ctx: &mut Ctx, retry: &mut Retry, s: &mut Session, url: &url::Url, nsp: String, eio3: bool) -> anyhow::Result<()> {
    let mut cmd = ctx.take_cmd();
    let connected = tokio::select! {
        r = handshake(ctx, url, nsp, eio3) => Some(r),
        _ = ws::closed_by_user(&mut cmd) => None,
    };
    ctx.cmd = cmd;
    let connected = connected.transpose()?;
    let Some((mut client, sid, interval, timeout)) = connected else { ctx.closed("cancelled while connecting"); return Ok(()) };
    retry.reset();
    ctx.connected(format!("{url}\nnamespace {}, sid {sid}", client.nsp));

    // A binary packet waiting for its attachment frames.
    let mut pending: Option<(Packet, Vec<Vec<u8>>)> = None;
    let mut ping = tokio::time::interval_at(Instant::now() + interval, interval.max(Duration::from_millis(10)));
    let silence = interval.saturating_add(timeout);
    let mut deadline = Instant::now() + silence;
    loop {
        tokio::select! {
            cmd = ctx.cmd.recv() => match cmd {
                Some(SessionCmd::Send { label, text, binary }) => s.emit(ctx, &mut client, label, text, binary).await?,
                Some(SessionCmd::Subscribe { topic, .. }) => { s.listen.get_or_insert_default().insert(topic); }
                Some(SessionCmd::Unsubscribe { topic }) => { if let Some(l) = &mut s.listen { l.remove(&topic); } }
                Some(SessionCmd::EndStream) => {}
                Some(SessionCmd::Close) | None => {
                    // Best effort: the server may already be gone.
                    let _ = tokio::time::timeout(Duration::from_secs(2), async {
                        client.send_packet(Packet::control(Kind::Disconnect, &client.nsp)).await?;
                        Ws::close(&mut client.ws, None).await?;
                        while let Some(m) = client.ws.next().await { m?; }
                        anyhow::Ok(())
                    }).await;
                    ctx.closed("io client disconnect");
                    return Ok(());
                }
            },
            frame = client.frame() => {
                deadline = Instant::now() + silence;
                match frame? {
                    Message::Text(t) => match t.as_str().split_at_checked(1) {
                        Some(("1", _)) if retry.left() => bail!("transport close"),
                        Some(("1", _)) => { ctx.closed("transport close"); return Ok(()) }
                        Some(("2", rest)) => client.send(Message::Text(format!("3{rest}").into())).await?,
                        Some(("4", rest)) => match Packet::decode(rest) {
                            Ok(p) if p.nsp != client.nsp => {}
                            Ok(p) => match p.kind {
                                Kind::Disconnect => { ctx.closed("io server disconnect"); return Ok(()) }
                                Kind::Error => ctx.error(format!("server error: {}", p.data)),
                                Kind::Connect => {}
                                Kind::BinaryEvent | Kind::BinaryAck if p.count > 0 => pending = Some((p, vec![])),
                                _ => s.deliver(ctx, p, vec![]),
                            },
                            Err(e) => ctx.error(format!("{e:#}")),
                        },
                        _ => {}
                    },
                    Message::Binary(b) => {
                        let data = if eio3 { b.get(1..).unwrap_or_default().to_vec() } else { b.to_vec() };
                        match &mut pending {
                            Some((p, got)) => {
                                got.push(data);
                                if got.len() >= p.count {
                                    if let Some((p, got)) = pending.take() { s.deliver(ctx, p, got); }
                                }
                            }
                            None => ctx.info("ignored an unexpected binary frame"),
                        }
                    }
                    Message::Close(f) if retry.left() => bail!("server closed the connection: {}", ws::close_text(f.as_ref())),
                    Message::Close(f) => { ctx.closed(ws::close_text(f.as_ref())); return Ok(()) }
                    _ => {}
                }
            },
            _ = ping.tick(), if eio3 => client.send(Message::Text("2".into())).await?,
            _ = tokio::time::sleep_until(deadline) => bail!("ping timeout: nothing received for {} ms", silence.as_millis()),
        }
    }
}
