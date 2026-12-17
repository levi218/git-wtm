# Dev Drive

wtm keeps base checkouts and worktrees on a Dev Drive, formatted with ReFS, so a clone shares disk
space with its source through block cloning.

## Shrinking the disk file

If the Dev Drive is an expandable disk file (`.vhdx`), Windows never shrinks it by itself. wtm does:

- while you're away (no keyboard or mouse input for 5 minutes; `away_minutes` changes it), if more than 5 GB can be given back;
- as soon as nothing uses the Dev Drive, if the drive holding the file has under 10 GB free;
- with `wtm drive compact`, or **Shrink now** in the app.

The Dev Drive is offline for a short time meanwhile. If any file on it is open, nothing is changed.

This needs no admin prompt, because setup registers a scheduled task that can do only this. For a
Dev Drive you already have, run `wtm drive enable-compact <file.vhdx>` once; `wtm drive disable-compact`
takes the task away again.

## Making it bigger

Use **Settings → Dev Drive** or `wtm drive resize <GB>`. Windows asks for admin rights; an expandable
file takes no extra space until it is used. ReFS can't shrink, so the size only grows.

## What a worktree really costs

ReFS can't share the last, partly filled 4 KB block of a file, so a worktree with 20,000 files costs
about 80 MB even when nothing is changed. `wtm status` shows each worktree's own and shared size.

Every copy of a tree also costs ReFS metadata, even when it shares all its data: about 1 GB per copy
of a tree of 200,000 files.

When a worktree is deleted, the blocks it shared with its siblings become theirs alone, so their own
sizes go up. wtm measures them again within a minute or so.

## What uses the drive

The bar at the top of the app splits the used space into:

- **Worktrees**: what deleting all of them would free, as above.
- **Base checkouts**: the base checkouts and their ready-made clones.
- **Repos**: the main checkouts and their `.git` folders.
- **NuGet cache**: a package cache on the Dev Drive.
- **Other**: file system metadata, the archive, worktrees wtm didn't make, sizes not measured yet,
  and anything else on the drive.

Clones share blocks, so each block counts once, for the first of these that uses it: package cache,
git data, main checkouts, base checkouts. A block that a base checkout shares with worktrees counts
for the base checkout, because deleting the worktrees wouldn't free it. wtm measures the parts every
half hour in the background; `wtm status --measure` or **Settings → What uses the Dev Drive** does it
at once. It reads every file of the main and base checkouts, so it takes a while for large trees.

## Package caches

MSBuild copies each NuGet package file a project uses into the project's build output. A copy within
the Dev Drive is a block clone, but a copy from the default cache, `%USERPROFILE%\.nuget\packages` on
C:, is a full copy. A solution with many projects then stores the same native DLL dozens of times, in
the main checkout and in each base checkout.

`wtm packages move`, the wizard's **Put the NuGet package cache on the Dev Drive**, or the button
under **Settings → What uses the Dev Drive**:

1. writes `NuGet.Config` at the root of the Dev Drive with `globalPackagesFolder` set to
   `<drive>:\.nuget\packages`. NuGet reads config files from the folders above a project, so this
   covers every repo on the drive and nothing elsewhere. An existing file there is kept as
   `NuGet.Config.wtm-backup`;
2. copies the packages the repos' last restore used, from their `obj\project.assets.json`, into the
   new cache, so nothing has to be downloaded again.

A `NuGet.Config` closer to a repo that sets its own `globalPackagesFolder`, or the `NUGET_PACKAGES`
environment variable, wins over this file; wtm says so when it finds one.

Build output made before still holds full copies. `wtm dedupe` (or **Share package files in build
output**) replaces each file in the main checkouts, base checkouts and ready-made clones that is byte
for byte the same as a file in the cache with a clone of it, keeping its times. Files that are open,
read-only or change meanwhile are left as they are. Add `--worktrees` for worktrees too, and
`--dry-run` to see what it would give back first.

## Git's own cleanup

A stale `objects\maintenance.lock` or `gc.pid` in a repo's `.git` folder, such as one left by a run
that died or copied along with the folder, stops git from cleaning up its object store, and packs
pile up. wtm warns about one in the app and in `wtm status`, and setup leaves them out of the copy.

**Clean up git data** under **Settings → What uses the Dev Drive** (shown for a repo with such a lock
or many pack files) and
`wtm git-maintenance` delete such locks, unless a git command runs in the repo, and then run
`git maintenance run --task=loose-objects --task=incremental-repack`. That merges small packs with
little room besides what it merges; wtm refuses to start it when it could take the drive below
`free_floor_gb`. `git repack -d --cruft` does more, but needs room for a second copy while it runs.
