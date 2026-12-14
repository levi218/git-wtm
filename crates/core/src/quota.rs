//! How much space a repo's worktrees may use: a suggestion from the repo's build output and the drive.
use crate::config::GB;
use crate::engine::Engine;
use crate::setup::{in_place, Choices};
use crate::{compact, cow, git};
use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::path::Path;

/// Room for this many worktrees that rebuilt everything, if the drive has it.
const REBUILT: u64 = 5;
/// Assumed for a repo whose build output is missing or tiny.
const LEAST: u64 = 2 * GB;

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
pub struct Sizes {
    pub git_bytes: u64,
    pub tree_bytes: u64,
    /// The part of the tree git doesn't track and wtm would clone: nearly all of it build output.
    pub build_bytes: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Advice {
    pub quota_gb: f64,
    /// What one worktree costs once it has rebuilt everything. 0 if the repo has no build output.
    pub rebuilt_bytes: u64,
    /// The copy and the goldens: paid once, not part of the quota.
    pub once_bytes: u64,
    /// Left for this repo's worktrees after that, the free space to keep, and the other repos' quotas.
    pub room_bytes: u64,
}

pub fn sizes(dir: &Path, exclude: &[String]) -> Result<Sizes> {
    let key = |s: &str| s.replace('/', "\\").to_lowercase();
    let tracked: HashSet<String> = git::raw(dir, &["ls-files", "-z"])?.split(|b| *b == 0).map(|f| key(&String::from_utf8_lossy(f))).collect();
    let mut s = Sizes::default();
    let files = cow::walk_files(dir);
    let others = cow::linked_worktrees(dir, &files);
    for (p, m) in files {
        let rel = p.strip_prefix(dir).unwrap_or(&p);
        if rel.starts_with(".git") {
            s.git_bytes += m.len();
            continue;
        }
        s.tree_bytes += m.len();
        if !others.iter().any(|o| rel.starts_with(o)) && !tracked.contains(&key(&rel.to_string_lossy())) && !rel.ancestors().any(|a| cow::excluded(a, exclude)) {
            s.build_bytes += m.len();
        }
    }
    Ok(s)
}

fn suggest(build: u64, room: u64) -> f64 {
    let want = (build.max(LEAST) * REBUILT).div_ceil(GB);
    want.min(room / GB).max(1) as f64
}

/// `once`: what the copy and the goldens will still take from the drive.
pub fn advise(eng: &Engine, free: u64, once: u64, build: u64, repo: Option<&str>) -> Result<Advice> {
    let used = eng.reg().worktrees()?;
    let mut promised = 0;
    for r in eng.reg().repos()?.iter().filter(|r| Some(r.id.as_str()) != repo) {
        let own: u64 = used.iter().filter(|w| w.repo == r.id).filter_map(|w| w.exclusive).sum();
        promised += ((r.settings.quota_gb.unwrap_or(0.0) * GB as f64) as u64).saturating_sub(own);
    }
    let floor = (eng.config().free_floor_gb * GB as f64) as u64;
    let room = free.saturating_sub(once + floor + promised);
    Ok(Advice { quota_gb: suggest(build, room), rebuilt_bytes: build, once_bytes: once, room_bytes: room })
}

/// For the wizard, before anything exists.
pub fn for_setup(eng: &Engine, c: &Choices, s: &Sizes) -> Result<Advice> {
    let cfg = eng.config();
    let free = match &c.drive {
        Some(d) if d.fixed => d.size_gb * GB,
        // A growing file can't hold more than the drive it is on, less what wtm keeps free there.
        Some(d) => (d.size_gb * GB).min(cow::volume_space(&d.file)?.0.saturating_sub((cfg.host_floor_gb * GB as f64) as u64)),
        None if c.root == cfg.root => compact::real_space(&cfg)?.0,
        None => cow::volume_space(&c.root)?.0,
    };
    let copy = if in_place(c) { 0 } else { s.git_bytes + s.tree_bytes };
    advise(eng, free, copy + s.tree_bytes * (1 + c.goldens.len() as u64), s.build_bytes, None)
}

#[test]
fn suggestion_fits_the_builds_and_the_drive() {
    assert_eq!(suggest(20 * GB, 400 * GB), 100.0); // five full rebuilds
    assert_eq!(suggest(20 * GB, 47 * GB + 5), 47.0); // all that's left
    assert_eq!(suggest(0, 400 * GB), 10.0); // never built: a guess
    assert_eq!(suggest(20 * GB, 0), 1.0);
}
