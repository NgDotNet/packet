//! Conditions on saved responses.
use super::Incoming_;
use packet_core::{vars::Scopes, *};
use jsonpath_rust::JsonPath;
use serde_json::Value;

pub(super) struct Context<'a> { pub request: &'a Incoming_, /** `:name` / `{name}` segments of the route */ pub params: Vec<(String, String)>, pub scopes: &'a Scopes }

/// `Err` says which rule kept the response out. Values received from the client are never quoted.
pub(super) fn check(example: &Example, cx: &Context) -> Result<(), String> {
    let mut failed = vec![];
    for rule in &example.rules {
        match holds(rule, cx) {
            Ok(true) if example.rules_any => return Ok(()),
            Ok(true) => {}
            Ok(false) => failed.push(format!("{} not met", describe(rule))),
            Err(why) => failed.push(format!("{}: {why}", describe(rule))),
        }
        if !failed.is_empty() && !example.rules_any { break; }
    }
    if failed.is_empty() { Ok(()) } else { Err(failed.join(", ")) }
}

fn describe(r: &MockRule) -> String {
    let mut s = format!("rule {} {} {}", r.target, if r.key.is_empty() { "(whole)" } else { &r.key }, r.op);
    if r.op != "exists" { s.push_str(&format!(" \"{}\"", r.value.chars().take(80).collect::<String>())); }
    s
}

/// `user.name`, `[0].id` and `$.a` all work.
fn json_path(key: &str) -> String {
    match key.chars().next() {
        Some('$') => key.to_owned(),
        Some('[') => format!("${key}"),
        _ => format!("$.{key}"),
    }
}

fn actual(r: &MockRule, cx: &Context) -> Result<Vec<Value>, String> {
    let req = cx.request;
    let text = |s: &str| Value::String(s.to_owned());
    Ok(match r.target.as_str() {
        "header" => req.headers.get_all(r.key.trim()).iter().map(|v| text(&String::from_utf8_lossy(v.as_bytes()))).collect(),
        "query" => req.query.iter().filter(|(k, _)| *k == r.key).map(|(_, v)| text(v)).collect(),
        "path" if r.key.is_empty() => vec![text(&format!("/{}", req.segments.join("/")))],
        "path" => cx.params.iter().filter(|(k, _)| *k == r.key).map(|(_, v)| text(v)).collect(),
        "body" if r.key.is_empty() => (!req.body.is_empty()).then(|| text(&req.body)).into_iter().collect(),
        "body" => {
            let Ok(json) = serde_json::from_str::<Value>(&req.body) else { return Ok(vec![]) };
            json.query(&json_path(r.key.trim())).map_err(|_| "not a JSON path".to_owned())?.into_iter().cloned().collect()
        }
        _ => return Err("unknown target (header, query, body or path)".into()),
    })
}

fn holds(r: &MockRule, cx: &Context) -> Result<bool, String> {
    let found = actual(r, cx)?;
    let want = cx.scopes.resolve(&r.value);
    let text = |v: &Value| v.as_str().map_or_else(|| v.to_string(), str::to_owned);
    Ok(match r.op.as_str() {
        "exists" => !found.is_empty(),
        "equals" => found.iter().any(|v| text(v) == want),
        "not_equals" => found.iter().all(|v| text(v) != want),
        "contains" => found.iter().any(|v| v.as_array().map_or_else(|| text(v).contains(&want), |a| a.iter().any(|x| text(x) == want))),
        // The regex engine runs in linear time; the size limit bounds compilation.
        "matches" => {
            let re = regex::RegexBuilder::new(&want).size_limit(1 << 20).build().map_err(|_| "invalid or oversized regular expression".to_owned())?;
            found.iter().any(|v| re.is_match(&text(v)))
        }
        _ => return Err("unknown operator (equals, not_equals, contains, matches or exists)".into()),
    })
}
