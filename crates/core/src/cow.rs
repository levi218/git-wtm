//! ReFS block cloning: clone a tree, probe a volume, and measure exclusive bytes.
use anyhow::{bail, ensure, Context, Result};
use serde::{Deserialize, Serialize};
use std::ffi::c_void;
use std::fs::{self, File, OpenOptions};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::fs::{FileTypeExt, MetadataExt, OpenOptionsExt};
use std::os::windows::io::AsRawHandle;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::Mutex;
use windows_sys::Win32::Foundation::{GetLastError, ERROR_HANDLE_EOF, ERROR_MORE_DATA, HANDLE};
use windows_sys::Win32::Storage::FileSystem::*;
use windows_sys::Win32::System::IO::DeviceIoControl;

const FSCTL_DUPLICATE_EXTENTS_TO_FILE: u32 = 0x0009_8344;
const FSCTL_GET_RETRIEVAL_POINTERS_AND_REFCOUNT: u32 = 0x0009_03D3;
const FSCTL_GET_INTEGRITY_INFORMATION: u32 = 0x0009_027C;
const FSCTL_SET_INTEGRITY_INFORMATION: u32 = 0x0009_C280;
const FSCTL_SET_SPARSE: u32 = 0x0009_00C4;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Backend {
    /// CopyFile2, which block-clones by itself on Windows 11 24H2+.
    CopyFile,
    /// Explicit FSCTL_DUPLICATE_EXTENTS_TO_FILE.
    DuplicateExtents,
}

/// NUL-terminated UTF-16, with the \\?\ prefix so paths over 260 characters work.
pub fn wide(p: &Path) -> Vec<u16> {
    let s = p.as_os_str().to_string_lossy().replace('/', "\\");
    let s = if p.is_absolute() && !s.starts_with(r"\\") { format!(r"\\?\{s}") } else { s };
    std::ffi::OsStr::new(&s).encode_wide().chain(Some(0)).collect()
}

/// The \\?\ form of a path, which Windows takes as written: a file called `nul`, `con`
/// or `aux`, or one ending in a dot or space, is then that file and not a device. Plain paths go
/// through the old DOS rules, so deleting such a file fails with "Access is denied".
pub fn verbatim(p: &Path) -> PathBuf {
    if p.as_os_str().to_string_lossy().starts_with(r"\\") {
        return p.to_path_buf(); // already \\?\, or a network path
    }
    PathBuf::from(format!(r"\\?\{}", clean(p).display()))
}

/// For messages: the path without the \\?\ prefix.
fn shown(p: &Path) -> String {
    let s = p.to_string_lossy();
    s.strip_prefix(r"\\?\").unwrap_or(&s).to_string()
}

pub fn os_err(what: &str) -> anyhow::Error {
    anyhow::Error::new(std::io::Error::last_os_error()).context(what.to_string())
}

unsafe fn ioctl(h: HANDLE, code: u32, inp: &[u8], out: &mut [u8]) -> (bool, u32, u32) {
    let mut n = 0u32;
    let ok = DeviceIoControl(
        h, code, inp.as_ptr() as *const c_void, inp.len() as u32,
        out.as_mut_ptr() as *mut c_void, out.len() as u32, &mut n, std::ptr::null_mut(),
    ) != 0;
    (ok, if ok { 0 } else { GetLastError() }, n)
}

/// (filesystem name, cluster size) of the volume holding `p`.
pub fn volume_info(p: &Path) -> Result<(String, u64)> {
    let root = volume_root(p)?;
    let w = wide_plain(&root);
    let mut name = [0u16; 64];
    let (mut spc, mut bps, mut free, mut total) = (0, 0, 0, 0);
    unsafe {
        if GetVolumeInformationW(w.as_ptr(), std::ptr::null_mut(), 0, std::ptr::null_mut(),
            std::ptr::null_mut(), std::ptr::null_mut(), name.as_mut_ptr(), 64) == 0 {
            return Err(os_err(&format!("read volume of {}", p.display())));
        }
        if GetDiskFreeSpaceW(w.as_ptr(), &mut spc, &mut bps, &mut free, &mut total) == 0 {
            return Err(os_err("GetDiskFreeSpace"));
        }
    }
    let end = name.iter().position(|c| *c == 0).unwrap_or(0);
    Ok((String::from_utf16_lossy(&name[..end]), spc as u64 * bps as u64))
}

fn wide_plain(p: &Path) -> Vec<u16> {
    p.as_os_str().encode_wide().chain(Some(0)).collect()
}

pub fn volume_root(p: &Path) -> Result<PathBuf> {
    let mut a = p;
    while !a.exists() {
        a = a.parent().with_context(|| format!("no volume is mounted for {}", p.display()))?;
    }
    let mut buf = [0u16; 512];
    if unsafe { GetVolumePathNameW(wide_plain(a).as_ptr(), buf.as_mut_ptr(), 512) } == 0 {
        return Err(os_err("GetVolumePathName"));
    }
    let end = buf.iter().position(|c| *c == 0).unwrap_or(0);
    Ok(PathBuf::from(String::from_utf16_lossy(&buf[..end])))
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Volume {
    pub letter: char,
    pub fs: String,
    pub dev_drive: bool,
    pub free: u64,
    pub total: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Volumes {
    /// Local fixed drives with a letter.
    pub volumes: Vec<Volume>,
    /// Letters a new drive could get.
    pub letters: Vec<char>,
}

pub fn volumes() -> Volumes {
    let used = unsafe { GetLogicalDrives() };
    let (taken, letters): (Vec<char>, Vec<char>) = ('A'..='Z').partition(|c| used & (1 << (*c as u32 - 'A' as u32)) != 0);
    let volumes = taken.into_iter().filter_map(|letter| {
        let root = PathBuf::from(format!("{letter}:\\"));
        const FIXED: u32 = 3;
        if unsafe { GetDriveTypeW(wide_plain(&root).as_ptr()) } != FIXED {
            return None;
        }
        let (free, total) = volume_space(&root).ok()?;
        Some(Volume { letter, fs: volume_info(&root).ok()?.0, dev_drive: is_dev_drive(&root), free, total })
    }).collect();
    // A and B were floppy drives, and some programs still treat them that way.
    Volumes { volumes, letters: letters.into_iter().filter(|c| *c > 'B').collect() }
}

fn is_dev_drive(root: &Path) -> bool {
    const FSCTL_QUERY_PERSISTENT_VOLUME_STATE: u32 = 0x0009_023C;
    const DEV_VOLUME: u32 = 0x2000;
    let Ok(f) = OpenOptions::new().access_mode(FILE_READ_ATTRIBUTES).custom_flags(FILE_FLAG_BACKUP_SEMANTICS).open(root) else { return false };
    // FILE_FS_PERSISTENT_VOLUME_INFORMATION: flags, mask, version, reserved
    let ask: Vec<u8> = [0, DEV_VOLUME, 1, 0].iter().flat_map(|n: &u32| n.to_le_bytes()).collect();
    let mut out = [0u8; 16];
    let (ok, _, n) = unsafe { ioctl(f.as_raw_handle() as HANDLE, FSCTL_QUERY_PERSISTENT_VOLUME_STATE, &ask, &mut out) };
    ok && n >= 4 && u32::from_le_bytes([out[0], out[1], out[2], out[3]]) & DEV_VOLUME != 0
}

/// (free, total) bytes.
pub fn volume_space(p: &Path) -> Result<(u64, u64)> {
    let root = volume_root(p)?;
    let (mut avail, mut total, mut free) = (0, 0, 0);
    if unsafe { GetDiskFreeSpaceExW(wide_plain(&root).as_ptr(), &mut avail, &mut total, &mut free) } == 0 {
        return Err(os_err("GetDiskFreeSpaceEx"));
    }
    Ok((free, total))
}

/// Try a real clone in `dir`; the result decides the backend, not the filesystem name.
pub fn probe(dir: &Path) -> Result<Option<Backend>> {
    let (_, cluster) = volume_info(dir)?;
    let t = dir.join(format!(".wtm-probe-{}", std::process::id()));
    let _ = fs::remove_dir_all(&t);
    fs::create_dir_all(&t)?;
    let r = (|| {
        let src = t.join("src");
        fs::write(&src, vec![7u8; 1 << 20])?;
        File::options().write(true).open(&src)?.sync_all()?;
        // Explicit cloning first: it is a little faster, and fails where CopyFile2 would quietly copy.
        for b in [Backend::DuplicateExtents, Backend::CopyFile] {
            let dst = t.join(format!("{b:?}"));
            if clone_file(&src, &dst, b, cluster).is_ok() {
                File::options().write(true).open(&dst)?.sync_all()?;
                if matches!(file_usage(&dst, cluster), Ok(u) if u.exclusive == 0 && u.shared > 0) {
                    return Ok(Some(b));
                }
            }
        }
        Ok(None)
    })();
    let _ = fs::remove_dir_all(&t);
    r
}

pub fn clone_file(src: &Path, dst: &Path, b: Backend, cluster: u64) -> Result<()> {
    let t = std::time::Instant::now();
    let mut n = 0u64;
    loop {
        let r = match b {
            Backend::CopyFile => {
                let (s, d) = (wide(src), wide(dst));
                let hr = unsafe { CopyFile2(s.as_ptr(), d.as_ptr(), std::ptr::null()) };
                let code = if (hr as u32) >> 16 == 0x8007 { hr & 0xffff } else { hr };
                if hr < 0 { Err(std::io::Error::from_raw_os_error(code)) } else { Ok(()) }
            }
            Backend::DuplicateExtents => dup_extents(src, dst, cluster),
        };
        // A virus scanner or another program can hold a file for a moment.
        let busy = matches!(&r, Err(e) if matches!(e.raw_os_error().map(|c| c as u32), Some(windows_sys::Win32::Foundation::ERROR_SHARING_VIOLATION | windows_sys::Win32::Foundation::ERROR_LOCK_VIOLATION)));
        if !busy || t.elapsed().as_secs() >= 15 {
            return r.with_context(|| format!("clone {}", shown(src)));
        }
        let _ = fs::remove_file(dst);
        n += 1;
        let spread = std::time::UNIX_EPOCH.elapsed().map_or(0, |d| d.subsec_nanos() as u64 / 100 % 20);
        std::thread::sleep(std::time::Duration::from_millis((n * 5).min(100) + spread));
    }
}

fn dup_extents(src: &Path, dst: &Path, cluster: u64) -> std::io::Result<()> {
    let s = OpenOptions::new().read(true).share_mode(7).open(src)?;
    let m = s.metadata()?;
    let d = OpenOptions::new().read(true).write(true).create_new(true).open(dst)?;
    let (sh, dh) = (s.as_raw_handle() as HANDLE, d.as_raw_handle() as HANDLE);
    unsafe {
        // Source and target must agree on sparse and integrity settings before cloning.
        if m.file_attributes() & FILE_ATTRIBUTE_SPARSE_FILE != 0 {
            ioctl(dh, FSCTL_SET_SPARSE, &[], &mut []);
        }
        let mut info = [0u8; 16];
        if ioctl(sh, FSCTL_GET_INTEGRITY_INFORMATION, &[], &mut info).0 {
            ioctl(dh, FSCTL_SET_INTEGRITY_INFORMATION, &info[..8], &mut []);
        }
    }
    // ReFS always makes a real copy of a partly filled last cluster, so every file costs up to
    // 4 KB per clone. Cloning a full cluster and trimming it afterwards ends up the same.
    d.set_len(m.len())?;
    let mut off = 0u64;
    let end = m.len().div_ceil(cluster) * cluster;
    while off < end {
        let n = (end - off).min(2 << 30); // the call is limited to 4 GB a time
        let mut b = Vec::with_capacity(32);
        b.extend((sh as usize as u64).to_ne_bytes());
        for v in [off, off, n] {
            b.extend(v.to_ne_bytes());
        }
        let (ok, e, _) = unsafe { ioctl(dh, FSCTL_DUPLICATE_EXTENTS_TO_FILE, &b, &mut []) };
        if !ok {
            drop(d);
            let _ = fs::remove_file(dst);
            return Err(std::io::Error::from_raw_os_error(e as i32));
        }
        off += n;
    }
    d.set_times(fs::FileTimes::new().set_modified(m.modified()?).set_accessed(m.accessed()?))?;
    if m.permissions().readonly() {
        let mut p = d.metadata()?.permissions();
        p.set_readonly(true);
        d.set_permissions(p)?;
    }
    Ok(())
}

#[derive(Default, Debug, Clone, Serialize, Deserialize)]
pub struct CloneStats {
    pub files: u64,
    pub bytes: u64,
    pub ms: u64,
    /// Of `ms`, the time the files took, after listing and making the folders.
    #[serde(default)]
    pub files_ms: u64,
}

/// Names to skip. A pattern without a slash matches that name at any depth,
/// one with a slash matches a path relative to the tree root.
pub fn excluded(rel: &Path, patterns: &[String]) -> bool {
    let r = rel.to_string_lossy().replace('\\', "/");
    let name = rel.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    patterns.iter().any(|p| {
        let p = p.trim_matches('/');
        if p.contains('/') { r.eq_ignore_ascii_case(p) } else { name.eq_ignore_ascii_case(p) }
    })
}

/// Clone `src` into `dst` (which must not exist), keeping file timestamps. The root .git is left out.
pub fn clone_tree(src: &Path, dst: &Path, b: Backend, exclude: &[String]) -> Result<CloneStats> {
    tree(src, dst, b, exclude, true, &|| false, usize::MAX)
}

/// Like `clone_tree`, but gives up soon after `stop` turns true.
pub fn clone_tree_until(src: &Path, dst: &Path, b: Backend, exclude: &[String], stop: &(dyn Fn() -> bool + Sync)) -> Result<CloneStats> {
    tree(src, dst, b, exclude, true, stop, usize::MAX)
}

/// Clone only the first `files` files (all folders are made), to time cloning.
pub fn clone_sample(src: &Path, dst: &Path, b: Backend, exclude: &[String], files: usize) -> Result<CloneStats> {
    tree(src, dst, b, exclude, true, &|| false, files)
}

/// Plain copy of everything, .git included, to any volume. Keeps file timestamps.
pub fn copy_tree(src: &Path, dst: &Path) -> Result<CloneStats> {
    tree(src, dst, Backend::CopyFile, &[], false, &|| false, usize::MAX)
}

/// Like `copy_tree`, without what `exclude` names (see `excluded`).
pub fn copy_tree_except(src: &Path, dst: &Path, exclude: &[String]) -> Result<CloneStats> {
    tree(src, dst, Backend::CopyFile, exclude, false, &|| false, usize::MAX)
}

fn tree(src: &Path, dst: &Path, b: Backend, exclude: &[String], skip_git: bool, stop: &(dyn Fn() -> bool + Sync), limit: usize) -> Result<CloneStats> {
    let t0 = std::time::Instant::now();
    let (_, cluster) = volume_info(src)?;
    if dst.exists() {
        bail!("{} already exists", dst.display());
    }
    fs::create_dir_all(dst)?;
    let (vs, vd) = (verbatim(src), verbatim(dst));
    // With the size from the listing: a virus scanner makes every extra open of a file costly.
    let mut files: Vec<(PathBuf, u64)> = vec![];
    let mut stack = vec![PathBuf::new()];
    while let Some(rel) = stack.pop() {
        for e in fs::read_dir(vs.join(&rel)).with_context(|| format!("list {}", rel.display()))? {
            let e = e?;
            let r = rel.join(e.file_name());
            if (skip_git && r == Path::new(".git")) || excluded(&r, exclude) {
                continue;
            }
            let ft = e.file_type()?;
            // Comes with the listing, so it costs nothing for the many files that are no links.
            let m = e.metadata()?;
            let link = m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0;
            if ft.is_symlink() || ft.is_symlink_dir() || (link && is_junction(&src.join(&r))) {
                clone_link(&src.join(&r), &dst.join(&r), src, dst)?;
            } else if ft.is_dir() {
                fs::create_dir(vd.join(&r))?;
                stack.push(r);
            } else {
                files.push((r, m.len()));
            }
        }
    }
    files.truncate(limit);
    let t1 = std::time::Instant::now();
    let bytes = AtomicU64::new(0);
    par_for(&files, |(r, len)| {
        ensure!(!stop(), "stopped");
        clone_file(&vs.join(r), &vd.join(r), b, cluster)?;
        bytes.fetch_add(*len, Ordering::Relaxed);
        Ok(())
    })?;
    Ok(CloneStats { files: files.len() as u64, bytes: bytes.into_inner(), ms: t0.elapsed().as_millis() as u64, files_ms: t1.elapsed().as_millis() as u64 })
}

fn is_junction(p: &Path) -> bool {
    // The junction crate opens what it looks at without sharing, which locks out everyone else who
    // reads the same file. So only show it links.
    fs::symlink_metadata(p).is_ok_and(|m| m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0) && junction::exists(p).unwrap_or(false)
}

/// Recreate a link. Targets inside the source tree are re-pointed at the new tree.
fn clone_link(from: &Path, to: &Path, src: &Path, dst: &Path) -> Result<()> {
    let retarget = |t: PathBuf| match t.strip_prefix(src) {
        Ok(r) => dst.join(r),
        Err(_) => t,
    };
    if is_junction(from) {
        let t = retarget(junction::get_target(from)?);
        return junction::create(&t, to).with_context(|| format!("junction {}", to.display()));
    }
    let t = retarget(fs::read_link(from)?);
    let is_dir = fs::symlink_metadata(from)?.file_type().is_symlink_dir();
    let r = if is_dir { std::os::windows::fs::symlink_dir(&t, to) } else { std::os::windows::fs::symlink_file(&t, to) };
    r.with_context(|| format!("symlink {} (needs Windows Developer Mode)", to.display()))
}

static THREADS: AtomicUsize = AtomicUsize::new(0);

/// How many threads clone files at once; 0 picks one per processor, up to 16.
/// A virus scanner that makes each file slow, rather than the disk, can need more.
pub fn set_threads(n: usize) {
    THREADS.store(n, Ordering::Relaxed);
}

pub fn threads() -> usize {
    match THREADS.load(Ordering::Relaxed) {
        0 => std::thread::available_parallelism().map_or(4, |n| n.get()).min(16),
        n => n,
    }
}

/// Run `f` on every item from several threads; the first error wins.
pub fn par_for<T: Sync>(items: &[T], f: impl Fn(&T) -> Result<()> + Sync) -> Result<()> {
    let next = AtomicUsize::new(0);
    let err = Mutex::new(None);
    let n = threads();
    std::thread::scope(|s| {
        for _ in 0..n.min(items.len()) {
            s.spawn(|| {
                while let Some(x) = items.get(next.fetch_add(1, Ordering::Relaxed)) {
                    if let Err(e) = f(x) {
                        err.lock().unwrap().get_or_insert(e);
                        next.store(items.len(), Ordering::Relaxed);
                    }
                }
            });
        }
    });
    match err.into_inner().unwrap() {
        Some(e) => Err(e),
        None => Ok(()),
    }
}

/// Folders inside `root` that are worktrees of some repo, relative to it. `files` comes from `walk_files`.
pub fn linked_worktrees(root: &Path, files: &[(PathBuf, fs::Metadata)]) -> Vec<PathBuf> {
    files.iter().map(|f| &f.0).filter(|p| p.file_name().is_some_and(|n| n == ".git"))
        .filter(|p| fs::read_to_string(p).is_ok_and(|s| s.starts_with("gitdir:") && s.replace('\\', "/").contains("/worktrees/")))
        .filter_map(|p| Some(p.parent()?.strip_prefix(root).ok()?.to_path_buf())).filter(|p| !p.as_os_str().is_empty()).collect()
}

#[derive(Default, Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Usage {
    /// Bytes only this tree owns: what deleting it would free.
    pub exclusive: u64,
    pub shared: u64,
}

/// One run of clusters: (length in clusters, position on disk, how many files use it).
/// Position -1 means nothing is stored there.
pub type Extent = (u64, i64, u32);

pub fn extents(p: &Path) -> Result<Vec<Extent>> {
    let f = OpenOptions::new().access_mode(FILE_READ_ATTRIBUTES).share_mode(7).open(p)?;
    read_extents(&f).with_context(|| format!("extents of {}", p.display()))
}

fn read_extents(f: &File) -> Result<Vec<Extent>> {
    let mut v = vec![];
    let mut vcn = 0i64;
    let mut out = vec![0u8; 64 * 1024];
    let rd = |b: &[u8], o: usize| i64::from_ne_bytes(b[o..o + 8].try_into().unwrap());
    loop {
        let (ok, e, _) = unsafe {
            ioctl(f.as_raw_handle() as HANDLE, FSCTL_GET_RETRIEVAL_POINTERS_AND_REFCOUNT, &vcn.to_ne_bytes(), &mut out)
        };
        if !ok && e == ERROR_HANDLE_EOF {
            return Ok(v);
        }
        if !ok && e != ERROR_MORE_DATA {
            return Err(std::io::Error::from_raw_os_error(e as i32).into());
        }
        let n = u32::from_ne_bytes(out[0..4].try_into().unwrap()) as usize;
        let mut start = rd(&out, 8);
        for i in 0..n {
            let o = 16 + i * 24;
            let next = rd(&out, o);
            v.push(((next - start) as u64, rd(&out, o + 8), u32::from_ne_bytes(out[o + 16..o + 20].try_into().unwrap())));
            start = next;
        }
        if ok || n == 0 {
            return Ok(v);
        }
        vcn = start;
    }
}

/// Uses the per-extent reference counts ReFS keeps, so sharing with an old golden
/// or with a sibling worktree is counted correctly too.
pub fn file_usage(p: &Path, cluster: u64) -> Result<Usage> {
    let f = OpenOptions::new().access_mode(FILE_READ_ATTRIBUTES).share_mode(7).open(p)?;
    let m = f.metadata()?;
    let mut u = Usage::default();
    for (n, lcn, refs) in read_extents(&f).with_context(|| format!("extents of {}", p.display()))? {
        if lcn >= 0 {
            if refs > 1 { u.shared += n * cluster } else { u.exclusive += n * cluster }
        }
    }
    // New data gets its place on disk only when Windows flushes it, seconds later. Count it as the
    // file's own right away, or a burst of writes could pass the quota unseen.
    if m.file_attributes() & FILE_ATTRIBUTE_SPARSE_FILE == 0 {
        u.exclusive += m.len().saturating_sub(u.exclusive + u.shared);
    }
    Ok(u)
}

pub fn walk_files(root: &Path) -> Vec<(PathBuf, fs::Metadata)> {
    let mut v = vec![];
    let mut stack = vec![root.to_path_buf()];
    while let Some(d) = stack.pop() {
        for e in fs::read_dir(&d).into_iter().flatten().flatten() {
            let Ok(m) = e.metadata() else { continue };
            if m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
                continue;
            }
            if m.is_dir() { stack.push(e.path()) } else { v.push((e.path(), m)) }
        }
    }
    v
}

pub fn tree_usage(root: &Path) -> Result<Usage> {
    let (fs, cluster) = volume_info(root)?;
    let files = walk_files(root);
    if !fs.eq_ignore_ascii_case("ReFS") {
        // Only ReFS shares blocks between files, so elsewhere each file owns all it takes. A tree
        // wtm didn't make, such as a plain git worktree, can be on any drive.
        let c = cluster.max(1);
        return Ok(Usage { exclusive: files.iter().map(|(_, m)| m.len().div_ceil(c) * c).sum(), shared: 0 });
    }
    let (ex, sh) = (AtomicU64::new(0), AtomicU64::new(0));
    par_for(&files, |(p, _)| {
        // A file can vanish mid-scan while an agent works; that is not an error.
        if let Ok(u) = file_usage(p, cluster) {
            ex.fetch_add(u.exclusive, Ordering::Relaxed);
            sh.fetch_add(u.shared, Ordering::Relaxed);
        }
        Ok(())
    })?;
    Ok(Usage { exclusive: ex.into_inner(), shared: sh.into_inner() })
}

/// Delete a tree without following links, clearing read-only flags (git marks objects read-only).
pub fn remove_tree(root: &Path) -> Result<()> {
    if fs::symlink_metadata(root).is_err() {
        return Ok(());
    }
    let mut dirs = vec![verbatim(root)];
    let mut files = vec![];
    let mut i = 0;
    while i < dirs.len() {
        for e in fs::read_dir(&dirs[i])? {
            let e = e?;
            let m = e.metadata()?;
            if m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
                if m.file_attributes() & FILE_ATTRIBUTE_DIRECTORY != 0 { fs::remove_dir(e.path())? } else { fs::remove_file(e.path())? }
            } else if m.is_dir() {
                dirs.push(e.path());
            } else {
                files.push((e.path(), m.permissions().readonly()));
            }
        }
        i += 1;
    }
    par_for(&files, |(p, ro)| {
        if *ro {
            unsafe { SetFileAttributesW(wide(p).as_ptr(), FILE_ATTRIBUTE_NORMAL) };
        }
        fs::remove_file(p).with_context(|| format!("delete {}", shown(p)))
    })?;
    for d in dirs.iter().rev() {
        fs::remove_dir(d).with_context(|| format!("delete {}", shown(d)))?;
    }
    Ok(())
}

/// Absolute path with backslashes and no `.`/`..`, without the \\?\ prefix.
pub fn clean(p: &Path) -> PathBuf {
    let abs = std::path::absolute(p).unwrap_or_else(|_| p.to_path_buf());
    let mut out = PathBuf::new();
    for c in abs.components() {
        match c {
            Component::ParentDir => { out.pop(); }
            Component::CurDir => {}
            c => out.push(c),
        }
    }
    PathBuf::from(out.to_string_lossy().trim_start_matches(r"\\?\").to_string())
}

/// Windows paths compare case-insensitively.
pub fn path_key(p: &Path) -> String {
    clean(p).to_string_lossy().trim_end_matches('\\').to_lowercase()
}

pub fn is_inside(child: &Path, parent: &Path) -> bool {
    let (c, p) = (path_key(child), path_key(parent));
    c == p || c.starts_with(&format!("{p}\\"))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A file called `nul`, `con` or `aux` can exist (made through a \\?\ path, as a shell
    /// redirect to `nul` sometimes does), and copying and deleting must cope with it.
    #[test]
    fn reserved_names() {
        // On ReFS (WTM_TEST_ROOT) block cloning is tried as well.
        let base = std::env::var_os("WTM_TEST_ROOT").map_or_else(std::env::temp_dir, PathBuf::from);
        let root = base.join(format!("wtm-reserved-{}", std::process::id()));
        let _ = remove_tree(&root);
        let src = root.join("src");
        fs::create_dir_all(src.join("sub")).unwrap();
        for n in ["nul", "con.txt", "sub\\aux"] {
            fs::write(PathBuf::from(format!(r"\\?\{}", src.join(n).display())), b"x").unwrap();
        }
        fs::write(src.join("plain"), b"y").unwrap();
        let dst = root.join("dst");
        copy_tree(&src, &dst).unwrap();
        assert_eq!(walk_files(&dst).len(), 4);
        if volume_info(&root).unwrap().0.eq_ignore_ascii_case("ReFS") {
            clone_tree(&src, &root.join("dup"), Backend::DuplicateExtents, &[]).unwrap();
            assert_eq!(fs::read(PathBuf::from(format!(r"\\?\{}", root.join(r"dup\sub\aux").display()))).unwrap(), b"x");
        }
        remove_tree(&root).unwrap();
        assert!(!root.exists());
    }
}
