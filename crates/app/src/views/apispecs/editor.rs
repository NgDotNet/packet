//! YAML/JSON editor that can mark finding lines and jump to them.
use crate::{theme::{self, pal}, widgets::highlight::{self, Lang, Style}};
use packet_convert::lint::{Finding, Severity};
use eframe::egui::{self, Color32, Sense, Stroke, Ui, vec2};

pub fn severity_color(p: &theme::Palette, s: Severity) -> Color32 {
    match s { Severity::Error => p.error, Severity::Warning => p.warn, Severity::Info => p.info, Severity::Hint => p.dim }
}

pub fn show(ui: &mut Ui, id: impl std::hash::Hash + std::fmt::Debug, text: &mut String, lang: Lang, findings: &[Finding], jump: &mut Option<usize>) -> bool {
    let p = pal(ui.ctx());
    let id = egui::Id::unique(id);
    let font = egui::TextStyle::Monospace.resolve(ui.style());
    let height = ui.available_height() - 4.0;
    let mut changed = false;
    egui::Frame::new().fill(p.surface).stroke(Stroke::new(1.0, p.border)).corner_radius(theme::RADIUS).inner_margin(1).show(ui, |ui| {
        egui::ScrollArea::both().id_salt(id).max_height(height - 4.0).auto_shrink(false).show(ui, |ui| {
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = 0.0;
                let gutter = 52.0;
                let (grect, _) = ui.allocate_exact_size(vec2(gutter, height - 4.0), Sense::hover());
                // Reserved so the highlight of the marked lines sits behind the text.
                let marks: Vec<egui::layers::ShapeIdx> = findings.iter().take(200).map(|_| ui.painter().add(egui::Shape::Noop)).collect();
                let style = Style { palette: p, font: font.clone(), lang, vars: None, matches: &[], current: None };
                let mut layouter = |ui: &Ui, buf: &dyn egui::TextBuffer, _w: f32| {
                    let mut job = highlight::layout(buf.as_str(), &style);
                    job.wrap.max_width = f32::INFINITY;
                    ui.fonts_mut(|f| f.layout_job(job))
                };
                let row_h = ui.fonts_mut(|f| f.row_height(&font));
                let out = egui::TextEdit::multiline(text).id(id.with("text")).font(font.clone()).code_editor().layouter(&mut layouter)
                    .frame(egui::Frame::NONE.inner_margin(egui::Margin::symmetric(6, 6))).desired_width(f32::INFINITY)
                    .desired_rows(((height - 16.0) / row_h).floor().max(1.0) as usize).show(ui);
                changed = out.response.response.changed();
                let clip = ui.clip_rect();
                for (i, row) in out.galley.rows.iter().enumerate() {
                    let y = out.galley_pos.y + row.pos.y;
                    if y + row_h >= clip.top() && y <= clip.bottom() {
                        ui.painter().text(egui::pos2(grect.right() - 8.0, y + row_h / 2.0), egui::Align2::RIGHT_CENTER, i + 1, theme::mono(11.0), p.faint);
                    }
                }
                // Findings are sorted by severity, so the first one on a line wins.
                let mut marked = std::collections::HashSet::new();
                for (f, shape) in findings.iter().take(200).zip(marks) {
                    if !marked.insert(f.line) { continue; }
                    let Some(row) = f.line.and_then(|l| out.galley.rows.get(l.saturating_sub(1))) else { continue };
                    let y = out.galley_pos.y + row.pos.y;
                    let color = severity_color(&p, f.severity);
                    ui.painter().circle_filled(egui::pos2(grect.left() + 8.0, y + row_h / 2.0), 3.0, color);
                    ui.painter().set(shape, egui::Shape::rect_filled(egui::Rect::from_min_size(egui::pos2(grect.right(), y), vec2(clip.width(), row_h)), 0, theme::alpha(color, 16)));
                }
                if let Some(line) = jump.take() && let Some(row) = out.galley.rows.get(line.saturating_sub(1)) {
                    let y = out.galley_pos.y + row.pos.y;
                    ui.scroll_to_rect(egui::Rect::from_min_size(egui::pos2(grect.left(), y), vec2(10.0, row_h)), Some(egui::Align::Center));
                    let chars = text.split_inclusive('\n').take(line.saturating_sub(1)).map(|l| l.chars().count()).sum::<usize>();
                    let mut state = out.state.clone();
                    state.cursor.set_char_range(Some(egui::text::CCursorRange::one(egui::text::CCursor::new(chars))));
                    state.store(ui.ctx(), id.with("text"));
                    ui.memory_mut(|m| m.request_focus(id.with("text")));
                }
                ui.painter().line_segment([egui::pos2(grect.right() - 1.0, clip.top()), egui::pos2(grect.right() - 1.0, clip.bottom())], Stroke::new(1.0, p.border));
            });
        });
    });
    changed
}
