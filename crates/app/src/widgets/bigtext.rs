//! Read-only text view that only lays out visible rows, for large response bodies.
use super::highlight::{self, Lang, Tok};
use crate::theme::{self, pal};
use eframe::egui::{self, Id, RichText, Ui, text::LayoutJob, vec2};
use std::{ops::Range, sync::Arc};

struct Index {
    key: (usize, usize, usize, Lang),
    /// (byte range, logical line number for the first visual row of a line)
    rows: Vec<(Range<usize>, Option<usize>)>,
    tokens: std::rc::Rc<Vec<(Range<usize>, Tok)>>,
    query: String,
    matches: Vec<Range<usize>>,
}

fn build_rows(text: &str, cols: usize) -> Vec<(Range<usize>, Option<usize>)> {
    let mut rows = vec![];
    let mut at = 0;
    for (n, line) in text.split('\n').enumerate() {
        let body = line.strip_suffix('\r').unwrap_or(line);
        let mut start = 0;
        let mut first = true;
        loop {
            let end = body[start..].char_indices().nth(cols).map_or(body.len(), |x| start + x.0);
            rows.push((at + start..at + end, first.then_some(n + 1)));
            first = false;
            if end >= body.len() { break; }
            start = end;
        }
        at += line.len() + 1;
    }
    rows
}

#[derive(Default, Clone)]
pub struct Find { pub query: String, pub current: usize, pub jump: bool, pub count: usize }

thread_local!(static CACHE: std::cell::RefCell<std::collections::HashMap<Id, std::rc::Rc<std::cell::RefCell<Index>>>> = Default::default());

pub fn show(ui: &mut Ui, id: Id, text: &Arc<String>, lang: Lang, wrap: bool, find: &mut Find) {
    let p = pal(ui.ctx());
    let font = egui::TextStyle::Monospace.resolve(ui.style());
    let (row_h, char_w) = ui.fonts_mut(|f| (f.row_height(&font), f.glyph_width(&font, 'm')));
    let digits = (text.len() / 20).max(1000).to_string().len() as f32;
    let gutter = digits * 7.0 + 20.0;
    let cols = if wrap { (((ui.available_width() - gutter - 20.0) / char_w) as usize).max(20) } else { 4000 };
    let key = (text.as_ptr() as usize, text.len(), cols, lang);
    let index = CACHE.with_borrow_mut(|c| {
        if c.len() > 24 { c.clear(); }
        if c.get(&id).is_none_or(|i| i.borrow().key != key) {
            let tokens = if lang == Lang::Json && text.len() < 4_000_000 { std::rc::Rc::new(highlight::json_tokens(text)) } else { highlight::tokens(text, lang) };
            let index = Index { key, rows: build_rows(text, cols), tokens, query: String::new(), matches: vec![] };
            c.insert(id, std::rc::Rc::new(index.into()));
        }
        c[&id].clone()
    });
    let mut index = index.borrow_mut();
    if index.query != find.query {
        index.matches = highlight::find_all(text, &find.query);
        index.query = find.query.clone();
    }
    find.count = index.matches.len();
    find.current = find.current.min(find.count.saturating_sub(1));
    let index = &*index;
    ui.scope(|ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        ui.style_mut().interaction.selectable_labels = true;
        // Rows must be exactly `row_h` or the virtualised offsets drift.
        ui.spacing_mut().interact_size.y = row_h;
        let mut area = egui::ScrollArea::both().id_salt(id).auto_shrink(false);
        if find.jump && let Some(m) = index.matches.get(find.current) {
            let row = index.rows.partition_point(|r| r.0.start <= m.start).saturating_sub(1);
            area = area.vertical_scroll_offset((row as f32 * row_h - ui.available_height() / 2.0).max(0.0));
            find.jump = false;
        }
        area.show_rows(ui, row_h, index.rows.len(), |ui, range| {
            for i in range {
                let (r, line) = &index.rows[i];
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 0.0;
                    let (g, _) = ui.allocate_exact_size(vec2(gutter, row_h), egui::Sense::hover());
                    if let Some(n) = line {
                        ui.painter().text(egui::pos2(g.right() - 10.0, g.center().y), egui::Align2::RIGHT_CENTER, n, theme::mono(11.0), p.faint);
                    }
                    let job = row_job(text, r.clone(), index, find.current, &font, &p);
                    if job.text.is_empty() { ui.label(RichText::new(" ").font(font.clone())); }
                    else { ui.add(egui::Label::new(job).extend()); }
                });
            }
        });
    });
}

fn row_job(text: &str, row: Range<usize>, index: &Index, current: usize, font: &egui::FontId, p: &theme::Palette) -> LayoutJob {
    let slice = &text[row.clone()];
    let clip = |r: &Range<usize>| r.start.max(row.start) - row.start..r.end.min(row.end) - row.start;
    let first = index.matches.partition_point(|m| m.end <= row.start);
    let matches: Vec<Range<usize>> = index.matches[first..].iter().take_while(|m| m.start < row.end).map(clip).collect();
    let cur = (current >= first && current < first + matches.len()).then(|| current - first);
    let style = highlight::Style { palette: *p, font: font.clone(), lang: Lang::Text, vars: None, matches: &matches, current: cur };
    let mut job = highlight::layout(slice, &style);
    // Re-colour from the whole-document tokens so wrapped strings keep their colour.
    let t0 = index.tokens.partition_point(|t| t.0.end <= row.start);
    let toks: Vec<(Range<usize>, Tok)> = index.tokens[t0..].iter().take_while(|t| t.0.start < row.end).map(|t| (clip(&t.0), t.1)).collect();
    if !toks.is_empty() {
        let marks: Vec<(usize, usize, egui::Color32)> = job.sections.iter().map(|s| (s.byte_range.start.0, s.byte_range.end.0, s.format.background)).collect();
        job = highlight::colored(slice, &toks, &marks, font, p);
    }
    job
}

#[cfg(test)]
mod tests {
    #[test] fn wraps_and_numbers_lines() {
        let r = super::build_rows("abcdef\r\ng\n", 4);
        assert_eq!(r, vec![(0..4, Some(1)), (4..6, None), (8..9, Some(2)), (10..10, Some(3))]);
    }
}
