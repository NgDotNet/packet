//! Removes credentials from anything an AI provider or MCP client gets to see.
use super::*;
use base64::{Engine as _, engine::general_purpose::STANDARD};
use regex::Regex;
use serde_json::Value;
use std::sync::LazyLock;

pub fn sensitive(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    ["password", "passwd", "secret", "token", "authorization", "cookie", "api-key", "api_key", "apikey", "accesskey", "access_key", "authkey", "private", "code_verifier", "session", "credential"].iter().any(|k| n.contains(k)) && !n.ends_with("_url") && !n.ends_with("_name")
}

/// Numbers under names like `total_tokens` are counters, not credentials.
fn sensitive_number(name: &str) -> bool { sensitive(name) && !name.to_ascii_lowercase().ends_with("tokens") }

/// Replaces literal credentials with `***` by field name; `{{variable}}` references stay readable.
pub fn mask(v: &mut Value) {
    match v {
        Value::Object(o) => {
            let api_key = o.get("type").and_then(Value::as_str) == Some("apikey");
            // Key/value rows name the secret in `key`.
            let row_secret = o.get("key").and_then(Value::as_str).is_some_and(sensitive);
            for (k, x) in o.iter_mut() {
                match x {
                    Value::String(s) if (sensitive(k) || (k == "value" && (row_secret || api_key))) && !s.is_empty() && !s.contains("{{") => *s = "***".into(),
                    Value::Number(_) if sensitive_number(k) => *x = "***".into(),
                    Value::Array(a) if sensitive(k) => for item in a {
                        match item {
                            Value::String(s) if !s.is_empty() && !s.contains("{{") => *s = "***".into(),
                            Value::Number(_) if sensitive_number(k) => *item = "***".into(),
                            _ => mask(item),
                        }
                    },
                    _ => mask(x),
                }
            }
        }
        Value::Array(a) => a.iter_mut().for_each(mask),
        _ => {}
    }
}

/// Literal credentials found by field name: the values `mask` would hide.
fn literals(v: &Value, out: &mut Vec<String>) {
    match v {
        Value::Object(o) => {
            let row = o.get("type").and_then(Value::as_str) == Some("apikey") || o.get("key").and_then(Value::as_str).is_some_and(sensitive);
            for (k, x) in o {
                match x {
                    // Plain words such as "Bearer" or "Header" are settings and would shred ordinary text.
                    Value::String(s) if sensitive(k) || (k == "value" && row) => if s.len() >= 12 || s.chars().any(|c| !c.is_alphabetic()) { out.push(s.clone()) },
                    _ => literals(x, out),
                }
            }
        }
        Value::Array(a) => a.iter().for_each(|x| literals(x, out)),
        _ => {}
    }
}

/// Body text with credential-named JSON fields masked; other text is returned as is.
pub fn body(text: String) -> String {
    match serde_json::from_str::<Value>(&text) {
        Ok(mut v) if v.is_object() || v.is_array() => { mask(&mut v); v.to_string() }
        _ => text,
    }
}

/// Values of every variable marked secret (or named like a credential), wherever the workspace defines it.
pub(crate) fn secret_variables(ws: &Workspace) -> Vec<String> {
    fn items<'a>(list: &'a [Item], out: &mut Vec<&'a Variable>) {
        for i in list { match i { Item::Request(r) => out.extend(&r.variables), Item::Folder(f) => { out.extend(&f.variables); items(&f.items, out); } } }
    }
    let mut all: Vec<&Variable> = ws.environments.iter().flat_map(|e| &e.variables).chain(&ws.globals).collect();
    for c in &ws.collections {
        all.extend(c.variables.iter().chain(c.environments.iter().flat_map(|e| &e.variables)));
        items(&c.items, &mut all);
    }
    all.into_iter().filter(|v| v.secret || sensitive(&v.key)).flat_map(|v| [v.value.clone(), v.initial.clone()]).filter(|v| !v.is_empty()).collect()
}

pub struct Scrubber { known: Vec<String>, sends: Arc<send::State> }
impl Scrubber {
    pub fn new(e: &Engine, ws: &Workspace) -> Self {
        let mut raw = secret_variables(ws);
        // `.env` files exist to keep secrets out of collections.
        raw.extend(ws.dotenv.values().chain(ws.collection_dotenv.values().flat_map(|m| m.values())).cloned());
        raw.extend(e.state.seen());
        if let Some(v) = e.vault.lock().as_ref() { raw.extend(v.secrets.iter().map(|s| s.value.clone())); }
        raw.extend(ws.cookies.iter().map(|c| c.value.clone()));
        raw.extend(e.client.jar.0.read().iter().map(|c| c.value.clone()));
        // Credentials typed straight into requests, folders and collections.
        for c in &ws.collections { if let Ok(v) = serde_json::to_value(c) { literals(&v, &mut raw); } }
        let mut s = Self { known: vec![], sends: e.state.clone() };
        s.add(raw);
        s
    }
    /// Values a send produced: variables set by scripts and a refreshed OAuth2 token.
    pub(crate) fn add_result(&mut self, r: &SendResult) {
        let scopes = [&r.scopes.local, &r.scopes.data, &r.scopes.environment, &r.scopes.collection, &r.scopes.globals];
        let mut raw: Vec<String> = scopes.into_iter().flatten().filter(|(k, _)| sensitive(k)).map(|(_, v)| v.clone()).collect();
        raw.extend(self.sends.seen());
        if let Some(t) = &r.token { raw.extend([t.access_token.clone(), t.refresh_token.clone(), t.id_token.clone()]); }
        // The request as the scripts left it.
        if let Ok(v) = serde_json::to_value(&r.request) { literals(&v, &mut raw); }
        self.add(raw);
    }
    fn add(&mut self, mut raw: Vec<String>) {
        // Short values ("1", "true") would shred ordinary text.
        raw.retain(|s| s.len() >= 6 && !s.contains("{{"));
        let known = &mut self.known;
        for s in raw {
            // As it appears inside JSON text.
            let quoted = Value::from(s.as_str()).to_string();
            known.push(quoted[1..quoted.len() - 1].to_owned());
            known.push(url::form_urlencoded::byte_serialize(s.as_bytes()).collect());
            known.push(STANDARD.encode(&s));
            known.push(s);
        }
        // Longest first, so a secret containing another is replaced whole.
        known.sort_by(|a: &String, b| b.len().cmp(&a.len()).then_with(|| a.cmp(b)));
        known.dedup();
    }
    /// Hides the user's own stored secrets only.
    pub fn known(&self, s: &str) -> String {
        let mut out = s.to_owned();
        for k in &self.known { if out.contains(k.as_str()) { out = out.replace(k.as_str(), "***"); } }
        out
    }
    pub fn text(&self, s: &str) -> String {
        static SCHEME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\b(basic|bearer|digest|negotiate|ntlm)\s+[A-Za-z0-9+/=._~\-]{6,}").unwrap());
        static QUERY: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"([?&;]|^)([^=&\s?;"]{1,64})=([^&\s"';]+)"#).unwrap());
        static USERINFO: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(://[^/\s:@]*):([^/\s@]+)@").unwrap());
        // `"name": "value"` in JSON-like text, and the same one level deeper inside a JSON string.
        static PAIR: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"("([^"\\]{1,64})"\s*:\s*)("(?:[^"\\]|\\.)*"?|-?\d[\d.]*)"#).unwrap());
        static ESCAPED: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"(\\"([^"\\]{1,64})\\"\s*:\s*)(\\"(?:[^"\\]|\\\\\\"|\\\\[^"]|\\[^"\\])*(?:\\")?|-?\d[\d.]*)"#).unwrap());
        static XML: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(<([\w:.\-]{1,64})(?:\s[^<>]*)?>)([^<]+)").unwrap());
        let mut out = self.known(s);
        for (re, quote) in [(&*PAIR, "\""), (&*ESCAPED, "\\\"")] {
            out = re.replace_all(&out, |c: &regex::Captures| {
                let hide = if c[3].starts_with(quote) { sensitive(&c[2]) && c[3].len() > 2 * quote.len() && !c[3].contains("{{") } else { sensitive_number(&c[2]) };
                if hide { format!("{}{quote}***{quote}", &c[1]) } else { c[0].to_owned() }
            }).into_owned();
        }
        out = XML.replace_all(&out, |c: &regex::Captures| if sensitive(&c[2]) && !c[3].trim().is_empty() && !c[3].contains("{{") { format!("{}***", &c[1]) } else { c[0].to_owned() }).into_owned();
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
