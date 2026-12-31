//! RFC 6265 cookie jar.
use std::sync::Arc;
use packet_core::Cookie;

#[derive(Clone, Default)]
pub struct Jar(pub Arc<parking_lot::RwLock<Vec<Cookie>>>);

impl Jar {
    /// RFC 6265 matching. Longer paths first, then insertion order.
    pub fn for_url(&self, u: &url::Url) -> Vec<Cookie> {
        let host = host_of(u);
        if host.is_empty() { return vec![]; }
        let path = u.path();
        let secure_ok = matches!(u.scheme(), "https" | "wss") || is_loopback(&host);
        let now = now();
        let mut jar = self.0.write();
        jar.retain(|c| c.expires.is_none_or(|e| e > now));
        let mut out: Vec<Cookie> = jar.iter().filter(|c| {
            let d = c.domain.trim_start_matches('.').to_ascii_lowercase();
            let domain_ok = if c.host_only { host == d } else { domain_match(&host, &d) };
            domain_ok && path_match(path, &c.path) && (!c.secure || secure_ok)
        }).cloned().collect();
        out.sort_by_key(|c| std::cmp::Reverse(c.path.len()));
        out
    }

    /// Applies one `Set-Cookie` received from `u`. Returns the cookie when accepted
    /// (also when it is an expiry that removed an entry).
    pub fn store(&self, u: &url::Url, set_cookie: &str) -> Option<Cookie> {
        let host = host_of(u);
        if host.is_empty() { return None; }
        let (mut c, domain_attr, path_attr) = parse(set_cookie)?;
        match domain_attr {
            Some(d) if d != host => {
                // Without a public suffix list, single-label domains are treated as public.
                if !d.contains('.') || !domain_match(&host, &d) { return None; }
                c.domain = d;
                c.host_only = false;
            }
            Some(_) => { c.domain = host.clone(); c.host_only = is_ip(&host) || !host.contains('.'); }
            None => { c.domain = host.clone(); c.host_only = true; }
        }
        c.path = path_attr.unwrap_or_else(|| default_path(u.path()));
        let https = matches!(u.scheme(), "https" | "wss");
        if c.name.starts_with("__Secure-") && !(c.secure && https) { return None; }
        if c.name.starts_with("__Host-") && !(c.secure && https && c.host_only && c.path == "/") { return None; }
        let mut jar = self.0.write();
        let pos = jar.iter().position(|o| o.name == c.name && o.domain.eq_ignore_ascii_case(&c.domain) && o.path == c.path);
        if c.expires.is_some_and(|e| e <= now()) {
            if let Some(p) = pos { jar.remove(p); }
        } else if let Some(p) = pos {
            jar[p] = c.clone();
        } else {
            jar.push(c.clone());
        }
        Some(c)
    }
}

/// Parses cookie-manager text. Without a `Domain` attribute the cookie is host-only on `default_domain`.
pub fn parse_set_cookie(default_domain: &str, raw: &str) -> Option<Cookie> {
    let (mut c, domain, path) = parse(raw)?;
    c.host_only = domain.is_none();
    c.domain = domain.unwrap_or_else(|| default_domain.trim_start_matches('.').to_ascii_lowercase());
    c.path = path.unwrap_or_else(|| "/".into());
    Some(c)
}

pub fn to_set_cookie(c: &Cookie) -> String {
    let mut s = if c.name.is_empty() { c.value.clone() } else { format!("{}={}", c.name, c.value) };
    if !c.path.is_empty() { s += &format!("; Path={}", c.path); }
    if !c.host_only && !c.domain.is_empty() { s += &format!("; Domain={}", c.domain); }
    if let Some(d) = c.expires.and_then(|e| chrono::DateTime::from_timestamp(e, 0)) {
        s += &format!("; Expires={}", d.format("%a, %d %b %Y %H:%M:%S GMT"));
    }
    if c.secure { s += "; Secure"; }
    if c.http_only { s += "; HttpOnly"; }
    if !c.same_site.is_empty() { s += &format!("; SameSite={}", c.same_site); }
    s
}

/// (cookie, Domain attribute, Path attribute)
fn parse(raw: &str) -> Option<(Cookie, Option<String>, Option<String>)> {
    let mut parts = raw.split(';');
    let (name, value) = parts.next()?.split_once('=')?;
    let (name, value) = (name.trim(), value.trim());
    if name.is_empty() || raw.chars().any(|c| c.is_control() && c != '\t') { return None; }
    let mut c = Cookie { name: name.into(), value: value.into(), ..Default::default() };
    let (mut domain, mut path, mut max_age, mut expires) = (None, None, None, None);
    for a in parts {
        let (k, v) = a.split_once('=').unwrap_or((a, ""));
        let (k, v) = (k.trim().to_ascii_lowercase(), v.trim());
        match k.as_str() {
            "expires" => expires = parse_date(v).or(expires),
            "max-age" => if let Ok(n) = v.parse::<i64>() { max_age = Some(if n <= 0 { 0 } else { now().saturating_add(n) }) },
            "domain" => if !v.is_empty() { domain = Some(v.trim_start_matches('.').to_ascii_lowercase()) },
            "path" => path = v.starts_with('/').then(|| v.to_string()),
            "secure" => c.secure = true,
            "httponly" => c.http_only = true,
            "samesite" => c.same_site = v.into(),
            _ => {}
        }
    }
    c.expires = max_age.or(expires);
    Some((c, domain, path))
}

/// RFC 6265 section 5.1.1.
fn parse_date(s: &str) -> Option<i64> {
    let delim = |c: char| matches!(c as u32, 0x09 | 0x20..=0x2F | 0x3B..=0x40 | 0x5B..=0x60 | 0x7B..=0x7E);
    let (mut time, mut day, mut month, mut year) = (None, None, None, None);
    let digits = |t: &str, min: usize, max: usize| -> Option<u32> {
        let n = t.bytes().take_while(u8::is_ascii_digit).count();
        (n >= min && n <= max).then(|| t[..n].parse().ok()).flatten()
    };
    for t in s.split(delim).filter(|t| !t.is_empty()) {
        if time.is_none() {
            let mut p = t.split(':');
            if let (Some(h), Some(m), Some(sec), None) = (p.next(), p.next(), p.next(), p.next())
                && let (Some(h), Some(m), Some(sec)) = (digits(h, 1, 2), digits(m, 1, 2), digits(sec, 1, 2)) {
                time = Some((h, m, sec));
                continue;
            }
        }
        if day.is_none() && let Some(d) = digits(t, 1, 2) { day = Some(d); continue; }
        if month.is_none() && t.len() >= 3 {
            let m = ["jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec"];
            if let Some(i) = t.get(..3).and_then(|p| m.iter().position(|x| p.eq_ignore_ascii_case(x))) { month = Some(i as u32 + 1); continue; }
        }
        if year.is_none() && let Some(y) = digits(t, 2, 4) { year = Some(y as i32); }
    }
    let ((h, m, sec), day, month, mut year) = (time?, day?, month?, year?);
    if (70..100).contains(&year) { year += 1900; }
    if (0..70).contains(&year) { year += 2000; }
    if year < 1601 { return None; }
    Some(chrono::NaiveDate::from_ymd_opt(year, month, day)?.and_hms_opt(h, m, sec)?.and_utc().timestamp())
}

fn now() -> i64 { chrono::Utc::now().timestamp() }
fn host_of(u: &url::Url) -> String { u.host_str().unwrap_or_default().to_ascii_lowercase() }
fn is_ip(h: &str) -> bool { h.starts_with('[') || h.parse::<std::net::IpAddr>().is_ok() }
fn is_loopback(h: &str) -> bool { matches!(h, "localhost" | "127.0.0.1" | "[::1]") }
fn domain_match(host: &str, domain: &str) -> bool {
    host == domain || (!is_ip(host) && host.strip_suffix(domain).is_some_and(|p| p.ends_with('.')))
}
fn path_match(req: &str, cookie: &str) -> bool {
    req == cookie || (req.starts_with(cookie) && (cookie.ends_with('/') || req[cookie.len()..].starts_with('/')))
}
fn default_path(p: &str) -> String {
    match p.rfind('/') { Some(i) if p.starts_with('/') && i > 0 => p[..i].into(), _ => "/".into() }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn u(s: &str) -> url::Url { url::Url::parse(s).unwrap() }

    #[test]
    fn domain_path_secure_and_expiry() {
        let j = Jar::default();
        let o = u("https://www.example.com/a/b/c");
        j.store(&o, "host=1").unwrap();
        j.store(&o, "dom=2; Domain=.example.com; Path=/; Secure; HttpOnly").unwrap();
        assert!(j.store(&o, "bad=1; Domain=other.com").is_none());
        assert!(j.store(&o, "tld=1; Domain=com").is_none());
        let names = |url: &str| j.for_url(&u(url)).into_iter().map(|c| c.name).collect::<Vec<_>>();
        assert_eq!(names("https://www.example.com/a/b/x"), ["host", "dom"]);
        assert_eq!(names("https://api.example.com/a/b/x"), ["dom"]);
        assert_eq!(names("http://www.example.com/a/bx"), Vec::<String>::new());
        j.store(&o, "dom=; Domain=example.com; Path=/; Max-Age=0");
        assert_eq!(j.0.read().len(), 1);
    }

    #[test]
    fn rfc_dates_and_round_trip() {
        assert_eq!(parse_date("Wed, 09 Jun 2021 10:18:14 GMT"), Some(1_623_233_894));
        assert_eq!(parse_date("Wednesday, 09-Jun-21 10:18:14 GMT"), Some(1_623_233_894));
        let c = parse_set_cookie("example.com", "a=b; Path=/x; Expires=Wed, 09 Jun 2100 10:18:14 GMT; Secure; SameSite=Lax").unwrap();
        assert_eq!(parse_set_cookie("example.com", &to_set_cookie(&c)).unwrap(), c);
    }
}
