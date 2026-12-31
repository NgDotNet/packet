//! Body modes. Files are kept as references and streamed at send time.
use std::path::{Path, PathBuf};
use anyhow::Context;
use packet_core::*;
use bytes::Bytes;

#[derive(Clone)]
pub(crate) enum Chunk { Data(Bytes), File(PathBuf, u64) }

#[derive(Clone, Default)]
pub(crate) struct Payload { pub chunks: Vec<Chunk>, pub content_type: Option<String> }

impl Payload {
    pub fn len(&self) -> u64 {
        self.chunks.iter().map(|c| match c { Chunk::Data(d) => d.len() as u64, Chunk::File(_, n) => *n }).sum()
    }
    /// Whole body in memory, for signers that hash it.
    pub async fn bytes(&self) -> anyhow::Result<Vec<u8>> {
        let mut out = Vec::with_capacity(self.len() as usize);
        for c in &self.chunks {
            match c {
                Chunk::Data(d) => out.extend_from_slice(d),
                Chunk::File(p, _) => out.extend(tokio::fs::read(p).await.with_context(|| format!("cannot read {}", p.display()))?),
            }
        }
        Ok(out)
    }
    pub fn preview(&self) -> String {
        const MAX: usize = 64 << 10;
        let mut s = String::new();
        for c in &self.chunks {
            match c {
                Chunk::Data(d) => s += &String::from_utf8_lossy(&d[..d.len().min(MAX.saturating_sub(s.len()))]),
                Chunk::File(p, n) => s += &format!("<file {} ({n} bytes)>", p.display()),
            }
            if s.len() >= MAX { break; }
        }
        s
    }
}

/// Resolves a user file path against the working directory and enforces the sandbox setting.
/// An unset working directory imposes no restriction.
pub(crate) fn resolve_file(settings: &AppSettings, path: &str) -> anyhow::Result<(PathBuf, u64)> {
    anyhow::ensure!(!path.is_empty(), "no file selected for the request body");
    let wd = settings.working_dir.trim();
    let mut p = PathBuf::from(path);
    if p.is_relative() && !wd.is_empty() { p = Path::new(wd).join(p); }
    let real = p.canonicalize().with_context(|| format!("cannot read file {}", p.display()))?;
    if !wd.is_empty() && !settings.read_outside_working_dir {
        let root = Path::new(wd).canonicalize().with_context(|| format!("working directory {wd} is not accessible"))?;
        anyhow::ensure!(real.starts_with(&root), "file {} is outside the working directory; enable reading files outside it in settings", p.display());
    }
    let meta = std::fs::metadata(&real)?;
    anyhow::ensure!(meta.is_file(), "{} is not a regular file", p.display());
    Ok((real, meta.len()))
}

fn mime_of(path: &Path) -> String { mime_guess::from_path(path).first_or_octet_stream().to_string() }

fn quote(s: &str) -> String { s.replace('\r', "%0D").replace('\n', "%0A").replace('"', "%22") }

pub(crate) fn pruned(method: &str, rs: &RequestSettings) -> bool {
    !rs.send_body_always.unwrap_or(false) && ["GET", "COPY", "HEAD", "PURGE", "UNLOCK"].iter().any(|m| method.eq_ignore_ascii_case(m))
}

pub(crate) fn build(body: &Body, settings: &AppSettings, user_content_type: Option<&str>) -> anyhow::Result<Payload> {
    let data = |b: Vec<u8>, ct: &str| Payload { chunks: vec![Chunk::Data(b.into())], content_type: Some(ct.into()) };
    Ok(match body {
        Body::None => Payload::default(),
        Body::Raw { lang, text } if !text.is_empty() => data(text.clone().into_bytes(), lang.mime()),
        Body::Raw { .. } => Payload::default(),
        Body::UrlEncoded { fields } => {
            let mut ser = url::form_urlencoded::Serializer::new(String::new());
            let mut any = false;
            for f in fields.iter().filter(|f| f.enabled && !(f.key.is_empty() && f.value.is_empty())) {
                ser.append_pair(&f.key, &f.value);
                any = true;
            }
            if any { data(ser.finish().into_bytes(), "application/x-www-form-urlencoded") } else { Payload::default() }
        }
        Body::Binary { path } if !path.is_empty() => {
            let (p, n) = resolve_file(settings, path)?;
            let ct = mime_of(&p);
            Payload { chunks: vec![Chunk::File(p, n)], content_type: Some(ct) }
        }
        Body::Binary { .. } => Payload::default(),
        Body::GraphQl { query, variables, operation } => {
            // Variables are spliced verbatim, as typed.
            let mut s = format!("{{\"query\":{}", serde_json::to_string(query)?);
            if !variables.trim().is_empty() { s += &format!(",\"variables\":{}", variables.trim()); }
            if !operation.is_empty() { s += &format!(",\"operationName\":{}", serde_json::to_string(operation)?); }
            s.push('}');
            data(s.into_bytes(), "application/json")
        }
        Body::FormData { parts } => {
            let enabled: Vec<&FormPart> = parts.iter().filter(|p| p.enabled && !(p.key.is_empty() && p.value.is_empty() && p.files.is_empty())).collect();
            if enabled.is_empty() { return Ok(Payload::default()); }
            // Reuse a boundary the user put in their own Content-Type.
            let boundary = user_content_type
                .and_then(|c| c.split_once("boundary="))
                .map(|(_, b)| b.split(';').next().unwrap_or(b).trim_matches('"').to_string())
                .unwrap_or_else(|| format!("--------------------------{}", &uuid::Uuid::new_v4().simple().to_string()[..24]));
            let mut chunks = vec![];
            for p in enabled {
                let head = |filename: Option<&str>, ct: &str| {
                    let mut h = format!("--{boundary}\r\nContent-Disposition: form-data; name=\"{}\"", quote(&p.key));
                    if let Some(f) = filename { h += &format!("; filename=\"{}\"", quote(f)); }
                    h += "\r\n";
                    if !ct.is_empty() { h += &format!("Content-Type: {}\r\n", ct.replace(['\r', '\n'], "")); }
                    h + "\r\n"
                };
                if p.is_file {
                    let files: Vec<&String> = if p.files.is_empty() { vec![&p.value] } else { p.files.iter().collect() };
                    for f in files {
                        let (path, n) = resolve_file(settings, f)?;
                        let name = if p.file_name.is_empty() {
                            Path::new(f).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
                        } else { p.file_name.clone() };
                        let ct = if p.content_type.is_empty() { mime_of(&path) } else { p.content_type.clone() };
                        chunks.push(Chunk::Data(head(Some(&name), &ct).into()));
                        chunks.push(Chunk::File(path, n));
                        chunks.push(Chunk::Data(Bytes::from_static(b"\r\n")));
                    }
                } else {
                    let name = (!p.file_name.is_empty()).then_some(p.file_name.as_str());
                    let mut h = head(name, &p.content_type);
                    h += &p.value;
                    h += "\r\n";
                    chunks.push(Chunk::Data(h.into()));
                }
            }
            chunks.push(Chunk::Data(format!("--{boundary}--\r\n").into()));
            Payload { chunks, content_type: Some(format!("multipart/form-data; boundary={boundary}")) }
        }
    })
}
