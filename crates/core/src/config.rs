use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

pub const GB: u64 = 1 << 30;

/// Machine settings: ~/.config/wtm/config.toml (WTM_HOME overrides the folder).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    /// Folder on the CoW volume that holds every repo. Empty until `wtm setup`.
    pub root: PathBuf,
    /// Keep at least this much of the volume free.
    pub free_floor_gb: f64,
    pub idle_hours: f64,
    /// Delete a worktree an agent (Claude Code, or Codex via `wtm codex`) made once its session ends (after `session_grace_minutes`),
    /// and when Claude Code asks to remove it on exit. Off: it stays until it is idle, merged or
    /// deleted by hand.
    pub remove_after_session: bool,
    /// How long after its agent's session ended a worktree is kept.
    pub session_grace_minutes: f64,
    /// A worktree active this recently is never evicted for space.
    pub evict_grace_minutes: f64,
    pub trash_days: f64,
    pub orphan_grace_minutes: f64,
    pub gc_interval_seconds: u64,
    /// Builds that run at once: base checkout builds, and the post-create commands of new worktrees.
    pub max_builds: usize,
    /// Programs wtm starts (git, gh, az) that run at once (0 = one per four processors, 2 to 8).
    /// The others wait their turn, background checks behind everything else.
    pub max_processes: usize,
    /// Refresh a golden once it is this many commits behind its branch (0 = only by hand).
    /// Low by default: .NET stamps the commit into every assembly, so a worktree on another commit
    /// than its golden recompiles everything once. Runs only while nobody uses the machine.
    pub refresh_after_commits: u64,
    /// The expandable .vhdx behind the Dev Drive, if wtm should keep it small.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub disk_file: Option<PathBuf>,
    /// Compact that file by itself while nobody uses the machine.
    pub auto_compact: bool,
    /// Compact without waiting for an idle machine when the drive holding the file has less free than this.
    pub host_floor_gb: f64,
    /// Git options set in each enrolled repo.
    pub fsmonitor: bool,
    /// Install new releases from GitHub by themselves, from the tray app while its window is closed.
    pub auto_update: bool,
    /// Ready-made clones kept of each golden, so a new worktree only has to be moved into place.
    /// Each costs a little space (up to 4 KB a file) and is made again in the background once used.
    pub spare_worktrees: usize,
    /// Threads that clone files at once (0 = one per processor, up to 16). With a virus scanner that
    /// makes each file slow, more can help; `wtm bench` measures it.
    pub clone_threads: usize,
    /// Nobody is at the machine once it has had no keyboard or mouse input for this long. Only then
    /// are goldens refreshed and the disk file compacted (unless space runs low).
    pub away_minutes: f64,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            root: PathBuf::new(), free_floor_gb: 5.0, idle_hours: 48.0,
            remove_after_session: false, session_grace_minutes: 60.0, evict_grace_minutes: 10.0, trash_days: 14.0,
            orphan_grace_minutes: 60.0, gc_interval_seconds: 60, max_builds: 2, max_processes: 0,
            refresh_after_commits: 1, disk_file: None, auto_compact: true, host_floor_gb: 10.0, fsmonitor: true,
            auto_update: true, spare_worktrees: 1, clone_threads: 0, away_minutes: 5.0,
        }
    }
}

pub fn home() -> PathBuf {
    if let Some(h) = std::env::var_os("WTM_HOME") {
        return PathBuf::from(h);
    }
    PathBuf::from(std::env::var_os("USERPROFILE").unwrap_or_default()).join(".config").join("wtm")
}

impl Config {
    pub fn load() -> Result<Config> {
        let p = home().join("config.toml");
        match std::fs::read_to_string(&p) {
            Ok(s) => toml::from_str(&s).with_context(|| format!("{} is not valid", p.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Config::default()),
            Err(e) => Err(e).with_context(|| format!("read {}", p.display())),
        }
    }
    pub fn save(&self) -> Result<()> {
        self.validate()?;
        std::fs::create_dir_all(home())?;
        write_atomic(&home().join("config.toml"), toml::to_string_pretty(self)?.as_bytes())
    }
    pub fn validate(&self) -> Result<()> {
        for (n, v) in [("free_floor_gb", self.free_floor_gb), ("idle_hours", self.idle_hours), ("host_floor_gb", self.host_floor_gb),
            ("session_grace_minutes", self.session_grace_minutes), ("evict_grace_minutes", self.evict_grace_minutes),
            ("trash_days", self.trash_days), ("orphan_grace_minutes", self.orphan_grace_minutes), ("away_minutes", self.away_minutes)] {
            anyhow::ensure!(v.is_finite() && v >= 0.0, "{n} must be zero or more");
        }
        anyhow::ensure!(self.max_builds >= 1, "max_builds must be at least 1");
        anyhow::ensure!(self.max_processes <= 64, "max_processes can be at most 64");
        anyhow::ensure!(self.spare_worktrees <= 8, "spare_worktrees can be at most 8");
        anyhow::ensure!(self.clone_threads <= 256, "clone_threads can be at most 256");
        Ok(())
    }
}

pub fn write_atomic(p: &Path, data: &[u8]) -> Result<()> {
    let t = p.with_extension(format!("tmp{}", std::process::id()));
    std::fs::write(&t, data).with_context(|| format!("write {}", t.display()))?;
    std::fs::rename(&t, p).with_context(|| format!("replace {}", p.display()))
}

/// Repo settings. Stored in the registry; a `.wtm.toml` committed in the repo overrides them.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct RepoSettings {
    pub adapter: Adapter,
    /// Optional. Run in order in each new golden; a failure is only noted.
    pub build: Vec<String>,
    /// Run in a new worktree after checkout.
    pub post_create: Vec<String>,
    /// Left out of clones.
    pub exclude: Vec<String>,
    pub golden_branches: Vec<String>,
    /// Limit on the space its worktrees use for their own files. Filled in when the repo is added.
    pub quota_gb: Option<f64>,
    /// Lower goes first when space is needed.
    pub priority: i64,
    pub idle_hours: Option<f64>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum Adapter {
    Dotnet,
    #[default]
    Relocatable,
}

impl Default for RepoSettings {
    fn default() -> Self {
        RepoSettings {
            adapter: Adapter::Relocatable, build: vec![], post_create: vec![],
            exclude: [".vs", ".idea", "TestResults"].map(String::from).to_vec(),
            golden_branches: vec![], quota_gb: None, priority: 0, idle_hours: None,
        }
    }
}

impl RepoSettings {
    pub fn dotnet() -> Self {
        RepoSettings {
            adapter: Adapter::Dotnet,
            ..Default::default()
        }
    }
    /// Keys present in the repo's .wtm.toml win over the stored ones.
    pub fn with_repo_file(&self, tree: &Path) -> Result<RepoSettings> {
        let p = tree.join(".wtm.toml");
        let Ok(s) = std::fs::read_to_string(&p) else { return Ok(self.clone()) };
        let mut base = toml::Table::try_from(self)?;
        base.extend(s.parse::<toml::Table>().with_context(|| format!("{} is not valid", p.display()))?);
        base.try_into().with_context(|| format!("{} is not valid", p.display()))
    }
}
