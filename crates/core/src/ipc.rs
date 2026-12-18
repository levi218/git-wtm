//! The daemon and its clients: one JSON line each way over a per-user named pipe.
use crate::config::{home, Config, RepoSettings};
use crate::engine::{fnv, CreateReq, Engine};
use crate::setup::{self, Choices};
use crate::{cow, git, inspect};
use anyhow::{anyhow, bail, ensure, Context, Result};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use serde_json::{json, Value};
use std::fs::File;
use std::io::{BufRead, BufReader, Write};
use std::os::windows::io::{FromRawHandle, OwnedHandle};
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::Arc;
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Storage::FileSystem::{FILE_FLAG_FIRST_PIPE_INSTANCE, PIPE_ACCESS_DUPLEX};
use windows_sys::Win32::System::Console::{GetStdHandle, STD_ERROR_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE};
use windows_sys::Win32::System::Pipes::*;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub enum Request {
    Ping,
    Stop,
    /// Stop once no work is going on, and start none meanwhile. For updates.
    StopWhenIdle,
    Status,
    Measure,
    Logs { n: i64 },
    /// How long operations took over the last `days`, and the newest `recent` of them.
    Metrics { days: f64, recent: usize },
    RepoFor { path: PathBuf },
    WorktreeFor { path: PathBuf },
    Enroll { path: PathBuf },
    RepoRemove { repo: String, pid: Option<u32> },
    RepoSettings { repo: String, settings: RepoSettings },
    GoldenRefresh { repo: String, branch: String },
    GoldenRemove { repo: String, branch: String },
    Create(CreateReq),
    Remove { id: i64, pid: Option<u32>, why: String },
    /// Delete a worktree git has but wtm didn't make.
    RemoveStray { path: PathBuf, pid: Option<u32> },
    Fetch { repo: String },
    /// Time cloning `files` files of the repo's golden with each thread count.
    Bench { repo: String, threads: Vec<usize>, files: usize },
    Pin { id: i64, on: bool },
    SessionEnd { session: Option<String>, worktree: Option<i64> },
    Restore { id: i64, name: Option<String> },
    Gc { dry_run: bool },
    DriveStatus,
    /// Grow the Dev Drive; asks for admin rights.
    DriveResize { size_gb: u64 },
    Volumes,
    Compact,
    GetConfig,
    SetConfig { config: Config },
    Inspect { path: PathBuf },
    /// The NuGet package caches the repos use.
    Packages,
    /// Put the NuGet package cache on the Dev Drive and fill it with what the repos use.
    PackagesMove,
    /// Make build output files that equal a package cache file share its blocks.
    Relink { dry_run: bool, worktrees: bool },
    /// Delete stale git cleanup locks and let git merge its packs.
    GitMaintenance { repo: String },
    QuotaAdvice { choices: Choices, sizes: crate::quota::Sizes },
    SetupPlan { choices: Choices },
    SetupRun { choices: Choices },
    SetupProgress,
    SetupUndo { source: PathBuf },
    SetupFinalize { source: PathBuf, rename_old: bool },
}

/// One pipe per wtm home, so tests and other users never reach this daemon.
pub fn pipe_name() -> String {
    format!(r"\\.\pipe\wtm-{:016x}", fnv(&cow::path_key(&home())))
}

pub fn call<T: DeserializeOwned>(q: &Request) -> Result<T> {
    let f = connect(true)?;
    exchange(f, q)
}

/// Like `call`, but doesn't start a daemon.
pub fn call_running<T: DeserializeOwned>(q: &Request) -> Result<T> {
    exchange(connect(false)?, q)
}

fn exchange<T: DeserializeOwned>(mut f: File, q: &Request) -> Result<T> {
    f.write_all((serde_json::to_string(q)? + "\n").as_bytes())?;
    let mut line = String::new();
    BufReader::new(f).read_line(&mut line).ok();
    ensure!(!line.is_empty(), "the wtm daemon stopped while working; see {}", home().join("daemon.log").display());
    let v: Value = serde_json::from_str(&line)?;
    if let Some(e) = v["error"].as_str() {
        bail!("{e}");
    }
    Ok(serde_json::from_value(v["ok"].clone())?)
}

fn connect(start: bool) -> Result<File> {
    let open = || File::options().read(true).write(true).open(pipe_name());
    let mut started = false;
    let t = Instant::now();
    loop {
        match open() {
            Ok(f) => return Ok(f),
            Err(e) if e.raw_os_error() == Some(ERROR_PIPE_BUSY as i32) => {}
            // The daemon is there, but this process may not reach it: a sandbox, such as Codex's.
            // Starting another daemon wouldn't help.
            Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {
                return Err(e).with_context(|| format!("connect to the wtm daemon at {}", pipe_name()))
            }
            Err(_) if !start => bail!("the wtm daemon isn't running"),
            Err(_) if !started => {
                spawn_daemon()?;
                started = true;
            }
            Err(_) => {}
        }
        ensure!(t.elapsed() < Duration::from_secs(60), "the wtm daemon doesn't answer; see {}", home().join("daemon.log").display());
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Whether access was denied somewhere along `e`.
pub fn access_denied(e: &anyhow::Error) -> bool {
    e.chain().any(|c| c.downcast_ref::<std::io::Error>().is_some_and(|e| e.kind() == std::io::ErrorKind::PermissionDenied))
}

/// What to do about access denied: wtm needs its daemon's pipe and its own folder, which a sandbox
/// (such as Codex's) may not allow. Nothing is wrong with the installation.
pub fn access_denied_hint() -> String {
    format!("wtm needs to reach its daemon (pipe {}) and to write in {}, and a sandbox, such as Codex's, \
can block both. wtm itself is fine, and no admin rights are needed: run the same command outside the sandbox. \
An agent should ask for approval to run it unsandboxed (escalated), not give up on wtm.", pipe_name(), home().display())
}

/// wtm.exe itself, also when asked from the tray app next to it.
pub fn wtm_exe() -> Result<PathBuf> {
    if let Some(p) = std::env::var_os("WTM_EXE") {
        return Ok(p.into());
    }
    let me = std::env::current_exe()?;
    if me.file_name().is_some_and(|n| n.eq_ignore_ascii_case("wtm.exe")) {
        return Ok(me);
    }
    let p = me.with_file_name("wtm.exe");
    ensure!(p.exists(), "wtm.exe is missing next to {}", me.display());
    Ok(p)
}

fn spawn_daemon() -> Result<()> {
    // Child processes get every inheritable handle. If the daemon kept the stdout pipe of a hook,
    // Claude Code would wait for that pipe to close for as long as the daemon lives.
    for h in [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE] {
        unsafe { SetHandleInformation(GetStdHandle(h), HANDLE_FLAG_INHERIT, 0) };
    }
    std::fs::create_dir_all(home()).with_context(|| format!("create {}", home().display()))?;
    let log = File::options().create(true).append(true).open(home().join("daemon.log"))
        .with_context(|| format!("start the wtm daemon: open {}", home().join("daemon.log").display()))?;
    const DETACHED: u32 = 0x8 | 0x200; // DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP
    const BREAKAWAY: u32 = 0x0100_0000; // leave the job of the session that started us
    let mk = |flags| {
        std::process::Command::new(wtm_exe()?)
            .arg("daemon")
            .current_dir(home())
            .stdin(Stdio::null()).stdout(Stdio::null()).stderr(log.try_clone()?)
            .creation_flags(flags).spawn().map_err(anyhow::Error::from)
    };
    mk(DETACHED | BREAKAWAY).or_else(|_| mk(DETACHED)).context("start the wtm daemon")?;
    Ok(())
}

/// Serve until asked to stop. Fails at once if another daemon has the pipe.
pub fn serve(eng: Arc<Engine>) -> Result<()> {
    let name: Vec<u16> = pipe_name().encode_utf16().chain(Some(0)).collect();
    let pipe = |first: bool| -> Result<HANDLE> {
        // The default security lets only this user (and admins) write to the pipe.
        let flags = PIPE_ACCESS_DUPLEX | if first { FILE_FLAG_FIRST_PIPE_INSTANCE } else { 0 };
        let h = unsafe {
            CreateNamedPipeW(name.as_ptr(), flags, PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
                PIPE_UNLIMITED_INSTANCES, 65536, 65536, 0, std::ptr::null())
        };
        if h == INVALID_HANDLE_VALUE { Err(cow::os_err("open the daemon pipe")) } else { Ok(h) }
    };
    let mut h = pipe(true).context("is another wtm daemon running?")?;
    // Which daemon wrote what, when several share a log or a drive.
    eprintln!("daemon {} started, version {}, settings in {}", std::process::id(), env!("CARGO_PKG_VERSION"), home().display());
    crate::update::cleanup();
    // Clients can connect from here on, and wait until recovery is through.
    if let Err(e) = eng.recover() {
        eprintln!("recovery: {e:#}");
    }
    let bg = eng.clone();
    std::thread::spawn(move || background(&bg));
    loop {
        let ok = unsafe { ConnectNamedPipe(h, std::ptr::null_mut()) } != 0 || unsafe { GetLastError() } == ERROR_PIPE_CONNECTED;
        let next = pipe(false)?;
        let cur = std::mem::replace(&mut h, next) as usize;
        if !ok {
            unsafe { CloseHandle(cur as HANDLE) };
            continue;
        }
        let eng = eng.clone();
        std::thread::spawn(move || {
            let mut f = File::from(unsafe { OwnedHandle::from_raw_handle(cur as _) });
            let mut line = String::new();
            let Ok(r) = f.try_clone() else { return };
            if BufReader::new(r).read_line(&mut line).is_err() || line.is_empty() {
                return;
            }
            let q: Result<Request, _> = serde_json::from_str(&line);
            let stop = matches!(q, Ok(Request::Stop));
            if matches!(q, Ok(Request::StopWhenIdle)) {
                let eng = eng.clone();
                std::thread::spawn(move || loop {
                    std::thread::sleep(Duration::from_secs(1)); // lets the answer go out first
                    if let Ok(g) = eng.take_offline() {
                        std::mem::forget(g);
                        eprintln!("stopping for an update");
                        std::process::exit(0);
                    }
                });
            }
            // A bug in one request must not take the daemon down or leave the client without an answer.
            let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| dispatch(&eng, q?)))
                .unwrap_or_else(|_| Err(anyhow!("internal error; see {}", home().join("daemon.log").display())));
            let out = match res {
                Ok(v) => json!({ "ok": v }),
                Err(e) => json!({ "error": format!("{e:#}") }),
            };
            let _ = f.write_all((out.to_string() + "\n").as_bytes());
            let _ = f.sync_all(); // waits until the client has read the answer
            if stop {
                std::process::exit(0);
            }
        });
    }
}

fn user_idle() -> Duration {
    use windows_sys::Win32::System::SystemInformation::GetTickCount;
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};
    let mut i = LASTINPUTINFO { cbSize: std::mem::size_of::<LASTINPUTINFO>() as u32, dwTime: 0 };
    unsafe {
        if GetLastInputInfo(&mut i) == 0 {
            return Duration::ZERO;
        }
        Duration::from_millis(GetTickCount().wrapping_sub(i.dwTime) as u64)
    }
}

/// Takes as long as a clone, so it mustn't hold anything up.
fn refill_later(eng: &Arc<Engine>) {
    if !eng.is_busy("spares") {
        let e = eng.clone();
        std::thread::spawn(move || {
            crate::queue::background();
            if let Err(x) = e.refill_spares() {
                eprintln!("spares: {x:#}");
            }
        });
    }
}

fn background(eng: &Arc<Engine>) {
    crate::queue::background();
    // The worktree table would say "not checked yet" until the first round.
    let _ = eng.check_all(120);
    loop {
        std::thread::sleep(Duration::from_secs(eng.config().gc_interval_seconds.max(1)));
        if eng.root().is_err() {
            continue;
        }
        let _ = eng.measure_all(300);
        let _ = eng.measure_strays(600);
        let _ = eng.check_all(120);
        if let Err(e) = eng.measure_breakdown(1800) {
            eprintln!("breakdown: {e:#}");
        }
        if let Err(e) = eng.trim_spares() {
            eprintln!("spares: {e:#}");
        }
        if let Err(e) = eng.gc() {
            eprintln!("gc: {e:#}");
        }
        refill_later(eng);
        let away = user_idle().as_secs_f64() >= eng.config().away_minutes * 60.0;
        if away {
            if let Err(e) = eng.refresh_stale() {
                eprintln!("golden refresh: {e:#}");
            }
        }
        if let Err(e) = crate::compact::auto(eng, away) {
            eprintln!("compact: {e:#}");
        }
    }
}

fn dispatch(e: &Arc<Engine>, q: Request) -> Result<Value> {
    use Request::*;
    // Only these leave things as they are. After anything else the app should see the change at
    // once, also if it asked for the status while the change was being made.
    let changes = !matches!(q, Ping | Status | Logs { .. } | Metrics { .. } | RepoFor { .. } | WorktreeFor { .. } | GetConfig | SetupProgress | DriveStatus | Volumes | Inspect { .. } | Packages);
    if changes {
        e.forget_status_cache();
    }
    let res = answer(e, q);
    if changes {
        e.forget_status_cache();
    }
    res
}

fn answer(e: &Arc<Engine>, q: Request) -> Result<Value> {
    use Request::*;
    if matches!(q, Create { .. } | Remove { .. } | RemoveStray { .. } | Restore { .. } | GoldenRefresh { .. } | RepoFor { .. } | WorktreeFor { .. } | SessionEnd { .. }) {
        e.wait_online();
    }
    Ok(match q {
        Ping => json!(env!("CARGO_PKG_VERSION")),
        Stop => {
            ensure!(!e.building(), "a build is running; try again when it's done");
            json!(null)
        }
        StopWhenIdle => json!(null),
        Status => json!(e.status()?),
        Measure => {
            e.measure_all(0)?;
            e.check_all(0)?;
            e.measure_breakdown(0)?;
            json!(e.status()?)
        }
        Logs { n } => json!(e.reg().logs(n)?),
        Metrics { days, recent } => json!(e.metrics(days, recent)?),
        RepoFor { path } => json!(e.repo_for_path(&path)?),
        WorktreeFor { path } => json!(e.reg().worktrees()?.into_iter().find(|w| cow::is_inside(&path, &w.path))),
        Enroll { path } => json!(e.enroll(&path, None)?),
        RepoRemove { repo, pid } => json!(e.remove_repo(&repo, pid)?),
        QuotaAdvice { choices, sizes } => json!(crate::quota::for_setup(e, &choices, &sizes)?),
        RepoSettings { repo, mut settings } => {
            let mut r = e.find_repo(&repo)?;
            settings.quota_gb = settings.quota_gb.or(r.settings.quota_gb);
            ensure!(settings.quota_gb.is_none_or(|q| q.is_finite() && q > 0.0), "the quota must be more than 0 GB");
            for b in &settings.golden_branches {
                git::branch_tip(&r.path, b)?;
            }
            r.settings = settings;
            e.reg().put_repo(&r)?;
            json!(r)
        }
        GoldenRefresh { repo, branch } => json!(e.refresh_golden(&repo, &branch)?),
        GoldenRemove { repo, branch } => {
            let r = e.find_repo(&repo)?;
            e.root()?;
            let g = e.reg().goldens(&r.id)?.into_iter().find(|g| g.branch == branch && g.state == "ready").context("no such base checkout")?;
            e.delete_golden(&r, &g)?;
            json!(null)
        }
        Create(q) => json!(e.create(q)?),
        Remove { id, pid, why } => json!(e.remove(id, pid, &why)?),
        RemoveStray { path, pid } => json!(e.remove_stray(&path, pid)?),
        Bench { repo, threads, files } => json!(e.bench(&repo, &threads, files)?),
        Fetch { repo } => {
            e.fetch(&repo)?;
            json!(e.status()?)
        }
        Pin { id, on } => {
            e.reg().set_pinned(id, on)?;
            json!(null)
        }
        SessionEnd { session, worktree } => {
            for w in e.reg().worktrees()? {
                let by_session = session.is_some() && w.session == session;
                if by_session || Some(w.id) == worktree {
                    e.reg().set_session(w.id, None, Some(e.now()))?;
                    e.log("session-end", &w.name);
                }
            }
            json!(null)
        }
        Restore { id, name } => json!(e.restore(id, name)?),
        Gc { dry_run } => {
            e.measure_all(0)?;
            if dry_run { json!(e.gc_plan()?) } else {
                e.trim_spares()?;
                let r = json!(e.gc()?);
                refill_later(e);
                r
            }
        }
        DriveStatus => json!(crate::compact::status(e)?),
        DriveResize { size_gb } => json!(crate::compact::resize(e, size_gb)?),
        Volumes => json!(cow::volumes()),
        Compact => json!(crate::compact::compact(e)?),
        GetConfig => json!(e.config()),
        SetConfig { config } => {
            config.validate()?;
            if config.root != e.config().root {
                e.set_root(&config.root)?;
            }
            e.set_config(config)?;
            json!(null)
        }
        Inspect { path } => json!(inspect::inspect(&path, Some(e))?),
        Packages => json!(crate::packages::caches(e)?),
        PackagesMove => {
            let root = e.root()?;
            let mut trees = vec![];
            for r in e.reg().repos()?.into_iter().filter(|r| inspect::is_dotnet(&r.path)) {
                trees.push(r.path.clone());
                trees.extend(e.base_trees(&r)?);
            }
            let m = crate::packages::move_to_drive(&root, &trees)?;
            e.log("packages", &format!("NuGet cache at {}, {} packages copied in", m.folder.display(), m.packages));
            *e.breakdown.lock().unwrap() = None;
            json!(m)
        }
        GitMaintenance { repo } => json!(e.git_maintenance(&repo)?),
        Relink { dry_run, worktrees } => {
            let r = e.relink(dry_run, worktrees)?;
            if !dry_run {
                *e.breakdown.lock().unwrap() = None;
            }
            json!(r)
        }
        SetupPlan { choices } => json!(setup::plan(e, &choices)?),
        SetupRun { choices } => json!(setup::run(e, &choices)?),
        SetupProgress => json!(setup::progress()),
        SetupUndo { source } => json!(setup::undo(e, &source)?),
        SetupFinalize { source, rename_old } => json!(setup::finalize(&source, rename_old)?),
    })
}
