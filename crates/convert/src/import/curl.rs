use super::Imported;
use crate::util::*;
use anyhow::{Result, bail};
use packet_core::*;
use indexmap::IndexMap;

pub fn looks_like(t: &str) -> bool {
    let t = t.strip_prefix("$ ").unwrap_or(t);
    ["curl ", "curl\t", "curl\n", "curl\r", "curl.exe "].iter().any(|p| t.starts_with(p))
}

pub fn import(text: &str) -> Result<Imported> {
    let (reqs, warnings) = parse(text)?;
    if reqs.is_empty() {
        bail!("no URL found in the cURL command");
    }
    let mut c = Collection { name: "cURL import".into(), ..Default::default() };
    c.items = reqs.into_iter().map(|r| Item::Request(Box::new(r))).collect();
    Ok(Imported::one("curl", c, warnings))
}

fn is_cmd(text: &str) -> bool {
    text.contains("^\"") || text.lines().any(|l| l.trim_end().ends_with(" ^"))
}

/// Splits into commands, each a list of arguments.
#[allow(unused_assignments)]
fn tokenize_sh(s: &str) -> Result<Vec<Vec<String>>> {
    let mut cmds = vec![];
    let mut args: Vec<String> = vec![];
    let mut cur = String::new();
    let mut has = false;
    let mut it = s.chars().peekable();
    macro_rules! flush { () => { if has { args.push(std::mem::take(&mut cur)); } has = false; } }
    macro_rules! end { () => { flush!(); if !args.is_empty() { cmds.push(std::mem::take(&mut args)); } } }
    while let Some(c) = it.next() {
        match c {
            '\\' => match it.next() {
                Some('\n') => {}
                Some('\r') => { it.next_if_eq(&'\n'); }
                Some(x) => { cur.push(x); has = true; }
                None => {}
            },
            '\'' => {
                has = true;
                loop {
                    match it.next() {
                        Some('\'') => break,
                        Some(x) => cur.push(x),
                        None => bail!("unterminated single quote in cURL command"),
                    }
                }
            }
            '"' => {
                has = true;
                loop {
                    match it.next() {
                        Some('"') => break,
                        Some('\\') => match it.next() {
                            Some(x @ ('"' | '\\' | '$' | '`')) => cur.push(x),
                            Some('\n') => {}
                            Some(x) => { cur.push('\\'); cur.push(x); }
                            None => bail!("unterminated double quote in cURL command"),
                        },
                        Some(x) => cur.push(x),
                        None => bail!("unterminated double quote in cURL command"),
                    }
                }
            }
            '$' if it.peek() == Some(&'\'') => {
                it.next();
                has = true;
                ansi_c(&mut it, &mut cur)?;
            }
            '#' if !has => { for x in it.by_ref() { if x == '\n' { break; } } end!(); }
            ';' | '\n' => { end!(); }
            '&' | '|' if !has => { it.next_if_eq(&c); end!(); }
            c if c.is_whitespace() => { flush!(); }
            c => { cur.push(c); has = true; }
        }
    }
    end!();
    Ok(cmds)
}

fn ansi_c(it: &mut std::iter::Peekable<std::str::Chars>, out: &mut String) -> Result<()> {
    let hex = |it: &mut std::iter::Peekable<std::str::Chars>, n: usize| {
        let mut v = 0u32;
        let mut got = false;
        for _ in 0..n {
            match it.peek().and_then(|c| c.to_digit(16)) {
                Some(d) => { v = v * 16 + d; got = true; it.next(); }
                None => break,
            }
        }
        got.then_some(v)
    };
    loop {
        let Some(c) = it.next() else { bail!("unterminated $'...' quote") };
        match c {
            '\'' => return Ok(()),
            '\\' => match it.next() {
                Some('n') => out.push('\n'),
                Some('t') => out.push('\t'),
                Some('r') => out.push('\r'),
                Some('a') => out.push('\x07'),
                Some('b') => out.push('\x08'),
                Some('f') => out.push('\x0c'),
                Some('v') => out.push('\x0b'),
                Some('e') => out.push('\x1b'),
                Some('0') => out.push('\0'),
                Some(k @ ('x' | 'u' | 'U')) => {
                    let n = match k { 'x' => 2, 'u' => 4, _ => 8 };
                    match hex(it, n).and_then(char::from_u32) {
                        Some(ch) => out.push(ch),
                        None => { out.push('\\'); out.push(k); }
                    }
                }
                Some(x) => out.push(x),
                None => bail!("unterminated $'...' quote"),
            },
            x => out.push(x),
        }
    }
}

/// cmd.exe caret processing followed by the MSVCRT argument rules.
fn tokenize_cmd(s: &str) -> Vec<Vec<String>> {
    let mut lines: Vec<String> = vec![String::new()];
    let mut it = s.chars().filter(|c| *c != '\r').peekable();
    let mut quoted = false;
    while let Some(c) = it.next() {
        let line = lines.last_mut().expect("never empty");
        match c {
            '^' if !quoted => match it.next() {
                // line continuation: the following character is taken literally
                Some('\n') => { if let Some(n) = it.next() { line.push(n); } }
                Some(x) => line.push(x),
                None => {}
            },
            '"' => { quoted = !quoted; line.push(c); }
            '\n' if !quoted => lines.push(String::new()),
            x => line.push(x),
        }
    }
    lines.iter().map(|l| crt_split(l)).filter(|a| !a.is_empty()).collect()
}

fn crt_split(line: &str) -> Vec<String> {
    let ch: Vec<char> = line.chars().collect();
    let (mut args, mut cur, mut has, mut q, mut i) = (vec![], String::new(), false, false, 0);
    while i < ch.len() {
        match ch[i] {
            '\\' => {
                let mut n = 0;
                while i < ch.len() && ch[i] == '\\' { n += 1; i += 1; }
                if ch.get(i) == Some(&'"') {
                    cur.extend(std::iter::repeat_n('\\', n / 2));
                    if n % 2 == 1 { cur.push('"'); i += 1; }
                } else {
                    cur.extend(std::iter::repeat_n('\\', n));
                }
                has = true;
                continue;
            }
            '"' => {
                if q && ch.get(i + 1) == Some(&'"') { cur.push('"'); i += 1; } else { q = !q; }
                has = true;
            }
            c if c.is_whitespace() && !q => {
                if has { args.push(std::mem::take(&mut cur)); has = false; }
            }
            c => { cur.push(c); has = true; }
        }
        i += 1;
    }
    if has { args.push(cur); }
    args
}

#[derive(Default)]
struct Build {
    urls: Vec<String>,
    method: Option<String>,
    headers: Vec<KeyValue>,
    data: Vec<String>,
    data_file: Option<String>,
    json: bool,
    form: Vec<FormPart>,
    url_query: Vec<String>,
    user: Option<String>,
    auth_kind: &'static str,
    bearer: Option<String>,
    sigv4: Option<String>,
    get: bool,
    head: bool,
    upload: Option<String>,
    settings: RequestSettings,
}

const SHORT_WITH_ARG: &str = "XHdFuAebcTxmoKwrCEDhyYzPQt";
/// Flags whose argument is consumed and reported as unsupported.
const LONG_WITH_ARG: &[&str] = &["proxy", "proxy-user", "cert", "cert-type", "key", "key-type", "cacert", "capath", "pass", "resolve", "connect-to", "output", "write-out", "cookie-jar", "config", "dump-header", "retry", "retry-delay", "retry-max-time", "limit-rate", "range", "continue-at", "interface", "local-port", "stderr", "trace", "trace-ascii", "unix-socket", "ciphers", "tls-max", "curves", "noproxy", "preproxy", "speed-limit", "speed-time", "time-cond", "max-filesize", "keepalive-time", "expect100-timeout", "happy-eyeballs-timeout-ms", "dns-servers", "pinnedpubkey", "output-dir", "quote", "telnet-option", "ftp-port", "request-target", "etag-save", "etag-compare", "hsts", "alt-svc"];
/// Flags with no effect on the request itself.
const NOISE: &[&str] = &["silent", "show-error", "verbose", "include", "fail", "fail-with-body", "no-buffer", "progress-bar", "compressed", "globoff", "no-keepalive", "remote-name", "no-progress-meter", "path-as-is", "output", "write-out", "cookie-jar", "dump-header", "trace", "trace-ascii", "stderr", "create-dirs", "remote-header-name", "styled-output", "no-styled-output"];

fn long_of(c: char) -> &'static str {
    match c {
        'X' => "request", 'H' => "header", 'd' => "data", 'F' => "form", 'u' => "user", 'A' => "user-agent", 'e' => "referer",
        'b' => "cookie", 'c' => "cookie-jar", 'T' => "upload-file", 'x' => "proxy", 'm' => "max-time", 'o' => "output", 'K' => "config",
        'w' => "write-out", 'r' => "range", 'C' => "continue-at", 'E' => "cert", 'D' => "dump-header", 'G' => "get", 'I' => "head",
        'k' => "insecure", 'L' => "location", 's' => "silent", 'S' => "show-error", 'v' => "verbose", 'i' => "include", 'f' => "fail",
        'N' => "no-buffer", 'g' => "globoff", 'O' => "remote-name", 'J' => "remote-header-name", '#' => "progress-bar", _ => "",
    }
}

fn takes_arg(name: &str) -> bool {
    LONG_WITH_ARG.contains(&name) || matches!(name, "request" | "header" | "data" | "data-ascii" | "data-raw" | "data-binary" | "data-urlencode" | "json" | "form" | "form-string" | "user" | "user-agent" | "referer" | "cookie" | "upload-file" | "url" | "url-query" | "max-time" | "connect-timeout" | "max-redirs" | "oauth2-bearer" | "aws-sigv4")
}

pub fn parse(text: &str) -> Result<(Vec<Request>, Vec<String>)> {
    if text.len() > 4 << 20 {
        bail!("cURL command is too long");
    }
    let text = text.trim();
    let text = text.strip_prefix("$ ").unwrap_or(text);
    let cmds = if is_cmd(text) { tokenize_cmd(text) } else { tokenize_sh(text)? };
    let mut out = vec![];
    let mut warnings = vec![];
    if cmds.len() > 1_000 {
        bail!("more than 1000 commands");
    }
    for args in cmds {
        let mut it = args.into_iter().peekable();
        let prog = it.peek().cloned().unwrap_or_default();
        let base = prog.rsplit(['/', '\\']).next().unwrap_or("").to_ascii_lowercase();
        if base == "curl" || base == "curl.exe" {
            it.next();
        } else if !prog.starts_with('-') && !prog.contains("://") {
            warnings.push(format!("ignored non-curl command `{prog}`"));
            continue;
        }
        let mut b = Build::default();
        let mut options_done = false;
        while let Some(a) = it.next() {
            if options_done || a.len() < 2 || !a.starts_with('-') {
                b.urls.push(a);
            } else if a == "--" {
                options_done = true;
            } else if let Some(long) = a.strip_prefix("--") {
                if long == "next" {
                    finish(std::mem::take(&mut b), &mut out, &mut warnings);
                    continue;
                }
                let (name, inline) = match long.split_once('=') {
                    Some((n, v)) if takes_arg(n) => (n, Some(v.to_owned())),
                    _ => (long, None),
                };
                let val = if takes_arg(name) { inline.or_else(|| it.next()) } else { None };
                if takes_arg(name) && val.is_none() {
                    warnings.push(format!("--{name} is missing its value"));
                    continue;
                }
                apply(&mut b, name, val.unwrap_or_default(), &mut warnings);
            } else {
                let chars: Vec<char> = a.chars().skip(1).collect();
                for (i, c) in chars.iter().enumerate() {
                    if *c == ':' {
                        b.get = false;
                        warnings.push("ignored flag -:".into());
                    } else if SHORT_WITH_ARG.contains(*c) {
                        let rest: String = chars[i + 1..].iter().collect();
                        let val = if rest.is_empty() { it.next() } else { Some(rest) };
                        match val {
                            Some(v) if !long_of(*c).is_empty() => apply(&mut b, long_of(*c), v, &mut warnings),
                            _ => warnings.push(format!("ignored flag -{c}")),
                        }
                        break;
                    } else if long_of(*c).is_empty() {
                        warnings.push(format!("ignored flag -{c}"));
                    } else {
                        apply(&mut b, long_of(*c), String::new(), &mut warnings);
                    }
                }
            }
        }
        finish(b, &mut out, &mut warnings);
    }
    Ok((out, warnings))
}

fn read_ref(v: &str) -> Option<&str> {
    v.strip_prefix('@')
}

fn apply(b: &mut Build, name: &str, v: String, w: &mut Vec<String>) {
    match name {
        "request" => b.method = Some(v),
        "header" => {
            if let Some(f) = v.strip_prefix('@') {
                w.push(format!("headers from file `{f}` were not imported"));
            } else if let Some((k, val)) = v.split_once(':') {
                // `Name:` with nothing after removes a default header in curl
                if !val.trim().is_empty() {
                    b.headers.push(KeyValue::new(k.trim(), val.trim()));
                }
            } else if let Some(k) = v.strip_suffix(';') {
                b.headers.push(KeyValue::new(k.trim(), ""));
            } else {
                w.push("ignored malformed -H value".into());
            }
        }
        "data" | "data-ascii" | "data-binary" | "data-raw" | "json" => {
            b.json |= name == "json";
            match read_ref(&v) {
                Some(f) if name != "data-raw" => {
                    b.data_file = Some(f.to_owned());
                }
                _ => b.data.push(v),
            }
        }
        "data-urlencode" => {
            let enc = if let Some((k, val)) = v.split_once('=') {
                if k.is_empty() { encode_form(val) } else { format!("{k}={}", encode_form(val)) }
            } else if v.contains('@') {
                w.push(format!("--data-urlencode file reference `{v}` was kept as text"));
                encode_form(&v)
            } else {
                encode_form(&v)
            };
            b.data.push(enc);
        }
        "form" | "form-string" => match v.split_once('=') {
            None => w.push("ignored malformed -F value".into()),
            Some((k, val)) => b.form.push(form_part(k, val, name == "form-string", w)),
        },
        "user" => b.user = Some(v),
        "user-agent" => b.headers.push(KeyValue::new("User-Agent", v)),
        "referer" => b.headers.push(KeyValue::new("Referer", v.trim_end_matches(";auto"))),
        "cookie" => {
            if v.contains('=') { b.headers.push(KeyValue::new("Cookie", v)); } else { w.push(format!("cookie file `{v}` was not imported")); }
        }
        "upload-file" => b.upload = Some(v),
        "url" => b.urls.push(v),
        "url-query" => b.url_query.push(match v.strip_prefix('+') {
            Some(raw) => raw.to_owned(),
            None => match v.split_once('=') {
                Some(("", val)) => encode_form(val),
                Some((k, val)) => format!("{k}={}", encode_form(val)),
                None => encode_form(&v),
            },
        }),
        "max-time" => match v.parse::<f64>() {
            Ok(s) if s >= 0.0 => b.settings.timeout_ms = Some((s * 1000.0) as u64),
            _ => w.push("ignored invalid --max-time".into()),
        },
        "connect-timeout" => w.push("--connect-timeout has no equivalent and was ignored".into()),
        "max-redirs" => b.settings.max_redirects = v.parse().ok(),
        "oauth2-bearer" => b.bearer = Some(v),
        "aws-sigv4" => b.sigv4 = Some(v),
        "get" => b.get = true,
        "head" => b.head = true,
        "insecure" => b.settings.verify_tls = Some(false),
        "location" => b.settings.follow_redirects = Some(true),
        "location-trusted" => { b.settings.follow_redirects = Some(true); b.settings.keep_auth_on_redirect = Some(true); }
        "post301" | "post302" | "post303" => b.settings.keep_method_on_redirect = Some(true),
        "http1.0" | "http1.1" => b.settings.version = Some(HttpVersion::Http1),
        "http2" | "http2-prior-knowledge" => b.settings.version = Some(HttpVersion::Http2),
        "basic" => b.auth_kind = "basic",
        "digest" => b.auth_kind = "digest",
        "ntlm" => b.auth_kind = "ntlm",
        n if NOISE.contains(&n) => {}
        n => w.push(format!("ignored unsupported flag --{n}")),
    }
}

fn form_part(key: &str, val: &str, literal: bool, w: &mut Vec<String>) -> FormPart {
    let mut p = FormPart { key: key.into(), ..Default::default() };
    if literal {
        p.value = val.into();
        return p;
    }
    let is_file = val.starts_with('@') || val.starts_with('<');
    let body = if is_file { &val[1..] } else { val };
    // split off `;type=` / `;filename=` attributes, honouring a quoted first segment
    let (head, attrs) = if let Some(rest) = body.strip_prefix('"') {
        match rest.find('"') {
            Some(i) => (&rest[..i], &rest[i + 1..]),
            None => (body, ""),
        }
    } else {
        let cut = [";type=", ";filename=", ";headers="].iter().filter_map(|a| body.find(a)).min().unwrap_or(body.len());
        (&body[..cut], &body[cut..])
    };
    for a in attrs.split(';').filter(|a| !a.is_empty()) {
        match a.split_once('=') {
            Some(("type", t)) => p.content_type = t.into(),
            Some(("filename", f)) => p.file_name = f.trim_matches('"').into(),
            _ => w.push(format!("ignored form attribute `{a}`")),
        }
    }
    if val.starts_with('@') {
        p.is_file = true;
        p.files = vec![head.into()];
    } else {
        if val.starts_with('<') {
            w.push(format!("form field `{key}` reads its value from a file; kept as `<{head}`"));
            p.value = format!("<{head}");
        } else {
            p.value = head.into();
        }
    }
    p
}

fn finish(b: Build, out: &mut Vec<Request>, w: &mut Vec<String>) {
    let has_anything = !b.urls.is_empty();
    if !has_anything {
        if !b.headers.is_empty() || !b.data.is_empty() {
            w.push("command without a URL was skipped".into());
        }
        return;
    }
    // every URL gets its own copy of the headers and data
    const MAX_URLS: usize = 50;
    if b.urls.len() > MAX_URLS {
        w.push(format!("only the first {MAX_URLS} URLs of a command were imported"));
    }
    for url in b.urls.iter().take(MAX_URLS) {
        let url = if url.contains("://") || url.starts_with("{{") { url.clone() } else { format!("http://{url}") };
        let (mut base, mut params) = split_url(&url);
        let mut r = Request { headers: b.headers.clone(), settings: b.settings.clone(), ..Default::default() };
        // credentials embedded in the URL
        let mut url_user = None;
        if let Some(s) = base.find("://") {
            let rest = &base[s + 3..];
            let end = rest.find('/').unwrap_or(rest.len());
            if let Some(at) = rest[..end].rfind('@') {
                url_user = Some(decode_form(&rest[..at]));
                base = format!("{}{}", &base[..s + 3], &rest[at + 1..]);
            }
        }
        for q in &b.url_query {
            params.extend(parse_pairs(q));
        }
        let mut method = "GET";
        if b.get {
            params.extend(parse_pairs(&b.data.join("&")));
        } else if !b.form.is_empty() {
            method = "POST";
            r.body = Body::FormData { parts: b.form.clone() };
            r.headers.retain(|h| !(h.key.eq_ignore_ascii_case("content-type") && h.value.starts_with("multipart/")));
        } else if let Some(f) = &b.data_file {
            method = "POST";
            if !b.data.is_empty() {
                w.push("only the file part of the mixed -d data was imported".into());
            }
            r.body = Body::Binary { path: f.clone() };
        } else if !b.data.is_empty() {
            method = "POST";
            r.body = data_body(&b, &mut r.headers);
        } else if let Some(f) = &b.upload {
            method = "PUT";
            r.body = Body::Binary { path: f.clone() };
        }
        if b.json && header(&r.headers, "accept").is_none() {
            r.headers.push(KeyValue::new("Accept", "application/json"));
        }
        if b.head {
            method = "HEAD";
        }
        r.method = b.method.clone().unwrap_or_else(|| method.to_owned()).to_ascii_uppercase();
        r.auth = auth_of(&b, url_user, &mut r.headers, w);
        r.url = base;
        r.params = params;
        let path = r.url.split_once("://").map_or(r.url.as_str(), |x| x.1);
        r.name = path.split_once('/').map(|x| format!("/{}", x.1)).filter(|p| p != "/").unwrap_or_else(|| path.trim_end_matches('/').to_owned());
        out.push(r);
    }
}

fn data_body(b: &Build, headers: &mut Vec<KeyValue>) -> Body {
    let text = b.data.join(if b.json { "" } else { "&" });
    let ct = header(headers, "content-type").map(str::to_ascii_lowercase);
    if b.json {
        if ct.is_none() {
            headers.push(KeyValue::new("Content-Type", "application/json"));
        }
        return Body::Raw { lang: RawLang::Json, text };
    }
    match ct {
        Some(c) if !c.contains("x-www-form-urlencoded") => Body::Raw { lang: lang_for_mime(&c), text },
        ct => {
            let t = text.trim_start();
            let form_like = !t.starts_with(['{', '[', '<']) && !text.contains('\n') && text.split('&').all(|p| p.contains('='));
            if form_like {
                let fields = parse_pairs(&text).into_iter().map(|f| KeyValue::new(decode_form(&f.key), decode_form(&f.value))).collect();
                Body::UrlEncoded { fields }
            } else {
                // curl labels any -d payload as a form; keep what would be sent
                if ct.is_none() {
                    headers.push(KeyValue::new("Content-Type", "application/x-www-form-urlencoded"));
                }
                let lang = if t.starts_with(['{', '[']) { RawLang::Json } else { RawLang::Text };
                Body::Raw { lang, text }
            }
        }
    }
}

fn auth_of(b: &Build, url_user: Option<String>, headers: &mut Vec<KeyValue>, w: &mut Vec<String>) -> Auth {
    let user = b.user.clone().or(url_user);
    let split = |u: &str| {
        let (a, p) = u.split_once(':').unwrap_or((u, ""));
        (a.to_owned(), p.to_owned())
    };
    if let Some(spec) = &b.sigv4 {
        let parts: Vec<&str> = spec.split(':').collect();
        let (access, secret) = split(user.as_deref().unwrap_or(""));
        let mut params = IndexMap::new();
        params.insert("accessKey".to_owned(), access);
        params.insert("secretKey".to_owned(), secret);
        params.insert("region".to_owned(), parts.get(2).copied().unwrap_or("us-east-1").to_owned());
        params.insert("service".to_owned(), parts.get(3).copied().unwrap_or("execute-api").to_owned());
        if let Some(i) = headers.iter().position(|h| h.key.eq_ignore_ascii_case("x-amz-security-token")) {
            params.insert("sessionToken".to_owned(), headers.remove(i).value);
        }
        return Auth::AwsV4 { params };
    }
    if let Some(t) = &b.bearer {
        return Auth::Bearer { token: t.clone() };
    }
    if let Some(u) = user {
        let (username, password) = split(&u);
        if password.is_empty() && !u.contains(':') {
            w.push("no password given with -u; curl would prompt for one".into());
        }
        return match b.auth_kind {
            "digest" | "ntlm" => {
                let params: IndexMap<String, String> = [("username".to_owned(), username), ("password".to_owned(), password)].into_iter().collect();
                if b.auth_kind == "digest" { Auth::Digest { params } } else { Auth::Ntlm { params } }
            }
            _ => Auth::Basic { username, password },
        };
    }
    Auth::Inherit
}
