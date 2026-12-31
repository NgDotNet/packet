//! OAuth 1.0a (RFC 5849).
use anyhow::{anyhow, bail};
use base64::{Engine, engine::general_purpose::STANDARD};
use hmac::{Hmac, KeyInit, Mac};
use rsa::pkcs1::DecodeRsaPrivateKey;
use rsa::pkcs1v15::SigningKey;
use rsa::pkcs8::DecodePrivateKey;
use rsa::signature::{SignatureEncoding, Signer};
use sha1::{Digest, Sha1};
use sha2::{Sha256, Sha512};
use super::{Outgoing, Params, flag, get, get_or, pct};

fn base_string(method: &str, url: &url::Url, params: &[(String, String)]) -> String {
    let mut enc: Vec<(String, String)> = params.iter().map(|(k, v)| (pct(k), pct(v))).collect();
    enc.sort();
    let joined = enc.iter().map(|(k, v)| format!("{k}={v}")).collect::<Vec<_>>().join("&");
    let port = url.port().map(|p| format!(":{p}")).unwrap_or_default();
    let base = format!("{}://{}{port}{}", url.scheme(), url.host_str().unwrap_or_default(), url.path());
    format!("{}&{}&{}", pct(&method.to_ascii_uppercase()), pct(&base), pct(&joined))
}

fn mac<M: Mac + KeyInit>(key: &str, data: &str) -> String {
    let mut m = <M as KeyInit>::new_from_slice(key.as_bytes()).expect("HMAC accepts any key length");
    m.update(data.as_bytes());
    STANDARD.encode(m.finalize().into_bytes())
}

fn private_key(pem: &str) -> anyhow::Result<rsa::PrivateKey> {
    let pem = pem.trim();
    rsa::PrivateKey::from_pkcs8_pem(pem).or_else(|_| rsa::PrivateKey::from_pkcs1_pem(pem)).map_err(|_| anyhow!("OAuth 1.0: invalid RSA private key (unencrypted PEM expected)"))
}

fn sign(method: &str, p: &Params, base: &str) -> anyhow::Result<String> {
    let key = format!("{}&{}", pct(get(p, "consumerSecret")), pct(get(p, "tokenSecret")));
    macro_rules! rsa_sign {
        ($h:ty) => {
            STANDARD.encode(SigningKey::<$h>::new(private_key(get(p, "privateKey"))?).try_sign(base.as_bytes()).map_err(|e| anyhow!("RSA signing failed: {e}"))?.to_bytes())
        };
    }
    Ok(match method {
        "PLAINTEXT" => key,
        "HMAC-SHA1" => mac::<Hmac<Sha1>>(&key, base),
        "HMAC-SHA256" => mac::<Hmac<Sha256>>(&key, base),
        "HMAC-SHA512" => mac::<Hmac<Sha512>>(&key, base),
        "RSA-SHA1" => rsa_sign!(Sha1),
        "RSA-SHA256" => rsa_sign!(Sha256),
        "RSA-SHA512" => rsa_sign!(Sha512),
        other => bail!("unsupported OAuth 1.0 signature method '{other}'"),
    })
}

pub(super) fn apply(p: &Params, out: &mut Outgoing, body_ok: bool) -> anyhow::Result<Option<Vec<u8>>> {
    let method = get_or(p, "signatureMethod", "HMAC-SHA1");
    let keep_empty = flag(p, "addEmptyParamsToSign", false);
    let random = uuid::Uuid::new_v4().simple().to_string();
    let now = chrono::Utc::now().timestamp().to_string();
    let is_form = out.is_form();

    let mut oauth: Vec<(String, String)> = vec![];
    for (name, value) in [
        ("oauth_consumer_key", get(p, "consumerKey")),
        ("oauth_token", get(p, "token")),
        ("oauth_signature_method", method),
        ("oauth_timestamp", get_or(p, "timestamp", &now)),
        ("oauth_nonce", get_or(p, "nonce", &random[..11])),
        ("oauth_version", get_or(p, "version", "1.0")),
        ("oauth_callback", get(p, "callback")),
        ("oauth_verifier", get(p, "verifier")),
    ] {
        if !value.is_empty() || keep_empty { oauth.push((name.into(), value.into())); }
    }
    if flag(p, "includeBodyHash", false) && !is_form {
        let hash = if method.ends_with("256") { STANDARD.encode(Sha256::digest(out.body)) }
            else if method.ends_with("512") { STANDARD.encode(Sha512::digest(out.body)) }
            else { STANDARD.encode(Sha1::digest(out.body)) };
        oauth.push(("oauth_body_hash".into(), hash));
    }

    let mut all = oauth.clone();
    all.extend(out.url.query_pairs().map(|(k, v)| (k.into_owned(), v.into_owned())));
    if is_form { all.extend(url::form_urlencoded::parse(out.body).map(|(k, v)| (k.into_owned(), v.into_owned()))); }
    let signature = sign(method, p, &base_string(out.method, out.url, &all))?;
    oauth.push(("oauth_signature".into(), signature));

    if flag(p, "addParamsToHeader", true) {
        let raw = flag(p, "disableHeaderEncoding", false);
        let enc = |s: &str| if raw { s.replace(['\r', '\n', '"'], "") } else { pct(s) };
        let mut parts = vec![];
        if !get(p, "realm").is_empty() { parts.push(format!("realm=\"{}\"", enc(get(p, "realm")))); }
        parts.extend(oauth.iter().map(|(k, v)| format!("{k}=\"{}\"", enc(v))));
        out.set_header("Authorization", format!("OAuth {}", parts.join(", ")));
        return Ok(None);
    }
    let pairs: Vec<(&str, &str)> = oauth.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
    let can_body = (out.method.eq_ignore_ascii_case("POST") || out.method.eq_ignore_ascii_case("PUT")) && (is_form || out.body.is_empty());
    if body_ok && can_body { return Ok(Some(out.form_body(&pairs))); }
    out.append_query(&pairs);
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use packet_core::KeyValue;

    fn pairs(v: &[(&str, &str)]) -> Vec<(String, String)> { v.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect() }

    /// RFC 5849 section 3.4.1.1.
    #[test]
    fn rfc5849_base_string() {
        let url = url::Url::parse("http://example.com/request?b5=%3D%253D&a3=a&c%40=&a2=r%20b").unwrap();
        let mut all = pairs(&[("oauth_consumer_key", "9djdj82h48djs9d2"), ("oauth_token", "kkk9d7dh3k39sjv7"), ("oauth_signature_method", "HMAC-SHA1"), ("oauth_timestamp", "137131201"), ("oauth_nonce", "7d8f3e4a")]);
        all.extend(url.query_pairs().map(|(k, v)| (k.into_owned(), v.into_owned())));
        all.extend(url::form_urlencoded::parse(b"c2&a3=2+q").map(|(k, v)| (k.into_owned(), v.into_owned())));
        assert_eq!(base_string("post", &url, &all), "POST&http%3A%2F%2Fexample.com%2Frequest&a2%3Dr%2520b%26a3%3D2%2520q%26a3%3Da%26b5%3D%253D%25253D%26c%2540%3D%26c2%3D%26oauth_consumer_key%3D9djdj82h48djs9d2%26oauth_nonce%3D7d8f3e4a%26oauth_signature_method%3DHMAC-SHA1%26oauth_timestamp%3D137131201%26oauth_token%3Dkkk9d7dh3k39sjv7");
    }

    /// The signed request from Twitter's "Creating a signature" guide (body params included).
    #[test]
    fn published_signature_header() {
        let p: Params = [("consumerKey", "xvz1evFS4wEEPTGEFPHBog"), ("consumerSecret", "kAcSOqF21Fu85e7zjz7ZN2U4ZRhfV3WpwPAoE3Z7kBw"), ("token", "370773112-GmHxMAgYyLbNEtIKZeRNFsMKPR9EyMZeS9weJAEb"), ("tokenSecret", "LswwdoUaIvS8ltyTt5jkRh4J50vUPVVHtR2YPi5kE"), ("nonce", "kYjzVBB8Y0ZFabxSWbWovY3uYSQ2pTgmZeNu2VS4cg"), ("timestamp", "1318622958")]
            .into_iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
        let mut url = url::Url::parse("https://api.twitter.com/1.1/statuses/update.json?include_entities=true").unwrap();
        let mut headers = vec![KeyValue::new("Content-Type", "application/x-www-form-urlencoded")];
        let body = b"status=Hello%20Ladies%20%2B%20Gentlemen%2C%20a%20signed%20OAuth%20request%21";
        apply(&p, &mut Outgoing { method: "POST", url: &mut url, headers: &mut headers, body }, true).unwrap();
        assert!(headers[1].value.contains("oauth_signature=\"hCtSmYh%2BiHYCEqBWrE7C7hYmtUk%3D\""), "{}", headers[1].value);
    }
}
