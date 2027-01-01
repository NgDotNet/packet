#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]
//! Packet desktop GUI.
mod demo;
#[cfg(target_os = "macos")]
mod menu;
mod state;
#[cfg(test)]
mod shell_tests;
#[cfg(test)]
mod review2_tests;
#[cfg(test)]
mod tests;
mod theme;
mod views;
mod widgets;

use packet_core::store::{Store, Workspace};
use eframe::egui;
use state::AppState;
use std::time::{Duration, Instant};

struct App {
    state: AppState,
    shot: Option<demo::Shot>,
    saved_at: Instant,
    quitting: bool,
    #[cfg(target_os = "macos")]
    _menu: Option<menu::Installed>,
}

impl eframe::App for App {
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.state.drain();
        self.state.apply_theme(ctx);
        #[cfg(target_os = "macos")]
        if let Some(menu) = &mut self._menu { menu.sync(&mut self.state); }
        if self.shot.is_none() && self.saved_at.elapsed() > Duration::from_secs(3) {
            self.saved_at = Instant::now();
            self.state.save_ui_state();
        }
        // Request drafts are restored on the next start; other unsaved editors are not.
        if ctx.input(|i| i.viewport().close_requested()) && !self.quitting && self.shot.is_none()
            && !self.state.unsaved_editors().is_empty()
        {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            let flag = egui::Id::unique("quit-anyway");
            if ctx.data_mut(|d| d.remove_temp::<bool>(flag)).is_none() {
                self.state.confirm = Some(widgets::confirm::Confirm::new("Quit without saving?", "Some editors have unsaved changes that will not be kept.", "Quit", move |app| {
                    let ctx = app.bg.ctx.clone();
                    ctx.data_mut(|d| d.insert_temp(flag, true));
                    for t in &mut app.tabs {
                        match &mut t.kind {
                            state::TabKind::Env(e) => e.draft = e.saved.clone(),
                            state::TabKind::Container(c) => c.draft = c.saved.clone(),
                            state::TabKind::Request(r) if app.files.read_only || app.files.old_layout => match &r.saved { Some(s) => r.draft = s.clone(), None => r.draft = packet_core::Request { id: r.draft.id.clone(), name: r.draft.name.clone(), protocol: r.draft.protocol.clone(), method: r.draft.method.clone(), ..Default::default() } },
                            _ => {}
                        }
                    }
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }).danger());
            }
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        views::root(ui, &mut self.state);
        if let Some(shot) = &mut self.shot { shot.tick(ui.ctx()); }
    }

    fn on_exit(&mut self) {
        self.quitting = true;
        if self.shot.is_none() { self.state.save_ui_state(); }
        self.state.shutdown();
    }

    fn clear_color(&self, visuals: &egui::Visuals) -> [f32; 4] { visuals.panel_fill.to_normalized_gamma_f32() }
}

struct Args { screenshot: Option<std::path::PathBuf>, demo: String, theme: String, size: [f32; 2] }

fn args() -> Args {
    let mut a = Args { screenshot: None, demo: "response".into(), theme: "light".into(), size: [1360.0, 860.0] };
    let mut it = std::env::args().skip(1);
    while let Some(k) = it.next() {
        match k.as_str() {
            "--screenshot" => a.screenshot = it.next().map(Into::into),
            "--demo" => a.demo = it.next().unwrap_or(a.demo),
            "--theme" => a.theme = it.next().unwrap_or(a.theme),
            "--size" => if let Some((w, h)) = it.next().as_deref().and_then(|s| s.split_once('x')) && let (Ok(w), Ok(h)) = (w.parse(), h.parse()) { a.size = [w, h]; },
            _ => {}
        }
    }
    a
}

fn open_default() -> anyhow::Result<(Store, Workspace)> {
    let dir = Store::app_dir();
    let name = std::fs::read_to_string(dir.join("last_workspace")).ok().map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).unwrap_or_else(|| "default".into());
    // The name is a whole path for a folder outside the app directory.
    let (mut path, fallback) = (dir.join("workspaces").join(&name), dir.join("workspaces").join("default"));
    if std::path::Path::new(&name).is_absolute() && !path.is_dir() { path = fallback; }
    // An old workspace is only read here; the window asks before converting it.
    state::workspace::load(&path)
}

fn main() -> anyhow::Result<()> {
    let args = args();
    let runtime = tokio::runtime::Builder::new_multi_thread().enable_all().build()?;
    let handle = runtime.handle().clone();
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default().with_title("Packet").with_inner_size(args.size).with_min_inner_size([860.0, 560.0]).with_app_id("dev.packet.app")
            .with_icon(eframe::icon_data::from_png_bytes(include_bytes!("../assets/icon.png"))?),
        persist_window: args.screenshot.is_none(),
        ..Default::default()
    };
    let demo_dir = args.screenshot.as_ref().map(|_| std::env::temp_dir().join(format!("packet-demo-{}", packet_core::new_id())));
    let (store, ws, settings) = match &demo_dir {
        Some(dir) => {
            std::fs::create_dir_all(dir)?;
            let store = Store { root: dir.clone() };
            (store, demo::workspace(), packet_core::AppSettings { theme: args.theme.clone(), ..Default::default() })
        }
        None => {
            let (s, w) = open_default()?;
            (s, w, Store::load_settings())
        }
    };
    let result = eframe::run_native("Packet", options, Box::new(move |cc| {
        theme::install_fonts(&cc.egui_ctx);
        cc.egui_ctx.options_mut(|o| o.zoom_with_keyboard = false);
        let persist = args.screenshot.is_none();
        let mut state = AppState::new(store, ws, settings, handle, cc.egui_ctx.clone(), persist);
        state.apply_theme(&cc.egui_ctx);
        let shot = args.screenshot.map(|path| { demo::setup(&mut state, &args.demo); demo::Shot::new(path) });
        #[cfg(target_os = "macos")]
        let _menu = if persist {
            menu::install(state.bg.clone()).inspect_err(|e| eprintln!("menu bar not installed: {e}")).ok()
        } else {
            None
        };
        Ok(Box::new(App {
            state, shot, saved_at: Instant::now(), quitting: false,
            #[cfg(target_os = "macos")]
            _menu,
        }))
    }));
    runtime.shutdown_timeout(Duration::from_millis(300));
    if let Some(dir) = demo_dir { let _ = std::fs::remove_dir_all(dir); }
    result.map_err(|e| anyhow::anyhow!("{e}"))
}
