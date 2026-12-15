//! Ready-made clones of goldens. Cloning a large tree can take minutes when a virus scanner looks at
//! every new file. A spare is cloned ahead of time, in the background, so creating a worktree only
//! moves it into place.
//!
//! A spare lives in `<repo>/spare/<golden id>-<exclude hash>-<n>`. It only ever appears there whole,
//! by a rename, and it leaves by a rename too, so two creates can't both take the same one.

use crate::config::GB;
use crate::cow;
use crate::engine::{fnv, Engine};
use crate::metrics::Timing;
use crate::registry::{Golden, Repo};
use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::path::{Path, PathBuf};

impl Engine {
    pub(crate) fn spare_path(&self, r: &Repo, golden: i64, exclude: &[String], n: usize) -> PathBuf {
        r.dir.join("spare").join(format!("{}-{n}", spare_prefix(golden, exclude)))
    }

    /// Move a spare of the golden to `dest`. False when there is none.
    pub(crate) fn take_spare(&self, r: &Repo, golden: i64, exclude: &[String], dest: &Path) -> bool {
        let pre = format!("{}-", spare_prefix(golden, exclude));
        let found = std::fs::read_dir(r.dir.join("spare")).into_iter().flatten().flatten();
        found.filter(|e| e.file_name().to_string_lossy().starts_with(&pre)).any(|e| std::fs::rename(e.path(), dest).is_ok())
    }

    /// How many spares each golden has now.
    pub fn spare_count(&self, r: &Repo, g: &Golden) -> usize {
        let pre = format!("{}-", g.id);
        let found = std::fs::read_dir(r.dir.join("spare")).into_iter().flatten().flatten();
        found.filter(|e| e.file_name().to_string_lossy().starts_with(&pre)).count()
    }

    pub(crate) fn drop_spares(&self, r: &Repo, golden: i64) -> Result<()> {
        let pre = format!("{golden}-");
        for e in std::fs::read_dir(r.dir.join("spare")).into_iter().flatten().flatten() {
            if e.file_name().to_string_lossy().starts_with(&pre) {
                cow::remove_tree(&e.path())?;
            }
        }
        Ok(())
    }

    /// Quick: drop spares nothing wants any more, and all of them when the drive runs low.
    /// Runs before gc, so spares go before any worktree does.
    pub fn trim_spares(&self) -> Result<()> {
        let c = self.config();
        let low = cow::volume_space(&self.root()?).is_ok_and(|(free, _)| (free as f64) < c.free_floor_gb * GB as f64);
        for r in self.reg().repos()? {
            let mut keep = HashSet::new();
            let mut building = HashSet::new();
            for g in self.reg().goldens(&r.id)? {
                if g.state != "ready" {
                    building.insert(g.id); // its first spare may be on its way in
                    continue;
                }
                let Ok(s) = self.settings(&r, &g.path) else { continue };
                keep.extend((0..c.spare_worktrees).map(|n| format!("{}-{n}", spare_prefix(g.id, &s.exclude))));
            }
            for e in std::fs::read_dir(r.dir.join("spare")).into_iter().flatten().flatten() {
                let name = e.file_name().to_string_lossy().into_owned();
                let golden = name.split('-').next().and_then(|n| n.parse::<i64>().ok());
                if low || !(keep.contains(&name) || golden.is_some_and(|g| building.contains(&g))) {
                    cow::remove_tree(&e.path())?;
                }
            }
        }
        Ok(())
    }

    /// Slow: make the spares that are missing. Runs in the background, one at a time.
    pub fn refill_spares(&self) -> Result<()> {
        let Some(_one) = self.claim("spares") else { return Ok(()) };
        let c = self.config();
        if c.spare_worktrees == 0 {
            return Ok(());
        }
        for r in self.reg().repos()? {
            for g in self.reg().goldens(&r.id)?.into_iter().filter(|g| g.state == "ready" && g.path.exists()) {
                let exclude = self.settings(&r, &g.path)?.exclude;
                for n in 0..c.spare_worktrees {
                    let to = self.spare_path(&r, g.id, &exclude, n);
                    if to.exists() {
                        continue;
                    }
                    // A spare costs up to a cluster a file; leave room for real work.
                    let (free, _) = cow::volume_space(&r.dir)?;
                    if (free as f64) < (c.free_floor_gb + 5.0) * GB as f64 {
                        return Ok(());
                    }
                    if let Err(e) = self.make_spare(&r, &g, &exclude, &to) {
                        self.log("spare-failed", &format!("{} {}: {e:#}", r.name, g.branch));
                        break;
                    }
                }
            }
        }
        Ok(())
    }

    fn make_spare(&self, r: &Repo, g: &Golden, exclude: &[String], to: &Path) -> Result<()> {
        let Some(_busy) = self.claim(format!("spare:{}", g.id)) else { return Ok(()) };
        let stop = || self.spare_stop.lock().unwrap().contains(&g.id);
        if stop() {
            return Ok(());
        }
        let mut t = Timing::default();
        let tmp = r.dir.join("tmp").join(format!("spare-{}", g.id));
        cow::remove_tree(&tmp)?;
        let res = (|| {
            self.check_golden(g)?;
            cow::clone_tree_until(&g.path, &tmp, self.backend()?, exclude, &stop)?;
            // Something written into the golden meanwhile could have come along.
            self.check_golden(g)?;
            let _read = self.golden_lock.read().unwrap();
            ensure!(!stop() && g.path.exists(), "stopped");
            std::fs::create_dir_all(to.parent().unwrap())?;
            std::fs::rename(&tmp, to)?;
            Ok(())
        })();
        if res.is_err() {
            let _ = cow::remove_tree(&tmp);
        }
        if stop() {
            return Ok(()); // the golden is going away; nothing went wrong
        }
        t.lap("clone");
        self.record("spare", &r.name, &g.branch, &t, res.as_ref().map(|_| "ready for the next worktree"));
        res
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BenchRun {
    pub threads: usize,
    pub files: u64,
    /// Time for the files alone.
    pub ms: u64,
    /// Seconds a worktree of the whole golden would take at this rate.
    pub whole_s: f64,
}

impl Engine {
    /// Clone a sample of a repo's main golden with each thread count, to find the fastest.
    pub fn bench(&self, repo: &str, threads: &[usize], files: usize) -> Result<Vec<BenchRun>> {
        let r = self.find_repo(repo)?;
        self.root()?;
        let _busy = self.claim(format!("bench:{}", r.id)).context("a benchmark is already running")?;
        let g = self.pick_golden(&r, &crate::git::branch_tip(&r.path, &r.main_branch)?)?.context("this repo has no base checkout yet")?;
        let exclude = self.settings(&r, &g.path)?.exclude;
        let total = cow::walk_files(&g.path).len().max(1);
        let mut out = vec![];
        let res = (|| {
            for &n in threads {
                ensure!((1..=256).contains(&n), "thread counts must be from 1 to 256");
                cow::set_threads(n);
                let tmp = r.dir.join("tmp").join(format!("bench-{n}"));
                cow::remove_tree(&tmp)?;
                let st = {
                    let _read = self.golden_lock.read().unwrap();
                    ensure!(g.path.exists(), "the base checkout was just replaced; try again");
                    cow::clone_sample(&g.path, &tmp, self.backend()?, &exclude, files)
                };
                cow::remove_tree(&tmp)?;
                let st = st?;
                let rate = st.files as f64 / (st.files_ms.max(1) as f64 / 1000.0);
                out.push(BenchRun { threads: n, files: st.files, ms: st.files_ms, whole_s: total as f64 / rate });
            }
            Ok(())
        })();
        cow::set_threads(self.config().clone_threads);
        res.map(|_| out)
    }
}

fn spare_prefix(golden: i64, exclude: &[String]) -> String {
    // A spare made with other exclusions holds other files, so it isn't taken.
    format!("{golden}-{:x}", fnv(&exclude.join("\n")) & 0xffff_ffff)
}
