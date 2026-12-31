//! Protocol settings. `base = Some(..)` shows an "inherit" choice per option; `None` edits the app defaults.
use crate::{theme::pal, widgets};
use packet_core::*;
use eframe::egui::{self, RichText, Ui};

fn row(ui: &mut Ui, label: &str, help: &str, add: impl FnOnce(&mut Ui)) {
    let p = pal(ui.ctx());
    ui.horizontal(|ui| {
        ui.vertical(|ui| {
            ui.set_width(300.0);
            ui.label(label);
            if !help.is_empty() { ui.add(egui::Label::new(RichText::new(help).size(11.0).color(p.faint)).wrap()); }
        });
        add(ui);
    });
    ui.add_space(3.0);
}

fn toggle(ui: &mut Ui, label: &str, help: &str, v: &mut Option<bool>, base: Option<Option<bool>>, default: bool, invert: bool) {
    row(ui, label, help, |ui| match base {
        None => {
            let mut on = v.unwrap_or(default) != invert;
            if ui.checkbox(&mut on, "").changed() { *v = Some(on != invert); }
        }
        Some(b) => {
            let word = |x: bool| if x != invert { "On" } else { "Off" };
            let shown = match v { None => format!("Inherit ({})", word(b.unwrap_or(default))), Some(x) => word(*x).into() };
            widgets::combo(label).width(130.0).selected_text(shown).show_ui(ui, |ui| {
                ui.selectable_value(v, None, "Inherit");
                ui.selectable_value(v, Some(!invert), "On");
                ui.selectable_value(v, Some(invert), "Off");
            });
        }
    });
}

fn number<T: egui::emath::Numeric>(ui: &mut Ui, label: &str, help: &str, v: &mut Option<T>, base: Option<Option<T>>, default: T, suffix: &str, scale: f64) {
    row(ui, label, help, |ui| {
        let inheriting = base.is_some() && v.is_none();
        if base.is_some() {
            let mut own = v.is_some();
            if ui.checkbox(&mut own, "Override").changed() { *v = own.then(|| base.flatten().unwrap_or(default)); }
        }
        let mut x = v.or(base.flatten()).unwrap_or(default).to_f64() / scale;
        if ui.add_enabled(!inheriting, egui::DragValue::new(&mut x).range(0.0..=1e9).suffix(suffix.to_string())).changed() { *v = Some(T::from_f64(x * scale)); }
    });
}

pub fn editor(ui: &mut Ui, s: &mut RequestSettings, base: Option<&RequestSettings>) {
    let b = |f: fn(&RequestSettings) -> Option<bool>| base.map(f);
    row(ui, "HTTP version", "", |ui| {
        let name = |v: Option<HttpVersion>| match v { None => "Inherit", Some(HttpVersion::Auto) => "Auto", Some(HttpVersion::Http1) => "HTTP/1.x", Some(HttpVersion::Http2) => "HTTP/2" };
        widgets::combo("http-version").width(130.0).selected_text(name(s.version.or(if base.is_none() { Some(HttpVersion::Auto) } else { None }))).show_ui(ui, |ui| {
            if base.is_some() { ui.selectable_value(&mut s.version, None, "Inherit"); }
            for v in [HttpVersion::Auto, HttpVersion::Http1, HttpVersion::Http2] { ui.selectable_value(&mut s.version, Some(v), name(Some(v))); }
        });
    });
    toggle(ui, "SSL certificate verification", "Reject invalid or self-signed certificates.", &mut s.verify_tls, b(|x| x.verify_tls), true, false);
    toggle(ui, "Follow redirects", "", &mut s.follow_redirects, b(|x| x.follow_redirects), true, false);
    toggle(ui, "Keep the original method on redirect", "", &mut s.keep_method_on_redirect, b(|x| x.keep_method_on_redirect), false, false);
    toggle(ui, "Keep Authorization across hosts", "", &mut s.keep_auth_on_redirect, b(|x| x.keep_auth_on_redirect), false, false);
    toggle(ui, "Remove Referer on redirect", "", &mut s.strip_referer_on_redirect, b(|x| x.strip_referer_on_redirect), false, false);
    number(ui, "Maximum redirects", "", &mut s.max_redirects, base.map(|x| x.max_redirects), 10, "", 1.0);
    toggle(ui, "Encode URL automatically", "Percent-encode path and query.", &mut s.encode_url, b(|x| x.encode_url), true, false);
    toggle(ui, "Cookie jar", "Send and store cookies.", &mut s.disable_cookies, b(|x| x.disable_cookies), false, true);
    toggle(ui, "Send a body with GET and HEAD", "", &mut s.send_body_always, b(|x| x.send_body_always), false, false);
    number(ui, "Timeout", "0 means no timeout.", &mut s.timeout_ms, base.map(|x| x.timeout_ms), 0, " ms", 1.0);
    number(ui, "Maximum response size", "0 means unlimited.", &mut s.max_response_bytes, base.map(|x| x.max_response_bytes), 50 << 20, " MB", (1 << 20) as f64);
    number(ui, "Maximum response header size", "Larger response heads are rejected.", &mut s.max_header_bytes, base.map(|x| x.max_header_bytes), 512 << 10, " KB", 1024.0);
    toggle(ui, "Strict HTTP parsing", "Off tolerates malformed response headers.", &mut s.strict_http, b(|x| x.strict_http), true, false);
    row(ui, "Disabled TLS versions", "", |ui| {
        let mut list = s.disabled_tls.clone().unwrap_or_default();
        let mut changed = false;
        for v in ["TLSv1", "TLSv1.1", "TLSv1.2", "TLSv1.3"] {
            let mut on = list.iter().any(|x| x == v);
            if ui.checkbox(&mut on, v).changed() { changed = true; if on { list.push(v.into()); } else { list.retain(|x| x != v); } }
        }
        if changed { s.disabled_tls = (!list.is_empty()).then_some(list); }
    });
    row(ui, "Cipher suites", "Comma separated; empty uses the defaults.", |ui| {
        let mut text = s.ciphers.clone().unwrap_or_default().join(",");
        if widgets::input(ui, &mut text, "Default", 320.0).changed() {
            s.ciphers = (!text.is_empty()).then(|| text.split(',').map(Into::into).collect());
        }
    });
}
