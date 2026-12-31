//! Wire formats of the three API families.
use anyhow::{Context, bail};
use http::{HeaderMap, HeaderName, HeaderValue, header};
use serde_json::{Value, json};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Api { Anthropic, Google, OpenAi }

/// Provider names with their default base URL (empty: the user must supply one).
pub const PROVIDERS: [(&str, &str); 17] = [
    ("anthropic", "https://api.anthropic.com/v1"),
    ("openai", "https://api.openai.com/v1"),
    ("google", "https://generativelanguage.googleapis.com/v1beta"),
    ("azure", ""),
    ("bedrock", "https://bedrock-runtime.us-east-1.amazonaws.com/openai/v1"),
    ("cerebras", "https://api.cerebras.ai/v1"),
    ("cohere", "https://api.cohere.ai/compatibility/v1"),
    ("deepinfra", "https://api.deepinfra.com/v1/openai"),
    ("deepseek", "https://api.deepseek.com/v1"),
    ("fireworks", "https://api.fireworks.ai/inference/v1"),
    ("huggingface", "https://router.huggingface.co/v1"),
    ("mistral", "https://api.mistral.ai/v1"),
    ("openai-compatible", ""),
    ("perplexity", "https://api.perplexity.ai"),
    ("togetherai", "https://api.together.xyz/v1"),
    ("vercel", "https://ai-gateway.vercel.sh/v1"),
    ("xai", "https://api.x.ai/v1"),
];

pub fn default_base_url(provider: &str) -> Option<&'static str> {
    PROVIDERS.iter().find(|p| p.0 == provider).map(|p| p.1).filter(|u| !u.is_empty())
}

pub(super) fn api(provider: &str) -> anyhow::Result<Api> {
    Ok(match provider {
        "anthropic" => Api::Anthropic,
        "google" => Api::Google,
        p if PROVIDERS.iter().any(|x| x.0 == p) => Api::OpenAi,
        other => bail!("unknown AI provider {other:?}"),
    })
}

/// `base` may already be the full endpoint.
pub(super) fn endpoint(api: Api, provider: &str, base: &str, model: &str, stream: bool) -> anyhow::Result<String> {
    let (path, query) = base.split_once('?').map_or((base, None), |(p, q)| (p, Some(q)));
    let path = path.trim_end_matches('/');
    let mut query = query.map(str::to_string);
    let full = match api {
        Api::Anthropic if path.ends_with("/messages") => path.to_string(),
        Api::Anthropic if path.ends_with("/v1") => format!("{path}/messages"),
        Api::Anthropic => format!("{path}/v1/messages"),
        Api::Google => {
            let model = model.strip_prefix("models/").unwrap_or(model);
            if model.contains(['/', '?', '#']) { bail!("invalid model name {model:?}"); }
            if !stream { format!("{path}/models/{model}:generateContent") } else {
                query = Some(query.map_or_else(|| "alt=sse".into(), |q| format!("{q}&alt=sse")));
                format!("{path}/models/{model}:streamGenerateContent")
            }
        }
        Api::OpenAi if path.ends_with("/chat/completions") => path.to_string(),
        Api::OpenAi if provider == "azure" && !path.ends_with("/v1") => {
            if model.contains(['/', '?', '#']) { bail!("invalid deployment name {model:?}"); }
            query.get_or_insert_with(|| "api-version=2024-10-21".into());
            format!("{path}/openai/deployments/{model}/chat/completions")
        }
        Api::OpenAi => format!("{path}/chat/completions"),
    };
    Ok(match query { Some(q) => format!("{full}?{q}"), None => full })
}

pub(super) fn authorize(api: Api, provider: &str, key: Option<&str>, headers: &mut HeaderMap) -> anyhow::Result<()> {
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static("application/json"));
    if api == Api::Anthropic && !headers.contains_key("anthropic-version") {
        headers.insert("anthropic-version", HeaderValue::from_static("2023-06-01"));
    }
    let name: HeaderName = match (api, provider) {
        (Api::Anthropic, _) => HeaderName::from_static("x-api-key"),
        (Api::Google, _) => HeaderName::from_static("x-goog-api-key"),
        (_, "azure") => HeaderName::from_static("api-key"),
        _ => header::AUTHORIZATION,
    };
    // a credential set on the request wins
    if headers.contains_key(&name) || headers.contains_key(header::AUTHORIZATION) { return Ok(()); }
    match key.map(str::trim).filter(|k| !k.is_empty()) {
        Some(k) => {
            let value = if name == header::AUTHORIZATION { format!("Bearer {k}") } else { k.to_string() };
            let mut value = HeaderValue::from_str(&value).ok().context("the API key contains invalid characters")?;
            value.set_sensitive(true);
            headers.insert(name, value);
        }
        // local servers usually need none
        None if provider == "openai-compatible" => {}
        None => bail!("no API key for {provider}: add one in settings (vault entry ai:{provider})"),
    }
    Ok(())
}

/// The `ai.*` request options.
#[derive(Debug)]
pub(super) struct Tuning { pub top_p: Option<f64>, pub top_k: Option<u32>, pub seed: Option<i64>, pub json: bool, pub stream: bool }

impl Default for Tuning { fn default() -> Self { Self { top_p: None, top_k: None, seed: None, json: false, stream: true } } }

fn openai_strict(provider: &str) -> bool { matches!(provider, "openai" | "azure") }

/// Options that were set but that this provider has no field for.
pub(super) fn unsupported(api: Api, provider: &str, t: &Tuning) -> Vec<&'static str> {
    let mut out = vec![];
    if api == Api::Anthropic && t.seed.is_some() { out.push("ai.seed"); }
    if api == Api::Anthropic && t.json { out.push("ai.json"); }
    if api == Api::OpenAi && openai_strict(provider) && t.top_k.is_some() { out.push("ai.top_k"); }
    out
}

pub(super) struct Turn { pub assistant: bool, pub text: String }

pub(super) fn body(api: Api, provider: &str, model: &str, system: &str, history: &[Turn], temperature: Option<f32>, max_tokens: Option<u32>, tuning: &Tuning) -> Value {
    // avoid f32 noise such as 0.699999988
    let temperature = temperature.map(|t| (f64::from(t) * 1e4).round() / 1e4);
    let role = |t: &Turn, other: &'static str| if t.assistant { other } else { "user" };
    match api {
        Api::Anthropic => {
            let messages: Vec<Value> = history.iter().map(|t| json!({ "role": role(t, "assistant"), "content": t.text })).collect();
            let mut b = json!({ "model": model, "max_tokens": max_tokens.unwrap_or(8192), "stream": tuning.stream, "messages": messages });
            if let Some(p) = tuning.top_p { b["top_p"] = json!(p); }
            if let Some(k) = tuning.top_k { b["top_k"] = json!(k); }
            if !system.is_empty() { b["system"] = json!(system); }
            if let Some(t) = temperature { b["temperature"] = json!(t); }
            b
        }
        Api::Google => {
            let contents: Vec<Value> = history.iter().map(|t| json!({ "role": role(t, "model"), "parts": [{ "text": t.text }] })).collect();
            let mut b = json!({ "contents": contents });
            if !system.is_empty() { b["systemInstruction"] = json!({ "parts": [{ "text": system }] }); }
            if let Some(t) = temperature { b["generationConfig"]["temperature"] = json!(t); }
            if let Some(m) = max_tokens { b["generationConfig"]["maxOutputTokens"] = json!(m); }
            if let Some(p) = tuning.top_p { b["generationConfig"]["topP"] = json!(p); }
            if let Some(k) = tuning.top_k { b["generationConfig"]["topK"] = json!(k); }
            if let Some(s) = tuning.seed { b["generationConfig"]["seed"] = json!(s); }
            if tuning.json { b["generationConfig"]["responseMimeType"] = json!("application/json"); }
            b
        }
        Api::OpenAi => {
            let mut messages = vec![];
            if !system.is_empty() { messages.push(json!({ "role": "system", "content": system })); }
            messages.extend(history.iter().map(|t| json!({ "role": role(t, "assistant"), "content": t.text })));
            let mut b = json!({ "model": model, "messages": messages, "stream": tuning.stream });
            // these reject unknown fields or report usage anyway
            if tuning.stream && !matches!(provider, "mistral" | "cohere" | "perplexity") { b["stream_options"] = json!({ "include_usage": true }); }
            if let Some(t) = temperature { b["temperature"] = json!(t); }
            if let Some(m) = max_tokens {
                b[if openai_strict(provider) { "max_completion_tokens" } else { "max_tokens" }] = json!(m);
            }
            if let Some(p) = tuning.top_p { b["top_p"] = json!(p); }
            // Not part of the OpenAI API, but accepted by most compatible servers.
            if let Some(k) = tuning.top_k && !openai_strict(provider) { b["top_k"] = json!(k); }
            if let Some(s) = tuning.seed { b[if provider == "mistral" { "random_seed" } else { "seed" }] = json!(s); }
            if tuning.json { b["response_format"] = json!({ "type": "json_object" }); }
            b
        }
    }
}

#[derive(Default)]
pub(super) struct Reply {
    pub text: String,
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub stop_reason: String,
    pub complete: bool,
    pub error: Option<String>,
}

fn s(v: &Value) -> &str { v.as_str().unwrap_or_default() }

fn set_reason(reply: &mut Reply, v: &Value) {
    if let Some(r) = v.as_str().filter(|r| !r.is_empty()) { reply.stop_reason = r.to_string(); }
}

fn usage(reply: &mut Reply, input: &Value, output: &Value) {
    reply.input_tokens = input.as_u64().or(reply.input_tokens);
    reply.output_tokens = output.as_u64().or(reply.output_tokens);
}

fn anthropic_input(u: &Value) -> Value {
    // cached tokens are reported apart from input_tokens
    match u["input_tokens"].as_u64() {
        Some(n) => json!(n + u["cache_read_input_tokens"].as_u64().unwrap_or(0) + u["cache_creation_input_tokens"].as_u64().unwrap_or(0)),
        None => Value::Null,
    }
}

fn google(v: &Value, reply: &mut Reply) -> (String, String) {
    let (mut text, mut thinking) = (String::new(), String::new());
    for part in v["candidates"][0]["content"]["parts"].as_array().into_iter().flatten() {
        if part["thought"].as_bool() == Some(true) { thinking.push_str(s(&part["text"])) } else { text.push_str(s(&part["text"])) }
    }
    set_reason(reply, &v["candidates"][0]["finishReason"]);
    set_reason(reply, &v["promptFeedback"]["blockReason"]);
    usage(reply, &v["usageMetadata"]["promptTokenCount"], &v["usageMetadata"]["candidatesTokenCount"]);
    (text, thinking)
}

/// Applies one stream event, returning new (text, thinking).
pub(super) fn chunk(api: Api, v: &Value, reply: &mut Reply) -> (String, String) {
    if let Some(e) = v.get("error").filter(|e| !e.is_null()) {
        reply.error = Some(e["message"].as_str().map_or_else(|| e.to_string(), str::to_string));
        return Default::default();
    }
    match api {
        Api::Anthropic => {
            match s(&v["type"]) {
                "message_start" => usage(reply, &anthropic_input(&v["message"]["usage"]), &v["message"]["usage"]["output_tokens"]),
                "content_block_delta" => return (s(&v["delta"]["text"]).into(), s(&v["delta"]["thinking"]).into()),
                "message_delta" => {
                    set_reason(reply, &v["delta"]["stop_reason"]);
                    usage(reply, &Value::Null, &v["usage"]["output_tokens"]);
                }
                "message_stop" => reply.complete = true,
                _ => {}
            }
            Default::default()
        }
        Api::Google => google(v, reply),
        Api::OpenAi => {
            usage(reply, &v["usage"]["prompt_tokens"], &v["usage"]["completion_tokens"]);
            let choice = &v["choices"][0];
            set_reason(reply, &choice["finish_reason"]);
            let delta = &choice["delta"];
            let thinking = delta["reasoning_content"].as_str().or_else(|| delta["reasoning"].as_str()).unwrap_or_default();
            (s(&delta["content"]).into(), thinking.into())
        }
    }
}

/// A non-streamed response body.
pub(super) fn whole(api: Api, v: &Value, reply: &mut Reply) -> (String, String) {
    reply.complete = true;
    if v.get("error").is_some_and(|e| !e.is_null()) { return chunk(api, v, reply); }
    match api {
        Api::Anthropic => {
            usage(reply, &anthropic_input(&v["usage"]), &v["usage"]["output_tokens"]);
            set_reason(reply, &v["stop_reason"]);
            let join = |k: &str| v["content"].as_array().into_iter().flatten().map(|b| s(&b[k])).collect::<String>();
            (join("text"), join("thinking"))
        }
        Api::Google => google(v, reply),
        Api::OpenAi => {
            usage(reply, &v["usage"]["prompt_tokens"], &v["usage"]["completion_tokens"]);
            set_reason(reply, &v["choices"][0]["finish_reason"]);
            (s(&v["choices"][0]["message"]["content"]).into(), String::new())
        }
    }
}
