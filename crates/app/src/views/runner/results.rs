//! Right column: live results, step detail, exports and saved runs.
use super::{Filter, Saved, State, StepView, View, detail};
use crate::{state::AppState, theme::{self, pal}, views::{pagekit as kit, response::{size_text, time_text}}, widgets::{self, Icon, bigtext, highlight::Lang}};
use packet_engine::runner;
use eframe::egui::{self, RichText, Stroke, Ui, vec2};
use kit::{Cell, col, num};
use std::sync::Arc;

fn failed(s: &StepView) -> bool { !s.result.skipped && (s.result.error.is_some() || s.result.tests.iter().any(|t| !t.passed && !t.skipped)) }
fn matches(s: &StepView, f: Filter) -> bool {
    match f {
        Filter::All => true,
        Filter::Failed => failed(s),
        Filter::Passed => !s.result.skipped && !failed(s),
        Filter::Skipped => s.result.skipped || s.result.tests.iter().any(|t| t.skipped),
    }
}

fn export_menu(ui: &mut Ui, app: &mut AppState, report: &runner::Report) {
    let b = widgets::button(ui, widgets::Kind::Secondary, Some(Icon::Download), "Export");
    egui::Popup::menu(&b).show(|ui| {
        ui.set_min_width(180.0);
        for (label, format, ext) in [("JSON report", "json", "json"), ("JUnit XML", "junit", "xml"), ("HTML report", "html", "html"), ("CSV", "csv", "csv")] {
            if ui.button(label).clicked() {
                match runner::export(report, format) {
                    Ok(text) => app.bg.save_as(&format!("{}-run.{ext}", report.collection.replace(['/', '\\'], "-")), text.into_bytes()),
                    Err(e) => app.toasts.error(format!("Export failed: {e}")),
                }
                ui.close();
            }
        }
    });
}

pub fn ui(ui: &mut Ui, app: &mut AppState, s: &mut State) {
    let p = pal(ui.ctx());
    let Some(run) = &s.run else {
        widgets::empty_state(ui, Icon::Runner, "No run yet", "Tick the requests on the left and press Run. Results appear here as each request finishes.");
        return;
    };
    let count = |f: fn(&StepView) -> usize| run.steps.iter().map(f).sum::<usize>();
    let passed = count(|s| s.result.tests.iter().filter(|t| t.passed && !t.skipped).count());
    let bad = count(|s| s.result.tests.iter().filter(|t| !t.passed && !t.skipped).count());
    let errors = run.steps.iter().filter(|s| s.result.error.is_some() && !s.result.skipped).count();
    let skipped = count(|s| usize::from(s.result.skipped) + s.result.tests.iter().filter(|t| t.skipped).count());
    let times: Vec<f64> = run.steps.iter().filter_map(|s| s.result.response.as_ref().map(|r| r.timings.total_ms)).collect();
    let avg = times.iter().sum::<f64>() / times.len().max(1) as f64;
    kit::tiles(ui, &[
        ("Requests", run.steps.len().to_string(), p.text),
        ("Tests passed", passed.to_string(), p.success),
        ("Tests failed", bad.to_string(), if bad > 0 { p.error } else { p.text }),
        ("Errors", errors.to_string(), if errors > 0 { p.error } else { p.text }),
        ("Skipped", skipped.to_string(), p.dim),
        ("Avg time", time_text(avg), p.text),
    ]);
    if run.running {
        let frac = run.steps.len() as f32 / run.total.max(1) as f32;
        let text = format!("{}{} of {}", if run.paused() { "Paused, " } else { "" }, run.steps.len(), run.total);
        ui.add(egui::ProgressBar::new(frac.min(1.0)).desired_height(16.0).fill(theme::mix(p.bg, p.accent, 0.55)).text(RichText::new(text).size(11.0)));
    }
    if let Some(e) = &run.error { kit::warning(ui, p.error, e); }
    if let Some(name) = run.report.as_ref().and_then(|r| r.stopped_by.as_ref()) {
        kit::warning(ui, p.warn, &format!("A script in \u{201c}{name}\u{201d} stopped the run. Requests after it were not sent."));
    }
    let report = run.report.clone();
    ui.horizontal(|ui| {
        widgets::segmented(ui, &mut s.filter, &[(Filter::All, "All"), (Filter::Failed, "Failed"), (Filter::Passed, "Passed"), (Filter::Skipped, "Skipped")]);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| if let Some(r) = &report { export_menu(ui, app, r) });
    });

    // Rows are step indices, with a header entry whenever the iteration changes.
    let mut rows: Vec<Result<usize, u32>> = vec![];
    let mut iteration = None;
    for (i, step) in run.steps.iter().enumerate().filter(|(_, s2)| matches(s2, s.filter)) {
        if iteration != Some(step.iteration) { iteration = Some(step.iteration); rows.push(Err(step.iteration)); }
        rows.push(Ok(i));
    }
    let selected = s.selected.filter(|i| *i < run.steps.len());
    let list_height = if selected.is_some() { (ui.available_height() * 0.46).max(110.0) } else { ui.available_height() };
    let mut clicked = None;
    ui.allocate_ui(vec2(ui.available_width(), list_height), |ui| {
        ui.set_min_height(list_height);
        if rows.is_empty() {
            ui.add_space(16.0);
            ui.vertical_centered(|ui| ui.label(RichText::new(if run.steps.is_empty() { "Waiting for the first response…" } else { "No results match this filter." }).color(p.dim)));
            return;
        }
        let shown = selected.and_then(|i| rows.iter().position(|r| *r == Ok(i)));
        let hit = kit::table(ui, "runner-results", &[col("", 44.0), col("Request", 0.0), num("Status", 56.0), num("Time", 68.0), num("Size", 72.0), num("Tests", 60.0)], rows.len(), shown, |row| match rows[row] {
            Err(it) => vec![Cell::Text(String::new(), p.dim), Cell::Text(format!("Iteration {}", it + 1), p.faint)],
            Ok(i) => {
                let st = &run.steps[i];
                let resp = st.result.response.as_ref();
                let t = st.result.tests.iter().filter(|t| !t.skipped).count();
                let ok = st.result.tests.iter().filter(|t| t.passed && !t.skipped).count();
                let (status, color) = match resp {
                    Some(r) => (r.status.to_string(), theme::status_color(&p, r.status)),
                    None if st.result.skipped => ("skip".into(), p.faint),
                    None => ("error".into(), p.error),
                };
                vec![
                    Cell::Method(st.result.request.method.clone()),
                    Cell::Text(st.name.clone(), if failed(st) { p.error } else if st.result.skipped { p.faint } else { p.text }),
                    Cell::Mono(status, color),
                    Cell::Mono(resp.map_or("-".into(), |r| time_text(r.timings.total_ms)), p.dim),
                    Cell::Mono(resp.map_or("-".into(), |r| size_text(r.body.len() as u64)), p.dim),
                    Cell::Mono(if t == 0 { "-".into() } else { format!("{ok}/{t}") }, if ok < t { p.error } else if t > 0 { p.success } else { p.faint }),
                ]
            }
        });
        if let Some(r) = hit && let Ok(i) = rows[r] { clicked = Some(i); }
    });
    if let Some(i) = clicked { s.selected = if s.selected == Some(i) { None } else { Some(i) }; s.body = None; }
    let Some(i) = s.selected.filter(|i| *i < run.steps.len()) else { return };
    ui.separator();
    let step = &run.steps[i];
    // A jump to a missing request is listed here but has no entry in the report.
    let unlisted = |s: &StepView| s.result.skipped && s.result.error.as_deref().is_some_and(|e| e.starts_with("setNextRequest"));
    let kept = run.report.as_ref().filter(|_| !unlisted(step)).and_then(|r| r.steps.get(run.steps[..i].iter().filter(|s| !unlisted(s)).count())).and_then(|s| s.detail.as_ref());
    let mut close = false;
    ui.horizontal(|ui| {
        ui.label(theme::semibold(&step.name).size(13.5));
        ui.label(RichText::new(format!("iteration {}", step.iteration + 1)).size(12.0).color(p.faint));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            close = widgets::icon_button(ui, Icon::Close, "Close detail").clicked();
            if let Some(r) = &step.result.response && widgets::icon_button(ui, Icon::Copy, "Copy response body").clicked() { ui.ctx().copy_text(r.text()); }
        });
    });
    if close { s.selected = None; return; }
    egui::ScrollArea::vertical().id_salt(("runner-detail", i)).auto_shrink(false).show(ui, |ui| {
    let url = step.result.response.as_ref().map(|r| r.sent.url.clone()).filter(|u| !u.is_empty()).unwrap_or_else(|| step.result.request.url.clone());
    ui.add(egui::Label::new(RichText::new(url).monospace().size(11.5).color(p.dim)).truncate().selectable(true));
    if let Some(e) = &step.result.error { ui.add(egui::Label::new(RichText::new(e).color(p.error)).wrap().selectable(true)); }
    for t in &step.result.tests {
        ui.horizontal(|ui| {
            let (mark, color) = if t.skipped { ("SKIPPED", p.faint) } else if t.passed { ("PASSED", p.success) } else { ("FAILED", p.error) };
            ui.label(RichText::new(mark).monospace().size(10.5).color(color));
            ui.add(egui::Label::new(RichText::new(match &t.error { Some(e) => format!("{}: {e}", t.name), None => t.name.clone() }).size(12.0)).truncate());
        });
    }
    if let Some(d) = kept {
        widgets::segmented(ui, &mut s.view, &[(View::Body, "Response body"), (View::Request, "Request"), (View::Response, "Response")]);
        match s.view {
            View::Body => {}
            View::Request => return detail::request(ui, d),
            View::Response => return detail::response(ui, d),
        }
    }
    let Some(resp) = &step.result.response else { return };
    let room = (ui.available_height() - 2.0).max(150.0);
    if resp.body.is_empty() { widgets::hint(ui, "No response body was kept for this request."); return; }
    let text = match &s.body {
        Some((at, t)) if *at == i => t.clone(),
        _ => {
            let lang = Lang::from_mime(resp.header("content-type").unwrap_or(""));
            let raw = resp.text();
            let t = Arc::new(if lang == Lang::Json && raw.len() < 1_000_000 { widgets::code::format_json(&raw, "  ") } else { raw });
            s.body = Some((i, t.clone()));
            t
        }
    };
    egui::Frame::new().fill(p.surface).stroke(Stroke::new(1.0, p.border)).corner_radius(theme::RADIUS).inner_margin(egui::Margin::symmetric(2, 6)).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.allocate_ui(vec2(ui.available_width(), room - 14.0), |ui| {
            ui.set_min_height(room - 14.0);
            let lang = Lang::from_mime(resp.header("content-type").unwrap_or(""));
            bigtext::show(ui, egui::Id::unique("runner-body"), &text, lang, true, &mut Default::default());
        });
    });
    });
}

/// Requests that changed outcome against the run before this one of the same collection.
pub fn compare(current: &runner::Report, previous: &runner::Report) -> (Vec<String>, Vec<String>) {
    let bad = |r: &runner::Report| -> std::collections::BTreeSet<String> {
        r.steps.iter().filter(|s| s.error.is_some() || s.tests.iter().any(|t| !t.passed && !t.skipped)).map(|s| s.name.clone()).collect()
    };
    let (now, before) = (bad(current), bad(previous));
    (now.difference(&before).cloned().collect(), before.difference(&now).cloned().collect())
}

pub fn history(ui: &mut Ui, app: &mut AppState, s: &mut State) {
    let p = pal(ui.ctx());
    if s.history.is_empty() {
        widgets::empty_state(ui, Icon::History, "No saved runs", "Every finished run is saved here so you can compare it with the one before.");
        return;
    }
    let shown = s.shown_history.as_ref().and_then(|id| s.history.iter().position(|h| &h.id == id)).unwrap_or(0);
    let h = s.history[shown].clone();
    let previous: Option<Saved> = s.history[shown + 1..].iter().find(|x| x.collection == h.collection).cloned();
    let list_height = (ui.available_height() * 0.4).max(100.0);
    let mut clicked = None;
    ui.allocate_ui(vec2(ui.available_width(), list_height), |ui| {
        ui.set_min_height(list_height);
        clicked = kit::table(ui, "runner-history", &[col("Started", 130.0), col("Collection", 0.0), num("Requests", 70.0), num("Passed", 56.0), num("Failed", 56.0), num("Avg", 66.0)], s.history.len(), Some(shown), |i| {
            let r = &s.history[i].report;
            let failed = r.failed + r.failed_requests;
            vec![Cell::Text(kit::when(r.started_ms), p.dim), Cell::Text(r.collection.clone(), p.text), Cell::Mono(r.requests.to_string(), p.dim), Cell::Mono(r.passed.to_string(), p.success), Cell::Mono(failed.to_string(), if failed > 0 { p.error } else { p.dim }), Cell::Mono(time_text(r.avg_ms), p.dim)]
        });
    });
    if let Some(i) = clicked { s.shown_history = Some(s.history[i].id.clone()); }
    ui.separator();
    let r = &h.report;
    let mut delete = false;
    ui.horizontal(|ui| {
        ui.label(theme::semibold("Compared with the previous run").size(13.5));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            delete = widgets::icon_button(ui, Icon::Trash, "Delete this saved run").clicked();
            export_menu(ui, app, r);
        });
    });
    egui::ScrollArea::vertical().id_salt("runner-compare").auto_shrink(false).show(ui, |ui| {
        match &previous {
            None => widgets::hint(ui, "There is no earlier run of this collection to compare with."),
            Some(prev) => {
                let q = &prev.report;
                widgets::hint(ui, &format!("Previous run: {}", kit::when(q.started_ms)));
                let delta = |now: f64, then: f64, unit: &str| { let d = now - then; (format!("{now:.0}{unit}  ({}{d:.0})", if d >= 0.0 { "+" } else { "" }), d) };
                let good = |d: f64, higher_is_better: bool| if d.abs() < 0.5 { p.text } else if (d > 0.0) == higher_is_better { p.success } else { p.error };
                let (passed, dp) = delta(r.passed.into(), q.passed.into(), "");
                let (fail, df) = delta((r.failed + r.failed_requests).into(), (q.failed + q.failed_requests).into(), "");
                let (avg, da) = delta(r.avg_ms, q.avg_ms, " ms");
                let (total, dt) = delta(r.duration_ms, q.duration_ms, " ms");
                kit::tiles(ui, &[("Passed", passed, good(dp, true)), ("Failed", fail, good(df, false)), ("Average time", avg, good(da, false)), ("Duration", total, good(dt, false))]);
                let (broke, fixed) = compare(r, q);
                if broke.is_empty() && fixed.is_empty() { widgets::hint(ui, "No request changed between passing and failing."); }
                for n in broke { ui.label(RichText::new(format!("Newly failing: {n}")).color(p.error)); }
                for n in fixed { ui.label(RichText::new(format!("Fixed: {n}")).color(p.success)); }
            }
        }
        if let Some(name) = &r.stopped_by { ui.label(RichText::new(format!("Stopped early by a script in \u{201c}{name}\u{201d}.")).color(p.warn)); }
        let detailed: Vec<&runner::Step> = r.steps.iter().filter(|s| s.detail.is_some()).take(200).collect();
        if !detailed.is_empty() {
            ui.add_space(8.0);
            widgets::caption(ui, "Headers and bodies");
            for (n, st) in detailed.into_iter().enumerate() {
                egui::CollapsingHeader::new(format!("{}. {} {}  {}", st.iteration + 1, st.method, st.name, st.status)).id_salt(("runner-saved", &h.id, n)).show(ui, |ui| {
                    if let Some(d) = &st.detail { detail::request(ui, d); detail::response(ui, d); }
                });
            }
        }
        let failures: Vec<&runner::Step> = r.steps.iter().filter(|s| s.error.is_some() || s.tests.iter().any(|t| !t.passed && !t.skipped)).take(50).collect();
        if !failures.is_empty() {
            ui.add_space(8.0);
            widgets::caption(ui, "Failures in this run");
            for st in failures {
                let why = st.error.clone().unwrap_or_else(|| st.tests.iter().filter(|t| !t.passed && !t.skipped).map(|t| t.name.as_str()).collect::<Vec<_>>().join(", "));
                ui.add(egui::Label::new(RichText::new(format!("{}. {} {}: {why}", st.iteration + 1, st.method, st.name)).size(12.0)).wrap().selectable(true));
            }
        }
    });
    if delete {
        s.history.remove(shown);
        s.shown_history = None;
        kit::save(app, super::HISTORY, &s.history);
    }
}
