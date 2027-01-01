//! Taking secrets out of workspace files that go into a backup without them.
use regex::Regex;
use serde_json::Value;
use std::sync::LazyLock;
use crate::model::*;
use super::yaml;

/// Blanks the value of variables flagged secret, and OAuth2 tokens. True when something was blanked.
fn variables(v: &mut Value) -> bool {
    let mut changed = false;
    match v {
        Value::Object(o) => {
            let secret = o.get("secret").is_some_and(|s| !matches!(s, Value::Null | Value::Bool(false)));
            for (k, x) in o {
                let hide = (secret && matches!(k.as_str(), "value" | "initial")) || matches!(k.as_str(), "access_token" | "refresh_token" | "id_token");
                if !hide { changed |= variables(x); }
                else if !matches!(x, Value::Null) && x.as_str() != Some("") { *x = Value::String(String::new()); changed = true; }
            }
        }
        Value::Array(a) => for x in a { changed |= variables(x); },
        _ => {}
    }
    changed
}

/// The proxy password and certificate passphrases of a collection, unless they are `{{references}}`.
fn connections(v: &mut Value) -> bool {
    fn blank(o: Option<&mut Value>, key: &str) -> bool {
        let Some(x) = o.and_then(|o| o.get_mut(key)) else { return false };
        let reference = x.as_str().is_some_and(|s| s.is_empty() || s.contains("{{") && s.contains("}}"));
        if reference || x.is_null() { return false; }
        *x = Value::String(String::new());
        true
    }
    let mut changed = false;
    match v {
        Value::Object(o) => {
            changed |= blank(o.get_mut("proxy"), "password");
            for cert in o.get_mut("client_certs").and_then(Value::as_array_mut).into_iter().flatten() { changed |= blank(Some(cert), "passphrase"); }
            for x in o.values_mut() { changed |= connections(x); }
        }
        Value::Array(a) => for x in a { changed |= connections(x); },
        _ => {}
    }
    changed
}

/// Passwords in connection strings and in fields named for one.
fn passwords(v: &mut Value) -> bool {
    // Up to the last `@`: a password written unencoded may hold `@` or `/`.
    static URL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^([^?#]*?://[^/:@\s]*):.*@").unwrap());
    static PAIR: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"(?i)\b(password|passwd|pwd|token|secret)(\s*=\s*)('(?:[^'\\]|\\.)*'|"[^"]*"|[^&;\s]+)"#).unwrap());
    let mut changed = false;
    match v {
        Value::String(s) => {
            let out = PAIR.replace_all(&URL.replace(s, "$1@"), "$1$2").into_owned();
            changed = out != *s;
            *s = out;
        }
        Value::Object(o) => for (k, x) in o {
            let k = k.to_ascii_lowercase();
            let named = ["password", "passwd", "pwd", "secret", "token", "passphrase"].iter().any(|n| k.contains(n));
            match x {
                // A `{{reference}}` names a secret and is not one.
                Value::String(s) if named && !s.is_empty() && !(s.starts_with("{{") && s.ends_with("}}")) => { s.clear(); changed = true; }
                _ => changed |= passwords(x),
            }
        },
        Value::Array(a) => for x in a { changed |= passwords(x); },
        _ => {}
    }
    changed
}

/// The content of `rel` as it may be shared. An error when a file may hold secrets and cannot be cleaned.
pub fn file(rel: &str, data: Vec<u8>) -> anyhow::Result<Vec<u8>> {
    let lower = rel.to_ascii_lowercase();
    let datasets = lower == "datasets.json";
    let is_yaml = lower.ends_with(".yaml") || lower.ends_with(".yml");
    if !(is_yaml || lower.ends_with(".json")) { return Ok(data); }
    let parsed = std::str::from_utf8(&data).ok().and_then(|t| if is_yaml { yaml::load(t).ok() } else { serde_json::from_str::<Value>(t).ok() });
    let Some(mut v) = parsed else {
        let text = String::from_utf8_lossy(&data).to_ascii_lowercase();
        anyhow::ensure!(!datasets && !["secret", "_token", "password", "passphrase"].iter().any(|w| text.contains(w)),
            "{rel} cannot be read, so the secrets in it cannot be removed; repair or move the file, or include secrets in the backup");
        return Ok(data);
    };
    let mut changed = variables(&mut v);
    changed |= connections(&mut v);
    if datasets { changed |= passwords(&mut v); }
    if !changed { return Ok(data); }
    Ok(if is_yaml { yaml::dump_checked(&v)?.into_bytes() } else { serde_json::to_vec_pretty(&v)? })
}

/// A value written out, as opposed to empty or a `{{reference}}`.
fn literal(s: &str) -> bool { !s.is_empty() && !(s.contains("{{") && s.contains("}}")) }
fn sensitive(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    matches!(n.as_str(), "authorization" | "proxy-authorization" | "cookie" | "x-api-key" | "api-key" | "apikey" | "api_key" | "authkey" | "key")
        || ["secret", "token", "password", "passphrase", "private"].iter().any(|w| n.contains(w))
}
fn auth_literal(a: &Auth) -> bool {
    match a {
        Auth::Inherit | Auth::None => false,
        Auth::Basic { password, .. } => literal(password),
        Auth::Bearer { token } => literal(token),
        Auth::ApiKey { value, .. } => literal(value),
        Auth::OAuth2 { config } => literal(&config.client_secret) || literal(&config.password),
        Auth::Digest { params } | Auth::OAuth1 { params } | Auth::Hawk { params } | Auth::AwsV4 { params } | Auth::Ntlm { params } | Auth::EdgeGrid { params }
        | Auth::Asap { params } | Auth::Jwt { params } => params.iter().any(|(k, v)| sensitive(k) && literal(v)),
    }
}
fn pairs_literal(list: &[KeyValue]) -> bool { list.iter().any(|h| sensitive(&h.key) && h.key != "key" && literal(&h.value)) }

/// Names (never values) of the collections, folders and requests with a credential typed straight
/// into their authorization or headers. A backup without secrets still contains these.
pub fn typed_credentials(collections: &[Collection]) -> Vec<String> {
    fn walk(items: &[Item], path: &str, out: &mut Vec<String>) {
        for i in items {
            let name = format!("{path} / {}", i.name());
            match i {
                Item::Request(r) => {
                    let userinfo = r.url.split_once("://").and_then(|(_, rest)| rest.split(['/', '?']).next()?.rsplit_once('@')).and_then(|(u, _)| u.split_once(':')).is_some_and(|(_, p)| literal(p));
                    if auth_literal(&r.auth) || pairs_literal(&r.headers) || pairs_literal(&r.params) || userinfo { out.push(name); }
                }
                Item::Folder(f) => {
                    if auth_literal(&f.auth) || pairs_literal(&f.headers) { out.push(name.clone()); }
                    walk(&f.items, &name, out);
                }
            }
        }
    }
    let mut out = vec![];
    for c in collections {
        if auth_literal(&c.auth) || pairs_literal(&c.headers) { out.push(c.name.clone()); }
        walk(&c.items, &c.name, &mut out);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test] fn connection_strings_lose_their_password_only() {
        let cases = [("postgres://u:p@ss/w@db:5432/x", "postgres://u@db:5432/x"), ("mysql://h/db?user=u&password=hunter2&ssl=1", "mysql://h/db?user=u&password=&ssl=1"),
            ("host=h password='a b' user=u", "host=h password= user=u"), ("postgres://u@h/db", "postgres://u@h/db"), ("data/file.csv", "data/file.csv")];
        for (from, to) in cases {
            let mut v = Value::String(from.into());
            passwords(&mut v);
            assert_eq!(v, Value::String(to.into()));
        }
    }
}
