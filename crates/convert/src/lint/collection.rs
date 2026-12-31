use super::{Finding, Severity, finding, scan_secrets};
use crate::util::split_url;
use packet_core::*;

struct Out(Vec<Finding>);
impl Out {
    fn add(&mut self, rule: &str, sev: Severity, message: impl Into<String>, path: &str) {
        if self.0.len() < 2000 {
            self.0.push(finding(rule, sev, message, path));
        }
    }
    fn secrets(&mut self, text: &str, what: &str, path: &str) {
        for h in scan_secrets(text) {
            self.add("secret", Severity::Error, format!("possible {} in {what}", h.rule), path);
        }
    }
    fn auth(&mut self, a: &Auth, path: &str) {
        let literal = |v: &str| !v.is_empty() && !v.contains("{{");
        let values: Vec<&str> = match a {
            Auth::Basic { password, .. } => vec![password],
            Auth::Bearer { token } => vec![token],
            Auth::ApiKey { value, .. } => vec![value],
            Auth::OAuth2 { config } => vec![&config.client_secret, &config.password, &config.token.access_token, &config.token.refresh_token],
            Auth::Digest { params } | Auth::OAuth1 { params } | Auth::Hawk { params } | Auth::AwsV4 { params } | Auth::Ntlm { params } | Auth::EdgeGrid { params } | Auth::Asap { params } | Auth::Jwt { params } => params
                .iter()
                .filter(|(k, _)| ["password", "secretkey", "consumersecret", "tokensecret", "authkey", "privatekey", "clientsecret", "secret", "sessiontoken"].contains(&k.to_ascii_lowercase().as_str()))
                .map(|x| x.1.as_str())
                .collect(),
            Auth::Inherit | Auth::None => vec![],
        };
        if values.iter().any(|v| literal(v)) {
            self.add("auth-literal-credential", Severity::Warning, "credential is stored in the collection; use a secret variable", path);
        }
    }
    fn scripts(&mut self, s: &Scripts, path: &str) {
        self.secrets(&s.pre_request, "pre-request script", path);
        self.secrets(&s.post_response, "post-response script", path);
    }
}

fn request(o: &mut Out, r: &Request) {
    let id = r.id.as_str();
    let (url, inline) = split_url(r.url.trim());
    if url.is_empty() {
        o.add("empty-url", Severity::Error, format!("`{}` has no URL", r.name), id);
    }
    let lower = url.to_ascii_lowercase();
    if let Some(rest) = lower.strip_prefix("http://") {
        let host = rest.split(['/', ':']).next().unwrap_or("");
        if !["localhost", "127.0.0.1", "[", "0.0.0.0"].contains(&host) && !host.starts_with('[') {
            o.add("plain-http", Severity::Warning, "request is sent without TLS", id);
        }
    }
    if r.settings.verify_tls == Some(false) {
        o.add("tls-verification-disabled", Severity::Warning, "certificate verification is off", id);
    }
    for p in r.params.iter().chain(&inline).filter(|p| p.enabled) {
        let k = p.key.to_ascii_lowercase();
        if ["password", "token", "access_token", "api_key", "apikey", "secret", "client_secret"].contains(&k.as_str()) && !p.value.is_empty() && !p.value.contains("{{") {
            o.add("secret-in-query", Severity::Warning, format!("`{}` is passed in the query string", p.key), id);
        }
        o.secrets(&format!("{}={}", p.key, p.value), "query parameter", id);
    }
    o.secrets(&url, "URL", id);
    for h in r.headers.iter().filter(|h| h.enabled) {
        o.secrets(&format!("{}: {}", h.key, h.value), "header", id);
    }
    match &r.body {
        Body::Raw { text, .. } => o.secrets(text, "body", id),
        Body::GraphQl { query, variables, .. } => {
            o.secrets(query, "body", id);
            o.secrets(variables, "variables", id);
        }
        Body::UrlEncoded { fields } => fields.iter().for_each(|f| o.secrets(&format!("{}={}", f.key, f.value), "form field", id)),
        Body::FormData { parts } => parts.iter().for_each(|f| o.secrets(&format!("{}={}", f.key, f.value), "form field", id)),
        _ => {}
    }
    for e in &r.examples {
        o.secrets(&e.body, "saved response", id);
        o.secrets(&e.request_body, "saved request", id);
        e.headers.iter().for_each(|h| o.secrets(&format!("{}: {}", h.key, h.value), "saved response header", id));
    }
    o.auth(&r.auth, id);
    o.scripts(&r.scripts, id);
    if r.docs.trim().is_empty() {
        o.add("missing-description", Severity::Hint, format!("`{}` has no description", r.name), id);
    }
}

/// Leaked secrets, missing tests/docs, plain http and similar.
pub fn collection(c: &Collection) -> Vec<Finding> {
    let mut o = Out(vec![]);
    if c.docs.trim().is_empty() {
        o.add("missing-description", Severity::Info, "the collection has no description", &c.id);
    }
    for v in &c.variables {
        if !v.secret {
            let value = if v.initial.is_empty() { &v.value } else { &v.initial };
            o.secrets(&format!("{}={value}", v.key), "non-secret variable", &c.id);
        }
    }
    o.auth(&c.auth, &c.id);
    o.scripts(&c.scripts, &c.id);
    fn walk(o: &mut Out, items: &[Item], tested: bool) {
        let mut names = std::collections::HashSet::new();
        for i in items {
            if !names.insert((i.name(), matches!(i, Item::Folder(_)))) {
                o.add("duplicate-name", Severity::Info, format!("more than one item is named `{}`", i.name()), i.id());
            }
            match i {
                Item::Folder(f) => {
                    o.auth(&f.auth, &f.id);
                    o.scripts(&f.scripts, &f.id);
                    if f.items.is_empty() {
                        o.add("empty-folder", Severity::Hint, format!("folder `{}` is empty", f.name), &f.id);
                    }
                    walk(o, &f.items, tested || f.scripts.post_response.contains("pm.test"));
                }
                Item::Request(r) => {
                    request(o, r);
                    let own = r.scripts.post_response.contains("pm.test") || r.scripts.post_response.contains("tests[");
                    if !tested && !own && matches!(r.protocol, Protocol::Http) {
                        o.add("missing-tests", Severity::Info, format!("`{}` has no tests", r.name), &r.id);
                    }
                }
            }
        }
    }
    walk(&mut o, &c.items, c.scripts.post_response.contains("pm.test"));
    o.0
}
