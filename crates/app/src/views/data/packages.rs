//! Library of `pm.require` packages: `<workspace>/packages/<name>.js`.
use crate::{state::AppState, theme::{self, pal}, widgets::{self, Icon, Kind, code, confirm::Confirm, highlight::Lang}};
use packet_core::{store::write_atomic, vars::Map};
use eframe::egui::{self, Frame, Margin, RichText, Ui, vec2};
use std::{path::PathBuf, sync::Arc};

#[derive(Default)]
pub struct State { pub selected: Option<String>, pub draft: String, pub new_name: String }

fn dir(app: &AppState) -> PathBuf { app.store.root.join("packages") }

pub fn valid_name(n: &str) -> bool {
    !n.is_empty() && n.len() <= 80 && !n.starts_with('.') && n.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '@'))
}

/// Reloads the engine's package map from disk.
pub fn load(app: &mut AppState) {
    let mut map = Map::default();
    let mut names: Vec<PathBuf> = std::fs::read_dir(dir(app)).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "js")).collect();
    names.sort();
    for path in names {
        let Some(name) = path.file_stem().and_then(|s| s.to_str()).filter(|n| valid_name(n)) else { continue };
        match std::fs::read_to_string(&path) {
            Ok(src) => { map.insert(name.to_owned(), src); }
            Err(e) => app.toasts.error(format!("Package {name} not loaded: {e}")),
        }
    }
    app.engine.packages = Arc::new(map);
}

pub fn save(app: &mut AppState, name: &str, source: &str) {
    if !valid_name(name) { return app.toasts.error("Package names use letters, digits, '-', '_', '.' and '@'."); }
    if let Err(e) = write_atomic(&dir(app).join(format!("{name}.js")), source.as_bytes()) { return app.toasts.error(format!("Package not saved: {e}")); }
    reload_after(app, name);
}

/// Reloads after the user changed the package `name`.
fn reload_after(app: &mut AppState, name: &str) {
    let before = app.engine.packages.clone();
    load(app);
    // This may also bring in other files that changed meanwhile; those are not the user's doing.
    let others = |m: &Map| m.iter().filter(|(k, _)| *k != name).map(|(k, v)| (k.clone(), v.clone())).collect::<Map>();
    if others(&before) == others(&app.engine.packages) { app.monitors_saved_here(); } else { app.monitors_changed_outside(); }
}

fn select(app: &mut AppState, name: &str) {
    app.data.packages.draft = app.engine.packages.get(name).cloned().unwrap_or_default();
    app.data.packages.selected = Some(name.into());
}

const TEMPLATE: &str = "// Shared code for your scripts.\nmodule.exports = {\n    greet: (name) => `hello ${name}`,\n};\n";

fn create(app: &mut AppState) {
    let name = app.data.packages.new_name.trim().to_owned();
    if !valid_name(&name) { return app.toasts.error("Enter a name using letters, digits, '-', '_', '.' or '@'."); }
    if app.engine.packages.contains_key(&name) { return select(app, &name); }
    save(app, &name, TEMPLATE);
    app.data.packages.new_name.clear();
    select(app, &name);
}

pub fn ui(ui: &mut Ui, app: &mut AppState) {
    let p = pal(ui.ctx());
    if app.data.packages.selected.as_ref().is_none_or(|n| !app.engine.packages.contains_key(n)) && let Some(n) = app.engine.packages.keys().next().cloned() { select(app, &n); }
    egui::Panel::left("packages").resizable(true).default_size(230.0).size_range(170.0..=360.0).frame(Frame::new().inner_margin(Margin { left: 0, right: 10, top: 0, bottom: 0 })).show(ui, |ui| {
        ui.take_available_space();
        let mut go = false;
        ui.horizontal(|ui| {
            let w = ui.available_width() - 40.0;
            let r = widgets::input(ui, &mut app.data.packages.new_name, "new-package", w);
            go = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            go |= widgets::icon_button(ui, Icon::Plus, "Create package").clicked();
        });
        if go { create(app); }
        ui.add_space(6.0);
        egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            for name in app.engine.packages.keys().cloned().collect::<Vec<_>>() {
                let on = app.data.packages.selected.as_ref() == Some(&name);
                let (rect, r) = widgets::row(ui, theme::ROW, on);
                widgets::paint_text(ui.painter(), egui::pos2(rect.left() + 8.0, rect.center().y), rect.width() - 16.0, &name, theme::mono(12.0), p.text);
                if r.clicked() { select(app, &name); }
            }
        });
    });
    egui::CentralPanel::default().frame(Frame::new().inner_margin(Margin { left: 12, right: 0, top: 0, bottom: 0 })).show(ui, |ui| {
        let Some(name) = app.data.packages.selected.clone().filter(|n| app.engine.packages.contains_key(n)) else {
            return widgets::empty_state(ui, Icon::Code, "Reusable script packages", "Name a package on the left to create it. Any pre-request or test script can then load it with pm.require('name').");
        };
        let dirty = app.engine.packages.get(&name).is_some_and(|s| *s != app.data.packages.draft);
        ui.horizontal(|ui| {
            ui.label(RichText::new(format!("pm.require('{name}')")).monospace().color(p.dim));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if widgets::icon_button(ui, Icon::Trash, "Delete package").clicked() {
                    let n = name.clone();
                    app.confirm = Some(Confirm::new("Delete package?", format!("Scripts that require “{n}” will fail."), "Delete", move |app| {
                        if let Err(e) = std::fs::remove_file(dir(app).join(format!("{n}.js"))) { app.toasts.error(format!("Not deleted: {e}")); }
                        app.data.packages.selected = None;
                        reload_after(app, &n);
                    }).danger());
                }
                ui.add_enabled_ui(dirty, |ui| {
                    if widgets::button(ui, Kind::Primary, Some(Icon::Save), "Save").clicked() {
                        let draft = app.data.packages.draft.clone();
                        save(app, &name, &draft);
                    }
                });
                if dirty { widgets::chip(ui, "unsaved", p.warn); }
            });
        });
        ui.add_space(4.0);
        ui.allocate_ui(vec2(ui.available_width(), ui.available_height()), |ui| {
            code::Code::new(egui::Id::unique(("package", &name)), Lang::JavaScript).show(ui, &mut app.data.packages.draft);
        });
    });
}

pub fn demo(app: &mut AppState) {
    let mut map = Map::default();
    map.insert("auth-helpers".into(), "// Signs a request body for the billing service.\nconst crypto = require('crypto-js');\n\nmodule.exports = {\n    sign(body, secret) {\n        return crypto.HmacSHA256(body, secret).toString();\n    },\n};\n".into());
    map.insert("assertions".into(), TEMPLATE.into());
    app.engine.packages = Arc::new(map);
}
