//! Built-in governance and security rules.
use super::{Finding, Severity, finding, ptr, ruleset, scan_secrets};
use crate::import::Spec;
use crate::util::*;
use anyhow::{Result, bail};
use serde_json::Value;
use std::collections::{HashMap, HashSet};

const METHODS: [&str; 8] = ["get", "put", "post", "delete", "options", "head", "patch", "trace"];
const MAX_FINDINGS: usize = 2000;

struct Out(Vec<Finding>);
impl Out {
    fn add(&mut self, rule: &str, sev: Severity, message: impl Into<String>, path: &str) {
        if self.0.len() < MAX_FINDINGS {
            self.0.push(finding(rule, sev, message, path));
        }
    }
}

/// Visits every node with its pointer.
fn visit<'a>(v: &'a Value, path: String, f: &mut dyn FnMut(&str, &'a Value)) {
    f(&path, v);
    match v {
        Value::Object(o) => o.iter().for_each(|(k, x)| visit(x, ptr(&path, k), f)),
        Value::Array(a) => a.iter().enumerate().for_each(|(i, x)| visit(x, ptr(&path, &i.to_string()), f)),
        _ => {}
    }
}

fn builtin(doc: &Value, o: &mut Out) {
    use Severity::*;
    let v2 = doc.get("swagger").is_some();
    let info = &doc["info"];
    for (field, rule, sev) in [("title", "info-title", Error), ("version", "info-version", Error), ("description", "info-description", Warning), ("contact", "info-contact", Warning)] {
        if info.get(field).is_none_or(|x| scalar(x).is_empty()) {
            o.add(rule, sev, format!("info.{field} is missing"), "/info");
        }
    }
    let spec = Spec::new(doc);

    // servers
    if v2 {
        if s(doc, "host").is_empty() {
            o.add("oas-servers", Warning, "no host is defined", "");
        }
        if arr(doc, "schemes").iter().any(|x| x == "http") {
            o.add("owasp-https-only", Error, "plain http is allowed", "/schemes");
        }
    } else {
        if arr(doc, "servers").is_empty() {
            o.add("oas-servers", Warning, "no servers are defined", "");
        }
        for (i, srv) in arr(doc, "servers").iter().enumerate() {
            let url = s(srv, "url");
            let path = format!("/servers/{i}/url");
            if url.starts_with("http://") && !url.contains("localhost") && !url.contains("127.0.0.1") {
                o.add("owasp-https-only", Error, "server URL uses plain http", &path);
            }
            if url.len() > 1 && url.ends_with('/') {
                o.add("oas-server-trailing-slash", Warning, "server URL ends with a slash", &path);
            }
        }
    }

    // security schemes
    let scheme_base = if v2 { "/securityDefinitions" } else { "/components/securitySchemes" };
    let schemes: HashSet<&String> = doc.pointer(scheme_base).and_then(Value::as_object).map(|m| m.keys().collect()).unwrap_or_default();
    if let Some(m) = doc.pointer(scheme_base).and_then(Value::as_object) {
        for (name, def) in m {
            let path = ptr(scheme_base, name);
            if def["type"] == "apiKey" && def["in"] == "query" {
                o.add("owasp-no-api-key-in-url", Error, format!("`{name}` sends an API key in the URL"), &path);
            }
            if def["type"] == "basic" || def["scheme"].as_str().is_some_and(|x| x.eq_ignore_ascii_case("basic")) {
                o.add("owasp-no-http-basic", Warning, format!("`{name}` uses HTTP Basic authentication"), &path);
            }
            if def["flows"].get("implicit").is_some() || def["flow"] == "implicit" {
                o.add("owasp-no-oauth-implicit", Warning, format!("`{name}` uses the implicit flow"), &path);
            }
        }
    }
    let check_requirement = |o: &mut Out, req: Option<&Value>, path: &str| {
        for r in req.and_then(Value::as_array).into_iter().flatten() {
            for name in r.as_object().into_iter().flatten().map(|x| x.0) {
                if !schemes.contains(name) {
                    o.add("oas-security-defined", Error, format!("security scheme `{name}` is not defined"), path);
                }
            }
        }
    };
    check_requirement(o, doc.get("security"), "/security");
    let global_security = !arr(doc, "security").is_empty();

    let mut ids: HashMap<&str, String> = HashMap::new();
    let mut templates: HashMap<String, &str> = HashMap::new();
    for (path, item) in obj(doc, "paths").filter(|x| x.0.starts_with('/')) {
        let base = ptr("/paths", path);
        if path.len() > 1 && path.ends_with('/') {
            o.add("path-keys-no-trailing-slash", Warning, "path ends with a slash", &base);
        }
        if path.contains('?') {
            o.add("path-not-include-query", Error, "path contains a query string", &base);
        }
        static BRACES: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| regex::Regex::new(r"\{([^{}]*)\}").expect("static regex"));
        if let Some(other) = templates.insert(BRACES.replace_all(path, "{}").into_owned(), path) {
            o.add("oas-ambiguous-paths", Error, format!("path is equivalent to `{other}`"), &base);
        }
        let Some(item) = spec.deref(item) else { continue };
        let named: Vec<&str> = BRACES.captures_iter(path).filter_map(|c| c.get(1)).map(|m| m.as_str()).collect();
        for m in METHODS {
            let Some(op) = item.get(m) else { continue };
            let at = ptr(&base, m);
            match op.get("operationId").and_then(Value::as_str) {
                None => o.add("operation-operationId", Warning, "operation has no operationId", &at),
                Some(id) => {
                    if let Some(first) = ids.insert(id, at.clone()) {
                        o.add("operation-operationId-unique", Error, format!("operationId `{id}` is already used at {first}"), &at);
                    }
                }
            }
            if s(op, "description").is_empty() && s(op, "summary").is_empty() {
                o.add("operation-description", Warning, "operation has no description", &at);
            }
            if arr(op, "tags").is_empty() {
                o.add("operation-tags", Warning, "operation has no tags", &at);
            }
            let params: Vec<&Value> = arr(item, "parameters").iter().chain(arr(op, "parameters")).filter_map(|p| spec.deref(p)).collect();
            for n in &named {
                match params.iter().find(|p| p["in"] == "path" && p["name"] == *n) {
                    None => o.add("path-params", Error, format!("path parameter `{n}` is not defined"), &at),
                    Some(p) if !flag(p, "required") => o.add("path-params", Error, format!("path parameter `{n}` must be required"), &at),
                    _ => {}
                }
            }
            for p in &params {
                if p["in"] == "path" && !named.contains(&s(p, "name")) {
                    o.add("path-params", Error, format!("parameter `{}` is not in the path", s(p, "name")), &at);
                }
                let n = s(p, "name").to_ascii_lowercase();
                if (p["in"] == "query" || p["in"] == "path") && ["password", "secret", "token", "access_token", "api_key", "apikey"].contains(&n.as_str()) {
                    o.add("owasp-no-credentials-in-url", Error, format!("`{n}` is passed in the URL"), &at);
                }
            }
            check_requirement(o, op.get("security"), &ptr(&at, "security"));
            let secured = match op.get("security").and_then(Value::as_array) {
                Some(a) => !a.is_empty(),
                None => global_security,
            };
            if !secured {
                let sev = if matches!(m, "get" | "head" | "options") { Info } else { Warning };
                o.add("owasp-operation-security", sev, "operation is not protected by any security requirement", &at);
            }
            let codes: Vec<&String> = obj(op, "responses").map(|x| x.0).collect();
            if !codes.iter().any(|c| c.starts_with('2') || c.starts_with('3')) {
                o.add("operation-success-response", Warning, "no success response is documented", &at);
            }
            let has = |c: &str| codes.iter().any(|x| *x == c || *x == "default" || (x.ends_with("XX") && x.as_bytes()[0] == c.as_bytes()[0]));
            if secured && !has("401") {
                o.add("owasp-define-error-401", Warning, "secured operation does not document 401", &at);
            }
            if !has("429") {
                o.add("owasp-rate-limit-response", Hint, "429 Too Many Requests is not documented", &at);
            }
            if !has("500") {
                o.add("owasp-define-error-500", Hint, "500 is not documented", &at);
            }
        }
    }

    // document-wide checks
    let mut refs = HashSet::new();
    visit(doc, String::new(), &mut |path, node| {
        if let Some(r) = node.get("$ref").and_then(Value::as_str) {
            refs.insert(r.to_owned());
            match r.strip_prefix('#') {
                None => o.add("no-external-ref", Info, "external reference cannot be checked", path),
                Some(p) if doc.pointer(&percent_encoding::percent_decode_str(p).decode_utf8_lossy()).is_none() => o.add("invalid-ref", Error, format!("`{r}` does not resolve"), path),
                _ => {}
            }
            if !s(doc, "openapi").starts_with("3.1") && node.as_object().is_some_and(|m| m.len() > 1) {
                o.add("no-$ref-siblings", Warning, "properties next to $ref are ignored", path);
            }
        }
        if let Value::String(text) = node {
            if path.ends_with("/description") || path.ends_with("/summary") || path.ends_with("/title") {
                let lower = text.to_ascii_lowercase();
                if lower.contains("<script") {
                    o.add("no-script-tags-in-markdown", Warning, "text contains a <script> tag", path);
                }
                if lower.contains("eval(") {
                    o.add("no-eval-in-markdown", Warning, "text contains eval(", path);
                }
            }
            for h in scan_secrets(text) {
                o.add("secret", Error, format!("possible {} in the document", h.rule), path);
            }
        }
        if node["type"] == "array" && node.get("maxItems").is_none() && node.get("items").is_some() {
            o.add("owasp-array-limit", Hint, "array has no maxItems", path);
        }
        if node["type"] == "string" && ["maxLength", "enum", "format", "const", "pattern"].iter().all(|k| node.get(k).is_none()) {
            o.add("owasp-string-limit", Hint, "string has no maxLength", path);
        }
    });
    if let Some(c) = doc.pointer("/components/schemas").and_then(Value::as_object) {
        for name in c.keys() {
            if !refs.contains(&ptr("#/components/schemas", name)) {
                o.add("oas-unused-component", Info, format!("schema `{name}` is never referenced"), &ptr("/components/schemas", name));
            }
        }
    }
}

/// Best-effort source line of a JSON pointer in YAML or formatted JSON.
fn line_of(lines: &[&str], pointer: &str) -> Option<usize> {
    let mut at = 0;
    let mut found = None;
    let mut index = None;
    for seg in pointer.split('/').skip(1) {
        let seg = seg.replace("~1", "/").replace("~0", "~");
        if let Ok(i) = seg.parse::<usize>() {
            // status codes are numeric keys, sequences are not
            if !lines.get(at..).is_some_and(|l| l.iter().take(400).any(|x| key_matches(x, &seg))) {
                index = Some(i);
                continue;
            }
        }
        let mut pos = at;
        if let Some(mut i) = index.take() {
            while pos < lines.len() {
                let t = lines[pos].trim_start();
                if t.starts_with("- ") || t == "-" || t == "{" {
                    if i == 0 {
                        break;
                    }
                    i -= 1;
                }
                pos += 1;
            }
        }
        let hit = (pos..lines.len()).find(|&i| key_matches(lines[i], &seg));
        match hit {
            Some(i) => {
                found = Some(i + 1);
                at = i + 1;
            }
            None => break,
        }
    }
    found
}

fn key_matches(line: &str, key: &str) -> bool {
    let t = line.trim_start().trim_start_matches("- ").trim_start_matches(['{', ' ']);
    let t = t.strip_prefix(['"', '\'']).unwrap_or(t);
    t.strip_prefix(key).is_some_and(|rest| rest.starts_with(':') || rest.starts_with("\":") || rest.starts_with("':"))
}

/// Governance + security rules for OpenAPI text; `ruleset` is an optional Spectral-style YAML.
pub fn openapi(text: &str, ruleset: Option<&str>) -> Result<Vec<Finding>> {
    let doc = parse_doc(text)?;
    if doc.get("openapi").is_none() && doc.get("swagger").is_none() {
        bail!("not an OpenAPI or Swagger document");
    }
    let mut o = Out(vec![]);
    builtin(&doc, &mut o);
    let mut out = o.0;
    if let Some(rs) = ruleset.filter(|r| !r.trim().is_empty()) {
        ruleset::apply(&doc, rs, &mut out)?;
    }
    out.truncate(MAX_FINDINGS);
    let lines: Vec<&str> = text.lines().collect();
    for f in &mut out {
        f.line = line_of(&lines, &f.path);
    }
    let rank = |s: Severity| match s { Severity::Error => 0, Severity::Warning => 1, Severity::Info => 2, Severity::Hint => 3 };
    out.sort_by_key(|f| rank(f.severity));
    Ok(out)
}
