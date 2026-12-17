use crate::config::RepoSettings;
use anyhow::{Context, Result};
use rusqlite::{params, Connection, OptionalExtension, Row};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Repo {
    /// First commit hash plus a hash of the remote URL, so moving the folder doesn't change it.
    pub id: String,
    pub name: String,
    /// The main checkout, on the CoW volume.
    pub path: PathBuf,
    /// <wtm root>/<short id>
    pub dir: PathBuf,
    pub main_branch: String,
    pub settings: RepoSettings,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Golden {
    pub id: i64,
    pub repo: String,
    pub branch: String,
    pub path: PathBuf,
    pub commit: String,
    /// building | ready | retired
    pub state: String,
    pub created: i64,
    /// Why its build commands failed: in the answer to the request that ran them, and in `status`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// Commits its branch has that it doesn't. Only in `status`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub behind: Option<u64>,
    /// Ready-made clones waiting for the next worktree. Filled in by status.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spares: Option<usize>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Worktree {
    pub id: i64,
    pub repo: String,
    pub name: String,
    pub path: PathBuf,
    pub branch: Option<String>,
    /// wtm made the branch, so it may delete it when it holds nothing new.
    pub own_branch: bool,
    pub base: String,
    pub creator: String,
    pub session: Option<String>,
    pub session_ended: Option<i64>,
    pub created: i64,
    pub last_activity: i64,
    pub pinned: bool,
    /// creating | active | removing | removed
    pub state: String,
    pub exclusive: Option<u64>,
    pub shared: Option<u64>,
    pub measured: Option<i64>,
    /// Whether it is still in use or safe to remove. Only in `status`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub health: Option<crate::health::Health>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TrashItem {
    pub id: i64,
    pub repo: String,
    pub name: String,
    pub path: PathBuf,
    pub head: String,
    pub branch: Option<String>,
    pub created: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LogEntry {
    pub time: i64,
    pub action: String,
    pub detail: String,
}

/// Each call locks the connection by itself, so callers never hold a lock.
pub struct Registry(Mutex<Connection>);

const WT: &str = "id,repo,name,path,branch,own_branch,base,creator,session,session_ended,created,last_activity,pinned,state,exclusive,shared,measured";

fn wt(r: &Row) -> rusqlite::Result<Worktree> {
    Ok(Worktree {
        id: r.get(0)?, repo: r.get(1)?, name: r.get(2)?, path: PathBuf::from(r.get::<_, String>(3)?),
        branch: r.get(4)?, own_branch: r.get(5)?, base: r.get(6)?, creator: r.get(7)?, session: r.get(8)?,
        session_ended: r.get(9)?, created: r.get(10)?, last_activity: r.get(11)?, pinned: r.get(12)?,
        state: r.get(13)?, exclusive: r.get::<_, Option<i64>>(14)?.map(|v| v as u64),
        shared: r.get::<_, Option<i64>>(15)?.map(|v| v as u64), measured: r.get(16)?, health: None,
    })
}

fn golden(r: &Row) -> rusqlite::Result<Golden> {
    Ok(Golden {
        id: r.get(0)?, repo: r.get(1)?, branch: r.get(2)?, path: PathBuf::from(r.get::<_, String>(3)?),
        commit: r.get(4)?, state: r.get(5)?, created: r.get(6)?, note: None, behind: None, spares: None,
    })
}

fn s(p: &Path) -> String {
    p.to_string_lossy().into_owned()
}

impl Registry {
    pub fn open(p: &Path) -> Result<Registry> {
        std::fs::create_dir_all(p.parent().unwrap())?;
        let c = Connection::open(p).with_context(|| format!("open {}", p.display()))?;
        c.busy_timeout(std::time::Duration::from_secs(10))?;
        c.execute_batch(
            "PRAGMA journal_mode=WAL;
             CREATE TABLE IF NOT EXISTS repo(id TEXT PRIMARY KEY, name TEXT, path TEXT, dir TEXT, main_branch TEXT, settings TEXT);
             CREATE TABLE IF NOT EXISTS golden(id INTEGER PRIMARY KEY AUTOINCREMENT, repo TEXT, branch TEXT, path TEXT, commit_ TEXT, state TEXT, created INTEGER);
             CREATE TABLE IF NOT EXISTS worktree(id INTEGER PRIMARY KEY AUTOINCREMENT, repo TEXT, name TEXT, path TEXT, branch TEXT, own_branch INTEGER,
               base TEXT, creator TEXT, session TEXT, session_ended INTEGER, created INTEGER, last_activity INTEGER, pinned INTEGER,
               state TEXT, exclusive INTEGER, shared INTEGER, measured INTEGER);
             CREATE UNIQUE INDEX IF NOT EXISTS live ON worktree(repo, name COLLATE NOCASE) WHERE state <> 'removed';
             CREATE TABLE IF NOT EXISTS trash(id INTEGER PRIMARY KEY, repo TEXT, name TEXT, path TEXT, head TEXT, branch TEXT, created INTEGER);
             CREATE TABLE IF NOT EXISTS log(id INTEGER PRIMARY KEY, time INTEGER, action TEXT, detail TEXT);
             CREATE TABLE IF NOT EXISTS orphan(path TEXT PRIMARY KEY, seen INTEGER);
             CREATE TABLE IF NOT EXISTS metric(id INTEGER PRIMARY KEY, time INTEGER, op TEXT, repo TEXT, subject TEXT, ms INTEGER, ok INTEGER, phases TEXT, detail TEXT);
             CREATE INDEX IF NOT EXISTS metric_time ON metric(time);",
        )?;
        Ok(Registry(Mutex::new(c)))
    }
    fn c(&self) -> MutexGuard<'_, Connection> {
        self.0.lock().unwrap()
    }

    pub fn log(&self, time: i64, action: &str, detail: &str) -> Result<()> {
        let c = self.c();
        c.execute("INSERT INTO log(time,action,detail) VALUES(?,?,?)", params![time, action, detail])?;
        c.execute("DELETE FROM log WHERE id < (SELECT max(id) FROM log) - 5000", [])?;
        Ok(())
    }
    pub fn logs(&self, n: i64) -> Result<Vec<LogEntry>> {
        let c = self.c();
        let mut q = c.prepare("SELECT time,action,detail FROM log ORDER BY id DESC LIMIT ?")?;
        let v = q.query_map([n], |r| Ok(LogEntry { time: r.get(0)?, action: r.get(1)?, detail: r.get(2)? }))?;
        Ok(v.collect::<Result<_, _>>()?)
    }

    pub fn add_metric(&self, m: &crate::metrics::Metric) -> Result<()> {
        let c = self.c();
        c.execute("INSERT INTO metric(time,op,repo,subject,ms,ok,phases,detail) VALUES(?,?,?,?,?,?,?,?)",
            params![m.time, m.op, m.repo, m.subject, m.ms as i64, m.ok, serde_json::to_string(&m.phases)?, m.detail])?;
        c.execute("DELETE FROM metric WHERE id < (SELECT max(id) FROM metric) - 20000", [])?;
        Ok(())
    }
    /// Newest first.
    pub fn metrics(&self, since: i64) -> Result<Vec<crate::metrics::Metric>> {
        let c = self.c();
        let mut q = c.prepare("SELECT time,op,repo,subject,ms,ok,phases,detail FROM metric WHERE time >= ? ORDER BY id DESC")?;
        let v = q.query_map([since], |r| Ok(crate::metrics::Metric {
            time: r.get(0)?, op: r.get(1)?, repo: r.get(2)?, subject: r.get(3)?, ms: r.get::<_, i64>(4)? as u64, ok: r.get(5)?,
            phases: serde_json::from_str(&r.get::<_, String>(6)?).unwrap_or_default(), detail: r.get(7)?,
        }))?;
        Ok(v.collect::<Result<_, _>>()?)
    }

    pub fn put_repo(&self, r: &Repo) -> Result<()> {
        let c = self.c();
        c.execute("INSERT OR REPLACE INTO repo VALUES(?,?,?,?,?,?)",
            params![r.id, r.name, s(&r.path), s(&r.dir), r.main_branch, serde_json::to_string(&r.settings)?])?;
        Ok(())
    }
    pub fn repos(&self) -> Result<Vec<Repo>> {
        let c = self.c();
        let mut q = c.prepare("SELECT id,name,path,dir,main_branch,settings FROM repo ORDER BY name")?;
        let v = q.query_map([], |r| Ok((Repo {
            id: r.get(0)?, name: r.get(1)?, path: PathBuf::from(r.get::<_, String>(2)?),
            dir: PathBuf::from(r.get::<_, String>(3)?), main_branch: r.get(4)?, settings: RepoSettings::default(),
        }, r.get::<_, String>(5)?)))?;
        let mut out = vec![];
        for x in v {
            let (mut r, j) = x?;
            r.settings = serde_json::from_str(&j)?;
            out.push(r);
        }
        Ok(out)
    }
    pub fn delete_repo(&self, id: &str) -> Result<()> {
        let c = self.c();
        c.execute("DELETE FROM golden WHERE repo=?", [id])?;
        c.execute("DELETE FROM worktree WHERE repo=?", [id])?;
        c.execute("DELETE FROM repo WHERE id=?", [id])?;
        Ok(())
    }

    /// The path contains the new row's id, so two versions never share a folder.
    pub fn add_golden(&self, repo: &str, branch: &str, commit: &str, now: i64, path: impl Fn(i64) -> Result<PathBuf>) -> Result<i64> {
        let c = self.c();
        let t = c.unchecked_transaction()?;
        t.execute("INSERT INTO golden(repo,branch,path,commit_,state,created) VALUES(?,?,'',?,'building',?)", params![repo, branch, commit, now])?;
        let id = t.last_insert_rowid();
        t.execute("UPDATE golden SET path=? WHERE id=?", params![s(&path(id)?), id])?;
        t.commit()?;
        Ok(id)
    }
    pub fn goldens(&self, repo: &str) -> Result<Vec<Golden>> {
        let c = self.c();
        let mut q = c.prepare("SELECT id,repo,branch,path,commit_,state,created FROM golden WHERE repo=? ORDER BY id")?;
        let v = q.query_map([repo], golden)?;
        Ok(v.collect::<Result<_, _>>()?)
    }
    /// Make `id` the current golden of its branch and retire the one before it, in one step.
    pub fn swap_golden(&self, id: i64) -> Result<()> {
        let c = self.c();
        let t = c.unchecked_transaction()?;
        t.execute("UPDATE golden SET state='retired' WHERE state='ready' AND (repo,branch)=(SELECT repo,branch FROM golden WHERE id=?)", [id])?;
        t.execute("UPDATE golden SET state='ready' WHERE id=?", [id])?;
        Ok(t.commit()?)
    }
    pub fn retire_golden(&self, id: i64) -> Result<()> {
        let c = self.c();
        c.execute("UPDATE golden SET state='retired' WHERE id=?", [id])?;
        Ok(())
    }
    pub fn drop_golden(&self, id: i64) -> Result<()> {
        let c = self.c();
        c.execute("DELETE FROM golden WHERE id=?", [id])?;
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    pub fn add_worktree(&self, repo: &str, name: &str, path: &Path, branch: Option<&str>, own_branch: bool,
        base: &str, creator: &str, session: Option<&str>, now: i64) -> Result<i64> {
        let c = self.c();
        c.execute("INSERT INTO worktree(repo,name,path,branch,own_branch,base,creator,session,created,last_activity,pinned,state)
            VALUES(?,?,?,?,?,?,?,?,?,?,0,'creating')",
            params![repo, name, s(path), branch, own_branch, base, creator, session, now, now])?;
        Ok(c.last_insert_rowid())
    }
    /// Everything not yet removed.
    pub fn worktrees(&self) -> Result<Vec<Worktree>> {
        let c = self.c();
        let mut q = c.prepare(&format!("SELECT {WT} FROM worktree WHERE state<>'removed' ORDER BY id"))?;
        let v = q.query_map([], wt)?;
        Ok(v.collect::<Result<_, _>>()?)
    }
    pub fn worktree(&self, id: i64) -> Result<Option<Worktree>> {
        let c = self.c();
        Ok(c.query_row(&format!("SELECT {WT} FROM worktree WHERE id=?"), [id], wt).optional()?)
    }
    pub fn set_state(&self, id: i64, state: &str) -> Result<()> {
        let c = self.c();
        c.execute("UPDATE worktree SET state=? WHERE id=?", params![state, id])?;
        Ok(())
    }
    pub fn set_pinned(&self, id: i64, on: bool) -> Result<()> {
        let c = self.c();
        c.execute("UPDATE worktree SET pinned=? WHERE id=?", params![on, id])?;
        Ok(())
    }
    pub fn touch(&self, id: i64, t: i64) -> Result<()> {
        let c = self.c();
        c.execute("UPDATE worktree SET last_activity=max(last_activity,?) WHERE id=?", params![t, id])?;
        Ok(())
    }
    pub fn set_session(&self, id: i64, session: Option<&str>, ended: Option<i64>) -> Result<()> {
        let c = self.c();
        c.execute("UPDATE worktree SET session=coalesce(?,session), session_ended=? WHERE id=?", params![session, ended, id])?;
        Ok(())
    }
    pub fn set_usage(&self, id: i64, u: crate::cow::Usage, now: i64) -> Result<()> {
        let c = self.c();
        c.execute("UPDATE worktree SET exclusive=?, shared=?, measured=? WHERE id=?",
            params![u.exclusive as i64, u.shared as i64, now, id])?;
        Ok(())
    }

    /// Have the repo's worktrees measured again at the next chance, keeping the old numbers till then.
    pub fn stale_usage(&self, repo: &str) -> Result<()> {
        let c = self.c();
        c.execute("UPDATE worktree SET measured=0 WHERE repo=? AND state='active' AND measured IS NOT NULL", [repo])?;
        Ok(())
    }

    pub fn add_trash(&self, repo: &str, name: &str, path: &Path, head: &str, branch: Option<&str>, now: i64) -> Result<i64> {
        let c = self.c();
        c.execute("INSERT INTO trash(repo,name,path,head,branch,created) VALUES(?,?,?,?,?,?)",
            params![repo, name, s(path), head, branch, now])?;
        Ok(c.last_insert_rowid())
    }
    pub fn trash(&self) -> Result<Vec<TrashItem>> {
        let c = self.c();
        let mut q = c.prepare("SELECT id,repo,name,path,head,branch,created FROM trash ORDER BY id DESC")?;
        let v = q.query_map([], |r| Ok(TrashItem {
            id: r.get(0)?, repo: r.get(1)?, name: r.get(2)?, path: PathBuf::from(r.get::<_, String>(3)?),
            head: r.get(4)?, branch: r.get(5)?, created: r.get(6)?,
        }))?;
        Ok(v.collect::<Result<_, _>>()?)
    }
    pub fn drop_trash(&self, id: i64) -> Result<()> {
        let c = self.c();
        c.execute("DELETE FROM trash WHERE id=?", [id])?;
        Ok(())
    }

    /// When this orphan was first seen; records it if it's new.
    pub fn orphan_since(&self, p: &Path, now: i64) -> Result<i64> {
        let c = self.c();
        c.execute("INSERT OR IGNORE INTO orphan VALUES(?,?)", params![s(p), now])?;
        Ok(c.query_row("SELECT seen FROM orphan WHERE path=?", [s(p)], |r| r.get(0))?)
    }
    pub fn forget_orphan(&self, p: &Path) -> Result<()> {
        let c = self.c();
        c.execute("DELETE FROM orphan WHERE path=?", [s(p)])?;
        Ok(())
    }
}
