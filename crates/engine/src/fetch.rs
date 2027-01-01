//! Downloading a document to import, and checking a linked specification for changes.
use crate::Engine;
use anyhow::{Context, bail};
use packet_core::*;
use std::path::Path;
use tokio_util::sync::CancellationToken;
use url::Url;

pub const LIMIT: u64 = 32 << 20;
const TIMEOUT_MS: u64 = 60_000;

/// A GET with the user's network settings but no cookies and no stored authentication.
pub(crate) async fn get(engine: &Engine, address: &str, headers: Vec<KeyValue>, limit: u64, cancel: CancellationToken) -> anyhow::Result<Response> {
    let mut engine = engine.with_fresh_jar();
    let mut settings = (*engine.client.settings).clone();
    settings.send_request_id = false;
    settings.send_no_cache = false;
    engine.client.settings = settings.into();
    let request = Request { url: address.to_owned(), headers, ..Default::default() };
    let limits = RequestSettings { disable_cookies: Some(true), follow_redirects: Some(true), timeout_ms: Some(TIMEOUT_MS), max_response_bytes: Some(limit), ..Default::default() };
    let response = engine.client.send(&request, &Auth::None, &limits, cancel).await.map_err(|e| anyhow::anyhow!("cannot download: {}", crate::git::mask(&format!("{e:#}"))))?;
    if response.truncated { bail!("the document is larger than {} MiB", limit >> 20); }
    Ok(response)
}

/// Web pages that show a file, turned into the address of the file itself.
fn raw_address(mut url: Url) -> Url {
    let host = url.host_str().unwrap_or_default().to_owned();
    let path = url.path().to_owned();
    let parts: Vec<&str> = path.trim_start_matches('/').split('/').collect();
    if (host == "github.com" || host == "www.github.com") && parts.len() > 4 && parts[2] == "blob" {
        let _ = url.set_host(Some("raw.githubusercontent.com"));
        url.set_path(&format!("{}/{}/{}", parts[0], parts[1], parts[3..].join("/")));
        url.set_query(None);
    } else if host == "gist.github.com" && parts.len() == 2 {
        url.set_path(&format!("{path}/raw"));
    } else if path.contains("/-/blob/") {
        url.set_path(&path.replacen("/-/blob/", "/-/raw/", 1));
        url.set_query(None);
    }
    url
}

fn file_name(response: &Response, address: &Url) -> String {
    let clean = |s: &str| {
        let s: String = s.chars().filter(|c| !c.is_control() && !"/\\:*?\"<>|".contains(*c)).take(120).collect();
        s.trim_matches(['.', ' ']).to_owned()
    };
    let disposition = response.header("content-disposition").and_then(|d| d.split(';').find_map(|p| p.trim().strip_prefix("filename=")));
    let mut name = disposition.map(|n| clean(n.trim_matches('"'))).unwrap_or_default();
    if name.is_empty() {
        let last = address.path_segments().and_then(|s| s.rev().find(|p| !p.is_empty()).map(str::to_owned)).unwrap_or_default();
        name = clean(&percent_decode(&last));
    }
    if name.is_empty() { name = clean(address.host_str().unwrap_or("download")); }
    let known = ["json", "yaml", "yml", "har", "graphql", "gql", "raml", "proto", "wsdl", "xml", "http", "rest", "zip"];
    if !name.rsplit_once('.').is_some_and(|(_, e)| known.contains(&e.to_ascii_lowercase().as_str())) {
        let kind = response.header("content-type").unwrap_or_default().to_ascii_lowercase();
        let ext = if kind.contains("json") || response.body.first() == Some(&b'{') { "json" } else if kind.contains("yaml") { "yaml" } else if kind.contains("xml") { "xml" } else { "" };
        if !ext.is_empty() { name = format!("{name}.{ext}"); }
    }
    name
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let (mut out, mut i) = (vec![], 0);
    while i < b.len() {
        let hex = (b[i] == b'%').then(|| s.get(i + 1..i + 3).and_then(|h| u8::from_str_radix(h, 16).ok())).flatten();
        match hex { Some(v) => { out.push(v); i += 3; } None => { out.push(b[i]); i += 1; } }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Fetches a document by http(s) address for import: `(file name, bytes)`.
pub async fn document(engine: &Engine, address: &str, cancel: CancellationToken) -> anyhow::Result<(String, Vec<u8>)> {
    let parsed = Url::parse(address.trim()).context("enter a full address starting with http:// or https://")?;
    if !matches!(parsed.scheme(), "http" | "https") { bail!("only http and https addresses can be imported"); }
    let response = get(engine, raw_address(parsed).as_str(), vec![], LIMIT, cancel).await?;
    if !(200..300).contains(&response.status) { bail!("the server answered {} {}", response.status, response.reason); }
    if response.header("content-type").is_some_and(|t| t.to_ascii_lowercase().contains("text/html")) {
        bail!("the address returned a web page, not a document; use the link to the raw file");
    }
    let last = Url::parse(&response.sent.url).context("invalid address")?;
    Ok((file_name(&response, &last), response.body))
}

/// Whether the linked document should be checked again. `poll_minutes == 0` means only on request.
pub fn due(link: &SpecLink, last_check_ms: Option<i64>, now_ms: i64) -> bool {
    link.poll_minutes > 0 && !link.source.is_empty() && last_check_ms.is_none_or(|t| now_ms.saturating_sub(t) >= i64::from(link.poll_minutes) * 60_000 || now_ms < t)
}

/// Reads the linked document (address or file, relative paths against `base`) and returns its text if it
/// differs from the one last applied.
pub async fn changed_spec(engine: &Engine, link: &SpecLink, base: &Path, cancel: CancellationToken) -> anyhow::Result<Option<String>> {
    let source = link.source.trim();
    anyhow::ensure!(!source.is_empty(), "no specification is linked");
    let lower = source.to_ascii_lowercase();
    let bytes = if lower.starts_with("http://") || lower.starts_with("https://") {
        document(engine, source, cancel).await?.1
    } else {
        let path = base.join(source);
        let meta = tokio::fs::metadata(&path).await.with_context(|| format!("cannot read {}", path.display()))?;
        anyhow::ensure!(meta.is_file() && meta.len() <= LIMIT, "{} is not a file of at most {} MiB", path.display(), LIMIT >> 20);
        tokio::fs::read(&path).await.with_context(|| format!("cannot read {}", path.display()))?
    };
    let text = String::from_utf8(bytes).map_err(|_| anyhow::anyhow!("the document is not UTF-8 text"))?;
    Ok((packet_convert::sync::hash(&text) != link.applied_hash).then_some(text))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn web_links_become_raw() {
        let raw = |u: &str| raw_address(Url::parse(u).unwrap()).to_string();
        assert_eq!(raw("https://github.com/o/r/blob/main/api/open%20api.yaml?plain=1"), "https://raw.githubusercontent.com/o/r/main/api/open%20api.yaml");
        assert_eq!(raw("https://gitlab.example.com/g/s/r/-/blob/v1/spec.json"), "https://gitlab.example.com/g/s/r/-/raw/v1/spec.json");
        assert_eq!(raw("https://gist.github.com/u/abc"), "https://gist.github.com/u/abc/raw");
        assert_eq!(raw("https://github.com/o/r/issues/1"), "https://github.com/o/r/issues/1");
    }

    #[test]
    fn polling_schedule() {
        let link = SpecLink { source: "x".into(), poll_minutes: 5, ..Default::default() };
        assert!(due(&link, None, 0) && due(&link, Some(0), 300_000) && !due(&link, Some(0), 299_999));
        assert!(!due(&SpecLink { poll_minutes: 0, ..link }, None, 0));
    }
}
