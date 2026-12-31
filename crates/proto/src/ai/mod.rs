//! Streaming chat with Anthropic, Google and OpenAI-compatible providers.
//!
//! Events: `Received` labelled "delta" (and "thinking") per chunk, then one "message" with the full
//! reply and `input_tokens` / `output_tokens` / `stop_reason` in `meta`. `SessionCmd::Send` adds a
//! user turn; `EndStream` closes after the current reply, `Close` aborts.
use crate::common::{self, Ctx, msg};
use crate::mcp::http::{Client, SseStream, is_event_stream, snippet};
use anyhow::{Context, bail};
use packet_core::*;
use serde_json::Value;
use std::collections::VecDeque;

mod provider;
#[cfg(test)]
mod tests;

pub use provider::{PROVIDERS, default_base_url};
use provider::{Api, Reply, Tuning, Turn};

struct Chat {
    client: Client,
    api: Api,
    url: url::Url,
    headers: http::HeaderMap,
    provider: String,
    model: String,
    system: String,
    temperature: Option<f32>,
    max_tokens: Option<u32>,
    tuning: Tuning,
    history: Vec<Turn>,
    ev: tokio::sync::mpsc::UnboundedSender<SessionEvent>,
}

impl Chat {
    fn delta(&self, reply: &mut Reply, text: &str, thinking: &str) {
        for (label, chunk) in [("thinking", thinking), ("delta", text)] {
            if !chunk.is_empty() { let _ = self.ev.send(SessionEvent::Received(msg(label, chunk, None, vec![]))); }
        }
        reply.text.push_str(text);
        if reply.text.len() > self.client.max_bytes { reply.error = Some("reply exceeds the response size limit".into()); }
    }

    async fn turn(&self) -> anyhow::Result<Reply> {
        let body = provider::body(self.api, &self.provider, &self.model, &self.system, &self.history, self.temperature, self.max_tokens, &self.tuning);
        let response = self.client.send(http::Method::POST, &self.url, self.headers.clone(), body.to_string().into_bytes()).await?;
        let status = response.status();
        if !status.is_success() {
            let text = self.client.text(response).await.unwrap_or_default();
            let message = serde_json::from_str::<Value>(&text).ok()
                .and_then(|v| v.pointer("/error/message").or_else(|| v.get("message")).and_then(Value::as_str).map(str::to_string));
            bail!("{} returned HTTP {status}: {}", self.provider, message.unwrap_or_else(|| snippet(&text)));
        }
        let mut reply = Reply::default();
        if is_event_stream(&response) {
            let mut events = SseStream::new(response, self.client.max_bytes);
            while let Some((_, data)) = events.next().await? {
                if data.trim() == "[DONE]" { reply.complete = true; break; }
                let v: Value = serde_json::from_str(&data).context("invalid JSON in stream")?;
                let (text, thinking) = provider::chunk(self.api, &v, &mut reply);
                self.delta(&mut reply, &text, &thinking);
                if let Some(e) = &reply.error { bail!("{}: {e}", self.provider); }
                if reply.complete { break; }
            }
            if !reply.complete && reply.stop_reason.is_empty() { bail!("stream ended before the reply was complete"); }
        } else {
            let v: Value = serde_json::from_str(&self.client.text(response).await?).context("response is neither an event stream nor JSON")?;
            let (text, thinking) = provider::whole(self.api, &v, &mut reply);
            self.delta(&mut reply, &text, &thinking);
            if let Some(e) = &reply.error { bail!("{}: {e}", self.provider); }
        }
        Ok(reply)
    }

    async fn exchange(&mut self, prompt: String) -> anyhow::Result<()> {
        let _ = self.ev.send(SessionEvent::Sent(msg("prompt", prompt.clone(), None, vec![])));
        self.history.push(Turn { assistant: false, text: prompt });
        let reply = match self.turn().await {
            Ok(r) => r,
            Err(e) => { self.history.pop(); return Err(e); }
        };
        let mut meta = vec![KeyValue::new("model", self.model.clone())];
        if let Some(n) = reply.input_tokens { meta.push(KeyValue::new("input_tokens", n.to_string())); }
        if let Some(n) = reply.output_tokens { meta.push(KeyValue::new("output_tokens", n.to_string())); }
        if !reply.stop_reason.is_empty() { meta.push(KeyValue::new("stop_reason", reply.stop_reason.clone())); }
        let _ = self.ev.send(SessionEvent::Received(msg("message", reply.text.clone(), None, meta)));
        // providers reject empty assistant turns
        if reply.text.is_empty() { self.history.pop(); } else { self.history.push(Turn { assistant: true, text: reply.text }); }
        Ok(())
    }
}

fn chat(ctx: &Ctx) -> anyhow::Result<(Chat, String)> {
    let Protocol::Ai { provider, model, system, prompt, temperature, max_tokens } = ctx.req.protocol.clone() else { bail!("not an AI request") };
    let provider = if provider.is_empty() { ctx.app.ai_provider.clone() } else { provider }.to_ascii_lowercase();
    let model = if model.trim().is_empty() { ctx.app.ai_model.clone() } else { model.trim().to_string() };
    if model.is_empty() { bail!("choose a model"); }
    let api = provider::api(&provider)?;
    let base = [Some(ctx.req.url.as_str()), ctx.app.ai_endpoints.get(&provider).map(String::as_str), default_base_url(&provider)]
        .into_iter().flatten().map(str::trim).find(|s| !s.is_empty())
        .with_context(|| format!("{provider} has no default endpoint: set a base URL"))?.to_string();
    let mut req = ctx.req.clone();
    let tuning = Tuning {
        top_p: ctx.option_num("ai.top_p")?,
        top_k: ctx.option_num("ai.top_k")?,
        seed: ctx.option_num("ai.seed")?,
        json: common::option_bool(&ctx.req, "ai.json")?.unwrap_or(false),
        stream: common::option_bool(&ctx.req, "ai.stream")?.unwrap_or(true),
    };
    req.url = provider::endpoint(api, &provider, &base, &model, tuning.stream)?;
    let mut url = common::request_url(&req, "https")?;
    common::apply_query_auth(&mut url, &req.auth);
    let mut headers = common::request_headers(&req)?;
    provider::authorize(api, &provider, ctx.api_key.as_deref(), &mut headers)?;
    let chat = Chat { client: Client::new(ctx), api, url, headers, provider, model, system, temperature, max_tokens, tuning, history: vec![], ev: ctx.ev.clone() };
    Ok((chat, prompt))
}

pub async fn run(mut ctx: Ctx) -> anyhow::Result<()> {
    let (mut chat, prompt) = chat(&ctx)?;
    // never include the query string: it can carry a key
    ctx.connected(format!("{} {} at {}{}", chat.provider, chat.model, chat.url.origin().ascii_serialization(), chat.url.path()));
    for name in provider::unsupported(chat.api, &chat.provider, &chat.tuning) {
        ctx.info(format!("{} does not accept {name}; it was not sent", chat.provider));
    }
    if ctx.option("ai.tools").is_some() { ctx.info("ai.tools is not supported; no tools were offered to the model"); }
    let mut queue: VecDeque<String> = VecDeque::new();
    if !prompt.trim().is_empty() { queue.push_back(prompt); }
    let mut ending = false;
    loop {
        if let Some(prompt) = queue.pop_front() {
            let turn = chat.exchange(prompt);
            tokio::pin!(turn);
            loop {
                tokio::select! {
                    r = &mut turn => {
                        if let Err(e) = r { ctx.error(format!("{e:#}")); }
                        break;
                    }
                    c = ctx.cmd.recv(), if !ending => match c {
                        Some(SessionCmd::Send { text, .. }) => queue.push_back(text),
                        Some(SessionCmd::Close) => { ctx.closed("cancelled"); return Ok(()) }
                        Some(SessionCmd::EndStream) | None => ending = true,
                        Some(_) => ctx.info("not supported for AI requests"),
                    }
                }
            }
        } else if ending {
            break;
        } else {
            match ctx.cmd.recv().await {
                Some(SessionCmd::Send { text, .. }) => queue.push_back(text),
                Some(SessionCmd::Close | SessionCmd::EndStream) | None => break,
                Some(_) => ctx.info("not supported for AI requests"),
            }
        }
    }
    ctx.closed("done");
    Ok(())
}
