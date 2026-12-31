//! Line icons painted on a 16x16 grid, so they scale and follow the palette.
use eframe::egui::{Color32, Painter, Pos2, Rect, Shape, Stroke, epaint::StrokeKind, pos2, vec2};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Icon {
    Collections, Env, History, Mock, Monitor, Runner, Perf, Capture, Spec, Git, Vault, Ai,
    Plus, Close, Search, Settings, Cookie, Trash, Console, ChevronRight, ChevronDown, Folder, Send, Save, Copy, Import, Export, More, Check, Sidebar, Columns, Download, Code, Globe, Find, Stop, Refresh, Lock,
}

pub fn paint(painter: &Painter, rect: Rect, icon: Icon, color: Color32) {
    let k = rect.width() / 16.0;
    let o = rect.min;
    let p = |x: f32, y: f32| pos2(o.x + x * k, o.y + y * k);
    let s = Stroke::new((1.35 * k).max(1.0), color);
    let line = |pts: &[(f32, f32)]| {
        painter.add(Shape::line(pts.iter().map(|&(x, y)| p(x, y)).collect(), s));
    };
    let closed = |pts: &[(f32, f32)]| {
        painter.add(Shape::closed_line(pts.iter().map(|&(x, y)| p(x, y)).collect(), s));
    };
    let circle = |x: f32, y: f32, r: f32| { painter.circle_stroke(p(x, y), r * k, s); };
    let dot = |x: f32, y: f32, r: f32| { painter.circle_filled(p(x, y), r * k, color); };
    let rrect = |x: f32, y: f32, w: f32, h: f32, r: f32| {
        painter.rect_stroke(Rect::from_min_size(p(x, y), vec2(w * k, h * k)), (r * k) as u8, s, StrokeKind::Middle);
    };
    let arc = |cx: f32, cy: f32, r: f32, a: f32, b: f32| {
        let pts: Vec<Pos2> = (0..=16).map(|i| { let t = (a + (b - a) * i as f32 / 16.0).to_radians(); p(cx + r * t.cos(), cy + r * t.sin()) }).collect();
        painter.add(Shape::line(pts, s));
    };
    match icon {
        Icon::Collections => { rrect(2.0, 5.0, 12.0, 9.0, 1.5); line(&[(4.0, 2.5), (12.0, 2.5)]); line(&[(5.0, 8.5), (11.0, 8.5)]); }
        Icon::Env => { rrect(2.0, 3.0, 12.0, 4.0, 1.5); rrect(2.0, 9.0, 12.0, 4.0, 1.5); dot(4.5, 5.0, 0.9); dot(4.5, 11.0, 0.9); }
        Icon::History => { arc(8.0, 8.0, 5.8, -150.0, 160.0); line(&[(2.2, 2.6), (2.8, 5.4), (5.6, 5.0)]); line(&[(8.0, 4.8), (8.0, 8.2), (10.4, 9.6)]); }
        Icon::Mock => { rrect(2.0, 3.0, 12.0, 10.0, 2.0); line(&[(2.0, 6.0), (14.0, 6.0)]); line(&[(5.0, 9.5), (8.0, 9.5)]); dot(11.0, 9.5, 1.0); }
        Icon::Monitor => { line(&[(1.5, 8.5), (4.5, 8.5), (6.5, 3.0), (9.5, 13.0), (11.5, 8.5), (14.5, 8.5)]); }
        Icon::Runner => { closed(&[(4.5, 2.8), (13.0, 8.0), (4.5, 13.2)]); }
        Icon::Perf => { arc(8.0, 10.0, 6.0, 180.0, 360.0); line(&[(8.0, 10.0), (11.0, 6.5)]); line(&[(2.0, 12.5), (14.0, 12.5)]); }
        Icon::Capture => { circle(8.0, 8.0, 5.8); dot(8.0, 8.0, 2.4); }
        Icon::Spec => { closed(&[(3.0, 1.8), (10.0, 1.8), (13.0, 4.8), (13.0, 14.2), (3.0, 14.2)]); line(&[(5.5, 7.0), (10.5, 7.0)]); line(&[(5.5, 9.5), (10.5, 9.5)]); line(&[(5.5, 12.0), (8.5, 12.0)]); }
        Icon::Git => { circle(4.5, 3.5, 1.7); circle(4.5, 12.5, 1.7); circle(11.5, 5.0, 1.7); line(&[(4.5, 5.2), (4.5, 10.8)]); line(&[(11.5, 6.7), (11.0, 9.0), (4.5, 10.8)]); }
        Icon::Vault | Icon::Lock => { rrect(3.0, 7.0, 10.0, 7.0, 1.5); arc(8.0, 5.5, 3.2, 180.0, 360.0); line(&[(4.8, 5.5), (4.8, 7.0)]); line(&[(11.2, 5.5), (11.2, 7.0)]); dot(8.0, 10.5, 1.1); }
        Icon::Ai => { closed(&[(7.0, 1.8), (8.6, 6.4), (13.2, 8.0), (8.6, 9.6), (7.0, 14.2), (5.4, 9.6), (0.8, 8.0), (5.4, 6.4)]); line(&[(13.0, 1.8), (13.0, 4.8)]); line(&[(11.5, 3.3), (14.5, 3.3)]); }
        Icon::Plus => { line(&[(8.0, 3.0), (8.0, 13.0)]); line(&[(3.0, 8.0), (13.0, 8.0)]); }
        Icon::Close => { line(&[(4.2, 4.2), (11.8, 11.8)]); line(&[(11.8, 4.2), (4.2, 11.8)]); }
        Icon::Search | Icon::Find => { circle(7.0, 7.0, 4.6); line(&[(10.4, 10.4), (14.0, 14.0)]); if icon == Icon::Find { line(&[(5.0, 7.0), (9.0, 7.0)]); } }
        Icon::Settings => { circle(8.0, 8.0, 2.2); for i in 0..8 { let t = i as f32 * std::f32::consts::FRAC_PI_4; line(&[(8.0 + 4.4 * t.cos(), 8.0 + 4.4 * t.sin()), (8.0 + 6.4 * t.cos(), 8.0 + 6.4 * t.sin())]); } circle(8.0, 8.0, 4.4); }
        Icon::Cookie => { arc(8.0, 8.0, 6.0, 0.0, 300.0); line(&[(11.0, 2.8), (10.5, 5.5), (14.0, 8.0)]); dot(6.0, 6.0, 0.9); dot(9.5, 9.5, 0.9); dot(5.5, 10.0, 0.9); }
        Icon::Trash => { line(&[(2.5, 4.0), (13.5, 4.0)]); line(&[(6.0, 4.0), (6.5, 2.0), (9.5, 2.0), (10.0, 4.0)]); line(&[(4.0, 4.0), (4.8, 14.0), (11.2, 14.0), (12.0, 4.0)]); line(&[(6.6, 6.5), (6.8, 11.5)]); line(&[(9.4, 6.5), (9.2, 11.5)]); }
        Icon::Console => { rrect(1.8, 2.8, 12.4, 10.4, 2.0); line(&[(4.5, 6.0), (7.0, 8.0), (4.5, 10.0)]); line(&[(8.5, 10.5), (11.5, 10.5)]); }
        Icon::ChevronRight => line(&[(6.0, 4.0), (10.0, 8.0), (6.0, 12.0)]),
        Icon::ChevronDown => line(&[(4.0, 6.0), (8.0, 10.0), (12.0, 6.0)]),
        Icon::Folder => closed(&[(1.8, 3.5), (6.0, 3.5), (7.5, 5.2), (14.2, 5.2), (14.2, 12.8), (1.8, 12.8)]),
        Icon::Send => { closed(&[(1.8, 2.5), (14.2, 8.0), (1.8, 13.5), (4.0, 8.0)]); line(&[(4.0, 8.0), (8.5, 8.0)]); }
        Icon::Save => { closed(&[(2.5, 2.5), (11.0, 2.5), (13.5, 5.0), (13.5, 13.5), (2.5, 13.5)]); line(&[(5.0, 2.8), (5.0, 6.0), (10.0, 6.0), (10.0, 2.8)]); line(&[(5.0, 13.2), (5.0, 9.5), (11.0, 9.5), (11.0, 13.2)]); }
        Icon::Copy => { rrect(5.0, 5.0, 8.5, 9.0, 1.5); line(&[(3.0, 11.0), (2.5, 11.0), (2.5, 2.0), (10.0, 2.0), (10.0, 3.0)]); }
        Icon::Import | Icon::Download => { line(&[(8.0, 2.0), (8.0, 10.0)]); line(&[(4.8, 7.0), (8.0, 10.2), (11.2, 7.0)]); line(&[(2.5, 11.0), (2.5, 13.5), (13.5, 13.5), (13.5, 11.0)]); }
        Icon::Export => { line(&[(8.0, 10.0), (8.0, 2.2)]); line(&[(4.8, 5.2), (8.0, 2.0), (11.2, 5.2)]); line(&[(2.5, 9.0), (2.5, 13.5), (13.5, 13.5), (13.5, 9.0)]); }
        Icon::More => { dot(3.5, 8.0, 1.2); dot(8.0, 8.0, 1.2); dot(12.5, 8.0, 1.2); }
        Icon::Check => line(&[(3.0, 8.5), (6.5, 12.0), (13.0, 4.5)]),
        Icon::Sidebar => { rrect(2.0, 2.8, 12.0, 10.4, 2.0); line(&[(6.2, 3.0), (6.2, 13.0)]); }
        Icon::Columns => { rrect(2.0, 2.8, 12.0, 10.4, 2.0); line(&[(8.0, 3.0), (8.0, 13.0)]); }
        Icon::Code => { line(&[(5.5, 4.0), (1.8, 8.0), (5.5, 12.0)]); line(&[(10.5, 4.0), (14.2, 8.0), (10.5, 12.0)]); line(&[(9.0, 3.0), (7.0, 13.0)]); }
        Icon::Globe => { circle(8.0, 8.0, 6.0); line(&[(2.0, 8.0), (14.0, 8.0)]); arc(14.0, 8.0, 8.4, 134.0, 226.0); arc(2.0, 8.0, 8.4, -46.0, 46.0); }
        Icon::Stop => rrect(4.0, 4.0, 8.0, 8.0, 1.5),
        Icon::Refresh => { arc(8.0, 8.0, 5.5, -40.0, 260.0); line(&[(9.0, 1.2), (12.4, 4.0), (9.2, 5.6)]); }
    }
}
