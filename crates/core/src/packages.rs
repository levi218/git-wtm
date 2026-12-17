//! The NuGet package cache. MSBuild copies package files into each project's build output. A copy
//! within one ReFS volume is a block clone, but a copy from a cache on another drive is a full
//! copy, so a solution with many projects stores the same native DLL dozens of times. Putting the
//! cache on the Dev Drive avoids that for new builds; `relink` fixes trees that were built before.
use crate::config::write_atomic;
use crate::cow;
use crate::engine::Engine;
use crate::registry::Repo;
use anyhow::{bail, ensure, Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::UNIX_EPOCH;

/// Where NuGet puts packages for a build in `dir`: NUGET_PACKAGES, else the nearest NuGet.Config
/// in `dir` or a folder above it that sets globalPackagesFolder, else the user's own NuGet.Config,
/// else %USERPROFILE%\.nuget\packages.
pub fn folder(dir: &Path) -> PathBuf {
    if let Some(p) = std::env::var_os("NUGET_PACKAGES").filter(|p| !p.is_empty()) {
        return cow::clean(Path::new(&p));
    }
    let mut configs: Vec<PathBuf> = dir.ancestors().map(|d| d.join("NuGet.Config")).collect();
    if let Some(a) = std::env::var_os("APPDATA") {
        configs.push(PathBuf::from(a).join("NuGet").join("NuGet.Config"));
    }
    for c in configs {
        // NuGet matches the file name without regard to case; so does Windows.
        if let Some(v) = std::fs::read_to_string(&c).ok().and_then(|s| setting(&s, "globalPackagesFolder")) {
            let v = expand(&v);
            let p = Path::new(&v);
            return cow::clean(&if p.is_absolute() { p.to_path_buf() } else { c.parent().unwrap().join(p) });
        }
    }
    PathBuf::from(std::env::var_os("USERPROFILE").unwrap_or_default()).join(".nuget").join("packages")
}

/// %VARIABLES% in a config value.
fn expand(s: &str) -> String {
    let mut out = String::new();
    let mut parts = s.split('%');
    out += parts.next().unwrap_or_default();
    let rest: Vec<&str> = parts.collect();
    let mut i = 0;
    while i < rest.len() {
        match (i + 1 < rest.len()).then(|| std::env::var(rest[i]).ok()).flatten() {
            Some(v) => { out += &v; out += rest[i + 1]; i += 2; }
            None => { out += "%"; out += rest[i]; i += 1; }
        }
    }
    out
}

/// The value of `<add key="name" value="..."/>` in a NuGet.Config, if it is set there.
fn setting(xml: &str, name: &str) -> Option<String> {
    let low = xml.to_lowercase();
    let at = low.find(&format!("key=\"{}\"", name.to_lowercase()))?;
    let start = low[..at].rfind('<')?;
    let end = at + low[at..].find('>')?;
    let tag = &xml[start..end];
    let v = tag.to_lowercase().find("value=\"")? + 7;
    Some(tag[v..].split('"').next()?.to_string())
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Cache {
    pub folder: PathBuf,
    /// On the same volume as the wtm folder, so copies from it are clones.
    pub on_drive: bool,
    pub repos: Vec<String>,
}

/// The package caches the enrolled .NET repos use.
pub fn caches(eng: &Engine) -> Result<Vec<Cache>> {
    let vol = cow::volume_root(&eng.root()?)?;
    let mut out: Vec<Cache> = vec![];
    for r in eng.reg().repos()?.iter().filter(|r| crate::inspect::is_dotnet(&r.path)) {
        let f = folder(&r.path);
        match out.iter_mut().find(|c| cow::path_key(&c.folder) == cow::path_key(&f)) {
            Some(c) => c.repos.push(r.name.clone()),
            None => out.push(Cache { on_drive: cow::volume_root(&f).is_ok_and(|v| v == vol), folder: f, repos: vec![r.name.clone()] }),
        }
    }
    Ok(out)
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Moved {
    pub config: PathBuf,
    pub folder: PathBuf,
    /// Packages copied into it.
    pub packages: u64,
    pub bytes: u64,
    /// Repos that still use another cache, and why.
    pub notes: Vec<String>,
}

const KEY: &str = "globalPackagesFolder";

/// Point NuGet at a cache on the volume of `root` with a NuGet.Config at the volume's root, which
/// covers every folder on the drive and nothing else. Seed it with the packages `trees` use, from
/// their obj/project.assets.json, so nothing has to be downloaded again.
pub fn move_to_drive(root: &Path, trees: &[PathBuf]) -> Result<Moved> {
    let vol = cow::volume_root(root)?;
    let config = vol.join("NuGet.Config");
    let to = vol.join(".nuget").join("packages");
    let old = std::fs::read_to_string(&config).ok();
    match old.as_deref().and_then(|s| setting(s, KEY)) {
        Some(v) if cow::volume_root(&vol.join(expand(&v))).is_ok_and(|x| x == vol) => {}
        Some(v) => bail!("{} already sets {KEY} to {v}; change it there", config.display()),
        None => {
            if let Some(s) = &old {
                write_atomic(&config.with_file_name("NuGet.Config.wtm-backup"), s.as_bytes())?;
            }
            write_atomic(&config, with_setting(old.as_deref(), KEY, &to.to_string_lossy()).as_bytes())?;
        }
    }
    let to = folder(&vol);
    std::fs::create_dir_all(&to)?;
    let mut m = Moved { config, folder: to.clone(), ..Default::default() };
    if std::env::var_os("NUGET_PACKAGES").is_some_and(|v| !v.is_empty()) {
        m.notes.push("the NUGET_PACKAGES environment variable is set, and it wins over NuGet.Config; remove it to use the cache on the Dev Drive".into());
    }
    for t in trees {
        let f = folder(t);
        if cow::path_key(&f) != cow::path_key(&to) {
            m.notes.push(format!("{} uses {} (set closer to it)", t.display(), f.display()));
        }
    }
    let (n, b) = seed(&to, trees)?;
    m.packages = n;
    m.bytes = b;
    Ok(m)
}

/// Undo `move_to_drive`'s config change: put back the file that was there, or delete it.
pub fn restore_config(root: &Path) -> Result<()> {
    let vol = cow::volume_root(root)?;
    let (config, backup) = (vol.join("NuGet.Config"), vol.join("NuGet.Config.wtm-backup"));
    if backup.exists() {
        std::fs::rename(&backup, &config)?;
    } else if config.exists() {
        std::fs::remove_file(&config)?;
    }
    Ok(())
}

/// A NuGet.Config with the setting added; a new one when there was none.
fn with_setting(old: Option<&str>, key: &str, value: &str) -> String {
    let add = format!("<add key=\"{key}\" value=\"{value}\" />");
    let Some(s) = old else {
        return format!("<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<!-- Written by wtm: keeps NuGet's package cache on this Dev Drive, so build output clones its files instead of copying them. -->\n<configuration>\n  <config>\n    {add}\n  </config>\n</configuration>\n");
    };
    let low = s.to_lowercase();
    if let Some(i) = low.find("<config>") {
        let at = i + "<config>".len();
        return format!("{}\n    {add}{}", &s[..at], &s[at..]);
    }
    match low.rfind("</configuration>") {
        Some(i) => format!("{}  <config>\n    {add}\n  </config>\n{}", &s[..i], &s[i..]),
        None => format!("{s}\n<configuration>\n  <config>\n    {add}\n  </config>\n</configuration>\n"),
    }
}

/// Copy the packages the trees' last restore used into `to`. Each package folder appears whole,
/// by a rename, because NuGet takes a folder with .nupkg.metadata in it as complete.
fn seed(to: &Path, trees: &[PathBuf]) -> Result<(u64, u64)> {
    let mut want: HashMap<String, Vec<PathBuf>> = HashMap::new();
    for t in trees {
        for (p, _) in cow::walk_files(t).iter().filter(|(p, _)| p.file_name().is_some_and(|n| n.eq_ignore_ascii_case("project.assets.json"))) {
            let Ok(v) = std::fs::read(p).map_err(anyhow::Error::from).and_then(|b| Ok(serde_json::from_slice::<serde_json::Value>(&b)?)) else { continue };
            let from: Vec<PathBuf> = v["packageFolders"].as_object().map(|o| o.keys().map(PathBuf::from).collect()).unwrap_or_default();
            for lib in v["libraries"].as_object().into_iter().flat_map(|o| o.values()) {
                if lib["type"] == "package" {
                    if let Some(path) = lib["path"].as_str() {
                        want.entry(path.to_lowercase()).or_default().extend(from.iter().cloned());
                    }
                }
            }
        }
    }
    let (n, bytes) = (AtomicU64::new(0), AtomicU64::new(0));
    let list: Vec<_> = want.into_iter().collect();
    cow::par_for(&list, |(rel, from)| {
        let dst = to.join(rel);
        if dst.join(".nupkg.metadata").exists() {
            return Ok(());
        }
        let Some(src) = from.iter().map(|f| f.join(rel)).find(|s| s.join(".nupkg.metadata").exists() && cow::path_key(s) != cow::path_key(&dst)) else { return Ok(()) };
        let tmp = dst.with_file_name(format!(".{}.wtm-seed", dst.file_name().unwrap().to_string_lossy()));
        cow::remove_tree(&tmp)?;
        std::fs::create_dir_all(tmp.parent().unwrap())?;
        let s = cow::copy_tree(&src, &tmp)?;
        // An unfinished folder from an earlier try has no .nupkg.metadata; NuGet would refill it anyway.
        cow::remove_tree(&dst)?;
        std::fs::rename(&tmp, &dst).with_context(|| format!("move {} into place", dst.display()))?;
        n.fetch_add(1, Ordering::Relaxed);
        bytes.fetch_add(s.bytes, Ordering::Relaxed);
        Ok(())
    })?;
    Ok((n.into_inner(), bytes.into_inner()))
}

// ---- relink ----

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Relinked {
    /// Files that now share their blocks with the cache (or would, with --dry-run).
    pub files: u64,
    /// What that gave back, at most.
    pub bytes: u64,
    /// Matching files left alone: open, read-only, or changed while being looked at.
    pub skipped: u64,
    pub trees: Vec<PathBuf>,
}

fn mtime(m: &std::fs::Metadata) -> u64 {
    m.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map_or(0, |d| d.as_nanos() as u64)
}

/// Where a file's data is on the disk. Two files with the same are clones of each other. The last
/// cluster is left out: ReFS gives every clone its own copy of a partly filled one.
fn blocks(p: &Path) -> Result<Vec<(u64, i64)>> {
    let mut v: Vec<(u64, i64)> = cow::extents(p)?.into_iter().filter(|e| e.1 >= 0).map(|e| (e.0, e.1)).collect();
    if let Some(l) = v.last_mut() {
        l.0 -= 1;
        if l.0 == 0 {
            v.pop();
        }
    }
    Ok(v)
}

fn same_bytes(a: &Path, b: &Path) -> Result<bool> {
    let (mut x, mut y) = (std::fs::File::open(a)?, std::fs::File::open(b)?);
    let (mut p, mut q) = (vec![0u8; 1 << 20], vec![0u8; 1 << 20]);
    loop {
        let n = x.read(&mut p)?;
        if n == 0 {
            return Ok(y.read(&mut q[..1])? == 0);
        }
        y.read_exact(&mut q[..n])?;
        if p[..n] != q[..n] {
            return Ok(false);
        }
    }
}

impl Engine {
    /// The trees `relink` and the drive breakdown look at for a repo: its main checkout, its base
    /// checkouts and their ready-made clones.
    pub(crate) fn base_trees(&self, r: &Repo) -> Result<Vec<PathBuf>> {
        let mut v: Vec<PathBuf> = self.reg().goldens(&r.id)?.into_iter().filter(|g| g.state == "ready" && g.path.exists()).map(|g| g.path).collect();
        v.extend(std::fs::read_dir(r.dir.join("spare")).into_iter().flatten().flatten().map(|e| e.path()));
        Ok(v)
    }

    /// Replace build output files that are byte for byte the same as a file in a package cache on
    /// the Dev Drive with a clone of that file. Same contents and times; only the blocks are shared.
    pub fn relink(&self, dry_run: bool, worktrees: bool) -> Result<Relinked> {
        let root = self.root()?;
        let _busy = self.claim("relink").context("files are already being relinked")?;
        let caches: Vec<Cache> = caches(self)?;
        let on: Vec<&Cache> = caches.iter().filter(|c| c.on_drive && c.folder.exists()).collect();
        if on.is_empty() {
            match caches.first() {
                Some(c) => bail!("the NuGet package cache is at {}, not on the Dev Drive; run 'wtm packages move' first", c.folder.display()),
                None => bail!("no enrolled repo uses NuGet"),
            }
        }
        let (_, cluster) = cow::volume_info(&root)?;
        let backend = self.backend()?;
        let mut index: HashMap<(String, u64), Vec<PathBuf>> = HashMap::new();
        for c in &on {
            for (p, m) in cow::walk_files(&c.folder) {
                if m.len() >= cluster {
                    index.entry((p.file_name().unwrap().to_string_lossy().to_lowercase(), m.len())).or_default().push(p);
                }
            }
        }
        let mut trees = vec![];
        for r in self.reg().repos()? {
            trees.push(r.path.clone());
            trees.extend(self.base_trees(&r)?);
            if worktrees {
                trees.extend(self.reg().worktrees()?.into_iter().filter(|w| w.repo == r.id && w.state == "active").map(|w| w.path));
            }
        }
        let (files, bytes, skipped) = (AtomicU64::new(0), AtomicU64::new(0), AtomicU64::new(0));
        for t in &trees {
            let all = cow::walk_files(t);
            let skip: Vec<PathBuf> = cow::linked_worktrees(t, &all).into_iter().map(|p| t.join(p)).collect();
            let list: Vec<_> = all.into_iter()
                .filter(|(p, _)| !cow::is_inside(p, &t.join(".git")) && !skip.iter().any(|s| cow::is_inside(p, s)))
                .filter_map(|(p, m)| Some((index.get(&(p.file_name()?.to_string_lossy().to_lowercase(), m.len()))?, p, m)))
                .collect();
            cow::par_for(&list, |(from, p, m)| {
                // Already a clone of a cache file: nothing to gain.
                let Ok(mine) = blocks(p) else { return Ok(()) };
                if from.iter().any(|s| blocks(s).is_ok_and(|b| b == mine)) {
                    return Ok(());
                }
                let Some(src) = from.iter().find(|s| same_bytes(s, p).unwrap_or(false)) else { return Ok(()) };
                if dry_run || relink_one(src, p, m, backend, cluster).is_ok() {
                    files.fetch_add(1, Ordering::Relaxed);
                    bytes.fetch_add(m.len(), Ordering::Relaxed);
                } else {
                    skipped.fetch_add(1, Ordering::Relaxed);
                }
                Ok(())
            })?;
        }
        let out = Relinked { files: files.into_inner(), bytes: bytes.into_inner(), skipped: skipped.into_inner(), trees };
        if !dry_run {
            self.log("relink", &format!("{} files, {:.1} GB shared with the package cache, {} skipped", out.files, out.bytes as f64 / crate::config::GB as f64, out.skipped));
            for r in self.reg().repos()? {
                self.reg().stale_usage(&r.id)?;
            }
        }
        Ok(out)
    }
}

/// Clone `src` next to `dst`, give it `dst`'s times and attributes, and swap it in, unless `dst`
/// changed meanwhile. A file that is open can't be replaced, and stays as it is.
fn relink_one(src: &Path, dst: &Path, m: &std::fs::Metadata, b: cow::Backend, cluster: u64) -> Result<()> {
    ensure!(!m.permissions().readonly(), "read-only");
    let tmp = dst.with_file_name(format!(".{}.wtm-relink", dst.file_name().unwrap().to_string_lossy()));
    let _ = std::fs::remove_file(&tmp);
    let res = (|| {
        cow::clone_file(src, &tmp, b, cluster)?;
        let f = std::fs::File::options().write(true).open(&tmp)?;
        let mut p = f.metadata()?.permissions();
        p.set_readonly(false);
        f.set_permissions(p)?;
        f.set_times(std::fs::FileTimes::new().set_modified(m.modified()?).set_accessed(m.accessed()?))?;
        drop(f);
        let now = std::fs::metadata(dst)?;
        ensure!(now.len() == m.len() && mtime(&now) == mtime(m), "changed");
        std::fs::rename(&tmp, dst)?;
        Ok(())
    })();
    if res.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    res
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_setting() {
        let x = r#"<configuration><config><add key="globalPackagesFolder" value="W:\.nuget\packages" /></config></configuration>"#;
        assert_eq!(setting(x, KEY).as_deref(), Some(r"W:\.nuget\packages"));
        assert_eq!(setting(&x.replace("globalPackagesFolder", "GlobalPackagesFolder"), KEY).as_deref(), Some(r"W:\.nuget\packages"));
        assert_eq!(setting("<configuration/>", KEY), None);
    }

    #[test]
    fn adds_the_setting() {
        let new = with_setting(None, KEY, r"W:\p");
        assert_eq!(setting(&new, KEY).as_deref(), Some(r"W:\p"));
        let with_config = with_setting(Some("<configuration>\n  <config>\n    <add key=\"x\" value=\"y\" />\n  </config>\n</configuration>"), KEY, r"W:\p");
        assert_eq!(setting(&with_config, KEY).as_deref(), Some(r"W:\p"));
        assert_eq!(with_config.matches("<config>").count(), 1);
        let without = with_setting(Some("<configuration>\n  <packageSources />\n</configuration>\n"), KEY, r"W:\p");
        assert_eq!(setting(&without, KEY).as_deref(), Some(r"W:\p"));
        assert!(without.trim_end().ends_with("</configuration>"));
    }

    #[test]
    fn expands_variables() {
        std::env::set_var("WTM_TEST_X", "abc");
        assert_eq!(expand(r"%WTM_TEST_X%\p"), r"abc\p");
        assert_eq!(expand("50% off"), "50% off");
    }
}
