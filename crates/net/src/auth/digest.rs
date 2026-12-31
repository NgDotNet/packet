//! RFC 7616 / RFC 2617 digest.
use anyhow::bail;
use indexmap::IndexMap;
use md5::{Digest, Md5};
use sha2::{Sha256, Sha512_256};
use super::{Params, get, get_or};

pub(super) type Challenge = IndexMap<String, String>;

/// Every `Digest` challenge in the `WWW-Authenticate` values.
fn parse(values: &[&str]) -> Vec<Challenge> {
    let mut out: Vec<Challenge> = vec![];
    for v in values {
        let mut rest = *v;
        let mut in_digest = false;
        loop {
            rest = rest.trim_start_matches([' ', ',', '\t']);
            if rest.is_empty() { break; }
            let end = rest.find([' ', '=', ',', '\t']).unwrap_or(rest.len());
            let (word, after) = rest.split_at(end);
            let after = after.trim_start();
            let Some(value) = after.strip_prefix('=') else {
                // A bare word opens a new challenge.
                in_digest = word.eq_ignore_ascii_case("digest");
                if in_digest { out.push(Challenge::new()); }
                rest = after;
                continue;
            };
            let value = value.trim_start();
            let (parsed, remaining) = if let Some(q) = value.strip_prefix('"') {
                let mut s = String::new();
                let mut chars = q.char_indices();
                let mut stop = q.len();
                while let Some((i, c)) = chars.next() {
                    match c {
                        '\\' => if let Some((_, n)) = chars.next() { s.push(n) },
                        '"' => { stop = i + 1; break; }
                        c => s.push(c),
                    }
                }
                (s, &q[stop..])
            } else {
                let e = value.find(',').unwrap_or(value.len());
                (value[..e].trim().to_string(), &value[e..])
            };
            if in_digest && let Some(c) = out.last_mut() { c.insert(word.to_ascii_lowercase(), parsed); }
            rest = remaining;
        }
    }
    out
}

fn algo_of(c: &Challenge) -> &str { c.get("algorithm").map(String::as_str).unwrap_or("MD5") }

/// The challenge matching the chosen algorithm, else the first one we can answer.
pub(super) fn pick(values: &[&str], wanted: &str) -> Option<Challenge> {
    let all = parse(values);
    let ok = |c: &&Challenge| c.contains_key("nonce") && hash(algo_of(c), b"").is_some();
    all.iter().filter(ok).find(|c| !wanted.is_empty() && algo_of(c).eq_ignore_ascii_case(wanted))
        .or_else(|| all.iter().find(ok)).cloned()
}

fn hash(algorithm: &str, data: &[u8]) -> Option<String> {
    let a = algorithm.to_ascii_uppercase();
    Some(match a.strip_suffix("-SESS").unwrap_or(&a) {
        "MD5" => hex::encode(Md5::digest(data)),
        "SHA-256" => hex::encode(Sha256::digest(data)),
        "SHA-512-256" => hex::encode(Sha512_256::digest(data)),
        _ => return None,
    })
}

/// Builds the `Authorization` value. Server values come from `challenge`, else from `params`.
pub(super) fn authorization(params: &Params, challenge: Option<&Challenge>, method: &str, uri: &str, body: &[u8]) -> anyhow::Result<String> {
    let server = |k: &str| challenge.and_then(|c| c.get(k)).map(String::as_str).unwrap_or_else(|| get(params, k));
    let user = get(params, "username");
    let (realm, nonce, opaque) = (server("realm"), server("nonce"), server("opaque"));
    let algorithm = match server("algorithm") { "" => "MD5", a => a };
    let offered = server("qop");
    let has = |q: &str| offered.split(',').any(|o| o.trim().eq_ignore_ascii_case(q));
    let qop = if has("auth") && !(get(params, "qop") == "auth-int" && has("auth-int")) { "auth" } else if has("auth-int") { "auth-int" } else { "" };
    let h = |s: &str| match hash(algorithm, s.as_bytes()) { Some(v) => Ok(v), None => bail!("unsupported digest algorithm '{algorithm}'") };

    let random = uuid::Uuid::new_v4().simple().to_string();
    let cnonce = get_or(params, "clientNonce", &random);
    let nc_raw = get_or(params, "nonceCount", "00000001");
    let nc = nc_raw.parse::<u32>().map(|n| format!("{n:08}")).unwrap_or_else(|_| nc_raw.to_string());

    let mut ha1 = h(&format!("{user}:{realm}:{}", get(params, "password")))?;
    let sess = algorithm.to_ascii_lowercase().ends_with("-sess");
    if sess { ha1 = h(&format!("{ha1}:{nonce}:{cnonce}"))?; }
    let mut a2 = format!("{method}:{uri}");
    if qop == "auth-int" { a2 = format!("{a2}:{}", hash(algorithm, body).unwrap_or_default()); }
    let ha2 = h(&a2)?;
    let response = if qop.is_empty() { h(&format!("{ha1}:{nonce}:{ha2}"))? } else { h(&format!("{ha1}:{nonce}:{nc}:{cnonce}:{qop}:{ha2}"))? };

    let q = |s: &str| s.replace('\\', "\\\\").replace('"', "\\\"");
    let mut out = format!("Digest username=\"{}\", realm=\"{}\", nonce=\"{}\", uri=\"{}\", algorithm={algorithm}, response=\"{response}\"", q(user), q(realm), q(nonce), q(uri));
    if !qop.is_empty() { out += &format!(", qop={qop}, nc={nc}, cnonce=\"{}\"", q(cnonce)); }
    else if sess { out += &format!(", cnonce=\"{}\"", q(cnonce)); }
    if !opaque.is_empty() { out += &format!(", opaque=\"{}\"", q(opaque)); }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// RFC 7616 section 3.9.1.
    #[test]
    fn rfc7616_vectors() {
        let header = |alg: &str| format!("Digest realm=\"http-auth@example.org\", qop=\"auth, auth-int\", algorithm={alg}, nonce=\"7ypf/xlj9XXwfDPEoM4URrv/xwf94BcCAzFZH4GiTo0v\", opaque=\"FQhe/qaU925kfnzjCev0ciny7QMkPqMAFRtzCUYo5tdS\"");
        let params: Params = [("username", "Mufasa"), ("password", "Circle of Life"), ("clientNonce", "f2/wE4q74E6zIJEtWaHKaf5wv/H5QzzpXusqGemxURZJ")]
            .into_iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
        let both = format!("{}, {}", header("SHA-256"), header("MD5"));
        for (alg, expect) in [("MD5", "8ca523f5e9506fed4657c9700eebdbec"), ("SHA-256", "753927fa0e85d155564e2e272a28d1802ca10daf4496794697cf8db5856cb6c1")] {
            let c = pick(&[&both], alg).unwrap();
            assert_eq!(c["algorithm"], alg);
            let a = authorization(&params, Some(&c), "GET", "/dir/index.html", b"").unwrap();
            assert!(a.contains(&format!("response=\"{expect}\"")), "{a}");
            assert!(a.contains("qop=auth, nc=00000001"));
        }
    }
}
