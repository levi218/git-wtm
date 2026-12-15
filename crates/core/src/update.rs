//! Updates from the GitHub releases of wtm. A release has `wtm-<version>-win-x64.zip`, which holds the
//! folder `wtm` with wtm.exe, wtm-tray.exe and their files. They replace the files next to wtm.exe.
//!
//! Windows lets a running program be renamed but not overwritten, so each old file is moved aside to
//! `<name>.old` first and deleted the next time wtm starts. curl.exe and tar.exe come with Windows.
use anyhow::{bail, ensure, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;

const API: &str = "https://api.github.com/repos/levi218/git-wtm/releases/latest";
const NO_WINDOW: u32 = 0x0800_0000;
/// Files moved aside by an update, deleted once nothing runs them any more.
const PARKED: &str = ".wtm-old";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Release {
    pub version: String,
    pub notes: String,
    /// The release on GitHub, for people.
    pub page: String,
    pub asset: String,
    pub url: String,
    pub sha256: Option<String>,
}

pub fn current() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

/// The folder wtm.exe is in, which an update replaces the files of.
pub fn install_dir() -> Result<PathBuf> {
    let exe = crate::ipc::wtm_exe()?;
    Ok(exe.parent().context("wtm.exe has no folder")?.to_path_buf())
}

/// False for a build in cargo's target folder, which must not replace itself with a release.
pub fn portable() -> bool {
    install_dir().is_ok_and(|d| !d.join(".fingerprint").exists())
}

fn system32(exe: &str) -> PathBuf {
    PathBuf::from(std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into())).join("System32").join(exe)
}

fn run(exe: &str, args: &[&std::ffi::OsStr]) -> Result<Vec<u8>> {
    let o = Command::new(system32(exe)).args(args).creation_flags(NO_WINDOW).output().with_context(|| format!("run {exe}"))?;
    if !o.status.success() {
        bail!("{exe} failed: {}", String::from_utf8_lossy(&o.stderr).trim());
    }
    Ok(o.stdout)
}

fn curl(max_secs: u32, extra: &[&std::ffi::OsStr], url: &str) -> Result<Vec<u8>> {
    let t = max_secs.to_string();
    let mut a: Vec<&std::ffi::OsStr> = ["-fsSL", "--proto-redir", "=https", "--retry", "2", "--max-time", &t, "-A", "wtm-updater"]
        .into_iter().map(|s| s.as_ref()).collect();
    a.extend_from_slice(extra);
    a.push(url.as_ref());
    run("curl.exe", &a)
}

/// The newest release, or None while its zip is still being built. WTM_UPDATE_URL points somewhere else, for tests.
pub fn latest() -> Result<Option<Release>> {
    let url = std::env::var("WTM_UPDATE_URL").unwrap_or_else(|_| API.into());
    let body = curl(30, &["-H".as_ref(), "Accept: application/vnd.github+json".as_ref()], &url).context("ask GitHub for the newest wtm")?;
    parse(&body)
}

fn parse(body: &[u8]) -> Result<Option<Release>> {
    let v: Value = serde_json::from_slice(body).context("GitHub's answer isn't JSON")?;
    let tag = v["tag_name"].as_str().context("the release has no tag")?;
    // The release workflow attaches the zip a few minutes after the release is published.
    let Some(a) = v["assets"].as_array().into_iter().flatten()
        .find(|a| a["name"].as_str().is_some_and(|n| n.starts_with("wtm-") && n.ends_with("-win-x64.zip"))) else { return Ok(None) };
    Ok(Some(Release {
        version: tag.trim_start_matches('v').to_string(),
        notes: v["body"].as_str().unwrap_or_default().to_string(),
        page: v["html_url"].as_str().unwrap_or_default().to_string(),
        asset: a["name"].as_str().unwrap_or_default().to_string(),
        url: a["browser_download_url"].as_str().context("the zip has no download link")?.to_string(),
        sha256: a["digest"].as_str().and_then(|d| d.strip_prefix("sha256:")).map(str::to_ascii_lowercase),
    }))
}

/// Whether version `a` comes after `b`. Pre-release suffixes are left out.
pub fn newer(a: &str, b: &str) -> bool {
    let parts = |s: &str| -> Vec<u64> { s.split(['-', '+']).next().unwrap_or("").split('.').map(|p| p.parse().unwrap_or(0)).collect() };
    let (mut x, mut y) = (parts(a), parts(b));
    let n = x.len().max(y.len());
    x.resize(n, 0);
    y.resize(n, 0);
    x > y
}

/// The newest release, if it is newer than this program.
pub fn check() -> Result<Option<Release>> {
    Ok(latest()?.filter(|r| newer(&r.version, current())))
}

/// Download the release and put its files next to wtm.exe. The daemon stops as soon as it is idle,
/// and the next request starts the new one. A program that is running keeps its old version until restarted.
pub fn install(r: &Release) -> Result<()> {
    let dir = install_dir()?;
    ensure!(portable(), "{} is a build folder; build wtm again instead", dir.display());
    let stage = dir.join(".update");
    let _ = std::fs::remove_dir_all(&stage);
    std::fs::create_dir_all(&stage)
        .with_context(|| format!("can't write to {}; move wtm to a folder you can write to, or update by hand", dir.display()))?;
    let res = (|| {
        let zip = stage.join("wtm.zip");
        curl(900, &["-o".as_ref(), zip.as_os_str()], &r.url).with_context(|| format!("download {}", r.url))?;
        if let Some(want) = &r.sha256 {
            use sha2::{Digest, Sha256};
            let got: String = Sha256::digest(std::fs::read(&zip)?).iter().map(|b| format!("{b:02x}")).collect();
            ensure!(&got == want, "the download is damaged: its SHA-256 is {got}, the release says {want}");
        }
        let x = stage.join("x");
        std::fs::create_dir_all(&x)?;
        run("tar.exe", &["-xf".as_ref(), zip.as_os_str(), "-C".as_ref(), x.as_os_str()]).context("unpack the update")?;
        let from = [x.join("wtm"), x.clone()].into_iter().find(|d| d.join("wtm.exe").is_file()).context("the update has no wtm.exe")?;
        swap(&from, &dir)
    })();
    let _ = std::fs::remove_dir_all(&stage);
    res?;
    // The daemon still runs the old wtm.exe. It ends once no work is going on; the next request starts the new one.
    use crate::ipc::{call_running, Request};
    if call_running::<Value>(&Request::StopWhenIdle).is_err() {
        let _ = call_running::<Value>(&Request::Stop);
    }
    Ok(())
}

fn files(root: &Path, rel: &Path, out: &mut Vec<PathBuf>) -> Result<()> {
    for e in std::fs::read_dir(root.join(rel))? {
        let e = e?;
        let r = rel.join(e.file_name());
        if e.file_type()?.is_dir() { files(root, &r, out)? } else { out.push(r) }
    }
    Ok(())
}

/// Move every file of `from` into `to`, the old ones aside. All or nothing.
fn swap(from: &Path, to: &Path) -> Result<()> {
    let mut list = vec![];
    files(from, Path::new(""), &mut list)?;
    let mut done: Vec<(PathBuf, Option<PathBuf>)> = vec![];
    let res = (|| -> Result<()> {
        for rel in &list {
            let dst = to.join(rel);
            if let Some(p) = dst.parent() {
                std::fs::create_dir_all(p)?;
            }
            let old = if dst.exists() { Some(park(&dst)?) } else { None };
            done.push((dst.clone(), old));
            std::fs::rename(from.join(rel), &dst).with_context(|| format!("put the new {} in place", rel.display()))?;
        }
        Ok(())
    })();
    if res.is_err() {
        for (dst, old) in done.into_iter().rev() {
            if let Some(o) = old {
                let _ = std::fs::remove_file(&dst);
                let _ = std::fs::rename(&o, &dst);
            } else {
                let _ = std::fs::remove_file(&dst);
            }
        }
        return res;
    }
    let parked: Vec<String> = done.into_iter().filter_map(|(_, o)| o).map(|o| o.display().to_string()).collect();
    let list = to.join(PARKED);
    let mut all = std::fs::read_to_string(&list).unwrap_or_default();
    for p in parked {
        all.push_str(&p);
        all.push('\n');
    }
    std::fs::write(list, all)?;
    Ok(())
}

/// Rename a file that may be running to a free `<name>.old`.
fn park(p: &Path) -> Result<PathBuf> {
    let name = p.file_name().context("no file name")?.to_string_lossy().to_string();
    for i in 0..100 {
        let o = p.with_file_name(if i == 0 { format!("{name}.old") } else { format!("{name}.{i}.old") });
        if o.exists() && std::fs::remove_file(&o).is_err() {
            continue; // still running from an earlier update
        }
        return std::fs::rename(p, &o).map(|_| o).with_context(|| format!("move {} aside", p.display()));
    }
    bail!("too many old copies of {}", p.display())
}

/// Delete what earlier updates moved aside, once nothing runs it.
pub fn cleanup() {
    let Ok(dir) = install_dir() else { return };
    let list = dir.join(PARKED);
    let Ok(s) = std::fs::read_to_string(&list) else { return };
    let left: Vec<&str> = s.lines().filter(|l| !l.is_empty() && Path::new(l).exists() && std::fs::remove_file(l).is_err()).collect();
    let _ = if left.is_empty() { std::fs::remove_file(&list) } else { std::fs::write(&list, left.join("\n") + "\n") };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions() {
        assert!(newer("0.2.0", "0.1.0"));
        assert!(newer("0.10.0", "0.9.9"));
        assert!(newer("1.0", "0.9.9"));
        assert!(!newer("0.1.0", "0.1.0"));
        assert!(!newer("0.1.0-rc1", "0.1.0"));
        assert!(!newer("0.1.0", "0.2.0"));
    }

    #[test]
    fn release_json() {
        let r = parse(br#"{"tag_name":"v0.2.0","html_url":"https://x/r","body":"notes","assets":[
            {"name":"other.zip","browser_download_url":"https://x/o"},
            {"name":"wtm-0.2.0-win-x64.zip","browser_download_url":"https://x/w","digest":"sha256:ABCD"}]}"#).unwrap().unwrap();
        assert_eq!(r.version, "0.2.0");
        assert_eq!(r.url, "https://x/w");
        assert_eq!(r.sha256.as_deref(), Some("abcd"));
        assert!(parse(br#"{"tag_name":"v1","assets":[]}"#).unwrap().is_none());
        assert!(parse(br#"{"assets":[]}"#).is_err());
    }

    #[test]
    fn swap_moves_old_files_aside() {
        let t = tempfile::tempdir().unwrap();
        let (from, to) = (t.path().join("new"), t.path().join("app"));
        std::fs::create_dir_all(from.join("sub")).unwrap();
        std::fs::create_dir_all(&to).unwrap();
        std::fs::write(from.join("a.exe"), "new").unwrap();
        std::fs::write(from.join("sub").join("b.dll"), "b").unwrap();
        std::fs::write(to.join("a.exe"), "old").unwrap();
        swap(&from, &to).unwrap();
        assert_eq!(std::fs::read_to_string(to.join("a.exe")).unwrap(), "new");
        assert_eq!(std::fs::read_to_string(to.join("a.exe.old")).unwrap(), "old");
        assert_eq!(std::fs::read_to_string(to.join("sub").join("b.dll")).unwrap(), "b");
        assert!(std::fs::read_to_string(to.join(PARKED)).unwrap().contains("a.exe.old"));
    }
}
