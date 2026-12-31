//! gRPC client with dynamic messages: schema from .proto files or server reflection.
use crate::common::{self, Ctx};
use anyhow::{Context, anyhow, bail};
use packet_core::*;
use prost_reflect::{DescriptorPool, DynamicMessage, MethodDescriptor, SerializeOptions};
use tonic::metadata::{KeyAndValueRef, MetadataMap};

mod channel;
mod codec;
mod reflection;
mod schema;
#[cfg(test)]
mod tests;

use channel::Channel;
pub use schema::sample_json;

#[derive(Clone, Debug)]
pub struct Method { /** package.Service/Method */ pub full: String, pub client_streaming: bool, pub server_streaming: bool, /** example JSON for the input message */ pub sample: String }

struct Target<'a> { proto_files: &'a [String], import_paths: &'a [String], use_reflection: bool, tls: bool, metadata: &'a [KeyValue] }

fn target(req: &Request) -> anyhow::Result<Target<'_>> {
    match &req.protocol {
        Protocol::Grpc { proto_files, import_paths, use_reflection, metadata, tls, .. } =>
            Ok(Target { proto_files, import_paths, use_reflection: *use_reflection, tls: *tls, metadata }),
        _ => bail!("not a gRPC request"),
    }
}

/// Request headers, auth and the metadata table. `-bin` keys expect base64 values.
fn metadata(req: &Request, extra: &[KeyValue]) -> anyhow::Result<MetadataMap> {
    let mut h = common::request_headers(req)?;
    for kv in extra.iter().filter(|k| k.enabled && !k.key.trim().is_empty()) {
        let name = http::HeaderName::from_bytes(kv.key.trim().to_ascii_lowercase().as_bytes())
            .map_err(|_| anyhow!("invalid metadata key {:?}", kv.key))?;
        h.append(name, http::HeaderValue::from_str(&kv.value).map_err(|_| anyhow!("invalid metadata value for {}", kv.key))?);
    }
    // these are owned by the transport
    for name in ["content-type", "te", "host", "content-length", "connection"] { h.remove(name); }
    Ok(MetadataMap::from_headers(h))
}

fn pairs(m: &MetadataMap) -> Vec<KeyValue> {
    m.iter().map(|kv| match kv {
        KeyAndValueRef::Ascii(k, v) => KeyValue::new(k.as_str(), v.to_str().unwrap_or("<non-ASCII>")),
        KeyAndValueRef::Binary(k, v) => KeyValue::new(k.as_str(), String::from_utf8_lossy(v.as_encoded_bytes())),
    }).collect()
}

/// Canonical status name, e.g. `NOT_FOUND`.
pub fn status_name(code: tonic::Code) -> &'static str {
    use tonic::Code::*;
    match code {
        Ok => "OK", Cancelled => "CANCELLED", Unknown => "UNKNOWN", InvalidArgument => "INVALID_ARGUMENT", DeadlineExceeded => "DEADLINE_EXCEEDED",
        NotFound => "NOT_FOUND", AlreadyExists => "ALREADY_EXISTS", PermissionDenied => "PERMISSION_DENIED", ResourceExhausted => "RESOURCE_EXHAUSTED",
        FailedPrecondition => "FAILED_PRECONDITION", Aborted => "ABORTED", OutOfRange => "OUT_OF_RANGE", Unimplemented => "UNIMPLEMENTED",
        Internal => "INTERNAL", Unavailable => "UNAVAILABLE", DataLoss => "DATA_LOSS", Unauthenticated => "UNAUTHENTICATED",
    }
}

async fn load_pool(channel: &Channel, t: &Target<'_>, meta: &MetadataMap) -> anyhow::Result<DescriptorPool> {
    // explicit .proto files win over reflection unless reflection is switched on
    if t.use_reflection || t.proto_files.is_empty() { reflection::load(channel, meta).await } else { schema::compile(t.proto_files, t.import_paths) }
}

/// Methods from .proto files or server reflection (v1, falling back to v1alpha).
pub async fn list_methods(req: &Request, rs: &RequestSettings, app: &AppSettings) -> anyhow::Result<Vec<Method>> {
    let t = target(req)?;
    let pool = if t.use_reflection || t.proto_files.is_empty() {
        let channel = Channel::connect(req, t.tls, rs, app).await?;
        reflection::load(&channel, &metadata(req, t.metadata)?).await?
    } else {
        schema::compile(t.proto_files, t.import_paths)?
    };
    Ok(pool.services().filter(|s| !s.full_name().starts_with("grpc.reflection.")).flat_map(|s| {
        s.methods().map(|m| Method {
            full: format!("{}/{}", m.parent_service().full_name(), m.name()),
            client_streaming: m.is_client_streaming(), server_streaming: m.is_server_streaming(),
            sample: sample_json(&m.input()),
        }).collect::<Vec<_>>()
    }).collect())
}

fn find_method(pool: &DescriptorPool, full: &str) -> anyhow::Result<MethodDescriptor> {
    let full = full.trim().trim_start_matches('/');
    let (service, method) = full.rsplit_once('/').or_else(|| full.rsplit_once('.')).with_context(|| format!("method must be package.Service/Method, got {full:?}"))?;
    let service = pool.get_service_by_name(service).with_context(|| format!("unknown service {service}"))?;
    service.methods().find(|m| m.name() == method).with_context(|| format!("unknown method {method} in {}", service.full_name()))
}

fn parse_message(method: &MethodDescriptor, text: &str) -> anyhow::Result<DynamicMessage> {
    let text = if text.trim().is_empty() { "{}" } else { text };
    let mut de = serde_json::Deserializer::from_str(text);
    let msg = DynamicMessage::deserialize(method.input(), &mut de).map_err(|e| anyhow!("message does not match {}: {e}", method.input().full_name()))?;
    de.end().map_err(|e| anyhow!("invalid JSON message: {e}"))?;
    Ok(msg)
}

fn to_json(msg: &DynamicMessage, defaults: bool) -> String {
    let options = SerializeOptions::new().skip_default_fields(!defaults);
    msg.serialize_with_options(serde_json::value::Serializer, &options)
        .and_then(|v| serde_json::to_string_pretty(&v))
        .unwrap_or_else(|e| format!("cannot render message: {e}"))
}

/// Events: `Received` labelled "metadata" / "trailers" carry the key/values in `meta`; messages are
/// labelled with the method. `Closed.reason` is "<STATUS_NAME> (<code>)[: message]".
pub async fn run(mut ctx: Ctx) -> anyhow::Result<()> {
    let t = target(&ctx.req)?;
    let Protocol::Grpc { method: method_name, message, .. } = &ctx.req.protocol else { bail!("not a gRPC request") };
    let settings = ctx.settings();
    let meta = metadata(&ctx.req, t.metadata)?;
    // commands sent while connecting are kept and replayed
    let mut queued = std::collections::VecDeque::new();
    let limit = ctx.handshake_timeout()?;
    let defaults = common::option_bool(&ctx.req, "grpc.include_defaults")?.unwrap_or(true);
    let max_bytes = match ctx.option_num::<u64>("grpc.max_message_mb")? {
        Some(mb) => Some(mb.saturating_mul(1 << 20)),
        None => settings.max_response_bytes,
    };
    let (channel, pool) = {
    let setup = async {
        let channel = Channel::connect(&ctx.req, t.tls, &settings, &ctx.app).await?;
        let pool = common::with_timeout(limit, load_pool(&channel, &t, &meta)).await??;
        anyhow::Ok((channel, pool))
    };
    tokio::pin!(setup);
    loop {
        tokio::select! {
            r = &mut setup => break r?,
            c = ctx.cmd.recv() => match c {
                Some(SessionCmd::Close) | None => { ctx.closed("CANCELLED (1): cancelled while connecting"); return Ok(()); }
                Some(c) => queued.push_back(c),
            }
        }
    }
    };
    let method = find_method(&pool, method_name)?;
    let label = format!("{}/{}", method.parent_service().full_name(), method.name());

    let (tx, rx) = tokio::sync::mpsc::unbounded_channel::<DynamicMessage>();
    let mut tx = Some(tx);
    let ev = ctx.ev.clone();
    ctx.connected(format!("{} {label}", channel.origin));
    // Without client streaming there is exactly one request message: send it now.
    if !method.is_client_streaming() {
        let first = parse_message(&method, message)?;
        ctx.sent(common::msg(label.clone(), to_json(&first, defaults), None, vec![]));
        if let Some(t) = tx.take() { let _ = t.send(first); }
    }

    let mut request = tonic::Request::new(futures_util::stream::unfold(rx, |mut rx| async move { rx.recv().await.map(|m| (m, rx)) }));
    *request.metadata_mut() = meta;
    let path: http::uri::PathAndQuery = format!("{}/{label}", channel.prefix).parse()?;
    let mut grpc = channel.client(max_bytes);
    let codec = codec::DynamicCodec::new(method.output());

    let call = {
        let label = label.clone();
        async move {
            let emit = |name: &str, text: String, meta: Vec<KeyValue>| {
                let _ = ev.send(SessionEvent::Received(common::msg(name, text, None, meta)));
            };
            grpc.ready().await.map_err(|e| tonic::Status::unavailable(format!("{e}")))?;
            let response = grpc.streaming(request, path, codec).await?;
            emit("metadata", String::new(), pairs(response.metadata()));
            let mut stream = response.into_inner();
            while let Some(m) = stream.message().await? { emit(&label, to_json(&m, defaults), vec![]); }
            let trailers = stream.trailers().await?.unwrap_or_default();
            emit("trailers", "OK (0)".into(), pairs(&trailers));
            Ok::<_, tonic::Status>(())
        }
    };
    tokio::pin!(call);

    let mut commands = true;
    loop {
        tokio::select! {
            result = &mut call => {
                match result {
                    Ok(()) => ctx.closed("OK (0)"),
                    Err(s) => {
                        let text = format!("{} ({}){}{}", status_name(s.code()), s.code() as i32, if s.message().is_empty() { "" } else { ": " }, s.message());
                        ctx.received(common::msg("trailers", text.clone(), None, pairs(s.metadata())));
                        ctx.error(text.clone());
                        ctx.closed(text);
                    }
                }
                return Ok(());
            }
            cmd = async { match queued.pop_front() { Some(c) => Some(c), None => ctx.cmd.recv().await } }, if commands => match cmd {
                Some(SessionCmd::Send { text, .. }) => match (&tx, parse_message(&method, &text)) {
                    (None, _) => ctx.error("the request stream is already closed"),
                    (Some(_), Err(e)) => ctx.error(format!("{e:#}")),
                    (Some(t), Ok(m)) => {
                        ctx.sent(common::msg(label.clone(), to_json(&m, defaults), None, vec![]));
                        let _ = t.send(m);
                    }
                },
                Some(SessionCmd::EndStream) => { if tx.take().is_some() { ctx.info("request stream ended"); } }
                Some(SessionCmd::Close) => { ctx.closed("CANCELLED (1): cancelled by user"); return Ok(()); }
                Some(_) => ctx.info("not supported for gRPC"),
                // nobody can send any more: finish the stream but still collect the answer
                None => { commands = false; tx = None; }
            }
        }
    }
}
