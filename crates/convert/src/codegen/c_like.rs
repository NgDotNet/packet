//! C, Objective-C, Swift, Go and Rust.
use super::*;

pub(super) fn libcurl(s: &Snip) -> String {
    let c = |x: &str| q(x, Lang::C);
    let mut out = String::from("#include <stdio.h>\n#include <curl/curl.h>\n\nint main(void) {\n  CURL *curl = curl_easy_init();\n  if (!curl) return 1;\n");
    out.push_str(&format!("  curl_easy_setopt(curl, CURLOPT_CUSTOMREQUEST, {});\n  curl_easy_setopt(curl, CURLOPT_URL, {});\n", c(&s.method), c(&s.url)));
    if s.method == "HEAD" {
        out.push_str("  curl_easy_setopt(curl, CURLOPT_NOBODY, 1L);\n");
    }
    out.push_str(&format!("  curl_easy_setopt(curl, CURLOPT_FOLLOWLOCATION, {}L);\n", i32::from(s.follow != Some(false))));
    if let Some(t) = s.timeout_ms {
        out.push_str(&format!("  curl_easy_setopt(curl, CURLOPT_TIMEOUT_MS, {t}L);\n"));
    }
    if s.insecure {
        out.push_str("  curl_easy_setopt(curl, CURLOPT_SSL_VERIFYPEER, 0L);\n  curl_easy_setopt(curl, CURLOPT_SSL_VERIFYHOST, 0L);\n");
    }
    out.push_str("  struct curl_slist *headers = NULL;\n");
    for (k, v) in &s.headers {
        // libcurl drops `Name:` but sends `Name;` as an empty header
        let h = if v.is_empty() { format!("{k};") } else { format!("{k}: {v}") };
        out.push_str(&format!("  headers = curl_slist_append(headers, {});\n", c(&h)));
    }
    out.push_str("  curl_easy_setopt(curl, CURLOPT_HTTPHEADER, headers);\n");
    let mut post = String::new();
    match &s.body {
        Payload::None => {}
        Payload::Text(t) => out.push_str(&format!("  static const char body[] = {};\n  curl_easy_setopt(curl, CURLOPT_POSTFIELDS, body);\n  curl_easy_setopt(curl, CURLOPT_POSTFIELDSIZE, (long)(sizeof(body) - 1));\n", c(t))),
        Payload::File(p) => {
            out.push_str(&format!("  FILE *file = fopen({}, \"rb\");\n  if (!file) return 1;\n  fseek(file, 0, SEEK_END);\n  long size = ftell(file);\n  rewind(file);\n  curl_easy_setopt(curl, CURLOPT_POST, 1L);\n  curl_easy_setopt(curl, CURLOPT_POSTFIELDSIZE, size);\n  curl_easy_setopt(curl, CURLOPT_READDATA, file);\n", c(p)));
            post.push_str("  fclose(file);\n");
        }
        Payload::Multipart(parts) => {
            out.push_str("  curl_mime *mime = curl_mime_init(curl);\n  curl_mimepart *part;\n");
            for p in parts {
                out.push_str(&format!("  part = curl_mime_addpart(mime);\n  curl_mime_name(part, {});\n", c(&p.name)));
                if p.file {
                    out.push_str(&format!("  curl_mime_filedata(part, {});\n  curl_mime_filename(part, {});\n", c(&p.value), c(&p.file_name)));
                } else {
                    out.push_str(&format!("  curl_mime_data(part, {}, CURL_ZERO_TERMINATED);\n", c(&p.value)));
                }
                if !p.content_type.is_empty() {
                    out.push_str(&format!("  curl_mime_type(part, {});\n", c(&p.content_type)));
                }
            }
            out.push_str("  curl_easy_setopt(curl, CURLOPT_MIMEPOST, mime);\n");
            post.push_str("  curl_mime_free(mime);\n");
        }
    }
    out.push_str("  CURLcode res = curl_easy_perform(curl);\n  if (res != CURLE_OK) fprintf(stderr, \"%s\\n\", curl_easy_strerror(res));\n");
    out.push_str(&post);
    out.push_str("  curl_slist_free_all(headers);\n  curl_easy_cleanup(curl);\n  return (int)res;\n}");
    out
}

pub(super) fn objc(s: &Snip) -> String {
    let o = |x: &str| format!("@{}", q(x, Lang::C));
    let mut out = String::from("#import <Foundation/Foundation.h>\n\nint main(void) {\n  @autoreleasepool {\n    dispatch_semaphore_t done = dispatch_semaphore_create(0);\n");
    out.push_str(&format!("    NSMutableURLRequest *request = [NSMutableURLRequest requestWithURL:[NSURL URLWithString:{}]];\n    [request setHTTPMethod:{}];\n", o(&s.url), o(&s.method)));
    if let Some(t) = s.timeout_secs() {
        out.push_str(&format!("    [request setTimeoutInterval:{t}];\n"));
    }
    for (k, v) in s.manual_headers() {
        out.push_str(&format!("    [request addValue:{} forHTTPHeaderField:{}];\n", o(&v), o(&k)));
    }
    let data = |t: &str| format!("[{} dataUsingEncoding:NSUTF8StringEncoding]", o(t));
    match &s.body {
        Payload::None => {}
        Payload::Text(t) => out.push_str(&format!("    [request setHTTPBody:{}];\n", data(t))),
        Payload::File(p) => out.push_str(&format!("    [request setHTTPBody:[NSData dataWithContentsOfFile:{}]];\n", o(p))),
        Payload::Multipart(parts) => {
            out.push_str("    NSMutableData *body = [NSMutableData data];\n");
            for seg in segments(parts) {
                match seg {
                    Seg::Lit(t) => out.push_str(&format!("    [body appendData:{}];\n", data(&t))),
                    Seg::File(p) => out.push_str(&format!("    [body appendData:[NSData dataWithContentsOfFile:{}]];\n", o(&p))),
                }
            }
            out.push_str("    [request setHTTPBody:body];\n");
        }
    }
    out.push_str("    NSURLSessionDataTask *task = [[NSURLSession sharedSession] dataTaskWithRequest:request\n      completionHandler:^(NSData *data, NSURLResponse *response, NSError *error) {\n        if (error) {\n          NSLog(@\"%@\", error);\n        } else {\n          NSLog(@\"%@\", [[NSString alloc] initWithData:data encoding:NSUTF8StringEncoding]);\n        }\n        dispatch_semaphore_signal(done);\n      }];\n    [task resume];\n    dispatch_semaphore_wait(done, DISPATCH_TIME_FOREVER);\n  }\n  return 0;\n}");
    out
}

pub(super) fn swift(s: &Snip) -> String {
    let w = |x: &str| q(x, Lang::Swift);
    let mut out = format!("import Foundation\n\nvar request = URLRequest(url: URL(string: {})!)\nrequest.httpMethod = {}\n", w(&s.url), w(&s.method));
    if let Some(t) = s.timeout_secs() {
        out.push_str(&format!("request.timeoutInterval = {t}\n"));
    }
    for (k, v) in s.manual_headers() {
        out.push_str(&format!("request.addValue({}, forHTTPHeaderField: {})\n", w(&v), w(&k)));
    }
    let file = |p: &str| format!("try Data(contentsOf: URL(fileURLWithPath: {}))", w(p));
    match &s.body {
        Payload::None => {}
        Payload::Text(t) => out.push_str(&format!("request.httpBody = Data({}.utf8)\n", w(t))),
        Payload::File(p) => out.push_str(&format!("request.httpBody = {}\n", file(p))),
        Payload::Multipart(parts) => {
            out.push_str("var body = Data()\n");
            for seg in segments(parts) {
                match seg {
                    Seg::Lit(t) => out.push_str(&format!("body.append(Data({}.utf8))\n", w(&t))),
                    Seg::File(p) => out.push_str(&format!("body.append({})\n", file(&p))),
                }
            }
            out.push_str("request.httpBody = body\n");
        }
    }
    out.push_str("\nlet semaphore = DispatchSemaphore(value: 0)\nlet task = URLSession.shared.dataTask(with: request) { data, response, error in\n    defer { semaphore.signal() }\n    guard let data = data else {\n        print(String(describing: error))\n        return\n    }\n    print(String(decoding: data, as: UTF8.self))\n}\ntask.resume()\nsemaphore.wait()");
    out
}

pub(super) fn go(s: &Snip) -> String {
    let g = |x: &str| q(x, Lang::Go);
    let mut imports = vec!["fmt", "io", "net/http"];
    let mut body = String::new();
    let mut reader = "nil";
    let check = "\tif err != nil {\n\t\tpanic(err)\n\t}\n";
    match &s.body {
        Payload::None => {}
        Payload::Text(t) => {
            imports.push("strings");
            body = format!("\tpayload := strings.NewReader({})\n", g(t));
            reader = "payload";
        }
        Payload::File(p) => {
            imports.push("os");
            body = format!("\tpayload, err := os.Open({})\n{check}\tdefer payload.Close()\n", g(p));
            reader = "payload";
        }
        Payload::Multipart(parts) => {
            imports.extend(["bytes", "mime/multipart"]);
            body = "\tpayload := &bytes.Buffer{}\n\twriter := multipart.NewWriter(payload)\n".into();
            for (i, p) in parts.iter().enumerate() {
                if !p.file && p.content_type.is_empty() {
                    body.push_str(&format!("\tif err := writer.WriteField({}, {}); err != nil {{\n\t\tpanic(err)\n\t}}\n", g(&p.name), g(&p.value)));
                    continue;
                }
                imports.push("net/textproto");
                let head = part_head(p);
                body.push_str(&format!("\theader{i} := textproto.MIMEHeader{{}}\n"));
                for h in head {
                    let (k, v) = h.split_once(": ").unwrap_or((&h, ""));
                    body.push_str(&format!("\theader{i}.Set({}, {})\n", g(k), g(v)));
                }
                body.push_str(&format!("\tpart{i}, err := writer.CreatePart(header{i})\n{check}"));
                if p.file {
                    imports.push("os");
                    body.push_str(&format!("\tfile{i}, err := os.Open({})\n{check}\tdefer file{i}.Close()\n\tif _, err := io.Copy(part{i}, file{i}); err != nil {{\n\t\tpanic(err)\n\t}}\n", g(&p.value)));
                } else {
                    body.push_str(&format!("\tif _, err := io.WriteString(part{i}, {}); err != nil {{\n\t\tpanic(err)\n\t}}\n", g(&p.value)));
                }
            }
            body.push_str("\tif err := writer.Close(); err != nil {\n\t\tpanic(err)\n\t}\n");
            reader = "payload";
        }
    }
    let mut client = vec![];
    if s.follow == Some(false) {
        client.push("\t\tCheckRedirect: func(*http.Request, []*http.Request) error { return http.ErrUseLastResponse },".to_owned());
    }
    if let Some(t) = s.timeout_ms {
        imports.push("time");
        client.push(format!("\t\tTimeout: {t} * time.Millisecond,"));
    }
    if s.insecure {
        imports.push("crypto/tls");
        client.push("\t\tTransport: &http.Transport{TLSClientConfig: &tls.Config{InsecureSkipVerify: true}},".to_owned());
    }
    imports.sort_unstable();
    imports.dedup();
    let mut out = format!("package main\n\nimport (\n{})\n\nfunc main() {{\n{body}", imports.iter().map(|i| format!("\t\"{i}\"\n")).collect::<String>());
    if client.is_empty() {
        out.push_str("\tclient := &http.Client{}\n");
    } else {
        out.push_str(&format!("\tclient := &http.Client{{\n{}\n\t}}\n", client.join("\n")));
    }
    out.push_str(&format!("\treq, err := http.NewRequest({}, {}, {reader})\n{check}", g(&s.method), g(&s.url)));
    for (k, v) in &s.headers {
        out.push_str(&format!("\treq.Header.Add({}, {})\n", g(k), g(v)));
    }
    if matches!(s.body, Payload::Multipart(_)) {
        out.push_str("\treq.Header.Set(\"Content-Type\", writer.FormDataContentType())\n");
    }
    out.push_str(&format!("\tres, err := client.Do(req)\n{check}\tdefer res.Body.Close()\n\n\tbody, err := io.ReadAll(res.Body)\n{check}\tfmt.Println(string(body))\n}}"));
    out
}

pub(super) fn rust(s: &Snip) -> String {
    let r = |x: &str| q(x, Lang::Rust);
    let mut out = String::from("#[tokio::main]\nasync fn main() -> Result<(), Box<dyn std::error::Error>> {\n    let client = reqwest::Client::builder()\n");
    if s.follow == Some(false) {
        out.push_str("        .redirect(reqwest::redirect::Policy::none())\n");
    }
    if let Some(t) = s.timeout_ms {
        out.push_str(&format!("        .timeout(std::time::Duration::from_millis({t}))\n"));
    }
    if s.insecure {
        out.push_str("        .danger_accept_invalid_certs(true)\n");
    }
    out.push_str("        .build()?;\n\n");
    if let Payload::Multipart(parts) = &s.body {
        out.push_str("    let form = reqwest::multipart::Form::new()");
        for p in parts {
            if !p.file && p.content_type.is_empty() {
                out.push_str(&format!("\n        .text({}, {})", r(&p.name), r(&p.value)));
                continue;
            }
            let source = if p.file { format!("bytes(std::fs::read({})?)", r(&p.value)) } else { format!("text({})", r(&p.value)) };
            let mut part = format!("reqwest::multipart::Part::{source}");
            if p.file {
                part.push_str(&format!(".file_name({})", r(&p.file_name)));
            }
            if !p.content_type.is_empty() {
                part.push_str(&format!(".mime_str({})?", r(&p.content_type)));
            }
            out.push_str(&format!("\n        .part({}, {part})", r(&p.name)));
        }
        out.push_str(";\n\n");
    }
    out.push_str(&format!("    let response = client\n        .request(reqwest::Method::from_bytes(b{})?, {})\n", r(&s.method), r(&s.url)));
    for (k, v) in &s.headers {
        out.push_str(&format!("        .header({}, {})\n", r(k), r(v)));
    }
    match &s.body {
        Payload::None => {}
        Payload::Text(t) => out.push_str(&format!("        .body({})\n", r(t))),
        Payload::File(p) => out.push_str(&format!("        .body(std::fs::read({})?)\n", r(p))),
        Payload::Multipart(_) => out.push_str("        .multipart(form)\n"),
    }
    out.push_str("        .send()\n        .await?;\n\n    println!(\"{}\", response.text().await?);\n    Ok(())\n}");
    out
}
