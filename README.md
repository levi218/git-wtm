<p align="center">
  <img src="docs/images/icon.png" width="96" alt="wtm icon">
</p>

<h1 align="center">wtm</h1>

<p align="center">
  <b>Ready-built git worktrees for coding agents, on Windows.</b>
</p>

<p align="center">
  <a href="https://github.com/levi218/git-wtm/releases/latest"><img src="https://img.shields.io/github/v/release/levi218/git-wtm" alt="Latest release"></a>
  <a href="https://github.com/levi218/git-wtm/releases"><img src="https://img.shields.io/github/downloads/levi218/git-wtm/total" alt="Downloads"></a>
  <img src="https://img.shields.io/badge/platform-Windows%2011-0078D4" alt="Platform: Windows 11">
  <a href="LICENSE"><img src="https://img.shields.io/github/license/levi218/git-wtm" alt="License: GPL-3.0"></a>
</p>

When a coding agent starts work in a new git worktree, it usually rebuilds everything first and
takes a full copy of the repo on disk. wtm (Worktree Manager) gives it a worktree that is already
built, in seconds, at little disk cost, and cleans up after it.

![The Worktree Manager app: a repo's worktrees with their own and shared size, and its base checkout](docs/images/repo.png)

## How it works

- **Base checkouts.** wtm keeps one checkout per long-lived branch on a Windows Dev Drive, with the
  build output your main checkout has (`bin`, `obj`, `node_modules`, …).
- **Block clones.** Each new worktree is a ReFS block clone of a base checkout: unchanged files share
  their disk space, and the build output is already there.
- **Housekeeping.** A background process removes worktrees whose branch is merged or that sat idle
  (and, if you turn it on, those whose Claude session ended), keeping uncommitted work in an archive
  for 14 days, and keeps each repo within a space limit.
- **Claude Code integration.** Hooks make `claude --worktree <name>` get its worktree from wtm.
- **Codex.** `wtm install codex` tells Codex, in the app and the CLI, to make its worktrees with wtm; `wtm codex <name>` starts the Codex CLI in one.

## Requirements

- Windows 11
- [Git for Windows](https://git-scm.com/download/win)
- [Claude Code](https://claude.com/claude-code) or [Codex](https://developers.openai.com/codex), for the agent integration (wtm's own commands work without them)

## Install

1. Download `wtm-<version>-win-x64.zip` from the [latest release](https://github.com/levi218/git-wtm/releases/latest)
   and unpack it to a folder that stays where it is, for example `C:\Tools\wtm`.
2. Start `wtm-tray.exe` and choose **Add repo**. The wizard shows every command it would run and
   changes nothing until you press **Start**. Creating the Dev Drive asks for admin rights once;
   your original folder isn't changed.
3. Work in the copy on the Dev Drive from then on.

<p align="center">
  <img src="docs/images/wizard.png" width="720" alt="The Add repo wizard listing every command it will run before you press Start">
</p>

wtm updates itself from GitHub releases. The programs aren't signed, so Windows may warn about them.
More in [Installation and updates](docs/Installation-and-updates.md).

## Usage

```powershell
claude --worktree fix-login   # Claude Code asks wtm for the worktree
wtm codex fix-login           # Codex starts in a worktree wtm made
wtm create fix-login          # or make one yourself; prints its path
wtm status                    # repos, base checkouts, worktrees and what each really costs
wtm pin fix-login             # never remove it automatically
wtm remove fix-login          # archive uncommitted work, then delete it
wtm archive restore <id>      # get archived work back
```

Add `--json` for scripts. All commands: [Commands](docs/Commands.md).

## Documentation

The [docs](docs/) have the details:

- [Cleanup rules](docs/Cleanup-rules.md): what is removed and when, space limits, the archive
- [Codex](docs/Codex.md): starting Codex in a wtm worktree
- [Build output](docs/Build-output.md): what a base checkout carries, .NET tips
- [Dev Drive](docs/Dev-Drive.md): shrinking and growing the drive
- [Virus scanners](docs/Virus-scanners.md): when cloning is slow
- [Benchmark](docs/Benchmark.md): space and build times on a real .NET repo

## Building from source

```powershell
cargo build --release -p wtm -p wtm-tray
```

Tests and their disk budget: [TESTING.md](TESTING.md). Releasing: [Releasing](docs/Releasing.md).

## License

[GPL-3.0-only](LICENSE)
