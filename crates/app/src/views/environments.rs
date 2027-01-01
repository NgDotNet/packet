use crate::{state::{Action, AppState, TabKind}, theme::{self, pal}, views::dialogs::Dialog, widgets::{self, Icon, confirm::Confirm, icons}};
use packet_core::new_id;
use eframe::egui::{self, Rect, Sense, Ui, pos2, vec2};

pub fn ui(ui: &mut Ui, app: &mut AppState) {
    let p = pal(ui.ctx());
    ui.horizontal(|ui| {
        ui.label(theme::semibold("Environments").size(14.0));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if widgets::icon_button(ui, Icon::Import, "Import").clicked() { app.actions.push(Action::Import); }
            if widgets::icon_button(ui, Icon::Plus, "New environment").clicked() { app.actions.push(Action::NewEnvironment); }
        });
    });
    widgets::search_field(ui, &mut app.sidebar.env_search, "Search environments", egui::Id::unique("sidebar-search"));
    ui.add_space(2.0);
    ui.spacing_mut().item_spacing.y = 1.0;
    let open = app.active_tab().and_then(|t| match &t.kind { TabKind::Env(e) => Some(e.env.clone()), _ => None });

    let (rect, r) = widgets::row(ui, 32.0, open == Some(None));
    icons::paint(ui.painter(), Rect::from_min_size(rect.left_center() + vec2(8.0, -7.0), vec2(14.0, 14.0)), Icon::Globe, p.dim);
    widgets::paint_text(ui.painter(), rect.left_center() + vec2(30.0, 0.0), 200.0, "Globals", theme::ui_font(13.0), p.text);
    r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, "Globals"));
    if r.clicked() { app.open_env(None, r.double_clicked()); }
    ui.add_space(6.0);

    let q = app.sidebar.env_search.to_lowercase();
    let envs: Vec<(String, String, usize, String)> = app.ws.environments.iter().filter(|e| e.name.to_lowercase().contains(&q)).map(|e| (e.id.clone(), e.name.clone(), e.variables.len(), e.color.clone())).collect();
    if app.ws.environments.is_empty() {
        widgets::empty_state(ui, Icon::Env, "No environments", "Switch between sets of variables such as staging and production.");
        return;
    }
    egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
        for (id, name, count, color) in envs {
            let active = app.ws.active_env.as_deref() == Some(&id);
            let selected = open == Some(Some(id.clone()));
            let (rect, r) = widgets::row(ui, 32.0, selected);
            icons::paint(ui.painter(), Rect::from_min_size(rect.left_center() + vec2(8.0, -7.0), vec2(14.0, 14.0)), Icon::Env, if active { p.accent } else { p.dim });
            widgets::paint_text(ui.painter(), rect.left_center() + vec2(30.0, 0.0), rect.width() - 70.0, &name, theme::ui_font(13.0), p.text);
            r.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, selected, &name));
            if let Some(c) = crate::views::envtools::color(&color) { ui.painter().circle_filled(pos2(rect.right() - 38.0, rect.center().y), 4.0, c); }
            let check = Rect::from_min_size(pos2(rect.right() - 28.0, rect.center().y - 11.0), vec2(22.0, 22.0));
            let c = ui.interact(check, r.id.with("active"), Sense::click()).on_hover_text(if active { "Active environment" } else { "Set active" });
            if active || ui.rect_contains_pointer(rect) { icons::paint(ui.painter(), check.shrink(4.0), Icon::Check, if active { p.success } else { p.faint }); }
            if c.clicked() { app.set_active_env((!active).then(|| id.clone())); }
            else if r.clicked() { app.open_env(Some(&id), r.double_clicked()); }
            r.on_hover_text(format!("{count} variable(s)")).context_menu(|ui| {
                ui.set_min_width(180.0);
                if ui.button("Set as active").clicked() { app.set_active_env(Some(id.clone())); ui.close(); }
                if ui.button("Rename").clicked() { app.dialog = Some(Dialog::rename_env(id.clone(), name.clone())); ui.close(); }
                if ui.button("Duplicate").clicked() {
                    if let Some(mut e) = app.ws.environments.iter().find(|e| e.id == id).cloned() {
                        e.id = new_id();
                        e.name = format!("{} copy", e.name);
                        let eid = e.id.clone();
                        app.ws.environments.push(e);
                        app.save_environment(&eid);
                    }
                    ui.close();
                }
                if ui.button("Export…").clicked() {
                    if let Some(e) = app.ws.environments.iter().find(|e| e.id == id) {
                        app.bg.save_as(&format!("{name}.environment.json"), packet_convert::export::environment(e).into_bytes());
                    }
                    ui.close();
                }
                ui.separator();
                if ui.button("Delete").clicked() {
                    let id = id.clone();
                    app.confirm = Some(Confirm::new("Delete environment?", format!("“{name}” moves to the trash."), "Delete", move |app| {
                        if let Err(e) = app.store.delete_environment(&id) { app.toasts.error(format!("Delete failed: {e}")); return; }
                        app.ws.environments.retain(|e| e.id != id);
                        if app.ws.active_env.as_ref() == Some(&id) { app.set_active_env(None); }
                        app.drop_tabs(|t| matches!(&t.kind, TabKind::Env(e) if e.env.as_ref() == Some(&id)));
                    }).danger());
                    ui.close();
                }
            });
        }
    });
}
