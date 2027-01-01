//! Named local mock servers: from a collection's examples, an OpenAPI document or hand-made routes.
mod create;
mod routes;
mod view;

use crate::{state::AppState, views::pagekit as kit, widgets::confirm::Confirm};
use packet_core::Id;
use packet_engine::mock::{self, Definition, Hit, Source};
use eframe::egui::Ui;
use indexmap::IndexMap;
use std::{collections::VecDeque, net::SocketAddr, path::PathBuf};
use tokio_util::sync::CancellationToken;

pub use create::{NewMock, Kind as NewKind};
#[cfg(test)]
pub(crate) use routes::{new_response, open_example};

/// The variable name, plus the per-collection settings of earlier versions (moved to named mocks once).
const FILE: &str = "mocks.json";
const LOG_CAP: usize = 1000;
const FIRST_PORT: u16 = 4010;

#[derive(Default, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Config {
    pub servers: IndexMap<Id, mock::Options>,
    /// Environment variable that receives the base URL.
    pub variable: String,
}

#[derive(Default)]
pub struct Server {
    pub cancel: CancellationToken,
    pub addr: Option<SocketAddr>,
    pub error: Option<String>,
    pub hits: VecDeque<Hit>,
    /// Options it was started with, to tell when a restart is needed.
    pub applied: String,
}
impl Server {
    pub fn running(&self) -> bool { self.addr.is_some() && !self.cancel.is_cancelled() }
    pub fn url(&self) -> Option<String> { self.addr.filter(|_| self.running()).map(|a| format!("http://{a}")) }
}

#[derive(Clone, Copy, PartialEq, Default)]
pub enum Tab { #[default] Log, Routes, Settings, Scenarios, Handler }

#[derive(Default)]
pub struct State {
    root: Option<PathBuf>,
    pub cfg: Config,
    saved_cfg: String,
    pub mocks: Vec<Definition>,
    saved: String,
    /// Set when `mock-servers.json` cannot be read, so that it is not overwritten.
    pub damaged: Option<String>,
    pub selected: Id,
    pub servers: IndexMap<Id, Server>,
    pub tab: Tab,
    pub scenario: usize,
    pub route: usize,
    pub response: usize,
    /// Row of the log whose reasoning is shown.
    pub hit: Option<usize>,
    pub new: Option<NewMock>,
    /// Routes made from an OpenAPI document, by path, for the overview.
    pub(crate) spec_preview: Option<(String, Result<Vec<(String, String, u16)>, String>)>,
}

fn encode(d: &Definition) -> String { serde_json::to_string(d).unwrap_or_default() }

impl State {
    pub(crate) fn sync(&mut self, app: &mut AppState) {
        if self.root.as_deref() != Some(app.store.root.as_path()) {
            self.stop_all();
            let cfg: Config = kit::load(app, FILE);
            *self = State { root: Some(app.store.root.clone()), saved_cfg: serde_json::to_string(&cfg).unwrap_or_default(), cfg, ..Default::default() };
            if self.cfg.variable.is_empty() { self.cfg.variable = "base_url".into(); }
            let listed = app.store.root.join("mock-servers.json").exists();
            match mock::load(&app.store.root) {
                Ok(list) => self.mocks = list,
                Err(e) => self.damaged = Some(format!("{e:#}. Fix or remove the file; nothing is saved until then.")),
            }
            self.saved = serde_json::to_string(&self.mocks).unwrap_or_default();
            if !listed {
                for (id, options) in &self.cfg.servers {
                    let Some(c) = app.collection(id) else { continue };
                    self.mocks.push(Definition { id: id.clone(), name: c.name.clone(), port: options.port, source: Source::Collection { id: id.clone() }, options: options.clone() });
                }
            }
        }
        if let Some(t) = app.target.take() { self.open_collection(app, &t.collection); }
        if !self.mocks.iter().any(|m| m.id == self.selected) {
            self.select(self.mocks.first().map(|m| m.id.clone()).unwrap_or_default());
        }
    }

    pub fn select(&mut self, id: Id) {
        if self.selected == id { return; }
        self.selected = id;
        (self.scenario, self.route, self.response, self.hit) = (0, 0, 0, None);
    }

    /// Selects the mock of a collection, creating it when there is none.
    pub fn open_collection(&mut self, app: &AppState, collection: &str) {
        let found = self.mocks.iter().find(|m| matches!(&m.source, Source::Collection { id } if id == collection)).map(|m| m.id.clone());
        let id = match found {
            Some(id) => id,
            None => {
                let Some(c) = app.collection(collection) else { return };
                self.add(c.name.clone(), Source::Collection { id: collection.to_owned() }, Some(collection))
            }
        };
        self.select(id);
    }

    pub fn free_port(&self) -> u16 {
        let mut port = FIRST_PORT;
        while self.mocks.iter().any(|m| m.port == port) { port += 1; }
        port
    }

    /// Adds a mock and returns its id (`wanted` when free).
    pub fn add(&mut self, name: String, source: Source, wanted: Option<&str>) -> Id {
        let id = wanted.filter(|w| !self.mocks.iter().any(|m| m.id == *w)).map_or_else(packet_core::new_id, str::to_owned);
        let port = self.free_port();
        self.mocks.push(Definition { id: id.clone(), name: self.unique_name(&name), port, source, options: Default::default() });
        id
    }

    fn unique_name(&self, name: &str) -> String {
        let mut out = name.to_owned();
        let mut n = 2;
        while self.mocks.iter().any(|m| m.name == out) { out = format!("{name} {n}"); n += 1; }
        out
    }

    pub fn definition(&mut self, id: &str) -> Option<&mut Definition> { self.mocks.iter_mut().find(|m| m.id == id) }

    pub fn duplicate(&mut self, id: &str) {
        let Some(mut d) = self.mocks.iter().find(|m| m.id == id).cloned() else { return };
        d.id = packet_core::new_id();
        d.name = self.unique_name(&format!("{} copy", d.name));
        d.port = self.free_port();
        self.mocks.push(d.clone());
        self.select(d.id);
    }

    pub fn delete(&mut self, id: &str) {
        self.stop(id);
        self.servers.shift_remove(id);
        self.mocks.retain(|m| m.id != id);
        if self.selected == id { self.select(self.mocks.first().map(|m| m.id.clone()).unwrap_or_default()); }
    }

    pub fn ask_delete(&self, app: &mut AppState, id: &str) {
        let Some(d) = self.mocks.iter().find(|m| m.id == id) else { return };
        let id = id.to_owned();
        app.confirm = Some(Confirm::new("Delete mock server?", format!("\u{201c}{}\u{201d} and its settings are deleted. Collections and saved examples are not touched.", d.name), "Delete", move |app| {
            let mut s = std::mem::take(&mut app.mocks);
            s.delete(&id);
            s.persist(app);
            app.mocks = s;
        }).danger());
    }

    /// Writes what changed.
    pub(crate) fn persist(&mut self, app: &mut AppState) {
        let now = serde_json::to_string(&self.cfg).unwrap_or_default();
        if now != self.saved_cfg { self.saved_cfg = now; kit::save(app, FILE, &self.cfg); }
        if self.damaged.is_some() { return; }
        let now = serde_json::to_string(&self.mocks).unwrap_or_default();
        if now != self.saved {
            self.saved = now;
            if let Err(e) = mock::save(&app.store.root, &self.mocks) { app.toasts.error(format!("Could not save the mock servers: {e:#}")); }
        }
    }

    pub fn needs_restart(&self, id: &str) -> bool {
        self.servers.get(id).is_some_and(|s| s.running() && self.mocks.iter().find(|m| m.id == id).is_some_and(|d| encode(d) != s.applied))
    }

    pub fn start(&mut self, app: &mut AppState, id: &str) {
        let Some(d) = self.mocks.iter().find(|m| m.id == id).cloned() else { return };
        self.stop(id);
        let cancel = CancellationToken::new();
        let applied = encode(&d);
        let hits = self.servers.get_mut(id).map(|s| std::mem::take(&mut s.hits)).unwrap_or_default();
        self.servers.insert(id.to_owned(), Server { cancel: cancel.clone(), applied, hits, ..Default::default() });
        let (ws, root) = (app.ws.clone(), app.store.root.clone());
        let bg = app.bg.clone();
        let id = id.to_owned();
        app.bg.handle.spawn(async move {
            let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
            let started = mock::start_definition(&d, &root, &ws, tx, cancel.clone()).await.map_err(|e| format!("{e:#}"));
            let ok = started.is_ok();
            let (key, token) = (id.clone(), cancel.clone());
            bg.apply(move |app| {
                let Some(s) = app.mocks.servers.get_mut(&key).filter(|_| !token.is_cancelled()) else { return };
                match started { Ok(a) => s.addr = Some(a), Err(e) => { s.error = Some(e.clone()); app.toasts.error(format!("Mock not started: {e}")); } }
            });
            if !ok { return; }
            loop {
                let hit = tokio::select! { h = rx.recv() => h, _ = cancel.cancelled() => None };
                let Some(hit) = hit else { break };
                let (key, token) = (id.clone(), cancel.clone());
                bg.apply(move |app| if let Some(s) = app.mocks.servers.get_mut(&key).filter(|_| !token.is_cancelled()) {
                    s.hits.push_front(hit);
                    s.hits.truncate(LOG_CAP);
                    // The selected row keeps pointing at the same request.
                    if app.mocks.selected == key && let Some(at) = &mut app.mocks.hit { *at += 1; }
                });
            }
        });
    }
    pub fn stop(&mut self, id: &str) {
        if let Some(s) = self.servers.get_mut(id) { s.cancel.cancel(); s.addr = None; s.error = None; }
    }
    pub fn stop_all(&mut self) { for s in self.servers.values() { s.cancel.cancel(); } }

    /// Stores the running mock's base URL in the active environment (or globals).
    pub fn set_variable(&mut self, app: &mut AppState, id: &str) {
        let Some(url) = self.servers.get(id).and_then(Server::url) else { return };
        let name = self.cfg.variable.trim();
        if name.is_empty() { return app.toasts.error("Enter a variable name"); }
        let env = app.ws.active_env.clone();
        app.set_variable(env.as_deref(), name, &url);
        let place = app.active_env().map_or_else(|| "globals".to_owned(), |e| e.name.clone());
        app.toasts.success(format!("{{{{{name}}}}} in {place} is now {url}"));
    }
}

pub fn check_workspace(app: &mut AppState) {
    if app.mocks.root.as_deref().is_some_and(|r| r != app.store.root) { app.mocks.stop_all(); }
}

pub fn ui(ui: &mut Ui, app: &mut AppState) {
    let mut s = std::mem::take(&mut app.mocks);
    s.sync(app);
    view::ui(ui, app, &mut s);
    create::dialog(ui, app, &mut s);
    s.persist(app);
    app.mocks = s;
}

pub fn demo(app: &mut AppState) { view::demo(app) }
