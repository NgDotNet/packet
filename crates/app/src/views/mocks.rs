//! Local mock servers built from a collection's saved examples.
mod view;

use crate::{state::AppState, views::pagekit as kit};
use packet_core::Id;
use packet_engine::mock::{self, Hit};
use eframe::egui::Ui;
use indexmap::IndexMap;
use std::{collections::VecDeque, net::SocketAddr, path::PathBuf};
use tokio_util::sync::CancellationToken;

const FILE: &str = "mocks.json";
const LOG_CAP: usize = 1000;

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
pub enum Tab { #[default] Log, Settings, Scenarios, Handler, Examples }

#[derive(Default)]
pub struct State {
    root: Option<PathBuf>,
    pub cfg: Config,
    saved: String,
    pub selected: Id,
    pub servers: IndexMap<Id, Server>,
    pub tab: Tab,
    pub scenario: usize,
}

fn encode(o: &mock::Options) -> String { serde_json::to_string(o).unwrap_or_default() }

impl State {
    fn sync(&mut self, app: &mut AppState) {
        if self.root.as_deref() != Some(app.store.root.as_path()) {
            self.stop_all();
            let cfg: Config = kit::load(app, FILE);
            *self = State { root: Some(app.store.root.clone()), saved: serde_json::to_string(&cfg).unwrap_or_default(), cfg, ..Default::default() };
            if self.cfg.variable.is_empty() { self.cfg.variable = "base_url".into(); }
        }
        if let Some(t) = app.target.take() { self.selected = t.collection; }
        if app.collection(&self.selected).is_none() { self.selected = app.ws.collections.first().map(|c| c.id.clone()).unwrap_or_default(); }
    }

    /// Writes the settings when they changed.
    fn persist(&mut self, app: &mut AppState) {
        let now = serde_json::to_string(&self.cfg).unwrap_or_default();
        if now != self.saved { self.saved = now; kit::save(app, FILE, &self.cfg); }
    }

    pub fn options(&mut self, id: &str) -> &mut mock::Options {
        if !self.cfg.servers.contains_key(id) {
            let used: Vec<u16> = self.cfg.servers.values().map(|o| o.port).collect();
            let mut o = mock::Options::default();
            while used.contains(&o.port) { o.port += 1; }
            self.cfg.servers.insert(id.to_owned(), o);
        }
        &mut self.cfg.servers[id]
    }

    pub fn needs_restart(&self, id: &str) -> bool {
        self.servers.get(id).is_some_and(|s| s.running() && self.cfg.servers.get(id).is_some_and(|o| encode(o) != s.applied))
    }

    pub fn start(&mut self, app: &mut AppState, id: &str) {
        let Some(c) = app.collection(id).cloned() else { return app.toasts.error("Choose a collection to mock") };
        let options = self.options(id).clone();
        self.stop(id);
        let cancel = CancellationToken::new();
        let applied = encode(&options);
        let hits = self.servers.get_mut(id).map(|s| std::mem::take(&mut s.hits)).unwrap_or_default();
        self.servers.insert(id.to_owned(), Server { cancel: cancel.clone(), applied, hits, ..Default::default() });
        let scopes = packet_engine::scopes_for(&app.ws, Some(&c));
        let bg = app.bg.clone();
        let id = id.to_owned();
        app.bg.handle.spawn(async move {
            let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
            let started = mock::start(c, scopes, options, tx, cancel.clone()).await.map_err(|e| format!("{e:#}"));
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
    s.persist(app);
    app.mocks = s;
}

pub fn demo(app: &mut AppState) { view::demo(app) }
