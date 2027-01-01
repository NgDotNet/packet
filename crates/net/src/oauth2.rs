//! OAuth 2.0 token acquisition and refresh.
use std::time::Duration;
use anyhow::{Context, anyhow, bail, ensure};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use packet_core::*;
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio_util::sync::CancellationToken;

const LOGIN_TIMEOUT: Duration = Duration::from_secs(120);

/// Full interactive flow. `open_url` launches the browser; a loopback listener on `redirect_uri` catches the result.
pub async fn acquire(c: &crate::http::Client, cfg: &OAuth2, open_url: impl Fn(&str) + Send, cancel: CancellationToken) -> anyhow::Result<OAuth2Token> {
    let work = async {
        match cfg.grant {
            Grant::ClientCredentials => {
                let mut body = vec![pair("grant_type", "client_credentials")];
                push(&mut body, "scope", &cfg.scope);
                extend(&mut body, "resource", &cfg.resources);
                extend(&mut body, "audience", &cfg.audiences);
                request_token(c, cfg, &cfg.token_url, body, ("token", &cfg.token_params)).await
            }
            Grant::Password => {
                let mut body = vec![pair("grant_type", "password"), pair("username", &cfg.username), pair("password", &cfg.password)];
                push(&mut body, "scope", &cfg.scope);
                extend(&mut body, "audience", &cfg.audiences);
                request_token(c, cfg, &cfg.token_url, body, ("token", &cfg.token_params)).await
            }
            Grant::AuthorizationCode | Grant::AuthorizationCodePkce | Grant::Implicit => browser(c, cfg, &open_url).await,
        }
    };
    tokio::select! {
        biased;
        _ = cancel.cancelled() => bail!("authorization cancelled"),
        r = work => r,
    }
}

pub async fn refresh(c: &crate::http::Client, cfg: &OAuth2) -> anyhow::Result<OAuth2Token> {
    let old = &cfg.token;
    ensure!(!old.refresh_token.is_empty(), "there is no refresh token");
    let url = if cfg.refresh_url.is_empty() { &cfg.token_url } else { &cfg.refresh_url };
    let mut body = vec![pair("grant_type", "refresh_token"), pair("refresh_token", &old.refresh_token)];
    push(&mut body, "scope", &cfg.scope);
    let mut t = request_token(c, cfg, url, body, ("refresh", &cfg.refresh_params)).await?;
    if t.refresh_token.is_empty() { t.refresh_token = old.refresh_token.clone(); }
    if t.scope.is_empty() { t.scope = old.scope.clone(); }
    Ok(t)
}

pub fn needs_refresh(t: &OAuth2Token) -> bool { !t.refresh_token.is_empty() && t.expires_in.is_some_and(|e| t.obtained_at.saturating_add(e) - 60 <= chrono::Utc::now().timestamp()) }

fn pair(k: &str, v: &str) -> KeyValue { KeyValue::new(k, v) }
fn push(to: &mut Vec<KeyValue>, k: &str, v: &str) { if !v.is_empty() { to.push(pair(k, v)); } }
fn extend(to: &mut Vec<KeyValue>, k: &str, values: &[String]) { values.iter().for_each(|v| push(to, k, v)); }

/// `extra` is (`token` or `refresh`, the configured parameters); `param_places` moves one out of the body.
async fn request_token(c: &crate::http::Client, cfg: &OAuth2, url: &str, mut body: Vec<KeyValue>, extra: (&str, &[KeyValue])) -> anyhow::Result<OAuth2Token> {
    ensure!(!url.trim().is_empty(), "access token URL is empty");
    let mut auth = Auth::None;
    if cfg.client_auth_in_body || cfg.client_secret.is_empty() {
        push(&mut body, "client_id", &cfg.client_id);
        push(&mut body, "client_secret", &cfg.client_secret);
    } else {
        auth = Auth::Basic { username: cfg.client_id.clone(), password: cfg.client_secret.clone() };
    }
    let mut headers = vec![pair("Accept", "application/json")];
    let mut query = vec![];
    let (kind, params) = extra;
    for p in params.iter().filter(|p| p.enabled && !p.key.is_empty()) {
        match cfg.param_places.get(&format!("{kind}:{}", p.key)).copied().unwrap_or(Placement::Body) {
            Placement::Header => headers.push(p.clone()),
            Placement::Query => query.push(p),
            Placement::Body => body.push(p.clone()),
        }
    }
    let mut url = url.trim().to_owned();
    if !query.is_empty() {
        let encoded = url::form_urlencoded::Serializer::new(String::new()).extend_pairs(query.iter().map(|p| (&p.key, &p.value))).finish();
        url = format!("{url}{}{encoded}", if url.contains('?') { '&' } else { '?' });
    }
    let req = Request { method: "POST".into(), url, body: Body::UrlEncoded { fields: body }, headers, ..Default::default() };
    let rs = RequestSettings { disable_cookies: Some(true), follow_redirects: Some(false), ..Default::default() };
    let res = c.send(&req, &auth, &rs, CancellationToken::new()).await.context("token request failed")?;
    parse_token(cfg, res.status, &res.text())
}

/// Token endpoints answer in JSON, a few in form encoding.
fn parse_token(cfg: &OAuth2, status: u16, text: &str) -> anyhow::Result<OAuth2Token> {
    let map: serde_json::Map<String, serde_json::Value> = serde_json::from_str(text).unwrap_or_else(|_| {
        url::form_urlencoded::parse(text.trim().as_bytes()).map(|(k, v)| (k.into_owned(), v.into_owned().into())).collect()
    });
    let s = |k: &str| map.get(k).and_then(|v| v.as_str()).unwrap_or_default().to_string();
    let t = OAuth2Token {
        name: cfg.token_name.clone(),
        access_token: s("access_token"),
        token_type: s("token_type"),
        refresh_token: s("refresh_token"),
        id_token: s("id_token"),
        scope: s("scope"),
        expires_in: map.get("expires_in").and_then(|v| v.as_i64().or_else(|| v.as_str()?.parse().ok())),
        obtained_at: chrono::Utc::now().timestamp(),
    };
    if !(200..300).contains(&status) || (t.access_token.is_empty() && t.id_token.is_empty()) {
        let detail = [s("error"), s("error_description")].into_iter().filter(|x| !x.is_empty()).collect::<Vec<_>>().join(": ");
        let detail = if detail.is_empty() { "no access token in the response".to_string() } else { detail };
        bail!("token request failed with status {status}: {detail}");
    }
    Ok(t)
}

async fn browser(c: &crate::http::Client, cfg: &OAuth2, open_url: &(impl Fn(&str) + Send)) -> anyhow::Result<OAuth2Token> {
    let implicit = cfg.grant == Grant::Implicit;
    let mut redirect = url::Url::parse(&cfg.redirect_uri).context("redirect URI is not a valid URL")?;
    let host = redirect.host_str().unwrap_or_default().to_string();
    ensure!(redirect.scheme() == "http" && matches!(host.as_str(), "127.0.0.1" | "localhost" | "[::1]"),
        "the redirect URI must be a loopback address such as http://127.0.0.1:8765/callback and be registered with the provider");
    let port = redirect.port_or_known_default().unwrap_or(80);
    let bind = if host == "[::1]" { "[::1]" } else { "127.0.0.1" };
    let listener = TcpListener::bind(format!("{bind}:{port}")).await.with_context(|| format!("cannot listen on {bind}:{port}"))?;
    // Port 0 asks for any free port.
    let mut redirect_uri = cfg.redirect_uri.clone();
    if port == 0 {
        let _ = redirect.set_port(Some(listener.local_addr()?.port()));
        redirect_uri = redirect.to_string();
    }

    let state = if cfg.state.is_empty() { random_token::<16>() } else { cfg.state.clone() };
    let verifier = if cfg.code_verifier.is_empty() { random_token::<32>() } else { cfg.code_verifier.clone() };
    let mut auth = url::Url::parse(cfg.auth_url.trim()).context("authorization URL is not valid")?;
    ensure!(matches!(auth.scheme(), "http" | "https"), "authorization URL must be http or https");
    {
        let mut q = auth.query_pairs_mut();
        q.append_pair("response_type", if implicit { "token" } else { "code" });
        q.append_pair("client_id", &cfg.client_id);
        q.append_pair("redirect_uri", &redirect_uri);
        if !cfg.scope.is_empty() { q.append_pair("scope", &cfg.scope); }
        q.append_pair("state", &state);
        if cfg.grant == Grant::AuthorizationCodePkce {
            ensure!((43..=128).contains(&verifier.len()) && verifier.bytes().all(|b| b.is_ascii_alphanumeric() || b"-._~".contains(&b)),
                "code verifier must be 43-128 characters of A-Z a-z 0-9 - . _ ~");
            if cfg.pkce_plain {
                q.append_pair("code_challenge", &verifier).append_pair("code_challenge_method", "plain");
            } else {
                q.append_pair("code_challenge", &s256(&verifier)).append_pair("code_challenge_method", "S256");
            }
        }
        if implicit { cfg.audiences.iter().filter(|a| !a.is_empty()).for_each(|a| { q.append_pair("audience", a); }); }
        else {
            cfg.resources.iter().filter(|a| !a.is_empty()).for_each(|a| { q.append_pair("resource", a); });
            cfg.audiences.iter().filter(|a| !a.is_empty()).for_each(|a| { q.append_pair("audience", a); });
        }
        cfg.auth_params.iter().filter(|p| p.enabled && !p.key.is_empty()).for_each(|p| { q.append_pair(&p.key, &p.value); });
    }
    open_url(auth.as_str());

    let params = tokio::time::timeout(LOGIN_TIMEOUT, wait_for_redirect(listener, redirect.path(), implicit)).await
        .map_err(|_| anyhow!("timed out waiting for the browser sign-in"))??;
    let get = |k: &str| params.iter().find(|p| p.0 == k).map(|p| p.1.as_str()).unwrap_or_default();
    if !get("error").is_empty() { bail!("authorization failed: {} {}", get("error"), get("error_description")); }
    ensure!(get("state") == state, "authorization response has a wrong state value");
    if implicit {
        let json: serde_json::Map<String, serde_json::Value> = params.iter().map(|(k, v)| (k.clone(), v.clone().into())).collect();
        return parse_token(cfg, 200, &serde_json::to_string(&json)?);
    }
    let code = get("code");
    ensure!(!code.is_empty(), "authorization response has no code");
    let mut body = vec![pair("grant_type", "authorization_code"), pair("code", code), pair("redirect_uri", &redirect_uri)];
    if cfg.grant == Grant::AuthorizationCodePkce { body.push(pair("code_verifier", &verifier)); }
    extend(&mut body, "resource", &cfg.resources);
    extend(&mut body, "audience", &cfg.audiences);
    request_token(c, cfg, &cfg.token_url, body, ("token", &cfg.token_params)).await
}

fn random_token<const N: usize>() -> String { URL_SAFE_NO_PAD.encode(rand::random::<[u8; N]>()) }
fn s256(verifier: &str) -> String { URL_SAFE_NO_PAD.encode(Sha256::digest(verifier)) }

/// The implicit grant returns values in the fragment, which only the page itself can read.
const FRAGMENT_PAGE: &str = "<!doctype html><meta charset=utf-8><title>Packet</title><script>var h=location.hash.slice(1);if(h)location.replace(location.pathname+'?'+h);else document.write('No token in the redirect.')</script>";
const DONE_PAGE: &str = "<!doctype html><meta charset=utf-8><title>Packet</title><p>Sign-in finished. You can close this window and return to Packet.";

async fn serve(mut s: TcpStream, path: &str, implicit: bool) -> Option<Vec<(String, String)>> {
    let mut buf = Vec::new();
    let mut tmp = [0; 4096];
    while !buf.windows(4).any(|w| w == b"\r\n\r\n") && buf.len() < 64 << 10 {
        let n = s.read(&mut tmp).await.ok()?;
        if n == 0 { break; }
        buf.extend_from_slice(&tmp[..n]);
    }
    let line = String::from_utf8_lossy(&buf).lines().next()?.to_string();
    let target = line.split_whitespace().nth(1)?;
    let url = url::Url::parse(&format!("http://127.0.0.1{target}")).ok()?;
    let params: Vec<(String, String)> = url.query_pairs().map(|(k, v)| (k.into_owned(), v.into_owned())).collect();
    let answered = params.iter().any(|p| matches!(p.0.as_str(), "code" | "access_token" | "id_token" | "error"));
    let (status, page) = if url.path() != path { ("404 Not Found", "") }
        else if answered { ("200 OK", DONE_PAGE) }
        else if implicit { ("200 OK", FRAGMENT_PAGE) }
        else { ("400 Bad Request", "Missing authorization code.") };
    let reply = format!("HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n{page}", page.len());
    s.write_all(reply.as_bytes()).await.ok()?;
    let _ = s.shutdown().await;
    (url.path() == path && answered).then_some(params)
}

async fn wait_for_redirect(listener: TcpListener, path: &str, implicit: bool) -> anyhow::Result<Vec<(String, String)>> {
    // Browsers open idle preconnections, so each socket gets its own task.
    let mut tasks = tokio::task::JoinSet::new();
    loop {
        tokio::select! {
            conn = listener.accept() => {
                let (stream, _) = conn?;
                let path = path.to_string();
                tasks.spawn(async move { serve(stream, &path, implicit).await });
            }
            Some(done) = tasks.join_next() => if let Ok(Some(params)) = done { return Ok(params) },
        }
    }
}

#[cfg(test)]
mod tests {
    /// RFC 7636 appendix B.
    #[test]
    fn pkce_vector() {
        use base64::Engine;
        let octets: [u8; 32] = [116, 24, 223, 180, 151, 153, 224, 37, 79, 250, 96, 125, 216, 173, 187, 186, 22, 212, 37, 77, 105, 214, 191, 240, 91, 88, 5, 88, 83, 132, 141, 121];
        let verifier = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(octets);
        assert_eq!(verifier, "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk");
        assert_eq!(super::s256(&verifier), "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM");
    }
}
