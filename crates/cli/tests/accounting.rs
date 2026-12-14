//! Alone in its binary: it compares with the free space of the volume, so nothing else may write.
mod common;
use common::*;
use std::time::Duration;

#[test]
fn numbers_match_the_volume() {
    let e = Env::bare("accounting", 600 * MB);
    small_repo(&e.repo, 40);
    e.ok(&["enroll"]);
    e.ok(&["golden", "add", "app"]);
    let free = || {
        // ReFS frees space in steps, up to 25 seconds after a delete.
        let (mut last, mut same) = (0, 0);
        let t = std::time::Instant::now();
        while same < 60 && t.elapsed() < Duration::from_secs(150) {
            let f = wtm_core::cow::volume_space(&e.root).unwrap().0;
            if f != last { println!("{:.1} s: {} KB free", t.elapsed().as_secs_f64(), f >> 10) }
            same = if f == last { same + 1 } else { 0 };
            last = f;
            std::thread::sleep(Duration::from_millis(500));
        }
        last as i64
    };
    let f0 = free();
    let w = e.create(&["m"]);
    let f1 = free();
    assert!(f0 - f1 < 8 * MB as i64, "a clone of 80 MB took {} MB", (f0 - f1) >> 20);
    let own = |n: &str| {
        let s = e.json(&["status", "--measure"]);
        s["repos"][0]["worktrees"].as_array().unwrap().iter().find(|w| w["name"] == n).unwrap()["exclusive"].as_u64().unwrap()
    };
    let x0 = own("m");
    assert!(x0 < MB, "a fresh clone owns {x0} bytes");
    write(w.join("new.bin"), noise(10 << 20, 1));
    // Overwrite 5 MB in the middle of a shared file: only that part becomes the worktree's own.
    {
        use std::io::{Seek, SeekFrom, Write};
        let mut f = std::fs::File::options().write(true).open(w.join("bin/out.bin")).unwrap();
        f.seek(SeekFrom::Start(10 << 20)).unwrap();
        f.write_all(&noise(5 << 20, 2)).unwrap();
        f.sync_all().unwrap();
    }
    let x1 = own("m");
    let grown = (x1 - x0) as f64 / MB as f64;
    assert!((15.0..16.5).contains(&grown), "expected about 15 MB, got {grown}");
    let used = (f1 - free()) as f64 / MB as f64;
    assert!((used - grown).abs() < 8.0, "wtm says {grown} MB, the volume says {used} MB");
}
