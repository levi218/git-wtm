# Build output

wtm builds nothing by itself. A base checkout starts as a clone of your main checkout: the committed files plus
everything git ignores, such as `bin`, `obj`, `node_modules` or a local `.env`. Uncommitted changes and
untracked files stay out. So build what you use in the main checkout, and new worktrees have it.

`wtm base refresh <repo>` brings a base checkout to the newest commit with your main checkout's build
output. wtm also refreshes base checkouts while you're away. The repo's settings take any other build
commands.

## .NET

You can pick a main solution or project, in the wizard or with `wtm setup --main src/App.sln`.
MSBuild compiles again whenever a project's folder changes; wtm avoids that only for what it builds itself.
In a test with 24 projects, the first build in a new worktree took 12 s instead of 40 s, and
creating the worktree 14 s instead of 2.4 s. If the build fails, the base checkout is used anyway.
In a real repo whose projects reference each other, the first build in a worktree still compiled
everything; see [Benchmark](Benchmark.md).

Things to know:

- **Commit hash in assemblies.** .NET writes the commit hash into every assembly, so a worktree on another
  commit than its base checkout compiles everything once. The refresh while you're away keeps this rare;
  setting the environment variable `IncludeSourceRevisionInInformationalVersion=false` avoids it.
- **Breakpoints.** Debug symbols in cloned build output name the base checkout's folder until a project is
  rebuilt, unless the repo sets `PathMap`. The wizard suggests, but never commits,
  `<Deterministic>true</Deterministic>` and `<PathMap>$(MSBuildThisFileDirectory)=/_/</PathMap>` in `Directory.Build.props`.
- **Package cache.** Keep NuGet's package cache on the Dev Drive, or every build copies package files in
  full; see [Dev Drive](Dev-Drive.md#package-caches).
- **A failed build.** When a base checkout's build fails, it is used anyway; the app marks it and
  `wtm status` says so, since new worktrees then start with incomplete build output.
- **Node reuse.** The Claude Code hooks set `MSBUILDDISABLENODEREUSE=1`, so MSBuild doesn't leave processes
  behind that hold files in a worktree.
