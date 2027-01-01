//! A small YAML writer with fixed choices (literal blocks, conservative plain scalars), so any string survives.
use serde_json::Value;

/// `load(dump(v)) == v`, checked before the text is handed out.
pub fn dump_checked(v: &Value) -> anyhow::Result<String> {
    for quote_all in [false, true] {
        let text = emit(v, quote_all);
        if load(&text).is_ok_and(|back| &back == v) { return Ok(text); }
    }
    anyhow::bail!("a value cannot be written as YAML without loss")
}

pub fn dump(v: &Value) -> String { emit(v, false) }

pub fn load(text: &str) -> anyhow::Result<Value> { Ok(serde_yaml_ng::from_str(text.strip_prefix('\u{feff}').unwrap_or(text))?) }

fn emit(v: &Value, quote_all: bool) -> String {
    let mut out = String::new();
    match v {
        Value::Object(m) if !m.is_empty() => map(&mut out, m, 0, false, quote_all),
        Value::Array(a) if !a.is_empty() => seq(&mut out, a, 0, false, quote_all),
        _ => scalar(&mut out, v, 0, quote_all),
    }
    out
}

fn pad(out: &mut String, n: usize) { out.extend(std::iter::repeat_n(' ', n)); }

/// `inline`: the first line continues after a `- `.
fn map(out: &mut String, m: &serde_json::Map<String, Value>, indent: usize, inline: bool, q: bool) {
    for (i, (k, v)) in m.iter().enumerate() {
        if !(inline && i == 0) { pad(out, indent); }
        let key = if !q && plain(k) { k.clone() } else { quoted(k) };
        // Implicit keys are limited to 1024 characters.
        if key.len() > 900 {
            out.push_str("? "); out.push_str(&key); out.push('\n'); pad(out, indent);
        } else {
            out.push_str(&key);
        }
        out.push(':');
        match v {
            Value::Object(x) if !x.is_empty() => { out.push('\n'); map(out, x, indent + 2, false, q); }
            Value::Array(x) if !x.is_empty() => { out.push('\n'); seq(out, x, indent + 2, false, q); }
            _ => { out.push(' '); scalar(out, v, indent, q); }
        }
    }
}

fn seq(out: &mut String, a: &[Value], indent: usize, inline: bool, q: bool) {
    for (i, v) in a.iter().enumerate() {
        if !(inline && i == 0) { pad(out, indent); }
        out.push_str("- ");
        match v {
            Value::Object(x) if !x.is_empty() => map(out, x, indent + 2, true, q),
            Value::Array(x) if !x.is_empty() => seq(out, x, indent + 2, true, q),
            _ => scalar(out, v, indent, q),
        }
    }
}

/// Writes a value that fits after `key: ` and ends the line.
fn scalar(out: &mut String, v: &Value, indent: usize, q: bool) {
    match v {
        Value::Null => out.push_str("null"),
        Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        Value::Number(n) => out.push_str(&n.to_string()),
        Value::Object(_) => out.push_str("{}"),
        Value::Array(_) => out.push_str("[]"),
        Value::String(s) if !q && blockable(s) => return block(out, s, indent + 2),
        Value::String(s) if !q && plain(s) => out.push_str(s),
        Value::String(s) => out.push_str(&quoted(s)),
    }
    out.push('\n');
}

fn printable(c: char) -> bool { !matches!(c, '\0'..='\u{1f}' | '\u{7f}'..='\u{9f}' | '\u{2028}' | '\u{2029}' | '\u{feff}' | '\u{fffe}' | '\u{ffff}') }

fn plain(s: &str) -> bool {
    s.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_' || c == '/')
        && s.chars().all(printable) && !s.ends_with([' ', ':']) && !s.contains(": ") && !s.contains(" #")
        && !["null", "true", "false", "yes", "no", "on", "off", "y", "n"].iter().any(|w| s.eq_ignore_ascii_case(w))
}

fn quoted(s: &str) -> String {
    use std::fmt::Write;
    let mut o = String::with_capacity(s.len() + 2);
    o.push('"');
    for c in s.chars() {
        match c {
            '"' => o.push_str("\\\""),
            '\\' => o.push_str("\\\\"),
            '\n' => o.push_str("\\n"),
            '\r' => o.push_str("\\r"),
            '\t' => o.push_str("\\t"),
            c if !printable(c) => { let _ = write!(o, "\\u{:04x}", c as u32); }
            c => o.push(c),
        }
    }
    o.push('"');
    o
}

fn blockable(s: &str) -> bool {
    s.contains('\n') && s.chars().any(|c| c != '\n') && s.chars().all(|c| c == '\n' || c == '\t' || printable(c))
        && !s.starts_with('\t') && !s.trim_start_matches('\n').starts_with('\t')
}

fn block(out: &mut String, s: &str, indent: usize) {
    let body = s.trim_end_matches('\n');
    let trailing = s.len() - body.len();
    out.push('|');
    // Auto-detection of the indent fails when the text itself starts with a space or an empty line.
    if s.starts_with([' ', '\n']) { out.push('2'); }
    out.push_str(match trailing { 0 => "-", 1 => "", _ => "+" });
    out.push('\n');
    for line in body.split('\n') {
        if !line.is_empty() { pad(out, indent); out.push_str(line); }
        out.push('\n');
    }
    for _ in 1..trailing { out.push('\n'); }
}
