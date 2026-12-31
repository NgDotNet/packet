//! Proxy tunnels (HTTP CONNECT, SOCKS) for every session protocol.
use crate::common::{self, BoxIo};
use anyhow::{Context, bail};
use packet_core::*;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio_socks::tcp::{Socks4Stream, Socks5Stream};

// Same selection and bypass rules as plain HTTP requests.
use packet_net::http::proxy::{self as rules, Proxy};

async fn tcp(host: &str, port: u16) -> anyhow::Result<TcpStream> {
    let stream = TcpStream::connect((host, port)).await.with_context(|| format!("cannot connect to {host}:{port}"))?;
    let _ = stream.set_nodelay(true);
    Ok(stream)
}

/// Byte stream to `host:port`. `secure` picks the HTTPS or HTTP side of the proxy settings.
pub(crate) async fn open(app: &AppSettings, host: &str, port: u16, secure: bool) -> anyhow::Result<BoxIo> {
    let authority = if host.contains(':') { format!("[{host}]:{port}") } else { format!("{host}:{port}") };
    let target = url::Url::parse(&format!("{}://{authority}", if secure { "https" } else { "http" })).context("invalid host name")?;
    let env = |n: &str| std::env::var(n).ok();
    let Some(proxy) = rules::select(&app.proxy, &target, &env, &rules::system) else { return Ok(Box::new(tcp(host, port).await?)) };
    let stream = tcp(&proxy.host, proxy.port).await.context("proxy unreachable")?;
    if proxy.is_socks() { return Ok(Box::new(socks(&proxy, stream, host, port).await?)); }
    let mut io: BoxIo = match proxy.scheme.as_str() {
        "http" => Box::new(stream),
        "https" => {
            let cfg = crate::tls::client_config(&RequestSettings::default(), app, &proxy.host, &["http/1.1"])?;
            common::handshake(Box::new(stream), cfg, &proxy.host).await?
        }
        other => bail!("unsupported proxy type {other:?}"),
    };
    connect_tunnel(&mut io, &authority, &proxy).await?;
    Ok(io)
}

async fn connect_tunnel(io: &mut BoxIo, authority: &str, proxy: &Proxy) -> anyhow::Result<()> {
    let mut head = format!("CONNECT {authority} HTTP/1.1\r\nHost: {authority}\r\n");
    if let Some(a) = proxy.authorization() { head += &format!("Proxy-Authorization: {a}\r\n"); }
    head += "\r\n";
    io.write_all(head.as_bytes()).await?;
    io.flush().await?;
    // Byte by byte so that nothing belonging to the tunnel is consumed.
    let mut answer = Vec::new();
    while !answer.ends_with(b"\r\n\r\n") {
        anyhow::ensure!(answer.len() < 16 << 10, "proxy CONNECT response is too large");
        answer.push(io.read_u8().await.context("proxy closed the connection during CONNECT")?);
    }
    let text = String::from_utf8_lossy(&answer);
    let status = text.lines().next().unwrap_or_default();
    match status.split_whitespace().nth(1) {
        Some(code) if code.starts_with('2') => Ok(()),
        Some("407") => bail!("proxy authentication required (407)"),
        _ => bail!("proxy CONNECT failed: {status}"),
    }
}

async fn socks(proxy: &Proxy, stream: TcpStream, host: &str, port: u16) -> anyhow::Result<TcpStream> {
    let (user, password) = (proxy.username.as_str(), proxy.password.as_str());
    // socks5 (without h) and socks4 resolve names locally.
    let remote_dns = matches!(proxy.scheme.as_str(), "socks5h" | "socks4a") || host.parse::<std::net::IpAddr>().is_ok();
    let target = if remote_dns { (host.to_string(), port) } else {
        let found = tokio::net::lookup_host((host, port)).await.with_context(|| format!("DNS lookup failed for {host}"))?.collect::<Vec<_>>();
        let a = found.iter().find(|a| a.is_ipv4()).or(found.first()).context("DNS lookup returned no address")?;
        (a.ip().to_string(), port)
    };
    let target = (target.0.as_str(), target.1);
    let v4 = proxy.scheme.starts_with("socks4");
    let connected = match (v4, user.is_empty()) {
        (false, true) => Socks5Stream::connect_with_socket(stream, target).await.map(Socks5Stream::into_inner),
        (false, false) => Socks5Stream::connect_with_password_and_socket(stream, target, user, password).await.map(Socks5Stream::into_inner),
        (true, true) => Socks4Stream::connect_with_socket(stream, target).await.map(Socks4Stream::into_inner),
        (true, false) => Socks4Stream::connect_with_userid_and_socket(stream, target, user).await.map(Socks4Stream::into_inner),
    };
    connected.context("SOCKS proxy")
}
