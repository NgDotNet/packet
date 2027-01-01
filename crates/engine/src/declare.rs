//! Captures, assertions and response filters: what scripts are otherwise needed for.
//!
//! Expressions: `res.status`, `res.statusText`, `res.time` (ms), `res.size` (bytes), `res.headers.<name>`, `res.body`,
//! `res.body.<path>` (`a.b[0]["x.y"]`), `$…` (JSONPath) and `//…` (XPath 1.0, well-formed XML only).
//! Assertion values: the actual value's type decides the comparison. Numbers compare as numbers, booleans with
//! `true`/`false`, null with `null`, objects and arrays with JSON text. A quoted value (`"200"`) is always a string.
//! A missing value fails every comparison; test for it with `isUndefined`.
use anyhow::{Context, bail, ensure};
use jsonpath_rust::JsonPath;
use packet_core::{vars::Scopes, *};
use regex::{Regex, RegexBuilder};
use serde_json::{Value, json};
use uppsala::{NodeId, NodeKind, XPathEvaluator, XPathValue};

const SHOWN: usize = 200;
const MAX_XPATH_VISITS: usize = 2_000_000;
// Response bodies and imported expressions are untrusted: everything below is bounded.
const MAX_XML: usize = 4 << 20;
const MAX_JSON_QUERY: usize = 16 << 20;
const MAX_RESULT: usize = 4 << 20;
const MAX_ATTRIBUTES: usize = 1_000;
const MAX_REGEX: usize = 256 << 10;
const TIME_LIMIT: std::time::Duration = std::time::Duration::from_secs(5);

/// Runs `work` on its own thread and gives up after `TIME_LIMIT`; the size limits keep an abandoned one finite.
fn bounded<T: Send + 'static>(work: impl FnOnce() -> anyhow::Result<T> + Send + 'static) -> anyhow::Result<T> {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::Builder::new().name("packet-evaluate".into()).stack_size(8 << 20).spawn(move || { let _ = tx.send(work()); })?;
    rx.recv_timeout(TIME_LIMIT).map_err(|_| anyhow::anyhow!("evaluating the expression took too long or failed"))?
}

fn body_text(body: &[u8]) -> std::borrow::Cow<'_, str> { String::from_utf8_lossy(body.strip_prefix(b"\xef\xbb\xbf").unwrap_or(body)) }
fn json_body(body: &[u8]) -> anyhow::Result<Value> { serde_json::from_str(&body_text(body)).context("the response body is not valid JSON") }

/// `Ok(None)` = nothing there. Errors for unknown expressions and bodies that cannot be parsed.
pub fn value(expr: &str, r: &Response) -> anyhow::Result<Option<Value>> {
    let e = expr.trim();
    Ok(match e {
        "res.status" => Some(r.status.into()),
        "res.statusText" => Some(r.reason.clone().into()),
        "res.time" => Some((r.timings.total_ms.round() as i64).into()),
        "res.size" => Some(r.body.len().into()),
        "res.body" => Some(serde_json::from_str(&body_text(&r.body)).unwrap_or_else(|_| body_text(&r.body).into_owned().into())),
        _ => {
            if let Some(name) = e.strip_prefix("res.headers.") {
                let all: Vec<&str> = r.headers.iter().filter(|h| h.key.eq_ignore_ascii_case(name)).map(|h| h.value.as_str()).collect();
                (!all.is_empty()).then(|| all.join(", ").into())
            } else if let Some(path) = e.strip_prefix("res.body").filter(|p| p.starts_with(['.', '['])) {
                walk(&json_body(&r.body)?, path)?.cloned()
            } else if e.starts_with('$') {
                jsonpath(e, &r.body)?
            } else if is_xpath(e) {
                xpath(e, &body_text(&r.body))?
            } else {
                bail!("unknown expression '{e}'; use res.status, res.headers.<name>, res.body.<path>, $.json.path or //xpath")
            }
        }
    })
}

fn is_xpath(e: &str) -> bool { e.starts_with('/') || ["count(", "string(", "boolean(", "number(", "sum("].iter().any(|f| e.starts_with(f)) }

fn walk<'a>(mut v: &'a Value, path: &str) -> anyhow::Result<Option<&'a Value>> {
    let bad = || anyhow::anyhow!("malformed path 'res.body{path}'");
    let mut rest = path;
    while !rest.is_empty() {
        let (key, after) = if let Some(s) = rest.strip_prefix('.') {
            let end = s.find(['.', '[']).unwrap_or(s.len());
            ensure!(end > 0, bad());
            (&s[..end], &s[end..])
        } else {
            let s = rest.strip_prefix('[').ok_or_else(bad)?;
            match s.chars().next() {
                Some(q @ ('"' | '\'')) => {
                    let s = &s[1..];
                    let end = s.find(q).ok_or_else(bad)?;
                    (&s[..end], s[end + 1..].strip_prefix(']').ok_or_else(bad)?)
                }
                _ => {
                    let end = s.find(']').ok_or_else(bad)?;
                    (s[..end].trim(), &s[end + 1..])
                }
            }
        };
        let next = match v { Value::Object(o) => o.get(key), Value::Array(a) => key.parse::<usize>().ok().and_then(|i| a.get(i)), _ => None };
        let Some(next) = next else { return Ok(None) };
        (v, rest) = (next, after);
    }
    Ok(Some(v))
}

fn jsonpath(expr: &str, body: &[u8]) -> anyhow::Result<Option<Value>> {
    ensure!(body.len() <= MAX_JSON_QUERY, "the response is too large for JSONPath ({} MiB at most)", MAX_JSON_QUERY >> 20);
    ensure!(expr.len() <= 4096 && expr.matches("..").count() <= 3, "the JSONPath is too complex");
    check_patterns(expr)?;
    let (expr, body) = (expr.to_owned(), body.to_vec());
    bounded(move || {
        let v = json_body(&body)?;
        let found = v.query(&expr).map_err(|e| anyhow::anyhow!("invalid JSONPath '{expr}': {e}"))?;
        let mut size = Limited(MAX_RESULT);
        for x in &found { serde_json::to_writer(&mut size, x).map_err(|_| anyhow::anyhow!("the JSONPath result is too large"))?; }
        // A path that can match several places always gives a list, so its type does not depend on the data.
        let many = ["*", "..", "?", ":", ","].iter().any(|t| expr.contains(t));
        Ok(match found.len() { 0 => None, 1 if !many => Some(found[0].clone()), _ => Some(Value::Array(found.into_iter().cloned().collect())) })
    })
}

/// Counts down the bytes a result may take.
struct Limited(usize);
impl std::io::Write for Limited {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        self.0 = self.0.checked_sub(b.len()).ok_or_else(|| std::io::Error::other("too large"))?;
        Ok(b.len())
    }
    fn flush(&mut self) -> std::io::Result<()> { Ok(()) }
}

/// The library compiles `match`/`search` patterns with no limit, so each must be a literal that stays small.
fn check_patterns(expr: &str) -> anyhow::Result<()> {
    let call = Regex::new(r"\b(?:match|search)\s*\(").expect("static pattern");
    let argument = Regex::new(r#"^[^,()'"]*(?:\([^()]*\))?[^,()'"]*(?:\['(?:[^'\\]|\\.)*'\]|\["(?:[^"\\]|\\.)*"\]|[^,()'"])*,\s*(?:'((?:[^'\\]|\\.)*)'|"((?:[^"\\]|\\.)*)")\s*\)"#).expect("static pattern");
    for m in call.find_iter(expr) {
        let found = argument.captures(&expr[m.end()..]).context("match() and search() need a quoted pattern")?;
        let pattern = found.get(1).or_else(|| found.get(2)).map_or("", |p| p.as_str()).replace("\\\\", "\\");
        RegexBuilder::new(&pattern).size_limit(MAX_REGEX).build().map_err(|_| anyhow::anyhow!("the regular expression is invalid or too large"))?;
    }
    Ok(())
}

/// The parser is quadratic in the attributes of one element, so count them first.
fn check_attributes(text: &str) -> anyhow::Result<()> {
    let mut rest = text;
    while let Some(at) = rest.find('<') {
        rest = &rest[at..];
        if let Some((_, end)) = [("<!--", "-->"), ("<![CDATA[", "]]>")].into_iter().find(|(start, _)| rest.starts_with(start)) {
            rest = rest.find(end).map_or("", |i| &rest[i + end.len()..]);
            continue;
        }
        let (mut quote, mut count, mut end) = (None, 0, rest.len());
        for (i, b) in rest.bytes().enumerate().skip(1) {
            match (quote, b) {
                (Some(q), b) if b == q => quote = None,
                (Some(_), _) => {}
                (None, b'"' | b'\'') => quote = Some(b),
                (None, b'=') => count += 1,
                (None, b'>' | b'<') => { end = i; break; }
                _ => {}
            }
        }
        ensure!(count <= MAX_ATTRIBUTES, "the XML has too many attributes on one element");
        rest = &rest[end.max(1)..];
    }
    Ok(())
}

fn xpath(expr: &str, text: &str) -> anyhow::Result<Option<Value>> {
    ensure!(text.len() <= MAX_XML, "the response is too large for XPath ({} MiB at most)", MAX_XML >> 20);
    check_attributes(text)?;
    let (expr, text) = (expr.to_owned(), text.to_owned());
    bounded(move || evaluate_xpath(&expr, &text))
}

fn evaluate_xpath(expr: &str, text: &str) -> anyhow::Result<Option<Value>> {
    // Entity declarations can expand without bound, so documents that declare any are refused.
    let mut doc = uppsala::Parser::new().with_forbid_entities(true).parse(text).map_err(|e| anyhow::anyhow!("the response body is not well-formed XML: {e}"))?;
    doc.prepare_xpath();
    let found = XPathEvaluator::new().with_max_node_visits(MAX_XPATH_VISITS).evaluate(&doc, doc.root(), expr)
        .map_err(|e| anyhow::anyhow!("XPath '{expr}': {e}"))?;
    let mut left = MAX_RESULT;
    let mut node = |id: NodeId| -> anyhow::Result<Value> {
        let s: String = match doc.node_kind(id) {
            Some(NodeKind::Attribute(_, v)) => v.to_string(),
            Some(NodeKind::Element(_)) if doc.children_iter(id).any(|c| matches!(doc.node_kind(c), Some(NodeKind::Element(_)))) => doc.node_to_xml(id),
            _ => doc.text_content_deep(id),
        };
        left = left.checked_sub(s.len() + 1).context("the XPath result is too large")?;
        Ok(s.into())
    };
    Ok(match found {
        XPathValue::NodeSet(n) => match n.len() { 0 => None, 1 => Some(node(n[0])?), _ => Some(Value::Array(n.into_iter().map(node).collect::<anyhow::Result<_>>()?)) },
        XPathValue::Boolean(b) => Some(b.into()),
        XPathValue::Number(n) => Some(if n.fract() == 0.0 && n.abs() < 9e15 { json!(n as i64) } else { json!(n) }),
        XPathValue::String(s) => { ensure!(s.len() <= MAX_RESULT, "the XPath result is too large"); Some(s.into()) }
    })
}

/// The response viewer's filter box: JSONPath, XPath or a `res.body.…` path applied to a body.
/// An empty expression returns the body; no match gives an empty string.
pub fn filter(expr: &str, body: &[u8], content_type: &str) -> anyhow::Result<String> {
    let e = expr.trim();
    if e.is_empty() { return Ok(body_text(body).into_owned()); }
    let markup = content_type.contains("xml") || content_type.contains("html") || body_text(body).trim_start().starts_with('<');
    let found = if is_xpath(e) && (markup || !e.starts_with('$')) {
        xpath(e, &body_text(body))?
    } else if e.starts_with('$') {
        jsonpath(e, body)?
    } else {
        let path = e.strip_prefix("res.body").unwrap_or(e);
        let path = if path.is_empty() || path.starts_with(['.', '[']) { path.to_owned() } else { format!(".{path}") };
        walk(&json_body(body)?, &path)?.cloned()
    };
    Ok(match found {
        None => String::new(),
        Some(Value::String(s)) => s,
        Some(Value::Array(a)) if is_xpath(e) && a.iter().all(Value::is_string) => a.iter().filter_map(Value::as_str).collect::<Vec<_>>().join("\n"),
        Some(v) => serde_json::to_string_pretty(&v)?,
    })
}

fn text(v: &Value) -> String { match v { Value::String(s) => s.clone(), v => v.to_string() } }

/// Runs captures against a response. A capture that finds nothing warns and leaves the variable alone.
pub(crate) fn capture(captures: &[Capture], response: &Response, scopes: &mut Scopes) -> Vec<ConsoleEntry> {
    let mut warnings = vec![];
    for c in captures.iter().filter(|c| c.enabled && !c.name.trim().is_empty()) {
        let name = c.name.trim();
        match value(&scopes.resolve(&c.expr), response) {
            Ok(Some(v)) => {
                let map = match c.scope { CaptureScope::Local => &mut scopes.local, CaptureScope::Environment => &mut scopes.environment, CaptureScope::Collection => &mut scopes.collection, CaptureScope::Globals => &mut scopes.globals };
                map.insert(name.to_owned(), text(&v));
            }
            Ok(None) => warnings.push(ConsoleEntry::new(Level::Warn, format!("capture '{name}': nothing at {}", c.expr))),
            Err(e) => warnings.push(ConsoleEntry::new(Level::Warn, format!("capture '{name}': {e:#}"))),
        }
    }
    warnings
}

const UNARY: [&str; 12] = ["isEmpty", "isNotEmpty", "isNull", "isUndefined", "isDefined", "isTruthy", "isFalsy", "isJson", "isNumber", "isString", "isBoolean", "isArray"];

/// One `TestResult` per enabled assertion. `mask` hides known secrets in names and messages.
pub(crate) fn assert_all(asserts: &[Assertion], response: &Response, scopes: &Scopes, mask: &dyn Fn(&str) -> String) -> Vec<TestResult> {
    asserts.iter().filter(|a| a.enabled && !a.expr.trim().is_empty()).map(|a| {
        let unary = UNARY.contains(&a.op.as_str());
        let name = mask(&if unary { format!("{} {}", a.expr, a.op) } else { format!("{} {} {}", a.expr, a.op, a.value) });
        let expected = scopes.resolve(&a.value);
        let outcome = value(&scopes.resolve(&a.expr), response).and_then(|actual| Ok((check(&a.op, actual.as_ref(), &expected)?, actual)));
        let error = match outcome {
            Ok((true, _)) => None,
            Ok((false, actual)) => {
                let shown = actual.map_or_else(|| "nothing (not found)".into(), |v| clip(mask(&v.to_string())));
                let wanted = if unary { a.op.clone() } else { format!("{} {}", a.op, clip(mask(&expected))) };
                Some(format!("expected {} {wanted}, got {shown}", mask(&a.expr)))
            }
            Err(e) => Some(mask(&format!("{e:#}"))),
        };
        TestResult { name, passed: error.is_none(), skipped: false, error }
    }).collect()
}

fn clip(mut s: String) -> String {
    if let Some((i, _)) = s.char_indices().nth(SHOWN) { s.truncate(i); s.push_str("..."); }
    s
}

fn number(s: &str) -> Option<f64> { s.trim().parse::<f64>().ok().filter(|n| n.is_finite()) }
fn num(v: &Value) -> Option<f64> { match v { Value::Number(n) => n.as_f64(), Value::String(s) => number(s), _ => None } }
fn unquote(s: &str) -> Option<&str> {
    ['"', '\''].iter().find_map(|q| s.strip_prefix(*q)?.strip_suffix(*q))
}
fn same(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => x.as_f64() == y.as_f64(),
        (Value::Array(x), Value::Array(y)) => x.len() == y.len() && x.iter().zip(y).all(|(x, y)| same(x, y)),
        (Value::Object(x), Value::Object(y)) => x.len() == y.len() && x.iter().all(|(k, x)| y.get(k).is_some_and(|y| same(x, y))),
        _ => a == b,
    }
}
/// `actual == expected` where `expected` is the text typed into the assertion.
fn equals(actual: &Value, expected: &str) -> bool {
    if let Some(s) = unquote(expected) { return actual.as_str() == Some(s) || actual.as_str() == Some(expected); }
    match actual {
        Value::String(s) => s == expected,
        Value::Number(n) => number(expected).is_some_and(|e| n.as_f64() == Some(e)),
        _ => serde_json::from_str::<Value>(expected.trim()).is_ok_and(|e| same(actual, &e)),
    }
}
/// A JSON array, or comma separated values.
fn list(expected: &str) -> Vec<String> {
    match serde_json::from_str::<Vec<Value>>(expected.trim()) {
        Ok(v) => v.iter().map(text).collect(),
        Err(_) => expected.split(',').map(|s| s.trim().to_owned()).collect(),
    }
}
fn pattern(expected: &str) -> anyhow::Result<Regex> {
    let (pat, flags) = match expected.strip_prefix('/').and_then(|s| s.rsplit_once('/')) {
        Some((p, f)) if f.chars().all(|c| "imsgu".contains(c)) => (p, f),
        _ => (expected, ""),
    };
    RegexBuilder::new(pat).case_insensitive(flags.contains('i')).multi_line(flags.contains('m')).dot_matches_new_line(flags.contains('s'))
        .build().map_err(|e| anyhow::anyhow!("invalid regular expression: {e}"))
}
fn empty(v: &Value) -> bool { match v { Value::Null => true, Value::String(s) => s.is_empty(), Value::Array(a) => a.is_empty(), Value::Object(o) => o.is_empty(), _ => false } }
fn truthy(v: &Value) -> bool { match v { Value::Null => false, Value::Bool(b) => *b, Value::Number(n) => n.as_f64() != Some(0.0), Value::String(s) => !s.is_empty(), _ => true } }

fn check(op: &str, actual: Option<&Value>, expected: &str) -> anyhow::Result<bool> {
    ensure!(ASSERT_OPS.contains(&op), "unknown assertion operator '{op}'");
    match op {
        "isUndefined" => return Ok(actual.is_none()),
        "isDefined" => return Ok(actual.is_some()),
        "isFalsy" => return Ok(!actual.is_some_and(truthy)),
        _ => {}
    }
    let Some(v) = actual else { return Ok(false) };
    let wanted = |s: &str| number(s).with_context(|| format!("'{s}' is not a number"));
    let scalar = |v: &Value| (!v.is_array() && !v.is_object()).then(|| text(v));
    let bare = unquote(expected).unwrap_or(expected);
    let contains = || match v {
        Value::Array(a) => a.iter().any(|x| equals(x, expected)),
        Value::Object(o) => o.contains_key(bare),
        v => text(v).contains(bare),
    };
    let compare = |f: fn(f64, f64) -> bool| -> anyhow::Result<bool> { let e = wanted(expected)?; Ok(num(v).is_some_and(|a| f(a, e))) };
    Ok(match op {
        "eq" => equals(v, expected),
        "neq" => !equals(v, expected),
        "gt" => compare(|a, b| a > b)?,
        "gte" => compare(|a, b| a >= b)?,
        "lt" => compare(|a, b| a < b)?,
        "lte" => compare(|a, b| a <= b)?,
        "in" => list(expected).iter().any(|e| equals(v, e)),
        "notIn" => !list(expected).iter().any(|e| equals(v, e)),
        "contains" => contains(),
        "notContains" => !contains(),
        "length" => {
            let e = wanted(expected)?;
            let len = match v { Value::Array(a) => Some(a.len()), Value::Object(o) => Some(o.len()), Value::String(s) => Some(s.chars().count()), _ => None };
            len.is_some_and(|l| l as f64 == e)
        }
        "matches" => pattern(expected)?.is_match(&text(v)),
        "notMatches" => !pattern(expected)?.is_match(&text(v)),
        "startsWith" => scalar(v).is_some_and(|s| s.starts_with(bare)),
        "endsWith" => scalar(v).is_some_and(|s| s.ends_with(bare)),
        "between" => {
            let l = list(expected);
            ensure!(l.len() == 2, "between needs two numbers, for example 1,10");
            let (low, high) = (wanted(&l[0])?, wanted(&l[1])?);
            num(v).is_some_and(|a| a >= low && a <= high)
        }
        "isEmpty" => empty(v),
        "isNotEmpty" => !empty(v),
        "isNull" => v.is_null(),
        "isTruthy" => truthy(v),
        "isJson" => v.is_object() || v.is_array() || v.as_str().is_some_and(|s| serde_json::from_str::<Value>(s).is_ok_and(|v| v.is_object() || v.is_array())),
        "isNumber" => v.is_number(),
        "isString" => v.is_string(),
        "isBoolean" => v.is_boolean(),
        "isArray" => v.is_array(),
        _ => bail!("unknown assertion operator '{op}'"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn response(body: &str) -> Response {
        Response { status: 200, reason: "OK".into(), body: body.into(), headers: vec![KeyValue::new("Content-Type", "application/json")], ..Default::default() }
    }

    #[test] fn expressions() {
        let r = response(r#"{"a":{"b":[{"c":1},{"c":2}]},"x.y":"z","n":null}"#);
        let get = |e: &str| value(e, &r).unwrap();
        assert_eq!(get("res.status"), Some(json!(200)));
        assert_eq!(get("res.headers.content-type"), Some(json!("application/json")));
        assert_eq!(get("res.headers.nope"), None);
        assert_eq!(get("res.body.a.b[1].c"), Some(json!(2)));
        assert_eq!(get("res.body.a.b.0.c"), Some(json!(1)));
        assert_eq!(get(r#"res.body["x.y"]"#), Some(json!("z")));
        assert_eq!(get("res.body.n"), Some(Value::Null));
        assert_eq!(get("res.body.a.nope"), None);
        assert_eq!(get("$.a.b[*].c"), Some(json!([1, 2])));
        assert_eq!(get("$..c"), Some(json!([1, 2])));
        assert_eq!(get("$.a.b[0].c"), Some(json!(1)));
        assert_eq!(get("$.zz"), None);
        for bad in ["res.body[", "res.body..a", "$.[", "nonsense", "//a"] { assert!(value(bad, &r).is_err(), "{bad}"); }
    }

    #[test] fn xpath_and_malformed_documents() {
        let r = response(r#"<?xml version="1.0"?><l><i id="7">one</i><i id="8">two</i></l>"#);
        assert_eq!(value("//i[@id='8']", &r).unwrap(), Some(json!("two")));
        assert_eq!(value("//i/@id", &r).unwrap(), Some(json!(["7", "8"])));
        assert_eq!(value("count(//i)", &r).unwrap(), Some(json!(2)));
        assert_eq!(value("//nope", &r).unwrap(), None);
        assert!(value("//i[", &r).is_err());
        assert!(value("//a", &response("<a><b></a>")).is_err());
        assert!(value("//a", &response(&"<a>".repeat(200_000))).is_err());
        assert!(value("$.a", &response(&"[".repeat(200_000))).is_err());
        assert_eq!(filter("//i", &r.body, "application/xml").unwrap(), "one\ntwo");
        assert_eq!(filter("$.a", br#"{"a":{"b":1}}"#, "application/json").unwrap(), "{\n  \"b\": 1\n}");
        assert_eq!(filter("a.b", br#"{"a":{"b":"s"}}"#, "").unwrap(), "s");
        assert_eq!(filter("$.none", b"{}", "").unwrap(), "");
        assert!(filter("$.a", b"not json", "").is_err());
    }

    #[test] fn every_operator() {
        let cases: &[(&str, Value, &str, bool)] = &[
            ("eq", json!(200), "200.0", true), ("eq", json!("200"), "200", true), ("eq", json!(200), "\"200\"", false), ("eq", json!(true), "true", true), ("eq", json!(null), "null", true), ("eq", json!([1, 2]), "[1,2.0]", true),
            ("neq", json!(1), "2", true), ("neq", json!(1), "1", false), ("gt", json!("10"), "9", true), ("gt", json!(9), "10", false), ("gte", json!(2), "2", true), ("lt", json!(1), "2", true), ("lte", json!(3), "2", false),
            ("in", json!(2), "1, 2, 3", true), ("in", json!("b"), r#"["a","b"]"#, true), ("notIn", json!(4), "1,2", true), ("contains", json!("hello"), "ell", true), ("contains", json!([1, 2]), "2", true), ("contains", json!({"k": 1}), "k", true),
            ("notContains", json!("abc"), "z", true), ("length", json!([1, 2]), "2", true), ("length", json!("héllo"), "5", true), ("matches", json!("Abc"), "/^abc$/i", true), ("matches", json!(12), "^\\d+$", true), ("notMatches", json!("x"), "y", true),
            ("startsWith", json!("abc"), "ab", true), ("endsWith", json!(1234), "34", true), ("between", json!(5), "1,10", true), ("between", json!(11), "1,10", false),
            ("isEmpty", json!([]), "", true), ("isEmpty", json!("a"), "", false), ("isNotEmpty", json!({"a": 1}), "", true), ("isNull", json!(null), "", true), ("isDefined", json!(null), "", true), ("isUndefined", json!(1), "", false),
            ("isTruthy", json!(1), "", true), ("isFalsy", json!(0), "", true), ("isJson", json!("{\"a\":1}"), "", true), ("isJson", json!(5), "", false), ("isNumber", json!(5), "", true), ("isString", json!(5), "", false),
            ("isBoolean", json!(false), "", true), ("isArray", json!([]), "", true),
        ];
        for (op, actual, expected, want) in cases { assert_eq!(check(op, Some(actual), expected).unwrap(), *want, "{op} {actual} {expected}"); }
        for op in ASSERT_OPS { assert!(cases.iter().any(|c| c.0 == op), "{op} untested"); check(op, None, "1,2").unwrap(); }
        assert!(check("isUndefined", None, "").unwrap() && check("isFalsy", None, "").unwrap() && !check("neq", None, "1").unwrap() && !check("notContains", None, "1").unwrap());
        assert!(check("between", Some(&json!(1)), "1").is_err() && check("gt", Some(&json!(1)), "x").is_err() && check("matches", Some(&json!(1)), "(").is_err() && check("nope", None, "").is_err());
    }

    #[test] fn hostile_documents_and_expressions_are_refused_quickly() {
        let started = std::time::Instant::now();
        let mut dtd = String::from("<!DOCTYPE x [<!ENTITY e0 \"\">");
        for i in 1..10 { dtd += &format!("<!ENTITY e{i} \"{}\">", format!("&e{};", i - 1).repeat(10)); }
        dtd += "]><x>&e9;</x>";
        assert!(value("//x", &response(&dtd)).is_err());
        let attributes: String = (0..200_000).map(|i| format!(" a{i}=\"\"")).collect();
        assert!(format!("{:#}", value("//x", &response(&format!("<x{attributes}/>"))).unwrap_err()).contains("attributes"));
        assert!(value("//x", &response(&format!("<x><!-- {} --><y a=\"1=2\"/></x>", "=".repeat(5000)))).is_ok());
        let nested = format!("{}{}{}", "<a>".repeat(120), "t".repeat(2 << 20), "</a>".repeat(120));
        assert!(format!("{:#}", value("//*", &response(&nested)).unwrap_err()).contains("too large"));
        assert!(value("//x", &response(&format!("<x>{}</x>", " ".repeat(5 << 20)))).is_err());
        let items = format!("[{}]", vec![r#"{"b":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa!"}"#; 3000].join(","));
        for bad in ["$[?match(@.b, '(a{100}){100}{100}')]", "$[?search(@.b, \"(a{100}){100}{100}\")]", "$[?match(@.b, $.p)]", "$..*..*..*..*"] { assert!(value(bad, &response(&items)).is_err(), "{bad}"); }
        assert_eq!(value("$[?search(@.b, '(a+)+$')]", &response(&items)).unwrap(), None);
        assert_eq!(value("$[?match(@['b'], 'a+!')].b", &response(r#"[{"b":"aa!"}]"#)).unwrap(), Some(json!(["aa!"])));
        assert!(started.elapsed() < std::time::Duration::from_secs(30), "{:?}", started.elapsed());
    }
}
