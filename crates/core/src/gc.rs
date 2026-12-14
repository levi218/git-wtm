//! Housekeeping: decide what to remove, then send it through the safe remove path.
use crate::cow::{self, walk_files};
use crate::engine::{Engine, Removed};
use crate::registry::{Repo, Worktree};
use crate::{git, procs};
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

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
            let idle = (r.settings.idle_hours.unwrap_or(c.idle_hours) * 3600.0) as i64;
            let grace = (c.session_grace_minutes * 60.0) as i64;
            let recent = (c.evict_grace_minutes * 60.0) as i64;
            let ended = w.session_ended.filter(|t| now - t >= grace);
            // Looking for file writes reads the whole tree, so only do it when the cheap checks say "old".
            let quiet = now - w.last_activity >= recent.min(idle);
            if quiet || ended.is_some() {
                w.last_activity = self.activity(&w);
                self.reg().touch(w.id, w.last_activity)?;
            }
            if free_to_go(&w) {
                // Work after the session's end means a person took over.
                if ended.is_some_and(|t| w.last_activity <= t + 60) {
                    plan(&w, r, "its Claude session ended".into(), &mut out);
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
                plan(w, r, format!("{} is over its {b} GB quota", r.name), &mut out);
            }
            if sum > b * GB {
                out.alerts.push(format!("{} uses {:.1} GB of its {b} GB quota, and every worktree left is pinned or in use", r.name, sum / GB));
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
        self.log("orphan", &format!("{}/{name} moved to the trash", r.name));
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

    // ---- what the GUI and `wtm status` show ----

    pub fn status(&self) -> Result<Status> {
        let c = self.config();
        let root_error = self.root().err().map(|e| format!("{e:#}"));
        let mut s = Status { root: c.root.clone(), error: root_error, ..Default::default() };
        if s.error.is_none() {
            (s.free, s.total) = crate::compact::real_space(&c)?;
        }
        let wts = self.reg().worktrees()?;
        for r in self.reg().repos()? {
            let own: Vec<u64> = wts.iter().filter(|w| w.repo == r.id).filter_map(|w| w.exclusive).collect();
            let exclusive: u64 = own.iter().sum();
            let quota = r.settings.quota_gb.map(|q| (q * GB) as u64);
            let room = quota.unwrap_or(u64::MAX).saturating_sub(exclusive).min(s.free.saturating_sub((c.free_floor_gb * GB) as u64));
            if s.error.is_none() && quota.is_some_and(|q| exclusive as f64 > 0.9 * q as f64) {
                s.alerts.push(format!("{}: worktrees use more than 90% of the quota", r.name));
            }
            s.repos.push(RepoStatus {
                goldens: self.reg().goldens(&r.id)?,
                worktrees: wts.iter().filter(|w| w.repo == r.id).cloned().collect(),
                exclusive, quota,
                fits: (!own.is_empty()).then(|| room / (exclusive / own.len() as u64).max(1 << 20)),
                repo: r,
            });
        }
        s.exclusive = s.repos.iter().map(|r| r.exclusive).sum();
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
}
