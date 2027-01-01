//! Variable substitution and pre-emptive auth, shared by send, codegen and protocol sessions.
use super::*;
use packet_net::{auth, http::build_url};

/// Host a URL points to after variables, used to pick domain-restricted vault secrets.
pub(crate) fn host_of(url: &str, scopes: &Scopes) -> String {
    let u = scopes.resolve(url);
    let u = if u.contains("://") { u } else { format!("http://{u}") };
    url::Url::parse(&u).ok().and_then(|u| u.host_str().map(str::to_owned)).unwrap_or_default()
}

pub(crate) fn body_bytes(body: &Body) -> Vec<u8> {
    match body {
        Body::Raw { text, .. } => text.clone().into_bytes(),
        Body::UrlEncoded { fields } => url::form_urlencoded::Serializer::new(String::new())
            .extend_pairs(fields.iter().filter(|f| f.enabled).map(|f| (&f.key, &f.value)))
            .finish()
            .into_bytes(),
        Body::GraphQl { query, variables, operation } => {
            let vars: serde_json::Value = serde_json::from_str(variables).unwrap_or(serde_json::Value::Null);
            let mut v = serde_json::json!({ "query": query });
            if !vars.is_null() { v["variables"] = vars; }
            if !operation.is_empty() { v["operationName"] = operation.clone().into(); }
            v.to_string().into_bytes()
        }
        _ => vec![],
    }
}

pub(crate) fn prepare(engine: &Engine, located: &Located, scopes: &Scopes) -> anyhow::Result<Request> {
    let located = &send::effective(located.clone());
    let mut scopes = scopes.clone();
    send::enter(&mut scopes, located);
    let host = host_of(&located.request.url, &scopes);
    scopes.vault = engine.vault_for(&host);
    scopes.external.retain(|reference, _| secretmgr::allowed(engine, reference, &host));
    let mut req: Request = scopes.resolve_all(&located.request)?;
    let auth_cfg: Auth = scopes.resolve_all(&located.auth)?;
    let web = matches!(req.protocol, Protocol::Http | Protocol::WebSocket { .. } | Protocol::SocketIo { .. });
    let encode = located.settings.encode_url.or(engine.client.settings.request.encode_url).unwrap_or(true);
    let built = if req.url.contains("://") || web { Some(build_url(&req, encode)) } else { None };
    let mut url = match built {
        Some(Ok(u)) if u.has_host() => Some(u),
        Some(Err(e)) if web => return Err(e),
        _ => None,
    };
    // Brokers authenticate in their own handshake; an HTTP header would end up in Kafka record headers.
    let broker = matches!(req.protocol, Protocol::Mqtt { .. } | Protocol::Kafka { .. });
    if !broker && !matches!(auth_cfg, Auth::None | Auth::Inherit) {
        // Header-only auth still has to work for brokers and gRPC targets that are not URLs.
        let mut signing = url.clone().unwrap_or_else(|| url::Url::parse("http://localhost/").expect("static url"));
        let before: Vec<(String, String)> = signing.query_pairs().into_owned().collect();
        let body = body_bytes(&req.body);
        auth::apply(&auth_cfg, &mut auth::Outgoing { method: &req.method, url: &mut signing, headers: &mut req.headers, body: &body })?;
        let after: Vec<(String, String)> = signing.query_pairs().into_owned().collect();
        if url.is_some() {
            if after.len() > before.len() && after[..before.len()] == before[..] {
                req.params.extend(after[before.len()..].iter().map(|(k, v)| KeyValue::new(k, v)));
            } else if after != before {
                req.params = after.iter().map(|(k, v)| KeyValue::new(k, v)).collect();
            }
            url = Some(signing);
        }
    }
    if let Some(mut u) = url {
        if req.url.contains('?') { req.params = u.query_pairs().map(|(k, v)| KeyValue::new(k, v)).collect(); }
        u.set_query(None);
        req.url = u.into();
        req.path_vars.clear();
    }
    req.auth = if broker { auth_cfg } else { Auth::None };
    Ok(req)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test] fn broker_auth_is_not_an_http_header() {
        let engine = Engine::new(AppSettings::default(), Default::default(), Default::default());
        let kafka = Protocol::Kafka { brokers: "127.0.0.1:9092".into(), topic: "t".into(), group: String::new(), key: String::new(), message: String::new(), partition: None };
        let mqtt: Protocol = serde_json::from_value(serde_json::json!({"protocol": "mqtt", "version": 5, "client_id": "", "username": "", "password": "", "keep_alive_s": 60, "clean": true, "topics": [], "publish_topic": "", "message": "", "qos": 0, "retain": false})).unwrap();
        let mut scopes = Scopes::default();
        scopes.local.insert("pw".into(), "s3".into());
        for (protocol, url) in [(kafka, "127.0.0.1:9092"), (mqtt, "mqtt://127.0.0.1:1883")] {
            let located = Located { request: Request { protocol, url: url.into(), ..Default::default() }, auth: Auth::Basic { username: "u".into(), password: "{{pw}}".into() }, ..Default::default() };
            let r = engine.prepare(&located, &scopes).unwrap();
            assert!(r.headers.is_empty(), "{:?}", r.headers);
            assert_eq!(r.auth, Auth::Basic { username: "u".into(), password: "s3".into() });
        }
    }
}
