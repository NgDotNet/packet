//! Unified diff display, shared with the AI page's edit preview.
use crate::theme::{self, pal};
use eframe::egui::{self, Color32, RichText, Ui};
use std::path::Path;

/// New files have no diff in git until staged.
pub fn untracked(path: &Path) -> String {
    if path.is_dir() {
        let files: Vec<String> = std::fs::read_dir(path).into_iter().flatten().flatten().map(|e| format!("+{}", e.file_name().to_string_lossy())).collect();
        return format!("@@ new folder @@\n{}", files.join("\n"));
    }
    match std::fs::read(path) {
        Ok(b) if b.len() > 512 * 1024 || b.contains(&0) => "New file (too large or binary to preview)".into(),
        Ok(b) => format!("@@ new file @@\n{}", String::from_utf8_lossy(&b).lines().map(|l| format!("+{l}")).collect::<Vec<_>>().join("\n")),
        Err(e) => format!("Cannot read the file: {e}"),
    }
}

pub fn unified(before: &str, after: &str) -> String {
    similar::TextDiff::from_lines(before, after).unified_diff().context_radius(3).to_string()
}

pub fn diff_view(ui: &mut Ui, id: &str, diff: &str) {
    let p = pal(ui.ctx());
    let lines: Vec<&str> = diff.lines().collect();
    egui::Frame::new().fill(p.surface).corner_radius(theme::RADIUS).inner_margin(6).show(ui, |ui| {
        let row = ui.text_style_height(&egui::TextStyle::Monospace);
        ui.spacing_mut().item_spacing.y = 0.0;
        egui::ScrollArea::both().id_salt(id).auto_shrink([false, true]).show_rows(ui, row, lines.len(), |ui, range| {
            for line in &lines[range] {
                let (color, bg) = match line.as_bytes().first() {
                    Some(b'+') if !line.starts_with("+++") => (p.success, theme::alpha(p.success, 24)),
                    Some(b'-') if !line.starts_with("---") => (p.error, theme::alpha(p.error, 24)),
                    Some(b'@') => (p.info, Color32::TRANSPARENT),
                    _ => (p.text, Color32::TRANSPARENT),
                };
                let short: String = line.chars().take(400).collect();
                ui.add(egui::Label::new(RichText::new(if short.is_empty() { " ".into() } else { short }).monospace().color(color).background_color(bg)).extend().selectable(true));
            }
        });
    });
}
