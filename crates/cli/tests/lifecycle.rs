mod common;
use common::*;
use serde_json::json;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

fn s(p: &Path) -> &str {
    p.to_str().unwrap()
}

#[test]
fn create_and_remove() {
    let e = Env::new("basic");
    let w = e.create(&["one", "--branch", "feat/one"]);
    assert!(w.join("bin/out.bin").exists(), "build output is cloned");
    assert_eq!(git(&w, &["status", "--porcelain"]), "");
    assert_eq!(git(&w, &["branch", "--show-current"]), "feat/one");
    let golden = e.json(&["status"])["repos"][0]["goldens"][0]["path"].as_str().unwrap().to_string();
    let t = |p: PathBuf| std::fs::metadata(p).unwrap().modified().unwrap();
    assert_eq!(t(w.join("src/m0/f0.txt")), t(PathBuf::from(golden).join("src/m0/f0.txt")), "timestamps are kept");
    assert!(e.err(&["create", "one"]).contains("already exists"));
    assert!(e.err(&["create", "two", "--branch", "feat/one"]).contains("already checked out"));
    assert!(e.err(&["create", "bad", "--base", "nope"]).contains("no commit called"));
    assert!(e.err(&["create", "nul"]).contains("reserved"));
    e.check_consistent();
    e.ok(&["remove", "one"]);
    assert!(!w.exists());
    assert!(!git(&e.repo, &["branch"]).contains("feat/one"), "an empty branch wtm made goes too");
    assert_eq!(e.json(&["trash", "list"]), json!([]), "nothing to archive");
    e.check_consistent();
}

#[test]
fn names_cannot_escape_the_folder() {
    let e = Env::new("names");
    let w = e.create(&["../../evil"]);
    assert!(w.starts_with(e.repo_dir().join("wt")), "{}", w.display());
    e.check_consistent();
}

#[test]
fn removing_a_changed_worktree_can_be_undone() {
    let e = Env::new("archive");
    let w = e.create(&["work", "--branch", "topic"]);
    write(w.join("src/m0/f0.txt"), "changed\r\nline");
    write(w.join("staged.txt"), "staged");
    git(&w, &["add", "staged.txt"]);
    std::fs::remove_file(w.join("src/m1/f1.txt")).unwrap();
    let bin = noise(5000, 7);
    write(w.join("new folder/żółć – 文件.bin"), &bin);
    write(w.join("seed.bin"), noise(3000, 9));
    e.ok(&["remove", "work"]);
    assert!(!w.exists());
    let t = e.json(&["trash", "list"]);
    e.ok(&["trash", "restore", &t[0]["id"].to_string()]);
    assert_eq!(std::fs::read(w.join("src/m0/f0.txt")).unwrap(), b"changed\r\nline");
    assert_eq!(std::fs::read(w.join("staged.txt")).unwrap(), b"staged");
    assert!(!w.join("src/m1/f1.txt").exists());
    assert_eq!(std::fs::read(w.join("new folder/żółć – 文件.bin")).unwrap(), bin);
    assert_eq!(std::fs::read(w.join("seed.bin")).unwrap(), noise(3000, 9));
    assert_eq!(git(&w, &["branch", "--show-current"]), "topic");
    assert_eq!(e.json(&["trash", "list"]), json!([]));
    e.check_consistent();
}

#[test]
fn commits_survive_removal() {
    let e = Env::new("commits");
    // On a branch: the branch stays.
    let w = e.create(&["a", "--branch", "topic"]);
    write(w.join("a.txt"), "a");
    git(&w, &["add", "."]);
    git(&w, &["commit", "-qm", "a"]);
    let a = git(&w, &["rev-parse", "HEAD"]);
    e.ok(&["remove", "a"]);
    assert_eq!(git(&e.repo, &["rev-parse", "topic"]), a);
    // On no branch: the commit is kept through the trash.
    let w = e.create(&["b"]);
    write(w.join("b.txt"), "b");
    git(&w, &["add", "."]);
    git(&w, &["commit", "-qm", "b"]);
    let b = git(&w, &["rev-parse", "HEAD"]);
    e.ok(&["remove", "b"]);
    git(&e.repo, &["reflog", "expire", "--expire=now", "--all"]);
    git(&e.repo, &["gc", "-q", "--prune=now"]);
    assert_eq!(git(&e.repo, &["cat-file", "-t", &b]), "commit");
    let id = e.json(&["trash", "list"])[0]["id"].to_string();
    e.ok(&["trash", "restore", &id]);
    assert_eq!(git(&w, &["rev-parse", "HEAD"]), b);
}

#[test]
fn excluded_folders_keep_their_tracked_files() {
    let e = Env::bare("exclude", 400 * MB);
    small_repo(&e.repo, 1);
    write(e.repo.join(".idea/shared.xml"), "<x/>");
    git(&e.repo, &["add", "-f", "."]);
    git(&e.repo, &["commit", "-qm", "idea"]);
    e.ok(&["enroll"]);
    e.ok(&["golden", "add", "app"]);
    let w = e.create(&["x"]);
    assert_eq!(git(&w, &["status", "--porcelain"]), "");
    assert!(w.join(".idea/shared.xml").exists());
}

#[test]
fn the_closest_golden_is_used() {
    let e = Env::bare("goldens", 600 * MB);
    small_repo(&e.repo, 4);
    git(&e.repo, &["checkout", "-q", "-b", "release/1.0"]);
    for i in 0..60 {
        write(e.repo.join(format!("src/m{}/f{i}.txt", i % 6)), format!("release {i}\n").repeat(200));
    }
    write(e.repo.join("seed.bin"), noise(4 << 20, 77));
    git(&e.repo, &["commit", "-qam", "release"]);
    git(&e.repo, &["checkout", "-q", "main"]);
    e.ok(&["enroll"]);
    e.ok(&["golden", "add", "app"]);
    e.ok(&["golden", "add", "app", "release/1.0"]);
    let w = e.create(&["fix", "--base", "release/1.0", "--branch", "fix"]);
    assert!(std::fs::read_to_string(w.join("src/m0/f0.txt")).unwrap().starts_with("release"));
    assert_eq!(std::fs::read(w.join("bin/out.bin")).unwrap(), noise(4 << 20, 77), "release build output");
    let s = e.json(&["status", "--measure"]);
    assert!(s["repos"][0]["worktrees"][0]["exclusive"].as_u64().unwrap() < MB, "a release worktree costs no more than one on main");
    e.check_consistent();
}

#[test]
fn golden_refresh_leaves_open_worktrees_alone() {
    let e = Env::new("refresh");
    let w = e.create(&["old", "--branch", "old"]);
    write(w.join("mine.txt"), "mine");
    let g0 = e.json(&["status"])["repos"][0]["goldens"][0].clone();
    write(e.repo.join("src/m0/f0.txt"), "v2");
    git(&e.repo, &["commit", "-qam", "v2"]);
    e.ok(&["golden", "refresh", "app"]);
    let g1 = e.json(&["status"])["repos"][0]["goldens"][0].clone();
    assert_ne!(g0["commit"], g1["commit"]);
    assert!(!Path::new(g0["path"].as_str().unwrap()).exists(), "the old golden is gone");
    assert_eq!(std::fs::read(w.join("bin/out.bin")).unwrap(), noise(4 << 20, 42));
    assert_eq!(git(&w, &["status", "--porcelain"]), "?? mine.txt");
    let n = e.create(&["new"]);
    assert_eq!(std::fs::read(n.join("src/m0/f0.txt")).unwrap(), b"v2");
    e.check_consistent();
}

#[test]
fn a_golden_takes_over_the_checkouts_build_output() {
    let mut e = Env::bare("seed", 300 * MB);
    small_repo(&e.repo, 2);
    git(&e.repo, &["rm", "-q", ".wtm.toml"]); // no build commands
    write(e.repo.join(".gitignore"), "bin/\n.vs/\n.env\n/trees/\n");
    git(&e.repo, &["add", "-A"]);
    git(&e.repo, &["commit", "-qm", "no build"]);
    git(&e.repo, &["worktree", "add", "-q", "-b", "other", "trees/other"]);
    write(e.repo.join("bin/out.bin"), noise(3 << 20, 5));
    write(e.repo.join(".env"), "KEY=1");
    write(e.repo.join("untracked.txt"), "mine");
    write(e.repo.join("src/m0/f0.txt"), "not committed");
    write(e.repo.join("src/m1/f1.txt"), "hidden edit");
    git(&e.repo, &["update-index", "--skip-worktree", "src/m1/f1.txt"]);
    std::fs::remove_file(e.repo.join("src/m2/f2.txt")).unwrap();
    let time = |p: PathBuf| p.metadata().unwrap().modified().unwrap();

    e.ok(&["enroll"]);
    e.ok(&["golden", "add", "app"]);
    let w = e.create(&["w"]);
    assert_eq!(std::fs::read(w.join("bin/out.bin")).unwrap(), noise(3 << 20, 5));
    assert_eq!(std::fs::read_to_string(w.join(".env")).unwrap(), "KEY=1");
    assert_eq!(std::fs::read_to_string(w.join("src/m0/f0.txt")).unwrap(), "file 0\n".repeat(200));
    assert_eq!(std::fs::read_to_string(w.join("src/m1/f1.txt")).unwrap(), "file 1\n".repeat(200));
    assert!(w.join("src/m2/f2.txt").exists() && !w.join("untracked.txt").exists() && !w.join("trees/other").exists());
    assert_eq!(git(&w, &["status", "--porcelain"]), "");
    // Same times as in the checkout, for sources and output: an incremental build sees nothing new.
    for f in ["src/m3/f3.txt", "bin/out.bin"] {
        assert_eq!(time(w.join(f)), time(e.repo.join(f)), "{f}");
    }
    assert_eq!(std::fs::read_to_string(e.repo.join("src/m0/f0.txt")).unwrap(), "not committed", "the checkout is left alone");
    assert!(e.repo.join("trees/other/seed.bin").exists());
    git(&e.repo, &["worktree", "remove", "trees/other"]);

    // Newer output in the checkout gets into the golden on a refresh, also at the same commit.
    write(e.repo.join("bin/out.bin"), "newer");
    e.ok(&["golden", "refresh", "app"]);
    assert_eq!(std::fs::read_to_string(e.create(&["w2"]).join("bin/out.bin")).unwrap(), "newer");
    e.check_consistent();

    // A crash halfway leaves nothing behind.
    for step in ["registered", "git-moved"] {
        e.stop();
        e.fail = Some(step.into());
        e.err(&["golden", "refresh", "app"]);
        e.fail = None;
        e.check_consistent();
        e.create(&[step]);
    }
}

#[test]
fn a_failed_build_is_only_noted() {
    let e = Env::new("badbuild");
    write(e.repo.join("build.cmd"), "@echo broken on purpose\r\n@exit /b 3\r\n");
    git(&e.repo, &["commit", "-qam", "break"]);
    let out = e.ok(&["golden", "refresh", "app"]);
    assert!(out.contains("broken on purpose"), "{out}");
    e.check_consistent();
    let w = e.create(&["still-works"]);
    assert!(w.join("bin/out.bin").exists(), "the output of the last good build is still there");
    assert_eq!(git(&w, &["rev-parse", "HEAD"]), git(&e.repo, &["rev-parse", "main"]));
}

#[test]
fn crash_at_every_step() {
    let mut e = Env::new("crash");
    e.create(&["bystander", "--branch", "bystander"]);
    for step in ["cloned", "registered", "git-moved"] {
        e.stop();
        e.fail = Some(step.into());
        e.err(&["create", "victim", "--branch", "victim"]);
        e.fail = None;
        assert_eq!(e.names(), ["bystander"], "after a crash at {step}");
        e.check_consistent();
        assert!(!git(&e.repo, &["branch"]).contains("victim"), "{step}");
        e.create(&["victim", "--branch", "victim"]);
        e.ok(&["remove", "victim"]);
    }
    for step in ["archived", "staged", "marked-removed"] {
        let w = e.create(&["victim", "--branch", "victim"]);
        write(w.join("precious.txt"), step);
        e.stop();
        e.fail = Some(step.into());
        e.err(&["remove", "victim"]);
        e.fail = None;
        e.check_consistent();
        if e.names().contains(&"victim".to_string()) {
            assert_eq!(std::fs::read_to_string(w.join("precious.txt")).unwrap(), step);
            e.ok(&["remove", "victim"]);
        }
        let t = e.json(&["trash", "list"]);
        assert_eq!(t.as_array().unwrap().len(), 1, "exactly one archive after {step}");
        e.ok(&["trash", "restore", &t[0]["id"].to_string()]);
        assert_eq!(std::fs::read_to_string(w.join("precious.txt")).unwrap(), step);
        std::fs::remove_file(w.join("precious.txt")).unwrap();
        e.ok(&["remove", "victim"]);
    }
    for (n, step) in ["cloned", "golden-build", "golden-swapped"].iter().enumerate() {
        write(e.repo.join("src/m0/f0.txt"), format!("crash {n}"));
        git(&e.repo, &["commit", "-qam", "next"]);
        e.stop();
        e.fail = Some(step.to_string());
        e.err(&["golden", "refresh", "app"]);
        e.fail = None;
        e.check_consistent();
        e.ok(&["golden", "refresh", "app"]);
        e.check_consistent();
    }
    assert_eq!(e.names(), ["bystander"]);
}

#[test]
fn gc_rules() {
    let e = Env::new("gc");
    e.create(&["idle"]);
    e.create(&["pinned"]);
    e.ok(&["pin", "pinned"]);
    let dirty = e.create(&["dirty"]);
    write(dirty.join("wip.txt"), "wip");
    let held = e.create(&["held"]);
    let mut p = Command::new("ping").args(["-n", "300", "127.0.0.1"]).current_dir(&held).stdout(Stdio::null()).spawn().unwrap();
    e.ok(&["gc"]);
    assert_eq!(e.names().len(), 4, "nothing is old yet");
    e.hours_later(49.0);
    let fresh = e.create(&["fresh"]);
    assert!(e.ok(&["gc", "--dry-run"]).contains("app/idle: idle for 49 h"));
    assert_eq!(e.names().len(), 5, "a dry run removes nothing");
    e.ok(&["gc"]);
    assert_eq!(e.names(), ["fresh", "held", "pinned"]);
    assert!(fresh.exists());
    let t = e.json(&["trash", "list"]);
    assert_eq!((t.as_array().unwrap().len(), &t[0]["name"]), (1, &json!("dirty")), "only the changed one is archived");
    assert!(p.try_wait().unwrap().is_none(), "GC never stops a process");
    let _ = p.kill();
    let _ = p.wait();
    e.hours_later(49.0 + 15.0 * 24.0);
    e.ok(&["gc"]);
    assert_eq!(e.names(), ["pinned"]);
    assert_eq!(e.json(&["trash", "list"]), json!([]), "the trash empties after its retention");
    e.check_consistent();
}

#[test]
fn recent_file_writes_count_as_activity() {
    let e = Env::new("activity");
    let w = e.create(&["busy"]);
    e.hours_later(47.0);
    let f = w.join("src/m0/f0.txt");
    write(f.clone(), "agent was here");
    let t = std::time::SystemTime::now() + Duration::from_secs(47 * 3600);
    std::fs::File::options().write(true).open(f).unwrap().set_modified(t).unwrap();
    e.hours_later(60.0);
    e.ok(&["gc"]);
    assert_eq!(e.names(), ["busy"]);
    e.hours_later(47.0 + 49.0);
    e.ok(&["gc"]);
    assert!(e.names().is_empty());
}

#[test]
fn quota_evicts_the_least_recently_used() {
    let e = Env::new("quota");
    for (n, h) in [("a", 0.0), ("b", 1.0), ("c", 2.0), ("d", 3.0)] {
        e.hours_later(h);
        let w = e.create(&[n]);
        let f = w.join("bin/own.bin");
        write(f.clone(), noise(10 << 20, n.as_bytes()[0] as u64));
        let t = std::time::SystemTime::now() + Duration::from_secs((h * 3600.0) as u64);
        std::fs::File::options().write(true).open(f).unwrap().set_modified(t).unwrap();
    }
    e.ok(&["pin", "a"]);
    e.ok(&["repo", "quota", "app", "0.035"]); // 35.8 MB: room for three with their file tails
    e.hours_later(4.0);
    assert!(e.ok(&["gc", "--dry-run"]).contains("over its 0.035 GB worktree space limit"));
    e.ok(&["gc"]);
    assert_eq!(e.names(), ["a", "c", "d"], "a is older but pinned, so b goes");
    assert!(e.err(&["repo", "quota", "app", "0"]).contains("more than 0"));
    e.ok(&["repo", "quota", "app", "0.001"]);
    let out = e.ok(&["gc"]);
    assert_eq!(e.names(), ["a"]);
    assert!(out.contains("pinned or in use"), "{out}");
}

#[test]
fn low_priority_repos_go_first() {
    let e = Env::bare("priority", 500 * MB);
    for (n, p) in [("app", 5), ("lib", 1)] {
        let r = e.dir.join(n);
        small_repo(&r, 2);
        write(r.join("name.txt"), n);
        write(r.join(".wtm.toml"), "build = ['.\\build.cmd']\n");
        git(&r, &["add", "."]);
        git(&r, &["commit", "-qm", n]);
        git(&r, &["remote", "add", "origin", &format!("https://example.invalid/{n}.git")]);
        e.ok(&["enroll", s(&r)]);
        e.ok(&["golden", "add", n]);
        let id = e.json(&["repo", "list"]).as_array().unwrap().iter().find(|x| x["repo"]["name"] == n).unwrap()["repo"].clone();
        let mut set = id["settings"].clone();
        set["priority"] = json!(p);
        std::env::set_var("WTM_HOME", &e.home);
        wtm_core::ipc::call::<serde_json::Value>(&serde_json::from_value(json!({ "cmd": "repo_settings", "repo": id["id"], "settings": set })).unwrap()).unwrap();
        let w = e.create(&["w", "--repo", n]);
        write(w.join("bin/own.bin"), noise(10 << 20, p));
    }
    assert!(e.err(&["remove", "w", "--repo", "nope"]).contains("no"));
    e.hours_later(1.0);
    // Never enough room: every worktree is listed, the less important repo's first.
    let free = e.ok(&["config", "free_floor_gb"]);
    e.ok(&["config", "free_floor_gb", "100000"]);
    let plan = e.ok(&["gc", "--dry-run"]);
    assert!(plan.find("lib/w").unwrap() < plan.find("app/w").unwrap(), "{plan}");
    e.ok(&["config", "free_floor_gb", &free]);
    // One repo's quota leaves the other one alone.
    e.ok(&["repo", "quota", "app", "0.005"]);
    e.ok(&["gc"]);
    let left = e.worktrees();
    assert_eq!(left.len(), 1);
    assert!(left[0]["path"].as_str().unwrap().contains("lib-"), "{}", left[0]["path"]);
}

#[test]
fn merged_branches_are_removed_but_new_ones_are_not() {
    let e = Env::new("merged");
    e.create(&["new", "--branch", "new"]);
    let w = e.create(&["done", "--branch", "done"]);
    write(w.join("x.txt"), "x");
    git(&w, &["add", "."]);
    git(&w, &["commit", "-qm", "x"]);
    git(&e.repo, &["merge", "-q", "done"]);
    e.hours_later(1.0);
    e.ok(&["gc"]);
    assert_eq!(e.names(), ["new"]);
}

#[test]
fn outside_changes_are_reconciled() {
    let e = Env::new("outside");
    let w = e.create(&["gone", "--branch", "gone"]);
    wtm_core::cow::remove_tree(&w).unwrap();
    let orphan = e.repo_dir().join("wt").join("stranger");
    write(orphan.join("notes.txt"), "keep me");
    e.ok(&["gc"]);
    assert!(e.names().is_empty());
    assert!(orphan.exists(), "an orphan gets a grace period");
    e.hours_later(2.0);
    e.ok(&["gc"]);
    assert!(!orphan.exists());
    let t = e.json(&["trash", "list"]);
    assert_eq!(std::fs::read_to_string(Path::new(t[0]["path"].as_str().unwrap()).join("notes.txt")).unwrap(), "keep me");
    e.check_consistent();
}

#[test]
fn a_missing_drive_removes_nothing() {
    let e = Env::new("unmounted");
    let w = e.create(&["w"]);
    let marker = e.root.join(".wtm-root");
    let away = e.dir.join("marker");
    std::fs::rename(&marker, &away).unwrap();
    e.hours_later(1000.0);
    assert!(e.err(&["gc"]).contains("is the Dev Drive mounted"));
    assert!(e.err(&["create", "x"]).contains("is the Dev Drive mounted"));
    e.stop();
    assert_eq!(e.names(), ["w"], "also after a restart");
    std::fs::rename(&away, &marker).unwrap();
    assert!(w.exists());
    e.check_consistent();
}

#[test]
fn processes_holding_files_are_stopped() {
    let e = Env::new("locked");
    let w = e.create(&["l"]);
    let locked = w.join("bin/out.bin");
    // Works somewhere else, but keeps a file in the worktree open, like a compiler server.
    let ps = |f: &Path, d: &Path| Command::new("powershell").args(["-NoProfile", "-Command", &format!("$f=[IO.File]::Open('{}','Open','Read','Read'); Start-Sleep 300", f.display())])
        .current_dir(d).stdin(Stdio::null()).stdout(Stdio::null()).spawn().unwrap();
    let mut holder = ps(&locked, &e.dir);
    let mut other = ps(&e.repo.join("seed.bin"), &e.dir);
    let t = Instant::now();
    while std::fs::rename(&locked, w.join("bin/x")).and_then(|_| std::fs::rename(w.join("bin/x"), &locked)).is_ok() {
        assert!(t.elapsed() < Duration::from_secs(30));
        std::thread::sleep(Duration::from_millis(200));
    }
    let out = e.ok(&["remove", "l"]);
    assert!(out.contains("Stopped powershell.exe"), "{out}");
    assert!(!w.exists());
    assert!(holder.wait().is_ok());
    assert!(other.try_wait().unwrap().is_none(), "other processes are left alone");
    let _ = other.kill();
    let _ = other.wait();
    e.check_consistent();
}

#[test]
fn the_caller_is_never_stopped() {
    let e = Env::new("caller");
    let w = e.create(&["c"]);
    write(w.join("wip.txt"), "wip");
    // A shell standing in the worktree asks for its removal, as Claude does.
    let o = e.cmd(&[]).get_envs().fold(Command::new("cmd"), |mut c, (k, v)| { if let Some(v) = v { c.env(k, v); } c })
        .raw_arg(format!("/d /s /c \"\"{}\" remove c --repo app & echo survived\"", env!("CARGO_BIN_EXE_wtm"))).current_dir(&w).output().unwrap();
    assert!(String::from_utf8_lossy(&o.stdout).contains("survived"));
    assert!(String::from_utf8_lossy(&o.stderr).contains("in use"), "{}", String::from_utf8_lossy(&o.stderr));
    assert!(w.join("wip.txt").exists(), "a worktree that can't go stays whole");
    assert_eq!(e.json(&["trash", "list"]), json!([]), "and leaves no stray archive");
    e.ok(&["remove", "c"]);
    e.check_consistent();
}

#[test]
fn ten_at_once() {
    let e = Env::new("parallel");
    for _ in 0..3 {
        ten(&e);
    }
}
fn ten(e: &Env) {
    let t = Instant::now();
    std::thread::scope(|s| {
        for i in 0..10 {
            
            s.spawn(move || e.create(&[&format!("p{i}"), "--branch", &format!("p{i}")]));
        }
    });
    println!("10 parallel creates: {:.1} s", t.elapsed().as_secs_f64());
    assert_eq!(e.names().len(), 10);
    e.check_consistent();
    std::thread::scope(|s| {
        for i in 0..10 {
            
            s.spawn(move || e.ok(&["remove", &format!("p{i}")]));
        }
    });
    e.check_consistent();
    assert!(e.names().is_empty());
}

#[test]
fn paths_over_260_characters() {
    let e = Env::bare("long", 400 * MB);
    small_repo(&e.repo, 1);
    let deep = format!("{}/leaf.txt", ["a-rather-long-folder-name-here"; 8].join("/"));
    write(PathBuf::from(format!(r"\\?\{}", e.repo.join(deep.replace('/', "\\")).display())), "deep");
    git(&e.repo, &["add", "."]);
    git(&e.repo, &["commit", "-qm", "deep"]);
    e.ok(&["enroll"]);
    e.ok(&["golden", "add", "app"]);
    let w = e.create(&["deep"]);
    let f = PathBuf::from(format!(r"\\?\{}", w.join(deep.replace('/', "\\")).display()));
    assert!(f.as_os_str().len() > 264);
    assert_eq!(std::fs::read_to_string(&f).unwrap(), "deep");
    std::fs::write(&f, "edited").unwrap();
    e.ok(&["remove", "deep"]);
    assert!(!w.exists());
    let id = e.json(&["trash", "list"])[0]["id"].to_string();
    e.ok(&["trash", "restore", &id]);
    assert_eq!(std::fs::read_to_string(&f).unwrap(), "edited");
}

#[test]
fn removing_a_repo_keeps_the_checkout_and_the_work() {
    let e = Env::new("unenroll");
    let w = e.create(&["w"]);
    write(w.join("wip.txt"), "wip");
    let dir = e.repo_dir();
    e.ok(&["repo", "remove", "app"]);
    assert!(e.repo.join("src").exists() && !w.exists());
    assert_eq!(wtm_core::git::worktrees(&e.repo).unwrap().len(), 1);
    assert!(std::fs::read_dir(dir.join("trash")).unwrap().count() == 1);
}

#[test]
fn an_unclean_golden_is_never_cloned() {
    let e = Env::new("unclean");
    let golden = || PathBuf::from(e.json(&["status"])["repos"][0]["goldens"][0]["path"].as_str().unwrap());
    write(golden().join("stray.txt"), "oops");
    // The ready-made clone dates from before, so it is still clean and may be used.
    let w = e.create(&["early"]);
    assert!(!w.join("stray.txt").exists());
    e.ok(&["remove", "early"]);
    let msg = e.err(&["create", "x"]);
    assert!(msg.contains("stray.txt") && msg.contains("wtm base refresh"), "{msg}");
    e.check_consistent();
    let old = golden();
    e.ok(&["golden", "refresh", "app"]);
    assert_ne!(old, golden(), "rebuilt, although the commit is the same");
    assert!(!golden().join("stray.txt").exists());
    assert_eq!(git(&e.create(&["x"]), &["status", "--porcelain"]), "");
    // A build that leaves files git doesn't ignore.
    write(e.repo.join("build.cmd"), "@echo x> not-ignored.txt\r\n");
    git(&e.repo, &["commit", "-qam", "messy build"]);
    assert!(e.ok(&["golden", "refresh", "app"]).contains("not-ignored.txt"));
    assert!(!golden().join("not-ignored.txt").exists(), "it doesn't get into worktrees");
    e.check_consistent();
}

#[test]
fn line_endings_follow_the_repo_settings() {
    let e = Env::new("eol");
    write(e.repo.join(".gitattributes"), "src/m5/* eol=lf\n");
    git(&e.repo, &["add", "."]);
    git(&e.repo, &["commit", "-qm", "attributes"]);
    git(&e.repo, &["config", "core.autocrlf", "true"]);
    assert!(e.err(&["create", "x"]).contains("line-ending"));
    e.ok(&["golden", "refresh", "app"]);
    let w = e.create(&["x"]);
    assert!(std::fs::read_to_string(w.join("src/m0/f0.txt")).unwrap().contains("\r\n"));
    assert!(!std::fs::read_to_string(w.join("src/m5/f5.txt")).unwrap().contains('\r'));
    assert_eq!(git(&w, &["status", "--porcelain"]), "");
    // Also when git really reads every file.
    git(&w, &["rm", "-rq", "--cached", "src"]);
    git(&w, &["add", "src"]);
    assert_eq!(git(&w, &["status", "--porcelain"]), "");
}

#[test]
fn nothing_git_tracks_is_touched() {
    let e = Env::bare("untouched", 400 * MB);
    small_repo(&e.repo, 1);
    let state = || {
        let files: Vec<_> = git(&e.repo, &["ls-files"]).lines().map(|f| (f.to_string(), std::fs::read(e.repo.join(f)).unwrap())).collect();
        (files, git(&e.repo, &["status", "--porcelain"]), git(&e.repo, &["rev-parse", "HEAD"]), std::fs::read(e.repo.join(".git/info/exclude")).unwrap())
    };
    let before = state();
    e.ok(&["enroll"]);
    e.ok(&["golden", "add", "app"]);
    let w = e.create(&["x", "--branch", "x"]);
    assert_eq!(git(&w, &["status", "--porcelain", "--ignored"]), "!! bin/", "only the build output");
    git(&w, &["add", "."]);
    assert_eq!(git(&w, &["diff", "--cached", "--name-only"]), "");
    assert!(!git(&w, &["ls-files", "-v"]).lines().any(|l| l.starts_with('S') || l.starts_with('h')), "no skip-worktree or assume-unchanged");
    let golden = PathBuf::from(e.json(&["status"])["repos"][0]["goldens"][0]["path"].as_str().unwrap());
    assert_eq!(git(&golden, &["branch", "--show-current"]), "", "the golden has a detached HEAD");
    e.ok(&["remove", "x"]);
    // main can be checked out elsewhere although its golden exists.
    git(&e.repo, &["checkout", "-q", "--detach"]);
    e.create(&["on-main", "--branch", "main"]);
    e.ok(&["remove", "on-main"]);
    git(&e.repo, &["checkout", "-q", "main"]);
    assert!(before == state());
}

#[test]
fn git_is_found_off_the_daemons_path() {
    // A daemon started before git was on PATH, as at sign-in, still finds it.
    let e = Env::new("nopath");
    e.stop();
    let sys = std::env::var("SystemRoot").unwrap();
    let o = e.cmd(&["create", "np"]).env("PATH", format!(r"{sys}\System32;{sys}")).stdin(std::process::Stdio::null()).output().unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    assert!(e.names().contains(&"np".to_string()));
}

#[test]
fn worktrees_wtm_didnt_make_are_shown_and_can_be_deleted() {
    let e = Env::new("stray");
    let mine = e.create(&["mine"]);
    // What Claude Code does without wtm's hooks.
    let stray = e.repo.join(".claude").join("worktrees").join("plain");
    git(&e.repo, &["worktree", "add", "--quiet", "-b", "worktree-plain", s(&stray)]);
    let st = e.json(&["status"]);
    let strays = st["repos"][0]["strays"].as_array().unwrap().clone();
    assert_eq!(strays.len(), 1, "goldens and wtm's own worktrees aren't strays: {strays:?}");
    assert_eq!(PathBuf::from(strays[0]["path"].as_str().unwrap()), stray);
    assert_eq!(strays[0]["branch"], "worktree-plain");
    assert!(st["alerts"].as_array().unwrap().iter().any(|a| a.as_str().unwrap().contains("didn't make")), "{st}");
    assert!(e.err(&["remove-stray", s(&mine)]).contains("isn't a worktree that wtm didn't make"), "its own worktrees go through remove");

    write(stray.join("src/m0/f0.txt"), "changed");
    e.ok(&["remove-stray", s(&stray)]);
    assert!(!stray.exists());
    assert!(!git(&e.repo, &["worktree", "list"]).contains("plain"), "git forgot it");
    assert!(git(&e.repo, &["branch"]).contains("worktree-plain"), "a branch wtm didn't make stays");
    let t = e.json(&["trash", "list"]);
    assert_eq!(t.as_array().unwrap().len(), 1, "its changes are in the trash: {t}");
    assert!(std::fs::read_to_string(PathBuf::from(t[0]["path"].as_str().unwrap()).join("changes.patch")).unwrap().contains("changed"));
    assert_eq!(e.json(&["status"])["repos"][0]["strays"], json!([]));
    assert!(mine.exists());
    e.check_consistent();
}

#[test]
fn fetch_tells_how_far_behind_goldens_are() {
    let e = Env::new("fetch");
    let main = e.json(&["status"])["repos"][0]["repo"]["main_branch"].as_str().unwrap().to_string();
    assert!(e.err(&["fetch"]).contains("no remote"));
    let up = e.dir.join("upstream");
    git(&e.dir, &["clone", "--quiet", s(&e.repo), s(&up)]);
    git(&e.repo, &["remote", "add", "origin", s(&up)]);
    e.ok(&["fetch"]);
    let golden = |e: &Env| e.json(&["status"])["repos"][0]["goldens"][0].clone();
    assert_eq!(golden(&e)["behind"], 0, "{}", golden(&e));
    assert!(e.json(&["status"])["repos"][0]["fetched"].is_i64());
    for n in 0..2 {
        write(up.join(format!("new{n}.txt")), "x");
        git(&up, &["add", "."]);
        git(&up, &["commit", "--quiet", "-m", "upstream"]);
    }
    assert_eq!(golden(&e)["behind"], 0, "nothing is known before the fetch");
    e.ok(&["fetch"]);
    assert_eq!(golden(&e)["behind"], 2);
    assert!(e.ok(&["status"]).contains("2 commits behind"));
    e.ok(&["golden", "refresh", e.repo.file_name().unwrap().to_str().unwrap(), &main]);
    assert_eq!(golden(&e)["behind"], 0);
}

#[test]
fn operations_are_timed() {
    let e = Env::new("metrics");
    e.create(&["timed"]);
    e.ok(&["remove", "timed"]);
    assert!(e.err(&["create", "bad", "--base", "nope"]).contains("no commit called"));
    let m = e.json(&["metrics"]);
    let op = |name: &str| m["summary"].as_array().unwrap().iter().find(|s| s["op"] == name).cloned().unwrap_or_else(|| panic!("no {name} in {m}"));
    let c = op("create");
    assert_eq!((c["count"].as_u64(), c["failed"].as_u64()), (Some(1), Some(0)), "a request refused up front isn't timed: {c}");
    let steps: Vec<&str> = c["phases"].as_array().unwrap().iter().map(|p| p[0].as_str().unwrap()).collect();
    assert_eq!(steps, ["prepare", "clone", "checkout"]);
    assert!(c["median_ms"].as_u64().unwrap() > 0);
    assert_eq!(op("remove")["count"], 1);
    assert_eq!(m["recent"][0]["op"], "remove");
    assert_eq!(m["recent"][1]["subject"], "timed");
    assert!(e.ok(&["metrics"]).contains("median of each step: prepare"));
}

#[test]
fn a_ready_made_clone_becomes_the_next_worktree() {
    let e = Env::new("spare");
    let spares = || e.json(&["status"])["repos"][0]["goldens"][0]["spares"].as_u64().unwrap();
    let how = || e.json(&["metrics"])["recent"][0]["detail"].as_str().unwrap().to_string();
    assert_eq!(spares(), 1, "the warm-up clone of a new golden is kept");
    let w = e.create(&["fast"]);
    assert!(how().contains("ready-made"), "{}", how());
    assert_eq!(git(&w, &["status", "--porcelain"]), "");
    assert!(w.join("src").exists());
    assert_eq!(spares(), 0);
    e.create(&["slow"]);
    assert!(how().contains("cloned from"), "{}", how());
    e.check_consistent();
    // Made again in the background.
    e.ok(&["gc"]);
    let t = std::time::Instant::now();
    while spares() == 0 {
        assert!(t.elapsed().as_secs() < 60, "no spare was made");
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
    let m = e.json(&["metrics"]);
    assert!(m["summary"].as_array().unwrap().iter().any(|s| s["op"] == "spare"), "{m}");
    e.check_consistent();
    // A new golden brings its own, and the old one's goes with it.
    write(e.repo.join("new.txt"), "x");
    git(&e.repo, &["add", "."]);
    git(&e.repo, &["commit", "-qm", "new"]);
    e.ok(&["golden", "refresh", "app"]);
    assert_eq!(spares(), 1);
    e.check_consistent();
    assert!(e.create(&["third"]).join("new.txt").exists());
    let b = e.ok(&["bench", "--threads", "1,4", "--files", "30"]);
    assert!(b.contains("fastest") && b.contains("clone_threads"), "{b}");
    // Turned off, none are kept.
    e.ok(&["config", "spare_worktrees", "0"]);
    e.ok(&["gc"]);
    assert_eq!(spares(), 0);
    e.check_consistent();
}
