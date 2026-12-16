//! Is a worktree still in use, or safe to remove? What the worktree table and `wtm status` show.
//!
//! git and the PR lookup are too slow for every `status`, so the background loop fills a cache and
//! `status` reads it. Whether a session is open comes from the registry and is always current.
use crate::engine::Engine;
use crate::registry::{Repo, Worktree};
use crate::{git, procs};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::os::windows::process::CommandExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// A pull request for a worktree's branch, as GitHub has it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Pr {
    pub number: u64,
    /// open | draft | merged | closed
    pub state: String,
    pub url: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Health {
    /// An agent's session in it hasn't ended.
    pub session_open: bool,
    /// Programs that run in it, by name.
    pub running: Vec<String>,
    /// Uncommitted changes or untracked files.
    pub dirty: bool,
    /// Commits that are on no remote branch and not in the main branch.
    pub unpushed: u64,
    /// Its branch is merged into the main branch, by git.
    pub merged: bool,
    /// The newest PR for its branch, if `gh` could tell.
    pub pr: Option<Pr>,
    /// What keeps it from being safe to remove, in words. Empty: nothing would be lost or interrupted.
    pub blockers: Vec<String>,
    /// When git was asked. None: not checked yet.
    pub checked: Option<i64>,
}

/// What the background loop found out with git, per worktree id.
#[derive(Debug, Clone, Default)]
pub(crate) struct Checked {
    running: Vec<String>,
    dirty: bool,
    unpushed: u64,
    merged: bool,
    at: i64,
}

/// PRs by branch name for one repo, and when they were looked up.
#[derive(Debug, Clone, Default)]
pub(crate) struct Prs {
    by_branch: HashMap<String, Pr>,
    at: i64,
}

#[derive(Default)]
pub(crate) struct Cache {
    worktrees: HashMap<i64, Checked>,
    prs: HashMap<String, Prs>,
}

/// GitHub is asked at most this often per repo.
const PR_EVERY: i64 = 300;

fn checked(r: &Repo, w: &Worktree, dirs: &[(procs::Proc, std::path::PathBuf)], now: i64) -> Checked {
    // git that stays in a worktree is the fsmonitor daemon wtm turns on; removal stops it.
    let mut running: Vec<String> = procs::inside(dirs, &w.path).into_iter().map(|p| p.name).filter(|n| !n.eq_ignore_ascii_case("git.exe")).collect();
    running.sort();
    running.dedup();
    let dirty = git::is_dirty(&w.path).unwrap_or(false);
    let main = git::branch_tip(&r.path, &r.main_branch).ok();
    let head = git::rev(&w.path, "HEAD").ok();
    // Reachable from HEAD, but from no remote branch and not from main: lost if the branch went.
    let unpushed = match &main {
        Some(m) => git::run(&w.path, &["rev-list", "--count", "HEAD", "--not", "--remotes", m]).ok().and_then(|s| s.parse().ok()).unwrap_or(0),
        None => 0,
    };
    let merged = match (&head, &main) {
        (Some(h), Some(m)) => *h != w.base && git::ok(&r.path, &["merge-base", "--is-ancestor", h, m]),
        _ => false,
    };
    Checked { running, dirty, unpushed, merged, at: now }
}

/// `gh`, or what `WTM_GH` names (tests use a script).
fn gh() -> Command {
    let mut c = Command::new(std::env::var_os("WTM_GH").unwrap_or("gh".into()));
    c.creation_flags(git::CREATE_NO_WINDOW).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null());
    c
}

/// Runs a program for at most `limit`, and gives its output if it succeeded.
fn output(mut c: Command, limit: Duration) -> Option<String> {
    let mut ch = c.spawn().ok()?;
    let mut out = ch.stdout.take()?;
    let reader = std::thread::spawn(move || {
        let mut s = String::new();
        std::io::Read::read_to_string(&mut out, &mut s).ok().map(|_| s)
    });
    let start = Instant::now();
    loop {
        match ch.try_wait() {
            Ok(Some(st)) => return reader.join().ok().flatten().filter(|_| st.success()),
            Ok(None) if start.elapsed() < limit => std::thread::sleep(Duration::from_millis(50)),
            _ => {
                let _ = ch.kill();
                let _ = ch.wait();
                return None;
            }
        }
    }
}

/// The repo's PRs by head branch, newest kept. None if `gh` isn't there, isn't signed in, or the
/// repo isn't on GitHub.
pub fn pull_requests(repo: &Path) -> Option<HashMap<String, Pr>> {
    let mut c = gh();
    c.current_dir(repo).args(["pr", "list", "--state", "all", "--limit", "200", "--json", "number,state,isDraft,url,headRefName"]);
    let s = output(c, Duration::from_secs(30))?;
    let v: serde_json::Value = serde_json::from_str(&s).ok()?;
    let mut m: HashMap<String, Pr> = HashMap::new();
    for p in v.as_array()? {
        let (Some(b), Some(n)) = (p["headRefName"].as_str(), p["number"].as_u64()) else { continue };
        let state = match (p["state"].as_str().unwrap_or("").to_ascii_lowercase().as_str(), p["isDraft"].as_bool() == Some(true)) {
            ("open", true) => "draft".to_string(),
            (s, _) => s.to_string(),
        };
        let pr = Pr { number: n, state, url: p["url"].as_str().unwrap_or("").to_string() };
        if m.get(b).is_none_or(|o| o.number < n) {
            m.insert(b.to_string(), pr);
        }
    }
    Some(m)
}

/// In words, what makes removing it a loss or an interruption. Removal archives uncommitted work
/// and keeps branches with commits, so none of these lose work for good; they say it isn't done.
fn blockers(h: &Health) -> Vec<String> {
    let mut v = vec![];
    if h.session_open {
        v.push("its agent session is still open".into());
    }
    if !h.running.is_empty() {
        v.push(format!("{} runs in it", h.running.join(", ")));
    }
    if h.dirty {
        v.push("it has uncommitted changes".into());
    }
    if h.unpushed > 0 {
        v.push(format!("{} commit{} not pushed", h.unpushed, if h.unpushed == 1 { " is" } else { "s are" }));
    }
    if let Some(p) = h.pr.as_ref().filter(|p| p.state == "open" || p.state == "draft") {
        v.push(format!("PR #{} is {}", p.number, if p.state == "draft" { "a draft" } else { "open" }));
    }
    v
}

impl Engine {
    /// Ask git (and GitHub, at most every few minutes) about the worktrees last checked more than
    /// `max_age` seconds ago.
    pub fn check_all(&self, max_age: i64) -> anyhow::Result<()> {
        self.root()?;
        let now = self.now();
        let repos = self.reg().repos()?;
        let wts: Vec<Worktree> = self.reg().worktrees()?.into_iter().filter(|w| w.state == "active" && w.path.exists()).collect();
        let stale: Vec<&Worktree> = {
            let c = self.health.lock().unwrap();
            wts.iter().filter(|w| c.worktrees.get(&w.id).is_none_or(|x| now - x.at >= max_age)).collect()
        };
        let dirs = if stale.is_empty() { vec![] } else { procs::working_dirs() };
        for w in stale {
            let Some(r) = repos.iter().find(|r| r.id == w.repo) else { continue };
            let x = checked(r, w, &dirs, now);
            self.health.lock().unwrap().worktrees.insert(w.id, x);
        }
        for r in &repos {
            let due = wts.iter().any(|w| w.repo == r.id && w.branch.is_some())
                && self.health.lock().unwrap().prs.get(&r.id).is_none_or(|p| max_age == 0 || now - p.at >= PR_EVERY);
            if due {
                // A failed lookup is remembered too, so a repo without gh isn't asked every round.
                let by_branch = pull_requests(&r.path).unwrap_or_default();
                self.health.lock().unwrap().prs.insert(r.id.clone(), Prs { by_branch, at: now });
            }
        }
        let live: std::collections::HashSet<i64> = wts.iter().map(|w| w.id).collect();
        self.health.lock().unwrap().worktrees.retain(|id, _| live.contains(id));
        Ok(())
    }

    /// What is known about a worktree right now.
    pub fn health(&self, w: &Worktree) -> Health {
        let c = self.health.lock().unwrap();
        let x = c.worktrees.get(&w.id);
        let pr = w.branch.as_ref().and_then(|b| c.prs.get(&w.repo)?.by_branch.get(b).cloned());
        let mut h = Health {
            session_open: w.session.is_some() && w.session_ended.is_none(),
            running: x.map(|x| x.running.clone()).unwrap_or_default(),
            dirty: x.is_some_and(|x| x.dirty),
            unpushed: x.map_or(0, |x| x.unpushed),
            merged: x.is_some_and(|x| x.merged) || pr.as_ref().is_some_and(|p| p.state == "merged"),
            pr,
            blockers: vec![],
            checked: x.map(|x| x.at),
        };
        h.blockers = blockers(&h);
        h
    }
}
