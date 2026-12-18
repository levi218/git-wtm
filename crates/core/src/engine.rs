//! Worktree lifecycle. Everything that changes a worktree goes through here.
use crate::config::{home, write_atomic, Adapter, Config, RepoSettings};
use crate::cow::{self, Backend};
use crate::metrics::Timing;
use crate::registry::*;
use crate::{git, procs};
use anyhow::{anyhow, bail, ensure, Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Condvar, Mutex, RwLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// Present in the wtm root. If it's missing the drive isn't mounted, and nothing may be
/// treated as deleted.
pub const MARKER: &str = ".wtm-root";
/// In the golden's git admin folder: the line-ending settings it was checked out with.
const EOL_FILE: &str = "wtm-eol";
const RELOCATE: &str = include_str!("relocate.targets");

/// Crash here when WTM_FAILPOINT names this step (recovery tests).
pub fn failpoint(step: &str) {
    if std::env::var("WTM_FAILPOINT").is_ok_and(|s| s == step) {
        eprintln!("failpoint {step}");
        std::process::abort();
    }
}

pub struct Engine {
    cfg: Mutex<Config>,
    reg: Registry,
    clock: Box<dyn Fn() -> i64 + Send + Sync>,
    git_locks: Mutex<HashMap<String, Arc<Mutex<()>>>>,
    /// Read while cloning from a golden, written while deleting one.
    pub(crate) golden_lock: RwLock<()>,
    /// Goldens about to be deleted: making a spare of one stops.
    pub(crate) spare_stop: Mutex<std::collections::HashSet<i64>>,
    /// What is being worked on right now, e.g. "wt:12" or "golden:<repo>:main".
    busy: Mutex<HashSet<String>>,
    builds: (Mutex<usize>, Condvar),
    backend: Mutex<Option<(PathBuf, Backend)>>,
    /// Worktrees wtm didn't make, by path key: what they use, whether they have changes, and when
    /// that was measured. Walking one takes long, so the background loop does it, not `status`.
    pub(crate) stray_sizes: Mutex<HashMap<String, (cow::Usage, bool, i64)>>,
    /// What git and GitHub say about each worktree; see health.rs.
    pub(crate) health: Mutex<crate::health::Cache>,
    /// What takes the drive's space besides worktrees. Slow to measure, so the background loop does it.
    pub(crate) breakdown: Mutex<Option<crate::usage::Breakdown>>,
    /// What `status` asked git, kept briefly: the app asks for the status every few seconds.
    pub(crate) status_cache: Mutex<crate::gc::StatusCache>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CreateReq {
    pub repo: String,
    pub name: String,
    pub base: Option<String>,
    pub branch: Option<String>,
    pub creator: String,
    pub session: Option<String>,
    /// Return the worktree if it already exists instead of failing.
    pub reuse: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Removed {
    pub name: String,
    pub archived: Option<PathBuf>,
    pub stopped: Vec<procs::Proc>,
}

pub struct Busy<'a>(&'a Engine, String);
impl Drop for Busy<'_> {
    fn drop(&mut self) {
        self.0.busy.lock().unwrap().remove(&self.1);
    }
}
struct BuildSlot<'a>(&'a Engine);
impl Drop for BuildSlot<'_> {
    fn drop(&mut self) {
        *self.0.builds.0.lock().unwrap() -= 1;
        self.0.builds.1.notify_one();
    }
}

/// A folder-safe name: Claude sends slugs, but people type anything.
pub fn slug(name: &str) -> Result<String> {
    let s: String = name.chars().map(|c| if c.is_ascii_alphanumeric() || "-_.".contains(c) { c } else { '-' }).collect();
    let s = s.trim_matches(|c| c == '.' || c == '-').to_string();
    ensure!(!s.is_empty(), "'{name}' can't be used as a worktree name");
    ensure!(s.len() <= 64, "worktree names can be at most 64 characters");
    let stem = s.split('.').next().unwrap().to_lowercase();
    let dev = ["con", "prn", "aux", "nul"].contains(&stem.as_str())
        || (stem.len() == 4 && (stem.starts_with("com") || stem.starts_with("lpt")) && stem.ends_with(|c: char| c.is_ascii_digit()));
    ensure!(!dev, "'{name}' is a reserved name on Windows");
    Ok(s)
}

pub fn fnv(s: &str) -> u64 {
    s.bytes().fold(0xcbf29ce484222325, |h, b| (h ^ b as u64).wrapping_mul(0x100000001b3))
}

/// Run one shell command line. Output goes to a log file, whose tail is shown on failure.
pub fn shell(dir: &Path, line: &str, log: &Path) -> Result<()> {
    use std::io::Write;
    std::fs::create_dir_all(log.parent().unwrap())?;
    let f = std::fs::File::options().create(true).append(true).open(log)?;
    writeln!(&f, "\n> {line}")?;
    let st = Command::new("cmd")
        .raw_arg(format!("/d /s /c \"{line}\""))
        .current_dir(dir)
        .stdin(Stdio::null())
        .stdout(f.try_clone()?)
        .stderr(f)
        // Build servers would outlive the build and keep files in the worktree open.
        .env("MSBUILDDISABLENODEREUSE", "1")
        .env("DOTNET_CLI_USE_MSBUILD_SERVER", "0")
        // Claude Code sets this and a terminal doesn't. Always set it, so a build line behaves the
        // same whoever started the daemon: scripts in the repo are written as .\build.cmd
        .env("NoDefaultCurrentDirectoryInExePath", "1")
        .creation_flags(git::CREATE_NO_WINDOW | crate::queue::priority_flags())
        .status()?;
    if !st.success() {
        let s = String::from_utf8_lossy(&std::fs::read(log)?).into_owned();
        let mut tail: Vec<&str> = s.lines().rev().take(15).collect();
        tail.reverse();
        bail!("'{line}' failed in {} (log: {})\n{}", dir.display(), log.display(), tail.join("\n"));
    }
    Ok(())
}

impl Engine {
    pub fn open() -> Result<Engine> {
        // Tests move the clock by writing seconds into this file.
        let shift = std::env::var_os("WTM_TEST_CLOCK").map(PathBuf::from);
        Engine::with_clock(Box::new(move || {
            let off = shift.as_ref().and_then(|p| std::fs::read_to_string(p).ok()?.trim().parse::<i64>().ok()).unwrap_or(0);
            SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs() as i64 + off
        }))
    }
    pub fn with_clock(clock: Box<dyn Fn() -> i64 + Send + Sync>) -> Result<Engine> {
        let cfg = Config::load()?;
        cow::set_threads(cfg.clone_threads);
        crate::queue::set_limit(cfg.max_processes);
        Ok(Engine {
            cfg: Mutex::new(cfg),
            reg: Registry::open(&home().join("registry.db"))?,
            clock,
            git_locks: Default::default(),
            golden_lock: RwLock::new(()),
            spare_stop: Default::default(),
            busy: Default::default(),
            builds: (Mutex::new(0), Condvar::new()),
            backend: Mutex::new(None),
            stray_sizes: Default::default(),
            health: Default::default(),
            breakdown: Default::default(),
            status_cache: Default::default(),
        })
    }
    pub fn now(&self) -> i64 {
        (self.clock)()
    }
    pub fn config(&self) -> Config {
        self.cfg.lock().unwrap().clone()
    }
    pub fn set_config(&self, c: Config) -> Result<()> {
        c.save()?;
        cow::set_threads(c.clone_threads);
        crate::queue::set_limit(c.max_processes);
        *self.cfg.lock().unwrap() = c;
        Ok(())
    }
    pub fn reg(&self) -> &Registry {
        &self.reg
    }
    pub fn log(&self, action: &str, detail: &str) {
        let _ = self.reg.log(self.now(), action, detail);
    }
    pub fn claim(&self, key: impl Into<String>) -> Option<Busy<'_>> {
        let k = key.into();
        let mut b = self.busy.lock().unwrap();
        // Checked under the same lock as take_offline, so no work starts once the drive goes away.
        let new = !b.contains("offline") && b.insert(k.clone());
        drop(b);
        if new { Some(Busy(self, k)) } else { None }
    }
    /// Keep everyone off the drive, if nothing is going on right now.
    pub fn take_offline(&self) -> Result<Busy<'_>> {
        ensure!(!self.building(), "a build is running");
        let mut b = self.busy.lock().unwrap();
        ensure!(b.is_empty(), "wtm is busy; try again later");
        b.insert("offline".into());
        Ok(Busy(self, "offline".into()))
    }
    /// Compacting takes under a minute as a rule, so a new worktree waits for it instead of failing.
    pub fn wait_online(&self) {
        let t = std::time::Instant::now();
        while self.is_busy("offline") && t.elapsed() < std::time::Duration::from_secs(300) {
            std::thread::sleep(std::time::Duration::from_millis(200));
        }
    }
    pub fn is_busy(&self, key: &str) -> bool {
        self.busy.lock().unwrap().contains(key)
    }
    fn build_slot(&self) -> BuildSlot<'_> {
        let max = self.config().max_builds;
        let mut n = self.builds.1.wait_while(self.builds.0.lock().unwrap(), |n| *n >= max).unwrap();
        *n += 1;
        BuildSlot(self)
    }
    pub fn building(&self) -> bool {
        *self.builds.0.lock().unwrap() > 0
    }
    pub(crate) fn git_lock(&self, repo: &str) -> Arc<Mutex<()>> {
        self.git_locks.lock().unwrap().entry(repo.into()).or_default().clone()
    }

    /// The wtm root, checked to be mounted.
    pub fn root(&self) -> Result<PathBuf> {
        ensure!(!self.is_busy("offline"), "the Dev Drive is being compacted; try again in a minute");
        let r = self.config().root;
        ensure!(!r.as_os_str().is_empty(), "wtm isn't set up yet; run: wtm setup");
        ensure!(r.join(MARKER).exists(), "{} isn't available; is the Dev Drive mounted?", r.display());
        Ok(r)
    }
    pub fn backend(&self) -> Result<Backend> {
        let root = self.root()?;
        let mut cached = self.backend.lock().unwrap();
        if let Some((p, b)) = &*cached {
            if *p == root {
                return Ok(*b);
            }
        }
        let b = cow::probe(&root)?.with_context(|| format!("{} can't clone files; wtm needs a Dev Drive (ReFS)", root.display()))?;
        *cached = Some((root, b));
        Ok(b)
    }
    /// Point wtm at a folder on a volume that can clone.
    pub fn set_root(&self, root: &Path) -> Result<()> {
        let root = cow::clean(root);
        ensure!(self.reg.repos()?.is_empty() || self.config().root == root, "repos are already enrolled under {}", self.config().root.display());
        std::fs::create_dir_all(&root)?;
        ensure!(cow::probe(&root)?.is_some(), "{} can't clone files; wtm needs a Dev Drive (ReFS)", root.display());
        std::fs::write(root.join(MARKER), "wtm root. Do not delete: wtm uses this file to check the drive is mounted.\n")?;
        self.set_config(Config { root, ..self.config() })
    }

    // ---- repos ----

    pub fn find_repo(&self, key: &str) -> Result<Repo> {
        let p = Path::new(key);
        if p.is_absolute() {
            if let Some(r) = self.repo_for_path(p)? {
                return Ok(r);
            }
        }
        let mut v: Vec<_> = self.reg.repos()?.into_iter().filter(|r| r.name.eq_ignore_ascii_case(key) || r.id == key).collect();
        match v.len() {
            1 => Ok(v.remove(0)),
            0 => bail!("no enrolled repo matches '{key}'"),
            _ => bail!("several repos are called '{key}'; use the path"),
        }
    }

    /// The enrolled repo a folder belongs to: the main checkout, a worktree, or a subfolder of either.
    pub fn repo_for_path(&self, p: &Path) -> Result<Option<Repo>> {
        let all = self.reg.repos()?;
        if let Some(r) = all.iter().find(|r| cow::is_inside(p, &r.path) || cow::is_inside(p, &r.dir)) {
            return Ok(Some(r.clone()));
        }
        let Ok(c) = git::common_dir(p) else { return Ok(None) };
        Ok(all.into_iter().find(|r| git::common_dir(&r.path).is_ok_and(|x| cow::path_key(&x) == cow::path_key(&c))))
    }

    /// First commit hash plus remote URL, so moving the folder doesn't change it.
    pub fn repo_id(path: &Path) -> Result<String> {
        let roots = git::run(path, &["rev-list", "--max-parents=0", "HEAD"]).context("the repo has no commits yet")?;
        let first = roots.lines().next().context("the repo has no commits yet")?;
        let url = git::run(path, &["config", "--get", "remote.origin.url"]).unwrap_or_default();
        Ok(format!("{}-{:08x}", &first[..12], fnv(&url) as u32))
    }

    pub fn enroll(&self, path: &Path, settings: Option<RepoSettings>) -> Result<Repo> {
        let root = self.root()?;
        let trees = git::worktrees(path).with_context(|| format!("{} is not a git repo", path.display()))?;
        let path = trees[0].path.clone();
        ensure!(
            cow::volume_root(&path)? == cow::volume_root(&root)?,
            "{} is not on the wtm drive; run 'wtm setup {}' to copy it there", path.display(), path.display()
        );
        let id = Self::repo_id(&path)?;
        if let Some(r) = self.reg.repos()?.into_iter().find(|r| r.id == id) {
            ensure!(cow::path_key(&r.path) == cow::path_key(&path), "this repo is already enrolled from {}", r.path.display());
            return Ok(r);
        }
        let name = path.file_name().context("a repo can't be a drive root")?.to_string_lossy().to_string();
        let short: String = slug(&name)?.chars().take(20).collect();
        let dir = root.join(format!("{short}-{:06x}", fnv(&id) & 0xff_ffff));
        ensure!(!cow::is_inside(&path, &dir), "the repo can't be inside {}", dir.display());
        let mut settings = settings.unwrap_or_else(|| crate::inspect::detect(&path));
        if settings.quota_gb.is_none() {
            let s = crate::quota::sizes(&path, &settings.exclude)?;
            let free = crate::compact::real_space(&self.config())?.0;
            settings.quota_gb = Some(crate::quota::advise(self, free, s.tree_bytes, s.build_bytes, Some(&id))?.quota_gb);
        }
        let r = Repo { id, name, main_branch: git::main_branch(&path)?, path, dir, settings };
        for d in ["golden", "wt", "tmp", "trash"] {
            std::fs::create_dir_all(r.dir.join(d))?;
        }
        for (k, v) in self.git_settings() {
            git::run(&r.path, &["config", "--local", k, v])?;
        }
        self.reg.put_repo(&r)?;
        self.log("enroll", &format!("{} at {}", r.name, r.path.display()));
        Ok(r)
    }

    pub fn git_settings(&self) -> Vec<(&'static str, &'static str)> {
        let mut v = vec![("core.longpaths", "true"), ("core.checkStat", "minimal"), ("core.trustctime", "false"), ("core.untrackedCache", "true")];
        if self.config().fsmonitor {
            v.push(("core.fsmonitor", "true"));
        }
        v
    }

    /// Stop managing a repo. The main checkout stays; worktrees with changes are archived.
    pub fn remove_repo(&self, key: &str, caller: Option<u32>) -> Result<Vec<Removed>> {
        self.root()?;
        let r = self.find_repo(key)?;
        let mut out = vec![];
        for w in self.reg.worktrees()?.into_iter().filter(|w| w.repo == r.id) {
            out.push(self.remove(w.id, caller, "repo removed")?);
        }
        for g in self.reg.goldens(&r.id)? {
            self.delete_golden(&r, &g)?;
        }
        for d in ["golden", "spare", "wt", "tmp", "logs"] {
            cow::remove_tree(&r.dir.join(d))?;
        }
        // The trash stays until its retention runs out: it may hold the only copy of some work.
        self.reg.delete_repo(&r.id)?;
        self.log("repo-remove", &r.name);
        Ok(out)
    }

    // ---- goldens ----

    pub fn settings(&self, r: &Repo, tree: &Path) -> Result<RepoSettings> {
        r.settings.with_repo_file(tree)
    }

    /// Make the golden of a branch, or refresh it: the new version starts as a clone of the old one
    /// or of the main checkout, build output included, and is swapped in once it is complete. Build
    /// commands are optional, and one that fails only leaves a note.
    pub fn refresh_golden(&self, repo: &str, branch: &str) -> Result<Golden> {
        let r = self.find_repo(repo)?;
        self.root()?;
        let _busy = self.claim(format!("golden:{}:{branch}", r.id)).context("this base checkout is already being built")?;
        let commit = git::branch_tip(&r.path, branch)?;
        let old = self.reg.goldens(&r.id)?.into_iter().find(|g| g.branch == branch && g.state == "ready");
        let sound = |g: &Golden| g.path.exists() && self.check_golden(g).is_ok();
        let builds = !self.settings(&r, &r.path)?.build.is_empty();
        // Without a build the main checkout may hold newer output for the same commit.
        if let Some(g) = old.iter().find(|g| builds && g.commit == commit && sound(g)) {
            return Ok(g.clone());
        }
        // A golden that isn't clean is never cloned, not even into its own successor.
        let parent = match &old {
            Some(g) if sound(g) => Some(g.clone()),
            _ => self.pick_golden(&r, &commit)?.filter(sound),
        };
        // Nothing gets built, so take the newest output there is: what the main checkout holds, unless
        // that one is on something further away.
        let parent = match parent {
            Some(p) if !builds => {
                let far = |c: &str| git::diff_size(&r.path, c, &commit).unwrap_or(u64::MAX);
                Some(p).filter(|p| git::rev(&r.path, "HEAD").map_or(u64::MAX, |h| far(&h)) > far(&p.commit))
            }
            p => p,
        };
        let id = self.reg.add_golden(&r.id, branch, &commit, self.now(), |id| Ok(r.dir.join("golden").join(format!("{}.{id}", slug(branch)?))))?;
        let g = self.reg.goldens(&r.id)?.into_iter().find(|g| g.id == id).context("golden vanished")?;
        let t = Instant::now();
        let mut tm = Timing::default();
        let note = match self.build_golden(&r, &g, parent.as_ref()) {
            Ok(n) => n,
            Err(e) => {
                self.log("golden-failed", &format!("{} {branch}: {e:#}", r.name));
                self.record("golden", &r.name, branch, &tm, Err(&e));
                let _ = self.delete_golden(&r, &g);
                return Err(e.context(format!("making the base checkout of {branch}")));
            }
        };
        if let Some(n) = &note {
            self.log("golden-build-failed", &format!("{} {branch}: {n}", r.name));
        }
        self.reg.swap_golden(id)?;
        failpoint("golden-swapped");
        if let Some(g) = old {
            self.delete_golden(&r, &g)?;
        }
        self.log("golden", &format!("{} {branch} at {} in {} s", r.name, &commit[..10], t.elapsed().as_secs()));
        tm.lap(if parent.is_some() { "clone and build" } else { "copy and build" });
        let how = match (&note, parent.is_some()) {
            (Some(_), _) => format!("at {}; its build failed", &commit[..10]),
            (None, true) => format!("at {}, cloned from the previous base checkout", &commit[..10]),
            (None, false) => format!("at {}, from the main checkout", &commit[..10]),
        };
        self.record("golden", &r.name, branch, &tm, Ok(&how));
        Ok(Golden { state: "ready".into(), note, ..g })
    }

    fn build_golden(&self, r: &Repo, g: &Golden, parent: Option<&Golden>) -> Result<Option<String>> {
        let name = format!("golden-{}", g.id);
        let log = r.dir.join("logs").join(format!("{name}.log"));
        match parent {
            Some(p) => {
                self.clone_worktree(r, p, &g.path, &name, &[])?;
                self.adapt(r, &g.path, &log)?;
                git::run(&g.path, &["checkout", "--quiet", "--detach", &g.commit])?;
            }
            None => if let Err(e) = self.seed_golden(r, g, &name) {
                // Such as a file another program holds open. Start without any build output then.
                self.log("golden-seed", &format!("{}: couldn't take over the main checkout's build output: {e:#}", r.name));
                cow::remove_tree(&g.path)?;
                self.drop_git_worktree(r, &r.dir.join("tmp").join(&name));
                self.drop_git_worktree(r, &g.path);
                let l = self.git_lock(&r.id);
                let _g = l.lock().unwrap();
                git::run(&r.path, &["worktree", "add", "--quiet", "--detach", &g.path.to_string_lossy(), &g.commit])?;
            }
        }
        failpoint("golden-build");
        let s = self.settings(r, &g.path)?;
        let mut note = None;
        {
            let _slot = self.build_slot();
            for b in &s.build {
                if let Err(e) = shell(&g.path, b, &log) {
                    note = Some(format!("{e:#}"));
                    break;
                }
            }
        }
        let status = || git::run(&g.path, &["status", "--porcelain", "--untracked-files=normal"]);
        let dirty = status()?;
        if !dirty.is_empty() {
            let list = dirty.lines().take(10).collect::<Vec<_>>().join("\n");
            note.get_or_insert(format!("the build changes tracked files, or leaves files git doesn't ignore; they were put back:\n{list}"));
            git::run(&g.path, &["reset", "--quiet", "--hard"])?;
            git::run(&g.path, &["clean", "-ffdq"])?;
            ensure!(status()?.is_empty(), "the base checkout doesn't stay clean in git:\n{list}");
        }
        std::fs::write(git::git_dir(&g.path)?.join(EOL_FILE), git::eol_settings(&g.path))?;
        // Store fresh file stats in the index; every clone copies it.
        git::run(&g.path, &["update-index", "-q", "--refresh"])?;
        // The first clone after a build is several times slower than later ones, because Windows and
        // the virus scanner see every file for the first time. Have that behind us, not in front of
        // the first agent.
        // That clone is kept as the first spare, so the next worktree needs no clone at all.
        let warm = r.dir.join("tmp").join(format!("warm-{}", g.id));
        match self.backend().and_then(|b| cow::clone_tree(&g.path, &warm, b, &s.exclude)) {
            Ok(_) if self.config().spare_worktrees > 0 => {
                let to = self.spare_path(r, g.id, &s.exclude, 0);
                if let Err(e) = std::fs::create_dir_all(to.parent().unwrap()).and_then(|_| std::fs::rename(&warm, &to)) {
                    eprintln!("keep the warm-up clone: {e}");
                }
            }
            Ok(_) => {}
            Err(e) => eprintln!("warm-up clone: {e:#}"),
        }
        cow::remove_tree(&warm)?;
        Ok(note)
    }

    /// Start a golden from the main checkout: its files with their times, and all that git ignores.
    /// Uncommitted changes and untracked files stay behind.
    fn seed_golden(&self, r: &Repo, g: &Golden, admin: &str) -> Result<()> {
        let mut skip = self.settings(r, &r.path)?.exclude;
        skip.extend(cow::linked_worktrees(&r.path, &cow::walk_files(&r.path)).iter().map(|p| p.to_string_lossy().replace('\\', "/")));
        cow::clone_tree(&r.path, &g.path, self.backend()?, &skip)?;
        self.attach(r, &g.path, admin, &g.commit)?;
        // Build the index from the commit rather than copying the checkout's, which may hide local
        // edits (skip-worktree). Files that are the same keep their time, so nothing recompiles.
        git::run(&g.path, &["read-tree", &g.commit])?;
        git::ok(&g.path, &["update-index", "-q", "--refresh"]);
        for f in git::stale_eol(&g.path)? {
            std::fs::remove_file(g.path.join(f))?; // the reset writes it again
        }
        git::run(&g.path, &["reset", "--quiet", "--hard"])?;
        git::run(&g.path, &["clean", "-ffdq"])?;
        Ok(())
    }

    /// Only a golden that git sees as unchanged may be cloned: a stray file in it would turn up in
    /// every worktree and slip into a `git add .`
    pub fn check_golden(&self, g: &Golden) -> Result<()> {
        let dirty = git::run(&g.path, &["status", "--porcelain", "--untracked-files=normal"])?;
        ensure!(
            dirty.is_empty(),
            "the base checkout of {} has files that don't belong there; run 'wtm base refresh' to rebuild it:\n{}",
            g.branch, dirty.lines().take(10).collect::<Vec<_>>().join("\n")
        );
        self.check_golden_eol(g)
    }

    /// The cheap half of `check_golden`.
    pub fn check_golden_eol(&self, g: &Golden) -> Result<()> {
        let built = std::fs::read_to_string(git::git_dir(&g.path)?.join(EOL_FILE)).unwrap_or_default();
        ensure!(
            built == git::eol_settings(&g.path),
            "the line-ending settings changed since the base checkout of {} was built; run 'wtm base refresh' to rebuild it", g.branch
        );
        Ok(())
    }

    pub fn delete_golden(&self, r: &Repo, g: &Golden) -> Result<()> {
        // A spare being made from it stops within a file or so.
        self.spare_stop.lock().unwrap().insert(g.id);
        let res = self.delete_golden_now(r, g);
        self.spare_stop.lock().unwrap().remove(&g.id);
        res
    }

    fn delete_golden_now(&self, r: &Repo, g: &Golden) -> Result<()> {
        let t = Instant::now();
        while self.is_busy(&format!("spare:{}", g.id)) && t.elapsed() < Duration::from_secs(60) {
            std::thread::sleep(Duration::from_millis(50));
        }
        let _w = self.golden_lock.write().unwrap();
        if g.state == "ready" {
            self.reg.retire_golden(g.id)?;
        }
        self.drop_spares(r, g.id)?;
        let tmp = r.dir.join("tmp").join(format!("golden-{}", g.id));
        cow::remove_tree(&tmp)?;
        cow::remove_tree(&g.path)?;
        self.drop_git_worktree(r, &tmp);
        self.drop_git_worktree(r, &g.path);
        self.reg.drop_golden(g.id)
    }

    /// The golden with the smallest diff to `commit`.
    pub fn pick_golden(&self, r: &Repo, commit: &str) -> Result<Option<Golden>> {
        let mut best: Option<(u64, Golden)> = None;
        for g in self.reg.goldens(&r.id)?.into_iter().filter(|g| g.state == "ready" && g.path.exists()) {
            let d = git::diff_size(&r.path, &g.commit, commit)?;
            if best.as_ref().is_none_or(|b| d < b.0) {
                best = Some((d, g));
            }
        }
        Ok(best.map(|b| b.1))
    }

    // ---- create ----

    /// Make a folder full of files a worktree of the repo, without touching the files.
    fn attach(&self, r: &Repo, dest: &Path, admin: &str, commit: &str) -> Result<()> {
        let lock = self.git_lock(&r.id);
        let _l = lock.lock().unwrap();
        let tmp = r.dir.join("tmp").join(admin);
        cow::remove_tree(&tmp)?;
        git::run(&r.path, &["worktree", "add", "--quiet", "--no-checkout", "--detach", &tmp.to_string_lossy(), commit])?;
        failpoint("registered");
        std::fs::rename(tmp.join(".git"), dest.join(".git"))?;
        failpoint("git-moved");
        git::run(&r.path, &["worktree", "repair", &dest.to_string_lossy()])?;
        cow::remove_tree(&tmp)
    }

    /// Clone a golden to `dest` and register it with git, at the golden's own commit.
    /// True when a spare was taken instead of cloning.
    fn clone_worktree(&self, r: &Repo, g: &Golden, dest: &Path, admin: &str, exclude: &[String]) -> Result<bool> {
        let backend = self.backend()?;
        let _read = self.golden_lock.read().unwrap();
        ensure!(g.path.exists(), "the base checkout of {} was just replaced; try again", g.branch);
        // A spare was checked when it was made, so only what can change since is checked again.
        self.check_golden_eol(g)?;
        let spare = self.take_spare(r, g.id, exclude, dest);
        if !spare {
            self.check_golden(g)?;
            cow::clone_tree(&g.path, dest, backend, exclude)?;
        }
        failpoint("cloned");
        self.attach(r, dest, admin, &g.commit)?;
        // The golden's index carries the file stats, so git status need not hash every file.
        std::fs::copy(git::git_dir(&g.path)?.join("index"), git::git_dir(dest)?.join("index"))?;
        // An excluded folder can still hold tracked files; write those out normally.
        if !exclude.is_empty() {
            let all = git::raw(dest, &["ls-files", "-z"])?;
            let mut missing = vec![];
            for f in all.split_inclusive(|b| *b == 0) {
                let s = String::from_utf8_lossy(&f[..f.len() - 1]);
                if Path::new(s.as_ref()).ancestors().any(|a| cow::excluded(a, exclude)) {
                    missing.extend_from_slice(f);
                }
            }
            if !missing.is_empty() {
                git::run_stdin(dest, &["checkout-index", "-f", "-u", "-z", "--stdin"], &missing)?;
            }
        }
        Ok(spare)
    }

    /// Make a cloned build tree valid at its new path. Must run while the files still match the
    /// golden: it tells MSBuild that the path change alone is no reason to recompile.
    pub(crate) fn adapt(&self, r: &Repo, tree: &Path, log: &Path) -> Result<()> {
        let s = self.settings(r, tree)?;
        if s.adapter != Adapter::Dotnet {
            return Ok(());
        }
        let t = home().join("relocate.targets");
        if std::fs::read_to_string(&t).ok().as_deref() != Some(RELOCATE) {
            write_atomic(&t, RELOCATE.as_bytes())?;
        }
        // MSBuild treats this file as a compile input, so it must look older than any output.
        std::fs::File::options().write(true).open(&t)?.set_modified(UNIX_EPOCH + Duration::from_secs(978_307_200))?;
        let _slot = self.build_slot();
        for b in &s.build {
            let line = if b.starts_with("dotnet restore") { b.clone() } else if b.starts_with("dotnet build") {
                format!("{b} \"-p:CustomAfterMicrosoftCommonTargets={}\"", t.display())
            } else { continue };
            // Only saves time. Without it the next build there compiles more.
            if let Err(e) = shell(tree, &line, log) {
                self.log("adapt-failed", &format!("{}: {e:#}", tree.display()));
                break;
            }
        }
        Ok(())
    }

    pub fn create(&self, q: CreateReq) -> Result<Worktree> {
        self.root()?;
        let mut t = Timing::default();
        let r = self.find_repo(&q.repo)?;
        let name = slug(&q.name)?;
        let _busy = self.claim(format!("create:{}:{}", r.id, name.to_lowercase())).with_context(|| format!("'{name}' is being created right now"))?;
        if let Some(w) = self.reg.worktrees()?.into_iter().find(|w| w.repo == r.id && w.name.eq_ignore_ascii_case(&name)) {
            if q.reuse && w.state == "active" && w.path.exists() {
                self.reg.set_session(w.id, q.session.as_deref(), None)?;
                self.reg.touch(w.id, self.now())?;
                return self.reg.worktree(w.id)?.context("worktree vanished");
            }
            bail!("a worktree called '{name}' already exists ({})", w.state);
        }
        // An existing branch is checked out as it is; a new one starts at the base.
        let existing = q.branch.as_deref().is_some_and(|b| git::ok(&r.path, &["show-ref", "--verify", "--quiet", &format!("refs/heads/{b}")]));
        let base = match (&q.base, &q.branch) {
            (Some(_), Some(b)) if existing => bail!("branch '{b}' already exists, so a base can't be given"),
            (Some(b), _) => git::rev(&r.path, b)?,
            (None, Some(b)) if existing => git::rev(&r.path, &format!("refs/heads/{b}"))?,
            _ => git::branch_tip(&r.path, &r.main_branch)?,
        };
        if let Some(b) = &q.branch {
            ensure!(git::ok(&r.path, &["check-ref-format", "--branch", b]), "'{b}' is not a valid branch name");
            if let Some(w) = git::worktrees(&r.path)?.into_iter().find(|w| w.branch.as_ref() == Some(b)) {
                bail!("branch '{b}' is already checked out in {}", w.path.display());
            }
        }
        let g = self.pick_golden(&r, &base)?.with_context(|| format!("{} has no base checkout yet; run: wtm base add {} {}", r.name, r.name, r.main_branch))?;
        let dest = r.dir.join("wt").join(&name);
        ensure!(!dest.exists(), "{} already exists but isn't registered", dest.display());
        let id = self.reg.add_worktree(&r.id, &name, &dest, q.branch.as_deref(), q.branch.is_some() && !existing, &base, &q.creator, q.session.as_deref(), self.now())?;
        t.lap("prepare");
        let spare = match self.fill_worktree(&r, &g, &dest, id, q.branch.as_deref(), existing, &base, &mut t) {
            Ok(s) => s,
            Err(e) => {
                self.log("create-failed", &format!("{}/{name}: {e:#}", r.name));
                self.record("create", &r.name, &name, &t, Err(&e));
                let _ = self.discard(id);
                return Err(e.context(format!("creating worktree '{name}'")));
            }
        };
        self.reg.set_state(id, "active")?;
        self.reg.touch(id, self.now())?;
        self.log("create", &format!("{}/{name} from {} in {:.1} s", r.name, g.branch, t.ms() as f64 / 1000.0));
        let how = if spare { "a ready-made clone of the base checkout" } else { "cloned from the base checkout" };
        self.record("create", &r.name, &name, &t, Ok(&format!("{how} of {}, {}", g.branch, match q.creator.as_str() { "claude" => "by Claude Code", "codex" => "for Codex", _ => "by hand" })));
        self.reg.worktree(id)?.context("worktree vanished")
    }

    #[allow(clippy::too_many_arguments)]
    fn fill_worktree(&self, r: &Repo, g: &Golden, dest: &Path, id: i64, branch: Option<&str>, existing: bool, base: &str, t: &mut Timing) -> Result<bool> {
        let s = self.settings(r, &g.path)?;
        let log = r.dir.join("logs").join(format!("wt-{id}.log"));
        let spare = self.clone_worktree(r, g, dest, &format!("wt-{id}"), &s.exclude)?;
        t.lap("clone");
        // No build here: creating a worktree only clones the golden's output. The user builds when they want to.
        {
            let lock = self.git_lock(&r.id);
            let _l = lock.lock().unwrap();
            match branch {
                Some(b) if existing => git::run(dest, &["checkout", "--quiet", b, "--"])?,
                Some(b) => git::run(dest, &["checkout", "--quiet", "--no-track", "-b", b, base])?,
                None => git::run(dest, &["checkout", "--quiet", "--detach", base])?,
            };
        }
        t.lap("checkout");
        if !s.post_create.is_empty() {
            // Many agents starting at once would otherwise each run an install or a build.
            let _slot = self.build_slot();
            for c in &s.post_create {
                shell(dest, c, &log)?;
            }
        }
        if !s.post_create.is_empty() {
            t.lap("post-create");
        }
        Ok(spare)
    }

    /// Drop the git admin entry of a worktree whose folder may already be gone.
    fn drop_git_worktree(&self, r: &Repo, path: &Path) {
        let lock = self.git_lock(&r.id);
        let _l = lock.lock().unwrap();
        // Forced twice, it also removes a locked one. With the folder moved away only the admin entry goes.
        let _ = git::run(&r.path, &["worktree", "remove", "--force", "--force", &path.to_string_lossy()]);
    }

    /// Undo a create that never finished. Nobody has worked in it, so nothing is archived.
    fn discard(&self, id: i64) -> Result<()> {
        let w = self.reg.worktree(id)?.context("no such worktree")?;
        let r = self.find_repo(&w.repo)?;
        let tmp = r.dir.join("tmp").join(format!("wt-{id}"));
        // Folders first: git refuses to drop an entry whose folder is there but incomplete.
        cow::remove_tree(&tmp)?;
        cow::remove_tree(&w.path)?;
        self.drop_git_worktree(&r, &tmp);
        self.drop_git_worktree(&r, &w.path);
        self.drop_branch(&r, &w);
        self.reg.set_state(id, "removed")
    }

    /// Delete the branch wtm made, unless it holds commits that are nowhere else.
    fn drop_branch(&self, r: &Repo, w: &Worktree) {
        let Some(b) = w.branch.as_ref().filter(|_| w.own_branch) else { return };
        let full = format!("refs/heads/{b}");
        let Ok(tip) = git::rev(&r.path, &full) else { return };
        // --exclude takes the name as --branches sees it, without refs/heads/.
        let alone = git::run(&r.path, &["rev-list", "-n", "1", &tip, "--not", &w.base, &format!("--exclude={b}"), "--branches", "--remotes", "--tags"]);
        if alone.is_ok_and(|s| s.is_empty()) {
            // Give the expected value, so a commit made this very moment isn't lost.
            let _ = git::run(&r.path, &["update-ref", "-d", &full, &tip]);
        }
    }

    // ---- remove ----

    /// The safe remove path: stop what runs inside, archive what would be lost, then delete.
    /// `caller` is the process asking; it and its parents are never stopped.
    pub fn remove(&self, id: i64, caller: Option<u32>, why: &str) -> Result<Removed> {
        self.root()?;
        let _busy = self.claim(format!("wt:{id}")).context("this worktree is already being removed")?;
        let w = self.reg.worktree(id)?.filter(|w| w.state != "removed").context("no such worktree")?;
        let mut t = Timing::default();
        let res = self.remove_timed(id, &w, caller, why, &mut t);
        let repo = self.find_repo(&w.repo).map(|r| r.name).unwrap_or_default();
        match &res {
            Ok(x) => self.record("remove", &repo, &w.name, &t, Ok(&format!("{why}{}", if x.archived.is_some() { "; changes archived" } else { "" }))),
            Err(e) => self.record("remove", &repo, &w.name, &t, Err(e)),
        }
        res
    }

    fn remove_timed(&self, id: i64, w: &Worktree, caller: Option<u32>, why: &str, t: &mut Timing) -> Result<Removed> {
        let w = w.clone();
        let r = self.find_repo(&w.repo)?;
        if w.state == "creating" {
            ensure!(!self.is_busy(&format!("create:{}:{}", r.id, w.name.to_lowercase())), "'{}' is still being created", w.name);
            self.discard(id)?;
            return Ok(Removed { name: w.name, archived: None, stopped: vec![] });
        }
        let staged = r.dir.join("tmp").join(format!("del-{id}"));
        let (mut stopped, mut archived) = (vec![], None);
        if w.path.exists() {
            let _ = git::run(&w.path, &["fsmonitor--daemon", "stop"]);
            let keep = caller.map(procs::ancestry).unwrap_or_default();
            stopped = procs::release(&w.path, &keep, Duration::from_secs(2), false)?;
            t.lap("stop programs");
            archived = self.archive(&r, &w)?;
            t.lap("archive");
            failpoint("archived");
            self.reg.set_state(id, "removing")?;
            // A rename fails as a whole while anything is open inside, so this never half-deletes.
            let mut moved = rename_retry(&w.path, &staged, 3);
            let mut held = None;
            if moved.is_err() {
                // Now look at every file, to find build servers and the like.
                match procs::release(&w.path, &keep, Duration::from_secs(2), true) {
                    Ok(s) => stopped.extend(s),
                    Err(e) => held = Some(e),
                }
                if held.is_none() {
                    moved = rename_retry(&w.path, &staged, 15);
                }
            }
            if let Err(e) = moved {
                self.reg.set_state(id, "active")?;
                // The worktree stays, so drop the copy; otherwise each retry would add one.
                if let Some(p) = &archived {
                    self.drop_archive(p)?;
                }
                return Err(held.unwrap_or_else(|| {
                    let h: Vec<_> = procs::holders(&w.path, true).iter().map(|p| format!("{} ({})", p.name, p.pid)).collect();
                    let who = if h.is_empty() { "another program, maybe a terminal opened in it".into() } else { h.join(", ") };
                    anyhow!(e).context(format!("{} is in use by {who}", w.path.display()))
                }));
            }
            failpoint("staged");
            t.lap("move away");
        }
        self.finish_remove(&r, &w, &staged)?;
        t.lap("delete");
        self.log("remove", &format!("{}/{} ({why}){}", r.name, w.name, if archived.is_some() { ", changes archived" } else { "" }));
        Ok(Removed { name: w.name, archived, stopped })
    }

    fn finish_remove(&self, r: &Repo, w: &Worktree, staged: &Path) -> Result<()> {
        self.drop_git_worktree(r, &w.path);
        self.drop_branch(r, w);
        self.reg.set_state(w.id, "removed")?;
        failpoint("marked-removed");
        // Blocks it shared with the others are theirs alone now, so their sizes went up.
        self.reg.stale_usage(&r.id)?;
        cow::remove_tree(staged)
    }

    /// The folder was deleted by someone else: tidy up git and the registry.
    pub fn forget(&self, w: &Worktree) -> Result<()> {
        self.root()?;
        let r = self.find_repo(&w.repo)?;
        self.finish_remove(&r, w, &r.dir.join("tmp").join(format!("del-{}", w.id)))?;
        self.log("gone", &format!("{}/{} was deleted outside wtm", r.name, w.name));
        Ok(())
    }

    /// Save what deleting the worktree would lose: changes to tracked files as a patch, untracked
    /// files as a tar, and commits no branch reaches as a ref.
    fn archive(&self, r: &Repo, w: &Worktree) -> Result<Option<PathBuf>> {
        self.archive_tree(r, &w.path, &w.name, &w.base, w.branch.as_deref(), &format!("{}-{}", w.name, w.id))
    }

    /// `archive` for any worktree of the repo; `slot` names its folder in the trash.
    pub(crate) fn archive_tree(&self, r: &Repo, d: &Path, name: &str, base: &str, branch: Option<&str>, slot: &str) -> Result<Option<PathBuf>> {
        let head = git::rev(d, "HEAD").with_context(|| format!("git can't read {}, so it was left alone", d.display()))?;
        let patch = git::raw(d, &["diff", "--binary", "--no-ext-diff", "--no-textconv", "--no-color", "HEAD"])?;
        let untracked = git::raw(d, &["ls-files", "-z", "--others", "--exclude-standard"])?;
        let loose = !git::run(&r.path, &["rev-list", "-n", "1", &head, "--not", base, "--branches", "--remotes", "--tags"])?.is_empty();
        if patch.is_empty() && untracked.is_empty() && !loose {
            return Ok(None);
        }
        let dir = r.dir.join("trash").join(slot);
        cow::remove_tree(&dir)?;
        std::fs::create_dir_all(&dir)?;
        std::fs::write(dir.join("changes.patch"), &patch)?;
        let mut t = tar::Builder::new(std::fs::File::create(dir.join("untracked.tar"))?);
        for f in untracked.split(|b| *b == 0).filter(|f| !f.is_empty()) {
            let rel = std::str::from_utf8(f).context("a file name is not valid UTF-8")?;
            let p = d.join(rel);
            // A nested repo is listed as "dir/"; take the folder as a whole.
            let rel = rel.trim_end_matches('/');
            let res = if p.is_dir() { t.append_dir_all(rel, &p) } else { t.append_path_with_name(&p, rel) };
            res.with_context(|| format!("archive {}", p.display()))?;
        }
        t.into_inner()?.sync_all()?;
        let info = serde_json::json!({ "repo": r.path, "name": name, "branch": branch, "head": head, "time": self.now() });
        std::fs::write(dir.join("info.json"), serde_json::to_vec_pretty(&info)?)?;
        // Keeps the commit from being garbage collected even after the branch is gone.
        git::run(&r.path, &["update-ref", &trash_ref(&dir), &head])?;
        for o in self.reg.trash()?.into_iter().filter(|t| t.path == dir) {
            self.reg.drop_trash(o.id)?;
        }
        self.reg.add_trash(&r.id, name, &dir, &head, branch, self.now())?;
        Ok(Some(dir))
    }

    pub(crate) fn drop_archive(&self, dir: &Path) -> Result<()> {
        match self.reg.trash()?.into_iter().find(|t| t.path == dir) {
            Some(t) => self.delete_trash(&t),
            None => Ok(()),
        }
    }
    pub fn delete_trash(&self, t: &TrashItem) -> Result<()> {
        if let Ok(r) = self.find_repo(&t.repo) {
            let _ = git::run(&r.path, &["update-ref", "-d", &trash_ref(&t.path)]);
        }
        cow::remove_tree(&t.path)?;
        self.reg.drop_trash(t.id)
    }

    /// Bring an archived worktree back, under the same or a new name.
    pub fn restore(&self, trash: i64, name: Option<String>) -> Result<Worktree> {
        let t = self.reg.trash()?.into_iter().find(|t| t.id == trash).with_context(|| format!("nothing in the archive has the id {trash}"))?;
        let r = self.find_repo(&t.repo).context("the repo is no longer enrolled")?;
        // Use the old branch again if it still stands where it was, or is free to make.
        let tip = t.branch.as_ref().and_then(|b| git::rev(&r.path, &format!("refs/heads/{b}")).ok());
        let (branch, base) = match (&t.branch, tip) {
            (Some(b), Some(x)) if x == t.head => (Some(b.clone()), None),
            (Some(b), None) => (Some(b.clone()), Some(t.head.clone())),
            _ => (None, Some(t.head.clone())),
        };
        let w = self.create(CreateReq { repo: t.repo.clone(), name: name.unwrap_or(t.name.clone()), base, branch, creator: "restore".into(), ..Default::default() })?;
        let patch = std::fs::read(t.path.join("changes.patch"))?;
        if !patch.is_empty() {
            git::run_stdin(&w.path, &["apply", "--binary", "--whitespace=nowarn", "-"], &patch).context("the worktree was created, but its changes didn't apply")?;
        }
        tar::Archive::new(std::fs::File::open(t.path.join("untracked.tar"))?).unpack(&w.path)?;
        self.delete_trash(&t)?;
        self.log("restore", &format!("{}/{}", r.name, w.name));
        Ok(w)
    }

    // ---- recovery ----

    /// Finish or undo whatever a crash interrupted. Runs when the daemon starts, before any request.
    pub fn recover(&self) -> Result<()> {
        self.root()?;
        for r in self.reg.repos()? {
            for w in self.reg.worktrees()?.into_iter().filter(|w| w.repo == r.id) {
                let staged = r.dir.join("tmp").join(format!("del-{}", w.id));
                let res = match w.state.as_str() {
                    "creating" => self.discard(w.id),
                    "removing" if staged.exists() || !w.path.exists() => self.finish_remove(&r, &w, &staged),
                    // Crashed before the rename: the worktree is whole, so keep it.
                    "removing" => self.reg.set_state(w.id, "active"),
                    _ => continue,
                };
                match res {
                    Ok(()) => self.log("recover", &format!("{}/{} was {}", r.name, w.name, w.state)),
                    Err(e) => self.log("recover-failed", &format!("{}/{}: {e:#}", r.name, w.name)),
                }
            }
            for g in self.reg.goldens(&r.id)?.into_iter().filter(|g| g.state != "ready") {
                if let Err(e) = self.delete_golden(&r, &g) {
                    self.log("recover-failed", &format!("{} golden {}: {e:#}", r.name, g.branch));
                }
            }
            // Only wtm writes to tmp, and nothing is running yet.
            for e in std::fs::read_dir(r.dir.join("tmp")).into_iter().flatten().flatten() {
                let _ = cow::remove_tree(&e.path());
            }
        }
        Ok(())
    }
}

fn trash_ref(dir: &Path) -> String {
    format!("refs/wtm/trash/{}", dir.file_name().unwrap().to_string_lossy())
}

/// Virus scanners and indexers hold new files open for a moment.
pub(crate) fn rename_retry(a: &Path, b: &Path, tries: u32) -> std::io::Result<()> {
    for _ in 1..tries {
        if std::fs::rename(a, b).is_ok() {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    std::fs::rename(a, b)
}
