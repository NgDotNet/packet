//! Dart, OCaml, PowerShell and R.
use super::*;

fn d(s: &str) -> String {
    q(s, Lang::Dart)
}
fn dart_map(rows: &[(String, String)], indent: &str) -> String {
    let body: String = rows.iter().map(|(k, v)| format!("{indent}  {}: {},\n", d(k), d(v))).collect();
    format!("{{\n{body}{indent}}}")
}

pub(super) fn dart_http(s: &Snip) -> String {
    let mut imports = String::from("import 'package:http/http.dart' as http;\n");
    let mut body = format!("  var headers = {};\n", dart_map(&s.merged(), "  "));
    let class = if matches!(s.body, Payload::Multipart(_)) { "MultipartRequest" } else { "Request" };
    body.push_str(&format!("  var request = http.{class}({}, Uri.parse({}));\n", d(&s.method), d(&s.url)));
    match &s.body {
        Payload::None => {}
        Payload::Text(t) => body.push_str(&format!("  request.body = {};\n", d(t))),
        Payload::File(p) => {
            imports.insert_str(0, "import 'dart:io';\n");
            body.push_str(&format!("  request.bodyBytes = await File({}).readAsBytes();\n", d(p)));
        }
        Payload::Multipart(parts) => {
            for p in parts {
                if p.file {
                    body.push_str(&format!("  request.files.add(await http.MultipartFile.fromPath({}, {}, filename: {}));\n", d(&p.name), d(&p.value), d(&p.file_name)));
                } else {
                    body.push_str(&format!("  request.fields[{}] = {};\n", d(&p.name), d(&p.value)));
                }
            }
        }
    }
    body.push_str("  request.headers.addAll(headers);\n");
    if s.follow == Some(false) {
        body.push_str("  request.followRedirects = false;\n");
    }
    let timeout = s.timeout_ms.map(|t| format!(".timeout(const Duration(milliseconds: {t}))")).unwrap_or_default();
    format!("{imports}\nvoid main() async {{\n{body}\n  http.StreamedResponse response = await request.send(){timeout};\n  print(await response.stream.bytesToString());\n}}")
}

pub(super) fn dart_dio(s: &Snip) -> String {
    let mut imports = String::from("import 'package:dio/dio.dart';\n");
    let mut body = format!("  var headers = {};\n", dart_map(&s.merged(), "  "));
    let mut data = None;
    match &s.body {
        Payload::None => {}
        Payload::Text(t) => {
            body.push_str(&format!("  var data = {};\n", d(t)));
            data = Some("data");
        }
        Payload::File(p) => {
            imports.insert_str(0, "import 'dart:io';\n");
            body.push_str(&format!("  var data = File({}).openRead();\n", d(p)));
            data = Some("data");
        }
        Payload::Multipart(parts) => {
            body.push_str("  var data = FormData();\n");
            for p in parts {
                if p.file {
                    body.push_str(&format!("  data.files.add(MapEntry({}, await MultipartFile.fromFile({}, filename: {})));\n", d(&p.name), d(&p.value), d(&p.file_name)));
                } else {
                    body.push_str(&format!("  data.fields.add(MapEntry({}, {}));\n", d(&p.name), d(&p.value)));
                }
            }
            data = Some("data");
        }
    }
    let mut opts = vec![format!("      method: {},", d(&s.method)), "      headers: headers,".into()];
    if s.follow == Some(false) {
        opts.push("      followRedirects: false,".into());
    }
    if let Some(t) = s.timeout_ms {
        opts.push(format!("      receiveTimeout: const Duration(milliseconds: {t}),"));
    }
    let data = data.map(|x| format!("    data: {x},\n")).unwrap_or_default();
    format!("{imports}\nvoid main() async {{\n{body}\n  var dio = Dio();\n  var response = await dio.request(\n    {},\n    options: Options(\n{}\n    ),\n{data}  );\n  print(response.data);\n}}", d(&s.url), opts.join("\n"))
}

pub(super) fn ocaml(s: &Snip) -> String {
    let o = |x: &str| q(x, Lang::OCaml);
    let mut out = format!("open Lwt\nopen Cohttp\nopen Cohttp_lwt_unix\n\nlet uri = Uri.of_string {}\n\nlet headers = Header.of_list [\n", o(&s.url));
    for (k, v) in s.manual_headers() {
        out.push_str(&format!("  ({}, {});\n", o(&k), o(&v)));
    }
    out.push_str("]\n\n");
    let read = |p: &str| format!("In_channel.with_open_bin {} In_channel.input_all", o(p));
    let body = match &s.body {
        Payload::None => "",
        Payload::Text(t) => {
            out.push_str(&format!("let body = Cohttp_lwt.Body.of_string {}\n\n", o(t)));
            " ~body"
        }
        Payload::File(p) => {
            out.push_str(&format!("let body = Cohttp_lwt.Body.of_string ({})\n\n", read(p)));
            " ~body"
        }
        Payload::Multipart(parts) => {
            out.push_str("let body = Cohttp_lwt.Body.of_string (String.concat \"\" [\n");
            for seg in segments(parts) {
                match seg {
                    Seg::Lit(t) => out.push_str(&format!("  {};\n", o(&t))),
                    Seg::File(p) => out.push_str(&format!("  {};\n", read(&p))),
                }
            }
            out.push_str("])\n\n");
            " ~body"
        }
    };
    out.push_str(&format!("let () =\n  Lwt_main.run\n    (Client.call ~headers{body} (Code.method_of_string {}) uri\n     >>= fun (_response, body) -> Cohttp_lwt.Body.to_string body\n     >|= print_endline)", o(&s.method)));
    out
}

pub(super) fn powershell(s: &Snip) -> String {
    let mut out = String::from("$headers = New-Object \"System.Collections.Generic.Dictionary[[String],[String]]\"\n");
    for (k, v) in s.merged().iter().filter(|h| !h.0.eq_ignore_ascii_case("content-type")) {
        out.push_str(&format!("$headers.Add({}, {})\n", ps(k), ps(v)));
    }
    let mut args = vec![];
    if ["GET", "HEAD", "POST", "PUT", "DELETE", "OPTIONS", "PATCH", "TRACE", "MERGE"].contains(&s.method.as_str()) {
        args.push(format!("-Method {}", ps(&s.method)));
    } else {
        args.push(format!("-CustomMethod {}", ps(&s.method)));
    }
    args.push("-Headers $headers".into());
    if let Some(ct) = s.content_type() {
        args.push(format!("-ContentType {}", ps(ct)));
    }
    match &s.body {
        Payload::None => {}
        Payload::Text(t) => {
            out.push_str(&format!("\n$body = {}\n", ps(t)));
            args.push("-Body $body".into());
        }
        Payload::File(p) => args.push(format!("-InFile {}", ps(p))),
        Payload::Multipart(parts) => {
            out.push_str("\n$multipart = [System.Net.Http.MultipartFormDataContent]::new()\n");
            for (i, p) in parts.iter().enumerate() {
                if p.file {
                    out.push_str(&format!("$part{i} = [System.Net.Http.StreamContent]::new([System.IO.File]::OpenRead({}))\n", ps(&p.value)));
                } else {
                    out.push_str(&format!("$part{i} = [System.Net.Http.StringContent]::new({})\n", ps(&p.value)));
                }
                if !p.content_type.is_empty() {
                    out.push_str(&format!("$part{i}.Headers.Remove('Content-Type') | Out-Null\n$part{i}.Headers.TryAddWithoutValidation('Content-Type', {}) | Out-Null\n", ps(&p.content_type)));
                }
                if p.file {
                    out.push_str(&format!("$multipart.Add($part{i}, {}, {})\n", ps(&p.name), ps(&p.file_name)));
                } else {
                    out.push_str(&format!("$multipart.Add($part{i}, {})\n", ps(&p.name)));
                }
            }
            args.push("-Body $multipart".into());
        }
    }
    if s.follow == Some(false) {
        args.push("-MaximumRedirection 0".into());
    }
    if let Some(t) = s.timeout_secs() {
        args.push(format!("-TimeoutSec {t}"));
    }
    if s.insecure {
        args.push("-SkipCertificateCheck".into());
    }
    out.push_str(&format!("\n$response = Invoke-RestMethod {} {}\n$response | ConvertTo-Json", ps(&s.url), args.join(" ")));
    out
}

fn r(s: &str) -> String {
    // R strings cannot hold NUL
    q(&s.replace('\0', ""), Lang::R)
}
fn r_vector(rows: &[(String, String)]) -> String {
    if rows.is_empty() {
        return "character(0)".into();
    }
    let body: Vec<String> = rows.iter().map(|(k, v)| format!("  {} = {}", r(k), r(v))).collect();
    format!("c(\n{}\n)", body.join(",\n"))
}

pub(super) fn r_httr(s: &Snip) -> String {
    let mut out = format!("library(httr)\n\nheaders <- {}\n", r_vector(&s.merged()));
    let mut args = vec![r(&s.method), format!("url = {}", r(&s.url))];
    match &s.body {
        Payload::None => {}
        Payload::Text(t) => {
            out.push_str(&format!("body <- {}\n", r(t)));
            args.push("body = body".into());
        }
        Payload::File(p) => args.push(format!("body = upload_file({})", r(p))),
        Payload::Multipart(parts) => {
            let rows: Vec<String> = parts.iter().map(|p| {
                let ct = if p.content_type.is_empty() { String::new() } else { format!(", type = {}", r(&p.content_type)) };
                if p.file { format!("  {} = upload_file({}{ct})", r(&p.name), r(&p.value)) } else { format!("  {} = {}", r(&p.name), r(&p.value)) }
            }).collect();
            out.push_str(&format!("body <- list(\n{}\n)\n", rows.join(",\n")));
            args.push("body = body".into());
            args.push("encode = \"multipart\"".into());
        }
    }
    args.push("add_headers(.headers = headers)".into());
    if s.follow == Some(false) {
        args.push("config(followlocation = 0)".into());
    }
    if let Some(t) = s.timeout_secs() {
        args.push(format!("timeout({t})"));
    }
    if s.insecure {
        args.push("config(ssl_verifypeer = 0, ssl_verifyhost = 0)".into());
    }
    out.push_str(&format!("\nresponse <- VERB({})\ncat(content(response, \"text\"))", args.join(", ")));
    out
}

pub(super) fn r_rcurl(s: &Snip) -> String {
    let mut out = format!("library(RCurl)\n\nheaders <- {}\n", r_vector(&s.merged()));
    let mut opts = vec![format!("customrequest = {}", r(&s.method)), "httpheader = headers".into(), format!("followlocation = {}", if s.follow == Some(false) { "FALSE" } else { "TRUE" })];
    if let Some(t) = s.timeout_ms {
        opts.push(format!("timeout.ms = {t}"));
    }
    if s.insecure {
        opts.push("ssl.verifypeer = FALSE".into());
        opts.push("ssl.verifyhost = FALSE".into());
    }
    if let Payload::Multipart(parts) = &s.body {
        let rows: Vec<String> = parts.iter().map(|p| {
            let ct = if p.content_type.is_empty() { String::new() } else { format!(", contentType = {}", r(&p.content_type)) };
            if p.file { format!("  {} = fileUpload({}{ct})", r(&p.name), r(&p.value)) } else { format!("  {} = {}", r(&p.name), r(&p.value)) }
        }).collect();
        out.push_str(&format!("params <- list(\n{}\n)\n\nresponse <- postForm({}, .params = params,\n  .opts = list({}), style = \"httppost\")\ncat(response)", rows.join(",\n"), r(&s.url), opts.join(", ")));
        return out;
    }
    match &s.body {
        Payload::Text(t) => {
            out.push_str(&format!("body <- {}\n", r(t)));
            opts.push("postfields = body".into());
        }
        Payload::File(p) => {
            out.push_str(&format!("body <- readBin({0}, \"raw\", file.info({0})$size)\n", r(p)));
            opts.push("postfields = body".into());
        }
        _ => {}
    }
    if s.method == "HEAD" {
        opts.push("nobody = TRUE".into());
    }
    out.push_str(&format!("\nresponse <- getURL({}, .opts = list({}))\ncat(response)", r(&s.url), opts.join(", ")));
    out
}
