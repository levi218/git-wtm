//! What takes the Dev Drive's space besides worktrees: package caches, git data, main checkouts,
//! base checkouts and the file system's own metadata.
//!
//! Clones share blocks, so the parts are told apart by the blocks themselves: each block on the
//! volume counts once, for the first part that uses it, in this order: package cache, git data,
//! main checkouts, base checkouts with their ready-made clones. A block a base checkout shares
//! with worktrees counts for the base checkout, since deleting the worktrees wouldn't free it.
//! Worktrees count with what only they use, as everywhere else. Whatever is left (worktrees not
//! made by wtm, the archive, sizes not measured yet, other files) is "other".
use crate::engine::Engine;
use crate::{cow, git, packages};
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::AsRawHandle;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Instant;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Breakdown {
    /// When it was measured.
    pub measured: i64,
    /// How long that took.
    pub ms: u64,
    /// NuGet package caches on the Dev Drive.
    pub packages: u64,
    /// The repos' git object stores and admin files.
    pub git: u64,
    /// The repos' main checkouts, without .git.
    pub checkouts: u64,
    /// Base checkouts and their ready-made clones.
    pub bases: u64,
    /// The file system's own bookkeeping. About 1 GB per copy of a tree of 200,000 files, even
    /// when the copy shares all its data.
    pub metadata: Option<u64>,
    pub repos: Vec<RepoParts>,
    /// Package caches the repos use, and whether they are on the Dev Drive.
    pub caches: Vec<packages::Cache>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct RepoParts {
    pub id: String,
    pub name: String,
    pub git: u64,
    pub checkout: u64,
    pub bases: u64,
    /// Pack files in its object store. Hundreds mean git's cleanup hasn't run.
    pub packs: Option<u64>,
}

impl Breakdown {
    /// What is used but in none of the parts, nor in the worktrees.
    pub fn other(&self, used: u64, worktrees: u64) -> u64 {
        used.saturating_sub(worktrees + self.packages + self.git + self.checkouts + self.bases + self.metadata.unwrap_or(0))
    }
}

/// Sorted, non-overlapping runs of clusters, as (first, end).
type Runs = Vec<(u64, u64)>;

fn merge(mut v: Runs) -> Runs {
    v.sort_unstable();
    let mut out: Runs = Vec::with_capacity(v.len());
    for (a, b) in v {
        match out.last_mut() {
            Some(l) if a <= l.1 => l.1 = l.1.max(b),
            _ => out.push((a, b)),
        }
    }
    out
}

fn total(v: &Runs) -> u64 {
    v.iter().map(|(a, b)| b - a).sum()
}

/// Clusters of `add` that `taken` doesn't have. Both are merged.
fn not_in(taken: &Runs, add: &Runs) -> u64 {
    let mut overlap = 0;
    let mut i = 0;
    for &(a, b) in add {
        while i < taken.len() && taken[i].1 <= a {
            i += 1;
        }
        let mut j = i;
        while j < taken.len() && taken[j].0 < b {
            overlap += taken[j].1.min(b) - taken[j].0.max(a);
            j += 1;
        }
    }
    total(add) - overlap
}

/// The clusters the files use.
fn runs(files: &[PathBuf]) -> Runs {
    let out = Mutex::new(vec![]);
    let _ = cow::par_for(files, |p| {
        // A file can vanish while it is looked at.
        if let Ok(e) = cow::extents(p) {
            let mine: Runs = e.into_iter().filter(|x| x.1 >= 0).map(|(n, lcn, _)| (lcn as u64, lcn as u64 + n)).collect();
            out.lock().unwrap().extend(mine);
        }
        Ok(())
    });
    merge(out.into_inner().unwrap())
}

/// Every file under `dir`, but not in the folders `skip`.
fn files(dir: &Path, skip: &[PathBuf]) -> Vec<PathBuf> {
    cow::walk_files(dir).into_iter().map(|f| f.0).filter(|p| !skip.iter().any(|s| cow::is_inside(p, s))).collect()
}

/// Space the file system uses for itself, as `fsutil volume diskfree` reports it.
pub fn metadata_bytes(p: &Path) -> Option<u64> {
    #[repr(C)]
    struct IoStatus { status: isize, info: usize }
    #[link(name = "ntdll")]
    extern "system" {
        fn NtQueryVolumeInformationFile(h: *mut std::ffi::c_void, io: *mut IoStatus, buf: *mut u8, len: u32, class: i32) -> i32;
    }
    const FILE_FS_METADATA_SIZE_INFORMATION: i32 = 13;
    use windows_sys::Win32::Storage::FileSystem::{FILE_FLAG_BACKUP_SEMANTICS, FILE_READ_ATTRIBUTES};
    let root = cow::volume_root(p).ok()?;
    let f = std::fs::OpenOptions::new().access_mode(FILE_READ_ATTRIBUTES).custom_flags(FILE_FLAG_BACKUP_SEMANTICS).open(root).ok()?;
    // TotalMetadataAllocationUnits, SectorsPerAllocationUnit, BytesPerSector
    let mut buf = [0u8; 16];
    let mut io = IoStatus { status: 0, info: 0 };
    let st = unsafe { NtQueryVolumeInformationFile(f.as_raw_handle(), &mut io, buf.as_mut_ptr(), 16, FILE_FS_METADATA_SIZE_INFORMATION) };
    if st < 0 {
        return None;
    }
    let units = u64::from_le_bytes(buf[0..8].try_into().unwrap());
    let per = u32::from_le_bytes(buf[8..12].try_into().unwrap()) as u64 * u32::from_le_bytes(buf[12..16].try_into().unwrap()) as u64;
    Some(units * per)
}

/// Pack files in a repo's object store.
pub fn packs(dir: &Path) -> Option<u64> {
    git::run(dir, &["count-objects", "-v"]).ok()?.lines().find_map(|l| l.strip_prefix("packs: ")?.trim().parse().ok())
}

impl Engine {
    /// Measure the parts if the last numbers are older than `max_age` seconds. Reads every file of
    /// the main checkouts and base checkouts, so only the background loop and `status --measure` do.
    pub fn measure_breakdown(&self, max_age: i64) -> Result<()> {
        let root = self.root()?;
        if self.breakdown.lock().unwrap().as_ref().is_some_and(|b| self.now() - b.measured < max_age) {
            return Ok(());
        }
        let Some(_one) = self.claim("breakdown") else { return Ok(()) };
        let t = Instant::now();
        let (_, cluster) = cow::volume_info(&root)?;
        let mut b = Breakdown { metadata: metadata_bytes(&root), caches: packages::caches(self).unwrap_or_default(), ..Default::default() };
        let mut taken: Runs = vec![];
        let add = |r: Runs, taken: &mut Runs| -> u64 {
            let n = not_in(taken, &r) * cluster;
            *taken = merge(std::mem::take(taken).into_iter().chain(r).collect());
            n
        };
        for c in b.caches.iter().filter(|c| c.on_drive) {
            b.packages += add(runs(&files(&c.folder, &[])), &mut taken);
        }
        let repos = self.reg().repos()?;
        let mut parts: Vec<RepoParts> = repos.iter().map(|r| RepoParts { id: r.id.clone(), name: r.name.clone(), ..Default::default() }).collect();
        let gits: Vec<Option<PathBuf>> = repos.iter().map(|r| git::common_dir(&r.path).ok()).collect();
        for ((r, p), g) in repos.iter().zip(parts.iter_mut()).zip(&gits) {
            if let Some(g) = g {
                p.git = add(runs(&files(g, &[])), &mut taken);
                p.packs = packs(&r.path);
            }
        }
        for ((r, p), g) in repos.iter().zip(parts.iter_mut()).zip(&gits) {
            let all = cow::walk_files(&r.path);
            let mut skip: Vec<PathBuf> = cow::linked_worktrees(&r.path, &all).into_iter().map(|x| r.path.join(x)).collect();
            skip.extend(g.iter().cloned());
            skip.push(r.path.join(".git"));
            let list: Vec<PathBuf> = all.into_iter().map(|f| f.0).filter(|x| !skip.iter().any(|s| cow::is_inside(x, s))).collect();
            p.checkout = add(runs(&list), &mut taken);
        }
        for (r, p) in repos.iter().zip(parts.iter_mut()) {
            for t in self.base_trees(r)? {
                p.bases += add(runs(&files(&t, &[t.join(".git")])), &mut taken);
            }
        }
        b.git = parts.iter().map(|p| p.git).sum();
        b.checkouts = parts.iter().map(|p| p.checkout).sum();
        b.bases = parts.iter().map(|p| p.bases).sum();
        b.repos = parts;
        b.measured = self.now();
        b.ms = t.elapsed().as_millis() as u64;
        *self.breakdown.lock().unwrap() = Some(b);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn runs_count_once() {
        let a = merge(vec![(10, 20), (15, 30), (40, 50)]);
        assert_eq!(a, vec![(10, 30), (40, 50)]);
        assert_eq!(total(&a), 30);
        let b = merge(vec![(0, 12), (25, 45), (60, 61)]);
        // 0..10 (10), 30..40 (10), 60..61 (1) are new
        assert_eq!(not_in(&a, &b), 21);
        assert_eq!(not_in(&vec![], &b), total(&b));
        assert_eq!(not_in(&a, &a), 0);
    }

    #[test]
    fn metadata_of_a_refs_volume() {
        let root = std::env::var("WTM_TEST_ROOT").unwrap_or(r"W:\t".into());
        if cow::volume_info(Path::new(&root)).is_ok_and(|v| v.0 == "ReFS") {
            assert!(metadata_bytes(Path::new(&root)).is_some_and(|n| n > 1 << 20));
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Tidied {
    pub repo: String,
    /// Stale lock files that were deleted first.
    pub locks: Vec<String>,
    pub packs_before: Option<u64>,
    pub packs_after: Option<u64>,
    pub bytes_before: u64,
    pub bytes_after: u64,
}

/// Bytes of packs and loose objects, from `git count-objects -v`.
fn object_bytes(dir: &Path) -> u64 {
    let s = git::run(dir, &["count-objects", "-v"]).unwrap_or_default();
    let kb = |k: &str| s.lines().find_map(|l| l.strip_prefix(k)?.trim().parse::<u64>().ok()).unwrap_or(0);
    (kb("size-pack: ") + kb("size: ")) * 1024
}

impl Engine {
    /// Let git clean up a repo's object store: delete stale cleanup locks, pack loose objects, and
    /// merge small packs. Uses git's incremental repack, which needs little room besides what it
    /// merges, and refuses when even that would go below the free space floor.
    pub fn git_maintenance(&self, key: &str) -> Result<Tidied> {
        let r = self.find_repo(key)?;
        self.root()?;
        let _busy = self.claim(format!("maintenance:{}", r.id)).context("git is already cleaning up this repo")?;
        let gd = git::common_dir(&r.path)?;
        let mut t = crate::metrics::Timing::default();
        let mut out = Tidied { repo: r.name.clone(), packs_before: packs(&r.path), bytes_before: object_bytes(&r.path), ..Default::default() };
        let res = (|| {
            let locks = git::stale_locks(&gd);
            if !locks.is_empty() {
                let running: Vec<String> = crate::procs::inside(&crate::procs::working_dirs(), &r.path).into_iter()
                    .filter(|p| p.name.eq_ignore_ascii_case("git.exe")).map(|p| format!("git ({})", p.pid)).collect();
                anyhow::ensure!(running.is_empty(), "git is running in {} ({}); try again once it's done", r.path.display(), running.join(", "));
                for (l, _) in &locks {
                    std::fs::remove_file(gd.join(l)).with_context(|| format!("delete {}", gd.join(l).display()))?;
                    out.locks.push(l.clone());
                }
                t.lap("locks");
            }
            // Merging writes new packs before the old ones go.
            let c = self.config();
            let free = crate::compact::real_space(&c)?.0;
            let floor = (c.free_floor_gb * crate::config::GB as f64) as u64;
            anyhow::ensure!(free.saturating_sub(out.bytes_before / 2) >= floor,
                "{:.1} GB is free; cleaning up git data of {:.1} GB could take the drive below the {} GB it keeps free", free as f64 / crate::config::GB as f64, out.bytes_before as f64 / crate::config::GB as f64, c.free_floor_gb);
            git::run(&r.path, &["maintenance", "run", "--task=loose-objects", "--task=incremental-repack"])?;
            t.lap("repack");
            Ok(())
        })();
        out.packs_after = packs(&r.path);
        out.bytes_after = object_bytes(&r.path);
        let what = format!("{} packs to {}, {:.1} GB to {:.1} GB", out.packs_before.unwrap_or(0), out.packs_after.unwrap_or(0),
            out.bytes_before as f64 / crate::config::GB as f64, out.bytes_after as f64 / crate::config::GB as f64);
        self.record("git-maintenance", &r.name, "", &t, res.as_ref().map(|_| what.as_str()));
        res?;
        self.log("git-maintenance", &format!("{}: {what}", r.name));
        if let Some(b) = self.breakdown.lock().unwrap().as_mut() {
            if let Some(p) = b.repos.iter_mut().find(|p| p.id == r.id) {
                p.packs = out.packs_after;
            }
        }
        Ok(out)
    }
}
