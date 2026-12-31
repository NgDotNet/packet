//! Markdown and self-contained HTML documentation. Credentials are never written out.
use crate::codegen;
use packet_core::*;

const SNIPPETS: [&str; 6] = ["curl", "javascript-fetch", "python-requests", "go-native", "rust-reqwest", "http"];
const SENSITIVE: [&str; 7] = ["authorization", "proxy-authorization", "cookie", "set-cookie", "x-api-key", "api-key", "x-auth-token"];

fn redact_value(key: &str, value: &str) -> String {
    let k = key.to_ascii_lowercase();
    let looks_secret = SENSITIVE.contains(&k.as_str()) || ["token", "secret", "password", "apikey", "api_key"].iter().any(|s| k.contains(s));
    if (looks_secret || !crate::lint::scan_secrets(value).is_empty()) && !value.is_empty() && !value.starts_with("{{") { "<redacted>".into() } else { value.into() }
}
fn redact_rows(rows: &[KeyValue]) -> Vec<KeyValue> {
    rows.iter().map(|r| KeyValue { value: redact_value(&r.key, &r.value), ..r.clone() }).collect()
}
fn redact_text(text: &str) -> String {
    let mut out = text.to_owned();
    for hit in crate::lint::scan_secrets(text).into_iter().rev() {
        out.replace_range(hit.start..hit.end, "<redacted>");
    }
    out
}

fn auth_name(a: &Auth) -> &'static str {
    match a {
        Auth::Inherit | Auth::None => "",
        Auth::Basic { .. } => "Basic",
        Auth::Bearer { .. } => "Bearer token",
        Auth::ApiKey { .. } => "API key",
        Auth::OAuth2 { .. } => "OAuth 2.0",
        Auth::Digest { .. } => "Digest",
        Auth::OAuth1 { .. } => "OAuth 1.0",
        Auth::Hawk { .. } => "Hawk",
        Auth::AwsV4 { .. } => "AWS Signature v4",
        Auth::Ntlm { .. } => "NTLM",
        Auth::EdgeGrid { .. } => "Akamai EdgeGrid",
        Auth::Asap { .. } => "ASAP",
        Auth::Jwt { .. } => "JWT bearer",
    }
}

/// A copy safe to publish, with placeholder credentials shown the way they would be sent.
fn public(r: &Request, auth: &Auth) -> Request {
    let mut r = r.clone();
    r.url = redact_text(&r.url);
    if let Some((scheme, rest)) = r.url.split_once("://")
        && let Some(at) = rest.split('/').next().and_then(|a| a.rfind('@'))
    {
        r.url = format!("{scheme}://{}", &rest[at + 1..]);
    }
    r.headers = redact_rows(&r.headers);
    r.params = redact_rows(&r.params);
    r.path_vars = redact_rows(&r.path_vars);
    match &mut r.body {
        Body::Raw { text, .. } => *text = redact_text(text),
        Body::UrlEncoded { fields } => *fields = redact_rows(fields),
        Body::FormData { parts } => parts.iter_mut().for_each(|p| p.value = redact_value(&p.key, &p.value)),
        Body::GraphQl { variables, query, .. } => {
            *variables = redact_text(variables);
            *query = redact_text(query);
        }
        _ => {}
    }
    match auth {
        Auth::Basic { .. } => r.headers.push(KeyValue::new("Authorization", "Basic <credentials>")),
        Auth::Bearer { .. } | Auth::OAuth2 { .. } | Auth::Jwt { .. } | Auth::Asap { .. } => r.headers.push(KeyValue::new("Authorization", "Bearer <token>")),
        Auth::ApiKey { key, placement, .. } if !key.is_empty() => match placement {
            Placement::Query => r.params.push(KeyValue::new(key.clone(), "<api-key>")),
            _ => r.headers.push(KeyValue::new(key.clone(), "<api-key>")),
        },
        _ => {}
    }
    r.auth = Auth::None;
    for e in &mut r.examples {
        e.headers = redact_rows(&e.headers);
        e.body = redact_text(&e.body);
        e.request_body = redact_text(&e.request_body);
    }
    r
}

struct Entry<'a> {
    depth: usize,
    name: &'a str,
    docs: &'a str,
    anchor: String,
    request: Option<(Request, &'static str)>,
}

fn entries(c: &Collection) -> Vec<Entry<'_>> {
    fn go<'a>(items: &'a [Item], depth: usize, auth: &Auth, out: &mut Vec<Entry<'a>>) {
        for i in items {
            let anchor = format!("i{}", out.len());
            match i {
                Item::Folder(f) => {
                    out.push(Entry { depth, name: &f.name, docs: &f.docs, anchor, request: None });
                    let a = if f.auth == Auth::Inherit { auth } else { &f.auth };
                    if depth < 32 {
                        go(&f.items, depth + 1, a, out);
                    }
                }
                Item::Request(r) => {
                    let a = if r.auth == Auth::Inherit { auth } else { &r.auth };
                    out.push(Entry { depth, name: &r.name, docs: &r.docs, anchor, request: Some((public(r, a), auth_name(a))) });
                }
            }
        }
    }
    let mut out = vec![];
    go(&c.items, 0, &c.auth, &mut out);
    out
}

fn tables(r: &Request) -> Vec<(&'static str, Vec<[String; 3]>)> {
    let rows = |v: &[KeyValue]| v.iter().filter(|x| x.enabled && !x.key.is_empty()).map(|x| [x.key.clone(), x.value.clone(), x.description.clone()]).collect::<Vec<_>>();
    let mut out = vec![("Path variables", rows(&r.path_vars)), ("Query parameters", rows(&r.params)), ("Headers", rows(&r.headers))];
    match &r.body {
        Body::UrlEncoded { fields } => out.push(("Form fields", rows(fields))),
        Body::FormData { parts } => out.push(("Multipart fields", parts.iter().filter(|p| p.enabled).map(|p| [p.key.clone(), if p.is_file { format!("file: {}", p.files.iter().map(|f| f.rsplit(['/', '\\']).next().unwrap_or("")).collect::<Vec<_>>().join(", ")) } else { p.value.clone() }, p.description.clone()]).collect())),
        _ => {}
    }
    out.retain(|t| !t.1.is_empty());
    out
}

fn body_text(r: &Request) -> Vec<(&'static str, &'static str, &str)> {
    match &r.body {
        Body::Raw { lang, text } if !text.is_empty() => {
            let l = match lang { RawLang::Json => "json", RawLang::Xml => "xml", RawLang::Html => "html", RawLang::Javascript => "javascript", RawLang::Text => "text" };
            vec![("Body", l, text.as_str())]
        }
        Body::GraphQl { query, variables, .. } => {
            let mut v = vec![("GraphQL query", "graphql", query.as_str())];
            if !variables.trim().is_empty() {
                v.push(("Variables", "json", variables.as_str()));
            }
            v
        }
        _ => vec![],
    }
}

fn snippets(r: &Request) -> Vec<(&'static str, String)> {
    SNIPPETS.iter().filter_map(|id| {
        let label = codegen::TARGETS.iter().find(|t| t.id == *id)?.label;
        codegen::generate(id, r).ok().map(|code| (label, code))
    }).collect()
}

fn fence(out: &mut String, lang: &str, text: &str) {
    // the fence must be longer than any backtick run inside
    let longest = text.split(|c| c != '`').map(str::len).max().unwrap_or(0);
    let f = "`".repeat((longest + 1).max(3));
    out.push_str(&format!("{f}{lang}\n{}\n{f}\n\n", text.trim_end_matches('\n')));
}
fn cell(s: &str) -> String {
    s.replace('\\', "\\\\").replace('|', "\\|").replace('<', "&lt;").replace(['\r', '\n'], " ")
}
fn title(s: &str) -> String {
    s.replace(['\r', '\n'], " ").replace('<', "&lt;")
}

pub fn markdown(c: &Collection) -> String {
    let mut out = format!("# {}\n\n", title(&c.name));
    if !c.docs.is_empty() {
        out.push_str(&format!("{}\n\n", c.docs.trim()));
    }
    let vars: Vec<&Variable> = c.variables.iter().filter(|v| v.enabled).collect();
    if !vars.is_empty() {
        out.push_str("## Variables\n\n| Name | Value | Description |\n| --- | --- | --- |\n");
        for v in vars {
            let value = if v.secret { "<redacted>".into() } else { redact_value(&v.key, &v.value) };
            out.push_str(&format!("| {} | {} | {} |\n", cell(&v.key), cell(&value), cell(&v.description)));
        }
        out.push('\n');
    }
    for e in entries(c) {
        out.push_str(&format!("{} {}\n\n", "#".repeat((e.depth + 2).min(6)), title(e.name)));
        if !e.docs.is_empty() {
            out.push_str(&format!("{}\n\n", e.docs.trim()));
        }
        let Some((r, auth)) = &e.request else { continue };
        fence(&mut out, "http", &format!("{} {}", r.method, r.url));
        if !auth.is_empty() {
            out.push_str(&format!("**Authorization:** {auth}\n\n"));
        }
        for (name, rows) in tables(r) {
            out.push_str(&format!("**{name}**\n\n| Name | Value | Description |\n| --- | --- | --- |\n"));
            for [k, v, d] in rows {
                out.push_str(&format!("| {} | {} | {} |\n", cell(&k), cell(&v), cell(&d)));
            }
            out.push('\n');
        }
        for (name, lang, text) in body_text(r) {
            out.push_str(&format!("**{name}**\n\n"));
            fence(&mut out, lang, text);
        }
        if let Some((_, code)) = snippets(r).first() {
            out.push_str("**Example request**\n\n");
            fence(&mut out, "bash", code);
        }
        for ex in &r.examples {
            out.push_str(&format!("**Response: {} ({})**\n\n", title(&ex.name), ex.status));
            if !ex.body.is_empty() {
                fence(&mut out, "", &ex.body);
            }
        }
    }
    out
}

fn esc(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            '\0' => {}
            c => out.push(c),
        }
    }
    out
}

/// Inline markdown over already-escaped text: code, bold and http(s) links.
fn inline(s: &str) -> String {
    static LINK: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| regex::Regex::new(r"\[([^\[\]]*)\]\((https?://[^\s()]+)\)").expect("static regex"));
    static BOLD: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| regex::Regex::new(r"\*\*([^*]+)\*\*").expect("static regex"));
    let escaped = esc(s);
    escaped.split('`').enumerate().map(|(i, part)| {
        if i % 2 == 1 {
            format!("<code>{part}</code>")
        } else {
            let b = BOLD.replace_all(part, "<strong>$1</strong>");
            LINK.replace_all(&b, "<a href=\"$2\" rel=\"noopener noreferrer\">$1</a>").into_owned()
        }
    }).collect()
}

/// A safe markdown subset: everything is escaped before any tag is added.
fn prose(md: &str) -> String {
    let mut out = String::new();
    let (mut list, mut para, mut code) = (false, String::new(), false);
    fn flush(out: &mut String, para: &mut String) {
        if !para.is_empty() {
            out.push_str(&format!("<p>{}</p>", inline(para)));
            para.clear();
        }
    }
    for line in md.lines() {
        let t = line.trim_start();
        if t.starts_with("```") {
            flush(&mut out, &mut para);
            if list {
                out.push_str("</ul>");
                list = false;
            }
            out.push_str(if code { "</code></pre>" } else { "<pre><code>" });
            code = !code;
            continue;
        }
        if code {
            out.push_str(&esc(line));
            out.push('\n');
            continue;
        }
        let item = t.strip_prefix("- ").or_else(|| t.strip_prefix("* "));
        if list && item.is_none() {
            out.push_str("</ul>");
            list = false;
        }
        if let Some(i) = item {
            flush(&mut out, &mut para);
            if !list {
                out.push_str("<ul>");
                list = true;
            }
            out.push_str(&format!("<li>{}</li>", inline(i)));
        } else if t.starts_with('#') {
            flush(&mut out, &mut para);
            out.push_str(&format!("<h4>{}</h4>", inline(t.trim_start_matches('#').trim())));
        } else if t.is_empty() {
            flush(&mut out, &mut para);
        } else {
            if !para.is_empty() {
                para.push(' ');
            }
            para.push_str(t);
        }
    }
    flush(&mut out, &mut para);
    if list {
        out.push_str("</ul>");
    }
    if code {
        out.push_str("</code></pre>");
    }
    out
}

const CSS: &str = r#":root{--bg:#fff;--fg:#1d2129;--mut:#667085;--side:#f6f7f9;--line:#e4e7ec;--code:#f4f5f7;--acc:#c2410c}
@media(prefers-color-scheme:dark){:root{--bg:#14161a;--fg:#e6e8eb;--mut:#98a2b3;--side:#1a1d22;--line:#2b2f36;--code:#1e2228;--acc:#fb923c}}
:root[data-theme=light]{--bg:#fff;--fg:#1d2129;--mut:#667085;--side:#f6f7f9;--line:#e4e7ec;--code:#f4f5f7;--acc:#c2410c}
:root[data-theme=dark]{--bg:#14161a;--fg:#e6e8eb;--mut:#98a2b3;--side:#1a1d22;--line:#2b2f36;--code:#1e2228;--acc:#fb923c}
*{box-sizing:border-box}body{margin:0;background:var(--bg);color:var(--fg);font:15px/1.6 system-ui,sans-serif;display:flex}
nav{width:280px;flex:none;height:100vh;position:sticky;top:0;overflow:auto;background:var(--side);border-right:1px solid var(--line);padding:16px}
nav input{width:100%;padding:7px 9px;border:1px solid var(--line);border-radius:6px;background:var(--bg);color:var(--fg)}
nav a{display:block;color:var(--fg);text-decoration:none;padding:3px 0;font-size:14px;white-space:nowrap;overflow:hidden;text-overflow:ellipsis}
nav a:hover{color:var(--acc)}nav a.f{font-weight:600;margin-top:8px}
main{flex:1;min-width:0;max-width:920px;padding:32px 40px}
section{border-top:1px solid var(--line);padding:18px 0}
.m{font:600 12px ui-monospace,monospace;color:var(--acc);margin-right:6px}
pre{background:var(--code);border-radius:8px;padding:12px;overflow:auto;font:13px/1.5 ui-monospace,monospace}
code{font-family:ui-monospace,monospace;background:var(--code);border-radius:4px;padding:0 3px}pre code{padding:0}
table{border-collapse:collapse;width:100%;font-size:14px}td,th{border:1px solid var(--line);padding:4px 8px;text-align:left;vertical-align:top;word-break:break-word}
.tabs button,#theme{border:1px solid var(--line);background:var(--side);color:var(--fg);border-radius:6px;padding:3px 10px;margin:0 4px 4px 0;cursor:pointer;font-size:13px}
.tabs button[aria-selected=true]{border-color:var(--acc);color:var(--acc)}.mut{color:var(--mut)}[hidden]{display:none!important}
@media(max-width:760px){body{display:block}nav{width:auto;height:auto;max-height:45vh;position:static}main{padding:20px}}"#;

const JS: &str = r#"(function(){
var q=document.getElementById('q');
q.addEventListener('input',function(){var s=q.value.toLowerCase();
document.querySelectorAll('nav a').forEach(function(a){var t=document.getElementById(a.hash.slice(1));
var hit=!s||t.textContent.toLowerCase().indexOf(s)>=0;a.hidden=!hit;t.hidden=!hit;});});
document.getElementById('theme').addEventListener('click',function(){var r=document.documentElement;
var dark=r.dataset.theme?r.dataset.theme==='dark':matchMedia('(prefers-color-scheme: dark)').matches;r.dataset.theme=dark?'light':'dark';});
document.addEventListener('click',function(e){var b=e.target.closest('.tabs button');if(!b)return;var box=b.closest('.snip');
box.querySelectorAll('.tabs button').forEach(function(x){x.setAttribute('aria-selected',x===b);});
box.querySelectorAll('pre').forEach(function(p){p.hidden=p.dataset.t!==b.dataset.t;});});
})();"#;

/// Self-contained HTML page with navigation, examples and code snippets.
pub fn html(c: &Collection) -> String {
    let entries = entries(c);
    let mut nav = String::new();
    let mut main = format!("<h1>{}</h1>{}", esc(&c.name), prose(&c.docs));
    let vars: Vec<&Variable> = c.variables.iter().filter(|v| v.enabled).collect();
    if !vars.is_empty() {
        main.push_str("<h3>Variables</h3><table><tr><th>Name</th><th>Value</th><th>Description</th></tr>");
        for v in vars {
            let value = if v.secret { "<redacted>".into() } else { redact_value(&v.key, &v.value) };
            main.push_str(&format!("<tr><td>{}</td><td>{}</td><td>{}</td></tr>", esc(&v.key), esc(&value), esc(&v.description)));
        }
        main.push_str("</table>");
    }
    for e in &entries {
        let method = e.request.as_ref().map(|r| format!("<span class=\"m\">{}</span>", esc(&r.0.method))).unwrap_or_default();
        let h = (e.depth + 2).min(4);
        nav.push_str(&format!("<a href=\"#{}\"{} style=\"padding-left:{}px\">{method}{}</a>", e.anchor, if e.request.is_none() { " class=\"f\"" } else { "" }, e.depth.min(8) * 12, esc(e.name)));
        main.push_str(&format!("<section id=\"{}\"><h{h}>{method}{}</h{h}>{}", e.anchor, esc(e.name), prose(e.docs)));
        if let Some((r, auth)) = &e.request {
            main.push_str(&format!("<pre>{} {}</pre>", esc(&r.method), esc(&r.url)));
            if !auth.is_empty() {
                main.push_str(&format!("<p class=\"mut\">Authorization: {}</p>", esc(auth)));
            }
            for (name, rows) in tables(r) {
                main.push_str(&format!("<p><strong>{name}</strong></p><table><tr><th>Name</th><th>Value</th><th>Description</th></tr>"));
                for [k, v, d] in rows {
                    main.push_str(&format!("<tr><td>{}</td><td>{}</td><td>{}</td></tr>", esc(&k), esc(&v), esc(&d)));
                }
                main.push_str("</table>");
            }
            for (name, _, text) in body_text(r) {
                main.push_str(&format!("<p><strong>{name}</strong></p><pre>{}</pre>", esc(text)));
            }
            let code = snippets(r);
            if !code.is_empty() {
                main.push_str("<div class=\"snip\"><div class=\"tabs\">");
                for (i, (label, _)) in code.iter().enumerate() {
                    main.push_str(&format!("<button type=\"button\" data-t=\"{i}\" aria-selected=\"{}\">{}</button>", i == 0, esc(label)));
                }
                main.push_str("</div>");
                for (i, (_, text)) in code.iter().enumerate() {
                    main.push_str(&format!("<pre data-t=\"{i}\"{}>{}</pre>", if i == 0 { "" } else { " hidden" }, esc(text)));
                }
                main.push_str("</div>");
            }
            for ex in &r.examples {
                main.push_str(&format!("<details><summary>Response: {} <span class=\"mut\">{}</span></summary>", esc(&ex.name), ex.status));
                if !ex.body.is_empty() {
                    main.push_str(&format!("<pre>{}</pre>", esc(&ex.body)));
                }
                main.push_str("</details>");
            }
        }
        main.push_str("</section>");
    }
    format!("<!DOCTYPE html>\n<html lang=\"en\"><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width,initial-scale=1\"><meta http-equiv=\"Content-Security-Policy\" content=\"default-src 'none'; style-src 'unsafe-inline'; script-src 'unsafe-inline'\"><title>{}</title><style>{CSS}</style></head><body><nav><button type=\"button\" id=\"theme\">Light / dark</button><input id=\"q\" type=\"search\" placeholder=\"Search\" aria-label=\"Search\">{nav}</nav><main>{main}</main><script>{JS}</script></body></html>\n", esc(&c.name))
}
