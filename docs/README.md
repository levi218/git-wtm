# wtm documentation

wtm (Worktree Manager) keeps ready-built git worktrees for coding agents on a Windows Dev Drive.
The [README](../README.md) covers installing and first steps; these pages cover the rest.

- [Installation and updates](Installation-and-updates.md): requirements, where to put wtm, self-update
- [Commands](Commands.md): every command
- [Codex](Codex.md): `wtm codex <name>` starts Codex in a ready-built worktree
- [Cleanup rules](Cleanup-rules.md): what is removed and when, space limits, the archive, worktrees wtm didn't make
- [Build output](Build-output.md): what a base checkout carries, .NET main solutions, things that trigger rebuilds
- [Dev Drive](Dev-Drive.md): shrinking and growing the drive's disk file, ReFS block sharing
- [Virus scanners](Virus-scanners.md): when cloning is slow, and what helps
- [Benchmark](Benchmark.md): wtm against plain git worktrees on a real .NET repo
- [Releasing](Releasing.md): for maintainers
