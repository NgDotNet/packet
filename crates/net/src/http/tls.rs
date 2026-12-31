//! rustls configuration. Only TLS 1.2 and 1.3 exist in this build.
use std::sync::{Arc, LazyLock, OnceLock};
use anyhow::Context;
use packet_core::*;
use rustls::client::WebPkiServerVerifier;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer, ServerName, UnixTime};
use rustls::{ClientConfig, DigitallySignedStruct, RootCertStore, SignatureScheme};

static NATIVE: LazyLock<Vec<CertificateDer<'static>>> = LazyLock::new(|| rustls_native_certs::load_native_certs().certs);

#[derive(Debug)]
struct Verifier {
    inner: Arc<WebPkiServerVerifier>,
    enforce: bool,
    error: Arc<OnceLock<String>>,
}

impl ServerCertVerifier for Verifier {
    fn verify_server_cert(&self, ee: &CertificateDer<'_>, inter: &[CertificateDer<'_>], name: &ServerName<'_>, ocsp: &[u8], now: UnixTime) -> Result<ServerCertVerified, rustls::Error> {
        match self.inner.verify_server_cert(ee, inter, name, ocsp, now) {
            Ok(v) => Ok(v),
            Err(e) => {
                let _ = self.error.set(friendly(&e));
                if self.enforce { Err(e) } else { Ok(ServerCertVerified::assertion()) }
            }
        }
    }
    fn verify_tls12_signature(&self, m: &[u8], c: &CertificateDer<'_>, d: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, rustls::Error> {
        if self.enforce { self.inner.verify_tls12_signature(m, c, d) } else { Ok(HandshakeSignatureValid::assertion()) }
    }
    fn verify_tls13_signature(&self, m: &[u8], c: &CertificateDer<'_>, d: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, rustls::Error> {
        if self.enforce { self.inner.verify_tls13_signature(m, c, d) } else { Ok(HandshakeSignatureValid::assertion()) }
    }
    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> { self.inner.supported_verify_schemes() }
}

fn friendly(e: &rustls::Error) -> String {
    use rustls::CertificateError as C;
    match e {
        rustls::Error::InvalidCertificate(c) => match c {
            C::UnknownIssuer => "Self-signed certificate or unknown certificate authority".into(),
            C::Expired | C::ExpiredContext { .. } => "Certificate has expired".into(),
            C::NotValidForName | C::NotValidForNameContext { .. } => "Certificate does not match the host name".into(),
            C::NotValidYet | C::NotValidYetContext { .. } => "Certificate is not yet valid".into(),
            other => format!("Invalid certificate: {other:?}"),
        },
        other => other.to_string(),
    }
}

/// Accepts IANA names and the OpenSSL spellings of the same suites.
fn suite_matches(s: &rustls::SupportedCipherSuite, wanted: &str) -> bool {
    let iana = format!("{:?}", s.suite()).replace("TLS13_", "TLS_");
    let openssl = iana.strip_prefix("TLS_").unwrap_or(&iana).replace("_WITH_", "-").replace("AES_", "AES").replace("_SHA", "-SHA").replace('_', "-");
    let w = wanted.trim();
    w.eq_ignore_ascii_case(&iana) || w.eq_ignore_ascii_case(&openssl) || w.eq_ignore_ascii_case(&openssl.replace("CHACHA20-POLY1305-SHA256", "CHACHA20-POLY1305"))
}

pub(crate) struct Tls { pub config: Arc<ClientConfig>, pub error: Arc<OnceLock<String>> }

pub(crate) fn config(settings: &AppSettings, rs: &RequestSettings, host: &str, port: u16, alpn: &[&str]) -> anyhow::Result<Tls> {
    let disabled = rs.disabled_tls.clone().unwrap_or_default();
    let off = |n: &str| disabled.iter().any(|d| d.eq_ignore_ascii_case(n));
    let mut versions = vec![];
    if !off("TLSv1_3") { versions.push(&rustls::version::TLS13); }
    if !off("TLSv1_2") { versions.push(&rustls::version::TLS12); }
    anyhow::ensure!(!versions.is_empty(), "TLS 1.2 and 1.3 are both disabled; TLS 1.0 and 1.1 are not supported by this build");

    #[allow(deprecated)] // ring is the only provider in this build
    let mut provider = rustls::crypto::ring::default_provider();
    if let Some(ciphers) = rs.ciphers.as_ref().filter(|c| !c.is_empty()) {
        let chosen: Vec<_> = ciphers.iter().filter_map(|w| provider.cipher_suites.iter().find(|s| suite_matches(s, w)).copied()).collect();
        anyhow::ensure!(!chosen.is_empty(), "none of the selected cipher suites is supported: {}", ciphers.join(":"));
        provider.cipher_suites = chosen;
    }
    let provider = Arc::new(provider);

    let mut roots = RootCertStore { roots: webpki_roots::TLS_SERVER_ROOTS.to_vec() };
    roots.add_parsable_certificates(NATIVE.iter().cloned());
    if settings.ca_enabled && !settings.ca_file.is_empty() {
        let certs = read_certs(&settings.ca_file).context("cannot load CA certificate file")?;
        for c in certs { roots.add(c).context("invalid certificate in CA file")?; }
    }
    let inner = WebPkiServerVerifier::builder_with_provider(Arc::new(roots), provider.clone()).build()?;
    let error = Arc::new(OnceLock::new());
    let verifier = Arc::new(Verifier { inner, enforce: rs.verify_tls.unwrap_or(true), error: error.clone() });
    let builder = ClientConfig::builder_with_provider(provider)
        .with_protocol_versions(&versions)
        .context("selected cipher suites do not match the enabled TLS versions")?
        .dangerous()
        .with_custom_certificate_verifier(verifier);
    let mut cfg = match client_cert(settings, host, port) {
        Some(c) => {
            let (chain, key) = load_client_cert(c).with_context(|| format!("client certificate for {host}"))?;
            builder.with_client_auth_cert(chain, key).context("client certificate and key do not match")?
        }
        None => builder.with_no_client_auth(),
    };
    cfg.alpn_protocols = alpn.iter().map(|a| a.as_bytes().to_vec()).collect();
    Ok(Tls { config: Arc::new(cfg), error })
}

/// Everything besides the address that decides what a TLS session is allowed to be.
pub(crate) fn fingerprint(settings: &AppSettings, rs: &RequestSettings, host: &str, port: u16) -> String {
    let stamp = |path: &str| std::fs::metadata(path).ok().map(|m| (m.len(), m.modified().ok()));
    let ca = (settings.ca_enabled && !settings.ca_file.is_empty()).then(|| (&settings.ca_file, stamp(&settings.ca_file)));
    let cert = client_cert(settings, host, port).map(|c| (c, stamp(&c.crt), stamp(&c.key), stamp(&c.pfx)));
    format!("{:?}", (rs.verify_tls.unwrap_or(true), &rs.disabled_tls, &rs.ciphers, ca, cert))
}

fn client_cert<'a>(settings: &'a AppSettings, host: &str, port: u16) -> Option<&'a ClientCert> {
    settings.client_certs.iter().find(|c| {
        let h = c.host.trim();
        let h = h.split_once("://").map_or(h, |x| x.1).trim_end_matches('/');
        let host_ok = h.eq_ignore_ascii_case(host)
            || h.strip_prefix('*').is_some_and(|suf| suf.starts_with('.') && host.to_ascii_lowercase().ends_with(&suf.to_ascii_lowercase()));
        host_ok && c.port.is_none_or(|p| p == port)
    })
}

fn read_certs(path: &str) -> anyhow::Result<Vec<CertificateDer<'static>>> {
    let pem = std::fs::read(path).with_context(|| format!("cannot read {path}"))?;
    let certs: Vec<_> = CertificateDer::pem_slice_iter(&pem).collect::<Result<_, _>>().map_err(|e| anyhow::anyhow!("{path}: {e}"))?;
    anyhow::ensure!(!certs.is_empty(), "{path} contains no PEM certificate");
    Ok(certs)
}

fn load_client_cert(c: &ClientCert) -> anyhow::Result<(Vec<CertificateDer<'static>>, PrivateKeyDer<'static>)> {
    if !c.pfx.is_empty() {
        let data = std::fs::read(&c.pfx).with_context(|| format!("cannot read {}", c.pfx))?;
        let ks = p12_keystore::KeyStore::from_pkcs12(&data, &c.passphrase, Default::default())
            .map_err(|e| anyhow::anyhow!("cannot open PFX (wrong passphrase?): {e}"))?;
        let (_, chain) = ks.private_key_chain().context("PFX contains no private key with certificate")?;
        let certs = chain.certs().iter().map(|c| CertificateDer::from(c.as_der().to_vec())).collect();
        let key = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(chain.key().as_der().to_vec()));
        return Ok((certs, key));
    }
    let chain = read_certs(&c.crt)?;
    let pem = std::fs::read_to_string(&c.key).with_context(|| format!("cannot read {}", c.key))?;
    let key = if pem.contains("BEGIN ENCRYPTED PRIVATE KEY") {
        let (_, doc) = pkcs8::SecretDocument::from_pem(&pem[pem.find("-----BEGIN ENCRYPTED").unwrap_or(0)..])
            .map_err(|e| anyhow::anyhow!("bad encrypted key: {e}"))?;
        let enc = pkcs8::EncryptedPrivateKeyInfoRef::try_from(doc.as_bytes()).map_err(|e| anyhow::anyhow!("bad encrypted key: {e}"))?;
        let plain = enc.decrypt(c.passphrase.as_bytes()).map_err(|_| anyhow::anyhow!("cannot decrypt key: wrong passphrase or unsupported cipher"))?;
        PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(plain.as_bytes().to_vec()))
    } else {
        anyhow::ensure!(!pem.contains("Proc-Type: 4,ENCRYPTED"), "legacy encrypted PEM keys are not supported; convert the key to PKCS#8");
        PrivateKeyDer::from_pem_slice(pem.as_bytes()).map_err(|e| anyhow::anyhow!("{}: {e}", c.key))?
    };
    Ok((chain, key))
}

/// Fills the TLS part of `NetInfo` from a finished handshake.
pub(crate) fn describe(conn: &rustls::ClientConnection, error: Option<&String>, net: &mut NetInfo) {
    net.tls_protocol = match conn.protocol_version() {
        Some(rustls::ProtocolVersion::TLSv1_3) => "TLSv1.3".into(),
        Some(rustls::ProtocolVersion::TLSv1_2) => "TLSv1.2".into(),
        other => other.map(|v| format!("{v:?}")).unwrap_or_default(),
    };
    net.cipher = conn.negotiated_cipher_suite().map(|s| format!("{:?}", s.suite()).replace("TLS13_", "TLS_")).unwrap_or_default();
    net.tls_error = error.cloned();
    let Some(leaf) = conn.peer_certificates().and_then(|c| c.first()) else { return };
    let Ok((_, cert)) = x509_parser::parse_x509_certificate(leaf) else { return };
    let cn = |n: &x509_parser::x509::X509Name| n.iter_common_name().next().and_then(|a| a.as_str().ok()).unwrap_or_default().to_string();
    net.cert_cn = cn(cert.subject());
    net.issuer_cn = cn(cert.issuer());
    net.cert_expires = chrono::DateTime::from_timestamp(cert.validity().not_after.timestamp(), 0)
        .map(|d| d.format("%Y-%m-%d %H:%M:%S UTC").to_string()).unwrap_or_default();
}
