# Codex

[Codex](https://developers.openai.com/codex) can't ask another program for its worktree: its hooks
start and end sessions, but none of them makes a worktree. So wtm works with it the other way round.

## The Codex CLI

`wtm codex` makes the worktree first and starts Codex in it:

```powershell
wtm codex fix-login                      # make (or reuse) the worktree fix-login, start Codex in it
wtm codex fix-login -- --model gpt-5     # anything after -- goes to Codex
wtm codex fix-login --branch my-branch   # check out a branch of your own instead of codex/fix-login
```

- The worktree is a ready-built clone like any other, on a new branch `codex/<name>` (the prefix the
  Codex app uses), starting at the main branch.
- While Codex runs, the app shows the worktree as made by **Codex**, with its session open, and the
  cleanup never removes it.
- When Codex exits, for whatever reason, wtm records the end of the session. As with a Claude Code
  worktree, it stays until it is idle, merged or deleted; with `remove_after_session` on, it is removed
  `session_grace_minutes` (an hour by default) after that, unless someone works in it after that. See [Cleanup rules](Cleanup-rules.md).
- `wtm codex <name>` with a name that exists goes back to that worktree and opens a new session in it.

wtm looks for `codex.exe`, `codex.cmd` or `codex.bat` on PATH (npm installs `codex.cmd`), and in
`%APPDATA%\npm`. Set `WTM_CODEX` to the full path of the program to use another one.

## The Codex app, and Codex in general

In the Codex app's **Worktree** mode the app makes the worktree itself, with a full checkout, and
offers no way to hand that to another program. So instead, Codex is told to get its worktree from wtm:

```powershell
wtm install codex
```

This adds a short section to Codex's global instructions, `AGENTS.md` in `%USERPROFILE%\.codex`
(or `CODEX_HOME`; `AGENTS.override.md` if you use one). It tells Codex: before changing files in a
repo, run `wtm create --agent codex <task-name>` there, and do the whole task in the path it prints.
`create --agent codex` makes a ready-built worktree on branch `codex/<task-name>`, or gives the same one
back when the task goes on. In a repo wtm doesn't manage the command fails, and Codex works as usual.

It also adds the wtm root to `sandbox_workspace_write.writable_roots` in Codex's `config.toml`, so Codex's
sandbox may write in the worktrees. If your `config.toml` uses permission profiles (`default_permissions`),
wtm leaves it alone and says so: give Codex write access to the wtm root in your profile instead.

Then, in the Codex app, start tasks in **Local** mode, not Worktree mode: Codex starts in your checkout
and moves to a wtm worktree by itself, so the app makes no checkout of its own. The CLI works the same
way when it is started in the repo.

These worktrees are made by **Codex** in the app's table, and the usual [cleanup rules](Cleanup-rules.md)
apply: removed once merged, or after being idle too long, with uncommitted work archived first.

You can also do both from the app: **Settings**, **Codex**, **Install instructions** (or **Uninstall instructions**).

`wtm uninstall codex` takes out the instructions and the writable root again (only a root that wtm added).
Running `wtm install codex` again brings the instructions up to date, for example after moving wtm.

### Codex's sandbox

The worktree itself is made by the wtm daemon, so the sandbox only has to let Codex do two things:

- write in the wtm root, where the worktrees are (`wtm install codex` allows that, see above), and
- run `wtm` itself, which talks to the daemon through a named pipe (`\\.\pipe\wtm-…`) and, if the
  daemon isn't running yet, starts it and writes its log in `%USERPROFILE%\.config\wtm` (or `WTM_HOME`).

A restricted sandbox (`workspace-write` on Windows, for example) can block the second. `wtm` then fails
with `Access is denied. (os error 5)`, names what it couldn't open, and adds that the sandbox is the
likely cause; `wtm status` and `wtm config` fail the same way, while `wtm --help` works. Nothing is wrong
with the installation, and no admin rights are needed: run the command outside the sandbox. The
instructions tell Codex to do just that, by asking for approval to run `wtm create` unsandboxed,
rather than giving up on wtm and working in the checkout it started in. Once approved, the command
makes the worktree, and running it again with the same name gives the same one back.

### Worktrees the Codex app makes itself

Worktrees made in the app's Worktree mode (under `%USERPROFILE%\.codex\worktrees`, or the app's
**Worktree root**) are full checkouts. wtm lists them under **Not managed by Worktree Manager** and never
removes them by itself; the Codex app cleans them up.
