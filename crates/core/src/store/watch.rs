//! Noticing edits made by an editor, git or another program.
use std::collections::HashSet;
use std::path::{Component, Path, PathBuf};
use std::sync::mpsc;
use std::time::{Duration, Instant};
use notify::Watcher;
use crate::model::Id;
use super::{Store, files::*, layout::*, sync};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChangeKind { Added, Modified, Removed }

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Change {
    /// Relative to the workspace.
    pub path: PathBuf,
    pub kind: ChangeKind,
    /// The known collection the file belongs to; `None` for a new collection.
    pub collection: Option<Id>,
    pub environment: Option<Id>,
}

/// Stops watching when dropped.
pub struct Watch { _watcher: notify::RecommendedWatcher }

fn relevant(rel: &Path) -> bool {
    let parts: Vec<String> = rel.components().filter_map(|c| match c { Component::Normal(s) => Some(s.to_string_lossy().into_owned()), _ => None }).collect();
    let Some(name) = parts.last() else { return true };
    !matches!(parts[0].as_str(), "versions" | "trash" | "backup" | ".migrating" | ".packet-move")
        && !parts.iter().any(|p| p == ".git")
        && !matches!(name.as_str(), "history.jsonl" | "ui_state.json" | "local.json")
        && !name.ends_with(".tmp")
}

impl Store {
    /// Differences between the disk and what was last loaded or saved. Reads only files whose
    /// size or time changed. Reported until the item is reloaded or saved.
    pub fn external_changes(&self) -> Vec<Change> {
        let shared = sync::state(&self.root);
        let mut st = shared.lock();
        let collections: Vec<(PathBuf, Id)> = st.files.iter().filter(|(_, t)| t.kind == Kind::Collection).filter_map(|(p, t)| Some((p.parent()?.to_owned(), t.id.clone()))).collect();
        let owner_of = |p: &Path| collections.iter().find(|(d, _)| p.starts_with(d)).map(|(_, id)| id.clone());
        let mut out = vec![];
        for (rel, t) in st.files.iter_mut() {
            let full = self.root.join(rel);
            let now = stamp(&full);
            let kind = match t.disk {
                None => is_file(&full).then_some(ChangeKind::Added),
                Some(_) if !is_file(&full) => Some(ChangeKind::Removed),
                Some(_) if now == t.stamp => None,
                Some(d) if hash_file(&full) == Some(d) => { t.stamp = now; None }
                Some(_) => Some(ChangeKind::Modified),
            };
            let Some(kind) = kind else { continue };
            let environment = t.owner.strip_prefix("e:").map(str::to_owned);
            out.push(Change { path: rel.clone(), kind, collection: owner_of(rel), environment });
        }
        let mut found = vec![];
        let loader = Loader::new(&self.root);
        let mut dirs = vec![PathBuf::from("collections")];
        while let Some(d) = dirs.pop() {
            let (sub, files) = loader.list(&d);
            dirs.extend(sub.into_iter().map(|s| d.join(s)));
            found.extend(files.into_iter().map(|f| d.join(f)));
        }
        let env = PathBuf::from("environments");
        found.extend(loader.list(&env).1.into_iter().map(|f| env.join(f)));
        for rel in found {
            if st.files.contains_key(&rel) { continue; }
            let kind = match st.ignored.get(&rel) {
                None => ChangeKind::Added,
                Some(s) if *s != stamp(&self.root.join(&rel)) => ChangeKind::Modified,
                Some(_) => continue,
            };
            out.push(Change { collection: owner_of(&rel), environment: None, path: rel, kind });
        }
        for (rel, seen) in &st.dotenv {
            let now = stamp(&self.root.join(rel));
            if now == *seen { continue; }
            let kind = if *seen == Stamp::default() { ChangeKind::Added } else if now == Stamp::default() { ChangeKind::Removed } else { ChangeKind::Modified };
            out.push(Change { collection: owner_of(rel), environment: None, path: rel.clone(), kind });
        }
        out.sort_by(|a, b| a.path.cmp(&b.path));
        out
    }

    /// Calls `callback` from a background thread shortly after files are changed by someone else.
    pub fn watch(&self, callback: impl Fn(Vec<Change>) + Send + 'static) -> anyhow::Result<Watch> {
        let (tx, rx) = mpsc::channel::<Vec<PathBuf>>();
        let mut watcher = notify::recommended_watcher(move |e: notify::Result<notify::Event>| {
            if let Ok(e) = e && !e.kind.is_access() { let _ = tx.send(e.paths); }
        })?;
        watcher.watch(&self.root, notify::RecursiveMode::Recursive)?;
        let store = self.clone();
        let root = self.root.canonicalize()?;
        std::thread::Builder::new().name("packet-watch".into()).spawn(move || {
            let wanted = |paths: &[PathBuf]| paths.iter().any(|p| p.strip_prefix(&root).map_or(true, relevant));
            let mut last = HashSet::new();
            while let Ok(paths) = rx.recv() {
                if !wanted(&paths) { continue; }
                let started = Instant::now();
                while started.elapsed() < Duration::from_secs(2) && rx.recv_timeout(Duration::from_millis(250)).is_ok() {}
                let changes = store.external_changes();
                // The same unhandled change must not be announced again for an unrelated event.
                let now: HashSet<_> = changes.iter().map(|c| (c.path.clone(), stamp(&store.root.join(&c.path)).key())).collect();
                if !changes.is_empty() && !now.is_subset(&last) { callback(changes); }
                last = now;
            }
        })?;
        Ok(Watch { _watcher: watcher })
    }
}
