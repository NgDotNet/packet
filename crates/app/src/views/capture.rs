//! Recording proxy and webhook listener on 127.0.0.1.
mod proxy;
mod webhooks;

use crate::{state::AppState, views::pagekit as kit, widgets};
use packet_core::*;
use packet_engine::{capture, webhook};
use eframe::egui::Ui;
use std::{collections::{HashSet, VecDeque}, net::SocketAddr, path::PathBuf};
use tokio_util::sync::CancellationToken;

const FILE: &str = "capture.json";
const CAP: usize = 1000;
/// Total response and request bytes kept in memory per list.
const BYTES: usize = 100 << 20;

#[derive(Clone, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Config {
    pub port: u16, pub include: String, pub exclude: String, pub methods: String, pub skip_static: bool,
    pub group_by_host: bool,
    pub webhook: webhook::Options,
}
impl Default for Config {
    fn default() -> Self { let o = capture::Options::default(); Self { port: o.port, include: String::new(), exclude: String::new(), methods: String::new(), skip_static: true, group_by_host: true, webhook: Default::default() } }
}
impl Config {
    pub fn options(&self) -> capture::Options {
        capture::Options { port: self.port, url_include: self.include.trim().into(), url_exclude: self.exclude.trim().into(), methods: self.methods.split([',', ' ']).filter(|m| !m.is_empty()).map(str::to_ascii_uppercase).collect(), skip_static: self.skip_static }
    }
}

#[derive(Clone, Copy, PartialEq, Default)]
pub enum Source { #[default] Proxy, Webhooks }

#[derive(Default)]
pub struct Listener { pub cancel: CancellationToken, pub addr: Option<SocketAddr>, pub error: Option<String> }
impl Listener {
    pub fn running(&self) -> bool { self.addr.is_some() && !self.cancel.is_cancelled() }
    pub fn starting(&self) -> bool { self.addr.is_none() && self.error.is_none() && !self.cancel.is_cancelled() }
}

#[derive(Default)]
pub struct Feed {
    pub listener: Option<Listener>,
    /// Newest first.
    pub items: VecDeque<HistoryEntry>,
    pub focus: Option<Id>,
    pub search: String,
}
impl Feed {
    pub fn push(&mut self, e: HistoryEntry) {
        self.items.push_front(e);
        let mut bytes = 0;
        let keep = self.items.iter().take_while(|e| { bytes += weight(e); bytes <= BYTES }).count().clamp(1, CAP);
        self.items.truncate(keep);
    }
    pub fn stop(&mut self) { if let Some(l) = self.listener.take() { l.cancel.cancel(); } }
    pub fn url(&self) -> Option<String> { self.listener.as_ref().filter(|l| l.running()).and_then(|l| l.addr).map(|a| format!("http://{a}")) }
    pub fn focused(&self) -> Option<&HistoryEntry> { self.focus.as_ref().and_then(|id| self.items.iter().find(|e| &e.id == id)) }
}
fn weight(e: &HistoryEntry) -> usize { e.response.as_ref().map_or(0, |r| r.body.len()) + match &e.request.body { Body::Raw { text, .. } => text.len(), _ => 0 } }

#[derive(Default)]
pub struct State {
    root: Option<PathBuf>,
    pub cfg: Config,
    saved: String,
    pub source: Source,
    pub proxy: Feed,
    pub hooks: Feed,
    /// Ticked proxy entries.
    pub selected: HashSet<Id>,
    /// Collection receiving saved requests; empty makes a new one.
    pub destination: Id,
}

impl State {
    fn sync(&mut self, app: &mut AppState) {
        if self.root.as_deref() != Some(app.store.root.as_path()) {
            self.proxy.stop();
            self.hooks.stop();
            let cfg: Config = kit::load(app, FILE);
            *self = State { root: Some(app.store.root.clone()), saved: serde_json::to_string(&cfg).unwrap_or_default(), cfg, ..Default::default() };
        }
        if let Some(t) = app.target.take() { self.destination = t.collection; }
    }
    fn persist(&mut self, app: &mut AppState) {
        let now = serde_json::to_string(&self.cfg).unwrap_or_default();
        if now != self.saved { self.saved = now; kit::save(app, FILE, &self.cfg); }
    }

    pub fn start(&mut self, app: &mut AppState, source: Source) {
        let cancel = CancellationToken::new();
        let feed = self.feed(source);
        feed.stop();
        feed.listener = Some(Listener { cancel: cancel.clone(), ..Default::default() });
        let (proxy, hook) = (self.cfg.options(), self.cfg.webhook.clone());
        let bg = app.bg.clone();
        app.bg.handle.spawn(async move {
            let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
            let started = match source {
                Source::Proxy => capture::start(proxy, tx, cancel.clone()).await,
                Source::Webhooks => webhook::start(hook, tx, cancel.clone()).await,
            }.map_err(|e| format!("{e:#}"));
            let ok = started.is_ok();
            let token = cancel.clone();
            bg.apply(move |app| {
                let Some(l) = app.capture.feed(source).listener.as_mut().filter(|_| !token.is_cancelled()) else { return };
                match started { Ok(a) => l.addr = Some(a), Err(e) => l.error = Some(e) }
            });
            if !ok { return; }
            loop {
                let entry = tokio::select! { e = rx.recv() => e, _ = cancel.cancelled() => None };
                let Some(entry) = entry else { break };
                let token = cancel.clone();
                bg.apply(move |app| if !token.is_cancelled() { app.capture.feed(source).push(entry) });
            }
        });
    }

    pub fn feed(&mut self, source: Source) -> &mut Feed { match source { Source::Proxy => &mut self.proxy, Source::Webhooks => &mut self.hooks } }

    /// Copies the ticked requests into the destination collection, oldest first, with their responses as examples.
    pub fn save_selected(&mut self, app: &mut AppState) {
        let picked: Vec<&HistoryEntry> = self.proxy.items.iter().rev().filter(|e| self.selected.contains(&e.id) && e.request.method != "CONNECT").collect();
        if picked.is_empty() { return app.toasts.error("Tick at least one request with a path (tunnelled HTTPS hosts cannot be saved)"); }
        let mut c = app.collection(&self.destination).cloned().unwrap_or_else(|| Collection { name: "Captured requests".into(), ..Default::default() });
        let count = picked.len();
        for e in picked {
            let mut r = e.request.clone();
            r.id = new_id();
            let parsed = url::Url::parse(&r.url).ok();
            r.name = format!("{} {}", r.method, parsed.as_ref().map_or(r.url.as_str(), |u| u.path()));
            if let Some(resp) = &e.response {
                r.examples = vec![Example { id: new_id(), name: format!("{} {}", resp.status, resp.reason), method: r.method.clone(), url: resp.sent.url.clone(), request_body: resp.sent.body_preview.clone(), status: resp.status, reason: resp.reason.clone(), headers: resp.headers.clone(), body: resp.text(), ..Default::default() }];
            }
            let host = parsed.and_then(|u| u.host_str().map(str::to_owned)).filter(|_| self.cfg.group_by_host);
            let items = match host {
                None => &mut c.items,
                Some(host) => {
                    let at = c.items.iter().position(|i| matches!(i, Item::Folder(f) if f.name == host)).unwrap_or_else(|| {
                        c.items.push(Item::Folder(Folder { name: host, ..Default::default() }));
                        c.items.len() - 1
                    });
                    match &mut c.items[at] { Item::Folder(f) => &mut f.items, Item::Request(_) => &mut c.items }
                }
            };
            items.push(Item::Request(Box::new(r)));
        }
        let name = c.name.clone();
        self.destination = c.id.clone();
        app.upsert_collection(c);
        self.selected.clear();
        app.toasts.success(format!("Saved {count} request{} to {name}", if count == 1 { "" } else { "s" }));
    }
}

pub fn check_workspace(app: &mut AppState) {
    if app.capture.root.as_deref().is_some_and(|r| r != app.store.root) { app.capture.proxy.stop(); app.capture.hooks.stop(); }
}

pub fn ui(ui: &mut Ui, app: &mut AppState) {
    let mut s = std::mem::take(&mut app.capture);
    s.sync(app);
    kit::header(ui, "Capture", "Record traffic on this machine and turn it into requests", |ui| {
        widgets::segmented(ui, &mut s.source, &[(Source::Webhooks, "Webhooks"), (Source::Proxy, "Proxy")]);
    });
    match s.source { Source::Proxy => proxy::ui(ui, app, &mut s), Source::Webhooks => webhooks::ui(ui, app, &mut s) }
    s.persist(app);
    app.capture = s;
}

pub fn demo(app: &mut AppState, source: Source) { proxy::demo(app, source) }
