//! Removes credentials from anything an AI provider or MCP client gets to see.
use super::*;
use base64::{Engine as _, engine::general_purpose::STANDARD};
use regex::Regex;
use serde_json::Value;
use std::sync::LazyLock;

pub(crate) fn sensitive(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    ["password", "passwd", "secret", "token", "authorization", "cookie", "api-key", "api_key", "apikey", "accesskey", "access_key", "authkey", "private", "code_verifier", "session", "credential"].iter().any(|k| n.contains(k)) && !n.ends_with("_url") && !n.ends_with("_name")
}

/// Replaces literal credentials with `***` by field name; `{{variable}}` references stay readable.
pub(crate) fn mask(v: &mut Value) {
    match v {
        Value::Object(o) => {
            let api_key = o.get("type").and_then(Value::as_str) == Some("apikey");
            // Key/value rows name the secret in `key`.
            let row_secret = o.get("key").and_then(Value::as_str).is_some_and(sensitive);
            for (k, x) in o.iter_mut() {
                match x {
                    Value::String(s) if (sensitive(k) || (k == "value" && (row_secret || api_key))) && !s.is_empty() && !s.contains("{{") => *s = "***".into(),
                    _ => mask(x),
                }
            }
        }
        Value::Array(a) => a.iter_mut().for_each(mask),
        _ => {}
    }
}

/// Body text with credential-named JSON fields masked; other text is returned as is.
pub(crate) fn body(text: String) -> String {
    match serde_json::from_str::<Value>(&text) {
        Ok(mut v) if v.is_object() || v.is_array() => { mask(&mut v); v.to_string() }
        _ => text,
    }
}

pub(crate) struct Scrubber { known: Vec<String> }
impl Scrubber {
    pub fn new(e: &Engine, ws: &Workspace) -> Self {
        let mut raw: Vec<String> = ws.environments.iter().flat_map(|e| &e.variables).chain(&ws.globals).chain(ws.collections.iter().flat_map(|c| &c.variables))
            .filter(|v| v.secret || sensitive(&v.key)).flat_map(|v| [v.value.clone(), v.initial.clone()]).collect();
        if let Some(v) = e.vault.lock().as_ref() { raw.extend(v.secrets.iter().map(|s| s.value.clone())); }
        raw.extend(ws.cookies.iter().map(|c| c.value.clone()));
        raw.extend(e.client.jar.0.read().iter().map(|c| c.value.clone()));
        // Short values ("1", "true") would shred ordinary text.
        raw.retain(|s| s.len() >= 6 && !s.contains("{{"));
        let mut known = vec![];
        for s in raw {
            known.push(url::form_urlencoded::byte_serialize(s.as_bytes()).collect());
            known.push(STANDARD.encode(&s));
            known.push(s);
        }
        // Longest first, so a secret containing another is replaced whole.
        known.sort_by_key(|s| std::cmp::Reverse(s.len()));
        known.dedup();
        Self { known }
    }
    pub fn text(&self, s: &str) -> String {
        static SCHEME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\b(basic|bearer|digest|negotiate|ntlm)\s+[A-Za-z0-9+/=._~\-]{6,}").unwrap());
        static QUERY: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"([?&;]|^)([^=&\s?;"]{1,64})=([^&\s"';]+)"#).unwrap());
        static USERINFO: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(://[^/\s:@]*):([^/\s@]+)@").unwrap());
        let mut out = s.to_owned();
        for k in &self.known { if out.contains(k.as_str()) { out = out.replace(k.as_str(), "***"); } }
        out = SCHEME.replace_all(&out, "$1 ***").into_owned();
        out = USERINFO.replace_all(&out, "$1:***@").into_owned();
        out = QUERY.replace_all(&out, |c: &regex::Captures| if sensitive(&c[2]) && !c[3].contains("{{") { format!("{}{}=***", &c[1], &c[2]) } else { c[0].to_owned() }).into_owned();
        for hit in packet_convert::lint::scan_secrets(&out).into_iter().rev() { out.replace_range(hit.start..hit.end, "***"); }
        out
    }
    pub fn value(&self, v: &mut Value) {
        match v {
            Value::String(s) => *s = self.text(s),
            Value::Array(a) => a.iter_mut().for_each(|x| self.value(x)),
            Value::Object(o) => o.values_mut().for_each(|x| self.value(x)),
            _ => {}
        }
    }
}
