//! Request-to-source snippets for 34 targets.
use crate::util::*;
use packet_core::*;

mod c_like;
mod js;
mod jvm;
mod other;
mod script;
mod shell;

#[derive(Clone, Copy, Debug)]
pub struct Target { pub id: &'static str, pub label: &'static str, pub syntax: &'static str }

type Gen = fn(&Snip) -> String;

macro_rules! targets {
    ($(($id:literal, $label:literal, $syntax:literal, $f:path)),* $(,)?) => {
        pub const TARGETS: &[Target] = &[$(Target { id: $id, label: $label, syntax: $syntax }),*];
        fn generator(id: &str) -> Option<Gen> {
            match id { $($id => Some($f),)* _ => None }
        }
    };
}

targets![
    ("csharp-httpclient", "C# - HttpClient", "csharp", jvm::csharp_httpclient),
    ("csharp-restsharp", "C# - RestSharp", "csharp", jvm::csharp_restsharp),
    ("curl", "cURL", "bash", shell::curl),
    ("dart-dio", "Dart - dio", "dart", other::dart_dio),
    ("dart-http", "Dart - http", "dart", other::dart_http),
    ("go-native", "Go - Native", "go", c_like::go),
    ("http", "HTTP", "http", shell::http_raw),
    ("java-okhttp", "Java - OkHttp", "java", jvm::java_okhttp),
    ("java-unirest", "Java - Unirest", "java", jvm::java_unirest),
    ("javascript-fetch", "JavaScript - Fetch", "javascript", js::fetch),
    ("javascript-jquery", "JavaScript - jQuery", "javascript", js::jquery),
    ("javascript-xhr", "JavaScript - XHR", "javascript", js::xhr),
    ("kotlin-okhttp", "Kotlin - OkHttp", "kotlin", jvm::kotlin_okhttp),
    ("c-libcurl", "C - libcurl", "c", c_like::libcurl),
    ("nodejs-axios", "NodeJs - Axios", "javascript", js::axios),
    ("nodejs-native", "NodeJs - Native", "javascript", js::node_native),
    ("nodejs-request", "NodeJs - Request", "javascript", js::node_request),
    ("nodejs-unirest", "NodeJs - Unirest", "javascript", js::node_unirest),
    ("objc-nsurlsession", "Objective-C - NSURLSession", "objectivec", c_like::objc),
    ("ocaml-cohttp", "OCaml - Cohttp", "ocaml", other::ocaml),
    ("php-curl", "PHP - cURL", "php", script::php_curl),
    ("php-guzzle", "PHP - Guzzle", "php", script::php_guzzle),
    ("php-httprequest2", "PHP - HTTP_Request2", "php", script::php_request2),
    ("php-pecl-http", "PHP - pecl_http", "php", script::php_pecl),
    ("powershell-restmethod", "PowerShell - RestMethod", "powershell", other::powershell),
    ("python-http-client", "Python - http.client", "python", script::python_http_client),
    ("python-requests", "Python - Requests", "python", script::python_requests),
    ("r-httr", "R - httr", "r", other::r_httr),
    ("r-rcurl", "R - RCurl", "r", other::r_rcurl),
    ("ruby-nethttp", "Ruby - Net::HTTP", "ruby", script::ruby),
    ("rust-reqwest", "Rust - reqwest", "rust", c_like::rust),
    ("shell-httpie", "Shell - HTTPie", "bash", shell::httpie),
    ("shell-wget", "Shell - wget", "bash", shell::wget),
    ("swift-urlsession", "Swift - URLSession", "swift", c_like::swift),
];

/// `req` has variables resolved and auth already applied as headers/params.
pub fn generate(target_id: &str, req: &Request) -> anyhow::Result<String> {
    let f = generator(target_id).ok_or_else(|| anyhow::anyhow!("unknown code generation target `{target_id}`"))?;
    if !matches!(req.protocol, Protocol::Http) {
        anyhow::bail!("code generation supports HTTP and GraphQL requests only");
    }
    let mut out = f(&Snip::new(req)?);
    while out.ends_with('\n') {
        out.pop();
    }
    Ok(out)
}

pub(crate) struct Part {
    pub name: String,
    /// Text value, or the path when `file` is set.
    pub value: String,
    pub file: bool,
    pub content_type: String,
    pub file_name: String,
}

pub(crate) enum Payload {
    None,
    Text(String),
    Multipart(Vec<Part>),
    File(String),
}

/// Piece of a hand-assembled multipart body.
pub(crate) enum Seg {
    Lit(String),
    File(String),
}

pub(crate) const BOUNDARY: &str = "----PacketBoundary7MA4YWxkTrZu0gW";

pub(crate) struct Snip {
    pub method: String,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: Payload,
    pub follow: Option<bool>,
    pub insecure: bool,
    pub timeout_ms: Option<u64>,
}

fn one_line(s: &str) -> String {
    s.replace(['\r', '\n', '\0'], " ")
}

impl Snip {
    fn new(r: &Request) -> anyhow::Result<Self> {
        let method: String = r.method.trim().chars().filter(|c| c.is_ascii_alphanumeric() || "-_.!+*".contains(*c)).collect();
        let method = if method.is_empty() { "GET".to_owned() } else { method.to_ascii_uppercase() };
        let mut headers: Vec<(String, String)> = r.headers.iter().filter(|h| h.enabled && !h.key.trim().is_empty()).map(|h| (one_line(h.key.trim()).replace(':', ""), one_line(&h.value))).collect();
        let has_ct = headers.iter().any(|h| h.0.eq_ignore_ascii_case("content-type"));
        let mut default_ct = |v: &str| {
            if !has_ct {
                headers.push(("Content-Type".into(), v.into()));
            }
        };
        let body = match &r.body {
            Body::None => Payload::None,
            Body::Raw { text, .. } if text.is_empty() => Payload::None,
            Body::Raw { lang, text } => {
                default_ct(lang.mime());
                Payload::Text(text.clone())
            }
            Body::UrlEncoded { fields } => {
                default_ct("application/x-www-form-urlencoded");
                Payload::Text(form_body(fields))
            }
            Body::GraphQl { query, variables, operation } => {
                default_ct("application/json");
                let mut o = serde_json::Map::new();
                o.insert("query".into(), query.clone().into());
                if !variables.trim().is_empty() {
                    // invalid JSON is passed through as a string so the server can report it
                    o.insert("variables".into(), serde_json::from_str(variables).unwrap_or_else(|_| variables.clone().into()));
                }
                if !operation.is_empty() {
                    o.insert("operationName".into(), operation.clone().into());
                }
                Payload::Text(serde_json::Value::Object(o).to_string())
            }
            Body::Binary { path } => {
                default_ct("application/octet-stream");
                Payload::File(path.clone())
            }
            Body::FormData { parts } => {
                // the boundary belongs to whatever builds the body
                headers.retain(|h| !h.0.eq_ignore_ascii_case("content-type"));
                let mut out = vec![];
                for p in parts.iter().filter(|p| p.enabled && !p.key.is_empty()) {
                    let base = Part { name: p.key.clone(), value: p.value.clone(), file: false, content_type: one_line(&p.content_type), file_name: String::new() };
                    if p.is_file {
                        for f in &p.files {
                            let name = if p.file_name.is_empty() { f.rsplit(['/', '\\']).next().unwrap_or("file").to_owned() } else { p.file_name.clone() };
                            out.push(Part { name: base.name.clone(), value: f.clone(), file: true, content_type: base.content_type.clone(), file_name: name });
                        }
                    } else {
                        out.push(base);
                    }
                }
                Payload::Multipart(out)
            }
        };
        Ok(Self { method, url: full_url(r), headers, body, follow: r.settings.follow_redirects, insecure: r.settings.verify_tls == Some(false), timeout_ms: r.settings.timeout_ms.filter(|t| *t > 0) })
    }

    pub fn timeout_secs(&self) -> Option<u64> {
        self.timeout_ms.map(|t| t.div_ceil(1000))
    }
    pub fn has_body(&self) -> bool {
        !matches!(self.body, Payload::None)
    }
    pub fn content_type(&self) -> Option<&str> {
        self.headers.iter().find(|h| h.0.eq_ignore_ascii_case("content-type")).map(|h| h.1.as_str())
    }
    /// Headers with repeated names combined, for map-based APIs.
    pub fn merged(&self) -> Vec<(String, String)> {
        let mut out: Vec<(String, String)> = vec![];
        for (k, v) in &self.headers {
            match out.iter_mut().find(|x| x.0.eq_ignore_ascii_case(k)) {
                Some(x) => {
                    x.1.push_str(if k.eq_ignore_ascii_case("cookie") { "; " } else { ", " });
                    x.1.push_str(v);
                }
                None => out.push((k.clone(), v.clone())),
            }
        }
        out
    }
    /// Headers including the multipart content type, for hand-assembled bodies.
    pub fn manual_headers(&self) -> Vec<(String, String)> {
        let mut h = self.merged();
        if matches!(self.body, Payload::Multipart(_)) {
            h.push(("Content-Type".into(), format!("multipart/form-data; boundary={BOUNDARY}")));
        }
        h
    }
    /// `(https, authority, path-and-query)`.
    pub fn split(&self) -> (bool, &str, String) {
        let (scheme, rest) = self.url.split_once("://").unwrap_or(("http", &self.url));
        let end = rest.find(['/', '?']).unwrap_or(rest.len());
        let path = &rest[end..];
        let path = path.split('#').next().unwrap_or("");
        let path = if path.starts_with('/') { path.to_owned() } else { format!("/{path}") };
        let authority = &rest[..end];
        (scheme.eq_ignore_ascii_case("https"), authority.rsplit('@').next().unwrap_or(authority), path)
    }
}

/// Disposition parameter value as browsers encode it.
pub(crate) fn disp(s: &str) -> String {
    s.replace('"', "%22").replace('\r', "%0D").replace('\n', "%0A")
}
pub(crate) fn part_head(p: &Part) -> Vec<String> {
    let mut d = format!("Content-Disposition: form-data; name=\"{}\"", disp(&p.name));
    if p.file {
        d.push_str(&format!("; filename=\"{}\"", disp(&p.file_name)));
    }
    let mut out = vec![d];
    if !p.content_type.is_empty() {
        out.push(format!("Content-Type: {}", p.content_type));
    } else if p.file {
        out.push("Content-Type: application/octet-stream".into());
    }
    out
}
pub(crate) fn segments(parts: &[Part]) -> Vec<Seg> {
    let mut out = vec![];
    let mut lit = String::new();
    for p in parts {
        lit.push_str(&format!("--{BOUNDARY}\r\n{}\r\n\r\n", part_head(p).join("\r\n")));
        if p.file {
            out.push(Seg::Lit(std::mem::take(&mut lit)));
            out.push(Seg::File(p.value.clone()));
        } else {
            lit.push_str(&p.value);
        }
        lit.push_str("\r\n");
    }
    lit.push_str(&format!("--{BOUNDARY}--\r\n"));
    out.push(Seg::Lit(lit));
    out
}

// ---- string literals ----

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Lang { Js, Java, Kotlin, CSharp, Go, Swift, Dart, Rust, Python, Ruby, C, OCaml, R }

/// A double-quoted string literal.
pub(crate) fn q(s: &str, lang: Lang) -> String {
    use Lang::*;
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '$' if matches!(lang, Kotlin | Dart) => out.push_str("\\$"),
            '#' if lang == Ruby => out.push_str("\\#"),
            // trigraphs
            '?' if lang == C => out.push_str("\\?"),
            c if (c as u32) < 0x20 || c == '\x7f' => {
                let n = c as u32;
                out.push_str(&match lang {
                    Js | Kotlin | CSharp => format!("\\u{n:04x}"),
                    // Java expands \u before lexing, so only octal is safe
                    Java | C => format!("\\{n:03o}"),
                    Swift | Dart | Rust => format!("\\u{{{n:x}}}"),
                    Go | Python | Ruby | R => format!("\\x{n:02x}"),
                    OCaml => format!("\\{n:03}"),
                });
            }
            '\u{2028}' | '\u{2029}' if lang == Js => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// PHP single-quoted literal.
pub(crate) fn php(s: &str) -> String {
    format!("'{}'", s.replace('\\', "\\\\").replace('\'', "\\'"))
}
/// POSIX shell single-quoted word.
pub(crate) fn sh(s: &str) -> String {
    format!("'{}'", s.replace('\0', "").replace('\'', "'\\''"))
}
/// PowerShell treats typographic quotes as quote characters too.
pub(crate) fn ps(s: &str) -> String {
    let mut out = String::from("'");
    for c in s.chars() {
        out.push(c);
        if matches!(c, '\'' | '\u{2018}' | '\u{2019}' | '\u{201a}' | '\u{201b}') {
            out.push(c);
        }
    }
    out.push('\'');
    out
}
