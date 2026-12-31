//! Python, Ruby and PHP.
use super::*;

fn py(s: &str) -> String {
    q(s, Lang::Python)
}

pub(super) fn python_requests(s: &Snip) -> String {
    let mut out = format!("import requests\n\nurl = {}\nheaders = {{\n", py(&s.url));
    for (k, v) in s.merged() {
        out.push_str(&format!("    {}: {},\n", py(&k), py(&v)));
    }
    out.push_str("}\n");
    let mut args = vec![py(&s.method), "url".into(), "headers=headers".into()];
    match &s.body {
        Payload::None => {}
        Payload::Text(t) => {
            out.push_str(&format!("payload = {}\n", py(t)));
            args.push("data=payload.encode(\"utf-8\")".into());
        }
        Payload::File(p) => {
            out.push_str(&format!("payload = open({}, \"rb\")\n", py(p)));
            args.push("data=payload".into());
        }
        Payload::Multipart(parts) => {
            out.push_str("files = [\n");
            for p in parts {
                let ct = if p.content_type.is_empty() { String::new() } else { format!(", {}", py(&p.content_type)) };
                if p.file {
                    out.push_str(&format!("    ({}, ({}, open({}, \"rb\"){ct})),\n", py(&p.name), py(&p.file_name), py(&p.value)));
                } else {
                    out.push_str(&format!("    ({}, (None, {}{ct})),\n", py(&p.name), py(&p.value)));
                }
            }
            out.push_str("]\n");
            args.push("files=files".into());
        }
    }
    if s.follow == Some(false) {
        args.push("allow_redirects=False".into());
    }
    if let Some(t) = s.timeout_secs() {
        args.push(format!("timeout={t}"));
    }
    if s.insecure {
        args.push("verify=False".into());
    }
    out.push_str(&format!("\nresponse = requests.request({})\nprint(response.text)", args.join(", ")));
    out
}

pub(super) fn python_http_client(s: &Snip) -> String {
    let (https, host, path) = s.split();
    let mut out = String::from("import http.client\n");
    if s.insecure && https {
        out.push_str("import ssl\n");
    }
    let mut args = vec![py(host)];
    if let Some(t) = s.timeout_secs() {
        args.push(format!("timeout={t}"));
    }
    if s.insecure && https {
        args.push("context=ssl._create_unverified_context()".into());
    }
    out.push_str(&format!("\nconn = http.client.{}({})\n", if https { "HTTPSConnection" } else { "HTTPConnection" }, args.join(", ")));
    let read = |p: &str| format!("open({}, \"rb\").read()", py(p));
    let body = match &s.body {
        Payload::None => "None",
        Payload::Text(t) => {
            out.push_str(&format!("payload = {}.encode(\"utf-8\")\n", py(t)));
            "payload"
        }
        Payload::File(p) => {
            out.push_str(&format!("payload = {}\n", read(p)));
            "payload"
        }
        Payload::Multipart(parts) => {
            out.push_str("payload = b\"\".join([\n");
            for seg in segments(parts) {
                match seg {
                    Seg::Lit(t) => out.push_str(&format!("    {}.encode(\"utf-8\"),\n", py(&t))),
                    Seg::File(p) => out.push_str(&format!("    {},\n", read(&p))),
                }
            }
            out.push_str("])\n");
            "payload"
        }
    };
    out.push_str("headers = {\n");
    for (k, v) in s.manual_headers() {
        out.push_str(&format!("    {}: {},\n", py(&k), py(&v)));
    }
    out.push_str(&format!("}}\nconn.request({}, {}, {body}, headers)\nres = conn.getresponse()\nprint(res.read().decode(\"utf-8\"))", py(&s.method), py(&path)));
    out
}

pub(super) fn ruby(s: &Snip) -> String {
    let r = |x: &str| q(x, Lang::Ruby);
    let mut out = String::from("require \"uri\"\nrequire \"net/http\"\n");
    if s.insecure {
        out.push_str("require \"openssl\"\n");
    }
    out.push_str(&format!("\nurl = URI({})\n\nhttp = Net::HTTP.new(url.host, url.port)\nhttp.use_ssl = url.scheme == \"https\"\n", r(&s.url)));
    if s.insecure {
        out.push_str("http.verify_mode = OpenSSL::SSL::VERIFY_NONE\n");
    }
    if let Some(t) = s.timeout_secs() {
        out.push_str(&format!("http.read_timeout = {t}\n"));
    }
    out.push_str(&format!("\nrequest = Net::HTTPGenericRequest.new({}, {}, {}, url)\n", r(&s.method), s.has_body(), s.method != "HEAD"));
    for (k, v) in s.merged() {
        out.push_str(&format!("request[{}] = {}\n", r(&k), r(&v)));
    }
    match &s.body {
        Payload::None => {}
        Payload::Text(t) => out.push_str(&format!("request.body = {}\n", r(t))),
        Payload::File(p) => out.push_str(&format!("request.body = File.binread({})\n", r(p))),
        Payload::Multipart(parts) => {
            out.push_str("form = [\n");
            for p in parts {
                let mut o = vec![];
                if p.file {
                    o.push(format!("filename: {}", r(&p.file_name)));
                }
                if !p.content_type.is_empty() {
                    o.push(format!("content_type: {}", r(&p.content_type)));
                }
                let value = if p.file { format!("File.open({}, \"rb\")", r(&p.value)) } else { r(&p.value) };
                let extra = if o.is_empty() { String::new() } else { format!(", {{ {} }}", o.join(", ")) };
                out.push_str(&format!("  [{}, {value}{extra}],\n", r(&p.name)));
            }
            out.push_str("]\nrequest.set_form(form, \"multipart/form-data\")\n");
        }
    }
    out.push_str("\nresponse = http.request(request)\nputs response.read_body");
    out
}

fn php_headers(rows: &[(String, String)], indent: &str) -> String {
    rows.iter().map(|(k, v)| format!("{indent}{} => {},\n", php(k), php(v))).collect()
}

pub(super) fn php_curl(s: &Snip) -> String {
    let mut out = String::from("<?php\n\n$curl = curl_init();\n\ncurl_setopt_array($curl, [\n");
    out.push_str(&format!("    CURLOPT_URL => {},\n    CURLOPT_RETURNTRANSFER => true,\n    CURLOPT_CUSTOMREQUEST => {},\n    CURLOPT_FOLLOWLOCATION => {},\n", php(&s.url), php(&s.method), s.follow != Some(false)));
    if let Some(t) = s.timeout_ms {
        out.push_str(&format!("    CURLOPT_TIMEOUT_MS => {t},\n"));
    }
    if s.insecure {
        out.push_str("    CURLOPT_SSL_VERIFYPEER => false,\n    CURLOPT_SSL_VERIFYHOST => 0,\n");
    }
    if s.method == "HEAD" {
        out.push_str("    CURLOPT_NOBODY => true,\n");
    }
    match &s.body {
        Payload::None => {}
        Payload::Text(t) => out.push_str(&format!("    CURLOPT_POSTFIELDS => {},\n", php(t))),
        Payload::File(p) => out.push_str(&format!("    CURLOPT_POSTFIELDS => file_get_contents({}),\n", php(p))),
        Payload::Multipart(parts) => {
            out.push_str("    CURLOPT_POSTFIELDS => [\n");
            let mut seen = std::collections::HashMap::new();
            for p in parts {
                // PHP arrays need distinct keys for repeated fields
                let n = seen.entry(p.name.clone()).or_insert(0);
                let key = if *n == 0 { p.name.clone() } else { format!("{}[{n}]", p.name) };
                *n += 1;
                if p.file {
                    out.push_str(&format!("        {} => new CURLFile({}, {}, {}),\n", php(&key), php(&p.value), php(&p.content_type), php(&p.file_name)));
                } else {
                    out.push_str(&format!("        {} => {},\n", php(&key), php(&p.value)));
                }
            }
            out.push_str("    ],\n");
        }
    }
    out.push_str("    CURLOPT_HTTPHEADER => [\n");
    for (k, v) in &s.headers {
        let h = if v.is_empty() { format!("{k};") } else { format!("{k}: {v}") };
        out.push_str(&format!("        {},\n", php(&h)));
    }
    out.push_str("    ],\n]);\n\n$response = curl_exec($curl);\ncurl_close($curl);\necho $response;");
    out
}

pub(super) fn php_guzzle(s: &Snip) -> String {
    let mut out = String::from("<?php\n\nrequire 'vendor/autoload.php';\n\n$client = new \\GuzzleHttp\\Client();\n\n$options = [\n    'headers' => [\n");
    out.push_str(&php_headers(&s.merged(), "        "));
    out.push_str("    ],\n");
    match &s.body {
        Payload::None => {}
        Payload::Text(t) => out.push_str(&format!("    'body' => {},\n", php(t))),
        Payload::File(p) => out.push_str(&format!("    'body' => fopen({}, 'r'),\n", php(p))),
        Payload::Multipart(parts) => {
            out.push_str("    'multipart' => [\n");
            for p in parts {
                let contents = if p.file { format!("fopen({}, 'r')", php(&p.value)) } else { php(&p.value) };
                let mut extra = String::new();
                if p.file {
                    extra.push_str(&format!(", 'filename' => {}", php(&p.file_name)));
                }
                if !p.content_type.is_empty() {
                    extra.push_str(&format!(", 'headers' => ['Content-Type' => {}]", php(&p.content_type)));
                }
                out.push_str(&format!("        ['name' => {}, 'contents' => {contents}{extra}],\n", php(&p.name)));
            }
            out.push_str("    ],\n");
        }
    }
    if s.follow == Some(false) {
        out.push_str("    'allow_redirects' => false,\n");
    }
    if let Some(t) = s.timeout_secs() {
        out.push_str(&format!("    'timeout' => {t},\n"));
    }
    if s.insecure {
        out.push_str("    'verify' => false,\n");
    }
    out.push_str(&format!("];\n\n$response = $client->request({}, {}, $options);\necho $response->getBody();", php(&s.method), php(&s.url)));
    out
}

pub(super) fn php_request2(s: &Snip) -> String {
    let mut out = format!("<?php\n\nrequire_once 'HTTP/Request2.php';\n\n$request = new HTTP_Request2();\n$request->setUrl({});\n$request->setMethod({});\n", php(&s.url), php(&s.method));
    out.push_str(&format!("$request->setConfig(['follow_redirects' => {}", s.follow != Some(false)));
    if let Some(t) = s.timeout_secs() {
        out.push_str(&format!(", 'timeout' => {t}"));
    }
    if s.insecure {
        out.push_str(", 'ssl_verify_peer' => false, 'ssl_verify_host' => false");
    }
    out.push_str("]);\n$request->setHeader([\n");
    out.push_str(&php_headers(&s.merged(), "    "));
    out.push_str("]);\n");
    match &s.body {
        Payload::None => {}
        Payload::Text(t) => out.push_str(&format!("$request->setBody({});\n", php(t))),
        Payload::File(p) => out.push_str(&format!("$request->setBody(file_get_contents({}));\n", php(p))),
        Payload::Multipart(parts) => {
            for p in parts {
                if p.file {
                    let ct = if p.content_type.is_empty() { "null".into() } else { php(&p.content_type) };
                    out.push_str(&format!("$request->addUpload({}, {}, {}, {ct});\n", php(&p.name), php(&p.value), php(&p.file_name)));
                } else {
                    out.push_str(&format!("$request->addPostParameter({}, {});\n", php(&p.name), php(&p.value)));
                }
            }
        }
    }
    out.push_str("try {\n    $response = $request->send();\n    echo $response->getBody();\n} catch (HTTP_Request2_Exception $e) {\n    echo 'Error: ' . $e->getMessage();\n}");
    out
}

pub(super) fn php_pecl(s: &Snip) -> String {
    let mut out = format!("<?php\n\n$client = new http\\Client;\n$request = new http\\Client\\Request;\n$request->setRequestUrl({});\n$request->setRequestMethod({});\n", php(&s.url), php(&s.method));
    match &s.body {
        Payload::None => {}
        Payload::Text(_) | Payload::File(_) => {
            out.push_str("$body = new http\\Message\\Body;\n");
            match &s.body {
                Payload::Text(t) => out.push_str(&format!("$body->append({});\n", php(t))),
                Payload::File(p) => out.push_str(&format!("$body->append(file_get_contents({}));\n", php(p))),
                _ => {}
            }
            out.push_str("$request->setBody($body);\n");
        }
        Payload::Multipart(parts) => {
            out.push_str("$body = new http\\Message\\Body;\n$body->addForm([\n");
            for p in parts.iter().filter(|p| !p.file) {
                out.push_str(&format!("    {} => {},\n", php(&p.name), php(&p.value)));
            }
            out.push_str("], [\n");
            for p in parts.iter().filter(|p| p.file) {
                let ct = if p.content_type.is_empty() { "application/octet-stream" } else { &p.content_type };
                out.push_str(&format!("    ['name' => {}, 'type' => {}, 'file' => {}],\n", php(&p.name), php(ct), php(&p.value)));
            }
            out.push_str("]);\n$request->setBody($body);\n");
        }
    }
    let mut opts = vec![format!("'redirect' => {}", if s.follow == Some(false) { 0 } else { 10 })];
    if let Some(t) = s.timeout_secs() {
        opts.push(format!("'timeout' => {t}"));
    }
    if s.insecure {
        opts.push("'ssl' => ['verifypeer' => false, 'verifyhost' => false]".into());
    }
    out.push_str(&format!("$request->setOptions([{}]);\n$request->setHeaders([\n", opts.join(", ")));
    out.push_str(&php_headers(&s.merged(), "    "));
    out.push_str("]);\n$client->enqueue($request)->send();\necho $client->getResponse()->getBody();");
    out
}
