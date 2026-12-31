//! Authorization schemes. A header produced here replaces a user header of the same name.
use anyhow::{Context, bail};
use base64::{Engine, engine::general_purpose::STANDARD};
use packet_core::*;
use indexmap::IndexMap;

mod awsv4;
mod digest;
mod edgegrid;
mod fields;
mod hawk;
mod jwt;
mod ntlm;
mod oauth1;

pub use fields::fields;

pub enum FieldKind { Text, Secret, Multiline, Bool, Choice(&'static [&'static str]) }
pub struct Field { pub key: &'static str, pub label: &'static str, pub kind: FieldKind, pub default: &'static str, pub advanced: bool }

/// Mutable view of the outgoing request handed to signers.
pub struct Outgoing<'a> { pub method: &'a str, pub url: &'a mut url::Url, pub headers: &'a mut Vec<KeyValue>, pub body: &'a [u8] }

type Params = IndexMap<String, String>;

fn get<'a>(p: &'a Params, key: &str) -> &'a str { p.get(key).map(String::as_str).unwrap_or_default() }
fn get_or<'a>(p: &'a Params, key: &str, default: &'a str) -> &'a str { match get(p, key) { "" => default, v => v } }
fn flag(p: &Params, key: &str, default: bool) -> bool {
    match get(p, key) { "" => default, v => v.eq_ignore_ascii_case("true") || v == "1" }
}

impl Outgoing<'_> {
    fn header(&self, name: &str) -> Option<&str> { self.headers.iter().find(|h| h.key.eq_ignore_ascii_case(name)).map(|h| h.value.as_str()) }
    fn set_header(&mut self, name: &str, value: impl Into<String>) {
        self.headers.retain(|h| !h.key.eq_ignore_ascii_case(name));
        self.headers.push(KeyValue::new(name, value));
    }
    fn append_query(&mut self, pairs: &[(&str, &str)]) {
        let added = form(pairs);
        let q = match self.url.query() { Some(q) if !q.is_empty() => format!("{q}&{added}"), _ => added };
        self.url.set_query(Some(&q));
    }
    fn is_form(&self) -> bool { self.header("content-type").is_some_and(|c| c.to_ascii_lowercase().starts_with("application/x-www-form-urlencoded")) }
    /// Body with extra form fields appended.
    fn form_body(&mut self, pairs: &[(&str, &str)]) -> Vec<u8> {
        let mut b = self.body.to_vec();
        if !b.is_empty() { b.push(b'&'); }
        b.extend_from_slice(form(pairs).as_bytes());
        self.set_header("Content-Type", "application/x-www-form-urlencoded");
        b
    }
    fn host_header(&self) -> String {
        match self.header("host") {
            Some(h) => h.to_string(),
            None => {
                let h = self.url.host_str().unwrap_or_default();
                self.url.port().map_or_else(|| h.to_string(), |p| format!("{h}:{p}"))
            }
        }
    }
}

/// RFC 3986 unreserved characters stay, everything else is percent-encoded.
fn pct(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for &b in s.as_bytes() {
        if b.is_ascii_alphanumeric() || b"-._~".contains(&b) { out.push(b as char) } else { out += &format!("%{b:02X}") }
    }
    out
}
fn form(pairs: &[(&str, &str)]) -> String { pairs.iter().map(|(k, v)| format!("{}={}", pct(k), pct(v))).collect::<Vec<_>>().join("&") }

pub(crate) fn needs_body(a: &Auth) -> bool {
    match a {
        Auth::OAuth1 { .. } | Auth::Hawk { .. } | Auth::AwsV4 { .. } | Auth::EdgeGrid { .. } | Auth::Digest { .. } => true,
        Auth::ApiKey { placement, .. } => *placement == Placement::Body,
        Auth::OAuth2 { config } => config.placement == Placement::Body,
        _ => false,
    }
}

/// Signs the request. Where a scheme would put parameters into the body (OAuth 1, placement
/// `Body`) they go to the query instead; use [`apply_with_body`] to get a rewritten body.
pub fn apply(auth: &Auth, out: &mut Outgoing) -> anyhow::Result<()> { run(auth, out, false).map(drop) }

/// Like [`apply`], returning the replacement body when auth parameters belong in it.
pub fn apply_with_body(auth: &Auth, out: &mut Outgoing) -> anyhow::Result<Option<Vec<u8>>> { run(auth, out, true) }

fn run(auth: &Auth, out: &mut Outgoing, body_ok: bool) -> anyhow::Result<Option<Vec<u8>>> {
    match auth {
        Auth::Inherit | Auth::None | Auth::Ntlm { .. } => {}
        Auth::Basic { username, password } => {
            out.set_header("Authorization", format!("Basic {}", STANDARD.encode(format!("{username}:{password}"))));
        }
        Auth::Bearer { token } => out.set_header("Authorization", format!("Bearer {token}")),
        Auth::ApiKey { key, value, placement } => {
            if key.is_empty() { return Ok(None); }
            match placement {
                Placement::Header => {
                    http::HeaderName::from_bytes(key.as_bytes()).context("invalid API key header name")?;
                    anyhow::ensure!(!value.contains(['\r', '\n']), "API key contains a line break");
                    out.set_header(key, value.clone());
                }
                Placement::Body if body_ok && (out.is_form() || out.body.is_empty()) => return Ok(Some(out.form_body(&[(key, value)]))),
                _ => out.append_query(&[(key, value)]),
            }
        }
        Auth::OAuth2 { config } => {
            let t = &config.token;
            let token = if config.use_id_token { &t.id_token } else { &t.access_token };
            if token.is_empty() || t.token_type.eq_ignore_ascii_case("mac") { return Ok(None); }
            match config.placement {
                Placement::Header => {
                    let v = format!("{} {token}", config.header_prefix.trim());
                    out.set_header("Authorization", v.trim().to_string());
                }
                Placement::Body if body_ok && (out.is_form() || out.body.is_empty()) => return Ok(Some(out.form_body(&[("access_token", token)]))),
                _ => out.append_query(&[("access_token", token)]),
            }
        }
        Auth::Digest { params } => {
            // Only preemptive when the server values are already known.
            if !get(params, "realm").is_empty() && !get(params, "nonce").is_empty() {
                let target = match out.url.query() { Some(q) => format!("{}?{q}", out.url.path()), None => out.url.path().into() };
                let v = digest::authorization(params, None, out.method, &target, out.body)?;
                out.set_header("Authorization", v);
            }
        }
        Auth::OAuth1 { params } => return oauth1::apply(params, out, body_ok),
        Auth::Hawk { params } => hawk::apply(params, out)?,
        Auth::AwsV4 { params } => awsv4::apply(params, out, chrono::Utc::now())?,
        Auth::EdgeGrid { params } => edgegrid::apply(params, out)?,
        Auth::Asap { params } => jwt::asap(params, out)?,
        Auth::Jwt { params } => jwt::bearer(params, out)?,
    }
    Ok(None)
}

/// Progress of a challenge-response exchange on one connection.
#[derive(Default)]
pub(crate) struct Handshake { step: u8 }

impl Handshake {
    /// The `Authorization` value answering a 401/403, or `None` to accept the response.
    pub fn respond(&mut self, auth: &Auth, out: &mut Outgoing, target: &str, response: &[KeyValue]) -> anyhow::Result<Option<String>> {
        let challenges: Vec<&str> = response.iter().filter(|h| h.key.eq_ignore_ascii_case("www-authenticate")).map(|h| h.value.as_str()).collect();
        match auth {
            Auth::Digest { params } => {
                if self.step > 0 || flag(params, "disableRetryRequest", false) { return Ok(None); }
                let Some(c) = digest::pick(&challenges, get(params, "algorithm")) else { return Ok(None) };
                self.step = 1;
                digest::authorization(params, Some(&c), out.method, target, out.body).map(Some)
            }
            Auth::Ntlm { params } => {
                if flag(params, "disableRetryRequest", false) { return Ok(None); }
                let Some((scheme, token)) = ntlm::offer(&challenges) else { return Ok(None) };
                match (self.step, token) {
                    (0, _) => {
                        self.step = 1;
                        Ok(Some(format!("{scheme} {}", STANDARD.encode(ntlm::negotiate(params)))))
                    }
                    (1, Some(t)) => {
                        self.step = 2;
                        let type2 = STANDARD.decode(t).context("invalid NTLM challenge")?;
                        let msg = ntlm::authenticate(params, &type2)?;
                        Ok(Some(format!("{scheme} {}", STANDARD.encode(msg))))
                    }
                    (1, None) => bail!("server did not send an NTLM challenge"),
                    _ => Ok(None),
                }
            }
            _ => Ok(None),
        }
    }
}
