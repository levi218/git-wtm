# Tests and their disk budget

Everything, toolchains included, has to fit in **30 GB on D:**.

| What | Budget |
|---|---|
| `.tools/` (Rust, LLVM-MinGW, .NET SDK, crates, NuGet) | 5 GB |
| `target/` (debug info is reduced, no incremental cache) | 8 GB |
| `testdrive/wtm-test.vhdx` | 12 GB |
| Reserve | 5 GB |

A Dev Drive can't be smaller than 50 GB, so the test drive is an *expandable* disk: 51 GB on
paper, but the file only takes what was written to it. Windows never shrinks that file, so its
size is what counts; `wtm drive compact` gives space back. Before each test, `guard()` adds the most that test could write **if block
cloning failed and made full copies**, and refuses to run it past 12 GB.

| Suite | Data | Worst case | Command |
|---|---|---|---|
| `lifecycle`, `claude_and_setup` | 60 files + 1-4 MB build output per test | 0.6 GB | `cargo test -p wtm` |
| `accounting` | 80 MB tree; compares with the volume's free space | 0.6 GB | included above |
| `heavy`: .NET | 24 projects, 480 source files, no PathMap or other help | 0.5 GB | `cargo test -p wtm --test heavy -- --ignored --test-threads=1 --nocapture` |
| `heavy`: scale | 20,000 files, 600 MB tree, 10 worktrees | 1.8 GB, then 0.7 GB per worktree; checked before each | same |
| GUI | drives the real tray app through WebView2 | 0.4 GB | `node app/test/gui.mjs` |

Run `. .tools/env.sh` in Git Bash first. `WTM_TEST_ROOT` (default `W:\t`) must be on ReFS, and
`WTM_TEST_DISK` names the disk file to watch.

The suites run the real `wtm.exe` with their own daemon, settings and Claude settings file
(`WTM_HOME`, `WTM_CLAUDE_SETTINGS`), so they never touch yours. `WTM_TEST_CLOCK` moves the
daemon's clock and `WTM_FAILPOINT` makes it crash at a named step.

To recreate the drive, run `testdrive/create-testdrive.ps1` as administrator. After a reboot,
attach it again (as administrator): `Mount-DiskImage D:\WTM\testdrive\wtm-test.vhdx`.

`compact` (`cargo test -p wtm --test compact -- --ignored --nocapture`, worst case 3.2 GB) takes the
whole test drive offline, so run it alone, and only after `wtm drive enable-compact`.
