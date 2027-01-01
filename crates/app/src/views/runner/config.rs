//! Left column: what to run and how.
use super::{Run, Saved, State, StepView, options};
use crate::{state::AppState, theme::{self, pal}, views::pagekit as kit, widgets::{self, Icon, icons}};
use packet_core::{Item, Response, TestResult};
use packet_engine::{SendResult, runner};
use eframe::egui::{self, Rect, RichText, Sense, Stroke, Ui, pos2, vec2};

pub fn actions(ui: &mut Ui, app: &mut AppState, s: &mut State) {
    if s.run.as_ref().is_some_and(|r| r.running) {
        if widgets::button(ui, widgets::Kind::Danger, Some(Icon::Stop), "Stop").clicked() { s.stop(); }
        let label = if s.run.as_ref().is_some_and(Run::paused) { "Resume" } else { "Pause" };
        if widgets::secondary(ui, label).clicked() { s.toggle_pause(); }
    } else {
        let n = s.planned(app).len();
        ui.add_enabled_ui(n > 0, |ui| {
            if widgets::button(ui, widgets::Kind::Primary, Some(Icon::Runner), &format!("Run {n} request{}", if n == 1 { "" } else { "s" })).clicked() { s.start(app); }
        });
    }
}

pub fn ui(ui: &mut Ui, app: &mut AppState, s: &mut State) {
    egui::ScrollArea::vertical().id_salt("runner-config").auto_shrink(false).show(ui, |ui| {
        kit::field(ui, "Collection", |ui| if kit::collection_combo(ui, app, "runner-collection", &mut s.cfg.collection) { s.cfg.folder = None; s.cfg.tags_include.clear(); s.cfg.tags_exclude.clear(); s.cfg.collection_env = "@active".into(); });
        let folders = app.collection(&s.cfg.collection).map(kit::folders).unwrap_or_default();
        if !folders.is_empty() {
            kit::field(ui, "Folder", |ui| {
                let name = folders.iter().find(|f| Some(&f.0) == s.cfg.folder.as_ref()).map_or("Whole collection", |f| f.1.as_str()).to_owned();
                let w = ui.available_width();
                kit::combo(ui, "runner-folder", w, &name, |ui| {
                    if ui.selectable_label(s.cfg.folder.is_none(), "Whole collection").clicked() { s.cfg.folder = None; }
                    for (id, n) in &folders { if ui.selectable_label(s.cfg.folder.as_ref() == Some(id), n).clicked() { s.cfg.folder = Some(id.clone()); } }
                });
            });
        }
        kit::field(ui, "Environment", |ui| kit::env_combo(ui, app, "runner-env", &mut s.cfg.env));
        options::collection_env(ui, app, s);
        requests(ui, app, s);
        options::tags(ui, app, s);
        ui.add_space(6.0);
        widgets::caption(ui, "Run settings");
        kit::number(ui, "Iterations", &mut s.cfg.iterations, 1..=10_000, "");
        kit::number(ui, "Delay", &mut s.cfg.delay_ms, 0..=600_000, " ms");
        data_file(ui, app, s);
        ui.add_space(4.0);
        ui.checkbox(&mut s.cfg.stop_on_failure, "Stop on first failure");
        ui.checkbox(&mut s.cfg.persist_variables, "Keep variable values after the run");
        ui.checkbox(&mut s.cfg.save_responses, "Keep response bodies");
        options::report_details(ui, s);
        ui.checkbox(&mut s.cfg.use_cookies, "Use stored cookies");
        ui.add_enabled(s.cfg.use_cookies, egui::Checkbox::new(&mut s.cfg.save_cookies, "Save cookies after the run"));
    });
}

fn data_file(ui: &mut Ui, app: &mut AppState, s: &mut State) {
    let p = pal(ui.ctx());
    ui.add_space(4.0);
    widgets::caption(ui, "Data file (CSV or JSON)");
    ui.horizontal(|ui| {
        widgets::input(ui, &mut s.cfg.data_file, "Optional, one iteration per row", ui.available_width() - 82.0);
        if widgets::secondary(ui, "Choose").clicked() { app.bg.pick_file(|app, f| app.runner.cfg.data_file = f.display().to_string()); }
    });
    match s.preview.as_ref().map(|p| &p.1) {
        Some(Ok(rows)) => {
            let rows = rows.clone();
            let keys: Vec<&String> = rows.first().map(|r| r.keys().take(4).collect()).unwrap_or_default();
            ui.label(RichText::new(format!("{} rows. With 1 iteration every row runs once.", rows.len())).size(11.5).color(p.dim));
            egui::Frame::new().fill(p.surface).stroke(Stroke::new(1.0, p.border)).corner_radius(theme::RADIUS).inner_margin(8).show(ui, |ui| {
                egui::ScrollArea::horizontal().id_salt("runner-preview").show(ui, |ui| {
                    egui::Grid::new("runner-preview-grid").striped(true).spacing(vec2(12.0, 3.0)).show(ui, |ui| {
                        for k in &keys { ui.label(theme::semibold(k.as_str()).size(11.5)); }
                        ui.end_row();
                        for row in rows.iter().take(4) {
                            for k in &keys { ui.label(RichText::new(row.get(*k).map(|v| v.chars().take(24).collect::<String>()).unwrap_or_default()).monospace().size(11.0).color(p.dim)); }
                            ui.end_row();
                        }
                    });
                });
            });
        }
        Some(Err(e)) => { ui.label(RichText::new(e).size(11.5).color(p.error)); }
        None => {}
    }
}

fn requests(ui: &mut Ui, app: &mut AppState, s: &mut State) {
    let p = pal(ui.ctx());
    let mut picks = s.picks(app);
    let before = picks.clone();
    ui.horizontal(|ui| {
        widgets::caption(ui, &format!("Requests ({}/{})", picks.iter().filter(|p| p.1).count(), picks.len()));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if widgets::ghost(ui, "Reset order").clicked() { let k = s.order_key(); s.cfg.order.shift_remove(&k); picks.clear(); }
            if widgets::ghost(ui, "None").clicked() { picks.iter_mut().for_each(|p| p.1 = false); }
            if widgets::ghost(ui, "All").clicked() { picks.iter_mut().for_each(|p| p.1 = true); }
        });
    });
    if picks.is_empty() {
        if before.is_empty() { widgets::hint(ui, "This collection has no requests yet."); }
        return;
    }
    let Some(c) = app.collection(&s.cfg.collection) else { return };
    let mut moved: Option<(usize, usize)> = None;
    egui::Frame::new().fill(p.surface).stroke(Stroke::new(1.0, p.border)).corner_radius(theme::RADIUS).inner_margin(4).show(ui, |ui| {
        egui::ScrollArea::vertical().id_salt("runner-requests").max_height(232.0).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            let mut tops = vec![];
            let mut dropped = None;
            let n = picks.len();
            for (i, (id, on)) in picks.iter_mut().enumerate() {
                let Some(Item::Request(r)) = c.find(id) else { continue };
                let (rect, row) = widgets::row(ui, 28.0, false);
                tops.push(rect.center().y);
                if row.drag_stopped() { dropped = row.interact_pointer_pos().map(|pos| (i, pos.y)); }
                if row.dragged() { ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing); }
                let hot = ui.rect_contains_pointer(rect);
                let tick = Rect::from_center_size(pos2(rect.left() + 13.0, rect.center().y), vec2(16.0, 16.0));
                ui.painter().rect(tick, 4, if *on { p.accent } else { p.raised }, Stroke::new(1.0, if *on { p.accent } else { p.border_strong }), egui::StrokeKind::Inside);
                if *on { icons::paint(ui.painter(), tick.shrink(3.0), Icon::Check, p.on_accent); }
                widgets::paint_method(ui.painter(), Rect::from_min_size(pos2(rect.left() + 24.0, rect.top()), vec2(34.0, rect.height())), &p, &r.method);
                widgets::paint_text(ui.painter(), pos2(rect.left() + 66.0, rect.center().y), rect.width() - 66.0 - if hot { 48.0 } else { 6.0 }, &r.name, theme::ui_font(12.5), if *on { p.text } else { p.faint });
                row.widget_info(|| egui::WidgetInfo::selected(egui::Role::CheckBox, true, *on, &r.name));
                if row.clicked() { *on = !*on; }
                if hot {
                    for (k, (icon_up, enabled)) in [(true, i > 0), (false, i + 1 < n)].into_iter().enumerate() {
                        let b = Rect::from_center_size(pos2(rect.right() - 34.0 + k as f32 * 22.0, rect.center().y), vec2(20.0, 20.0));
                        let br = ui.interact(b, row.id.with(k), Sense::click()).on_hover_text(if icon_up { "Move up" } else { "Move down" });
                        if br.hovered() { ui.painter().rect_filled(b, 4, p.raised); }
                        let color = if !enabled { p.faint } else { p.dim };
                        let d = if icon_up { -1.0 } else { 1.0 };
                        let c = b.center();
                        ui.painter().line(vec![pos2(c.x - 4.0, c.y - 2.0 * d), pos2(c.x, c.y + 2.0 * d), pos2(c.x + 4.0, c.y - 2.0 * d)], Stroke::new(1.5, color));
                        if br.clicked() && enabled { moved = Some((i, if icon_up { i - 1 } else { i + 1 })); }
                    }
                }
            }
            if let Some((from, y)) = dropped {
                let to = tops.iter().filter(|t| **t < y).count().min(n - 1);
                moved = Some((from, to));
            }
        });
    });
    if let Some((from, to)) = moved && from < picks.len() {
        let item = picks.remove(from);
        picks.insert(to.min(picks.len()), item);
    }
    if picks != before && !picks.is_empty() { s.set_picks(picks); }
}

pub fn demo(app: &mut AppState) {
    let now = chrono::Utc::now().timestamp_millis();
    let names = [("List orders", "GET", "/v1/orders"), ("Create order", "POST", "/v1/orders"), ("Get order", "GET", "/v1/orders/ord_1004"), ("Update order", "PATCH", "/v1/orders/ord_1004"), ("Cancel order", "DELETE", "/v1/orders/ord_1004"), ("Capture payment", "POST", "/v1/payments"), ("Replace refund", "PUT", "/v1/refunds/re_9"), ("Health check", "HEAD", "/health")];
    let mut steps = vec![];
    let mut report = runner::Report { collection: "Orders API".into(), started_ms: now - 4000, duration_ms: 3184.0, ..Default::default() };
    for it in 0..2u32 {
        for (i, (name, method, path)) in names.iter().enumerate() {
            let fail = it == 1 && i == 3;
            let skip = i == 6;
            let status = if fail { 409 } else if *method == "POST" { 201 } else { 200 };
            let ms = 90.0 + (i as f64 * 37.0) % 160.0 + it as f64 * 11.0;
            let tests = if skip { vec![] } else {
                vec![TestResult { name: "Status is successful".into(), passed: !fail, error: fail.then(|| "expected 409 to be below 300".into()), ..Default::default() }, TestResult { name: "Responds under 500 ms".into(), passed: true, ..Default::default() }]
            };
            let url = format!("https://api.staging.example.com{path}");
            let body = format!("{{\n  \"id\": \"ord_1004\",\n  \"status\": \"{}\",\n  \"total\": 2598,\n  \"currency\": \"EUR\"\n}}", if fail { "locked" } else { "open" });
            let response = (!skip).then(|| Response { status, reason: if fail { "Conflict".into() } else { "OK".into() }, body: body.clone().into_bytes(), headers: vec![packet_core::KeyValue::new("content-type", "application/json")], timings: packet_core::Timings { total_ms: ms, ..Default::default() }, ..Default::default() });
            report.steps.push(runner::Step { iteration: it, name: name.to_string(), method: method.to_string(), url: url.clone(), status: if skip { 0 } else { status }, ms: if skip { 0.0 } else { ms }, bytes: body.len() as u64, tests: tests.clone(), ..Default::default() });
            let mut result = SendResult { response, tests, skipped: skip, ..Default::default() };
            result.request.method = method.to_string();
            result.request.url = url;
            steps.push(StepView { iteration: it, name: name.to_string(), result: Box::new(result) });
        }
    }
    report.requests = 14;
    report.passed = 27;
    report.failed = 1;
    report.skipped = 2;
    report.avg_ms = 171.0;
    let mut earlier = report.clone();
    earlier.started_ms -= 86_400_000;
    earlier.failed = 0;
    earlier.passed = 28;
    earlier.avg_ms = 149.0;
    earlier.steps.iter_mut().for_each(|s| s.tests.iter_mut().for_each(|t| { t.passed = true; t.error = None; }));
    let mut s = std::mem::take(&mut app.runner);
    s.sync(app);
    s.cfg.collection = "c-orders".into();
    s.cfg.iterations = 2;
    s.history = vec![Saved { id: "h1".into(), collection: "c-orders".into(), report: report.clone() }, Saved { id: "h0".into(), collection: "c-orders".into(), report: earlier }];
    s.selected = Some(11);
    s.run = Some(Run { generation: 1, collection: "c-orders".into(), total: steps.len(), steps, report: Some(report), ..Default::default() });
    app.runner = s;
}
