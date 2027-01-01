//! `.http` / `.rest` files.
use super::Imported;
use crate::util::*;
use anyhow::{Result, bail};
use base64::{Engine, engine::general_purpose::STANDARD};
use packet_core::*;

const METHODS: [&str; 10] = ["GET", "POST", "PUT", "PATCH", "DELETE", "HEAD", "OPTIONS", "TRACE", "CONNECT", "GRAPHQL"];

pub fn looks_like(t: &str) -> bool {
    t.lines().map(str::trim).find(|l| !l.is_empty() && !l.starts_with('#') && !l.starts_with("//") && !l.starts_with('@')).is_some_and(|l| {
        let mut p = l.split_whitespace();
        let first = p.next().unwrap_or("");
        (METHODS.contains(&first) && p.next().is_some()) || first.starts_with("http://") || first.starts_with("https://")
    }) || t.lines().any(|l| l.starts_with("###"))
}

pub fn import(name: &str, text: &str) -> Result<Imported> {
    let mut w = vec![];
    let mut c = Collection { name: name.into(), ..Default::default() };
    let mut vars = indexmap::IndexMap::new();
    let mut blocks: Vec<(String, Vec<&str>)> = vec![(String::new(), vec![])];
    for l in text.lines() {
        if let Some(title) = l.strip_prefix("###") {
            blocks.push((title.trim().to_owned(), vec![]));
        } else if let Some(b) = blocks.last_mut() {
            b.1.push(l);
        }
    }
    for (title, lines) in blocks {
        if let Some(r) = block(title, &lines, &mut vars, &mut w) {
            c.items.push(Item::Request(Box::new(r)));
        }
    }
    c.variables = vars.into_iter().map(|(k, v)| var(k, v)).collect();
    if c.items.is_empty() {
        bail!("no requests found in the .http file");
    }
    Ok(Imported::one("http-file", c, w))
}

fn block(mut title: String, lines: &[&str], vars: &mut indexmap::IndexMap<String, String>, w: &mut Vec<String>) -> Option<Request> {
    let mut i = 0;
    // preamble: variables, comments, directives
    while i < lines.len() {
        let l = lines[i].trim();
        if let Some(rest) = l.strip_prefix('@') {
            if let Some((k, v)) = rest.split_once('=') {
                vars.entry(k.trim().to_owned()).or_insert_with(|| v.trim().to_owned());
            }
        } else if l.starts_with('#') || l.starts_with("//") {
            let c = l.trim_start_matches(['#', '/']).trim();
            if let Some(n) = c.strip_prefix("@name") {
                title = n.trim_start_matches([' ', '=']).to_owned();
            }
        } else if l.starts_with('<') && l.contains("{%") {
            w.push("pre-request script blocks in .http files are not imported".into());
            while i < lines.len() && !lines[i].contains("%}") {
                i += 1;
            }
        } else if !l.is_empty() {
            break;
        }
        i += 1;
    }
    let first = lines.get(i)?.trim();
    i += 1;
    let mut parts = first.splitn(2, char::is_whitespace);
    let a = parts.next().unwrap_or("");
    let (method, mut url) = match parts.next() {
        Some(rest) if METHODS.contains(&a) => (a, rest.trim().to_owned()),
        _ => ("GET", first.to_owned()),
    };
    if let Some(at) = url.rfind(" HTTP/") {
        url.truncate(at);
    }
    while lines.get(i).is_some_and(|l| l.starts_with([' ', '\t']) && l.trim_start().starts_with(['?', '&', '/'])) {
        url.push_str(lines[i].trim());
        i += 1;
    }
    let mut r = Request { method: method.into(), ..Default::default() };
    while let Some(l) = lines.get(i) {
        i += 1;
        let l = l.trim();
        if l.is_empty() {
            break;
        }
        if l.starts_with('#') || l.starts_with("//") {
            continue;
        }
        match l.split_once(':') {
            Some((k, v)) => r.headers.push(KeyValue::new(k.trim(), v.trim())),
            None => w.push(format!("unrecognised header line `{l}`")),
        }
    }
    if url.starts_with('/')
        && let Some(p) = r.headers.iter().position(|h| h.key.eq_ignore_ascii_case("host"))
    {
        url = format!("http://{}{url}", r.headers.remove(p).value);
    }
    (r.url, r.params) = split_url(&url);
    r.name = if title.is_empty() { format!("{} {}", r.method, r.url) } else { title };

    let mut body: Vec<&str> = vec![];
    let mut in_script = false;
    for l in &lines[i.min(lines.len())..] {
        let t = l.trim_start();
        if in_script {
            in_script = !t.contains("%}");
        } else if t.starts_with("> ") || t.starts_with(">{%") || t.starts_with(">> ") || t.starts_with("<> ") {
            w.push(format!("{}: response handlers and response references are not imported", r.name));
            in_script = t.contains("{%") && !t.contains("%}");
        } else {
            body.push(l);
        }
    }
    while body.last().is_some_and(|l| l.trim().is_empty()) {
        body.pop();
    }
    if let Some(p) = r.headers.iter().position(|h| h.key.eq_ignore_ascii_case("authorization")) {
        let v = r.headers[p].value.clone();
        let words: Vec<&str> = v.split_whitespace().collect();
        if words.len() == 3 && words[0].eq_ignore_ascii_case("basic") {
            r.auth = Auth::Basic { username: words[1].into(), password: words[2].into() };
            r.headers.remove(p);
        } else if words.len() == 2
            && words[0].eq_ignore_ascii_case("basic")
            && let Some((u, pw)) = STANDARD.decode(words[1]).ok().and_then(|b| String::from_utf8(b).ok()).and_then(|s| s.split_once(':').map(|(a, b)| (a.to_owned(), b.to_owned())))
        {
            r.auth = Auth::Basic { username: u, password: pw };
            r.headers.remove(p);
        }
    }
    if body.is_empty() {
        return Some(r);
    }
    let ct = header(&r.headers, "content-type").unwrap_or("").to_owned();
    let text = body.join("\n");
    r.body = if method == "GRAPHQL" || header(&r.headers, "x-request-type").is_some_and(|v| v.eq_ignore_ascii_case("graphql")) {
        r.method = "POST".into();
        let (q, v) = text.split_once("\n\n{").map_or((text.clone(), String::new()), |(q, v)| (q.to_owned(), format!("{{{v}")));
        Body::GraphQl { query: q, variables: v, operation: String::new() }
    } else if body.len() == 1 && text.starts_with("< ") {
        Body::Binary { path: text[2..].trim().into() }
    } else if ct.contains("x-www-form-urlencoded") {
        let joined: String = body.iter().map(|l| l.trim()).collect();
        Body::UrlEncoded { fields: parse_pairs(&joined).into_iter().map(|k| KeyValue::new(decode_form(k.key.trim()), decode_form(k.value.trim()))).collect() }
    } else {
        if body.iter().any(|l| l.starts_with("< ")) {
            w.push(format!("{}: file includes inside the body are kept as text", r.name));
        }
        let lang = if ct.is_empty() && text.trim_start().starts_with(['{', '[']) { RawLang::Json } else { lang_for_mime(&ct) };
        Body::Raw { lang, text }
    };
    Some(r)
}
