//! JWT bearer and Atlassian ASAP.
use anyhow::{Context, anyhow, bail, ensure};
use base64::{Engine, engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD}};
use jsonwebtoken::{Algorithm, EncodingKey};
use serde_json::{Map, Value, json};
use super::{Outgoing, Params, flag, get, get_or};

fn object(text: &str, what: &str) -> anyhow::Result<Map<String, Value>> {
    if text.trim().is_empty() { return Ok(Map::new()); }
    serde_json::from_str(text).with_context(|| format!("{what} must be a JSON object"))
}

/// Accepts PEM text or a `data:` URI holding base64 PKCS#8 DER.
fn pem(key: &str) -> anyhow::Result<String> {
    let key = key.trim();
    let Some(data) = key.strip_prefix("data:") else { return Ok(key.replace("\\n", "\n")) };
    let (meta, body) = data.split_once(',').context("malformed data: URI for the private key")?;
    ensure!(meta.ends_with(";base64"), "private key data: URI must be base64");
    let body = percent_encoding::percent_decode_str(body).decode_utf8()?;
    let der = STANDARD.decode(body.trim()).context("private key data: URI is not valid base64")?;
    let b64 = STANDARD.encode(der);
    let lines = b64.as_bytes().chunks(64).map(|c| String::from_utf8_lossy(c).into_owned()).collect::<Vec<_>>().join("\n");
    Ok(format!("-----BEGIN PRIVATE KEY-----\n{lines}\n-----END PRIVATE KEY-----\n"))
}

fn token(algorithm: &str, mut header: Map<String, Value>, claims: Map<String, Value>, p: &Params) -> anyhow::Result<String> {
    let alg: Algorithm = algorithm.parse().map_err(|_| anyhow!("unsupported JWT algorithm '{algorithm}'"))?;
    let key = if algorithm.starts_with("HS") {
        let secret = get(p, "secret");
        let bytes = if flag(p, "isSecretBase64Encoded", false) {
            STANDARD.decode(secret.trim()).context("JWT secret is not valid base64")?
        } else { secret.as_bytes().to_vec() };
        EncodingKey::from_secret(&bytes)
    } else {
        let k = pem(get(p, "privateKey"))?;
        ensure!(!k.is_empty(), "{algorithm} needs a private key");
        match &algorithm[..2] {
            "RS" | "PS" => EncodingKey::from_rsa_pem(k.as_bytes()),
            "ES" => EncodingKey::from_ec_pem(k.as_bytes()),
            "Ed" => EncodingKey::from_ed_pem(k.as_bytes()),
            _ => bail!("unsupported JWT algorithm '{algorithm}'"),
        }
    }.map_err(|e| anyhow!("invalid JWT key: {e}"))?;
    header.insert("alg".into(), algorithm.into());
    header.entry("typ").or_insert_with(|| "JWT".into());
    let part = |m: &Map<String, Value>| serde_json::to_vec(m).map(|v| URL_SAFE_NO_PAD.encode(v));
    let message = format!("{}.{}", part(&header)?, part(&claims)?);
    let signature = jsonwebtoken::crypto::sign(message.as_bytes(), &key, alg).map_err(|e| anyhow!("JWT signing failed: {e}"))?;
    Ok(format!("{message}.{signature}"))
}

pub(super) fn bearer(p: &Params, out: &mut Outgoing) -> anyhow::Result<()> {
    let t = token(get_or(p, "algorithm", "HS256"), object(get(p, "header"), "JWT header")?, object(get(p, "payload"), "JWT payload")?, p)?;
    if get(p, "addTokenTo").to_ascii_lowercase().starts_with("query") {
        out.append_query(&[(get_or(p, "queryParamKey", "token"), &t)]);
    } else {
        let v = format!("{} {t}", get_or(p, "headerPrefix", "Bearer"));
        out.set_header("Authorization", v.trim().to_string());
    }
    Ok(())
}

pub(super) fn asap(p: &Params, out: &mut Outgoing) -> anyhow::Result<()> {
    let now = chrono::Utc::now().timestamp();
    let ttl: i64 = get_or(p, "exp", "3600").trim().parse().context("ASAP expiry must be a number of seconds")?;
    let iss = get(p, "iss");
    let aud = get(p, "aud");
    let aud = if aud.contains(',') { json!(aud.split(',').map(str::trim).collect::<Vec<_>>()) } else { json!(aud) };
    let jti = uuid::Uuid::new_v4().to_string();
    let mut claims = Map::new();
    for (k, v) in [("iss", json!(iss)), ("sub", json!(get_or(p, "sub", iss))), ("aud", aud), ("jti", json!(get_or(p, "jti", &jti))), ("iat", json!(now)), ("exp", json!(now.saturating_add(ttl)))] {
        claims.insert(k.into(), v);
    }
    claims.extend(object(get(p, "claims"), "ASAP claims")?);
    let mut header = Map::new();
    if !get(p, "kid").is_empty() { header.insert("kid".into(), get(p, "kid").into()); }
    let t = token(get_or(p, "alg", "RS256"), header, claims, p)?;
    out.set_header("Authorization", format!("Bearer {t}"));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The HS256 token shown on jwt.io.
    #[test]
    fn hs256_known_token() {
        let p: Params = [("secret".to_string(), "your-256-bit-secret".to_string())].into_iter().collect();
        let claims = object(r#"{"sub":"1234567890","name":"John Doe","iat":1516239022}"#, "p").unwrap();
        let t = token("HS256", Map::new(), claims, &p).unwrap();
        assert_eq!(t, "eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9.eyJzdWIiOiIxMjM0NTY3ODkwIiwibmFtZSI6IkpvaG4gRG9lIiwiaWF0IjoxNTE2MjM5MDIyfQ.SflKxwRJSMeKKF2QT4fwpMeJf36POk6yJV_adQssw5c");
    }
}
