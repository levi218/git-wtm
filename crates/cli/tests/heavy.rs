//! The two big ones. Run one at a time: cargo test -p wtm --test heavy -- --ignored --test-threads=1 --nocapture
mod common;
use common::*;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

fn secs<T>(f: impl FnOnce() -> T) -> (f64, T) {
    let t = Instant::now();
    let r = f();
    (t.elapsed().as_secs_f64(), r)
}

/// `n` projects, each using the one at half its number. No Deterministic/PathMap, no
/// Directory.Build files: wtm has to work on a repo as it is.
fn dotnet_solution(dir: &Path, n: usize) {
    let kind = "{FAE04EC0-301F-11D3-BF4B-00C04F79EFBC}";
    let (mut sln, mut cfg) = ("Microsoft Visual Studio Solution File, Format Version 12.00\n".to_string(), String::new());
    for i in 0..n {
        let p = format!("Proj{i:02}");
        let r = if i == 0 { String::new() } else { format!("<ItemGroup><ProjectReference Include=\"../Proj{0:02}/Proj{0:02}.csproj\"/></ItemGroup>", i / 2) };
        write(dir.join(format!("src/{p}/{p}.csproj")), format!("<Project Sdk=\"Microsoft.NET.Sdk\"><PropertyGroup><TargetFramework>net9.0</TargetFramework></PropertyGroup>{r}</Project>\n"));
        for f in 0..20 {
            let m: String = (0..40).map(|m| format!("  public int M{m}(int x) => x * {};\n", m + i)).collect();
            write(dir.join(format!("src/{p}/C{f}.cs")), format!("namespace {p};\npublic class C{f} {{\n{m}}}\n"));
        }
        let u = format!("{{{:08X}-0000-0000-0000-000000000000}}", i + 1);
        sln += &format!("Project(\"{kind}\") = \"{p}\", \"src\\{p}\\{p}.csproj\", \"{u}\"\nEndProject\n");
        cfg += &format!("\t\t{u}.Debug|Any CPU.ActiveCfg = Debug|Any CPU\n\t\t{u}.Debug|Any CPU.Build.0 = Debug|Any CPU\n");
    }
    sln += &format!("Global\n\tGlobalSection(SolutionConfigurationPlatforms) = preSolution\n\t\tDebug|Any CPU = Debug|Any CPU\n\tEndGlobalSection\n\tGlobalSection(ProjectConfigurationPlatforms) = postSolution\n{cfg}\tEndGlobalSection\nEndGlobal\n");
    write(dir.join("App.sln"), sln);
    write(dir.join(".gitignore"), "bin/\nobj/\n");
    git(dir, &["init", "-q", "-b", "main"]);
    git(dir, &["add", "-A"]);
    git(dir, &["commit", "-qm", "first"]);
}

/// Build as a user would, and count the projects that were compiled.
fn build(dir: &Path) -> usize {
    let o = Command::new("dotnet").args(["build", "App.sln", "-v:detailed", "-nr:false", "-p:UseSharedCompilation=false"]).current_dir(dir).output().unwrap();
    let s = String::from_utf8_lossy(&o.stdout);
    assert!(o.status.success(), "{}", &s[s.len().saturating_sub(3000)..]);
    let (done, skipped) = (s.matches("Building target \"CoreCompile\"").count(), s.matches("Skipping target \"CoreCompile\"").count());
    assert_eq!(done + skipped, 24, "every project was looked at");
    done
}

#[test]
#[ignore = "needs the .NET SDK; about 4 minutes"]
fn dotnet_worktrees_start_built() {
    let e = Env::bare("dotnet", 500 * MB);
    dotnet_solution(&e.repo, 24);
    e.ok(&["enroll"]);
    // As the wizard does it: no build commands, only the output the checkout already has.
    assert_eq!(build(&e.repo), 24);
    let (seed, _) = secs(|| e.ok(&["golden", "add", "app"]));
    let (create, w) = secs(|| e.create(&["plain"]));
    assert!(w.join("src/Proj05/bin/Debug/net9.0/Proj05.dll").exists());
    let (first, n) = secs(|| build(&w));
    let (again, m) = secs(|| build(&w));
    let own = e.json(&["status", "--measure"])["repos"][0]["worktrees"][0]["exclusive"].as_f64().unwrap() / MB as f64;
    println!("DOTNET without build commands: golden {seed:.1} s, create {create:.1} s, first build {first:.1} s with {n} of 24 compiled, next {again:.1} s with {m}; the worktree owns {own:.1} MB");
    assert_eq!(m, 0);
    e.ok(&["remove", "plain"]);
    e.ok(&["golden", "remove", "app", "main"]);
    wtm_core::cow::remove_tree(&e.repo).unwrap();

    // With the solution named in the settings.
    let mut e = Env::bare("dotnet2", 500 * MB);
    dotnet_solution(&e.repo, 24);
    e.ok(&["enroll"]);
    let r = e.json(&["repo", "list"])[0]["repo"].clone();
    let mut set = r["settings"].clone();
    set["build"] = serde_json::json!(wtm_core::inspect::build_lines("App.sln"));
    std::env::set_var("WTM_HOME", &e.home);
    wtm_core::ipc::call::<serde_json::Value>(&serde_json::from_value(serde_json::json!({ "cmd": "repo_settings", "repo": r["id"], "settings": set })).unwrap()).unwrap();
    e.cwd = None;
    let (full, _) = secs(|| e.ok(&["golden", "add", "app"]));
    let (create, w) = secs(|| e.create(&["one", "--branch", "one"]));
    assert_eq!(git(&w, &["status", "--porcelain"]), "");
    let (noop, n) = secs(|| build(&w));
    assert_eq!(n, 0, "nothing changed, so nothing compiles");
    println!("DOTNET full build {full:.1} s, create {create:.1} s, first build in the worktree {noop:.1} s, 0 of 24 projects compiled");

    let own = e.json(&["status", "--measure"])["repos"][0]["worktrees"][0].clone();
    println!("DOTNET the built worktree owns {:.1} MB and shares {:.1} MB", own["exclusive"].as_f64().unwrap() / MB as f64, own["shared"].as_f64().unwrap() / MB as f64);

    // A body change compiles that project; its users only see an unchanged reference assembly.
    let f = w.join("src/Proj23/C0.cs");
    write(f.clone(), std::fs::read_to_string(&f).unwrap().replace("x * 23", "x * 99"));
    assert_eq!(build(&w), 1);
    write(w.join("src/Proj20/New.cs"), "namespace Proj20; public class New {}\n");
    assert_eq!(build(&w), 1, "a new file is noticed");
    write(w.join("src/Proj11/Bad.cs"), "this is not C#\n");
    let o = Command::new("dotnet").args(["build", "App.sln", "-nr:false", "-p:UseSharedCompilation=false"]).current_dir(&w).output().unwrap();
    assert!(!o.status.success(), "a compile error still fails the build");

    // A worktree on a branch that differs from the golden compiles that difference.
    git(&e.repo, &["checkout", "-q", "-b", "topic"]);
    let f = e.repo.join("src/Proj22/C1.cs");
    write(f.clone(), std::fs::read_to_string(&f).unwrap().replace("x * 22", "x * 77"));
    git(&e.repo, &["commit", "-qam", "topic"]);
    git(&e.repo, &["checkout", "-q", "main"]);
    let w2 = e.create(&["two", "--branch", "topic"]);
    // The SDK stamps the commit hash into every assembly, so another commit compiles everything,
    // in any checkout. wtm must not hide that: the new hash has to be in the output.
    assert_eq!(build(&w2), 24);
    let dll = std::fs::read(w2.join("src/Proj05/bin/Debug/net9.0/Proj05.dll")).unwrap();
    let hash = git(&w2, &["rev-parse", "HEAD"]);
    assert!(dll.windows(40).any(|x| x == hash.as_bytes()));
    assert_eq!(git(&w2, &["status", "--porcelain"]), "");

    // Refreshing the golden is incremental too.
    git(&e.repo, &["merge", "-q", "topic"]);
    let (refresh, _) = secs(|| e.ok(&["golden", "refresh", "app"]));
    let w3 = e.create(&["three"]);
    assert_eq!(build(&w3), 0);
    println!("DOTNET golden refresh after one changed project {refresh:.1} s");
    for n in ["one", "two", "three"] {
        e.ok(&["remove", n]);
    }

    // With the stamp turned off, by environment variable and not by a file in the repo, only the
    // difference compiles.
    e.stop();
    std::env::set_var("IncludeSourceRevisionInInformationalVersion", "false");
    let change = |x: &str| {
        let f = e.repo.join("src/Proj23/C2.cs");
        write(f.clone(), std::fs::read_to_string(&f).unwrap() + x);
        git(&e.repo, &["commit", "-qam", "change"]);
    };
    change("// a\n");
    e.ok(&["golden", "refresh", "app"]);
    git(&e.repo, &["checkout", "-q", "-b", "later"]);
    change("public class Later {}\n");
    git(&e.repo, &["checkout", "-q", "main"]);
    let w4 = e.create(&["four", "--branch", "later"]);
    assert_eq!(build(&w4), 1);
    e.check_consistent();
}

#[test]
#[ignore = "writes up to 1.5 GB; about 5 minutes"]
fn ten_worktrees_of_a_large_repo() {
    // The budget is checked again before each worktree. If cloning made full copies, the test would
    // stop at the cap instead of filling the disk.
    let e = Env::bare("scale", 1800 * MB);
    let pay = e.dir.join("payload");
    for i in 0..60 {
        write(pay.join(format!("out{i}.bin")), noise(8 << 20, i + 1));
    }
    std::fs::create_dir_all(&e.repo).unwrap();
    git(&e.repo, &["init", "-q", "-b", "main"]);
    for i in 0..20_000u64 {
        write(e.repo.join(format!("src/a{}/b{}/f{i}.cs", i % 20, i % 400)), format!("// file {i}\n").repeat(400));
    }
    write(e.repo.join(".gitignore"), "bin/\n");
    write(e.repo.join(".wtm.toml"), format!("build = ['robocopy \"{}\" bin /MT:4 /NFL /NDL /NJH /NJS & if errorlevel 8 (exit 1) else (exit 0)']\n", pay.display()));
    git(&e.repo, &["add", "-A"]);
    git(&e.repo, &["commit", "-qm", "first"]);
    e.ok(&["enroll"]);
    let (gold, _) = secs(|| e.ok(&["golden", "add", "app"]));
    println!("SCALE golden (20,000 files, 600 MB) {gold:.1} s");

    let settle = || {
        std::thread::sleep(Duration::from_secs(45));
        wtm_core::cow::volume_space(&e.root).unwrap().0 as i64
    };
    let free = settle();
    let mut times = vec![];
    for i in 0..10 {
        guard(700 * MB);
        let (t, w) = secs(|| e.create(&[&format!("w{i}"), "--branch", &format!("w{i}")]));
        times.push(t);
        write(w.join("bin/changed.bin"), noise(5 << 20, 1000 + i));
    }
    println!("SCALE create: {}", times.iter().map(|t| format!("{t:.1}")).collect::<Vec<_>>().join(" "));
    let used = (free - settle()) / MB as i64;
    let (m, s) = secs(|| e.json(&["status", "--measure"]));
    let own = s["exclusive"].as_u64().unwrap() / MB;
    println!("SCALE 10 worktrees use {used} MB on the volume; wtm counts {own} MB of their own (50 MB of it written by the test); measuring took {m:.1} s");
    // ReFS can't share a partly filled last cluster, so each file costs up to 4 KB per worktree.
    let floor = 10 * (20_000 * 4096 / MB as i64 + 5);
    println!("SCALE that is {floor} MB for file tails and test changes, plus directory data; full copies would be about 6300 MB");
    assert!((used as f64) < floor as f64 * 1.7 && (own as i64) < floor + 30, "more than file tails was copied");

    let status = |d: &Path| (0..5).map(|_| secs(|| git(d, &["status", "--porcelain"])).0).fold(f64::MAX, f64::min);
    let w = PathBuf::from(e.worktrees()[3]["path"].as_str().unwrap());
    let (a, b) = (status(&e.repo), status(&w));
    println!("SCALE git status: main checkout {:.0} ms, worktree {:.0} ms", a * 1000.0, b * 1000.0);
    assert!(b < a * 1.5 + 0.1);
    let (g, _) = secs(|| e.ok(&["gc", "--dry-run"]));
    println!("SCALE gc dry run {g:.1} s");
    let (r, _) = secs(|| (0..10).for_each(|i| { e.ok(&["remove", &format!("w{i}")]); }));
    println!("SCALE remove: {:.1} s each", r / 10.0);
    e.check_consistent();
}
