use crate::theme::{self, pal};
use eframe::egui::{self, RichText, Stroke};
use std::time::{Duration, Instant};

#[derive(Clone, Copy, PartialEq)]
pub enum Kind { Info, Success, Error }

#[derive(Default)]
pub struct Toasts(Vec<(Kind, String, Instant)>);

impl Toasts {
    pub fn push(&mut self, kind: Kind, text: impl Into<String>) {
        let text = text.into();
        if self.0.iter().any(|t| t.1 == text) { return; }
        self.0.push((kind, text, Instant::now()));
        if self.0.len() > 4 { self.0.remove(0); }
    }
    pub fn info(&mut self, t: impl Into<String>) { self.push(Kind::Info, t) }
    pub fn success(&mut self, t: impl Into<String>) { self.push(Kind::Success, t) }
    pub fn error(&mut self, t: impl Into<String>) { self.push(Kind::Error, t) }

    pub fn show(&mut self, ctx: &egui::Context) {
        self.0.retain(|t| t.2.elapsed() < Duration::from_secs(if t.0 == Kind::Error { 8 } else { 3 }));
        if self.0.is_empty() { return; }
        ctx.request_repaint_after(Duration::from_millis(500));
        let p = pal(ctx);
        let mut dismiss = None;
        egui::Area::new(egui::Id::unique("toasts")).order(egui::Order::Tooltip).anchor(egui::Align2::RIGHT_BOTTOM, [-16.0, -44.0]).show(ctx, |ui| {
            for (i, (kind, text, _)) in self.0.iter().enumerate() {
                let color = match kind { Kind::Info => p.info, Kind::Success => p.success, Kind::Error => p.error };
                let r = egui::Frame::popup(ui.style()).stroke(Stroke::new(1.0, theme::mix(p.border_strong, color, 0.5))).inner_margin(egui::Margin::symmetric(14, 10)).show(ui, |ui| {
                    ui.set_width(320.0);
                    ui.horizontal(|ui| {
                        let (dot, _) = ui.allocate_exact_size(egui::vec2(8.0, 8.0), egui::Sense::hover());
                        ui.painter().circle_filled(dot.center(), 4.0, color);
                        ui.add(egui::Label::new(RichText::new(text).color(p.text)).wrap());
                    });
                }).response.interact(egui::Sense::click());
                if r.clicked() { dismiss = Some(i); }
            }
        });
        if let Some(i) = dismiss { self.0.remove(i); }
    }
}
