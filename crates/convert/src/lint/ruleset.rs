//! A subset of the Spectral ruleset format.
use super::{Finding, Severity, finding, ptr};
use crate::util::*;
use anyhow::{Result, bail};
use regex::{Regex, RegexBuilder};
use serde_json::Value;

const MAX_NODES: usize = 50_000;

enum Step {
    Child(String),
    Wild,
    Deep,
    Keys,
    Union(Vec<String>),
}

fn parse_path(expr: &str) -> Option<Vec<Step>> {
    let mut chars = expr.strip_prefix('$')?.chars().peekable();
    let mut out = vec![];
    while let Some(c) = chars.next() {
        match c {
            '~' => out.push(Step::Keys),
            '.' => {
                if chars.next_if_eq(&'.').is_some() {
                    out.push(Step::Deep);
                    if chars.peek() == Some(&'[') {
                        continue;
                    }
                }
                let mut name = String::new();
                while let Some(&n) = chars.peek() {
                    if n == '.' || n == '[' || n == '~' {
                        break;
                    }
                    name.push(n);
                    chars.next();
                }
                match name.as_str() {
                    "" => return None,
                    "*" => out.push(Step::Wild),
                    _ => out.push(Step::Child(name)),
                }
            }
            '[' => {
                let mut inner = String::new();
                let mut quote = None;
                loop {
                    let n = chars.next()?;
                    match quote {
                        Some(q) if n == q => quote = None,
                        None if n == ']' => break,
                        None if n == '\'' || n == '"' => quote = Some(n),
                        _ => {}
                    }
                    inner.push(n);
                }
                let inner = inner.trim();
                if inner == "*" {
                    out.push(Step::Wild);
                } else if inner.starts_with('?') || inner.contains(':') && !inner.starts_with(['\'', '"']) {
                    return None;
                } else {
                    let parts: Vec<String> = inner.split(',').map(|p| p.trim().trim_matches(['\'', '"']).to_owned()).collect();
                    out.push(Step::Union(parts));
                }
            }
            _ => return None,
        }
    }
    Some(out)
}

#[derive(Clone)]
struct Hit {
    path: String,
    /// `None` when a property the rule asks about is absent.
    value: Option<Value>,
}

fn children(v: &Value) -> Vec<(String, &Value)> {
    match v {
        Value::Object(o) => o.iter().map(|(k, x)| (k.clone(), x)).collect(),
        Value::Array(a) => a.iter().enumerate().map(|(i, x)| (i.to_string(), x)).collect(),
        _ => vec![],
    }
}

fn descend<'a>(v: &'a Value, path: String, out: &mut Vec<(String, &'a Value)>) {
    if out.len() >= MAX_NODES {
        return;
    }
    out.push((path.clone(), v));
    for (k, x) in children(v) {
        descend(x, ptr(&path, &k), out);
    }
}

fn query(doc: &Value, steps: &[Step]) -> Vec<Hit> {
    let mut nodes: Vec<(String, &Value)> = vec![(String::new(), doc)];
    let mut keys = false;
    for step in steps {
        let mut next = vec![];
        for (path, v) in &nodes {
            if next.len() >= MAX_NODES {
                break;
            }
            match step {
                Step::Child(n) => {
                    let found = match v {
                        Value::Array(a) => n.parse::<usize>().ok().and_then(|i| a.get(i)),
                        _ => v.get(n),
                    };
                    next.extend(found.map(|x| (ptr(path, n), x)));
                }
                Step::Union(list) => {
                    for n in list {
                        let found = match v {
                            Value::Array(a) => n.parse::<usize>().ok().and_then(|i| a.get(i)),
                            _ => v.get(n),
                        };
                        next.extend(found.map(|x| (ptr(path, n), x)));
                    }
                }
                Step::Wild => next.extend(children(v).into_iter().map(|(k, x)| (ptr(path, &k), x))),
                Step::Deep => descend(v, path.clone(), &mut next),
                Step::Keys => {
                    keys = true;
                    next.push((path.clone(), *v));
                }
            }
        }
        nodes = next;
    }
    nodes
        .into_iter()
        .map(|(path, v)| {
            let value = if keys { Some(Value::String(path.rsplit('/').next().unwrap_or("").replace("~1", "/").replace("~0", "~"))) } else { Some(v.clone()) };
            Hit { path, value }
        })
        .collect()
}

fn fields(hit: &Hit, field: &str) -> Vec<Hit> {
    match field {
        "" => vec![hit.clone()],
        "@key" => hit.value.as_ref().map(|v| children(v).into_iter().map(|(k, _)| Hit { path: ptr(&hit.path, &k), value: Some(Value::String(k)) }).collect()).unwrap_or_default(),
        f => {
            let mut cur = hit.clone();
            for seg in f.split('.') {
                cur = Hit { path: ptr(&cur.path, seg), value: cur.value.and_then(|v| v.get(seg).cloned()) };
            }
            vec![cur]
        }
    }
}

fn regex_of(p: &str) -> Result<Regex> {
    let (body, flags) = match p.strip_prefix('/').and_then(|r| r.rsplit_once('/')) {
        Some((b, f)) if f.chars().all(|c| "imsu".contains(c)) => (b, f),
        _ => (p, ""),
    };
    Ok(RegexBuilder::new(body).case_insensitive(flags.contains('i')).multi_line(flags.contains('m')).dot_matches_new_line(flags.contains('s')).size_limit(1 << 20).build()?)
}

fn casing(kind: &str) -> Option<&'static str> {
    Some(match kind {
        "flat" => r"^[a-z][a-z0-9]*$",
        "camel" => r"^[a-z][a-z0-9]*(?:[A-Z0-9][a-z0-9]*)*$",
        "pascal" => r"^[A-Z][a-z0-9]*(?:[A-Z0-9][a-z0-9]*)*$",
        "kebab" => r"^[a-z][a-z0-9]*(?:-[a-z0-9]+)*$",
        "cobol" => r"^[A-Z][A-Z0-9]*(?:-[A-Z0-9]+)*$",
        "snake" => r"^[a-z][a-z0-9]*(?:_[a-z0-9]+)*$",
        "macro" => r"^[A-Z][A-Z0-9]*(?:_[A-Z0-9]+)*$",
        _ => return None,
    })
}

enum Check {
    Truthy,
    Falsy,
    Defined,
    Undefined,
    Pattern(Option<Regex>, Option<Regex>),
    Enumeration(Vec<Value>),
    Length(Option<f64>, Option<f64>),
    Casing(Regex),
    Schema(Box<jsonschema::Validator>),
    Alphabetical,
}

fn truthy(v: Option<&Value>) -> bool {
    match v {
        None | Some(Value::Null) | Some(Value::Bool(false)) => false,
        Some(Value::String(s)) => !s.is_empty(),
        Some(Value::Number(n)) => n.as_f64() != Some(0.0),
        _ => true,
    }
}

impl Check {
    fn compile(name: &str, o: &Value) -> Result<Self> {
        Ok(match name {
            "truthy" => Self::Truthy,
            "falsy" => Self::Falsy,
            "defined" => Self::Defined,
            "undefined" => Self::Undefined,
            "alphabetical" => Self::Alphabetical,
            "pattern" => {
                let get = |k: &str| o.get(k).and_then(Value::as_str).map(regex_of).transpose();
                Self::Pattern(get("match")?, get("notMatch")?)
            }
            "enumeration" => Self::Enumeration(arr(o, "values").to_vec()),
            "length" => Self::Length(o.get("min").and_then(Value::as_f64), o.get("max").and_then(Value::as_f64)),
            "casing" => {
                let t = s(o, "type");
                let Some(p) = casing(t) else { bail!("unknown casing type `{t}`") };
                Self::Casing(Regex::new(p)?)
            }
            "schema" => {
                let schema = o.get("schema").cloned().unwrap_or_default();
                Self::Schema(Box::new(jsonschema::validator_for(&schema).map_err(|e| anyhow::anyhow!("invalid schema: {e}"))?))
            }
            other => bail!("unsupported function `{other}`"),
        })
    }

    fn failure(&self, v: Option<&Value>) -> Option<String> {
        match self {
            Self::Truthy => (!truthy(v)).then(|| "value must be present and truthy".into()),
            Self::Falsy => truthy(v).then(|| "value must be falsy".into()),
            Self::Defined => v.is_none().then(|| "value must be defined".into()),
            Self::Undefined => v.is_some().then(|| "value must not be defined".into()),
            Self::Pattern(m, n) => {
                let s = v?.as_str()?;
                if m.as_ref().is_some_and(|r| !r.is_match(s)) {
                    Some(format!("`{}` does not match the pattern", clip(s)))
                } else {
                    n.as_ref().filter(|r| r.is_match(s)).map(|_| format!("`{}` matches a forbidden pattern", clip(s)))
                }
            }
            Self::Enumeration(values) => v.filter(|x| !values.contains(x)).map(|x| format!("`{}` is not an allowed value", clip(&scalar(x)))),
            Self::Length(min, max) => {
                let n = match v? {
                    Value::String(s) => s.chars().count() as f64,
                    Value::Array(a) => a.len() as f64,
                    Value::Object(o) => o.len() as f64,
                    x => x.as_f64()?,
                };
                if min.is_some_and(|m| n < m) {
                    Some(format!("length {n} is below the minimum"))
                } else {
                    max.filter(|m| n > *m).map(|_| format!("length {n} is above the maximum"))
                }
            }
            Self::Casing(r) => v?.as_str().filter(|s| !s.is_empty() && !r.is_match(s)).map(|s| format!("`{}` has the wrong casing", clip(s))),
            Self::Schema(validator) => v.and_then(|x| validator.iter_errors(x).next().map(|e| e.to_string())),
            Self::Alphabetical => {
                let names: Vec<String> = v?.as_array()?.iter().map(|x| x.get("name").map_or_else(|| scalar(x), scalar)).collect();
                (!names.is_sorted()).then(|| "values are not in alphabetical order".into())
            }
        }
    }
}

fn clip(s: &str) -> String {
    s.chars().take(60).collect()
}

fn severity(v: &Value) -> Option<Severity> {
    match v {
        Value::String(s) => match s.as_str() {
            "error" => Some(Severity::Error),
            "warn" | "warning" => Some(Severity::Warning),
            "info" => Some(Severity::Info),
            "hint" => Some(Severity::Hint),
            "off" => None,
            _ => Some(Severity::Warning),
        },
        Value::Number(n) => match n.as_u64() {
            Some(0) => Some(Severity::Error),
            Some(2) => Some(Severity::Info),
            Some(3) => Some(Severity::Hint),
            Some(1) => Some(Severity::Warning),
            _ => None,
        },
        _ => Some(Severity::Warning),
    }
}

/// Runs custom rules; entries naming built-in rules can disable them or change severity.
pub(super) fn apply(doc: &Value, text: &str, out: &mut Vec<Finding>) -> Result<()> {
    let rs = parse_doc(text)?;
    let Some(rules) = rs.get("rules").and_then(Value::as_object) else {
        if rs.get("extends").is_some() {
            return Ok(());
        }
        bail!("the ruleset has no `rules` section");
    };
    for (name, rule) in rules {
        if !rule.is_object() || rule.get("then").is_none() {
            let sev = match rule {
                Value::Bool(false) => None,
                Value::Bool(true) => continue,
                Value::Object(o) => severity(o.get("severity").unwrap_or(&Value::Null)),
                other => severity(other),
            };
            match sev {
                None => out.retain(|f| &f.rule != name),
                Some(s) => out.iter_mut().filter(|f| &f.rule == name).for_each(|f| f.severity = s),
            }
            continue;
        }
        let Some(sev) = severity(rule.get("severity").unwrap_or(&Value::Null)) else { continue };
        let message = [s(rule, "message"), s(rule, "description")].into_iter().find(|m| !m.is_empty()).unwrap_or("").to_owned();
        let givens: Vec<&str> = match &rule["given"] {
            Value::Array(a) => a.iter().filter_map(Value::as_str).collect(),
            x => x.as_str().into_iter().collect(),
        };
        let thens: Vec<&Value> = match &rule["then"] {
            Value::Array(a) => a.iter().collect(),
            x => vec![x],
        };
        let mut problem = |m: String| out.push(finding(name, Severity::Warning, format!("rule was not applied: {m}"), ""));
        let mut compiled = vec![];
        for t in &thens {
            match Check::compile(s(t, "function"), t.get("functionOptions").unwrap_or(&Value::Null)) {
                Ok(c) => compiled.push((s(t, "field").to_owned(), c)),
                Err(e) => problem(e.to_string()),
            }
        }
        let mut hits = vec![];
        for g in givens {
            match parse_path(g) {
                Some(p) => hits.extend(query(doc, &p)),
                None => problem(format!("unsupported JSONPath `{g}`")),
            }
        }
        for hit in hits.iter().take(MAX_NODES) {
            for (field, check) in &compiled {
                for target in fields(hit, field) {
                    if let Some(why) = check.failure(target.value.as_ref())
                        && out.len() < 4000
                    {
                        let msg = if message.is_empty() {
                            why
                        } else {
                            message.replace("{{error}}", &why).replace("{{property}}", target.path.rsplit('/').next().unwrap_or("")).replace("{{path}}", &target.path).replace("{{value}}", &target.value.as_ref().map(scalar).map(|v| clip(&v)).unwrap_or_default())
                        };
                        out.push(finding(name, sev, msg, target.path));
                    }
                }
            }
        }
    }
    Ok(())
}
