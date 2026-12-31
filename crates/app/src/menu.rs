//! Native macOS menu bar. Other platforms use the in-app menu behind the logo.
//! No Edit items with system selectors: they would swallow copy and paste before egui sees them.
use crate::state::{Action, AppState, Background};
use muda::{Menu, MenuEvent, MenuItem, PredefinedMenuItem, Submenu, accelerator::Accelerator};

const ITEMS: &[(&str, &[(&str, &str, Option<Action>)])] = &[
    ("Packet", &[("Settings…", "super+Comma", Some(Action::Settings)), ("-", "", None), ("hide", "", None), ("-", "", None), ("Quit Packet", "super+KeyQ", Some(Action::Quit))]),
    ("File", &[("New Tab", "super+KeyT", Some(Action::NewTab)), ("New Collection", "", Some(Action::NewCollection)), ("New Environment", "", Some(Action::NewEnvironment)), ("-", "", None),
        ("Import…", "super+KeyO", Some(Action::Import)), ("Export…", "", Some(Action::Export)), ("-", "", None),
        ("Save", "super+KeyS", Some(Action::Save)), ("Save As…", "super+shift+KeyS", Some(Action::SaveAs)), ("-", "", None),
        ("Close Tab", "super+KeyW", Some(Action::CloseTab)), ("Force Close Tab", "super+alt+KeyW", Some(Action::ForceCloseTab))]),
    ("Request", &[("Send", "", Some(Action::Send)), ("Send and Download", "", Some(Action::SendAndDownload)), ("Cancel", "", Some(Action::Cancel)), ("Code Snippet…", "", Some(Action::CodeSnippet))]),
    ("View", &[("Search Everything", "super+KeyK", Some(Action::Palette)), ("Toggle Sidebar", "super+Backslash", Some(Action::ToggleSidebar)), ("Toggle Two-Pane View", "super+alt+KeyV", Some(Action::ToggleTwoPane)),
        ("Console", "super+alt+KeyC", Some(Action::ToggleConsole)), ("Find and Replace", "super+shift+KeyF", Some(Action::FindReplace)), ("-", "", None),
        ("Zoom In", "super+Equal", Some(Action::ZoomIn)), ("Zoom Out", "super+Minus", Some(Action::ZoomOut)), ("Actual Size", "super+Digit0", Some(Action::ZoomReset)), ("-", "", None), ("fullscreen", "", None)]),
    ("Window", &[("minimize", "", None), ("-", "", None), ("Back", "", Some(Action::Back)), ("Forward", "", Some(Action::Forward)), ("Next Tab", "", Some(Action::NextTab)), ("Previous Tab", "", Some(Action::PrevTab)), ("Reopen Closed Tab", "super+shift+KeyT", Some(Action::ReopenClosed))]),
    ("Help", &[("Keyboard Shortcuts", "", Some(Action::Shortcuts)), ("Cookie Manager", "", Some(Action::Cookies)), ("Trash", "", Some(Action::Trash))]),
];

/// Installs the menu; the result must be kept alive as long as the app runs.
pub fn install(bg: Background) -> muda::Result<Menu> {
    let bar = Menu::new();
    let mut actions = std::collections::HashMap::new();
    for (title, items) in ITEMS {
        let sub = Submenu::new(*title, true);
        for (label, key, action) in *items {
            match (*label, action) {
                ("-", _) => sub.append(&PredefinedMenuItem::separator())?,
                ("hide", _) => sub.append(&PredefinedMenuItem::hide(None))?,
                ("minimize", _) => sub.append(&PredefinedMenuItem::minimize(None))?,
                ("fullscreen", _) => sub.append(&PredefinedMenuItem::fullscreen(None))?,
                (_, Some(a)) => {
                    let item = MenuItem::new(*label, true, key.parse::<Accelerator>().ok());
                    actions.insert(item.id().clone(), *a);
                    sub.append(&item)?;
                }
                _ => {}
            }
        }
        bar.append(&sub)?;
    }
    MenuEvent::set_event_handler(Some(std::sync::Arc::new(move |e: MenuEvent| {
        if let Some(&a) = actions.get(&e.id) {
            bg.apply(move |app: &mut AppState| {
                // A modal dialog owns the input, as it does for keyboard shortcuts.
                if a == Action::Quit || (app.dialog.is_none() && app.confirm.is_none()) { app.actions.push(a); }
            });
        }
    })));
    bar.init_for_nsapp();
    Ok(bar)
}
