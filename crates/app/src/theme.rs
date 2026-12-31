//! Packet's own design system: palettes, typography, spacing and method colours.
use eframe::egui::{self, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, RichText, Shadow, Stroke, TextStyle};

pub const RADIUS: u8 = 8;
pub const RADIUS_SMALL: u8 = 6;
pub const GAP: f32 = 8.0;
pub const ROW: f32 = 28.0;

#[derive(Clone, Copy, Debug)]
pub struct Palette {
    pub id: &'static str,
    pub name: &'static str,
    pub dark: bool,
    /// Window chrome (rail, tab strip, status bar).
    pub chrome: Color32,
    pub sidebar: Color32,
    /// Main work area.
    pub bg: Color32,
    /// Inputs, code editors and cards.
    pub surface: Color32,
    pub raised: Color32,
    pub hover: Color32,
    pub border: Color32,
    pub border_strong: Color32,
    pub text: Color32,
    pub dim: Color32,
    pub faint: Color32,
    pub accent: Color32,
    pub on_accent: Color32,
    pub success: Color32,
    pub warn: Color32,
    pub error: Color32,
    pub info: Color32,
    pub violet: Color32,
}

const fn c(v: u32) -> Color32 { Color32::from_rgb((v >> 16) as u8, (v >> 8) as u8, v as u8) }

macro_rules! palette {
    ($id:literal, $name:literal, $dark:literal, [$($v:literal),*]) => {{
        let a = [$(c($v)),*];
        Palette { id: $id, name: $name, dark: $dark, chrome: a[0], sidebar: a[1], bg: a[2], surface: a[3], raised: a[4], hover: a[5], border: a[6], border_strong: a[7], text: a[8], dim: a[9], faint: a[10], accent: a[11], on_accent: a[12], success: a[13], warn: a[14], error: a[15], info: a[16], violet: a[17] }
    }};
}

pub const PALETTES: &[Palette] = &[
    //                       chrome    sidebar   bg        surface   raised    hover     border    border+   text      dim       faint     accent    on-acc    success   warn      error     info      violet
    palette!("light", "Paper", false, [0xf1f2f5, 0xf8f9fb, 0xffffff, 0xf7f8fa, 0xffffff, 0xeceef3, 0xe5e7ec, 0xd3d7df, 0x1b1f27, 0x5b6372, 0x949bab, 0xe0533a, 0xffffff, 0x14915a, 0xb26b00, 0xd13438, 0x2168d8, 0x7a45c9]),
    palette!("dark", "Graphite", true, [0x111216, 0x16171c, 0x1b1d22, 0x222429, 0x282a31, 0x2d3038, 0x2c2f36, 0x3d414a, 0xe6e8ec, 0xa2a8b4, 0x6b7180, 0xf0674d, 0xffffff, 0x3fc58a, 0xe5a84b, 0xf2686b, 0x5ea2ff, 0xb58cf5]),
    palette!("midnight", "Midnight", true, [0x0a0f1d, 0x0e1426, 0x111830, 0x17203c, 0x1c2747, 0x222f55, 0x212c4d, 0x33426e, 0xdde4fb, 0x97a4cc, 0x626f99, 0x6c8cff, 0x08102a, 0x4bd6a0, 0xf2c063, 0xff7287, 0x5cc8ff, 0xbd99ff]),
    palette!("frost", "Frost", true, [0x222833, 0x272e3a, 0x2c3441, 0x343d4c, 0x3b4556, 0x434e61, 0x414b5d, 0x56627a, 0xe8edf4, 0xb3bdcd, 0x7f8a9e, 0x7fc4d8, 0x14222a, 0x9fd08a, 0xecc77e, 0xe57f87, 0x88aee0, 0xc4a0d0]),
    palette!("ember", "Ember", true, [0x141010, 0x1a1514, 0x201a18, 0x29211e, 0x302724, 0x39302b, 0x382e2a, 0x4e403a, 0xf1e7df, 0xbcab9f, 0x857468, 0xff8a4c, 0x1d0e05, 0x8fc773, 0xf5bd4f, 0xff6b66, 0x6fb1e8, 0xd49ae8]),
    palette!("forest", "Forest", true, [0x0c1311, 0x101a17, 0x14201c, 0x1a2a25, 0x1f322c, 0x263d35, 0x243830, 0x355146, 0xdcece4, 0x9cb8ac, 0x668377, 0x3ecf8e, 0x052015, 0x6fdc8c, 0xe8c468, 0xf47c7c, 0x62c3e0, 0xb3a1f0]),
    palette!("orchid", "Orchid", true, [0x130e1b, 0x181222, 0x1e172b, 0x271e37, 0x2e2442, 0x382c50, 0x362a4c, 0x4c3c69, 0xeee7fa, 0xb4a6cf, 0x7d6f99, 0xc77dff, 0x1c0630, 0x66d9a6, 0xffc66d, 0xff6e9c, 0x79b8ff, 0xd8a6ff]),
    palette!("sand", "Sand", false, [0xeee7da, 0xf5f0e6, 0xfcf9f3, 0xf5f0e6, 0xfffdf9, 0xebe3d3, 0xe4dbc9, 0xcfc3ab, 0x2f2a22, 0x6c6353, 0x9c917d, 0xa8561f, 0xfffaf2, 0x4a7a32, 0x99660a, 0xb53a30, 0x2b66a3, 0x7b4f9e]),
    palette!("glacier", "Glacier", false, [0xe7eef5, 0xf1f6fa, 0xfdfeff, 0xf1f5f9, 0xffffff, 0xe3ecf4, 0xdbe5ee, 0xc2d1df, 0x142433, 0x4d6174, 0x8697a8, 0x0b7fa8, 0xffffff, 0x0f8a6b, 0xa86500, 0xc93a4a, 0x2563c9, 0x6d4fc2]),
    palette!("contrast-dark", "High contrast dark", true, [0x000000, 0x000000, 0x000000, 0x0d0d0d, 0x141414, 0x262626, 0x6a6a6a, 0x9a9a9a, 0xffffff, 0xe0e0e0, 0xb0b0b0, 0xffd60a, 0x000000, 0x32e875, 0xffb000, 0xff5c5c, 0x5cc8ff, 0xd9a6ff]),
    palette!("contrast-light", "High contrast light", false, [0xffffff, 0xffffff, 0xffffff, 0xffffff, 0xffffff, 0xe6e6e6, 0x6e6e6e, 0x3a3a3a, 0x000000, 0x1f1f1f, 0x4a4a4a, 0x0033cc, 0xffffff, 0x006b33, 0x7a4a00, 0xb00020, 0x0033cc, 0x5b189a]),
];

pub fn by_id(id: &str, system_dark: bool) -> Palette {
    let id = match id { "system" | "" => if system_dark { "dark" } else { "light" }, x => x };
    *PALETTES.iter().find(|p| p.id == id).unwrap_or(&PALETTES[0])
}

pub fn pal(ctx: &egui::Context) -> Palette {
    ctx.data(|d| d.get_temp(egui::Id::NULL)).unwrap_or(PALETTES[0])
}

pub fn alpha(c: Color32, a: u8) -> Color32 { Color32::from_rgba_unmultiplied(c.r(), c.g(), c.b(), a) }
/// Opaque blend of `top` over `base`.
pub fn mix(base: Color32, top: Color32, t: f32) -> Color32 {
    let f = |a: u8, b: u8| (a as f32 + (b as f32 - a as f32) * t).round() as u8;
    Color32::from_rgb(f(base.r(), top.r()), f(base.g(), top.g()), f(base.b(), top.b()))
}

pub fn method_color(p: &Palette, method: &str) -> Color32 {
    match method.to_ascii_uppercase().as_str() {
        "GET" => p.success,
        "POST" => p.warn,
        "PUT" => p.info,
        "PATCH" => p.violet,
        "DELETE" => p.error,
        "HEAD" => mix(p.success, p.info, 0.5),
        "OPTIONS" => mix(p.violet, p.error, 0.5),
        "HTTP" => p.info,
        "WS" => p.accent,
        "SIO" => mix(p.accent, p.violet, 0.6),
        "GQL" => mix(p.violet, p.error, 0.35),
        "GRPC" => mix(p.info, p.success, 0.35),
        "MQTT" => p.violet,
        "KAFKA" => mix(p.warn, p.text, 0.35),
        "MCP" => mix(p.success, p.warn, 0.45),
        "AI" => mix(p.accent, p.warn, 0.5),
        _ => p.dim,
    }
}

pub fn status_color(p: &Palette, status: u16) -> Color32 {
    match status { 100..=299 => p.success, 300..=399 => p.info, 400..=499 => p.warn, _ => p.error }
}

pub fn semibold(text: impl Into<String>) -> RichText { RichText::new(text).variation("wght", 600.0) }
pub fn mono(size: f32) -> FontId { FontId::new(size, FontFamily::Monospace) }
pub fn ui_font(size: f32) -> FontId { FontId::new(size, FontFamily::Proportional) }

pub fn install_fonts(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();
    let ui: &[&str] = &["/System/Library/Fonts/SFNS.ttf", "C:/Windows/Fonts/segoeui.ttf", "/usr/share/fonts/truetype/inter/Inter-Regular.ttf", "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf"];
    let code: &[&str] = &["/System/Library/Fonts/SFNSMono.ttf", "C:/Windows/Fonts/consola.ttf", "/usr/share/fonts/truetype/dejavu/DejaVuSansMono.ttf"];
    for (name, paths, family) in [("ui", ui, FontFamily::Proportional), ("code", code, FontFamily::Monospace)] {
        if let Some(bytes) = paths.iter().find_map(|p| std::fs::read(p).ok()) {
            fonts.font_data.insert(name.into(), FontData::from_owned(bytes).into());
            // Bundled fonts stay as glyph fallbacks.
            fonts.families.entry(family).or_default().insert(0, name.into());
        }
    }
    ctx.set_fonts(fonts);
}

pub fn apply(ctx: &egui::Context, p: Palette, editor_font: f32) {
    ctx.data_mut(|d| d.insert_temp(egui::Id::NULL, p));
    ctx.set_theme(if p.dark { egui::Theme::Dark } else { egui::Theme::Light });
    ctx.all_styles_mut(|s| {
        s.text_styles = [
            (TextStyle::Heading, ui_font(19.0)),
            (TextStyle::Body, ui_font(13.0)),
            (TextStyle::Button, ui_font(13.0)),
            (TextStyle::Small, ui_font(11.0)),
            (TextStyle::Monospace, mono(editor_font)),
        ].into();
        let sp = &mut s.spacing;
        sp.item_spacing = egui::vec2(GAP, 6.0);
        sp.button_padding = egui::vec2(10.0, 5.0);
        sp.interact_size = egui::vec2(32.0, ROW);
        sp.menu_margin = egui::Margin::same(6);
        sp.window_margin = egui::Margin::same(18);
        sp.icon_width = 16.0;
        sp.icon_width_inner = 9.0;
        sp.combo_height = 360.0;
        sp.scroll.floating = true;
        sp.scroll.bar_width = 8.0;
        sp.scroll.floating_width = 4.0;
        sp.tooltip_width = 420.0;
        s.interaction.selectable_labels = false;
        s.interaction.tooltip_delay = 0.35;
        s.animation_time = 0.08;

        let v = &mut s.visuals;
        v.dark_mode = p.dark;
        v.override_text_color = None;
        v.weak_text_color = Some(p.dim);
        v.panel_fill = p.bg;
        v.window_fill = p.raised;
        v.window_stroke = Stroke::new(1.0, p.border_strong);
        v.window_corner_radius = CornerRadius::same(12);
        v.menu_corner_radius = CornerRadius::same(10);
        let shadow = Color32::from_black_alpha(if p.dark { 110 } else { 36 });
        v.window_shadow = Shadow { offset: [0, 12], blur: 36, spread: 0, color: shadow };
        v.popup_shadow = Shadow { offset: [0, 6], blur: 18, spread: 0, color: shadow };
        v.extreme_bg_color = p.surface;
        v.text_edit_bg_color = Some(p.surface);
        v.faint_bg_color = mix(p.bg, p.text, 0.025);
        v.code.bg_color = p.surface;
        v.hyperlink_color = p.info;
        v.warn_fg_color = p.warn;
        v.error_fg_color = p.error;
        v.selection.bg_fill = alpha(p.accent, if p.dark { 80 } else { 55 });
        v.selection.stroke = Stroke::new(1.0, p.accent);
        v.text_cursor.stroke = Stroke::new(1.5, p.accent);
        v.indent_has_left_vline = false;
        let r = CornerRadius::same(RADIUS_SMALL);
        for (w, fill, border, fg) in [
            (&mut v.widgets.noninteractive, p.surface, p.border, p.text),
            (&mut v.widgets.inactive, p.surface, p.border_strong, p.text),
            (&mut v.widgets.hovered, p.hover, p.border_strong, p.text),
            (&mut v.widgets.active, p.hover, p.accent, p.text),
            (&mut v.widgets.open, p.hover, p.border_strong, p.text),
        ] {
            w.bg_fill = fill;
            w.weak_bg_fill = fill;
            w.bg_stroke = Stroke::new(1.0, border);
            w.fg_stroke = Stroke::new(1.0, fg);
            w.corner_radius = r;
            w.expansion = 0.0;
        }
    });
}
