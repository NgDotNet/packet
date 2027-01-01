//! Collections sidebar: a virtualised tree with search, drag and drop and context menus.
use crate::{state::{workspace::{Clash, Theirs}, Action, AppState, Section, TabKind, Target, method_label, protocols}, theme::{self, pal}, views::{dialogs::Dialog, reveal}, widgets::{self, Icon, confirm::Confirm, icons}};
use packet_core::*;
use eframe::egui::{self, Align2, Rect, Sense, Stroke, Ui, pos2, vec2};

#[derive(Clone)]
struct Node { collection: Id, /** None for the collection itself */ id: Option<Id>, depth: usize, name: String, method: Option<String>, open: bool }

#[derive(Clone)]
struct Drag { collection: Id, id: Id, name: String }

#[derive(Clone, Copy)]
enum Where { Before, Into, After }

enum Cmd {
    GitHistory(Node),
    Toggle(Id), Open(Node, bool), Select(Id), NewRequest(Node, Protocol), NewFolder(Node), Rename(Node), Duplicate(Node), Delete(Node),
    Cut(Node), Copy(Node), Paste(Node), Move(Node, i32), Group(Node), Drop { from: (Id, Id), onto: Node, place: Where },
    Feature(Node, Section), Export(Node), Docs(Node), Reveal(Node), Terminal(Node),
}

fn visible(app: &AppState) -> Vec<Node> {
    let q = app.sidebar.search.trim().to_lowercase();
    let mut out = vec![];
    fn walk(items: &[Item], cid: &str, depth: usize, q: &str, expanded: &std::collections::HashSet<String>, parent_hit: bool, out: &mut Vec<Node>) -> bool {
        let mut any = false;
        for item in items {
            let hit = q.is_empty() || parent_hit || item.name().to_lowercase().contains(q) || matches!(item, Item::Request(r) if r.url.to_lowercase().contains(q));
            let (method, open) = match item {
                Item::Folder(_) => (None, !q.is_empty() || expanded.contains(item.id())),
                Item::Request(r) => (Some(method_label(r)), false),
            };
            let at = out.len();
            out.push(Node { collection: cid.into(), id: Some(item.id().into()), depth, name: item.name().into(), method, open });
            let mut below = false;
            if let Item::Folder(f) = item && open { below = walk(&f.items, cid, depth + 1, q, expanded, !q.is_empty() && hit, out); }
            if hit || below { any = true; } else { out.truncate(at); }
        }
        any
    }
    for c in &app.ws.collections {
        let hit = q.is_empty() || c.name.to_lowercase().contains(&q);
        let open = !q.is_empty() || app.ui.expanded.contains(&c.id);
        let at = out.len();
        out.push(Node { collection: c.id.clone(), id: None, depth: 0, name: c.name.clone(), method: None, open });
        let below = open && walk(&c.items, &c.id, 1, &q, &app.ui.expanded, !q.is_empty() && hit, &mut out);
        if !(hit || below) { out.truncate(at); }
    }
    out
}

pub fn ui(ui: &mut Ui, app: &mut AppState) {
    crate::views::git::sidebar_notice(ui, app);
    let p = pal(ui.ctx());
    ui.horizontal(|ui| {
        ui.label(theme::semibold("Collections").size(14.0));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if widgets::icon_button(ui, Icon::Import, "Import").clicked() { app.actions.push(Action::Import); }
            if widgets::icon_button(ui, Icon::Plus, "New collection").clicked() { app.actions.push(Action::NewCollection); }
        });
    });
    widgets::search_field(ui, &mut app.sidebar.search, "Search collections", egui::Id::unique("sidebar-search"));
    ui.add_space(2.0);
    if app.ws.collections.is_empty() {
        widgets::empty_state(ui, Icon::Collections, "No collections", "Collections group your requests. Create one or import an existing file.");
        ui.vertical_centered(|ui| {
            ui.add_space(8.0);
            if widgets::primary(ui, "Create collection").clicked() { app.actions.push(Action::NewCollection); }
        });
        return;
    }
    let nodes = visible(app);
    let active = app.active_tab().and_then(|t| match &t.kind {
        TabKind::Request(r) => r.collection.clone().map(|c| (c, Some(r.draft.id.clone()))),
        TabKind::Container(c) => Some((c.collection.clone(), c.folder.clone())),
        _ => None,
    });
    let mut cmds = vec![];
    ui.spacing_mut().item_spacing.y = 1.0;
    egui::ScrollArea::vertical().id_salt("tree").auto_shrink(false).show_rows(ui, theme::ROW, nodes.len(), |ui, range| {
        for n in &nodes[range] {
            let key = n.id.clone().unwrap_or_else(|| n.collection.clone());
            let selected = app.sidebar.selected.contains(&key) || active.as_ref().is_some_and(|a| a.0 == n.collection && a.1 == n.id);
            let (rect, r) = widgets::row(ui, theme::ROW, selected);
            let mut x = rect.left() + 4.0 + n.depth as f32 * 14.0;
            let folderish = n.method.is_none();
            let chevron = Rect::from_min_size(pos2(x, rect.center().y - 6.0), vec2(12.0, 12.0));
            if folderish { icons::paint(ui.painter(), chevron, if n.open { Icon::ChevronDown } else { Icon::ChevronRight }, p.faint); }
            for d in 0..n.depth {
                let gx = rect.left() + 10.0 + d as f32 * 14.0;
                ui.painter().line_segment([pos2(gx, rect.top()), pos2(gx, rect.bottom())], Stroke::new(1.0, theme::alpha(p.border_strong, 90)));
            }
            x += 16.0;
            if let Some(m) = &n.method {
                widgets::paint_method(ui.painter(), Rect::from_min_size(pos2(x, rect.top()), vec2(30.0, rect.height())), &p, m);
                x += 38.0;
            } else {
                let icon = if n.id.is_none() { Icon::Collections } else { Icon::Folder };
                icons::paint(ui.painter(), Rect::from_min_size(pos2(x, rect.center().y - 7.0), vec2(14.0, 14.0)), icon, if n.id.is_none() { p.accent } else { p.dim });
                x += 21.0;
            }
            let hot = ui.rect_contains_pointer(rect);
            let right = if hot { 28.0 } else { 6.0 };
            widgets::paint_text(ui.painter(), pos2(x, rect.center().y), rect.right() - x - right, &n.name, theme::ui_font(13.0), p.text);
            r.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, selected, &n.name));

            let more_rect = Rect::from_min_size(pos2(rect.right() - 26.0, rect.center().y - 11.0), vec2(22.0, 22.0));
            let mut more_clicked = false;
            if hot || egui::Popup::is_id_open(ui.ctx(), r.id.with("more").with("popup")) {
                let more = ui.interact(more_rect, r.id.with("more"), Sense::click());
                icons::paint(ui.painter(), more_rect.shrink(4.0), Icon::More, if more.hovered() { p.text } else { p.dim });
                more_clicked = more.clicked();
                egui::Popup::menu(&more).show(|ui| menu(ui, app, n, &mut cmds));
            }
            r.context_menu(|ui| menu(ui, app, n, &mut cmds));

            if folderish && r.clicked() && r.interact_pointer_pos().is_some_and(|pos| pos.x < chevron.right() + 4.0 && pos.x > chevron.left() - 4.0) {
                cmds.push(Cmd::Toggle(key.clone()));
            } else if r.clicked() && !more_clicked {
                if ui.input(|i| i.modifiers.command) { cmds.push(Cmd::Select(key.clone())); }
                else {
                    if folderish && !n.open { cmds.push(Cmd::Toggle(key.clone())); }
                    cmds.push(Cmd::Open(n.clone(), r.double_clicked()));
                }
            }
            // Drag to reorder or move.
            if let Some(id) = &n.id && r.drag_started() { r.dnd_set_drag_payload(Drag { collection: n.collection.clone(), id: id.clone(), name: n.name.clone() }); }
            if let (Some(_), Some(pos)) = (r.dnd_hover_payload::<Drag>(), ui.ctx().pointer_interact_pos()) {
                let t = (pos.y - rect.top()) / rect.height();
                let place = if n.id.is_none() || (folderish && (0.3..0.7).contains(&t)) { Where::Into } else if t < 0.5 { Where::Before } else { Where::After };
                let line = Stroke::new(2.0, p.accent);
                match place {
                    Where::Into => { ui.painter().rect_stroke(rect, theme::RADIUS_SMALL, line, egui::StrokeKind::Inside); }
                    Where::Before => { ui.painter().line_segment([rect.left_top(), rect.right_top()], line); }
                    Where::After => { ui.painter().line_segment([rect.left_bottom(), rect.right_bottom()], line); }
                }
                if let Some(d) = r.dnd_release_payload::<Drag>() { cmds.push(Cmd::Drop { from: (d.collection.clone(), d.id.clone()), onto: n.clone(), place }); }
            }
        }
    });
    if let (Some(d), Some(pos)) = (egui::DragAndDrop::payload::<Drag>(ui.ctx()), ui.ctx().pointer_interact_pos()) {
        let painter = ui.ctx().layer_painter(egui::LayerId::new(egui::Order::Tooltip, egui::Id::unique("drag")));
        painter.text(pos + vec2(14.0, 4.0), Align2::LEFT_CENTER, &d.name, theme::ui_font(12.5), p.accent);
    }
    // Tree keyboard operations apply to the active entry while no text field has focus.
    if !ui.ctx().egui_wants_keyboard_input() && app.dialog.is_none() && ui.rect_contains_pointer(ui.max_rect())
        && let Some(n) = active.as_ref().and_then(|a| nodes.iter().find(|n| n.collection == a.0 && n.id == a.1))
    {
        ui.input_mut(|i| {
            use egui::{Key, Modifiers as M};
            if i.consume_key(M::COMMAND, Key::D) { cmds.push(Cmd::Duplicate(n.clone())); }
            if i.consume_key(M::COMMAND, Key::G) { cmds.push(Cmd::Group(n.clone())); }
            if i.consume_key(M::NONE, Key::Delete) || i.consume_key(M::NONE, Key::Backspace) { cmds.push(Cmd::Delete(n.clone())); }
            if i.consume_key(M::COMMAND | M::SHIFT, Key::ArrowUp) { cmds.push(Cmd::Move(n.clone(), -1)); }
            if i.consume_key(M::COMMAND | M::SHIFT, Key::ArrowDown) { cmds.push(Cmd::Move(n.clone(), 1)); }
            for e in i.events.iter() {
                match e { egui::Event::Copy => cmds.push(Cmd::Copy(n.clone())), egui::Event::Cut => cmds.push(Cmd::Cut(n.clone())), egui::Event::Paste(_) => cmds.push(Cmd::Paste(n.clone())), _ => {} }
            }
        });
    }
    for c in cmds { run(app, c); }
}

fn menu(ui: &mut Ui, app: &AppState, n: &Node, cmds: &mut Vec<Cmd>) {
    ui.set_min_width(210.0);
    let mut add = |ui: &mut Ui, label: &str, c: Cmd| { if ui.button(label).clicked() { cmds.push(c); ui.close(); } };
    if n.method.is_none() {
        add(ui, "Add request", Cmd::NewRequest(n.clone(), Protocol::Http));
        let mut other = None;
        ui.menu_button("Add other request", |ui| {
            for (name, proto) in protocols().into_iter().skip(1) { if ui.button(name).clicked() { other = Some(proto); ui.close(); } }
        });
        if let Some(proto) = other { cmds.push(Cmd::NewRequest(n.clone(), proto)); }
        let mut add = |ui: &mut Ui, label: &str, c: Cmd| { if ui.button(label).clicked() { cmds.push(c); ui.close(); } };
        add(ui, "Add folder", Cmd::NewFolder(n.clone()));
        ui.separator();
        add(ui, "Edit", Cmd::Open(n.clone(), true));
        add(ui, "Run", Cmd::Feature(n.clone(), Section::Runner));
        add(ui, "Performance test", Cmd::Feature(n.clone(), Section::Performance));
        add(ui, "Mock server", Cmd::Feature(n.clone(), Section::Mocks));
        add(ui, "Monitor", Cmd::Feature(n.clone(), Section::Monitors));
        add(ui, "Export…", Cmd::Export(n.clone()));
        add(ui, "Generate documentation…", Cmd::Docs(n.clone()));
    } else {
        add(ui, "Open", Cmd::Open(n.clone(), true));
        add(ui, "Git history", Cmd::GitHistory(n.clone()));
    }
    let mut add = |ui: &mut Ui, label: &str, c: Cmd| { if ui.button(label).clicked() { cmds.push(c); ui.close(); } };
    ui.separator();
    add(ui, "Rename", Cmd::Rename(n.clone()));
    add(ui, "Duplicate", Cmd::Duplicate(n.clone()));
    if n.id.is_some() {
        add(ui, "Cut", Cmd::Cut(n.clone()));
        add(ui, "Copy", Cmd::Copy(n.clone()));
        add(ui, "Group into folder", Cmd::Group(n.clone()));
    }
    if app.sidebar.clipboard.is_some() { add(ui, "Paste", Cmd::Paste(n.clone())); }
    add(ui, "Move up", Cmd::Move(n.clone(), -1));
    add(ui, "Move down", Cmd::Move(n.clone(), 1));
    ui.separator();
    add(ui, reveal::REVEAL, Cmd::Reveal(n.clone()));
    add(ui, reveal::TERMINAL, Cmd::Terminal(n.clone()));
    ui.separator();
    add(ui, "Delete", Cmd::Delete(n.clone()));
}

/// The list holding `id` and its position in it.
fn siblings<'a>(items: &'a mut Vec<Item>, id: &str) -> Option<(&'a mut Vec<Item>, usize)> {
    if let Some(i) = items.iter().position(|x| x.id() == id) { return Some((items, i)); }
    items.iter_mut().find_map(|x| match x { Item::Folder(f) => siblings(&mut f.items, id), _ => None })
}
/// Children of a folder, or the collection root.
fn children<'a>(c: &'a mut Collection, folder: Option<&str>) -> Option<&'a mut Vec<Item>> {
    match folder {
        None => Some(&mut c.items),
        Some(id) => match c.find_mut(id) { Some(Item::Folder(f)) => Some(&mut f.items), _ => None },
    }
}
fn fresh_ids(item: &mut Item) {
    match item {
        Item::Request(r) => { r.id = new_id(); for e in &mut r.examples { e.id = new_id(); } }
        Item::Folder(f) => { f.id = new_id(); f.items.iter_mut().for_each(fresh_ids); }
    }
}
fn contains(item: &Item, id: &str) -> bool { item.id() == id || matches!(item, Item::Folder(f) if f.items.iter().any(|x| contains(x, id))) }

/// Moves (or copies) an item to `folder` of `to`, at `index` or the end. Across collections the
/// target is written first, and the source only changes once the item is safely there.
fn transfer(app: &mut AppState, from: (&str, &str), to: &str, folder: Option<&str>, index: Option<usize>, copy: bool) {
    // Notice outside edits first, so that the move applies to what is on disk now.
    app.sync_outside();
    let Some(item) = app.collection(from.0).and_then(|c| c.find(from.1)).cloned() else { return };
    if folder.is_some_and(|f| contains(&item, f)) && !copy { return app.toasts.error("A folder cannot be moved into itself"); }
    let undecided = app.files.clashes.iter().any(|c| match c {
        Clash::Collection { id, .. } => id == to || id == from.0,
        Clash::Tab { theirs: Theirs::Request(t), .. } => contains(&item, &t.id),
        _ => false,
    });
    if undecided { return app.refuse_undecided(); }
    let mut item = item;
    if copy { fresh_ids(&mut item); }
    let id = item.id().to_string();
    let mut index = index;
    if from.0 == to {
        let Some(c) = app.collection_mut(to) else { return };
        if !copy {
            // Removing an earlier sibling shifts the insertion point left.
            if parent_of(&c.items, from.1, None).as_deref() == folder && let Some((_, pos)) = siblings(&mut c.items, from.1) && index.is_some_and(|i| i > pos) { index = index.map(|i| i - 1); }
            c.remove(from.1);
        }
    }
    let before = app.collection(to).cloned();
    let Some(list) = app.collection_mut(to).and_then(|c| children(c, folder)) else { return };
    let at = index.unwrap_or(list.len()).min(list.len());
    list.insert(at, item.clone());
    // One collection is written in one go: refused, nothing on disk changed and the choice is shown.
    if from.0 == to || copy { return app.save_collection(to); }
    if !app.try_save_collection(to) { return not_moved(app, to, before); }
    let source = app.collection(from.0).cloned();
    if let Some(c) = app.collection_mut(from.0) { c.remove(from.1); }
    if !app.try_save_collection(from.0) {
        // Take it out of the target again, so that it exists once.
        if let Some(c) = app.collection_mut(to) { c.remove(&id); }
        app.save_collection(to);
        return not_moved(app, from.0, source);
    }
    for t in &mut app.tabs {
        if let TabKind::Request(r) = &mut t.kind && contains(&item, &r.draft.id) && r.collection.as_deref() == Some(from.0) { r.collection = Some(to.into()); }
    }
}

/// The move was refused. Nothing of the user's is in `id` beyond the move itself, so the version on
/// disk is loaded; edited tabs still get the usual choice.
fn not_moved(app: &mut AppState, id: &str, before: Option<Collection>) {
    if let Some(at) = app.files.clashes.iter().position(|c| matches!(c, Clash::Collection { id: x, .. } if x == id)) {
        app.files.clashes.remove(at);
        app.load_restored("collection", id);
    } else if let Some(before) = before && let Some(c) = app.collection_mut(id) {
        *c = before;
    }
    app.toasts.error("Not moved: the files could not be written. Nothing was changed.");
}

fn run(app: &mut AppState, cmd: Cmd) {
    match cmd {
        Cmd::GitHistory(n) => if let Some(id) = &n.id { crate::views::git::open_request_history(app, &n.collection, id) },
        Cmd::Toggle(id) => { if !app.ui.expanded.remove(&id) { app.ui.expanded.insert(id); } }
        Cmd::Select(id) => { if !app.sidebar.selected.remove(&id) { app.sidebar.selected.insert(id); } }
        Cmd::Open(n, pin) => {
            app.sidebar.selected.clear();
            match (&n.id, n.method.is_some()) { (Some(id), true) => app.open_request(&n.collection, id, pin), (folder, _) => app.open_container(&n.collection, folder.as_deref(), pin) }
        }
        Cmd::NewRequest(n, protocol) => {
            let method = if protocol == Protocol::Http { "GET" } else { "" };
            let req = Request { name: "New Request".into(), method: method.into(), protocol, ..Default::default() };
            let id = req.id.clone();
            if app.upsert_request(&n.collection, n.id.as_deref(), req) {
                app.ui.expanded.insert(n.id.clone().unwrap_or_else(|| n.collection.clone()));
                app.open_request(&n.collection, &id, true);
            }
        }
        Cmd::NewFolder(n) => {
            app.ui.expanded.insert(n.id.clone().unwrap_or_else(|| n.collection.clone()));
            let folder = Folder::default();
            let id = folder.id.clone();
            if let Some(list) = app.collection_mut(&n.collection).and_then(|c| children(c, n.id.as_deref())) {
                list.push(Item::Folder(folder));
                app.save_collection(&n.collection);
                app.dialog = Some(Dialog::rename_item(n.collection, Some(id), "New Folder".into()));
            }
        }
        Cmd::Rename(n) => app.dialog = Some(Dialog::rename_item(n.collection, n.id, n.name)),
        Cmd::Duplicate(n) => match n.id {
            None => {
                let Some(mut c) = app.collection(&n.collection).cloned() else { return };
                c.id = new_id();
                c.name = format!("{} copy", c.name);
                c.items.iter_mut().for_each(fresh_ids);
                app.upsert_collection(c);
            }
            Some(id) => {
                let Some(c) = app.collection_mut(&n.collection) else { return };
                if let Some((list, i)) = siblings(&mut c.items, &id) {
                    let mut copy = list[i].clone();
                    fresh_ids(&mut copy);
                    match &mut copy { Item::Request(r) => r.name.push_str(" copy"), Item::Folder(f) => f.name.push_str(" copy") }
                    list.insert(i + 1, copy);
                    app.save_collection(&n.collection);
                }
            }
        },
        Cmd::Delete(n) => delete(app, n),
        Cmd::Cut(n) => if let Some(id) = n.id { app.sidebar.clipboard = Some((n.collection, id, true)); },
        Cmd::Copy(n) => if let Some(id) = n.id { app.sidebar.clipboard = Some((n.collection, id, false)); app.toasts.info(format!("Copied “{}”", n.name)); },
        Cmd::Paste(n) => {
            let Some((c, id, cut)) = app.sidebar.clipboard.clone() else { return };
            // Pasting on a request puts the item next to it.
            let (folder, index) = if n.method.is_some() {
                let found = app.collection_mut(&n.collection).and_then(|col| {
                    let target = n.id.clone()?;
                    let parent = parent_of(&col.items, &target, None);
                    siblings(&mut col.items, &target).map(|x| (parent, x.1 + 1))
                });
                match found { Some((f, i)) => (f, Some(i)), None => return }
            } else { (n.id.clone(), None) };
            transfer(app, (&c, &id), &n.collection, folder.as_deref(), index, !cut);
            if cut { app.sidebar.clipboard = None; }
        }
        Cmd::Move(n, delta) => {
            match &n.id {
                None => {
                    let Some(i) = app.ws.collections.iter().position(|c| c.id == n.collection) else { return };
                    let j = (i as i32 + delta).clamp(0, app.ws.collections.len() as i32 - 1) as usize;
                    app.ws.collections.swap(i, j);
                }
                Some(id) => {
                    let Some(c) = app.collection_mut(&n.collection) else { return };
                    if let Some((list, i)) = siblings(&mut c.items, id) {
                        let j = (i as i32 + delta).clamp(0, list.len() as i32 - 1) as usize;
                        list.swap(i, j);
                        app.save_collection(&n.collection);
                    }
                }
            }
        }
        Cmd::Group(n) => {
            let Some(id) = n.id else { return };
            let mut ids: Vec<String> = app.sidebar.selected.drain().collect();
            if !ids.contains(&id) { ids.push(id.clone()); }
            let Some(c) = app.collection_mut(&n.collection) else { return };
            let folder_id = new_id();
            let Some((list, at)) = siblings(&mut c.items, &id) else { return };
            list.insert(at, Item::Folder(Folder { id: folder_id.clone(), ..Default::default() }));
            let moved: Vec<Item> = ids.iter().filter_map(|i| c.remove(i)).collect();
            if let Some(Item::Folder(f)) = c.find_mut(&folder_id) { f.items = moved; }
            app.save_collection(&n.collection);
            app.ui.expanded.insert(folder_id.clone());
            app.dialog = Some(Dialog::rename_item(n.collection, Some(folder_id), "New Folder".into()));
        }
        Cmd::Drop { from, onto, place } => {
            if Some(&from.1) == onto.id.as_ref() { return; }
            let (folder, index) = match (place, &onto.id) {
                (Where::Into, f) => (f.clone(), None),
                (_, Some(target)) => {
                    let Some(c) = app.collection_mut(&onto.collection) else { return };
                    let parent = parent_of(&c.items, target, None);
                    let Some((_, i)) = siblings(&mut c.items, target) else { return };
                    (parent, Some(if matches!(place, Where::After) { i + 1 } else { i }))
                }
                (_, None) => (None, None),
            };
            transfer(app, (&from.0, &from.1), &onto.collection, folder.as_deref(), index, false);
        }
        Cmd::Feature(n, section) => app.open_feature(section, Some(Target { collection: n.collection, folder: n.id })),
        Cmd::Export(n) => app.dialog = Some(Dialog::export(n.collection, 0)),
        Cmd::Docs(n) => app.dialog = Some(Dialog::export(n.collection, 2)),
        Cmd::Reveal(n) => match reveal::locate(&app.store.root, &n.collection, n.id.as_ref()) {
            Some(path) => reveal::reveal(app, path),
            None => app.toasts.error("This item has no file yet"),
        },
        Cmd::Terminal(n) => match reveal::locate(&app.store.root, &n.collection, n.id.as_ref()) {
            Some(path) => {
                let dir = if path.is_dir() { path } else { path.parent().map(Into::into).unwrap_or(path) };
                reveal::terminal(app, dir);
            }
            None => app.toasts.error("This item has no file yet"),
        },
    }
}

fn parent_of(items: &[Item], id: &str, parent: Option<&str>) -> Option<Id> {
    if items.iter().any(|x| x.id() == id) { return parent.map(Into::into); }
    items.iter().find_map(|x| match x { Item::Folder(f) => parent_of(&f.items, id, Some(&f.id)), _ => None })
}

fn delete(app: &mut AppState, n: Node) {
    if app.files.read_only { return app.toasts.error("Nothing can be deleted while the workspace is read-only."); }
    let what = if n.id.is_none() { "collection" } else if n.method.is_some() { "request" } else { "folder" };
    let body = if n.id.is_none() { format!("“{}” moves to the trash, where it can be restored.", n.name) }
        else { format!("“{}” is removed. A version of the collection is kept so it can be recovered.", n.name) };
    let extra: Vec<Id> = app.sidebar.selected.iter().filter(|i| Some(*i) != n.id.as_ref() && app.collection(&n.collection).is_some_and(|c| c.find(i).is_some())).cloned().collect();
    let title = if extra.is_empty() { format!("Delete {what}?") } else { format!("Delete {} items?", extra.len() + 1) };
    app.confirm = Some(Confirm::new(title, body, "Delete", move |app| {
        match n.id {
            None => {
                if let Err(e) = app.store.delete_collection(&n.collection) { app.toasts.error(format!("Delete failed: {e}")); return; }
                app.ws.collections.retain(|c| c.id != n.collection);
                app.drop_tabs(|t| matches!(&t.kind, TabKind::Request(r) if r.collection.as_ref() == Some(&n.collection)) || matches!(&t.kind, TabKind::Container(c) if c.collection == n.collection));
            }
            Some(id) => {
                if let Some(c) = app.collection(&n.collection) && let Err(e) = app.store.save_version(c, &format!("Before deleting {}", n.name)) {
                    app.toasts.error(format!("Could not keep a version: {e}"));
                }
                let ids: Vec<Id> = extra.into_iter().chain([id]).collect();
                let Some(c) = app.collection_mut(&n.collection) else { return };
                let gone: Vec<Item> = ids.iter().filter_map(|i| c.remove(i)).collect();
                app.save_collection(&n.collection);
                app.sidebar.selected.clear();
                app.drop_tabs(|t| match &t.kind {
                    TabKind::Request(r) => gone.iter().any(|g| contains(g, &r.draft.id)),
                    TabKind::Container(c) => c.folder.as_ref().is_some_and(|f| gone.iter().any(|g| contains(g, f))),
                    _ => false,
                });
            }
        }
    }).danger());
}

#[cfg(test)]
mod tests {
    use super::*;
    use packet_core::store::Store;
    #[test]
    fn moving_a_request_into_a_changed_collection_keeps_it_on_disk() {
        let dir = std::env::temp_dir().join(format!("packet-r2-move-{}", new_id()));
        let (store, _) = Store::open(&dir).unwrap();
        for c in &crate::demo::workspace().collections { store.save_collection(c).unwrap(); }
        let mut other = Collection { name: "Target".into(), ..Default::default() };
        other.id = "c-target".into();
        store.save_collection(&other).unwrap();
        let rt = tokio::runtime::Runtime::new().unwrap();
        let (store, ws) = crate::state::workspace::load(&dir).unwrap();
        let mut app = AppState::new(store, ws, AppSettings::default(), rt.handle().clone(), egui::Context::default(), false);
        let file = dir.join("collections/target/collection.yaml");
        let mut text = std::fs::read_to_string(&file).unwrap();
        text.push_str("docs: edited outside\n");
        std::fs::write(&file, text).unwrap();
        transfer(&mut app, ("c-orders", "r-list"), "c-target", None, None, false);
        let (_, disk) = Store::open_read_only(&dir).unwrap();
        let found = disk.collections.iter().any(|c| c.find("r-list").is_some());
        println!("pending clashes: {}", app.files.clashes.len());
        let _ = std::fs::remove_dir_all(&dir);
        assert!(found, "the moved request is in no collection on disk");
    }

    #[test]
    fn a_move_the_target_cannot_take_leaves_both_collections_as_they_were() {
        let dir = std::env::temp_dir().join(format!("packet-move-{}", new_id()));
        let (store, _) = Store::open(&dir).unwrap();
        for c in &crate::demo::workspace().collections { store.save_collection(c).unwrap(); }
        store.save_collection(&Collection { id: "c-target".into(), name: "Target".into(), ..Default::default() }).unwrap();
        let rt = tokio::runtime::Runtime::new().unwrap();
        let (store, ws) = crate::state::workspace::load(&dir).unwrap();
        let mut app = AppState::new(store, ws, AppSettings::default(), rt.handle().clone(), egui::Context::default(), false);
        // The target's folder cannot be written to.
        let folder = dir.join("collections/target");
        std::fs::remove_dir_all(&folder).unwrap();
        std::fs::write(&folder, "in the way").unwrap();
        app.open_request("c-orders", "r-list", true);
        let id = app.tabs[app.active].id;
        transfer(&mut app, ("c-orders", "r-list"), "c-target", None, None, false);
        let (_, disk) = Store::open_read_only(&dir).unwrap();
        assert!(disk.collections.iter().any(|c| c.id == "c-orders" && c.find("r-list").is_some()), "the source still has it");
        assert!(app.collection("c-orders").unwrap().find("r-list").is_some());
        assert_eq!(app.request_tab_mut(id).unwrap().collection.as_deref(), Some("c-orders"));
        // Folders move with their requests, and their tabs follow.
        std::fs::remove_file(&folder).unwrap();
        app.load_restored("collection", "c-target");
        app.upsert_collection(Collection { id: "c-other".into(), name: "Other".into(), ..Default::default() });
        transfer(&mut app, ("c-orders", "f-orders"), "c-other", None, None, false);
        assert_eq!(app.request_tab_mut(id).unwrap().collection.as_deref(), Some("c-other"));
        let (_, disk) = Store::open_read_only(&dir).unwrap();
        let holds: Vec<&str> = disk.collections.iter().filter(|c| c.find("r-list").is_some()).map(|c| c.id.as_str()).collect();
        assert_eq!(holds, ["c-other"]);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
