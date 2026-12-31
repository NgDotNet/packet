//! Local webhook listener: records whatever arrives and answers with a fixed reply.
use super::*;
use crate::server::{self, full};
use http_body_util::{BodyExt, Limited};

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Options { pub port: u16, pub status: u16, pub body: String, pub headers: Vec<KeyValue> }
impl Default for Options { fn default() -> Self { Self { port: 5010, status: 200, body: String::new(), headers: vec![] } } }

const LIMIT: usize = 5 << 20;

/// Serves on 127.0.0.1 and returns the bound address.
pub async fn start(o: Options, tx: Events<HistoryEntry>, cancel: CancellationToken) -> anyhow::Result<std::net::SocketAddr> {
    let status = hyper::StatusCode::from_u16(o.status)?;
    let port = o.port;
    let o = Arc::new(o);
    server::serve(port, cancel, Arc::new(move |req| {
        let (o, tx) = (o.clone(), tx.clone());
        Box::pin(async move {
            let (parts, body) = req.into_parts();
            let Ok(body) = Limited::new(body, LIMIT).collect().await else {
                let mut r = hyper::Response::new(full("request body too large"));
                *r.status_mut() = hyper::StatusCode::PAYLOAD_TOO_LARGE;
                return r;
            };
            let text = String::from_utf8_lossy(&body.to_bytes()).into_owned();
            let host = parts.headers.get("host").and_then(|h| h.to_str().ok()).unwrap_or("127.0.0.1");
            let url = format!("http://{host}{}", parts.uri.path());
            let lang = match text.trim_start().chars().next() { Some('{' | '[') => RawLang::Json, Some('<') => RawLang::Xml, _ => RawLang::Text };
            let request = Request {
                name: format!("{} {}", parts.method, parts.uri.path()), method: parts.method.to_string(), url,
                params: url::form_urlencoded::parse(parts.uri.query().unwrap_or_default().as_bytes()).map(|(k, v)| KeyValue::new(k, v)).collect(),
                headers: parts.headers.iter().map(|(k, v)| KeyValue::new(k.as_str(), String::from_utf8_lossy(v.as_bytes()))).collect(),
                body: if text.is_empty() { Body::None } else { Body::Raw { lang, text } },
                ..Default::default()
            };
            let _ = tx.send(HistoryEntry { id: new_id(), at_ms: chrono::Utc::now().timestamp_millis(), request, status: Some(status.as_u16()), total_ms: 0.0, response: None });
            let mut reply = hyper::Response::builder().status(status);
            for h in o.headers.iter().filter(|h| h.enabled) {
                if let (Ok(n), Ok(v)) = (hyper::header::HeaderName::from_bytes(h.key.as_bytes()), hyper::header::HeaderValue::from_str(&h.value)) { reply = reply.header(n, v); }
            }
            reply.body(full(o.body.clone())).unwrap_or_else(|_| hyper::Response::new(full("")))
        })
    })).await
}
