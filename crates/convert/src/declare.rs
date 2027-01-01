//! Collection v2.1 has no captures, assertions, tags, or inherited headers. On export they become script
//! blocks and merged headers; `x-packet-declare` keeps the originals so a re-import does not double them.
use crate::util::arr;
use packet_core::*;
use serde_json::{Map, Value, json};

pub const KEY: &str = "x-packet-declare";
const START: &str = "// packet:generated:start";
const END: &str = "// packet:generated:end";

/// The parts of a collection, folder or request that v2.1 cannot hold.
#[derive(Clone, Copy)]
pub struct Extra<'a> {
    pub captures: &'a [Capture],
    pub asserts: &'a [Assertion],
    pub variables: &'a [Variable],
    pub tags: &'a [String],
    pub headers: &'a [KeyValue],
}

fn quote(s: &str) -> String {
    serde_json::to_string(s).unwrap_or_default()
}

/// JavaScript reading a response selector, or `None` if it has no simple equivalent.
fn getter(expr: &str) -> Option<String> {
    static PATH: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| regex::Regex::new(r#"^(?:\.[A-Za-z_$][\w$]*|\[\d+\]|\['[^'\\\]]*'\]|\["[^"\\\]]*"\])*$"#).expect("valid pattern"));
    static STEP: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| regex::Regex::new(r#"\.([A-Za-z_$][\w$]*)|\[([^\]]*)\]"#).expect("valid pattern"));
    match expr {
        "res.status" => return Some("pm.response.code".into()),
        "res.time" => return Some("pm.response.responseTime".into()),
        "res.size" => return Some("pm.response.responseSize".into()),
        _ => {}
    }
    if let Some(h) = expr.strip_prefix("res.headers.") {
        return Some(format!("pm.response.headers.get({})", quote(h)));
    }
    let path = expr.strip_prefix("res.body").or_else(|| expr.strip_prefix('$'))?;
    PATH.is_match(path).then(|| {
        let steps = STEP.replace_all(path, |c: &regex::Captures| match c.get(1) { Some(n) => format!("?.{}", n.as_str()), None => format!("?.[{}]", &c[2]) });
        format!("pm.response.json(){steps}")
    })
}

fn literal(v: &str) -> String {
    let t = v.trim();
    if v.contains("{{") {
        return format!("pm.variables.replaceIn({})", quote(v));
    }
    let number = serde_json::from_str::<serde_json::Number>(t).is_ok();
    let quoted = t.starts_with('"') && serde_json::from_str::<String>(t).is_ok();
    if number || quoted || matches!(t, "true" | "false" | "null") { t.to_owned() } else { quote(v) }
}

fn assertion(a: &Assertion, value: &str) -> Option<String> {
    let x = literal(&a.value);
    let list = || a.value.split(',').map(|p| literal(p.trim())).collect::<Vec<_>>().join(", ");
    let check = match a.op.as_str() {
        "eq" => format!("pm.expect({value}).to.eql({x})"),
        "neq" => format!("pm.expect({value}).to.not.eql({x})"),
        "gt" => format!("pm.expect({value}).to.be.above({x})"),
        "gte" => format!("pm.expect({value}).to.be.at.least({x})"),
        "lt" => format!("pm.expect({value}).to.be.below({x})"),
        "lte" => format!("pm.expect({value}).to.be.at.most({x})"),
        "in" => format!("pm.expect([{}]).to.include({value})", list()),
        "notIn" => format!("pm.expect([{}]).to.not.include({value})", list()),
        "contains" => format!("pm.expect({value}).to.include({x})"),
        "notContains" => format!("pm.expect({value}).to.not.include({x})"),
        "length" => format!("pm.expect({value}).to.have.lengthOf({x})"),
        "matches" => format!("pm.expect(String({value})).to.match(new RegExp({}))", quote(&a.value)),
        "notMatches" => format!("pm.expect(String({value})).to.not.match(new RegExp({}))", quote(&a.value)),
        "startsWith" => format!("pm.expect(String({value}).startsWith({})).to.be.true", quote(&a.value)),
        "endsWith" => format!("pm.expect(String({value}).endsWith({})).to.be.true", quote(&a.value)),
        "between" => format!("pm.expect({value}).to.be.within({})", list()),
        "isEmpty" => format!("pm.expect({value}).to.be.empty"),
        "isNotEmpty" => format!("pm.expect({value}).to.not.be.empty"),
        "isNull" => format!("pm.expect({value}).to.be.null"),
        "isUndefined" => format!("pm.expect({value}).to.be.undefined"),
        "isDefined" => format!("pm.expect({value}).to.not.be.undefined"),
        "isTruthy" => format!("pm.expect({value}).to.be.ok"),
        "isFalsy" => format!("pm.expect({value}).to.not.be.ok"),
        "isJson" => format!("pm.expect(typeof {value}).to.equal(\"object\")"),
        k @ ("isNumber" | "isString" | "isBoolean" | "isArray") => format!("pm.expect({value}).to.be.a({})", quote(&k[2..].to_ascii_lowercase())),
        _ => return None,
    };
    Some(format!("pm.test({}, () => {{ {check}; }});", quote(format!("{} {} {}", a.expr, a.op, a.value).trim_end())))
}

fn wrap(lines: Vec<String>) -> Option<String> {
    (!lines.is_empty()).then(|| format!("{START}\n{}\n{END}", lines.join("\n")))
}

/// Script blocks standing in for `x`: (before the request, after the response).
fn blocks(x: &Extra, what: &str, w: &mut Vec<String>) -> (Option<String>, Option<String>) {
    let pre = x.variables.iter().filter(|v| v.enabled && !v.secret && !v.key.is_empty()).map(|v| format!("pm.variables.set({}, {});", quote(&v.key), quote(shared(v)))).collect();
    let mut post = vec![];
    for c in x.captures.iter().filter(|c| c.enabled) {
        let scope = match c.scope { CaptureScope::Local => "variables", CaptureScope::Environment => "environment", CaptureScope::Collection => "collectionVariables", CaptureScope::Globals => "globals" };
        match getter(&c.expr) {
            Some(g) => post.push(format!("pm.{scope}.set({}, {g});", quote(&c.name))),
            None => w.push(format!("{what}: capture `{}` ({}) has no script equivalent", c.name, c.expr)),
        }
    }
    for a in x.asserts.iter().filter(|a| a.enabled) {
        match getter(&a.expr).and_then(|g| assertion(a, &g)) {
            Some(line) => post.push(line),
            None => w.push(format!("{what}: assertion on `{}` has no script equivalent", a.expr)),
        }
    }
    (wrap(pre), wrap(post))
}

fn shared(v: &Variable) -> &str {
    if v.initial.is_empty() { &v.value } else { &v.initial }
}

fn add_event(o: &mut Value, listen: &str, block: &str, first: bool) {
    let Some(map) = o.as_object_mut() else { return };
    let Some(events) = map.entry("event").or_insert_with(|| json!([])).as_array_mut() else { return };
    let lines: Vec<Value> = block.split('\n').map(Value::from).collect();
    if let Some(e) = events.iter_mut().find(|e| e["listen"] == listen) {
        let exec = e["script"]["exec"].as_array().cloned().unwrap_or_default();
        e["script"]["exec"] = if first { [lines, exec].concat() } else { [exec, lines].concat() }.into();
    } else {
        events.push(json!({ "listen": listen, "script": { "type": "text/javascript", "exec": lines } }));
    }
}

/// Writes `x` into the exported object `o`. `added` are inherited headers merged into a request.
/// `keep_variables` is false where the format's own variable list already holds them.
pub fn apply(o: &mut Value, x: &Extra, added: &[KeyValue], keep_variables: bool, what: &str, w: &mut Vec<String>) {
    let x = &Extra { variables: if keep_variables { x.variables } else { &[] }, ..*x };
    let (pre, post) = blocks(x, what, w);
    if let Some(b) = pre {
        add_event(o, "prerequest", &b, true);
    }
    if let Some(b) = post {
        add_event(o, "test", &b, false);
    }
    // only shareable values leave the machine, as in the format's own variable lists
    let variables: Vec<Variable> = x.variables.iter().map(|v| {
        let value = if v.secret { String::new() } else { shared(v).to_owned() };
        Variable { initial: value.clone(), value, ..v.clone() }
    }).collect();
    let mut keep = Map::new();
    for (k, v) in [("captures", json!(x.captures)), ("asserts", json!(x.asserts)), ("variables", json!(variables)), ("tags", json!(x.tags)), ("headers", json!(x.headers)), ("added", json!(added))] {
        if v.as_array().is_some_and(|a| !a.is_empty()) {
            keep.insert(k.into(), v);
        }
    }
    if !x.tags.is_empty() {
        w.push(format!("{what}: tags have no counterpart; other tools ignore them"));
    }
    if !keep.is_empty() {
        o[KEY] = Value::Object(keep);
    }
}

pub struct Restored {
    pub captures: Vec<Capture>,
    pub asserts: Vec<Assertion>,
    pub variables: Option<Vec<Variable>>,
    pub tags: Vec<String>,
    pub headers: Vec<KeyValue>,
    added: Vec<KeyValue>,
}

impl Restored {
    /// Removes the inherited headers that export merged in, if they are still unchanged.
    pub fn strip_headers(&self, headers: &mut Vec<KeyValue>) {
        for a in &self.added {
            if let Some(at) = headers.iter().position(|h| h.key == a.key && h.value == a.value) {
                headers.remove(at);
            }
        }
    }
}

fn strip_block(code: &mut String) {
    let Some(start) = code.find(START) else { return };
    let Some(end) = code[start..].find(END).map(|e| start + e + END.len()) else { return };
    let (before, after) = (&code[..start], &code[end..]);
    *code = match (before.strip_suffix('\n'), after.strip_prefix('\n')) {
        (Some(b), _) => format!("{b}{after}"),
        (None, Some(a)) => format!("{before}{a}"),
        _ => format!("{before}{after}"),
    };
}

/// Reads `x-packet-declare` of `v`, removing the script blocks that stood in for it.
pub fn restore(v: &Value, scripts: &mut Scripts, w: &mut Vec<String>) -> Option<Restored> {
    let k = v.get(KEY)?;
    fn list<T: serde::de::DeserializeOwned>(k: &Value, key: &str, w: &mut Vec<String>) -> Vec<T> {
        arr(k, key).iter().filter_map(|x| serde_json::from_value(x.clone()).map_err(|_| w.push(format!("unreadable {key} entry in {KEY}"))).ok()).collect()
    }
    strip_block(&mut scripts.pre_request);
    strip_block(&mut scripts.post_response);
    Some(Restored {
        captures: list(k, "captures", w),
        asserts: list(k, "asserts", w),
        variables: k.get("variables").map(|_| list(k, "variables", w)),
        tags: list(k, "tags", w),
        headers: list(k, "headers", w),
        added: list(k, "added", w),
    })
}
