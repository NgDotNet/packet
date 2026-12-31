//! Leaked credential detection. Matches are reported by position only, never echoed.
use regex::Regex;
use std::sync::LazyLock;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SecretHit {
    pub rule: &'static str,
    /// Byte range of the secret within the scanned text.
    pub start: usize,
    pub end: usize,
}

static TOKENS: LazyLock<Vec<(&'static str, Regex)>> = LazyLock::new(|| {
    [
        ("aws-access-key-id", r"\b((?:AKIA|ASIA)[0-9A-Z]{16})\b"),
        ("github-token", r"\b(gh[pousr]_[A-Za-z0-9]{36,255}|github_pat_[A-Za-z0-9_]{60,255})\b"),
        ("gitlab-token", r"\b(glpat-[A-Za-z0-9_-]{20,})"),
        ("slack-token", r"\b(xox[abposr]-[A-Za-z0-9-]{10,})"),
        ("slack-webhook", r"(https://hooks\.slack\.com/services/T[A-Za-z0-9_]+/B[A-Za-z0-9_]+/[A-Za-z0-9_]+)"),
        ("stripe-secret-key", r"\b((?:sk|rk)_live_[A-Za-z0-9]{16,})\b"),
        ("google-api-key", r"\b(AIza[0-9A-Za-z_-]{35})"),
        ("anthropic-api-key", r"\b(sk-ant-[A-Za-z0-9_-]{20,})"),
        ("openai-api-key", r"\b(sk-(?:proj-|svcacct-)?[A-Za-z0-9_-]{32,})"),
        ("pmak-api-key", r"\b(PMAK-[0-9a-f]{24}-[0-9a-f]{34})\b"),
        ("npm-token", r"\b(npm_[A-Za-z0-9]{36})\b"),
        ("sendgrid-api-key", r"\b(SG\.[A-Za-z0-9_-]{22}\.[A-Za-z0-9_-]{43})"),
        ("twilio-api-key", r"\b(SK[0-9a-fA-F]{32})\b"),
        ("jwt", r"\b(eyJ[A-Za-z0-9_-]{8,}\.eyJ[A-Za-z0-9_-]{4,}\.[A-Za-z0-9_-]{8,})"),
        ("private-key", r"(-----BEGIN (?:[A-Z]+ )?PRIVATE KEY(?: BLOCK)?-----(?:[^-]*-----END (?:[A-Z]+ )?PRIVATE KEY(?: BLOCK)?-----)?)"),
    ]
    .into_iter()
    .map(|(n, p)| (n, Regex::new(p).expect("static regex")))
    .collect()
});

static ASSIGNMENT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?i)(?:password|passwd|secret|token|api[_-]?key|client[_-]?secret|access[_-]?key|authorization)["']?\s*[:=]\s*["']?(?:bearer\s+|basic\s+)?([A-Za-z0-9+/_.=~-]{16,})"#).expect("static regex")
});

fn entropy(s: &str) -> f64 {
    let mut n = [0usize; 256];
    s.bytes().for_each(|b| n[b as usize] += 1);
    let len = s.len() as f64;
    n.iter().filter(|c| **c > 0).map(|c| *c as f64 / len).map(|p| -p * p.log2()).sum()
}

/// Hits are sorted by position and do not overlap.
pub fn scan_secrets(text: &str) -> Vec<SecretHit> {
    let mut hits = vec![];
    for (rule, re) in TOKENS.iter() {
        hits.extend(re.captures_iter(text).take(200).filter_map(|c| c.get(1)).map(|m| SecretHit { rule, start: m.start(), end: m.end() }));
    }
    for m in ASSIGNMENT.captures_iter(text).take(200).filter_map(|c| c.get(1)) {
        let v = m.as_str();
        let mixed = v.bytes().any(|b| b.is_ascii_digit()) && v.bytes().any(|b| b.is_ascii_alphabetic());
        if mixed && entropy(v) >= 3.3 && !hits.iter().any(|h: &SecretHit| h.start < m.end() && m.start() < h.end) {
            hits.push(SecretHit { rule: "high-entropy-secret", start: m.start(), end: m.end() });
        }
    }
    hits.sort_by_key(|h| (h.start, std::cmp::Reverse(h.end)));
    let mut end = 0;
    hits.retain(|h| {
        let keep = h.start >= end;
        if keep {
            end = h.end;
        }
        keep
    });
    hits
}
