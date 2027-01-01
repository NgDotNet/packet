use super::Imported;
use crate::util::*;
use anyhow::Result;
use base64::{Engine, engine::general_purpose::STANDARD};
use packet_core::*;
use serde_json::Value;

fn pairs(v: &Value, key: &str) -> Vec<KeyValue> {
    arr(v, key).iter().map(|x| KeyValue::new(st(x, "name"), st(x, "value"))).filter(|k| !k.key.starts_with(':')).collect()
}

/// Folders are found by a scan, so the number of hosts must stay bounded.
const MAX_ENTRIES: usize = 20_000;

pub fn import(name: &str, v: &Value) -> Result<Imported> {
    let mut w = vec![];
    let mut c = Collection { name: name.into(), ..Default::default() };
    let entries = v.pointer("/log/entries").and_then(Value::as_array).map(Vec::as_slice).unwrap_or(&[]);
    if entries.len() > MAX_ENTRIES {
        w.push(format!("only the first {MAX_ENTRIES} of {} entries were imported", entries.len()));
    }
    for (i, e) in entries.iter().take(MAX_ENTRIES).enumerate() {
        let q = &e["request"];
        let url = s(q, "url");
        if url.is_empty() || url.starts_with("data:") {
            w.push(format!("entry {i}: skipped (no usable URL)"));
            continue;
        }
        let (base, inline) = split_url(url);
        let base = base.split('#').next().unwrap_or("").to_owned();
        let mut r = Request { method: st(q, "method").to_ascii_uppercase(), url: base, params: inline, ..Default::default() };
        r.headers = pairs(q, "headers").into_iter().filter(|h| !h.key.eq_ignore_ascii_case("content-length") && !h.key.eq_ignore_ascii_case("host")).collect();
        if let Some(p) = q.get("postData").filter(|p| p.is_object()) {
            let mime = s(p, "mimeType").to_ascii_lowercase();
            let text = st(p, "text");
            r.body = if mime.starts_with("multipart/form-data") {
                r.headers.retain(|h| !h.key.eq_ignore_ascii_case("content-type"));
                if arr(p, "params").is_empty() {
                    w.push(format!("entry {i}: multipart body has no parsed params; fields were not imported"));
                }
                Body::FormData { parts: arr(p, "params").iter().map(|x| {
                    let file = x.get("fileName").is_some();
                    FormPart { key: st(x, "name"), value: if file { String::new() } else { st(x, "value") }, is_file: file, files: if file { vec![st(x, "fileName")] } else { vec![] }, content_type: st(x, "contentType"), ..Default::default() }
                }).collect() }
            } else if mime.starts_with("application/x-www-form-urlencoded") {
                let fields = if arr(p, "params").is_empty() {
                    parse_pairs(&text).into_iter().map(|k| KeyValue::new(decode_form(&k.key), decode_form(&k.value))).collect()
                } else {
                    arr(p, "params").iter().map(|x| KeyValue::new(decode_form(s(x, "name")), decode_form(s(x, "value")))).collect()
                };
                Body::UrlEncoded { fields }
            } else if text.is_empty() {
                Body::None
            } else {
                Body::Raw { lang: lang_for_mime(&mime), text }
            };
        }
        let path = r.url.split_once("://").map_or(r.url.as_str(), |x| x.1);
        let (host, rest) = path.split_once('/').unwrap_or((path, ""));
        r.name = format!("{} /{rest}", r.method);
        let resp = &e["response"];
        if let Some(status) = resp.get("status").and_then(Value::as_u64).and_then(|s| u16::try_from(s).ok()).filter(|s| *s > 0) {
            let content = &resp["content"];
            let mut body = st(content, "text");
            if s(content, "encoding") == "base64" {
                match STANDARD.decode(&body).ok().and_then(|b| String::from_utf8(b).ok()) {
                    Some(t) => body = t,
                    None => {
                        body.clear();
                        w.push(format!("entry {i}: binary response body omitted"));
                    }
                }
            }
            let request_body = q.pointer("/postData/text").map(scalar).unwrap_or_default();
            r.examples.push(Example { id: new_id(), name: format!("{status} response"), method: r.method.clone(), url: url.into(), request_body, status, reason: st(resp, "statusText"), headers: pairs(resp, "headers"), body, ..Default::default() });
        }
        let host = host.to_owned();
        insert_at(&mut c.items, &[host], Item::Request(Box::new(r)));
    }
    // a single host needs no folder
    if c.items.len() == 1
        && let Some(Item::Folder(f)) = c.items.first().cloned()
    {
        c.items = f.items;
    }
    Ok(Imported::one("har", c, w))
}
