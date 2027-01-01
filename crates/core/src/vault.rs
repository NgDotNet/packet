//! Encrypted local secrets (argon2id + AES-256-GCM); key optionally kept in the OS keychain.
use std::path::{Path, PathBuf};
use aes_gcm::{Aes256Gcm, KeyInit, aead::{Aead, Payload}};
use base64::{Engine, engine::general_purpose::STANDARD as B64};

#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct Secret { pub name: String, pub value: String, /** empty = any host */ pub domains: Vec<String>, pub enabled: bool }
pub struct Vault { pub secrets: Vec<Secret>, path: PathBuf, key: [u8; 32], salt: [u8; 16] }

#[derive(serde::Serialize, serde::Deserialize)]
struct File { version: u32, m_cost: u32, t_cost: u32, p_cost: u32, salt: String, nonce: String, data: String }

const M_COST: u32 = 19 * 1024;
const T_COST: u32 = 2;
const P_COST: u32 = 1;
const SERVICE: &str = "dev.packet.vault";

fn derive(passphrase: &str, salt: &[u8], m: u32, t: u32, p: u32) -> anyhow::Result<[u8; 32]> {
    // A tampered file must not be able to demand unbounded memory or time.
    anyhow::ensure!(m <= 1 << 20 && t <= 16 && p <= 8, "vault key parameters are out of range");
    let params = argon2::Params::new(m, t, p, Some(32)).map_err(|e| anyhow::anyhow!("vault parameters: {e}"))?;
    let mut key = [0u8; 32];
    argon2::Argon2::new(argon2::Algorithm::Argon2id, argon2::Version::V0x13, params)
        .hash_password_into(passphrase.as_bytes(), salt, &mut key)
        .map_err(|e| anyhow::anyhow!("key derivation: {e}"))?;
    Ok(key)
}

fn aad(f: &File) -> String { format!("packet-vault:{}:{}:{}:{}:{}", f.version, f.m_cost, f.t_cost, f.p_cost, f.salt) }

impl Vault {
    pub fn exists(path: &Path) -> bool { path.is_file() }
    /// Creates the vault when absent; wrong passphrase is an error.
    pub fn unlock(path: &Path, passphrase: &str) -> anyhow::Result<Vault> {
        if !path.exists() {
            anyhow::ensure!(!passphrase.is_empty(), "the vault passphrase must not be empty");
            let salt: [u8; 16] = rand::random();
            let v = Vault { secrets: vec![], path: path.to_owned(), key: derive(passphrase, &salt, M_COST, T_COST, P_COST)?, salt };
            v.save()?;
            return Ok(v);
        }
        let file: File = serde_json::from_slice(&std::fs::read(path)?)?;
        anyhow::ensure!(file.version == 1, "unsupported vault version {}", file.version);
        let salt: [u8; 16] = B64.decode(&file.salt)?.try_into().map_err(|_| anyhow::anyhow!("damaged vault salt"))?;
        let nonce: [u8; 12] = B64.decode(&file.nonce)?.try_into().map_err(|_| anyhow::anyhow!("damaged vault nonce"))?;
        let key = derive(passphrase, &salt, file.m_cost, file.t_cost, file.p_cost)?;
        let plain = Aes256Gcm::new(&key.into())
            .decrypt(&nonce.into(), Payload { msg: &B64.decode(&file.data)?, aad: aad(&file).as_bytes() })
            .map_err(|_| anyhow::anyhow!("wrong passphrase or damaged vault"))?;
        let mut v = Vault { secrets: serde_json::from_slice(&plain)?, path: path.to_owned(), key, salt };
        // Files written with other costs are re-keyed to the current ones so `save` stays consistent.
        if (file.m_cost, file.t_cost, file.p_cost) != (M_COST, T_COST, P_COST) { v.key = derive(passphrase, &salt, M_COST, T_COST, P_COST)?; }
        Ok(v)
    }
    pub fn save(&self) -> anyhow::Result<()> {
        let nonce: [u8; 12] = rand::random();
        let mut file = File { version: 1, m_cost: M_COST, t_cost: T_COST, p_cost: P_COST, salt: B64.encode(self.salt), nonce: B64.encode(nonce), data: String::new() };
        let plain = serde_json::to_vec(&self.secrets)?;
        let sealed = Aes256Gcm::new(&self.key.into())
            .encrypt(&nonce.into(), Payload { msg: &plain, aad: aad(&file).as_bytes() })
            .map_err(|_| anyhow::anyhow!("vault encryption failed"))?;
        file.data = B64.encode(sealed);
        crate::store::write_atomic(&self.path, &serde_json::to_vec_pretty(&file)?)
    }
    /// Secrets allowed for `host`, for `Scopes::vault`. App-internal `ai:<provider>` keys and `sm:<name>`
    /// secret-manager credentials are never included: an imported collection could otherwise send them
    /// anywhere via `{{vault:ai:…}}`.
    pub fn for_host(&self, host: &str) -> crate::vars::Map {
        self.secrets.iter().filter(|s| s.enabled && !s.name.starts_with("ai:") && !s.name.starts_with("sm:") && s.allows(host)).map(|s| (s.name.clone(), s.value.clone())).collect()
    }
    /// Remembers the passphrase of this vault in the OS keychain.
    pub fn keychain_store(path: &Path, passphrase: &str) -> anyhow::Result<()> { Ok(keychain_entry(path)?.set_password(passphrase)?) }
    /// `None` when nothing is stored or the keychain is unavailable.
    pub fn keychain_load(path: &Path) -> Option<String> { keychain_entry(path).ok()?.get_password().ok() }
    pub fn keychain_delete(path: &Path) -> anyhow::Result<()> { Ok(keychain_entry(path)?.delete_credential()?) }
}

fn keychain_entry(path: &Path) -> anyhow::Result<keyring::Entry> { Ok(keyring::Entry::new(SERVICE, &path.to_string_lossy())?) }

impl Secret {
    /// Whether this secret may be sent to `host` (a host name, `host:port` or URL).
    pub fn allows(&self, host: &str) -> bool {
        if self.domains.iter().all(|d| d.trim().is_empty()) { return true; }
        let host = bare_host(host);
        !host.is_empty() && self.domains.iter().any(|d| domain_matches(&bare_host(d), &host))
    }
}

fn bare_host(s: &str) -> String {
    let s = s.trim();
    let s = s.split_once("://").map_or(s, |x| x.1);
    let s = s.split(['/', '?', '#']).next().unwrap_or("");
    let s = s.rsplit_once('@').map_or(s, |x| x.1);
    let s = match s.strip_prefix('[') {
        Some(v6) => v6.split(']').next().unwrap_or(""),
        None if s.matches(':').count() == 1 => s.split(':').next().unwrap_or(""),
        None => s,
    };
    s.trim_end_matches('.').to_ascii_lowercase()
}

/// `*.example.com` covers any depth of subdomain; elsewhere `*` stays within one label.
fn domain_matches(pattern: &str, host: &str) -> bool {
    if pattern == "*" { return true; }
    if let Some(rest) = pattern.strip_prefix("*.") {
        return host.match_indices('.').any(|(i, _)| i > 0 && domain_matches(rest, &host[i + 1..]));
    }
    let (p, h): (Vec<&str>, Vec<&str>) = (pattern.split('.').collect(), host.split('.').collect());
    p.len() == h.len() && p.iter().zip(&h).all(|(p, h)| label_matches(p, h))
}

fn label_matches(p: &str, h: &str) -> bool {
    let mut parts = p.split('*');
    let first = parts.next().unwrap_or("");
    let Some(mut rest) = h.strip_prefix(first) else { return false };
    let mut parts: Vec<&str> = parts.collect();
    let Some(last) = parts.pop() else { return rest.is_empty() };
    for part in parts {
        let Some(i) = rest.find(part) else { return false };
        rest = &rest[i + part.len()..];
    }
    rest.ends_with(last)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test] fn create_save_reopen_and_reject() {
        let path = std::env::temp_dir().join(format!("bm-vault-{}", uuid::Uuid::new_v4().simple()));
        assert!(!Vault::exists(&path));
        let mut v = Vault::unlock(&path, "correct horse").unwrap();
        v.secrets.push(Secret { name: "token".into(), value: "s3cret-value".into(), domains: vec!["*.example.com".into()], enabled: true });
        v.save().unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        }
        assert!(!std::fs::read_to_string(&path).unwrap().contains("s3cret"));
        assert!(Vault::unlock(&path, "wrong").is_err());
        let v = Vault::unlock(&path, "correct horse").unwrap();
        assert_eq!(v.for_host("api.example.com:443").get("token").unwrap(), "s3cret-value");
        assert!(v.for_host("example.com.evil.net").is_empty());
        std::fs::remove_file(path).unwrap();
    }

    #[test] fn ai_keys_never_reach_requests() {
        let secret = |n: &str| Secret { name: n.into(), value: "v".into(), domains: vec![], enabled: true };
        let mut v = Vault::unlock(&std::env::temp_dir().join(format!("bm-vault-{}", uuid::Uuid::new_v4().simple())), "p").unwrap();
        v.secrets = vec![secret("ai:anthropic"), secret("sm:prod"), secret("plain")];
        assert_eq!(v.for_host("example.com").keys().collect::<Vec<_>>(), ["plain"]);
        let _ = std::fs::remove_file(&v.path);
    }

    #[test] fn domain_rules() {
        let s = |d: &str| Secret { domains: vec![d.into()], enabled: true, ..Default::default() };
        assert!(s("*.example.com").allows("https://a.b.EXAMPLE.com/x"));
        assert!(!s("*.example.com").allows("example.com"));
        assert!(!s("*.example.com").allows("badexample.com"));
        assert!(s("example.com").allows("user@example.com:8080"));
        assert!(!s("example.com").allows("a.example.com"));
        assert!(s("api-*.example.com").allows("api-eu.example.com"));
        assert!(!s("api.*").allows("api.evil.com"));
        assert!(s("").allows("anything"));
    }
}
