//! Asks GitHub whether a newer release exists. Nothing is downloaded or installed, and the request
//! carries nothing about the user. The caller decides when (setting or button).
use crate::Engine;
use packet_core::KeyValue;
use tokio_util::sync::CancellationToken;

pub const API: &str = "https://api.github.com";
const REPOSITORY: &str = "NgDotNet/packet";

#[derive(Clone, Debug, PartialEq)]
pub struct Release { pub version: String, /** release page */ pub url: String, pub notes: String }

/// Numbers, then `true` for a final release so that it sorts after its own pre-releases.
fn version(text: &str) -> Option<([u64; 4], bool)> {
    let text = text.trim().trim_start_matches(['v', 'V']);
    let text = text.split('+').next().unwrap_or_default();
    let (numbers, pre) = text.split_once('-').map_or((text, None), |(n, p)| (n, Some(p)));
    let mut out = [0; 4];
    for (i, part) in numbers.split('.').enumerate() {
        *out.get_mut(i)? = part.parse().ok()?;
    }
    Some((out, pre.is_none()))
}

/// The latest release if it is newer than `current`.
pub async fn check(engine: &Engine, current: &str) -> anyhow::Result<Option<Release>> { check_at(engine, API, current).await }

/// [`check`] against another API address, for tests.
pub async fn check_at(engine: &Engine, api: &str, current: &str) -> anyhow::Result<Option<Release>> {
    let now = version(current).ok_or_else(|| anyhow::anyhow!("unreadable version '{current}'"))?;
    let address = format!("{}/repos/{REPOSITORY}/releases/latest", api.trim_end_matches('/'));
    let headers = vec![KeyValue::new("User-Agent", "Packet"), KeyValue::new("Accept", "application/vnd.github+json")];
    let response = crate::fetch::get(engine, &address, headers, 1 << 20, CancellationToken::new()).await?;
    // No published release yet.
    if response.status == 404 { return Ok(None); }
    anyhow::ensure!(response.status == 200, "the update check failed: {} {}", response.status, response.reason);
    let body: serde_json::Value = serde_json::from_slice(&response.body).map_err(|_| anyhow::anyhow!("the update check returned something unexpected"))?;
    let tag = body["tag_name"].as_str().ok_or_else(|| anyhow::anyhow!("the update check returned no version"))?;
    if body["draft"].as_bool() == Some(true) || body["prerelease"].as_bool() == Some(true) { return Ok(None); }
    let Some(found) = version(tag).filter(|v| v.1 && *v > now) else { return Ok(None) };
    let url = body["html_url"].as_str().filter(|u| u.starts_with("https://github.com/")).map_or_else(|| format!("https://github.com/{REPOSITORY}/releases"), str::to_owned);
    let number = found.0;
    let mut name = format!("{}.{}.{}", number[0], number[1], number[2]);
    if number[3] > 0 { name = format!("{name}.{}", number[3]); }
    Ok(Some(Release { version: name, url, notes: body["body"].as_str().unwrap_or_default().chars().take(20_000).collect() }))
}

#[cfg(test)]
mod tests {
    use super::version;

    #[test]
    fn versions_compare_numerically() {
        let v = |s| version(s).unwrap();
        assert!(v("v0.10.0") > v("0.9.9") && v("1.0.0") > v("1.0.0-rc.1") && v("1.0.0+5") == v("v1.0") && v("0.1.1.1") > v("0.1.1"));
        assert!(version("nightly").is_none() && version("1.2.3.4.5").is_none());
    }
}
