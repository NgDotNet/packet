//! Right column: summary tiles, charts, tables, errors, saved runs and comparison.
use super::{Saved, State, Tab, charts, export};
use crate::{state::AppState, theme::pal, views::{pagekit as kit, response::time_text}, widgets::{self, Icon}};
use packet_engine::perf::{PerRequest, Report};
use eframe::egui::{self, RichText, Ui, vec2};
use kit::{Cell, col, num};

fn export_menu(ui: &mut Ui, app: &mut AppState, s: &Saved) {
    let b = widgets::button(ui, widgets::Kind::Secondary, Some(Icon::Download), "Export");
    egui::Popup::menu(&b).show(|ui| {
        ui.set_min_width(180.0);
        for (label, format) in [("JSON (all data)", "json"), ("CSV", "csv"), ("HTML summary", "html")] {
            if ui.button(label).clicked() {
                match export::text(s, format) {
                    Ok(t) => app.bg.save_as(&format!("{}-load-test.{format}", s.name.replace(['/', '\\'], "-")), t.into_bytes()),
                    Err(e) => app.toasts.error(format!("Export failed: {e}")),
                }
                ui.close();
            }
        }
    });
}

pub fn ui(ui: &mut Ui, app: &mut AppState, s: &mut State) {
    let p = pal(ui.ctx());
    if s.tab == Tab::Saved { return saved(ui, app, s); }
    let Some(live) = &s.live else {
        widgets::empty_state(ui, Icon::Perf, "No test running", "Choose a profile on the left and press Start test. Response times, throughput and errors are charted every second.");
        return;
    };
    if let Some(e) = &live.error { kit::warning(ui, p.error, e); return; }
    if live.running {
        let t = live.samples.last().map_or(0.0, |x| x.t_s);
        let text = format!("{}{:.0} of {} s", if live.paused() { "Paused, " } else { "" }, t, live.duration_s);
        ui.add(egui::ProgressBar::new((t / live.duration_s as f64).min(1.0) as f32).desired_height(16.0).fill(crate::theme::mix(p.bg, p.accent, 0.55)).text(RichText::new(text).size(11.0)));
    }
    let last = live.samples.last().cloned().unwrap_or_default();
    match &live.report {
        None => kit::tiles(ui, &[("Users", last.users.to_string(), p.text), ("Requests/s", format!("{:.1}", last.rps), p.text), ("Average", time_text(last.avg_ms), p.text), ("p95", time_text(last.p95_ms), p.text), ("Error rate", format!("{:.1}%", last.error_pct), if last.error_pct > 0.0 { p.error } else { p.text })]),
        Some(r) => {
            let weighted = |f: fn(&PerRequest) -> f64| r.requests.iter().map(|q| f(q) * q.count as f64).sum::<f64>() / r.total.max(1) as f64;
            let rate = r.errors as f64 * 100.0 / r.total.max(1) as f64;
            kit::tiles(ui, &[("Requests", r.total.to_string(), p.text), ("Requests/s", format!("{:.1}", r.total as f64 / r.duration_s.max(0.001)), p.text), ("Average", time_text(weighted(|q| q.avg_ms)), p.text), ("Errors", format!("{} ({rate:.1}%)", r.errors), if r.errors > 0 { p.error } else { p.text }), ("Criteria", if r.breaches.is_empty() { "Passed".into() } else { format!("{} failed", r.breaches.len()) }, if r.breaches.is_empty() { p.success } else { p.error })]);
            for b in &r.breaches { kit::warning(ui, p.error, b); }
        }
    }
    let finished = live.report.clone();
    match s.tab {
        Tab::Charts => {
            if live.samples.is_empty() { widgets::hint(ui, "Waiting for the first second of results…"); return; }
            egui::ScrollArea::vertical().id_salt("perf-charts").auto_shrink(false).show(ui, |ui| charts::live(ui, &live.samples));
        }
        Tab::Requests | Tab::Errors => {
            let Some(r) = finished else {
                widgets::empty_state(ui, Icon::Runner, "Available when the test ends", "Per-request statistics and error groups are computed from the whole run. Stop the test to see them now.");
                return;
            };
            if s.tab == Tab::Requests { requests(ui, &r) } else { errors(ui, &r) }
        }
        Tab::Saved => {}
    }
}

fn requests(ui: &mut Ui, r: &Report) {
    let p = pal(ui.ctx());
    kit::table(ui, "perf-requests", &[col("Request", 0.0), num("Count", 58.0), num("Errors", 52.0), num("Min", 56.0), num("Avg", 60.0), num("p90", 60.0), num("p95", 60.0), num("p99", 60.0), num("Max", 62.0)], r.requests.len(), None, |i| {
        let q = &r.requests[i];
        let ms = |v: f64| Cell::Mono(format!("{v:.0}"), p.dim);
        vec![Cell::Text(q.name.clone(), p.text), Cell::Mono(q.count.to_string(), p.text), Cell::Mono(q.errors.to_string(), if q.errors > 0 { p.error } else { p.dim }), ms(q.min_ms), ms(q.avg_ms), ms(q.p90_ms), ms(q.p95_ms), ms(q.p99_ms), ms(q.max_ms)]
    });
}

/// Errors grouped by message across requests, most frequent first.
pub fn error_groups(r: &Report) -> Vec<(String, u64, String)> {
    let mut groups: indexmap::IndexMap<&str, (u64, Vec<&str>)> = Default::default();
    for q in &r.requests {
        for (kind, n) in &q.error_kinds {
            let g = groups.entry(kind).or_default();
            g.0 += n;
            g.1.push(&q.name);
        }
    }
    let mut out: Vec<_> = groups.into_iter().map(|(k, (n, names))| (k.to_owned(), n, names.join(", "))).collect();
    out.sort_by_key(|g| std::cmp::Reverse(g.1));
    out
}

fn errors(ui: &mut Ui, r: &Report) {
    let p = pal(ui.ctx());
    let groups = error_groups(r);
    if groups.is_empty() {
        widgets::empty_state(ui, Icon::Check, "No errors", "Every request succeeded and every test passed.");
        return;
    }
    kit::table(ui, "perf-errors", &[col("Error", 0.0), num("Count", 64.0), col("Requests", 220.0)], groups.len(), None, |i| {
        let (kind, n, names) = &groups[i];
        vec![Cell::Text(kind.clone(), p.error), Cell::Mono(n.to_string(), p.text), Cell::Text(names.clone(), p.dim)]
    });
}

fn saved(ui: &mut Ui, app: &mut AppState, s: &mut State) {
    let p = pal(ui.ctx());
    if s.history.is_empty() {
        widgets::empty_state(ui, Icon::History, "No saved runs", "Finished tests are kept here. Pick two of them to compare side by side.");
        return;
    }
    widgets::hint(ui, "Click two runs to compare them.");
    let h = (ui.available_height() * 0.3).clamp(90.0, 220.0);
    let mut clicked = None;
    ui.allocate_ui(vec2(ui.available_width(), h), |ui| {
        ui.set_min_height(h);
        clicked = kit::table(ui, "perf-history", &[col("", 28.0), col("Started", 126.0), col("Collection", 0.0), num("Users", 50.0), num("Requests", 70.0), num("Errors", 56.0), num("p95", 66.0)], s.history.len(), None, |i| {
            let x = &s.history[i];
            let mark = s.compare.iter().position(|id| id == &x.id).map_or("", |k| if k == 0 { "A" } else { "B" });
            vec![Cell::Text(mark.into(), p.accent), Cell::Text(kit::when(x.at_ms), p.dim), Cell::Text(x.name.clone(), p.text), Cell::Mono(x.users.to_string(), p.dim), Cell::Mono(x.report.total.to_string(), p.dim),
                Cell::Mono(x.report.errors.to_string(), if x.report.errors > 0 { p.error } else { p.dim }), Cell::Mono(x.report.samples.last().map_or("-".into(), |_| time_text(worst_p95(&x.report))), p.dim)]
        });
    });
    if let Some(i) = clicked {
        let id = s.history[i].id.clone();
        if let Some(k) = s.compare.iter().position(|x| *x == id) { s.compare.remove(k); }
        else { s.compare.push(id); if s.compare.len() > 2 { s.compare.remove(0); } }
    }
    ui.separator();
    let picked: Vec<Saved> = s.compare.iter().filter_map(|id| s.history.iter().find(|h| &h.id == id).cloned()).collect();
    let mut delete = false;
    if !picked.is_empty() {
        ui.horizontal(|ui| {
            ui.label(theme_title(if picked.len() == 2 { "Comparison" } else { "Selected run" }));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                delete = widgets::icon_button(ui, Icon::Trash, "Delete the selected runs").clicked();
                export_menu(ui, app, &picked[picked.len() - 1]);
            });
        });
    }
    egui::ScrollArea::vertical().id_salt("perf-compare").auto_shrink(false).show(ui, |ui| match picked.as_slice() {
        [a, b] => {
            metrics(ui, a, Some(b));
            ui.add_space(8.0);
            charts::overlay(ui, &a.report.samples, &b.report.samples);
        }
        [a] => metrics(ui, a, None),
        _ => {}
    });
    if delete {
        s.history.retain(|h| !s.compare.contains(&h.id));
        s.compare.clear();
        s.save_history(app);
    }
}

fn theme_title(t: &str) -> RichText { crate::theme::semibold(t).size(13.5) }

fn worst_p95(r: &Report) -> f64 { r.requests.iter().map(|q| q.p95_ms).fold(0.0, f64::max) }

fn metrics(ui: &mut Ui, a: &Saved, b: Option<&Saved>) {
    let p = pal(ui.ctx());
    // (label, value, higher is better)
    let values = |x: &Saved| {
        let r = &x.report;
        let w = |f: fn(&PerRequest) -> f64| r.requests.iter().map(|q| f(q) * q.count as f64).sum::<f64>() / r.total.max(1) as f64;
        [("Requests", r.total as f64, true), ("Requests/s", r.total as f64 / r.duration_s.max(0.001), true), ("Error rate %", r.errors as f64 * 100.0 / r.total.max(1) as f64, false), ("Average ms", w(|q| q.avg_ms), false), ("Slowest p95 ms", worst_p95(r), false), ("Slowest p99 ms", r.requests.iter().map(|q| q.p99_ms).fold(0.0, f64::max), false)]
    };
    let va = values(a);
    let vb = b.map(values);
    egui::Grid::new("perf-metrics").striped(true).min_col_width(96.0).spacing(vec2(20.0, 5.0)).show(ui, |ui| {
        ui.label("");
        ui.label(RichText::new(format!("A  {}", kit::when(a.at_ms))).size(11.5).color(p.faint));
        if let Some(b) = b {
            ui.label(RichText::new(format!("B  {}", kit::when(b.at_ms))).size(11.5).color(p.faint));
            ui.label(RichText::new("Change").size(11.5).color(p.faint));
        }
        ui.end_row();
        for (i, (label, x, higher)) in va.iter().enumerate() {
            ui.label(RichText::new(*label).color(p.dim));
            ui.label(RichText::new(format!("{x:.1}")).monospace());
            if let Some(vb) = &vb {
                let y = vb[i].1;
                ui.label(RichText::new(format!("{y:.1}")).monospace());
                let d = y - x;
                let color = if d.abs() < 0.05 { p.dim } else if (d > 0.0) == *higher { p.success } else { p.error };
                let pct = if x.abs() > 0.001 { format!("  ({:+.0}%)", d * 100.0 / x) } else { String::new() };
                ui.label(RichText::new(format!("{d:+.1}{pct}")).monospace().color(color));
            }
            ui.end_row();
        }
    });
}
