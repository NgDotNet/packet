//! Key/value grid with enable boxes, descriptions, bulk edit and {{variable}} cells.
use super::{Icon, highlight::VarCtx, icon_button_sized, varfield::Field};
use crate::theme::{self, pal};
use packet_core::{FormPart, KeyValue, Variable};
use eframe::egui::{self, Id, Rect, RichText, Sense, Stroke, Ui, UiBuilder, pos2, vec2};

pub trait Row: Default + Clone {
    fn cells(&mut self) -> (&mut bool, &mut String, &mut String, &mut String);
    fn initial(&mut self) -> Option<&mut String> { None }
    fn secret(&mut self) -> Option<&mut bool> { None }
    fn file(&mut self) -> Option<(&mut bool, &mut Vec<String>, &mut String)> { None }
}
impl Row for KeyValue {
    fn cells(&mut self) -> (&mut bool, &mut String, &mut String, &mut String) { (&mut self.enabled, &mut self.key, &mut self.value, &mut self.description) }
}
impl Row for Variable {
    fn cells(&mut self) -> (&mut bool, &mut String, &mut String, &mut String) { (&mut self.enabled, &mut self.key, &mut self.value, &mut self.description) }
    fn initial(&mut self) -> Option<&mut String> { Some(&mut self.initial) }
    fn secret(&mut self) -> Option<&mut bool> { Some(&mut self.secret) }
}
impl Row for FormPart {
    fn cells(&mut self) -> (&mut bool, &mut String, &mut String, &mut String) { (&mut self.enabled, &mut self.key, &mut self.value, &mut self.description) }
    fn file(&mut self) -> Option<(&mut bool, &mut Vec<String>, &mut String)> { Some((&mut self.is_file, &mut self.files, &mut self.content_type)) }
}

#[derive(Default)]
pub struct Out { pub changed: bool, /** row whose "choose file" button was pressed */ pub pick_file: Option<usize> }

pub struct Table<'a> {
    pub id: Id,
    pub vars: Option<&'a VarCtx>,
    pub key_words: &'a [&'a str],
    pub key_label: &'a str,
    pub fixed_rows: bool,
    /// Variables without an initial value column.
    pub single_value: bool,
}
impl<'a> Table<'a> {
    pub fn new(id: Id) -> Self { Self { id, vars: None, key_words: &[], key_label: "Key", fixed_rows: false, single_value: false } }
    pub fn vars(mut self, v: &'a VarCtx) -> Self { self.vars = Some(v); self }
    pub fn words(mut self, w: &'a [&'a str]) -> Self { self.key_words = w; self }
    pub fn key_label(mut self, l: &'a str) -> Self { self.key_label = l; self }
    /// Rows cannot be added or removed (path variables).
    pub fn fixed(mut self) -> Self { self.fixed_rows = true; self }

    pub fn single(mut self) -> Self { self.single_value = true; self }

    pub fn show<T: Row>(self, ui: &mut Ui, rows: &mut Vec<T>) -> Out { self.render(ui, rows, None) }

    /// Like `show_tight`, with `heading` on the same line as the bulk edit link.
    pub fn show_titled<T: Row>(self, ui: &mut Ui, rows: &mut Vec<T>, heading: impl FnOnce(&mut Ui)) -> Out {
        ui.scope(|ui| { ui.spacing_mut().item_spacing.y = 0.0; self.render(ui, rows, Some(Box::new(heading))) }).inner
    }

    fn render<'h, T: Row>(self, ui: &mut Ui, rows: &mut Vec<T>, heading: Option<Box<dyn FnOnce(&mut Ui) + 'h>>) -> Out {
        let p = pal(ui.ctx());
        let mut out = Out::default();
        let bulk_id = self.id.with("bulk");
        let mut bulk: Option<String> = ui.data(|d| d.get_temp(bulk_id));
        if !self.fixed_rows {
            ui.allocate_ui_with_layout(vec2(ui.available_width(), 24.0), egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let label = if bulk.is_some() { "Key-value edit" } else { "Bulk edit" };
                if ui.add(egui::Label::new(RichText::new(label).size(12.0).color(p.info)).sense(Sense::click())).clicked() {
                    bulk = match bulk { Some(_) => None, None => Some(to_bulk(rows)) };
                }
                if let Some(h) = heading {
                    ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| { ui.spacing_mut().item_spacing.x = 8.0; h(ui); });
                }
            });
        } else if let Some(h) = heading {
            h(ui);
        }
        if let Some(text) = &mut bulk {
            let r = ui.add(egui::TextEdit::multiline(text).id(bulk_id.with("t")).code_editor().desired_width(f32::INFINITY).desired_rows(8)
                .hint_text("One key:value per line. Prefix with // to disable."));
            if r.changed() { from_bulk(text, rows); out.changed = true; }
            ui.data_mut(|d| d.insert_temp(bulk_id, text.clone()));
            return out;
        }
        ui.data_mut(|d| d.remove::<String>(bulk_id));

        let has_initial = T::default().initial().is_some() && !self.single_value;
        let total = ui.available_width().max(360.0);
        let (check, act) = (30.0, 30.0);
        let flex = total - check - act;
        let widths: Vec<(&str, f32)> = if has_initial {
            vec![(self.key_label, flex * 0.24), ("Initial value", flex * 0.27), ("Current value", flex * 0.29), ("Description", flex * 0.20)]
        } else {
            vec![(self.key_label, flex * 0.28), ("Value", flex * 0.42), ("Description", flex * 0.30)]
        };
        let line = Stroke::new(1.0, p.border);
        let top = ui.cursor().min;
        let (hdr, _) = ui.allocate_exact_size(vec2(total, 27.0), Sense::hover());
        ui.painter().rect_filled(hdr, egui::CornerRadius { nw: 8, ne: 8, sw: 0, se: 0 }, p.surface);
        let mut x = hdr.left() + check;
        for (name, w) in &widths {
            ui.painter().text(pos2(x + 8.0, hdr.center().y), egui::Align2::LEFT_CENTER, *name, theme::ui_font(11.5), p.dim);
            x += w;
        }

        let mut remove = None;
        let n = rows.len();
        let mut ghost = T::default();
        let count = if self.fixed_rows { n } else { n + 1 };
        for i in 0..count {
            let is_ghost = i == n;
            let row: &mut T = if is_ghost { &mut ghost } else { &mut rows[i] };
            let (rect, _) = ui.allocate_exact_size(vec2(total, theme::ROW + 2.0), Sense::hover());
            ui.painter().line_segment([rect.left_top(), rect.right_top()], line);
            if !ui.is_rect_visible(rect) { continue; }
            let id = self.id.with(i);
            let hovered = ui.rect_contains_pointer(rect);
            let cell = |x: f32, w: f32| Rect::from_min_size(pos2(x, rect.top() + 1.0), vec2(w, rect.height() - 1.0)).shrink2(vec2(1.0, 0.0));
            let secret = row.secret().is_some_and(|s| *s);
            let is_file = row.file().is_some_and(|f| *f.0);
            let mut x = rect.left();
            if !is_ghost {
                let (enabled, ..) = row.cells();
                let mut c = ui.new_child(UiBuilder::new().max_rect(cell(x + 7.0, check - 7.0)).layout(egui::Layout::left_to_right(egui::Align::Center)));
                out.changed |= c.checkbox(enabled, "").changed();
            }
            x += check;
            let text_cell = |ui: &mut Ui, x: f32, w: f32, text: &mut String, key: &str, hint: &str, words: &[&str], password: bool| -> bool {
                let mut c = ui.new_child(UiBuilder::new().max_rect(cell(x, w)).id_salt((i, key)).layout(egui::Layout::left_to_right(egui::Align::Center)));
                c.set_clip_rect(cell(x, w).intersect(c.clip_rect()));
                let mut f = Field::new(id.with(key)).hint(hint).bare().words(words).width(w - 4.0).password(password);
                if let Some(v) = self.vars { f = f.vars(v); }
                let (r, done) = f.show(&mut c, text);
                r.changed() || done
            };
            // key
            let w = widths[0].1;
            {
                let extra = if row.file().is_some() { 62.0 } else { 0.0 };
                let (_, key, ..) = row.cells();
                out.changed |= text_cell(ui, x, w - extra, key, "k", if is_ghost { "Add key" } else { "" }, self.key_words, false);
                if let Some((file, ..)) = row.file() {
                    let mut c = ui.new_child(UiBuilder::new().max_rect(cell(x + w - extra, extra)).layout(egui::Layout::left_to_right(egui::Align::Center)));
                    let label = if *file { "File" } else { "Text" };
                    if c.add(egui::Button::new(RichText::new(label).size(11.0).color(p.dim)).frame(false)).on_hover_text("Switch between text and file").clicked() { *file = !*file; out.changed = true; }
                }
            }
            x += w;
            let mut col = 1;
            if has_initial {
                let w = widths[col].1;
                let init = row.initial().unwrap();
                out.changed |= text_cell(ui, x, w, init, "i", "", &[], secret);
                x += w;
                col += 1;
            }
            let w = widths[col].1;
            let eye = if row.secret().is_some() { 26.0 } else { 0.0 };
            if is_file {
                let (_, files, _) = row.file().unwrap();
                let label = match files.len() { 0 => "Choose files…".to_string(), 1 => files[0].rsplit(['/', '\\']).next().unwrap_or("").to_string(), n => format!("{n} files") };
                let mut c = ui.new_child(UiBuilder::new().max_rect(cell(x + 4.0, w - 4.0)).layout(egui::Layout::left_to_right(egui::Align::Center)));
                if c.add(egui::Button::new(RichText::new(label).size(12.0)).truncate()).on_hover_text(files.join("\n")).clicked() { out.pick_file = Some(i); }
            } else {
                let (_, _, value, _) = row.cells();
                out.changed |= text_cell(ui, x, w - eye, value, "v", if is_ghost { "Value" } else { "" }, &[], secret);
            }
            if let Some(s) = row.secret() {
                let mut c = ui.new_child(UiBuilder::new().max_rect(cell(x + w - eye, eye)).layout(egui::Layout::left_to_right(egui::Align::Center)));
                if !is_ghost && icon_button_sized(&mut c, Icon::Lock, if *s { "Secret: masked. Click to make plain." } else { "Mark as secret" }, 22.0, *s).clicked() { *s = !*s; out.changed = true; }
            }
            x += w;
            col += 1;
            let w = widths[col].1;
            {
                let (.., desc) = row.cells();
                out.changed |= text_cell(ui, x, w, desc, "d", if is_ghost { "Description" } else { "" }, &[], false);
            }
            x += w;
            if !is_ghost && !self.fixed_rows && hovered {
                let mut c = ui.new_child(UiBuilder::new().max_rect(cell(x, act)).layout(egui::Layout::left_to_right(egui::Align::Center)));
                if icon_button_sized(&mut c, Icon::Trash, "Delete row", 22.0, false).clicked() { remove = Some(i); }
            }
        }
        let frame = Rect::from_min_max(top, pos2(top.x + total, ui.cursor().min.y - ui.spacing().item_spacing.y));
        ui.painter().rect_stroke(frame, theme::RADIUS, line, egui::StrokeKind::Inside);
        let mut x = frame.left() + check;
        for (_, w) in &widths {
            ui.painter().line_segment([pos2(x, frame.top()), pos2(x, frame.bottom())], line);
            x += w;
        }
        if !self.fixed_rows {
            let (_, k, v, d) = ghost.cells();
            if !(k.is_empty() && v.is_empty() && d.is_empty()) || ghost.initial().is_some_and(|s| !s.is_empty()) { rows.push(ghost); out.changed = true; }
        }
        if let Some(i) = remove { rows.remove(i); out.changed = true; }
        out
    }

    /// `ui.spacing` for rows must be zero so borders meet.
    pub fn show_tight<T: Row>(self, ui: &mut Ui, rows: &mut Vec<T>) -> Out {
        ui.scope(|ui| { ui.spacing_mut().item_spacing.y = 0.0; self.show(ui, rows) }).inner
    }
}

fn to_bulk<T: Row>(rows: &[T]) -> String {
    rows.iter().cloned().map(|mut r| { let (e, k, v, _) = r.cells(); format!("{}{k}:{v}", if *e { "" } else { "//" }) }).collect::<Vec<_>>().join("\n")
}

/// Keeps descriptions and other metadata of rows whose key survives.
pub fn from_bulk<T: Row>(text: &str, rows: &mut Vec<T>) {
    let mut old: Vec<T> = std::mem::take(rows);
    for line in text.lines().filter(|l| !l.trim().is_empty()) {
        let (enabled, line) = match line.trim_start().strip_prefix("//") { Some(l) => (false, l), None => (true, line) };
        let (k, v) = line.split_once(':').unwrap_or((line, ""));
        let mut row = old.iter_mut().position(|r| r.cells().1 == k.trim()).map(|i| old.remove(i)).unwrap_or_default();
        let (e, key, value, _) = row.cells();
        *e = enabled;
        *key = k.trim().to_string();
        *value = v.trim().to_string();
        rows.push(row);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test] fn bulk_round_trip_keeps_description() {
        let mut rows = vec![KeyValue { description: "d".into(), ..KeyValue::new("a", "1") }];
        from_bulk("a: 2\n//b:x:y\n", &mut rows);
        assert_eq!(rows[0], KeyValue { description: "d".into(), ..KeyValue::new("a", "2") });
        assert_eq!((rows[1].enabled, rows[1].value.as_str()), (false, "x:y"));
        assert_eq!(to_bulk(&rows), "a:2\n//b:x:y");
    }
}
