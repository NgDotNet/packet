//! Result grid and simple charts.
use crate::{theme::{self, pal}, widgets};
use packet_data::Table;
use eframe::egui::{self, RichText, Ui};
use egui_extras::{Column, TableBuilder};
use egui_plot::{Bar, BarChart, Line, Plot, PlotPoints, Points};
use serde_json::Value;

#[derive(Clone, Copy, PartialEq, Default)]
pub enum ChartKind { #[default] Bar, Line, Scatter }

#[derive(Default)]
pub struct Chart { pub kind: ChartKind, pub x: usize, pub y: usize }

fn cell(v: &Value) -> String {
    match v { Value::Null => "NULL".into(), Value::String(s) => s.clone(), v => v.to_string() }
}
fn number(v: &Value) -> Option<f64> {
    match v { Value::Number(n) => n.as_f64(), Value::String(s) => s.trim().parse().ok(), Value::Bool(b) => Some(*b as u8 as f64), _ => None }.filter(|n: &f64| n.is_finite())
}

pub fn table(ui: &mut Ui, t: &Table) {
    let p = pal(ui.ctx());
    if t.columns.is_empty() { return widgets::hint(ui, "The statement returned no columns."); }
    let width = ((ui.available_width() / t.columns.len() as f32) - 10.0).clamp(110.0, 320.0);
    egui::ScrollArea::horizontal().id_salt("result-x").auto_shrink(false).show(ui, |ui| {
        let height = ui.available_height();
        TableBuilder::new(ui).striped(true).max_scroll_height(height).auto_shrink(false)
            .columns(Column::initial(width).at_least(60.0).clip(true).resizable(true), t.columns.len())
            .header(24.0, |mut h| for c in &t.columns { h.col(|ui| { ui.label(theme::semibold(c).size(12.0)); }); })
            .body(|body| body.rows(22.0, t.rows.len(), |mut row| {
                let r = &t.rows[row.index()];
                for v in r {
                    row.col(|ui| {
                        let text = cell(v);
                        // Very long cells would make layout slow; the export has the full value.
                        let short: String = text.chars().take(300).collect();
                        let color = if v.is_null() { p.faint } else { p.text };
                        ui.add(egui::Label::new(RichText::new(short).monospace().color(color)).truncate().selectable(true));
                    });
                }
            }));
    });
}

const MAX_POINTS: usize = 500;

pub fn chart(ui: &mut Ui, c: &mut Chart, t: &Table) {
    let p = pal(ui.ctx());
    if t.columns.is_empty() || t.rows.is_empty() { return widgets::hint(ui, "Nothing to plot."); }
    c.x = c.x.min(t.columns.len() - 1);
    c.y = c.y.min(t.columns.len() - 1);
    ui.horizontal(|ui| {
        widgets::segmented(ui, &mut c.kind, &[(ChartKind::Bar, "Bar"), (ChartKind::Line, "Line"), (ChartKind::Scatter, "Scatter")]);
        for (label, value) in [("X", &mut c.x), ("Y", &mut c.y)] {
            ui.label(RichText::new(label).color(p.dim));
            crate::widgets::combo(("axis", label)).selected_text(&t.columns[*value]).show_ui(ui, |ui| {
                for (i, name) in t.columns.iter().enumerate() { ui.selectable_value(value, i, name); }
            });
        }
    });
    let numeric_x = c.kind != ChartKind::Bar && t.rows.iter().take(MAX_POINTS).all(|r| number(&r[c.x]).is_some());
    let points: Vec<[f64; 2]> = t.rows.iter().take(MAX_POINTS).enumerate()
        .filter_map(|(i, r)| Some([if numeric_x { number(&r[c.x])? } else { i as f64 }, number(&r[c.y])?])).collect();
    if points.is_empty() { return widgets::hint(ui, "The Y column has no numbers. Pick another column."); }
    if t.rows.len() > MAX_POINTS { widgets::hint(ui, &format!("Showing the first {MAX_POINTS} rows.")); }
    let labels: Vec<String> = t.rows.iter().take(MAX_POINTS).map(|r| cell(&r[c.x]).chars().take(16).collect()).collect();
    let name = t.columns[c.y].clone();
    let mut plot = Plot::new("data-chart").grid_color(crate::theme::pal(ui.ctx()).border).allow_scroll(false).show_grid([false, true]);
    if !numeric_x {
        plot = plot.x_axis_formatter(move |mark, _| {
            let i = mark.value.round();
            if (mark.value - i).abs() > 1e-6 || i < 0.0 { return String::new(); }
            labels.get(i as usize).cloned().unwrap_or_default()
        });
    }
    let color = p.accent;
    let kind = c.kind;
    plot.show(ui, |plot| match kind {
        ChartKind::Bar => plot.bar_chart(BarChart::new(name, points.iter().map(|p| Bar::new(p[0], p[1]).width(0.65)).collect()).color(color)),
        ChartKind::Line => plot.line(Line::new(name, PlotPoints::from(points)).color(color).width(2.0)),
        ChartKind::Scatter => plot.points(Points::new(name, PlotPoints::from(points)).color(color).radius(4.0)),
    });
}
