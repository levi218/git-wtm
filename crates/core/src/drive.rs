//! Create and remove the Dev Drive. The work runs in an elevated copy of wtm.exe (one UAC prompt).
use crate::cow::wide;
use anyhow::{bail, ensure, Context, Result};
use serde::{Deserialize, Serialize};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
use windows_sys::Win32::Storage::Vhd::*;

/// Windows refuses a Dev Drive under 50 GB; partition overhead needs a little more.
pub const MIN_GB: u64 = 51;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct DriveSpec {
    pub file: PathBuf,
    pub size_gb: u64,
    pub letter: char,
    /// Fixed size takes all its space now. Expandable grows as it fills, and is a little slower.
    pub fixed: bool,
}

/// Machine settings before wtm changed them, for undo.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Before {
    pub long_paths: Option<u32>,
}

pub fn check_path(file: &Path, letter: char) -> Result<()> {
    let f = file.to_string_lossy();
    ensure!(file.is_absolute() && f.to_lowercase().ends_with(".vhdx"), "the disk file must be a full path ending in .vhdx");
    // These values end up in commands that run as administrator.
    ensure!(!f.chars().any(|c| "\"'`$;&|<>*?%\n\r".contains(c)), "the disk file path has characters that aren't allowed");
    ensure!(letter.is_ascii_uppercase(), "the drive letter must be A to Z");
    Ok(())
}

impl DriveSpec {
    pub fn validate(&self) -> Result<()> {
        check_path(&self.file, self.letter)?;
        ensure!(self.size_gb >= MIN_GB, "a Dev Drive must be at least {MIN_GB} GB");
        Ok(())
    }

    pub fn check(&self) -> Result<()> {
        self.validate()?;
        ensure!(!self.file.exists(), "{} already exists", self.file.display());
        ensure!(!Path::new(&format!("{}:\\", self.letter)).exists(), "drive {}: is in use", self.letter);
        let free = crate::cow::volume_space(&self.file)?.0 >> 30;
        let need = if self.fixed { self.size_gb + 2 } else { 5 };
        ensure!(free >= need, "{} GB is free next to {}, but {need} GB is needed{}", free, self.file.display(),
            if self.fixed { "; an expandable disk takes space only as it fills" } else { "" });
        Ok(())
    }

    fn diskpart(&self) -> String {
        format!("create vdisk file=\"{}\" maximum={} type={}", self.file.display(), self.size_gb * 1024, if self.fixed { "fixed" } else { "expandable" })
    }
    fn format_script(&self, disk: &str) -> String {
        format!(
            "Initialize-Disk -Number {disk} -PartitionStyle GPT; $p = New-Partition -DiskNumber {disk} -UseMaximumSize; \
             $p | Format-Volume -DevDrive -NewFileSystemLabel 'wtm' -Confirm:$false | Out-Null; \
             $p | Set-Partition -NewDriveLetter {l}; icacls '{l}:\\' /grant '*S-1-5-11:(OI)(CI)M' | Out-Null", l = self.letter)
    }
    /// Exactly what the elevated helper does, for the dry run.
    pub fn commands(&self) -> Vec<String> {
        let mut v = vec![
            format!("diskpart: {}", self.diskpart()),
            "attach the disk now and at every Windows start (AttachVirtualDisk)".into(),
            self.format_script("<new disk>"),
            format!("fsutil devdrv trust {}:", self.letter),
            "Set-MpPreference -PerformanceModeStatus Enabled".into(),
            r"reg add HKLM\SYSTEM\CurrentControlSet\Control\FileSystem /v LongPathsEnabled /t REG_DWORD /d 1 /f".into(),
        ];
        if !self.fixed {
            v.push(format!("schtasks /create {} (lets wtm shrink this disk file later without asking for admin rights)", crate::compact::task_name(self.letter)));
        }
        v
    }
}

fn ps(script: &str) -> Result<String> {
    let o = Command::new("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-Command", &format!("$ErrorActionPreference='Stop'; {script}")])
        .creation_flags(crate::git::CREATE_NO_WINDOW).output()?;
    ensure!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr).trim());
    Ok(String::from_utf8_lossy(&o.stdout).trim().to_string())
}

const FS_KEY: &str = r"HKLM:\SYSTEM\CurrentControlSet\Control\FileSystem";

pub struct Disk(pub HANDLE);
impl Drop for Disk {
    fn drop(&mut self) {
        unsafe { CloseHandle(self.0) };
    }
}

pub fn open_disk(file: &Path, access: i32) -> Result<Disk> {
    let t = VIRTUAL_STORAGE_TYPE {
        DeviceId: VIRTUAL_STORAGE_TYPE_DEVICE_VHDX,
        // VIRTUAL_STORAGE_TYPE_VENDOR_MICROSOFT
        VendorId: windows_sys::core::GUID { data1: 0xec984aec, data2: 0xa0f9, data3: 0x47e9, data4: [0x90, 0x1f, 0x71, 0x41, 0x5a, 0x66, 0x34, 0x5b] },
    };
    let mut h: HANDLE = std::ptr::null_mut();
    let path: Vec<u16> = wide(file);
    let e = unsafe { OpenVirtualDisk(&t, path.as_ptr(), access, OPEN_VIRTUAL_DISK_FLAG_NONE, std::ptr::null(), &mut h) };
    if e != 0 {
        bail!("open {}: {}", file.display(), std::io::Error::from_raw_os_error(e as i32));
    }
    Ok(Disk(h))
}

/// Attach the disk for good, and with `at_boot` again at each Windows start. Returns the disk number.
pub fn attach(file: &Path, at_boot: bool, letter: bool) -> Result<u32> {
    let d = open_disk(file, VIRTUAL_DISK_ACCESS_ATTACH_RW | VIRTUAL_DISK_ACCESS_GET_INFO)?;
    let flags = ATTACH_VIRTUAL_DISK_FLAG_PERMANENT_LIFETIME
        | if at_boot { ATTACH_VIRTUAL_DISK_FLAG_AT_BOOT } else { 0 }
        | if letter { 0 } else { ATTACH_VIRTUAL_DISK_FLAG_NO_DRIVE_LETTER };
    let p = ATTACH_VIRTUAL_DISK_PARAMETERS { Version: ATTACH_VIRTUAL_DISK_VERSION_1, ..unsafe { std::mem::zeroed() } };
    let e = unsafe { AttachVirtualDisk(d.0, std::ptr::null_mut(), flags, 0, &p, std::ptr::null()) };
    if e != 0 {
        bail!("attach {}: {}", file.display(), std::io::Error::from_raw_os_error(e as i32));
    }
    let mut buf = [0u16; 260];
    let mut n = (buf.len() * 2) as u32;
    let e = unsafe { GetVirtualDiskPhysicalPath(d.0, &mut n, buf.as_mut_ptr()) };
    if e != 0 {
        bail!("find the attached disk: {}", std::io::Error::from_raw_os_error(e as i32));
    }
    let s = String::from_utf16_lossy(&buf[..buf.iter().position(|c| *c == 0).unwrap_or(0)]);
    s.trim_start_matches(r"\\.\PhysicalDrive").parse().with_context(|| format!("unexpected disk path {s}"))
}

/// Runs elevated.
pub fn create_elevated(s: &DriveSpec, user: &str) -> Result<Before> {
    s.check()?;
    std::fs::create_dir_all(s.file.parent().context("no folder")?)?;
    let r = (|| -> Result<Before> {
        ps(&format!("$f = New-TemporaryFile; Set-Content $f '{}' -Encoding ascii; diskpart /s $f.FullName; $r = $LASTEXITCODE; Remove-Item $f; if ($r) {{ throw \"diskpart failed ($r)\" }}", s.diskpart()))?;
        let n = attach(&s.file, true, false)?;
        // The number comes from the file just created; still make sure the disk is empty and has the right size.
        ps(&format!("$d = Get-Disk -Number {n}; if ($d.PartitionStyle -ne 'RAW' -or $d.Size -ne {}) {{ throw 'disk {n} is not the new disk' }}", s.size_gb << 30))?;
        ps(&s.format_script(&n.to_string()))?;
        ps(&format!("fsutil devdrv trust {}:; if ($LASTEXITCODE) {{ throw 'could not trust the drive' }}", s.letter))?;
        // Some company policies forbid this one; wtm works without it, just slower.
        let _ = ps("Set-MpPreference -PerformanceModeStatus Enabled");
        let old = ps(&format!("(Get-ItemProperty '{FS_KEY}').LongPathsEnabled"))?.parse().ok();
        ps(&format!("Set-ItemProperty '{FS_KEY}' LongPathsEnabled 1 -Type DWord"))?;
        if !s.fixed {
            crate::compact::install_elevated(&s.file, s.letter, true, user)?;
        }
        Ok(Before { long_paths: old })
    })();
    if r.is_err() {
        let _ = detach(&s.file);
        let _ = std::fs::remove_file(&s.file);
    }
    r
}

pub fn detach(file: &Path) -> Result<()> {
    let d = open_disk(file, VIRTUAL_DISK_ACCESS_DETACH)?;
    let e = unsafe { DetachVirtualDisk(d.0, DETACH_VIRTUAL_DISK_FLAG_NONE, 0) };
    ensure!(e == 0, "detach {}: {}", file.display(), std::io::Error::from_raw_os_error(e as i32));
    Ok(())
}

/// Runs elevated. Deletes the disk file with everything on it.
pub fn remove_elevated(file: &Path, letter: char, long_paths: Option<u32>) -> Result<()> {
    check_path(file, letter)?;
    crate::compact::uninstall_elevated(letter)?;
    detach(file)?;
    std::fs::remove_file(file)?;
    if let Some(v) = long_paths {
        ps(&format!("Set-ItemProperty '{FS_KEY}' LongPathsEnabled {v} -Type DWord"))?;
    }
    Ok(())
}

/// Start `wtm elevated <args>` through UAC and return what it reports.
fn elevate(args: &[String]) -> Result<String> {
    let out = crate::config::home().join(format!("elevated-{}.json", std::process::id()));
    let _ = std::fs::remove_file(&out);
    let mut all = vec!["elevated".to_string(), "--result".into(), out.to_string_lossy().into_owned()];
    all.extend(args.iter().cloned());
    let line = all.iter().map(|a| format!("\"{a}\"")).collect::<Vec<_>>().join(" ").replace('\'', "''");
    let exe = crate::ipc::wtm_exe()?.to_string_lossy().replace('\'', "''");
    ps(&format!("Start-Process -FilePath '{exe}' -ArgumentList '{line}' -Verb RunAs -WindowStyle Hidden -Wait"))
        .context("the admin step was refused or could not start")?;
    let s = std::fs::read_to_string(&out).context("the admin step ended without a result")?;
    let _ = std::fs::remove_file(&out);
    let v: serde_json::Value = serde_json::from_str(&s)?;
    if let Some(e) = v["error"].as_str() {
        bail!("{e}");
    }
    Ok(v["ok"].to_string())
}

fn account() -> String {
    let e = |k| std::env::var(k).unwrap_or_default();
    format!("{}\\{}", e("USERDOMAIN"), e("USERNAME"))
}

/// Allow compacting an existing disk file without admin rights from now on.
pub fn enable_compact(file: &Path, letter: char, at_boot: bool) -> Result<()> {
    check_path(file, letter)?;
    ensure!(file.exists(), "{} doesn't exist", file.display());
    let mut a = vec!["allow-compact".to_string(), "--file".into(), file.to_string_lossy().into_owned(), "--letter".into(), letter.to_string(), "--user".into(), account()];
    if at_boot {
        a.push("--at-boot".into());
    }
    elevate(&a).map(|_| ())
}
pub fn disable_compact(letter: char) -> Result<()> {
    elevate(&["forbid-compact".to_string(), "--letter".into(), letter.to_string()]).map(|_| ())
}

/// Runs elevated. Grows the disk file to `size_gb` and its volume with it. Windows grows an attached
/// disk as a rule; if it refuses, the disk is detached for a moment, as for compacting.
pub fn resize_elevated(file: &Path, letter: char, size_gb: u64) -> Result<()> {
    check_path(file, letter)?;
    ensure!(size_gb >= MIN_GB, "a Dev Drive must be at least {MIN_GB} GB");
    let bytes = size_gb << 30;
    if let Err(online) = resize_file(file, bytes) {
        drop(crate::compact::lock(letter).with_context(|| format!("Windows couldn't grow the attached disk ({online:#})"))?);
        detach(file)?;
        let r = resize_file(file, bytes);
        crate::compact::reattach(file, letter, true)?;
        r?;
    }
    // The volume gets the new space. Without the cache update Windows may still see the old disk size.
    ps(&format!("Update-HostStorageCache; $p = Get-Partition -DriveLetter {letter}; $max = ($p | Get-PartitionSupportedSize).SizeMax; \
                 if ($max -gt $p.Size) {{ $p | Resize-Partition -Size $max }}"))?;
    Ok(())
}

/// Only lets the size grow: without ALLOW_UNSAFE Windows refuses to cut off space a partition uses.
fn resize_file(file: &Path, bytes: u64) -> Result<()> {
    let t = VIRTUAL_STORAGE_TYPE {
        DeviceId: VIRTUAL_STORAGE_TYPE_DEVICE_VHDX,
        VendorId: windows_sys::core::GUID { data1: 0xec984aec, data2: 0xa0f9, data3: 0x47e9, data4: [0x90, 0x1f, 0x71, 0x41, 0x5a, 0x66, 0x34, 0x5b] },
    };
    let mut p: OPEN_VIRTUAL_DISK_PARAMETERS = unsafe { std::mem::zeroed() };
    p.Version = OPEN_VIRTUAL_DISK_VERSION_2;
    let mut h: HANDLE = std::ptr::null_mut();
    let path: Vec<u16> = wide(file);
    let e = unsafe { OpenVirtualDisk(&t, path.as_ptr(), VIRTUAL_DISK_ACCESS_NONE, OPEN_VIRTUAL_DISK_FLAG_NONE, &p, &mut h) };
    ensure!(e == 0, "open {}: {}", file.display(), std::io::Error::from_raw_os_error(e as i32));
    let d = Disk(h);
    let r = RESIZE_VIRTUAL_DISK_PARAMETERS { Version: RESIZE_VIRTUAL_DISK_VERSION_1, Anonymous: RESIZE_VIRTUAL_DISK_PARAMETERS_0 { Version1: RESIZE_VIRTUAL_DISK_PARAMETERS_0_0 { NewSize: bytes } } };
    let e = unsafe { ResizeVirtualDisk(d.0, RESIZE_VIRTUAL_DISK_FLAG_NONE, &r, std::ptr::null()) };
    ensure!(e == 0, "resize {}: {}", file.display(), std::io::Error::from_raw_os_error(e as i32));
    Ok(())
}

pub fn resize(file: &Path, letter: char, size_gb: u64) -> Result<()> {
    check_path(file, letter)?;
    elevate(&["resize".to_string(), "--file".into(), file.to_string_lossy().into_owned(), "--letter".into(), letter.to_string(), "--size-gb".into(), size_gb.to_string()]).map(|_| ())
}

pub fn create(s: &DriveSpec) -> Result<Before> {
    s.check()?;
    let mut a = vec!["create".to_string(), "--file".into(), s.file.to_string_lossy().into_owned(), "--size-gb".into(), s.size_gb.to_string(), "--letter".into(), s.letter.to_string(), "--user".into(), account()];
    if s.fixed {
        a.push("--fixed".into());
    }
    Ok(serde_json::from_str(&elevate(&a)?)?)
}

pub fn remove(file: &Path, letter: char, b: &Before) -> Result<()> {
    ensure!(file.exists(), "{} doesn't exist", file.display());
    let mut a = vec!["remove".to_string(), "--file".into(), file.to_string_lossy().into_owned(), "--letter".into(), letter.to_string()];
    if let Some(v) = b.long_paths {
        a.extend(["--long-paths".to_string(), v.to_string()]);
    }
    elevate(&a).map(|_| ())
}
