//! Application state shared by every view. Views mutate it directly; anything that would
//! change the tab list while a tab is being drawn goes through `actions`.
pub mod actions;
pub mod persist;
pub mod send;
pub mod tabs;
pub mod workspace;

use crate::{theme, views, widgets::{confirm::Confirm, highlight::VarCtx, toast::Toasts}};
use packet_core::{store::{Store, Workspace}, *};
use packet_engine::{Engine, SharedVault};
use packet_net::cookies::Jar;
use eframe::egui;
use std::{collections::VecDeque, future::Future, sync::{Arc, mpsc}};

pub use actions::Action;
pub use tabs::*;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Section { #[default] Collections, Environments, History, Mocks, Monitors, Runner, Performance, Capture, ApiSpecs, Git, Vault, Ai, Data }

/// Results arriving from background work.
pub enum Msg {
    Sent { tab: u64, before: Box<packet_core::vars::Scopes>, result: Box<packet_engine::SendResult> },
    Stream { tab: u64, event: SessionEvent },
    Token { tab: u64, token: Result<OAuth2Token, String> },
    /// Anything else: a closure run on the UI thread.
    Apply(Box<dyn FnOnce(&mut AppState) + Send>),
}

/// Handle for starting background work. Cloneable and `Send`.
#[derive(Clone)]
pub struct Background { pub handle: tokio::runtime::Handle, tx: mpsc::Sender<Msg>, pub ctx: egui::Context }

impl Background {
    /// False once the state that listened is gone.
    pub fn send(&self, m: Msg) -> bool {
        let heard = self.tx.send(m).is_ok();
        self.ctx.request_repaint();
        heard
    }
    pub fn apply(&self, f: impl FnOnce(&mut AppState) + Send + 'static) { self.send(Msg::Apply(Box::new(f))); }
    /// Runs `fut` on the runtime and hands its output back to the UI thread.
    pub fn spawn<T: Send + 'static>(&self, fut: impl Future<Output = T> + Send + 'static, then: impl FnOnce(&mut AppState, T) + Send + 'static) {
        let bg = self.clone();
        self.handle.spawn(async move { let v = fut.await; bg.apply(move |app| then(app, v)); });
    }
    pub fn blocking<T: Send + 'static>(&self, work: impl FnOnce() -> T + Send + 'static, then: impl FnOnce(&mut AppState, T) + Send + 'static) {
        let bg = self.clone();
        self.handle.spawn_blocking(move || { let v = work(); bg.apply(move |app| then(app, v)); });
    }
    pub fn pick_file(&self, then: impl FnOnce(&mut AppState, std::path::PathBuf) + Send + 'static) {
        let dialog = rfd::AsyncFileDialog::new().pick_file();
        self.spawn(async move { dialog.await.map(|f| f.path().to_owned()) }, |app, p| if let Some(p) = p { then(app, p) });
    }
    pub fn pick_files(&self, then: impl FnOnce(&mut AppState, Vec<String>) + Send + 'static) {
        let dialog = rfd::AsyncFileDialog::new().pick_files();
        self.spawn(async move { dialog.await.unwrap_or_default().iter().map(|f| f.path().display().to_string()).collect::<Vec<_>>() }, |app, p| if !p.is_empty() { then(app, p) });
    }
    pub fn pick_folder(&self, then: impl FnOnce(&mut AppState, std::path::PathBuf) + Send + 'static) {
        let dialog = rfd::AsyncFileDialog::new().pick_folder();
        self.spawn(async move { dialog.await.map(|f| f.path().to_owned()) }, |app, p| if let Some(p) = p { then(app, p) });
    }
    /// Save dialog followed by the write, both off the UI thread.
    pub fn save_as(&self, suggested: &str, bytes: Vec<u8>) {
        let dialog = rfd::AsyncFileDialog::new().set_file_name(suggested).save_file();
        self.spawn(async move {
            match dialog.await { Some(f) => Some(f.write(&bytes).await.map(|_| f.path().display().to_string()).map_err(|e| e.to_string())), None => None }
        }, |app, r| match r { Some(Ok(p)) => app.toasts.success(format!("Saved {p}")), Some(Err(e)) => app.toasts.error(format!("Could not save: {e}")), None => {} });
    }
}

/// Collection (and optionally folder) a feature page was opened for.
/// Read by the feature pages.
#[allow(dead_code)]
#[derive(Clone, Debug)]
pub struct Target { pub collection: Id, pub folder: Option<Id> }

#[derive(Clone, Copy, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum BottomTab { #[default] Console, Find }

/// Some fields and helpers exist for the feature panels (protocols, runner, AI, …).
#[allow(dead_code)]
pub struct AppState {
    pub store: Store,
    pub ws: Workspace,
    pub settings: AppSettings,
    pub engine: Engine,
    pub jar: Jar,
    pub bg: Background,
    rx: mpsc::Receiver<Msg>,
    /// False in screenshot/demo mode: the real app directory is never touched.
    pub persist: bool,
    pub workspaces: Vec<packet_core::store::WorkspaceRef>,
    pub files: workspace::Files,

    pub tabs: Vec<Tab>,
    pub active: usize,
    pub closed: Vec<Tab>,
    pub next_tab_id: u64,
    pub back: Vec<u64>,
    pub forward: Vec<u64>,
    pub actions: Vec<Action>,

    pub section: Section,
    pub ui: persist::UiState,
    pub target: Option<Target>,
    pub history: Vec<HistoryEntry>,
    pub console: VecDeque<ConsoleEntry>,
    pub toasts: Toasts,
    pub confirm: Option<Confirm>,
    pub dialog: Option<views::dialogs::Dialog>,
    pub palette: Option<views::palette::State>,
    pub sidebar: views::sidebar::State,
    pub find: views::findreplace::State,
    pub notes: views::comments::State,
    pub console_view: views::console::State,

    pub stream: views::stream::State,
    pub mocks: views::mocks::State,
    pub monitors: views::monitors::State,
    pub runner: views::runner::State,
    pub performance: views::performance::State,
    pub capture: views::capture::State,
    pub apispecs: views::apispecs::State,
    pub git: views::git::State,
    pub vault: views::vault::State,
    pub ai: views::ai::State,
    pub data: views::data::State,

    pub applied_theme: String,
    pub asks: views::prompts::State,
}

impl AppState {
    pub fn new(store: Store, ws: Workspace, settings: AppSettings, rt: tokio::runtime::Handle, ctx: egui::Context, persist: bool) -> Self {
        let jar = Jar::default();
        *jar.0.write() = ws.cookies.clone();
        let vault: SharedVault = Default::default();
        let engine = Engine::new(settings.clone(), jar.clone(), vault);
        let (tx, rx) = mpsc::channel();
        let bg = Background { handle: rt, tx, ctx };
        let mut app = Self {
            store, ws, settings, engine, jar, bg, rx, persist,
            workspaces: vec![], files: Default::default(),
            tabs: vec![], active: 0, closed: vec![], next_tab_id: 1, back: vec![], forward: vec![], actions: vec![],
            section: Section::Collections, ui: Default::default(), target: None, history: vec![], console: Default::default(),
            toasts: Default::default(), confirm: None, dialog: None, palette: None, sidebar: Default::default(), find: Default::default(), notes: Default::default(), console_view: Default::default(),
            stream: Default::default(), mocks: Default::default(), monitors: Default::default(), runner: Default::default(), performance: Default::default(),
            capture: Default::default(), apispecs: Default::default(), git: Default::default(), vault: Default::default(), ai: Default::default(), data: Default::default(),
            applied_theme: String::new(), asks: Default::default(),
        };
        app.restore();
        app.attach_workspace();
        views::data::load_into(&mut app);
        views::vault::load(&mut app);
        if persist { app.load_history(); app.workspaces = Store::workspaces(); views::monitors::start(&mut app); }
        app
    }

    pub fn load_history(&mut self) {
        let store = self.store.clone();
        self.bg.blocking(move || store.load_history(1000), |app, h| app.history = h);
    }

    pub fn drain(&mut self) {
        while let Ok(m) = self.rx.try_recv() {
            match m {
                Msg::Sent { tab, before, result } => self.on_sent(tab, *before, *result),
                Msg::Stream { tab, event } => self.on_stream(tab, event),
                Msg::Token { tab, token } => self.on_token(tab, token),
                Msg::Apply(f) => f(self),
            }
        }
    }

    pub fn log(&mut self, entry: ConsoleEntry) {
        self.console.push_back(entry);
        while self.console.len() > 5000 { self.console.pop_front(); }
    }

    /// Call after editing `settings`.
    pub fn settings_changed(&mut self) {
        self.engine.client.settings = Arc::new(self.settings.clone());
        if self.persist && let Err(e) = Store::save_settings(&self.settings) { self.toasts.error(format!("Settings not saved: {e}")); }
    }

    pub fn apply_theme(&mut self, ctx: &egui::Context) {
        let system_dark = ctx.input(|i| i.raw.system_theme) != Some(egui::Theme::Light);
        let p = theme::by_id(&self.settings.theme, system_dark);
        let font = self.settings.editor_font_size.clamp(9.0, 28.0);
        let key = format!("{}:{font}", p.id);
        if key != self.applied_theme {
            theme::apply(ctx, p, font);
            self.applied_theme = key;
        }
        let indent = if self.settings.indent_tabs { "\t".to_string() } else { " ".repeat(self.settings.indent.clamp(1, 8) as usize) };
        crate::widgets::code::set_prefs(ctx, crate::widgets::code::Prefs { indent, auto_close: self.ui.auto_close });
        let zoom = self.settings.zoom.clamp(0.5, 2.5);
        if (ctx.zoom_factor() - zoom).abs() > 0.001 { ctx.set_zoom_factor(zoom); }
    }

    /// The encrypted vault file, shared with the CLI. Demo mode stays inside its temp directory.
    #[allow(dead_code)]
    pub fn vault_path(&self) -> std::path::PathBuf {
        if self.persist { Store::app_dir().join("vault.json") } else { self.store.root.join("vault.json") }
    }
    pub fn collection(&self, id: &str) -> Option<&Collection> { self.ws.collections.iter().find(|c| c.id == id) }
    pub fn collection_mut(&mut self, id: &str) -> Option<&mut Collection> { self.ws.collections.iter_mut().find(|c| c.id == id) }
    pub fn active_env(&self) -> Option<&Environment> { self.ws.active_env.as_ref().and_then(|id| self.ws.environments.iter().find(|e| &e.id == id)) }

    // A refused save asks the user; see `workspace.rs`.
    pub fn save_collection(&mut self, id: &str) { self.try_save_collection(id); }
    pub fn save_environment(&mut self, id: &str) { self.try_save_environment(id); }
    /// Globals, cookies and active environment.
    pub fn save_misc(&mut self) { self.try_save_misc(); }
    pub fn save_cookies(&mut self) {
        self.ws.cookies = self.jar.0.read().clone();
        self.save_misc();
    }

    pub fn set_active_env(&mut self, id: Option<Id>) {
        self.ws.active_env = id;
        self.save_misc();
    }

    /// Adds or replaces a collection by id.
    pub fn upsert_collection(&mut self, c: Collection) {
        let id = c.id.clone();
        match self.collection_mut(&id) { Some(old) => *old = c, None => self.ws.collections.push(c) }
        self.save_collection(&id);
        self.ui.expanded.insert(id);
    }

    pub fn upsert_request(&mut self, collection: &str, folder: Option<&str>, request: Request) -> bool {
        if self.refuse_read_only() { return false; }
        // Checked before memory changes: an old copy must not replace an undecided outside change.
        if self.files.clashes.iter().any(|c| matches!(c, workspace::Clash::Tab { theirs: workspace::Theirs::Request(t), .. } if t.id == request.id && **t != request)) {
            self.refuse_undecided();
            return false;
        }
        let Some(c) = self.collection_mut(collection) else { return false };
        match c.find_mut(&request.id) {
            Some(Item::Request(r)) => **r = request,
            _ => {
                let items = match folder.map(|f| c.find_mut(f)) { Some(Some(Item::Folder(f))) => &mut f.items, Some(_) => return false, None => &mut c.items };
                items.push(Item::Request(Box::new(request)));
            }
        }
        self.try_save_collection(collection)
    }

    /// `env == None` writes a global.
    #[allow(dead_code)]
    pub fn set_variable(&mut self, env: Option<&str>, key: &str, value: &str) {
        let vars = match env {
            Some(id) => match self.ws.environments.iter_mut().find(|e| e.id == id) { Some(e) => &mut e.variables, None => return },
            None => &mut self.ws.globals,
        };
        match vars.iter_mut().find(|v| v.key == key) {
            Some(v) => v.value = value.into(),
            None => vars.push(Variable { key: key.into(), value: value.into(), ..Default::default() }),
        }
        match env { Some(id) => self.save_environment(id), None => self.save_misc() }
    }

    /// Opens a feature page for a collection or folder.
    pub fn open_feature(&mut self, section: Section, target: Option<Target>) {
        self.section = section;
        self.target = target;
    }

    /// Variables as the request or container in `collection` would see them.
    pub fn var_ctx(&self, collection: Option<&str>) -> VarCtx {
        let c = collection.and_then(|id| self.collection(id));
        let mut scopes = packet_engine::scopes_for(&self.ws, c);
        if let Some(v) = self.engine.vault.lock().as_ref() {
            scopes.vault = v.secrets.iter().filter(|s| s.enabled).map(|s| (s.name.clone(), s.value.clone())).collect();
        }
        let secrets = views::envtools::secret_names(self, c);
        VarCtx { scopes, secrets, autocomplete: self.settings.variable_autocomplete }
    }
}
