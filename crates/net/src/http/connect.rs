//! DNS, TCP, proxy tunnelling and TLS, each timed separately.
use std::net::SocketAddr;
use std::time::Instant;
use anyhow::{Context, bail};
use packet_core::*;
use rustls::pki_types::ServerName;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;
use tokio_socks::tcp::{Socks4Stream, Socks5Stream};
use super::{proxy::Proxy, tls};

pub(crate) trait Io: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> Io for T {}

pub(crate) struct Connected {
    pub io: Box<dyn Io>,
    pub h2: bool,
    pub net: NetInfo,
    pub timings: Timings,
    /// Plain-HTTP proxy: the request line needs the absolute URL.
    pub absolute_form: bool,
    pub proxy_auth: Option<String>,
}

fn ms(t: Instant) -> f64 { t.elapsed().as_secs_f64() * 1000.0 }

async fn resolve(host: &str, port: u16) -> anyhow::Result<Vec<SocketAddr>> {
    let v: Vec<_> = tokio::net::lookup_host((host, port)).await.with_context(|| format!("DNS lookup failed for {host}"))?.collect();
    anyhow::ensure!(!v.is_empty(), "DNS lookup returned no address for {host}");
    Ok(v)
}

async fn dial(addrs: &[SocketAddr]) -> anyhow::Result<TcpStream> {
    let mut last = None;
    for a in addrs {
        match TcpStream::connect(a).await {
            Ok(s) => { let _ = s.set_nodelay(true); return Ok(s); }
            Err(e) => last = Some(anyhow::anyhow!("could not connect to {a}: {e}")),
        }
    }
    Err(last.unwrap_or_else(|| anyhow::anyhow!("no address to connect to")))
}

async fn tunnel(io: &mut Box<dyn Io>, authority: &str, proxy: &Proxy) -> anyhow::Result<()> {
    let mut head = format!("CONNECT {authority} HTTP/1.1\r\nHost: {authority}\r\n");
    if let Some(a) = proxy.authorization() { head += &format!("Proxy-Authorization: {a}\r\n"); }
    head += "\r\n";
    io.write_all(head.as_bytes()).await?;
    io.flush().await?;
    // Byte-wise so that nothing belonging to the tunnel is consumed.
    let mut buf = Vec::new();
    while !buf.ends_with(b"\r\n\r\n") {
        anyhow::ensure!(buf.len() < 16 << 10, "proxy CONNECT response is too large");
        buf.push(io.read_u8().await.context("proxy closed the connection during CONNECT")?);
    }
    let line = String::from_utf8_lossy(&buf);
    let line = line.lines().next().unwrap_or_default();
    match line.split_whitespace().nth(1) {
        Some(s) if s.starts_with('2') => Ok(()),
        Some("407") => bail!("proxy authentication required (407)"),
        _ => bail!("proxy CONNECT failed: {line}"),
    }
}

async fn socks(proxy: &Proxy, tcp: TcpStream, host: &str, port: u16) -> anyhow::Result<TcpStream> {
    let remote_dns = matches!(proxy.scheme.as_str(), "socks5h" | "socks4a") || host.parse::<std::net::IpAddr>().is_ok();
    let auth = !proxy.username.is_empty();
    let local = if remote_dns { None } else {
        let all = resolve(host, port).await?;
        all.iter().find(|a| a.is_ipv4()).or(all.first()).copied()
    };
    let err = |e: tokio_socks::Error| anyhow::anyhow!("SOCKS proxy: {e}");
    let v4 = proxy.scheme.starts_with("socks4");
    Ok(match (v4, local) {
        (false, Some(a)) if auth => Socks5Stream::connect_with_password_and_socket(tcp, a, &proxy.username, &proxy.password).await.map_err(err)?.into_inner(),
        (false, Some(a)) => Socks5Stream::connect_with_socket(tcp, a).await.map_err(err)?.into_inner(),
        (false, None) if auth => Socks5Stream::connect_with_password_and_socket(tcp, (host, port), &proxy.username, &proxy.password).await.map_err(err)?.into_inner(),
        (false, None) => Socks5Stream::connect_with_socket(tcp, (host, port)).await.map_err(err)?.into_inner(),
        (true, Some(a)) if auth => Socks4Stream::connect_with_userid_and_socket(tcp, a, &proxy.username).await.map_err(err)?.into_inner(),
        (true, Some(a)) => Socks4Stream::connect_with_socket(tcp, a).await.map_err(err)?.into_inner(),
        (true, None) if auth => Socks4Stream::connect_with_userid_and_socket(tcp, (host, port), &proxy.username).await.map_err(err)?.into_inner(),
        (true, None) => Socks4Stream::connect_with_socket(tcp, (host, port)).await.map_err(err)?.into_inner(),
    })
}

pub(crate) async fn connect(settings: &AppSettings, rs: &RequestSettings, url: &url::Url, proxy: Option<&Proxy>) -> anyhow::Result<Connected> {
    let secure = matches!(url.scheme(), "https" | "wss");
    let host = url.host_str().context("URL has no host")?.trim_matches(['[', ']']).to_string();
    let port = url.port_or_known_default().context("URL has no port")?;
    let version = rs.version.unwrap_or_default();
    let (mut net, mut t) = (NetInfo::default(), Timings::default());

    let (dial_host, dial_port) = proxy.map_or((host.as_str(), port), |p| (p.host.as_str(), p.port));
    let start = Instant::now();
    let addrs = resolve(dial_host, dial_port).await?;
    t.dns_ms = ms(start);
    let start = Instant::now();
    let tcp = dial(&addrs).await?;
    net.local_addr = tcp.local_addr().map(|a| a.to_string()).unwrap_or_default();
    net.remote_addr = tcp.peer_addr().map(|a| a.to_string()).unwrap_or_default();
    let authority = format!("{}:{port}", url.host_str().unwrap_or_default());
    let tunnelled = secure || version == HttpVersion::Http2;
    let (mut absolute_form, mut proxy_auth) = (false, None);
    let mut io: Box<dyn Io> = match proxy {
        None => Box::new(tcp),
        Some(p) if p.is_socks() => Box::new(socks(p, tcp, &host, port).await?),
        Some(p) => {
            anyhow::ensure!(matches!(p.scheme.as_str(), "http" | "https"), "unsupported proxy type '{}'", p.scheme);
            let mut io: Box<dyn Io> = if p.scheme == "https" {
                let cfg = tls::config(settings, rs, &p.host, p.port, &["http/1.1"])?;
                let name = ServerName::try_from(p.host.clone()).context("invalid proxy host name")?;
                Box::new(TlsConnector::from(cfg.config).connect(name, tcp).await.map_err(|e| anyhow::anyhow!("TLS handshake with proxy failed: {e}"))?)
            } else {
                Box::new(tcp)
            };
            if tunnelled {
                tunnel(&mut io, &authority, p).await?;
            } else {
                absolute_form = true;
                proxy_auth = p.authorization();
            }
            io
        }
    };
    t.tcp_ms = ms(start);

    let mut h2 = version == HttpVersion::Http2;
    if secure {
        let alpn: &[&str] = match version { HttpVersion::Auto => &["h2", "http/1.1"], HttpVersion::Http1 => &["http/1.1"], HttpVersion::Http2 => &["h2"] };
        let cfg = tls::config(settings, rs, &host, port, alpn)?;
        let name = ServerName::try_from(host.clone()).context("invalid host name for TLS")?;
        let start = Instant::now();
        let stream = TlsConnector::from(cfg.config).connect(name, io).await.map_err(|e| {
            let why = cfg.error.get().cloned().unwrap_or_else(|| e.to_string());
            anyhow::anyhow!("TLS handshake failed: {why}")
        })?;
        t.tls_ms = ms(start);
        let (_, session) = stream.get_ref();
        tls::describe(session, cfg.error.get(), &mut net);
        let negotiated = session.alpn_protocol() == Some(b"h2");
        anyhow::ensure!(version != HttpVersion::Http2 || negotiated, "server did not agree to HTTP/2; switch the HTTP version to HTTP/1.x or Auto");
        h2 = negotiated;
        io = Box::new(stream);
    }
    Ok(Connected { io, h2, net, timings: t, absolute_form, proxy_auth })
}
