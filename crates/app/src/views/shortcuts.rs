//! Keyboard shortcuts. `COMMAND` is Cmd on macOS and Ctrl elsewhere.
use crate::state::{Action, AppState};
use eframe::egui::{self, Key, KeyboardShortcut, Modifiers};

const CMD: Modifiers = Modifiers::COMMAND;
const CMD_SHIFT: Modifiers = Modifiers { alt: false, ctrl: false, shift: true, mac_cmd: false, command: true };
const CMD_ALT: Modifiers = Modifiers { alt: true, ctrl: false, shift: false, mac_cmd: false, command: true };
const fn sc(m: Modifiers, k: Key) -> KeyboardShortcut { KeyboardShortcut::new(m, k) }

/// Ordered so that shortcuts with more modifiers are consumed first.
pub const SHORTCUTS: &[(Action, &str, KeyboardShortcut)] = &[
    (Action::SendAndDownload, "Send and download", sc(CMD_ALT, Key::Enter)),
    (Action::ForceCloseTab, "Force close tab", sc(CMD_ALT, Key::W)),
    (Action::ToggleTwoPane, "Toggle two-pane view", sc(CMD_ALT, Key::V)),
    (Action::ToggleConsole, "Show console", sc(CMD_ALT, Key::C)),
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

pub fn text(ctx: &egui::Context, a: Action) -> String {
    SHORTCUTS.iter().find(|s| s.0 == a).map(|s| ctx.format_shortcut(&s.2)).unwrap_or_default()
}

/// Runs before widgets so editors do not swallow global keys.
pub fn handle(ctx: &egui::Context, app: &mut AppState) {
    if !app.ui.shortcuts_enabled || app.confirm.is_some() || app.dialog.is_some() { return; }
    // A focused code editor keeps mod+F for its own find bar.
    let editing = ctx.memory(|m| m.focused()).is_some() && ctx.egui_wants_keyboard_input();
    let in_code = crate::widgets::code::has_focus(ctx);
    ctx.input_mut(|i| {
        for (a, _, s) in SHORTCUTS {
            if editing && *a == Action::SearchSidebar { continue; }
            // In a code editor mod+/ toggles comments.
            if in_code && *a == Action::Shortcuts { continue; }
            if i.consume_shortcut(s) { app.actions.push(*a); }
        }
    });
}
