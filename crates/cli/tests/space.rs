//! What the drive bar is made of, and sizes that go stale when a sibling worktree is deleted.
mod common;
use common::*;

#[test]
fn the_rest_of_the_drive_is_split_up() {
    let e = Env::bare("space", 300 * MB);
    small_repo(&e.repo, 20);
    e.ok(&["enroll"]);
    e.ok(&["golden", "add", "app"]);
    let s = e.json(&["status", "--measure"]);
    let b = &s["breakdown"];
    let n = |k: &str| b[k].as_u64().unwrap_or_else(|| panic!("{k} missing: {b}"));
    // The main checkout holds the 20 MB seed; the base checkout is a clone of it, and its build output
    // a clone of the seed, so it adds next to nothing.
    assert!((20 * MB..24 * MB).contains(&n("checkouts")), "main checkouts: {b}");
    assert!(n("bases") < 4 * MB, "base checkouts: {b}");
    assert!(n("git") > 0, "git data: {b}");
    assert!(n("metadata") > MB, "metadata: {b}");
    assert_eq!(b["repos"][0]["name"], "app");
    assert!(b["repos"][0]["packs"].is_u64());
    // The parts never add up to more than what is used.
    let used = s["total"].as_u64().unwrap() - s["free"].as_u64().unwrap();
    assert!(n("checkouts") + n("bases") + n("git") + n("packages") + n("metadata") <= used, "{b} of {used}");
    assert!(e.ok(&["status"]).contains("main checkouts"));
}

#[test]
fn deleting_a_worktree_has_its_siblings_measured_again() {
    let e = Env::new("remeasure");
    e.create(&["a"]);
    e.create(&["b"]);
    e.ok(&["status", "--measure"]);
    let measured = |n: &str| e.worktrees().iter().find(|w| w["name"] == n).unwrap()["measured"].as_i64().unwrap();
    assert!(measured("b") > 0);
    e.ok(&["remove", "a"]);
    assert_eq!(measured("b"), 0, "b's blocks it shared with a are its own now");
    e.ok(&["status", "--measure"]);
    assert!(measured("b") > 0);
}

#[test]
fn a_failed_base_build_shows_in_status() {
    let e = Env::bare("basefail", 300 * MB);
    small_repo(&e.repo, 1);
    write(e.repo.join(".wtm.toml"), "build = ['exit /b 3']\n");
    git(&e.repo, &["commit", "-qam", "failing build"]);
    e.ok(&["enroll"]);
    e.ok(&["golden", "add", "app"]);
    let g = &e.json(&["status"])["repos"][0]["goldens"][0];
    assert!(g["note"].as_str().is_some_and(|n| n.contains("exit /b 3")), "{g}");
    assert!(e.ok(&["status"]).contains("its build failed"));
}

#[test]
fn git_cleans_up_after_a_stale_lock_is_deleted() {
    let e = Env::new("gitmaint");
    let lock = e.repo.join(".git/objects/maintenance.lock");
    write(lock.clone(), "");
    std::fs::File::options().write(true).open(&lock).unwrap().set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(3 * 86400)).unwrap();
    let s = e.json(&["status"]);
    assert_eq!(s["repos"][0]["git_locks"][0], "objects/maintenance.lock", "{s}");
    assert!(s["alerts"][0].as_str().unwrap().contains("stale lock"), "{s}");
    let t = e.json(&["git-maintenance"]);
    assert_eq!(t["locks"][0], "objects/maintenance.lock", "{t}");
    assert!(!lock.exists());
    assert!(t["packs_after"].is_u64());
    assert!(e.json(&["status"])["alerts"].as_array().unwrap().is_empty());
    git(&e.repo, &["fsck", "--connectivity-only"]);
}
