//! Cookie manager and the script access allowlist.
use crate::{state::AppState, theme::{self, pal}, widgets::{self, Icon}};
use packet_core::Cookie;
use packet_net::cookies::{parse_set_cookie, to_set_cookie};
use eframe::egui::{self, RichText, Ui};

#[derive(Default)]
pub struct State {
    pub allowlist: bool,
    pub domain: String,
    pub selected: Option<String>,
    /// Domains added by hand that have no cookie yet.
    pub extra: Vec<String>,
    /// (domain, name, path) being edited and its raw text.
    pub editing: Option<((String, String, String), String)>,
}

/// Host part of whatever the user typed.
pub fn host_of(input: &str) -> Option<String> {
    let s = input.trim();
    if s.is_empty() { return None; }
    let s = if s.contains("://") { s.to_string() } else { format!("http://{s}") };
    url::Url::parse(&s).ok()?.host_str().map(str::to_lowercase)
}

pub fn ui(ui: &mut Ui, app: &mut AppState, s: &mut State) {
    let p = pal(ui.ctx());
    widgets::segmented(ui, &mut s.allowlist, &[(false, "Cookie jar"), (true, "Script access allowlist")]);
    ui.add_space(8.0);
    ui.horizontal(|ui| {
        let r = widgets::input(ui, &mut s.domain, "Domain or URL", ui.available_width() - 130.0);
        let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
        if widgets::button(ui, widgets::Kind::Primary, Some(Icon::Plus), "Add domain").clicked() || enter {
            match host_of(&s.domain) {
                Some(h) if s.allowlist => { if !app.settings.cookie_script_domains.contains(&h) { app.settings.cookie_script_domains.push(h); app.settings_changed(); } s.domain.clear(); }
                Some(h) => { s.extra.push(h.clone()); s.selected = Some(h); s.domain.clear(); }
                None => app.toasts.error("That is not a valid domain"),
            }
        }
    });
    ui.add_space(8.0);
    if s.allowlist {
        widgets::hint(ui, "Scripts may read and change cookies only for these domains.");
        let mut remove = None;
        for (i, d) in app.settings.cookie_script_domains.iter().enumerate() {
            ui.horizontal(|ui| {
                if widgets::icon_button(ui, Icon::Trash, "Remove").clicked() { remove = Some(i); }
                ui.label(RichText::new(d).monospace());
            });
        }
        if let Some(i) = remove { app.settings.cookie_script_domains.remove(i); app.settings_changed(); }
        return;
    }
    let all: Vec<Cookie> = app.jar.0.read().clone();
    let mut domains: Vec<String> = all.iter().map(|c| c.domain.clone()).chain(s.extra.iter().cloned()).collect();
    domains.sort();
    domains.dedup();
    if domains.is_empty() { widgets::empty_state(ui, Icon::Cookie, "No cookies", "Cookies received from servers are listed here by domain."); ui.add_space(30.0); return; }
    if s.selected.as_ref().is_none_or(|d| !domains.contains(d)) { s.selected = domains.first().cloned(); }
    ui.allocate_ui_with_layout(egui::vec2(ui.available_width(), 380.0), egui::Layout::left_to_right(egui::Align::Min), |ui| {
        ui.set_max_height(380.0);
        ui.vertical(|ui| {
            ui.set_width(220.0);
            egui::ScrollArea::vertical().id_salt("domains").max_height(360.0).show(ui, |ui| {
                for d in &domains {
                    let n = all.iter().filter(|c| &c.domain == d).count();
                    let (rect, r) = widgets::row(ui, theme::ROW, s.selected.as_ref() == Some(d));
                    widgets::paint_text(ui.painter(), rect.left_center() + egui::vec2(8.0, 0.0), 160.0, d, theme::ui_font(13.0), p.text);
                    ui.painter().text(rect.right_center() - egui::vec2(8.0, 0.0), egui::Align2::RIGHT_CENTER, n, theme::ui_font(11.0), p.faint);
                    if r.clicked() { s.selected = Some(d.clone()); s.editing = None; }
                }
            });
        });
        ui.separator();
        ui.vertical(|ui| {
            ui.set_width(ui.available_width());
            let Some(domain) = s.selected.clone() else { return };
            ui.horizontal(|ui| {
                ui.label(theme::semibold(&domain));
                if widgets::ghost(ui, "Add cookie").clicked() {
                    let n = all.iter().filter(|c| c.domain == domain).count() + 1;
                    app.jar.0.write().push(Cookie { domain: domain.clone(), path: "/".into(), name: format!("Cookie_{n}"), value: "value".into(), expires: Some(chrono::Utc::now().timestamp() + 31_536_000), host_only: true, ..Default::default() });
                    app.save_cookies();
                }
                if widgets::ghost(ui, "Delete domain").clicked() {
                    app.jar.0.write().retain(|c| c.domain != domain);
                    s.extra.retain(|d| d != &domain);
                    app.save_cookies();
                }
            });
            egui::ScrollArea::vertical().id_salt("cookies").max_height(330.0).show(ui, |ui| {
                for c in all.iter().filter(|c| c.domain == domain) {
                    let key = (c.domain.clone(), c.name.clone(), c.path.clone());
                    let same = |x: &Cookie| x.domain == key.0 && x.name == key.1 && x.path == key.2;
                    ui.horizontal(|ui| {
                        if widgets::icon_button(ui, Icon::Trash, "Delete cookie").clicked() { app.jar.0.write().retain(|x| !same(x)); app.save_cookies(); }
                        if ui.add(egui::Button::new(theme::semibold(&c.name)).frame(false)).on_hover_text("Edit").clicked() { s.editing = Some((key.clone(), to_set_cookie(c))); }
                        ui.add(egui::Label::new(RichText::new(&c.value).monospace().color(p.dim)).truncate());
                    });
                    if let Some((k, raw)) = &mut s.editing && *k == key {
                        ui.add(egui::TextEdit::multiline(raw).code_editor().desired_rows(2).desired_width(f32::INFINITY));
                        let mut done = false;
                        ui.horizontal(|ui| {
                            if widgets::primary(ui, "Save").clicked() || ui.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::Enter)) {
                                match parse_set_cookie(&domain, raw) {
                                    Some(new) if new.domain.trim_start_matches('.') == domain.trim_start_matches('.') => {
                                        let mut jar = app.jar.0.write();
                                        jar.retain(|x| !same(x));
                                        jar.push(new);
                                        drop(jar);
                                        app.save_cookies();
                                        done = true;
                                    }
                                    Some(_) => app.toasts.error("A cookie cannot be moved to another domain"),
                                    None => app.toasts.error("That is not a valid Set-Cookie value"),
                                }
                            }
                            done |= widgets::ghost(ui, "Cancel").clicked();
                        });
                        if done { s.editing = None; }
                    }
                }
            });
        });
    });
}
