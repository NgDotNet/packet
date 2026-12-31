//! pm.visualizer: Handlebars to a self-contained HTML page with `pm.getData`.
use packet_core::Response;
use serde_json::{Value as Json, json};

pub(crate) fn render(template: &str, data: &Json, options: &Json, response: Option<&Response>) -> anyhow::Result<String> {
    anyhow::ensure!(template.len() <= 1 << 20, "template is larger than 1 MiB");
    // Inline partials can recurse without bound and overflow the native stack.
    let compact: String = template.chars().filter(|c| !c.is_whitespace() && *c != '~').collect();
    anyhow::ensure!(!compact.contains("*inline") && !compact.contains("@partial-block"), "inline and block partials are not supported");
    let mut engine = handlebars::Handlebars::new();
    let flag = |k: &str| options.get(k).and_then(Json::as_bool).unwrap_or(false);
    engine.set_strict_mode(flag("strict"));
    if flag("noEscape") { engine.register_escape_fn(handlebars::no_escape); }
    let body = engine.render_template(template, data)?;

    let response = response.map(|r| json!({
        "code": r.status, "status": r.reason, "body": r.text(), "responseTime": r.timings.total_ms.round() as i64,
        "header": r.headers.iter().map(|h| json!({ "key": h.key, "value": h.value })).collect::<Vec<_>>(),
    }));
    // `<` is escaped so that data can never close the script element.
    let literal = |v: &Json| v.to_string().replace('<', "\\u003c");
    let script = format!(
        "<script>(function(){{var d={},r={};var copy=function(v){{return v===null?null:JSON.parse(JSON.stringify(v));}};\
window.pm={{getData:function(cb){{setTimeout(function(){{cb(null,copy(d));}},0);}},\
getResponse:function(cb){{setTimeout(function(){{var x=copy(r);if(x){{x.text=function(){{return x.body;}};x.json=function(){{return JSON.parse(x.body);}};}}cb(null,x);}},0);}}}};}})();</script>",
        literal(data), literal(&response.unwrap_or(Json::Null)),
    );

    let lower = body.to_ascii_lowercase();
    let after_tag = |tag: &str| lower.match_indices(tag).find(|(i, _)| matches!(lower.as_bytes().get(i + tag.len()), Some(b'>' | b' ' | b'\n' | b'\t' | b'\r')))
        .and_then(|(i, _)| lower[i..].find('>').map(|j| i + j + 1));
    Ok(match after_tag("<head").or_else(|| after_tag("<html")) {
        Some(at) => format!("{}{script}{}", &body[..at], &body[at..]),
        None => format!("<!DOCTYPE html><html><head><meta charset=\"utf-8\">{script}</head><body>{body}</body></html>"),
    })
}
