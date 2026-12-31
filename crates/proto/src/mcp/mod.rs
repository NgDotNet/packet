//! MCP client (stdio, streamable HTTP, HTTP+SSE).
//!
//! `SessionCmd::Send { label, text }`: `label` is the JSON-RPC method and `text` its params. An empty
//! label sends `text` as a raw message. `respond:<id>` answers a server request (sampling,
//! elicitation) with `text` as the result, `reject:<id>` declines it.
use crate::common::{self, Ctx, msg};
use anyhow::{Context, anyhow, bail};
use packet_core::*;
use serde_json::{Value, json};
use std::collections::{HashMap, VecDeque};

pub(crate) mod http;
mod transport;
#[cfg(test)]
mod tests;

use transport::{Incoming, Transport};

const PROTOCOL_VERSION: &str = "2025-06-18";

struct Client {
    link: Transport,
    ev: tokio::sync::mpsc::UnboundedSender<SessionEvent>,
    next_id: u64,
    /// id -> method of our requests awaiting a response
    pending: HashMap<u64, String>,
}

fn pretty(v: &Value) -> String { serde_json::to_string_pretty(v).unwrap_or_default() }

impl Client {
    fn emit(&self, e: SessionEvent) { let _ = self.ev.send(e); }
    fn received(&self, label: &str, v: &Value, meta: Vec<KeyValue>) { self.emit(SessionEvent::Received(msg(label, pretty(v), None, meta))); }
    fn write(&self, v: Value) { let _ = self.link.tx.send(v); }

    fn call(&mut self, method: &str, params: Value) -> u64 {
        self.next_id += 1;
        let id = self.next_id;
        self.pending.insert(id, method.to_string());
        let mut v = json!({ "jsonrpc": "2.0", "id": id, "method": method });
        if !params.is_null() { v["params"] = params; }
        self.write(v);
        id
    }

    /// Handles one incoming item. Returns the response to our request `want`, if this was it.
    fn handle(&mut self, item: Incoming, want: Option<u64>) -> anyhow::Result<Option<Value>> {
        match item {
            Incoming::Log(l) => self.emit(SessionEvent::Info(l)),
            Incoming::Closed(reason) => bail!("{reason}"),
            Incoming::Failed { id, error } => {
                let id = id.as_ref().and_then(Value::as_u64);
                let method = id.and_then(|i| self.pending.remove(&i)).unwrap_or_else(|| "message".into());
                if want.is_some() && id == want { bail!("{method}: {error}"); }
                self.emit(SessionEvent::Error(format!("{method}: {error}")));
            }
            Incoming::Message(v) => {
                if let Some(method) = v["method"].as_str() {
                    self.server_message(method, &v);
                } else {
                    let id = v["id"].as_u64();
                    let Some(method) = id.and_then(|i| self.pending.remove(&i)) else {
                        self.received("response", &v, vec![]);
                        return Ok(None);
                    };
                    if id == want { return Ok(Some(v)); }
                    let meta = vec![KeyValue::new("id", v["id"].to_string())];
                    match v.get("error") {
                        Some(e) => self.received(&method, e, [meta, vec![KeyValue::new("error", "true")]].concat()),
                        None => self.received(&method, &v["result"], meta),
                    }
                }
            }
        }
        Ok(None)
    }

    fn server_message(&mut self, method: &str, v: &Value) {
        let Some(id) = v.get("id") else {
            self.received(method, &v["params"], vec![]);
            return;
        };
        let answer = |result: Value| json!({ "jsonrpc": "2.0", "id": id, "result": result });
        match method {
            "ping" => self.write(answer(json!({}))),
            "roots/list" => self.write(answer(json!({ "roots": [] }))),
            "sampling/createMessage" | "elicitation/create" => {
                self.received(method, &v["params"], vec![KeyValue::new("id", id.to_string())]);
                self.emit(SessionEvent::Info(format!("server waits for an answer: send 'respond:{id}' or 'reject:{id}'")));
            }
            _ => self.write(json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32601, "message": "method not found" } })),
        }
    }

    async fn request(&mut self, method: &str, params: Value) -> anyhow::Result<Value> {
        let id = self.call(method, params);
        loop {
            let item = self.link.rx.recv().await.context("transport stopped")?;
            if let Some(mut v) = self.handle(item, Some(id))? {
                return match v.get("error") {
                    Some(e) => Err(anyhow!("{method}: {e}")),
                    None => Ok(v["result"].take()),
                };
            }
        }
    }

    /// All pages of a `*/list` method.
    async fn list(&mut self, method: &str, key: &str) -> anyhow::Result<Value> {
        let mut items = vec![];
        let mut cursor = Value::Null;
        for _ in 0..100 {
            let params = if cursor.is_null() { Value::Null } else { json!({ "cursor": cursor }) };
            let mut page = self.request(method, params).await?;
            if let Some(a) = page[key].as_array_mut() { items.append(a); }
            cursor = page["nextCursor"].take();
            if cursor.is_null() { break; }
        }
        Ok(json!({ key: items }))
    }

    async fn initialize(&mut self) -> anyhow::Result<()> {
        let info = self.request("initialize", json!({
            "protocolVersion": PROTOCOL_VERSION,
            "capabilities": { "sampling": {}, "elicitation": {} },
            "clientInfo": { "name": "Packet", "version": env!("CARGO_PKG_VERSION") },
        })).await?;
        self.write(json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }));
        let server = &info["serverInfo"];
        self.emit(SessionEvent::Connected { detail: format!("{} {} (protocol {}) via {}",
            server["name"].as_str().unwrap_or("MCP server"), server["version"].as_str().unwrap_or(""),
            info["protocolVersion"].as_str().unwrap_or("?"), self.link.description) });
        self.received("initialize", &info, vec![]);
        for (capability, method, key) in [("tools", "tools/list", "tools"), ("prompts", "prompts/list", "prompts"), ("resources", "resources/list", "resources")] {
            if info["capabilities"].get(capability).is_none() { continue; }
            match self.list(method, key).await {
                Ok(v) => self.received(method, &v, vec![]),
                Err(e) => self.emit(SessionEvent::Error(format!("{e:#}"))),
            }
        }
        Ok(())
    }

    fn command(&mut self, label: &str, text: &str) -> anyhow::Result<()> {
        let label = label.trim();
        let parse = || -> anyhow::Result<Value> {
            if text.trim().is_empty() { return Ok(Value::Null); }
            serde_json::from_str(text).context("arguments are not valid JSON")
        };
        let sent = |c: &Client, label: &str, v: &Value| c.emit(SessionEvent::Sent(msg(label, if v.is_null() { String::new() } else { pretty(v) }, None, vec![])));
        if let Some((kind, id)) = label.split_once(':').filter(|(k, _)| matches!(*k, "respond" | "reject")) {
            let id: Value = serde_json::from_str(id).unwrap_or_else(|_| json!(id));
            let v = if kind == "respond" {
                json!({ "jsonrpc": "2.0", "id": id, "result": parse()? })
            } else {
                json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -1, "message": "rejected by user" } })
            };
            sent(self, label, &v);
            self.write(v);
        } else if label.is_empty() {
            let v = parse()?;
            if !v.is_object() { bail!("a raw message must be a JSON object"); }
            sent(self, "raw", &v);
            // remember the method so that the answer is labelled
            if let (Some(id), Some(m)) = (v["id"].as_u64(), v["method"].as_str()) {
                self.pending.insert(id, m.to_string());
                self.next_id = self.next_id.max(id);
            }
            self.write(v);
        } else {
            let params = parse()?;
            if !(params.is_null() || params.is_object()) { bail!("params must be a JSON object"); }
            sent(self, label, &params);
            if label.starts_with("notifications/") {
                let mut v = json!({ "jsonrpc": "2.0", "method": label });
                if !params.is_null() { v["params"] = params; }
                self.write(v);
            } else {
                self.call(label, params);
            }
        }
        Ok(())
    }
}

async fn open(ctx: &Ctx, transport: McpTransport, command: &str) -> anyhow::Result<Transport> {
    if transport == McpTransport::Stdio {
        let command = if command.trim().is_empty() { &ctx.req.url } else { command };
        return transport::stdio(command, &ctx.app.working_dir);
    }
    let mut url = common::request_url(&ctx.req, "http")?;
    common::apply_query_auth(&mut url, &ctx.req.auth);
    let headers = common::request_headers(&ctx.req)?;
    let client = http::Client::new(ctx);
    match transport {
        McpTransport::Sse => transport::sse(client, url, headers).await,
        _ => Ok(transport::http(client, url, headers)),
    }
}

pub async fn run(mut ctx: Ctx) -> anyhow::Result<()> {
    let Protocol::Mcp { transport, command, method, arguments } = ctx.req.protocol.clone() else { bail!("not an MCP request") };
    // owned separately so that `ctx` can be borrowed while commands are awaited
    let mut cmd = std::mem::replace(&mut ctx.cmd, tokio::sync::mpsc::unbounded_channel().1);
    let mut queued = VecDeque::new();
    let mut client = {
        let limit = ctx.timeout();
        let setup = async {
            let link = open(&ctx, transport, &command).await?;
            let mut client = Client { link, ev: ctx.ev.clone(), next_id: 0, pending: HashMap::new() };
            common::with_timeout(limit, client.initialize()).await??;
            anyhow::Ok(client)
        };
        tokio::pin!(setup);
        loop {
            tokio::select! {
                r = &mut setup => break r?,
                c = cmd.recv() => match c {
                    Some(SessionCmd::Close) | None => { ctx.closed("cancelled while connecting"); return Ok(()) }
                    Some(c) => queued.push_back(c),
                }
            }
        }
    };
    if !method.trim().is_empty() && let Err(e) = client.command(&method, &arguments) {
        ctx.error(format!("{e:#}"));
    }
    loop {
        tokio::select! {
            next = async { match queued.pop_front() { Some(c) => Some(c), None => cmd.recv().await } } => match next {
                Some(SessionCmd::Send { label, text, .. }) => if let Err(e) = client.command(&label, &text) { ctx.error(format!("{e:#}")) },
                Some(SessionCmd::Subscribe { topic, .. }) => { client.call("resources/subscribe", json!({ "uri": topic })); }
                Some(SessionCmd::Unsubscribe { topic }) => { client.call("resources/unsubscribe", json!({ "uri": topic })); }
                Some(SessionCmd::EndStream | SessionCmd::Close) | None => {
                    client.link.close().await;
                    ctx.closed("disconnected");
                    return Ok(());
                }
            },
            item = client.link.rx.recv() => match item {
                Some(Incoming::Closed(reason)) => { ctx.closed(reason); return Ok(()) }
                Some(item) => { client.handle(item, None)?; }
                None => { ctx.closed("transport stopped"); return Ok(()) }
            }
        }
    }
}
