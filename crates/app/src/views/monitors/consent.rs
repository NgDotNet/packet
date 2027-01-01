//! What this computer has agreed to run by itself. Workspace folders are shared (git, ZIP, copies), so
//! neither a monitor nor a timed specification check starts because the folder says so. The agreement is kept
//! in the app data folder, by folder, as hashes of everything that would run. Saving inside Packet renews it
//! for what was agreed to before; a change that arrives any other way asks again.
use super::State;
use crate::state::AppState;
use packet_core::{store::{Store, write_atomic}, *};
use packet_engine::monitor::Monitor;
use std::{collections::{BTreeMap, BTreeSet}, path::PathBuf};

const FILE: &str = "consent.json";

/// Hash of each named piece a monitor runs; the key ends in the name shown to the user.
pub type Parts = BTreeMap<String, String>;

#[derive(Default, Clone, serde::Serialize, serde::Deserialize)]
#[serde(default)]
struct Entry { specs: BTreeSet<String>, monitors: BTreeMap<Id, Parts>, /** paused items already announced */ noticed: BTreeSet<String> }

#[derive(Default)]
pub struct Consent { root: Option<PathBuf>, file: PathBuf, key: String, entry: Entry }

impl Consent {
    /// Loads the agreements of the open workspace.
    pub fn follow(&mut self, app: &AppState) {
        if self.root.as_deref() == Some(app.store.root.as_path()) { return; }
        let root = app.store.root.clone();
        // Demo and test states without persistence stay inside their own folder.
        self.file = if app.persist { Store::app_dir() } else { root.clone() }.join(FILE);
        self.key = root.canonicalize().unwrap_or_else(|_| root.clone()).display().to_string();
        self.entry = self.read().remove(&self.key).unwrap_or_default();
        self.root = Some(root);
    }

    fn read(&self) -> BTreeMap<String, Entry> { std::fs::read(&self.file).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default() }

    fn write(&self, app: &mut AppState) {
        let mut all = self.read();
        all.insert(self.key.clone(), self.entry.clone());
        let result = serde_json::to_vec_pretty(&all).map_err(anyhow::Error::from).and_then(|b| write_atomic(&self.file, &b));
        if let Err(e) = result { app.toasts.error(format!("The choice was not saved and will be asked again: {e:#}")); }
    }

    pub fn allows(&self, spec: &str) -> bool { self.entry.specs.contains(spec) }
    pub fn allows_monitor(&self, id: &str, parts: &Parts) -> bool { self.entry.monitors.get(id) == Some(parts) }

    pub fn agree(&mut self, app: &mut AppState, spec: String) {
        self.follow(app);
        if self.entry.specs.insert(spec) { self.write(app); }
    }

    pub fn agree_monitor(&mut self, app: &mut AppState, id: &str, parts: Parts) {
        self.follow(app);
        if self.allows_monitor(id, &parts) { return; }
        self.entry.monitors.insert(id.to_owned(), parts);
        self.write(app);
    }

    /// Names of what differs from the agreed version; `None` if this monitor was never agreed to here.
    pub fn changed(&self, id: &str, now: &Parts) -> Option<Vec<String>> {
        let then = self.entry.monitors.get(id)?;
        let keys: BTreeSet<&String> = then.keys().chain(now.keys()).filter(|k| then.get(*k) != now.get(*k)).collect();
        let mut names: Vec<String> = keys.into_iter().map(|k| k.rsplit('\u{1f}').next().unwrap_or(k).to_owned()).collect();
        names.dedup();
        Some(names)
    }

    /// True when one of the paused items has not been announced yet.
    pub fn announce(&mut self, app: &mut AppState, paused: &[String]) -> bool {
        let before = self.entry.noticed.len();
        self.entry.noticed.extend(paused.iter().cloned());
        let new = self.entry.noticed.len() > before;
        if new { self.write(app); }
        new
    }
}

/// `scheme://host:port` of an address, or whatever stands before its path.
fn origin(url: &str) -> String {
    let (scheme, rest) = url.split_once("://").unwrap_or(("", url));
    let host = rest.split(['/', '?', '#']).next().unwrap_or_default();
    if scheme.is_empty() { host.to_owned() } else { format!("{scheme}://{host}") }
}

/// The places the monitor's requests go to with its environment.
pub fn targets(app: &AppState, m: &Monitor) -> BTreeSet<String> {
    let Some(c) = app.collection(&m.collection) else { return Default::default() };
    let mut scopes = packet_engine::scopes_for(&app.ws, Some(c));
    let mut environment = m.environment.as_ref().map(|id| vars::to_map(&effective_variables(&app.ws.environments, id))).unwrap_or_default();
    if let Some(id) = app.ws.collection_envs.get(&c.id) { environment.extend(vars::to_map(&effective_variables(&c.environments, id))); }
    scopes.environment = environment;
    let mut out = BTreeSet::new();
    c.walk(&mut |_, i| if let Item::Request(r) = i { out.insert(origin(&scopes.resolve(&r.url))); });
    out
}

/// The shared side of variables: current values and secrets change on their own and stay out.
fn settled(v: &mut [Variable]) {
    for v in v {
        if v.secret { v.initial.clear(); v.value.clear(); }
        else if !v.initial.is_empty() { v.value.clear(); }
    }
}

fn no_token(a: &mut Auth) { if let Auth::OAuth2 { config } = a { config.token = Default::default(); } }

/// Everything a run of the monitor uses, piece by piece.
pub fn parts(app: &AppState, m: &Monitor) -> Parts {
    let mut out = Parts::new();
    let mut add = |key: String, value: serde_json::Result<String>| { out.insert(key, packet_convert::sync::hash(&value.unwrap_or_default())); };
    let definition = Monitor { name: String::new(), enabled: false, history: vec![], ..m.clone() };
    add("schedule".into(), serde_json::to_string(&definition));
    add("target hosts".into(), serde_json::to_string(&targets(app, m)));
    let mut environment = m.environment.as_ref().map(|id| effective_variables(&app.ws.environments, id)).unwrap_or_default();
    settled(&mut environment);
    add("environment variables".into(), serde_json::to_string(&environment));
    let mut globals = app.ws.globals.clone();
    settled(&mut globals);
    add("global variables".into(), serde_json::to_string(&globals));
    let Some(c) = app.collection(&m.collection) else { return out };

    let mut own = Collection { items: vec![], name: String::new(), docs: String::new(), spec: None, tags: vec![], ..c.clone() };
    settled(&mut own.variables);
    for e in &mut own.environments { settled(&mut e.variables); }
    no_token(&mut own.auth);
    add("collection scripts and settings".into(), serde_json::to_string(&own));
    let mut order = vec![];
    c.walk(&mut |_, item| {
        order.push(item.id().to_owned());
        match item {
            Item::Folder(f) => {
                let mut f = Folder { items: vec![], docs: String::new(), tags: vec![], ..f.clone() };
                settled(&mut f.variables);
                no_token(&mut f.auth);
                add(format!("{}\u{1f}folder \u{201c}{}\u{201d}", f.id, f.name), serde_json::to_string(&f));
            }
            Item::Request(r) => {
                let mut r = Request { docs: String::new(), examples: vec![], tags: vec![], ..(**r).clone() };
                settled(&mut r.variables);
                no_token(&mut r.auth);
                add(format!("{}\u{1f}request \u{201c}{}\u{201d}", r.id, r.name), serde_json::to_string(&r));
            }
        }
    });
    add("order of requests".into(), serde_json::to_string(&order));
    // Code and data the scripts can pull in from the folder.
    let text = serde_json::to_string(c).unwrap_or_default();
    if text.contains("require") { add("script packages".into(), serde_json::to_string(&app.engine.packages.iter().collect::<BTreeMap<_, _>>())); }
    if text.contains("datasets") { add("data sources".into(), serde_json::to_string(&*app.engine.datasets)); }
    out
}

pub fn spec_key(collection: &str, link: &SpecLink) -> String {
    format!("spec:{collection}:{}", packet_convert::sync::hash(&format!("{}\n{}", link.poll_minutes, link.source)))
}

impl State {
    fn approved(&self, app: &AppState, m: &Monitor) -> bool { self.consent.allows_monitor(&m.id, &parts(app, m)) }

    /// Notes which monitors still are what was agreed to. Only these are renewed by saves made here.
    pub fn revalidate(&mut self, app: &AppState) {
        self.trusted = self.monitors.iter().filter(|m| self.approved(app, m)).map(|m| m.id.clone()).collect();
    }

    /// The user changed something inside Packet and it was saved.
    pub fn saved_here(&mut self, app: &mut AppState) {
        for m in self.monitors.iter().filter(|m| self.trusted.contains(&m.id)) {
            let now = parts(app, m);
            self.consent.agree_monitor(app, &m.id, now);
        }
    }

    /// The user said yes to this monitor as it is now.
    pub fn agree(&mut self, app: &mut AppState, id: &str) {
        let Some(m) = self.monitors.iter().find(|m| m.id == id) else { return };
        self.consent.follow(app);
        let now = parts(app, m);
        self.consent.agree_monitor(app, id, now);
        self.trusted.insert(id.to_owned());
    }

    /// Enabled in the workspace but not agreed to here.
    pub fn paused_here(&self, app: &AppState, m: &Monitor) -> bool { m.enabled && !self.approved(app, m) }

    /// What changed since it was agreed to; `None` for one that came with the workspace.
    pub fn changes(&self, app: &AppState, m: &Monitor) -> Option<Vec<String>> { self.consent.changed(&m.id, &parts(app, m)) }
}

impl AppState {
    /// Call after a save the user made in Packet.
    pub fn monitors_saved_here(&mut self) {
        let mut s = std::mem::take(&mut self.monitors);
        s.saved_here(self);
        self.monitors = s;
    }
    /// Call after taking in a change that did not come from the user's editing here.
    pub fn monitors_changed_outside(&mut self) {
        let mut s = std::mem::take(&mut self.monitors);
        s.revalidate(self);
        self.monitors = s;
    }
}
