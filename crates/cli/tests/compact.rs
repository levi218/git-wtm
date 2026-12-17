//! Shrinking the disk file of the Dev Drive. Takes the whole drive offline, so it runs alone:
//! cargo test -p wtm --test compact -- --ignored --nocapture
mod common;
use common::*;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const DISK: &str = r"D:\WTM\testdrive\wtm-test.vhdx";
fn file_mb() -> u64 {
    std::fs::metadata(DISK).unwrap().len() / MB
}
/// Grow the disk file by data that is then deleted.
fn churn(e: &Env) {
    for i in 0..20 {
        write(e.dir.join(format!("junk/{i}")), noise(128 << 20, i + 7));
    }
    let f = std::fs::File::options().write(true).open(e.dir.join("junk/19")).unwrap();
    f.sync_all().unwrap();
    drop(f);
    std::thread::sleep(Duration::from_secs(3));
    std::fs::remove_dir_all(e.dir.join("junk")).unwrap();
}
fn config(e: &Env, extra: &str) {
    e.stop();
    let p = e.home.join("config.toml");
    let s: String = std::fs::read_to_string(&p).unwrap().lines().filter(|l| !["disk_file", "host_floor", "gc_interval"].iter().any(|k| l.starts_with(k))).map(|l| format!("{l}\n")).collect();
    write(p, format!("disk_file = '{DISK}'\n{extra}\n{s}"));
}

#[test]
#[ignore]
fn the_disk_file_shrinks_without_admin_rights() {
    guard(3200 * MB);
    let home = std::env::temp_dir().join("wtm-tests").join("compact-home");
    let mut e = Env::with_home("compact", 3200 * MB, home.clone());
    small_repo(&e.repo, 4);
    e.ok(&["enroll", e.repo.to_str().unwrap()]);
    e.ok(&["golden", "add", "app"]);
    e.stop(); // a daemon started from here on has nothing open on the drive
    e.cwd = Some(home);
    let e = e;
    config(&e, "gc_interval_seconds = 100000");
    let w = e.create(&["keep", "--repo", "app"]);
    write(w.join("mine.txt"), "uncommitted");
    let before_tree = std::fs::read(w.join("bin/out.bin")).unwrap();
    churn(&e);

    // Refused while a program works on the drive, and the drive stays up.
    let mut user = Command::new("ping").args(["-n", "60", "127.0.0.1"]).current_dir(&w).stdout(Stdio::null()).spawn().unwrap();
    std::thread::sleep(Duration::from_millis(500));
    let m = e.err(&["drive", "compact"]);
    assert!(m.contains("in use by"), "{m}");
    user.kill().unwrap();
    user.wait().unwrap();

    let full = file_mb();
    let t = Instant::now();
    let shot = std::thread::scope(|s| {
        let j = s.spawn(|| {
            std::thread::sleep(Duration::from_secs(45));
            e.create(&["during", "--repo", "app"])
        });
        e.ok(&["drive", "compact"]);
        println!("COMPACT {full} MB to {} MB in {:.0} s", file_mb(), t.elapsed().as_secs_f64());
        j.join().unwrap()
    });
    assert!(file_mb() + 1500 < full, "the file did not shrink");
    assert!(shot.join("src").exists(), "a create during compacting waits and then works");
    assert_eq!(std::fs::read(w.join("mine.txt")).unwrap(), b"uncommitted");
    assert_eq!(std::fs::read(w.join("bin/out.bin")).unwrap(), before_tree);
    e.check_consistent();

    // Low space on the host drive (here: a floor above what any drive has) compacts by itself,
    // without waiting for an idle machine.
    churn(&e);
    let full = file_mb();
    config(&e, "gc_interval_seconds = 2\nhost_floor_gb = 100000.0");
    let s = e.json(&["status"]);
    assert!(s["alerts"].to_string().contains("gives space back"), "{}", s["alerts"]);
    let t = Instant::now();
    while file_mb() + 1500 > full {
        assert!(t.elapsed() < Duration::from_secs(240), "no compacting under pressure: {} MB", file_mb());
        std::thread::sleep(Duration::from_secs(1));
    }
    println!("COMPACT under pressure {full} MB to {} MB, done {:.0} s after the pressure began", file_mb(), t.elapsed().as_secs_f64());
    std::thread::sleep(Duration::from_secs(3));
    config(&e, "gc_interval_seconds = 100000");
    e.check_consistent();
}

/// Two daemons with their own settings that manage the same drive (another WTM_HOME, a test run, a
/// daemon left over from an earlier version) must not take it offline at the same time.
#[test]
#[ignore]
fn two_daemons_never_compact_the_same_drive_at_once() {
    let tmp = std::env::temp_dir().join("wtm-tests");
    let mut a = Env::with_home("compact-a", 200 * MB, tmp.join("compact-a-home"));
    let mut b = Env::with_home("compact-b", 200 * MB, tmp.join("compact-b-home"));
    for e in [&mut a, &mut b] {
        config(e, "gc_interval_seconds = 100000");
        e.cwd = Some(e.home.clone()); // nothing of the test itself on the drive
    }
    let t = Instant::now();
    let (ra, rb, b_took) = std::thread::scope(|s| {
        let ja = s.spawn(|| a.run(&["drive", "compact"]));
        std::thread::sleep(Duration::from_secs(3));
        let tb = Instant::now();
        let rb = b.run(&["drive", "compact"]);
        let took = tb.elapsed();
        (ja.join().unwrap(), rb, took)
    });
    let say = |o: &std::process::Output| format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
    println!("A ({:.0} s): {}\nB ({:.0} s): {}", t.elapsed().as_secs_f64(), say(&ra), b_took.as_secs_f64(), say(&rb));
    assert!(ra.status.success(), "the first compaction works: {}", say(&ra));
    assert!(!rb.status.success() && say(&rb).contains("already"), "the second is refused: {}", say(&rb));
    assert!(b_took < Duration::from_secs(10), "and at once, not after waiting for the first");
    assert!(std::path::Path::new(r"W:\").exists(), "the drive is back");
    a.stop();
    b.stop();
}
