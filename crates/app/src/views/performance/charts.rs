//! egui_plot charts: the profile preview, live series and run comparison.
use crate::theme::{self, pal};
use packet_engine::perf::{self, Sample};
use eframe::egui::{self, Color32, Ui, vec2};
use egui_plot::{Line, Plot, PlotPoints};

fn plot<'a>(grid: Color32, id: &str, height: f32, width: f32) -> Plot<'a> {
    Plot::new(id.to_owned()).height(height).width(width).allow_drag(false).allow_zoom(false).allow_scroll(false).allow_boxed_zoom(false)
        .include_y(0.0).include_x(0.0).show_background(false).y_axis_min_width(34.0).grid_color(grid)
}

/// Target virtual users over the run, exactly as the engine will schedule them.
pub fn preview(ui: &mut Ui, o: &perf::Options) {
    let p = pal(ui.ctx());
    let points: Vec<[f64; 2]> = (0..=200).map(|i| {
        let f = i as f64 / 200.0;
        [f * o.duration_s as f64, perf::target_users(o, f) as f64]
    }).collect();
    let width = ui.available_width() - 10.0;
    plot(p.border, "perf-preview", 104.0, width).show_x(false).include_y(o.users as f64 * 1.15).show_grid([false, true])
        .x_axis_formatter(|m, _| seconds(m.value))
        .show(ui, |ui| ui.line(Line::new("Virtual users", PlotPoints::from(points)).color(p.accent).width(2.0).fill(0.0)));
}

fn seconds(v: f64) -> String { if v >= 120.0 { format!("{:.0}m{:02.0}", (v / 60.0).floor(), v % 60.0) } else { format!("{v:.0}s") } }

struct Series { name: String, color: Color32, points: Vec<[f64; 2]> }

fn chart(ui: &mut Ui, id: &str, title: &str, rect: egui::Rect, series: Vec<Series>) {
    let p = pal(ui.ctx());
    ui.painter().rect(rect, theme::RADIUS, p.surface, egui::Stroke::new(1.0, p.border), egui::StrokeKind::Inside);
    let inner = rect.shrink(9.0);
    let builder = egui::UiBuilder::new().max_rect(inner).layout(egui::Layout::top_down(egui::Align::Min)).id_salt(id);
    ui.scope_builder(builder, |ui| {
        ui.set_clip_rect(rect.intersect(ui.clip_rect()));
        ui.horizontal(|ui| {
            ui.label(theme::semibold(title).size(12.0));
            if series.len() > 1 {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;
                    for s in series.iter().rev() {
                        ui.label(egui::RichText::new(&s.name).size(11.0).color(p.dim));
                        let (dot, _) = ui.allocate_exact_size(vec2(8.0, 8.0), egui::Sense::hover());
                        ui.painter().circle_filled(dot.center(), 3.5, s.color);
                        ui.add_space(4.0);
                    }
                });
            }
        });
        let height = (inner.bottom() - ui.cursor().top()).max(60.0);
        let pl = plot(p.border, id, height, inner.width()).x_axis_formatter(|m, _| seconds(m.value)).link_cursor(egui::Id::unique("perf-cursor"), [true, false]);
        pl.show(ui, |ui| for s in series { ui.line(Line::new(s.name, PlotPoints::from(s.points)).color(s.color).width(1.8)); });
    });
}

/// Lays charts out two to a row when there is room.
fn grid(ui: &mut Ui, height: f32, charts: Vec<(&str, &str, Vec<Series>)>) {
    let width = ui.available_width() - 4.0;
    let columns = if width >= 560.0 { 2 } else { 1 };
    let w = (width - 8.0 * (columns - 1) as f32) / columns as f32;
    let rows = charts.len().div_ceil(columns);
    let (area, _) = ui.allocate_exact_size(vec2(width, rows as f32 * (height + 8.0)), egui::Sense::hover());
    for (i, (id, title, series)) in charts.into_iter().enumerate() {
        let at = area.min + vec2((i % columns) as f32 * (w + 8.0), (i / columns) as f32 * (height + 8.0));
        chart(ui, id, title, egui::Rect::from_min_size(at, vec2(w, height)), series);
    }
}

fn series(samples: &[Sample], name: &str, color: Color32, f: impl Fn(&Sample) -> f64) -> Series {
    Series { name: name.into(), color, points: samples.iter().map(|s| [s.t_s, f(s)]).collect() }
}

pub fn live(ui: &mut Ui, s: &[Sample]) {
    let p = pal(ui.ctx());
    let height = ((ui.available_height() - 16.0) / 2.0).clamp(190.0, 320.0);
    grid(ui, height, vec![
        ("perf-rt", "Response time (ms)", vec![series(s, "avg", p.info, |x| x.avg_ms), series(s, "p90", p.success, |x| x.p90_ms), series(s, "p95", p.warn, |x| x.p95_ms), series(s, "p99", p.error, |x| x.p99_ms)]),
        ("perf-rps", "Throughput (requests/s)", vec![series(s, "requests/s", p.success, |x| x.rps)]),
        ("perf-err", "Error rate (%)", vec![series(s, "errors %", p.error, |x| x.error_pct)]),
        ("perf-vu", "Virtual users", vec![series(s, "users", p.accent, |x| x.users as f64)]),
    ]);
}

/// The same metric from two runs on one chart.
pub fn overlay(ui: &mut Ui, a: &[Sample], b: &[Sample]) {
    let p = pal(ui.ctx());
    let two = |f: fn(&Sample) -> f64| vec![series(a, "A", p.info, f), series(b, "B", p.accent, f)];
    grid(ui, 200.0, vec![
        ("cmp-p95", "p95 response time (ms)", two(|x| x.p95_ms)),
        ("cmp-rps", "Throughput (requests/s)", two(|x| x.rps)),
        ("cmp-err", "Error rate (%)", two(|x| x.error_pct)),
        ("cmp-vu", "Virtual users", two(|x| x.users as f64)),
    ]);
}
