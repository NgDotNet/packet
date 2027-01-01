//! Trash, versions and history.
use std::collections::HashSet;
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use parking_lot::Mutex;
use crate::model::*;
use super::{LOCK, Problem, Store, Trashed, Version, files::*, layout::*, mask, now_ms, secrets, sync, write_json};

#[derive(serde::Serialize, serde::Deserialize)]
pub(super) struct TrashFile { pub id: Id, pub name: String, pub kind: String, pub deleted_ms: i64, pub data: serde_json::Value }
#[derive(serde::Serialize, serde::Deserialize)]
pub(super) struct VersionFile { #[serde(default)] pub label: String, pub collection: Collection }

/// Serialises history appends against rewrites within this process.
static HISTORY: Mutex<()> = Mutex::new(());

/// Regular `.json` files; none through a link.
pub(super) fn json_files(root: &Path, dir: &Path) -> Vec<PathBuf> {
    if guard(root, dir).is_err() { return vec![]; }
    let mut v: Vec<PathBuf> = std::fs::read_dir(dir).into_iter().flatten().flatten().filter(|e| e.file_type().is_ok_and(|t| t.is_file())).map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "json") && !p.file_name().is_some_and(|n| n.to_string_lossy().starts_with('.')))
        .collect();
    v.sort();
    v
}
fn write_record<T: serde::Serialize>(root: &Path, path: &Path, v: &T) -> anyhow::Result<()> {
    guard(root, path)?;
    write_json(path, v)
}

/// Removes the tracked files of a deleted item and the directories that leaves empty.
fn remove_tracked(root: &Path, st: &mut sync::State, owner: &str) -> anyhow::Result<()> {
    let paths: Vec<PathBuf> = st.files.iter().filter(|(_, t)| t.owner == owner && t.disk.is_some_and(|d| d != SENTINEL)).map(|(p, _)| p.clone()).collect();
    for p in &paths {
        guard(root, &root.join(p.parent().unwrap_or(p)))?;
        if let Err(e) = std::fs::remove_file(root.join(p)) && e.kind() != std::io::ErrorKind::NotFound { return Err(e.into()); }
    }
    for p in st.files.iter().filter(|(_, t)| t.owner == owner).map(|(p, _)| p) {
        let mut dir = p.parent();
        while let Some(d) = dir.filter(|d| d.components().count() > 1) {
            if std::fs::remove_dir(root.join(d)).is_err() && root.join(d).exists() { break; }
            dir = d.parent();
        }
    }
    // Deeper directories first may have kept a parent alive; sweep again from the deepest.
    let mut dirs: Vec<&Path> = st.files.iter().filter(|(_, t)| t.owner == owner).filter_map(|(p, _)| p.parent()).collect();
    dirs.sort_by_key(|d| std::cmp::Reverse(d.components().count()));
    for d in dirs.into_iter().filter(|d| d.components().count() > 1) { let _ = std::fs::remove_dir(root.join(d)); }
    st.files.retain(|_, t| t.owner != owner);
    Ok(())
}

impl Store {
    fn trash_path(&self, id: &str) -> PathBuf { self.root.join("trash").join(format!("{}.json", file_stem(id))) }

    /// Moves a collection to the trash. Files Packet did not write stay where they are.
    pub fn delete_collection(&self, id: &str) -> anyhow::Result<()> {
        self.writable()?;
        let _lock = lock(&self.root, LOCK)?;
        let c = self.reload_collection(id)?.ok_or_else(|| anyhow::anyhow!("collection {id}: not found"))?;
        let shared = sync::state(&self.root);
        let mut st = shared.lock();
        let mut shown = c.clone();
        // Values that were only in the files (written by hand) must be stored before the files go.
        let mut full = c.clone();
        secrets::with_secrets(&mut full, |l| self.seal(&mut Default::default(), l))?;
        secrets::strip_collection(&mut shown);
        write_record(&self.root, &self.trash_path(id), &TrashFile { id: id.into(), name: c.name, kind: "collection".into(), deleted_ms: now_ms(), data: serde_json::to_value(shown)? })?;
        st.secrets.retain(|s, _| !s.owner.contains(id));
        remove_tracked(&self.root, &mut st, &format!("c:{id}"))
    }
    /// Reads only the one file, so that conflict detection for the others is unaffected.
    pub fn delete_environment(&self, id: &str) -> anyhow::Result<()> {
        self.writable()?;
        let _lock = lock(&self.root, LOCK)?;
        let shared = sync::state(&self.root);
        let mut st = shared.lock();
        let dir = Path::new("environments");
        let tracked = st.files.iter().find(|(p, t)| t.kind == Kind::Env && t.id == id && p.parent() == Some(dir)).map(|(p, _)| p.clone());
        let mut loader = Loader::new(&self.root);
        let found = loader.environments(dir).into_iter().filter(|(e, _)| e.id == id)
            .min_by_key(|(_, f)| (tracked.as_ref() != Some(&f.rel), f.rel.as_os_str().len(), f.rel.clone()));
        let (mut e, f) = found.ok_or_else(|| anyhow::anyhow!("environment {id}: not found"))?;
        let owner = format!("env:{id}");
        self.hydrate(&mut st, "", vec![(owner.clone(), &mut e.variables)]);
        let mut vars = e.variables.clone();
        self.seal(&mut Default::default(), vec![(owner.clone(), &mut vars)])?;
        let mut shown = e.clone();
        secrets::strip(&mut shown.variables);
        write_record(&self.root, &self.trash_path(id), &TrashFile { id: id.into(), name: e.name, kind: "environment".into(), deleted_ms: now_ms(), data: serde_json::to_value(shown)? })?;
        std::fs::remove_file(self.root.join(&f.rel))?;
        st.files.remove(&f.rel);
        st.secrets.retain(|s, _| s.owner != owner);
        Ok(())
    }

    /// Newest first.
    pub fn trash(&self) -> Vec<Trashed> {
        let mut v: Vec<Trashed> = json_files(&self.root, &self.root.join("trash")).into_iter().filter_map(|p| {
            let parsed = std::fs::read(&p).map_err(anyhow::Error::from).and_then(|b| Ok(serde_json::from_slice::<TrashFile>(&b)?));
            parsed.map_err(|e| eprintln!("packet: skipping {}: {e}", p.display())).ok()
        }).map(|t| Trashed { id: t.id, name: t.name, kind: t.kind, deleted_ms: t.deleted_ms }).collect();
        v.sort_by_key(|t| std::cmp::Reverse(t.deleted_ms));
        v
    }

    pub fn restore(&self, id: &str) -> anyhow::Result<()> {
        self.writable()?;
        let _lock = lock(&self.root, LOCK)?;
        let trashed = self.trash_path(id);
        let t: TrashFile = serde_json::from_slice(&read_in(&self.root, &trashed).map_err(|e| anyhow::anyhow!("{id} is not in the trash: {e}"))?)?;
        let shared = sync::state(&self.root);
        let mut st = shared.lock();
        let (owner, nodes) = match t.kind.as_str() {
            "collection" => {
                let mut c: Collection = serde_json::from_value(t.data)?;
                self.ensure_collection(&mut st, &c.id);
                let owner = format!("c:{}", c.id);
                anyhow::ensure!(!st.owns(&owner), "an item with id {id} already exists");
                secrets::strip_collection(&mut c);
                (owner, nodes(c, &Default::default()))
            }
            "environment" => {
                let mut e: Environment = serde_json::from_value(t.data)?;
                self.ensure_environment(&mut st, &e.id);
                let owner = format!("e:{}", e.id);
                anyhow::ensure!(!st.owns(&owner), "an item with id {id} already exists");
                secrets::strip(&mut e.variables);
                (owner, vec![env_node(e, None)])
            }
            k => anyhow::bail!("cannot restore a {k}"),
        };
        sync::apply(&self.root, &mut st, &owner, nodes, false, |_| Ok(()))?;
        std::fs::remove_file(trashed)?;
        Ok(())
    }

    pub fn save_version(&self, c: &Collection, label: &str) -> anyhow::Result<()> {
        self.writable()?;
        let _lock = lock(&self.root, LOCK)?;
        let dir = self.root.join("versions").join(file_stem(&c.id));
        let mut ts = now_ms();
        while dir.join(format!("{ts}.json")).exists() { ts += 1; }
        let mut full = c.clone();
        secrets::with_secrets(&mut full, |l| self.seal_copy(&format!("ver:{ts}"), l))?;
        secrets::strip_collection(&mut full);
        write_record(&self.root, &dir.join(format!("{ts}.json")), &VersionFile { label: label.to_owned(), collection: full })
    }
    /// A snapshot of the current values under its own scope.
    pub(super) fn seal_copy(&self, scope: &str, lists: Vec<(String, &mut Vec<Variable>)>) -> anyhow::Result<()> {
        let mut ops = vec![];
        for (owner, vars) in lists {
            for (slot, v) in secrets::slots(scope, &owner, vars) {
                if v.value.is_empty() && v.initial.is_empty() { continue; }
                ops.push((slot, Some(secrets::Value { value: v.value.clone(), initial: v.initial.clone() })));
            }
        }
        if ops.is_empty() { return Ok(()); }
        self.vaulted()?.apply(&ops)
    }
    /// Newest first.
    pub fn versions(&self, collection_id: &str) -> Vec<Version> {
        let mut v: Vec<Version> = json_files(&self.root, &self.root.join("versions").join(file_stem(collection_id))).into_iter().filter_map(|path| {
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
        let mut c = serde_json::from_slice::<VersionFile>(&read_in(&self.root, &v.path)?)?.collection;
        let shared = sync::state(&self.root);
        let mut st = shared.lock();
        secrets::with_secrets(&mut c, |l| self.hydrate(&mut st, &format!("ver:{}", v.at_ms), l));
        Ok(c)
    }

    fn history_path(&self) -> PathBuf { self.root.join("history.jsonl") }
    /// Secret values and tokens are removed or masked before the entry is written.
    pub fn append_history(&self, h: &HistoryEntry) -> anyhow::Result<()> {
        self.writable()?;
        let mut h = h.clone();
        let mut known: Vec<String> = h.request.variables.iter().filter(|v| v.secret).flat_map(|v| [v.value.clone(), v.initial.clone()]).collect();
        if let Auth::OAuth2 { config } = &h.request.auth { known.extend([config.token.access_token.clone(), config.token.refresh_token.clone(), config.token.id_token.clone()]); }
        secrets::strip(&mut h.request.variables);
        secrets::strip_token(&mut h.request.auth);
        match self.stored_values(true) {
            Ok(values) => for (slot, v) in values {
                if !slot.owner.starts_with("oauth:") { known.extend([v.value, v.initial]); continue; }
                let Ok(t) = serde_json::from_str::<OAuth2Token>(&v.value) else { continue };
                known.extend([t.access_token, t.refresh_token, t.id_token]);
            },
            // Without the values nothing can be recognised; what was sent and received is not kept.
            Err(_) => h.response = None,
        }
        let mut line = serde_json::to_vec(&mask::entry(h, known)?)?;
        line.push(b'\n');
        let _guard = HISTORY.lock();
        let _lock = lock(&self.root, LOCK)?;
        // Reported rather than failed: a send must not turn into an error over this.
        if let Err(e) = guard(&self.root, &self.history_path()) {
            let shared = sync::state(&self.root);
            let mut st = shared.lock();
            st.problems.retain(|p| p.path != Path::new("history.jsonl"));
            st.problems.push(Problem { path: "history.jsonl".into(), message: format!("history is not saved: {e}") });
            return Ok(());
        }
        private_options().create(true).append(true).open(self.history_path())?.write_all(&line)?;
        Ok(())
    }
    fn history_lines(&self) -> Vec<String> {
        if guard(&self.root, &self.history_path()).is_err() { return vec![]; }
        let Ok(f) = std::fs::File::open(self.history_path()) else { return vec![] };
        std::io::BufReader::new(f).split(b'\n').map_while(Result::ok).map(|l| String::from_utf8_lossy(&l).into_owned()).filter(|l| !l.is_empty()).collect()
    }
    /// Newest first.
    pub fn load_history(&self, limit: usize) -> Vec<HistoryEntry> {
        let _guard = HISTORY.lock();
        self.history_lines().iter().rev().filter_map(|l| serde_json::from_str(l).ok()).take(limit).collect()
    }
    pub fn delete_history(&self, ids: &[Id]) -> anyhow::Result<()> {
        self.writable()?;
        #[derive(serde::Deserialize)]
        struct Only { id: Id }
        let drop: HashSet<&str> = ids.iter().map(String::as_str).collect();
        let _guard = HISTORY.lock();
        // Another process must not append between the read and the rewrite.
        let _lock = lock(&self.root, LOCK)?;
        guard(&self.root, &self.history_path())?;
        let mut kept = String::new();
        for l in self.history_lines() {
            if serde_json::from_str::<Only>(&l).is_ok_and(|e| drop.contains(e.id.as_str())) { continue; }
            kept.push_str(&l);
            kept.push('\n');
        }
        write_atomic(&self.history_path(), kept.as_bytes())
    }
}
