//! Asks for `{{?Label}}` values before a send, code snippet or connection, and holds the action until then.
use crate::{state::AppState, theme::{self, pal}, widgets::{self, Icon}};
use packet_core::{vars::{self, Map, Scopes}, Located};
use eframe::egui::{self, Id, RichText};
use std::collections::BTreeSet;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Pending { Send { tab: u64, download: bool }, Code { tab: u64 }, Connect { tab: u64 }, Run }

pub struct Dialog { pub pending: Pending, pub fields: Vec<(String, String)>, focused: bool }

#[derive(Default)]
pub struct State {
    pub open: Option<Dialog>,
    /// Answers given this session, only to fill the dialog in again. Never written to disk.
    remembered: Map,
    /// Labels shown as dots.
    pub hidden: BTreeSet<String>,
    /// Used by `scopes_of` while the held action runs.
    pub active: Map,
    pub external: Map,
    connect: Option<u64>,
    fetching: bool,
}

impl State {
    pub fn done(&mut self) { self.active.clear(); self.external.clear(); }
    pub fn take_connect(&mut self, tab: u64) -> bool {
        if self.connect != Some(tab) { return false; }
        self.connect = None;
        true
    }
}

impl AppState {
    /// True when the action has to wait: a dialog or a secret fetch resumes it.
    /// `needs_secrets`: the caller prepares the request itself instead of letting `Engine::send` do it.
    pub fn hold_for_references(&mut self, pending: Pending, located: &Located, scopes: &Scopes, needs_secrets: bool) -> bool {
        let missing = self.engine.missing_prompts(located, scopes);
        if !missing.is_empty() {
            let fields = missing.into_iter().map(|l| { let v = self.asks.remembered.get(&l).cloned().unwrap_or_default(); (l, v) }).collect();
            self.asks.open = Some(Dialog { pending, fields, focused: false });
            return true;
        }
        if !needs_secrets { return false; }
        let resolved = scopes.resolve_all(&(located.request.clone(), located.auth.clone(), located.client_certs.clone(), located.proxy.clone()));
        let refs = match &resolved { Ok(v) => vars::references(v, "secret:"), Err(_) => vars::references(&located.request, "secret:") };
        if refs.iter().all(|r| scopes.external.contains_key(r)) { return false; }
        if self.asks.fetching { return true; }
        self.asks.fetching = true;
        let (engine, located, scopes) = (self.engine.clone(), located.clone(), scopes.clone());
        let prompts = self.asks.active.clone();
        self.toasts.info("Fetching secrets…");
        self.bg.spawn(async move { engine.external_secrets(&located, &scopes).await.map_err(|e| format!("{e:#}")) }, move |app, result| {
            app.asks.fetching = false;
            match result {
                Ok(external) => app.resume(pending, prompts, external),
                Err(e) => app.toasts.error(format!("Could not fetch secrets: {e}")),
            }
        });
        true
    }

    /// Holds `pending` until these labels are answered.
    pub fn ask_for(&mut self, pending: Pending, labels: Vec<String>) {
        let fields = labels.into_iter().map(|l| { let v = self.asks.remembered.get(&l).cloned().unwrap_or_default(); (l, v) }).collect();
        self.asks.open = Some(Dialog { pending, fields, focused: false });
    }

    /// Runs a held action with these values.
    pub fn resume(&mut self, pending: Pending, prompts: Map, external: Map) {
        self.asks.active = prompts;
        self.asks.external = external;
        match pending {
            // The session view connects on its next frame and then calls `done`.
            Pending::Connect { tab } => { self.asks.connect = Some(tab); return; }
            Pending::Send { tab, download } => self.send(tab, download),
            Pending::Run => {
                let prompts = std::mem::take(&mut self.asks.active);
                let mut runner = std::mem::take(&mut self.runner);
                runner.start_with(self, prompts);
                self.runner = runner;
            }
            Pending::Code { tab } => if self.tabs.get(self.active).is_some_and(|t| t.id == tab) { self.code_snippet() },
        }
        // A secret fetch started by the action keeps its own copy of the answers.
        self.asks.done();
    }

    /// Answers the open dialog as typed.
    pub fn answer_prompts(&mut self) {
        let Some(d) = self.asks.open.take() else { return };
        let answers: Map = d.fields.into_iter().collect();
        self.asks.remembered.extend(answers.clone());
        self.resume(d.pending, answers, Map::new());
    }
}

pub fn show(ctx: &egui::Context, app: &mut AppState) {
    let Some(mut d) = app.asks.open.take() else { return };
    let p = pal(ctx);
    let (mut submit, mut cancel) = (false, false);
    let modal = egui::Modal::new(Id::unique("prompt-values")).frame(crate::views::dialogs::frame(ctx)).show(ctx, |ui| {
        ui.set_width(440.0);
        ui.label(theme::semibold("Values needed").size(16.0));
        widgets::hint(ui, if d.pending == Pending::Run { "Requests in this run ask for these. Each is asked once and kept only until Packet closes." } else { "The request asks for these values each time it is sent. They are kept only until Packet closes." });
        ui.add_space(8.0);
        egui::ScrollArea::vertical().max_height(360.0).show(ui, |ui| {
            for (i, (label, value)) in d.fields.iter_mut().enumerate() {
                ui.label(RichText::new(label.as_str()).color(p.dim));
                ui.horizontal(|ui| {
                    let hide = app.asks.hidden.contains(label);
                    let r = ui.add(egui::TextEdit::singleline(value).id(Id::unique(("prompt", i))).password(hide).margin(egui::Margin::symmetric(9, 6)).desired_width(ui.available_width() - 38.0));
                    if !d.focused && i == 0 { r.request_focus(); }
                    if r.lost_focus() && ui.input(|x| x.key_pressed(egui::Key::Enter)) { submit = true; }
                    if widgets::icon_button_sized(ui, Icon::Lock, if hide { "Hidden as you type. Click to show." } else { "Hide as you type" }, 28.0, hide).clicked() {
                        if hide { app.asks.hidden.remove(label); } else { app.asks.hidden.insert(label.clone()); }
                    }
                });
                ui.add_space(4.0);
            }
        });
        d.focused = true;
        ui.add_space(6.0);
        widgets::right_row(ui, |ui| {
            let verb = match d.pending { Pending::Send { .. } => "Send", Pending::Code { .. } => "Show code", Pending::Connect { .. } => "Connect", Pending::Run => "Run" };
            if widgets::primary(ui, verb).clicked() { submit = true; }
            if widgets::ghost(ui, "Cancel").clicked() { cancel = true; }
        });
    });
    if cancel || modal.should_close() { return; }
    app.asks.open = Some(d);
    if submit { app.answer_prompts(); }
}
