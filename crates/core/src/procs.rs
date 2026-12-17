//! Find and stop the processes that keep a worktree busy, and only those.
use crate::cow::{is_inside, par_for, walk_files, wide};
use anyhow::{bail, Result};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};
use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};
use windows_sys::Win32::System::RestartManager::*;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Proc {
    pub pid: u32,
    pub name: String,
}

/// Never stopped, even when they hold a file: removal fails with a message instead.
const PROTECTED: &[&str] = &["claude.exe", "codex.exe", "explorer.exe", "devenv.exe", "code.exe", "rider64.exe", "wtm.exe", "wtm-tray.exe", "system"];

fn system() -> System {
    let mut s = System::new();
    s.refresh_processes_specifics(ProcessesToUpdate::All, true,
        ProcessRefreshKind::nothing().with_cwd(UpdateKind::Always).with_exe(UpdateKind::Always));
    s
}

/// Folders processes work in right now. One snapshot serves a whole GC run.
pub fn working_dirs() -> Vec<(Proc, PathBuf)> {
    let s = system();
    let mut v = vec![];
    for (pid, p) in s.processes() {
        let pr = Proc { pid: pid.as_u32(), name: p.name().to_string_lossy().into_owned() };
        for d in [p.cwd(), p.exe()].into_iter().flatten() {
            v.push((pr.clone(), d.to_path_buf()));
        }
    }
    v
}

/// Running processes with this file name, case ignored.
pub fn named(name: &str) -> Vec<Proc> {
    let mut s = System::new();
    s.refresh_processes_specifics(ProcessesToUpdate::All, true, ProcessRefreshKind::nothing());
    s.processes().iter().filter(|(_, p)| p.name().to_string_lossy().eq_ignore_ascii_case(name))
        .map(|(pid, p)| Proc { pid: pid.as_u32(), name: p.name().to_string_lossy().into_owned() }).collect()
}

pub fn inside(dirs: &[(Proc, PathBuf)], root: &Path) -> Vec<Proc> {
    let m: BTreeMap<u32, Proc> = dirs.iter().filter(|(_, d)| is_inside(d, root)).map(|(p, _)| (p.pid, p.clone())).collect();
    m.into_values().collect()
}

/// Files under `root` some process has open.
fn busy_files(root: &Path) -> Vec<PathBuf> {
    let files = walk_files(root);
    let busy = Mutex::new(vec![]);
    let _ = par_for(&files, |(p, _)| {
        // Asking for exclusive access fails with a sharing violation if anyone else has it open.
        if let Err(e) = std::fs::OpenOptions::new().read(true).share_mode(0).open(p) {
            if matches!(e.raw_os_error(), Some(32) | Some(33)) {
                busy.lock().unwrap().push(p.clone());
            }
        }
        Ok(())
    });
    busy.into_inner().unwrap()
}

fn restart_manager(files: &[PathBuf]) -> Vec<Proc> {
    if files.is_empty() {
        return vec![];
    }
    let names: Vec<Vec<u16>> = files.iter().map(|f| wide(f)).collect();
    let ptrs: Vec<*const u16> = names.iter().map(|n| n.as_ptr()).collect();
    let mut out = vec![];
    unsafe {
        let mut h = 0u32;
        let mut key = [0u16; 64];
        if RmStartSession(&mut h, 0, key.as_mut_ptr()) != 0 {
            return out;
        }
        if RmRegisterResources(h, ptrs.len() as u32, ptrs.as_ptr(), 0, std::ptr::null(), 0, std::ptr::null()) == 0 {
            let (mut need, mut n, mut why) = (0u32, 0u32, 0u32);
            let mut v: Vec<RM_PROCESS_INFO> = vec![];
            for _ in 0..5 {
                n = v.len() as u32;
                let r = RmGetList(h, &mut need, &mut n, v.as_mut_ptr(), &mut why);
                if r != 234 {
                    if r != 0 { n = 0 }
                    break;
                }
                v = vec![std::mem::zeroed(); need as usize + 4];
            }
            for p in v.iter().take(n as usize) {
                let end = p.strAppName.iter().position(|c| *c == 0).unwrap_or(0);
                out.push(Proc { pid: p.Process.dwProcessId, name: String::from_utf16_lossy(&p.strAppName[..end]) });
            }
        }
        RmEndSession(h);
    }
    out
}

/// Processes working in `root`; with `deep`, also those holding any file in it open.
pub fn holders(root: &Path, deep: bool) -> Vec<Proc> {
    let s = system();
    let mut m: BTreeMap<u32, Proc> = inside(&working_dirs(), root).into_iter().map(|p| (p.pid, p)).collect();
    for p in if deep { restart_manager(&busy_files(root)) } else { vec![] } {
        // The Restart Manager gives a friendly name; the protected list needs the exe name.
        let name = s.process(Pid::from_u32(p.pid)).map(|x| x.name().to_string_lossy().into_owned()).unwrap_or(p.name);
        m.insert(p.pid, Proc { pid: p.pid, name });
    }
    m.remove(&std::process::id());
    m.into_values().collect()
}

/// `pid` and every process above it.
pub fn ancestry(pid: u32) -> HashSet<u32> {
    let s = system();
    let mut v = HashSet::new();
    let mut p = Some(Pid::from_u32(pid));
    while let Some(x) = p {
        if x.as_u32() == 0 || !v.insert(x.as_u32()) {
            break;
        }
        p = s.process(x).and_then(|q| q.parent());
    }
    v
}

/// Stop whatever holds `root`. `keep` are the caller and its parents: the Claude session that
/// asks for the removal often sits in the worktree itself and must survive.
pub fn release(root: &Path, keep: &HashSet<u32>, grace: Duration, deep: bool) -> Result<Vec<Proc>> {
    let t = Instant::now();
    let mut found = holders(root, deep);
    // Short-lived tools (a git call, a finishing compiler) get time to exit by themselves.
    while !found.is_empty() && t.elapsed() < grace {
        std::thread::sleep(Duration::from_millis(200));
        found = holders(root, deep);
    }
    let safe = |p: &Proc| keep.contains(&p.pid) || PROTECTED.contains(&p.name.to_lowercase().as_str());
    if let Some(p) = found.iter().find(|p| safe(p) && !keep.contains(&p.pid)) {
        bail!("{} is in use by {} (process {}); close it and try again", root.display(), p.name, p.pid);
    }
    let s = system();
    let mut stopped = vec![];
    for p in found.into_iter().filter(|p| !safe(p)) {
        if let Some(x) = s.process(Pid::from_u32(p.pid)) {
            x.kill();
            stopped.push(p);
        }
    }
    let t = Instant::now();
    while t.elapsed() < Duration::from_secs(5) && holders(root, deep).iter().any(|p| stopped.contains(p)) {
        std::thread::sleep(Duration::from_millis(100));
    }
    Ok(stopped)
}
