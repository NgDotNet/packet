//! The Sync view: which collections follow a document, and the review of its changes.
use super::sync::{self, Review};
use crate::{state::AppState, theme::{self, pal}, views::pagekit as kit, widgets::{self, Icon, Kind}};
use packet_convert::sync::{Change, Kind as ChangeKind};
use packet_core::Collection;
use eframe::egui::{self, RichText, Stroke, Ui, pos2};

const POLL: [(u32, &str); 5] = [(0, "Only when asked"), (5, "Every 5 minutes"), (15, "Every 15 minutes"), (60, "Every hour"), (1440, "Every day")];

pub fn ui(ui: &mut Ui, app: &mut AppState) {
    if app.ws.collections.is_empty() {
        widgets::empty_state(ui, Icon::Spec, "Nothing to keep in sync", "Link a collection to an OpenAPI document to review its changes here. Create or import a collection first.");
        return;
    }
    if app.collection(&app.apispecs.sync.selected).is_none() {
        let linked = app.ws.collections.iter().find(|c| c.spec.is_some()).or_else(|| app.ws.collections.first());
        app.apispecs.sync.selected = linked.map(|c| c.id.clone()).unwrap_or_default();
    }
    kit::split(ui, app, 210.0, list, detail);
}

fn list(ui: &mut Ui, app: &mut AppState) {
    let p = pal(ui.ctx());
    widgets::caption(ui, "Collections");
    let mut select = None;
    egui::ScrollArea::vertical().id_salt("sync-list").auto_shrink(false).show(ui, |ui| {
        ui.spacing_mut().item_spacing.y = 2.0;
        let s = &app.apispecs.sync;
        for c in &app.ws.collections {
            let on = s.selected == c.id;
            let (rect, r) = widgets::row(ui, 44.0, on);
            let (dot, sub) = match &c.spec {
                None => (p.border_strong, "not linked"),
                Some(_) if s.errors.contains_key(&c.id) => (p.error, "check failed"),
                Some(_) if s.found.contains(&c.id) => (p.warn, "changes found"),
                Some(_) => (p.success, "linked"),
            };
            ui.painter().circle_filled(pos2(rect.left() + 12.0, rect.top() + 15.0), 4.5, dot);
            widgets::paint_text(ui.painter(), pos2(rect.left() + 26.0, rect.top() + 15.0), rect.width() - 32.0, &c.name, theme::ui_font(13.0), p.text);
            widgets::paint_text(ui.painter(), pos2(rect.left() + 26.0, rect.top() + 32.0), rect.width() - 32.0, sub, theme::ui_font(11.0), p.dim);
            r.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, on, &c.name));
            if r.clicked() { select = Some(c.id.clone()); }
        }
    });
    if let Some(id) = select && id != app.apispecs.sync.selected {
        let s = &mut app.apispecs.sync;
        s.selected = id;
        s.source.clear();
        s.review = None;
        s.done = None;
    }
}

fn detail(ui: &mut Ui, app: &mut AppState) {
    let p = pal(ui.ctx());
    let id = app.apispecs.sync.selected.clone();
    let Some(c) = app.collection(&id) else { return };
    let (name, link) = (c.name.clone(), c.spec.clone());
    ui.label(theme::semibold(&name).size(16.0));
    let Some(link) = link else { return link_form(ui, app, &id) };
    ui.add(egui::Label::new(RichText::new(&link.source).monospace().size(11.5).color(p.dim)).truncate().selectable(true));
    ui.add_space(4.0);
    let checking = app.apispecs.sync.checking.contains(&id);
    let (mut check, mut unlink, mut undo, mut poll) = (false, false, false, None);
    ui.horizontal_wrapped(|ui| {
        ui.add_enabled_ui(!checking, |ui| check = widgets::button(ui, Kind::Primary, Some(Icon::Refresh), if checking { "Checking…" } else { "Check now" }).clicked());
        let shown = POLL.iter().find(|x| x.0 == link.poll_minutes).map_or_else(|| format!("Every {} minutes", link.poll_minutes), |x| x.1.into());
        kit::combo(ui, "sync-poll", 140.0, &shown, |ui| {
            for (minutes, label) in POLL { if ui.selectable_label(link.poll_minutes == minutes, label).clicked() { poll = Some(minutes); } }
        });
        if sync::can_undo(app, &id) { undo = widgets::secondary(ui, "Undo last sync").clicked(); }
        unlink = widgets::ghost(ui, "Unlink").clicked();
    });
    if sync::polling_paused(app, &id) {
        kit::warning(ui, p.warn, &format!("Timed checking is paused, it came with this workspace. Enabled, Packet fetches {} every {} minutes while it is open.", link.source, link.poll_minutes));
        if widgets::button(ui, Kind::Primary, Some(Icon::Check), "Enable").clicked() { sync::enable_polling(app, &id); }
    } else if link.poll_minutes > 0 { widgets::hint(ui, "Checked only while Packet is open. A change is flagged, never applied."); }
    if let Some(m) = poll { sync::set_poll(app, &id, m); }
    if check { sync::check(app, &id); }
    if undo { sync::ask_undo(app, &id); }
    if unlink { sync::unlink(app, &id); }
    if let Some(e) = app.apispecs.sync.errors.get(&id) { kit::warning(ui, p.error, e); }
    if let Some((_, s)) = app.apispecs.sync.done.as_ref().filter(|d| d.0 == id) {
        kit::warning(ui, p.success, &format!("Synced: {} added, {} updated, {} removed, {} skipped.", s.added, s.updated, s.removed, s.skipped));
    }
    if app.apispecs.sync.review.as_ref().is_some_and(|r| r.collection == id) {
        review(ui, app);
    } else if app.apispecs.sync.found.contains(&id) {
        kit::warning(ui, p.warn, "The document changed since it was last applied. Check now to review the changes.");
    } else if !checking {
        widgets::hint(ui, "Check now compares the document with this collection and lists what differs.");
    }
}

fn link_form(ui: &mut Ui, app: &mut AppState, id: &str) {
    widgets::hint(ui, "Link this collection to its OpenAPI document. You then review added, removed and changed requests before anything is touched.");
    ui.add_space(8.0);
    widgets::caption(ui, "File or web address");
    let mut go = false;
    ui.horizontal(|ui| {
        let r = widgets::input(ui, &mut app.apispecs.sync.source, "specs/openapi.yaml or https://…", (ui.available_width() - 170.0).max(120.0));
        go = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
        if widgets::secondary(ui, "Choose").clicked() { app.bg.pick_file(|app, f| app.apispecs.sync.source = f.display().to_string()); }
        go |= widgets::button(ui, Kind::Primary, None, "Link").clicked();
    });
    if !app.apispecs.files.is_empty() {
        ui.add_space(4.0);
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new("In this workspace:").size(12.0).color(pal(ui.ctx()).dim));
            for f in app.apispecs.files.clone() { if widgets::ghost(ui, &f).clicked() { app.apispecs.sync.source = format!("specs/{f}"); } }
        });
    }
    if go {
        let source = app.apispecs.sync.source.clone();
        if sync::link(app, id, &source, None) { sync::check(app, id); }
    }
}

fn kind_text(k: ChangeKind) -> &'static str {
    match k { ChangeKind::Added => "added", ChangeKind::Removed => "removed", ChangeKind::Changed => "changed", ChangeKind::Drift => "edited here" }
}

fn field_text(f: &str) -> &str {
    match f { "request" => "request", "name" => "name", "url" => "address", "params" => "query parameters", "path_vars" => "path parameters", "headers" => "headers", "body" => "body", "auth" => "authentication", "docs" => "description", "examples" => "examples", "variable" => "variable", other => other }
}

fn lines(ui: &mut Ui, sign: &str, color: egui::Color32, text: &[String]) {
    const SHOWN: usize = 14;
    for l in text.iter().take(SHOWN) {
        ui.add(egui::Label::new(RichText::new(format!("{sign} {l}")).monospace().size(11.0).color(color)).wrap().selectable(true));
    }
    if text.len() > SHOWN { ui.label(RichText::new(format!("{sign} … {} more lines", text.len() - SHOWN)).monospace().size(11.0).color(color)); }
}

/// Unchanged lines at both ends are noise.
fn differing<'a>(a: &'a [String], b: &'a [String]) -> (&'a [String], &'a [String]) {
    let head = a.iter().zip(b).take_while(|(x, y)| x == y).count();
    let tail = a[head..].iter().rev().zip(b[head..].iter().rev()).take_while(|(x, y)| x == y).count();
    (&a[head..a.len() - tail], &b[head..b.len() - tail])
}

fn change(ui: &mut Ui, r: &mut Review, c: &Collection, i: usize) {
    let p = pal(ui.ctx());
    let after = r.after(c, i);
    let x: &Change = &r.plan.changes[i];
    let mut on = r.accepted(x);
    let color = match x.kind { ChangeKind::Added => p.success, ChangeKind::Removed => p.error, ChangeKind::Changed => p.warn, ChangeKind::Drift => p.dim };
    egui::Frame::new().fill(p.surface).stroke(Stroke::new(1.0, p.border)).corner_radius(theme::RADIUS).inner_margin(egui::Margin::symmetric(10, 6)).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.horizontal(|ui| {
            widgets::chip(ui, kind_text(x.kind), color);
            ui.label(theme::semibold(field_text(&x.field)).size(12.5));
            if x.conflict { widgets::chip(ui, "you edited this too", p.error); }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let was = on;
                widgets::segmented(ui, &mut on, &[(false, "Skip"), (true, "Accept")]);
                if was != on { r.choices.insert(x.id.clone(), on); }
            });
        });
        let (before, now) = differing(&x.before, &after);
        lines(ui, "-", p.error, before);
        lines(ui, "+", p.success, now);
        if before.is_empty() && now.is_empty() { ui.label(RichText::new("The shown text stays the same.").size(11.5).color(p.faint)); }
    });
}

fn review(ui: &mut Ui, app: &mut AppState) {
    let p = pal(ui.ctx());
    let Some(mut r) = app.apispecs.sync.review.take() else { return };
    let Some(c) = app.collection(&r.collection) else { return };
    let (mut apply, mut close) = (false, false);
    ui.separator();
    for w in r.plan.warnings.iter().take(3) { kit::warning(ui, p.warn, w); }
    if r.plan.changes.is_empty() {
        ui.horizontal(|ui| {
            widgets::chip(ui, "Nothing differs", p.success);
            apply = widgets::secondary(ui, "Mark as up to date").clicked();
            close = widgets::ghost(ui, "Close").clicked();
        });
    } else {
        let n = r.plan.changes.iter().filter(|x| r.accepted(x)).count();
        ui.horizontal_wrapped(|ui| {
            apply = widgets::button(ui, Kind::Primary, Some(Icon::Check), &format!("Apply {n} of {}", r.plan.changes.len())).clicked();
            if widgets::secondary(ui, "Accept all").clicked() { r.all(true); }
            if widgets::secondary(ui, "Skip all").clicked() { r.all(false); }
            close = widgets::ghost(ui, "Close").clicked();
        });
        if ui.checkbox(&mut r.preserve, "Keep my values (parameters, headers, body and sign-in that you filled in)").changed() { r.forget_results(); }
        egui::ScrollArea::vertical().id_salt("sync-changes").auto_shrink(false).show(ui, |ui| {
            let mut last = None;
            for i in 0..r.plan.changes.len() {
                let x = &r.plan.changes[i];
                let head = if x.operation.is_empty() { "Whole collection".to_owned() } else { format!("{}  ·  {}", x.title, x.operation) };
                if last.as_deref() != Some(head.as_str()) {
                    ui.add_space(6.0);
                    ui.add(egui::Label::new(theme::semibold(&head).size(12.5)).truncate());
                    last = Some(head);
                }
                change(ui, &mut r, c, i);
            }
        });
    }
    app.apispecs.sync.review = (!close).then_some(r);
    if apply { sync::apply(app); }
}
