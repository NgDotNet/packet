//! Tags, collection environment and report details.
use super::State;
use crate::{state::AppState, theme::{self, pal}, views::pagekit as kit, widgets};
use packet_core::{Collection, Id, Item};
use packet_engine::runner;
use eframe::egui::{self, RichText, Sense, Stroke, Ui, vec2};

/// Every tag used by the collection, its folders or its requests.
pub fn all_tags(c: &Collection) -> Vec<String> {
    let mut out = c.tags.clone();
    c.walk(&mut |_, i| out.extend(match i { Item::Folder(f) => f.tags.clone(), Item::Request(r) => r.tags.clone() }));
    out.sort();
    out.dedup();
    out
}

impl State {
    /// Ticked requests that the tag choice lets through, in run order.
    pub fn planned(&self, app: &AppState) -> Vec<Id> {
        let Some(c) = app.collection(&self.cfg.collection) else { return vec![] };
        let ids: Vec<Id> = self.picks(app).into_iter().filter(|p| p.1).map(|p| p.0).collect();
        let tags = all_tags(c);
        let used = |v: &[String]| v.iter().filter(|t| tags.contains(t)).cloned().collect::<Vec<_>>();
        runner::filter_tags(c, ids, &used(&self.cfg.tags_include), &used(&self.cfg.tags_exclude)).unwrap_or_default()
    }

    /// The workspace as the run sees it: chosen workspace and collection environments active.
    pub fn run_workspace(&self, app: &AppState) -> packet_core::store::Workspace {
        let mut ws = kit::workspace_for(app, &self.cfg.env);
        match self.cfg.collection_env.as_str() {
            "@active" => {}
            "" => { ws.collection_envs.shift_remove(&self.cfg.collection); }
            id => { ws.collection_envs.insert(self.cfg.collection.clone(), id.to_owned()); }
        }
        ws
    }
}

fn pill(ui: &mut Ui, label: &str, on: bool, color: egui::Color32) -> bool {
    let p = pal(ui.ctx());
    let galley = ui.painter().layout_no_wrap(label.to_owned(), theme::ui_font(11.5), if on { color } else { p.dim });
    let (rect, r) = ui.allocate_exact_size(galley.size() + vec2(16.0, 8.0), Sense::click());
    let fill = if on { theme::alpha(color, 36) } else if r.hovered() { p.hover } else { p.surface };
    ui.painter().rect(rect, 11, fill, Stroke::new(1.0, if on { color } else { p.border }), egui::StrokeKind::Inside);
    ui.painter().galley(rect.center() - galley.size() / 2.0, galley, color);
    r.widget_info(|| egui::WidgetInfo::selected(egui::Role::CheckBox, true, on, label));
    r.clicked()
}

fn toggle(list: &mut Vec<String>, tag: &str) {
    match list.iter().position(|t| t == tag) { Some(i) => { list.remove(i); } None => list.push(tag.to_owned()) }
}

pub fn tags(ui: &mut Ui, app: &AppState, s: &mut State) {
    let p = pal(ui.ctx());
    let Some(c) = app.collection(&s.cfg.collection) else { return };
    let tags = all_tags(c);
    if tags.is_empty() { return; }
    ui.add_space(4.0);
    for (title, include) in [("Only requests tagged", true), ("Leave out tagged", false)] {
        widgets::caption(ui, title);
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(4.0, 4.0);
            for t in &tags {
                let list = if include { &mut s.cfg.tags_include } else { &mut s.cfg.tags_exclude };
                if pill(ui, t, list.contains(t), if include { p.success } else { p.error }) { toggle(list, t); }
            }
        });
    }
    let n = s.planned(app).len();
    let text = match n { 0 => "No ticked request matches these tags.".to_owned(), 1 => "1 request will run.".to_owned(), n => format!("{n} requests will run.") };
    ui.label(RichText::new(text).size(12.0).color(if n == 0 { p.warn } else { p.dim }));
}

/// Only shown when the collection has environments of its own.
pub fn collection_env(ui: &mut Ui, app: &AppState, s: &mut State) {
    let Some(c) = app.collection(&s.cfg.collection).filter(|c| !c.environments.is_empty()) else { return };
    let name = |id: &str| c.environments.iter().find(|e| e.id == id).map(|e| e.name.clone());
    let active = app.ws.collection_envs.get(&c.id).and_then(|id| name(id)).unwrap_or_else(|| "none".into());
    let shown = match s.cfg.collection_env.as_str() { "@active" => format!("Active ({active})"), "" => "None".into(), id => name(id).unwrap_or_else(|| "Missing environment".into()) };
    kit::field(ui, "Collection environment", |ui| {
        let w = ui.available_width();
        kit::combo(ui, "runner-collection-env", w, &shown, |ui| {
            let current = &mut s.cfg.collection_env;
            if ui.selectable_label(current == "@active", format!("Active ({active})")).clicked() { *current = "@active".into(); }
            if ui.selectable_label(current.is_empty(), "None").clicked() { current.clear(); }
            for e in &c.environments { if ui.selectable_label(*current == e.id, &e.name).clicked() { *current = e.id.clone(); } }
        });
    });
}

pub fn report_details(ui: &mut Ui, s: &mut State) {
    let p = pal(ui.ctx());
    ui.checkbox(&mut s.cfg.report_details, "Keep headers and bodies in the report");
    if s.cfg.report_details {
        ui.add(egui::Label::new(RichText::new("Saved with the run history and exports. Known secrets are masked, but other private data in headers and bodies is kept as it is.").size(11.5).color(p.warn)).wrap());
    }
}
