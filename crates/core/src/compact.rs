//! Shrink an expandable Dev Drive file without asking for admin rights each time.
//!
//! Setup registers one scheduled task with admin rights, which the user may start but not change.
//! Its program sits in Program Files and its command line is fixed, so it can do only one thing:
//! compact this one disk. The helper side uses no PowerShell and no PATH lookup, because the task
//! inherits environment variables and module folders that any program of the user can write to.
use crate::config::home;
use crate::cow;
use crate::engine::Engine;
use crate::{drive, git, procs};
use anyhow::{bail, ensure, Context, Result};
use serde::{Deserialize, Serialize};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant, SystemTime};
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Storage::FileSystem::*;
use windows_sys::Win32::Storage::Vhd::*;
use windows_sys::Win32::System::IO::DeviceIoControl;
use windows_sys::Win32::System::SystemInformation::GetSystemDirectoryW;
use windows_sys::Win32::System::Threading::{CreateMutexW, ReleaseMutex, WaitForSingleObject};

const FSCTL_LOCK_VOLUME: u32 = 0x0009_0018;
const FSCTL_DISMOUNT_VOLUME: u32 = 0x0009_0020;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Compacted {
    pub before: u64,
    pub after: u64,
}

fn system32() -> PathBuf {
    let mut b = [0u16; 260];
    let n = unsafe { GetSystemDirectoryW(b.as_mut_ptr(), 260) } as usize;
    PathBuf::from(String::from_utf16_lossy(&b[..n]))
}
fn program_dir() -> PathBuf {
    // Fixed on purpose: %ProgramFiles% can be changed by the user.
    system32().ancestors().nth(2).unwrap().join("Program Files").join("wtm")
}
pub fn task_name(letter: char) -> String {
    format!(r"wtm\compact-{letter}")
}
fn result_file(letter: char) -> PathBuf {
    program_dir().join(format!("compact-{letter}.json"))
}
fn schtasks(args: &[&str]) -> Result<String> {
    let o = Command::new(system32().join("schtasks.exe")).args(args).creation_flags(git::CREATE_NO_WINDOW).output()?;
    ensure!(o.status.success(), "schtasks: {}", String::from_utf8_lossy(&o.stderr).trim());
    Ok(String::from_utf8_lossy(&o.stdout).into_owned())
}

// ---- runs elevated ----

/// Install the helper and its task. `user` is the account that may start it.
pub fn install_elevated(file: &Path, letter: char, at_boot: bool, user: &str) -> Result<()> {
    drive::check_path(file, letter)?;
    ensure!(!user.is_empty() && user.chars().all(|c| c.is_alphanumeric() || r"\-_. ".contains(c)), "unexpected account name");
    let dir = program_dir();
    std::fs::create_dir_all(&dir)?;
    let exe = dir.join("wtm-helper.exe");
    std::fs::copy(std::env::current_exe()?, &exe)?;
    windowless(&exe)?;
    let x = |s: String| s.replace('&', "&amp;").replace('<', "&lt;").replace('"', "&quot;");
    let args = format!("elevated --result \"{}\" compact --file \"{}\" --letter {letter}{}", result_file(letter).display(), file.display(), if at_boot { " --at-boot" } else { "" });
    let xml = format!(
        r#"<?xml version="1.0" encoding="UTF-16"?>
<Task version="1.2" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <RegistrationInfo><Description>Shrinks the wtm Dev Drive file. Started by wtm while the drive is not in use.</Description></RegistrationInfo>
  <Principals><Principal id="a"><UserId>{}</UserId><LogonType>InteractiveToken</LogonType><RunLevel>HighestAvailable</RunLevel></Principal></Principals>
  <Settings><MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy><DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries><StopIfGoingOnBatteries>false</StopIfGoingOnBatteries><ExecutionTimeLimit>PT2H</ExecutionTimeLimit><AllowStartOnDemand>true</AllowStartOnDemand></Settings>
  <Actions Context="a"><Exec><Command>{}</Command><Arguments>{}</Arguments></Exec></Actions>
</Task>"#, x(user.into()), x(exe.display().to_string()), x(args));
    let f = dir.join("task.xml");
    let utf16: Vec<u8> = std::iter::once(0xfeffu16).chain(xml.encode_utf16()).flat_map(|c| c.to_le_bytes()).collect();
    std::fs::write(&f, utf16)?;
    let r = schtasks(&["/create", "/f", "/tn", &task_name(letter), "/xml", &f.to_string_lossy()]);
    let _ = std::fs::remove_file(&f);
    r.map(|_| ())
}

/// Mark the helper as a windowed program. The task runs it in the user's session, where Windows
/// would open a console window for a console program. The helper prints nothing; it writes its
/// result to a file.
fn windowless(exe: &Path) -> Result<()> {
    const GUI: u16 = 2;
    const CONSOLE: u16 = 3;
    let mut b = std::fs::read(exe)?;
    let pe = b.get(0x3c..0x40).map(|s| u32::from_le_bytes(s.try_into().unwrap()) as usize).context("not a program file")?;
    ensure!(b.get(pe..pe + 4) == Some(&b"PE\0\0"[..]), "not a program file");
    // The subsystem field sits 68 bytes into the optional header, which follows the 20-byte COFF header.
    let at = pe + 4 + 20 + 68;
    let field = b.get_mut(at..at + 2).context("not a program file")?;
    match u16::from_le_bytes([field[0], field[1]]) {
        GUI => return Ok(()),
        CONSOLE => field.copy_from_slice(&GUI.to_le_bytes()),
        s => bail!("unexpected program subsystem {s}"),
    }
    std::fs::write(exe, b)?;
    Ok(())
}

pub fn uninstall_elevated(letter: char) -> Result<()> {
    let _ = schtasks(&["/delete", "/f", "/tn", &task_name(letter)]);
    let _ = std::fs::remove_file(result_file(letter));
    let dir = program_dir();
    // The helper stays while another drive's task needs it.
    if !std::fs::read_dir(&dir).is_ok_and(|d| d.flatten().any(|e| e.file_name().to_string_lossy().starts_with("compact-"))) {
        let _ = std::fs::remove_file(dir.join("wtm-helper.exe"));
        let _ = std::fs::remove_dir(&dir);
    }
    Ok(())
}

pub(crate) struct Volume(HANDLE);
impl Drop for Volume {
    fn drop(&mut self) {
        unsafe { CloseHandle(self.0) };
    }
}

/// Exclusive use of the volume. Windows grants it only when no file on it is open.
pub(crate) fn lock(letter: char) -> Result<Volume> {
    let p: Vec<u16> = format!(r"\\.\{letter}:").encode_utf16().chain(Some(0)).collect();
    let h = unsafe { CreateFileW(p.as_ptr(), GENERIC_READ | GENERIC_WRITE, FILE_SHARE_READ | FILE_SHARE_WRITE, std::ptr::null(), OPEN_EXISTING, 0, std::ptr::null_mut()) };
    if h == INVALID_HANDLE_VALUE {
        return Err(cow::os_err("open the drive"));
    }
    let v = Volume(h);
    let io = |code| unsafe { DeviceIoControl(h, code, std::ptr::null(), 0, std::ptr::null_mut(), 0, &mut 0, std::ptr::null_mut()) != 0 };
    let t = Instant::now();
    while !io(FSCTL_LOCK_VOLUME) {
        ensure!(t.elapsed() < Duration::from_secs(20), "a program has a file on {letter}: open, so nothing was changed");
        std::thread::sleep(Duration::from_millis(250));
    }
    ensure!(io(FSCTL_DISMOUNT_VOLUME), "could not take {letter}: offline");
    Ok(v)
}

pub fn compact_elevated(file: &Path, letter: char, at_boot: bool) -> Result<Compacted> {
    drive::check_path(file, letter)?;
    let before = std::fs::metadata(file)?.len();
    // Tell the disk which blocks are free; only those can be given back.
    let trim = Command::new(system32().join("defrag.exe")).args([&format!("{letter}:"), "/L"]).creation_flags(git::CREATE_NO_WINDOW).output()?;
    ensure!(trim.status.success(), "could not release free blocks: {}", String::from_utf8_lossy(&trim.stdout).trim());
    drop(lock(letter)?);
    drive::detach(file)?;
    let r = (|| {
        let d = drive::open_disk(file, VIRTUAL_DISK_ACCESS_METAOPS)?;
        let p = COMPACT_VIRTUAL_DISK_PARAMETERS { Version: COMPACT_VIRTUAL_DISK_VERSION_1, ..unsafe { std::mem::zeroed() } };
        let e = unsafe { CompactVirtualDisk(d.0, COMPACT_VIRTUAL_DISK_FLAG_NONE, &p, std::ptr::null()) };
        ensure!(e == 0, "compact: {}", std::io::Error::from_raw_os_error(e as i32));
        Ok(())
    })();
    // Whatever happened, bring the drive back.
    reattach(file, letter, at_boot)?;
    r?;
    Ok(Compacted { before, after: std::fs::metadata(file)?.len() })
}

/// Attach a disk taken offline by `lock` and `detach` again, and wait for its drive letter.
pub(crate) fn reattach(file: &Path, letter: char, at_boot: bool) -> Result<()> {
    let mut back = drive::attach(file, at_boot, true);
    for _ in 0..5 {
        if back.is_ok() { break }
        std::thread::sleep(Duration::from_secs(1));
        back = drive::attach(file, at_boot, true);
    }
    back.context("the drive could not be attached again")?;
    let t = Instant::now();
    while !Path::new(&format!("{letter}:\\")).exists() {
        ensure!(t.elapsed() < Duration::from_secs(30), "the disk is attached, but {letter}: did not come back");
        std::thread::sleep(Duration::from_millis(200));
    }
    Ok(())
}

// ---- runs as the user ----

/// Only one wtm takes a drive offline at a time. Two daemons can manage the same drive with
/// settings of their own (another WTM_HOME, a test run, one left over from an earlier version);
/// without this, one took the drive away from under the other while both compacted.
pub(crate) struct DriveTurn(HANDLE);
impl Drop for DriveTurn {
    fn drop(&mut self) {
        unsafe {
            ReleaseMutex(self.0);
            CloseHandle(self.0);
        }
    }
}

/// Fails at once if another wtm is compacting or resizing the drive. Released on drop, by the same thread.
pub(crate) fn drive_turn(letter: char) -> Result<DriveTurn> {
    let name: Vec<u16> = format!(r"Local\wtm-offline-{}", letter.to_ascii_uppercase()).encode_utf16().chain(Some(0)).collect();
    let h = unsafe { CreateMutexW(std::ptr::null(), 0, name.as_ptr()) };
    if h.is_null() {
        return Err(cow::os_err("create the drive lock"));
    }
    // WAIT_ABANDONED: the one that held it ended without letting go; the turn is ours now.
    match unsafe { WaitForSingleObject(h, 0) } {
        WAIT_OBJECT_0 | WAIT_ABANDONED => Ok(DriveTurn(h)),
        _ => {
            unsafe { CloseHandle(h) };
            bail!("another wtm is compacting or resizing {letter}: already; try again when it is done")
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DriveStatus {
    pub file: PathBuf,
    pub letter: char,
    pub file_bytes: u64,
    pub used_bytes: u64,
    /// Size of the Dev Drive itself.
    #[serde(default)]
    pub size_bytes: u64,
    /// Free space on the drive that holds the file.
    pub host_free: u64,
    /// The task exists, so compacting needs no admin rights.
    pub can_compact: bool,
}

pub fn enabled(letter: char) -> bool {
    schtasks(&["/query", "/tn", &task_name(letter)]).is_ok()
}

fn letter_of(root: &Path) -> Result<char> {
    cow::volume_root(root)?.to_string_lossy().chars().next().filter(|c| c.is_ascii_alphabetic()).map(|c| c.to_ascii_uppercase()).context("the wtm folder is not on a drive letter")
}

pub fn status(eng: &Engine) -> Result<Option<DriveStatus>> {
    let c = eng.config();
    let Some(file) = c.disk_file else { return Ok(None) };
    let letter = letter_of(&eng.root()?)?;
    let (free, total) = cow::volume_space(&c.root)?;
    let (file_bytes, host_free) = (std::fs::metadata(&file)?.len(), cow::volume_space(&file)?.0);
    Ok(Some(DriveStatus { file_bytes, host_free, file, letter, used_bytes: total - free, size_bytes: total, can_compact: enabled(letter) }))
}

impl DriveStatus {
    /// Space in the file that holds no data.
    pub fn spare(&self) -> u64 {
        self.file_bytes.saturating_sub(self.used_bytes)
    }
}

/// Free and total space of the wtm volume. An expandable disk claims its full size, but can't hold
/// more than its own spare blocks plus what is free on the drive its file is on.
pub fn real_space(c: &crate::config::Config) -> Result<(u64, u64)> {
    let (free, total) = cow::volume_space(&c.root)?;
    let Some(f) = &c.disk_file else { return Ok((free, total)) };
    let (Ok(m), Ok((host, _))) = (std::fs::metadata(f), cow::volume_space(f)) else { return Ok((free, total)) };
    Ok((free.min(host + m.len().saturating_sub(total - free)), total))
}

/// Overwrite the free space inside the file with zeros. ReFS does not pass deletes on to the disk
/// file (neither `defrag /L` nor file-level trim has an effect), but compacting drops all-zero blocks.
/// Zeros don't make the file grow either; the check is there in case that ever changes.
fn zero_spare(s: &DriveStatus, root: &Path) -> Result<()> {
    use std::io::Write;
    use std::os::windows::fs::OpenOptionsExt;
    const STEP: u64 = 64 << 20;
    const MAY_GROW: u64 = 256 << 20;
    ensure!(s.host_free > 2 * MAY_GROW, "the drive holding {} is too full to compact it", s.file.display());
    let mut f = std::fs::OpenOptions::new().write(true).create(true).truncate(true).custom_flags(FILE_FLAG_DELETE_ON_CLOSE)
        .open(root.join(".wtm-zero"))?;
    let zeros = vec![0u8; 4 << 20];
    let goal = s.file_bytes.min(cow::volume_space(root)?.0.saturating_sub(1 << 30));
    let mut done = 0;
    while done < goal && std::fs::metadata(&s.file)?.len() < s.file_bytes + MAY_GROW {
        for _ in 0..STEP / zeros.len() as u64 {
            f.write_all(&zeros)?;
        }
        f.sync_all()?;
        done += STEP;
    }
    Ok(())
}

/// Start the task and wait for its result.
fn run_helper(letter: char) -> Result<Compacted> {
    // The task starts no second copy while one runs, so the result would never come.
    if let Some(p) = procs::named("wtm-helper.exe").first() {
        bail!("the compacting helper still runs from an earlier attempt (process {}); try again when it has ended", p.pid);
    }
    let out = result_file(letter);
    let stamp = |p: &Path| std::fs::metadata(p).and_then(|m| m.modified()).unwrap_or(SystemTime::UNIX_EPOCH);
    let old = stamp(&out);
    schtasks(&["/run", "/tn", &task_name(letter)])?;
    let t = Instant::now();
    while stamp(&out) == old {
        ensure!(t.elapsed() < Duration::from_secs(3600), "compacting didn't finish within an hour");
        std::thread::sleep(Duration::from_millis(300));
    }
    std::thread::sleep(Duration::from_millis(200));
    let v: serde_json::Value = serde_json::from_slice(&std::fs::read(&out)?)?;
    if let Some(e) = v["error"].as_str() {
        bail!("{e}");
    }
    Ok(serde_json::from_value(v["ok"].clone())?)
}

/// Compact now. Refuses while anything runs on the drive.
pub fn compact(eng: &Engine) -> Result<Compacted> {
    let s = status(eng)?.context("wtm doesn't manage the disk file of this drive")?;
    ensure!(s.can_compact, "compacting isn't enabled; run: wtm drive enable-compact (asks for admin rights once)");
    let _turn = drive_turn(s.letter)?;
    let root = PathBuf::from(format!("{}:\\", s.letter));
    let users = procs::inside(&procs::working_dirs(), &root);
    ensure!(users.is_empty(), "{} is in use by {}", root.display(), users.iter().map(|p| format!("{} ({})", p.name, p.pid)).collect::<Vec<_>>().join(", "));
    // ReFS frees the space of deleted files in steps, up to 25 seconds later.
    let used = || cow::volume_space(&root).map(|(f, t)| t - f);
    let (t, mut last) = (Instant::now(), (Instant::now(), used()?));
    while last.0.elapsed() < Duration::from_secs(40) && t.elapsed() < Duration::from_secs(120) {
        std::thread::sleep(Duration::from_secs(1));
        let u = used()?;
        if u.abs_diff(last.1) > 16 << 20 {
            last = (Instant::now(), u);
        }
    }
    // Measured again: until now, written data may still have been on its way into the file.
    let s = status(eng)?.context("the drive went away")?;
    // From here on every request that needs the drive gets a clear answer instead of an odd error.
    let _hold = eng.take_offline()?;
    stop_fsmonitors(eng)?;
    // ReFS places new data onwards from where it wrote last. Attaching the disk again resets that, so
    // the zeros land in the old blocks and not in never used space.
    let first = run_helper(s.letter)?;
    zero_spare(&s, &eng.config().root)?;
    let c = Compacted { before: first.before, ..run_helper(s.letter)? };
    eng.log("compact", &format!("{}: {:.1} GB to {:.1} GB", s.file.display(), c.before as f64 / 1e9, c.after as f64 / 1e9));
    Ok(c)
}

/// git's file watchers keep files on the drive open, which would stop it from going offline.
fn stop_fsmonitors(eng: &Engine) -> Result<()> {
    for r in eng.reg().repos()? {
        for w in git::worktrees(&r.path).unwrap_or_default() {
            if w.path.exists() {
                let _ = git::run(&w.path, &["fsmonitor--daemon", "stop"]);
            }
        }
    }
    Ok(())
}

/// Make the Dev Drive bigger. Asks for admin rights. ReFS can't shrink, so it only grows.
pub fn resize(eng: &Engine, size_gb: u64) -> Result<DriveStatus> {
    let s = status(eng)?.context("wtm didn't create this drive, so it can't resize it; use Windows Settings, System, Storage, Disks & volumes")?;
    let new = size_gb << 30;
    ensure!(size_gb >= drive::MIN_GB, "a Dev Drive must be at least {} GB", drive::MIN_GB);
    ensure!(new >= s.size_bytes + (1 << 30), "the drive has {:.1} GB already; it can only grow", s.size_bytes as f64 / (1u64 << 30) as f64);
    // A fixed-size file takes all of its size at once; an expandable one only grows as data is written.
    let fixed = s.file_bytes + (1 << 30) >= s.size_bytes;
    if fixed {
        let need = new - s.file_bytes + (2 << 30);
        ensure!(s.host_free >= need, "the disk file has a fixed size, so it needs {:.0} GB more on the drive that holds it, which has {:.0} GB free",
            need as f64 / (1u64 << 30) as f64, s.host_free as f64 / (1u64 << 30) as f64);
    }
    // Windows may have to detach the disk for a moment, so keep work off it meanwhile.
    let _turn = drive_turn(s.letter)?;
    let _hold = eng.take_offline()?;
    stop_fsmonitors(eng)?;
    drive::resize(&s.file, s.letter, size_gb)?;
    let after = status(eng)?.context("the drive went away")?;
    eng.log("resize", &format!("{}: {:.1} GB to {:.1} GB", s.file.display(), s.size_bytes as f64 / 1e9, after.size_bytes as f64 / 1e9));
    Ok(after)
}

/// The drive holding the disk file runs low, and compacting would help.
pub fn pressure(s: &DriveStatus, host_floor_gb: f64) -> bool {
    s.can_compact && (s.host_free as f64) < host_floor_gb * (1u64 << 30) as f64 && s.spare() > 1 << 30
}

/// Worth the short interruption: over 5 GB, and over a fifth of the file.
pub fn worthwhile(s: &DriveStatus) -> bool {
    s.can_compact && s.spare() > 5 << 30 && s.spare() > s.file_bytes / 5
}

/// Called from the timer. Normally waits until nobody uses the machine and tries every 6 hours at
/// most. When the host drive runs low it doesn't wait for that, only for the Dev Drive to be unused.
pub fn auto(eng: &Engine, user_away: bool) -> Result<()> {
    let c = eng.config();
    if !c.auto_compact || c.disk_file.is_none() {
        return Ok(());
    }
    let note = home().join("last-compact");
    let since = std::fs::metadata(&note).and_then(|m| m.modified()).map_or(Duration::MAX, |t| t.elapsed().unwrap_or_default());
    if since < Duration::from_secs(1800) {
        return Ok(());
    }
    let Some(s) = status(eng)? else { return Ok(()) };
    let normal = user_away && since > Duration::from_secs(6 * 3600) && worthwhile(&s);
    if !normal && !pressure(&s, c.host_floor_gb) {
        return Ok(());
    }
    std::fs::write(note, "")?;
    compact(eng).map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn subsystem(p: &Path) -> u16 {
        let b = std::fs::read(p).unwrap();
        let pe = u32::from_le_bytes(b[0x3c..0x40].try_into().unwrap()) as usize;
        u16::from_le_bytes(b[pe + 92..pe + 94].try_into().unwrap())
    }

    #[test]
    fn helper_gets_no_console() {
        let dir = std::env::temp_dir().join(format!("wtm-windowless-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let exe = dir.join("helper.exe");
        std::fs::copy(std::env::current_exe().unwrap(), &exe).unwrap();
        assert_eq!(subsystem(&exe), 3);
        windowless(&exe).unwrap();
        assert_eq!(subsystem(&exe), 2);
        windowless(&exe).unwrap();
        assert_eq!(subsystem(&exe), 2);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
