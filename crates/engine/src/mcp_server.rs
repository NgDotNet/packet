//! MCP server over stdio exposing the workspace (newline-delimited JSON-RPC 2.0).
use super::*;
use crate::agent::Edit;
use serde_json::{Value, json};
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncWrite, AsyncWriteExt};

pub(crate) const PROTOCOL: &str = "2025-06-18";

pub(crate) fn result(id: &Value, result: Value) -> Value { json!({"jsonrpc": "2.0", "id": id, "result": result}) }
pub(crate) fn failure(id: &Value, code: i64, message: &str) -> Value { json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}}) }
pub(crate) fn tool_result(text: String, is_error: bool) -> Value { json!({"content": [{"type": "text", "text": text}], "isError": is_error}) }
pub(crate) fn initialize(params: &Value) -> Value {
    let version = params["protocolVersion"].as_str().filter(|v| ["2024-11-05", "2025-03-26", PROTOCOL].contains(v)).unwrap_or(PROTOCOL);
    json!({"protocolVersion": version, "capabilities": {"tools": {}}, "serverInfo": {"name": "packet", "version": env!("CARGO_PKG_VERSION")}})
}

fn persist(store: &store::Store, ws: &Workspace, edit: &Edit) -> anyhow::Result<()> {
    match edit {
        Edit::UpsertCollection(c) => store.save_collection(c),
        Edit::UpsertRequest { collection, .. } => store.save_collection(ws.collections.iter().find(|c| &c.id == collection).ok_or_else(|| anyhow::anyhow!("collection disappeared"))?),
        Edit::SetVariable { env: Some(id), .. } => store.save_environment(ws.environments.iter().find(|e| &e.id == id).ok_or_else(|| anyhow::anyhow!("environment disappeared"))?),
        Edit::SetVariable { env: None, .. } => store.save_misc(ws),
    }
}

/// One JSON-RPC message; `None` for notifications.
async fn handle(e: &Engine, store: &store::Store, ws: &mut Workspace, msg: Value) -> Option<Value> {
    let id = msg.get("id")?.clone();
    let method = msg["method"].as_str()?;
    let params = &msg["params"];
    Some(match method {
        "initialize" => result(&id, initialize(params)),
        "ping" => result(&id, json!({})),
        "tools/list" => result(&id, json!({"tools": tools::catalog().into_iter().map(|t| json!({"name": t.name, "description": t.description, "inputSchema": t.schema,
            "annotations": {"readOnlyHint": !t.needs_approval}})).collect::<Vec<_>>()})),
        "tools/call" => {
            let name = params["name"].as_str().unwrap_or_default();
            // The MCP client asks its user before calling; the annotations above tell it which tools mutate.
            let outcome = match tools::call(e, ws, name, &params["arguments"], CancellationToken::new()).await {
                Ok((out, edit)) => edit.as_ref().map_or(Ok(()), |edit| persist(store, ws, edit)).map(|()| out),
                Err(e) => Err(e),
            };
            match outcome {
                Ok(out) => result(&id, tool_result(serde_json::to_string_pretty(&out).unwrap_or_default(), false)),
                Err(e) => result(&id, tool_result(format!("{e:#}"), true)),
            }
        }
        _ => failure(&id, -32601, "method not found"),
    })
}

/// Same server on any byte stream.
pub async fn serve<R: AsyncBufRead + Unpin, W: AsyncWrite + Unpin>(e: Engine, store: store::Store, mut ws: Workspace, input: R, mut output: W) -> anyhow::Result<()> {
    let mut lines = input.lines();
    while let Some(line) = lines.next_line().await? {
        if line.trim().is_empty() { continue; }
        let reply = match serde_json::from_str::<Value>(&line) {
            Ok(msg) => handle(&e, &store, &mut ws, msg).await,
            Err(_) => Some(failure(&Value::Null, -32700, "parse error")),
        };
        if let Some(reply) = reply {
            output.write_all(format!("{reply}\n").as_bytes()).await?;
            output.flush().await?;
        }
    }
    Ok(())
}

/// Exposes the workspace as MCP tools over stdio (JSON-RPC): list/get/create/update/send/run collections, environments.
pub async fn serve_stdio(e: Engine, store: store::Store, ws: Workspace) -> anyhow::Result<()> {
    serve(e, store, ws, tokio::io::BufReader::new(tokio::io::stdin()), tokio::io::stdout()).await
}
