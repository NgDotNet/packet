use super::*;

fn j(s: &str) -> String {
    q(s, Lang::Js)
}
fn object(rows: &[(String, String)], indent: &str) -> String {
    if rows.is_empty() {
        return "{}".into();
    }
    let body: Vec<String> = rows.iter().map(|(k, v)| format!("{indent}  {}: {}", j(k), j(v))).collect();
    format!("{{\n{}\n{indent}}}", body.join(",\n"))
}

/// Browser `FormData`; files come from a file input.
fn browser_form(parts: &[Part]) -> String {
    let mut out = String::from("const formData = new FormData();\n");
    for (i, p) in parts.iter().enumerate() {
        if p.file {
            out.push_str(&format!("// select {} in this input\nconst file{i} = document.querySelectorAll('input[type=\"file\"]')[0].files[0];\nformData.append({}, file{i}, {});\n", j(&p.value).replace('\n', " "), j(&p.name), j(&p.file_name)));
        } else {
            out.push_str(&format!("formData.append({}, {});\n", j(&p.name), j(&p.value)));
        }
    }
    out
}
fn browser_body(s: &Snip) -> (String, Option<&'static str>) {
    match &s.body {
        Payload::None => (String::new(), None),
        Payload::Text(t) => (format!("const body = {};\n\n", j(t)), Some("body")),
        Payload::File(p) => (format!("// select {} in a file input\nconst body = document.querySelector('input[type=\"file\"]').files[0];\n\n", j(p)), Some("body")),
        Payload::Multipart(p) => (browser_form(p) + "\n", Some("formData")),
    }
}

pub(super) fn fetch(s: &Snip) -> String {
    let mut out = String::from("const headers = new Headers();\n");
    for (k, v) in &s.headers {
        out.push_str(&format!("headers.append({}, {});\n", j(k), j(v)));
    }
    let (pre, body) = browser_body(s);
    out.push('\n');
    out.push_str(&pre);
    let mut opts = vec![format!("  method: {}", j(&s.method)), "  headers".into()];
    if let Some(b) = body {
        opts.push(if b == "body" { "  body".into() } else { format!("  body: {b}") });
    }
    opts.push(format!("  redirect: \"{}\"", if s.follow == Some(false) { "manual" } else { "follow" }));
    if let Some(t) = s.timeout_ms {
        opts.push(format!("  signal: AbortSignal.timeout({t})"));
    }
    out.push_str(&format!("const options = {{\n{}\n}};\n\nfetch({}, options)\n  .then((response) => response.text())\n  .then((result) => console.log(result))\n  .catch((error) => console.error(error));", opts.join(",\n"), j(&s.url)));
    out
}

pub(super) fn jquery(s: &Snip) -> String {
    let (pre, body) = browser_body(s);
    let mut opts = vec![format!("  url: {}", j(&s.url)), format!("  method: {}", j(&s.method)), format!("  headers: {}", object(&s.merged(), "  "))];
    if let Some(t) = s.timeout_ms {
        opts.push(format!("  timeout: {t}"));
    }
    if let Some(b) = body {
        opts.push(format!("  data: {b}"));
        opts.push("  processData: false".into());
        if !matches!(s.body, Payload::Text(_)) {
            opts.push("  contentType: false".into());
        }
    }
    format!("{pre}const settings = {{\n{}\n}};\n\n$.ajax(settings).done(function (response) {{\n  console.log(response);\n}});", opts.join(",\n"))
}

pub(super) fn xhr(s: &Snip) -> String {
    let (pre, body) = browser_body(s);
    let mut out = pre;
    out.push_str("const xhr = new XMLHttpRequest();\nxhr.addEventListener(\"readystatechange\", function () {\n  if (this.readyState === this.DONE) {\n    console.log(this.responseText);\n  }\n});\n\n");
    out.push_str(&format!("xhr.open({}, {});\n", j(&s.method), j(&s.url)));
    if let Some(t) = s.timeout_ms {
        out.push_str(&format!("xhr.timeout = {t};\n"));
    }
    for (k, v) in &s.headers {
        out.push_str(&format!("xhr.setRequestHeader({}, {});\n", j(k), j(v)));
    }
    out.push_str(&format!("\nxhr.send({});", body.unwrap_or("")));
    out
}

fn node_form(parts: &[Part]) -> String {
    let mut out = String::from("const data = new FormData();\n");
    for p in parts {
        let ct = if p.content_type.is_empty() { String::new() } else { format!(", contentType: {}", j(&p.content_type)) };
        if p.file {
            out.push_str(&format!("data.append({}, fs.createReadStream({}), {{ filename: {}{ct} }});\n", j(&p.name), j(&p.value), j(&p.file_name)));
        } else if ct.is_empty() {
            out.push_str(&format!("data.append({}, {});\n", j(&p.name), j(&p.value)));
        } else {
            out.push_str(&format!("data.append({}, {}, {{{} }});\n", j(&p.name), j(&p.value), &ct[1..]));
        }
    }
    out
}

pub(super) fn axios(s: &Snip) -> String {
    let mut pre = String::from("const axios = require(\"axios\");\n");
    let mut headers: Vec<String> = s.merged().iter().map(|(k, v)| format!("    {}: {}", j(k), j(v))).collect();
    let mut data = None;
    match &s.body {
        Payload::None => {}
        Payload::Text(t) => data = Some(j(t)),
        Payload::File(p) => {
            pre.push_str("const fs = require(\"fs\");\n");
            data = Some(format!("fs.readFileSync({})", j(p)));
        }
        Payload::Multipart(parts) => {
            pre.push_str("const fs = require(\"fs\");\nconst FormData = require(\"form-data\");\n");
            pre.push('\n');
            pre.push_str(&node_form(parts));
            headers.push("    ...data.getHeaders()".into());
            data = Some("data".into());
        }
    }
    if s.insecure {
        pre.push_str("const https = require(\"https\");\n");
    }
    let mut cfg = vec![format!("  method: {}", j(&s.method)), format!("  url: {}", j(&s.url)), format!("  headers: {{\n{}\n  }}", headers.join(",\n")), format!("  maxRedirects: {}", if s.follow == Some(false) { 0 } else { 10 })];
    if let Some(t) = s.timeout_ms {
        cfg.push(format!("  timeout: {t}"));
    }
    if s.insecure {
        cfg.push("  httpsAgent: new https.Agent({ rejectUnauthorized: false })".into());
    }
    if let Some(d) = data {
        cfg.push(format!("  data: {d}"));
    }
    format!("{pre}\nconst config = {{\n{}\n}};\n\naxios(config)\n  .then((response) => console.log(response.data))\n  .catch((error) => console.error(error));", cfg.join(",\n"))
}

pub(super) fn node_native(s: &Snip) -> String {
    let module = if s.split().0 { "https" } else { "http" };
    let mut out = format!("const {module} = require(\"{module}\");\n");
    let body = match &s.body {
        Payload::None => None,
        Payload::Text(t) => Some(j(t)),
        Payload::File(p) => {
            out.push_str("const fs = require(\"fs\");\n");
            Some(format!("fs.readFileSync({})", j(p)))
        }
        Payload::Multipart(parts) => {
            out.push_str("const fs = require(\"fs\");\n");
            let segs: Vec<String> = segments(parts).iter().map(|x| match x {
                Seg::Lit(t) => format!("  Buffer.from({})", j(t)),
                Seg::File(p) => format!("  fs.readFileSync({})", j(p)),
            }).collect();
            Some(format!("Buffer.concat([\n{}\n])", segs.join(",\n")))
        }
    };
    if let Some(b) = &body {
        out.push_str(&format!("\nconst body = {b};\n"));
    }
    let mut headers: Vec<String> = s.manual_headers().iter().map(|(k, v)| format!("    {}: {}", j(k), j(v))).collect();
    if body.is_some() {
        headers.push("    \"Content-Length\": Buffer.byteLength(body)".into());
    }
    let mut opts = vec![format!("  method: {}", j(&s.method)), format!("  headers: {{\n{}\n  }}", headers.join(",\n"))];
    if s.insecure {
        opts.push("  rejectUnauthorized: false".into());
    }
    if let Some(t) = s.timeout_ms {
        opts.push(format!("  timeout: {t}"));
    }
    out.push_str(&format!("\nconst options = {{\n{}\n}};\n\nconst req = {module}.request({}, options, (res) => {{\n  const chunks = [];\n  res.on(\"data\", (chunk) => chunks.push(chunk));\n  res.on(\"end\", () => console.log(Buffer.concat(chunks).toString()));\n}});\nreq.on(\"error\", (error) => console.error(error));\n", opts.join(",\n"), j(&s.url)));
    if s.timeout_ms.is_some() {
        out.push_str("req.on(\"timeout\", () => req.destroy(new Error(\"timeout\")));\n");
    }
    if body.is_some() {
        out.push_str("req.write(body);\n");
    }
    out.push_str("req.end();");
    out
}

pub(super) fn node_request(s: &Snip) -> String {
    let mut pre = String::from("const request = require(\"request\");\n");
    let mut opts = vec![format!("  method: {}", j(&s.method)), format!("  url: {}", j(&s.url)), format!("  headers: {}", object(&s.merged(), "  "))];
    match &s.body {
        Payload::None => {}
        Payload::Text(t) => opts.push(format!("  body: {}", j(t))),
        Payload::File(p) => {
            pre.push_str("const fs = require(\"fs\");\n");
            opts.push(format!("  body: fs.readFileSync({})", j(p)));
        }
        Payload::Multipart(parts) => {
            pre.push_str("const fs = require(\"fs\");\n");
            // arrays keep repeated field names
            let mut names: Vec<&str> = vec![];
            for p in parts {
                if !names.contains(&p.name.as_str()) {
                    names.push(&p.name);
                }
            }
            let fields: Vec<String> = names.iter().map(|n| {
                let values: Vec<String> = parts.iter().filter(|p| p.name == *n).map(|p| {
                    let ct = if p.content_type.is_empty() { String::new() } else { format!(", contentType: {}", j(&p.content_type)) };
                    if p.file {
                        format!("{{ value: fs.createReadStream({}), options: {{ filename: {}{ct} }} }}", j(&p.value), j(&p.file_name))
                    } else if ct.is_empty() {
                        j(&p.value)
                    } else {
                        format!("{{ value: {}, options: {{{} }} }}", j(&p.value), &ct[1..])
                    }
                }).collect();
                let v = if values.len() == 1 { values[0].clone() } else { format!("[{}]", values.join(", ")) };
                format!("    {}: {v}", j(n))
            }).collect();
            opts.push(format!("  formData: {{\n{}\n  }}", fields.join(",\n")));
        }
    }
    if s.follow == Some(false) {
        opts.push("  followRedirect: false".into());
    }
    if s.insecure {
        opts.push("  strictSSL: false".into());
    }
    if let Some(t) = s.timeout_ms {
        opts.push(format!("  timeout: {t}"));
    }
    format!("{pre}\nconst options = {{\n{}\n}};\n\nrequest(options, function (error, response) {{\n  if (error) throw new Error(error);\n  console.log(response.body);\n}});", opts.join(",\n"))
}

pub(super) fn node_unirest(s: &Snip) -> String {
    let mut pre = String::from("const unirest = require(\"unirest\");\n");
    let mut chain = vec![format!("  .headers({})", object(&s.merged(), "  "))];
    match &s.body {
        Payload::None => {}
        Payload::Text(t) => chain.push(format!("  .send({})", j(t))),
        Payload::File(p) => {
            pre.push_str("const fs = require(\"fs\");\n");
            chain.push(format!("  .send(fs.readFileSync({}))", j(p)));
        }
        Payload::Multipart(parts) => {
            for p in parts {
                if p.file {
                    chain.push(format!("  .attach({}, {})", j(&p.name), j(&p.value)));
                } else {
                    chain.push(format!("  .field({}, {})", j(&p.name), j(&p.value)));
                }
            }
        }
    }
    if s.follow == Some(false) {
        chain.push("  .followRedirect(false)".into());
    }
    if s.insecure {
        chain.push("  .strictSSL(false)".into());
    }
    if let Some(t) = s.timeout_ms {
        chain.push(format!("  .timeout({t})"));
    }
    format!("{pre}\nunirest({}, {})\n{}\n  .end(function (res) {{\n    if (res.error) throw new Error(res.error);\n    console.log(res.raw_body);\n  }});", j(&s.method), j(&s.url), chain.join("\n"))
}
