//! Codex integration. Codex has no hook that lets another program make its worktree, so
//! `wtm codex <name>` does it the other way round: it makes the worktree, starts Codex in it, and
//! tells the daemon the session ended when Codex exits.
use anyhow::{Context, Result};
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

// ---- worktrees the Codex app makes ----

/// How a worktree the Codex app made, and wtm then filled, is recorded. The Codex app owns it:
/// wtm counts its space but never removes it by itself.
pub const APP_CREATOR: &str = "codex-app";

use crate::cow;
use crate::engine::Engine;
use crate::registry::Worktree;
use crate::{engine::slug, git};
use anyhow::{bail, ensure};

/// A name for it in wtm: the last two parts of its path, as the Codex app keeps one folder per task.
fn app_name(p: &Path) -> Result<String> {
    let mut parts: Vec<String> = p.components().rev().take(2).map(|c| c.as_os_str().to_string_lossy().into_owned()).collect();
    parts.reverse();
    let s = slug(&format!("codex-{}", parts.join("-")))?;
    Ok(s.chars().take(64).collect::<String>().trim_end_matches(['-', '.']).to_string())
}

impl Engine {
    /// Fill a worktree the Codex app just made with a clone of the closest base checkout, build
    /// output included, and keep what the app put in it. Its setup script runs this in the worktree.
    pub fn adopt_codex(&self, path: &Path) -> Result<Worktree> {
        let root = self.root()?;
        let p = cow::clean(path);
        let r = self.repo_for_path(&p)?.with_context(|| format!("{} isn't a worktree of a repo wtm manages", p.display()))?;
        if let Some(w) = self.reg().worktrees()?.into_iter().find(|w| w.state != "removed" && cow::path_key(&w.path) == cow::path_key(&p)) {
            return Ok(w);
        }
        let top = git::worktrees(&p)?.into_iter().map(|g| g.path).find(|g| cow::path_key(g) == cow::path_key(&p));
        ensure!(top.is_some() && cow::path_key(&p) != cow::path_key(&r.path), "{} isn't a linked worktree of {}", p.display(), r.name);
        // Cloning works only within one volume.
        ensure!(cow::volume_root(&p)? == cow::volume_root(&root)?,
            "{} isn't on the Dev Drive ({}), so it can't be a clone. In the Codex app, set Settings > Worktrees > Worktree root to a folder on it, such as {}",
            p.display(), cow::volume_root(&root)?.display(), cow::volume_root(&root)?.join("codex").display());
        let name = app_name(&p)?;
        let _busy = self.claim(format!("adopt:{}", cow::path_key(&p))).context("this worktree is being set up already")?;
        let mut t = crate::metrics::Timing::default();
        let res = self.adopt_timed(&r, &p, &name, &mut t);
        self.record("create", &r.name, &name, &t, res.as_ref().map(|_| "a worktree the Codex app made, filled from the base checkout").map_err(|e| e));
        res
    }

    fn adopt_timed(&self, r: &crate::registry::Repo, p: &Path, name: &str, t: &mut crate::metrics::Timing) -> Result<Worktree> {
        let head = git::rev(p, "HEAD")?;
        let branch = git::run(p, &["symbolic-ref", "-q", "--short", "HEAD"]).ok().filter(|b| !b.is_empty());
        let g = self.pick_golden(r, &head)?.with_context(|| format!("{} has no base checkout yet; run: wtm base add {} {}", r.name, r.name, r.main_branch))?;
        let s = self.settings(r, &g.path)?;
        let backend = self.backend()?;
        let tmp = r.dir.join("tmp").join(format!("codex-{}", self.now()));
        {
            let _read = self.golden_lock.read().unwrap();
            ensure!(g.path.exists(), "the base checkout of {} was just replaced; try again", g.branch);
            self.check_golden_eol(&g)?;
            self.check_golden(&g)?;
            cow::remove_tree(&tmp)?;
            cow::clone_tree(&g.path, &tmp, backend, &s.exclude)?;
        }
        t.lap("clone");
        // What the app put there and git doesn't have yet: changes it carried over and files from
        // .worktreeinclude, which git ignores. All of it comes back on top of the clone.
        let lock = self.git_lock(&r.id);
        let _l = lock.lock().unwrap();
        let stashed = !git::run(p, &["status", "--porcelain", "--ignored", "--untracked-files=all"])?.is_empty();
        if stashed {
            git::run(p, &["stash", "push", "--all", "--quiet", "-m", "wtm: what the Codex app put in a new worktree"])?;
        }
        let res = (|| -> Result<()> {
            for e in std::fs::read_dir(p)?.flatten() {
                if e.file_name() != ".git" {
                    let x = e.path();
                    if x.is_dir() { cow::remove_tree(&x)? } else { std::fs::remove_file(&x)? }
                }
            }
            for e in std::fs::read_dir(&tmp)?.flatten() {
                std::fs::rename(e.path(), p.join(e.file_name()))?;
            }
            cow::remove_tree(&tmp)?;
            t.lap("swap");
            std::fs::copy(git::git_dir(&g.path)?.join("index"), git::git_dir(p)?.join("index"))?;
            self.adapt(r, p, &r.dir.join("logs").join(format!("{name}.log")))?;
            git::run(p, &["update-ref", "--no-deref", "HEAD", &g.commit])?;
            match &branch {
                Some(b) => git::run(p, &["checkout", "--quiet", b, "--"])?,
                None => git::run(p, &["checkout", "--quiet", "--detach", &head])?,
            };
            t.lap("checkout");
            Ok(())
        })();
        if stashed {
            // The app's version wins over files the clone brought along at the same path.
            if let Ok(list) = git::raw(p, &["ls-tree", "-r", "-z", "--name-only", "stash@{0}^3"]) {
                for f in list.split(|b| *b == 0).filter(|f| !f.is_empty()) {
                    let _ = std::fs::remove_file(p.join(String::from_utf8_lossy(f).as_ref()));
                }
            }
            if let Err(e) = git::run(p, &["stash", "pop", "--quiet"]) {
                bail!("{}; what the Codex app put in it is kept in git's stash (git stash list)", e);
            }
            t.lap("restore");
        }
        res.with_context(|| format!("filling {} from the base checkout", p.display()))?;
        let id = self.reg().add_worktree(&r.id, name, p, branch.as_deref(), false, &head, APP_CREATOR, None, self.now())?;
        self.reg().set_state(id, "active")?;
        self.log("create", &format!("{}/{name}: the Codex app's worktree, filled from {}", r.name, g.branch));
        self.reg().worktree(id)?.context("worktree vanished")
    }
}
