use anyhow::{bail, Context, Result};
use std::io::Write;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

pub const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// A git command in `dir`. fsmonitor is off for wtm's own calls: otherwise each one would
/// start a watcher process that keeps the worktree folder open.
pub fn cmd(dir: &Path) -> Command {
    let mut c = Command::new("git");
    c.current_dir(dir)
        .args(["-c", "core.fsmonitor=false", "-c", "core.longpaths=true", "-c", "core.quotepath=false"])
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW);
    // Set when wtm is started from inside a git hook; they would point git at the wrong repo.
    for v in ["GIT_DIR", "GIT_WORK_TREE", "GIT_INDEX_FILE", "GIT_PREFIX", "GIT_COMMON_DIR"] {
        c.env_remove(v);
    }
    c
}

pub fn raw(dir: &Path, args: &[&str]) -> Result<Vec<u8>> {
    let o = cmd(dir).args(args).output().context("could not start git")?;
    if !o.status.success() {
        bail!("git {} failed in {}: {}", args.join(" "), dir.display(), String::from_utf8_lossy(&o.stderr).trim());
    }
    Ok(o.stdout)
}

pub fn run(dir: &Path, args: &[&str]) -> Result<String> {
    Ok(String::from_utf8_lossy(&raw(dir, args)?).trim().to_string())
}

pub fn ok(dir: &Path, args: &[&str]) -> bool {
    cmd(dir).args(args).output().map(|o| o.status.success()).unwrap_or(false)
}

pub fn run_stdin(dir: &Path, args: &[&str], input: &[u8]) -> Result<()> {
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
