use anyhow::{Result, anyhow, bail};
use packet_core::*;
use percent_encoding::{AsciiSet, CONTROLS, NON_ALPHANUMERIC, percent_decode_str, utf8_percent_encode};
use serde_json::{Map, Value};

pub const MAX_INPUT: usize = 64 << 20;
const MAX_NODES: usize = 2_000_000;

/// Parses JSON, falling back to YAML. YAML keys are stringified.
pub fn parse_doc(text: &str) -> Result<Value> {
    if text.len() > MAX_INPUT {
        bail!("input is larger than {} MiB", MAX_INPUT >> 20);
    }
    let t = text.trim_start_matches('\u{feff}');
    match serde_json::from_str::<Value>(t) {
        Ok(v) => Ok(v),
        Err(json_err) => {
            if t.trim_start().starts_with(['{', '[']) && t.len() > (4 << 20) {
                bail!("invalid JSON: {json_err}");
            }
            // The YAML parser recurses per nesting level of flow collections.
            if nesting_depth(t) > 128 {
                bail!("document is nested too deeply");
            }
            let y: serde_yaml_ng::Value = serde_yaml_ng::from_str(t).map_err(|e| anyhow!("not valid JSON ({json_err}) or YAML ({e})"))?;
            let mut budget = MAX_NODES;
            yaml_to_json(y, &mut budget)
        }
    }
}

fn yaml_to_json(v: serde_yaml_ng::Value, budget: &mut usize) -> Result<Value> {
    use serde_yaml_ng::Value as Y;
    *budget = budget.checked_sub(1).ok_or_else(|| anyhow!("document is too large"))?;
    Ok(match v {
        Y::Null => Value::Null,
        Y::Bool(b) => Value::Bool(b),
        Y::Number(n) => {
            if let Some(i) = n.as_i64() {
                i.into()
            } else if let Some(u) = n.as_u64() {
                u.into()
            } else {
                n.as_f64().and_then(serde_json::Number::from_f64).map_or(Value::Null, Value::Number)
            }
        }
        Y::String(s) => Value::String(s),
        Y::Sequence(s) => Value::Array(s.into_iter().map(|x| yaml_to_json(x, budget)).collect::<Result<_>>()?),
        Y::Mapping(m) => {
            let mut out = Map::new();
            for (k, x) in m {
                let k = match k {
                    Y::String(s) => s,
                    other => scalar(&yaml_to_json(other, budget)?),
                };
                out.insert(k, yaml_to_json(x, budget)?);
            }
            Value::Object(out)
        }
        // RAML `!include file` and friends: keep a visible marker.
        Y::Tagged(t) => Value::String(format!("{} {}", t.tag, scalar(&yaml_to_json(t.value, budget)?))),
    })
}

/// Maximum bracket nesting outside of quoted strings and `#` comments.
pub fn nesting_depth(s: &str) -> usize {
    let (mut depth, mut max) = (0usize, 0usize);
    let mut quote = None;
    let mut esc = false;
    let mut comment = false;
    let mut prev = ' ';
    for c in s.chars() {
        if comment {
            comment = c != '\n';
        } else if let Some(q) = quote {
            if esc {
                esc = false;
            } else if c == '\\' {
                esc = true;
            } else if c == q || c == '\n' {
                quote = None;
            }
        } else {
            match c {
                // apostrophes inside words are not string openers
                '"' => quote = Some(c),
                '\'' if !prev.is_alphanumeric() => quote = Some(c),
                '#' if prev.is_whitespace() => comment = true,
                '{' | '[' | '(' => {
                    depth += 1;
                    max = max.max(depth);
                }
                '}' | ']' | ')' => depth = depth.saturating_sub(1),
                _ => {}
            }
        }
        prev = c;
    }
    max
}

pub fn scalar(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}
pub fn s<'a>(v: &'a Value, key: &str) -> &'a str {
    v.get(key).and_then(Value::as_str).unwrap_or("")
}
pub fn st(v: &Value, key: &str) -> String {
    v.get(key).map(scalar).unwrap_or_default()
}
pub fn arr<'a>(v: &'a Value, key: &str) -> &'a [Value] {
    v.get(key).and_then(Value::as_array).map(Vec::as_slice).unwrap_or(&[])
}
pub fn obj<'a>(v: &'a Value, key: &str) -> impl Iterator<Item = (&'a String, &'a Value)> {
    v.get(key).and_then(Value::as_object).into_iter().flatten()
}
pub fn flag(v: &Value, key: &str) -> bool {
    v.get(key).and_then(Value::as_bool).unwrap_or(false)
}

pub fn pretty(v: &Value) -> String {
    serde_json::to_string_pretty(v).unwrap_or_default()
}
pub fn tab_json(v: &Value) -> String {
    use serde::Serialize;
    let mut out = Vec::new();
    let mut ser = serde_json::Serializer::with_formatter(&mut out, serde_json::ser::PrettyFormatter::with_indent(b"\t"));
    if v.serialize(&mut ser).is_err() {
        return String::new();
    }
    String::from_utf8(out).unwrap_or_default()
}

/// Splits `url?query#frag` into the URL without query and the raw (still encoded) query rows.
pub fn split_url(raw: &str) -> (String, Vec<KeyValue>) {
    let (no_frag, frag) = match raw.find('#') {
        // `{{#x}}` is not a fragment
        Some(i) if !raw[..i].ends_with('{') => (&raw[..i], &raw[i..]),
        _ => (raw, ""),
    };
    match no_frag.split_once('?') {
        None => (raw.to_owned(), vec![]),
        Some((base, q)) => (format!("{base}{frag}"), parse_pairs(q)),
    }
}
pub fn parse_pairs(q: &str) -> Vec<KeyValue> {
    q.split('&')
        .filter(|p| !p.is_empty())
        .map(|p| {
            let (k, v) = p.split_once('=').unwrap_or((p, ""));
            KeyValue::new(k, v)
        })
        .collect()
}
pub fn decode_form(s: &str) -> String {
    percent_decode_str(&s.replace('+', " ")).decode_utf8_lossy().into_owned()
}
const FORM: &AsciiSet = &NON_ALPHANUMERIC.remove(b'-').remove(b'.').remove(b'_').remove(b'*');
pub fn encode_form(s: &str) -> String {
    utf8_percent_encode(s, FORM).to_string().replace("%20", "+")
}
pub fn form_body(fields: &[KeyValue]) -> String {
    fields.iter().filter(|f| f.enabled).map(|f| format!("{}={}", encode_form(&f.key), encode_form(&f.value))).collect::<Vec<_>>().join("&")
}
// `%` is kept so that already-encoded input is not encoded twice.
const QUERY: &AsciiSet = &CONTROLS.add(b' ').add(b'"').add(b'#').add(b'<').add(b'>').add(b'&').add(b'=').add(b'\'').add(b'\\').add(b'^').add(b'`').add(b'{').add(b'|').add(b'}').add(b'+');
const PATH: &AsciiSet = &CONTROLS.add(b' ').add(b'"').add(b'<').add(b'>').add(b'\\').add(b'^').add(b'`').add(b'{').add(b'|').add(b'}').add(b'\'');

/// The URL a client would request: path variables substituted, params encoded and appended.
pub fn full_url(req: &Request) -> String {
    let (mut base, inline) = split_url(req.url.trim());
    let frag = base.find('#').map(|i| base.split_off(i));
    let authority_end = match base.find("://") {
        Some(i) => base[i + 3..].find('/').map(|j| i + 3 + j),
        None => base.find('/'),
    };
    if let Some(at) = authority_end {
        let path = base.split_off(at);
        let segs: Vec<String> = path
            .split('/')
            .map(|seg| {
                let v = seg.strip_prefix(':').and_then(|n| req.path_vars.iter().find(|p| p.enabled && p.key == n));
                match v {
                    Some(p) if !p.value.is_empty() => utf8_percent_encode(&p.value, PATH).to_string().replace('/', "%2F").replace('?', "%3F").replace('#', "%23"),
                    _ => utf8_percent_encode(seg, PATH).to_string(),
                }
            })
            .collect();
        base.push_str(&segs.join("/"));
    }
    let base = base.replace(' ', "%20").replace('\r', "%0D").replace('\n', "%0A");
    let rows: Vec<&KeyValue> = if req.params.is_empty() { inline.iter().collect() } else { req.params.iter().filter(|p| p.enabled && !(p.key.is_empty() && p.value.is_empty())).collect() };
    let q: Vec<String> = rows
        .iter()
        .map(|p| {
            let k = utf8_percent_encode(&p.key, QUERY);
            if p.value.is_empty() { k.to_string() } else { format!("{k}={}", utf8_percent_encode(&p.value, QUERY).to_string().replace("%3D", "=")) }
        })
        .collect();
    let mut out = base;
    if !q.is_empty() {
        out.push('?');
        out.push_str(&q.join("&"));
    }
    if let Some(f) = frag {
        out.push_str(&utf8_percent_encode(&f, CONTROLS).to_string());
    }
    out
}

pub fn header<'a>(headers: &'a [KeyValue], name: &str) -> Option<&'a str> {
    headers.iter().find(|h| h.enabled && h.key.eq_ignore_ascii_case(name)).map(|h| h.value.as_str())
}

pub fn lang_for_mime(mime: &str) -> RawLang {
    let m = mime.to_ascii_lowercase();
    if m.contains("json") { RawLang::Json }
    else if m.contains("html") { RawLang::Html }
    else if m.contains("xml") { RawLang::Xml }
    else if m.contains("javascript") { RawLang::Javascript }
    else { RawLang::Text }
}

/// Appends a request into nested folders, creating them as needed.
pub fn insert_at(items: &mut Vec<Item>, path: &[String], item: Item) {
    let Some((head, rest)) = path.split_first() else {
        items.push(item);
        return;
    };
    let pos = items.iter().position(|i| matches!(i, Item::Folder(f) if &f.name == head)).unwrap_or_else(|| {
        items.push(Item::Folder(Folder { name: head.clone(), ..Default::default() }));
        items.len() - 1
    });
    if let Item::Folder(f) = &mut items[pos] {
        insert_at(&mut f.items, rest, item);
    }
}
pub fn var(key: impl Into<String>, value: impl Into<String>) -> Variable {
    let value = value.into();
    Variable { key: key.into(), initial: value.clone(), value, ..Default::default() }
}
pub fn add_var(vars: &mut Vec<Variable>, key: &str, value: &str) {
    if !vars.iter().any(|v| v.key == key) {
        vars.push(var(key, value));
    }
}
