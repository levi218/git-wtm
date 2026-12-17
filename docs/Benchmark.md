# Benchmark: a real .NET repo

How a wtm worktree compares with a plain `git worktree add`, at rest and with a build, on a real project.

## Setup

- **Repo:** [jellyfin/jellyfin](https://github.com/jellyfin/jellyfin) at `27d2979675`, .NET 10. The build is
  `Jellyfin.Server/Jellyfin.Server.csproj` and the 24 projects it uses: about 850 MB of build output. The full
  solution's test projects bring that to 5.6 GB per checkout, too much for a 12 GB Dev Drive, so they were left out.
- **Machine:** Windows 11 build 26300, 12 threads, 7.7 GB RAM. .NET SDK 10.0.405; NuGet packages already in the
  shared cache, so restore costs little everywhere.
- **wtm:** 0.2.1, `wtm setup --main Jellyfin.Server/Jellyfin.Server.csproj` on an expandable 51 GB Dev Drive (W:).
  Setup took 7.2 min: an 8 s copy, a 243 s base checkout build and the test worktree.
- **Compared:**
  - *git, NTFS:* `git worktree add` next to the main checkout on D: (NTFS).
  - *wtm, Dev Drive:* `wtm create`.
  - *git, Dev Drive:* `git worktree add` on W:, to tell the Dev Drive's own effect from wtm's.
- **Steps in each worktree:** `dotnet build` (with restore), the same build again with no changes, then again after
  a one-line edit in `MediaBrowser.Model`. `MSBUILDDISABLENODEREUSE=1` everywhere, as wtm's hooks set it.
- **Space used:** the drive's free space before and after; files that share blocks count once.

Three rounds, the three setups taking turns in each.

## Results

Medians of three runs:

| | git, NTFS | wtm, Dev Drive | git, Dev Drive |
|---|---|---|---|
| Create the worktree | 0.95 s | 0.78 s | 0.82 s |
| Size of its files, before building | 16 MB, no build output | 852 MB, build output included | 16 MB, no build output |
| Disk space it takes, before building | ~20 MB | ~0 MB | ~30 MB |
| First build | 89 s | 87 s | 96 s |
| Build with no changes | 21 s | 21 s | 21 s |
| Build after a one-line edit | 22 s | 25 s | 23 s |
| Disk space it takes, after building | 862 MB | 45–71 MB | 788 MB |

The two kinds of size measure different things:

- **Size of its files** adds up the length of every file in the worktree folder, what Explorer shows as "Size".
  A `git worktree add` writes out only the tracked files: 16 MB of source. The git history isn't copied, because
  the worktree's `.git` is a small file pointing at the main repo, and nothing git ignores is there, so no
  `bin` or `obj`. A wtm worktree is a clone of a built base checkout, so it holds the source and the 835 MB of
  build output too.
- **Disk space it takes** is how much the drive's free space went down. A plain worktree's files are all new, so
  the source takes about its own size, plus a few MB for the git index and the file system's records. A wtm
  worktree's files are ReFS block clones: they point at the same disk blocks as the base checkout's files, so
  852 MB of files take next to nothing until something changes them. Some readings came out slightly below zero
  (-22 MB), because wtm freed space elsewhere on the drive at the same time; they are shown as ~0.
- **After building**, the plain worktrees have written their whole build output, so their disk space is about the
  size of their files. In a wtm worktree the build rewrote the 24 project assemblies and the files around them.
  Only blocks that changed take new space, so it ended at 45–71 MB.

- **Space:** a built wtm worktree used 45–71 MB against about 800 MB, some 15 times less.
  `wtm status --measure` put each at 26 MB of its own and 835 MB shared.
- **Creating** takes under a second in all three.
- **Building:** no gain. The first build in a wtm worktree compiled all 24 projects, as in a fresh checkout. The Dev
  Drive itself made no measurable difference to build times on this machine.

## Storage of a repo with worktrees

Disk space taken in all, as the drive's free space went down, for a new repo and then one and two worktrees.
*Not built:* nothing is built anywhere, and wtm is set up from an unbuilt clone. *Built:* the repo and every
worktree are built, and wtm is set up from the built checkout with `--main`.

| | git, NTFS | wtm, Dev Drive |
|---|---|---|
| New repo, not built | 112 MB | ≈ 250 MB |
| + 1 worktree, not built | 137 MB | ≈ 261 MB |
| + 2 worktrees, not built | 163 MB | ≈ 272 MB |
| New repo, built | 953 MB | 1,097 MB |
| + 1 worktree, built | 1,818 MB | 1,155 MB |
| + 2 worktrees, built | 2,677 MB | 1,257 MB |

- **Each added worktree:**
  - *git, not built:* about 25 MB, the checked-out source.
  - *git, built:* about 850 MB, the source and the whole build output.
  - *wtm, not built:* 10.6 MB of its own, by `wtm status --measure`. That's too little to see in the free space,
    which moved by ±40 MB between readings here, so those rows add it to the repo's ≈ 250 MB.
  - *wtm, built:* 25.5 MB of its own by `wtm status --measure`; the free space went down 60–70 MB, which includes
    the spare worktree wtm makes again in the background.
- **The new repo costs more with wtm:** a copy of the repo on the Dev Drive, a base checkout and a spare
  worktree. Built, the base checkout's own build rewrites the assemblies, which then take their own space.
  The original folder on D: isn't counted; it stays until you delete it after `wtm setup --finalize`.
- **Break-even:** with build output, wtm takes less from the first worktree on, and each further one costs about
  1/30 of a plain one. Without build output, wtm costs about 100 MB more for the repo and saves about 15 MB per
  worktree, so it needs some seven worktrees to break even.
- **The disk file:** the expandable disk file grows with everything written, not with the space in use. While wtm
  set up the built repo, the file grew by more than 5 GB, to 13.8 GB, until it was compacted. Keep compacting
  on (see [Dev Drive](Dev-Drive.md)), or leave room for the file to grow well past what the drive holds.

## Why the first build compiles everything

MSBuild compiles a project again when an input is newer than its output. Two inputs carry the project's absolute
folder, so in a new folder they are written again:

- `obj/…/<project>.CoreCompileInputs.cache`, a hash that includes `@(ReferencePath)`: the full paths of the other
  projects' reference assemblies. Any solution whose projects reference each other has it.
- `obj/…/<project>.GeneratedMSBuildEditorConfig.editorconfig`, which holds the project folder.

wtm's `relocate.targets` dates these two files back so that the move alone compiles nothing, but wtm uses it only
when one base checkout is made from another, never for a worktree. Passing it by hand to the first build in a
worktree (`-p:CustomAfterMicrosoftCommonTargets=…`) still compiled all 24 projects; the remaining cause wasn't found.
The heavy test's generated solution compiles nothing in a new worktree, which suggests its projects don't
reference each other.

## Other findings

- **A damaged file, once.** In a trial run before these three rounds, the first build in a wtm worktree failed with
  `CS0009 … PE image doesn't contain managed metadata`: the first 4 KB of `Emby.Naming/obj/…/ref/Emby.Naming.dll`
  were zeros. MSBuild had just copied it from `refint/`, which was intact. Building again fixed it. It didn't happen
  in the nine worktrees measured, and it isn't known whether wtm or ReFS caused it.
- **The disk file grows with what is written.** Each wtm round used about 50 MB of the drive, but the expandable
  disk file grew by about 0.7 GB, because a build rewrites files that were shared. `wtm drive compact` gives
  the space back; see [Dev Drive](Dev-Drive.md).
- **The setup check overstates build time.** It builds with `-p:UseSharedCompilation=false` and reported 173 s for
  a build with no changes. A normal `dotnet build` there takes 21 s.
- **`--main` wants forward slashes.** `Jellyfin.Server\Jellyfin.Server.csproj` was refused.
