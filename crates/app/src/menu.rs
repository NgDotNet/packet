//! Native macOS menu bar. Other platforms use the in-app menu behind the logo.
//! No Edit items with system selectors: they would swallow copy and paste before egui sees them.
use crate::{state::{Action, AppState, Background}, views::shortcuts::{self, Bindings}};
use muda::{Menu, MenuEvent, MenuItem, PredefinedMenuItem, Submenu, accelerator::Accelerator};
use parking_lot::Mutex;
use std::sync::Arc;

const ITEMS: &[(&str, &[(&str, &str, Option<Action>)])] = &[
    ("Packet", &[("Settings…", "super+Comma", Some(Action::Settings)), ("-", "", None), ("hide", "", None), ("-", "", None), ("Quit Packet", "super+KeyQ", Some(Action::Quit))]),
    ("File", &[("New Tab", "super+KeyT", Some(Action::NewTab)), ("New Collection", "", Some(Action::NewCollection)), ("New Environment", "", Some(Action::NewEnvironment)), ("-", "", None),
        ("Import…", "super+KeyO", Some(Action::Import)), ("Export…", "", Some(Action::Export)), ("-", "", None),
        ("Save", "super+KeyS", Some(Action::Save)), ("Save As…", "super+shift+KeyS", Some(Action::SaveAs)), ("Save All", "super+alt+KeyS", Some(Action::SaveAll)), ("-", "", None),
        ("Close Tab", "super+KeyW", Some(Action::CloseTab)), ("Force Close Tab", "super+alt+KeyW", Some(Action::ForceCloseTab))]),
    ("Request", &[("Send", "", Some(Action::Send)), ("Send and Download", "", Some(Action::SendAndDownload)), ("Cancel", "", Some(Action::Cancel)), ("Code Snippet…", "", Some(Action::CodeSnippet))]),
    ("View", &[("Search Everything", "super+KeyK", Some(Action::Palette)), ("Toggle Sidebar", "super+Backslash", Some(Action::ToggleSidebar)), ("Toggle Two-Pane View", "super+alt+KeyV", Some(Action::ToggleTwoPane)),
        ("Console", "super+alt+KeyC", Some(Action::ToggleConsole)), ("Find and Replace", "super+shift+KeyF", Some(Action::FindReplace)), ("-", "", None),
        ("Zoom In", "super+Equal", Some(Action::ZoomIn)), ("Zoom Out", "super+Minus", Some(Action::ZoomOut)), ("Actual Size", "super+Digit0", Some(Action::ZoomReset)), ("-", "", None), ("fullscreen", "", None)]),
    ("Window", &[("minimize", "", None), ("-", "", None), ("Back", "", Some(Action::Back)), ("Forward", "", Some(Action::Forward)), ("Next Tab", "", Some(Action::NextTab)), ("Previous Tab", "", Some(Action::PrevTab)), ("Reopen Closed Tab", "super+shift+KeyT", Some(Action::ReopenClosed)), ("Move Tab Left", "super+alt+ArrowLeft", Some(Action::MoveTabLeft)), ("Move Tab Right", "super+alt+ArrowRight", Some(Action::MoveTabRight))]),
    ("Help", &[("Keyboard Shortcuts", "", Some(Action::Shortcuts)), ("Cookie Manager", "", Some(Action::Cookies)), ("Trash", "", Some(Action::Trash))]),
];

/// The installed menu, kept alive as long as the app runs.
pub struct Installed { _bar: Menu, items: Vec<(Action, MenuItem, bool)>, shown: Option<(Bindings, bool)>, clicked: Arc<Mutex<Vec<Action>>> }

impl Installed {
    /// Shows the user's own keys. While a dialog is open the menu must not take any key, so that a
    /// new shortcut can be recorded.
    pub fn sync(&mut self, app: &mut AppState) {
        for a in std::mem::take(&mut *self.clicked.lock()) {
            // A modal dialog owns the input, as it does for keyboard shortcuts.
            if a == Action::Quit || (app.dialog.is_none() && app.confirm.is_none()) { app.actions.push(a); }
        }
        let quiet = app.dialog.is_some();
        if self.shown.as_ref().is_some_and(|(b, q)| *b == app.settings.keybindings && *q == quiet) { return; }
        for (action, item, keyed) in &self.items {
            // Items that never had a key in the menu are left to the window.
            if !keyed || *action == Action::Quit { continue; }
            let keys = (!quiet).then(|| shortcuts::binding(&app.settings.keybindings, *action)).flatten();
            let accelerator = keys.and_then(|k| shortcuts::accelerator(&k).parse::<Accelerator>().ok());
            if let Err(e) = item.set_accelerator(accelerator) { eprintln!("menu shortcut not updated: {e}"); }
        }
        self.shown = Some((app.settings.keybindings.clone(), quiet));
    }
}

pub fn install(bg: Background) -> muda::Result<Installed> {
    let mut list = vec![];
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
                    list.push((*a, item, !key.is_empty()));
                }
                _ => {}
            }
        }
        bar.append(&sub)?;
    }
    let clicked: Arc<Mutex<Vec<Action>>> = Default::default();
    let (queue, ctx) = (clicked.clone(), bg.ctx.clone());
    MenuEvent::set_event_handler(Some(Arc::new(move |e: MenuEvent| {
        if let Some(&a) = actions.get(&e.id) {
            queue.lock().push(a);
            ctx.request_repaint();
        }
    })));
    bar.init_for_nsapp();
    Ok(Installed { _bar: bar, items: list, shown: None, clicked })
}
