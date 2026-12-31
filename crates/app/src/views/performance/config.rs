//! Left column: load profile with its preview, data and thresholds.
use super::{Live, Saved, State, charts};
use crate::{state::AppState, theme::pal, views::pagekit as kit, widgets::{self, Icon}};
use packet_engine::perf::{self, Distribution, Profile};
use eframe::egui::{self, RichText, Ui};

pub const PROFILES: [(Profile, &str, &str); 4] = [
    (Profile::Fixed, "Fixed", "All users for the whole run."),
    (Profile::RampUp, "Ramp up", "Starts at the base load, climbs to the peak and stays there."),
    (Profile::Spike, "Spike", "Base load with a short burst to the peak in the middle."),
    (Profile::Peak, "Peak", "Climbs to the peak, holds it, then comes back down."),
];
pub const METRICS: [(&str, &str); 6] = [("avg_ms", "Average ms"), ("p90_ms", "p90 ms"), ("p95_ms", "p95 ms"), ("p99_ms", "p99 ms"), ("error_pct", "Error rate %"), ("rps", "Requests/s, min")];
const DISTRIBUTIONS: [(Distribution, &str); 4] = [(Distribution::Sequential, "Sequential (user i, row i mod n)"), (Distribution::Ordered, "Ordered (one row per user)"), (Distribution::Random, "Random each iteration"), (Distribution::RoundRobin, "Round robin")];

pub fn actions(ui: &mut Ui, app: &mut AppState, s: &mut State) {
    if s.live.as_ref().is_some_and(|l| l.running) {
        if widgets::button(ui, widgets::Kind::Danger, Some(Icon::Stop), "Stop").clicked() { s.stop(); }
        let label = if s.live.as_ref().is_some_and(Live::paused) { "Resume" } else { "Pause" };
        if widgets::secondary(ui, label).clicked() { s.toggle_pause(); }
    } else if widgets::button(ui, widgets::Kind::Primary, Some(Icon::Perf), "Start test").clicked() {
        s.start(app);
    }
}

pub fn ui(ui: &mut Ui, app: &mut AppState, s: &mut State) {
    let p = pal(ui.ctx());
    let c = &mut s.cfg;
    egui::ScrollArea::vertical().id_salt("perf-config").auto_shrink(false).show(ui, |ui| {
        kit::field(ui, "Collection", |ui| if kit::collection_combo(ui, app, "perf-collection", &mut c.collection) { c.folder = None; });
        let folders = app.collection(&c.collection).map(kit::folders).unwrap_or_default();
        if !folders.is_empty() {
            kit::field(ui, "Folder", |ui| {
                let name = folders.iter().find(|f| Some(&f.0) == c.folder.as_ref()).map_or("Whole collection", |f| f.1.as_str()).to_owned();
                let w = ui.available_width();
                kit::combo(ui, "perf-folder", w, &name, |ui| {
                    if ui.selectable_label(c.folder.is_none(), "Whole collection").clicked() { c.folder = None; }
                    for (id, n) in &folders { if ui.selectable_label(c.folder.as_ref() == Some(id), n).clicked() { c.folder = Some(id.clone()); } }
                });
            });
        }
        kit::field(ui, "Environment", |ui| kit::env_combo(ui, app, "perf-env", &mut c.env));
        ui.add_space(4.0);
        widgets::caption(ui, "Load profile");
        widgets::segmented(ui, &mut c.profile, &PROFILES.map(|p| (p.0, p.1)));
        widgets::hint(ui, PROFILES.iter().find(|x| x.0 == c.profile).map_or("", |x| x.2));
        charts::preview(ui, &c.options());
        kit::number(ui, if c.profile == Profile::Fixed { "Virtual users" } else { "Peak users" }, &mut c.users, 1..=500, "");
        if c.profile != Profile::Fixed { kit::number(ui, "Base users", &mut c.base_users, 0..=c.users, ""); }
        kit::number(ui, "Duration", &mut c.duration_s, 1..=86_400, " s");
        ui.add_space(6.0);
        widgets::caption(ui, "Data file (CSV or JSON)");
        ui.horizontal(|ui| {
            widgets::input(ui, &mut c.data_file, "Optional", ui.available_width() - 82.0);
            if widgets::secondary(ui, "Choose").clicked() { app.bg.pick_file(|app, f| app.performance.cfg.data_file = f.display().to_string()); }
        });
        if !c.data_file.is_empty() {
            let current = DISTRIBUTIONS.iter().find(|d| d.0 == c.distribution).map_or("", |d| d.1);
            let w = ui.available_width();
            kit::combo(ui, "perf-distribution", w, current, |ui| {
                for (d, l) in DISTRIBUTIONS { if ui.selectable_label(c.distribution == d, l).clicked() { c.distribution = d; } }
            });
        }
        ui.add_space(8.0);
        widgets::caption(ui, "Pass criteria");
        let mut remove = None;
        for (i, (metric, limit)) in c.thresholds.iter_mut().enumerate() {
            ui.horizontal(|ui| {
                let name = METRICS.iter().find(|m| m.0 == metric).map_or(metric.as_str(), |m| m.1).to_owned();
                crate::widgets::combo(("perf-metric", i)).width(126.0).selected_text(name).show_ui(ui, |ui| {
                    for (k, l) in METRICS { if ui.selectable_label(metric == k, l).clicked() { *metric = k.into(); } }
                });
                ui.label(RichText::new(if metric == "rps" { "at least" } else { "at most" }).size(11.5).color(p.dim));
                ui.add_sized([72.0, 26.0], egui::DragValue::new(limit).range(0.0..=1e7).max_decimals(2));
                if widgets::icon_button_sized(ui, Icon::Close, "Remove criterion", 20.0, false).clicked() { remove = Some(i); }
            });
        }
        if let Some(i) = remove { c.thresholds.remove(i); }
        if widgets::button(ui, widgets::Kind::Ghost, Some(Icon::Plus), "Add criterion").clicked() { c.thresholds.push(("p99_ms".into(), 1000.0)); }
    });
}

pub fn demo(app: &mut AppState) {
    let now = chrono::Utc::now().timestamp_millis();
    let cfg = super::Config { collection: "c-orders".into(), duration_s: 120, users: 40, base_users: 8, ..Default::default() };
    let options = cfg.options();
    let make = |scale: f64| {
        let samples: Vec<perf::Sample> = (1..=120).map(|t| {
            let users = perf::target_users(&options, t as f64 / 120.0);
            let wobble = ((t as f64 * 0.7).sin() + (t as f64 * 0.23).cos()) * 0.5;
            let avg = scale * (70.0 + users as f64 * 2.1 + wobble * 12.0);
            perf::Sample { t_s: t as f64, users, rps: users as f64 * 6.5 / scale + wobble * 9.0, avg_ms: avg, p90_ms: avg * 1.6, p95_ms: avg * 1.9, p99_ms: avg * 2.7 + wobble * 30.0, error_pct: if t > 55 && users > 30 { (0.6 + wobble).max(0.0) * scale } else { 0.0 } }
        }).collect();
        let row = |name: &str, count: u64, errors: u64, base: f64, kinds: &[(&str, u64)]| perf::PerRequest {
            name: name.into(), count, errors, min_ms: base * 0.4, avg_ms: base * scale, p90_ms: base * 1.6 * scale, p95_ms: base * 1.9 * scale, p99_ms: base * 2.8 * scale, max_ms: base * 6.0,
            error_kinds: kinds.iter().map(|k| (k.0.to_string(), k.1)).collect(),
        };
        let requests = vec![
            row("List orders", 4120, 0, 92.0, &[]), row("Create order", 4102, 31, 188.0, &[("HTTP 503", 24), ("test: Status is successful", 7)]),
            row("Get order", 4096, 0, 71.0, &[]), row("Capture payment", 4051, 12, 240.0, &[("HTTP 429", 10), ("transport: connection reset by peer", 2)]), row("Health check", 4040, 0, 18.0, &[]),
        ];
        perf::Report { total: requests.iter().map(|r| r.count).sum(), errors: requests.iter().map(|r| r.errors).sum(), duration_s: 120.0, breaches: if scale > 1.0 { vec!["p95_ms = 624.0 above 500".into()] } else { vec![] }, samples, requests }
    };
    let report = make(1.0);
    let mut s = std::mem::take(&mut app.performance);
    s.sync(app);
    s.cfg = cfg.clone();
    s.history = vec![
        Saved { id: "p2".into(), name: "Orders API".into(), at_ms: now, profile: Profile::RampUp, users: 40, report: report.clone() },
        Saved { id: "p1".into(), name: "Orders API".into(), at_ms: now - 86_400_000, profile: Profile::RampUp, users: 40, report: make(1.45) },
    ];
    s.compare = vec!["p1".into(), "p2".into()];
    s.live = Some(Live { generation: 1, name: "Orders API".into(), samples: report.samples.clone(), report: Some(report), duration_s: 120, profile: Profile::RampUp, users: 40, ..Default::default() });
    app.performance = s;
}
