//! Every command reachable from menus, shortcuts and the command palette.
use super::*;
use crate::views::{dialogs::Dialog, palette};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Action {
    NewTab, NewCollection, NewEnvironment, CloseTab, ForceCloseTab, CloseOtherTabs, CloseAllTabs, ReopenClosed, DuplicateTab,
    NextTab, PrevTab, GoToTab(usize), LastTab, Back, Forward,
    FocusUrl, Save, SaveAll, MoveTabLeft, MoveTabRight, SaveAs, Send, SendAndDownload, Cancel,
    SearchSidebar, ToggleSidebar, ToggleTwoPane, ToggleConsole, ClearConsole, FindReplace, Palette,
    Import, Export, CodeSnippet, Cookies, Trash, Settings, Shortcuts, Globals,
    ZoomIn, ZoomOut, ZoomReset, Section(Section), Rename, Quit,
}

impl AppState {
    fn active_id(&self) -> Option<u64> { self.tabs.get(self.active).map(|t| t.id) }

    pub fn run_actions(&mut self, ctx: &egui::Context) {
        for a in std::mem::take(&mut self.actions) { self.perform(ctx, a); }
    }

    pub fn perform(&mut self, ctx: &egui::Context, a: Action) {
        use Action::*;
        let id = self.active_id();
        let n = self.tabs.len();
        match a {
            NewTab => { self.new_request(Request::default()); ctx.memory_mut(|m| m.request_focus(egui::Id::unique("url"))); }
            NewCollection => self.dialog = Some(Dialog::new_collection()),
            NewEnvironment => {
                let env = Environment::default();
                let eid = env.id.clone();
                self.ws.environments.push(env);
                self.save_environment(&eid);
                self.open_env(Some(&eid), true);
                self.section = super::Section::Environments;
            }
            CloseTab => if let Some(id) = id { self.close_tab(id, false) },
            ForceCloseTab => if let Some(id) = id { self.close_tab(id, true) },
            CloseOtherTabs => self.close_many(id, false),
            CloseAllTabs => self.close_many(None, false),
            ReopenClosed => self.reopen_closed(None),
            DuplicateTab => self.duplicate_tab(self.active),
            NextTab => if n > 0 { self.activate((self.active + 1) % n) },
            PrevTab => if n > 0 { self.activate((self.active + n - 1) % n) },
            GoToTab(i) => self.activate(i),
            LastTab => if n > 0 { self.activate(n - 1) },
            Back => self.navigate(true),
            Forward => self.navigate(false),
            FocusUrl => ctx.memory_mut(|m| m.request_focus(egui::Id::unique("url"))),
            Save => if id.is_some() && self.save_tab(self.active, None) { self.toasts.success("Saved") },
            SaveAll => self.save_all(),
            MoveTabLeft => self.move_tab(-1),
            MoveTabRight => self.move_tab(1),
            SaveAs => {
                if let Some(Tab { id, kind: TabKind::Request(r), .. }) = self.tabs.get(self.active) {
                    self.dialog = Some(Dialog::save_request(*id, &r.draft, r.collection.clone(), false));
                }
            }
            Send => if let Some(id) = id { self.send(id, false) },
            SendAndDownload => if let Some(id) = id { self.send(id, true) },
            Cancel => if let Some(id) = id { self.cancel_send(id) },
            SearchSidebar => { self.ui.sidebar_open = true; ctx.memory_mut(|m| m.request_focus(egui::Id::unique("sidebar-search"))); }
            ToggleSidebar => self.ui.sidebar_open = !self.ui.sidebar_open,
            ToggleTwoPane => { self.settings.two_pane = !self.settings.two_pane; self.settings_changed(); }
            ToggleConsole => {
                self.ui.console_open = !(self.ui.console_open && self.ui.bottom_tab == BottomTab::Console);
                self.ui.bottom_tab = BottomTab::Console;
            }
            ClearConsole => self.console.clear(),
            FindReplace => {
                self.ui.console_open = !(self.ui.console_open && self.ui.bottom_tab == BottomTab::Find);
                self.ui.bottom_tab = BottomTab::Find;
            }
            Palette => self.palette = if self.palette.is_some() { None } else { Some(palette::State::default()) },
            Import => self.dialog = Some(Dialog::import()),
            Export => self.dialog = Some(Dialog::export_current(self)),
            CodeSnippet => self.code_snippet(),
            Cookies => self.dialog = Some(Dialog::cookies()),
            Trash => self.dialog = Some(Dialog::trash(self)),
            Settings => self.dialog = Some(Dialog::settings(0)),
            Shortcuts => self.dialog = Some(Dialog::settings(2)),
            Globals => self.open_env(None, true),
            ZoomIn => { self.settings.zoom = (self.settings.zoom + 0.1).min(2.5); self.settings_changed(); }
            ZoomOut => { self.settings.zoom = (self.settings.zoom - 0.1).max(0.5); self.settings_changed(); }
            ZoomReset => { self.settings.zoom = 1.0; self.settings_changed(); }
            Section(s) => self.section = s,
            Rename => {
                if let Some(t) = self.tabs.get(self.active) { self.dialog = Some(Dialog::rename_tab(t.id, t.title())); }
            }
            Quit => ctx.send_viewport_cmd(egui::ViewportCommand::Close),
        }
    }
}
