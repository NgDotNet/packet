//! Collection-only settings: its own environments, client certificates and proxy.
use crate::{state::{AppState, ContainerTab, TabKind}, theme::{self, pal}, views::envtools, widgets::{self, Icon, confirm::Confirm, highlight::VarCtx, kvtable::Table, varfield::Field}};
use packet_core::*;
use eframe::egui::{self, Id, Ui, vec2};

fn copy_of(e: &Environment, name: String) -> Environment { Environment { id: new_id(), name, ..e.clone() } }

pub fn environments(ui: &mut Ui, app: &mut AppState, c: &mut ContainerTab) {
    let p = pal(ui.ctx());
    widgets::hint(ui, "Environments saved with the collection. The chosen one overrides the workspace environment for its requests.");
    ui.add_space(6.0);
    let envs = &mut c.draft.environments;
    if envs.is_empty() {
        widgets::empty_state(ui, Icon::Env, "No collection environments", "For example staging and production addresses that travel with the collection.");
        ui.vertical_centered(|ui| {
            ui.add_space(8.0);
            if widgets::button(ui, widgets::Kind::Primary, Some(Icon::Plus), "New environment").clicked() { envs.push(Environment { name: "Development".into(), ..Default::default() }); }
        });
        return;
    }
    let key = Id::unique(("coll-env", &c.collection));
    let mut selected: Id2 = ui.data(|d| d.get_temp(key)).unwrap_or_default();
    if !envs.iter().any(|e| e.id == selected.0) { selected.0 = envs[0].id.clone(); }
    let active = app.ws.collection_envs.get(&c.collection).cloned();
    let height = ui.available_height();
    ui.horizontal_top(|ui| {
        ui.allocate_ui_with_layout(vec2(190.0, height), egui::Layout::top_down(egui::Align::Min), |ui| {
            if widgets::button(ui, widgets::Kind::Secondary, Some(Icon::Plus), "New").clicked() {
                let e = Environment { name: format!("Environment {}", envs.len() + 1), ..Default::default() };
                selected.0 = e.id.clone();
                envs.push(e);
            }
            ui.add_space(4.0);
            egui::ScrollArea::vertical().id_salt("coll-env-list").auto_shrink(false).show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 1.0;
                for e in envs.iter() {
                    let on = e.id == selected.0;
                    let (rect, r) = widgets::row(ui, 30.0, on);
                    match envtools::color(&e.color) {
                        Some(col) => { ui.painter().circle_filled(rect.left_center() + vec2(12.0, 0.0), 4.5, col); }
                        None => { ui.painter().circle_stroke(rect.left_center() + vec2(12.0, 0.0), 4.0, egui::Stroke::new(1.0, p.faint)); }
                    }
                    widgets::paint_text(ui.painter(), rect.left_center() + vec2(24.0, 0.0), rect.width() - 50.0, &e.name, theme::ui_font(13.0), p.text);
                    if active.as_ref() == Some(&e.id) { widgets::icons::paint(ui.painter(), egui::Rect::from_center_size(rect.right_center() - vec2(14.0, 0.0), vec2(13.0, 13.0)), Icon::Check, p.success); }
                    r.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, on, &e.name));
                    if r.clicked() { selected.0 = e.id.clone(); }
                }
            });
        });
        ui.add_space(12.0);
        ui.vertical(|ui| {
            let all = envs.clone();
            let Some(i) = envs.iter().position(|e| e.id == selected.0) else { return };
            let mut duplicate = false;
            egui::ScrollArea::vertical().id_salt("coll-env-edit").auto_shrink(false).show(ui, |ui| {
                let e = &mut envs[i];
                ui.horizontal(|ui| {
                    widgets::input(ui, &mut e.name, "Environment name", (ui.available_width() - 300.0).clamp(140.0, 300.0));
                    if active.as_ref() == Some(&e.id) {
                        widgets::chip(ui, "In use", p.success);
                        if widgets::ghost(ui, "Stop using").clicked() { envtools::set_collection_env(app, &c.collection, None); }
                    } else if widgets::secondary(ui, "Use").on_hover_text("Use for this collection's requests. Save the collection to apply its values.").clicked() {
                        envtools::set_collection_env(app, &c.collection, Some(e.id.clone()));
                    }
                    if widgets::icon_button(ui, Icon::Copy, "Duplicate environment").clicked() { duplicate = true; }
                    if widgets::icon_button(ui, Icon::Trash, "Delete environment").clicked() {
                        let (collection, id) = (c.collection.clone(), e.id.clone());
                        app.confirm = Some(Confirm::new("Delete environment?", format!("“{}” is removed when you save the collection.", e.name), "Delete", move |app| {
                            for t in &mut app.tabs {
                                if let TabKind::Container(c) = &mut t.kind && c.collection == collection && c.folder.is_none() { c.draft.environments.retain(|e| e.id != id); }
                            }
                        }).danger());
                    }
                });
                ui.add_space(6.0);
                envtools::settings(ui, e, &all);
                ui.add_space(6.0);
                let mut vars = app.var_ctx(Some(&c.collection));
                vars.secrets.extend(e.variables.iter().filter(|v| v.secret).map(|v| v.key.clone()));
                Table::new(Id::unique(("coll-env-vars", &e.id))).vars(&vars).key_label("Variable").show_tight(ui, &mut e.variables);
                envtools::inherited(ui, e, &all);
            });
            if duplicate {
                let copy = copy_of(&envs[i], format!("{} copy", envs[i].name));
                selected.0 = copy.id.clone();
                envs.insert(i + 1, copy);
            }
        });
    });
    ui.data_mut(|d| d.insert_temp(key, selected));
}

/// Newtype so the remembered selection has its own type in egui's store.
#[derive(Clone, Default)]
struct Id2(String);

/// Puts a picked path into the certificate of the still open editor.
fn pick(app: &mut AppState, collection: &str, index: usize, field: fn(&mut ClientCert) -> &mut String) {
    let collection = collection.to_string();
    app.bg.pick_file(move |app, path| {
        for t in &mut app.tabs {
            if let TabKind::Container(c) = &mut t.kind && c.collection == collection && c.folder.is_none() && let Some(cert) = c.draft.client_certs.get_mut(index) {
                *field(cert) = path.display().to_string();
            }
        }
    });
}

pub fn network(ui: &mut Ui, app: &mut AppState, c: &mut ContainerTab, vars: &VarCtx) {
    widgets::hint(ui, "Proxy and certificate passwords are kept encrypted on this computer, not in the collection files. On another computer you enter them again, or use {{process.env.NAME}} with a .env file.");
    ui.add_space(8.0);
    widgets::caption(ui, "Client certificates");
    widgets::hint(ui, "Tried before the certificates in Settings, for the host you name.");
    let mut remove = None;
    let collection = c.collection.clone();
    for (i, cert) in c.draft.client_certs.iter_mut().enumerate() {
        ui.add_space(4.0);
        widgets::card(ui, |ui| {
            ui.push_id(("cert", i), |ui| {
                let line = |ui: &mut Ui, label: &str, value: &mut String, secret: bool, app: &mut AppState, file: Option<fn(&mut ClientCert) -> &mut String>| {
                    widgets::form_row(ui, label, |ui| {
                        let id = ui.scope_id().with(label);
                        let hide = secret && !value.is_empty() && !value.starts_with("{{") && !ui.memory(|m| m.has_focus(id));
                        Field::new(id).vars(vars).password(hide).width((ui.available_width() - 100.0).clamp(160.0, 380.0)).show(ui, value);
                        if let Some(f) = file && widgets::ghost(ui, "Choose…").clicked() { pick(app, &collection, i, f); }
                    });
                };
                line(ui, "Host", &mut cert.host, false, app, None);
                widgets::form_row(ui, "Port", |ui| {
                    let mut text = cert.port.map(|p| p.to_string()).unwrap_or_default();
                    if widgets::input(ui, &mut text, "any", 80.0).changed() { cert.port = text.trim().parse().ok(); }
                });
                line(ui, "Certificate (PEM)", &mut cert.crt, false, app, Some(|c| &mut c.crt));
                line(ui, "Key (PEM)", &mut cert.key, false, app, Some(|c| &mut c.key));
                line(ui, "Or PFX file", &mut cert.pfx, false, app, Some(|c| &mut c.pfx));
                line(ui, "Passphrase", &mut cert.passphrase, true, app, None);
                if widgets::ghost(ui, "Remove certificate").clicked() { remove = Some(i); }
            });
        });
    }
    if let Some(i) = remove { c.draft.client_certs.remove(i); }
    if widgets::button(ui, widgets::Kind::Secondary, Some(Icon::Plus), "Add certificate").clicked() { c.draft.client_certs.push(ClientCert::default()); }

    ui.add_space(14.0);
    widgets::caption(ui, "Proxy");
    let mut own = c.draft.proxy.is_some();
    if ui.checkbox(&mut own, "Use different proxy settings for this collection").changed() { c.draft.proxy = own.then(ProxySettings::default); }
    let Some(x) = &mut c.draft.proxy else { return widgets::hint(ui, "The proxy from Settings is used.") };
    ui.checkbox(&mut x.use_system, "Use the system proxy");
    ui.checkbox(&mut x.respect_env, "Respect HTTP_PROXY, HTTPS_PROXY and NO_PROXY");
    ui.checkbox(&mut x.custom, "Use a proxy of my own");
    if !x.custom { return; }
    widgets::form_row(ui, "Type", |ui| widgets::combo("coll-proxy-scheme").width(120.0).selected_text(x.scheme.to_uppercase()).show_ui(ui, |ui| {
        for s in ["http", "https", "socks5"] { ui.selectable_value(&mut x.scheme, s.to_string(), s.to_uppercase()); }
    }));
    let text = |ui: &mut Ui, label: &str, value: &mut String, secret: bool| {
        widgets::form_row(ui, label, |ui| {
            let id = Id::unique(("coll-proxy", label));
            let hide = secret && !value.is_empty() && !value.starts_with("{{") && !ui.memory(|m| m.has_focus(id));
            Field::new(id).vars(vars).password(hide).width(ui.available_width().min(380.0)).show(ui, value);
        });
    };
    text(ui, "Host", &mut x.host, false);
    widgets::form_row(ui, "Port", |ui| ui.add(egui::DragValue::new(&mut x.port).range(1..=65535)));
    widgets::form_row(ui, "Used for", |ui| { ui.checkbox(&mut x.for_http, "HTTP"); ui.checkbox(&mut x.for_https, "HTTPS"); });
    text(ui, "Username", &mut x.username, false);
    text(ui, "Password", &mut x.password, true);
    text(ui, "Bypass (comma separated)", &mut x.bypass, false);
}
