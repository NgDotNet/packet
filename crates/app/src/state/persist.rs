//! Window layout and open tabs, restored on the next start.
use super::*;
use std::collections::HashSet;

#[derive(Clone, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct UiState {
    pub sidebar_open: bool,
    pub console_open: bool,
    pub bottom_tab: BottomTab,
    pub expanded: HashSet<String>,
    pub shortcuts_enabled: bool,
    pub always_new_tab: bool,
    pub auto_close: bool,
    #[serde(skip)]
    pub console_window: bool,
    /// Last specification used to validate a response.
    pub spec_path: String,
    pub section: Section,
    pub tabs: Vec<SavedTab>,
    pub active: usize,
}
impl Default for UiState {
    fn default() -> Self { Self { sidebar_open: true, console_open: false, bottom_tab: BottomTab::Console, expanded: Default::default(), shortcuts_enabled: true, always_new_tab: false, auto_close: true, console_window: false, spec_path: String::new(), section: Section::Collections, tabs: vec![], active: 0 } }
}

#[derive(Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum SavedTab {
    Request { collection: Option<String>, draft: Box<Request>, saved: bool },
    Container { collection: String, folder: Option<String> },
    Env { env: Option<String> },
}

impl AppState {
    fn ui_path(&self) -> std::path::PathBuf { self.store.root.join("ui_state.json") }

    pub(super) fn restore(&mut self) {
        let Some(state) = std::fs::read(self.ui_path()).ok().and_then(|b| serde_json::from_slice::<UiState>(&b).ok()) else { return };
        for t in state.tabs.clone() {
            match t {
                SavedTab::Request { collection, draft, saved } => {
                    let original = collection.as_deref().filter(|_| saved).and_then(|c| match self.collection(c)?.find(&draft.id)? { Item::Request(r) => Some((**r).clone()), _ => None });
                    let mut tab = RequestTab::new(*draft);
                    tab.collection = collection.filter(|_| original.is_some() || !saved);
                    tab.saved = original;
                    self.push_tab(TabKind::Request(Box::new(tab)), false);
                }
                SavedTab::Container { collection, folder } => self.open_container(&collection, folder.as_deref(), true),
                SavedTab::Env { env } => self.open_env(env.as_deref(), true),
            }
        }
        self.active = state.active.min(self.tabs.len().saturating_sub(1));
        self.section = state.section;
        self.back.clear();
        self.ui = state;
    }

    fn snapshot(&self) -> UiState {
        let tabs = self.tabs.iter().filter_map(|t| match &t.kind {
            TabKind::Request(r) => Some(SavedTab::Request { collection: r.collection.clone(), draft: Box::new(r.draft.clone()), saved: r.saved.is_some() }),
            TabKind::Container(c) => Some(SavedTab::Container { collection: c.collection.clone(), folder: c.folder.clone() }),
            TabKind::Env(e) => Some(SavedTab::Env { env: e.env.clone() }),
            TabKind::Taken => None,
        }).collect();
        UiState { tabs, active: self.active, section: self.section, ..self.ui.clone() }
    }

    pub fn save_ui_state(&self) {
        if self.files.read_only { return; }
        let Ok(bytes) = serde_json::to_vec(&self.snapshot()) else { return };
        let path = self.ui_path();
        if std::fs::read(&path).is_ok_and(|old| old == bytes) { return; }
        let tmp = path.with_extension("tmp");
        if std::fs::write(&tmp, bytes).is_ok() { let _ = std::fs::rename(tmp, path); }
    }
}
