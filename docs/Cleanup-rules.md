# Cleanup rules

A background process removes old worktrees so the Dev Drive doesn't fill up.

## What is removed, and when

A worktree is removed when:

- its branch is merged,
- it has been idle for 48 hours, or
- (least recently used first) its repo is over its space limit, or the drive's free space runs out.

Pinned worktrees, worktrees with a running program, and recently used ones stay.
`wtm gc --dry-run` shows what would go, and why.

## Is a worktree done?

The app's **Status** column, and a line under each worktree in `wtm status`, say whether a worktree is
still in use:

- its agent session hasn't ended,
- a program runs in it,
- it has uncommitted changes,
- it has commits that are on no remote branch and not in the main branch, or
- its pull request is open or a draft.

Each shows as an icon; hover over one to see what it means. With none of them a green check says **Safe to delete**
(**Merged, safe to delete** once its branch or PR is merged). The PR icon opens the pull request. git is asked every two minutes in the background;
`wtm status --measure` asks right away.

Pull requests come from the command-line tool of where the repo's `origin` points, matched to worktrees by branch.
wtm asks at most every five minutes per repo; without the tool, or signed out, the column shows the rest.

- **GitHub**: the [GitHub CLI](https://cli.github.com/), `gh pr list`. Sign in with `gh auth login`.
- **Azure DevOps** (`dev.azure.com` or `*.visualstudio.com`, HTTPS or SSH): the [Azure CLI](https://learn.microsoft.com/cli/azure/)
  with its `azure-devops` extension, `az repos pr list`. Set it up with `az extension add --name azure-devops` and `az login`.
  The organization, project and repo are taken from the remote's URL.

`wtm --json status` has all of this under each worktree's `health`.

## When an agent session ends

By default a worktree Claude Code made stays after its session ends, even when Claude Code asks to
remove it as it exits. The same goes for a worktree Codex made through `wtm codex`. The idle limit and the other rules above still apply. The worktree list shows
each agent worktree's session as an icon: green while the session runs, grey once it has ended.

To have these worktrees deleted when their session ends, turn on **Delete when an agent session ends**
in Settings, or run `wtm config remove_after_session true`. A worktree is then deleted an hour
(`session_grace_minutes`) after its session ended, unless someone worked in it after that.

## Space limits

Each repo has its own worktree space limit: the space its worktrees may use for files they don't share with
its base checkout, mostly rebuilt output. Base checkouts and the archive aren't counted.

The wizard suggests room for five worktrees that rebuild everything, or what the drive has left after the copy,
the base checkouts and the other repos' limits. Change it in the repo's settings or with `wtm repo quota <repo> <GB>`.

## The archive

Before a worktree is removed, wtm archives what git can't give back: changes to tracked files, new files and
commits on no branch. The archive keeps them for 14 days (`wtm archive list`, `wtm archive restore <id>`).
Branches with new commits stay in the repo.

Files git ignores, such as build output or a local `.env`, are deleted with the worktree.

## Worktrees wtm didn't make

If Claude Code makes a worktree without wtm's hooks, or you run `git worktree add` yourself, git has a
full checkout that wtm doesn't manage. The app marks the repo with a warning and lists these under
**Not managed by Worktree Manager**, with their size (measured in the background) and whether they have
changes; `wtm status` shows them too.

wtm never removes them by itself. **Delete** in the app, or `wtm remove-stray <folder>`, stops what runs in one,
keeps its uncommitted work in the archive and leaves its branch alone.
