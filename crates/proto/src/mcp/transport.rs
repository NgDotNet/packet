//! MCP transports. Each one consumes outgoing JSON-RPC messages and reports what arrives.
use super::http::{Client, SseStream, is_event_stream, snippet};
use anyhow::{Context, anyhow, bail};
use http::{HeaderMap, HeaderValue, Method, header};
use serde_json::Value;
use std::sync::Arc;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

pub(super) enum Incoming {
    Message(Value),
    Log(String),
    /// A POST for request `id` failed.
    Failed { id: Option<Value>, error: String },
    Closed(String),
}

/// Dropping it stops the background tasks (and kills a stdio server).
pub(super) struct Transport {
    pub tx: UnboundedSender<Value>,
    pub rx: UnboundedReceiver<Incoming>,
    pub description: String,
    tasks: Vec<tokio::task::AbortHandle>,
}

impl Transport {
    /// Lets queued messages go out and shuts the connection down politely.
    pub async fn close(mut self) {
        let (dummy, _) = unbounded_channel();
        drop(std::mem::replace(&mut self.tx, dummy));
        // The writer ends once the channel is drained; bounded so a stuck server cannot hang us.
        let drain = async { while let Some(i) = self.rx.recv().await { if matches!(i, Incoming::Closed(_)) { break; } } };
        let _ = tokio::time::timeout(std::time::Duration::from_secs(2), drain).await;
    }
}

impl Drop for Transport {
    fn drop(&mut self) { self.tasks.iter().for_each(|t| t.abort()); }
}

fn emit_payload(data: &str, out: &UnboundedSender<Incoming>) {
    match serde_json::from_str::<Value>(data) {
        // 2025-03-26 servers may batch
        Ok(Value::Array(items)) => items.into_iter().for_each(|v| { let _ = out.send(Incoming::Message(v)); }),
        Ok(v) => { let _ = out.send(Incoming::Message(v)); }
        Err(_) => { let _ = out.send(Incoming::Log(format!("non-JSON message from server: {}", snippet(data)))); }
    }
}

/// Splits a command line with shell-like quoting. No expansion of any kind.
pub(super) fn split_command(line: &str) -> anyhow::Result<Vec<String>> {
    let (mut words, mut word, mut quote, mut started) = (vec![], String::new(), None, false);
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        match (quote, c) {
            (Some(q), c) if c == q => quote = None,
            (Some('"'), '\\') if matches!(chars.peek(), Some('"' | '\\')) => word.extend(chars.next()),
            (Some(_), c) => word.push(c),
            (None, '"' | '\'') => { quote = Some(c); started = true; }
            (None, '\\') if !cfg!(windows) => { word.extend(chars.next()); started = true; }
            (None, c) if c.is_whitespace() => {
                if started { words.push(std::mem::take(&mut word)); started = false; }
            }
            (None, c) => { word.push(c); started = true; }
        }
    }
    if quote.is_some() { bail!("unterminated quote in command"); }
    if started { words.push(word); }
    Ok(words)
}

fn env_assignment(word: &str) -> Option<(&str, &str)> {
    let (k, v) = word.split_once('=')?;
    let ok = !k.is_empty() && k.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') && !k.starts_with(|c: char| c.is_ascii_digit());
    ok.then_some((k, v))
}

/// `command` may start with `KEY=value` words that become environment variables.
pub(super) fn stdio(command: &str, cwd: &str) -> anyhow::Result<Transport> {
    let words = split_command(command)?;
    let split = words.iter().position(|w| env_assignment(w).is_none()).unwrap_or(words.len());
    let program = words.get(split).context("command is empty")?;
    let mut cmd = tokio::process::Command::new(program);
    cmd.args(&words[split + 1..])
        .envs(words[..split].iter().filter_map(|w| env_assignment(w)))
        .stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped())
        .kill_on_drop(true);
    if !cwd.is_empty() { cmd.current_dir(cwd); }
    let mut child = cmd.spawn().with_context(|| format!("cannot start {program}"))?;
    let mut stdin = child.stdin.take().context("no stdin")?;
    let stdout = child.stdout.take().context("no stdout")?;
    let stderr = child.stderr.take().context("no stderr")?;
    let (tx, mut outgoing) = unbounded_channel::<Value>();
    let (inc, rx) = unbounded_channel();

    let writer = tokio::spawn(async move {
        while let Some(v) = outgoing.recv().await {
            let mut line = v.to_string();
            line.push('\n');
            if stdin.write_all(line.as_bytes()).await.is_err() { break; }
        }
        // stdin closes here, which asks the server to exit
    });
    let errors = inc.clone();
    tokio::spawn(async move {
        let mut lines = BufReader::new(stderr).lines();
        while let Ok(Some(l)) = lines.next_line().await { let _ = errors.send(Incoming::Log(format!("stderr: {l}"))); }
    });
    let reader = tokio::spawn(async move {
        let mut lines = BufReader::new(stdout).lines();
        while let Ok(Some(l)) = lines.next_line().await {
            if !l.trim().is_empty() { emit_payload(&l, &inc); }
        }
        let status = match tokio::time::timeout(std::time::Duration::from_secs(2), child.wait()).await {
            Ok(Ok(s)) => s.to_string(),
            _ => "output closed".into(),
        };
        let _ = inc.send(Incoming::Closed(format!("server process ended ({status})")));
    });
    Ok(Transport { tx, rx, description: format!("stdio: {program}"), tasks: vec![writer.abort_handle(), reader.abort_handle()] })
}

#[derive(Default)]
struct Session { id: Option<HeaderValue>, version: Option<HeaderValue> }

struct Streamable { client: Client, url: url::Url, headers: HeaderMap, session: parking_lot::Mutex<Session>, inc: UnboundedSender<Incoming> }

impl Streamable {
    fn headers(&self) -> HeaderMap {
        let mut h = self.headers.clone();
        h.insert(header::ACCEPT, HeaderValue::from_static("application/json, text/event-stream"));
        let s = self.session.lock();
        if let Some(id) = &s.id { h.insert("mcp-session-id", id.clone()); }
        if let Some(v) = &s.version { h.insert("mcp-protocol-version", v.clone()); }
        h
    }

    async fn post(&self, message: &Value) -> anyhow::Result<()> {
        let mut headers = self.headers();
        headers.insert(header::CONTENT_TYPE, HeaderValue::from_static("application/json"));
        let response = self.client.send(Method::POST, &self.url, headers, message.to_string().into_bytes()).await?;
        if let Some(id) = response.headers().get("mcp-session-id") { self.session.lock().id = Some(id.clone()); }
        let status = response.status();
        if !status.is_success() {
            let body = self.client.text(response).await.unwrap_or_default();
            bail!("HTTP {status} {}", snippet(&body));
        }
        let initialize = message["method"] == "initialize";
        let note_version = |data: &str| {
            if initialize && let Ok(v) = serde_json::from_str::<Value>(data)
                && let Some(p) = v["result"]["protocolVersion"].as_str() && let Ok(p) = HeaderValue::from_str(p) {
                self.session.lock().version = Some(p);
            }
        };
        if is_event_stream(&response) {
            let mut events = SseStream::new(response, self.client.max_bytes);
            while let Some((_, data)) = events.next().await? {
                note_version(&data);
                emit_payload(&data, &self.inc);
                // the stream may stay open after the answer; nothing more is owed to us
                let answered = message.get("id").is_some() && serde_json::from_str::<Value>(&data).is_ok_and(|v| v.get("method").is_none() && v["id"] == message["id"]);
                if answered { break; }
            }
        } else {
            let body = self.client.text(response).await?;
            if !body.trim().is_empty() {
                note_version(&body);
                emit_payload(&body, &self.inc);
            } else if message.get("method").is_some() && message.get("id").is_some() {
                bail!("HTTP {status} with an empty body for a request");
            }
        }
        Ok(())
    }
}

pub(super) fn http(client: Client, url: url::Url, headers: HeaderMap) -> Transport {
    let (tx, mut outgoing) = unbounded_channel::<Value>();
    let (inc, rx) = unbounded_channel();
    let description = format!("streamable HTTP: {}{}", url.origin().ascii_serialization(), url.path());
    let shared = Arc::new(Streamable { client, url, headers, session: Default::default(), inc: inc.clone() });
    let writer = tokio::spawn(async move {
        let mut posts = tokio::task::JoinSet::new();
        while let Some(v) = outgoing.recv().await {
            let s = shared.clone();
            let notification = v.get("id").is_none();
            let listen = v["method"] == "notifications/initialized";
            let post = async move {
                if let Err(e) = s.post(&v).await {
                    let id = v.get("method").and(v.get("id")).cloned();
                    let _ = s.inc.send(Incoming::Failed { id, error: format!("{e:#}") });
                }
            };
            // notifications keep their order; requests run concurrently
            if notification { post.await; } else { posts.spawn(post); }
            if listen { posts.spawn(listen_stream(shared.clone())); }
        }
        let end = async {
            // the listening stream never finishes on its own
            let _ = tokio::time::timeout(std::time::Duration::from_millis(300), async { while posts.join_next().await.is_some() {} }).await;
            if shared.session.lock().id.is_some() {
                let _ = shared.client.send(Method::DELETE, &shared.url, shared.headers(), vec![]).await;
            }
        };
        end.await;
        let _ = shared.inc.send(Incoming::Closed("session ended".into()));
    });
    Transport { tx, rx, description, tasks: vec![writer.abort_handle()] }
}

/// Optional server-to-client stream; servers without one answer 405.
async fn listen_stream(s: Arc<Streamable>) {
    let mut headers = s.headers();
    headers.insert(header::ACCEPT, HeaderValue::from_static("text/event-stream"));
    let Ok(response) = s.client.send(Method::GET, &s.url, headers, vec![]).await else { return };
    if !response.status().is_success() || !is_event_stream(&response) { return; }
    let mut events = SseStream::new(response, s.client.max_bytes);
    while let Ok(Some((_, data))) = events.next().await { emit_payload(&data, &s.inc); }
}

/// The 2024-11-05 HTTP+SSE transport.
pub(super) async fn sse(client: Client, url: url::Url, headers: HeaderMap) -> anyhow::Result<Transport> {
    let mut get = headers.clone();
    get.insert(header::ACCEPT, HeaderValue::from_static("text/event-stream"));
    let response = client.send(Method::GET, &url, get, vec![]).await?;
    let status = response.status();
    if !status.is_success() || !is_event_stream(&response) { bail!("not an SSE endpoint: HTTP {status}"); }
    let mut events = SseStream::new(response, client.max_bytes);
    let endpoint = crate::common::with_timeout(client.timeout, async {
        while let Some((event, data)) = events.next().await? {
            if event == "endpoint" { return url.join(data.trim()).context("invalid endpoint URL"); }
        }
        Err(anyhow!("stream ended before the endpoint event"))
    }).await??;
    // headers carry credentials: never post them to another origin
    if endpoint.origin() != url.origin() { bail!("server announced an endpoint on a different origin"); }
    let description = format!("SSE: {}{}", url.origin().ascii_serialization(), url.path());
    let (tx, mut outgoing) = unbounded_channel::<Value>();
    let (inc, rx) = unbounded_channel();
    let reader_inc = inc.clone();
    let reader = tokio::spawn(async move {
        let reason = loop {
            match events.next().await {
                Ok(Some((event, data))) => if event == "message" { emit_payload(&data, &reader_inc) },
                Ok(None) => break "SSE stream closed".to_string(),
                Err(e) => break format!("{e:#}"),
            }
        };
        let _ = reader_inc.send(Incoming::Closed(reason));
    });
    let stop_reader = reader.abort_handle();
    let writer = tokio::spawn(async move {
        while let Some(v) = outgoing.recv().await {
            let mut h = headers.clone();
            h.insert(header::CONTENT_TYPE, HeaderValue::from_static("application/json"));
            let error = match client.send(Method::POST, &endpoint, h, v.to_string().into_bytes()).await {
                Ok(r) if r.status().is_success() => continue,
                Ok(r) => format!("HTTP {}", r.status()),
                Err(e) => format!("{e:#}"),
            };
            let _ = inc.send(Incoming::Failed { id: v.get("method").and(v.get("id")).cloned(), error });
        }
        stop_reader.abort();
        let _ = inc.send(Incoming::Closed("session ended".into()));
    });
    Ok(Transport { tx, rx, description, tasks: vec![writer.abort_handle(), reader.abort_handle()] })
}
