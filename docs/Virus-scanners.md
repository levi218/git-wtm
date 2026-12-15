# Virus scanners

A virus scanner such as CrowdStrike Falcon looks at every file a clone creates, even on a Dev Drive,
whose performance mode only applies to Microsoft Defender. A tree of a few hundred thousand files
can then take minutes to clone. wtm works around it in two ways.

## Ready-made worktrees

wtm keeps one clone of each base checkout ready (`spare_worktrees`, default 1), made in the background.
Creating a worktree moves it into place and only runs the git steps, so it takes seconds; a new one is
made in the background straight after. A second create in a row clones as before.

Each spare costs up to 4 KB a file, and spares are deleted before any worktree when the drive runs low.

## More threads

If the scanner, not the disk, is the limit, more files at once help. Run `wtm bench`, then
`wtm config clone_threads <the fastest>`.

## The real fix

An exclusion for the Dev Drive's folder in the scanner's policy, which your security team sets.
Ask for one that covers file writes (for Falcon: a sensor visibility exclusion), not just on-demand scans.
