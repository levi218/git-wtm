use anyhow::{bail, Context, Result};
use std::io::Write;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

pub const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// The folders in a PATH value, in order. Quotes around an entry are dropped.
pub(crate) fn split_path(s: &str) -> Vec<PathBuf> {
    s.split(';').map(|d| d.trim().trim_matches('"')).filter(|d| !d.is_empty()).map(PathBuf::from).collect()
}

/// The first `git.exe` in these folders. Windows starts only a real program for wtm, so a
/// `git.cmd` or a PowerShell alias, which a shell would run, doesn't count.
fn first_exe(dirs: &[PathBuf]) -> Option<PathBuf> {
    dirs.iter().map(|d| d.join("git.exe")).find(|p| p.is_file())
}

/// Things named git in these folders that a shell would run but wtm can't.
fn wrappers(dirs: &[PathBuf]) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = dirs.iter().flat_map(|d| ["git.cmd", "git.bat", "git.ps1"].map(|n| d.join(n))).filter(|p| p.is_file()).collect();
    v.dedup();
    v
}

/// A user's or the machine's PATH as Windows has it saved, with `%VARIABLES%` expanded.
pub(crate) fn saved_path(machine: bool) -> Option<String> {
    use windows_sys::Win32::Foundation::{ERROR_MORE_DATA, ERROR_SUCCESS};
    use windows_sys::Win32::System::Registry::*;
    let (root, key) = if machine {
        (HKEY_LOCAL_MACHINE, r"SYSTEM\CurrentControlSet\Control\Session Manager\Environment")
    } else {
        (HKEY_CURRENT_USER, "Environment")
    };
    let w = |s: &str| s.encode_utf16().chain(Some(0)).collect::<Vec<u16>>();
    let (key, name) = (w(key), w("Path"));
    let mut buf = vec![0u16; 4096];
    loop {
        let mut len = (buf.len() * 2) as u32;
        let r = unsafe {
            RegGetValueW(root, key.as_ptr(), name.as_ptr(), RRF_RT_REG_SZ | RRF_RT_REG_EXPAND_SZ, std::ptr::null_mut(), buf.as_mut_ptr().cast(), &mut len)
        };
        match r {
            ERROR_SUCCESS => {
                let n = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
                return Some(String::from_utf16_lossy(&buf[..n]));
            }
            ERROR_MORE_DATA if buf.len() < 1 << 20 => buf.resize(buf.len() * 4, 0),
            _ => return None,
        }
    }
}

/// Where git is looked for, best first: this process's PATH; the PATH saved in Windows, which
/// a program that runs for days (the daemon, the tray app) would otherwise only see after a
/// restart; and the folders Git for Windows installs to.
fn search_dirs() -> Vec<PathBuf> {
    let mut dirs = split_path(&std::env::var("PATH").unwrap_or_default());
    for machine in [false, true] {
        dirs.extend(split_path(&saved_path(machine).unwrap_or_default()));
    }
    for (var, sub) in [("ProgramW6432", r"Git\cmd"), ("ProgramFiles", r"Git\cmd"), ("ProgramFiles(x86)", r"Git\cmd"), ("LOCALAPPDATA", r"Programs\Git\cmd")] {
        if let Some(v) = std::env::var_os(var) {
            dirs.push(PathBuf::from(v).join(sub));
        }
    }
    dirs
}

/// The git.exe wtm runs. Once found it is kept for as long as it is there; until then each
/// call looks again, so installing git needs no restart.
pub fn git_exe() -> Result<PathBuf> {
    static FOUND: std::sync::Mutex<Option<PathBuf>> = std::sync::Mutex::new(None);
    let mut found = FOUND.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(p) = found.as_ref().filter(|p| p.is_file()) {
        return Ok(p.clone());
    }
    let dirs = search_dirs();
    *found = first_exe(&dirs);
    match (found.clone(), wrappers(&dirs).first()) {
        (Some(p), _) => Ok(p),
        (None, Some(w)) => bail!(
            "git.exe was not found, only {}. wtm can run only git.exe: add the folder that holds git.exe to PATH, or install Git for Windows (https://git-scm.com/download/win)",
            w.display()
        ),
        (None, None) => bail!(
            "git.exe was not found on PATH, in the PATH saved in Windows, or where Git for Windows installs. Install Git for Windows (https://git-scm.com/download/win), or add the folder that holds git.exe to PATH"
        ),
    }
}

/// A git command in `dir`. fsmonitor is off for wtm's own calls: otherwise each one would
/// start a watcher process that keeps the worktree folder open.
pub fn cmd(dir: &Path) -> Command {
    // Not found: "git" fails to start, and `raw` says why.
    let mut c = Command::new(git_exe().unwrap_or_else(|_| "git".into()));
    c.current_dir(dir)
        .args(["-c", "core.fsmonitor=false", "-c", "core.longpaths=true", "-c", "core.quotepath=false"])
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW | crate::queue::priority_flags());
    // Set when wtm is started from inside a git hook; they would point git at the wrong repo.
    for v in ["GIT_DIR", "GIT_WORK_TREE", "GIT_INDEX_FILE", "GIT_PREFIX", "GIT_COMMON_DIR"] {
        c.env_remove(v);
    }
    c
}

/// Runs a command once it is its turn; see queue.rs.
pub fn output(c: &mut Command) -> std::io::Result<std::process::Output> {
    let _turn = crate::queue::slot();
    c.output()
}

pub fn raw(dir: &Path, args: &[&str]) -> Result<Vec<u8>> {
    let o = output(cmd(dir).args(args)).map_err(|e| match git_exe() {
        Err(why) => why,
        Ok(p) => anyhow::Error::from(e).context(format!("could not start {}", p.display())),
    })?;
    if !o.status.success() {
        bail!("git {} failed in {}: {}", args.join(" "), dir.display(), String::from_utf8_lossy(&o.stderr).trim());
    }
    Ok(o.stdout)
}

pub fn run(dir: &Path, args: &[&str]) -> Result<String> {
    Ok(String::from_utf8_lossy(&raw(dir, args)?).trim().to_string())
}

pub fn ok(dir: &Path, args: &[&str]) -> bool {
    output(cmd(dir).args(args)).map(|o| o.status.success()).unwrap_or(false)
}

pub fn run_stdin(dir: &Path, args: &[&str], input: &[u8]) -> Result<()> {
    let _turn = crate::queue::slot();
    let mut ch = cmd(dir).args(args).stdin(Stdio::piped()).stderr(Stdio::piped()).stdout(Stdio::null()).spawn()?;
    ch.stdin.take().unwrap().write_all(input)?;
    let o = ch.wait_with_output()?;
    if !o.status.success() {
        bail!("git {} failed: {}", args.join(" "), String::from_utf8_lossy(&o.stderr).trim());
    }
    Ok(())
}

pub fn rev(dir: &Path, r: &str) -> Result<String> {
    run(dir, &["rev-parse", "--verify", "--quiet", "--end-of-options", &format!("{r}^{{commit}}")])
        .with_context(|| format!("no commit called '{r}'"))
}

/// The commit a branch name stands for. The remote copy wins for a base branch
/// because that is what Claude Code uses, and local main is often behind.
pub fn branch_tip(dir: &Path, branch: &str) -> Result<String> {
    rev(dir, &format!("refs/remotes/origin/{branch}"))
        .or_else(|_| rev(dir, &format!("refs/heads/{branch}")))
        .or_else(|_| rev(dir, branch))
}

pub fn main_branch(dir: &Path) -> Result<String> {
    if let Ok(s) = run(dir, &["symbolic-ref", "--short", "refs/remotes/origin/HEAD"]) {
        return Ok(s.trim_start_matches("origin/").to_string());
    }
    for b in ["main", "master"] {
        if ok(dir, &["rev-parse", "--verify", "--quiet", &format!("refs/heads/{b}")]) {
            return Ok(b.into());
        }
    }
    run(dir, &["symbolic-ref", "--short", "HEAD"]).context("cannot tell which branch is the main one")
}

pub fn git_dir(dir: &Path) -> Result<PathBuf> {
    Ok(crate::cow::clean(Path::new(&run(dir, &["rev-parse", "--path-format=absolute", "--git-dir"])?)))
}

pub fn common_dir(dir: &Path) -> Result<PathBuf> {
    Ok(crate::cow::clean(Path::new(&run(dir, &["rev-parse", "--path-format=absolute", "--git-common-dir"])?)))
}

/// Files plus changed lines between two commits.
pub fn diff_size(dir: &Path, a: &str, b: &str) -> Result<u64> {
    let s = run(dir, &["diff", "--shortstat", a, b])?;
    Ok(s.split(',').filter_map(|p| p.split_whitespace().next()?.parse::<u64>().ok()).sum())
}

pub fn is_dirty(dir: &Path) -> Result<bool> {
    Ok(!run(dir, &["status", "--porcelain", "--untracked-files=normal"])?.is_empty())
}

/// What decides the line endings of a checkout, besides the tracked .gitattributes.
pub fn eol_settings(dir: &Path) -> String {
    ["core.autocrlf", "core.eol", "core.attributesFile"].iter()
        .map(|k| format!("{k}={}\n", run(dir, &["config", "--get", k]).unwrap_or_default().to_lowercase())).collect()
}

/// Tracked files whose line endings differ from what a checkout would write now. Git calls them
/// unchanged, but they were written under other settings.
pub fn stale_eol(dir: &Path) -> Result<Vec<String>> {
    let get = |k: &str| run(dir, &["config", "--get", k]).unwrap_or_default().to_lowercase();
    let (auto, native) = (get("core.autocrlf") == "true", get("core.eol") == "crlf");
    let out = raw(dir, &["ls-files", "--eol", "-z"])?;
    Ok(out.split(|b| *b == 0).filter_map(|l| {
        let l = std::str::from_utf8(l).ok()?;
        let (info, file) = l.split_once('\t')?;
        let (eol, attr) = info.split_once("attr/")?;
        let mut eol = eol.split_whitespace();
        if eol.next() != Some("i/lf") || attr.contains("-text") {
            return None;
        }
        let crlf = attr.contains("eol=crlf") || !attr.contains("eol=lf") && (auto || native && attr.contains("text"));
        let has = eol.next()?;
        (has == if crlf { "w/lf" } else { "w/crlf" }).then(|| file.to_string())
    }).collect())
}

/// Lock files left in a git folder by a maintenance or gc run that died, or that came along when the
/// folder was copied. While one is there git skips its own cleanup, and packs pile up.
pub const CLEANUP_LOCKS: [&str; 2] = ["objects/maintenance.lock", "gc.pid"];

/// The cleanup locks in `git_dir` older than an hour, with their age in days.
pub fn stale_locks(git_dir: &Path) -> Vec<(String, u64)> {
    CLEANUP_LOCKS.iter().filter_map(|l| {
        let age = std::fs::metadata(git_dir.join(l)).ok()?.modified().ok()?.elapsed().ok()?.as_secs();
        (age >= 3600).then(|| (l.to_string(), age / 86400))
    }).collect()
}

/// What to say about `stale_locks`.
pub fn locks_text(git_dir: &Path, locks: &[(String, u64)]) -> String {
    let list: Vec<String> = locks.iter().map(|(l, d)| format!("{} ({})", git_dir.join(l.replace('/', "\\")).display(), if *d == 0 { "today".into() } else { format!("{d} days old") })).collect();
    format!("a stale lock keeps git from cleaning up its object store: {}. Delete it if no git command is running there", list.join(", "))
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct GitWorktree {
    pub path: PathBuf,
    pub head: String,
    pub branch: Option<String>,
}

/// The first entry is the main worktree.
pub fn worktrees(dir: &Path) -> Result<Vec<GitWorktree>> {
    let s = run(dir, &["worktree", "list", "--porcelain"])?;
    let mut v: Vec<GitWorktree> = vec![];
    for l in s.lines() {
        if let Some(p) = l.strip_prefix("worktree ") {
            v.push(GitWorktree { path: crate::cow::clean(Path::new(p)), head: String::new(), branch: None });
        } else if let (Some(h), Some(w)) = (l.strip_prefix("HEAD "), v.last_mut()) {
            w.head = h.into();
        } else if let (Some(b), Some(w)) = (l.strip_prefix("branch refs/heads/"), v.last_mut()) {
            w.branch = Some(b.into());
        }
    }
    Ok(v)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn path_values_are_split_like_windows_does() {
        assert_eq!(split_path(r#"C:\a;;"C:\b c";  C:\d ;"#), [r"C:\a", r"C:\b c", r"C:\d"].map(PathBuf::from));
    }

    #[test]
    fn only_git_exe_counts() {
        let t = tempfile::tempdir().unwrap();
        let (shim, real) = (t.path().join("shim"), t.path().join("real"));
        for d in [&shim, &real] {
            std::fs::create_dir_all(d).unwrap();
        }
        std::fs::write(shim.join("git.cmd"), "@echo off").unwrap();
        let dirs = [shim.clone(), real.clone()];
        assert_eq!(first_exe(&dirs), None);
        assert_eq!(wrappers(&dirs), [shim.join("git.cmd")]);
        std::fs::write(real.join("git.exe"), "").unwrap();
        assert_eq!(first_exe(&dirs), Some(real.join("git.exe")));
    }

    #[test]
    fn the_saved_path_can_be_read() {
        assert!(saved_path(true).is_some_and(|p| p.to_lowercase().contains("system32")));
    }
}
