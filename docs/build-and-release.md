# Build and release

How BertCut is built, packaged, and shipped. The short version: **push a tag, CI does the rest.**
Everything below is the detail behind that.

## Prerequisites

| For | Install |
|---|---|
| Building and testing | [rustup](https://rustup.rs) (it reads `rust-toolchain.toml`) and the Visual Studio C++ build tools, then `tools\fetch-ffmpeg.ps1` |
| Building an installer locally | `dotnet tool install -g vpk --version 1.2.161` (Velopack CLI; needs a .NET SDK) |
| Publishing a release | Nothing — GitHub Actions does it |
| Updating the winget package by hand | `winget install wingetcreate` |

## Build and test

```powershell
cargo build --workspace
cargo test  --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all --check
pwsh tools\run-ui-scripts.ps1     # the interface scripts, through the windowless harness
```

Things about this build worth knowing:

- **It is a cargo workspace**, `src/crates/*`, for `x86_64-pc-windows-msvc` only. There is no C or
  C++ of ours and no CMake; the window is Win32 and Direct2D through the `windows` crate.
- **Clippy with `-D warnings` and `cargo fmt --check` are part of the build** as far as CI is
  concerned. A warning that CI hits is a failed release, not a nag.
- **`--locked` everywhere that ships.** `Cargo.lock` holds `ureq` (a dependency of the `velopack`
  crate) at 3.5.0, because 3.6 moves to a TLS backend that needs NASM to build. The workflows and
  scripts pass `--locked` so that cannot drift on its own.
- **The C runtime is linked statically** (`.cargo/config.toml`), so the package needs no
  redistributable. The FFmpeg DLLs bring their own and are loaded by path.
- **FFmpeg is bound without its headers.** `tools/ffmpeg` holds DLLs only, so `bc-ffmpeg-sys`
  carries bindings generated once by `tools/gen-ffmpeg-bindings.ps1` (that script needs libclang;
  an ordinary build does not) and loads the libraries from the runtime's own directory. A startup
  check refuses a build whose `avcodec` major is not the one the bindings were made for.
- **Never run `BertCut.exe` to check something** — see the rule in [CLAUDE.md](../CLAUDE.md). The
  harness runs the same interface with no window.

If a build fails because a running instance is holding `target\debug\BertCut.exe`, close it and
rebuild:

```powershell
Get-Process BertCut | Where-Object Path -like '*\target\*' | Stop-Process -Force
```

## What a release actually is

`scripts/publish.ps1` makes a release build and stages `publish\`: `BertCut.exe`, one native
executable of about 5 MB with nothing to install beside it, and `ffmpeg\`.
[Velopack](https://velopack.io) (`vpk`) turns that directory into the release artifacts:

| Asset | What it is |
|---|---|
| `BertCut-win-Setup.exe` | The installer. Per-user, into `%LOCALAPPDATA%\BertCut`, no admin prompt to install. |
| `BertCut-win-Portable.zip` | The same build, unzip and run, nothing installed. |
| `BertCut-<version>-full.nupkg` | Full update package, used by installed copies with no matching delta. |
| `BertCut-<version>-delta.nupkg` | Only what changed since the previous release — the usual update path, a few MB instead of the whole thing. |
| `releases.win.json`, `RELEASES` | The update feed installed copies read. |

**The version comes from the tag and nothing else.** No file carries a version (the `0.0.0` in
`Cargo.toml` is only what cargo requires); CI strips the leading `v` and passes it to
`publish.ps1 -Version` and to `vpk --packVersion`. `publish.ps1` sets `BERTCUT_VERSION` for the
build, and `bertcut`'s `build.rs` bakes it into the executable, where the title bar and the
update check read it. A build nobody stamped calls itself `0.0.0-dev`. There is nothing to bump
before tagging.

**The `velopack` crate and the `vpk` tool are the same version**, 1.2.161, and have to stay that
way: the crate in `Cargo.lock`, the tool in both workflows and in `install.ps1`'s message.

Versioning is semver as users would read it: a feature release bumps the minor, a fix-only release
bumps the patch.

## FFmpeg is inside the package

This is the part that is not like a normal desktop app, and the part that will bite.

`scripts/publish.ps1` copies `tools\ffmpeg\*` (all but `ffplay.exe`) to `ffmpeg\` beside the
executable, which is the first place `FfmpegRuntime::locate` looks — so `publish\` is already the
right shape and `vpk pack --packDir publish` picks the whole thing up with no extra step. One build serves both
engines: the shared libraries are what the in-process decoder loads, `ffmpeg.exe` and `ffprobe.exe`
are what import and export shell out to, and using one for both is what keeps the preview and the
exported file agreeing at the codec level.

Consequences, all of them load-bearing:

- **`tools/ffmpeg/` is gitignored, so CI has to fetch it.** A package staged without it would
  install cleanly and decode nothing, with no error anywhere. `publish.ps1` runs the fetch itself
  and refuses to finish without `publish\ffmpeg\ffmpeg.exe` for exactly this reason.
- **The fetch runs before `cargo test`, not just before the publish.** The ffmpeg-dependent tests
  skip silently when it is absent, so a release would otherwise be cut against a fraction of the
  suite and look green doing it.
- **The workflows cache `tools/ffmpeg` on a hand-versioned key** (`ffmpeg-n8.1-win64-lgpl-shared-v1`).
  BtbN publishes to a floating `releases/download/latest/` tag, so there is no content hash to key
  on; bump the `-v1` suffix to take a newer build of the same line. `fetch-ffmpeg.ps1` is a no-op
  on a cache hit, which is what its `.version` marker is for.
- **Nearly all of the package is FFmpeg** (about 144 MB of the 150 MB in `publish\`), and those
  DLLs are byte-identical between releases. So a working delta is a few MB and a broken one is the whole package — which makes
  `vpk download` finding the previous release matter far more here than it would elsewhere. Check
  the delta size on every release.
- **The build is LGPL-shared, deliberately**, and redistributable: NVENC/NVDEC/CUVID come from the
  MIT-licensed nv-codec-headers and are in every BtbN variant, so the LGPL build is
  hardware-accelerated *and* shippable. `LICENSE.txt` is copied alongside the binaries by
  `fetch-ffmpeg.ps1` and travels into the package with them. The source and build recipe are at
  <https://github.com/BtbN/FFmpeg-Builds>.

## Ship a new version

```powershell
git tag v1.2.3
git push origin v1.2.3
```

Tag a commit that's already pushed to `main` — the tag is what the workflow builds, so anything not
on the branch simply isn't in the release.

**Run the checks before you tag** (`cargo fmt --all --check`, clippy, `cargo test --workspace`,
and `tools\run-ui-scripts.ps1`, which CI does not run). The workflow runs the first three and a
single red test fails the
release *after* the tag exists, which is the annoying case (see [Recovering a failed
release](#recovering-a-failed-release)).

That push triggers `.github/workflows/release.yml`, which on `windows-latest`:

1. Derives the version from the tag (`v1.2.3` → `1.2.3`).
2. Restores or fetches `tools/ffmpeg`.
3. `cargo fmt --check`, `cargo clippy -D warnings`, `cargo test --workspace --release` — a
   failure stops everything here.
4. `scripts/publish.ps1 -Version …` — the release build with the version baked in, staged with
   `ffmpeg\`.
5. `vpk download github` — pulls the **previous** release so the next step can build a delta
   against it. This fails harmlessly on the very first release; the script logs it and carries on
   with a full package only.
6. `vpk pack` — builds the installer, portable zip, and packages.
7. `vpk upload github --publish` — creates the GitHub Release, tagged with the tag you pushed and
   named `BertCut <version>`, and uploads every asset.

A second job then opens the [winget](#winget) pull request for the version just published.

Watch it and confirm:

```powershell
gh run watch --exit-status                 # or: gh run list --workflow=release.yml
gh release view v1.2.3 --json assets -q '.assets[].name'
```

A healthy release has six assets, and the delta package should be small. A delta the same size as
the full package means step 5 didn't find the previous release.

### Release notes

`vpk upload` publishes with an empty body, so notes are added afterwards:

```powershell
gh release edit v1.2.3 --notes-file notes.md
```

Write them from what changed for a *user*, grouped by feature area rather than by commit.
`git log --oneline v1.1.0..v1.2.3` and the compare link
(`https://github.com/robgwalsh/bertcut/compare/v1.1.0...v1.2.3`) are the starting point.

### Recovering a failed release

The tag is the trigger, so a failed run is fixed by fixing the problem and re-tagging the same
version — as long as nothing was published yet:

```powershell
git tag -d v1.2.3
git push origin :refs/tags/v1.2.3     # delete the remote tag
# fix, commit, push to main, then tag again
```

If a run failed *after* the release was created, delete the release too
(`gh release delete v1.2.3 --cleanup-tag`) rather than leaving a half-uploaded one for installed
apps to find. For a run that failed on something transient, `gh run rerun <id>` is enough.

## The unstable channel

`main` also ships. `.github/workflows/unstable.yml` runs on **every push to `main`** (and on
`workflow_dispatch`), and does what the release workflow does with four differences: the version,
the channel, the release it publishes to, and no winget.

| | Release | Unstable |
|---|---|---|
| Trigger | push tag `v*` | push to `main` |
| Version | the tag, minus `v` | last tag + `0.0.1`, plus `-unstable.<run number>` |
| Velopack channel | `win` (the default) | `unstable` |
| Feed file | `releases.win.json` | `releases.unstable.json` |
| Installer | `BertCut-win-Setup.exe` | `BertCut-unstable-Setup.exe` |
| GitHub release | one per version, tag `vX.Y.Z` | one rolling **pre-release**, tag `unstable` |
| Deltas | yes | yes |
| winget | yes | no |

**The two cannot reach each other**, which is the property worth protecting, and it is guarded twice
over. A release copy passes `prerelease: false`, so the unstable pre-release is not even in the list
of releases it considers; and Velopack asks each release in that list for `releases.<channel>.json`
and **skips any release that hasn't got one**, so the feeds would not cross even if a release did
turn up. That second guard is what makes the reverse direction safe too — an unstable copy lists
stable releases and skips every one of them, rather than being confused by a newer stable release.
On top of that, GitHub's `latest` excludes pre-releases, so the README's stable download links never
resolve to an unstable build, and this workflow has no winget job, so nothing off `main` is ever
offered to winget.

`1.1.3-unstable.42` reads as "heading for 1.1.3, build 42". It sorts *below* `1.1.3` — a SemVer
pre-release always does — and above `1.1.3-unstable.7`, because SemVer compares dot-separated
numeric identifiers numerically. That is why the run number is a separate identifier rather than
glued on.

Things about the **rolling tag** worth knowing before changing any of it:

- **The release is deleted and recreated on every run**, rather than merged into: `vpk upload`
  refuses to add a second `releases.unstable.json` to a release that already has one, and GitHub
  ignores `target_commitish` for a tag that already exists — so the tag has to be deleted with it
  or the release keeps pointing at the old commit. The download URL 404s for the couple of minutes
  an upload takes; a copy that checks in that window finds no feed and quietly does nothing.
- **Deletion goes by release id, not by tag, and pushes queue rather than cancel.** Both guard the
  same failure: a run interrupted mid-upload strands a *draft* release holding the `unstable` tag.
  A draft has no tag, so `gh release delete unstable` cannot see it — while vpk's own collision
  check can, and refuses to publish. Left alone that wedges the channel until someone clears it by
  hand.
- **Deltas still work**, and matter more here than on a release, since an unstable copy updates on
  every push and most of the package is FFmpeg that did not change. The delta is built at pack time
  against the package `vpk download` pulls from the release that is still up, and a client applies
  it against its own local package — neither has anything to do with the release being replaced
  afterwards. `--pre` on that download is what makes it find anything at all, the feed living on a
  pre-release; without it the delta silently comes out full-sized.
- **The fixed tag is the only way the README can link to "the current unstable build".** There is
  no `releases/latest/download/...` form for a pre-release.

The badge is the fiddly part, and two obvious approaches are both dead ends. `github/v/release` with
`?include_prereleases` renders the **tag name** — for a rolling tag that is the constant string
`unstable`, no version in it at all. And shields' `endpoint` route **blocks `github.com` outright**,
so serving it a `badge.json` uploaded as a release asset renders `domain is blocked`, permanently.
What works is `dynamic/json` against `api.github.com`, reading the release's `name` — which is why
the workflow names the release the bare version rather than `BertCut <version>`.

### The app knows which channel it is on

`bc_core::updates::is_unstable` (with tests) reads it off the build's own version string, and
`bertcut::updates::feed_for` uses it for the one flag that differs — whether `GithubSource` looks at
pre-releases. Both directions are load-bearing: an unstable build that refused pre-releases could
never see its own feed, and a release build that accepted them would be handed the unstable
pre-release, which carries no `releases.win.json`. The version is also what the title bar shows, so
which channel a copy is on is visible without digging.

**Unstable replaces a release install rather than sitting beside it** — same `packId`, so same
install directory. That is deliberate: two copies would share `%USERPROFILE%\.bertcut` and fight
over the same sessions and caches. Running the release `Setup.exe` over an unstable install puts it
back on the release channel.

## Build an installer locally

```powershell
scripts\pack.ps1 -Version 1.2.3     # fetches ffmpeg, checks, builds, packs; output in Releases\
```

Same steps CI runs, minus the upload. Running it again with a higher version against the same
`Releases\` directory produces a delta against what's already there, which is how the delta path
gets exercised without publishing anything.

`publish\` and `Releases\` are both gitignored, anchored with a leading slash so neither pattern can
match a source folder deeper in the tree.

`pack.ps1` packs the release channel. To exercise the unstable one, pass `vpk` the two extra
arguments CI passes — a pre-release version and the channel:

```powershell
vpk pack --packId BertCut --packVersion 1.1.3-unstable.42 --packDir publish `
  --mainExe BertCut.exe --channel unstable --delta None
```

That is also how to check the channel plumbing without publishing anything: pack `-unstable.1` and
`-unstable.2` into a `Releases\` directory, install the first, point `BERTCUT_UPDATE_URL` at that
directory, and confirm it finds the second.

## Installing from the command line

`install.ps1` at the repository root installs from any of three sources into the **same** place, Velopack's
per-user `%LOCALAPPDATA%\BertCut`, so another app looking for an installed BertCut
(`%LOCALAPPDATA%\BertCut\current\BertCut.exe`, or the Uninstall key's `InstallLocation`) finds whichever
went in last:

```powershell
irm https://raw.githubusercontent.com/robgwalsh/bertcut/main/install.ps1 | iex                       # latest release
iex "& { $(irm https://raw.githubusercontent.com/robgwalsh/bertcut/main/install.ps1) } -Channel unstable"  # or -Version 0.1.0
pwsh .\install.ps1 -Local [-Build] [-Watch]                                                         # this checkout's publish\
```

The download forms fetch the release's `Setup.exe` and run it `--silent`; they run in Windows PowerShell 5.1
as well as 7, and never `exit` (that would close the shell `iex` runs in). Like any Velopack install, Setup
**starts the app** when it finishes - there is no flag to stop it.

**A local build is a third channel, `local`**, packed as `<next patch>-local.<yyyyMMddHHmmss>`:

- It installs `publish\`, and refuses one without `ffmpeg\ffmpeg.exe` - the same silent failure
  `publish.ps1` guards. `-Build` runs `scripts\publish.ps1`, which is what `pack.ps1` does minus the checks,
  stamped `<next patch>-local` (fixed per checkout, so an unchanged project stays incremental; it is what
  the title bar shows).
- The first `-Local` install, or one over a release/unstable copy, or `-Repack`, packs `publish\`
  (`vpk pack --channel local --delta None` into `Releases\local-install\`) and runs that Setup, so the
  install has its stub, shortcuts and Apps & features entry like any other.
- Every later one copies only the files whose bytes differ into `current\` (a second or so in PowerShell 7
  when nothing changed, nearly all of it hashing FFmpeg; Windows PowerShell 5.1 hashes about five times
  slower). It closes the installed copy first (politely, then by force after 5 s) - never one running from
  `target\`. A file still in
  use is renamed aside and replaced, and deleted on the next run. Nothing is removed from `current\`, so a file
  the build stopped producing stays until a `-Repack` (after a C# local install that is the whole .NET
  runtime: repack once). `sq.version` is not touched, so the install stays on
  `local`.
- **A `-local` installed version never checks GitHub** (`bc_core::updates::is_local`, asked of Velopack's
  installed version in `bertcut::updates`, not of the build's own, since a copied-in publish need not be stamped);
  otherwise the next release would replace the developer's build on exit. `BERTCUT_UPDATE_URL` still applies.
  Installing a release or unstable build over it puts it back on that channel.
- `-Watch` polls `publish\` and installs each time it changes and then holds still for 2 s.

## How updates reach users

`bertcut::updates` (`src/crates/bertcut/src/updates.rs`) checks GitHub Releases on startup, on a background thread,
and swallows every failure — a broken check must never take the editor down mid-edit, and the next
launch retries. Behaviour worth remembering:

- **Updates are mandatory.** A newer release is downloaded and staged with
  `wait_exit_then_apply_updates`, so it applies when the app closes whether or not the user takes the
  "Restart now?" prompt. An editing session is long, and that prompt can sit unanswered for an hour.
- **A release build ignores pre-releases**, an unstable build reads them — that one flag is the
  whole difference, and it comes from the build's own version (see [The unstable
  channel](#the-unstable-channel)). Note the consequence: a GitHub pre-release is **not** a quiet
  way to stage something, because the rolling `unstable` pre-release is what every unstable copy is
  watching. Use a draft release for that.
- **Dev builds and harness runs never update.** A copy run from `target\` was not installed by
  anything, so Velopack cannot build an update manager for it and the check returns immediately.
  The installer hooks (`VelopackApp::build().run()`) and the check are only reached through the
  app's own `main`, which the harness never runs.
- **This is the app's only network access** apart from what the user's own media pulls in.

To exercise the real update flow against a local build, point the *installed* app at your
`Releases\` directory:

```powershell
$env:BERTCUT_UPDATE_URL = "C:\Source\bertcut\Releases"
```

Any static file host works as the value; it's read once, when the check starts.

**The first Rust release is an update like any other** for an installed C# copy: the pack id,
channels and feed files did not change. Its delta is the size of the full package less FFmpeg,
since every file but the FFmpeg ones is new. State under `%USERPROFILE%\.bertcut` is left alone;
a session file the Rust build cannot read is ignored, never fatal.

### Data must survive an update

The Velopack install directory is `%LOCALAPPDATA%\BertCut`, and **the installer deletes it** on
install and on every update. That is exactly where BertCut's sessions, key bindings and caches used
to live, so state now lives in `%USERPROFILE%\.bertcut\` (`sessions\`, `controls.json`, `cache\`)
and never in the install directory. `app_paths::migrate_legacy_data` moves what builds before this left
behind; don't remove it, and don't add anything new under `%LOCALAPPDATA%`.

`BERTCUT_STATE_DIR` still relocates the whole root, which is how the harness stays out of the user's
editor — and the migration is skipped entirely when it is set, so a scripted run cannot reach into
the real profile in either direction.

`FfmpegRuntime::locate` probes `%USERPROFILE%\.bertcut\ffmpeg` for a copy the user installed themselves,
ahead of the old `%LOCALAPPDATA%\BertCut\ffmpeg`, for the same reason: an ffmpeg put in the install
directory would survive exactly until the next update.

## winget

The package is `RobWalsh.BertCut`, published in
[`microsoft/winget-pkgs`](https://github.com/microsoft/winget-pkgs).

**This is automated from the second version on.** The `winget` job in `release.yml` runs after the
release is published and opens a pull request at `microsoft/winget-pkgs` for the new version. The PR
is merged by winget's own validation pipeline, usually within a few hours.

**The first version is not**, because the action updates an existing package rather than creating
one: with nothing upstream to build from it fails with `Package RobWalsh.BertCut does not exist in
the winget-pkgs repository`, which is what happened on v0.1.0. Submit that one by hand — the
manifests as sent are kept in `manifests/r/RobWalsh/BertCut/`, and `winget validate --manifest <dir>`
checks them before they go.

The job needs two things:

1. A fork of `microsoft/winget-pkgs` named exactly `winget-pkgs` under the account — the action
   pushes manifest branches to it. Create with `gh repo fork microsoft/winget-pkgs --clone=false`.
2. A **classic** PAT with only the `public_repo` scope, as the `WINGET_PAT` secret — fine-grained
   PATs can't open PRs against repos you don't own. Create one
   [here](https://github.com/settings/tokens/new?scopes=public_repo&description=winget-releaser),
   then `gh secret set WINGET_PAT --repo robgwalsh/bertcut`. **A classic PAT expires**, and the
   symptom is this job failing on a release that otherwise went fine.

A failure here never affects the release — the assets are already published and installed copies
update themselves regardless. `gh run rerun <id>` is usually enough; winget lag only delays
first-time installers.

### The first manifest is the template for every one after it

The action generates each version's manifest from **the newest one already published upstream**,
changing the version, URL and hash. So anything wrong up there propagates forward instead of being
corrected, and anything worth having has to be put there once, by hand.

Get these right on the first submission:

- `InstallerType: exe`, `Scope: user` (per-user install into `%LOCALAPPDATA%`, no elevation),
  `InstallerSwitches.Silent: --silent` (Velopack's flag), `UpgradeBehavior: install`. Describing a
  Velopack `Setup.exe` as `InstallerType: portable` makes winget shim the installer as if it were
  the app.
- `AppsAndFeaturesEntries` with `ProductCode: BertCut` — the HKCU uninstall key Velopack writes —
  plus DisplayName `BertCut` and Publisher `Rob Walsh`. Without it `winget upgrade` can't match an
  installed copy. **No `DisplayVersion`**, deliberately: Velopack's ARP version always equals the
  package version, so leaving it out lets winget compare against `PackageVersion` rather than a
  field that would go stale on every automated update.
- A filled-in locale manifest (publisher/package URLs, license URL, description, tags).

`C:\Source\bertbrowser\manifests\r\RobWalsh\BertBrowser\1.1.1\` is a worked example of all of that.

Submitting a version by hand (if the job is broken, or to change metadata):

```powershell
wingetcreate update RobWalsh.BertCut --version 1.2.3 `
  --urls https://github.com/robgwalsh/bertcut/releases/download/v1.2.3/BertCut-win-Setup.exe `
  --submit
```

Validate anything hand-written before submitting — `winget validate --manifest <dir>` catches schema
errors that would otherwise come back as a failed check on the PR.

## Release checklist

- [ ] `main` is green: `cargo fmt --all --check`, clippy, `cargo test --workspace --release`,
      `tools\run-ui-scripts.ps1`
- [ ] Working tree clean, `main` pushed
- [ ] Pick the version (semver against the last tag)
- [ ] `git tag vX.Y.Z && git push origin vX.Y.Z`
- [ ] Both jobs succeed; release has six assets and a small delta
- [ ] Release notes written and attached
- [ ] Install or upgrade a real copy, launch it, and open a video — the FFmpeg-in-the-package
      failure looks fine until you do
- [ ] The winget PR is open at `microsoft/winget-pkgs` (the `winget` job opens it; nothing to do
      unless it failed)
