use super::*;

fn join(lines: Vec<String>) -> String {
    lines.join(" \\\n  ")
}

pub(super) fn curl(s: &Snip) -> String {
    let mut first = String::from("curl");
    if s.follow != Some(false) {
        first.push_str(" --location");
    }
    if s.insecure {
        first.push_str(" --insecure");
    }
    if let Some(t) = s.timeout_secs() {
        first.push_str(&format!(" --max-time {t}"));
    }
    if s.url.contains(['{', '}', '[', ']']) {
        first.push_str(" --globoff");
    }
    if s.method == "HEAD" {
        first.push_str(" --head");
    } else if s.method != "GET" || s.has_body() {
        first.push_str(&format!(" --request {}", s.method));
    }
    let mut l = vec![format!("{first} {}", sh(&s.url))];
    for (k, v) in &s.headers {
        l.push(format!("--header {}", sh(&if v.is_empty() { format!("{k};") } else { format!("{k}: {v}") })));
    }
    match &s.body {
        Payload::None => {}
        Payload::Text(t) => l.push(format!("--data-raw {}", sh(t))),
        Payload::File(p) => l.push(format!("--data-binary {}", sh(&format!("@{p}")))),
        Payload::Multipart(parts) => {
            for p in parts {
                let quoted = |x: &str| format!("\"{}\"", x.replace('\\', "\\\\").replace('"', "\\\""));
                if p.file {
                    let mut v = format!("{}=@{}", p.name, quoted(&p.value));
                    if !p.content_type.is_empty() {
                        v.push_str(&format!(";type={}", p.content_type));
                    }
                    if p.value.rsplit(['/', '\\']).next() != Some(&p.file_name) {
                        v.push_str(&format!(";filename={}", quoted(&p.file_name)));
                    }
                    l.push(format!("--form {}", sh(&v)));
                } else if p.content_type.is_empty() {
                    l.push(format!("--form-string {}", sh(&format!("{}={}", p.name, p.value))));
                } else {
                    l.push(format!("--form {}", sh(&format!("{}={};type={}", p.name, quoted(&p.value), p.content_type))));
                }
            }
        }
    }
    join(l)
}

pub(super) fn http_raw(s: &Snip) -> String {
    let (_, host, path) = s.split();
    let mut out = format!("{} {} HTTP/1.1\n", s.method, path);
    if !s.headers.iter().any(|h| h.0.eq_ignore_ascii_case("host")) {
        out.push_str(&format!("Host: {}\n", one_line(host)));
    }
    for (k, v) in s.manual_headers() {
        out.push_str(&format!("{k}: {v}\n"));
    }
    match &s.body {
        Payload::None => {}
        Payload::Text(t) => out.push_str(&format!("Content-Length: {}\n\n{t}", t.len())),
        Payload::File(p) => out.push_str(&format!("\n<contents of {}>", one_line(p))),
        Payload::Multipart(parts) => {
            out.push('\n');
            for seg in segments(parts) {
                match seg {
                    Seg::Lit(t) => out.push_str(&t.replace("\r\n", "\n")),
                    Seg::File(p) => out.push_str(&format!("<contents of {}>", one_line(&p))),
                }
            }
        }
    }
    out
}

pub(super) fn httpie(s: &Snip) -> String {
    let mut first = String::from("http");
    if s.follow != Some(false) {
        first.push_str(" --follow");
    }
    if s.insecure {
        first.push_str(" --verify=no");
    }
    if let Some(t) = s.timeout_secs() {
        first.push_str(&format!(" --timeout={t}"));
    }
    if matches!(s.body, Payload::Multipart(_)) {
        first.push_str(" --multipart");
    }
    let mut l = vec![format!("{first} {} {}", s.method, sh(&s.url))];
    for (k, v) in s.merged() {
        l.push(sh(&if v.is_empty() { format!("{k};") } else { format!("{k}:{v}") }));
    }
    // separators inside a field name must be backslash-escaped
    let key = |k: &str| k.replace('\\', "\\\\").replace(':', "\\:").replace('=', "\\=").replace('@', "\\@");
    match &s.body {
        Payload::None => {}
        Payload::Text(t) => l.push(format!("--raw {}", sh(t))),
        Payload::File(p) => l.push(sh(&format!("@{p}"))),
        Payload::Multipart(parts) => {
            for p in parts {
                let ct = if p.content_type.is_empty() { String::new() } else { format!(";type={}", p.content_type) };
                let sep = if p.file { "@" } else { "=" };
                l.push(sh(&format!("{}{sep}{}{}", key(&p.name), p.value, if p.file { ct } else { String::new() })));
            }
        }
    }
    join(l)
}

pub(super) fn wget(s: &Snip) -> String {
    let mut pre = String::new();
    let mut l = vec![format!("wget --quiet --output-document=- --method={}", s.method)];
    if s.follow == Some(false) {
        l.push("--max-redirect=0".into());
    }
    if s.insecure {
        l.push("--no-check-certificate".into());
    }
    if let Some(t) = s.timeout_secs() {
        l.push(format!("--timeout={t}"));
    }
    for (k, v) in s.manual_headers() {
        l.push(format!("--header={}", sh(&format!("{k}: {v}"))));
    }
    match &s.body {
        Payload::None => {}
        Payload::Text(t) => l.push(format!("--body-data={}", sh(t))),
        Payload::File(p) => l.push(format!("--body-file={}", sh(p))),
        Payload::Multipart(parts) => {
            pre = format!("boundary={}\nbody=$(mktemp)\n{{\n", sh(BOUNDARY));
            for p in parts {
                pre.push_str("  printf -- '--%s\\r\\n' \"$boundary\"\n");
                let head: Vec<String> = part_head(p).iter().map(|h| sh(h)).collect();
                pre.push_str(&format!("  printf '%s\\r\\n' {} ''\n", head.join(" ")));
                if p.file {
                    pre.push_str(&format!("  cat -- {}\n  printf '\\r\\n'\n", sh(&p.value)));
                } else {
                    pre.push_str(&format!("  printf '%s\\r\\n' {}\n", sh(&p.value)));
                }
            }
            pre.push_str("  printf -- '--%s--\\r\\n' \"$boundary\"\n} > \"$body\"\n\n");
            l.push("--body-file=\"$body\"".into());
        }
    }
    l.push(sh(&s.url));
    pre + &join(l)
}
