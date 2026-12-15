# wtm: ready-built git worktrees for coding agents

wtm (Worktree Manager) keeps one checkout per long-lived branch (a *base checkout*) on a Windows Dev Drive, with the build output
your main checkout has. Each new worktree is a block clone of it: unchanged files share their disk
space, and the build output is already there. A background process removes old worktrees to stay within a space limit.

This is the MVP: Windows 11 and Claude Code.

## Start

1. Download `wtm-0.2.0-win-x64.zip` from the [latest release](https://github.com/levi218/git-wtm/releases/latest) and unpack it to a folder that stays where it is, for example `C:\Tools` (giving `C:\Tools\wtm`).
2. Start `wtm-tray.exe` and choose **Add repo**. The wizard inspects the repo, shows every command it
   would run, and changes nothing until you press **Start**. Creating a Dev Drive asks for admin
   rights once. Your original folder isn't changed.
3. Use the copy on the Dev Drive from then on. `claude --worktree <name>` now gets its worktree from wtm.

The programs aren't signed, so Windows may warn about them.

### Updates

The tray app looks for a new [release](https://github.com/levi218/git-wtm/releases) a minute after it
starts and twice a day after that. While its window is closed it installs the release by itself and
starts again; while the window is open, it shows a button instead. **Settings → Updates** turns
the automatic install off (`wtm config auto_update false`), and `wtm update` updates from the command line
(`--check` only looks). The download must match the SHA-256 GitHub publishes for it. The new files take
the place of the old ones in the wtm folder, and the daemon restarts once no work is going on.
To release, raise `version` in `Cargo.toml`, then publish a release on GitHub with the tag `v<version>`.
A workflow builds `wtm-<version>-win-x64.zip` and attaches it a few minutes later; until then, wtm doesn't see the release.

wtm needs [Git for Windows](https://git-scm.com/download/win), or another `git.exe`. It looks on `PATH`,
in the `PATH` saved in Windows settings, and in Git for Windows' install folders, so git installed
while wtm is running is found without a restart. A `git.cmd` wrapper or a PowerShell alias isn't enough.

## Everyday commands

| | |
|---|---|
| `wtm create fix-login` | make a worktree and print its path |
| `wtm remove fix-login` | stop what runs in it, keep uncommitted work in the archive, delete it |
| `wtm status` | repos, base checkouts, worktrees, and what each one really costs |
| `wtm pin` / `wtm unpin` | never / again remove a worktree automatically |
| `wtm gc --dry-run` | show what housekeeping would remove, and why |
| `wtm fetch` | `git fetch`, so `wtm status` and the app show how many commits each base checkout is behind |
| `wtm remove-stray <folder>` | delete a worktree git has but wtm didn't make; its changes go to the archive first |
| `wtm metrics`, `wtm log` | how long creating, deleting, base checkout builds and fetches took; what wtm did |
| `wtm bench` | times cloning with 4 to 64 threads, to pick `clone_threads` |
| `wtm archive list`, `wtm archive restore <id>` | get uncommitted work back |
| `wtm base refresh <repo>` | bring a base checkout to the newest commit, with the build output of your main checkout |
| `wtm drive status`, `wtm drive compact` | size of the Dev Drive's file; give unused space back |
| `wtm drive resize <GB>` | make the Dev Drive bigger (asks for admin rights; it can't shrink) |
| `wtm install claude`, `wtm uninstall claude` | the hooks in `~/.claude/settings.json` |
| `wtm update`, `wtm update --check` | install the newest release from GitHub |

Add `--json` for scripts. The earlier names `wtm golden` and `wtm trash` still work.

## What is removed, and when

Worktrees are removed when their Claude session ended over an hour ago, when their branch is merged,
after 48 idle hours, or (least recently used first) when their repo is over its space limit or the drive's free
space runs out.
Pinned worktrees, worktrees with a running program, and recently used ones stay. Uncommitted work
is archived for 14 days first, and branches with new commits stay in the repo.

Each repo has its own worktree space limit: the space its worktrees may use for files they don't share with
its base checkout, mostly rebuilt output. The wizard suggests room for five worktrees that rebuild everything, or what the
drive has left after the copy, the base checkouts and the other repos' limits. Base checkouts and the archive aren't
counted. Change it in the repo's settings or with `wtm repo quota <repo> <GB>`.

The archive holds what git can't give back: changes to tracked files, new files and commits on no branch.
Files git ignores, such as build output or a local `.env`, are deleted with the worktree.

## Worktrees wtm didn't make

If Claude Code makes a worktree without wtm's hooks, or you run `git worktree add` yourself, git has a
full checkout that wtm doesn't manage. The app marks the repo with a warning and lists these under **Not managed by Worktree Manager**, with their size
(measured in the background) and whether they have changes, and `wtm status` shows them too. wtm never
removes them by itself; **Delete** stops what runs in one, keeps its uncommitted work in the archive and
leaves its branch alone.

## When a virus scanner slows cloning

A virus scanner such as CrowdStrike Falcon looks at every file a clone creates, even on a Dev Drive,
whose performance mode only applies to Microsoft Defender. A tree of a few hundred thousand files
can then take minutes to clone. wtm works around it in two ways:

- **Ready-made worktrees.** wtm keeps one clone of each base checkout ready (`spare_worktrees`, default
  1), made in the background. Creating a worktree moves it into place and only runs the git steps,
  so it takes seconds; a new one is made in the background straight after. A second create in a row
  clones as before. Each spare costs up to 4 KB a file, and spares are deleted before any worktree when
  the drive runs low.
- **More threads.** If the scanner, not the disk, is the limit, more files at once help. Run
  `wtm bench`, then `wtm config clone_threads <the fastest>`.

The real fix is an exclusion for the Dev Drive's folder in the scanner's policy, which your security
team sets. Ask for one that covers file writes (for Falcon: a sensor visibility exclusion), not just
on-demand scans.

## Build output

wtm builds nothing by itself. A base checkout starts as a clone of your main checkout: the committed files plus
everything git ignores, such as `bin`, `obj`, `node_modules` or a local `.env`. Uncommitted changes and
untracked files stay out. So build what you use in the main checkout, and new worktrees have it.

For .NET you can pick a main solution or project, in the wizard or with `wtm setup --main src/App.sln`.
MSBuild compiles again whenever a project's folder changes; wtm avoids that only for what it builds
itself. In a test with 24 projects, the first build in a new worktree took 12 s instead of 40 s, and
creating the worktree 14 s instead of 2.4 s. If the build fails, the base checkout is used anyway.
The repo's settings take any other build commands.

## The Dev Drive's file

If the Dev Drive is an expandable disk file, Windows never shrinks it by itself. wtm does:

- while you're away (no keyboard or mouse input for 5 minutes; `away_minutes` changes it), if more than 5 GB can be given back;
- as soon as nothing uses the Dev Drive, if the drive holding the file has under 10 GB free;
- with `wtm drive compact`, or **Shrink now** in the app.

The Dev Drive is offline for a short time meanwhile. If any file on it is open, nothing is changed.
This needs no admin prompt, because setup registers a scheduled task that can do only this. For a
Dev Drive you already have, run `wtm drive enable-compact <file.vhdx>` once; `wtm drive
disable-compact` takes the task away again.

To make the Dev Drive bigger, use **Settings → Dev Drive** or `wtm drive resize <GB>`. Windows asks for
admin rights; an expandable file takes no extra space until it is used. ReFS can't shrink, so the size only grows.

## Rules it keeps

- Files that git tracks are never changed or added. Git settings go to `.git/config`.
- A base checkout whose `git status` isn't clean is never cloned.
- The process that asked for a removal, and its parents, are never stopped.

## Good to know

- .NET writes the commit hash into every assembly. A worktree on another commit than its base checkout
  therefore compiles everything once. wtm refreshes base checkouts while you're away to keep this rare, or
  set the environment variable `IncludeSourceRevisionInInformationalVersion=false`.
- ReFS can't share the last, partly filled 4 KB block of a file, so a worktree with 20,000 files costs
  about 80 MB even when nothing is changed.
- Breakpoints: debug symbols in cloned build output name the base checkout's folder until a project is
  rebuilt, unless the repo sets `PathMap`.

## Build and test

Rust (`cargo build --release -p wtm -p wtm-tray`). See [TESTING.md](TESTING.md).

## License

[GNU General Public License v3.0](LICENSE) (GPL-3.0-only).
