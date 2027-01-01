//! Collection and folder editor.
use crate::{
    state::{Action, AppState, ContainerSection, ContainerTab, Section, Target},
    theme::pal,
    views::{auth, collnet, dialogs::Dialog, reqsettings, reqvars, request},
    widgets::{self, Icon, confirm::Confirm, kvtable::Table},
};
use packet_core::*;
use eframe::egui::{self, RichText, Ui};

pub fn ui(ui: &mut Ui, app: &mut AppState, tab: u64, c: &mut ContainerTab) {
    let p = pal(ui.ctx());
    let is_collection = c.folder.is_none();
    let vars = app.var_ctx(Some(&c.collection));
    ui.horizontal(|ui| {
        widgets::icon_label(ui, if is_collection { Icon::Collections } else { Icon::Folder }, p.accent, 20.0);
        ui.add(egui::TextEdit::singleline(&mut c.draft.name).font(egui::TextStyle::Heading).frame(egui::Frame::NONE).desired_width(360.0));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if widgets::button(ui, widgets::Kind::Secondary, Some(Icon::Save), "Save").clicked() { app.actions.push(Action::Save); }
            if widgets::button(ui, widgets::Kind::Primary, Some(Icon::Runner), "Run").clicked() { app.open_feature(Section::Runner, Some(Target { collection: c.collection.clone(), folder: c.folder.clone() })); }
            if is_collection && widgets::button(ui, widgets::Kind::Ghost, Some(Icon::Export), "Export").clicked() { app.dialog = Some(Dialog::export(c.collection.clone(), 0)); }
        });
    });
    let count = |n: usize| if n == 0 { String::new() } else { n.to_string() };
    let mut items = vec![(ContainerSection::Overview, "Overview", String::new()), (ContainerSection::Auth, "Authorization", String::new()),
        (ContainerSection::Headers, "Headers", count(c.draft.headers.iter().filter(|h| h.enabled).count())), (ContainerSection::Scripts, "Scripts", String::new()),
        (ContainerSection::Variables, "Variables", count(c.draft.variables.len() + c.draft.captures.len()))];
    if is_collection {
        items.push((ContainerSection::Environments, "Environments", count(c.draft.environments.len())));
        items.push((ContainerSection::Network, "Network", if c.draft.proxy.is_some() || !c.draft.client_certs.is_empty() { "●".into() } else { String::new() }));
    }
    items.push((ContainerSection::Settings, "Settings", String::new()));
    if is_collection { items.push((ContainerSection::Versions, "Versions", String::new())); }
    let id = c.folder.clone().unwrap_or_else(|| c.collection.clone());
    let notes = crate::views::comments::count(app, &id);
    items.push((ContainerSection::Notes, "Notes", if notes == 0 { String::new() } else { notes.to_string() }));
    widgets::tabs(ui, &mut c.section, &items);
    match c.section {
        ContainerSection::Overview => {
            if let Some(col) = app.collection(&c.collection) {
                let (mut requests, mut folders) = (0, 0);
                let scope = match &c.folder { Some(f) => match col.find(f) { Some(Item::Folder(f)) => &f.items[..], _ => &[] }, None => &col.items[..] };
                fn count(items: &[Item], r: &mut usize, f: &mut usize) { for i in items { match i { Item::Request(_) => *r += 1, Item::Folder(d) => { *f += 1; count(&d.items, r, f) } } } }
                count(scope, &mut requests, &mut folders);
                ui.horizontal(|ui| { widgets::chip(ui, &format!("{requests} requests"), p.info); widgets::chip(ui, &format!("{folders} folders"), p.violet); });
                ui.add_space(8.0);
            }
            let known = reqvars::all_tags(app);
            ui.horizontal_wrapped(|ui| {
                widgets::caption(ui, "Tags");
                reqvars::tags(ui, egui::Id::unique(("ctags", tab)), &mut c.draft.tags, &known, &[]);
            });
            widgets::hint(ui, "Requests inside have these tags too.");
            ui.add_space(6.0);
            request::docs(ui, &mut c.draft.docs);
        }
        ContainerSection::Auth => {
            egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
                widgets::hint(ui, "Requests inside inherit this unless they choose their own.");
                ui.add_space(6.0);
                let inherited = c.folder.as_ref().and_then(|f| {
                    // Resolve what a child of the parent would inherit.
                    let mut col = app.collection(&c.collection)?.clone();
                    let probe = Request::default();
                    let id = probe.id.clone();
                    if let Some(Item::Folder(folder)) = col.find_mut(f) { folder.auth = Auth::Inherit; folder.items.push(Item::Request(Box::new(probe))); }
                    col.locate(&id).map(|l| l.auth)
                });
                auth::editor(ui, app, &mut c.draft.auth, &auth::Ctx { vars: &vars, tab, collection: Some(c.collection.clone()), inherited: inherited.as_ref() });
            });
        }
        ContainerSection::Scripts => {
            widgets::hint(ui, "These run around every request inside, before the request's own scripts.");
            request::scripts(ui, &mut c.draft.scripts, app.settings.wrap_lines);
        }
        ContainerSection::Headers => {
            egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
                widgets::hint(ui, "Added to every request inside. A request can replace one with a header of the same name, or switch it off with a disabled row.");
                ui.add_space(6.0);
                Table::new(egui::Id::unique(("cheaders", tab))).vars(&vars).show_tight(ui, &mut c.draft.headers);
            });
        }
        ContainerSection::Variables => {
            egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
                let table = Table::new(egui::Id::unique(("cvars", tab))).vars(&vars).key_label("Variable");
                if is_collection {
                    widgets::hint(ui, "Collection variables override globals and are overridden by the environment.");
                    table.show_tight(ui, &mut c.draft.variables);
                } else {
                    widgets::hint(ui, "Seen by the requests in this folder. They override environment and collection values.");
                    table.single().show_tight(ui, &mut c.draft.variables);
                }
                ui.add_space(14.0);
                reqvars::captures(ui, egui::Id::unique(("ccaptures", tab)), &mut c.draft.captures, &vars, app.active_env().is_none());
            });
        }
        ContainerSection::Environments => collnet::environments(ui, app, c),
        ContainerSection::Network => { egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| collnet::network(ui, app, c, &vars)); }
        ContainerSection::Settings => {
            egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| reqsettings::editor(ui, &mut c.draft.settings, Some(&app.settings.request)));
        }
        ContainerSection::Versions => versions(ui, app, c),
        ContainerSection::Notes => crate::views::comments::ui(ui, app, &id),
    }
}

fn versions(ui: &mut Ui, app: &mut AppState, c: &ContainerTab) {
    let p = pal(ui.ctx());
    let id = egui::Id::unique("version-label");
    let mut label: String = ui.data(|d| d.get_temp(id)).unwrap_or_default();
    ui.horizontal(|ui| {
        widgets::input(ui, &mut label, "Version label", 280.0);
        if widgets::primary(ui, "Save version").clicked() {
            let name = if label.trim().is_empty() { "Snapshot".to_string() } else { label.trim().to_string() };
            match app.collection(&c.collection).map(|col| app.store.save_version(col, &name)) {
                Some(Ok(())) => { app.toasts.success("Version saved"); label.clear(); }
                Some(Err(e)) => app.toasts.error(format!("Could not save the version: {e}")),
                None => {}
            }
        }
    });
    ui.data_mut(|d| d.insert_temp(id, label));
    ui.add_space(6.0);
    let list = app.store.versions(&c.collection);
    if list.is_empty() { widgets::empty_state(ui, Icon::History, "No versions", "Save a version to be able to return to the current state later."); return; }
    egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
        for v in list {
            ui.horizontal(|ui| {
                let when = chrono::DateTime::from_timestamp_millis(v.at_ms).map(|t| t.with_timezone(&chrono::Local).format("%Y-%m-%d %H:%M").to_string()).unwrap_or_default();
                ui.label(RichText::new(when).monospace().color(p.dim));
                ui.label(&v.label);
                if widgets::ghost(ui, "Compare").clicked() {
                    match (app.store.load_version(&v), app.collection(&c.collection)) {
                        (Ok(old), Some(new)) => app.dialog = Some(Dialog::diff(v.label.clone(), &old, new)),
                        (Err(e), _) => app.toasts.error(format!("Could not load the version: {e}")),
                        _ => {}
                    }
                }
                if widgets::ghost(ui, "Restore").clicked() {
                    let v = v.clone();
                    let cid = c.collection.clone();
                    app.confirm = Some(Confirm::new("Restore this version?", "The current state is saved as a version first.", "Restore", move |app| {
                        if let Some(cur) = app.collection(&cid) && let Err(e) = app.store.save_version(cur, "Before restore") { app.toasts.error(format!("Restore cancelled: {e}")); return; }
                        match app.store.load_version(&v) {
                            Ok(col) => {
                                app.upsert_collection(col);
                                app.drop_tabs(|t| matches!(&t.kind, crate::state::TabKind::Container(x) if x.collection == cid));
                                app.open_container(&cid, None, true);
                                app.toasts.success("Version restored");
                            }
                            Err(e) => app.toasts.error(format!("Could not load the version: {e}")),
                        }
                    }));
                }
            });
        }
    });
}
