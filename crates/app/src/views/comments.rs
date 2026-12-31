//! Local notes on requests, folders and collections (the offline counterpart of comments).
use crate::{state::AppState, theme::pal, widgets};
use packet_core::store::write_atomic;
use eframe::egui::{self, RichText, Ui};
use std::collections::BTreeMap;

#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub struct Note { pub at_ms: i64, pub text: String, #[serde(default)] pub resolved: bool }

/// `<workspace>/comments.json`, loaded on first use.
#[derive(Default)]
pub struct State { notes: Option<BTreeMap<String, Vec<Note>>>, draft: BTreeMap<String, String> }

fn load<'a>(app: &'a mut AppState) -> &'a mut BTreeMap<String, Vec<Note>> {
    let path = app.store.root.join("comments.json");
    app.notes.notes.get_or_insert_with(|| {
        let Ok(bytes) = std::fs::read(&path) else { return Default::default() };
        serde_json::from_slice(&bytes).unwrap_or_else(|e| {
            // Keep the damaged file so that the next save does not destroy it.
            eprintln!("packet: comments.json is damaged ({e}); kept as .corrupt");
            let _ = std::fs::rename(&path, path.with_extension("json.corrupt"));
            Default::default()
        })
    })
}

/// Open notes on `id`, for tab badges.
pub fn count(app: &mut AppState, id: &str) -> usize { load(app).get(id).map_or(0, |n| n.iter().filter(|n| !n.resolved).count()) }

pub fn add(app: &mut AppState, id: &str, text: &str) {
    load(app).entry(id.into()).or_default().push(Note { at_ms: chrono::Utc::now().timestamp_millis(), text: text.trim().into(), resolved: false });
    save(app);
}

fn save(app: &mut AppState) {
    let data = serde_json::to_vec_pretty(load(app)).unwrap_or_default();
    if let Err(e) = write_atomic(&app.store.root.join("comments.json"), &data) { app.toasts.error(format!("Note not saved: {e}")); }
}

pub fn ui(ui: &mut Ui, app: &mut AppState, id: &str) {
    let p = pal(ui.ctx());
    let mut draft = app.notes.draft.remove(id).unwrap_or_default();
    let list = load(app).get(id).cloned().unwrap_or_default();
    let mut submit = false;
    let r = ui.add(egui::TextEdit::multiline(&mut draft).id_salt("note").hint_text("Write a note. It stays on this computer.").desired_rows(2).desired_width(f32::INFINITY));
    ui.horizontal(|ui| {
        submit = ui.add_enabled_ui(!draft.trim().is_empty(), |ui| widgets::primary(ui, "Add note")).inner.clicked();
        submit |= r.has_focus() && !draft.trim().is_empty() && ui.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::Enter));
    });
    if submit { add(app, id, &draft); draft.clear(); }
    app.notes.draft.insert(id.into(), draft);
    ui.add_space(6.0);
    if list.is_empty() {
        widgets::hint(ui, "No notes yet. Use them for reminders, open questions or review remarks.");
        return;
    }
    let (mut toggle, mut delete) = (None, None);
    egui::ScrollArea::vertical().id_salt("notes").auto_shrink(false).show(ui, |ui| {
        for (i, n) in list.iter().enumerate().rev() {
            widgets::card(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    let when = chrono::DateTime::from_timestamp_millis(n.at_ms).map(|t| t.with_timezone(&chrono::Local).format("%Y-%m-%d %H:%M").to_string()).unwrap_or_default();
                    ui.label(RichText::new(when).size(11.5).color(p.faint));
                    if n.resolved { widgets::chip(ui, "Resolved", p.success); }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if widgets::icon_button(ui, widgets::Icon::Trash, "Delete note").clicked() { delete = Some(i); }
                        if widgets::ghost(ui, if n.resolved { "Reopen" } else { "Resolve" }).clicked() { toggle = Some(i); }
                    });
                });
                ui.add(egui::Label::new(RichText::new(&n.text).color(if n.resolved { p.dim } else { p.text })).wrap().selectable(true));
            });
        }
    });
    if toggle.is_some() || delete.is_some() {
        if let Some(list) = load(app).get_mut(id) {
            if let Some(n) = toggle.and_then(|i| list.get_mut(i)) { n.resolved = !n.resolved; }
            if let Some(i) = delete && i < list.len() { list.remove(i); }
        }
        save(app);
    }
}
