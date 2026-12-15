# Installation and updates

## Requirements

- Windows 11 (Dev Drive and ReFS block cloning).
- [Git for Windows](https://git-scm.com/download/win), or another `git.exe`. wtm looks on `PATH`,
  in the `PATH` saved in Windows settings, and in Git for Windows' install folders, so git installed
  while wtm is running is found without a restart. A `git.cmd` wrapper or a PowerShell alias isn't enough.
- Claude Code, for the agent integration. wtm itself works without it.

## Installing

Download `wtm-<version>-win-x64.zip` from the [latest release](https://github.com/levi218/git-wtm/releases/latest)
and unpack it to a folder that stays where it is, for example `C:\Tools` (giving `C:\Tools\wtm`).
The tray app updates the files in that folder, so don't run it from Downloads.

The programs aren't signed, so Windows may warn about them.

## Adding a repo

Start `wtm-tray.exe` and choose **Add repo**. The wizard inspects the repo, shows every command it
would run, and changes nothing until you press **Start**. Creating a Dev Drive asks for admin
rights once. Your original folder isn't changed: wtm copies it to the Dev Drive, and you use that copy from then on.

The wizard also installs the Claude Code hooks (`WorktreeCreate`, `WorktreeRemove`, `SessionEnd`) in
`~/.claude/settings.json`, keeping a backup. `wtm install claude` and `wtm uninstall claude` do the same by hand.

## Updates

The tray app looks for a new [release](https://github.com/levi218/git-wtm/releases) a minute after it
starts and twice a day after that. While its window is closed it installs the release by itself and
starts again; while the window is open, it shows a button instead.

- **Settings → Updates** turns the automatic install off (`wtm config auto_update false`).
- `wtm update` updates from the command line; `wtm update --check` only looks.

The download must match the SHA-256 GitHub publishes for it. The new files take the place of the
old ones in the wtm folder, and the daemon restarts once no work is going on.
