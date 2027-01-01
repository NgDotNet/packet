use crate::{state::{Action, AppState, EnvTab}, theme::pal, widgets::{self, Icon, kvtable::Table}};
use eframe::egui::{self, Ui};

pub fn ui(ui: &mut Ui, app: &mut AppState, e: &mut EnvTab) {
    let p = pal(ui.ctx());
    let vars = app.var_ctx(None);
    let globals = e.env.is_none();
    ui.horizontal(|ui| {
        widgets::icon_label(ui, if globals { Icon::Globe } else { Icon::Env }, p.accent, 20.0);
        ui.add_enabled(!globals, egui::TextEdit::singleline(&mut e.draft.name).font(egui::TextStyle::Heading).frame(egui::Frame::NONE).desired_width(360.0));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if widgets::button(ui, widgets::Kind::Secondary, Some(Icon::Save), "Save").clicked() { app.actions.push(Action::Save); }
            if let Some(id) = &e.env {
                let active = app.ws.active_env.as_ref() == Some(id);
                if active { widgets::chip(ui, "Active", p.success); }
                else if widgets::primary(ui, "Set active").clicked() { app.set_active_env(Some(id.clone())); }
            }
            if widgets::button(ui, widgets::Kind::Ghost, Some(Icon::Export), "Export").clicked() {
                app.bg.save_as(&format!("{}.environment.json", e.draft.name), packet_convert::export::environment(&e.draft).into_bytes());
            }
        });
    });
    if !globals {
        let mut all = app.ws.environments.clone();
        if let Some(x) = all.iter_mut().find(|x| x.id == e.draft.id) { *x = e.draft.clone(); }
        crate::views::envtools::settings(ui, &mut e.draft, &all);
    }
    widgets::hint(ui, "The current value is used when sending. The initial value is what gets shared or exported.");
    ui.horizontal(|ui| {
        if widgets::secondary(ui, "Persist all").on_hover_text("Copy current values into initial values").clicked() { for v in &mut e.draft.variables { v.initial = v.value.clone(); } }
        if widgets::secondary(ui, "Reset all").on_hover_text("Copy initial values into current values").clicked() { for v in &mut e.draft.variables { v.value = v.initial.clone(); } }
    });
    ui.add_space(4.0);
    egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
        Table::new(egui::Id::unique(("env", &e.draft.id))).vars(&vars).key_label("Variable").show_tight(ui, &mut e.draft.variables);
        if !globals { crate::views::envtools::inherited(ui, &e.draft, &app.ws.environments); }
    });
}
