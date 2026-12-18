//! Housekeeping: decide what to remove, then send it through the safe remove path.
use crate::cow::{self, walk_files};
use crate::engine::{Engine, Removed};
use crate::metrics::Timing;
use crate::registry::{Repo, Worktree};
use crate::{git, procs};
use anyhow::{anyhow, bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, UNIX_EPOCH};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Planned {
    pub id: i64,
    pub repo: String,
    pub name: String,
    pub why: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct GcReport {
    pub planned: Vec<Planned>,
    pub removed: Vec<Removed>,
    pub errors: Vec<String>,
    /// Limits that are exceeded although nothing more may be removed.
    pub alerts: Vec<String>,
}

const GB: f64 = (1u64 << 30) as f64;

/// The agent that made a worktree, by name.
fn agent(creator: &str) -> &'static str {
    match creator { "codex" => "Codex", "claude" => "Claude", _ => "agent" }
}

/// How long `status` reuses what git said. Any request that changes something clears it.
const STATUS_TTL: Duration = Duration::from_secs(15);

#[derive(Default)]
pub(crate) struct StatusCache {
    /// How far each golden is behind its branch, by "<golden id>:<commit>".
    behind: HashMap<String, (Instant, Option<u64>)>,
    /// `git worktree list` per repo id.
    worktrees: HashMap<String, (Instant, Vec<git::GitWorktree>)>,
}

fn mtime(p: &Path) -> i64 {
    std::fs::metadata(p).and_then(|m| m.modified()).ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map_or(0, |d| d.as_secs() as i64)
}

impl Engine {
    /// Last sign of work: registry events, commits, and file writes since the create.
    pub fn activity(&self, w: &Worktree) -> i64 {
        let mut t = w.last_activity;
        if let Ok(g) = git::git_dir(&w.path) {
            t = t.max(mtime(&g.join("HEAD"))).max(mtime(&g.join("logs").join("HEAD")));
        }
        let newest = walk_files(&w.path).iter().filter_map(|(_, m)| m.modified().ok()?.duration_since(UNIX_EPOCH).ok()).map(|d| d.as_secs() as i64).max();
        // A file dated in the future must not keep a worktree alive for ever.
        t.max(newest.unwrap_or(0)).min(self.now())
    }

    pub fn measure(&self, w: &Worktree) -> Result<cow::Usage> {
        let u = cow::tree_usage(&w.path)?;
        self.reg().set_usage(w.id, u, self.now())?;
        Ok(u)
    }

    /// Measure the worktrees whose number is older than `max_age` seconds.
    pub fn measure_all(&self, max_age: i64) -> Result<()> {
        self.root()?;
        for w in self.reg().worktrees()? {
            if w.state == "active" && w.path.exists() && w.measured.is_none_or(|t| self.now() - t >= max_age) {
                let _ = self.measure(&w);
            }
        }
        Ok(())
    }

    /// What the next run would remove. Changes nothing except the stored activity times.
    pub fn gc_plan(&self) -> Result<GcReport> {
        self.root()?;
        let c = self.config();
        let now = self.now();
        let repos = self.reg().repos()?;
        let repo = |id: &str| repos.iter().find(|r| r.id == id);
        let dirs = procs::working_dirs();
        let mut out = GcReport::default();
        let plan = |w: &Worktree, r: &Repo, why: String, out: &mut GcReport| {
            out.planned.push(Planned { id: w.id, repo: r.name.clone(), name: w.name.clone(), why });
        };
        let all: Vec<Worktree> = self.reg().worktrees()?.into_iter().filter(|w| w.state == "active" && w.path.exists()).collect();
        let free_to_go = |w: &Worktree| !w.pinned && procs::inside(&dirs, &w.path).is_empty();
        let mut keep: Vec<Worktree> = vec![];
        for mut w in all {
            let Some(r) = repo(&w.repo) else { continue };
            // Pinned or in use: it stays whatever its activity, so don't read its whole tree to find out.
            if !free_to_go(&w) {
                keep.push(w);
                continue;
            }
            let idle = (r.settings.idle_hours.unwrap_or(c.idle_hours) * 3600.0) as i64;
            let grace = (c.session_grace_minutes * 60.0) as i64;
            let recent = (c.evict_grace_minutes * 60.0) as i64;
            let ended = w.session_ended.filter(|t| c.remove_after_session && now - t >= grace);
            // Looking for file writes reads the whole tree, so only do it when the cheap checks say "old".
            let quiet = now - w.last_activity >= recent.min(idle);
            if quiet || ended.is_some() {
                w.last_activity = self.activity(&w);
                self.reg().touch(w.id, w.last_activity)?;
            }
            // Work after the session's end means a person took over.
            if ended.is_some_and(|t| w.last_activity <= t + 60) {
                plan(&w, r, format!("its {} session ended", agent(&w.creator)), &mut out);
                continue;
            }
            if now - w.last_activity >= idle {
                plan(&w, r, format!("idle for {} h", (now - w.last_activity) / 3600), &mut out);
                continue;
            }
            if now - w.last_activity >= recent && self.merged(r, &w) {
                plan(&w, r, format!("merged into {}", r.main_branch), &mut out);
                continue;
            }
            keep.push(w);
        }

        // Each repo's quota first, then the drive's free space: lowest priority first, then least recently used.
        let mut victims: Vec<&Worktree> = keep.iter().filter(|w| free_to_go(w) && now - w.last_activity >= (c.evict_grace_minutes * 60.0) as i64).collect();
        victims.sort_by_key(|w| (repo(&w.repo).map_or(0, |r| r.settings.priority), w.last_activity));
        let ex = |w: &Worktree| w.exclusive.unwrap_or(0) as f64;
        let mut gone: HashSet<i64> = HashSet::new();
        for r in &repos {
            let Some(b) = r.settings.quota_gb else { continue };
            let mut sum: f64 = keep.iter().filter(|w| w.repo == r.id).map(ex).sum();
            for w in victims.iter().filter(|w| w.repo == r.id) {
                if sum <= b * GB { break }
                sum -= ex(w);
                gone.insert(w.id);
                plan(w, r, format!("{} is over its {b} GB worktree space limit", r.name), &mut out);
            }
            if sum > b * GB {
                out.alerts.push(format!("{}: worktrees use {:.1} GB of the {b} GB space limit, and every worktree left is pinned or in use", r.name, sum / GB));
            }
        }
        let freed: f64 = keep.iter().filter(|w| gone.contains(&w.id)).map(ex).sum();
        let mut free = crate::compact::real_space(&c)?.0 as f64 + freed;
        for w in &victims {
            if free >= c.free_floor_gb * GB { break }
            if !gone.insert(w.id) { continue }
            free += ex(w);
            plan(w, repo(&w.repo).unwrap(), format!("less than {} GB free", c.free_floor_gb), &mut out);
        }
        if free < c.free_floor_gb * GB {
            out.alerts.push(format!("only {:.1} GB is free on the drive, and no worktree can be removed", free / GB));
        }
        Ok(out)
    }

    /// Merged means it had commits of its own, all of them are in the main branch, and nothing is
    /// uncommitted. A new worktree with no commits is not "merged".
    fn merged(&self, r: &Repo, w: &Worktree) -> bool {
        let (Ok(head), Ok(main)) = (git::rev(&w.path, "HEAD"), git::branch_tip(&r.path, &r.main_branch)) else { return false };
        w.own_branch && head != w.base && git::ok(&r.path, &["merge-base", "--is-ancestor", &head, &main]) && git::is_dirty(&w.path).is_ok_and(|d| !d)
    }

    pub fn gc(&self) -> Result<GcReport> {
        // If the drive isn't mounted every folder looks deleted. root() stops us right here.
        self.root()?;
        let Some(_one) = self.claim("gc") else { return Ok(GcReport::default()) };
        let mut errors = vec![];
        if let Err(e) = self.reconcile() {
            errors.push(format!("{e:#}"));
        }
        let keep = (self.config().trash_days * 86400.0) as i64;
        for t in self.reg().trash()?.into_iter().filter(|t| self.now() - t.created >= keep) {
            match self.delete_trash(&t) {
                Ok(()) => self.log("trash-expired", &t.name),
                Err(e) => errors.push(format!("{e:#}")),
            }
        }
        let mut rep = self.gc_plan()?;
        for p in &rep.planned {
            match self.remove(p.id, None, &p.why) {
                Ok(r) => rep.removed.push(r),
                Err(e) => {
                    self.log("gc-failed", &format!("{}/{}: {e:#}", p.repo, p.name));
                    errors.push(format!("{}: {e:#}", p.name));
                }
            }
        }
        rep.errors = errors;
        Ok(rep)
    }

    /// Bring registry, git and disk back in line after something changed them outside wtm.
    fn reconcile(&self) -> Result<()> {
        let now = self.now();
        let grace = (self.config().orphan_grace_minutes * 60.0) as i64;
        for r in self.reg().repos()? {
            let known = self.reg().worktrees()?;
            for w in known.iter().filter(|w| w.repo == r.id && w.state == "active" && !w.path.exists()) {
                if let Some(_b) = self.claim(format!("wt:{}", w.id)) {
                    self.forget(w)?;
                }
            }
            let mine: HashSet<String> = known.iter().map(|w| cow::path_key(&w.path)).collect();
            for e in std::fs::read_dir(r.dir.join("wt"))?.flatten() {
                let p = e.path();
                if mine.contains(&cow::path_key(&p)) {
                    continue;
                }
                if now - self.reg().orphan_since(&p, now)? >= grace {
                    self.trash_orphan(&r, &p)?;
                    self.reg().forget_orphan(&p)?;
                }
            }
            // Git entries whose folder in the wtm area is gone.
            for g in git::worktrees(&r.path)?.into_iter().skip(1) {
                if cow::is_inside(&g.path, &r.dir.join("wt")) && !g.path.exists() && !mine.contains(&cow::path_key(&g.path)) {
                    let _ = git::run(&r.path, &["worktree", "remove", "--force", "--force", &g.path.to_string_lossy()]);
                }
            }
        }
        Ok(())
    }

    /// wtm doesn't know what an unregistered folder holds, so it moves it to the trash whole.
    fn trash_orphan(&self, r: &Repo, p: &Path) -> Result<()> {
        let name = p.file_name().unwrap().to_string_lossy().to_string();
        let to: PathBuf = r.dir.join("trash").join(format!("orphan-{name}-{}", self.now()));
        std::fs::rename(p, &to).with_context(|| format!("orphaned folder {} is in use", p.display()))?;
        self.reg().add_trash(&r.id, &name, &to, "", None, self.now())?;
        self.log("orphan", &format!("{}/{name} moved to the archive", r.name));
        Ok(())
    }

    /// Refresh the first golden that fell too far behind. Meant for when the machine is idle.
    pub fn refresh_stale(&self) -> Result<()> {
        let n = self.config().refresh_after_commits;
        if n == 0 || self.building() {
            return Ok(());
        }
        self.root()?;
        for r in self.reg().repos()? {
            for g in self.reg().goldens(&r.id)?.into_iter().filter(|g| g.state == "ready") {
                let tip = git::branch_tip(&r.path, &g.branch)?;
                let behind: u64 = git::run(&r.path, &["rev-list", "--count", &format!("{}..{tip}", g.commit)])?.parse()?;
                if behind >= n {
                    return self.refresh_golden(&r.id, &g.branch).map(|_| ());
                }
            }
        }
        Ok(())
    }

    // ---- worktrees wtm didn't make ----

    /// Worktrees git has for the repo that wtm didn't make: Claude Code's own when its hooks
    /// weren't used, or ones made by hand. They are full checkouts, and wtm never removes them
    /// by itself. Anything in the repo's wtm folder (goldens, its own worktrees) is left out.
    pub fn strays(&self, r: &Repo, wts: &[Worktree]) -> Result<Vec<Stray>> {
        self.strays_from(r, wts, git::worktrees(&r.path)?)
    }

    fn strays_from(&self, r: &Repo, wts: &[Worktree], list: Vec<git::GitWorktree>) -> Result<Vec<Stray>> {
        let known: HashSet<String> = wts.iter().filter(|w| w.repo == r.id && w.state != "removed").map(|w| cow::path_key(&w.path)).collect();
        let sizes = self.stray_sizes.lock().unwrap();
        Ok(list.into_iter().skip(1)
            .filter(|g| g.path.is_dir() && !cow::is_inside(&g.path, &r.dir) && !known.contains(&cow::path_key(&g.path)))
            .map(|g| {
                let m = sizes.get(&cow::path_key(&g.path));
                Stray { path: g.path, branch: g.branch, head: g.head, exclusive: m.map(|m| m.0.exclusive), dirty: m.map(|m| m.1), measured: m.map(|m| m.2) }
            })
            .collect())
    }

    /// Measure the strays whose numbers are older than `max_age` seconds, and forget the ones
    /// that are gone. Slow for a big tree, so only the background loop calls it.
    pub fn measure_strays(&self, max_age: i64) -> Result<()> {
        self.root()?;
        let wts = self.reg().worktrees()?;
        let mut now_stray = HashSet::new();
        for r in self.reg().repos()? {
            let Ok(list) = self.strays(&r, &wts) else { continue };
            for s in list {
                let key = cow::path_key(&s.path);
                now_stray.insert(key.clone());
                if s.measured.is_some_and(|t| self.now() - t < max_age) {
                    continue;
                }
                let Ok(u) = cow::tree_usage(&s.path) else { continue };
                let dirty = git::is_dirty(&s.path).unwrap_or(false);
                self.stray_sizes.lock().unwrap().insert(key, (u, dirty, self.now()));
            }
        }
        self.stray_sizes.lock().unwrap().retain(|k, _| now_stray.contains(k));
        Ok(())
    }

    /// Delete a worktree wtm didn't make. As with its own: programs in it are stopped, and what
    /// git can't give back goes to the trash first. Its branch stays, since wtm didn't make it.
    pub fn remove_stray(&self, path: &Path, caller: Option<u32>) -> Result<Removed> {
        self.root()?;
        let r = self.repo_for_path(path)?.context("that folder isn't a worktree of a repo wtm manages")?;
        let key = cow::path_key(path);
        let s = self.strays(&r, &self.reg().worktrees()?)?.into_iter().find(|s| cow::path_key(&s.path) == key)
            .with_context(|| format!("{} isn't a worktree that wtm didn't make", path.display()))?;
        let _busy = self.claim(format!("stray:{key}")).context("this worktree is already being removed")?;
        let name = s.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "worktree".into());
        let mut t = Timing::default();
        let res = self.remove_stray_timed(&r, &s, &key, &name, caller, &mut t);
        match &res {
            Ok(x) => self.record("remove-stray", &r.name, &s.path.to_string_lossy(), &t, Ok(if x.archived.is_some() { "changes archived" } else { "" })),
            Err(e) => self.record("remove-stray", &r.name, &s.path.to_string_lossy(), &t, Err(e)),
        }
        res
    }

    fn remove_stray_timed(&self, r: &Repo, s: &Stray, key: &str, name: &str, caller: Option<u32>, t: &mut Timing) -> Result<Removed> {
        let (r, name) = (r.clone(), name.to_string());
        let _ = git::run(&s.path, &["fsmonitor--daemon", "stop"]);
        let keep = caller.map(procs::ancestry).unwrap_or_default();
        let mut stopped = procs::release(&s.path, &keep, Duration::from_secs(2), false)?;
        t.lap("stop programs");
        // Commits that only this worktree has are those its branch doesn't share with the main one.
        let base = git::branch_tip(&r.path, &r.main_branch).unwrap_or_else(|_| s.head.clone());
        let archived = self.archive_tree(&r, &s.path, &name, &base, s.branch.as_deref(), &format!("stray-{name}-{}", self.now()))?;
        t.lap("archive");
        // Next to it, so the rename stays on its drive; it fails as a whole while anything is open inside.
        let staged = s.path.with_file_name(format!(".{name}.wtm-del-{}", self.now()));
        let mut moved = crate::engine::rename_retry(&s.path, &staged, 3);
        let mut held = None;
        if moved.is_err() {
            match procs::release(&s.path, &keep, Duration::from_secs(2), true) {
                Ok(x) => stopped.extend(x),
                Err(e) => held = Some(e),
            }
            if held.is_none() {
                moved = crate::engine::rename_retry(&s.path, &staged, 15);
            }
        }
        if let Err(e) = moved {
            if let Some(p) = &archived {
                self.drop_archive(p)?;
            }
            return Err(held.unwrap_or_else(|| {
                let h: Vec<_> = procs::holders(&s.path, true).iter().map(|p| format!("{} ({})", p.name, p.pid)).collect();
                let who = if h.is_empty() { "another program, maybe a terminal opened in it".into() } else { h.join(", ") };
                anyhow!(e).context(format!("{} is in use by {who}", s.path.display()))
            }));
        }
        t.lap("move away");
        let _ = git::run(&r.path, &["worktree", "remove", "--force", "--force", &s.path.to_string_lossy()]);
        self.stray_sizes.lock().unwrap().remove(key);
        cow::remove_tree(&staged)?;
        t.lap("delete");
        self.log("remove", &format!("{}: {} (made outside wtm){}", r.name, s.path.display(), if archived.is_some() { ", changes archived" } else { "" }));
        Ok(Removed { name, archived, stopped })
    }

    /// `git fetch` from every remote, so goldens can tell how far behind they are.
    pub fn fetch(&self, key: &str) -> Result<()> {
        let r = self.find_repo(key)?;
        if git::run(&r.path, &["remote"])?.is_empty() {
            bail!("{} has no remote to fetch from", r.name);
        }
        let _busy = self.claim(format!("fetch:{}", r.id)).context("this repo is already being fetched")?;
        let t = Timing::default();
        let res = git::run(&r.path, &["fetch", "--all", "--prune", "--quiet"]);
        self.record("fetch", &r.name, "", &t, res.as_ref().map(|_| "").map_err(|e| e));
        res?;
        self.log("fetch", &r.name);
        Ok(())
    }

    // ---- what the GUI and `wtm status` show ----

    /// After a change: the next `status` asks git again.
    pub fn forget_status_cache(&self) {
        *self.status_cache.lock().unwrap() = StatusCache::default();
    }

    pub fn status(&self) -> Result<Status> {
        let c = self.config();
        let root_error = self.root().err().map(|e| format!("{e:#}"));
        let mut s = Status { root: c.root.clone(), error: root_error, ..Default::default() };
        if s.error.is_none() {
            (s.free, s.total) = crate::compact::real_space(&c)?;
        }
        let wts = self.reg().worktrees()?;
        let logs = self.reg().logs(500)?;
        for r in self.reg().repos()? {
            let own: Vec<u64> = wts.iter().filter(|w| w.repo == r.id).filter_map(|w| w.exclusive).collect();
            let exclusive: u64 = own.iter().sum();
            let quota = r.settings.quota_gb.map(|q| (q * GB) as u64);
            let room = quota.unwrap_or(u64::MAX).saturating_sub(exclusive).min(s.free.saturating_sub((c.free_floor_gb * GB) as u64));
            if s.error.is_none() && quota.is_some_and(|q| exclusive as f64 > 0.9 * q as f64) {
                s.alerts.push(format!("{}: worktrees use more than 90% of the space limit", r.name));
            }
            let mut goldens = self.reg().goldens(&r.id)?;
            for g in goldens.iter_mut().filter(|g| g.state == "ready") {
                let key = format!("{}:{}", g.id, g.commit);
                let cached = self.status_cache.lock().unwrap().behind.get(&key).filter(|x| x.0.elapsed() < STATUS_TTL).map(|x| x.1);
                g.behind = cached.unwrap_or_else(|| {
                    let b = git::branch_tip(&r.path, &g.branch).ok()
                        .and_then(|tip| git::run(&r.path, &["rev-list", "--count", &format!("{}..{tip}", g.commit)]).ok()?.parse().ok());
                    self.status_cache.lock().unwrap().behind.insert(key, (Instant::now(), b));
                    b
                });
                g.spares = Some(self.spare_count(&r, g));
                // Its build failed when it was made: new worktrees start with incomplete build output.
                let pre = format!("{} {}: ", r.name, g.branch);
                g.note = logs.iter().take_while(|l| l.time >= g.created).find(|l| l.action == "golden-build-failed" && l.detail.starts_with(&pre))
                    .map(|l| l.detail[pre.len()..].to_string());
            }
            // Every few seconds from the app, so no git process: the main checkout holds the git folder.
            let d = r.path.join(".git");
            let locks = git::stale_locks(&d);
            let git_locks: Vec<String> = locks.iter().map(|l| l.0.clone()).collect();
            if !locks.is_empty() {
                s.alerts.push(format!("{}: {}", r.name, git::locks_text(&d, &locks)));
            }
            let cached = self.status_cache.lock().unwrap().worktrees.get(&r.id).filter(|x| x.0.elapsed() < STATUS_TTL).map(|x| x.1.clone());
            let list = cached.or_else(|| {
                let l = git::worktrees(&r.path).ok()?;
                self.status_cache.lock().unwrap().worktrees.insert(r.id.clone(), (Instant::now(), l.clone()));
                Some(l)
            });
            let strays = list.map(|l| self.strays_from(&r, &wts, l).unwrap_or_default()).unwrap_or_default();
            if !strays.is_empty() {
                let known: Vec<u64> = strays.iter().filter_map(|x| x.exclusive).collect();
                let total = known.iter().sum::<u64>() as f64;
                let size = match known.is_empty() {
                    true => String::new(),
                    false if total >= GB => format!(" use {:.1} GB and", total / GB),
                    // Rounded as the app rounds sizes, so the alert and the table agree.
                    false if total < (8u64 << 20) as f64 => format!(" use {:.1} MB and", total / (1u64 << 20) as f64),
                    false => format!(" use {:.0} MB and", total / (1u64 << 20) as f64),
                };
                let n = strays.len();
                s.alerts.push(format!("{}: {n} worktree{} that wtm didn't make{size} {} never removed automatically",
                    r.name, if n > 1 { "s" } else { "" }, if n > 1 { "are" } else { "is" }));
            }
            s.repos.push(RepoStatus {
                goldens,
                strays,
                git_locks,
                fetched: Some(mtime(&r.path.join(".git").join("FETCH_HEAD"))).filter(|t| *t > 0),
                worktrees: wts.iter().filter(|w| w.repo == r.id).map(|w| Worktree { health: Some(self.health(w)), ..w.clone() }).collect(),
                exclusive, quota,
                fits: (!own.is_empty()).then(|| room / (exclusive / own.len() as u64).max(1 << 20)),
                repo: r,
            });
        }
        s.exclusive = s.repos.iter().map(|r| r.exclusive).sum();
        s.breakdown = self.breakdown.lock().unwrap().clone();
        s.trash = self.reg().trash()?;
        if s.error.is_none() {
            if let Some(d) = crate::compact::status(self)?.filter(|d| (d.host_free as f64) < c.host_floor_gb * GB) {
                let then = if !d.can_compact { "; run wtm drive enable-compact to let wtm give space back" } else if crate::compact::pressure(&d, c.host_floor_gb) { "; wtm gives space back as soon as nothing uses the Dev Drive" } else { "" };
                s.alerts.push(format!("Only {:.0} GB is free on the drive that holds {}{then}", d.host_free as f64 / GB, d.file.display()));
            }
        }
        if s.error.is_none() && (s.free as f64) < c.free_floor_gb * GB {
            s.alerts.push(format!("Less than {} GB is free on the drive", c.free_floor_gb));
        }
        Ok(s)
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Status {
    pub root: PathBuf,
    pub error: Option<String>,
    pub free: u64,
    pub total: u64,
    pub exclusive: u64,
    pub alerts: Vec<String>,
    pub repos: Vec<RepoStatus>,
    pub trash: Vec<crate::registry::TrashItem>,
    /// What takes the rest of the drive. None until the background loop has measured it.
    #[serde(default)]
    pub breakdown: Option<crate::usage::Breakdown>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RepoStatus {
    pub repo: Repo,
    pub goldens: Vec<crate::registry::Golden>,
    pub worktrees: Vec<Worktree>,
    pub exclusive: u64,
    pub quota: Option<u64>,
    /// About how many more worktrees of the usual size fit.
    pub fits: Option<u64>,
    /// Worktrees git has that wtm didn't make.
    #[serde(default)]
    pub strays: Vec<Stray>,
    /// When the repo was last fetched.
    #[serde(default)]
    pub fetched: Option<i64>,
    /// Stale lock files that keep git from cleaning up.
    #[serde(default)]
    pub git_locks: Vec<String>,
}

/// A worktree git has for a repo but wtm didn't make. It's a full checkout, not a clone.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Stray {
    pub path: PathBuf,
    pub branch: Option<String>,
    pub head: String,
    /// What deleting it would free; None until the background loop has measured it.
    pub exclusive: Option<u64>,
    /// It has uncommitted changes or untracked files (as of `measured`).
    pub dirty: Option<bool>,
    pub measured: Option<i64>,
}
