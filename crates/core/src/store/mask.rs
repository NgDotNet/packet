//! Removing known secret values from a history entry, in the forms a request or response carries them.
use base64::{Engine, engine::general_purpose::{STANDARD, STANDARD_NO_PAD, URL_SAFE, URL_SAFE_NO_PAD}};
use percent_encoding::{NON_ALPHANUMERIC, utf8_percent_encode};
use regex::Regex;
use serde_json::Value;
use std::sync::LazyLock;
use crate::model::HistoryEntry;

const MASK: &str = "***";
/// Fields whose text is structure; replacing inside them would make the entry unreadable.
const FIXED: [&str; 8] = ["id", "mode", "type", "protocol", "lang", "placement", "grant", "version"];

fn forms(secret: &str) -> Vec<String> {
    let component = utf8_percent_encode(secret, NON_ALPHANUMERIC).to_string();
    let mut url = String::new();
    // Keeps the characters URLs usually leave alone.
    for b in secret.bytes() {
        if b.is_ascii_alphanumeric() || b"-._~".contains(&b) { url.push(b as char); } else { url.push_str(&format!("%{b:02X}")); }
    }
    let quoted = serde_json::to_string(secret).unwrap_or_default();
    let mut out = vec![secret.to_owned(), url.replace("%20", "+"), url, component, quoted.get(1..quoted.len().saturating_sub(1)).unwrap_or_default().to_owned()];
    out.extend([&STANDARD, &STANDARD_NO_PAD, &URL_SAFE, &URL_SAFE_NO_PAD].map(|e| e.encode(secret)));
    let lower: Vec<String> = out.iter().filter(|f| f.contains('%')).map(|f| {
        static HEX: LazyLock<Regex> = LazyLock::new(|| Regex::new("%[0-9A-F]{2}").unwrap());
        HEX.replace_all(f, |c: &regex::Captures| c[0].to_lowercase()).into_owned()
    }).collect();
    out.extend(lower);
    out
}

struct Mask { secrets: Vec<String>, forms: Vec<String> }

impl Mask {
    fn text(&self, s: &str) -> String {
        static BASE64: LazyLock<Regex> = LazyLock::new(|| Regex::new("[A-Za-z0-9+/_-]{8,}={0,2}").unwrap());
        let mut out = s.to_owned();
        for f in &self.forms { if out.contains(f.as_str()) { out = out.replace(f.as_str(), MASK); } }
        // A secret inside something encoded with it, such as `Basic base64(user:password)`.
        BASE64.replace_all(&out, |c: &regex::Captures| {
            let run = c[0].trim_end_matches('=');
            let hidden = [&STANDARD_NO_PAD, &URL_SAFE_NO_PAD].iter().filter_map(|e| e.decode(run).ok())
                .any(|d| self.secrets.iter().any(|s| d.windows(s.len()).any(|w| w == s.as_bytes())));
            if hidden { MASK.into() } else { c[0].to_owned() }
        }).into_owned()
    }
    fn value(&self, v: &mut Value) {
        match v {
            Value::String(s) => *s = self.text(s),
            Value::Array(a) => a.iter_mut().for_each(|x| self.value(x)),
            Value::Object(o) => for (k, x) in o { if !(x.is_string() && FIXED.contains(&k.as_str())) { self.value(x); } },
            _ => {}
        }
    }
}

pub fn entry(mut h: HistoryEntry, mut secrets: Vec<String>) -> anyhow::Result<Value> {
    secrets.retain(|s| s.chars().count() >= 4);
    // Longest first, so that a secret containing another is replaced whole.
    secrets.sort_by_key(|s| std::cmp::Reverse(s.len()));
    secrets.dedup();
    if secrets.is_empty() { return Ok(serde_json::to_value(h)?); }
    let mask = Mask { forms: secrets.iter().flat_map(|s| forms(s)).collect(), secrets };
    // The body is stored encoded, so it is masked before that.
    let body = h.response.as_mut().map(|r| std::mem::take(&mut r.body));
    let mut v = serde_json::to_value(h)?;
    mask.value(&mut v);
    if let Some(body) = body && let Some(r) = v.get_mut("response") {
        let body = match String::from_utf8(body) {
            Ok(text) => mask.text(&text).into_bytes(),
            // Compressed or binary content that holds a value is not kept at all.
            Err(e) => {
                let bytes = e.into_bytes();
                if mask.forms.iter().any(|f| bytes.windows(f.len()).any(|w| w == f.as_bytes())) { MASK.into() } else { bytes }
            }
        };
        r["body"] = Value::String(STANDARD.encode(body));
    }
    Ok(v)
}
