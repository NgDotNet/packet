//! Proxy selection: custom, then environment, then operating system.
use packet_core::ProxySettings;

#[derive(Clone, Debug, PartialEq)]
pub struct Proxy { pub scheme: String, pub host: String, pub port: u16, pub username: String, pub password: String }

impl Proxy {
    pub fn parse(s: &str) -> Option<Self> {
        let s = if s.contains("://") { s.to_string() } else { format!("http://{s}") };
        let u = url::Url::parse(&s).ok()?;
        let host = u.host_str()?.trim_matches(['[', ']']).to_string();
        let scheme = u.scheme().to_string();
        let port = u.port_or_known_default().unwrap_or(if scheme.starts_with("socks") { 1080 } else { 80 });
        let dec = |s: &str| percent_encoding::percent_decode_str(s).decode_utf8_lossy().into_owned();
        Some(Self { scheme, host, port, username: dec(u.username()), password: dec(u.password().unwrap_or_default()) })
    }
    pub fn is_socks(&self) -> bool { self.scheme.starts_with("socks") }
    /// `Proxy-Authorization` value, if credentials are configured.
    pub fn authorization(&self) -> Option<String> {
        use base64::Engine;
        (!self.username.is_empty()).then(|| format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("{}:{}", self.username, self.password))))
    }
}

/// Comma/semicolon/space separated: `*`, `host`, `.suffix`, `*.suffix`, `host:port`, IPv4 CIDR, `<local>`.
pub fn bypassed(list: &str, host: &str, port: u16) -> bool {
    let host = host.trim_matches(['[', ']']).to_ascii_lowercase();
    list.split([',', ';', ' ']).map(str::trim).filter(|e| !e.is_empty()).any(|e| {
        let e = e.to_ascii_lowercase();
        if e == "*" { return true; }
        if e == "<local>" { return !host.contains('.'); }
        if let Some((net, bits)) = e.split_once('/') {
            let (Ok(n), Ok(b), Ok(h)) = (net.parse::<std::net::Ipv4Addr>(), bits.parse::<u32>(), host.parse::<std::net::Ipv4Addr>()) else { return false };
            let mask = if b == 0 { 0 } else { u32::MAX << (32 - b.min(32)) };
            return u32::from(n) & mask == u32::from(h) & mask;
        }
        let (e, p) = match e.rsplit_once(':') {
            Some((h, p)) if !h.contains(':') && p.parse::<u16>().is_ok() => (h.to_string(), p.parse::<u16>().ok()),
            _ => (e.trim_matches(['[', ']']).to_string(), None),
        };
        if p.is_some_and(|p| p != port) { return false; }
        let suffix = e.trim_start_matches('*').trim_start_matches('.');
        host == suffix || host.ends_with(&format!(".{suffix}"))
    })
}

fn loopback(host: &str) -> bool { matches!(host.trim_matches(['[', ']']), "localhost" | "127.0.0.1" | "::1") }

pub fn select(cfg: &ProxySettings, url: &url::Url, env: &dyn Fn(&str) -> Option<String>, system: &dyn Fn() -> System) -> Option<Proxy> {
    let secure = matches!(url.scheme(), "https" | "wss");
    let host = url.host_str()?;
    let port = url.port_or_known_default()?;
    if cfg.custom {
        if cfg.host.is_empty() || (secure && !cfg.for_https) || (!secure && !cfg.for_http) || bypassed(&cfg.bypass, host, port) { return None; }
        return Some(Proxy { scheme: cfg.scheme.to_ascii_lowercase(), host: cfg.host.clone(), port: cfg.port, username: cfg.username.clone(), password: cfg.password.clone() });
    }
    // Environment and system proxies never capture loopback traffic.
    if loopback(host) || bypassed(&cfg.bypass, host, port) { return None; }
    let var = |n: &str| env(n).or_else(|| env(&n.to_ascii_lowercase())).filter(|v| !v.is_empty());
    if cfg.respect_env {
        if var("NO_PROXY").is_some_and(|l| bypassed(&l, host, port)) { return None; }
        let v = var(if secure { "HTTPS_PROXY" } else { "HTTP_PROXY" }).or_else(|| var("ALL_PROXY"));
        if let Some(p) = v.and_then(|v| Proxy::parse(&v)) { return Some(p); }
    }
    if cfg.use_system {
        let s = system();
        if bypassed(&s.bypass, host, port) { return None; }
        return if secure { s.https } else { s.http }.or(s.socks).and_then(|v| Proxy::parse(&v));
    }
    None
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct System { pub http: Option<String>, pub https: Option<String>, pub socks: Option<String>, pub bypass: String }

/// PAC files and SCUtil auto-discovery are not evaluated.
pub fn system() -> System {
    static CACHE: parking_lot::Mutex<Option<(std::time::Instant, System)>> = parking_lot::Mutex::new(None);
    let mut c = CACHE.lock();
    if let Some((t, s)) = c.as_ref() && t.elapsed().as_secs() < 10 { return s.clone(); }
    let s = read_system();
    *c = Some((std::time::Instant::now(), s.clone()));
    s
}

#[cfg(target_os = "macos")]
fn read_system() -> System {
    std::process::Command::new("/usr/sbin/scutil").arg("--proxy").output()
        .map(|o| parse_scutil(&String::from_utf8_lossy(&o.stdout))).unwrap_or_default()
}

#[cfg(windows)]
fn read_system() -> System {
    std::process::Command::new("reg").args(["query", r"HKCU\Software\Microsoft\Windows\CurrentVersion\Internet Settings"]).output()
        .map(|o| parse_reg(&String::from_utf8_lossy(&o.stdout))).unwrap_or_default()
}

#[cfg(not(any(target_os = "macos", windows)))]
fn read_system() -> System { System::default() }

#[cfg(any(target_os = "macos", test))]
fn parse_scutil(out: &str) -> System {
    let mut map = std::collections::HashMap::new();
    let mut except = vec![];
    let mut in_list = false;
    for l in out.lines().map(str::trim) {
        if l.starts_with("ExceptionsList") { in_list = true; continue; }
        if in_list && l == "}" { in_list = false; continue; }
        if let Some((k, v)) = l.split_once(" : ") {
            if in_list { except.push(v.to_string()) } else { map.insert(k.to_string(), v.to_string()); }
        }
    }
    let get = |p: &str, scheme: &str| {
        (map.get(&format!("{p}Enable"))? == "1").then_some(())?;
        Some(format!("{scheme}://{}:{}", map.get(&format!("{p}Proxy"))?, map.get(&format!("{p}Port"))?))
    };
    System { http: get("HTTP", "http"), https: get("HTTPS", "http"), socks: get("SOCKS", "socks5h"), bypass: except.join(",") }
}

#[cfg(any(windows, test))]
fn parse_reg(out: &str) -> System {
    let val = |name: &str| out.lines().find_map(|l| {
        let mut it = l.split_whitespace();
        (it.next()? == name).then_some(())?;
        it.next()?;
        Some(it.collect::<Vec<_>>().join(" "))
    });
    if val("ProxyEnable").as_deref() != Some("0x1") { return System::default(); }
    let server = val("ProxyServer").unwrap_or_default();
    let mut s = System { bypass: val("ProxyOverride").unwrap_or_default(), ..Default::default() };
    if server.contains('=') {
        for p in server.split(';') {
            match p.split_once('=') {
                Some(("http", v)) => s.http = Some(v.into()),
                Some(("https", v)) => s.https = Some(v.into()),
                Some(("socks", v)) => s.socks = Some(format!("socks5h://{v}")),
                _ => {}
            }
        }
    } else if !server.is_empty() {
        s.http = Some(server.clone());
        s.https = Some(server);
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;
    fn u(s: &str) -> url::Url { url::Url::parse(s).unwrap() }

    #[test]
    fn selection_and_bypass() {
        assert!(bypassed("*.example.com,10.0.0.0/8", "a.example.com", 80));
        assert!(bypassed("10.0.0.0/8", "10.2.3.4", 80));
        assert!(bypassed("h:81", "h", 81) && !bypassed("h:81", "h", 80));
        let env = |n: &str| match n { "http_proxy" => Some("http://u:p%40@envp:3128".into()), "NO_PROXY" => Some(".skip.test".into()), _ => None };
        let sys = || System { https: Some("sysp:1".into()), ..Default::default() };
        let cfg = ProxySettings::default();
        let p = select(&cfg, &u("http://a.test/"), &env, &sys).unwrap();
        assert_eq!((p.host.as_str(), p.port, p.password.as_str()), ("envp", 3128, "p@"));
        assert_eq!(select(&cfg, &u("https://a.test/"), &env, &sys).unwrap().host, "sysp");
        assert!(select(&cfg, &u("http://x.skip.test/"), &env, &sys).is_none());
        assert!(select(&cfg, &u("http://127.0.0.1/"), &env, &sys).is_none());
        let custom = ProxySettings { custom: true, host: "c".into(), for_https: false, bypass: "no.test".into(), ..Default::default() };
        assert_eq!(select(&custom, &u("http://127.0.0.1/"), &env, &sys).unwrap().host, "c");
        assert!(select(&custom, &u("https://a.test/"), &env, &sys).is_none());
        assert!(select(&custom, &u("http://no.test/"), &env, &sys).is_none());
    }

    #[test]
    fn os_formats() {
        let s = parse_scutil("<dictionary> {\n  ExceptionsList : <array> {\n    0 : *.local\n  }\n  HTTPEnable : 1\n  HTTPPort : 8888\n  HTTPProxy : 10.0.0.1\n  HTTPSEnable : 0\n}\n");
        assert_eq!(s.http.as_deref(), Some("http://10.0.0.1:8888"));
        assert_eq!((s.https, s.bypass.as_str()), (None, "*.local"));
        let r = parse_reg("    ProxyEnable    REG_DWORD    0x1\n    ProxyServer    REG_SZ    http=a:1;https=b:2\n    ProxyOverride    REG_SZ    <local>\n");
        assert_eq!((r.http.as_deref(), r.https.as_deref(), r.bypass.as_str()), (Some("a:1"), Some("b:2"), "<local>"));
    }
}
