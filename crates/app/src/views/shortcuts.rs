//! Keyboard shortcuts. `COMMAND` is Cmd on macOS and Ctrl elsewhere. Users can change any of them;
//! the changes live in `settings.keybindings`.
use crate::state::{Action, AppState};
use eframe::egui::{self, Key, KeyboardShortcut, Modifiers};
use std::sync::Arc;

const CMD: Modifiers = Modifiers::COMMAND;
const CMD_SHIFT: Modifiers = Modifiers { alt: false, ctrl: false, shift: true, mac_cmd: false, command: true };
const CMD_ALT: Modifiers = Modifiers { alt: true, ctrl: false, shift: false, mac_cmd: false, command: true };
const fn sc(m: Modifiers, k: Key) -> KeyboardShortcut { KeyboardShortcut::new(m, k) }

pub type Bindings = indexmap::IndexMap<String, String>;

/// Default keys. Entries named "(alt)" are fixed second keys.
pub const SHORTCUTS: &[(Action, &str, KeyboardShortcut)] = &[
    (Action::SendAndDownload, "Send and download", sc(CMD_ALT, Key::Enter)),
    (Action::ForceCloseTab, "Force close tab", sc(CMD_ALT, Key::W)),
    (Action::ToggleTwoPane, "Toggle two-pane view", sc(CMD_ALT, Key::V)),
    (Action::ToggleConsole, "Show console", sc(CMD_ALT, Key::C)),
    (Action::SaveAll, "Save all", sc(CMD_ALT, Key::S)),
    (Action::MoveTabLeft, "Move tab left", sc(CMD_ALT, Key::ArrowLeft)),
    (Action::MoveTabRight, "Move tab right", sc(CMD_ALT, Key::ArrowRight)),
    (Action::ReopenClosed, "Reopen closed tab", sc(CMD_SHIFT, Key::T)),
    (Action::SaveAs, "Save as", sc(CMD_SHIFT, Key::S)),
    (Action::FindReplace, "Find and replace", sc(CMD_SHIFT, Key::F)),
    (Action::ClearConsole, "Clear console", sc(CMD_SHIFT, Key::K)),
    (Action::NextTab, "Next tab", sc(CMD_SHIFT, Key::CloseBracket)),
    (Action::PrevTab, "Previous tab", sc(CMD_SHIFT, Key::OpenBracket)),
    (Action::Section(crate::state::Section::Runner), "Runner", sc(CMD_SHIFT, Key::R)),
    (Action::PrevTab, "Previous tab (alt)", sc(Modifiers { shift: true, ..Modifiers::CTRL }, Key::Tab)),
    (Action::NextTab, "Next tab (alt)", sc(Modifiers::CTRL, Key::Tab)),
    (Action::Back, "Back", sc(CMD, Key::OpenBracket)),
    (Action::Forward, "Forward", sc(CMD, Key::CloseBracket)),
    (Action::NewTab, "New tab", sc(CMD, Key::T)),
    (Action::CloseTab, "Close tab", sc(CMD, Key::W)),
    (Action::FocusUrl, "Focus URL", sc(CMD, Key::L)),
    (Action::Save, "Save", sc(CMD, Key::S)),
    (Action::Send, "Send", sc(CMD, Key::Enter)),
    (Action::Palette, "Search everything", sc(CMD, Key::K)),
    (Action::Import, "Import", sc(CMD, Key::O)),
    (Action::Settings, "Settings", sc(CMD, Key::Comma)),
    (Action::Shortcuts, "Shortcut help", sc(CMD, Key::Slash)),
    (Action::SearchSidebar, "Search sidebar", sc(CMD, Key::F)),
    (Action::ToggleSidebar, "Toggle sidebar", sc(CMD, Key::Backslash)),
    (Action::Rename, "Rename", sc(CMD, Key::E)),
    (Action::ZoomIn, "Zoom in", sc(CMD, Key::Equals)),
    (Action::ZoomOut, "Zoom out", sc(CMD, Key::Minus)),
    (Action::ZoomReset, "Reset zoom", sc(CMD, Key::Num0)),
    (Action::GoToTab(0), "Tab 1", sc(CMD, Key::Num1)),
    (Action::GoToTab(1), "Tab 2", sc(CMD, Key::Num2)),
    (Action::GoToTab(2), "Tab 3", sc(CMD, Key::Num3)),
    (Action::GoToTab(3), "Tab 4", sc(CMD, Key::Num4)),
    (Action::GoToTab(4), "Tab 5", sc(CMD, Key::Num5)),
    (Action::GoToTab(5), "Tab 6", sc(CMD, Key::Num6)),
    (Action::GoToTab(6), "Tab 7", sc(CMD, Key::Num7)),
    (Action::GoToTab(7), "Tab 8", sc(CMD, Key::Num8)),
    (Action::LastTab, "Last tab", sc(CMD, Key::Num9)),
];

/// The name under which an action is stored in the settings.
pub fn name(a: Action) -> String { format!("{a:?}") }

pub fn default_of(a: Action) -> Option<KeyboardShortcut> { SHORTCUTS.iter().find(|s| s.0 == a && !s.1.ends_with("(alt)")).map(|s| s.2) }

/// `Cmd+Shift+K`: Cmd is the command key (Ctrl outside macOS), Ctrl the physical control key.
pub fn encode(s: &KeyboardShortcut) -> String {
    let m = s.modifiers;
    let mut out = String::new();
    if m.command || m.mac_cmd { out.push_str("Cmd+"); }
    if m.ctrl && (!m.command || m.mac_cmd) { out.push_str("Ctrl+"); }
    if m.alt { out.push_str("Alt+"); }
    if m.shift { out.push_str("Shift+"); }
    out.push_str(s.logical_key.name());
    out
}

pub fn parse(text: &str) -> Option<KeyboardShortcut> {
    let mut rest = text;
    let mut m = Modifiers::NONE;
    loop {
        if let Some(r) = rest.strip_prefix("Cmd+") { m.command = true; rest = r; }
        else if let Some(r) = rest.strip_prefix("Ctrl+") { m.ctrl = true; rest = r; }
        else if let Some(r) = rest.strip_prefix("Alt+") { m.alt = true; rest = r; }
        else if let Some(r) = rest.strip_prefix("Shift+") { m.shift = true; rest = r; }
        else { break; }
    }
    Some(sc(m, Key::from_name(rest)?))
}

/// The keys of an action; `None` when the user removed them.
pub fn binding(map: &Bindings, a: Action) -> Option<KeyboardShortcut> {
    match map.get(&name(a)) { Some(text) => parse(text), None => default_of(a) }
}

/// Every active shortcut, those with more modifiers first so that they are consumed first.
fn effective(map: &Bindings) -> Vec<(Action, KeyboardShortcut)> {
    let mut out: Vec<(Action, KeyboardShortcut)> = SHORTCUTS.iter()
        .filter_map(|(a, n, s)| if n.ends_with("(alt)") { Some((*a, *s)) } else { binding(map, *a).map(|s| (*a, s)) }).collect();
    let weight = |m: Modifiers| u8::from(m.shift) + u8::from(m.alt) + u8::from(m.ctrl) + u8::from(m.command);
    out.sort_by_key(|x| std::cmp::Reverse(weight(x.1.modifiers)));
    out
}

/// Two combinations that the same key press would trigger.
fn same(a: KeyboardShortcut, b: KeyboardShortcut, mac: bool) -> bool {
    let norm = |m: Modifiers| (m.command || m.mac_cmd || (!mac && m.ctrl), mac && m.ctrl, m.alt, m.shift);
    a.logical_key == b.logical_key && norm(a.modifiers) == norm(b.modifiers)
}

/// Keys the editor and the collection tree use themselves.
const BUILT_IN: &[(&str, &str)] = &[("Cmd+D", "duplicate in the editor and the tree"), ("Cmd+Shift+D", "duplicate line in the editor"), ("Cmd+G", "group in the collection tree"), ("Cmd+B", "format in the editor"), ("Cmd+Shift+ArrowUp", "move up in the collection tree"), ("Cmd+Shift+ArrowDown", "move down in the collection tree")];

fn reserved(mac: bool) -> &'static [&'static str] {
    if mac { &["Cmd+Q", "Cmd+H", "Cmd+Alt+H", "Cmd+M", "Cmd+Tab", "Cmd+Shift+Tab", "Cmd+Space", "Cmd+Alt+Space", "Cmd+Alt+Escape", "Cmd+Shift+3", "Cmd+Shift+4", "Cmd+Shift+5", "Cmd+C", "Cmd+V", "Cmd+X", "Cmd+A", "Cmd+Z", "Cmd+Shift+Z", "Ctrl+ArrowUp", "Ctrl+ArrowDown", "Ctrl+ArrowLeft", "Ctrl+ArrowRight"] }
    else { &["Alt+F4", "Alt+Tab", "Alt+Shift+Tab", "Alt+Space", "Alt+Escape", "Cmd+Escape", "Cmd+Alt+Delete", "Cmd+Shift+Escape", "Cmd+C", "Cmd+V", "Cmd+X", "Cmd+A", "Cmd+Z", "Cmd+Y", "Cmd+Shift+Z"] }
}

/// Why `s` cannot be the shortcut of `action`.
pub fn check(map: &Bindings, action: Action, s: KeyboardShortcut, mac: bool) -> Result<(), String> {
    let m = s.modifiers;
    if !(m.command || m.mac_cmd || m.ctrl || m.alt) { return Err("Add Cmd, Ctrl or Alt: a key on its own would get in the way of typing.".into()); }
    if reserved(mac).iter().filter_map(|t| parse(t)).any(|r| same(r, s, mac)) { return Err("The system or text editing already uses this combination.".into()); }
    if let Some((_, what)) = BUILT_IN.iter().find(|(t, _)| parse(t).is_some_and(|r| same(r, s, mac))) { return Err(format!("Already used to {what}.")); }
    let taken = SHORTCUTS.iter().filter(|(a, n, _)| *a != action || n.ends_with("(alt)"))
        .find(|(a, n, d)| if n.ends_with("(alt)") { *a != action && same(*d, s, mac) } else { binding(map, *a).is_some_and(|k| same(k, s, mac)) });
    match taken { Some((_, n, _)) => Err(format!("Already used by “{}”.", n.trim_end_matches(" (alt)"))), None => Ok(()) }
}

/// The name muda gives a key, for the macOS menu.
pub fn accelerator(s: &KeyboardShortcut) -> String {
    let m = s.modifiers;
    let mut out = String::new();
    if m.command || m.mac_cmd { out.push_str("super+"); }
    if m.ctrl && (!m.command || m.mac_cmd) { out.push_str("control+"); }
    if m.alt { out.push_str("alt+"); }
    if m.shift { out.push_str("shift+"); }
    let k = s.logical_key.name();
    let code = match s.logical_key {
        Key::OpenBracket => "BracketLeft".into(), Key::CloseBracket => "BracketRight".into(), Key::Equals => "Equal".into(),
        Key::ArrowUp => "ArrowUp".into(), Key::ArrowDown => "ArrowDown".into(), Key::ArrowLeft => "ArrowLeft".into(), Key::ArrowRight => "ArrowRight".into(),
        _ if k.len() == 1 && k.chars().all(|c| c.is_ascii_digit()) => format!("Digit{k}"),
        _ if k.len() == 1 && k.chars().all(|c| c.is_ascii_alphabetic()) => format!("Key{k}"),
        _ => k.to_string(),
    };
    out + &code
}

fn id() -> egui::Id { egui::Id::unique("keybindings") }

pub fn text(ctx: &egui::Context, a: Action) -> String {
    let map: Arc<Bindings> = ctx.data(|d| d.get_temp(id())).unwrap_or_default();
    binding(&map, a).map(|s| ctx.format_shortcut(&s)).unwrap_or_default()
}

/// "Label (keys)" for tooltips.
pub fn tip(ctx: &egui::Context, label: &str, a: Action) -> String {
    let keys = text(ctx, a);
    if keys.is_empty() { label.into() } else { format!("{label} ({keys})") }
}

/// Runs before widgets so editors do not swallow global keys.
pub fn handle(ctx: &egui::Context, app: &mut AppState) {
    ctx.data_mut(|d| d.insert_temp(id(), Arc::new(app.settings.keybindings.clone())));
    if !app.ui.shortcuts_enabled || app.confirm.is_some() || app.dialog.is_some() || app.files.ask_convert || (app.files.show_clash && !app.files.clashes.is_empty()) { return; }
    // A focused code editor keeps mod+F for its own find bar.
    let editing = ctx.memory(|m| m.focused()).is_some() && ctx.egui_wants_keyboard_input();
    let in_code = crate::widgets::code::has_focus(ctx);
    let list = effective(&app.settings.keybindings);
    ctx.input_mut(|i| {
        for (a, s) in &list {
            if editing && *a == Action::SearchSidebar { continue; }
            // In a code editor mod+/ toggles comments.
            if in_code && *a == Action::Shortcuts { continue; }
            if i.consume_shortcut(s) { app.actions.push(*a); }
        }
    });
}
