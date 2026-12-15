# wtm

**Ready-built git worktrees for coding agents, on Windows.**

When a coding agent starts work in a new git worktree, it usually rebuilds everything first and
takes a full copy of the repo on disk. wtm (Worktree Manager) gives it a worktree that is already
built, in seconds, at little disk cost, and cleans up after it.

<!-- screenshot: the app's repo view -->

## How it works

- **Base checkouts.** wtm keeps one checkout per long-lived branch on a Windows Dev Drive, with the
  build output your main checkout has (`bin`, `obj`, `node_modules`, …).
- **Block clones.** Each new worktree is a ReFS block clone of a base checkout: unchanged files share
  their disk space, and the build output is already there.
- **Housekeeping.** A background process removes worktrees whose session ended, whose branch is
  merged or that sat idle, keeping uncommitted work in an archive for 14 days, and keeps each repo
  within a space limit.
- **Claude Code integration.** Hooks make `claude --worktree <name>` get its worktree from wtm.

## Requirements

- Windows 11
- [Git for Windows](https://git-scm.com/download/win)
- [Claude Code](https://claude.com/claude-code), for the agent integration (wtm's own commands work without it)

## Install

1. Download `wtm-<version>-win-x64.zip` from the [latest release](https://github.com/levi218/git-wtm/releases/latest)
   and unpack it to a folder that stays where it is, for example `C:\Tools\wtm`.
2. Start `wtm-tray.exe` and choose **Add repo**. The wizard shows every command it would run and
   changes nothing until you press **Start**. Creating the Dev Drive asks for admin rights once;
   your original folder isn't changed.
3. Work in the copy on the Dev Drive from then on.

wtm updates itself from GitHub releases. The programs aren't signed, so Windows may warn about them.
More in [Installation and updates](https://github.com/levi218/git-wtm/wiki/Installation-and-updates).

## Usage

```powershell
claude --worktree fix-login   # Claude Code asks wtm for the worktree
wtm create fix-login          # or make one yourself; prints its path
wtm status                    # repos, base checkouts, worktrees and what each really costs
wtm pin fix-login             # never remove it automatically
wtm remove fix-login          # archive uncommitted work, then delete it
wtm archive restore <id>      # get archived work back
```

Add `--json` for scripts. All commands: [Commands](https://github.com/levi218/git-wtm/wiki/Commands).

## Safety

- Files that git tracks are never changed or added. Git settings go to `.git/config`.
- Uncommitted work is archived before a worktree is removed; branches with new commits stay.
- A base checkout whose `git status` isn't clean is never cloned.
- Worktrees wtm didn't make are never removed automatically.
- The process that asked for a removal, and its parents, are never stopped.

## Documentation

The [wiki](https://github.com/levi218/git-wtm/wiki) has the details:

- [Cleanup rules](https://github.com/levi218/git-wtm/wiki/Cleanup-rules): what is removed and when, space limits, the archive
- [Build output](https://github.com/levi218/git-wtm/wiki/Build-output): what a base checkout carries, .NET tips
- [Dev Drive](https://github.com/levi218/git-wtm/wiki/Dev-Drive): shrinking and growing the drive
- [Virus scanners](https://github.com/levi218/git-wtm/wiki/Virus-scanners): when cloning is slow

## Building from source

```powershell
cargo build --release -p wtm -p wtm-tray
```

Tests and their disk budget: [TESTING.md](TESTING.md). Releasing: [Releasing](https://github.com/levi218/git-wtm/wiki/Releasing).

## License

[GPL-3.0-only](LICENSE)
