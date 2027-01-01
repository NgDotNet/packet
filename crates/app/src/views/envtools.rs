//! Environment colours, inheritance and the pickers for workspace and collection environments.
use crate::{state::{Action, AppState, TabKind}, theme::{self, pal}, widgets::{self, Icon, icons}};
use packet_core::*;
use eframe::egui::{self, Color32, RichText, Sense, Ui, vec2};
use std::collections::HashSet;

pub const COLORS: [(&str, &str); 6] = [("Red", "#d9534f"), ("Orange", "#e8863a"), ("Yellow", "#d4a72c"), ("Green", "#3fa66a"), ("Blue", "#3b82d6"), ("Purple", "#8b62d9")];

pub fn color(hex: &str) -> Option<Color32> {
    let h = hex.strip_prefix('#')?;
    if h.len() != 6 || !h.is_ascii() { return None; }
    let n = u32::from_str_radix(h, 16).ok()?;
    Some(Color32::from_rgb((n >> 16) as u8, (n >> 8) as u8, n as u8))
}

/// The environment chosen for a collection, if it still exists.
pub fn collection_env<'a>(app: &'a AppState, collection: &str) -> Option<&'a Environment> {
    let id = app.ws.collection_envs.get(collection)?;
    app.collection(collection)?.environments.iter().find(|e| &e.id == id)
}

pub fn set_collection_env(app: &mut AppState, collection: &str, env: Option<Id>) {
    match env { Some(e) => { app.ws.collection_envs.insert(collection.into(), e); } None => { app.ws.collection_envs.shift_remove(collection); } }
    app.save_misc();
}

/// Names whose values must stay masked on screen, including inherited ones.
pub fn secret_names(app: &AppState, collection: Option<&Collection>) -> HashSet<String> {
    let mut all: Vec<Variable> = app.ws.globals.clone();
    if let Some(id) = &app.ws.active_env { all.extend(effective_variables(&app.ws.environments, id)); }
    if let Some(c) = collection {
        all.extend(c.variables.clone());
        if let Some(id) = app.ws.collection_envs.get(&c.id) { all.extend(effective_variables(&c.environments, id)); }
    }
    all.into_iter().filter(|v| v.secret).map(|v| v.key).collect()
}

/// `candidate` may be inherited by `env` without forming a loop.
pub fn can_extend(all: &[Environment], env: &str, candidate: &str) -> bool {
    let mut next = Some(candidate);
    for _ in 0..=all.len() {
        let Some(id) = next else { return true };
        if id == env { return false; }
        next = all.iter().find(|e| e.id == id).and_then(|e| e.extends.as_deref());
    }
    false
}

pub fn dot(ui: &mut Ui, hex: &str) {
    let (rect, _) = ui.allocate_exact_size(vec2(10.0, 10.0), Sense::hover());
    match color(hex) {
        Some(c) => { ui.painter().circle_filled(rect.center(), 4.5, c); }
        None => { ui.painter().circle_stroke(rect.center(), 4.0, egui::Stroke::new(1.0, pal(ui.ctx()).faint)); }
    }
}

/// Colour swatches and the "inherits from" chooser.
pub fn settings(ui: &mut Ui, env: &mut Environment, all: &[Environment]) {
    let p = pal(ui.ctx());
    widgets::form_row(ui, "Colour", |ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        for (name, hex) in std::iter::once(("No colour", "")).chain(COLORS) {
            let (rect, r) = ui.allocate_exact_size(vec2(22.0, 22.0), Sense::click());
            let on = env.color.eq_ignore_ascii_case(hex);
            match color(hex) {
                Some(c) => { ui.painter().circle_filled(rect.center(), 7.0, c); }
                None => { icons::paint(ui.painter(), rect.shrink(5.0), Icon::Close, p.faint); }
            }
            if on || r.hovered() { ui.painter().circle_stroke(rect.center(), 10.0, egui::Stroke::new(1.5, if on { p.accent } else { p.border_strong })); }
            r.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, on, name));
            if r.on_hover_text(name).clicked() { env.color = hex.into(); }
        }
    });
    widgets::form_row(ui, "Inherits from", |ui| {
        let shown = env.extends.as_ref().and_then(|id| all.iter().find(|e| &e.id == id)).map_or("Nothing", |e| e.name.as_str()).to_string();
        widgets::combo(("extends", &env.id)).width(220.0).selected_text(shown).show_ui(ui, |ui| {
            ui.selectable_value(&mut env.extends, None, "Nothing");
            for e in all.iter().filter(|e| e.id != env.id) {
                let ok = can_extend(all, &env.id, &e.id);
                let r = ui.add_enabled(ok, egui::Button::selectable(env.extends.as_ref() == Some(&e.id), &e.name)).on_disabled_hover_text("It already inherits from this environment");
                if r.clicked() { env.extends = Some(e.id.clone()); }
            }
        });
    });
}

/// Variables that come from the parent chain and are not overridden here, greyed.
pub fn inherited(ui: &mut Ui, env: &Environment, all: &[Environment]) {
    let Some(parent) = &env.extends else { return };
    let rows: Vec<Variable> = effective_variables(all, parent).into_iter()
        .filter(|v| v.enabled && !v.key.is_empty() && !env.variables.iter().any(|o| o.enabled && o.key == v.key)).collect();
    if rows.is_empty() { return; }
    let p = pal(ui.ctx());
    ui.add_space(10.0);
    widgets::caption(ui, "Inherited (add a row with the same name to override)");
    egui::Grid::new(("inherited", &env.id)).num_columns(2).spacing([24.0, 4.0]).show(ui, |ui| {
        for v in rows {
            ui.label(RichText::new(&v.key).monospace().color(p.faint));
            ui.label(RichText::new(if v.secret { "••••••••".into() } else { v.value.chars().take(80).collect::<String>() }).monospace().color(p.faint));
            ui.end_row();
        }
    });
}

fn button(ui: &mut Ui, name: &str, hex: &str, width: f32) -> egui::Response {
    let p = pal(ui.ctx());
    let (rect, r) = ui.allocate_exact_size(vec2(width, 22.0), Sense::click());
    ui.painter().rect(rect, theme::RADIUS_SMALL, if r.hovered() { p.hover } else { p.surface }, egui::Stroke::new(1.0, color(hex).unwrap_or(p.border_strong)), egui::StrokeKind::Inside);
    let mut x = 9.0;
    if let Some(c) = color(hex) {
        ui.painter().circle_filled(rect.left_center() + vec2(11.0, 0.0), 4.0, c);
        x = 21.0;
    }
    widgets::paint_text(ui.painter(), rect.left_center() + vec2(x, 0.0), rect.width() - x - 22.0, name, theme::ui_font(11.5), p.text);
    icons::paint(ui.painter(), egui::Rect::from_center_size(rect.right_center() - vec2(12.0, 0.0), vec2(12.0, 12.0)), Icon::ChevronDown, p.dim);
    r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, name));
    r
}

fn entry(ui: &mut Ui, on: bool, e: &Environment) -> bool {
    ui.horizontal(|ui| {
        dot(ui, &e.color);
        ui.radio(on, &e.name).clicked()
    }).inner
}

/// Status bar pickers; drawn in a right-to-left row.
pub fn picker(ui: &mut Ui, app: &mut AppState) {
    let p = pal(ui.ctx());
    let (name, hex) = app.active_env().map_or(("No environment".to_string(), String::new()), |e| (e.name.clone(), e.color.clone()));
    let r = button(ui, &name, &hex, 160.0);
    egui::Popup::menu(&r).show(|ui| {
        ui.set_min_width(220.0);
        let current = app.ws.active_env.clone();
        if ui.radio(current.is_none(), "No environment").clicked() { app.set_active_env(None); ui.close(); }
        let envs = app.ws.environments.clone();
        for e in &envs { if entry(ui, current.as_ref() == Some(&e.id), e) { app.set_active_env(Some(e.id.clone())); ui.close(); } }
        ui.separator();
        if ui.button("Globals").clicked() { app.actions.push(Action::Globals); ui.close(); }
        if ui.button("New environment").clicked() { app.actions.push(Action::NewEnvironment); ui.close(); }
    });
    ui.label(RichText::new("Environment").size(11.5).color(p.faint));

    let collection = app.active_tab().and_then(|t| match &t.kind { TabKind::Request(r) => r.collection.clone(), TabKind::Container(c) => Some(c.collection.clone()), _ => None });
    let Some(id) = collection else { return };
    let Some(envs) = app.collection(&id).map(|c| c.environments.clone()).filter(|e| !e.is_empty()) else { return };
    ui.add_space(8.0);
    let (name, hex) = collection_env(app, &id).map_or(("None".to_string(), String::new()), |e| (e.name.clone(), e.color.clone()));
    let r = button(ui, &name, &hex, 130.0);
    egui::Popup::menu(&r).show(|ui| {
        ui.set_min_width(220.0);
        widgets::hint(ui, "Its values override the workspace environment.");
        let current = app.ws.collection_envs.get(&id).cloned();
        if ui.radio(current.is_none(), "None").clicked() { set_collection_env(app, &id, None); ui.close(); }
        for e in &envs { if entry(ui, current.as_ref() == Some(&e.id), e) { set_collection_env(app, &id, Some(e.id.clone())); ui.close(); } }
    });
    ui.label(RichText::new("Collection env").size(11.5).color(p.faint));
}

/// Coloured band naming the environment in use, so production is hard to miss.
pub fn strip(ui: &mut Ui, app: &AppState, collection: Option<&str>) {
    let env = collection.and_then(|c| collection_env(app, c)).filter(|e| color(&e.color).is_some())
        .or_else(|| app.active_env().filter(|e| color(&e.color).is_some()));
    let Some((env, c)) = env.and_then(|e| color(&e.color).map(|c| (e, c))) else { return };
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 16.0), Sense::hover());
    ui.painter().rect_filled(rect, 4, theme::alpha(c, 34));
    ui.painter().rect_filled(egui::Rect::from_min_size(rect.min, vec2(4.0, rect.height())), 2, c);
    widgets::paint_text(ui.painter(), rect.left_center() + vec2(12.0, 0.0), rect.width() - 16.0, &format!("Environment: {}", env.name), theme::ui_font(11.5), pal(ui.ctx()).text);
}
