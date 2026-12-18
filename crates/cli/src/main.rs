use anyhow::{bail, Context, Result};
use clap::{Parser, Subcommand};
use serde_json::{json, Value};
use std::io::{IsTerminal, Read, Write};
use std::path::PathBuf;
use wtm_core::config::{Config, GB};
use wtm_core::drive::{self, DriveSpec};
use wtm_core::engine::{CreateReq, Engine, Removed};
use wtm_core::gc::{GcReport, Status};
use wtm_core::inspect::{Inspection, Level};
use wtm_core::ipc::{self, call, Request};
use wtm_core::registry::{Golden, LogEntry, Repo, Worktree};
use wtm_core::setup::{Choices, Plan, Step};
use wtm_core::{compact, cow, hooks};

#[derive(Parser)]
#[command(name = "wtm", version, about = "Copy-on-write git worktrees for coding agents")]
struct Cli {
    /// Print JSON instead of text
    #[arg(long, global = true)]
    json: bool,
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Add a repo: inspect it, show the plan, then copy, build and verify
    Setup {
        path: Option<PathBuf>,
        /// wtm folder on an existing Dev Drive, like W:\wt
        #[arg(long)]
        root: Option<PathBuf>,
        /// Create a Dev Drive in this .vhdx file
        #[arg(long, conflicts_with = "root")]
        new_drive: Option<PathBuf>,
        #[arg(long, default_value_t = 'W')]
        letter: char,
        #[arg(long, default_value_t = 100)]
        size_gb: u64,
        /// The new drive takes space only as it fills
        #[arg(long)]
        expandable: bool,
        /// Long-lived branch that gets its own base checkout (repeatable)
        #[arg(long, alias = "golden")]
        base: Vec<String>,
        /// Existing worktree to bring along (repeatable)
        #[arg(long)]
        migrate: Vec<PathBuf>,
        /// Space this repo's worktrees may use. Default: suggested from its build output and the drive
        #[arg(long)]
        quota_gb: Option<f64>,
        #[arg(long)]
        idle_hours: Option<f64>,
        /// Solution or project to build in each base checkout, like src/App.sln. Optional: base checkouts take over
        /// the build output the repo already has
        #[arg(long)]
        main: Option<String>,
        #[arg(long)]
        no_hooks: bool,
        /// Leave the NuGet package cache where it is, even if it's on another drive
        #[arg(long)]
        keep_packages: bool,
        /// Only show the plan
        #[arg(long)]
        dry_run: bool,
        /// Don't ask for approval
        #[arg(long, short)]
        yes: bool,
        #[arg(long, conflicts_with = "finalize")]
        undo: bool,
        #[arg(long)]
        finalize: bool,
        /// With --finalize: rename the old folder to <name>.wtm-backup
        #[arg(long)]
        rename_old: bool,
    },
    /// Look at a repo without changing anything
    Inspect { path: Option<PathBuf> },
    /// Manage a repo that is already on the Dev Drive
    Enroll { path: Option<PathBuf> },
    #[command(subcommand)]
    Repo(RepoCmd),
    /// The ready-built checkouts that worktrees are cloned from
    #[command(subcommand, alias = "golden")]
    Base(BaseCmd),
    /// Make a worktree and print its path
    Create {
        name: String,
        #[arg(long)]
        repo: Option<String>,
        #[arg(long)]
        base: Option<String>,
        #[arg(long)]
        branch: Option<String>,
        /// For an agent that makes its own worktree (wtm install codex tells Codex to): recorded as
        /// its, on branch <agent>/<name> by default, and the same worktree again if it exists
        #[arg(long, value_parser = ["codex"])]
        agent: Option<String>,
    },
    /// Start the Codex CLI in a worktree of its own: made now, or reused if it exists
    Codex {
        name: String,
        #[arg(long)]
        repo: Option<String>,
        #[arg(long)]
        base: Option<String>,
        /// Default: codex/<name>
        #[arg(long)]
        branch: Option<String>,
        /// Passed on to Codex, after --
        #[arg(last = true)]
        args: Vec<String>,
    },
    /// Archive what would be lost, then delete the worktree
    Remove {
        name: String,
        #[arg(long)]
        repo: Option<String>,
    },
    /// Delete a worktree that git has but wtm didn't make; its changes go to the archive first
    RemoveStray { path: PathBuf },
    /// git fetch, so base checkouts can tell how far behind they are
    Fetch { repo: Option<String> },
    /// Time cloning with different thread counts, to set clone_threads
    Bench {
        #[arg(long)]
        repo: Option<String>,
        /// Thread counts to try
        #[arg(long, value_delimiter = ',', default_value = "4,8,16,32,64")]
        threads: Vec<usize>,
        /// Files to clone each time
        #[arg(long, default_value_t = 20000)]
        files: usize,
    },
    Pin { name: String, #[arg(long)] repo: Option<String> },
    Unpin { name: String, #[arg(long)] repo: Option<String> },
    /// Usage, repos and worktrees
    #[command(alias = "list")]
    Status {
        /// Measure all worktrees now
        #[arg(long)]
        measure: bool,
    },
    /// The NuGet package cache: where it is, or move it to the Dev Drive
    #[command(subcommand)]
    Packages(PackagesCmd),
    /// Make build output files that equal a file in the package cache share its blocks
    #[command(alias = "relink")]
    Dedupe {
        /// Only count what it would give back
        #[arg(long)]
        dry_run: bool,
        /// Worktrees too, not only main checkouts and base checkouts
        #[arg(long)]
        worktrees: bool,
    },
    /// Let git clean up a repo's object store: delete stale cleanup locks, merge small packs
    GitMaintenance { repo: Option<String> },
    /// Remove idle, finished and over-quota worktrees
    Gc {
        #[arg(long)]
        dry_run: bool,
    },
    /// The expandable disk file behind the Dev Drive
    #[command(subcommand)]
    Drive(DriveCmd),
    /// Uncommitted work kept from deleted worktrees
    #[command(subcommand, alias = "trash")]
    Archive(ArchiveCmd),
    /// What wtm did
    Log { #[arg(short, default_value_t = 30)] n: i64 },
    /// How long creating, removing, base checkout builds and fetches took
    Metrics {
        #[arg(long, default_value_t = 30.0)]
        days: f64,
        /// Also list this many recent operations
        #[arg(short, default_value_t = 10)]
        n: usize,
    },
    /// Show the settings, or change one: wtm config idle_hours 24
    Config { key: Option<String>, value: Option<String> },
    /// Add the Claude Code hooks, or the instructions that have Codex make its worktrees with wtm
    Install { #[arg(value_parser = ["claude", "codex"])] what: String },
    Uninstall { #[arg(value_parser = ["claude", "codex"])] what: String },
    /// Install the newest release from GitHub
    Update {
        /// Only say whether there is one
        #[arg(long)]
        check: bool,
    },
    #[command(hide = true)]
    Hook { agent: String, event: String },
    /// Run the daemon in this window; other commands start it when needed
    Daemon { #[arg(value_parser = ["stop"])] action: Option<String> },
    #[command(hide = true)]
    Elevated {
        #[arg(long)]
        result: PathBuf,
        #[command(subcommand)]
        what: Elevated,
    },
}
#[derive(Subcommand)]
enum RepoCmd {
    List,
    /// Show or set how much space the repo's worktrees may use for their own files
    Quota { repo: String, gb: Option<f64> },
    /// Archive changed worktrees and delete the rest; the repo itself stays
    Remove { repo: String },
}
#[derive(Subcommand)]
enum BaseCmd {
    /// Make the base checkout of a branch, or refresh it
    #[command(alias = "refresh")]
    Add { repo: String, branch: Option<String> },
    Remove { repo: String, branch: String },
}
#[derive(Subcommand)]
enum DriveCmd {
    Status,
    /// Give unused space in the disk file back to Windows; needs no admin rights
    Compact,
    /// Ask for admin rights once, so that later compacting doesn't
    EnableCompact {
        /// The .vhdx file
        file: PathBuf,
        /// Don't attach the disk at each Windows start
        #[arg(long)]
        no_auto_mount: bool,
    },
    DisableCompact,
    /// Make the Dev Drive bigger (it can't shrink); asks for admin rights
    Resize { size_gb: u64 },
}
#[derive(Subcommand)]
enum PackagesCmd {
    /// Where each repo's package cache is
    Show,
    /// Write <drive>:\NuGet.Config so NuGet keeps packages on the Dev Drive, and copy in what the repos use
    Move,
}
#[derive(Subcommand)]
enum ArchiveCmd {
    List,
    Restore { id: i64, #[arg(long)] name: Option<String> },
}
#[derive(Subcommand)]
enum Elevated {
    Create { #[arg(long)] file: PathBuf, #[arg(long)] size_gb: u64, #[arg(long)] letter: char, #[arg(long)] user: String, #[arg(long)] fixed: bool },
    AllowCompact { #[arg(long)] file: PathBuf, #[arg(long)] letter: char, #[arg(long)] user: String, #[arg(long)] at_boot: bool },
    ForbidCompact { #[arg(long)] letter: char },
    Compact { #[arg(long)] file: PathBuf, #[arg(long)] letter: char, #[arg(long)] at_boot: bool },
    Resize { #[arg(long)] file: PathBuf, #[arg(long)] letter: char, #[arg(long)] size_gb: u64 },
    Remove { #[arg(long)] file: PathBuf, #[arg(long)] letter: char, #[arg(long)] long_paths: Option<u32> },
}

fn main() {
    let cli = Cli::parse();
    if let Err(e) = run(cli) {
        eprintln!("wtm: {e:#}");
        if ipc::access_denied(&e) {
            eprintln!("wtm: {}", ipc::access_denied_hint());
        }
        std::process::exit(1);
    }
}

fn gb(n: u64) -> String {
    if n >= GB { format!("{:.1} GB", n as f64 / GB as f64) } else { format!("{:.1} MB", n as f64 / 1048576.0) }
}

fn here() -> Result<PathBuf> {
    Ok(std::env::current_dir()?)
}

fn repo_key(r: Option<String>) -> Result<String> {
    Ok(match r {
        Some(r) if PathBuf::from(&r).exists() => cow::clean(&PathBuf::from(r)).to_string_lossy().into_owned(),
        Some(r) => r,
        None => {
            let r: Option<Repo> = call(&Request::RepoFor { path: here()? })?;
            r.context("this folder isn't in an enrolled repo; use --repo")?.id
        }
    })
}

fn find(name: &str, repo: Option<String>) -> Result<Worktree> {
    let s: Status = call(&Request::Status)?;
    let here: Option<Repo> = if repo.is_none() { call(&Request::RepoFor { path: here()? })? } else { None };
    let key = match &repo { Some(r) => Some(repo_key(Some(r.clone()))?), None => here.map(|r| r.id) };
    let hit = |r: &Repo| key.as_ref().is_none_or(|k| r.id == *k || r.name.eq_ignore_ascii_case(k) || cow::path_key(&r.path) == cow::path_key(&PathBuf::from(k)));
    let mut v: Vec<Worktree> = s.repos.into_iter().filter(|r| hit(&r.repo)).flat_map(|r| r.worktrees).filter(|w| w.name.eq_ignore_ascii_case(name)).collect();
    match v.len() {
        1 => Ok(v.remove(0)),
        0 => bail!("no worktree called '{name}'"),
        _ => bail!("several repos have a worktree called '{name}'; use --repo"),
    }
}

fn age(t: i64) -> String {
    let s = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() as i64 - t;
    match s { ..=89 => "now".into(), 90..=5399 => format!("{} min", s / 60), 5400..=172799 => format!("{} h", s / 3600), _ => format!("{} d", s / 86400) }
}

fn run(cli: Cli) -> Result<()> {
    let js = cli.json;
    let show = |v: Value| println!("{}", serde_json::to_string_pretty(&v).unwrap());
    let pid = Some(std::process::id());
    match cli.cmd {
        Cmd::Setup { path, root, new_drive, letter, size_gb, expandable, base, migrate, quota_gb, idle_hours, main, no_hooks, keep_packages, dry_run, yes, undo, finalize, rename_old } => {
            let path = cow::clean(&path.unwrap_or(here()?));
            if undo {
                let v: Vec<String> = call(&Request::SetupUndo { source: path })?;
                println!("{}", v.join("\n"));
                return Ok(());
            }
            if finalize {
                println!("{}", call::<String>(&Request::SetupFinalize { source: path, rename_old })?);
                return Ok(());
            }
            let i: Inspection = call(&Request::Inspect { path })?;
            print_inspection(&i);
            let letter = letter.to_ascii_uppercase();
            let cfg: Config = call(&Request::GetConfig)?;
            let drive = new_drive.map(|f| DriveSpec { file: cow::clean(&f), size_gb, letter, fixed: !expandable });
            let root = match (&drive, root) {
                (Some(d), _) => PathBuf::from(format!("{}:\\wt", d.letter)),
                (None, Some(r)) => cow::clean(&r),
                (None, None) if !cfg.root.as_os_str().is_empty() => cfg.root,
                _ => bail!("no Dev Drive yet; use --root W:\\wt for an existing one, or --new-drive D:\\wtm.vhdx to create one"),
            };
            let choices = Choices {
                source: i.path.clone(), drive, root, dest: None, goldens: base, migrate: migrate.iter().map(|p| cow::clean(p)).collect(),
                quota_gb, idle_hours, install_hooks: !no_hooks,
                main, settings: None, packages: !keep_packages,
            };
            let p: Plan = call(&Request::SetupPlan { choices: choices.clone() })?;
            println!("\nPlan (needs about {} on the Dev Drive):", gb(p.estimate_bytes));
            println!("Quota for its worktrees: {} GB{}; {} is left on the drive for them{}", p.quota_gb, if quota_gb.is_none() { " (suggested, change it with --quota-gb)" } else { "" },
                gb(p.advice.room_bytes), if p.advice.rebuilt_bytes > 0 { format!(", and one that rebuilds everything takes about {}", gb(p.advice.rebuilt_bytes)) } else { String::new() });
            for (n, s) in p.steps.iter().enumerate() {
                println!(" {}. {}{}", n + 1, s.title, if s.admin { "  [needs admin]" } else { "" });
                s.commands.iter().for_each(|c| println!("      {c}"));
            }
            p.warnings.iter().for_each(|w| println!(" ! {}", w.trim_end()));
            if dry_run {
                return Ok(());
            }
            if !yes {
                if !std::io::stdin().is_terminal() {
                    bail!("not approved; add --yes to run the plan");
                }
                print!("\nYour folder {} is not changed. Run this plan? [y/N] ", i.path.display());
                std::io::stdout().flush()?;
                let mut a = String::new();
                std::io::stdin().read_line(&mut a)?;
                if !a.trim().eq_ignore_ascii_case("y") {
                    bail!("cancelled");
                }
            }
            let job = std::thread::spawn(move || call::<Vec<String>>(&Request::SetupRun { choices }));
            let mut said = std::collections::HashSet::new();
            loop {
                let end = job.is_finished();
                for s in ipc::call_running::<Vec<Step>>(&Request::SetupProgress).unwrap_or_default() {
                    if s.state != "waiting" && said.insert((s.id.clone(), s.state.clone())) {
                        println!("{}[{}] {} {}", if s.sub { "    " } else { "" }, s.state, s.title, s.detail);
                    }
                }
                if end { break }
                std::thread::sleep(std::time::Duration::from_millis(300));
            }
            job.join().unwrap()?;
            println!("\nReady. When you're happy with {}, run: wtm setup \"{}\" --finalize\nTo go back instead: wtm setup \"{}\" --undo", p.dest.display(), i.path.display(), i.path.display());
        }
        Cmd::Inspect { path } => {
            let i: Inspection = call(&Request::Inspect { path: cow::clean(&path.unwrap_or(here()?)) })?;
            if js { show(json!(i)) } else { print_inspection(&i) }
        }
        Cmd::Enroll { path } => {
            let r: Repo = call(&Request::Enroll { path: cow::clean(&path.unwrap_or(here()?)) })?;
            if js { show(json!(r)) } else { println!("Enrolled {}. Next: wtm base add {}", r.name, r.name) }
        }
        Cmd::Repo(RepoCmd::List) => {
            let s: Status = call(&Request::Status)?;
            if js { show(json!(s.repos)) } else { s.repos.iter().for_each(|r| println!("{}\t{}", r.repo.name, r.repo.path.display())) }
        }
        Cmd::Repo(RepoCmd::Quota { repo, gb: to }) => {
            let key = repo_key(Some(repo))?;
            let s: Status = call(&Request::Status)?;
            let r = s.repos.into_iter().find(|r| r.repo.id == key || r.repo.name.eq_ignore_ascii_case(&key) || cow::path_key(&r.repo.path) == cow::path_key(&PathBuf::from(&key))).context("no such repo")?;
            match to {
                None => println!("{} of {}", gb(r.exclusive), r.quota.map_or("no quota".into(), gb)),
                Some(_) => call::<Value>(&Request::RepoSettings { repo: r.repo.id, settings: wtm_core::config::RepoSettings { quota_gb: to, ..r.repo.settings } }).map(|_| ())?,
            }
        }
        Cmd::Repo(RepoCmd::Remove { repo }) => {
            let v: Vec<Removed> = call(&Request::RepoRemove { repo: repo_key(Some(repo))?, pid })?;
            println!("Removed {} worktrees; {} had changes and are in the archive", v.len(), v.iter().filter(|r| r.archived.is_some()).count());
        }
        Cmd::Base(BaseCmd::Add { repo, branch }) => {
            let key = repo_key(Some(repo))?;
            let branch = match branch {
                Some(b) => b,
                None => {
                    let s: Status = call(&Request::Status)?;
                    s.repos.into_iter().find(|r| r.repo.id == key || r.repo.name.eq_ignore_ascii_case(&key) || cow::path_key(&r.repo.path) == cow::path_key(&PathBuf::from(&key)))
                        .context("no such repo")?.repo.main_branch
                }
            };
            let g: Golden = call(&Request::GoldenRefresh { repo: key, branch })?;
            if js { show(json!(g)) } else { {
                println!("Base checkout of {} is at {}", g.branch, &g.commit[..10]);
                if let Some(n) = &g.note { println!("The build failed, so it may lack some build output: {n}") }
            } }
        }
        Cmd::Base(BaseCmd::Remove { repo, branch }) => call::<Value>(&Request::GoldenRemove { repo: repo_key(Some(repo))?, branch }).map(|_| ())?,
        Cmd::Create { name, repo, base, branch, agent } => {
            let branch = match &agent { Some(_) => Some(branch.unwrap_or_else(|| wtm_core::codex::branch(&name))), None => branch };
            let w: Worktree = call(&Request::Create(CreateReq {
                repo: repo_key(repo)?, name, base, branch, reuse: agent.is_some(), creator: agent.unwrap_or_else(|| "manual".into()), ..Default::default()
            }))?;
            if js { show(json!(w)) } else { println!("{}", w.path.display()) }
        }
        Cmd::Codex { name, repo, base, branch, args } => {
            // Before the worktree, so a missing Codex doesn't leave one behind.
            let exe = wtm_core::codex::exe()?;
            let session = format!("codex-{}", std::process::id());
            let branch = Some(branch.unwrap_or_else(|| wtm_core::codex::branch(&name)));
            let w: Worktree = call(&Request::Create(CreateReq {
                repo: repo_key(repo)?, name, base, branch, creator: wtm_core::codex::CREATOR.into(), session: Some(session), reuse: true,
            }))?;
            eprintln!("wtm: Codex works in {} ({})", w.path.display(), w.branch.as_deref().unwrap_or("detached"));
            let code = wtm_core::codex::run(&exe, &w.path, &args);
            // Whatever happened to Codex, its session is over; the cleanup's grace period starts now.
            let ended = call::<Value>(&Request::SessionEnd { session: None, worktree: Some(w.id) });
            let code = code?;
            ended?;
            let c: Config = call(&Request::GetConfig)?;
            eprintln!("wtm: Codex is done. {} is kept for {:.0} minutes, and longer if you work in it; `wtm codex {}` goes back to it.",
                w.name, c.session_grace_minutes, w.name);
            std::process::exit(code);
        }
        Cmd::Remove { name, repo } => {
            let w = find(&name, repo)?;
            let r: Removed = call(&Request::Remove { id: w.id, pid, why: "removed by hand".into() })?;
            if js { show(json!(r)) } else {
                for p in &r.stopped { println!("Stopped {} ({})", p.name, p.pid) }
                match r.archived {
                    Some(p) => println!("Removed {}. Its changes are in {}", r.name, p.display()),
                    None => println!("Removed {}", r.name),
                }
            }
        }
        Cmd::RemoveStray { path } => {
            let r: Removed = call(&Request::RemoveStray { path: cow::clean(&path), pid })?;
            if js { show(json!(r)) } else {
                for p in &r.stopped { println!("Stopped {} ({})", p.name, p.pid) }
                match r.archived {
                    Some(p) => println!("Removed {}. Its changes are in {}", r.name, p.display()),
                    None => println!("Removed {}", r.name),
                }
            }
        }
        Cmd::Fetch { repo } => {
            let key = repo_key(repo)?;
            let s: Status = call(&Request::Fetch { repo: key.clone() })?;
            let r = s.repos.into_iter().find(|r| r.repo.id == key || r.repo.name.eq_ignore_ascii_case(&key) || cow::path_key(&r.repo.path) == cow::path_key(&PathBuf::from(&key)));
            if js { show(json!(r)) } else if let Some(r) = r {
                for g in r.goldens.iter().filter(|g| g.state == "ready") { println!("base {:<20} {}", g.branch, behind(g)) }
            }
        }
        Cmd::Bench { repo, threads, files } => {
            let runs: Vec<wtm_core::spare::BenchRun> = call(&Request::Bench { repo: repo_key(repo)?, threads, files })?;
            if js { show(json!(runs)) } else {
                let best = runs.iter().min_by_key(|r| r.ms).map(|r| r.threads);
                for r in &runs {
                    println!("{:>3} threads  {:>6} files in {:>5.1} s  {:>6.0} files/s  whole tree about {:.0} s{}", r.threads, r.files, r.ms as f64 / 1000.0,
                        r.files as f64 / (r.ms.max(1) as f64 / 1000.0), r.whole_s, if Some(r.threads) == best { "  <- fastest" } else { "" });
                }
                if let Some(b) = best { println!("\nTo use it: wtm config clone_threads {b}") }
            }
        }
        Cmd::Metrics { days, n } => {
            let r: wtm_core::metrics::Report = call(&Request::Metrics { days, recent: n })?;
            if js { show(json!(r)) } else {
                let secs = |ms: u64| format!("{:.1} s", ms as f64 / 1000.0);
                if r.summary.is_empty() { println!("Nothing recorded in the last {days} days") }
                for s in &r.summary {
                    println!("{:<13} {:>4} done{}  last {}  median {}  95% {}  slowest {}", s.op, s.count - s.failed,
                        if s.failed > 0 { format!(", {} failed", s.failed) } else { String::new() }, secs(s.last_ms), secs(s.median_ms), secs(s.p95_ms), secs(s.max_ms));
                    if !s.phases.is_empty() {
                        println!("{:<13} median of each step: {}", "", s.phases.iter().map(|(p, ms)| format!("{p} {}", secs(*ms))).collect::<Vec<_>>().join(", "));
                    }
                }
                if !r.recent.is_empty() { println!() }
                for m in &r.recent {
                    println!("{:>7}  {:<13} {:>8}  {} {}{}", age(m.time), m.op, secs(m.ms), m.repo, m.subject, if m.ok { String::new() } else { format!("  FAILED: {}", m.detail) });
                }
            }
        }
        Cmd::Packages(PackagesCmd::Show) => {
            let v: Vec<wtm_core::packages::Cache> = call(&Request::Packages)?;
            if js { show(json!(v)) } else {
                if v.is_empty() { println!("No enrolled repo uses NuGet") }
                for c in &v {
                    println!("{}  {}  ({})", c.folder.display(), if c.on_drive { "on the Dev Drive" } else { "NOT on the Dev Drive: builds copy package files in full; run wtm packages move" }, c.repos.join(", "));
                }
            }
        }
        Cmd::Packages(PackagesCmd::Move) => {
            let m: wtm_core::packages::Moved = call(&Request::PackagesMove)?;
            if js { show(json!(m)) } else {
                println!("{} now keeps packages in {}; {} packages ({}) copied in", m.config.display(), m.folder.display(), m.packages, gb(m.bytes));
                for n in &m.notes { println!("Note: {n}") }
                println!("Build output made from now on clones package files. For trees built before, run: wtm dedupe");
            }
        }
        Cmd::Dedupe { dry_run, worktrees } => {
            let r: wtm_core::packages::Relinked = call(&Request::Relink { dry_run, worktrees })?;
            if js { show(json!(r)) } else {
                println!("{} {} files ({}) share their blocks with the package cache{}", if dry_run { "Would make" } else { "Made" }, r.files, gb(r.bytes), if r.skipped > 0 { format!("; {} were in use or changed and stay as they are", r.skipped) } else { String::new() });
            }
        }
        Cmd::GitMaintenance { repo } => {
            let t: wtm_core::usage::Tidied = call(&Request::GitMaintenance { repo: repo_key(repo)? })?;
            if js { show(json!(t)) } else {
                for l in &t.locks { println!("Deleted the stale {l}") }
                println!("{}: {} pack files ({}) now {} ({})", t.repo, t.packs_before.unwrap_or(0), gb(t.bytes_before), t.packs_after.unwrap_or(0), gb(t.bytes_after));
            }
        }
        Cmd::Pin { name, repo } => call::<Value>(&Request::Pin { id: find(&name, repo)?.id, on: true }).map(|_| ())?,
        Cmd::Unpin { name, repo } => call::<Value>(&Request::Pin { id: find(&name, repo)?.id, on: false }).map(|_| ())?,
        Cmd::Status { measure } => {
            let s: Status = call(if measure { &Request::Measure } else { &Request::Status })?;
            if js { show(json!(s)) } else { print_status(&s) }
        }
        Cmd::Gc { dry_run } => {
            let r: GcReport = call(&Request::Gc { dry_run })?;
            if js { show(json!(r)) } else {
                if r.planned.is_empty() { println!("Nothing to remove") }
                for p in &r.planned { println!("{} {}/{}: {}", if dry_run { "Would remove" } else { "Remove" }, p.repo, p.name, p.why) }
                for e in &r.errors { println!("Failed: {e}") }
                for a in &r.alerts { println!("Note: {a}") }
            }
        }
        Cmd::Drive(DriveCmd::Status) => {
            let s: Option<compact::DriveStatus> = call(&Request::DriveStatus)?;
            match s {
                _ if js => show(json!(s)),
                None => println!("wtm doesn't manage a disk file for this drive"),
                Some(s) => println!("{} takes {} for {} of data; compacting {}", s.file.display(), gb(s.file_bytes), gb(s.used_bytes),
                    if s.can_compact { "is enabled" } else { "is not enabled (wtm drive enable-compact)" }),
            }
        }
        Cmd::Drive(DriveCmd::Compact) => {
            // Our own working folder would keep the drive busy.
            std::env::set_current_dir(std::env::var_os("SystemRoot").unwrap_or("C:\\".into()))?;
            let c: compact::Compacted = call(&Request::Compact)?;
            println!("{} before, {} now", gb(c.before), gb(c.after));
        }
        Cmd::Drive(DriveCmd::Resize { size_gb }) => {
            std::env::set_current_dir(std::env::var_os("SystemRoot").unwrap_or("C:\\".into()))?;
            let s: compact::DriveStatus = call(&Request::DriveResize { size_gb })?;
            println!("{}: is now {}", s.letter, gb(s.size_bytes));
        }
        Cmd::Drive(DriveCmd::EnableCompact { file, no_auto_mount }) => {
            let mut c: Config = call(&Request::GetConfig)?;
            let letter = cow::volume_root(&c.root)?.to_string_lossy().chars().next().context("no drive letter")?.to_ascii_uppercase();
            let file = cow::clean(&file);
            drive::enable_compact(&file, letter, !no_auto_mount)?;
            c.disk_file = Some(file);
            call::<Value>(&Request::SetConfig { config: c })?;
            println!("Done. wtm can now compact the disk file of {letter}: without admin rights");
        }
        Cmd::Drive(DriveCmd::DisableCompact) => {
            let mut c: Config = call(&Request::GetConfig)?;
            let letter = cow::volume_root(&c.root)?.to_string_lossy().chars().next().context("no drive letter")?.to_ascii_uppercase();
            drive::disable_compact(letter)?;
            c.disk_file = None;
            call::<Value>(&Request::SetConfig { config: c })?;
        }
        Cmd::Archive(ArchiveCmd::List) => {
            let s: Status = call(&Request::Status)?;
            if js { show(json!(s.trash)) } else {
                for t in &s.trash { println!("{:>4}  {:<24} {:>7} ago  {}", t.id, t.name, age(t.created), t.path.display()) }
            }
        }
        Cmd::Archive(ArchiveCmd::Restore { id, name }) => println!("{}", call::<Worktree>(&Request::Restore { id, name })?.path.display()),
        Cmd::Log { n } => {
            let v: Vec<LogEntry> = call(&Request::Logs { n })?;
            if js { show(json!(v)) } else { v.iter().rev().for_each(|l| println!("{:>7}  {:<14} {}", age(l.time), l.action, l.detail)) }
        }
        Cmd::Config { key, value } => {
            let c: Config = call(&Request::GetConfig)?;
            let mut v = json!(c);
            match (key, value) {
                (None, _) => show(v),
                (Some(k), None) => println!("{}", v.get(&k).with_context(|| format!("no setting '{k}'"))?),
                (Some(k), Some(x)) => {
                    v.get(&k).with_context(|| format!("no setting '{k}'"))?;
                    v[&k] = serde_json::from_str(&x).unwrap_or(Value::String(x));
                    call::<Value>(&Request::SetConfig { config: serde_json::from_value(v).context("that value doesn't fit this setting")? })?;
                }
            }
        }
        Cmd::Update { check } => {
            use wtm_core::update;
            let latest = update::check()?;
            if js && (check || latest.is_none()) {
                show(json!({ "current": update::current(), "latest": latest }));
                return Ok(());
            }
            let Some(r) = latest else { println!("wtm {} is the newest", update::current()); return Ok(()) };
            if check {
                println!("wtm {} is available (this is {}): {}", r.version, update::current(), r.page);
                return Ok(());
            }
            update::install(&r)?;
            if js { show(json!({ "current": update::current(), "installed": r })) } else {
                println!("Updated to wtm {}. The daemon restarts once it is idle; start wtm-tray again to use its new version.", r.version);
            }
        }
        Cmd::Install { what } if what == "codex" => {
            let c: Config = call(&Request::GetConfig)?;
            for line in wtm_core::codex::install(&ipc::wtm_exe()?, &c.root)? { println!("{line}") }
        }
        Cmd::Uninstall { what } if what == "codex" => {
            for line in wtm_core::codex::uninstall()? { println!("{line}") }
        }
        Cmd::Install { .. } => {
            hooks::install(&ipc::wtm_exe()?)?;
            println!("Installed in {}", hooks::settings_path().display());
        }
        Cmd::Uninstall { .. } => {
            hooks::uninstall()?;
            println!("Removed from {}", hooks::settings_path().display());
        }
        Cmd::Hook { agent, event } => {
            if agent != "claude" { bail!("unknown agent '{agent}'") }
            let mut s = String::new();
            std::io::stdin().read_to_string(&mut s)?;
            if let Some(out) = hooks::handle(&event, &s)? { println!("{out}") }
        }
        Cmd::Daemon { action: Some(_) } => {
            if ipc::call_running::<Value>(&Request::Ping).is_err() { println!("The daemon isn't running"); return Ok(()) }
            call::<Value>(&Request::Stop)?;
        }
        Cmd::Daemon { action: None } => ipc::serve(std::sync::Arc::new(Engine::open()?))?,
        Cmd::Elevated { result, what } => {
            let r = match what {
                Elevated::Create { file, size_gb, letter, user, fixed } => drive::create_elevated(&DriveSpec { file, size_gb, letter, fixed }, &user).map(|b| json!(b)),
                Elevated::AllowCompact { file, letter, user, at_boot } => compact::install_elevated(&file, letter, at_boot, &user).map(|_| json!(null)),
                Elevated::ForbidCompact { letter } => compact::uninstall_elevated(letter).map(|_| json!(null)),
                Elevated::Compact { file, letter, at_boot } => compact::compact_elevated(&file, letter, at_boot).map(|c| json!(c)),
                Elevated::Resize { file, letter, size_gb } => drive::resize_elevated(&file, letter, size_gb).map(|_| json!(null)),
                Elevated::Remove { file, letter, long_paths } => drive::remove_elevated(&file, letter, long_paths).map(|_| json!(null)),
            };
            let v = match r { Ok(v) => json!({ "ok": v }), Err(e) => json!({ "error": format!("{e:#}") }) };
            std::fs::write(result, v.to_string())?;
        }
    }
    Ok(())
}

fn print_inspection(i: &Inspection) {
    for c in &i.checks {
        println!("{} {:<17} {}", match c.level { Level::Ok => "ok     ", Level::Warning => "warning", Level::Blocker => "BLOCKER" }, c.name, c.detail);
    }
    if !i.long_lived.is_empty() {
        println!("        Long-lived branches that could get their own base checkout: {}", i.long_lived.join(", "));
    }
}

fn behind(g: &Golden) -> String {
    let b = match g.behind {
        Some(0) => "up to date".into(),
        Some(n) => format!("{n} commit{} behind", if n > 1 { "s" } else { "" }),
        None => String::new(),
    };
    match g.spares {
        Some(n) if n > 0 => format!("{b}, {n} ready-made worktree{}", if n > 1 { "s" } else { "" }),
        _ => b,
    }
}

/// One line: whether the worktree can go, and its PR.
fn health(h: &wtm_core::health::Health) -> String {
    let pr = h.pr.as_ref().map(|p| format!("PR #{} {} ({}); ", p.number, p.state, p.url)).unwrap_or_default();
    match () {
        _ if h.checked.is_none() && h.blockers.is_empty() => format!("{pr}not checked yet"),
        _ if h.blockers.is_empty() => format!("{pr}safe to remove{}", if h.merged { ", merged" } else { "" }),
        _ => format!("{pr}in use: {}", h.blockers.join("; ")),
    }
}

fn print_status(s: &Status) {
    if let Some(e) = &s.error { println!("! {e}") }
    for a in &s.alerts { println!("! {a}") }
    println!("Worktrees use {}; {} of {} free on the drive", gb(s.exclusive), gb(s.free), gb(s.total));
    if let Some(b) = &s.breakdown {
        let used = s.total.saturating_sub(s.free);
        let mut parts = vec![("NuGet cache", b.packages), ("main checkouts", b.checkouts), ("git data", b.git), ("base checkouts", b.bases)];
        if let Some(m) = b.metadata { parts.push(("file system metadata", m)) }
        parts.push(("other", b.other(used, s.exclusive)));
        println!("The rest: {}  (measured {} ago)", parts.iter().map(|(n, v)| format!("{n} {}", gb(*v))).collect::<Vec<_>>().join(", "), age(b.measured));
        for c in b.caches.iter().filter(|c| !c.on_drive) {
            println!("! The NuGet cache {} is not on the Dev Drive, so builds copy package files in full; run: wtm packages move", c.folder.display());
        }
    }
    for r in &s.repos {
        println!("\n{}  {}", r.repo.name, r.repo.path.display());
        println!("  {} of {} used{}", gb(r.exclusive), r.quota.map_or("no quota".into(), |q| format!("the {} quota", gb(q))), r.fits.map(|n| format!("; about {n} more fit")).unwrap_or_default());
        for g in &r.goldens {
            println!("  base {:<20} {} {}", g.branch, &g.commit[..10], if g.state == "ready" { behind(g) } else { g.state.clone() });
            if let Some(n) = &g.note { println!("       its build failed, so worktrees start with incomplete build output: {}", n.lines().next().unwrap_or_default()) }
        }
        for w in &r.worktrees {
            println!("  {:<24} {:>10} own {:>10} shared  {:<7} active {:>6}  {}{}", w.name,
                w.exclusive.map_or("?".into(), gb), w.shared.map_or("?".into(), gb), w.creator, age(w.last_activity), w.state, if w.pinned { ", pinned" } else { "" });
            if let Some(h) = &w.health {
                println!("  {:<24} {}", "", health(h));
            }
        }
        for x in &r.strays {
            println!("  not made by wtm: {}  {} {}{}  (wtm remove-stray to delete)", x.path.display(), x.branch.as_deref().unwrap_or("detached"),
                x.exclusive.map_or("size not measured yet".into(), gb), if x.dirty == Some(true) { ", has changes" } else { "" });
        }
    }
}
