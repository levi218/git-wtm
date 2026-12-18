//! Test harness: the real wtm.exe, its own daemon and home per test, repos on a real ReFS volume.
//!
//! Disk budget (30 GB in total on the machine's D: drive):
//!   toolchains + crates ~4 GB, target/ ~3 GB, test disk file at most 12 GB, the rest is reserve.
//! Each test states the most it could write if block cloning silently made full copies, and is
//! refused if that would not fit the cap.
#![allow(dead_code)]
use serde_json::Value;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

pub const DISK_CAP: u64 = 12 << 30;
pub const MB: u64 = 1 << 20;

pub struct Env {
    pub dir: PathBuf,
    pub home: PathBuf,
    pub root: PathBuf,
    pub repo: PathBuf,
    /// Extra environment for the next daemon.
    pub fail: Option<String>,
    /// Where commands run; the repo by default.
    pub cwd: Option<PathBuf>,
}

pub fn test_root() -> PathBuf {
    PathBuf::from(std::env::var("WTM_TEST_ROOT").unwrap_or(r"W:\t".into()))
}

/// The expandable disk file only ever grows, so its size is what counts against the budget.
pub fn guard(worst_case: u64) {
    let f = std::env::var("WTM_TEST_DISK").unwrap_or(r"D:\WTM\testdrive\wtm-test.vhdx".into());
    if let Ok(m) = std::fs::metadata(&f) {
        assert!(m.len() + worst_case <= DISK_CAP, "disk budget: {f} is {} MB and this test could add {} MB", m.len() / MB, worst_case / MB);
    }
}

pub fn git(dir: &Path, args: &[&str]) -> String {
    let o = Command::new("git").current_dir(dir).args(["-c", "user.name=t", "-c", "user.email=t@example.invalid", "-c", "core.fsmonitor=false", "-c", "core.longpaths=true", "-c", "core.quotepath=false"]).args(args).output().unwrap();
    assert!(o.status.success(), "git {args:?} in {}: {}", dir.display(), String::from_utf8_lossy(&o.stderr));
    String::from_utf8_lossy(&o.stdout).trim().to_string()
}

pub fn write(p: PathBuf, s: impl AsRef<[u8]>) {
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, s).unwrap();
}

/// Bytes that don't compress or dedupe.
pub fn noise(n: usize, mut seed: u64) -> Vec<u8> {
    let mut v = Vec::with_capacity(n + 8);
    while v.len() < n {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        v.extend(seed.to_le_bytes());
    }
    v.truncate(n);
    v
}

/// 60 source files and a "build" that writes one `build_mb` output file.
pub fn small_repo(dir: &Path, build_mb: usize) {
    std::fs::create_dir_all(dir).unwrap();
    git(dir, &["init", "-q", "-b", "main"]);
    git(dir, &["config", "core.autocrlf", "false"]);
    for i in 0..60 {
        write(dir.join(format!("src/m{}/f{i}.txt", i % 6)), format!("file {i}\n").repeat(200));
    }
    write(dir.join("seed.bin"), noise(build_mb << 20, 42));
    write(dir.join("build.cmd"), "@if not exist bin mkdir bin\r\n@copy /y seed.bin bin\\out.bin >nul\r\n@echo built %CD%> bin\\log.txt\r\n");
    write(dir.join(".gitignore"), "bin/\n.vs/\n");
    write(dir.join(".wtm.toml"), "build = ['.\\build.cmd']\n");
    git(dir, &["add", "-A"]);
    git(dir, &["commit", "-qm", "first"]);
}

impl Env {
    /// An empty wtm with its root set.
    pub fn bare(name: &str, worst_case: u64) -> Env {
        Env::with_home(name, worst_case, test_root().join(name).join("home"))
    }
    /// With the settings somewhere else, such as off the Dev Drive as in a real installation.
    pub fn with_home(name: &str, worst_case: u64, home: PathBuf) -> Env {
        guard(worst_case);
        let dir = test_root().join(name);
        let _ = wtm_core::cow::remove_tree(&dir);
        let e = Env { home, root: dir.join("wt"), repo: dir.join("app"), dir, fail: None, cwd: None };
        std::fs::create_dir_all(&e.dir).unwrap();
        std::fs::create_dir_all(&e.home).unwrap();
        e.stop();
        for f in ["registry.db", "registry.db-wal", "registry.db-shm", "last-compact"] {
            let _ = std::fs::remove_file(e.home.join(f));
        }
        // The timer is off: tests run GC themselves.
        write(e.home.join("config.toml"), "gc_interval_seconds = 100000\nfree_floor_gb = 1.0\n");
        e.ok(&["config", "root", e.root.to_str().unwrap()]);
        e
    }
    /// With one small repo enrolled and its golden built.
    pub fn new(name: &str) -> Env {
        let e = Env::bare(name, 400 * MB);
        small_repo(&e.repo, 4);
        e.ok(&["enroll", e.repo.to_str().unwrap()]);
        e.ok(&["golden", "add", "app"]);
        e
    }

    pub fn cmd(&self, args: &[&str]) -> Command {
        let mut c = Command::new(env!("CARGO_BIN_EXE_wtm"));
        c.args(args).current_dir(if let Some(c) = &self.cwd { c } else if self.repo.exists() { &self.repo } else { &self.dir })
            .env("WTM_HOME", &self.home)
            .env("WTM_EXE", env!("CARGO_BIN_EXE_wtm"))
            .env("WTM_TEST_CLOCK", self.home.join("clock"))
            .env("WTM_CLAUDE_SETTINGS", self.home.join("claude-settings.json"))
            // A test that starts Codex writes this script.
            .env("WTM_CODEX", self.home.join("codex.cmd"))
            .env("WTM_CODEX_HOME", self.home.join("codex-home"))
            // Never the real GitHub: a test that wants PRs writes this script.
            .env("WTM_GH", self.home.join("gh.cmd"))
            .env("WTM_AZ", self.home.join("az.cmd"))
            .env_remove("WTM_FAILPOINT");
        if let Some(f) = &self.fail {
            c.env("WTM_FAILPOINT", f);
        }
        c
    }
    pub fn run(&self, args: &[&str]) -> Output {
        self.cmd(args).stdin(Stdio::null()).output().unwrap()
    }
    pub fn ok(&self, args: &[&str]) -> String {
        let o = self.run(args);
        assert!(o.status.success(), "wtm {args:?}: {}{}", String::from_utf8_lossy(&o.stderr), String::from_utf8_lossy(&o.stdout));
        String::from_utf8_lossy(&o.stdout).trim().to_string()
    }
    pub fn err(&self, args: &[&str]) -> String {
        let o = self.run(args);
        assert!(!o.status.success(), "wtm {args:?} should have failed: {}", String::from_utf8_lossy(&o.stdout));
        String::from_utf8_lossy(&o.stderr).trim().to_string()
    }
    pub fn json(&self, args: &[&str]) -> Value {
        let mut a = vec!["--json"];
        a.extend(args);
        serde_json::from_str(&self.ok(&a)).unwrap()
    }
    pub fn hook(&self, event: &str, payload: Value) -> Output {
        let mut ch = self.cmd(&["hook", "claude", event]).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
        ch.stdin.take().unwrap().write_all(payload.to_string().as_bytes()).unwrap();
        ch.wait_with_output().unwrap()
    }
    pub fn create(&self, args: &[&str]) -> PathBuf {
        let mut a = vec!["create"];
        a.extend(args);
        PathBuf::from(self.ok(&a))
    }
    pub fn worktrees(&self) -> Vec<Value> {
        self.json(&["status"])["repos"].as_array().unwrap().iter().flat_map(|r| r["worktrees"].as_array().unwrap().clone()).collect()
    }
    pub fn names(&self) -> Vec<String> {
        let mut v: Vec<String> = self.worktrees().iter().map(|w| w["name"].as_str().unwrap().to_string()).collect();
        v.sort();
        v
    }
    /// Move the daemon's clock forward.
    pub fn hours_later(&self, h: f64) {
        std::fs::write(self.home.join("clock"), format!("{}", (h * 3600.0) as i64)).unwrap();
    }
    pub fn repo_dir(&self) -> PathBuf {
        PathBuf::from(self.json(&["status"])["repos"][0]["repo"]["dir"].as_str().unwrap())
    }
    pub fn stop(&self) {
        let _ = self.run(&["daemon", "stop"]);
        std::thread::sleep(std::time::Duration::from_millis(150));
    }

    /// Registry, git and disk agree, and nothing is left over.
    pub fn check_consistent(&self) {
        let s = self.json(&["status"]);
        for r in s["repos"].as_array().unwrap() {
            let dir = PathBuf::from(r["repo"]["dir"].as_str().unwrap());
            let path = PathBuf::from(r["repo"]["path"].as_str().unwrap());
            let mut want: Vec<String> = vec![wtm_core::cow::path_key(&path)];
            for x in r["worktrees"].as_array().unwrap() {
                assert_eq!(x["state"], "active", "{x}");
                want.push(wtm_core::cow::path_key(Path::new(x["path"].as_str().unwrap())));
            }
            for x in r["goldens"].as_array().unwrap() {
                assert_eq!(x["state"], "ready", "{x}");
                want.push(wtm_core::cow::path_key(Path::new(x["path"].as_str().unwrap())));
            }
            let mut have: Vec<String> = wtm_core::git::worktrees(&path).unwrap().iter().map(|w| wtm_core::cow::path_key(&w.path)).collect();
            want.sort();
            have.sort();
            assert_eq!(want, have, "git and the registry disagree");
            let mut disk: Vec<String> = ["wt", "golden"].iter().flat_map(|d| std::fs::read_dir(dir.join(d)).unwrap()).map(|e| wtm_core::cow::path_key(&e.unwrap().path())).collect();
            disk.push(wtm_core::cow::path_key(&path));
            disk.sort();
            assert_eq!(want, disk, "the disk and the registry disagree");
            assert_eq!(std::fs::read_dir(dir.join("tmp")).unwrap().count(), 0, "tmp is not empty");
            let ready: Vec<String> = r["goldens"].as_array().unwrap().iter().map(|g| format!("{}-", g["id"])).collect();
            for e in std::fs::read_dir(dir.join("spare")).into_iter().flatten() {
                let n = e.unwrap().file_name().to_string_lossy().into_owned();
                assert!(ready.iter().any(|p| n.starts_with(p.as_str())), "spare {n} belongs to no golden");
            }
            for w in &have {
                git(Path::new(w), &["status", "--porcelain"]);
            }
        }
    }
}

impl Drop for Env {
    fn drop(&mut self) {
        self.fail = None;
        self.stop();
        if !std::thread::panicking() {
            let _ = wtm_core::cow::remove_tree(&self.dir);
        }
    }
}
