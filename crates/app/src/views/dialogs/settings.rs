//! Settings pages (general, themes, shortcuts, data, certificates, proxy, about) and the trash.
use crate::{state::AppState, theme::{self, pal}, views::{reqsettings, shortcuts}, widgets::{self, Icon}};
use packet_core::{store::{Store, Trashed}, *};
use eframe::egui::{self, RichText, Stroke, Ui, vec2};

#[derive(Default)]
pub struct State { pub page: usize, pub cert: ClientCert }

const PAGES: [&str; 7] = ["General", "Themes", "Shortcuts", "Data", "Certificates", "Proxy", "About"];

pub fn ui(ui: &mut Ui, app: &mut AppState, s: &mut State) {
    let h = (ui.ctx().content_rect().height() - 190.0).min(540.0);
    ui.horizontal_top(|ui| {
        ui.vertical(|ui| {
            ui.set_width(140.0);
            ui.spacing_mut().item_spacing.y = 2.0;
            let p = pal(ui.ctx());
            for (i, name) in PAGES.iter().enumerate() {
                let (rect, r) = widgets::row(ui, 30.0, s.page == i);
                ui.painter().text(rect.left_center() + vec2(10.0, 0.0), egui::Align2::LEFT_CENTER, name, theme::ui_font(13.0), if s.page == i { p.text } else { p.dim });
                r.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, s.page == i, *name));
                if r.clicked() { s.page = i; }
            }
        });
        ui.add_space(12.0);
        ui.vertical(|ui| {
            ui.set_width(ui.available_width());
            egui::ScrollArea::vertical().id_salt(("settings", s.page)).max_height(h).min_scrolled_height(h).auto_shrink([false, false]).show(ui, |ui| {
                let before = app.settings.clone();
                match s.page {
                    0 => general(ui, app),
                    1 => themes(ui, app),
                    2 => keys(ui, app),
                    3 => data(ui, app),
                    4 => certificates(ui, app, s),
                    5 => proxy(ui, &mut app.settings.proxy),
                    _ => about(ui),
                }
                if app.settings != before { app.settings_changed(); }
            });
        });
    });
}

fn general(ui: &mut Ui, app: &mut AppState) {
    let a = &mut app.settings;
    widgets::caption(ui, "Requests");
    reqsettings::editor(ui, &mut a.request, None);
    ui.checkbox(&mut a.send_no_cache, "Send a no-cache header");
    ui.checkbox(&mut a.send_request_id, "Send a request identifier header");
    ui.checkbox(&mut a.save_history, "Record history");
    ui.checkbox(&mut a.save_history_responses, "Keep responses in history");
    ui.checkbox(&mut a.confirm_close_unsaved, "Ask before closing unsaved tabs");
    ui.checkbox(&mut app.ui.always_new_tab, "Always open requests in a new tab").on_hover_text("Otherwise a single click reuses the preview tab");
    let a = &mut app.settings;
    widgets::form_row(ui, "Script timeout (ms)", |ui| ui.add(egui::DragValue::new(&mut a.script_timeout_ms).range(100..=600_000)));
    ui.add_space(10.0);
    widgets::caption(ui, "Files");
    widgets::form_row(ui, "Working directory", |ui| {
        widgets::input(ui, &mut a.working_dir, "Not set", 260.0);
        if widgets::secondary(ui, "Choose…").clicked() { app.bg.pick_folder(|app, p| { app.settings.working_dir = p.display().to_string(); app.settings_changed(); }); }
    });
    ui.checkbox(&mut a.read_outside_working_dir, "Allow reading files outside the working directory");
    if a.read_outside_working_dir { ui.label(RichText::new("Imported collections can then reference any file on this computer.").size(11.5).color(pal(ui.ctx()).warn)); }
    ui.add_space(10.0);
    widgets::caption(ui, "Interface and editor");
    ui.checkbox(&mut a.two_pane, "Two-pane view");
    ui.checkbox(&mut a.variable_autocomplete, "Variable autocomplete");
    ui.checkbox(&mut app.ui.auto_close, "Auto-close brackets and quotes");
    let a = &mut app.settings;
    ui.checkbox(&mut a.wrap_lines, "Wrap long lines");
    widgets::form_row(ui, "Editor font size", |ui| ui.add(egui::DragValue::new(&mut a.editor_font_size).range(9.0..=28.0).speed(0.2)));
    widgets::form_row(ui, "Indent width", |ui| ui.add(egui::DragValue::new(&mut a.indent).range(1..=8)));
    widgets::form_row(ui, "Indent with", |ui| widgets::segmented(ui, &mut a.indent_tabs, &[(false, "Spaces"), (true, "Tabs")]));
    widgets::form_row(ui, "Zoom", |ui| ui.add(egui::Slider::new(&mut a.zoom, 0.5..=2.5).step_by(0.1).update_while_editing(false)));
}

fn themes(ui: &mut Ui, app: &mut AppState) {
    let p = pal(ui.ctx());
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = vec2(10.0, 10.0);
        let system = theme::by_id("system", ui.input(|i| i.raw.system_theme) != Some(egui::Theme::Light));
        let cards = std::iter::once(("system", "System default", system)).chain(theme::PALETTES.iter().map(|x| (x.id, x.name, *x)));
        for (id, name, q) in cards {
            let on = app.settings.theme == id;
            let (rect, r) = ui.allocate_exact_size(vec2(178.0, 112.0), egui::Sense::click());
            let paint = ui.painter();
            paint.rect(rect, 10, q.bg, Stroke::new(if on { 2.0 } else { 1.0 }, if on { p.accent } else { p.border_strong }), egui::StrokeKind::Inside);
            // A miniature of the window in that palette.
            let inner = rect.shrink(8.0);
            let side = egui::Rect::from_min_size(inner.min, vec2(42.0, 68.0));
            paint.rect_filled(side, 4, q.sidebar);
            for i in 0..4 { paint.rect_filled(egui::Rect::from_min_size(side.min + vec2(5.0, 7.0 + 14.0 * i as f32), vec2(if i % 2 == 0 { 30.0 } else { 22.0 }, 5.0)), 2, q.faint); }
            let bar = egui::Rect::from_min_size(egui::pos2(side.right() + 6.0, inner.top()), vec2(inner.right() - side.right() - 6.0, 16.0));
            paint.rect(bar, 4, q.surface, Stroke::new(1.0, q.border), egui::StrokeKind::Inside);
            paint.rect_filled(egui::Rect::from_min_size(bar.right_top() + vec2(-28.0, 3.0), vec2(24.0, 10.0)), 3, q.accent);
            for (i, c) in [q.info, q.success, q.warn, q.violet].into_iter().enumerate() {
                paint.rect_filled(egui::Rect::from_min_size(egui::pos2(bar.left() + 4.0, bar.bottom() + 9.0 + 11.0 * i as f32), vec2(64.0 - 9.0 * (i % 3) as f32, 5.0)), 2, c);
            }
            paint.text(rect.left_bottom() + vec2(10.0, -14.0), egui::Align2::LEFT_CENTER, name, theme::ui_font(12.5), q.text);
            r.widget_info(|| egui::WidgetInfo::selected(egui::Role::RadioButton, true, on, name));
            if r.clicked() { app.settings.theme = id.into(); }
        }
    });
}

fn keys(ui: &mut Ui, app: &mut AppState) {
    let p = pal(ui.ctx());
    ui.checkbox(&mut app.ui.shortcuts_enabled, "Enable keyboard shortcuts");
    ui.add_space(6.0);
    egui::Grid::new("shortcuts").num_columns(2).striped(true).spacing([40.0, 6.0]).show(ui, |ui| {
        for (a, name, _) in shortcuts::SHORTCUTS {
            if name.ends_with("(alt)") { continue; }
            ui.label(*name);
            ui.label(RichText::new(shortcuts::text(ui.ctx(), *a)).monospace().color(p.dim));
            ui.end_row();
        }
        for (name, keys) in [("Find in editor", "Cmd/Ctrl+F"), ("Editor: toggle comment / format", "Cmd/Ctrl+/ / Cmd/Ctrl+B"), ("Editor: delete / duplicate line", "Cmd/Ctrl+D / Cmd/Ctrl+Shift+D"), ("Editor: indent / outdent", "Tab / Shift+Tab"), ("Editor: fold / unfold block", "Option+L / Option+Shift+L"), ("Editor: fold / unfold all", "Option+0 / Option+Shift+0"), ("Collection tree: duplicate / group / delete", "Cmd/Ctrl+D / G / Delete"), ("Collection tree: move up / down", "Cmd/Ctrl+Shift+Arrows")] {
            ui.label(name);
            ui.label(RichText::new(keys).monospace().color(p.dim));
            ui.end_row();
        }
    });
}

fn data(ui: &mut Ui, app: &mut AppState) {
    widgets::caption(ui, "Vault file");
    ui.add(egui::Label::new(RichText::new(app.vault_path().display().to_string()).monospace()).wrap().selectable(true));
    ui.add_space(10.0);
    widgets::caption(ui, "Workspace folder");
    ui.add(egui::Label::new(RichText::new(app.store.root.display().to_string()).monospace()).wrap().selectable(true));
    widgets::hint(ui, "Plain JSON files, safe to keep under version control. Secrets typed into requests or variables are stored there unencrypted; use the Vault for secrets.");
    ui.add_space(10.0);
    ui.horizontal(|ui| {
        if widgets::secondary(ui, "Export whole workspace…").clicked() {
            let bytes = serde_json::to_vec_pretty(&app.ws).unwrap_or_default();
            app.bg.save_as("workspace.json", bytes);
        }
        if widgets::secondary(ui, "Clear cookies").clicked() { app.jar.0.write().clear(); app.save_cookies(); app.toasts.success("Cookies cleared"); }
    });
}

fn certificates(ui: &mut Ui, app: &mut AppState, s: &mut State) {
    let p = pal(ui.ctx());
    let pick = |ui: &mut Ui, app: &mut AppState, label: &str, value: &mut String, set: fn(&mut AppState, String)| {
        widgets::form_row(ui, label, |ui| {
            widgets::input(ui, value, "Path", 300.0);
            if widgets::secondary(ui, "Choose…").clicked() { app.bg.pick_file(move |app, path| set(app, path.display().to_string())); }
        });
    };
    widgets::caption(ui, "Certificate authorities");
    ui.checkbox(&mut app.settings.ca_enabled, "Trust additional CA certificates (PEM)");
    if app.settings.ca_enabled {
        let mut v = app.settings.ca_file.clone();
        pick(ui, app, "PEM file", &mut v, |app, f| { app.settings.ca_file = f; app.settings_changed(); });
        app.settings.ca_file = v;
    }
    ui.add_space(12.0);
    widgets::caption(ui, "Client certificates");
    let mut remove = None;
    for (i, c) in app.settings.client_certs.iter().enumerate() {
        ui.horizontal(|ui| {
            if widgets::icon_button(ui, Icon::Trash, "Remove").clicked() { remove = Some(i); }
            ui.label(RichText::new(format!("{}:{}", c.host, c.port.unwrap_or(443))).monospace());
            let file = if c.pfx.is_empty() { &c.crt } else { &c.pfx };
            let missing = !std::path::Path::new(file).exists();
            ui.label(RichText::new(if missing { format!("{file} (cannot be read)") } else { file.clone() }).color(if missing { p.error } else { p.dim }));
        });
    }
    if let Some(i) = remove { app.settings.client_certs.remove(i); }
    widgets::card(ui, |ui| {
        widgets::form_row(ui, "Host", |ui| widgets::input(ui, &mut s.cert.host, "api.example.com", 300.0));
        let mut port = s.cert.port.map(|p| p.to_string()).unwrap_or_default();
        widgets::form_row(ui, "Port", |ui| widgets::input(ui, &mut port, "443", 90.0));
        s.cert.port = port.parse().ok();
        // File choosers write back into the dialog that is still open.
        for (label, key) in [("CRT file", 0), ("Key file", 1), ("PFX file", 2)] {
            widgets::form_row(ui, label, |ui| {
                let v = match key { 0 => &mut s.cert.crt, 1 => &mut s.cert.key, _ => &mut s.cert.pfx };
                widgets::input(ui, v, "Path", 300.0);
                if widgets::secondary(ui, "Choose…").clicked() {
                    app.bg.pick_file(move |app, path| {
                        if let Some(crate::views::dialogs::Dialog::Settings(s)) = &mut app.dialog {
                            let v = match key { 0 => &mut s.cert.crt, 1 => &mut s.cert.key, _ => &mut s.cert.pfx };
                            *v = path.display().to_string();
                        }
                    });
                }
            });
        }
        widgets::form_row(ui, "Passphrase", |ui| widgets::password(ui, &mut s.cert.passphrase, "", 300.0));
        let ok = !s.cert.host.trim().is_empty() && (!s.cert.pfx.is_empty() || (!s.cert.crt.is_empty() && !s.cert.key.is_empty()));
        if ui.add_enabled_ui(ok, |ui| widgets::primary(ui, "Add certificate")).inner.clicked() {
            let mut cert = std::mem::take(&mut s.cert);
            let host = cert.host.trim();
            let host = host.split_once("://").map_or(host, |x| x.1);
            cert.host = host.split(['/', '?', '#', ':']).next().unwrap_or("").to_string();
            app.settings.client_certs.push(cert);
        }
    });
}

fn proxy(ui: &mut Ui, x: &mut ProxySettings) {
    ui.checkbox(&mut x.use_system, "Use the system proxy");
    ui.add_enabled(x.use_system, egui::Checkbox::new(&mut x.respect_env, "Respect HTTP_PROXY, HTTPS_PROXY and NO_PROXY"));
    ui.checkbox(&mut x.custom, "Use a custom proxy");
    if !x.custom { return; }
    widgets::card(ui, |ui| {
        widgets::form_row(ui, "Proxy protocol", |ui| {
            widgets::combo("proxy-scheme").selected_text(x.scheme.clone()).show_ui(ui, |ui| { for s in ["http", "https", "socks5"] { ui.selectable_value(&mut x.scheme, s.to_string(), s); } });
        });
        widgets::form_row(ui, "Use for", |ui| { ui.checkbox(&mut x.for_http, "HTTP"); ui.checkbox(&mut x.for_https, "HTTPS"); });
        widgets::form_row(ui, "Host", |ui| widgets::input(ui, &mut x.host, "127.0.0.1", 300.0));
        widgets::form_row(ui, "Port", |ui| ui.add(egui::DragValue::new(&mut x.port)));
        widgets::form_row(ui, "Username", |ui| widgets::input(ui, &mut x.username, "Optional", 300.0));
        widgets::form_row(ui, "Password", |ui| widgets::password(ui, &mut x.password, "Optional", 300.0));
        widgets::form_row(ui, "Bypass", |ui| widgets::input(ui, &mut x.bypass, "localhost, *.example.com", 300.0));
    });
}

fn about(ui: &mut Ui) {
    widgets::title(ui, "Packet");
    ui.label(format!("Version {}", env!("CARGO_PKG_VERSION")));
    widgets::hint(ui, "A local-first API client. Everything stays on this computer: no account, no telemetry.");
    ui.add_space(8.0);
    ui.label(RichText::new(format!("App data: {}", Store::app_dir().display())).monospace().size(11.5));
}

pub fn trash(ui: &mut Ui, app: &mut AppState, list: &mut Vec<Trashed>) {
    let p = pal(ui.ctx());
    if list.is_empty() { widgets::empty_state(ui, Icon::Trash, "Trash is empty", "Deleted collections and environments can be restored from here."); ui.add_space(30.0); return; }
    let mut restored = false;
    egui::ScrollArea::vertical().max_height(400.0).show(ui, |ui| {
        for t in list.iter() {
            ui.horizontal(|ui| {
                widgets::chip(ui, &t.kind, p.info);
                ui.label(&t.name);
                let when = chrono::DateTime::from_timestamp_millis(t.deleted_ms).map(|d| d.with_timezone(&chrono::Local).format("%Y-%m-%d %H:%M").to_string()).unwrap_or_default();
                ui.label(RichText::new(when).color(p.faint).size(12.0));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if widgets::secondary(ui, "Restore").clicked() {
                        match app.store.restore(&t.id).and_then(|_| Store::open(&app.store.root)) {
                            Ok((_, ws)) => { app.ws.collections = ws.collections; app.ws.environments = ws.environments; restored = true; app.toasts.success(format!("Restored “{}”", t.name)); }
                            Err(e) => app.toasts.error(format!("Restore failed: {e}")),
                        }
                    }
                });
            });
        }
    });
    if restored { *list = app.store.trash(); }
}
