//! rustls client configuration shared by all protocols.
use packet_core::*;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::{CryptoProvider, verify_tls12_signature, verify_tls13_signature};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer, ServerName, UnixTime, pem::PemObject};
use rustls::{ClientConfig, DigitallySignedStruct, RootCertStore, SignatureScheme};
use std::sync::Arc;
use anyhow::Context;

#[derive(Debug)]
struct NoVerify(Arc<CryptoProvider>);
impl ServerCertVerifier for NoVerify {
    fn verify_server_cert(&self, _: &CertificateDer<'_>, _: &[CertificateDer<'_>], _: &ServerName<'_>, _: &[u8], _: UnixTime) -> Result<ServerCertVerified, rustls::Error> { Ok(ServerCertVerified::assertion()) }
    fn verify_tls12_signature(&self, m: &[u8], c: &CertificateDer<'_>, d: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, rustls::Error> { verify_tls12_signature(m, c, d, &self.0.signature_verification_algorithms) }
    fn verify_tls13_signature(&self, m: &[u8], c: &CertificateDer<'_>, d: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, rustls::Error> { verify_tls13_signature(m, c, d, &self.0.signature_verification_algorithms) }
    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> { self.0.signature_verification_algorithms.supported_schemes() }
}

fn host_matches(pattern: &str, host: &str) -> bool {
    let p = pattern.trim().to_ascii_lowercase();
    let h = host.trim_matches(['[', ']']).to_ascii_lowercase();
    match p.strip_prefix("*.") {
        Some(suffix) => h.strip_suffix(suffix).is_some_and(|s| s.ends_with('.')),
        None => p == h,
    }
}

fn client_identity(c: &ClientCert) -> anyhow::Result<(Vec<CertificateDer<'static>>, PrivateKeyDer<'static>)> {
    if !c.pfx.is_empty() {
        let data = std::fs::read(&c.pfx).context("cannot read PFX file")?;
        let store = p12_keystore::KeyStore::from_pkcs12(&data, &c.passphrase, p12_keystore::Pkcs12ImportPolicy::Relaxed).map_err(|e| anyhow::anyhow!("cannot open PFX: {e}"))?;
        let (_, chain) = store.private_key_chain().context("PFX has no private key")?;
        let certs = chain.certs().iter().map(|x| CertificateDer::from(x.as_der().to_vec())).collect();
        return Ok((certs, PrivatePkcs8KeyDer::from(chain.key().as_der().to_vec()).into()));
    }
    let certs = CertificateDer::pem_file_iter(&c.crt).context("cannot read client certificate")?.collect::<Result<Vec<_>, _>>().context("invalid client certificate PEM")?;
    anyhow::ensure!(!certs.is_empty(), "no certificate in {}", c.crt);
    let key = PrivateKeyDer::from_pem_file(&c.key).context("cannot read client key (encrypted PEM keys are not supported; use PFX)")?;
    Ok((certs, key))
}

/// Honours `verify_tls`, the app's custom CA file, client certificates matching `host`, and disabled TLS versions.
pub fn client_config(rs: &RequestSettings, app: &AppSettings, host: &str, alpn: &[&str]) -> anyhow::Result<Arc<ClientConfig>> {
    let rs = rs.over(&app.request);
    #[allow(deprecated)] // the ring provider is what the workspace enables
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let off = rs.disabled_tls.clone().unwrap_or_default();
    let disabled = |v: &str| off.iter().any(|d| d.replace(['_', ' ', 'v', 'V'], "").eq_ignore_ascii_case(&format!("TLS{v}")));
    let mut versions = vec![];
    if !disabled("1.3") { versions.push(&rustls::version::TLS13); }
    if !disabled("1.2") { versions.push(&rustls::version::TLS12); }
    let builder = ClientConfig::builder_with_provider(provider.clone()).with_protocol_versions(&versions).context("no TLS version left enabled")?;

    let builder = if rs.verify_tls.unwrap_or(true) {
        let mut roots = RootCertStore::empty();
        roots.add_parsable_certificates(rustls_native_certs::load_native_certs().certs);
        roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
        if app.ca_enabled && !app.ca_file.is_empty() {
            for c in CertificateDer::pem_file_iter(&app.ca_file).context("cannot read CA file")? {
                roots.add(c.context("invalid CA PEM")?).context("unusable CA certificate")?;
            }
        }
        builder.with_root_certificates(roots)
    } else {
        builder.dangerous().with_custom_certificate_verifier(Arc::new(NoVerify(provider)))
    };

    let mut cfg = match app.client_certs.iter().find(|c| host_matches(&c.host, host)) {
        Some(c) => {
            let (certs, key) = client_identity(c)?;
            builder.with_client_auth_cert(certs, key).context("client certificate and key do not match")?
        }
        None => builder.with_no_client_auth(),
    };
    cfg.alpn_protocols = alpn.iter().map(|a| a.as_bytes().to_vec()).collect();
    Ok(Arc::new(cfg))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_patterns() {
        assert!(host_matches("Example.com", "example.com"));
        assert!(host_matches("*.example.com", "a.example.com"));
        assert!(!host_matches("*.example.com", "example.com"));
        assert!(!host_matches("*.example.com", "badexample.com"));
    }

    #[test]
    fn config_options() {
        let app = AppSettings::default();
        let c = client_config(&RequestSettings::default(), &app, "h", &["mqtt"]).unwrap();
        assert_eq!(c.alpn_protocols, vec![b"mqtt".to_vec()]);
        let rs = RequestSettings { disabled_tls: Some(vec!["TLSv1.2".into(), "TLSv1.3".into()]), ..Default::default() };
        assert!(client_config(&rs, &app, "h", &[]).is_err());
        let bad = AppSettings { ca_enabled: true, ca_file: "/nonexistent".into(), ..Default::default() };
        assert!(client_config(&RequestSettings::default(), &bad, "h", &[]).is_err());
    }
}
