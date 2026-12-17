//! Alone in its binary: it sets environment variables for the daemon, and writes NuGet.Config at
//! the root of the test volume.
mod common;
use common::*;
use std::path::{Path, PathBuf};

fn mtime(p: &Path) -> std::time::SystemTime {
    std::fs::metadata(p).unwrap().modified().unwrap()
}

#[test]
fn package_cache_moves_to_the_drive_and_copies_become_clones() {
    let e = Env::bare("packages", 400 * MB);
    let vol = wtm_core::cow::volume_root(&e.root).unwrap();
    let config = vol.join("NuGet.Config");
    let cache_on_drive = vol.join(".nuget").join("packages");
    let _ = std::fs::remove_file(&config);
    let _ = std::fs::remove_file(vol.join("NuGet.Config.wtm-backup"));
    let _ = wtm_core::cow::remove_tree(&cache_on_drive.join("fake.native"));

    // A package cache off the Dev Drive, named by the user's own NuGet.Config.
    let away = std::env::current_dir().unwrap().join("target").join("wtm-test-nuget");
    let _ = wtm_core::cow::remove_tree(&away);
    let appdata = away.join("appdata");
    let cache = away.join("packages");
    write(appdata.join("NuGet").join("NuGet.Config"), format!(
        "<configuration><config><add key=\"globalPackagesFolder\" value=\"{}\" /></config></configuration>", cache.display()));
    let dll = noise(3 << 20, 7);
    write(cache.join("fake.native/1.0.0/runtimes/win-x64/native/fake.dll"), &dll);
    write(cache.join("fake.native/1.0.0/.nupkg.metadata"), "{}");
    std::env::remove_var("NUGET_PACKAGES");
    std::env::set_var("APPDATA", &appdata);
    e.stop();

    // A .NET repo whose last build copied the native DLL into three projects' output.
    small_repo(&e.repo, 1);
    write(e.repo.join("App.sln"), "");
    write(e.repo.join(".gitignore"), "bin/\nobj/\n.vs/\n");
    git(&e.repo, &["add", "-A"]);
    git(&e.repo, &["commit", "-qm", "dotnet"]);
    let assets = serde_json::json!({
        "libraries": { "Fake.Native/1.0.0": { "type": "package", "path": "fake.native/1.0.0" } },
        "packageFolders": { format!("{}\\", cache.display()): {} },
    });
    write(e.repo.join("src/A/obj/project.assets.json"), assets.to_string());
    let copies: Vec<PathBuf> = ["A", "B", "C"].iter().map(|p| e.repo.join(format!("src/{p}/bin/fake.dll"))).collect();
    for c in &copies {
        write(c.clone(), &dll);
    }
    e.ok(&["enroll"]);
    e.ok(&["golden", "add", "app"]);

    let show = e.json(&["packages", "show"]);
    assert_eq!(show[0]["on_drive"], false, "{show}");
    assert!(e.err(&["dedupe", "--dry-run"]).contains("not on the Dev Drive"));

    let m = e.json(&["packages", "move"]);
    assert_eq!(m["packages"], 1, "{m}");
    assert!(std::fs::read_to_string(&config).unwrap().contains(&cache_on_drive.display().to_string()));
    assert!(cache_on_drive.join("fake.native/1.0.0/.nupkg.metadata").exists());
    assert_eq!(e.json(&["packages", "show"])[0]["on_drive"], true);

    // Main checkout, base checkout and its ready-made clone each have three copies.
    let dry = e.json(&["dedupe", "--dry-run"]);
    assert!(dry["files"].as_u64().unwrap() >= 6, "{dry}");
    let before = mtime(&copies[0]);
    let done = e.json(&["dedupe"]);
    assert_eq!(done["files"], dry["files"], "{done}");
    assert_eq!(std::fs::read(&copies[0]).unwrap(), dll);
    assert_eq!(mtime(&copies[0]), before, "times stay");
    assert_eq!(e.json(&["dedupe", "--dry-run"])["files"], 0, "nothing is left to share");
    for g in e.json(&["status"])["repos"][0]["goldens"].as_array().unwrap() {
        assert_eq!(git(Path::new(g["path"].as_str().unwrap()), &["status", "--porcelain"]), "", "the base checkout stays clean");
    }
    let s = e.json(&["status", "--measure"]);
    let p = s["breakdown"]["packages"].as_u64().unwrap();
    assert!((3 * MB..4 * MB).contains(&p), "the cache on the drive: {}", s["breakdown"]);
    // The copies in the main checkout are clones of the cache now.
    assert!(s["breakdown"]["checkouts"].as_u64().unwrap() < 3 * MB, "{}", s["breakdown"]);

    std::fs::remove_file(&config).unwrap();
    wtm_core::cow::remove_tree(&cache_on_drive.join("fake.native")).unwrap();
    e.stop();
    let _ = wtm_core::cow::remove_tree(&away);
}
