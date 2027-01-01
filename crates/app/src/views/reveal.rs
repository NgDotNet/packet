//! "Show in Finder" and "Open terminal here". Paths are passed as arguments or as the working
//! directory of the new process, never through a shell.
use crate::state::AppState;
use packet_core::Id;
use std::{path::{Path, PathBuf}, process::Command};

pub const REVEAL: &str = if cfg!(target_os = "macos") { "Show in Finder" } else if cfg!(windows) { "Show in Explorer" } else { "Show in file manager" };
pub const TERMINAL: &str = "Open terminal here";

/// Absolute, so that a name starting with a dash is never read as an option.
fn absolute(path: &Path) -> anyhow::Result<PathBuf> {
    let p = std::path::absolute(path)?;
    anyhow::ensure!(p.exists(), "{} does not exist", p.display());
    Ok(p)
}

pub fn reveal_command(path: &Path) -> anyhow::Result<Command> {
    let path = absolute(path)?;
    #[cfg(target_os = "macos")]
    let c = { let mut c = Command::new("open"); c.arg("-R").arg(&path); c };
    #[cfg(windows)]
    let c = {
        use std::os::windows::process::CommandExt;
        let mut c = Command::new("explorer");
        // Explorer reads its own quoting; a Windows path cannot contain a quote.
        let mut arg = std::ffi::OsString::from("/select,\"");
        arg.push(&path);
        arg.push("\"");
        c.raw_arg(arg);
        c
    };
    #[cfg(all(unix, not(target_os = "macos")))]
    let c = { let mut c = Command::new("xdg-open"); c.arg(if path.is_dir() { path.as_path() } else { path.parent().unwrap_or(&path) }); c };
    Ok(c)
}

/// The commands to try, in order.
pub fn terminal_commands(dir: &Path) -> anyhow::Result<Vec<Command>> {
    let dir = absolute(dir)?;
    anyhow::ensure!(dir.is_dir(), "{} is not a folder", dir.display());
    #[cfg(target_os = "macos")]
    let list = { let mut c = Command::new("open"); c.args(["-a", "Terminal"]).arg(&dir); vec![c] };
    #[cfg(windows)]
    let list = {
        use std::os::windows::process::CommandExt;
        const NEW_CONSOLE: u32 = 0x10;
        let mut c = Command::new("cmd");
        c.current_dir(&dir).creation_flags(NEW_CONSOLE);
        vec![c]
    };
    #[cfg(all(unix, not(target_os = "macos")))]
    let list = ["x-terminal-emulator", "gnome-terminal", "konsole", "xfce4-terminal", "xterm"].iter().map(|t| { let mut c = Command::new(t); c.current_dir(&dir); c }).collect();
    Ok(list)
}

fn start(commands: Vec<Command>) -> anyhow::Result<()> {
    let mut last = anyhow::anyhow!("nothing to start");
    for mut c in commands {
        match c.spawn() {
            // Reaped in the background so that no zombie stays behind.
            Ok(mut child) => { std::thread::spawn(move || child.wait()); return Ok(()); }
            Err(e) => last = anyhow::Error::new(e).context(format!("cannot start {}", c.get_program().to_string_lossy())),
        }
    }
    Err(last)
}

pub fn reveal(app: &mut AppState, path: PathBuf) {
    if !app.persist { return app.toasts.info("Not available in demo mode"); }
    app.bg.blocking(move || reveal_command(&path).and_then(|c| start(vec![c])), report);
}
pub fn terminal(app: &mut AppState, dir: PathBuf) {
    if !app.persist { return app.toasts.info("Not available in demo mode"); }
    app.bg.blocking(move || terminal_commands(&dir).and_then(start), report);
}
fn report(app: &mut AppState, r: anyhow::Result<()>) { if let Err(e) = r { app.toasts.error(format!("{e:#}")); } }

/// The file of a request, or the folder of a folder or collection.
pub fn locate(root: &Path, collection: &Id, item: Option<&Id>) -> Option<PathBuf> {
    let id_of = crate::state::workspace::file_id;
    let entries = |d: &Path| std::fs::read_dir(d).into_iter().flatten().flatten().map(|e| e.path()).collect::<Vec<_>>();
    let home = entries(&root.join("collections")).into_iter().find(|d| id_of(&d.join("collection.yaml")).as_ref() == Some(collection));
    let Some(home) = home else {
        // The old one-file layout.
        return Some(root.join("collections").join(format!("{collection}.json"))).filter(|p| p.is_file());
    };
    let Some(item) = item else { return Some(home) };
    let mut dirs = vec![home];
    while let Some(d) = dirs.pop() {
        for p in entries(&d) {
            if p.is_dir() {
                if id_of(&p.join("folder.yaml")).as_ref() == Some(item) { return Some(p); }
                dirs.push(p);
            } else if p.extension().is_some_and(|x| x == "yaml") && !p.ends_with("folder.yaml") && !p.ends_with("collection.yaml") && id_of(&p).as_ref() == Some(item) {
                return Some(p);
            }
        }
    }
    None
}
