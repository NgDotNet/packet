//! Differences between a saved version of a collection and its current state.
use crate::{theme::{self, pal}, widgets};
use packet_core::*;
use eframe::egui::{self, RichText, Ui};
use similar::{ChangeTag, TextDiff};
use std::collections::BTreeMap;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Kind { Added, Removed, Changed }

pub struct Change { pub kind: Kind, pub title: String, /** (' ', '-', '+' or '…', text) */ pub lines: Vec<(char, String)> }

/// id -> (path, own content without children)
fn flatten(c: &Collection) -> BTreeMap<String, (String, String)> {
    let mut out = BTreeMap::new();
    let pretty = |v: serde_json::Value| serde_json::to_string_pretty(&v).unwrap_or_default();
    let mut own = serde_json::to_value(c).unwrap_or_default();
    if let Some(o) = own.as_object_mut() { o.remove("items"); }
    out.insert(c.id.clone(), ("Collection settings".to_string(), pretty(own)));
    c.walk(&mut |path, item| {
        let mut v = serde_json::to_value(item).unwrap_or_default();
        if let Some(o) = v.as_object_mut() {
            o.remove("items");
            // A move shows up as a change of location.
            o.insert("location".into(), path.join(" / ").into());
        }
        let name = path.iter().copied().chain([item.name()]).collect::<Vec<_>>().join(" / ");
        out.insert(item.id().to_string(), (name, pretty(v)));
    });
    out
}

pub fn compare(old: &Collection, new: &Collection) -> Vec<Change> {
    let (a, b) = (flatten(old), flatten(new));
    let mut out = vec![];
    for (id, (name, text)) in &a {
        match b.get(id) {
            None => out.push(Change { kind: Kind::Removed, title: name.clone(), lines: vec![] }),
            Some((new_name, new_text)) if new_text != text => {
                let diff = TextDiff::from_lines(text.as_str(), new_text.as_str());
                let mut lines = vec![];
                for (i, group) in diff.grouped_ops(2).iter().enumerate() {
                    if i > 0 { lines.push(('…', String::new())); }
                    for op in group {
                        for c in diff.iter_changes(op) {
                            let tag = match c.tag() { ChangeTag::Delete => '-', ChangeTag::Insert => '+', ChangeTag::Equal => ' ' };
                            lines.push((tag, c.value().trim_end().to_string()));
                        }
                    }
                }
                out.push(Change { kind: Kind::Changed, title: new_name.clone(), lines });
            }
            _ => {}
        }
    }
    out.extend(b.iter().filter(|(id, _)| !a.contains_key(*id)).map(|(_, (name, _))| Change { kind: Kind::Added, title: name.clone(), lines: vec![] }));
    out
}

pub fn ui(ui: &mut Ui, label: &str, changes: &[Change]) {
    let p = pal(ui.ctx());
    widgets::hint(ui, &format!("Changes from “{label}” to the current collection."));
    ui.add_space(6.0);
    if changes.is_empty() {
        widgets::empty_state(ui, widgets::Icon::Check, "No differences", "The collection is identical to this version.");
        ui.add_space(20.0);
        return;
    }
    egui::ScrollArea::vertical().max_height(460.0).auto_shrink([false, true]).show(ui, |ui| {
        for (i, c) in changes.iter().enumerate() {
            let (word, color) = match c.kind { Kind::Added => ("Added", p.success), Kind::Removed => ("Removed", p.error), Kind::Changed => ("Changed", p.warn) };
            ui.horizontal(|ui| {
                widgets::chip(ui, word, color);
                ui.label(theme::semibold(&c.title));
            });
            if c.lines.is_empty() { continue; }
            egui::Frame::new().fill(p.surface).corner_radius(theme::RADIUS).inner_margin(8).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.spacing_mut().item_spacing.y = 0.0;
                ui.push_id(i, |ui| for (tag, text) in &c.lines {
                    let color = match tag { '+' => p.success, '-' => p.error, _ => p.dim };
                    ui.add(egui::Label::new(RichText::new(format!("{tag} {text}")).monospace().size(11.5).color(color)).wrap());
                });
            });
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test] fn reports_added_removed_changed() {
        let req = |id: &str, url: &str| Item::Request(Box::new(Request { id: id.into(), name: id.into(), url: url.into(), ..Default::default() }));
        let old = Collection { items: vec![req("a", "x"), req("b", "y")], ..Default::default() };
        let new = Collection { items: vec![req("a", "z"), req("c", "y")], ..old.clone() };
        let d = compare(&old, &new);
        assert_eq!(d.iter().map(|c| (c.kind, c.title.as_str())).collect::<Vec<_>>(), [(Kind::Changed, "a"), (Kind::Removed, "b"), (Kind::Added, "c")]);
        assert!(d[0].lines.iter().any(|l| l.0 == '+' && l.1.contains("\"z\"")));
    }
}
