#![allow(dead_code)]
use packet_core::{store::Workspace, *};
use packet_engine::{Engine, SharedVault};
use http_body_util::{BodyExt, Full};
use hyper::body::{Bytes, Incoming};
use hyper_util::rt::TokioIo;
use parking_lot::Mutex;
use serde_json::{Value, json};
use std::{collections::HashMap, convert::Infallible, sync::Arc};

#[derive(Clone, Debug)]
pub struct Seen { pub method: String, pub path: String, pub headers: HashMap<String, String>, pub body: String }
pub type Reply = (u16, Value);

/// Local server; `route` may override the default echo.
pub async fn server(route: impl Fn(&Seen) -> Option<Reply> + Send + Sync + 'static) -> (String, Arc<Mutex<Vec<Seen>>>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let seen: Arc<Mutex<Vec<Seen>>> = Default::default();
    let (log, route) = (seen.clone(), Arc::new(route));
    tokio::spawn(async move {
        loop {
            let (stream, _) = listener.accept().await.unwrap();
            let (log, route) = (log.clone(), route.clone());
            tokio::spawn(async move {
                let service = hyper::service::service_fn(move |req: hyper::Request<Incoming>| {
                    let (log, route) = (log.clone(), route.clone());
                    async move {
                        let (parts, body) = req.into_parts();
                        let seen = Seen {
                            method: parts.method.to_string(),
                            path: parts.uri.path_and_query().map(|p| p.to_string()).unwrap_or_default(),
                            headers: parts.headers.iter().map(|(k, v)| (k.to_string(), v.to_str().unwrap_or_default().to_owned())).collect(),
                            body: String::from_utf8_lossy(&body.collect().await.unwrap().to_bytes()).into_owned(),
                        };
                        let (status, value) = route(&seen).unwrap_or_else(|| (200, json!({"method": seen.method, "path": seen.path, "body": seen.body, "headers": seen.headers})));
                        log.lock().push(seen);
                        Ok::<_, Infallible>(hyper::Response::builder().status(status).header("content-type", "application/json").body(Full::new(Bytes::from(value.to_string()))).unwrap())
                    }
                });
                let _ = hyper::server::conn::http1::Builder::new().serve_connection(TokioIo::new(stream), service).await;
            });
        }
    });
    (base, seen)
}

pub fn settings() -> AppSettings {
    let mut s = AppSettings::default();
    s.proxy.use_system = false;
    s.proxy.respect_env = false;
    s
}
pub fn engine_with(s: AppSettings, vault: SharedVault) -> Engine { Engine::new(s, Default::default(), vault) }
pub fn engine() -> Engine { engine_with(settings(), Default::default()) }
pub fn request(name: &str, url: &str) -> Request { Request { name: name.into(), url: url.into(), ..Default::default() } }
pub fn collection(requests: Vec<Request>) -> Collection {
    Collection { name: "C".into(), items: requests.into_iter().map(|r| Item::Request(Box::new(r))).collect(), ..Default::default() }
}
pub fn workspace(c: &Collection) -> Arc<Workspace> { Arc::new(Workspace { collections: vec![c.clone()], ..Default::default() }) }
