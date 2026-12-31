//! Akamai EdgeGrid (EG1-HMAC-SHA256).
use anyhow::{Context, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use hmac::{Hmac, KeyInit, Mac};
use sha2::{Digest, Sha256};
use super::{Outgoing, Params, get, get_or};

fn hmac(key: &str, data: &str) -> String {
    let mut m = Hmac::<Sha256>::new_from_slice(key.as_bytes()).expect("HMAC accepts any key length");
    m.update(data.as_bytes());
    STANDARD.encode(m.finalize().into_bytes())
}

pub(super) fn apply(p: &Params, out: &mut Outgoing) -> anyhow::Result<()> {
    let (access, client, secret) = (get(p, "accessToken"), get(p, "clientToken"), get(p, "clientSecret"));
    ensure!(!access.is_empty() && !client.is_empty() && !secret.is_empty(), "EdgeGrid needs access token, client token and client secret");
    let now = chrono::Utc::now().format("%Y%m%dT%H:%M:%S+0000").to_string();
    let timestamp = get_or(p, "timestamp", &now);
    let random = uuid::Uuid::new_v4().to_string();
    let nonce = get_or(p, "nonce", &random);
    let max: usize = get_or(p, "maxBodySize", "131072").trim().parse().context("EdgeGrid max body size is not a number")?;

    let base = match get(p, "baseURL") {
        "" => out.url.clone(),
        b => url::Url::parse(b).context("EdgeGrid base URL is invalid")?,
    };
    let host = base.port().map_or_else(|| base.host_str().unwrap_or_default().to_string(), |port| format!("{}:{port}", base.host_str().unwrap_or_default()));
    let path = match out.url.query() { Some(q) => format!("{}?{q}", out.url.path()), None => out.url.path().into() };
    let headers = get(p, "headersToSign").split(',').map(str::trim).filter(|n| !n.is_empty()).filter_map(|n| {
        let v = out.header(n)?.split_whitespace().collect::<Vec<_>>().join(" ");
        Some(format!("{}:{v}", n.to_ascii_lowercase()))
    }).collect::<Vec<_>>().join("\t");
    let body_hash = if out.method.eq_ignore_ascii_case("POST") && !out.body.is_empty() {
        STANDARD.encode(Sha256::digest(&out.body[..out.body.len().min(max)]))
    } else { String::new() };

    let auth = format!("EG1-HMAC-SHA256 client_token={client};access_token={access};timestamp={timestamp};nonce={nonce};");
    let data = [&out.method.to_ascii_uppercase(), base.scheme(), &host, &path, &headers, &body_hash, &auth].join("\t");
    let signature = hmac(&hmac(secret, timestamp), &data);
    out.set_header("Authorization", format!("{auth}signature={signature}"));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Inputs of Akamai's "simple GET" case; the expected value was computed independently
    /// (HMAC chain as documented), not copied from Akamai.
    #[test]
    fn simple_get() {
        let p: Params = [
            ("clientToken", "akab-client-token-xxx-xxxxxxxxxxxxxxxx"), ("clientSecret", "SOMESECRET"), ("accessToken", "akab-access-token-xxx-xxxxxxxxxxxxxxxx"),
            ("nonce", "nonce-xx-xxxx-xxxx-xxxx-xxxxxxxxxxxx"), ("timestamp", "20140321T19:34:21+0000"), ("headersToSign", "X-Test1,X-Test2,X-Test3"), ("maxBodySize", "2048"),
        ].into_iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
        let mut url = url::Url::parse("https://akaa-baseurl-xxxxxxxxxxx-xxxxxxxxxxxxx.luna.akamaiapis.net/").unwrap();
        let mut h = vec![];
        apply(&p, &mut Outgoing { method: "GET", url: &mut url, headers: &mut h, body: b"" }).unwrap();
        assert!(h[0].value.ends_with("signature=MY1mmxCqlyWh8XrFw3kxSlb6/AxJUXsjtZm6xqzmkjE="), "{}", h[0].value);
    }
}
