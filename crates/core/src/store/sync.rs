//! What this process last saw on disk, and the step that brings the disk in line with the model.
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock};
use parking_lot::Mutex;
use super::{Conflict, Problem, files::*, layout::*, secrets::Slot, write_atomic, yaml};

#[derive(Clone)]
pub struct Tracked {
    /// `c:<collection id>`, `e:<environment id>` or `g` for globals.
    pub owner: String,
    pub kind: Kind, pub id: String, pub name: String,
    /// `None`: there is no file (a folder made outside Packet).
    pub disk: Option<Hash>, pub stamp: Stamp,
    /// Hash of what the model looked like then, so that untouched files keep their formatting.
    pub render: Hash,
    /// A folder whose items are inside its file.
    pub inline: bool,
}

#[derive(Default)]
pub struct State {
    /// Keyed by path relative to the workspace.
    pub files: BTreeMap<PathBuf, Tracked>,
    pub problems: Vec<Problem>,
    pub ignored: HashMap<PathBuf, Stamp>,
    pub dotenv: BTreeMap<PathBuf, Stamp>,
    /// Secret values as last loaded or saved.
    pub secrets: HashMap<Slot, Hash>,
    /// Every write is refused.
    pub read_only: bool,
    /// [`Store::open`](super::Store::open) has run for this folder in this process.
    pub opened: bool,
}

/// `Store` is only a path, so what it has seen is kept per workspace directory.
static STATES: LazyLock<Mutex<HashMap<PathBuf, Arc<Mutex<State>>>>> = LazyLock::new(Default::default);

pub fn state(root: &Path) -> Arc<Mutex<State>> {
    let key = root.canonicalize().unwrap_or_else(|_| root.to_owned());
    STATES.lock().entry(key).or_default().clone()
}

pub fn render(n: &Node) -> Hash { hash(yaml::dump(&n.value).as_bytes()) }

impl State {
    pub fn track(&mut self, owner: &str, nodes: &[Node], found: Vec<Found>) {
        self.files.retain(|_, t| t.owner != owner);
        let mut left: HashMap<(Kind, String), std::collections::VecDeque<Found>> = HashMap::new();
        for f in found { left.entry((f.kind, f.id.clone())).or_default().push_back(f); }
        // A node without a file (items merged in from a parent's file) is written at the next save.
        for n in nodes {
            let Some(f) = left.get_mut(&(n.kind, n.id.clone())).and_then(|q| q.pop_front()) else { continue };
            let render = if f.dirty { SENTINEL } else { render(n) };
            self.files.insert(f.rel, Tracked { owner: owner.into(), kind: n.kind, id: n.id.clone(), name: n.name.clone(), disk: f.disk, stamp: f.stamp, render, inline: f.inline });
        }
    }
    /// Folders of `owner` that have their items in files.
    pub fn real_folders(&self, owner: &str) -> HashSet<String> {
        self.files.values().filter(|t| t.owner == owner && t.kind == Kind::Folder && !t.inline).map(|t| t.id.clone()).collect()
    }
    pub fn owns(&self, owner: &str) -> bool { self.files.values().any(|t| t.owner == owner) }
}

/// The existing part of a destination; directories a move is about to vacate do not count.
fn guard_parents(root: &Path, moves: &[(PathBuf, PathBuf)], dir: &Path) -> std::io::Result<()> {
    if moves.iter().any(|(o, n)| dir.starts_with(n) || dir.starts_with(o)) { return Ok(()); }
    guard(root, &root.join(dir))
}

fn holder(kind: Kind, top: bool, rel: &Path) -> PathBuf {
    let up = if kind.is_dir() || (kind == Kind::Env && !top) { 2 } else { 1 };
    rel.ancestors().nth(up).unwrap_or(Path::new("")).to_owned()
}
fn lower(p: &Path) -> String { p.to_string_lossy().to_lowercase() }
fn has_yaml(dir: &Path) -> bool {
    std::fs::read_dir(dir).into_iter().flatten().flatten().any(|e| {
        let p = e.path();
        if e.file_type().is_ok_and(|t| t.is_dir()) { has_yaml(&p) } else { p.extension().is_some_and(|x| x == "yaml") }
    })
}

struct Plan { old: Option<(PathBuf, Tracked)>, rel: PathBuf, render: Hash }

/// Writes `nodes` as the new content of `owner`. Nothing is written when a file that would be
/// overwritten or removed changed on disk; `force` writes anyway.
pub fn apply(root: &Path, st: &mut State, owner: &str, nodes: Vec<Node>, force: bool, secrets: impl FnOnce(&mut HashMap<Slot, Hash>) -> anyhow::Result<()>) -> anyhow::Result<()> {
    let base = PathBuf::from(if nodes[0].kind == Kind::Env { "environments" } else { "collections" });
    let old: BTreeMap<PathBuf, Tracked> = st.files.iter().filter(|(_, t)| t.owner == owner).map(|(p, t)| (p.clone(), t.clone())).collect();

    // Match nodes to tracked files by identity, preferring the same parent and name when ids repeat.
    let mut by_id: HashMap<(Kind, &str), Vec<&PathBuf>> = HashMap::new();
    for (p, t) in &old { by_id.entry((t.kind, t.id.as_str())).or_default().push(p); }
    let mut plans: Vec<Plan> = Vec::with_capacity(nodes.len());
    for n in &nodes {
        let parent_old = match n.parent { Some(i) => plans[i].old.as_ref().and_then(|(p, _)| p.parent()).map(Path::to_owned), None => Some(base.clone()) };
        let hit = by_id.get_mut(&(n.kind, n.id.as_str())).filter(|v| !v.is_empty()).map(|v| {
            let score = |p: &PathBuf| u8::from(Some(holder(n.kind, n.parent.is_none(), p)) == parent_old) * 2 + u8::from(old[p].name == n.name);
            let best = (0..v.len()).max_by_key(|&i| (score(v[i]), std::cmp::Reverse(i))).unwrap_or(0);
            v.remove(best).clone()
        });
        plans.push(Plan { old: hit.map(|p| { let t = old[&p].clone(); (p, t) }), rel: PathBuf::new(), render: render(n) });
    }
    let removed: Vec<(PathBuf, Tracked)> = { let used: HashSet<&PathBuf> = plans.iter().filter_map(|p| p.old.as_ref().map(|o| &o.0)).collect(); old.iter().filter(|(p, _)| !used.contains(p)).map(|(p, t)| (p.clone(), t.clone())).collect() };
    let doomed: HashSet<String> = removed.iter().map(|(p, _)| lower(p)).collect();

    // Choose paths, parents first.
    let mut claimed: HashSet<String> = HashSet::new();
    let mut moves: Vec<(PathBuf, PathBuf)> = vec![];
    for (i, n) in nodes.iter().enumerate() {
        let sub = if n.kind == Kind::Env && n.parent.is_some() { "environments" } else { "" };
        let (new_dir, old_dir) = match n.parent {
            Some(p) => (plans[p].rel.parent().unwrap_or(&base).to_owned(), plans[p].old.as_ref().and_then(|(o, _)| o.parent()).map(Path::to_owned)),
            None => (base.clone(), Some(base.clone())),
        };
        let holder_new = if sub.is_empty() { new_dir } else { new_dir.join(sub) };
        let holder_old = old_dir.map(|d| if sub.is_empty() { d } else { d.join(sub) });
        let own = plans[i].old.as_ref().map(|(p, _)| if n.kind.is_dir() { p.parent().unwrap_or(&base).to_owned() } else { p.clone() });
        let own_leaf = own.as_ref().and_then(|p| p.file_name()).map(|l| l.to_string_lossy().into_owned());
        let ext = if n.kind.is_dir() { "" } else { ".yaml" };
        // Long paths get short names so that deep trees still fit the file system.
        let max = if holder_new.as_os_str().len() > 400 { 8 } else { 60 };
        let stem = slug(&n.name, max);
        let keep = own_leaf.clone().filter(|_| plans[i].old.as_ref().is_some_and(|(_, t)| t.name == n.name));
        let free = |leaf: &str, claimed: &HashSet<String>| {
            if claimed.contains(&lower(&holder_new.join(leaf))) { return false; }
            let Some(at) = holder_old.as_ref().map(|d| d.join(leaf)) else { return true };
            let full = root.join(&at);
            full.symlink_metadata().is_err()
                || own.as_ref().is_some_and(|o| lower(o) == lower(&at))
                || (!n.kind.is_dir() && doomed.contains(&lower(&at)))
                // What a deleted collection left behind is joined again.
                || (n.kind == Kind::Collection && full.is_dir() && !has_yaml(&full))
        };
        let leaf = keep.into_iter()
            .chain((1..).map(|k| if k == 1 { format!("{stem}{ext}") } else { format!("{stem}-{k}{ext}") }))
            .find(|l| free(l, &claimed)).unwrap_or_else(|| format!("{}{ext}", file_stem(&n.id)));
        let target = holder_new.join(&leaf);
        claimed.insert(lower(&target));
        if n.kind.is_dir() {
            if let Some(o) = &own && (own_leaf.as_deref() != Some(leaf.as_str()) || o.parent() != holder_old.as_deref()) && root.join(o).is_dir() {
                moves.push((o.clone(), target.clone()));
            }
            plans[i].rel = target.join(n.kind.meta());
        } else {
            plans[i].rel = target;
        }
    }
    // Where an old path is once the directories above it have moved.
    let moved = |p: &Path| -> PathBuf {
        moves.iter().filter(|(o, _)| p.starts_with(o)).max_by_key(|(o, _)| o.components().count())
            .and_then(|(o, n)| p.strip_prefix(o).ok().map(|rest| n.join(rest))).unwrap_or_else(|| p.to_owned())
    };

    // Conflicts.
    let mut conflicts = vec![];
    let mut write = vec![false; nodes.len()];
    let mut text: Vec<Option<String>> = (0..nodes.len()).map(|_| None).collect();
    for (i, p) in plans.iter().enumerate() {
        let Some((at, t)) = &p.old else { write[i] = true; continue };
        let changed = p.render != t.render;
        // An environment is one file: saving it at all says whether someone else got there first.
        if !changed && !force && !(nodes[i].kind == Kind::Env && nodes[i].parent.is_none()) { continue; }
        let current = hash_file(&root.join(at));
        write[i] = changed || current != t.disk;
        if write[i] && !force && current != t.disk && current != Some(p.render) { conflicts.push(root.join(at)); }
    }
    for (p, t) in &removed {
        let current = hash_file(&root.join(p));
        if !force && current.is_some() && current != t.disk { conflicts.push(root.join(p)); }
    }
    // The collection was removed from disk: do not bring back a fragment of it.
    if !force && let Some((at, t)) = &plans[0].old && t.disk.is_some() && !root.join(at).exists()
        && (write.contains(&true) || !removed.is_empty()) && !conflicts.contains(&root.join(at)) {
        conflicts.push(root.join(at));
    }
    if !conflicts.is_empty() { return Err(Conflict { paths: conflicts }.into()); }
    for (i, n) in nodes.iter().enumerate() { if write[i] { text[i] = Some(yaml::dump_checked(&n.value)?); } }
    // Nothing is written, removed or moved through a link.
    for (i, p) in plans.iter().enumerate() {
        let from = p.old.as_ref().map(|(at, _)| at);
        if write[i] || from.is_some_and(|f| *f != p.rel) {
            if let Some(parent) = p.rel.parent() { guard_parents(root, &moves, parent)?; }
            if let Some(f) = from { guard(root, &root.join(f.parent().unwrap_or(f)))?; }
        }
        if write[i] && moves.is_empty() { guard(root, &root.join(&p.rel))?; }
    }
    for (p, _) in &removed { guard(root, &root.join(p.parent().unwrap_or(p)))?; }
    for (o, _) in &moves { guard(root, &root.join(o))?; }

    secrets(&mut st.secrets)?;

    // Delete first, so that a new item may take the name of a deleted one.
    let mut emptied: Vec<PathBuf> = vec![];
    for (p, t) in &removed {
        let full = root.join(p);
        if t.disk == Some(SENTINEL) { if full.is_file() { std::fs::rename(&full, full.with_extension("yaml.corrupt"))?; } }
        else if let Err(e) = std::fs::remove_file(&full) && e.kind() != std::io::ErrorKind::NotFound { return Err(e.into()); }
        emptied.push(moved(p));
    }
    move_dirs(root, &moves)?;
    emptied.extend(moves.iter().map(|(o, _)| o.join("_")));

    let mut files: Vec<(PathBuf, Vec<u8>)> = vec![];
    let mut stale: Vec<PathBuf> = vec![];
    let targets: HashSet<String> = plans.iter().map(|p| lower(&p.rel)).collect();
    for (i, p) in plans.iter().enumerate() {
        let from = p.old.as_ref().map(|(at, _)| moved(at)).filter(|f| *f != p.rel);
        if let Some(from) = &from && root.join(from).is_file() {
            if lower(from) == lower(&p.rel) { std::fs::rename(root.join(from), root.join(&p.rel))?; }
            else {
                // Content is carried over as it is, including edits made outside.
                if text[i].is_none() { files.push((root.join(&p.rel), std::fs::read(root.join(from))?)); }
                if !targets.contains(&lower(from)) { stale.push(from.clone()); }
            }
        }
        if force && text[i].is_some() && p.old.as_ref().is_some_and(|(_, t)| t.disk == Some(SENTINEL)) {
            let now = root.join(&p.rel);
            if is_file(&now) { write_atomic(&now.with_extension("yaml.corrupt"), &std::fs::read(&now)?)?; }
        }
        if let Some(t) = &text[i] { files.push((root.join(&p.rel), t.clone().into_bytes())); }
    }
    write_many(&files)?;
    for p in &stale { std::fs::remove_file(root.join(p))?; emptied.push(p.clone()); }

    // Remove directories Packet emptied. Anything else in them keeps them.
    for p in emptied {
        let mut dir = p.parent();
        while let Some(d) = dir.filter(|d| d.components().count() > 1) {
            if std::fs::remove_dir(root.join(d)).is_err() && root.join(d).exists() { break; }
            dir = d.parent();
        }
    }

    st.files.retain(|_, t| t.owner != owner);
    for ((p, n), text) in plans.into_iter().zip(&nodes).zip(text) {
        let full = root.join(&p.rel);
        let tracked = match (text, p.old) {
            (None, Some((_, t))) => {
                let stamp = if hash_file(&full) == t.disk { stamp(&full) } else { Stamp::default() };
                Tracked { name: n.name.clone(), stamp, inline: n.inline, ..t }
            }
            (text, _) => Tracked { owner: owner.into(), kind: n.kind, id: n.id.clone(), name: n.name.clone(), disk: text.map(|t| hash(t.as_bytes())), stamp: stamp(&full), render: p.render, inline: n.inline },
        };
        st.ignored.remove(&p.rel);
        st.files.insert(p.rel, tracked);
    }
    Ok(())
}

const HOLDING: &str = ".packet-move";
const JOURNAL: &str = "journal.json";

/// What is where while directories are being moved, so that an interrupted move can be finished.
#[derive(serde::Serialize, serde::Deserialize)]
struct Journal { /** every directory is in the holding area and may now arrive */ arriving: bool, /** (name in the holding area, old path, new path) */ moves: Vec<(String, PathBuf, PathBuf)> }

/// Renames directories so that swaps and moves into one another work: all leave first, then arrive.
fn move_dirs(root: &Path, moves: &[(PathBuf, PathBuf)]) -> anyhow::Result<()> {
    if moves.is_empty() { return Ok(()); }
    if let [(o, n)] = moves && !root.join(n).exists() && !n.starts_with(o) { return arrive(&root.join(o), &root.join(n)); }
    let holding = root.join(HOLDING);
    guard(root, &holding)?;
    std::fs::create_dir_all(&holding)?;
    let depth = |p: &Path| p.components().count();
    let mut order: Vec<usize> = (0..moves.len()).collect();
    order.sort_by_key(|&i| std::cmp::Reverse(depth(&moves[i].0)));
    let tag = uuid::Uuid::new_v4().simple().to_string();
    let mut journal = Journal { arriving: false, moves: moves.iter().enumerate().map(|(i, (o, n))| (format!("{tag}-{i}"), o.clone(), n.clone())).collect() };
    write_atomic(&holding.join(JOURNAL), &serde_json::to_vec(&journal)?)?;
    for &i in &order { std::fs::rename(root.join(&moves[i].0), holding.join(&journal.moves[i].0))?; }
    journal.arriving = true;
    write_atomic(&holding.join(JOURNAL), &serde_json::to_vec(&journal)?)?;
    order.sort_by_key(|&i| depth(&moves[i].1));
    for &i in &order { arrive(&holding.join(&journal.moves[i].0), &root.join(&moves[i].1))?; }
    let _ = std::fs::remove_file(holding.join(JOURNAL));
    let _ = std::fs::remove_dir(holding);
    Ok(())
}

/// A collection may rejoin a directory that holds only leftovers.
fn arrive(from: &Path, to: &Path) -> anyhow::Result<()> {
    if !to.is_dir() {
        if let Some(parent) = to.parent() { std::fs::create_dir_all(parent)?; }
        return Ok(std::fs::rename(from, to)?);
    }
    for e in std::fs::read_dir(from)?.flatten() {
        let dest = to.join(e.file_name());
        anyhow::ensure!(dest.symlink_metadata().is_err(), "cannot move into {}: {} is in the way (files are in {})", to.display(), dest.display(), from.display());
        std::fs::rename(e.path(), dest)?;
    }
    Ok(std::fs::remove_dir(from)?)
}

/// Finishes (or, before anything arrived, takes back) a move that was interrupted.
pub fn recover_moves(root: &Path) -> anyhow::Result<()> {
    let holding = root.join(HOLDING);
    if !holding.is_dir() { return Ok(()); }
    guard(root, &holding)?;
    let Ok(text) = read_in(root, &holding.join(JOURNAL)) else { let _ = std::fs::remove_dir(&holding); return Ok(()) };
    let journal: Journal = serde_json::from_slice(&text)?;
    let normal = |p: &Path| p.components().all(|c| matches!(c, std::path::Component::Normal(_)));
    let inside = |p: &Path| p.starts_with("collections") && p.components().count() > 1 && normal(p);
    let held = |name: &str| !name.is_empty() && Path::new(name).components().count() == 1 && normal(Path::new(name)) && std::fs::symlink_metadata(holding.join(name)).is_ok_and(|m| m.is_dir());
    let mut left: Vec<(PathBuf, PathBuf)> = journal.moves.into_iter()
        .filter(|(name, old, new)| inside(old) && inside(new) && held(name))
        .map(|(name, old, new)| (holding.join(name), if journal.arriving { new } else { old })).collect();
    left.sort_by_key(|(_, to)| to.components().count());
    for (from, to) in left {
        guard(root, &root.join(&to))?;
        arrive(&from, &root.join(to))?;
    }
    let _ = std::fs::remove_file(holding.join(JOURNAL));
    let _ = std::fs::remove_dir(holding);
    Ok(())
}
