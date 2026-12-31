//! Shared timeout, credential scrubbing and read-statement checks for database sources.
use std::time::Duration;

pub(crate) fn timeout(ms: u64) -> Duration {
    let ms = if ms == 0 { crate::Query::default().timeout_ms } else { ms };
    Duration::from_millis(ms.min(86_400_000))
}

pub(crate) fn timed_out(limit: Duration) -> anyhow::Error {
    anyhow::anyhow!("query timed out after {} ms", limit.as_millis())
}

/// Strings that must not appear in an error for this connection URL.
pub(crate) fn secrets(url: &str) -> Vec<String> {
    let mut out = vec![url.to_string()];
    if let Ok(u) = url::Url::parse(url) {
        for raw in [u.password(), Some(u.username())].into_iter().flatten() {
            out.push(raw.to_string());
            out.push(percent_encoding::percent_decode_str(raw).decode_utf8_lossy().into_owned());
        }
        out.extend(u.query_pairs().filter(|(k, _)| k == "password" || k == "user").map(|(_, v)| v.into_owned()));
    }
    out.retain(|s| !s.is_empty());
    out.sort_by_key(|s| std::cmp::Reverse(s.len()));
    out
}

pub(crate) fn scrub(e: impl Into<anyhow::Error>, secrets: &[String]) -> anyhow::Error {
    let mut msg = format!("{:#}", e.into());
    for s in secrets {
        msg = msg.replace(s.as_str(), "***");
    }
    anyhow::anyhow!(msg)
}

/// Second layer behind the server's READ ONLY transaction: some statements (COPY TO PROGRAM,
/// SET, COMMIT) are not stopped by it.
pub(crate) fn require_read_statement(sql: &str) -> anyhow::Result<()> {
    let mut s = sql;
    loop {
        s = s.trim_start_matches(|c: char| c.is_whitespace() || c == '(');
        if let Some(r) = s.strip_prefix("--").or_else(|| s.strip_prefix('#')) {
            s = r.split_once('\n').map_or("", |x| x.1);
        } else if let Some(r) = s.strip_prefix("/*") {
            s = r.split_once("*/").map_or("", |x| x.1);
        } else {
            break;
        }
    }
    let words: Vec<String> = sql
        .split(|c: char| !(c.is_alphanumeric() || c == '_'))
        .filter(|w| !w.is_empty())
        .map(str::to_ascii_lowercase)
        .collect();
    let first: String = s.chars().take_while(char::is_ascii_alphabetic).collect::<String>().to_ascii_lowercase();
    let allowed = ["select", "with", "values", "table", "show", "explain", "describe", "desc"];
    let writes_file = words.windows(2).any(|w| w[0] == "into" && (w[1] == "outfile" || w[1] == "dumpfile"));
    if !allowed.contains(&first.as_str()) || writes_file {
        anyhow::bail!("only read statements are allowed; enable mutations to run this");
    }
    Ok(())
}

#[cfg(test)]
#[path = "guard_tests.rs"]
mod tests;
