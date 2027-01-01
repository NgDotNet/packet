//! The "New mock server" dialog.
use super::{State, Tab};
use crate::{state::AppState, theme::{self, pal}, views::pagekit as kit, widgets::{self, Kind as Button}};
use packet_core::Id;
use packet_engine::{fetch, mock::{self, ManualRoute, Source}};
use eframe::egui::{self, RichText, Ui};
use std::path::Path;
use tokio_util::sync::CancellationToken;

#[derive(Clone, Copy, PartialEq, Default)]
pub enum Kind { #[default] Collection, OpenApi, Manual }

#[derive(Default)]
pub struct NewMock {
    pub kind: Kind,
    pub name: String,
    pub collection: Id,
    /// OpenAPI file path or web address.
    pub source: String,
    pub busy: bool,
    pub error: Option<String>,
}

/// Saves a downloaded document under `specs/` without replacing anything; returns the relative path.
pub(crate) fn keep_spec(root: &Path, name: &str, bytes: &[u8]) -> anyhow::Result<String> {
    let (stem, ext) = name.rsplit_once('.').unwrap_or((name, "yaml"));
    let stem = stem.trim_start_matches('.');
    let stem = if stem.is_empty() { "openapi" } else { stem };
    let mut file = format!("{stem}.{ext}");
    let mut n = 2;
    while root.join("specs").join(&file).exists() {
        file = format!("{stem}-{n}.{ext}");
        n += 1;
    }
    packet_core::store::write_atomic(&root.join("specs").join(&file), bytes)?;
    Ok(format!("specs/{file}"))
}

/// A mock that reads the OpenAPI file at `path`, after checking that it describes something.
fn add_spec(s: &mut State, root: &Path, name: &str, path: &str) -> Result<Id, String> {
    let file = root.join(path);
    let text = std::fs::read_to_string(&file).map_err(|e| format!("Cannot read {}: {e}", file.display()))?;
    let c = mock::from_openapi(path, &text).map_err(|e| format!("{e:#}"))?;
    let name = if name.trim().is_empty() { c.name } else { name.trim().to_owned() };
    Ok(s.add(name, Source::OpenApi { path: path.to_owned() }, None))
}

impl State {
    pub fn create(&mut self, app: &mut AppState, mut n: NewMock) {
        n.error = None;
        let done = match n.kind {
            Kind::Collection => match app.collection(&n.collection) {
                None => Err("Choose a collection.".into()),
                Some(c) => {
                    let name = if n.name.trim().is_empty() { c.name.clone() } else { n.name.trim().to_owned() };
                    Ok(self.add(name, Source::Collection { id: n.collection.clone() }, Some(&n.collection)))
                }
            },
            Kind::Manual => {
                let name = if n.name.trim().is_empty() { "Mock".into() } else { n.name.trim().to_owned() };
                let route = ManualRoute { method: "GET".into(), path: "/hello".into(), responses: vec![super::routes::new_response("OK")] };
                Ok(self.add(name, Source::Routes { routes: vec![route] }, None))
            }
            Kind::OpenApi => {
                let source = n.source.trim().to_owned();
                if source.is_empty() { Err("Enter a file path or a web address.".into()) }
                else if source.starts_with("http://") || source.starts_with("https://") {
                    n.busy = true;
                    let (engine, root) = (app.engine.clone(), app.store.root.clone());
                    let name = n.name.clone();
                    self.new = Some(n);
                    app.bg.spawn(async move { fetch::document(&engine, &source, CancellationToken::new()).await.map_err(|e| format!("{e:#}")) }, move |app, result| {
                        let mut s = std::mem::take(&mut app.mocks);
                        // A cancelled dialog or another workspace drops the download.
                        if s.new.as_ref().is_some_and(|n| n.busy) && app.store.root == root {
                            let added = result.and_then(|(file, bytes)| keep_spec(&root, &file, &bytes).map_err(|e| format!("{e:#}"))).and_then(|path| add_spec(&mut s, &root, &name, &path));
                            match added {
                                Ok(id) => { s.select(id); s.tab = Tab::Routes; s.new = None; s.persist(app); }
                                Err(e) => if let Some(n) = &mut s.new { n.busy = false; n.error = Some(e); }
                            }
                        }
                        app.mocks = s;
                    });
                    return;
                } else {
                    add_spec(self, &app.store.root, &n.name, &source)
                }
            }
        };
        match done {
            Ok(id) => {
                self.select(id);
                self.tab = Tab::Routes;
                self.new = None;
            }
            Err(e) => { n.error = Some(e); self.new = Some(n); }
        }
    }
}

pub fn dialog(ui: &mut Ui, app: &mut AppState, s: &mut State) {
    let Some(mut n) = s.new.take() else { return };
    let p = pal(ui.ctx());
    let (mut create, mut cancel) = (false, false);
    let modal = egui::Modal::new(egui::Id::unique("new-mock")).frame(crate::views::dialogs::frame(ui.ctx())).show(ui.ctx(), |ui| {
        ui.set_width(440.0);
        ui.label(theme::semibold("New mock server").size(16.0));
        ui.add_space(8.0);
        widgets::segmented(ui, &mut n.kind, &[(Kind::Collection, "From a collection"), (Kind::OpenApi, "From OpenAPI"), (Kind::Manual, "By hand")]);
        ui.add_space(8.0);
        match n.kind {
            Kind::Collection => {
                widgets::hint(ui, "Replies with the examples saved in the collection.");
                ui.add_space(4.0);
                kit::field(ui, "Collection", |ui| kit::collection_combo(ui, app, "new-mock-collection", &mut n.collection));
            }
            Kind::OpenApi => {
                widgets::hint(ui, "Replies with the examples of an OpenAPI or Swagger document. A web address is downloaded once into the workspace.");
                ui.add_space(4.0);
                widgets::caption(ui, "File or web address");
                ui.horizontal(|ui| {
                    widgets::input(ui, &mut n.source, "specs/openapi.yaml or https://…", ui.available_width() - 82.0);
                    if widgets::secondary(ui, "Choose").clicked() { app.bg.pick_file(|app, f| if let Some(n) = &mut app.mocks.new { n.source = f.display().to_string(); }); }
                });
                ui.add_space(4.0);
            }
            Kind::Manual => { widgets::hint(ui, "Define methods, paths and responses yourself."); ui.add_space(4.0); }
        }
        widgets::caption(ui, "Name (optional)");
        widgets::input(ui, &mut n.name, "Same as the source", f32::INFINITY);
        if let Some(e) = &n.error { ui.add_space(6.0); ui.add(egui::Label::new(RichText::new(e).color(p.error)).wrap()); }
        ui.add_space(12.0);
        widgets::right_row(ui, |ui| {
            ui.add_enabled_ui(!n.busy, |ui| create = widgets::button(ui, Button::Primary, None, if n.busy { "Downloading…" } else { "Create" }).clicked());
            cancel = widgets::button(ui, Button::Ghost, None, "Cancel").clicked();
        });
    });
    if cancel || modal.should_close() { return; }
    if create { s.create(app, n); } else { s.new = Some(n); }
}
