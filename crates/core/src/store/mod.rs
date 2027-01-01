//! Git-friendly persistence: one YAML file per request, atomic writes, secrets kept outside the
//! workspace, and no silent overwriting of files changed by someone else.
//!
//! `collections/<slug>/collection.yaml`, `<folder>/folder.yaml`, `<request>.yaml`,
//! `collections/<slug>/environments/`, `environments/<slug>.yaml`, `globals.json`, `cookies.json`,
//! `history.jsonl`, `trash/`, `versions/<collection>/<ts>.json`
use std::path::{Path, PathBuf};
use serde::de::DeserializeOwned;
use crate::model::*;

mod archive;
mod files;
mod layout;
mod mask;
mod migrate;
mod records;
mod redact;
pub mod secrets;
mod slim;
mod sync;
mod watch;
mod yaml;
#[cfg(test)]
mod tests;

pub use archive::WorkspaceRef;
pub use redact::typed_credentials;
pub use files::{parse_env, write_atomic};
pub use migrate::Undone;
pub use watch::{Change, ChangeKind, Watch};
use files::*;
use layout::*;
use sync::State;

const LOCK: &str = ".packet-lock";

/// A workspace directory. What was loaded from it is remembered per path, shared by all clones.
#[derive(Clone, Debug)]
pub struct Store { pub root: PathBuf }

#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct Workspace { pub name: String, pub collections: Vec<Collection>, pub environments: Vec<Environment>, pub globals: Vec<Variable>, pub cookies: Vec<Cookie>, pub active_env: Option<Id>,
    /// Collection id -> active environment of that collection. Local state, not shared.
    pub collection_envs: indexmap::IndexMap<Id, Id>,
    /// Merged `.env` files: workspace first, then per collection id (collection wins).
    pub dotenv: crate::vars::Map, pub collection_dotenv: indexmap::IndexMap<Id, crate::vars::Map> }
#[derive(Clone, Debug)]
pub struct Trashed { pub id: Id, pub name: String, pub kind: String, pub deleted_ms: i64 }
#[derive(Clone, Debug)]
pub struct Version { pub at_ms: i64, pub label: String, pub path: PathBuf }

/// A file could not be loaded. It is left exactly as it is.
#[derive(Clone, Debug, PartialEq)]
pub struct Problem { /** relative to the workspace */ pub path: PathBuf, pub message: String }

/// Files changed on disk since they were loaded or saved; nothing was written.
#[derive(Debug)]
pub struct Conflict { pub paths: Vec<PathBuf> }
impl std::fmt::Display for Conflict {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "changed on disk: {}", self.paths.iter().map(|p| p.display().to_string()).collect::<Vec<_>>().join(", "))
    }
}
impl std::error::Error for Conflict {}

/// `local.json`: choices of this user on this computer, not shared.
#[derive(Clone, Default, serde::Serialize, serde::Deserialize)]
#[serde(default)]
struct Local { active_env: Option<Id>, collection_envs: indexmap::IndexMap<Id, Id> }

#[derive(Default, serde::Serialize, serde::Deserialize)]
#[serde(default)]
struct Meta {
    /// Read once from files of before `local.json`.
    #[serde(skip_serializing_if = "Option::is_none")]
    active_env: Option<Id>,
    #[serde(skip_serializing_if = "indexmap::IndexMap::is_empty")]
    collection_envs: indexmap::IndexMap<Id, Id>,
    /// Fields of someone else survive a rewrite.
    #[serde(flatten)]
    other: serde_json::Map<String, serde_json::Value>,
    /// Names the secret store of this workspace, so that moving the folder keeps the values.
    #[serde(skip_serializing_if = "String::is_empty")]
    id: String,
    /// `FORMAT` once old files have been cleared of secrets.
    format: u32,
}
const FORMAT: u32 = 3;

/// The id in a `workspace.json` that cannot be parsed (a merge conflict, say), when it is unambiguous.
fn salvaged_id(text: &str) -> Option<String> {
    let found: std::collections::HashSet<&str> = text.split("\"id\"").skip(1)
        .filter_map(|rest| rest.trim_start().strip_prefix(':')?.trim_start().strip_prefix('"')?.split('"').next())
        .filter(|id| !id.is_empty()).collect();
    (found.len() == 1).then(|| found.into_iter().next().unwrap_or_default().to_owned())
}

fn json_bytes<T: serde::Serialize>(v: &T) -> anyhow::Result<Vec<u8>> {
    let mut data = serde_json::to_vec_pretty(v)?;
    data.push(b'\n');
    Ok(data)
}
fn write_json<T: serde::Serialize>(path: &Path, v: &T) -> anyhow::Result<()> { write_atomic(path, &json_bytes(v)?) }
fn write_if_changed(path: &Path, data: &[u8]) -> anyhow::Result<()> {
    if std::fs::read(path).is_ok_and(|old| old == data) { return Ok(()); }
    write_atomic(path, data)
}

/// Missing files give the default. A damaged file is moved aside so that a later save cannot destroy it.
fn read_or_default<T: DeserializeOwned + Default>(path: &Path) -> anyhow::Result<T> {
    match std::fs::read(path) {
        Ok(b) => Ok(serde_json::from_slice(&b).unwrap_or_else(|e| {
            eprintln!("packet: {} is damaged ({e}); kept as .corrupt", path.display());
            let _ = std::fs::rename(path, path.with_extension("json.corrupt"));
            T::default()
        })),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(T::default()),
        Err(e) => Err(e.into()),
    }
}

/// Like `read_or_default`, but a damaged file is an error and stays where it is.
fn read_or_peek<T: DeserializeOwned + Default>(root: &Path, name: &str) -> anyhow::Result<T> {
    match read_in(root, &root.join(name)) {
        Ok(b) => Ok(serde_json::from_slice(&b)?),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(T::default()),
        Err(e) => Err(e.into()),
    }
}
/// For files that may be shared or hand-edited: report, and leave them alone.
fn read_or_report<T: DeserializeOwned + Default>(st: &mut State, root: &Path, name: &str) -> T {
    read_or_peek(root, name).unwrap_or_else(|e| {
        st.problems.retain(|p| p.path != Path::new(name));
        st.problems.push(Problem { path: name.into(), message: format!("not loaded, and left as it is: {e}") });
        T::default()
    })
}
/// Local state of this computer: a damaged copy is kept aside.
fn read_local<T: DeserializeOwned + Default>(st: &mut State, root: &Path, name: &str) -> anyhow::Result<T> {
    let path = root.join(name);
    match guard(root, &path) {
        Ok(()) => read_or_default(&path),
        Err(e) => { st.problems.push(Problem { path: name.into(), message: e.to_string() }); Ok(T::default()) }
    }
}
fn write_in(root: &Path, name: &str, data: &[u8]) -> anyhow::Result<()> {
    let path = root.join(name);
    guard(root, &path)?;
    write_if_changed(&path, data)
}

/// The `id` of a YAML file of the workspace.
fn id_in(root: &Path, rel: &Path) -> Option<String> {
    let text = String::from_utf8(read_in(root, &root.join(rel)).ok()?).ok()?;
    Some(yaml::load(&text).ok()?.get("id")?.as_str()?.to_owned())
}

/// The order in which folders claim an id: an original before its numbered or "copy" siblings.
fn collection_dirs(root: &Path) -> Vec<PathBuf> {
    let mut v = Loader::new(root).list(Path::new("collections")).0;
    v.sort_by_key(|n| (n.len(), n.clone()));
    v.into_iter().map(|d| Path::new("collections").join(d)).collect()
}

fn now_ms() -> i64 { chrono::Utc::now().timestamp_millis() }

/// `PACKET_HOME`, or a throwaway folder in test programs: a plain `cargo test` must never reach the
/// user's workspaces or keychain.
fn own_home() -> Option<PathBuf> {
    static TEST: std::sync::LazyLock<Option<PathBuf>> = std::sync::LazyLock::new(|| {
        let exe = std::env::current_exe().ok()?;
        is_test_program(&exe).then(|| std::env::temp_dir().join(format!("packet-test-home-{}", std::process::id())))
    });
    std::env::var_os("PACKET_HOME").filter(|p| !p.is_empty()).map(PathBuf::from).or_else(|| TEST.clone())
}
/// Cargo names test programs `<name>-<16 hex digits>` and keeps them in `deps` or `out`.
fn is_test_program(exe: &Path) -> bool {
    let hashed = exe.file_stem().and_then(|s| s.to_str()).and_then(|s| s.rsplit_once('-')).is_some_and(|(_, h)| h.len() == 16 && h.bytes().all(|b| b.is_ascii_hexdigit()));
    hashed && exe.parent().and_then(|d| d.file_name()).is_some_and(|d| d == "deps" || d == "out")
}

impl Store {
    /// App data directory, holding `settings.json` and `workspaces/<name>/`. `PACKET_HOME` overrides it.
    pub fn app_dir() -> PathBuf {
        if let Some(p) = own_home() { return p; }
        directories::ProjectDirs::from("dev", "packet", "Packet").map(|d| d.data_dir().to_owned()).unwrap_or_else(|| ".packet".into())
    }
    pub fn load_settings() -> AppSettings { read_or_default(&Self::app_dir().join("settings.json")).unwrap_or_default() }
    pub fn save_settings(s: &AppSettings) -> anyhow::Result<()> { write_json(&Self::app_dir().join("settings.json"), s) }
    pub fn list_workspaces() -> Vec<String> {
        let mut v: Vec<String> = std::fs::read_dir(Self::app_dir().join("workspaces")).into_iter().flatten().flatten()
            .filter(|e| e.path().is_dir()).map(|e| e.file_name().to_string_lossy().into_owned()).filter(|n| !n.starts_with('.')).collect();
        v.sort_by_key(|n| n.to_lowercase());
        v
    }

    pub fn open(root: impl AsRef<Path>) -> anyhow::Result<(Store, Workspace)> {
        let store = Store { root: root.as_ref().to_path_buf() };
        let root = &store.root;
        // One process at a time: whoever waited here finds the migration done.
        let _lock = lock(root, LOCK)?;
        for d in ["collections", "environments", "trash", "versions"] { std::fs::create_dir_all(root.join(d))?; }
        let shared = sync::state(root);
        let mut st = shared.lock();
        *st = State { opened: true, ..Default::default() };
        sync::recover_moves(root).unwrap_or_else(|e| st.problems.push(Problem { path: ".packet-move".into(), message: format!("an interrupted move could not be finished: {e}") }));
        store.migrate(&mut st)?;
        if let Err(e) = ensure_gitignore(root) { st.problems.push(Problem { path: ".gitignore".into(), message: format!("not updated: {e}") }); }

        let collections = store.load_collections(&mut st);
        let environments = store.load_environments(&mut st);
        let globals = store.load_globals(&mut st)?;
        let local = store.local(&mut st)?;
        let cookies = read_local(&mut st, root, "cookies.json")?;
        let ws = store.assemble(&mut st, collections, environments, globals, cookies, local);
        drop(st);
        Ok((store, ws))
    }

    /// Reads either layout and writes, creates and migrates nothing. Do not save through the result.
    pub fn open_read_only(root: impl AsRef<Path>) -> anyhow::Result<(Store, Workspace)> {
        let store = Store { root: root.as_ref().to_path_buf() };
        let root = &store.root;
        anyhow::ensure!(root.is_dir(), "no workspace at {}", root.display());
        let mut st = State { read_only: true, ..Default::default() };
        // The old files first: a migration running now publishes the new ones before removing these.
        let old_collections: Vec<Collection> = migrate::old_files(root, &mut st, "collections");
        let old_environments: Vec<Environment> = migrate::old_files(root, &mut st, "environments");
        let mut collections = store.load_collections(&mut st);
        let mut environments = store.load_environments(&mut st);
        for mut c in old_collections {
            if collections.iter().any(|x| x.id == c.id) { continue; }
            secrets::with_secrets(&mut c, |l| store.hydrate(&mut st, "", l));
            collections.push(c);
        }
        for mut e in old_environments {
            if environments.iter().any(|x| x.id == e.id) { continue; }
            store.hydrate(&mut st, "", vec![(format!("env:{}", e.id), &mut e.variables)]);
            environments.push(e);
        }
        collections.sort_by_key(|c| c.name.to_lowercase());
        environments.sort_by_key(|e| e.name.to_lowercase());
        let mut globals: Vec<Variable> = read_or_report(&mut st, root, "globals.json");
        let cookies = read_or_report(&mut st, root, "cookies.json");
        let m: Meta = read_or_report(&mut st, root, "workspace.json");
        let local = if is_file(&root.join("local.json")) { read_or_report(&mut st, root, "local.json") } else { Local { active_env: m.active_env, collection_envs: m.collection_envs } };
        store.hydrate(&mut st, "", vec![("globals".into(), &mut globals)]);
        let ws = store.assemble(&mut st, collections, environments, globals, cookies, local);
        let shared = sync::state(root);
        let mut s = shared.lock();
        s.problems = st.problems;
        // A look at a workspace that is open normally must not lock it; anything else refuses writes.
        s.read_only = !s.opened || Self::needs_conversion(root);
        drop(s);
        Ok((store, ws))
    }

    fn load_collections(&self, st: &mut State) -> Vec<Collection> {
        let mut out = vec![];
        for dir in collection_dirs(&self.root) {
            if let Some(c) = self.load_collection(st, &dir, &out) { out.push(c); }
        }
        out.sort_by_key(|c| c.name.to_lowercase());
        out
    }

    fn assemble(&self, st: &mut State, collections: Vec<Collection>, environments: Vec<Environment>, globals: Vec<Variable>, cookies: Vec<Cookie>, local: Local) -> Workspace {
        let root = &self.root;
        let store = self;
        let dotenv = store.load_env(st, Path::new(".env"));
        let mut collection_dotenv = indexmap::IndexMap::new();
        for c in &collections {
            let Some(dir) = st.files.iter().find(|(_, t)| t.kind == Kind::Collection && t.id == c.id).and_then(|(p, _)| p.parent().map(Path::to_owned)) else { continue };
            let own = store.load_env(st, &dir.join(".env"));
            if !own.is_empty() {
                let mut merged = dotenv.clone();
                merged.extend(own);
                collection_dotenv.insert(c.id.clone(), merged);
            }
        }
        Workspace {
            name: root.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
            collections, environments, globals, cookies,
            active_env: local.active_env, collection_envs: local.collection_envs, dotenv, collection_dotenv,
        }
    }

    /// The active environments; moved out of the shared `workspace.json` the first time.
    fn local(&self, st: &mut State) -> anyhow::Result<Local> {
        let root = &self.root;
        // Read even when not needed here, so that damage is reported.
        let mut meta: Meta = read_or_report(st, root, "workspace.json");
        if root.join("local.json").symlink_metadata().is_ok() { return read_local(st, root, "local.json"); }
        let local = Local { active_env: meta.active_env.take(), collection_envs: std::mem::take(&mut meta.collection_envs) };
        if local.active_env.is_some() || !local.collection_envs.is_empty() {
            write_in(root, "local.json", &json_bytes(&local)?)?;
            write_in(root, "workspace.json", &json_bytes(&meta)?)?;
        }
        Ok(local)
    }

    /// Refuse (or allow again) every write, for files that appeared and must not be touched.
    pub fn set_read_only(&self, on: bool) { sync::state(&self.root).lock().read_only = on; }

    pub(super) fn writable(&self) -> anyhow::Result<()> {
        anyhow::ensure!(!sync::state(&self.root).lock().read_only, "this workspace is open read-only and nothing was saved; convert it first");
        Ok(())
    }

    /// Files that could not be loaded, as of the last open or reload.
    pub fn problems(&self) -> Vec<Problem> { sync::state(&self.root).lock().problems.clone() }

    fn load_env(&self, st: &mut State, rel: &Path) -> crate::vars::Map {
        let path = self.root.join(rel);
        st.dotenv.insert(rel.to_owned(), stamp(&path));
        match read_in(&self.root, &path) {
            Ok(b) => parse_env(&String::from_utf8_lossy(&b)),
            Err(e) => {
                if e.kind() != std::io::ErrorKind::NotFound { st.problems.push(Problem { path: rel.to_owned(), message: format!("not loaded: {e}") }); }
                Default::default()
            }
        }
    }

    /// Loads one collection directory and records its files as the baseline.
    fn load_collection(&self, st: &mut State, dir: &Path, others: &[Collection]) -> Option<Collection> {
        let mut loader = Loader::new(&self.root);
        let loaded = loader.collection(dir);
        st.problems.retain(|p| !p.path.starts_with(dir));
        st.ignored.retain(|p, _| !p.starts_with(dir));
        st.files.retain(|p, _| !p.starts_with(dir));
        st.problems.append(&mut loader.problems);
        st.ignored.extend(loader.ignored);
        let (mut c, found) = loaded?;
        if let Some(other) = others.iter().find(|o| o.id == c.id) {
            let message = format!("not loaded: it has the same id as the collection '{}' in another folder. Remove one of the two, or change the id in this file", other.name);
            st.problems.push(Problem { path: found[0].rel.clone(), message });
            for f in found { st.ignored.insert(f.rel, f.stamp); }
            return None;
        }
        secrets::with_secrets(&mut c, |l| self.hydrate(st, "", l));
        let mut shown = c.clone();
        secrets::strip_collection(&mut shown);
        let real = found.iter().filter(|f| f.kind == Kind::Folder && !f.inline).map(|f| f.id.clone()).collect();
        st.track(&format!("c:{}", c.id), &nodes(shown, &real), found);
        Some(c)
    }

    fn load_environments(&self, st: &mut State) -> Vec<Environment> {
        let mut loader = Loader::new(&self.root);
        let found = loader.environments(Path::new("environments"));
        let mine = |p: &Path| p.parent() == Some(Path::new("environments"));
        st.problems.retain(|p| !mine(&p.path));
        st.ignored.retain(|p, _| !mine(p));
        st.files.retain(|p, _| !mine(p));
        st.problems.append(&mut loader.problems);
        st.ignored.extend(loader.ignored);
        let mut out: Vec<Environment> = vec![];
        let mut found = found;
        found.sort_by_key(|(_, f)| (f.rel.as_os_str().len(), f.rel.clone()));
        for (mut e, f) in found {
            if out.iter().any(|o| o.id == e.id) {
                st.problems.push(Problem { path: f.rel.clone(), message: "not loaded: it has the same id as another environment file".into() });
                st.ignored.insert(f.rel, f.stamp);
                continue;
            }
            self.hydrate(st, "", vec![(format!("env:{}", e.id), &mut e.variables)]);
            let mut shown = e.clone();
            secrets::strip(&mut shown.variables);
            st.track(&format!("e:{}", e.id), &[env_node(shown, None)], vec![f]);
            out.push(e);
        }
        out.sort_by_key(|e| e.name.to_lowercase());
        out
    }

    fn load_globals(&self, st: &mut State) -> anyhow::Result<Vec<Variable>> {
        let (mut globals, readable) = match read_or_peek::<Vec<Variable>>(&self.root, "globals.json") {
            Ok(g) => (g, true),
            Err(_) => (read_or_report(st, &self.root, "globals.json"), false),
        };
        let dirty = secrets::has_plain(&globals);
        self.hydrate(st, "", vec![("globals".into(), &mut globals)]);
        self.track_globals(st, &globals, dirty)?;
        // Saving changes over a file that could not be read is a conflict.
        if !readable && let Some(t) = st.files.get_mut(Path::new("globals.json")) { t.disk = Some(SENTINEL); }
        Ok(globals)
    }
    fn track_globals(&self, st: &mut State, globals: &[Variable], dirty: bool) -> anyhow::Result<()> {
        let path = self.root.join("globals.json");
        let mut shown = globals.to_vec();
        secrets::strip(&mut shown);
        let render = if dirty { SENTINEL } else { hash(&json_bytes(&shown)?) };
        st.files.insert("globals.json".into(), sync::Tracked { owner: "g".into(), kind: Kind::Env, id: "globals".into(), name: String::new(), disk: hash_file(&path), stamp: stamp(&path), render, inline: false });
        Ok(())
    }

    // --- secrets ---

    fn meta_path(&self) -> PathBuf { self.root.join("workspace.json") }
    /// The id naming this workspace's secret values; `None` when it has none yet.
    fn stored_id(&self) -> anyhow::Result<Option<String>> {
        match read_or_peek::<Meta>(&self.root, "workspace.json") {
            Ok(m) => Ok(Some(m.id).filter(|id| !id.is_empty())),
            Err(e) => {
                let text = read_in(&self.root, &self.meta_path()).ok().and_then(|b| salvaged_id(&String::from_utf8_lossy(&b)));
                text.map(Some).ok_or_else(|| anyhow::anyhow!("workspace.json cannot be read, so secret values are unavailable; repair it first ({e})"))
            }
        }
    }
    fn workspace_id(&self) -> anyhow::Result<String> {
        if let Some(id) = self.stored_id()? { return Ok(id); }
        let mut meta: Meta = read_or_peek(&self.root, "workspace.json")?;
        meta.id = new_id();
        write_in(&self.root, "workspace.json", &json_bytes(&meta)?)?;
        Ok(meta.id)
    }
    fn vaulted(&self) -> anyhow::Result<secrets::Vaulted> {
        let (dir, keychain) = secrets::location(&self.root);
        secrets::Vaulted::open(&dir, keychain, &self.workspace_id()?, &self.root)
    }
    /// Every stored value, without changing anything.
    fn stored_values(&self, write: bool) -> anyhow::Result<Vec<(secrets::Slot, secrets::Value)>> {
        let Some(id) = self.stored_id()? else { return Ok(vec![]) };
        let (dir, keychain) = secrets::location(&self.root);
        secrets::read_values(&dir, keychain, &id, &self.root, write)
    }
    /// Where the key protecting this workspace's secret values is held. May ask the OS for it.
    pub fn secret_status(&self) -> anyhow::Result<secrets::Status> {
        let (dir, keychain) = secrets::location(&self.root);
        Ok(secrets::keys(&dir, keychain)?.status)
    }

    /// Fills empty secret values from the store. A value that cannot be had stays empty.
    fn hydrate(&self, st: &mut State, scope: &str, lists: Vec<(String, &mut Vec<Variable>)>) {
        if !lists.iter().any(|(_, v)| v.iter().any(|v| v.secret)) { return; }
        let stored = self.stored_values(!st.read_only);
        let values: std::collections::HashMap<_, _> = match stored {
            Ok(v) => v.into_iter().collect(),
            Err(e) => {
                let message = format!("secret values are unavailable: {e}");
                if !st.problems.iter().any(|p| p.message == message) { st.problems.push(Problem { path: "workspace.json".into(), message }); }
                return;
            }
        };
        for (owner, vars) in lists {
            for (mut slot, var) in secrets::slots(scope, &owner, vars) {
                let mut hit = values.get(&slot);
                if hit.is_none() && !slot.scope.is_empty() { slot.scope.clear(); hit = values.get(&slot); }
                let Some(v) = hit else { continue };
                // A value written into the file by hand wins.
                if var.value.is_empty() && var.initial.is_empty() {
                    var.value = v.value.clone();
                    var.initial = v.initial.clone();
                    if scope.is_empty() { st.secrets.insert(slot, secrets::digest(v)); }
                }
            }
        }
    }

    /// Stores what the model says about the secrets of the owners in `lists`.
    fn seal(&self, seen: &mut std::collections::HashMap<secrets::Slot, Hash>, lists: Vec<(String, &mut Vec<Variable>)>) -> anyhow::Result<()> {
        let owners: std::collections::HashSet<String> = lists.iter().map(|l| l.0.clone()).collect();
        let any = lists.iter().any(|(_, v)| secrets::has_plain(v));
        if !any && !seen.keys().any(|s| owners.contains(&s.owner)) { return Ok(()); }
        let vault = self.vaulted()?;
        let stored: std::collections::HashSet<secrets::Slot> = vault.values()?.into_iter().map(|v| v.0).collect();
        let (mut ops, mut present) = (vec![], std::collections::HashSet::new());
        for (owner, vars) in lists {
            for (slot, var) in secrets::slots("", &owner, vars) {
                present.insert(slot.clone());
                let value = secrets::Value { value: var.value.clone(), initial: var.initial.clone() };
                let digest = secrets::digest(&value);
                let empty = value.value.is_empty() && value.initial.is_empty();
                // Untouched since loading: another process may have stored a newer value.
                if seen.get(&slot) == Some(&digest) && stored.contains(&slot) { continue; }
                if !empty { seen.insert(slot.clone(), digest); ops.push((slot, Some(value))); }
                else if seen.remove(&slot).is_some() { ops.push((slot, None)); }
            }
        }
        let gone: Vec<secrets::Slot> = seen.keys().filter(|s| owners.contains(&s.owner) && !present.contains(s)).cloned().collect();
        for s in gone { seen.remove(&s); ops.push((s, None)); }
        vault.apply(&ops)
    }

    // --- saving ---

    /// Records the files of a collection that this process has not loaded yet.
    fn ensure_collection(&self, st: &mut State, id: &str) {
        if st.owns(&format!("c:{id}")) { return; }
        for dir in collection_dirs(&self.root) {
            if id_in(&self.root, &dir.join(COLLECTION)).as_deref() == Some(id) {
                self.load_collection(st, &dir, &[]);
                return;
            }
        }
    }
    fn ensure_environment(&self, st: &mut State, id: &str) {
        let owner = format!("e:{id}");
        if st.owns(&owner) { return; }
        let mut loader = Loader::new(&self.root);
        for (mut e, f) in loader.environments(Path::new("environments")) {
            if e.id != id { continue; }
            secrets::strip(&mut e.variables);
            st.track(&owner, &[env_node(e, None)], vec![f]);
            return;
        }
    }

    fn write_collection(&self, c: &Collection, force: bool) -> anyhow::Result<()> {
        self.writable()?;
        let _lock = lock(&self.root, LOCK)?;
        let shared = sync::state(&self.root);
        let mut st = shared.lock();
        self.ensure_collection(&mut st, &c.id);
        let mut shown = c.clone();
        secrets::strip_collection(&mut shown);
        let owner = format!("c:{}", c.id);
        let real = st.real_folders(&owner);
        sync::apply(&self.root, &mut st, &owner, nodes(shown, &real), force, |seen| {
            let mut full = c.clone();
            secrets::with_secrets(&mut full, |l| self.seal(seen, l))
        })
    }
    /// Writes only the files that changed. Fails with [`Conflict`] rather than overwrite outside edits.
    pub fn save_collection(&self, c: &Collection) -> anyhow::Result<()> { self.write_collection(c, false) }
    /// Saves over whatever is on disk.
    pub fn save_collection_force(&self, c: &Collection) -> anyhow::Result<()> { self.write_collection(c, true) }

    fn write_environment(&self, e: &Environment, force: bool) -> anyhow::Result<()> {
        self.writable()?;
        let _lock = lock(&self.root, LOCK)?;
        let shared = sync::state(&self.root);
        let mut st = shared.lock();
        self.ensure_environment(&mut st, &e.id);
        let mut shown = e.clone();
        secrets::strip(&mut shown.variables);
        sync::apply(&self.root, &mut st, &format!("e:{}", e.id), vec![env_node(shown, None)], force, |seen| {
            let mut vars = e.variables.clone();
            self.seal(seen, vec![(format!("env:{}", e.id), &mut vars)])
        })
    }
    pub fn save_environment(&self, e: &Environment) -> anyhow::Result<()> { self.write_environment(e, false) }
    pub fn save_environment_force(&self, e: &Environment) -> anyhow::Result<()> { self.write_environment(e, true) }

    fn write_misc(&self, w: &Workspace, force: bool) -> anyhow::Result<()> {
        self.writable()?;
        let _lock = lock(&self.root, LOCK)?;
        let shared = sync::state(&self.root);
        let mut st = shared.lock();
        // Cookies and the active environments are local state; a globals conflict must not block them.
        write_in(&self.root, "cookies.json", &json_bytes(&w.cookies)?)?;
        write_in(&self.root, "local.json", &json_bytes(&Local { active_env: w.active_env.clone(), collection_envs: w.collection_envs.clone() })?)?;

        let path = self.root.join("globals.json");
        guard(&self.root, &path)?;
        let mut shown = w.globals.clone();
        secrets::strip(&mut shown);
        let data = json_bytes(&shown)?;
        let readable = read_or_peek::<Vec<Variable>>(&self.root, "globals.json").is_ok();
        let changed = match st.files.get(Path::new("globals.json")) {
            Some(t) => {
                let current = hash_file(&path);
                let changed = t.render != hash(&data) || (force && current != t.disk);
                // Untouched globals over a damaged file: nothing to do, and nothing to forget.
                if !changed && !readable { return Ok(()); }
                if changed && !force && current != t.disk && current != Some(hash(&data)) { return Err(Conflict { paths: vec![path] }.into()); }
                changed
            }
            // Never loaded here: a file that cannot be read is not replaced.
            None if !readable && !force => return Err(Conflict { paths: vec![path] }.into()),
            None => true,
        };
        let mut vars = w.globals.clone();
        self.seal(&mut st.secrets, vec![("globals".into(), &mut vars)])?;
        if changed {
            if !readable { write_atomic(&path.with_extension("json.corrupt"), &std::fs::read(&path)?)?; }
            write_if_changed(&path, &data)?;
            self.track_globals(&mut st, &w.globals, false)?;
        }
        Ok(())
    }
    /// globals, cookies, active env
    pub fn save_misc(&self, w: &Workspace) -> anyhow::Result<()> { self.write_misc(w, false) }
    pub fn save_misc_force(&self, w: &Workspace) -> anyhow::Result<()> { self.write_misc(w, true) }

    // --- reloading ---

    /// Reads one collection again; `None` when it is no longer there.
    pub fn reload_collection(&self, id: &str) -> anyhow::Result<Option<Collection>> {
        let shared = sync::state(&self.root);
        let mut st = shared.lock();
        let known = st.files.iter().find(|(_, t)| t.kind == Kind::Collection && t.id == id).and_then(|(p, _)| p.parent().map(Path::to_owned));
        st.secrets.retain(|s, _| !secrets::owned_by(&s.owner, id));
        let has = |dir: &Path| id_in(&self.root, &dir.join(COLLECTION)).as_deref() == Some(id);
        let dir = known.clone().filter(|d| has(d)).or_else(|| collection_dirs(&self.root).into_iter().find(|d| has(d)));
        if let Some(dir) = dir {
            st.files.retain(|_, t| t.owner != format!("c:{id}"));
            return Ok(self.load_collection(&mut st, &dir, &[]));
        }
        // Present but unreadable is an error, so that the caller keeps its copy.
        if let Some(d) = known && self.root.join(&d).join(COLLECTION).exists() {
            anyhow::bail!("{} cannot be read", self.root.join(d).join(COLLECTION).display());
        }
        st.files.retain(|_, t| t.owner != format!("c:{id}"));
        Ok(None)
    }
    /// All workspace environments, read again.
    pub fn reload_environments(&self) -> Vec<Environment> {
        let shared = sync::state(&self.root);
        let mut st = shared.lock();
        st.secrets.retain(|s, _| !s.owner.starts_with("env:"));
        self.load_environments(&mut st)
    }
    pub fn reload_globals(&self) -> anyhow::Result<Vec<Variable>> {
        let shared = sync::state(&self.root);
        let mut st = shared.lock();
        // An unreadable file is an error, so that the caller keeps its copy.
        read_or_peek::<Vec<Variable>>(&self.root, "globals.json").map_err(|e| anyhow::anyhow!("globals.json cannot be read: {e}"))?;
        st.secrets.retain(|s, _| s.owner != "globals");
        self.load_globals(&mut st)
    }
}
