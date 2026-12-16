# Cleanup rules

A background process removes old worktrees so the Dev Drive doesn't fill up.

## What is removed, and when

A worktree is removed when:

- its agent's session (Claude Code, or Codex started with `wtm codex`) ended over an hour ago,
- its branch is merged,
- it has been idle for 48 hours, or
- (least recently used first) its repo is over its space limit, or the drive's free space runs out.

Pinned worktrees, worktrees with a running program, and recently used ones stay.
`wtm gc --dry-run` shows what would go, and why.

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
