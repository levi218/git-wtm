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

/// A command-line tool by name: what `var` names (tests use a script), else the first of `names`
/// on PATH or the PATH Windows has saved, as the daemon may have started before it was installed.
/// `az` is a .cmd, which Windows only finds with its full name.
fn tool(var: &str, names: &[&str]) -> Option<Command> {
    let exe = match std::env::var_os(var) {
        Some(p) => std::path::PathBuf::from(p),
        None => {
            let mut dirs = git::split_path(&std::env::var("PATH").unwrap_or_default());
            for machine in [false, true] {
                dirs.extend(git::split_path(&git::saved_path(machine).unwrap_or_default()));
            }
            dirs.iter().flat_map(|d| names.iter().map(move |n| d.join(n))).find(|p| p.is_file())?
        }
    };
    let mut c = Command::new(exe);
    c.creation_flags(git::CREATE_NO_WINDOW | crate::queue::priority_flags()).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null());
    Some(c)
}

/// Runs a program for at most `limit`, and gives its output if it succeeded.
fn output(mut c: Command, limit: Duration) -> Option<String> {
    let _turn = crate::queue::slot();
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

/// Where a repo's pull requests live, from the URL of its `origin`.
#[derive(Debug, PartialEq)]
pub enum Host {
    GitHub,
    /// Organization URL, project and repo as az wants them; the last two also as they appear in
    /// URLs, still percent-encoded.
    Azure { org: String, project: String, repo: String, project_url: String, repo_url: String },
}

fn unpercent(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        match (b[i], s.get(i + 1..i + 3).and_then(|h| u8::from_str_radix(h, 16).ok())) {
            (b'%', Some(x)) => { out.push(x); i += 3; }
            (c, _) => { out.push(c); i += 1; }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Azure DevOps remotes: https://dev.azure.com/{org}/{project}/_git/{repo},
/// https://{org}.visualstudio.com/[DefaultCollection/]{project}/_git/{repo}, and the SSH forms
/// git@ssh.dev.azure.com:v3/{org}/{project}/{repo} and {org}@vs-ssh.visualstudio.com:v3/{org}/{project}/{repo}.
/// Anything else is taken to be GitHub.
pub fn host(remote: &str) -> Host {
    let u = remote.trim().trim_end_matches('/').trim_end_matches(".git");
    let parts = |s: &str| s.split('/').filter(|p| !p.is_empty()).map(String::from).collect::<Vec<_>>();
    let azure = |org: String, project: &str, repo: &str| Host::Azure {
        org, project: unpercent(project), repo: unpercent(repo), project_url: project.to_string(), repo_url: repo.to_string(),
    };
    let lower = u.to_ascii_lowercase();
    if let Some(i) = lower.find(":v3/").filter(|_| lower.contains("ssh.dev.azure.com") || lower.contains("vs-ssh.visualstudio.com")) {
        if let [org, project, repo] = &parts(&u[i + 4..])[..] {
            let org_url = if lower.contains("visualstudio.com") { format!("https://{org}.visualstudio.com") } else { format!("https://dev.azure.com/{org}") };
            return azure(org_url, project, repo);
        }
    }
    let Some(rest) = u.split_once("://").map(|x| x.1) else { return Host::GitHub };
    // Drop a user name: https://org@dev.azure.com/...
    let rest = rest.rsplit_once('@').filter(|(a, _)| !a.contains('/')).map_or(rest, |x| x.1);
    let p = parts(rest);
    let host = p.first().map(|h| h.to_ascii_lowercase()).unwrap_or_default();
    let Some(g) = p.iter().position(|x| x == "_git") else { return Host::GitHub };
    let Some(repo) = p.get(g + 1) else { return Host::GitHub };
    if host == "dev.azure.com" && g >= 3 {
        return azure(format!("https://dev.azure.com/{}", p[1]), &p[g - 1], repo);
    }
    if host.ends_with(".visualstudio.com") && g >= 2 {
        return azure(format!("https://{host}"), &p[g - 1], repo);
    }
    Host::GitHub
}

fn newest(m: &mut HashMap<String, Pr>, branch: &str, pr: Pr) {
    if m.get(branch).is_none_or(|o| o.number < pr.number) {
        m.insert(branch.to_string(), pr);
    }
}

/// The repo's PRs by head branch, newest kept: from GitHub with `gh`, or from Azure DevOps with
/// `az repos`. None if the tool isn't there, isn't signed in, or doesn't know the repo.
pub fn pull_requests(repo: &Path) -> Option<HashMap<String, Pr>> {
    let remote = git::run(repo, &["remote", "get-url", "origin"]).unwrap_or_default();
    let mut m: HashMap<String, Pr> = HashMap::new();
    match host(&remote) {
        Host::GitHub => {
            let mut c = tool("WTM_GH", &["gh.exe"])?;
            c.current_dir(repo).args(["pr", "list", "--state", "all", "--limit", "200", "--json", "number,state,isDraft,url,headRefName"]);
            let v: serde_json::Value = serde_json::from_str(&output(c, Duration::from_secs(30))?).ok()?;
            for p in v.as_array()? {
                let (Some(b), Some(n)) = (p["headRefName"].as_str(), p["number"].as_u64()) else { continue };
                let state = match (p["state"].as_str().unwrap_or("").to_ascii_lowercase().as_str(), p["isDraft"].as_bool() == Some(true)) {
                    ("open", true) => "draft".to_string(),
                    (s, _) => s.to_string(),
                };
                newest(&mut m, b, Pr { number: n, state, url: p["url"].as_str().unwrap_or("").to_string() });
            }
        }
        Host::Azure { org, project, repo: name, project_url, repo_url } => {
            let mut c = tool("WTM_AZ", &["az.cmd", "az.exe", "az.bat"])?;
            c.current_dir(repo).args(["repos", "pr", "list", "--organization", &org, "--project", &project, "--repository", &name,
                "--status", "all", "--top", "200", "--detect", "false", "--output", "json"]);
            let v: serde_json::Value = serde_json::from_str(&output(c, Duration::from_secs(60))?).ok()?;
            for p in v.as_array()? {
                let (Some(b), Some(n)) = (p["sourceRefName"].as_str(), p["pullRequestId"].as_u64()) else { continue };
                let state = match (p["status"].as_str().unwrap_or(""), p["isDraft"].as_bool() == Some(true)) {
                    ("active", true) => "draft",
                    ("active", false) => "open",
                    ("completed", _) => "merged",
                    ("abandoned", _) => "closed",
                    _ => continue,
                };
                let url = format!("{org}/{project_url}/_git/{repo_url}/pullrequest/{n}");
                newest(&mut m, b.trim_start_matches("refs/heads/"), Pr { number: n, state: state.into(), url });
            }
        }
    }
    Some(m)
}

/// A pull request address wtm may open: GitHub's or Azure DevOps'.
pub fn pr_url_ok(u: &str) -> bool {
    let Some(rest) = u.strip_prefix("https://") else { return false };
    let host = rest.split('/').next().unwrap_or("").to_ascii_lowercase();
    !rest.contains(char::is_whitespace) && (host == "github.com" || host == "dev.azure.com" || host.ends_with(".visualstudio.com"))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn az(org: &str, project: &str, repo: &str, pu: &str) -> Host {
        Host::Azure { org: org.into(), project: project.into(), repo: repo.into(), project_url: pu.into(), repo_url: repo.into() }
    }
    #[test]
    fn hosts() {
        assert_eq!(host("https://github.com/o/r.git"), Host::GitHub);
        assert_eq!(host("git@github.com:o/r.git"), Host::GitHub);
        assert_eq!(host("https://dev.azure.com/acme/Shop%20App/_git/web"), az("https://dev.azure.com/acme", "Shop App", "web", "Shop%20App"));
        assert_eq!(host("https://acme@dev.azure.com/acme/Shop/_git/web"), az("https://dev.azure.com/acme", "Shop", "web", "Shop"));
        assert_eq!(host("https://acme.visualstudio.com/DefaultCollection/Shop/_git/web"), az("https://acme.visualstudio.com", "Shop", "web", "Shop"));
        assert_eq!(host("https://acme.visualstudio.com/Shop/_git/web/"), az("https://acme.visualstudio.com", "Shop", "web", "Shop"));
        assert_eq!(host("git@ssh.dev.azure.com:v3/acme/Shop/web"), az("https://dev.azure.com/acme", "Shop", "web", "Shop"));
        assert_eq!(host("acme@vs-ssh.visualstudio.com:v3/acme/Shop/web"), az("https://acme.visualstudio.com", "Shop", "web", "Shop"));
    }
    #[test]
    fn urls_that_may_be_opened() {
        assert!(pr_url_ok("https://github.com/o/r/pull/3"));
        assert!(pr_url_ok("https://dev.azure.com/acme/Shop/_git/web/pullrequest/9"));
        assert!(pr_url_ok("https://acme.visualstudio.com/Shop/_git/web/pullrequest/9"));
        assert!(!pr_url_ok("http://github.com/o/r/pull/3"));
        assert!(!pr_url_ok("https://evil.example/github.com/"));
        assert!(!pr_url_ok("https://github.com.evil.example/x"));
        assert!(!pr_url_ok("file:///C:/x"));
    }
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
