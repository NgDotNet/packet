//! Universal search: commands, requests, collections and environments.
use crate::{state::{Action, AppState, Section, method_label}, theme::{self, pal}, views::shortcuts, widgets::{self, Icon, icons}};
use packet_core::Item;
use eframe::egui::{self, Key, Modifiers, Rect, RichText, Stroke, Ui, vec2};

#[derive(Default)]
pub struct State { pub query: String, pub selected: usize }

enum Target { Command(Action), Request(String, String), Container(String, Option<String>), Env(String) }
struct Entry { title: String, note: String, method: Option<String>, icon: Icon, target: Target }

fn commands() -> Vec<(&'static str, Action, Icon)> {
    use Action::*;
    let mut v = vec![
        ("New request tab", NewTab, Icon::Plus), ("New collection", NewCollection, Icon::Collections), ("New environment", NewEnvironment, Icon::Env),
        ("Import", Import, Icon::Import), ("Export", Export, Icon::Export), ("Save", Save, Icon::Save), ("Save all", SaveAll, Icon::Save), ("Move tab left", MoveTabLeft, Icon::ChevronRight), ("Move tab right", MoveTabRight, Icon::ChevronRight), ("Send request", Send, Icon::Send), ("Cancel request", Cancel, Icon::Stop), ("Generate code snippet", CodeSnippet, Icon::Code),
        ("Toggle sidebar", ToggleSidebar, Icon::Sidebar), ("Toggle two-pane view", ToggleTwoPane, Icon::Columns), ("Toggle console", ToggleConsole, Icon::Console), ("Find and replace", FindReplace, Icon::Find),
        ("Cookie manager", Cookies, Icon::Cookie), ("Trash", Trash, Icon::Trash), ("Globals", Globals, Icon::Globe), ("Settings", Settings, Icon::Settings), ("Keyboard shortcuts", Shortcuts, Icon::Settings), ("Reopen closed tab", ReopenClosed, Icon::Refresh),
    ];
    for d in crate::views::SECTIONS { v.push((d.label, Action::Section(d.section), d.icon)); }
    v
}

/// Subsequence match; lower is better.
pub fn score(query: &str, text: &str) -> Option<usize> {
    if query.is_empty() { return Some(0); }
    let (q, t) = (query.to_lowercase(), text.to_lowercase());
    if let Some(i) = t.find(&q) { return Some(i); }
    let mut chars = t.chars().enumerate();
    let mut last = 0;
    for c in q.chars().filter(|c| !c.is_whitespace()) { last = chars.find(|x| x.1 == c)?.0; }
    Some(1000 + last)
}

fn entries(app: &AppState, q: &str) -> Vec<Entry> {
    let mut found: Vec<(usize, Entry)> = vec![];
    fn walk(q: &str, cid: &str, path: &str, items: &[Item], out: &mut Vec<(usize, Entry)>) {
        for i in items {
            match i {
                Item::Request(r) => {
                    if let Some(s) = score(q, &r.name).or_else(|| score(q, &r.url).map(|s| s + 500)) {
                        out.push((s, Entry { title: r.name.clone(), note: path.into(), method: Some(method_label(r)), icon: Icon::Send, target: Target::Request(cid.into(), r.id.clone()) }));
                    }
                }
                Item::Folder(f) => {
                    if let Some(s) = score(q, &f.name) { out.push((s + 1, Entry { title: f.name.clone(), note: path.into(), method: None, icon: Icon::Folder, target: Target::Container(cid.into(), Some(f.id.clone())) })); }
                    walk(q, cid, &format!("{path} / {}", f.name), &f.items, out);
                }
            }
        }
    }
    for c in &app.ws.collections {
        if let Some(s) = score(q, &c.name) { found.push((s + 1, Entry { title: c.name.clone(), note: "Collection".into(), method: None, icon: Icon::Collections, target: Target::Container(c.id.clone(), None) })); }
        walk(q, &c.id, &c.name, &c.items, &mut found);
    }
    for e in &app.ws.environments {
        if let Some(s) = score(q, &e.name) { found.push((s + 2, Entry { title: e.name.clone(), note: "Environment".into(), method: None, icon: Icon::Env, target: Target::Env(e.id.clone()) })); }
    }
    for (name, a, icon) in commands() {
        // Commands lead when nothing is typed.
        if let Some(s) = score(q, name) { found.push((if q.is_empty() { 0 } else { s + 3 }, Entry { title: name.into(), note: "Command".into(), method: None, icon, target: Target::Command(a) })); }
    }
    if q.is_empty() { found.sort_by_key(|x| !matches!(x.1.target, Target::Command(_))); } else { found.sort_by_key(|x| x.0); }
    found.into_iter().take(60).map(|x| x.1).collect()
}

pub fn show(ctx: &egui::Context, app: &mut AppState) {
    if app.palette.is_none() { return; }
    let p = pal(ctx);
    let query = app.palette.as_ref().map(|s| s.query.clone()).unwrap_or_default();
    let list = entries(app, &query);
    let mut chosen = None;
    let mut close = false;
    let state = app.palette.as_mut().unwrap();
    let area = egui::Modal::default_area(egui::Id::unique("palette")).anchor(egui::Align2::CENTER_TOP, [0.0, 84.0]);
    let modal = egui::Modal::new(egui::Id::unique("palette")).area(area).frame(egui::Frame::popup(&ctx.global_style()).inner_margin(8).corner_radius(14)).show(ctx, |ui: &mut Ui| {
        ui.set_width(600.0);
        let (up, down, enter) = ui.input_mut(|i| (i.consume_key(Modifiers::NONE, Key::ArrowUp), i.consume_key(Modifiers::NONE, Key::ArrowDown), i.consume_key(Modifiers::NONE, Key::Enter)));
        let r = ui.add(egui::TextEdit::singleline(&mut state.query).hint_text("Search requests, collections and commands…").font(egui::FontSelection::FontId(theme::ui_font(15.0))).frame(egui::Frame::NONE.inner_margin(8)).desired_width(f32::INFINITY));
        r.request_focus();
        if r.changed() { state.selected = 0; }
        let y = ui.cursor().min.y;
        ui.painter().line_segment([egui::pos2(ui.min_rect().left(), y), egui::pos2(ui.min_rect().right(), y)], Stroke::new(1.0, p.border));
        ui.add_space(4.0);
        if !list.is_empty() {
            if down { state.selected = (state.selected + 1) % list.len(); }
            if up { state.selected = (state.selected + list.len() - 1) % list.len(); }
            state.selected = state.selected.min(list.len() - 1);
            if enter { chosen = Some(state.selected); }
        }
        egui::ScrollArea::vertical().max_height(380.0).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 1.0;
            for (i, e) in list.iter().enumerate() {
                let (rect, r) = widgets::row(ui, 32.0, i == state.selected);
                if i == state.selected && (up || down) { ui.scroll_to_rect(rect, None); }
                let at = rect.left_center() + vec2(10.0, -7.0);
                match &e.method {
                    Some(m) => widgets::paint_method(ui.painter(), Rect::from_min_size(rect.left_top(), vec2(42.0, rect.height())), &p, m),
                    None => icons::paint(ui.painter(), Rect::from_min_size(at + vec2(10.0, 0.0), vec2(14.0, 14.0)), e.icon, p.dim),
                }
                let w = widgets::paint_text(ui.painter(), rect.left_center() + vec2(52.0, 0.0), 340.0, &e.title, theme::ui_font(13.5), p.text);
                widgets::paint_text(ui.painter(), rect.left_center() + vec2(66.0 + w, 0.0), 200.0, &e.note, theme::ui_font(11.5), p.faint);
                if let Target::Command(a) = e.target {
                    ui.painter().text(rect.right_center() - vec2(10.0, 0.0), egui::Align2::RIGHT_CENTER, shortcuts::text(ui.ctx(), a), theme::ui_font(11.5), p.faint);
                }
                if r.clicked() { chosen = Some(i); }
            }
            if list.is_empty() { ui.label(RichText::new("No results").color(p.faint)); }
        });
    });
    close |= modal.should_close();
    if let Some(e) = chosen.and_then(|i| list.into_iter().nth(i)) {
        close = true;
        match e.target {
            Target::Command(Action::Palette) => {}
            Target::Command(a) => app.actions.push(a),
            Target::Request(c, r) => { app.section = Section::Collections; app.open_request(&c, &r, true); }
            Target::Container(c, f) => { app.section = Section::Collections; app.open_container(&c, f.as_deref(), true); }
            Target::Env(id) => app.open_env(Some(&id), true),
        }
    }
    if close { app.palette = None; }
}

#[cfg(test)]
mod tests {
    #[test] fn fuzzy() {
        assert_eq!(super::score("get", "Get users"), Some(0));
        assert!(super::score("gu", "Get users").unwrap() > 999);
        assert_eq!(super::score("zz", "Get users"), None);
    }
}
