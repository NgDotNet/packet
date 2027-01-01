//! Top bar: application menu, workspace, universal search and primary actions.
use crate::{state::{Action, AppState, protocols}, theme::{self, pal}, views::{dialogs::{Dialog, Prompt, workspaces}, reveal, shortcuts}, widgets::confirm::Confirm, widgets::{self, Icon, icons}};
use packet_core::{Body, Request, store::Store};
use eframe::egui::{self, Sense, Stroke, Ui, vec2};

fn item(ui: &mut Ui, app: &mut AppState, label: &str, a: Action) {
    let sc = shortcuts::text(ui.ctx(), a);
    if ui.add(egui::Button::new(label).shortcut_text(sc)).clicked() { app.actions.push(a); ui.close(); }
}

pub fn menu(ui: &mut Ui, app: &mut AppState) {
    use Action::*;
    ui.set_min_width(230.0);
    ui.menu_button("File", |ui| {
        ui.set_min_width(230.0);
        item(ui, app, "New tab", NewTab);
        ui.menu_button("New request", |ui| new_items(ui, app));
        item(ui, app, "New collection", NewCollection);
        item(ui, app, "New environment", NewEnvironment);
        ui.separator();
        item(ui, app, "Import…", Import);
        item(ui, app, "Export…", Export);
        item(ui, app, "Settings", Settings);
        ui.separator();
        item(ui, app, "Close tab", CloseTab);
        item(ui, app, "Force close tab", ForceCloseTab);
        item(ui, app, "Quit", Quit);
    });
    ui.menu_button("Edit", |ui| {
        ui.set_min_width(230.0);
        item(ui, app, "Save", Save);
        item(ui, app, "Save as…", SaveAs);
        item(ui, app, "Save all", SaveAll);
        item(ui, app, "Rename", Rename);
        ui.separator();
        item(ui, app, "Find and replace", FindReplace);
        item(ui, app, "Search everything", Palette);
    });
    ui.menu_button("View", |ui| {
        ui.set_min_width(230.0);
        item(ui, app, "Toggle sidebar", ToggleSidebar);
        item(ui, app, "Toggle two-pane view", ToggleTwoPane);
        item(ui, app, "Console", ToggleConsole);
        ui.separator();
        item(ui, app, "Zoom in", ZoomIn);
        item(ui, app, "Zoom out", ZoomOut);
        item(ui, app, "Reset zoom", ZoomReset);
        ui.menu_button("Theme", |ui| theme_items(ui, app));
    });
    ui.menu_button("Window", |ui| {
        ui.set_min_width(230.0);
        item(ui, app, "Back", Back);
        item(ui, app, "Forward", Forward);
        item(ui, app, "Next tab", NextTab);
        item(ui, app, "Previous tab", PrevTab);
        item(ui, app, "Reopen closed tab", ReopenClosed);
        item(ui, app, "Move tab left", MoveTabLeft);
        item(ui, app, "Move tab right", MoveTabRight);
    });
    ui.menu_button("Help", |ui| {
        ui.set_min_width(230.0);
        item(ui, app, "Keyboard shortcuts", Shortcuts);
        item(ui, app, "Cookie manager", Cookies);
        item(ui, app, "Trash", Trash);
    });
}

pub fn theme_items(ui: &mut Ui, app: &mut AppState) {
    let system = [("system", "System default")];
    for (id, name) in system.into_iter().chain(theme::PALETTES.iter().map(|p| (p.id, p.name))) {
        if ui.radio(app.settings.theme == id, name).clicked() { app.settings.theme = id.into(); app.settings_changed(); ui.close(); }
    }
}

pub fn new_items(ui: &mut Ui, app: &mut AppState) {
    ui.set_min_width(180.0);
    for (name, proto) in protocols() {
        let badge = crate::state::method_label(&Request { protocol: proto.clone(), method: "HTTP".into(), ..Default::default() });
        if crate::views::stream::new_menu_item(ui, name, &badge) { app.new_protocol(name, proto); ui.close(); }
    }
    if crate::views::stream::new_menu_item(ui, "GraphQL", "GQL") {
        let body = Body::GraphQl { query: String::new(), variables: String::new(), operation: String::new() };
        app.new_request(Request { name: "Untitled GraphQL".into(), method: "POST".into(), body, ..Default::default() });
    }
}

pub fn ui(ui: &mut Ui, app: &mut AppState) {
    let p = pal(ui.ctx());
    ui.horizontal_centered(|ui| {
        let (logo, r) = ui.allocate_exact_size(vec2(30.0, 30.0), Sense::click());
        ui.painter().rect_filled(logo, 9, p.accent);
        icons::paint(ui.painter(), logo.shrink(7.0), Icon::Send, p.on_accent);
        egui::Popup::menu(&r).show(|ui| menu(ui, app));
        r.on_hover_text("Menu");
        ui.label(theme::semibold("Packet").size(15.0));
        ui.add_space(8.0);
        workspace_picker(ui, app);
        if widgets::icon_button(ui, Icon::Sidebar, &shortcuts::tip(ui.ctx(), "Toggle sidebar", Action::ToggleSidebar)).clicked() { app.actions.push(Action::ToggleSidebar); }

        // Search box, centred in the window when there is room.
        let w = 340.0_f32.min(ui.available_width() - 260.0);
        if w > 120.0 {
            let gap = (ui.ctx().content_rect().center().x - w / 2.0 - ui.cursor().min.x).clamp(0.0, (ui.available_width() - w - 240.0).max(0.0));
            ui.add_space(gap);
            let (rect, r) = ui.allocate_exact_size(vec2(w, 30.0), Sense::click());
            ui.painter().rect(rect, theme::RADIUS, p.surface, Stroke::new(1.0, if r.hovered() { p.border_strong } else { p.border }), egui::StrokeKind::Inside);
            icons::paint(ui.painter(), egui::Rect::from_min_size(rect.left_center() + vec2(10.0, -7.0), vec2(14.0, 14.0)), Icon::Search, p.faint);
            ui.painter().text(rect.left_center() + vec2(32.0, 0.0), egui::Align2::LEFT_CENTER, "Search requests and commands", theme::ui_font(12.5), p.faint);
            ui.painter().text(rect.right_center() - vec2(10.0, 0.0), egui::Align2::RIGHT_CENTER, shortcuts::text(ui.ctx(), Action::Palette), theme::ui_font(12.0), p.faint);
            if r.clicked() { app.actions.push(Action::Palette); }
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if widgets::icon_button_sized(ui, Icon::Settings, &shortcuts::tip(ui.ctx(), "Settings", Action::Settings), 30.0, false).clicked() { app.actions.push(Action::Settings); }
            if widgets::icon_button_sized(ui, Icon::Cookie, "Cookies", 30.0, false).clicked() { app.actions.push(Action::Cookies); }
            if widgets::button(ui, widgets::Kind::Secondary, Some(Icon::Import), "Import").clicked() { app.actions.push(Action::Import); }
            let new = widgets::button(ui, widgets::Kind::Primary, Some(Icon::Plus), "New");
            egui::Popup::menu(&new).show(|ui| {
                new_items(ui, app);
                ui.separator();
                item(ui, app, "Collection", Action::NewCollection);
                item(ui, app, "Environment", Action::NewEnvironment);
            });
        });
    });
}

fn workspace_picker(ui: &mut Ui, app: &mut AppState) {
    let name = if app.ws.name.is_empty() { "My workspace".to_string() } else { app.ws.name.clone() };
    let r = widgets::button(ui, widgets::Kind::Ghost, Some(Icon::ChevronDown), &name);
    egui::Popup::menu(&r).show(|ui| workspace_menu(ui, app));
}

fn workspace_menu(ui: &mut Ui, app: &mut AppState) {
    ui.set_min_width(240.0);
    for w in app.workspaces.clone() {
        let on = w.path == app.store.root;
        if ui.radio(on, &w.name).on_hover_text(w.path.display().to_string()).clicked() && !on {
            if w.external { open_workspace(app, w.path, None); } else { switch_workspace(app, &w.name); }
            ui.close();
        }
    }
    ui.separator();
    if ui.button("New workspace…").clicked() { app.dialog = Some(Dialog::new_workspace()); ui.close(); }
    if ui.button("Open folder as workspace…").clicked() {
        app.bg.pick_folder(|app, path| {
            if !app.persist { return app.toasts.info("Workspaces are fixed in demo mode"); }
            if let Err(e) = Store::remember_workspace(&path) { app.toasts.error(format!("The folder will not stay in the list: {e:#}")); }
            open_workspace(app, path, None);
            // The settings hold the list of added folders.
            app.settings.workspace_dirs = Store::load_settings().workspace_dirs;
        });
        ui.close();
    }
    if ui.button("Rename workspace…").clicked() {
        app.dialog = Some(Dialog::Prompt { title: "Rename workspace", value: app.ws.name.clone(), kind: Prompt::RenameWorkspace });
        ui.close();
    }
    let added: Vec<_> = app.workspaces.iter().filter(|w| w.external).cloned().collect();
    if !added.is_empty() {
        ui.menu_button("Remove from list", |ui| {
            for w in added {
                if ui.button(&w.name).on_hover_text("The files stay in the folder").clicked() {
                    workspaces::forget(app, &w.path);
                    app.settings.workspace_dirs = Store::load_settings().workspace_dirs;
                    ui.close();
                }
            }
        });
    }
    ui.separator();
    if ui.button("Back up to ZIP…").clicked() { app.dialog = Some(Dialog::Backup { include: false }); ui.close(); }
    if ui.button("Restore from ZIP…").clicked() { workspaces::pick_restore(app); ui.close(); }
    ui.separator();
    if ui.button(reveal::REVEAL).clicked() { reveal::reveal(app, app.store.root.clone()); ui.close(); }
    if ui.button(reveal::TERMINAL).clicked() { reveal::terminal(app, app.store.root.clone()); ui.close(); }
}

pub fn switch_workspace(app: &mut AppState, name: &str) {
    if !app.persist { return app.toasts.info("Workspaces are fixed in demo mode"); }
    open_workspace(app, Store::app_dir().join("workspaces").join(name), Some(name.to_string()));
}

/// Replaces the whole state with that of another (or a freshly loaded) workspace.
pub fn install(app: &mut AppState, store: Store, ws: packet_core::store::Workspace) {
    app.shutdown();
    let mut fresh = AppState::new(store, ws, app.settings.clone(), app.bg.handle.clone(), app.bg.ctx.clone(), app.persist);
    // Anything already on its way to the old state is dropped with it.
    fresh.files.update = std::mem::take(&mut app.files.update);
    fresh.files.update.checking = false;
    fresh.engine.vault = Default::default();
    *app = fresh;
}

pub fn open_workspace(app: &mut AppState, path: std::path::PathBuf, name: Option<String>) {
    ask_before_leaving(app, move |app| leave_for(app, path, name));
}

/// Runs `go`, after asking when unsaved editors would be lost by leaving the workspace.
pub fn ask_before_leaving(app: &mut AppState, go: impl FnOnce(&mut AppState) + 'static) {
    let lost = app.unsaved_editors();
    if lost.is_empty() { return go(app); }
    app.confirm = Some(Confirm::new("Leave and lose unsaved changes?", format!("Not saved: {}.", lost.join(", ")), "Leave anyway", go).danger());
}

fn leave_for(app: &mut AppState, path: std::path::PathBuf, name: Option<String>) {
    app.save_ui_state();
    match crate::state::workspace::load(&path) {
        Ok((store, mut ws)) => {
            if let Some(n) = name { ws.name = n; }
            install(app, store, ws);
            // Not remembered until it can be opened as it is.
            workspaces::remember_last(app);
        }
        Err(e) => app.toasts.error(format!("Could not open workspace: {e:#}")),
    }
}
