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
