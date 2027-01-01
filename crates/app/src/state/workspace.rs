//! The workspace on disk: opening (never converting without being asked), outside edits, save
//! conflicts, auto save and the update check.
use super::{AppState, Container, ContainerTab, RequestTab, Tab, TabKind, EnvTab};
use crate::views::reveal;
use tokio_util::sync::CancellationToken;
use packet_core::{store::{Change, Conflict, Problem, Store, Watch, Workspace}, *};
use eframe::egui;
use std::{collections::HashMap, path::{Path, PathBuf}};

/// The version of the other side of an open tab with unsaved edits.
pub enum Theirs {
    Request(Box<Request>),
    Container(Box<Container>),
    Environment(Box<Environment>),
    /// The folder or collection being edited was deleted; holds the collection as it was.
    Gone(Box<Collection>),
}

pub enum Clash {
    /// An open tab has unsaved edits and the item changed outside.
    Tab { tab: u64, collection: Option<Id>, theirs: Theirs },
    /// A save was refused. What is in memory is "mine"; the disk keeps the other version.
    Collection { id: Id, paths: Vec<PathBuf> },
    Environment { id: Id },
    Globals,
}

/// Unsaved work of one tab, taken across a reload of the same workspace.
pub enum Carried {
    Request { collection: Option<Id>, draft: Box<Request>, base: Option<Box<Request>> },
    Container { collection: Id, folder: Option<Id>, draft: Box<Container>, base: Box<Container> },
    Env { env: Option<Id>, draft: Box<Environment>, base: Box<Environment> },
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Choice { Mine, Theirs, Both }

#[derive(Clone, PartialEq)]
enum Draft { Request(Box<Request>), Container(Box<Container>), Env(Box<Environment>) }

#[derive(Default)]
pub struct Update {
    pub checking: bool,
    pub result: Option<Result<Option<packet_engine::updates::Release>, String>>,
    looked: Option<f64>,
}

#[derive(Default)]
pub struct Files {
    /// The workspace is in the old format and stays untouched.
    pub read_only: bool,
    /// Waiting for the user to choose between converting and read-only.
    pub ask_convert: bool,
    watch: Option<Watch>,
    pub clashes: Vec<Clash>,
    pub show_clash: bool,
    pub problems: Vec<Problem>,
    pub dismissed: Vec<Problem>,
    pub show_problems: bool,
    unreadable: Vec<Problem>,
    auto: HashMap<u64, (Draft, f64, bool)>,
    focused: bool,
    warned: bool,
    /// Files of an older Packet appeared while the workspace was open (a branch switch).
    pub old_layout: bool,
    /// Old files that could not be converted and were there from the start.
    leftover: Vec<PathBuf>,
    pub blocked: Blocked,
    /// Cancelled when this workspace is left; background work of the workspace listens to it.
    pub leaving: CancellationToken,
    pub update: Update,
}

/// What Git has left unresolved. Nothing here is reloaded, auto saved or overwritten.
#[derive(Default, Debug)]
pub struct Blocked { pub collections: Vec<Id>, /** one cannot even be identified */ pub all_collections: bool, pub environments: bool, pub globals: bool }

impl Blocked {
    pub fn collection(&self, id: &str) -> bool { self.all_collections || self.collections.iter().any(|c| c == id) }
    fn from(root: &Path, files: &[PathBuf]) -> Self {
        let mut b = Self::default();
        for f in files {
            let parts: Vec<_> = f.components().map(|c| c.as_os_str().to_string_lossy().into_owned()).collect();
            match parts.first().map(String::as_str) {
                Some("collections") if parts.len() > 2 => match file_id(&root.join("collections").join(&parts[1]).join("collection.yaml")) {
                    Some(id) => if !b.collections.contains(&id) { b.collections.push(id) },
                    None => b.all_collections = true,
                },
                Some("environments") => b.environments = true,
                Some("globals.json") => b.globals = true,
                _ => {}
            }
        }
        b
    }
}

fn has_markers(path: &Path) -> bool {
    std::fs::read_to_string(path).is_ok_and(|t| t.lines().any(|l| l.starts_with("<<<<<<< ")) && t.lines().any(|l| l.starts_with(">>>>>>> ")))
}

/// Workspace files with conflict markers, relative to it.
fn marked(root: &Path, rel: &Path, out: &mut Vec<PathBuf>) {
    let full = root.join(rel);
    if full.is_dir() {
        for e in std::fs::read_dir(full).into_iter().flatten().flatten() { marked(root, &rel.join(e.file_name()), out); }
    } else if has_markers(&full) { out.push(rel.to_owned()); }
}

fn old_files(root: &Path) -> Vec<PathBuf> {
    ["collections", "environments"].iter().flat_map(|d| std::fs::read_dir(root.join(d)).into_iter().flatten().flatten().map(|e| e.path()))
        .filter(|p| p.is_file() && p.extension().is_some_and(|x| x == "json") && !p.file_name().is_some_and(|n| n.to_string_lossy().starts_with('.')))
        .collect()
}

pub fn needs_conversion(root: &Path) -> bool { Store::needs_conversion(root) }

/// Opens a workspace folder. An old one is read without being changed until the user decides.
pub fn load(path: &Path) -> anyhow::Result<(Store, Workspace)> {
    let (store, mut ws) = if needs_conversion(path) { Store::open_read_only(path)? } else { Store::open(path)? };
    if ws.name.is_empty() || ws.name.contains(std::path::MAIN_SEPARATOR) { ws.name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(); }
    Ok((store, ws))
}

fn request_of(c: &Collection, id: &str) -> Option<Request> { match c.find(id) { Some(Item::Request(r)) => Some((**r).clone()), _ => None } }

fn fresh_ids(items: &mut [Item]) {
    for item in items {
        match item {
            Item::Request(r) => { r.id = new_id(); for e in &mut r.examples { e.id = new_id(); } }
            Item::Folder(f) => { f.id = new_id(); fresh_ids(&mut f.items); }
        }
    }
}

/// The id written inside a collection, folder or request file.
pub fn file_id(path: &Path) -> Option<String> {
    let v: serde_yaml_ng::Value = serde_yaml_ng::from_str(&std::fs::read_to_string(path).ok()?).ok()?;
    Some(v.get("id")?.as_str()?.to_owned())
}

/// Takes the other side's version of items whose files changed outside but were not in conflict.
fn merge_untouched(mine: &mut Collection, theirs: &Collection, ids: &[String]) {
    for id in ids {
        if *id == mine.id {
            let items = std::mem::take(&mut mine.items);
            *mine = Collection { items, ..theirs.clone() };
            continue;
        }
        match (mine.find_mut(id), theirs.find(id)) {
            (Some(Item::Request(m)), Some(Item::Request(t))) => **m = (**t).clone(),
            (Some(Item::Folder(m)), Some(Item::Folder(t))) => { let items = std::mem::take(&mut m.items); *m = Folder { items, ..t.clone() }; }
            _ => {}
        }
    }
}

impl AppState {
    /// Called once the workspace is in place.
    pub(super) fn attach_workspace(&mut self) {
        self.files.problems = self.store.problems();
        self.files.focused = true;
        if needs_conversion(&self.store.root) { self.files.read_only = true; self.files.ask_convert = true; return; }
        self.files.leftover = old_files(&self.store.root);
        self.scan_conflicts();
        if self.persist { self.start_watching(); }
    }

    /// Watching stops when this state is dropped, that is when the workspace closes.
    pub fn start_watching(&mut self) {
        if self.files.read_only { return; }
        let bg = self.bg.clone();
        match self.store.watch(move |_| bg.apply(|app| app.sync_outside())) {
            Ok(w) => self.files.watch = Some(w),
            Err(e) => self.toasts.error(format!("Edits made outside Packet will be noticed only when you return to the window: {e:#}")),
        }
    }

    fn refresh_problems(&mut self) {
        let mut list = self.store.problems();
        list.extend(self.files.unreadable.iter().cloned());
        self.files.problems = list;
    }

    /// Brings the model in line with files changed by someone else.
    pub fn sync_outside(&mut self) {
        if self.files.read_only { return; }
        // Reading the new layout now would make every collection disappear.
        let old = old_files(&self.store.root).iter().any(|p| !self.files.leftover.contains(p));
        if old != self.files.old_layout {
            self.files.old_layout = old;
            self.store.set_read_only(old);
            if !old { self.files.ask_convert = false; }
        }
        if old { return; }
        self.scan_conflicts();
        let changes = self.store.external_changes();
        if !changes.is_empty() { self.apply_changes(changes); }
    }

    /// Unmerged files according to Git; empty outside a repository.
    fn unmerged(&self) -> Vec<PathBuf> {
        let root = &self.store.root;
        if !root.ancestors().any(|d| d.join(".git").exists()) { return vec![]; }
        self.bg.handle.block_on(packet_engine::git::conflicts(root)).unwrap_or_default().into_iter().map(PathBuf::from).collect()
    }

    fn scan_conflicts(&mut self) {
        let root = &self.store.root;
        let mut files = self.unmerged();
        // Files with markers cannot be parsed, so they are among the problems or changes.
        let mut suspects: Vec<PathBuf> = self.store.problems().into_iter().map(|p| p.path).collect();
        suspects.extend(self.store.external_changes().into_iter().map(|c| c.path));
        suspects.push("globals.json".into());
        files.extend(suspects.into_iter().filter(|p| has_markers(&root.join(p))));
        self.files.blocked = Blocked::from(root, &files);
    }

    /// A fresh look, before something is overwritten: conflicted files where `clash` would write.
    fn conflicted(&self, clash: &Clash) -> bool {
        let root = &self.store.root;
        let tab = |id: u64| self.tabs.iter().find(|t| t.id == id).map(|t| &t.kind);
        let collection = |id: &str| reveal::locate(root, &id.to_string(), None).and_then(|p| p.strip_prefix(root).ok().map(Path::to_owned)).unwrap_or_else(|| "collections".into());
        let scope: PathBuf = match clash {
            Clash::Collection { id, .. } => collection(id),
            Clash::Environment { .. } => "environments".into(),
            Clash::Globals => "globals.json".into(),
            Clash::Tab { tab: t, .. } => match tab(*t) {
                Some(TabKind::Request(r)) => match &r.collection { Some(c) => collection(c), None => return false },
                Some(TabKind::Container(c)) => collection(&c.collection),
                Some(TabKind::Env(e)) => if e.env.is_some() { "environments".into() } else { "globals.json".into() },
                _ => return false,
            },
        };
        let mut found = vec![];
        marked(root, &scope, &mut found);
        !found.is_empty() || self.unmerged().iter().any(|p| p.starts_with(&scope))
    }

    /// Whether the item in this clash is waiting for Git (as last scanned).
    pub fn clash_blocked(&self, clash: &Clash) -> bool {
        let b = &self.files.blocked;
        match clash {
            Clash::Collection { id, .. } => b.collection(id),
            Clash::Environment { .. } => b.environments,
            Clash::Globals => b.globals,
            Clash::Tab { tab, .. } => self.tabs.iter().find(|t| t.id == *tab).is_some_and(|t| self.tab_blocked(t)),
        }
    }

    fn tab_blocked(&self, t: &Tab) -> bool {
        let b = &self.files.blocked;
        match &t.kind {
            TabKind::Request(r) => r.collection.as_deref().is_some_and(|c| b.collection(c)),
            TabKind::Container(c) => b.collection(&c.collection),
            TabKind::Env(e) => if e.env.is_some() { b.environments } else { b.globals },
            TabKind::Taken => false,
        }
    }

    fn apply_changes(&mut self, changes: Vec<Change>) {
        let (mut ids, mut envs, mut globals, mut dotenv) = (vec![], false, false, false);
        for c in changes {
            let name = c.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            if name == ".env" { dotenv = true; }
            else if c.path == Path::new("globals.json") { globals = true; }
            else if c.environment.is_some() || c.path.starts_with("environments") { envs = true; }
            else if let Some(id) = c.collection.or_else(|| {
                // A collection made outside: its id is in the file at the top of its folder.
                let top: PathBuf = c.path.components().take(2).collect();
                file_id(&self.store.root.join(top).join("collection.yaml"))
            }) && !ids.contains(&id) { ids.push(id); }
        }
        for id in ids {
            // A refused save or a Git conflict is waiting: what is loaded stays.
            if self.files.blocked.collection(&id) || self.files.clashes.iter().any(|c| matches!(c, Clash::Collection { id: x, .. } if *x == id)) { continue; }
            self.reload_one(&id);
        }
        if envs && !self.files.blocked.environments && !self.files.clashes.iter().any(|c| matches!(c, Clash::Environment { .. })) {
            let new = self.store.reload_environments();
            self.apply_environments(new);
        }
        // Reading a conflicted globals.json would move it aside as damaged.
        if globals && !self.files.blocked.globals && !self.files.clashes.iter().any(|c| matches!(c, Clash::Globals)) {
            match self.store.reload_globals() {
                Ok(new) => self.apply_globals(new),
                Err(e) => self.toasts.error(format!("Globals could not be read again: {e:#}")),
            }
        }
        if dotenv && let Ok((_, ws)) = Store::open_read_only(&self.store.root) {
            self.ws.dotenv = ws.dotenv;
            self.ws.collection_dotenv = ws.collection_dotenv;
        }
        self.refresh_problems();
    }

    fn reload_one(&mut self, id: &str) {
        match self.store.reload_collection(id) {
            Ok(new) => { self.files.unreadable.retain(|p| p.path != Path::new(id)); self.apply_collection(id, new) }
            Err(e) => {
                let p = Problem { path: id.into(), message: format!("changed outside and not loaded, the open copy is unchanged: {e:#}") };
                if !self.files.unreadable.contains(&p) { self.files.unreadable.retain(|x| x.path != p.path); self.files.unreadable.push(p); }
            }
        }
    }

    fn add_clash(&mut self, tab: u64, theirs: Theirs) {
        let collection = self.tabs.iter().find(|t| t.id == tab).and_then(|t| match &t.kind {
            TabKind::Request(r) => r.collection.clone(),
            TabKind::Container(c) => Some(c.collection.clone()),
            _ => None,
        });
        self.files.clashes.retain(|c| !matches!(c, Clash::Tab { tab: t, .. } if *t == tab));
        self.files.clashes.push(Clash::Tab { tab, collection, theirs });
        self.files.show_clash = true;
    }
    pub fn tab_clash(&self, id: u64) -> bool { self.files.clashes.iter().any(|c| matches!(c, Clash::Tab { tab, .. } if *tab == id)) }
    fn drop_clash(&mut self, id: u64) { self.files.clashes.retain(|c| !matches!(c, Clash::Tab { tab, .. } if *tab == id)); }

    /// Replaces one collection in memory and carries the change into its open tabs.
    fn apply_collection(&mut self, id: &str, new: Option<Collection>) {
        let at = self.ws.collections.iter().position(|c| c.id == id);
        let old = at.map(|i| self.ws.collections[i].clone());
        match (at, new) {
            (Some(i), Some(c)) => self.ws.collections[i] = c,
            (Some(i), None) => { self.ws.collections.remove(i); }
            (None, Some(c)) => {
                let i = self.ws.collections.partition_point(|x| x.name.to_lowercase() < c.name.to_lowercase());
                self.ws.collections.insert(i, c);
            }
            (None, None) => return,
        }
        self.refresh_saved_tabs(id, old);
        self.monitors_changed_outside();
    }

    /// Call after changing and saving a collection outside its open editors (spec sync, for one):
    /// clean tabs show the new version, edited ones ask which to keep.
    pub fn collection_changed(&mut self, id: &str) {
        let old = self.collection(id).cloned();
        self.refresh_saved_tabs(id, old);
    }

    fn refresh_saved_tabs(&mut self, id: &str, old: Option<Collection>) {
        let (mut clashes, mut close, mut orphaned) = (vec![], vec![], vec![]);
        let now = self.collection(id).cloned();
        let data: HashMap<Option<Id>, Option<Container>> = self.tabs.iter()
            .filter_map(|t| match &t.kind { TabKind::Container(c) if c.collection == id => Some((c.folder.clone(), self.container_data(id, c.folder.as_deref()))), _ => None }).collect();
        for t in &mut self.tabs {
            match &mut t.kind {
                TabKind::Request(r) if r.collection.as_deref() == Some(id) => {
                    let Some(saved) = r.saved.clone() else { continue };
                    match now.as_ref().and_then(|c| request_of(c, &r.draft.id)) {
                        None => {
                            r.collection = None;
                            r.saved = None;
                            orphaned.push((t.id, r.draft.name.clone()));
                        }
                        Some(theirs) if theirs == saved => {}
                        Some(theirs) if r.draft == saved || r.draft == theirs => { r.draft = theirs.clone(); r.saved = Some(theirs); }
                        Some(theirs) => clashes.push((t.id, Theirs::Request(Box::new(theirs)))),
                    }
                }
                TabKind::Container(c) if c.collection == id => match data.get(&c.folder).cloned().flatten() {
                    None if c.draft == c.saved => close.push(t.id),
                    None => if let Some(old) = &old { clashes.push((t.id, Theirs::Gone(Box::new(old.clone())))) },
                    Some(d) if d == c.saved => {}
                    Some(d) if c.draft == c.saved || c.draft == d => { c.draft = d.clone(); c.saved = d; }
                    Some(d) => clashes.push((t.id, Theirs::Container(Box::new(d)))),
                },
                _ => {}
            }
        }
        for (tab, name) in orphaned {
            self.drop_clash(tab);
            self.toasts.info(format!("“{name}” was deleted outside Packet. Its tab is kept as unsaved."));
        }
        for tab in close { self.close_tab(tab, true); }
        for (tab, theirs) in clashes { self.add_clash(tab, theirs); }
    }

    fn apply_environments(&mut self, new: Vec<Environment>) {
        let old = std::mem::replace(&mut self.ws.environments, new);
        let (mut clashes, mut gone) = (vec![], vec![]);
        for t in &mut self.tabs {
            let TabKind::Env(e) = &mut t.kind else { continue };
            let Some(id) = &e.env else { continue };
            match self.ws.environments.iter().find(|x| &x.id == id) {
                Some(x) if *x == e.saved => {}
                Some(x) if e.draft == e.saved || e.draft == *x => { e.draft = x.clone(); e.saved = x.clone(); }
                Some(x) => clashes.push((t.id, Theirs::Environment(Box::new(x.clone())))),
                None if old.iter().any(|x| &x.id == id) => {
                    e.saved = Environment::default();
                    gone.push((t.id, e.draft.name.clone()));
                }
                None => {}
            }
        }
        for (tab, name) in gone {
            self.drop_clash(tab);
            self.toasts.info(format!("“{name}” was deleted outside Packet. Its tab is kept as unsaved."));
        }
        for (tab, theirs) in clashes { self.add_clash(tab, theirs); }
        self.monitors_changed_outside();
    }

    fn apply_globals(&mut self, new: Vec<Variable>) {
        self.ws.globals = new.clone();
        let mut clash = None;
        for t in &mut self.tabs {
            let TabKind::Env(e) = &mut t.kind else { continue };
            if e.env.is_some() || e.saved.variables == new { continue; }
            let mut theirs = e.saved.clone();
            theirs.variables = new.clone();
            if e.draft == e.saved || e.draft.variables == new { e.draft = theirs.clone(); e.saved = theirs; }
            else { clash = Some((t.id, theirs)); }
        }
        if let Some((tab, theirs)) = clash { self.add_clash(tab, Theirs::Environment(Box::new(theirs))); }
        self.monitors_changed_outside();
    }

    /// Brings back what was just taken out of the trash.
    pub fn load_restored(&mut self, kind: &str, id: &str) {
        if kind == "environment" {
            let new = self.store.reload_environments();
            self.apply_environments(new);
        } else { self.reload_one(id); }
    }

    // --- saving ---

    pub fn refuse_read_only(&mut self) -> bool {
        if self.files.old_layout {
            self.toasts.error("Not saved: the folder now holds files of an older Packet. Switch back to your branch, or convert.");
            return true;
        }
        if self.files.read_only && !self.files.warned {
            self.files.warned = true;
            self.toasts.error("Not saved: this workspace is open read-only. Convert it to save changes.");
        }
        self.files.read_only
    }

    pub fn try_save_collection(&mut self, id: &str) -> bool {
        if self.refuse_read_only() { return false; }
        if self.would_write_undecided(id) {
            // Memory goes back to what is on disk; the edited tabs still hold their own text.
            self.reload_one(id);
            self.refuse_undecided();
            return false;
        }
        let Some(c) = self.ws.collections.iter().find(|c| c.id == id) else { return false };
        match self.store.save_collection(c) {
            Ok(()) => { self.monitors_saved_here(); true },
            Err(e) => {
                match e.downcast_ref::<Conflict>() {
                    Some(x) => {
                        // Kept on disk too, so that quitting before deciding loses nothing.
                        if let Err(e) = self.store.save_version(c, "My unsaved changes") { self.toasts.error(format!("Could not keep a copy of your changes: {e:#}")); }
                        let paths = x.paths.clone();
                        self.files.clashes.retain(|c| !matches!(c, Clash::Collection { id: x, .. } if x == id));
                        self.files.clashes.insert(0, Clash::Collection { id: id.into(), paths });
                        self.files.show_clash = true;
                    }
                    None => { self.refresh_problems(); self.toasts.error(format!("Collection not saved: {e:#}")) }
                }
                false
            }
        }
    }

    pub fn refuse_undecided(&mut self) {
        self.files.show_clash = true;
        self.toasts.error("Not saved: this was changed outside Packet. Decide which version to keep first.");
    }

    /// Whether writing the collection would replace an outside change that still waits for a decision.
    fn would_write_undecided(&self, id: &str) -> bool {
        self.files.clashes.iter().any(|c| match c {
            Clash::Tab { collection: Some(c), theirs: Theirs::Request(t), .. } if c == id => self.collection(id).and_then(|c| request_of(c, &t.id)).as_ref() != Some(&**t),
            Clash::Tab { tab, collection: Some(c), theirs: Theirs::Container(t) } if c == id => self.tabs.iter().find(|x| x.id == *tab)
                .and_then(|x| match &x.kind { TabKind::Container(k) => self.container_data(id, k.folder.as_deref()), _ => None }).is_some_and(|now| now != **t),
            _ => false,
        })
    }

    pub fn try_save_environment(&mut self, id: &str) -> bool {
        if self.refuse_read_only() { return false; }
        let held = self.files.clashes.iter().find_map(|c| match c { Clash::Tab { theirs: Theirs::Environment(t), .. } if t.id == id => Some((**t).clone()), _ => None });
        if let Some(theirs) = held && let Some(e) = self.ws.environments.iter_mut().find(|e| e.id == id) && *e != theirs {
            *e = theirs;
            self.refuse_undecided();
            return false;
        }
        let Some(env) = self.ws.environments.iter().find(|c| c.id == id) else { return false };
        match self.store.save_environment(env) {
            Ok(()) => { self.monitors_saved_here(); true },
            Err(e) => {
                if e.downcast_ref::<Conflict>().is_some() {
                    self.files.clashes.retain(|c| !matches!(c, Clash::Environment { id: x } if x == id));
                    self.files.clashes.insert(0, Clash::Environment { id: id.into() });
                    self.files.show_clash = true;
                } else { self.refresh_problems(); self.toasts.error(format!("Environment not saved: {e:#}")); }
                false
            }
        }
    }

    pub fn try_save_misc(&mut self) -> bool {
        if self.refuse_read_only() { return false; }
        // Cookies and the like are still written, with the globals as they are on disk.
        let held = self.files.clashes.iter().find_map(|c| match c { Clash::Tab { theirs: Theirs::Environment(t), .. } if t.id == "globals" => Some(t.variables.clone()), _ => None });
        if let Some(theirs) = held && self.ws.globals != theirs {
            self.ws.globals = theirs;
            self.refuse_undecided();
        }
        match self.store.save_misc(&self.ws) {
            Ok(()) => { self.monitors_saved_here(); true },
            Err(e) => {
                if e.downcast_ref::<Conflict>().is_some() {
                    if !self.files.clashes.iter().any(|c| matches!(c, Clash::Globals)) { self.files.clashes.insert(0, Clash::Globals); }
                    self.files.show_clash = true;
                } else {
                    self.refresh_problems();
                    // Seen before or not, it now costs the user a change.
                    self.files.dismissed.retain(|p| p.path != Path::new("workspace.json"));
                    self.toasts.error(format!("Workspace not saved: {e:#}"));
                }
                false
            }
        }
    }

    // --- decisions ---

    /// Carries out the choice for the clash at `index`.
    pub fn resolve_clash(&mut self, index: usize, choice: Choice) {
        if index >= self.files.clashes.len() || self.refuse_read_only() { return; }
        if self.conflicted(&self.files.clashes[index]) {
            self.scan_conflicts();
            return self.toasts.error("Nothing written: Git has unresolved conflicts here. Resolve them on the Git page first.");
        }
        match self.files.clashes.remove(index) {
            Clash::Tab { tab, theirs, .. } => self.resolve_tab(tab, theirs, choice),
            Clash::Collection { id, paths } => self.resolve_collection(&id, &paths, choice),
            Clash::Environment { id } => {
                let Some(mut mine) = self.ws.environments.iter().find(|e| e.id == id).cloned() else { return };
                if choice == Choice::Mine {
                    if let Err(e) = self.store.save_environment_force(&mine) { self.toasts.error(format!("Environment not saved: {e:#}")); }
                    return;
                }
                let new = self.store.reload_environments();
                self.apply_environments(new);
                if choice == Choice::Both {
                    mine.id = new_id();
                    mine.name = format!("{} (my copy)", mine.name);
                    let (id, copy) = (mine.id.clone(), mine.name.clone());
                    self.ws.environments.push(mine);
                    if self.try_save_environment(&id) { self.toasts.success(format!("Your version was saved as “{copy}”")); }
                }
            }
            Clash::Globals => {
                let mine = self.ws.globals.clone();
                if choice == Choice::Mine {
                    if let Err(e) = self.store.save_misc_force(&self.ws) { self.toasts.error(format!("Globals not saved: {e:#}")); }
                    return;
                }
                match self.store.reload_globals() { Ok(new) => self.apply_globals(new), Err(e) => return self.toasts.error(format!("Globals could not be read: {e:#}")) }
                if choice == Choice::Both {
                    let env = Environment { name: "Globals (my copy)".into(), variables: mine, ..Default::default() };
                    let id = env.id.clone();
                    self.ws.environments.push(env);
                    if self.try_save_environment(&id) { self.toasts.success("Your globals were saved as the environment “Globals (my copy)”"); }
                }
            }
        }
        if self.files.clashes.is_empty() { self.files.show_clash = false; }
        // Changes held back while the decision was open.
        self.sync_outside();
    }

    fn resolve_collection(&mut self, id: &str, paths: &[PathBuf], choice: Choice) {
        let Some(mut mine) = self.collection(id).cloned() else { return };
        let disk = Store::open_read_only(&self.store.root).ok().and_then(|(_, ws)| ws.collections.into_iter().find(|c| c.id == id));
        if choice == Choice::Mine {
            if let Some(theirs) = &disk {
                if let Err(e) = self.store.save_version(theirs, "Replaced by my changes") { return self.toasts.error(format!("Nothing saved, the other version could not be kept: {e:#}")); }
                let ids: Vec<String> = self.store.external_changes().into_iter()
                    .filter(|c| c.collection.as_deref() == Some(id) && !paths.iter().any(|p| p.ends_with(&c.path)))
                    .filter_map(|c| file_id(&self.store.root.join(&c.path))).collect();
                merge_untouched(&mut mine, theirs, &ids);
            }
            match self.store.save_collection_force(&mine) {
                Ok(()) => {
                    // Before reading back: what came from outside with it must not count as the user's.
                    self.monitors_saved_here();
                    self.reload_one(id);
                    self.toasts.success("Saved. The other version is kept under Versions.");
                }
                Err(e) => self.toasts.error(format!("Collection not saved: {e:#}")),
            }
            return;
        }
        if choice == Choice::Both {
            let mut copy = mine.clone();
            copy.id = new_id();
            copy.name = format!("{} (my copy)", mine.name);
            fresh_ids(&mut copy.items);
            if let Err(e) = self.store.save_collection(&copy) { return self.toasts.error(format!("Your copy could not be saved, nothing changed: {e:#}")); }
            self.ui.expanded.insert(copy.id.clone());
            self.toasts.success(format!("Your version was saved as “{}”", copy.name));
            self.ws.collections.push(copy);
        }
        self.reload_one(id);
    }

    fn resolve_tab(&mut self, id: u64, theirs: Theirs, choice: Choice) {
        let Some(i) = self.tab_index(id) else { return };
        if choice == Choice::Mine {
            // The other version stays recoverable before it is replaced.
            let collection = match &self.tabs[i].kind { TabKind::Request(r) => r.collection.clone(), TabKind::Container(c) => Some(c.collection.clone()), _ => None };
            if let Some(c) = collection.and_then(|c| self.collection(&c)) && let Err(e) = self.store.save_version(c, "Replaced by my changes") {
                self.toasts.error(format!("Nothing saved, the other version could not be kept: {e:#}"));
                return self.add_clash(id, theirs);
            }
        }
        match (&mut self.tabs[i].kind, theirs) {
            (TabKind::Request(r), Theirs::Request(t)) => {
                let mine = r.draft.clone();
                r.saved = Some((*t).clone());
                if choice == Choice::Mine { self.save_tab(i, None); return; }
                r.draft = *t;
                let mut copy = RequestTab::new(mine);
                copy.draft.id = new_id();
                copy.draft.name = format!("{} (my copy)", copy.draft.name);
                let copy = Tab { id: self.next_tab_id, preview: false, kind: TabKind::Request(Box::new(copy)) };
                self.next_tab_id += 1;
                // "Load theirs" parks the edits with the closed tabs, so they can be reopened.
                if choice == Choice::Both { self.tabs.push(copy); self.activate(self.tabs.len() - 1); }
                else { self.closed.push(copy); }
            }
            (TabKind::Container(c), Theirs::Container(t)) => {
                let (mine, collection, folder) = (c.draft.clone(), c.collection.clone(), c.folder.clone());
                c.saved = (*t).clone();
                if choice == Choice::Mine { self.save_tab(i, None); return; }
                c.draft = *t;
                if choice == Choice::Both { self.copy_container(&collection, folder.as_deref(), mine); }
            }
            (TabKind::Container(c), Theirs::Gone(old)) => {
                if choice == Choice::Theirs { return self.close_tab(id, true); }
                let (collection, folder) = (c.collection.clone(), c.folder.clone());
                match (self.collection_mut(&collection), folder.as_deref().and_then(|f| old.find(f))) {
                    (Some(col), Some(item)) => col.items.push(item.clone()),
                    _ => self.ws.collections.push(*old),
                }
                self.save_tab(i, None);
            }
            (TabKind::Env(e), Theirs::Environment(t)) => {
                let mine = e.draft.clone();
                e.saved = (*t).clone();
                if choice == Choice::Mine { self.save_tab(i, None); return; }
                e.draft = *t;
                if choice == Choice::Both {
                    let copy = Environment { id: new_id(), name: format!("{} (my copy)", mine.name), ..mine };
                    self.push_tab(TabKind::Env(Box::new(EnvTab { env: Some(copy.id.clone()), draft: copy, saved: Environment::default() })), false);
                }
            }
            _ => {}
        }
    }

    /// An empty folder or collection that holds my settings.
    fn copy_container(&mut self, collection: &str, folder: Option<&str>, d: Container) {
        let name = format!("{} (my copy)", d.name);
        match folder {
            None => {
                let c = Collection { name, docs: d.docs, auth: d.auth, scripts: d.scripts, settings: d.settings, variables: d.variables, ..Default::default() };
                let id = c.id.clone();
                self.ws.collections.push(c);
                if self.try_save_collection(&id) { self.open_container(&id, None, true); }
            }
            Some(_) => {
                let f = Folder { name, docs: d.docs, auth: d.auth, scripts: d.scripts, settings: d.settings, ..Default::default() };
                let id = f.id.clone();
                let Some(c) = self.collection_mut(collection) else { return };
                c.items.push(Item::Folder(f));
                if self.try_save_collection(collection) { self.open_container(collection, Some(&id), true); }
            }
        }
    }

    // --- leaving a workspace ---

    /// Stops everything that belongs to this workspace. Results of work already under way go to this
    /// state's own channel and are dropped with it.
    pub fn shutdown(&mut self) {
        std::mem::take(&mut self.files.leaving).cancel();
        self.files.watch = None;
        self.monitors.stop_all();
        self.mocks.stop_all();
        self.runner.stop();
        self.performance.stop();
        self.capture.proxy.stop();
        self.capture.hooks.stop();
        for t in self.tabs.iter_mut().chain(self.closed.iter_mut()) {
            if let TabKind::Request(r) = &mut t.kind { r.cancel_now(); }
        }
        // Dropping these closes stream sessions, cancels AI work and stops data queries.
        self.stream = Default::default();
        self.ai = Default::default();
        self.data = Default::default();
    }

    /// Editors whose text would be gone after leaving: request drafts come back with the workspace,
    /// except where nothing can be written.
    pub fn unsaved_editors(&self) -> Vec<String> {
        let kept = !self.files.read_only && !self.files.old_layout;
        self.tabs.iter().filter(|t| t.dirty() && !(kept && matches!(t.kind, TabKind::Request(_)))).map(Tab::title).collect()
    }

    pub fn carry_drafts(&self) -> Vec<Carried> {
        self.tabs.iter().filter(|t| t.dirty()).filter_map(|t| Some(match &t.kind {
            TabKind::Request(r) => Carried::Request { collection: r.collection.clone(), draft: Box::new(r.draft.clone()), base: r.saved.clone().map(Box::new) },
            TabKind::Container(c) => Carried::Container { collection: c.collection.clone(), folder: c.folder.clone(), draft: Box::new(c.draft.clone()), base: Box::new(c.saved.clone()) },
            TabKind::Env(e) => Carried::Env { env: e.env.clone(), draft: Box::new(e.draft.clone()), base: Box::new(e.saved.clone()) },
            TabKind::Taken => return None,
        })).collect()
    }

    /// Puts carried work back into the freshly loaded workspace. Where the item differs from what the
    /// edit started from, the usual choice is offered.
    pub fn place_drafts(&mut self, drafts: Vec<Carried>) {
        for d in drafts {
            match d {
                Carried::Request { collection, draft, base } => {
                    let now = collection.as_deref().filter(|_| base.is_some()).and_then(|c| request_of(self.collection(c)?, &draft.id));
                    let open = self.tabs.iter().find(|t| matches!(&t.kind, TabKind::Request(r) if r.draft.id == draft.id)).map(|t| t.id);
                    let id = open.unwrap_or_else(|| self.new_request((*draft).clone()));
                    let Some(r) = self.request_tab_mut(id) else { continue };
                    r.draft = (*draft).clone();
                    r.collection = if now.is_some() || base.is_none() { collection } else { None };
                    r.saved = now.clone();
                    if let (Some(now), Some(base)) = (now, base) && now != *base && now != *draft {
                        r.saved = Some(*base);
                        self.add_clash(id, Theirs::Request(Box::new(now)));
                    }
                }
                Carried::Container { collection, folder, draft, base } => {
                    let now = self.container_data(&collection, folder.as_deref());
                    self.open_container(&collection, folder.as_deref(), true);
                    let found = self.tabs.iter().find(|t| matches!(&t.kind, TabKind::Container(c) if c.collection == collection && c.folder == folder)).map(|t| t.id);
                    let gone = found.is_none();
                    let id = found.unwrap_or_else(|| self.push_tab(TabKind::Container(Box::new(ContainerTab { collection: collection.clone(), folder: folder.clone(), draft: (*base).clone(), saved: (*base).clone(), section: Default::default() })), false));
                    let Some(TabKind::Container(c)) = self.tabs.iter_mut().find(|t| t.id == id).map(|t| &mut t.kind) else { continue };
                    c.draft = (*draft).clone();
                    match now {
                        Some(now) if now != *base && now != *draft => { c.saved = (*base).clone(); self.add_clash(id, Theirs::Container(Box::new(now))); }
                        Some(now) => c.saved = now,
                        None if gone => {
                            let old = Collection { id: collection, name: base.name.clone(), ..Default::default() };
                            self.add_clash(id, Theirs::Gone(Box::new(old)));
                        }
                        None => {}
                    }
                }
                Carried::Env { env, draft, base } => {
                    self.open_env(env.as_deref(), true);
                    let found = self.tabs.iter().find(|t| matches!(&t.kind, TabKind::Env(e) if e.env == env)).map(|t| t.id);
                    let id = found.unwrap_or_else(|| self.push_tab(TabKind::Env(Box::new(EnvTab { env: env.clone(), draft: (*draft).clone(), saved: Environment::default() })), false));
                    let Some(TabKind::Env(e)) = self.tabs.iter_mut().find(|t| t.id == id).map(|t| &mut t.kind) else { continue };
                    e.draft = (*draft).clone();
                    if found.is_some() && e.saved != *base && e.saved != *draft {
                        let now = std::mem::replace(&mut e.saved, *base);
                        self.add_clash(id, Theirs::Environment(Box::new(now)));
                    }
                }
            }
        }
    }

    // --- auto save, focus and updates; once per frame ---

    pub fn tick_workspace(&mut self, ctx: &egui::Context) {
        let focused = ctx.input(|i| i.focused);
        // Screenshot and test runs keep the state they set up.
        if focused && !self.files.focused && self.persist { self.sync_outside(); }
        self.files.focused = focused;
        self.auto_save(ctx);
        self.scheduled_update_check(ctx.input(|i| i.time));
    }

    fn savable(&self, t: &Tab) -> Option<Draft> {
        if !t.dirty() || self.tab_clash(t.id) || self.tab_blocked(t) { return None; }
        let blocked = |id: &str| self.files.clashes.iter().any(|c| matches!(c, Clash::Collection { id: x, .. } if x == id));
        match &t.kind {
            // Drafts that were never saved have no destination.
            TabKind::Request(r) => {
                let c = r.collection.as_deref().filter(|c| r.saved.is_some() && !blocked(c))?;
                self.collection(c)?.find(&r.draft.id)?;
                Some(Draft::Request(Box::new(r.draft.clone())))
            }
            TabKind::Container(c) => (!blocked(&c.collection)).then(|| Draft::Container(Box::new(c.draft.clone()))),
            TabKind::Env(e) => match &e.env {
                None => (!self.files.clashes.iter().any(|c| matches!(c, Clash::Globals))).then(|| Draft::Env(Box::new(e.draft.clone()))),
                Some(id) => (self.ws.environments.iter().any(|x| &x.id == id) && !self.files.clashes.iter().any(|c| matches!(c, Clash::Environment { id: x } if x == id))).then(|| Draft::Env(Box::new(e.draft.clone()))),
            },
            TabKind::Taken => None,
        }
    }

    fn auto_save(&mut self, ctx: &egui::Context) {
        if !self.settings.auto_save || self.files.read_only || self.files.old_layout { self.files.auto.clear(); return; }
        let now = ctx.input(|i| i.time);
        let delay = self.settings.auto_save_ms.clamp(100, 600_000) as f64 / 1000.0;
        let waiting: Vec<(u64, Draft)> = self.tabs.iter().filter_map(|t| Some((t.id, self.savable(t)?))).collect();
        self.files.auto.retain(|id, _| waiting.iter().any(|w| w.0 == *id));
        for (id, draft) in waiting {
            let entry = self.files.auto.entry(id).or_insert_with(|| (draft.clone(), now, false));
            if entry.0 != draft { *entry = (draft, now, false); }
            let (since, failed) = (entry.1, entry.2);
            if failed { continue; }
            if now - since < delay || self.dialog.is_some() || self.confirm.is_some() {
                ctx.request_repaint_after(std::time::Duration::from_secs_f64((delay - (now - since)).max(0.1)));
                continue;
            }
            let Some(i) = self.tab_index(id) else { continue };
            let preview = self.tabs[i].preview;
            // A failure is not retried until the text changes again.
            if !self.save_tab(i, None) && let Some(e) = self.files.auto.get_mut(&id) { e.2 = true; }
            if let Some(t) = self.tabs.get_mut(i) { t.preview = preview; }
        }
    }

    /// Saves every tab that has somewhere to go.
    pub fn save_all(&mut self) {
        self.sync_outside();
        let (mut saved, mut unsaved, mut blocked) = (0, 0, 0);
        for id in self.tabs.iter().filter(|t| t.dirty()).map(|t| t.id).collect::<Vec<_>>() {
            let Some(i) = self.tab_index(id) else { continue };
            let new_request = matches!(&self.tabs[i].kind, TabKind::Request(r) if r.saved.is_none() || r.collection.as_deref().and_then(|c| self.collection(c)).is_none_or(|c| c.find(&r.draft.id).is_none()));
            if self.tab_blocked(&self.tabs[i]) { blocked += 1; }
            else if new_request { unsaved += 1; }
            else if self.save_tab(i, None) { saved += 1; }
        }
        let mut rest = if unsaved > 0 { format!(". {unsaved} new request(s) still need Save as.") } else { String::new() };
        if blocked > 0 { rest.push_str(&format!(". {blocked} tab(s) wait for Git conflicts to be resolved.")); }
        if saved > 0 { self.toasts.success(format!("Saved {saved} tab(s){rest}")); }
        else if unsaved > 0 || blocked > 0 { self.toasts.info(format!("Nothing saved{rest}")); }
    }

    pub fn move_tab(&mut self, by: isize) {
        let to = self.active as isize + by;
        if to < 0 || to as usize >= self.tabs.len() { return; }
        self.tabs.swap(self.active, to as usize);
        self.active = to as usize;
    }

    fn scheduled_update_check(&mut self, time: f64) {
        if !self.persist || !self.settings.check_updates || self.files.update.checking { return; }
        // The clock file is looked at once in ten minutes, not every frame.
        if self.files.update.looked.is_some_and(|t| time - t < 600.0) { return; }
        self.files.update.looked = Some(time);
        let stamp = Store::app_dir().join("update_checked");
        let now = chrono::Utc::now().timestamp();
        if !update_due(std::fs::read_to_string(&stamp).ok().as_deref(), now) { return; }
        // Written first: a failed check also counts, so there is one attempt a day.
        if packet_core::store::write_atomic(&stamp, now.to_string().as_bytes()).is_err() { return; }
        self.check_updates();
    }

    pub fn check_updates(&mut self) { self.check_updates_at(packet_engine::updates::API.to_string()) }

    pub fn check_updates_at(&mut self, api: String) {
        self.files.update.checking = true;
        let engine = self.engine.clone();
        self.bg.spawn(async move { packet_engine::updates::check_at(&engine, &api, env!("CARGO_PKG_VERSION")).await.map_err(|e| format!("{e:#}")) },
            |app, r| { app.files.update.checking = false; app.files.update.result = Some(r); });
    }
}

pub fn update_due(last: Option<&str>, now: i64) -> bool {
    last.and_then(|s| s.trim().parse::<i64>().ok()).is_none_or(|t| now - t >= 86_400 || t > now)
}
