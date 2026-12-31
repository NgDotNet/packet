//! Plain-JSON, git-friendly persistence. Every write is atomic (temp file + rename).
use std::collections::HashSet;
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use parking_lot::Mutex;
use serde::de::DeserializeOwned;
use crate::model::*;

/// `root/collections/<id>.json`, `environments/<id>.json`, `globals.json`, `cookies.json`, `history.jsonl`, `trash/`, `versions/<collection>/<ts>.json`
#[derive(Clone, Debug)]
pub struct Store { pub root: PathBuf }

#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct Workspace { pub name: String, pub collections: Vec<Collection>, pub environments: Vec<Environment>, pub globals: Vec<Variable>, pub cookies: Vec<Cookie>, pub active_env: Option<Id> }
#[derive(Clone, Debug)]
pub struct Trashed { pub id: Id, pub name: String, pub kind: String, pub deleted_ms: i64 }
#[derive(Clone, Debug)]
pub struct Version { pub at_ms: i64, pub label: String, pub path: PathBuf }

#[derive(serde::Serialize, serde::Deserialize)]
struct TrashFile { id: Id, name: String, kind: String, deleted_ms: i64, data: serde_json::Value }
#[derive(serde::Serialize, serde::Deserialize)]
struct VersionFile { #[serde(default)] label: String, collection: Collection }
#[derive(Default, serde::Serialize, serde::Deserialize)]
#[serde(default)]
struct Meta { active_env: Option<Id> }

/// Serialises history appends against rewrites within this process.
static HISTORY: Mutex<()> = Mutex::new(());

/// Replaces `path` atomically; the file is readable by the owner only.
pub fn write_atomic(path: &Path, data: &[u8]) -> anyhow::Result<()> {
    let dir = path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
    std::fs::create_dir_all(dir)?;
    let name = path.file_name().ok_or_else(|| anyhow::anyhow!("not a file path: {}", path.display()))?;
    let tmp = dir.join(format!(".{}.{}.tmp", name.to_string_lossy(), uuid::Uuid::new_v4().simple()));
    let result = (|| -> std::io::Result<()> {
        let mut f = private_options().write(true).create_new(true).open(&tmp)?;
        f.write_all(data)?;
        f.sync_all()?;
        std::fs::rename(&tmp, path)
    })();
    if result.is_err() { let _ = std::fs::remove_file(&tmp); }
    Ok(result?)
}

fn private_options() -> std::fs::OpenOptions {
    #[allow(unused_mut)]
    let mut o = std::fs::OpenOptions::new();
    #[cfg(unix)]
    { use std::os::unix::fs::OpenOptionsExt; o.mode(0o600); }
    o
}

fn write_json<T: serde::Serialize>(path: &Path, v: &T) -> anyhow::Result<()> {
    let mut data = serde_json::to_vec_pretty(v)?;
    data.push(b'\n');
    write_atomic(path, &data)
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

/// Ids come from imported files too, so they must not be able to escape the directory.
fn file_stem(id: &str) -> String {
    let safe = !id.is_empty() && id.len() <= 100 && !id.starts_with('.') && id.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'));
    if safe { return id.to_owned(); }
    use sha2::Digest;
    format!("x-{}", hex::encode(&sha2::Sha256::digest(id.as_bytes())[..16]))
}

fn json_files(dir: &Path) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = std::fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "json") && !p.file_name().is_some_and(|n| n.to_string_lossy().starts_with('.')))
        .collect();
    v.sort();
    v
}

fn load_dir<T: DeserializeOwned>(dir: &Path) -> Vec<T> {
    json_files(dir).into_iter().filter_map(|p| {
        let parsed = std::fs::read(&p).map_err(anyhow::Error::from).and_then(|b| Ok(serde_json::from_slice(&b)?));
        parsed.map_err(|e| eprintln!("packet: skipping {}: {e}", p.display())).ok()
    }).collect()
}

fn now_ms() -> i64 { chrono::Utc::now().timestamp_millis() }

impl Store {
    /// App data directory, holding `settings.json` and `workspaces/<name>/`. `PACKET_HOME` overrides it.
    pub fn app_dir() -> PathBuf {
        if let Some(p) = std::env::var_os("PACKET_HOME").filter(|p| !p.is_empty()) { return p.into(); }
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
        let root = root.as_ref().to_path_buf();
        for d in ["collections", "environments", "trash", "versions"] { std::fs::create_dir_all(root.join(d))?; }
        let mut collections: Vec<Collection> = load_dir(&root.join("collections"));
        collections.sort_by_key(|c| c.name.to_lowercase());
        let mut environments: Vec<Environment> = load_dir(&root.join("environments"));
        environments.sort_by_key(|e| e.name.to_lowercase());
        let meta: Meta = read_or_default(&root.join("workspace.json"))?;
        let ws = Workspace {
            name: root.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
            collections, environments,
            globals: read_or_default(&root.join("globals.json"))?,
            cookies: read_or_default(&root.join("cookies.json"))?,
            active_env: meta.active_env,
        };
        Ok((Store { root }, ws))
    }
    fn item_path(&self, dir: &str, id: &str) -> PathBuf { self.root.join(dir).join(format!("{}.json", file_stem(id))) }
    pub fn save_collection(&self, c: &Collection) -> anyhow::Result<()> { write_json(&self.item_path("collections", &c.id), c) }
    pub fn delete_collection(&self, id: &str) -> anyhow::Result<()> { self.move_to_trash("collections", "collection", id) }
    pub fn save_environment(&self, e: &Environment) -> anyhow::Result<()> { write_json(&self.item_path("environments", &e.id), e) }
    pub fn delete_environment(&self, id: &str) -> anyhow::Result<()> { self.move_to_trash("environments", "environment", id) }
    /// globals, cookies, active env
    pub fn save_misc(&self, w: &Workspace) -> anyhow::Result<()> {
        write_json(&self.root.join("globals.json"), &w.globals)?;
        write_json(&self.root.join("cookies.json"), &w.cookies)?;
        write_json(&self.root.join("workspace.json"), &Meta { active_env: w.active_env.clone() })
    }

    fn move_to_trash(&self, dir: &str, kind: &str, id: &str) -> anyhow::Result<()> {
        let path = self.item_path(dir, id);
        let data: serde_json::Value = serde_json::from_slice(&std::fs::read(&path).map_err(|e| anyhow::anyhow!("{kind} {id}: {e}"))?)?;
        let name = data.get("name").and_then(|v| v.as_str()).unwrap_or_default().to_owned();
        write_json(&self.item_path("trash", id), &TrashFile { id: id.to_owned(), name, kind: kind.to_owned(), deleted_ms: now_ms(), data })?;
        std::fs::remove_file(path)?;
        Ok(())
    }
    /// Newest first.
    pub fn trash(&self) -> Vec<Trashed> {
        let mut v: Vec<Trashed> = load_dir::<TrashFile>(&self.root.join("trash")).into_iter().map(|t| Trashed { id: t.id, name: t.name, kind: t.kind, deleted_ms: t.deleted_ms }).collect();
        v.sort_by_key(|t| std::cmp::Reverse(t.deleted_ms));
        v
    }
    pub fn restore(&self, id: &str) -> anyhow::Result<()> {
        let trashed = self.item_path("trash", id);
        let t: TrashFile = serde_json::from_slice(&std::fs::read(&trashed).map_err(|e| anyhow::anyhow!("{id} is not in the trash: {e}"))?)?;
        let dir = match t.kind.as_str() { "collection" => "collections", "environment" => "environments", k => anyhow::bail!("cannot restore a {k}") };
        let target = self.item_path(dir, &t.id);
        anyhow::ensure!(!target.exists(), "an item with id {id} already exists");
        write_json(&target, &t.data)?;
        std::fs::remove_file(trashed)?;
        Ok(())
    }

    pub fn save_version(&self, c: &Collection, label: &str) -> anyhow::Result<()> {
        let dir = self.root.join("versions").join(file_stem(&c.id));
        let mut ts = now_ms();
        while dir.join(format!("{ts}.json")).exists() { ts += 1; }
        write_json(&dir.join(format!("{ts}.json")), &VersionFile { label: label.to_owned(), collection: c.clone() })
    }
    /// Newest first.
    pub fn versions(&self, collection_id: &str) -> Vec<Version> {
        let mut v: Vec<Version> = json_files(&self.root.join("versions").join(file_stem(collection_id))).into_iter().filter_map(|path| {
            #[derive(serde::Deserialize)]
            struct Label { #[serde(default)] label: String }
            let at_ms = path.file_stem()?.to_str()?.parse().ok()?;
            let label = serde_json::from_slice::<Label>(&std::fs::read(&path).ok()?).ok()?.label;
            Some(Version { at_ms, label, path })
        }).collect();
        v.sort_by_key(|x| std::cmp::Reverse(x.at_ms));
        v
    }
    pub fn load_version(&self, v: &Version) -> anyhow::Result<Collection> {
        Ok(serde_json::from_slice::<VersionFile>(&std::fs::read(&v.path)?)?.collection)
    }

    fn history_path(&self) -> PathBuf { self.root.join("history.jsonl") }
    pub fn append_history(&self, h: &HistoryEntry) -> anyhow::Result<()> {
        let mut line = serde_json::to_vec(h)?;
        line.push(b'\n');
        let _guard = HISTORY.lock();
        std::fs::create_dir_all(&self.root)?;
        private_options().create(true).append(true).open(self.history_path())?.write_all(&line)?;
        Ok(())
    }
    fn history_lines(&self) -> Vec<String> {
        let Ok(f) = std::fs::File::open(self.history_path()) else { return vec![] };
        std::io::BufReader::new(f).split(b'\n').map_while(Result::ok).map(|l| String::from_utf8_lossy(&l).into_owned()).filter(|l| !l.is_empty()).collect()
    }
    /// Newest first.
    pub fn load_history(&self, limit: usize) -> Vec<HistoryEntry> {
        let _guard = HISTORY.lock();
        self.history_lines().iter().rev().filter_map(|l| serde_json::from_str(l).ok()).take(limit).collect()
    }
    pub fn delete_history(&self, ids: &[Id]) -> anyhow::Result<()> {
        #[derive(serde::Deserialize)]
        struct Only { id: Id }
        let drop: HashSet<&str> = ids.iter().map(String::as_str).collect();
        let _guard = HISTORY.lock();
        let mut kept = String::new();
        for l in self.history_lines() {
            if serde_json::from_str::<Only>(&l).is_ok_and(|e| drop.contains(e.id.as_str())) { continue; }
            kept.push_str(&l);
            kept.push('\n');
        }
        write_atomic(&self.history_path(), kept.as_bytes())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp() -> PathBuf { std::env::temp_dir().join(format!("bm-store-{}", uuid::Uuid::new_v4().simple())) }

    #[test] fn round_trip_trash_versions_history() {
        let root = temp();
        let (s, mut w) = Store::open(&root).unwrap();
        let mut c = Collection { name: "API".into(), ..Default::default() };
        c.items.push(Item::Request(Box::new(Request::default())));
        let e = Environment { name: "Dev".into(), ..Default::default() };
        s.save_collection(&c).unwrap();
        s.save_environment(&e).unwrap();
        w.globals.push(Variable { key: "g".into(), value: "1".into(), ..Default::default() });
        w.active_env = Some(e.id.clone());
        s.save_misc(&w).unwrap();
        let (_, w2) = Store::open(&root).unwrap();
        assert_eq!(w2.collections, vec![c.clone()]);
        assert_eq!(w2.environments, vec![e.clone()]);
        assert_eq!((w2.globals.len(), w2.active_env), (1, Some(e.id.clone())));

        s.delete_collection(&c.id).unwrap();
        assert!(Store::open(&root).unwrap().1.collections.is_empty());
        assert_eq!(s.trash()[0].name, "API");
        s.restore(&c.id).unwrap();
        assert!(s.trash().is_empty());
        assert_eq!(Store::open(&root).unwrap().1.collections.len(), 1);

        s.save_version(&c, "one").unwrap();
        c.name = "API v2".into();
        s.save_version(&c, "two").unwrap();
        let v = s.versions(&c.id);
        assert_eq!((v[0].label.as_str(), v[1].label.as_str()), ("two", "one"));
        assert_eq!(s.load_version(&v[1]).unwrap().name, "API");

        for i in 0..3 {
            s.append_history(&HistoryEntry { id: i.to_string(), at_ms: i, request: Request::default(), status: Some(200), total_ms: 1.0, response: None }).unwrap();
        }
        s.delete_history(&["1".to_owned()]).unwrap();
        assert_eq!(s.load_history(10).iter().map(|h| h.id.as_str()).collect::<Vec<_>>(), ["2", "0"]);
        assert_eq!(s.load_history(1).len(), 1);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test] fn hostile_ids_stay_inside_and_damaged_files_are_kept() {
        let root = temp();
        let (s, _) = Store::open(&root).unwrap();
        let c = Collection { id: "../../escape".into(), ..Default::default() };
        s.save_collection(&c).unwrap();
        assert_eq!(std::fs::read_dir(root.join("collections")).unwrap().count(), 1);
        std::fs::write(root.join("globals.json"), "{oops").unwrap();
        assert!(Store::open(&root).unwrap().1.globals.is_empty());
        assert!(root.join("globals.json.corrupt").exists());
        std::fs::remove_dir_all(root).unwrap();
    }
}
