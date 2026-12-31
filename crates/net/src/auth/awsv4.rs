//! AWS Signature Version 4.
use chrono::{DateTime, Utc};
use hmac::{Hmac, KeyInit, Mac};
use percent_encoding::percent_decode_str;
use sha2::{Digest, Sha256};
use super::{Outgoing, Params, flag, get, get_or, pct};

fn hmac(key: &[u8], data: &str) -> Vec<u8> {
    let mut m = Hmac::<Sha256>::new_from_slice(key).expect("HMAC accepts any key length");
    m.update(data.as_bytes());
    m.finalize().into_bytes().to_vec()
}

/// S3 encodes each path segment once; every other service encodes the sent path again.
fn canonical_path(path: &str, service: &str) -> String {
    path.split('/').map(|seg| {
        if service == "s3" { pct(&percent_decode_str(seg).decode_utf8_lossy()) } else { pct(seg) }
    }).collect::<Vec<_>>().join("/")
}

fn canonical_query(url: &url::Url) -> String {
    let mut q: Vec<(String, String)> = url.query_pairs().map(|(k, v)| (pct(&k), pct(&v))).collect();
    q.sort();
    q.iter().map(|(k, v)| format!("{k}={v}")).collect::<Vec<_>>().join("&")
}

struct Scope<'a> { secret: &'a str, region: &'a str, service: &'a str, stamp: &'a str }

impl Scope<'_> {
    fn credential_scope(&self) -> String { format!("{}/{}/{}/aws4_request", &self.stamp[..8], self.region, self.service) }

    /// `headers` are (lowercase name, value), sorted by name. Returns the hex signature.
    fn signature(&self, method: &str, url: &url::Url, headers: &[(String, String)], payload_hash: &str) -> String {
        let canon: String = headers.iter().map(|(k, v)| format!("{k}:{}\n", v.split_whitespace().collect::<Vec<_>>().join(" "))).collect();
        let signed = headers.iter().map(|h| h.0.as_str()).collect::<Vec<_>>().join(";");
        let request = format!("{method}\n{}\n{}\n{canon}\n{signed}\n{payload_hash}", canonical_path(url.path(), self.service), canonical_query(url));
        let to_sign = format!("AWS4-HMAC-SHA256\n{}\n{}\n{}", self.stamp, self.credential_scope(), hex::encode(Sha256::digest(request)));
        let mut key = hmac(format!("AWS4{}", self.secret).as_bytes(), &self.stamp[..8]);
        for part in [self.region, self.service, "aws4_request"] { key = hmac(&key, part); }
        hex::encode(hmac(&key, &to_sign))
    }
}

pub(super) fn apply(p: &Params, out: &mut Outgoing, now: DateTime<Utc>) -> anyhow::Result<()> {
    let stamp = now.format("%Y%m%dT%H%M%SZ").to_string();
    let scope = Scope { secret: get(p, "secretKey"), region: get_or(p, "region", "us-east-1"), service: get_or(p, "service", "execute-api"), stamp: &stamp };
    let access = get(p, "accessKey");
    let token = get(p, "sessionToken");
    let method = out.method.to_ascii_uppercase();
    let body_hash = hex::encode(Sha256::digest(out.body));

    if flag(p, "addAuthDataToQuery", false) {
        out.headers.retain(|h| !h.key.eq_ignore_ascii_case("authorization"));
        let credential = format!("{access}/{}", scope.credential_scope());
        let mut q = vec![("X-Amz-Algorithm", "AWS4-HMAC-SHA256"), ("X-Amz-Credential", credential.as_str()), ("X-Amz-Date", stamp.as_str())];
        if scope.service == "s3" { q.push(("X-Amz-Expires", "86400")); }
        if !token.is_empty() { q.push(("X-Amz-Security-Token", token)); }
        q.push(("X-Amz-SignedHeaders", "host"));
        out.append_query(&q);
        let payload = if scope.service == "s3" { "UNSIGNED-PAYLOAD" } else { &body_hash };
        let sig = scope.signature(&method, out.url, &[("host".into(), out.host_header())], payload);
        out.append_query(&[("X-Amz-Signature", &sig)]);
        return Ok(());
    }

    out.set_header("X-Amz-Date", stamp.clone());
    if !token.is_empty() { out.set_header("X-Amz-Security-Token", token); }
    out.set_header("X-Amz-Content-Sha256", body_hash.clone());
    let mut signed: Vec<(String, String)> = vec![("host".into(), out.host_header())];
    for h in out.headers.iter() {
        let n = h.key.to_ascii_lowercase();
        if n == "content-type" || n == "content-md5" || n.starts_with("x-amz-") {
            match signed.iter_mut().find(|s| s.0 == n) {
                Some(s) => { s.1.push(','); s.1.push_str(&h.value); }
                None => signed.push((n, h.value.clone())),
            }
        }
    }
    signed.sort_by(|a, b| a.0.cmp(&b.0));
    let sig = scope.signature(&method, out.url, &signed, &body_hash);
    let names = signed.iter().map(|h| h.0.as_str()).collect::<Vec<_>>().join(";");
    out.set_header("Authorization", format!("AWS4-HMAC-SHA256 Credential={access}/{}, SignedHeaders={names}, Signature={sig}", scope.credential_scope()));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    const EMPTY: &str = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";

    fn h(v: &[(&str, &str)]) -> Vec<(String, String)> { v.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect() }
    fn u(s: &str) -> url::Url { url::Url::parse(s).unwrap() }

    /// aws-sig-v4-test-suite and the IAM ListUsers walkthrough.
    #[test]
    fn test_suite_vectors() {
        let s = Scope { secret: "wJalrXUtnFEMI/K7MDENG+bPxRfiCYEXAMPLEKEY", region: "us-east-1", service: "service", stamp: "20150830T123600Z" };
        let hs = h(&[("host", "example.amazonaws.com"), ("x-amz-date", "20150830T123600Z")]);
        assert_eq!(s.signature("GET", &u("https://example.amazonaws.com/"), &hs, EMPTY), "5fa00fa31553b73ebf1942676e86291e8372ff2a2260956d9b8aae1d763fbf31");
        assert_eq!(s.signature("GET", &u("https://example.amazonaws.com/?Param2=value2&Param1=value1"), &hs, EMPTY), "b97d918cfa904a5beff61c982a1b6f458b799221646efd99d3219ec94cdf2500");
        let iam = Scope { service: "iam", ..s };
        let hs = h(&[("content-type", "application/x-www-form-urlencoded; charset=utf-8"), ("host", "iam.amazonaws.com"), ("x-amz-date", "20150830T123600Z")]);
        assert_eq!(iam.signature("GET", &u("https://iam.amazonaws.com/?Action=ListUsers&Version=2010-05-08"), &hs, EMPTY), "5d672d79c15b13162d9279b0855cfba6789a8edb4c82c400e06b5924a6f2b5d7");
    }

    /// S3 presigned URL example from the S3 API reference.
    #[test]
    fn presigned_s3() {
        let p: Params = [("accessKey", "AKIAIOSFODNN7EXAMPLE"), ("secretKey", "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY"), ("service", "s3"), ("addAuthDataToQuery", "true")]
            .into_iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
        let mut url = u("https://examplebucket.s3.amazonaws.com/test.txt");
        let mut headers = vec![];
        let now = DateTime::parse_from_rfc3339("2013-05-24T00:00:00Z").unwrap().to_utc();
        apply(&p, &mut Outgoing { method: "GET", url: &mut url, headers: &mut headers, body: b"" }, now).unwrap();
        assert!(url.query().unwrap().ends_with("X-Amz-Signature=aeeed9bbccd4d02ee5c0109b86d86835f995330da4c265957d157751f604d404"), "{url}");
    }
}
