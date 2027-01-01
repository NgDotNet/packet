//! A folder can arrive with git settings that run programs (`.git/config`, hooks). Nothing here runs
//! git on such a folder until the user has trusted exactly those settings.
use super::{LOCAL, command, mask, spawn};
use packet_core::store::{Store, write_atomic};
use sha2::{Digest, Sha256};
use std::{collections::{BTreeMap, HashMap}, path::{Path, PathBuf}, time::{Duration, Instant}};

/// Returned by every operation on a folder whose settings are not trusted.
#[derive(Debug)]
pub struct Untrusted { pub commands: Vec<String> }
impl std::fmt::Display for Untrusted {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "this folder's git settings would run programs on this computer, so git was not run. Open the Git page to decide")
    }
}
impl std::error::Error for Untrusted {}

const HOOKS: [&str; 24] = ["applypatch-msg", "pre-applypatch", "post-applypatch", "pre-commit", "pre-merge-commit", "prepare-commit-msg", "commit-msg", "post-commit", "pre-rebase", "post-checkout", "post-merge", "pre-push", "pre-receive", "update", "proc-receive", "post-receive", "post-update", "reference-transaction", "push-to-checkout", "pre-auto-gc", "post-rewrite", "sendemail-validate", "fsmonitor-watchman", "post-index-change"];

#[derive(Default)]
struct Found {
    /// What would run, in plain words.
    plain: Vec<String>,
    /// Exactly what was looked at; its hash is what the user trusts.
    exact: Vec<u8>,
    /// `core.hooksPath` from the user's own settings.
    own_hooks_path: Option<String>,
    nested: bool,
}
impl Found {
    fn add(&mut self, plain: String, exact: &[u8]) {
        self.plain.push(mask(&plain));
        self.exact.extend_from_slice(exact);
        self.exact.push(0);
    }
    fn hash(&self) -> String { hex::encode(Sha256::digest(&self.exact)) }
}

/// Git commands that only read; none of them runs anything named by the repository.
async fn read(d: &Path, args: &[&str]) -> anyhow::Result<Option<String>> {
    let out = spawn(command(Some(d), args), LOCAL, None, &mut |_| {}).await?;
    Ok(out.ok.then(|| String::from_utf8_lossy(&out.stdout).into_owned()))
}

const OFF: &str = if cfg!(windows) { "NUL" } else { "/dev/null" };

/// An address git can be given: a web or SSH address, or a local repository that did not arrive in
/// this folder (pushing to a local one runs its hooks).
fn harmless_url(url: &str, top: &Path) -> bool {
    let helper = url.split_once("::").is_some_and(|(head, _)| !head.is_empty() && head.chars().all(|c| c.is_ascii_alphanumeric() || "+.-".contains(c)));
    if url.is_empty() || url.starts_with('-') || helper || url.contains(char::is_control) { return false; }
    let local = match url.split_once("://") {
        Some((scheme, rest)) if matches!(scheme, "http" | "https" | "ssh" | "git") => return !rest.starts_with('-') && !rest.split('/').next().is_some_and(|a| a.contains("@-")),
        Some(("file", path)) => path,
        Some(_) => return false,
        // `host:path`
        None if !Path::new(url).is_absolute() && url.split('/').next().is_some_and(|h| h.contains(':')) => return true,
        None => url,
    };
    let path = Path::new(local);
    let canon = |p: &Path| p.canonicalize().unwrap_or_else(|_| p.to_owned());
    path.is_absolute() && !canon(path).starts_with(canon(top))
}

/// Keys of a repository's own config that name no program and no place to run one from. Anything
/// not listed is asked about: git gains new ways to run commands faster than a block list can follow.
fn harmless(section: &str, name: &str, var: &str, value: &str, top: &Path) -> bool {
    let one_of = |list: &str| list.split(' ').any(|v| v == var);
    match (section, name.is_empty()) {
        // Packet switches fsmonitor off for every command.
        ("core", true) => one_of("repositoryformatversion filemode logallrefupdates ignorecase precomposeunicode symlinks autocrlf safecrlf eol quotepath longpaths hidedotfiles sparsecheckout sparsecheckoutcone protectntfs protecthfs checkstat trustctime untrackedcache compression loosecompression bigfilethreshold commitgraph multipackindex splitindex preloadindex fscache abbrev whitespace commentchar fsmonitor") || var == "bare" && value == "false",
        ("extensions", true) => one_of("worktreeconfig partialclone objectformat compatobjectformat refstorage preciousobjects relativeworktrees"),
        ("remote", false) => matches!(var, "url" | "pushurl") && harmless_url(value, top) || one_of("fetch push tagopt prune prunetags mirror skipdefaultupdate skipfetchall promisor partialclonefilter followremotehead gh-resolved"),
        ("remote", true) => var == "pushdefault",
        ("branch", false) => one_of("remote merge rebase pushremote description vscode-merge-base github-pr-owner-number gk-merge-target"),
        ("branch", true) => one_of("autosetupmerge autosetuprebase sort"),
        ("submodule", false) => var == "url" && harmless_url(value, top) || one_of("active branch ignore fetchrecursesubmodules") || var == "update" && matches!(value, "checkout" | "merge" | "rebase" | "none"),
        ("submodule", true) => one_of("active recurse"),
        ("user" | "author" | "committer", true) => one_of("name email signingkey useconfigonly"),
        ("init", true) => var == "defaultbranch",
        ("pull", true) => one_of("rebase ff"),
        ("push", true) => one_of("default autosetupremote followtags"),
        ("fetch", true) => one_of("prune prunetags recursesubmodules fsckobjects parallel writecommitgraph"),
        ("merge", true) => one_of("ff conflictstyle renames renamelimit"),
        ("rebase", true) => one_of("autostash autosquash updaterefs"),
        ("rerere", true) => one_of("enabled autoupdate"),
        ("commit" | "tag", true) => one_of("gpgsign forcesignannotated sort"),
        ("gpg", true) => var == "format",
        ("gc", true) => one_of("auto autopacklimit autodetach worktreepruneexpire reflogexpire reflogexpireunreachable pruneexpire writecommitgraph"),
        ("maintenance", _) => one_of("auto strategy enabled schedule"),
        ("index", true) => one_of("version sparse threads skiphash"),
        ("pack", true) => one_of("window depth threads usebitmaps usesparse"),
        ("color", _) | ("status", true) | ("advice", true) => true,
        ("diff", true) => one_of("algorithm renames renamelimit noprefix mnemonicprefix ignoresubmodules colormoved indentheuristic context"),
        ("log", true) => one_of("decorate date abbrevcommit"),
        // git-lfs runs programs named by other `lfs.*` keys.
        ("lfs", true) => var == "repositoryformatversion",
        ("lfs", false) => one_of("access locksverify"),
        _ => false,
    }
}

/// `holder` is the folder whose `.git` this is; `top` its worktree.
fn describe(key: &str, value: &str, holder: &Path, common: &Path) -> Option<String> {
    let mut shown: String = value.chars().take(160).collect();
    if shown.len() < value.len() { shown.push('…'); }
    let (section, rest) = key.split_once('.')?;
    let (name, var) = rest.rsplit_once('.').map_or(("", rest), |(n, v)| (n, v));
    if harmless(section, name, var, value, holder) { return None; }
    let canon = |p: &Path| p.canonicalize().unwrap_or_else(|_| p.to_owned());
    // How a submodule says where its files are.
    if key == "core.worktree" && canon(&common.join(value)) == canon(holder) { return None; }
    let what = match (section, var) {
        ("core", "hookspath") => return Some(format!("Hooks are taken from the folder “{shown}”")),
        ("core", "worktree") => return Some(format!("Git works on the files in another folder, “{shown}”")),
        ("core", "sshcommand") => "when connecting over SSH",
        ("core", "askpass") => "when a password is needed",
        ("core", "pager") | ("pager", _) => "to show long output",
        ("core", "editor") | ("sequence", "editor") => "to edit messages",
        ("core", "gitproxy") => "to reach a server",
        ("core", "alternaterefscommand") => "when exchanging commits with a server",
        ("hook", "command") => return Some(format!("Hook “{name}” runs `{shown}`")),
        ("filter", "clean" | "smudge" | "process") => return Some(format!("File filter “{name}” runs `{shown}` when files are read, staged or checked out")),
        ("diff", "command" | "textconv" | "external") => "when showing differences",
        ("merge", "driver") => "when merging files",
        ("credential", "helper") => "to look up passwords",
        ("gpg", "program" | "defaultkeycommand") => "when signing or checking signatures",
        ("alias", _) => return Some(format!("Git shortcut “{var}” stands for `{shown}`")),
        ("interactive", "difffilter") => "when picking changes",
        ("trailer", "command" | "cmd") => "when writing commit messages",
        ("remote", "uploadpack" | "receivepack" | "vcs") => "when exchanging commits with a server",
        ("remote" | "submodule", "url" | "pushurl") => return Some(format!("The address “{shown}” of “{name}” is a program or a folder that came along")),
        ("url", "insteadof" | "pushinsteadof") => return Some(format!("Addresses starting “{shown}” are replaced by “{name}”")),
        ("include" | "includeif", "path") => return Some(format!("Extra git settings are read from “{shown}”")),
        _ => return Some(format!("Setting {key} = “{shown}” is not one Packet knows to be harmless")),
    };
    Some(format!("Setting {key} runs `{shown}` {what}"))
}

fn runnable(path: &Path) -> bool {
    let Ok(meta) = std::fs::metadata(path) else { return false };
    #[cfg(unix)]
    { meta.is_file() && std::os::unix::fs::PermissionsExt::mode(&meta.permissions()) & 0o111 != 0 }
    #[cfg(not(unix))]
    { meta.is_file() }
}

/// Settings and hooks of the repository around `d`, and of repositories nested in it.
async fn inspect(d: &Path, depth: usize, found: &mut Found) -> anyhow::Result<()> {
    let holder = std::path::absolute(d)?.ancestors().find(|a| a.join(".git").symlink_metadata().is_ok()).map(Path::to_owned);
    // Asked without the worktree: a repository marked bare still runs hooks on fetch.
    let Some(paths) = read(d, &["rev-parse", "--git-common-dir", "--git-path", "hooks"]).await? else {
        if holder.is_some() { found.add("The git settings of this folder cannot be read".into(), b"unreadable"); }
        return Ok(());
    };
    let mut lines = paths.lines().map(|l| d.join(l));
    let (Some(common), Some(hooks)) = (lines.next(), lines.next()) else { return Ok(()) };
    let holder = holder.unwrap_or_else(|| d.to_owned());
    let top = read(d, &["rev-parse", "--show-toplevel"]).await?.map_or_else(|| holder.clone(), |t| d.join(t.trim_end_matches(['\r', '\n'])));
    let Some(config) = read(d, &["config", "--list", "--show-scope", "--includes", "-z"]).await? else {
        found.add("The git settings of this folder cannot be read".into(), b"unreadable");
        return Ok(());
    };
    let mut own_hooks = false;
    let mut fields = config.split('\0');
    while let (Some(scope), Some(entry)) = (fields.next(), fields.next()) {
        let (key, value) = entry.split_once('\n').unwrap_or((entry, "true"));
        // The user's own global and system settings are theirs to answer for.
        if !matches!(scope, "local" | "worktree") {
            if key == "core.hookspath" && depth == 0 { found.own_hooks_path = Some(value.to_owned()); }
            continue;
        }
        own_hooks |= key == "core.hookspath";
        if let Some(plain) = describe(key, value, &holder, &common) { found.add(plain, entry.as_bytes()); }
    }
    let canon = |p: &Path| p.canonicalize().unwrap_or_else(|_| p.to_owned());
    if own_hooks || canon(&hooks).starts_with(canon(&top)) || canon(&hooks).starts_with(canon(&common)) {
        for name in HOOKS {
            let path = hooks.join(name);
            if !runnable(&path) { continue; }
            let mut exact = name.as_bytes().to_vec();
            exact.extend(std::fs::read(&path).unwrap_or_default());
            found.add(format!("Hook script “{name}” ({})", path.strip_prefix(&top).unwrap_or(&path).display()), &exact);
        }
    }
    // git status also works inside nested repositories, with their settings.
    if let Some(index) = read(d, &["ls-files", "--stage", "-z"]).await? {
        for path in index.split('\0').filter(|l| l.starts_with("160000 ")).filter_map(|l| l.split_once('\t').map(|x| x.1)) {
            found.nested = true;
            let nested = top.join(path);
            if !nested.join(".git").exists() { continue; }
            if depth >= 4 { found.add(format!("Repositories are nested too deeply to check ({path})"), path.as_bytes()); }
            else { Box::pin(inspect(&nested, depth + 1, found)).await?; }
        }
    }
    Ok(())
}

async fn look(d: &Path) -> Found {
    let mut found = Found::default();
    // Without a working git nothing can run.
    if let Err(e) = inspect(d, 0, &mut found).await
        && !e.to_string().starts_with("cannot run git")
    {
        found.add(format!("The git settings of this folder could not be checked: {e}"), b"failed");
    }
    found
}

/// Folders found to run nothing. One page refresh runs dozens of git commands, and starting the
/// programs that check each of them takes seconds on Windows.
static CLEAN: std::sync::LazyLock<parking_lot::Mutex<HashMap<PathBuf, (Instant, Vec<u8>)>>> = std::sync::LazyLock::new(Default::default);
/// Only the user's own git settings can change without changing the signature.
const REMEMBER: Duration = Duration::from_secs(10);

/// Everything in a plain repository that a clean verdict rests on. `None` for any other kind of folder:
/// those are looked at every time.
fn signature(d: &Path) -> Option<Vec<u8>> {
    let git = d.join(".git");
    if !git.symlink_metadata().ok()?.is_dir() || git.join("commondir").exists() { return None; }
    let mut h = Sha256::new();
    for name in ["config", "config.worktree"] {
        let data = std::fs::read(git.join(name)).unwrap_or_default();
        h.update((data.len() as u64).to_le_bytes());
        h.update(&data);
    }
    for name in HOOKS { h.update([u8::from(runnable(&git.join("hooks").join(name)))]); }
    // The index says which folders are nested repositories.
    if let Ok(m) = std::fs::metadata(git.join("index")) { h.update(format!("{:?} {}", m.modified().ok(), m.len())); }
    Some(h.finalize().to_vec())
}

fn record() -> PathBuf { Store::app_dir().join("git_trust.json") }
fn trusted() -> BTreeMap<String, String> { std::fs::read(record()).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default() }
fn folder(d: &Path) -> String { d.canonicalize().unwrap_or_else(|_| d.to_owned()).to_string_lossy().into_owned() }

/// What the folder's own git settings and hooks would run, in plain words. Runs none of it.
pub async fn local_commands(d: &Path) -> Vec<String> { look(d).await.plain }

/// Succeeds when there is nothing to run or the user trusted exactly what is there now.
pub async fn check_trust(d: &Path) -> Result<(), Untrusted> { gate(d).await.map(drop) }

/// Like [`check_trust`], and gives the setting to add to the command: a folder nobody was asked about
/// runs only the user's own hooks, even if one appears between this check and the command.
pub(super) async fn gate(d: &Path) -> Result<Option<String>, Untrusted> {
    let before = signature(d);
    let clean = |s: &Vec<u8>| CLEAN.lock().get(d).is_some_and(|(at, seen)| at.elapsed() < REMEMBER && seen == s);
    if before.as_ref().is_some_and(clean) { return Ok(Some(format!("core.hooksPath={OFF}"))); }
    let found = look(d).await;
    if found.plain.is_empty() && !found.nested && found.own_hooks_path.is_none() && let Some(s) = before && signature(d).as_ref() == Some(&s) {
        CLEAN.lock().insert(d.to_owned(), (Instant::now(), s));
    }
    if found.plain.is_empty() { return Ok(Some(format!("core.hooksPath={}", found.own_hooks_path.as_deref().unwrap_or(OFF)))); }
    if trusted().get(&folder(d)) == Some(&found.hash()) { return Ok(None); }
    Err(Untrusted { commands: found.plain })
}

/// Remembers the user's consent for the settings as they are now; `shown` is what they were shown,
/// so that a change made while they were reading is not accepted with it.
pub async fn trust(d: &Path, shown: &[String]) -> anyhow::Result<()> {
    let found = look(d).await;
    anyhow::ensure!(found.plain == shown, "the settings changed while you were looking at them; check them again");
    std::fs::create_dir_all(Store::app_dir())?;
    // Two running copies of Packet must not drop each other's answers. Released when the file closes.
    let guard = std::fs::OpenOptions::new().create(true).truncate(false).write(true).open(record().with_extension("lock"))?;
    guard.lock()?;
    let mut all = trusted();
    all.insert(folder(d), found.hash());
    write_atomic(&record(), &serde_json::to_vec_pretty(&all)?)
}
