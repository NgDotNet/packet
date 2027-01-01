//! Monitor list, editor and run history.
use super::{State, first_failure};
use crate::{state::AppState, theme::{self, pal}, views::{pagekit as kit, response::time_text}, widgets::{self, Icon, confirm::Confirm}};
use packet_engine::{cron::Cron, monitor::Monitor, runner};
use eframe::egui::{self, Rect, RichText, Ui, pos2, vec2};
use kit::{Cell, col, num};

fn ok(r: &runner::Report) -> bool { r.failed == 0 && r.failed_requests == 0 }

fn schedule_text(m: &Monitor) -> String {
    if !m.cron.trim().is_empty() { format!("cron {}", m.cron.trim()) } else if m.every_minutes == 1 { "every minute".into() } else { format!("every {} minutes", m.every_minutes.max(1)) }
}

/// When the scheduler will run it next, for display.
fn next_run(m: &Monitor, here: bool) -> String {
    if !m.enabled || !here { return "Paused".into(); }
    if !m.cron.trim().is_empty() {
        return match Cron::parse(&m.cron) { Ok(c) => c.next_after(chrono::Local::now()).map_or_else(|| "Never".into(), |t| kit::when(t.timestamp_millis())), Err(e) => format!("{e:#}") };
    }
    let due = m.history.last().map_or(0, |r| r.started_ms + i64::from(m.every_minutes.max(1)) * 60_000);
    if due <= chrono::Utc::now().timestamp_millis() { "Now".into() } else { kit::when(due) }
}

pub fn ui(ui: &mut Ui, app: &mut AppState, s: &mut State) {
    kit::header(ui, "Monitors", "Run a collection on a schedule and be told when it fails", |ui| {
        if !app.ws.collections.is_empty() && widgets::button(ui, widgets::Kind::Primary, Some(Icon::Plus), "New monitor").clicked() { s.new_draft(app, None); }
    });
    let p = pal(ui.ctx());
    kit::warning(ui, p.info, "Monitors run only while Packet is open. Nothing runs after you quit; a monitor that is overdue runs once at the next start.");
    ui.add_space(6.0);
    if app.ws.collections.is_empty() {
        if kit::empty_action(ui, Icon::Monitor, "No collections", "A monitor runs the requests and tests of a collection.", "Import a collection") { app.actions.push(crate::state::Action::Import); }
        return;
    }
    if s.monitors.is_empty() && s.draft.is_none() {
        if kit::empty_action(ui, Icon::Monitor, "No monitors yet", "Check an API every few minutes or on a cron schedule, with retries and a desktop notification on failure.", "New monitor") { s.new_draft(app, None); }
        return;
    }
    if s.draft.is_none() && !s.monitors.iter().any(|m| Some(&m.id) == s.selected.as_ref()) { s.selected = s.monitors.first().map(|m| m.id.clone()); }
    kit::split(ui, &mut (s, app), 290.0, |ui, (s, app)| list(ui, app, s), |ui, (s, app)| detail(ui, app, s));
}

fn list(ui: &mut Ui, app: &mut AppState, s: &mut State) {
    let p = pal(ui.ctx());
    egui::ScrollArea::vertical().id_salt("monitor-list").auto_shrink(false).show(ui, |ui| {
        ui.spacing_mut().item_spacing.y = 4.0;
        let mut toggle = None;
        for m in &s.monitors {
            let selected = s.selected.as_ref() == Some(&m.id);
            let (rect, r) = widgets::row(ui, 58.0, selected);
            let last = m.history.last();
            let foreign = s.paused_here(app, m);
            let color = if !m.enabled || foreign { p.faint } else { match last { Some(r) if ok(r) => p.success, Some(_) => p.error, None => p.dim } };
            ui.painter().circle_filled(pos2(rect.left() + 12.0, rect.top() + 17.0), 4.5, color);
            widgets::paint_text(ui.painter(), pos2(rect.left() + 26.0, rect.top() + 17.0), rect.width() - 34.0, &m.name, theme::ui_font(13.0), p.text);
            let sub = if s.running.contains(&m.id) { "running…".to_owned() } else if foreign { if s.changes(app, m).is_some() { "paused, changed outside".into() } else { "paused, came with this workspace".into() } } else if m.enabled { schedule_text(m) } else { "paused".into() };
            widgets::paint_text(ui.painter(), pos2(rect.left() + 26.0, rect.top() + 40.0), rect.width() - if foreign { 34.0 } else { 158.0 }, &sub, theme::ui_font(11.5), p.dim);
            let spark = Rect::from_min_max(pos2(rect.right() - 126.0, rect.top() + 30.0), pos2(rect.right() - 10.0, rect.top() + 50.0));
            let bars: Vec<(bool, f64)> = m.history.iter().map(|r| (ok(r), r.duration_ms)).collect();
            if !foreign { kit::run_bars(ui.painter(), spark, p.success, p.error, p.border_strong, &bars); }
            r.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, selected, &m.name));
            if r.clicked() { s.selected = Some(m.id.clone()); s.draft = None; s.shown_run = 0; }
            r.context_menu(|ui| if ui.button(if foreign { "Enable" } else if m.enabled { "Pause" } else { "Resume" }).clicked() { toggle = Some((m.id.clone(), foreign || !m.enabled)); ui.close(); });
        }
        if let Some((id, on)) = toggle { set_enabled(app, s, &id, on); }
    });
}

fn set_enabled(app: &mut AppState, s: &mut State, id: &str, on: bool) {
    if on { return s.enable(app, id); }
    if let Some(m) = s.monitors.iter_mut().find(|m| m.id == id) { m.enabled = false; }
    s.save(app);
    s.reschedule(app);
}

fn detail(ui: &mut Ui, app: &mut AppState, s: &mut State) {
    if s.draft.is_some() { return editor(ui, app, s); }
    let p = pal(ui.ctx());
    let Some(m) = s.monitors.iter().find(|m| Some(&m.id) == s.selected.as_ref()).cloned() else { return };
    let foreign = s.paused_here(app, &m);
    ui.horizontal(|ui| {
        ui.label(theme::semibold(&m.name).size(16.0));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if widgets::icon_button(ui, Icon::Trash, "Delete monitor").clicked() {
                let id = m.id.clone();
                app.confirm = Some(Confirm::new("Delete monitor?", format!("“{}” and its history will be removed.", m.name), "Delete", move |app| {
                    let mut s = std::mem::take(&mut app.monitors);
                    s.remove(app, &id);
                    app.monitors = s;
                }).danger());
            }
            if widgets::secondary(ui, "Edit").clicked() { s.draft = Some(Monitor { history: vec![], ..m.clone() }); }
            if !foreign && widgets::secondary(ui, if m.enabled { "Pause" } else { "Resume" }).clicked() { set_enabled(app, s, &m.id, !m.enabled); }
            let busy = s.running.contains(&m.id);
            ui.add_enabled_ui(!busy, |ui| if widgets::button(ui, widgets::Kind::Primary, Some(Icon::Runner), if busy { "Running…" } else { "Run now" }).clicked() { s.run_now(app, &m.id); });
        });
    });
    let collection = app.collection(&m.collection).map_or_else(|| "missing collection".to_owned(), |c| c.name.clone());
    let env = m.environment.as_ref().and_then(|id| app.ws.environments.iter().find(|e| &e.id == id)).map_or("no environment", |e| e.name.as_str());
    ui.label(RichText::new(format!("{collection}  ·  {env}  ·  {}  ·  {} retries", schedule_text(&m), m.retries)).size(12.0).color(p.dim));
    if foreign {
        ui.add_space(4.0);
        let hosts: Vec<String> = super::consent::targets(app, &m).into_iter().collect();
        let hosts = if hosts.is_empty() { "nothing yet".into() } else { hosts.join(", ") };
        let why = match s.changes(app, &m) { Some(c) => format!("Paused: changed outside Packet since you allowed it ({}).", super::some_of(&c)), None => "Paused, came with this workspace.".into() };
        kit::warning(ui, p.warn, &format!("{why} Enabled, it runs every request and script of {collection} ({env}) {}, sending to: {hosts}.", schedule_text(&m)));
        ui.add_space(4.0);
        if widgets::button(ui, widgets::Kind::Primary, Some(Icon::Check), "Enable").clicked() { s.enable(app, &m.id); }
    }
    ui.add_space(6.0);
    let runs = m.history.len();
    let passed = m.history.iter().filter(|r| ok(r)).count();
    let avg = m.history.iter().map(|r| r.avg_ms).sum::<f64>() / runs.max(1) as f64;
    kit::tiles(ui, &[
        ("Next run", next_run(&m, !foreign), p.text),
        ("Runs kept", runs.to_string(), p.text),
        ("Success rate", if runs == 0 { "-".into() } else { format!("{:.0}%", passed as f64 * 100.0 / runs as f64) }, if passed == runs { p.success } else { p.error }),
        ("Avg response", if runs == 0 { "-".into() } else { time_text(avg) }, p.text),
    ]);
    ui.add_space(6.0);
    if runs == 0 { widgets::empty_state(ui, Icon::History, "Not run yet", "The first scheduled run appears here. Press Run now to check it immediately."); return; }
    // Newest first.
    let shown = s.shown_run.min(runs - 1);
    let h = (ui.available_height() * 0.55).max(110.0);
    let mut clicked = None;
    ui.allocate_ui(vec2(ui.available_width(), h), |ui| {
        ui.set_min_height(h);
        clicked = kit::table(ui, "monitor-history", &[col("Started", 140.0), col("Result", 0.0), num("Requests", 70.0), num("Passed", 56.0), num("Failed", 56.0), num("Duration", 74.0)], runs, Some(shown), |i| {
            let r = &m.history[runs - 1 - i];
            let failed = r.failed + r.failed_requests;
            vec![Cell::Text(kit::when(r.started_ms), p.dim), if ok(r) { Cell::Text("Passed".into(), p.success) } else { Cell::Text("Failed".into(), p.error) }, Cell::Mono(r.requests.to_string(), p.dim), Cell::Mono(r.passed.to_string(), p.dim), Cell::Mono(failed.to_string(), if failed > 0 { p.error } else { p.dim }), Cell::Mono(time_text(r.duration_ms), p.dim)]
        });
    });
    if let Some(i) = clicked { s.shown_run = i; }
    ui.separator();
    let r = &m.history[runs - 1 - shown];
    egui::ScrollArea::vertical().id_salt("monitor-run").auto_shrink(false).show(ui, |ui| {
        if !ok(r) { ui.add(egui::Label::new(RichText::new(first_failure(r)).color(p.error)).wrap().selectable(true)); }
        for step in &r.steps {
            let bad = step.error.is_some() || step.tests.iter().any(|t| !t.passed && !t.skipped);
            ui.horizontal(|ui| {
                ui.label(RichText::new(if bad { "FAILED" } else { "OK" }).monospace().size(10.5).color(if bad { p.error } else { p.success }));
                ui.add(egui::Label::new(RichText::new(format!("{} {}  {}  {}", step.method, step.name, step.status, time_text(step.ms))).size(12.0)).truncate());
            });
        }
    });
}

fn editor(ui: &mut Ui, app: &mut AppState, s: &mut State) {
    let p = pal(ui.ctx());
    let is_new = !s.monitors.iter().any(|m| Some(&m.id) == s.draft.as_ref().map(|d| &d.id));
    let mut save = false;
    let mut cancel = false;
    ui.horizontal(|ui| {
        ui.label(theme::semibold(if is_new { "New monitor" } else { "Edit monitor" }).size(16.0));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            save = widgets::primary(ui, "Save monitor").clicked();
            cancel = widgets::secondary(ui, "Cancel").clicked();
        });
    });
    let Some(d) = &mut s.draft else { return };
    egui::ScrollArea::vertical().id_salt("monitor-editor").auto_shrink(false).show(ui, |ui| {
        ui.set_max_width(460.0);
        kit::field(ui, "Name", |ui| widgets::input(ui, &mut d.name, "Monitor name", 440.0));
        kit::field(ui, "Collection", |ui| kit::collection_combo(ui, app, "monitor-collection", &mut d.collection));
        kit::field(ui, "Environment", |ui| {
            let mut env = d.environment.clone().unwrap_or_default();
            if kit::env_combo(ui, app, "monitor-env", &mut env) {
                d.environment = match env.as_str() { "@active" => app.ws.active_env.clone(), "" => None, _ => Some(env.clone()) };
            }
        });
        widgets::caption(ui, "Schedule");
        let mut cron = !d.cron.is_empty();
        if widgets::segmented(ui, &mut cron, &[(false, "Interval"), (true, "Cron expression")]) { d.cron = if cron { "*/15 * * * *".into() } else { String::new() }; }
        ui.add_space(4.0);
        if cron {
            widgets::input(ui, &mut d.cron, "minute hour day month weekday", 440.0);
            match Cron::parse(&d.cron) {
                Ok(c) => {
                    let mut at = chrono::Local::now();
                    let next: Vec<String> = (0..3).filter_map(|_| { at = c.next_after(at)?; Some(kit::when(at.timestamp_millis())) }).collect();
                    widgets::hint(ui, &format!("Local time. Next: {}", next.join(";  ")));
                }
                Err(e) => { ui.label(RichText::new(format!("{e:#}")).size(12.0).color(p.error)); }
            }
        } else {
            kit::number(ui, "Every", &mut d.every_minutes, 1..=10_080, " min");
        }
        ui.add_space(4.0);
        kit::number(ui, "Retries", &mut d.retries, 0..=10, "");
        kit::number(ui, "Retry delay", &mut d.retry_delay_s, 0..=3600, " s");
        ui.checkbox(&mut d.enabled, "Enabled");
    });
    if cancel { s.draft = None; }
    if save && let Err(e) = s.commit(app) { app.toasts.error(e); }
}

pub fn demo(app: &mut AppState) {
    let now = chrono::Utc::now().timestamp_millis();
    let run = |i: i64, fail: bool, ms: f64| runner::Report {
        collection: "Orders API".into(), started_ms: now - (20 - i) * 900_000, duration_ms: ms * 8.0, avg_ms: ms, requests: 8, passed: if fail { 15 } else { 16 }, failed: u32::from(fail),
        steps: ["List orders", "Create order", "Get order", "Capture payment"].iter().enumerate().map(|(k, n)| runner::Step {
            name: n.to_string(), method: if k % 2 == 0 { "GET".into() } else { "POST".into() }, status: if fail && k == 3 { 503 } else { 200 }, ms: ms + k as f64 * 9.0,
            tests: vec![packet_core::TestResult { name: "Status is successful".into(), passed: !(fail && k == 3), ..Default::default() }], ..Default::default()
        }).collect(),
        ..Default::default()
    };
    let monitor = |id: &str, name: &str, cron: &str, every: u32, enabled: bool, fails: &[i64]| Monitor {
        id: id.into(), name: name.into(), collection: "c-orders".into(), environment: Some("e-stage".into()), every_minutes: every, cron: cron.into(), enabled, retries: 2, retry_delay_s: 10,
        history: (0..20).map(|i| run(i, fails.contains(&i), 120.0 + ((i * 37) % 90) as f64)).collect(),
    };
    let mut s = std::mem::take(&mut app.monitors);
    s.sync(app);
    s.monitors = vec![monitor("m1", "Orders API smoke test", "", 15, true, &[7, 19]), monitor("m2", "Nightly regression", "0 2 * * mon-fri", 0, true, &[]), monitor("m3", "Payments health", "", 5, false, &[2])];
    s.selected = Some("m1".into());
    for id in ["m1", "m2"] { s.agree(app, id); }
    app.monitors = s;
}
