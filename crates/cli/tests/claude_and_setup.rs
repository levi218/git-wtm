mod common;
use common::*;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// Payloads have the fields of the Claude Code hooks reference.
fn payload(event: &str, cwd: &Path, extra: Value) -> Value {
    let mut v = json!({ "session_id": "s-1", "transcript_path": "C:\\Users\\x\\.claude\\projects\\p\\s-1.jsonl", "cwd": cwd, "hook_event_name": event });
    v.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
    v
}
fn path_of(o: &std::process::Output) -> PathBuf {
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let s = String::from_utf8(o.stdout.clone()).unwrap();
    PathBuf::from(s.lines().last().expect("a path on stdout"))
}

#[test]
fn hook_create_remove() {
    let e = Env::new("hooks");
    e.ok(&["config", "remove_after_session", "true"]);
    e.stop(); // The hook has to start the daemon itself, and still return: the daemon must not keep its pipes open.
    let t = Instant::now();
    let w = path_of(&e.hook("create", payload("WorktreeCreate", &e.repo, json!({ "name": "bold-oak-a3f2" }))));
    assert!(t.elapsed() < Duration::from_secs(30), "the hook hung");
    assert!(w.is_absolute() && w.join("bin/out.bin").exists());
    assert_eq!(git(&w, &["branch", "--show-current"]), "worktree-bold-oak-a3f2");
    let again = path_of(&e.hook("create", payload("WorktreeCreate", &e.repo.join("src"), json!({ "name": "bold-oak-a3f2" }))));
    assert_eq!(w, again, "asking twice returns the same worktree");
    write(w.join("wip.txt"), "wip");
    let o = e.hook("remove", payload("WorktreeRemove", &e.repo, json!({ "worktree_path": w })));
    assert!(o.status.success() && !w.exists(), "{}", String::from_utf8_lossy(&o.stderr));
    assert_eq!(e.json(&["trash", "list"])[0]["name"], "bold-oak-a3f2");
    e.check_consistent();
}

#[test]
fn session_end_lets_gc_collect() {
    let e = Env::new("session");
    e.ok(&["config", "remove_after_session", "true"]);
    let w = path_of(&e.hook("create", payload("WorktreeCreate", &e.repo, json!({ "name": "s" }))));
    let mine = e.create(&["mine"]);
    let end = |why: &str, cwd: &Path| assert!(e.hook("session-end", payload("SessionEnd", cwd, json!({ "reason": why }))).status.success());
    end("clear", &w);
    end("resume", &w);
    e.hours_later(2.0);
    e.ok(&["gc"]);
    assert!(w.exists(), "/clear and /resume don't end the work");
    end("prompt_input_exit", &w);
    end("prompt_input_exit", &mine);
    e.ok(&["gc"]);
    assert!(w.exists(), "there is a grace period");
    e.hours_later(3.1);
    e.ok(&["gc"]);
    assert!(!w.exists());
    assert_eq!(e.names(), ["mine"], "a worktree a person made isn't tied to the session");
}

/// `wtm codex`: a worktree of its own, Codex started in it, and the session's end recorded.
#[test]
fn codex_runs_in_a_worktree_of_its_own() {
    let e = Env::new("codex");
    assert!(e.err(&["codex", "fix"]).contains("doesn't exist"));
    assert!(e.names().is_empty(), "no Codex, no worktree");
    // Stands in for Codex: notes where it ran, its arguments and what wtm said meanwhile.
    write(e.home.join("codex.cmd"), "@cd> \"%~dp0ran.txt\"\r\n@echo %*>> \"%~dp0ran.txt\"\r\n@\"%WTM_EXE%\" --json status > \"%~dp0during.json\"\r\n@exit /b 3\r\n");
    let o = e.run(&["codex", "fix", "--", "--model", "m", "two words"]);
    assert_eq!(o.status.code(), Some(3), "Codex's exit code is wtm's: {}", String::from_utf8_lossy(&o.stderr));
    let ran = std::fs::read_to_string(e.home.join("ran.txt")).unwrap();
    let mut lines = ran.lines();
    let w = e.worktrees().into_iter().find(|w| w["name"] == "fix").unwrap();
    assert_eq!(wtm_core::cow::path_key(Path::new(lines.next().unwrap())), wtm_core::cow::path_key(Path::new(w["path"].as_str().unwrap())), "Codex runs in the worktree");
    assert_eq!(lines.next().unwrap(), "--model m \"two words\"");
    let during: Value = serde_json::from_str(&std::fs::read_to_string(e.home.join("during.json")).unwrap()).unwrap();
    let d = &during["repos"][0]["worktrees"][0];
    assert_eq!((d["creator"].clone(), d["branch"].clone(), d["session_ended"].clone()), (json!("codex"), json!("codex/fix"), Value::Null));
    assert!(d["session"].as_str().unwrap().starts_with("codex-"));
    assert!(w["session_ended"].is_i64(), "the session ended with Codex");
    assert!(git(Path::new(w["path"].as_str().unwrap()), &["status", "--porcelain"]).is_empty());

    // Going back reopens the session in the same worktree.
    write(e.home.join("codex.cmd"), "@\"%WTM_EXE%\" --json status > \"%~dp0during.json\"\r\n");
    assert_eq!(e.run(&["codex", "fix"]).status.code(), Some(0));
    let during: Value = serde_json::from_str(&std::fs::read_to_string(e.home.join("during.json")).unwrap()).unwrap();
    assert_eq!(during["repos"][0]["worktrees"].as_array().unwrap().len(), 1);
    assert_eq!(during["repos"][0]["worktrees"][0]["session_ended"], Value::Null);

    e.ok(&["config", "remove_after_session", "true"]);
    e.hours_later(0.5);
    e.ok(&["gc"]);
    assert_eq!(e.names(), ["fix"], "there is a grace period");
    e.hours_later(1.1);
    assert!(e.ok(&["gc", "--dry-run"]).contains("its Codex session ended"));
    e.ok(&["gc"]);
    assert!(e.names().is_empty());
}

/// `wtm install codex`: Codex is told to make its worktrees with wtm, and may write there.
#[test]
fn codex_is_told_to_use_wtm() {
    let e = Env::new("codex-install");
    let ch = e.home.join("codex-home");
    write(ch.join("AGENTS.md"), "# Mine\n\nAlways run the tests.\n");
    write(ch.join("config.toml"), "# my settings\nmodel = \"gpt-5\"\n\n[sandbox_workspace_write]\nwritable_roots = [\"C:\\\\scratch\"]\n");
    e.ok(&["install", "codex"]);
    e.ok(&["install", "codex"]);
    let a = std::fs::read_to_string(ch.join("AGENTS.md")).unwrap();
    assert!(a.starts_with("# Mine\n\nAlways run the tests.\n\n<!-- wtm:begin"), "{a}");
    assert_eq!(a.matches("wtm:begin").count(), 1, "installing twice adds it once");
    assert!(a.contains(&format!("& '{}' create --agent codex <task-name>", env!("CARGO_BIN_EXE_wtm"))), "{a}");
    let c: toml::Value = toml::from_str(&std::fs::read_to_string(ch.join("config.toml")).unwrap()).unwrap();
    assert_eq!(c["model"].as_str(), Some("gpt-5"));
    let roots: Vec<&str> = c["sandbox_workspace_write"]["writable_roots"].as_array().unwrap().iter().map(|v| v.as_str().unwrap()).collect();
    assert_eq!(roots, ["C:\\scratch", e.root.to_str().unwrap()]);

    // What the instructions have Codex run, from the repo it was started in.
    let w = e.create(&["--agent", "codex", "fix-it"]);
    assert_eq!(git(&w, &["branch", "--show-current"]), "codex/fix-it");
    assert_eq!(e.create(&["--agent", "codex", "fix-it"]), w, "the same name gives the same worktree back");
    assert_eq!(e.worktrees()[0]["creator"], "codex");
    assert!(e.err(&["create", "fix-it"]).contains("already exists"), "without --agent it is still an error");

    e.ok(&["uninstall", "codex"]);
    assert_eq!(std::fs::read_to_string(ch.join("AGENTS.md")).unwrap(), "# Mine\n\nAlways run the tests.\n");
    let c = std::fs::read_to_string(ch.join("config.toml")).unwrap();
    assert!(c.starts_with("# my settings\n") && c.contains("C:\\\\scratch") && !c.contains(e.root.to_str().unwrap()), "{c}");

    // A non-empty AGENTS.override.md is the one Codex reads; a root that was there already stays.
    write(ch.join("AGENTS.override.md"), "Override.\n");
    std::fs::write(ch.join("config.toml"), format!("[sandbox_workspace_write]\nwritable_roots = ['{}']\n", e.root.display())).unwrap();
    e.ok(&["install", "codex"]);
    assert!(std::fs::read_to_string(ch.join("AGENTS.override.md")).unwrap().contains("wtm:begin"));
    assert!(!std::fs::read_to_string(ch.join("AGENTS.md")).unwrap().contains("wtm:begin"));
    e.ok(&["uninstall", "codex"]);
    assert_eq!(std::fs::read_to_string(ch.join("AGENTS.override.md")).unwrap(), "Override.\n");
    assert!(std::fs::read_to_string(ch.join("config.toml")).unwrap().contains(e.root.to_str().unwrap()), "only a root wtm added is taken out");

    // Permission profiles can't be combined with writable_roots, so wtm only says what to do.
    std::fs::remove_file(ch.join("AGENTS.override.md")).unwrap();
    std::fs::write(ch.join("config.toml"), "default_permissions = \"work\"\n").unwrap();
    assert!(e.ok(&["install", "codex"]).contains("uses permission profiles"));
    assert_eq!(std::fs::read_to_string(ch.join("config.toml")).unwrap(), "default_permissions = \"work\"\n");
}

/// What the worktree table says about whether a worktree can go.
#[test]
fn status_tells_what_keeps_a_worktree() {
    let e = Env::new("health");
    let agent = path_of(&e.hook("create", payload("WorktreeCreate", &e.repo, json!({ "name": "agent" }))));
    let mine = e.create(&["mine", "--branch", "mine"]);
    let clean = e.create(&["clean"]);
    write(mine.join("wip.txt"), "wip");
    // The PR list as `gh pr list --json` gives it; the newest PR for a branch wins.
    write(e.home.join("gh.cmd"), concat!("@echo [{\"number\":3,\"state\":\"OPEN\",\"isDraft\":false,\"url\":\"https://github.com/o/r/pull/3\",\"headRefName\":\"mine\"},",
        "{\"number\":1,\"state\":\"CLOSED\",\"isDraft\":false,\"url\":\"u\",\"headRefName\":\"mine\"},",
        "{\"number\":2,\"state\":\"MERGED\",\"isDraft\":false,\"url\":\"u\",\"headRefName\":\"worktree-agent\"}]\r\n"));
    let health = |name: &str| {
        let s = e.json(&["status", "--measure"]);
        let w = s["repos"][0]["worktrees"].as_array().unwrap().iter().find(|w| w["name"] == name).unwrap().clone();
        w["health"].clone()
    };
    let blockers = |h: &Value| h["blockers"].as_array().unwrap().iter().map(|b| b.as_str().unwrap().to_string()).collect::<Vec<_>>();

    let h = health("agent");
    assert_eq!(h["session_open"], true);
    assert_eq!(blockers(&h), ["its agent session is still open"]);
    assert_eq!(h["pr"]["state"], "merged");
    assert_eq!(h["merged"], true, "a merged PR counts as merged");

    let h = health("mine");
    assert_eq!((h["dirty"].clone(), h["unpushed"].clone(), h["pr"]["number"].clone()), (json!(true), json!(0), json!(3)));
    assert_eq!(blockers(&h), ["it has uncommitted changes", "PR #3 is open"]);
    git(&mine, &["add", "-A"]);
    git(&mine, &["commit", "-qm", "wip"]);
    let h = health("mine");
    assert_eq!(blockers(&h), ["1 commit is not pushed", "PR #3 is open"]);
    assert_eq!(h["merged"], false);
    git(&e.repo, &["merge", "-q", "--ff-only", "mine"]);
    let h = health("mine");
    assert_eq!((h["unpushed"].clone(), h["merged"].clone()), (json!(0), json!(true)), "commits in main aren't lost with the branch");

    let h = health("clean");
    assert_eq!(blockers(&h), Vec::<String>::new());
    assert!(h["pr"].is_null());
    assert!(e.ok(&["status"]).contains("safe to remove"));

    let held = std::process::Command::new("ping").args(["-n", "300", "127.0.0.1"]).current_dir(&clean).stdout(std::process::Stdio::null()).spawn();
    let mut p = held.unwrap();
    assert_eq!(blockers(&health("clean")), ["PING.EXE runs in it"]);
    let _ = p.kill();
    let _ = p.wait();

    assert!(e.hook("session-end", payload("SessionEnd", &agent, json!({ "reason": "prompt_input_exit" }))).status.success());
    assert_eq!(blockers(&health("agent")), Vec::<String>::new());
}

/// A repo on Azure DevOps gets its pull requests from `az repos pr list`.
#[test]
fn azure_devops_pull_requests_come_from_az() {
    let e = Env::new("health-az");
    git(&e.repo, &["remote", "add", "origin", "https://acme@dev.azure.com/acme/Shop%20App/_git/app"]);
    e.create(&["feature", "--branch", "feature"]);
    e.create(&["old", "--branch", "old"]);
    // As `az repos pr list --output json` gives them; the stand-in also notes its arguments.
    write(e.home.join("az.cmd"), concat!("@echo %*> \"%~dp0az-args.txt\"\r\n",
        "@echo [{\"pullRequestId\":42,\"status\":\"active\",\"isDraft\":false,\"sourceRefName\":\"refs/heads/feature\"},",
        "{\"pullRequestId\":40,\"status\":\"abandoned\",\"isDraft\":false,\"sourceRefName\":\"refs/heads/feature\"},",
        "{\"pullRequestId\":17,\"status\":\"completed\",\"isDraft\":false,\"sourceRefName\":\"refs/heads/old\"}]\r\n"));
    // GitHub must not be asked about an Azure DevOps repo.
    write(e.home.join("gh.cmd"), "@echo asked> \"%~dp0gh-asked.txt\"\r\n@echo []\r\n");
    let s = e.json(&["status", "--measure"]);
    let pr = |name: &str| s["repos"][0]["worktrees"].as_array().unwrap().iter().find(|w| w["name"] == name).unwrap()["health"]["pr"].clone();
    assert_eq!(pr("feature"), json!({ "number": 42, "state": "open", "url": "https://dev.azure.com/acme/Shop%20App/_git/app/pullrequest/42" }));
    assert_eq!(pr("old")["state"], "merged");
    let args = std::fs::read_to_string(e.home.join("az-args.txt")).unwrap();
    assert!(args.contains("repos pr list --organization https://dev.azure.com/acme --project \"Shop App\" --repository app --status all"), "{args}");
    assert!(!e.home.join("gh-asked.txt").exists());
    assert!(e.ok(&["status"]).contains("PR #42 open (https://dev.azure.com/acme/Shop%20App/_git/app/pullrequest/42)"));
}

#[test]
fn by_default_a_worktree_outlives_its_session() {
    let e = Env::new("keep");
    assert_eq!(e.ok(&["config", "remove_after_session"]), "false");
    let w = path_of(&e.hook("create", payload("WorktreeCreate", &e.repo, json!({ "name": "s" }))));
    assert!(e.worktrees()[0]["session_ended"].is_null());
    assert!(e.hook("session-end", payload("SessionEnd", &w, json!({ "reason": "prompt_input_exit" }))).status.success());
    // Claude Code asks for the worktree to go when it exits.
    let o = e.hook("remove", payload("WorktreeRemove", &e.repo, json!({ "worktree_path": w })));
    assert!(o.status.success() && w.exists(), "{}", String::from_utf8_lossy(&o.stderr));
    assert!(e.worktrees()[0]["session_ended"].is_i64());
    e.hours_later(3.0);
    e.ok(&["gc"]);
    assert!(w.exists(), "the session's end alone doesn't remove it");
    e.hours_later(51.0);
    e.ok(&["gc"]);
    assert!(!w.exists(), "the idle limit still applies");
}

#[test]
fn a_resumed_session_keeps_its_worktree() {
    let e = Env::new("resumed");
    e.ok(&["config", "remove_after_session", "true"]);
    let p = payload("WorktreeCreate", &e.repo, json!({ "name": "s" }));
    let w = path_of(&e.hook("create", p.clone()));
    e.hook("session-end", payload("SessionEnd", &w, json!({ "reason": "other" })));
    e.hook("create", p);
    e.hours_later(2.0);
    e.ok(&["gc"]);
    assert!(w.exists());
}

#[test]
fn other_repos_work_as_before() {
    let e = Env::bare("plain", 200 * MB);
    small_repo(&e.repo, 1);
    let w = path_of(&e.hook("create", payload("WorktreeCreate", &e.repo, json!({ "name": "x" }))));
    assert_eq!(wtm_core::cow::path_key(&w), wtm_core::cow::path_key(&e.repo.join(".claude/worktrees/x")));
    assert_eq!(git(&w, &["branch", "--show-current"]), "worktree-x");
    assert!(e.hook("remove", payload("WorktreeRemove", &e.repo, json!({ "worktree_path": w }))).status.success());
    assert!(!w.exists());
    // It must not delete something Claude didn't make.
    let own = e.dir.join("own");
    git(&e.repo, &["worktree", "add", "-q", own.to_str().unwrap()]);
    assert!(!e.hook("remove", payload("WorktreeRemove", &e.repo, json!({ "worktree_path": own }))).status.success());
    assert!(own.exists());
}

#[test]
fn bad_hook_input_fails_cleanly() {
    let e = Env::new("badhook");
    for p in [json!({}), json!([]), payload("WorktreeCreate", &e.repo, json!({ "name": "..\\.." }))] {
        let o = e.hook("create", p);
        assert!(!o.status.success() && o.stdout.is_empty());
    }
}

#[test]
fn install_merges_and_uninstall_restores() {
    let e = Env::bare("install", 10 * MB);
    let f = e.home.join("claude-settings.json");
    let before = json!({ "model": "x", "hooks": {
        "SessionEnd": [{ "matcher": "clear", "hooks": [{ "type": "command", "command": "echo bye" }] }],
        "PreToolUse": [{ "matcher": "Bash", "hooks": [{ "type": "command", "command": "check" }] }] } });
    std::fs::write(&f, before.to_string()).unwrap();
    let read = || serde_json::from_slice::<Value>(&std::fs::read(&f).unwrap()).unwrap();
    e.ok(&["install", "claude"]);
    e.ok(&["install", "claude"]);
    let v = read();
    assert_eq!(v["hooks"]["SessionEnd"].as_array().unwrap().len(), 2, "installing twice adds it once");
    assert_eq!(v["hooks"]["WorktreeCreate"][0]["hooks"][0]["args"], json!(["hook", "claude", "create"]));
    assert_eq!(v["model"], "x");
    assert_eq!(v["env"]["MSBUILDDISABLENODEREUSE"], "1");
    e.ok(&["uninstall", "claude"]);
    assert_eq!(read(), before);
    // A value the user set stays theirs.
    std::fs::write(&f, r#"{"env":{"MSBUILDDISABLENODEREUSE":"1","A":"b"}}"#).unwrap();
    e.ok(&["install", "claude"]);
    e.ok(&["uninstall", "claude"]);
    assert_eq!(read(), json!({ "env": { "MSBUILDDISABLENODEREUSE": "1", "A": "b" } }));
    // Someone else's create hook, and a broken file, are both left alone.
    for bad in [json!({ "hooks": { "WorktreeCreate": [{ "hooks": [{ "type": "command", "command": "mine" }] }] } }).to_string(), "{ not json".into()] {
        std::fs::write(&f, &bad).unwrap();
        e.err(&["install", "claude"]);
        assert_eq!(std::fs::read_to_string(&f).unwrap(), bad);
    }
}

/// A repo on NTFS with everything setup has to carry over.
fn messy_source(e: &Env) -> PathBuf {
    let base = std::env::temp_dir().join("wtm-tests").join(e.dir.file_name().unwrap());
    let _ = wtm_core::cow::remove_tree(&base);
    let src = base.join("shop");
    small_repo(&src, 2);
    git(&src, &["branch", "release/2.0"]);
    write(src.join("src/m0/f0.txt"), "stashed");
    git(&src, &["stash", "-q"]);
    git(&src, &["worktree", "add", "-q", "-b", "side", base.join("side").to_str().unwrap()]);
    write(base.join("side/src/m1/f1.txt"), "side edit");
    write(base.join("side/extra.txt"), "side extra");
    write(src.join("src/m2/f2.txt"), "uncommitted");
    write(src.join("todo.txt"), "untracked");
    // Left by a git maintenance run that died long ago.
    let lock = src.join(".git/objects/maintenance.lock");
    write(lock.clone(), "");
    std::fs::File::options().write(true).open(&lock).unwrap().set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(5 * 86400)).unwrap();
    src
}
fn fingerprint(d: &Path) -> Vec<(PathBuf, Vec<u8>)> {
    // git refreshes its index when it looks at a repo; that isn't a change of content.
    let mut v: Vec<_> = wtm_core::cow::walk_files(d).into_iter().map(|f| f.0).filter(|p| p.file_name().unwrap() != "index").map(|p| (p.clone(), std::fs::read(&p).unwrap())).collect();
    v.sort();
    v
}

#[test]
fn setup_then_undo_then_resume_then_finalize() {
    let mut e = Env::bare("setup", 600 * MB);
    let src = messy_source(&e);
    let side = src.with_file_name("side");
    let before = (fingerprint(&src), fingerprint(&side));
    let (srcs, sides, roots) = (src.to_str().unwrap().to_string(), side.to_str().unwrap().to_string(), e.root.to_str().unwrap().to_string());
    let args = ["setup", &srcs, "--root", &roots, "--golden", "release/2.0", "--migrate", &sides, "--yes"];

    let mut dry = args.to_vec();
    dry.push("--dry-run");
    let out = e.ok(&dry);
    assert!(out.contains("Make the base checkout of release/2.0") && out.contains("Bring along"), "{out}");
    assert!(out.contains("stale lock") && out.contains("maintenance.lock (5 days old)"), "{out}");
    assert!(out.contains("Quota for its worktrees: 10 GB (suggested"), "{out}");
    assert!(e.ok(&[&dry[..], &["--quota-gb", "90000"]].concat()).contains("more than the"), "a quota the drive can't hold gets a warning");
    let dest = e.dir.join("shop");
    assert!(!dest.exists(), "a dry run changes nothing");
    assert!(e.err(&args[..args.len() - 1]).contains("not approved"));

    println!("{}", e.ok(&[&args[..], &["--quota-gb", "12.5"]].concat()));
    assert_eq!(e.json(&["repo", "list"])[0]["repo"]["settings"]["quota_gb"], json!(12.5));
    assert_eq!(std::fs::read_to_string(dest.join("src/m2/f2.txt")).unwrap(), "uncommitted");
    assert!(!dest.join(".git/objects/maintenance.lock").exists(), "the copy is made without the stale lock");
    assert!(git(&dest, &["stash", "list"]).contains("stash@{0}"));
    let w = e.worktrees();
    let wp = PathBuf::from(w.iter().find(|w| w["name"] == "side").unwrap()["path"].as_str().unwrap());
    assert_eq!(git(&wp, &["branch", "--show-current"]), "side");
    assert_eq!(std::fs::read_to_string(wp.join("src/m1/f1.txt")).unwrap(), "side edit");
    assert_eq!(std::fs::read_to_string(wp.join("extra.txt")).unwrap(), "side extra");
    assert!(std::fs::read_to_string(e.home.join("claude-settings.json")).unwrap().contains("WorktreeCreate"));
    assert!(before == (fingerprint(&src), fingerprint(&side)), "the original is untouched");
    e.check_consistent();

    // New work in the copy blocks undo.
    write(dest.join("new-work.txt"), "x");
    assert!(e.err(&["setup", &srcs, "--undo"]).contains("new-work.txt"));
    std::fs::remove_file(dest.join("new-work.txt")).unwrap();
    e.ok(&["setup", &srcs, "--undo"]);
    assert!(!dest.exists());
    assert_eq!(e.json(&["repo", "list"]), json!([]));
    assert!(!std::fs::read_to_string(e.home.join("claude-settings.json")).unwrap().contains("wtm"));
    assert!(before == (fingerprint(&src), fingerprint(&side)), "the original is untouched by undo");

    // Crash in the middle, then run the same command again.
    e.stop();
    e.fail = Some("setup-golden:release/2.0".into());
    e.err(&args);
    e.fail = None;
    let out = e.ok(&args);
    assert!(out.contains("done earlier"), "{out}");
    assert_eq!(e.json(&["repo", "list"])[0]["repo"]["settings"]["quota_gb"], json!(10.0), "the suggestion is stored");
    e.check_consistent();
    e.ok(&["setup", &srcs, "--finalize", "--rename-old"]);
    assert!(!src.exists() && src.with_file_name("shop.wtm-backup").exists() && dest.exists());
    wtm_core::cow::remove_tree(src.parent().unwrap()).unwrap();
}

#[test]
fn the_quota_is_suggested_from_the_build_output() {
    let e = Env::bare("advice", 100 * MB);
    small_repo(&e.repo, 1);
    // 3 GB on paper: a sparse file takes no space.
    let big = e.repo.join("bin/big.bin");
    write(big.clone(), "");
    assert!(std::process::Command::new("fsutil").args(["sparse", "setflag", big.to_str().unwrap()]).status().unwrap().success());
    std::fs::File::options().write(true).open(&big).unwrap().set_len(3 << 30).unwrap();
    let setup = ["setup", e.repo.to_str().unwrap(), "--root", e.root.to_str().unwrap(), "--dry-run"];
    let out = e.ok(&setup);
    assert!(out.contains("Quota for its worktrees: 15 GB (suggested") && out.contains("takes about 3.0 GB"), "{out}");
    write(e.repo.join("src/App.sln"), "not a solution, only a name");
    git(&e.repo, &["add", "src/App.sln"]);
    assert!(!e.ok(&setup).contains("dotnet build"), "nothing is built unless asked for");
    assert!(e.ok(&[&setup[..], &["--main", "src/App.sln"]].concat()).contains("dotnet build \"src/App.sln\""));
    assert!(e.err(&[&setup[..], &["--main", "Other.sln"]].concat()).contains("not a solution"));
    let out = e.ok(&[&setup[..], &["--quota-gb", "2"]].concat());
    assert!(out.contains("more than the 2 GB limit"), "{out}");
}

#[test]
fn inspection_finds_blockers_and_picks_the_main_checkout() {
    let e = Env::bare("inspect", 100 * MB);
    small_repo(&e.repo, 1);
    git(&e.repo, &["branch", "release/3"]);
    let i = e.json(&["inspect", e.repo.join("src").to_str().unwrap()]);
    assert_eq!(wtm_core::cow::path_key(Path::new(i["path"].as_str().unwrap())), wtm_core::cow::path_key(&e.repo));
    write(e.repo.join(".git/MERGE_HEAD"), git(&e.repo, &["rev-parse", "HEAD"]));
    let i = e.json(&["inspect"]);
    assert!(i["checks"].as_array().unwrap().iter().any(|c| c["level"] == "blocker" && c["name"] == "Work in progress"));
    assert!(e.err(&["setup", "--root", e.root.to_str().unwrap(), "--yes"]).contains("Work in progress"));
}
