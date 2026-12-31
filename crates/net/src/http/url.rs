//! URL assembly: path variables, query params and lenient percent encoding.
use packet_core::*;

/// Characters kept as-is by the encoder besides ASCII alphanumerics.
const PATH_SAFE: &str = "-._~!$&'()*+,;=:@/%[]|^\\";
const QUERY_VALUE_SAFE: &str = "-._~!$'()*+,;=:@/?%[]{}|^\\`";

fn encode(s: &str, safe: &str, extra_unsafe: &str) -> String {
    let b = s.as_bytes();
    let mut out = String::with_capacity(s.len());
    for (i, &c) in b.iter().enumerate() {
        // A lone '%' must be escaped; an existing %XX stays.
        let keep = if c == b'%' {
            b.get(i + 1).is_some_and(u8::is_ascii_hexdigit) && b.get(i + 2).is_some_and(u8::is_ascii_hexdigit)
        } else {
            c.is_ascii_alphanumeric() || (safe.as_bytes().contains(&c) && !extra_unsafe.as_bytes().contains(&c))
        };
        if keep { out.push(c as char) } else { out += &format!("%{c:02X}") }
    }
    out
}

pub(crate) struct Target {
    pub url: url::Url,
    /// Origin-form to send verbatim when URL encoding is switched off.
    pub raw: Option<String>,
}

pub(crate) fn assemble(req: &Request, enc: bool) -> anyhow::Result<Target> {
    let mut s = req.url.trim().to_string();
    anyhow::ensure!(!s.is_empty(), "URL is empty");
    anyhow::ensure!(!s.contains(['\r', '\n', '\0']), "URL contains control characters");
    if !s.contains("://") { s = format!("http://{s}"); }
    if let Some(i) = s.find('#') { s.truncate(i); }
    let after = s.find("://").unwrap() + 3;
    let cut = s[after..].find(['/', '?']).map(|i| i + after).unwrap_or(s.len());
    let (origin, rest) = s.split_at(cut);
    let (path, inline_query) = match rest.split_once('?') { Some((p, q)) => (p, Some(q)), None => (rest, None) };

    let path = path.split('/').map(|seg| {
        let Some(name) = seg.strip_prefix(':') else { return if enc { encode(seg, PATH_SAFE, "") } else { seg.into() } };
        match req.path_vars.iter().find(|v| v.enabled && v.key == name) {
            Some(v) => if enc { encode(&v.value, PATH_SAFE, "/") } else { v.value.clone() },
            None => seg.to_string(),
        }
    }).collect::<Vec<_>>().join("/");

    let mut query: Vec<String> = vec![];
    if let Some(q) = inline_query.filter(|q| !q.is_empty()) {
        query.push(if enc { encode(q, &format!("{QUERY_VALUE_SAFE}&"), "") } else { q.into() });
    }
    for p in req.params.iter().filter(|p| p.enabled && !(p.key.is_empty() && p.value.is_empty())) {
        query.push(if enc {
            format!("{}={}", encode(&p.key, QUERY_VALUE_SAFE, "=&#"), encode(&p.value, QUERY_VALUE_SAFE, "&#"))
        } else {
            format!("{}={}", p.key, p.value)
        });
    }
    let path = if path.is_empty() { "/".to_string() } else { path };
    let mut raw = path.clone();
    if !query.is_empty() { raw = format!("{raw}?{}", query.join("&")); }
    let mut url = url::Url::parse(origin).map_err(|e| anyhow::anyhow!("invalid URL '{origin}': {e}"))?;
    anyhow::ensure!(matches!(url.scheme(), "http" | "https" | "ws" | "wss"), "unsupported URL scheme '{}'", url.scheme());
    anyhow::ensure!(url.host_str().is_some_and(|h| !h.is_empty()), "URL has no host");
    url.set_path(&path);
    url.set_query((!query.is_empty()).then(|| query.join("&")).as_deref());
    // Spaces would break the request line even with encoding off.
    let raw = (!enc).then(|| raw.replace(' ', "%20"));
    Ok(Target { url, raw })
}

/// Request-target for a URL that auth may have extended after `assemble`.
pub(crate) fn origin_form(url: &url::Url, before: Option<&str>, raw: Option<&str>) -> String {
    match raw {
        None => match url.query() { Some(q) => format!("{}?{q}", url.path()), None => url.path().to_string() },
        Some(raw) => {
            let added = url.query().unwrap_or_default();
            let added = added.strip_prefix(before.unwrap_or_default()).unwrap_or(added).trim_start_matches('&');
            if added.is_empty() { raw.to_string() }
            else { format!("{raw}{}{added}", if raw.contains('?') { '&' } else { '?' }) }
        }
    }
}
