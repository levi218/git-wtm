# Commands

Add `--json` to any command for output meant for scripts. The earlier names `wtm golden` and `wtm trash`
still work as `wtm base` and `wtm archive`.

## Worktrees

| Command | What it does |
|---|---|
| `wtm create <name>` | make a worktree and print its path |
| `wtm codex <name> [-- <codex args>]` | make or reuse a worktree and start Codex in it (see [Codex](Codex.md)) |
| `wtm install codex` / `wtm uninstall codex` | tell Codex (app and CLI) to make its worktrees with wtm (see [Codex](Codex.md)) |
| `wtm create --agent codex <name>` | what those instructions have Codex run: the worktree for a task, made or given back |
| `wtm remove <name>` | stop what runs in it, keep uncommitted work in the archive, delete it |
| `wtm pin <name>` / `wtm unpin <name>` | never / again remove a worktree automatically |
| `wtm remove-stray <folder>` | delete a worktree git has but wtm didn't make; its changes go to the archive first |

## Looking around

| Command | What it does |
|---|---|
| `wtm status` | repos, base checkouts, worktrees, what each one really costs, whether it is still in use ([Is a worktree done?](Cleanup-rules.md#is-a-worktree-done)), and what takes the rest of the drive |
| `wtm status --measure` | measure all of that now, and ask git and the pull requests right away, instead of using the background loop's numbers |
| `wtm fetch` | `git fetch`, so `wtm status` and the app show how many commits each base checkout is behind |
| `wtm gc --dry-run` | show what housekeeping would remove, and why |
| `wtm metrics` | how long creating, deleting, base checkout builds and fetches took |
| `wtm log` | what wtm did |

## Base checkouts and the archive

| Command | What it does |
|---|---|
| `wtm base refresh <repo>` | bring a base checkout to the newest commit, with the build output of your main checkout |
| `wtm archive list` | uncommitted work kept from removed worktrees |
| `wtm archive restore <id>` | get it back |

## Setup and settings

| Command | What it does |
|---|---|
| `wtm setup --main <solution>` | pick a .NET main solution or project (see [Build output](Build-output.md)) |
| `wtm repo quota <repo> <GB>` | a repo's worktree space limit (see [Cleanup rules](Cleanup-rules.md)) |
| `wtm config <key> <value>` | machine settings, such as `clone_threads`, `max_processes`, `spare_worktrees`, `away_minutes`, `auto_update`, `remove_after_session` |
| `wtm bench` | times cloning with 4 to 64 threads, to pick `clone_threads` |
| `wtm install claude` / `wtm uninstall claude` | the hooks in `~/.claude/settings.json` |
| `wtm update` / `wtm update --check` | install the newest release from GitHub / only look |
| `wtm packages show` | where each .NET repo's NuGet package cache is, and whether it's on the Dev Drive |
| `wtm packages move` | keep NuGet packages on the Dev Drive, and copy in the ones the repos use (see [Dev Drive](Dev-Drive.md#package-caches)) |
| `wtm dedupe [--dry-run] [--worktrees]` | make package files in build output share the cache's blocks |
| `wtm git-maintenance [--repo <repo>]` | delete stale git cleanup locks and let git merge its packs (see [Dev Drive](Dev-Drive.md#gits-own-cleanup)) |

## Dev Drive

| Command | What it does |
|---|---|
| `wtm drive status` | size of the Dev Drive's file |
| `wtm drive compact` | give unused space back |
| `wtm drive resize <GB>` | make the Dev Drive bigger (asks for admin rights; it can't shrink) |
| `wtm drive enable-compact <file.vhdx>` / `disable-compact` | register or remove the task that compacts without an admin prompt |

See [Dev Drive](Dev-Drive.md).
