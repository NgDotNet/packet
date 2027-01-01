//! Removes secret values from text in every shape a request puts them on the wire: as typed, JSON escaped,
//! percent or form encoded, and inside base64 (including a `user:password` Basic pair).
use base64::{Engine as _, engine::general_purpose::{STANDARD, STANDARD_NO_PAD, URL_SAFE_NO_PAD}};

/// Short values ("1", "true") would shred ordinary text.
const MIN: usize = 4;

fn occurrences<'a>(text: &'a [u8], needle: &'a [u8]) -> impl Iterator<Item = usize> + 'a {
    let first = needle[0];
    (0..(text.len() + 1).saturating_sub(needle.len())).filter(move |&i| text[i] == first && &text[i..i + needle.len()] == needle)
}

/// Percent-decoded bytes, and for each one the span it came from.
fn decoded(s: &[u8], plus_is_space: bool) -> (Vec<u8>, Vec<(usize, usize)>) {
    let hex = |b: u8| (b as char).to_digit(16);
    let (mut out, mut spans) = (Vec::with_capacity(s.len()), Vec::with_capacity(s.len()));
    let mut i = 0;
    while i < s.len() {
        let pair = (s[i] == b'%' && i + 2 < s.len()).then(|| Some(hex(s[i + 1])? * 16 + hex(s[i + 2])?)).flatten();
        let (byte, len) = match pair { Some(v) => (v as u8, 3), None if s[i] == b'+' && plus_is_space => (b' ', 1), None => (s[i], 1) };
        out.push(byte);
        spans.push((i, i + len));
        i += len;
    }
    (out, spans)
}

pub(crate) fn redact(s: &str, secrets: &[String]) -> String {
    let secrets: Vec<&str> = secrets.iter().map(String::as_str).filter(|v| v.len() >= MIN).collect();
    if secrets.is_empty() || s.len() < MIN { return s.to_owned(); }
    let text = s.as_bytes();
    let mut hits: Vec<(usize, usize)> = vec![];
    let find = |needle: &str, hits: &mut Vec<(usize, usize)>| hits.extend(occurrences(text, needle.as_bytes()).map(|i| (i, i + needle.len())));
    for v in &secrets {
        find(v, &mut hits);
        let quoted = serde_json::Value::from(*v).to_string();
        let escaped = &quoted[1..quoted.len() - 1];
        if escaped != *v { find(escaped, &mut hits); }
        for encoded in [STANDARD.encode(v), STANDARD_NO_PAD.encode(v), URL_SAFE_NO_PAD.encode(v)] { find(&encoded, &mut hits); }
    }
    if s.contains(['%', '+']) {
        for plus_is_space in [false, true] {
            let (bytes, spans) = decoded(text, plus_is_space);
            for v in &secrets { hits.extend(occurrences(&bytes, v.as_bytes()).map(|i| (spans[i].0, spans[i + v.len() - 1].1))); }
        }
    }
    // Any base64 token that decodes to something holding a secret, such as `user:password`.
    let in_token = |b: u8| b.is_ascii_alphanumeric() || b"+/-_".contains(&b);
    let mut start = 0;
    while start < text.len() {
        if !in_token(text[start]) { start += 1; continue; }
        let end = start + text[start..].iter().position(|b| !in_token(*b)).unwrap_or(text.len() - start);
        let padded = end + text[end..].iter().take(2).take_while(|b| **b == b'=').count();
        if end - start >= 6 {
            let token = &s[start..end];
            let plain = STANDARD_NO_PAD.decode(token).or_else(|_| URL_SAFE_NO_PAD.decode(token));
            if plain.is_ok_and(|p| secrets.iter().any(|v| occurrences(&p, v.as_bytes()).next().is_some())) { hits.push((start, padded)); }
        }
        start = end.max(start + 1);
    }
    if hits.is_empty() { return s.to_owned(); }
    hits.sort_unstable();
    let mut out = String::with_capacity(s.len());
    let (mut copied, mut i) = (0, 0);
    while i < hits.len() {
        let (mut from, mut to) = hits[i];
        while i + 1 < hits.len() && hits[i + 1].0 <= to { i += 1; to = to.max(hits[i].1); }
        while !s.is_char_boundary(from) { from -= 1; }
        while !s.is_char_boundary(to) { to += 1; }
        out.push_str(&s[copied.min(from)..from]);
        out.push_str("***");
        copied = to;
        i += 1;
    }
    out.push_str(&s[copied..]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test] fn every_shape_of_a_secret_is_removed() {
        let secret = vec!["p@ss word&1\"é".to_owned()];
        let basic = STANDARD.encode("user:p@ss word&1\"é");
        for text in ["x p@ss word&1\"é y", "q=p%40ss+word%261%22%C3%A9&a=1", "/p@ss%20word&1%22%c3%a9", r#"{"k":"p@ss word&1\"é"}"#, &format!("Basic {basic}"), &STANDARD.encode(&secret[0])] {
            let out = redact(text, &secret);
            assert!(out.contains("***") && !out.contains("word") && !out.contains(&basic), "{text} -> {out}");
        }
        assert_eq!(redact("nothing here, aGVsbG8gd29ybGQ= é %zz +", &secret), "nothing here, aGVsbG8gd29ybGQ= é %zz +");
        assert_eq!(redact("abcabc", &["abc".to_owned()]), "abcabc");
    }
}
