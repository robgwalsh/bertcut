---
name: release
description: Ship a new BertCut version — pre-flight checks, tag, watch CI, verify assets, write release notes, confirm the winget PR. Use when asked to release, ship, cut, or publish a version.
---

# Releasing BertCut

**The tag is the release.** No file carries a version; CI derives it from the tag, builds, packs
with Velopack, publishes the GitHub Release, and opens the winget PR. Full detail lives in
[docs/build-and-release.md](../../../docs/build-and-release.md) — this is the procedure to follow.

Nothing here is reversible once the tag is pushed except by deleting the release, so do the
pre-flight first and do not skip it.

**This is the release channel only.** There is a second one — `unstable`, published by
`.github/workflows/unstable.yml` on every push to `main` as a rolling pre-release tagged `unstable`.
Ignore it here: it has its own tag, channel and feed file, so cutting a release neither disturbs it
nor is disturbed by it, and every filter below (`--workflow=release.yml`, the six-asset check, the
`vX.Y.Z` tag) refers to the release channel. Two things follow: `gh release list` will show an
`unstable` pre-release that is not yours to touch, and a **draft** release — not a pre-release — is
the way to stage something privately.

## 1. Pre-flight

```powershell
git fetch origin
git status -sb                      # clean tree, main in sync with origin/main
git rev-parse HEAD origin/main      # must match — the tag builds what's on the branch
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --release --locked
pwsh tools\run-ui-scripts.ps1       # the interface scripts; CI does not run these
git tag --sort=-v:refname | head -3 # the last version, to pick the next one
```

A red test, a clippy warning or an unformatted file fails the release *after* the tag exists, which
is the annoying case. Run all of it locally. The interface scripts use the windowless harness, so
they put nothing on screen.
`main` is built and tested on every push too, so
`gh run list --workflow=unstable.yml --branch main --limit 1` says whether the commit you are about
to tag is already green — check it, but run the suite locally anyway if that run hasn't finished.

**Confirm the ffmpeg tests actually ran.** They skip silently when `tools\ffmpeg\` is absent, and a
suite that "passed" without them says almost nothing. `tools\fetch-ffmpeg.ps1` is a no-op if it is
already there.

Pick the version with semver as a user reads it: features → minor, fixes only → patch.

## 2. Tag and push

```powershell
git tag vX.Y.Z
git push origin vX.Y.Z
```

Do not ask the user to confirm the version again if they named it; do ask if they said only
"release" and the right bump is ambiguous from the diff.

## 3. Watch CI

```powershell
gh run list --workflow=release.yml --limit 3     # grab the run id for the new tag
gh run watch <id> --exit-status --interval 15
```

Run the watch in the background and write the release notes (step 5) while it builds — the run
takes several minutes (a release build, the ffmpeg cache and the upload) and the notes need reading the diff
anyway.

## 4. Verify what shipped

```powershell
gh release view vX.Y.Z --json assets -q '.assets[] | "\(.name) \(.size)"'
```

A healthy release has **six** assets: `Setup.exe`, `Portable.zip`, `-full.nupkg`, `-delta.nupkg`,
`releases.win.json`, `RELEASES`.

Two size checks matter here, and both are BertCut-specific:

- **The delta must be much smaller than the full package.** Same size means `vpk download github`
  didn't find the previous release, and every installed copy downloads the whole package. The
  first release after the move from C# to Rust is the exception: every file but FFmpeg changed.
- **The full package must be about 65 MB, not a few.** Nearly all of it is the bundled FFmpeg
  (`BertCut.exe` itself is about 5 MB); a small one means the installer has no decoder in it.
  `scripts/publish.ps1` refuses to stage that, so it should not happen, but it is the failure
  that installs and launches fine and breaks the moment anyone opens a video.

## 5. Release notes

`vpk upload` publishes an empty body, so notes are always added afterwards:

```powershell
gh release edit vX.Y.Z --notes-file <file>
```

**The commit subjects in this repo are useless for this** — real ones include "performance
improvement", "audio", "much better overlay ux". Read the actual changes:

```powershell
git log --oneline vPREV..vX.Y.Z
git diff --stat vPREV..vX.Y.Z
git show <sha> -- src/crates/bc-ui src/crates/bc-app src/crates/bc-core/src/edits   # what the user sees
```

Write from what changed *for a user*, grouped by feature area, not by commit. Code comments in the
diff are usually the best source — this codebase explains *why* a fix was made right where it was
made, and that reasoning is what makes a note worth reading. Shape: a one-line summary of the
release, then the update/install line, then `##` sections, then the compare link
(`https://github.com/robgwalsh/bertcut/compare/vPREV...vX.Y.Z`). Keep the notes file in the
scratchpad — it is not a repo artifact.

## 6. winget

The second job opens the PR at `microsoft/winget-pkgs` automatically:

```powershell
gh run view <id> --json jobs -q '.jobs[] | "\(.name) \(.conclusion)"'
```

A failure here never affects the release — assets are published and installed copies update anyway.
The usual cause is the **classic `WINGET_PAT` secret expiring**: the log reads `GITHUB_TOKEN:` with
nothing after it and `Error: GitHub token is invalid`, and `gh secret list` still shows the secret,
since an expired token is present but dead. The fix is the user's to do — a new classic PAT with
only `public_repo` from
<https://github.com/settings/tokens/new?scopes=public_repo&description=winget-releaser>, then
`gh secret set WINGET_PAT --repo robgwalsh/bertcut` and `gh run rerun <id> --job <winget-job>`.
Report it rather than hand-submitting unless they ask.

The action builds each manifest from **the newest one already upstream**, so metadata changes have
to be made once by hand upstream and are then inherited. On the **first ever** submission that
matters more than usual — see the manifest section of
[docs/build-and-release.md](../../../docs/build-and-release.md) for what has to be right.

## If it goes wrong

Nothing published yet — fix, then re-tag the same version:

```powershell
git tag -d vX.Y.Z
git push origin :refs/tags/vX.Y.Z
```

Release already created — delete it too rather than leaving a half-uploaded one for installed apps
to find: `gh release delete vX.Y.Z --cleanup-tag`. For a transient failure, `gh run rerun <id>`.

## Report back

Tell the user: the version, the run result, the asset count, the full and delta sizes, the notes
URL, and the winget job's outcome. Don't offer to launch the app to verify unless they ask — and
if they do, it is the *installed* copy, never one from `target\`.
