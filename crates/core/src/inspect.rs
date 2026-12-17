//! Read-only look at a repo before setup.
use crate::config::{RepoSettings, GB};
use crate::engine::Engine;
use crate::{cow, git};
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Level {
    Ok,
    Warning,
    Blocker,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Check {
    pub name: String,
    pub level: Level,
    pub detail: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FoundWorktree {
    pub path: PathBuf,
    pub branch: Option<String>,
    pub dirty: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Inspection {
    /// The main checkout, also when a subfolder or a linked worktree was picked.
    pub path: PathBuf,
    pub id: String,
    pub main_branch: String,
    /// Other branches that differ from main a lot and are still worked on.
    pub long_lived: Vec<String>,
    pub worktrees: Vec<FoundWorktree>,
    pub git_bytes: u64,
    pub tree_bytes: u64,
    /// Build output: what a worktree costs once it has rebuilt everything.
    pub build_bytes: u64,
    pub settings: RepoSettings,
    /// What could be picked as the main one. None of them is built unless chosen.
    pub solutions: Vec<String>,
    pub projects: Vec<String>,
    pub can_clone: bool,
    /// Where NuGet keeps packages for this repo, if it is a .NET repo.
    #[serde(default)]
    pub packages: Option<PathBuf>,
    pub enrolled: bool,
    pub checks: Vec<Check>,
}

fn names(dir: &Path) -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
    v.sort();
    v
}

fn solutions(dir: &Path) -> Vec<String> {
    let has = |n: &str, e: &[&str]| e.iter().any(|e| n.to_lowercase().ends_with(e));
    let top = names(dir);
    let sln: Vec<String> = top.iter().filter(|n| has(n, &[".sln", ".slnx"])).cloned().collect();
    if !sln.is_empty() {
        return sln;
    }
    let proj: Vec<String> = top.iter().filter(|n| has(n, &[".csproj", ".fsproj", ".vbproj"])).cloned().collect();
    if !proj.is_empty() {
        return proj;
    }
    top.iter().filter(|n| !n.starts_with('.') && dir.join(n).is_dir())
        .flat_map(|d| names(&dir.join(d)).into_iter().filter(|n| has(n, &[".sln", ".slnx"])).map(move |n| format!("{d}/{n}")))
        .collect()
}

pub fn is_dotnet(dir: &Path) -> bool {
    !solutions(dir).is_empty()
}

pub fn detect(dir: &Path) -> RepoSettings {
    if is_dotnet(dir) { RepoSettings::dotnet() } else { RepoSettings::default() }
}

/// For the solution or project the user picked: wtm can't know which one matters.
pub fn build_lines(solution: &str) -> Vec<String> {
    vec![format!("dotnet restore \"{solution}\""), format!("dotnet build \"{solution}\" --no-restore -nr:false -p:UseSharedCompilation=false")]
}

fn gb(n: u64) -> String {
    if n < GB { format!("{:.1} MB", n as f64 / 1048576.0) } else { format!("{:.1} GB", n as f64 / GB as f64) }
}

/// The 15 branches with the newest commits. In an old repo a branch's commit may be gone, which
/// makes sorting by date fail; those branches are left out, and setup drops them from the copy.
fn recent_branches(dir: &Path) -> Result<String> {
    const SORTED: [&str; 4] = ["for-each-ref", "--sort=-committerdate", "--count=15", "--format=%(refname)"];
    const WHERE: [&str; 2] = ["refs/remotes/origin", "refs/heads"];
    if let Ok(r) = git::run(dir, &[&SORTED[..], &WHERE[..]].concat()) {
        return Ok(r);
    }
    let all = git::run(dir, &[&["for-each-ref", "--format=%(objectname) %(refname)"][..], &WHERE[..]].concat())?;
    let mut whole: Vec<&str> = vec![];
    let mut len = 0;
    for (sha, r) in all.lines().filter_map(|l| l.split_once(' ')) {
        // Each name goes on the command line, which Windows limits to 32,767 characters.
        if len + r.len() > 24_000 {
            break;
        }
        if git::ok(dir, &["cat-file", "-e", &format!("{sha}^{{commit}}")]) {
            whole.push(r);
            len += r.len() + 1;
        }
    }
    if whole.is_empty() {
        return Ok(String::new());
    }
    git::run(dir, &[&SORTED[..], &whole[..]].concat())
}

pub fn inspect(picked: &Path, eng: Option<&Engine>) -> Result<Inspection> {
    let trees = git::worktrees(picked).with_context(|| format!("{} is not in a git repo", picked.display()))?;
    let path = trees[0].path.clone();
    let mut checks: Vec<Check> = vec![];
    let mut add = |name: &str, level: Level, detail: String| checks.push(Check { name: name.into(), level, detail });
    use Level::*;

    let bare = git::run(&path, &["rev-parse", "--is-bare-repository"])? == "true";
    let id = Engine::repo_id(&path)?;
    add("Repo", if bare { Blocker } else { Ok }, if bare { "a bare repo has no files to build".into() } else { path.display().to_string() });
    if cow::path_key(picked) != cow::path_key(&path) {
        add("Folder", Warning, format!("you picked {}; wtm uses the main checkout", picked.display()));
    }

    let dirty = git::run(&path, &["status", "--porcelain"])?.lines().count();
    let stashes = git::run(&path, &["stash", "list"])?.lines().count();
    let ahead: Vec<String> = git::run(&path, &["for-each-ref", "--format=%(refname:short) %(upstream:track)", "refs/heads"])?
        .lines().filter(|l| l.contains("ahead")).map(|l| l.split(' ').next().unwrap().to_string()).collect();
    let busy: Vec<&str> = ["MERGE_HEAD", "rebase-merge", "rebase-apply", "CHERRY_PICK_HEAD", "index.lock"].into_iter().filter(|f| path.join(".git").join(f).exists()).collect();
    if !busy.is_empty() {
        add("Work in progress", Blocker, format!("finish or abort it first (.git/{})", busy.join(", ")));
    }
    add("Uncommitted work", Ok, format!("{dirty} changed files, {stashes} stashes, {} branches with unpushed commits; all of it is copied", ahead.len()));

    let worktrees: Vec<FoundWorktree> = trees[1..].iter().filter(|w| w.path.exists())
        .map(|w| FoundWorktree { path: w.path.clone(), branch: w.branch.clone(), dirty: git::is_dirty(&w.path).unwrap_or(true) }).collect();
    if !worktrees.is_empty() {
        add("Worktrees", Warning, format!("{} existing, {} with changes; choose which to bring along", worktrees.len(), worktrees.iter().filter(|w| w.dirty).count()));
    }

    let main_branch = git::main_branch(&path)?;
    let main = git::branch_tip(&path, &main_branch)?;
    let mut long_lived = vec![];
    let refs = recent_branches(&path)?;
    for r in refs.lines() {
        let b = r.trim_start_matches("refs/remotes/origin/").trim_start_matches("refs/heads/").to_string();
        let stable = ["release", "stable", "hotfix", "support", "lts", "develop", "dev"].iter().any(|k| b.to_lowercase().split(['/', '-', '_', '.']).any(|p| p == *k));
        if b != main_branch && b != "HEAD" && stable && !long_lived.contains(&b) && git::diff_size(&path, &main, r).unwrap_or(0) > 0 {
            long_lived.push(b);
        }
    }

    let settings = detect(&path);
    let crate::quota::Sizes { git_bytes, tree_bytes, build_bytes } = crate::quota::sizes(&path, &settings.exclude)?;
    add("Size", Ok, format!("{} of files, {} of it build output; {} of git data", gb(tree_bytes), gb(build_bytes), gb(git_bytes)));

    let common = git::common_dir(&path)?;
    let locks = git::stale_locks(&common);
    if !locks.is_empty() {
        add("Git data", Warning, format!("{}. The copy on the Dev Drive is made without it", git::locks_text(&common, &locks)));
    }
    if let Some(n) = crate::usage::packs(&path).filter(|n| *n > 50) {
        add("Git data", Warning, format!("{n} pack files: git hasn't cleaned up its object store in a while. 'git maintenance run --task=incremental-repack' \
            tidies it with little extra space; 'git repack -d --cruft' does more, but needs room for a second copy while it runs"));
    }
    let packages = is_dotnet(&path).then(|| crate::packages::folder(&path));
    if path.join(".gitmodules").exists() {
        add("Submodules", Warning, "submodule folders stay empty in new worktrees; add 'git submodule update --init' to post_create".into());
    }
    if std::fs::read_to_string(path.join(".gitattributes")).unwrap_or_default().contains("filter=lfs") {
        add("Git LFS", Warning, "files are cloned from the base checkout; branches with other LFS files download them on create".into());
    }
    if git::run(&path, &["config", "--get", "core.sparseCheckout"]).unwrap_or_default() == "true" {
        add("Sparse checkout", Blocker, "not supported: the base checkout would miss files".into());
    }
    let longest = git::run(&path, &["ls-files"])?.lines().map(|l| l.chars().count()).max().unwrap_or(0);
    // <root>\<repo, 27>\wt\<name, up to 64>\<file>
    let root = eng.map(|e| e.config().root).filter(|r| !r.as_os_str().is_empty()).unwrap_or_else(|| PathBuf::from(r"W:\wt"));
    let total = root.as_os_str().len() + 1 + 27 + 4 + 64 + 1 + longest;
    add("Long paths", if total > 259 { Warning } else { Ok }, if total > 259 {
        format!("up to {total} characters; needs Windows long paths turned on, and some tools may still fail")
    } else {
        format!("up to {total} characters")
    });

    add("Build output", Ok, if build_bytes > 0 {
        "worktrees start with the output that's here now; wtm doesn't need to build".into()
    } else {
        "none here, so worktrees start without it; build what you use first if you want it in every worktree".into()
    });
    let files = String::from_utf8_lossy(&git::raw(&path, &["ls-files", "-z"])?).into_owned();
    let tracked = |ends: &[&str]| -> Vec<String> {
        let mut v: Vec<String> = files.split('\0').filter(|f| ends.iter().any(|e| f.to_lowercase().ends_with(e))).map(String::from).collect();
        v.sort_by_key(|f| (f.matches('/').count(), f.to_lowercase()));
        v
    };
    let (solutions, projects) = (tracked(&[".sln", ".slnx"]), tracked(&[".csproj", ".fsproj", ".vbproj"]));

    let (fs, _) = cow::volume_info(&path)?;
    let can_clone = fs == "ReFS" && cow::volume_root(&path)? == cow::volume_root(&root).unwrap_or_default();
    add("Drive", Ok, if can_clone { "already on the wtm drive".into() } else { format!("{fs}; the repo will be copied to the wtm Dev Drive") });
    let build = windows_build();
    add("Windows", if build >= 26100 { Ok } else { Blocker }, format!("build {build}{}", if build >= 26100 { "" } else { "; wtm needs Windows 11 24H2 or later" }));
    let enrolled = match eng { Some(e) => e.reg().repos()?.iter().any(|r| r.id == id), None => false };
    if enrolled {
        add("Enrolled", Blocker, "wtm already manages this repo".into());
    }
    Result::Ok(Inspection { path, id, main_branch, long_lived, worktrees, git_bytes, tree_bytes, build_bytes, settings, solutions, projects, can_clone, enrolled, checks, packages })
}

pub fn windows_build() -> u32 {
    sysinfo::System::kernel_version().and_then(|v| v.parse().ok()).unwrap_or(0)
}
