//! Codex integration. Codex has no hook that lets another program make its worktree, so wtm works
//! the other way round: `wtm codex <name>` makes the worktree and starts the Codex CLI in it, and
//! `wtm install codex` tells Codex (CLI and app alike) to get its worktree from wtm itself.
use anyhow::{ensure, Context, Result};
use crate::cow;
use std::path::{Path, PathBuf};

/// How a worktree for Codex is recorded, so the app and the cleanup can tell.
pub const CREATOR: &str = "codex";

/// The branch a new worktree gets, as the Codex app names its branches.
pub fn branch(name: &str) -> String {
    format!("codex/{name}")
}

/// The Codex program: `WTM_CODEX` if set (tests use a script), else `codex.exe`, `codex.cmd` or
/// `codex.bat` on PATH (npm installs the .cmd), including the PATH Windows has saved.
pub fn exe() -> Result<PathBuf> {
    if let Some(p) = std::env::var_os("WTM_CODEX").map(PathBuf::from) {
        anyhow::ensure!(p.is_file(), "WTM_CODEX names {}, which doesn't exist", p.display());
        return Ok(p);
    }
    let mut dirs = crate::git::split_path(&std::env::var("PATH").unwrap_or_default());
    for machine in [false, true] {
        dirs.extend(crate::git::split_path(&crate::git::saved_path(machine).unwrap_or_default()));
    }
    if let Some(a) = std::env::var_os("APPDATA") {
        dirs.push(PathBuf::from(a).join("npm"));
    }
    dirs.iter().flat_map(|d| ["codex.exe", "codex.cmd", "codex.bat"].map(|n| d.join(n))).find(|p| p.is_file())
        .context("Codex isn't installed, or isn't on PATH (npm install -g @openai/codex)")
}

/// Run Codex in `dir` with this console, and give its exit code. Ctrl+C goes to Codex; wtm
/// ignores it meanwhile, so it is still there to record the end of the session.
pub fn run(exe: &Path, dir: &Path, args: &[String]) -> Result<i32> {
    use windows_sys::Win32::System::Console::SetConsoleCtrlHandler;
    let mut c = std::process::Command::new(exe);
    c.args(args).current_dir(dir);
    let mut ch = c.spawn().with_context(|| format!("start {}", exe.display()))?;
    unsafe { SetConsoleCtrlHandler(None, 1) };
    let st = ch.wait();
    unsafe { SetConsoleCtrlHandler(None, 0) };
    Ok(st?.code().unwrap_or(1))
}

// ---- the Codex app, and Codex in general: instructions ----
//
// The Codex app makes its worktrees itself, with a full checkout, and offers no way to hand that
// to another program. Instead Codex is told, in its global AGENTS.md, to get a worktree from wtm
// itself, and the app is used in Local mode. Codex's sandbox must then be allowed to write there.

const BEGIN: &str = "<!-- wtm:begin: added by `wtm install codex`; `wtm uninstall codex` removes it -->";
const END: &str = "<!-- wtm:end -->";

/// Codex's own folder: `CODEX_HOME`, or `.codex` in the user's profile. `WTM_CODEX_HOME` wins (tests).
pub fn home() -> PathBuf {
    if let Some(p) = std::env::var_os("WTM_CODEX_HOME").or_else(|| std::env::var_os("CODEX_HOME")) {
        return PathBuf::from(p);
    }
    PathBuf::from(std::env::var_os("USERPROFILE").unwrap_or_default()).join(".codex")
}

/// The global instructions Codex reads: AGENTS.override.md if it has anything in it, else AGENTS.md.
pub fn instructions_path() -> PathBuf {
    let o = home().join("AGENTS.override.md");
    if std::fs::read_to_string(&o).is_ok_and(|s| !strip(&s).trim().is_empty()) { o } else { home().join("AGENTS.md") }
}

fn block(exe: &Path) -> String {
    let cmd = format!("& '{}' create --agent codex <task-name>", exe.display().to_string().replace('\'', "''"));
    format!("{BEGIN}
## Worktrees come from wtm

Before you change any file in a git repository, get a worktree of your own for the task. In the
repository, run (PowerShell; in cmd, leave out the `&`):

    {cmd}

where <task-name> is a short name for the task, such as `fix-login-timeout`. It prints the path of a
ready-built checkout on a new branch `codex/<task-name>`. Then do the whole task there: run every
command with that path as the working directory, and change only files under it. Don't make git
worktrees yourself, and don't change the checkout you started in.

- If it fails with \"Access is denied\" (os error 5), your sandbox blocked wtm: it has to reach its
  daemon and write in its own folder. wtm is fine; request approval to run the same command outside
  the sandbox (escalated permissions), and use the path it prints. Don't fall back to this checkout.
- If it fails otherwise (the repo isn't one wtm manages, or wtm isn't there), work as you normally would.
- To go on with a task later, run the same command with the same name: it gives the same path back.
- Questions that change no files need no worktree.
- Commit your work on the worktree's branch. wtm removes the worktree once it is merged or idle for
  a long time; uncommitted work is archived first.
{END}
")
}

/// The text without wtm's block.
fn strip(s: &str) -> String {
    let (Some(a), Some(b)) = (s.find(BEGIN), s.find(END)) else { return s.to_string() };
    if b < a {
        return s.to_string();
    }
    let before = s[..a].trim_end();
    let after = s[b + END.len()..].trim_start_matches(['\r', '\n']);
    match (before.is_empty(), after.is_empty()) {
        (true, _) => after.to_string(),
        (false, true) => format!("{before}\n"),
        (false, false) => format!("{before}\n\n{after}"),
    }
}

fn read(p: &Path) -> Result<String> {
    match std::fs::read_to_string(p) {
        Ok(s) => Ok(s.trim_start_matches('\u{feff}').to_string()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
        Err(e) => Err(e).with_context(|| format!("read {}", p.display())),
    }
}

/// Write, keeping the old file next to it once.
fn write(p: &Path, s: &str) -> Result<()> {
    std::fs::create_dir_all(p.parent().unwrap())?;
    if p.exists() {
        let mut b = p.as_os_str().to_owned();
        b.push(".wtm-backup");
        std::fs::copy(p, b)?;
    }
    crate::config::write_atomic(p, s.as_bytes())
}

/// Exists while the sandbox root in Codex's config is one wtm added; holds that root.
fn root_note() -> PathBuf {
    crate::config::home().join("codex-root-added")
}

fn roots(doc: &mut toml_edit::DocumentMut) -> Result<&mut toml_edit::Array> {
    let t = doc.entry("sandbox_workspace_write").or_insert(toml_edit::table()).as_table_mut()
        .context("sandbox_workspace_write in Codex's config.toml is not a table")?;
    t.entry("writable_roots").or_insert(toml_edit::value(toml_edit::Array::new())).as_array_mut()
        .context("sandbox_workspace_write.writable_roots in Codex's config.toml is not a list")
}

fn same(a: &str, b: &Path) -> bool {
    cow::path_key(Path::new(a)) == cow::path_key(b)
}

/// Tell Codex to make its worktrees with wtm, and let its sandbox write in the wtm root.
/// Says what it did, line by line. Running it again brings the instructions up to date.
pub fn install(exe: &Path, root: &Path) -> Result<Vec<String>> {
    ensure!(!root.as_os_str().is_empty(), "wtm isn't set up yet; run: wtm setup");
    let mut out = vec![];
    let p = instructions_path();
    let s = strip(&read(&p)?);
    let s = if s.trim().is_empty() { block(exe) } else { format!("{}\n\n{}", s.trim_end(), block(exe)) };
    write(&p, &s)?;
    out.push(format!("Codex is told to make its worktrees with wtm, in {}", p.display()));

    let c = home().join("config.toml");
    let text = read(&c)?;
    let mut doc: toml_edit::DocumentMut = text.parse().with_context(|| format!("{} is not valid TOML, so it was left alone", c.display()))?;
    if doc.contains_key("default_permissions") || doc.contains_key("permissions") {
        out.push(format!("{} uses permission profiles: give Codex write access to {} in yours", c.display(), root.display()));
        return Ok(out);
    }
    let r = root.to_string_lossy().into_owned();
    let list = roots(&mut doc)?;
    if list.iter().any(|v| v.as_str().is_some_and(|v| same(v, root))) {
        out.push(format!("Codex may already write in {}", root.display()));
    } else {
        list.push(r.as_str());
        write(&c, &doc.to_string())?;
        std::fs::create_dir_all(crate::config::home())?;
        std::fs::write(root_note(), &r)?;
        out.push(format!("Codex may write in {} now (sandbox_workspace_write.writable_roots in {})", root.display(), c.display()));
    }
    Ok(out)
}

pub fn uninstall() -> Result<Vec<String>> {
    let mut out = vec![];
    for p in [home().join("AGENTS.md"), home().join("AGENTS.override.md")] {
        let s = read(&p)?;
        if s.contains(BEGIN) {
            write(&p, &strip(&s))?;
            out.push(format!("Removed the instructions from {}", p.display()));
        }
    }
    if let Ok(r) = std::fs::read_to_string(root_note()) {
        let c = home().join("config.toml");
        let mut doc: toml_edit::DocumentMut = read(&c)?.parse().with_context(|| format!("{} is not valid TOML, so it was left alone", c.display()))?;
        if doc.get("sandbox_workspace_write").and_then(|t| t.get("writable_roots")).is_some() {
            let list = roots(&mut doc)?;
            list.retain(|v| !v.as_str().is_some_and(|v| same(v, Path::new(&r))));
            if list.is_empty() {
                let t = doc["sandbox_workspace_write"].as_table_mut().unwrap();
                t.remove("writable_roots");
                if t.is_empty() {
                    doc.remove("sandbox_workspace_write");
                }
            }
            write(&c, &doc.to_string())?;
            out.push(format!("Codex may no longer write in {r}"));
        }
        let _ = std::fs::remove_file(root_note());
    }
    Ok(out)
}

/// Whether the instructions are in place.
pub fn installed() -> bool {
    read(&instructions_path()).is_ok_and(|s| s.contains(BEGIN))
}
