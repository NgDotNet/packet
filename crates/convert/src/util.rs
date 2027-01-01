use anyhow::{Result, anyhow, bail};
use packet_core::*;
use percent_encoding::{AsciiSet, CONTROLS, NON_ALPHANUMERIC, percent_decode_str, utf8_percent_encode};
use serde::de::{DeserializeSeed, EnumAccess, MapAccess, SeqAccess, VariantAccess, Visitor};
use serde_json::{Map, Value};

pub const MAX_INPUT: usize = 64 << 20;
const MAX_YAML_BYTES: usize = 160 << 20;
/// Rough cost of a value besides its text.
const NODE_BYTES: usize = 64;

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
            // Aliases are expanded while reading, so the budget is spent as values arrive, not afterwards.
            let mut left = MAX_YAML_BYTES;
            Budgeted(&mut left)
                .deserialize(serde_yaml_ng::Deserializer::from_str(t))
                .map_err(|e| anyhow!("not valid JSON ({json_err}) or YAML ({e})"))
        }
    }
}

/// Builds a JSON value, charging every node and string against the remaining bytes.
struct Budgeted<'a>(&'a mut usize);

impl Budgeted<'_> {
    fn charge<E: serde::de::Error>(&mut self, bytes: usize) -> Result<(), E> {
        *self.0 = self.0.checked_sub(bytes.saturating_add(NODE_BYTES)).ok_or_else(|| E::custom("document is too large once aliases are expanded"))?;
        Ok(())
    }
}

impl<'de> DeserializeSeed<'de> for Budgeted<'_> {
    type Value = Value;
    fn deserialize<D: serde::Deserializer<'de>>(self, d: D) -> Result<Value, D::Error> {
        d.deserialize_any(self)
    }
}

macro_rules! plain {
    ($($visit:ident: $t:ty),*) => { $(fn $visit<E: serde::de::Error>(mut self, v: $t) -> Result<Value, E> { self.charge(0)?; Ok(v.into()) })* };
}

impl<'de> Visitor<'de> for Budgeted<'_> {
    type Value = Value;
    fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("a YAML value")
    }
    plain!(visit_bool: bool, visit_i64: i64, visit_u64: u64, visit_f64: f64);
    fn visit_str<E: serde::de::Error>(mut self, v: &str) -> Result<Value, E> {
        self.charge(v.len())?;
        Ok(v.into())
    }
    fn visit_unit<E: serde::de::Error>(mut self) -> Result<Value, E> {
        self.charge(0)?;
        Ok(Value::Null)
    }
    fn visit_none<E: serde::de::Error>(self) -> Result<Value, E> {
        self.visit_unit()
    }
    fn visit_some<D: serde::Deserializer<'de>>(self, d: D) -> Result<Value, D::Error> {
        self.deserialize(d)
    }
    fn visit_seq<A: SeqAccess<'de>>(mut self, mut seq: A) -> Result<Value, A::Error> {
        self.charge(0)?;
        let mut out = vec![];
        while let Some(v) = seq.next_element_seed(Budgeted(self.0))? {
            out.push(v);
        }
        Ok(Value::Array(out))
    }
    fn visit_map<A: MapAccess<'de>>(mut self, mut map: A) -> Result<Value, A::Error> {
        self.charge(0)?;
        let mut out = Map::new();
        while let Some(k) = map.next_key_seed(Budgeted(self.0))? {
            let k = match k {
                Value::String(s) => s,
                other => scalar(&other),
            };
            let v = map.next_value_seed(Budgeted(self.0))?;
            if out.contains_key(&k) {
                return Err(serde::de::Error::custom(format!("duplicate key `{k}`")));
            }
            out.insert(k, v);
        }
        Ok(Value::Object(out))
    }
    // RAML `!include file` and friends: keep a visible marker.
    fn visit_enum<A: EnumAccess<'de>>(self, data: A) -> Result<Value, A::Error> {
        let (tag, contents) = data.variant::<String>()?;
        let value = contents.newtype_variant_seed(Budgeted(self.0))?;
        Ok(Value::String(format!("!{} {}", tag.trim_start_matches('!'), scalar(&value))))
    }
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

/// Approximate size of a value; stops counting once it is past `limit`.
pub fn weight(v: &Value, limit: usize) -> usize {
    fn go(v: &Value, limit: usize, total: &mut usize) {
        *total = total.saturating_add(32);
        match v {
            Value::String(s) => *total = total.saturating_add(s.len()),
            Value::Array(a) => a.iter().for_each(|x| if *total <= limit { go(x, limit, total) }),
            Value::Object(o) => o.iter().for_each(|(k, x)| if *total <= limit {
                *total = total.saturating_add(k.len());
                go(x, limit, total);
            }),
            _ => {}
        }
    }
    let mut total = 0;
    go(v, limit, &mut total);
    total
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
