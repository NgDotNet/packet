use crate::{state::{Action, AppState, BottomTab}, theme::{self, pal}, widgets::{self, Icon, icons}};
use eframe::egui::{self, Sense, Ui, vec2};

fn item(ui: &mut Ui, icon: Icon, label: &str, on: bool) -> bool {
    let p = pal(ui.ctx());
    let galley = ui.painter().layout_no_wrap(label.to_string(), theme::ui_font(11.5), if on { p.text } else { p.dim });
    let (rect, r) = ui.allocate_exact_size(vec2(galley.size().x + 30.0, 24.0), Sense::click());
    if r.hovered() || on { ui.painter().rect_filled(rect, theme::RADIUS_SMALL, p.hover); }
    icons::paint(ui.painter(), egui::Rect::from_min_size(rect.left_center() + vec2(7.0, -6.0), vec2(12.0, 12.0)), icon, if on { p.accent } else { p.dim });
    ui.painter().galley(egui::pos2(rect.left() + 24.0, rect.center().y - galley.size().y / 2.0), galley, p.dim);
    r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, label));
    r.clicked()
}

pub fn ui(ui: &mut Ui, app: &mut AppState) {
    let p = pal(ui.ctx());
    ui.horizontal_centered(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        let open = |t| app.ui.console_open && app.ui.bottom_tab == t;
        let (console, find) = (open(BottomTab::Console), open(BottomTab::Find));
        let errors = app.console.iter().filter(|e| e.level == packet_core::Level::Error).count();
        if item(ui, Icon::Console, &if errors > 0 { format!("Console ({errors} error{})", if errors == 1 { "" } else { "s" }) } else { "Console".into() }, console) { app.actions.push(Action::ToggleConsole); }
        if item(ui, Icon::Find, "Find and replace", find) { app.actions.push(Action::FindReplace); }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if widgets::icon_button_sized(ui, Icon::Columns, "Toggle two-pane view", 24.0, app.settings.two_pane).clicked() { app.actions.push(Action::ToggleTwoPane); }
            if item(ui, Icon::Trash, "Trash", false) { app.actions.push(Action::Trash); }
            if item(ui, Icon::Cookie, "Cookies", false) { app.actions.push(Action::Cookies); }
            ui.add_space(8.0);
            environment_picker(ui, app);
            ui.label(egui::RichText::new("Environment").size(11.5).color(p.faint));
        });
    });
}

fn environment_picker(ui: &mut Ui, app: &mut AppState) {
    let name = app.active_env().map(|e| e.name.clone()).unwrap_or_else(|| "No environment".into());
    let p = pal(ui.ctx());
    let (rect, r) = ui.allocate_exact_size(vec2(160.0, 22.0), Sense::click());
    ui.painter().rect(rect, theme::RADIUS_SMALL, if r.hovered() { p.hover } else { p.surface }, egui::Stroke::new(1.0, p.border_strong), egui::StrokeKind::Inside);
    widgets::paint_text(ui.painter(), rect.left_center() + vec2(9.0, 0.0), rect.width() - 30.0, &name, theme::ui_font(11.5), p.text);
    icons::paint(ui.painter(), egui::Rect::from_center_size(rect.right_center() - vec2(12.0, 0.0), vec2(12.0, 12.0)), Icon::ChevronDown, p.dim);
    r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &name));
    egui::Popup::menu(&r).show(|ui| {
        ui.set_min_width(220.0);
        let current = app.ws.active_env.clone();
        if ui.radio(current.is_none(), "No environment").clicked() { app.set_active_env(None); ui.close(); }
        let envs: Vec<(String, String)> = app.ws.environments.iter().map(|e| (e.id.clone(), e.name.clone())).collect();
        for (id, name) in envs {
            if ui.radio(current.as_deref() == Some(&id), name).clicked() { app.set_active_env(Some(id)); ui.close(); }
        }
        ui.separator();
        if ui.button("Globals").clicked() { app.actions.push(Action::Globals); ui.close(); }
        if ui.button("New environment").clicked() { app.actions.push(Action::NewEnvironment); ui.close(); }
    });
}
