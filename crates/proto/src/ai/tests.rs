use super::provider::{Tuning, body, unsupported};
use super::provider::{Api, api, endpoint};
use super::*;
use serde_json::json;
use crate::{Session, connect};
use http_body_util::{BodyExt, Full};
use hyper::body::{Bytes, Incoming};
use std::convert::Infallible;
use std::sync::Arc;
use std::time::Duration;

type Seen = Arc<parking_lot::Mutex<Vec<(String, http::HeaderMap, Value)>>>;

async fn route(seen: Seen, req: http::Request<Incoming>) -> Result<http::Response<Full<Bytes>>, Infallible> {
    let (parts, body) = req.into_parts();
    let body: Value = serde_json::from_slice(&body.collect().await.unwrap().to_bytes()).unwrap();
    let path = parts.uri.to_string();
    seen.lock().push((path.clone(), parts.headers, body.clone()));
    let sse = |events: &[Value]| events.iter().map(|e| format!("data: {e}\n\n")).collect::<String>();
    let text = if path.starts_with("/v1/messages") {
        sse(&[json!({"type":"message_start","message":{"usage":{"input_tokens":7,"output_tokens":1}}}),
            json!({"type":"content_block_delta","delta":{"type":"text_delta","text":"Hel"}}),
            json!({"type":"content_block_delta","delta":{"type":"text_delta","text":"lo"}}),
            json!({"type":"message_delta","delta":{"stop_reason":"end_turn"},"usage":{"output_tokens":2}}),
            json!({"type":"message_stop"})])
    } else if path.starts_with("/chat/completions") {
        sse(&[json!({"choices":[{"delta":{"content":"Hel"}}]}), json!({"choices":[{"delta":{"content":"lo"},"finish_reason":"stop"}]}),
            json!({"choices":[],"usage":{"prompt_tokens":7,"completion_tokens":2}})]) + "data: [DONE]\n\n"
    } else if path.starts_with("/models/") {
        sse(&[json!({"candidates":[{"content":{"parts":[{"text":"Hel"}]}}]}),
            json!({"candidates":[{"content":{"parts":[{"text":"lo"}]},"finishReason":"STOP"}],"usageMetadata":{"promptTokenCount":7,"candidatesTokenCount":2}})])
    } else {
        return Ok(http::Response::builder().status(401).body(Full::new(Bytes::from(r#"{"error":{"message":"bad key"}}"#))).unwrap());
    };
    Ok(http::Response::builder().header("content-type", "text/event-stream").body(Full::new(Bytes::from(text))).unwrap())
}

async fn serve() -> (String, Seen) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let seen = Seen::default();
    let s = seen.clone();
    tokio::spawn(async move {
        while let Ok((tcp, _)) = listener.accept().await {
            let s = s.clone();
            tokio::spawn(async move {
                let service = hyper::service::service_fn(move |r| route(s.clone(), r));
                let _ = hyper::server::conn::http1::Builder::new().serve_connection(hyper_util::rt::TokioIo::new(tcp), service).await;
            });
        }
    });
    (url, seen)
}

fn open(url: &str, provider: &str, key: Option<&str>) -> Session {
    let req = Request {
        url: url.into(),
        protocol: Protocol::Ai { provider: provider.into(), model: "m1".into(), system: "be brief".into(), prompt: "hi".into(), temperature: Some(0.7), max_tokens: Some(64) },
        ..Default::default()
    };
    connect(req, Default::default(), Arc::new(AppSettings::default()), key.map(str::to_string)).unwrap()
}

async fn until(s: &mut Session, stop: impl Fn(&SessionEvent) -> bool) -> Vec<SessionEvent> {
    let mut events = vec![];
    loop {
        let e = tokio::time::timeout(Duration::from_secs(10), s.rx.recv()).await.unwrap_or_else(|_| panic!("timeout: {events:?}")).expect("session ended");
        let done = stop(&e);
        events.push(e);
        if done { return events; }
    }
}
fn is_message(e: &SessionEvent) -> bool { matches!(e, SessionEvent::Received(m) if m.label == "message") }

#[tokio::test]
async fn three_api_families_stream_and_keep_history() {
    for (provider, key_header, key_value) in [("anthropic", "x-api-key", "sk"), ("openai", "authorization", "Bearer sk"), ("google", "x-goog-api-key", "sk")] {
        let (url, seen) = serve().await;
        let mut s = open(&url, provider, Some("sk"));
        let events = until(&mut s, is_message).await;
        let Some(SessionEvent::Received(m)) = events.last() else { unreachable!() };
        assert_eq!(m.text, "Hello", "{provider}");
        for (k, v) in [("input_tokens", "7"), ("output_tokens", "2")] {
            assert!(m.meta.iter().any(|x| x.key == k && x.value == v), "{provider}: {:?}", m.meta);
        }
        assert_eq!(events.iter().filter(|e| matches!(e, SessionEvent::Received(m) if m.label == "delta")).count(), 2);
        assert!(!format!("{events:?}").contains("sk\""), "key leaked");

        s.tx.send(SessionCmd::Send { label: String::new(), text: "again".into(), binary: None }).unwrap();
        s.tx.send(SessionCmd::EndStream).unwrap();
        let events = until(&mut s, |e| matches!(e, SessionEvent::Closed { .. })).await;
        assert!(events.iter().any(is_message));

        let seen = seen.lock();
        assert_eq!(seen[0].1[key_header], key_value);
        let turns = seen[1].2.get("messages").or_else(|| seen[1].2.get("contents")).unwrap().as_array().unwrap().len();
        assert_eq!(turns, if provider == "openai" { 4 } else { 3 });
        assert!(seen[0].2.to_string().contains("be brief"));
    }
}

#[tokio::test]
async fn errors_and_missing_key() {
    let (url, _) = serve().await;
    let mut s = open(&format!("{url}/bad/chat/completions"), "openai", Some("sk"));
    let events = until(&mut s, |e| matches!(e, SessionEvent::Error(_))).await;
    assert!(matches!(events.last(), Some(SessionEvent::Error(m)) if m.contains("401") && m.contains("bad key")), "{events:?}");

    let mut s = open(&url, "anthropic", None);
    let events = until(&mut s, |e| matches!(e, SessionEvent::Closed { .. })).await;
    assert!(events.iter().any(|e| matches!(e, SessionEvent::Error(m) if m.contains("no API key"))), "{events:?}");
}

#[test]
fn endpoints() {
    let e = |p: &str, base: &str| endpoint(api(p).unwrap(), p, base, "m", true).unwrap();
    assert_eq!(e("anthropic", "https://h/v1/"), "https://h/v1/messages");
    assert_eq!(e("anthropic", "https://h"), "https://h/v1/messages");
    assert_eq!(e("google", "https://h/v1beta"), "https://h/v1beta/models/m:streamGenerateContent?alt=sse");
    assert_eq!(e("xai", "https://h/v1"), "https://h/v1/chat/completions");
    assert_eq!(e("azure", "https://r.openai.azure.com"), "https://r.openai.azure.com/openai/deployments/m/chat/completions?api-version=2024-10-21");
    assert!(endpoint(Api::Google, "google", "https://h", "a/../b", true).is_err());
    assert!(api("nope").is_err());
    assert!(PROVIDERS.iter().all(|p| api(p.0).is_ok()));
}

#[test]
fn tuning_options_per_api() {
    let t = Tuning { top_p: Some(0.5), top_k: Some(3), seed: Some(9), json: true, stream: false };
    let make = |p: &str| body(api(p).unwrap(), p, "m", "", &[], None, None, &t);
    let b = make("openai");
    assert_eq!((&b["top_p"], &b["seed"], &b["stream"]), (&0.5.into(), &9.into(), &false.into()));
    assert_eq!(b["response_format"]["type"], "json_object");
    assert!(b.get("top_k").is_none() && b.get("stream_options").is_none());
    assert_eq!(make("togetherai")["top_k"], 3);
    assert_eq!(make("mistral")["random_seed"], 9);
    let b = make("anthropic");
    assert_eq!((&b["top_k"], &b["stream"]), (&3.into(), &false.into()));
    assert!(b.get("seed").is_none());
    let b = make("google");
    assert_eq!(b["generationConfig"]["topK"], 3);
    assert_eq!(b["generationConfig"]["responseMimeType"], "application/json");
    assert_eq!(unsupported(Api::Anthropic, "anthropic", &t), ["ai.seed", "ai.json"]);
    assert_eq!(unsupported(Api::OpenAi, "openai", &t), ["ai.top_k"]);
    assert!(endpoint(Api::Google, "google", "https://h", "m", false).unwrap().ends_with("/models/m:generateContent"));
}
