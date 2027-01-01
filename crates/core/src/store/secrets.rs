//! Values of secret variables, encrypted outside the workspace folder. Files in the workspace hold them empty.
use std::collections::{BTreeMap, HashMap};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock};
use aes_gcm::{Aes256Gcm, KeyInit, aead::{Aead, Payload}};
use base64::{Engine, engine::general_purpose::STANDARD as B64};
use parking_lot::Mutex;
use crate::model::*;
use super::files::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    /// The key is held by the OS keychain.
    Keychain,
    /// The key is a file readable only by this user.
    KeyFile,
}

pub trait Keychain: Send + Sync {
    /// `Ok(None)` when nothing is stored yet.
    fn get(&self) -> anyhow::Result<Option<String>>;
    fn set(&self, value: &str) -> anyhow::Result<()>;
}

struct OsKeychain;
impl OsKeychain { fn entry() -> anyhow::Result<keyring::Entry> { Ok(keyring::Entry::new("dev.packet.secrets", "key")?) } }
impl Keychain for OsKeychain {
    fn get(&self) -> anyhow::Result<Option<String>> {
        match Self::entry()?.get_password() { Ok(v) => Ok(Some(v)), Err(keyring::Error::NoEntry) => Ok(None), Err(e) => Err(e.into()) }
    }
    fn set(&self, value: &str) -> anyhow::Result<()> { Ok(Self::entry()?.set_password(value)?) }
}

/// The first key encrypts; all of them may decrypt.
#[derive(Clone)]
pub struct Keys { keys: Vec<[u8; 32]>, pub status: Status }

fn decode_key(s: &str) -> Option<[u8; 32]> { B64.decode(s.trim()).ok()?.try_into().ok() }
fn key_id(k: &[u8; 32]) -> String { hex::encode(&hash(k)[..6]) }

/// Keychain first; a 0600 key file when there is none. A key file, once present, stays usable for decryption.
pub fn resolve_keys(keychain: Option<&dyn Keychain>, file: &Path) -> anyhow::Result<Keys> {
    let from_file = || std::fs::read_to_string(file).ok().and_then(|s| decode_key(&s));
    if let Some(kc) = keychain {
        match kc.get() {
            Ok(Some(v)) => {
                let key = decode_key(&v).ok_or_else(|| anyhow::anyhow!("the secret key in the keychain is damaged"))?;
                return Ok(Keys { keys: std::iter::once(key).chain(from_file()).collect(), status: Status::Keychain });
            }
            Ok(None) if from_file().is_none() => {
                let key: [u8; 32] = rand::random();
                // Read back: some headless stores accept a value and then lose it.
                if kc.set(&B64.encode(key)).is_ok() && kc.get().ok().flatten().and_then(|v| decode_key(&v)) == Some(key) {
                    return Ok(Keys { keys: vec![key], status: Status::Keychain });
                }
            }
            _ => {}
        }
    }
    if let Some(key) = from_file() { return Ok(Keys { keys: vec![key], status: Status::KeyFile }); }
    anyhow::ensure!(!file.exists(), "the secret key file {} is damaged", file.display());
    std::fs::create_dir_all(file.parent().unwrap_or(Path::new(".")))?;
    // Linked into place whole: another process never reads a half-written key, and the first one wins.
    let tmp = file.with_extension(format!("{}.tmp", uuid::Uuid::new_v4().simple()));
    let mut f = private_options().write(true).create_new(true).open(&tmp)?;
    f.write_all(B64.encode(rand::random::<[u8; 32]>()).as_bytes())?;
    f.sync_all()?;
    let linked = std::fs::hard_link(&tmp, file).or_else(|e| if file.exists() { Err(e) } else { std::fs::rename(&tmp, file) });
    let _ = std::fs::remove_file(&tmp);
    if let Err(e) = linked && e.kind() != std::io::ErrorKind::AlreadyExists { return Err(e.into()); }
    Ok(Keys { keys: vec![from_file().ok_or_else(|| anyhow::anyhow!("cannot create the secret key file"))?], status: Status::KeyFile })
}

/// Where the encrypted values of a workspace live. Workspaces in the temp directory (tests, demos)
/// never touch the keychain or the app data directory.
pub(super) fn location(root: &Path) -> (PathBuf, bool) {
    if super::own_home().is_some() { return (super::Store::app_dir().join("secrets"), false); }
    let temp = std::env::temp_dir();
    let canon = |p: &Path| p.canonicalize().unwrap_or_else(|_| p.to_owned());
    if canon(root).starts_with(canon(&temp)) || cfg!(test) { return (temp.join("packet-ephemeral-secrets"), false); }
    (super::Store::app_dir().join("secrets"), true)
}

static KEYS: LazyLock<Mutex<HashMap<PathBuf, Keys>>> = LazyLock::new(Default::default);

pub(super) fn keys(dir: &Path, use_keychain: bool) -> anyhow::Result<Keys> {
    let mut cache = KEYS.lock();
    if let Some(k) = cache.get(dir) { return Ok(k.clone()); }
    let os = OsKeychain;
    // Two processes must not each create a key in the keychain.
    let _lock = lock(dir, "key.lock")?;
    let k = resolve_keys(use_keychain.then_some(&os as &dyn Keychain), &dir.join("key"))?;
    cache.insert(dir.to_owned(), k.clone());
    Ok(k)
}

/// One secret variable: which copy (`scope` is empty for the live value), whose, which name, which of that name.
#[derive(Clone, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub struct Slot { pub scope: String, pub owner: String, pub name: String, pub n: u32 }

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize, PartialEq)]
pub struct Value { pub value: String, pub initial: String }

#[derive(serde::Serialize, serde::Deserialize, Clone)]
struct Sealed { key: String, nonce: String, data: String }
#[derive(Default, serde::Serialize, serde::Deserialize)]
struct File { version: u32, /** the workspace id, and the folder these values belong to */ #[serde(default)] id: String, #[serde(default)] path: String, entries: BTreeMap<String, Sealed> }

fn canonical(p: &Path) -> String { p.canonicalize().unwrap_or_else(|_| p.to_owned()).to_string_lossy().into_owned() }

/// Whether the folder a record was made for still holds this workspace.
fn still_there(path: &str, id: &str) -> bool {
    read_in(Path::new(path), &Path::new(path).join("workspace.json")).is_ok_and(|b| String::from_utf8_lossy(&b).contains(id))
}

/// The record of one folder. Copies of a workspace carry the same id, so each folder has its own values:
/// a moved or renamed folder takes its record along, a copy starts from a snapshot of it. With
/// `write` false nothing changes and the record to start from is returned as it is.
fn record(dir: &Path, id: &str, root: &Path, write: bool) -> anyhow::Result<PathBuf> {
    let here = canonical(root);
    let stem = file_stem(id);
    let own = dir.join(format!("{stem}.{}.json", hex::encode(&hash(here.as_bytes())[..8])));
    if own.is_file() { return Ok(own); }
    let _lock = if write { Some(lock(dir, "records.lock")?) } else { None };
    if own.is_file() { return Ok(own); }
    let mut best: Option<(bool, Option<std::time::SystemTime>, PathBuf, File)> = None;
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        // `<id>.json` is how records were named before they were per folder.
        if !name.starts_with(&format!("{stem}.")) || !name.ends_with(".json") { continue; }
        let Some(file) = std::fs::read(e.path()).ok().and_then(|b| serde_json::from_slice::<File>(&b).ok()) else { continue };
        if !(file.id == id || file.id.is_empty() && name == format!("{stem}.json")) { continue; }
        let moved = file.path.is_empty() || canonical(Path::new(&file.path)) == here || !still_there(&file.path, id);
        let rank = (moved, e.metadata().and_then(|m| m.modified()).ok());
        if best.as_ref().is_none_or(|b| (b.0, b.1) < rank) { best = Some((rank.0, rank.1, e.path(), file)); }
    }
    let Some((moved, _, from, mut file)) = best else { return Ok(own) };
    if !write { return Ok(from); }
    let shared = !file.path.is_empty();
    file.id = id.into();
    file.path = here;
    write_atomic(&own, &serde_json::to_vec(&file)?)?;
    if moved && shared { std::fs::remove_file(from)?; }
    Ok(own)
}

/// What the store holds, without creating, moving or locking anything; nothing stored means no key is asked for.
pub(super) fn read_values(dir: &Path, use_keychain: bool, workspace_id: &str, root: &Path, write: bool) -> anyhow::Result<Vec<(Slot, Value)>> {
    let path = record(dir, workspace_id, root, write)?;
    let data = match std::fs::read(&path) { Ok(d) => d, Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(vec![]), Err(e) => return Err(e.into()) };
    let file: File = serde_json::from_slice(&data).map_err(|e| anyhow::anyhow!("the secret store is damaged: {e}"))?;
    let vault = Vaulted { path, id: workspace_id.into(), folder: canonical(root), keys: Arc::new(keys(dir, use_keychain)?) };
    Ok(file.entries.iter().filter_map(|(k, s)| Some((serde_json::from_str(k).ok()?, vault.unseal(k, s)?))).collect())
}

/// The encrypted file of one workspace.
pub(super) struct Vaulted { path: PathBuf, id: String, folder: String, keys: Arc<Keys> }

impl Vaulted {
    pub fn open(dir: &Path, use_keychain: bool, workspace_id: &str, root: &Path) -> anyhow::Result<Self> {
        Ok(Self { path: record(dir, workspace_id, root, true)?, id: workspace_id.into(), folder: canonical(root), keys: Arc::new(keys(dir, use_keychain)?) })
    }
    fn read(&self) -> anyhow::Result<File> {
        match std::fs::read(&self.path) {
            Ok(b) => match serde_json::from_slice(&b) {
                Ok(f) => Ok(f),
                Err(e) => {
                    let keep = self.path.with_extension(format!("{}.corrupt", chrono::Utc::now().timestamp_millis()));
                    eprintln!("packet: the secret store is damaged ({e}); kept as {}", keep.display());
                    std::fs::rename(&self.path, keep)?;
                    Ok(File::default())
                }
            },
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(File::default()),
            Err(e) => Err(e.into()),
        }
    }
    fn aad(&self, slot: &str) -> String { format!("packet-secret\0{}\0{slot}", self.id) }
    fn seal(&self, slot: &str, v: &Value) -> anyhow::Result<Sealed> {
        let nonce: [u8; 12] = rand::random();
        let key = &self.keys.keys[0];
        let data = Aes256Gcm::new(&(*key).into())
            .encrypt(&nonce.into(), Payload { msg: &serde_json::to_vec(v)?, aad: self.aad(slot).as_bytes() })
            .map_err(|_| anyhow::anyhow!("secret encryption failed"))?;
        Ok(Sealed { key: key_id(key), nonce: B64.encode(nonce), data: B64.encode(data) })
    }
    fn unseal(&self, slot: &str, s: &Sealed) -> Option<Value> {
        let key = self.keys.keys.iter().find(|k| key_id(k) == s.key)?;
        let nonce: [u8; 12] = B64.decode(&s.nonce).ok()?.try_into().ok()?;
        let plain = Aes256Gcm::new(&(*key).into())
            .decrypt(&nonce.into(), Payload { msg: &B64.decode(&s.data).ok()?, aad: self.aad(slot).as_bytes() }).ok()?;
        serde_json::from_slice(&plain).ok()
    }
    pub fn values(&self) -> anyhow::Result<Vec<(Slot, Value)>> {
        Ok(self.read()?.entries.iter().filter_map(|(k, s)| Some((serde_json::from_str(k).ok()?, self.unseal(k, s)?))).collect())
    }
    /// `None` removes. Holds a file lock so that two processes do not drop each other's entries.
    pub fn apply(&self, ops: &[(Slot, Option<Value>)]) -> anyhow::Result<()> {
        if ops.is_empty() { return Ok(()); }
        std::fs::create_dir_all(self.path.parent().unwrap_or(Path::new(".")))?;
        let lock = private_options().write(true).create(true).truncate(false).open(self.path.with_extension("lock"))?;
        lock.lock()?;
        let mut file = self.read()?;
        let mut changed = false;
        for (slot, v) in ops {
            let k = serde_json::to_string(slot)?;
            match v {
                Some(v) => if file.entries.get(&k).and_then(|s| self.unseal(&k, s)).as_ref() != Some(v) {
                    let sealed = self.seal(&k, v)?;
                    file.entries.insert(k, sealed);
                    changed = true;
                },
                None => changed |= file.entries.remove(&k).is_some(),
            }
        }
        if changed {
            file.version = 1;
            file.id = self.id.clone();
            file.path = self.folder.clone();
            write_atomic(&self.path, &serde_json::to_vec(&file)?)?;
        }
        Ok(())
    }
}

/// Every auth config of a collection, in the order `owners` names them.
fn auths(c: &mut Collection) -> Vec<(String, &mut Auth)> {
    fn items<'a>(cid: &str, v: &'a mut [Item], out: &mut Vec<(String, &'a mut Auth)>) {
        for i in v {
            match i {
                Item::Folder(f) => { out.push((format!("folder:{cid}:{}", f.id), &mut f.auth)); items(cid, &mut f.items, out); }
                Item::Request(r) => out.push((format!("req:{cid}:{}", r.id), &mut r.auth)),
            }
        }
    }
    let cid = c.id.clone();
    let mut out = vec![(format!("col:{cid}"), &mut c.auth)];
    items(&cid, &mut c.items, &mut out);
    out
}

fn variable_lists(c: &mut Collection) -> Vec<(String, &mut Vec<Variable>)> {
    fn items<'a>(cid: &str, v: &'a mut [Item], out: &mut Vec<(String, &'a mut Vec<Variable>)>) {
        for i in v {
            match i {
                Item::Folder(f) => { out.push((format!("folder:{cid}:{}", f.id), &mut f.variables)); items(cid, &mut f.items, out); }
                Item::Request(r) => out.push((format!("req:{cid}:{}", r.id), &mut r.variables)),
            }
        }
    }
    let cid = c.id.clone();
    let mut out = vec![(format!("col:{cid}"), &mut c.variables)];
    out.extend(c.environments.iter_mut().map(|e| (format!("cenv:{cid}:{}", e.id), &mut e.variables)));
    items(&cid, &mut c.items, &mut out);
    out
}

/// An OAuth2 token travels through the same machinery as a secret variable.
fn token_list(auth: &Auth) -> Vec<Variable> {
    let Auth::OAuth2 { config } = auth else { return vec![] };
    let value = if config.token == OAuth2Token::default() { String::new() } else { serde_json::to_string(&config.token).unwrap_or_default() };
    vec![Variable { key: "token".into(), value, secret: true, ..Default::default() }]
}
pub(super) fn has_token(auth: &Auth) -> bool { has_plain(&token_list(auth)) }
pub(super) fn strip_token(auth: &mut Auth) { if let Auth::OAuth2 { config } = auth { config.token = OAuth2Token::default(); } }

/// A value that is only `{{references}}` and text around them is not itself a secret and stays in the file.
fn literal(value: &str) -> bool { !(value.contains("{{") && value.contains("}}")) }
fn carried(key: String, value: &str) -> Variable { Variable { key, value: value.into(), secret: literal(value), ..Default::default() } }
/// The proxy password and certificate passphrases of a collection. Certificates are told apart by
/// host and port, so that reordering them keeps their values.
fn connection_lists(c: &Collection) -> [(String, Vec<Variable>); 2] {
    let proxy = c.proxy.iter().map(|p| carried("password".into(), &p.password)).collect();
    let certs = c.client_certs.iter().map(|x| carried(format!("{}:{}", x.host, x.port.map(|p| p.to_string()).unwrap_or_default()), &x.passphrase)).collect();
    [(format!("proxy:{}", c.id), proxy), (format!("cert:{}", c.id), certs)]
}
pub(super) fn has_connection_secrets(c: &Collection) -> bool { connection_lists(c).iter().any(|(_, v)| has_plain(v)) }

/// Everything secret in a collection, as variable lists with the owner each is bound to.
pub(super) fn with_secrets<R>(c: &mut Collection, f: impl FnOnce(Vec<(String, &mut Vec<Variable>)>) -> R) -> R {
    let cid = c.id.clone();
    let mut tokens: Vec<(String, Vec<Variable>)> = auths(c).into_iter().map(|(o, a)| (format!("oauth:{cid}:{o}"), token_list(a))).collect();
    tokens.extend(connection_lists(c));
    let mut lists = variable_lists(c);
    lists.extend(tokens.iter_mut().map(|(o, v)| (o.clone(), v)));
    // Hand-copied items can share an id; their values must not overwrite each other.
    let mut seen: HashMap<String, u32> = HashMap::new();
    for (owner, _) in &mut lists {
        let n = seen.entry(owner.clone()).or_default();
        *n += 1;
        if *n > 1 { owner.push_str(&format!("#{n}")); }
    }
    let result = f(lists);
    let mut connection = tokens.split_off(tokens.len() - 2).into_iter().map(|(_, v)| v);
    if let (Some(p), Some(v)) = (&mut c.proxy, connection.next().and_then(|v| v.into_iter().next())) { p.password = v.value; }
    for (cert, v) in c.client_certs.iter_mut().zip(connection.next().into_iter().flatten()) { cert.passphrase = v.value; }
    for ((_, auth), (_, list)) in auths(c).into_iter().zip(tokens) {
        if let (Auth::OAuth2 { config }, Some(v)) = (auth, list.first()) {
            config.token = serde_json::from_str(&v.value).unwrap_or_default();
        }
    }
    result
}

/// Whether an owner belongs to the collection with this id.
pub(super) fn owned_by(owner: &str, cid: &str) -> bool {
    owner == format!("col:{cid}") || ["cenv", "folder", "req", "oauth"].iter().any(|k| owner.starts_with(&format!("{k}:{cid}:")))
        || owner == format!("proxy:{cid}") || owner == format!("cert:{cid}")
}

/// The secret variables of a list with their slots.
pub(super) fn slots<'a>(scope: &str, owner: &str, vars: &'a mut [Variable]) -> impl Iterator<Item = (Slot, &'a mut Variable)> {
    let mut seen: HashMap<String, u32> = HashMap::new();
    let (scope, owner) = (scope.to_owned(), owner.to_owned());
    vars.iter_mut().filter(|v| v.secret).map(move |v| {
        let n = seen.entry(v.key.clone()).or_default();
        let slot = Slot { scope: scope.clone(), owner: owner.clone(), name: v.key.clone(), n: *n };
        *n += 1;
        (slot, v)
    })
}

/// Empties secret values for writing into the workspace.
pub(super) fn strip(vars: &mut [Variable]) { for v in vars.iter_mut().filter(|v| v.secret) { v.value.clear(); v.initial.clear(); } }
pub(super) fn strip_collection(c: &mut Collection) { with_secrets(c, |l| for (_, v) in l { strip(v); }) }
pub(super) fn collection_has_plain(c: &mut Collection) -> bool { with_secrets(c, |l| l.iter().any(|(_, v)| has_plain(v))) }
pub(super) fn has_plain(vars: &[Variable]) -> bool { vars.iter().any(|v| v.secret && !(v.value.is_empty() && v.initial.is_empty())) }

pub(super) fn digest(v: &Value) -> Hash { hash(&serde_json::to_vec(v).unwrap_or_default()) }
