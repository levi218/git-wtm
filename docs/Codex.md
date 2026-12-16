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
- When Codex exits, for whatever reason, wtm records the end of the session. The worktree is then removed
  after the same grace period as a Claude Code worktree (`session_grace_minutes`, an hour by default),
  unless someone works in it after that. See [Cleanup rules](Cleanup-rules.md).
- `wtm codex <name>` with a name that exists goes back to that worktree and opens a new session in it.

wtm looks for `codex.exe`, `codex.cmd` or `codex.bat` on PATH (npm installs `codex.cmd`), and in
`%APPDATA%\npm`. Set `WTM_CODEX` to the full path of the program to use another one.

## The Codex app

The Codex app always makes a new task's worktree itself; there is no way to hand that to another
program. It does run a **setup script** in each new worktree, and that is where wtm comes in: the script
turns the app's worktree into a ready-built one.

Once per project:

1. In the Codex app, open **Settings > Worktrees** and set **Worktree root** to a folder on the Dev Drive,
   for example `W:\codex`. The app's worktrees can only share space with a base checkout on the same drive.
2. In the app's settings, open the project's local environment and make its setup script, or its
   Windows setup script, `wtm codex --setup`. Use the full path, such as `C:\Tools\wtm\wtm.exe codex --setup`,
   if wtm isn't on PATH. You can check the generated file in `.codex` into the repo.

Then, each time the app makes a worktree, `wtm codex --setup`:

- puts aside what the app put in it that git doesn't have yet: changes it carried over from your checkout,
  and files from `.worktreeinclude`;
- replaces the rest with a block clone of the closest base checkout, build output included, and checks out
  the commit the app chose;
- puts the app's files back on top, and registers the worktree. The app shows it as made by **Codex app**.

The Codex app still owns these worktrees: it deletes them when you archive the task or it has too many.
wtm counts their space but never removes them by itself; once the app has deleted one, wtm forgets it.

Off the Dev Drive the script fails with a message that says to change the worktree root, and the
worktree stays as the app made it. Worktrees the app made before you set this up are listed under
**Not managed by Worktree Manager**, like any other full checkout.
