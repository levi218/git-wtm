//! The setup wizard's engine: plan, run with a journal so it can resume, undo, finalize.
//! The original folder is only ever read until `finalize`.
use crate::config::{home, write_atomic, RepoSettings, GB};
use crate::drive::{self, Before, DriveSpec};
use crate::engine::{CreateReq, Engine};
use crate::inspect::{inspect, Level};
use crate::quota::{self, Advice, Sizes};
use crate::registry::Worktree;
use crate::{cow, git, hooks};
use anyhow::{bail, ensure, Context, Result};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Instant;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Choices {
    pub source: PathBuf,
    /// Create a Dev Drive first. Leave out to use an existing one.
    pub drive: Option<DriveSpec>,
    /// The wtm folder on the Dev Drive, e.g. W:\wt
    pub root: PathBuf,
    /// Where the repo goes. Default: next to the wtm folder, under its own name.
    pub dest: Option<PathBuf>,
    /// Main plus the long-lived branches.
    pub goldens: Vec<String>,
    /// Existing worktrees to bring along.
    pub migrate: Vec<PathBuf>,
    /// For this repo's worktrees. Leave out to take the suggestion.
    pub quota_gb: Option<f64>,
    pub idle_hours: Option<f64>,
    pub install_hooks: bool,
    /// The solution or project to build in each golden. Optional: goldens take over existing output.
    pub main: Option<String>,
    pub settings: Option<RepoSettings>,
    /// Put the NuGet package cache on the Dev Drive, so build output clones package files.
    pub packages: bool,
}

impl Choices {
    fn repo_settings(&self, dir: &Path) -> RepoSettings {
        let mut s = self.settings.clone().unwrap_or_else(|| crate::inspect::detect(dir));
        if let Some(m) = &self.main {
            s.adapter = crate::config::Adapter::Dotnet;
            s.build = crate::inspect::build_lines(m);
        }
        s
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Step {
    pub id: String,
    pub title: String,
    pub commands: Vec<String>,
    pub admin: bool,
    /// waiting | running | done | failed
    pub state: String,
    pub detail: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Plan {
    pub steps: Vec<Step>,
    pub dest: PathBuf,
    pub warnings: Vec<String>,
    /// Extra space on the Dev Drive once everything is built.
    pub estimate_bytes: u64,
    pub quota_gb: f64,
    pub advice: Advice,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct Journal {
    choices: Choices,
    dest: PathBuf,
    done: Vec<String>,
    copied: bool,
    /// State of the copy right after copying: undo refuses to delete newer work.
    snapshot: String,
    drive_before: Option<Before>,
    root_before: PathBuf,
    root_set: bool,
    hooks_installed: bool,
    /// The NuGet.Config at the drive's root was written or changed.
    packages_moved: bool,
    finalized: bool,
    bench: Vec<String>,
}

static PROGRESS: Mutex<Vec<Step>> = Mutex::new(vec![]);
static RUNNING: Mutex<()> = Mutex::new(());

pub fn progress() -> Vec<Step> {
    PROGRESS.lock().unwrap().clone()
}

fn journal_path(source: &Path) -> PathBuf {
    home().join(format!("setup-{:016x}.json", crate::engine::fnv(&cow::path_key(source))))
}
fn load(source: &Path) -> Result<Option<Journal>> {
    match std::fs::read(journal_path(source)) {
        Ok(b) => Ok(Some(serde_json::from_slice(&b)?)),
        Err(_) => Ok(None),
    }
}
fn save(j: &Journal) -> Result<()> {
    std::fs::create_dir_all(home())?;
    write_atomic(&journal_path(&j.choices.source), &serde_json::to_vec_pretty(j)?)
}

/// Everything git knows that must be the same in the copy.
fn snapshot(dir: &Path) -> Result<String> {
    let mut s = String::new();
    // Refs that git keeps per linked worktree are not part of the copy.
    for a in [&["status", "--porcelain"][..], &["for-each-ref", "--format=%(objectname) %(refname)"], &["stash", "list"], &["rev-parse", "HEAD"]] {
        s += &git::run(dir, a)?;
        s += "\n--\n";
    }
    Ok(s)
}

fn step(id: &str, title: String, commands: Vec<String>, admin: bool) -> Step {
    Step { id: id.into(), title, commands, admin, state: "waiting".into(), detail: String::new() }
}

pub(crate) fn in_place(c: &Choices) -> bool {
    c.drive.is_none() && cow::volume_root(&c.source).ok().is_some_and(|a| cow::volume_root(&c.root).ok() == Some(a))
}

pub fn plan(eng: &Engine, c: &Choices) -> Result<Plan> {
    let i = inspect(&c.source, None)?;
    ensure!(cow::path_key(&i.path) == cow::path_key(&c.source), "use the main checkout: {}", i.path.display());
    ensure!(c.root.is_absolute() && c.root.parent().is_some(), "the wtm folder must be a full path on the Dev Drive, like W:\\wt");
    if let Some(b) = i.checks.iter().find(|c| c.level == Level::Blocker) {
        bail!("{}: {}", b.name, b.detail);
    }
    let mut warnings: Vec<String> = i.checks.iter().filter(|c| c.level == Level::Warning).map(|c| format!("{}: {}", c.name, c.detail)).collect();
    let here = in_place(c);
    let dest = if here { c.source.clone() } else {
        c.dest.clone().unwrap_or_else(|| c.root.parent().unwrap().join(c.source.file_name().unwrap_or_default()))
    };
    ensure!(!cow::is_inside(&dest, &c.root) && !cow::is_inside(&c.root, &dest), "the repo and the wtm folder can't be inside each other");
    let resumed = load(&c.source)?;
    if !here && resumed.is_none() && dest.exists() {
        bail!("{} already exists", dest.display());
    }
    let mut goldens = vec![i.main_branch.clone()];
    for b in &c.goldens {
        git::branch_tip(&c.source, b)?;
        if !goldens.contains(b) {
            goldens.push(b.clone());
        }
    }
    let copy = if here { 0 } else { i.git_bytes + i.tree_bytes };
    if let Some(m) = &c.main {
        ensure!(i.solutions.contains(m) || i.projects.contains(m), "{m} is not a solution or project in this repo; write it as git does, like src/App.sln");
    }
    let s = c.repo_settings(&c.source);
    // A golden shares its blocks with the checkout until something is rebuilt.
    let estimate = copy + if s.build.is_empty() { 0 } else { i.tree_bytes * goldens.len() as u64 };

    let mut v = vec![];
    if let Some(d) = &c.drive {
        if !resumed.as_ref().is_some_and(|j| j.done.iter().any(|x| x == "drive")) {
            d.check()?;
        }
        ensure!(c.root.to_string_lossy().to_uppercase().starts_with(&format!("{}:", d.letter)), "the wtm folder must be on the new drive {}:", d.letter);
        ensure!(estimate < d.size_gb * GB, "the repo needs about {} GB, more than the new drive holds", estimate / GB + 1);
        v.push(step("drive", format!("Create the Dev Drive {}: ({} GB)", d.letter, d.size_gb), d.commands(), true));
        warnings.push(format!("Dev Drive size: {} GB can be made bigger later, but never smaller, because ReFS drives can't shrink{}", d.size_gb,
            if d.fixed { ". A fixed-size disk file takes all of it on its drive now" } else { ". The disk file only takes the space that is used" }));
    } else if resumed.is_none() {
        let fs = cow::volume_info(&c.root)?.0;
        ensure!(fs == "ReFS", "{} is on an {fs} drive; wtm needs a Dev Drive", c.root.display());
        let free = cow::volume_space(&c.root)?.0;
        ensure!(estimate < free, "the repo needs about {} GB, but only {} GB is free on the drive", estimate / GB + 1, free / GB);
    }
    if !here {
        v.push(step("copy", format!("Copy the repo to {}", dest.display()), vec![
            format!("copy {} to {} with timestamps", c.source.display(), dest.display()),
            "git fsck --connectivity-only".into(), "compare git status, branches and stashes with the original".into()], false));
    }
    let advice = quota::for_setup(eng, c, &Sizes { git_bytes: i.git_bytes, tree_bytes: i.tree_bytes, build_bytes: i.build_bytes })?;
    let quota_gb = c.quota_gb.unwrap_or(advice.quota_gb);
    ensure!(quota_gb.is_finite() && quota_gb > 0.0, "the quota must be more than 0 GB");
    let gb = |n: u64| n as f64 / GB as f64;
    // A resumed setup has used part of the room already.
    if resumed.is_none() && quota_gb > gb(advice.room_bytes) {
        warnings.push(format!("Worktree space limit: {quota_gb} GB is more than the {:.1} GB the drive has left for worktrees. wtm then deletes idle ones earlier, to keep {} GB free", gb(advice.room_bytes), eng.config().free_floor_gb));
    }
    if quota_gb < gb(advice.rebuilt_bytes) {
        warnings.push(format!("Worktree space limit: a worktree that rebuilds everything takes about {:.1} GB, more than the {quota_gb} GB limit", gb(advice.rebuilt_bytes)));
    }
    let packages_elsewhere = i.packages.as_ref().is_some_and(|p| !same_drive(p, &c.root));
    if c.packages && packages_elsewhere {
        let vol = c.root.ancestors().last().unwrap_or(&c.root).to_path_buf();
        v.push(step("packages", "Put the NuGet package cache on the Dev Drive".into(), vec![
            format!("write {} with globalPackagesFolder {}", vol.join("NuGet.Config").display(), vol.join(".nuget").join("packages").display()),
            "copy the packages the repo restored last (from its obj/project.assets.json files) into it".into()], false));
    } else if packages_elsewhere {
        warnings.push(format!("NuGet package cache: it is at {}, on another drive, so every build copies package files in full instead of cloning them. \
            Choose to put it on the Dev Drive, or run 'wtm packages move' later", i.packages.as_ref().unwrap().display()));
    }
    let mut enroll = vec![format!("wtm enroll {}", dest.display()), format!("wtm repo quota {} {quota_gb}", dest.file_name().unwrap_or_default().to_string_lossy())];
    enroll.extend(eng.git_settings().iter().map(|(k, x)| format!("git config --local {k} {x}")));
    v.push(step("enroll", "Enroll the repo and apply git settings to it".into(), enroll, false));
    for b in &goldens {
        let mut cmds = vec!["clone the checkout with its build output, without uncommitted changes".into(), format!("git reset --hard {b}")];
        cmds.extend(s.build.iter().map(|l| format!("{l}   (setup goes on if this fails)")));
        v.push(step(&format!("golden:{b}"), format!("Make the base checkout of {b}"), cmds, false));
    }
    for w in &c.migrate {
        let f = i.worktrees.iter().find(|f| cow::path_key(&f.path) == cow::path_key(w)).with_context(|| format!("{} is not a worktree of this repo", w.display()))?;
        v.push(step(&format!("worktree:{}", w.display()), format!("Bring along {}", w.display()), vec![
            format!("wtm create {} --branch {}", name_of(w)?, f.branch.as_deref().unwrap_or("(detached)")), "apply its uncommitted changes".into()], false));
    }
    if c.install_hooks {
        v.push(step("hooks", "Install the Claude Code hooks".into(), vec![format!("add WorktreeCreate, WorktreeRemove and SessionEnd to {} (a backup is kept)", hooks::settings_path().display()),
            "set MSBUILDDISABLENODEREUSE=1 in its env section".into()], false));
    }
    v.push(step("verify", "Create, time and delete a test worktree".into(), vec!["wtm create wtm-check".into(), "git status".into(), "wtm remove wtm-check".into()], false));
    if let Some(p) = suggest_patch(&c.source) {
        warnings.push(format!("Optional, for you to commit if you want it (wtm works without it): {p}"));
    }
    Ok(Plan { steps: v, dest, warnings, estimate_bytes: estimate, quota_gb, advice })
}

/// Changes worth making in the repo itself. Only ever shown, never written.
pub fn suggest_patch(dir: &Path) -> Option<String> {
    if !crate::inspect::is_dotnet(dir) {
        return None;
    }
    let props = std::fs::read_to_string(dir.join("Directory.Build.props")).unwrap_or_default();
    (!props.contains("PathMap")).then(|| "<Deterministic>true</Deterministic> and <PathMap>$(MSBuildThisFileDirectory)=/_/</PathMap> \
        in Directory.Build.props keep machine paths out of debug symbols".into())
}

fn name_of(p: &Path) -> Result<String> {
    crate::engine::slug(&p.file_name().context("bad worktree path")?.to_string_lossy())
}

pub fn run(eng: &Engine, c: &Choices) -> Result<Vec<String>> {
    let _one = RUNNING.try_lock().ok().context("a setup is already running")?;
    let p = plan(eng, c)?;
    let mut j = match load(&c.source)? {
        Some(j) => {
            ensure!(!j.finalized, "this repo is already set up");
            ensure!(cow::path_key(&j.dest) == cow::path_key(&p.dest), "an earlier setup used {}; undo it first", j.dest.display());
            j
        }
        None => Journal { root_before: eng.config().root, ..Default::default() },
    };
    // The suggestion depends on the free space, so a resumed run keeps the first one.
    let c = &Choices { quota_gb: c.quota_gb.or(j.choices.quota_gb).or(Some(p.quota_gb)), ..c.clone() };
    j.choices = c.clone();
    j.dest = p.dest.clone();
    save(&j)?;
    *PROGRESS.lock().unwrap() = p.steps.clone();
    for (n, s) in p.steps.iter().enumerate() {
        let set = |state: &str, detail: String| {
            let mut g = PROGRESS.lock().unwrap();
            g[n].state = state.into();
            g[n].detail = detail;
        };
        if j.done.contains(&s.id) {
            set("done", "done earlier".into());
            continue;
        }
        set("running", String::new());
        crate::engine::failpoint(&format!("setup-{}", s.id));
        let t = Instant::now();
        match run_step(eng, c, &mut j, s) {
            Ok(d) => {
                j.done.push(s.id.clone());
                save(&j)?;
                eng.log("setup", &format!("{} ({:.1} s)", s.title, t.elapsed().as_secs_f64()));
                set("done", if d.is_empty() { format!("{:.1} s", t.elapsed().as_secs_f64()) } else { d });
            }
            Err(e) => {
                save(&j)?;
                eng.log("setup-failed", &format!("{}: {e:#}", s.title));
                set("failed", format!("{e:#}"));
                return Err(e.context(format!("{} failed; run setup again to resume, or undo it", s.title)));
            }
        }
    }
    Ok(j.bench)
}

fn run_step(eng: &Engine, c: &Choices, j: &mut Journal, s: &Step) -> Result<String> {
    let (kind, arg) = s.id.split_once(':').unwrap_or((&s.id, ""));
    match kind {
        "drive" => {
            let d = c.drive.as_ref().unwrap();
            j.drive_before = Some(drive::create(d)?);
            if !d.fixed {
                eng.set_config(crate::config::Config { disk_file: Some(d.file.clone()), ..eng.config() })?;
            }
        }
        "copy" => {
            // A half-finished copy from an interrupted run starts over; the original is untouched.
            if j.copied || j.dest.exists() {
                ensure!(j.snapshot.is_empty(), "{} already holds a finished copy", j.dest.display());
                cow::remove_tree(&j.dest)?;
            }
            j.copied = true;
            save(j)?;
            let before = snapshot(&c.source)?;
            copy_repo(&c.source, &j.dest)?;
            git::run(&j.dest, &["fsck", "--connectivity-only"])?;
            let after = snapshot(&j.dest)?;
            ensure!(before == after, "the copy differs from the original:\n{}", first_difference(&before, &after));
            ensure!(snapshot(&c.source)? == before, "the original changed while it was copied; run setup again");
            j.snapshot = after;
        }
        "enroll" => {
            if eng.config().root != c.root {
                eng.set_root(&c.root)?;
                j.root_set = true;
            }
            let mut cfg = eng.config();
            cfg.idle_hours = c.idle_hours.unwrap_or(cfg.idle_hours);
            eng.set_config(cfg)?;
            let settings = c.repo_settings(&j.dest);
            let mut r = eng.enroll(&j.dest, Some(RepoSettings { quota_gb: c.quota_gb, ..settings }))?;
            r.settings.golden_branches = c.goldens.clone();
            r.settings.quota_gb = c.quota_gb.or(r.settings.quota_gb);
            eng.reg().put_repo(&r)?;
        }
        "packages" => {
            let trees = [j.dest.clone()];
            j.packages_moved = true;
            save(j)?;
            let m = crate::packages::move_to_drive(&c.root, &trees)?;
            let mut d = format!("{} packages ({:.1} GB) copied to {}", m.packages, m.bytes as f64 / GB as f64, m.folder.display());
            for n in m.notes {
                d += &format!("; note: {n}");
            }
            return Ok(d);
        }
        "golden" => {
            if let Some(n) = eng.refresh_golden(&j.dest.to_string_lossy(), arg)?.note {
                return Ok(format!("made, but the build failed: {}", n.lines().next().unwrap_or_default()));
            }
        }
        "worktree" => migrate(eng, j, Path::new(arg))?,
        "hooks" => {
            if !hooks::installed() {
                hooks::install(&crate::ipc::wtm_exe()?)?;
                j.hooks_installed = true;
            }
        }
        "verify" => {
            j.bench = verify(eng, j)?;
            return Ok(j.bench.join("; "));
        }
        _ => bail!("unknown step {}", s.id),
    }
    Ok(String::new())
}

fn first_difference(a: &str, b: &str) -> String {
    let only = |x: &str, y: &str, p: &str| x.lines().filter(|l| !y.lines().any(|m| m == *l)).take(5).map(|l| format!("{p} {l}\n")).collect::<String>();
    only(a, b, "original:") + &only(b, a, "copy:")
}

/// Copy all files with their timestamps, like `robocopy /E /COPY:DAT`, re-pointing links that lead
/// into the repo. The copy's list of linked worktrees is cleared: those entries still point at the
/// original's worktrees, and a git command in the copy could otherwise delete them.
fn copy_repo(from: &Path, to: &Path) -> Result<()> {
    cow::copy_tree(from, to)?;
    cow::remove_tree(&to.join(".git").join("worktrees"))?;
    // Nothing runs in the copy yet, so a lock in it is a leftover, and would stop git's cleanup there.
    for l in git::CLEANUP_LOCKS {
        let _ = std::fs::remove_file(to.join(".git").join(l));
    }
    Ok(())
}

/// Whether two paths are on the same drive letter. Works before a new drive exists.
fn same_drive(a: &Path, b: &Path) -> bool {
    let l = |p: &Path| p.to_string_lossy().chars().next().map(|c| c.to_ascii_uppercase());
    l(a).is_some() && l(a) == l(b)
}

fn migrate(eng: &Engine, j: &Journal, w: &Path) -> Result<()> {
    let name = name_of(w)?;
    let repo = eng.find_repo(&j.dest.to_string_lossy())?;
    // A resumed run starts this worktree over.
    if let Some(old) = eng.reg().worktrees()?.into_iter().find(|x| x.repo == repo.id && x.name == name) {
        eng.remove(old.id, None, "setup restarted")?;
    }
    let branch = git::run(w, &["symbolic-ref", "--short", "-q", "HEAD"]).ok().filter(|b| !b.is_empty());
    let head = git::rev(w, "HEAD")?;
    if branch.is_none() {
        // A detached commit may be on no branch, and git could drop it from the copy.
        git::run(&repo.path, &["update-ref", &format!("refs/wtm/migrated/{name}"), &head])?;
    }
    let new: Worktree = eng.create(CreateReq {
        repo: repo.id, name, base: branch.is_none().then_some(head), branch, creator: "manual".into(), ..Default::default()
    })?;
    let patch = git::raw(w, &["diff", "--binary", "--no-ext-diff", "--no-textconv", "--no-color", "HEAD"])?;
    if !patch.is_empty() {
        git::run_stdin(&new.path, &["apply", "--binary", "--whitespace=nowarn", "-"], &patch)?;
    }
    for f in git::raw(w, &["ls-files", "-z", "--others", "--exclude-standard"])?.split(|b| *b == 0).filter(|f| !f.is_empty()) {
        let rel = std::str::from_utf8(f)?;
        let to = new.path.join(rel);
        if w.join(rel).is_dir() {
            cow::copy_tree(&w.join(rel), &to)?;
        } else {
            std::fs::create_dir_all(to.parent().unwrap())?;
            std::fs::copy(w.join(rel), &to)?;
        }
    }
    Ok(())
}

fn verify(eng: &Engine, j: &Journal) -> Result<Vec<String>> {
    let repo = eng.find_repo(&j.dest.to_string_lossy())?;
    if let Some(old) = eng.reg().worktrees()?.into_iter().find(|x| x.repo == repo.id && x.name == "wtm-check") {
        eng.remove(old.id, None, "setup check")?;
    }
    let ms = |f: &dyn Fn() -> Result<()>| -> Result<f64> {
        let t = Instant::now();
        f()?;
        Ok(t.elapsed().as_secs_f64())
    };
    let t = Instant::now();
    let w = eng.create(CreateReq { repo: repo.id.clone(), name: "wtm-check".into(), creator: "setup".into(), ..Default::default() })?;
    let create = t.elapsed().as_secs_f64();
    let status = |d: &Path| ms(&|| git::run(d, &["status", "--porcelain"]).map(|_| ()));
    let (a, b) = (status(&w.path)?, status(&j.choices.source)?);
    let s = eng.settings(&repo, &w.path)?;
    let log = home().join("setup-check.log");
    let mut out = vec![format!("create {create:.1} s"), format!("git status {:.0} ms (original folder {:.0} ms)", a * 1000.0, b * 1000.0)];
    if let Some(l) = s.build.last() {
        out.push(match ms(&|| crate::engine::shell(&w.path, l, &log)) {
            Ok(s) => format!("build with no changes {s:.1} s"),
            Err(_) => format!("the build fails there, see {}", log.display()),
        });
    }
    let u = eng.measure(&w)?;
    out.push(format!("{:.1} MB of its own, {:.1} MB shared", u.exclusive as f64 / 1048576.0, u.shared as f64 / 1048576.0));
    let dirty = git::is_dirty(&w.path)?;
    eng.remove(w.id, None, "setup check")?;
    ensure!(!dirty, "a new worktree isn't clean in git; check that build output is in .gitignore");
    Ok(out)
}

/// Back to how things were before `run`. Refuses when the copy holds work the original doesn't.
pub fn undo(eng: &Engine, source: &Path) -> Result<Vec<String>> {
    let _one = RUNNING.try_lock().ok().context("a setup is running")?;
    let j = load(source)?.context("there is no setup to undo for this folder")?;
    ensure!(!j.finalized, "this setup was finalized; use 'wtm repo remove' instead");
    let mut out = vec![];
    let repo = eng.reg().repos()?.into_iter().find(|r| cow::path_key(&r.path) == cow::path_key(&j.dest));
    if j.copied && !j.snapshot.is_empty() && j.dest.exists() {
        let now = snapshot(&j.dest)?;
        // Refs wtm itself made there don't count as work.
        let strip = |s: &str| s.lines().filter(|l| !l.contains(" refs/wtm/migrated/")).collect::<Vec<_>>().join("\n");
        ensure!(strip(&now) == strip(&j.snapshot), "{} has changes the original doesn't have; move them over first:\n{}", j.dest.display(), first_difference(&j.snapshot, &now));
    }
    if let Some(r) = &repo {
        let mine: Vec<_> = j.choices.migrate.iter().filter_map(|w| name_of(w).ok()).collect();
        let others: Vec<_> = eng.reg().worktrees()?.into_iter().filter(|w| w.repo == r.id && !mine.contains(&w.name)).map(|w| w.name).collect();
        ensure!(others.is_empty(), "these worktrees were made since; remove them first: {}", others.join(", "));
    }
    // Checks are through; from here on only things this setup made are removed.
    if j.hooks_installed {
        hooks::uninstall()?;
        out.push("removed the Claude Code hooks".into());
    }
    if j.packages_moved && cow::volume_root(&j.choices.root).is_ok() {
        crate::packages::restore_config(&j.choices.root)?;
        out.push("put back the NuGet settings; the package cache on the Dev Drive stays".into());
    }
    let mut kept = false;
    if let Some(r) = repo {
        kept = eng.remove_repo(&r.id, None)?.iter().any(|x| x.archived.is_some());
        if !j.copied {
            for (k, _) in eng.git_settings() {
                let _ = git::run(&r.path, &["config", "--local", "--unset", k]);
            }
        }
        if !kept && std::fs::read_dir(r.dir.join("trash")).is_ok_and(|mut d| d.next().is_none()) {
            cow::remove_tree(&r.dir)?;
        }
        out.push("removed the base checkouts and worktrees".into());
    }
    if j.copied {
        cow::remove_tree(&j.dest)?;
        out.push(format!("deleted the copy at {}", j.dest.display()));
    }
    if j.root_set && eng.reg().repos()?.is_empty() {
        let root = eng.config().root;
        let _ = std::fs::remove_file(root.join(crate::engine::MARKER));
        let _ = std::fs::remove_dir(&root); // only if it's empty
        let mut c = eng.config();
        c.root = j.root_before.clone();
        eng.set_config(c)?;
    }
    if let (Some(b), Some(d)) = (&j.drive_before, &j.choices.drive) {
        let empty = std::fs::read_dir(format!("{}:\\", d.letter)).is_ok_and(|d| d.flatten().all(|e| {
            ["system volume information", "$recycle.bin"].contains(&e.file_name().to_string_lossy().to_lowercase().as_str())
        }));
        if empty {
            eng.set_config(crate::config::Config { disk_file: None, ..eng.config() })?;
            drive::remove(&d.file, d.letter, b)?;
            out.push(format!("removed the Dev Drive {}:", d.letter));
        } else {
            out.push(format!("kept the Dev Drive {}: because it still has files", d.letter));
        }
    }
    if kept {
        out.push("changes from migrated worktrees are in the wtm archive; the originals were never touched".into());
    }
    std::fs::remove_file(journal_path(source))?;
    eng.log("setup-undo", &source.display().to_string());
    Ok(out)
}

/// Done: from here on the copy is the repo. The old folder is kept, or renamed as a backup.
pub fn finalize(source: &Path, rename_old: bool) -> Result<String> {
    let mut j = load(source)?.context("there is no setup for this folder")?;
    ensure!(j.done.iter().any(|d| d == "verify"), "the setup isn't complete yet");
    let mut msg = format!("Use {} from now on.", j.dest.display());
    if rename_old && j.copied {
        let bak = source.with_file_name(format!("{}.wtm-backup", source.file_name().unwrap().to_string_lossy()));
        ensure!(!bak.exists(), "{} already exists", bak.display());
        std::fs::rename(source, &bak).with_context(|| format!("{} is in use", source.display()))?;
        msg += &format!(" The old folder is now {}.", bak.display());
    }
    j.finalized = true;
    save(&j)?;
    Ok(msg)
}
