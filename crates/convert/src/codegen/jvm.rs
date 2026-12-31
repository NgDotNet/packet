//! Java, Kotlin and C#.
use super::*;

fn jv(s: &str) -> String {
    q(s, Lang::Java)
}
fn kt(s: &str) -> String {
    q(s, Lang::Kotlin)
}
fn cs(s: &str) -> String {
    q(s, Lang::CSharp)
}
fn needs_body(m: &str) -> bool {
    matches!(m, "POST" | "PUT" | "PATCH" | "PROPPATCH" | "REPORT")
}

pub(super) fn java_okhttp(s: &Snip) -> String {
    let mut out = String::from("OkHttpClient client = new OkHttpClient().newBuilder()\n");
    if s.follow == Some(false) {
        out.push_str("  .followRedirects(false)\n  .followSslRedirects(false)\n");
    }
    if let Some(t) = s.timeout_ms {
        out.push_str(&format!("  .callTimeout({t}, java.util.concurrent.TimeUnit.MILLISECONDS)\n"));
    }
    out.push_str("  .build();\n");
    let media = |ct: Option<&str>| match ct {
        Some(c) if !c.is_empty() => format!("MediaType.parse({})", jv(c)),
        _ => "null".into(),
    };
    let body = match &s.body {
        Payload::None if needs_body(&s.method) => {
            out.push_str("RequestBody body = RequestBody.create(new byte[0], null);\n");
            "body"
        }
        Payload::None => "null",
        Payload::Text(t) => {
            out.push_str(&format!("MediaType mediaType = {};\nRequestBody body = RequestBody.create({}.getBytes(java.nio.charset.StandardCharsets.UTF_8), mediaType);\n", media(s.content_type()), jv(t)));
            "body"
        }
        Payload::File(p) => {
            out.push_str(&format!("RequestBody body = RequestBody.create(new File({}), {});\n", jv(p), media(s.content_type())));
            "body"
        }
        Payload::Multipart(parts) => {
            out.push_str("RequestBody body = new MultipartBody.Builder().setType(MultipartBody.FORM)\n");
            for p in parts {
                if p.file {
                    out.push_str(&format!("  .addFormDataPart({}, {},\n    RequestBody.create(new File({}), {}))\n", jv(&p.name), jv(&p.file_name), jv(&p.value), media(Some(&p.content_type))));
                } else {
                    out.push_str(&format!("  .addFormDataPart({}, {})\n", jv(&p.name), jv(&p.value)));
                }
            }
            out.push_str("  .build();\n");
            "body"
        }
    };
    if s.has_body() && matches!(s.method.as_str(), "GET" | "HEAD") {
        out.push_str("// note: OkHttp rejects a body on GET and HEAD requests\n");
    }
    out.push_str(&format!("Request request = new Request.Builder()\n  .url({})\n  .method({}, {body})\n", jv(&s.url), jv(&s.method)));
    for (k, v) in &s.headers {
        out.push_str(&format!("  .addHeader({}, {})\n", jv(k), jv(v)));
    }
    out.push_str("  .build();\nResponse response = client.newCall(request).execute();\nSystem.out.println(response.body().string());");
    out
}

pub(super) fn java_unirest(s: &Snip) -> String {
    let mut out = String::new();
    if let Some(t) = s.timeout_ms {
        out.push_str(&format!("Unirest.config().connectTimeout({t});\n"));
    }
    if s.follow == Some(false) {
        out.push_str("Unirest.config().followRedirects(false);\n");
    }
    if s.insecure {
        out.push_str("Unirest.config().verifySsl(false);\n");
    }
    out.push_str(&format!("HttpResponse<String> response = Unirest.request({}, {})\n", jv(&s.method), jv(&s.url)));
    for (k, v) in &s.headers {
        out.push_str(&format!("  .header({}, {})\n", jv(k), jv(v)));
    }
    match &s.body {
        Payload::None => {}
        Payload::Text(t) => out.push_str(&format!("  .body({})\n", jv(t))),
        Payload::File(p) => out.push_str(&format!("  .body(java.nio.file.Files.readAllBytes(java.nio.file.Paths.get({})))\n", jv(p))),
        Payload::Multipart(parts) => {
            for p in parts {
                if p.file {
                    out.push_str(&format!("  .field({}, new java.io.File({}))\n", jv(&p.name), jv(&p.value)));
                } else {
                    out.push_str(&format!("  .field({}, {})\n", jv(&p.name), jv(&p.value)));
                }
            }
        }
    }
    out.push_str("  .asString();\nSystem.out.println(response.getBody());");
    out
}

pub(super) fn kotlin_okhttp(s: &Snip) -> String {
    let mut out = String::from("val client = OkHttpClient.Builder()\n");
    if s.follow == Some(false) {
        out.push_str("  .followRedirects(false)\n  .followSslRedirects(false)\n");
    }
    if let Some(t) = s.timeout_ms {
        out.push_str(&format!("  .callTimeout({t}L, java.util.concurrent.TimeUnit.MILLISECONDS)\n"));
    }
    out.push_str("  .build()\n");
    let media = |ct: Option<&str>| match ct {
        Some(c) if !c.is_empty() => format!("{}.toMediaTypeOrNull()", kt(c)),
        _ => "null".into(),
    };
    let body = match &s.body {
        Payload::None if needs_body(&s.method) => {
            out.push_str("val body = ByteArray(0).toRequestBody(null)\n");
            "body"
        }
        Payload::None => "null",
        Payload::Text(t) => {
            out.push_str(&format!("val body = {}.toByteArray().toRequestBody({})\n", kt(t), media(s.content_type())));
            "body"
        }
        Payload::File(p) => {
            out.push_str(&format!("val body = File({}).asRequestBody({})\n", kt(p), media(s.content_type())));
            "body"
        }
        Payload::Multipart(parts) => {
            out.push_str("val body = MultipartBody.Builder().setType(MultipartBody.FORM)\n");
            for p in parts {
                if p.file {
                    out.push_str(&format!("  .addFormDataPart({}, {},\n    File({}).asRequestBody({}))\n", kt(&p.name), kt(&p.file_name), kt(&p.value), media(Some(&p.content_type))));
                } else {
                    out.push_str(&format!("  .addFormDataPart({}, {})\n", kt(&p.name), kt(&p.value)));
                }
            }
            out.push_str("  .build()\n");
            "body"
        }
    };
    out.push_str(&format!("val request = Request.Builder()\n  .url({})\n  .method({}, {body})\n", kt(&s.url), kt(&s.method)));
    for (k, v) in &s.headers {
        out.push_str(&format!("  .addHeader({}, {})\n", kt(k), kt(v)));
    }
    out.push_str("  .build()\nval response = client.newCall(request).execute()\nprintln(response.body?.string())");
    out
}

pub(super) fn csharp_httpclient(s: &Snip) -> String {
    let mut out = String::from("var handler = new HttpClientHandler();\n");
    if s.follow == Some(false) {
        out.push_str("handler.AllowAutoRedirect = false;\n");
    }
    if s.insecure {
        out.push_str("handler.ServerCertificateCustomValidationCallback = HttpClientHandler.DangerousAcceptAnyServerCertificateValidator;\n");
    }
    out.push_str("var client = new HttpClient(handler);\n");
    if let Some(t) = s.timeout_ms {
        out.push_str(&format!("client.Timeout = TimeSpan.FromMilliseconds({t});\n"));
    }
    out.push_str(&format!("var request = new HttpRequestMessage(new HttpMethod({}), {});\n", cs(&s.method), cs(&s.url)));
    let content_header = |k: &str| {
        let k = k.to_ascii_lowercase();
        k.starts_with("content-") || k == "expires" || k == "last-modified" || k == "allow"
    };
    for (k, v) in s.headers.iter().filter(|h| !content_header(&h.0)) {
        out.push_str(&format!("request.Headers.TryAddWithoutValidation({}, {});\n", cs(k), cs(v)));
    }
    match &s.body {
        Payload::None => {}
        Payload::Text(t) => out.push_str(&format!("request.Content = new ByteArrayContent(System.Text.Encoding.UTF8.GetBytes({}));\n", cs(t))),
        Payload::File(p) => out.push_str(&format!("request.Content = new ByteArrayContent(File.ReadAllBytes({}));\n", cs(p))),
        Payload::Multipart(parts) => {
            out.push_str("var content = new MultipartFormDataContent();\n");
            for (i, p) in parts.iter().enumerate() {
                if p.file {
                    out.push_str(&format!("var part{i} = new StreamContent(File.OpenRead({}));\n", cs(&p.value)));
                } else {
                    out.push_str(&format!("var part{i} = new StringContent({});\n", cs(&p.value)));
                }
                if !p.content_type.is_empty() {
                    out.push_str(&format!("part{i}.Headers.Remove(\"Content-Type\");\npart{i}.Headers.TryAddWithoutValidation(\"Content-Type\", {});\n", cs(&p.content_type)));
                }
                if p.file {
                    out.push_str(&format!("content.Add(part{i}, {}, {});\n", cs(&p.name), cs(&p.file_name)));
                } else {
                    out.push_str(&format!("content.Add(part{i}, {});\n", cs(&p.name)));
                }
            }
            out.push_str("request.Content = content;\n");
        }
    }
    if matches!(s.body, Payload::Text(_) | Payload::File(_)) {
        for (k, v) in s.headers.iter().filter(|h| content_header(&h.0)) {
            out.push_str(&format!("request.Content.Headers.TryAddWithoutValidation({}, {});\n", cs(k), cs(v)));
        }
    }
    out.push_str("var response = await client.SendAsync(request);\nConsole.WriteLine(await response.Content.ReadAsStringAsync());");
    out
}

pub(super) fn csharp_restsharp(s: &Snip) -> String {
    let mut out = format!("var options = new RestClientOptions({});\n", cs(&s.url));
    if s.follow == Some(false) {
        out.push_str("options.FollowRedirects = false;\n");
    }
    if let Some(t) = s.timeout_ms {
        out.push_str(&format!("options.Timeout = TimeSpan.FromMilliseconds({t});\n"));
    }
    if s.insecure {
        out.push_str("options.RemoteCertificateValidationCallback = (_, _, _, _) => true;\n");
    }
    let method = match s.method.as_str() {
        "GET" => "Method.Get", "POST" => "Method.Post", "PUT" => "Method.Put", "DELETE" => "Method.Delete", "HEAD" => "Method.Head",
        "OPTIONS" => "Method.Options", "PATCH" => "Method.Patch", "COPY" => "Method.Copy", "SEARCH" => "Method.Search",
        _ => {
            out.push_str("// RestSharp has no constant for this method; adjust as needed\n");
            "Method.Get"
        }
    };
    out.push_str(&format!("var client = new RestClient(options);\nvar request = new RestRequest(\"\", {method});\n"));
    for (k, v) in &s.headers {
        if !(matches!(s.body, Payload::Text(_)) && k.eq_ignore_ascii_case("content-type")) {
            out.push_str(&format!("request.AddHeader({}, {});\n", cs(k), cs(v)));
        }
    }
    match &s.body {
        Payload::None => {}
        Payload::Text(t) => out.push_str(&format!("request.AddStringBody({}, {});\n", cs(t), cs(s.content_type().unwrap_or("text/plain")))),
        Payload::File(p) => out.push_str(&format!("request.AddParameter({}, File.ReadAllBytes({}), ParameterType.RequestBody);\n", cs(s.content_type().unwrap_or("application/octet-stream")), cs(p))),
        Payload::Multipart(parts) => {
            out.push_str("request.AlwaysMultipartFormData = true;\n");
            for p in parts {
                let ct = if p.content_type.is_empty() { String::new() } else { format!(", {}", cs(&p.content_type)) };
                if p.file {
                    out.push_str(&format!("request.AddFile({}, {}{ct});\n", cs(&p.name), cs(&p.value)));
                } else {
                    out.push_str(&format!("request.AddParameter({}, {});\n", cs(&p.name), cs(&p.value)));
                }
            }
        }
    }
    out.push_str("RestResponse response = await client.ExecuteAsync(request);\nConsole.WriteLine(response.Content);");
    out
}
