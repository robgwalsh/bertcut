# BertCut (beta)

[![Latest release](https://img.shields.io/github/v/release/robgwalsh/bertcut?label=release&color=1f6feb)](https://github.com/robgwalsh/bertcut/releases/latest)
[![Unstable](https://img.shields.io/badge/dynamic/json?url=https%3A%2F%2Fapi.github.com%2Frepos%2Frobgwalsh%2Fbertcut%2Freleases%2Ftags%2Funstable&query=%24.name&label=unstable&color=d29922)](https://github.com/robgwalsh/bertcut/releases/tag/unstable)
[![Unstable build](https://img.shields.io/github/actions/workflow/status/robgwalsh/bertcut/unstable.yml?branch=main&label=build)](https://github.com/robgwalsh/bertcut/actions/workflows/unstable.yml)

This application endeavors to be the fastest way to cut, crop, and/or overlay video. I'm making this because I couldn't find a free application where the usability of these basic features weren't unbearably burdened by a bloated feature set.

## Install

```powershell
winget install RobWalsh.BertCut
```

* **Or**, with no winget and no wait for its catalogue, straight from the latest release (add `-Channel unstable` or `-Version 0.1.0` with the second form):
  ```powershell
  irm https://raw.githubusercontent.com/robgwalsh/bertcut/main/install.ps1 | iex
  iex "& { $(irm https://raw.githubusercontent.com/robgwalsh/bertcut/main/install.ps1) } -Channel unstable"
  ```
* **Or** grab the [latest installer](https://github.com/robgwalsh/bertcut/releases/latest/download/BertCut-win-Setup.exe) and run it. It installs per-user, with no admin prompt.
* **Or** download the [latest portable build](https://github.com/robgwalsh/bertcut/releases/latest/download/BertCut-win-Portable.zip) if you'd rather not install anything.

Once installed, BertCut keeps itself up to date from
[GitHub Releases](https://github.com/robgwalsh/bertcut/releases): it checks on startup and applies
the update when you close the app. Your sessions and key bindings live in `%USERPROFILE%\.bertcut`
and are untouched by an update.

### Unstable

The latest build, which might not be in winget yet.

* Grab the [unstable installer](https://github.com/robgwalsh/bertcut/releases/download/unstable/BertCut-unstable-Setup.exe), or the [unstable portable build](https://github.com/robgwalsh/bertcut/releases/download/unstable/BertCut-unstable-Portable.zip).

The main release and unstable build overwrite each other. The title bar says which you are on. Your data is untouched by switching between them.

## Layout

```
src/crates/bc-core         timeline model, edits, export planner, audio correlation
src/crates/bc-ffmpeg-sys   bindings for the FFmpeg libraries, loaded at run time
src/crates/bc-media        ffmpeg decode, probing, preview compositing, audio playback,
                           export process driving
src/crates/bc-app          the editor as a state machine, with no window
src/crates/bc-ui           the window: Win32, Direct2D and DirectWrite, drawn by hand
src/crates/bertcut         BertCut.exe
src/crates/bc-harness      drives the interface with no window, for tests
```

It is written in Rust. `bc-core` depends on nothing but the standard library and serde, so
ripple-delete arithmetic, the timeline↔source mapping, and every ffmpeg argument are testable
with nothing else running. `bc-app` holds the whole editor without a window, so what a key does
is testable the same way.

## Building and running from source

Windows, [rustup](https://rustup.rs) and the Visual Studio C++ build tools. `tools/ffmpeg/` is not
in the repository — it is ~200 MB and `tools/fetch-ffmpeg.ps1` reproduces it.

```powershell
.\tools\fetch-ffmpeg.ps1          # one-time, ~200 MB
cargo build --workspace
cargo test  --workspace           # the ffmpeg-dependent tests skip if fetch-ffmpeg.ps1 has not been run
cargo run -p bertcut
```

You can also pass a file directly, or associate `.mp4` with the installed `BertCut.exe`:

```powershell
cargo run -p bertcut -- "C:\recordings\demo.mp4"
```

See [docs/build-and-release.md](docs/build-and-release.md) for packaging, the tag-driven release
workflow, and how updates reach installed copies.

## Testing the interface

`cargo test` covers everything below the window. The interface itself is driven by a harness
that runs the same editor and the same drawing code as the app but creates no window at all, so
a run cannot appear over what you are doing or take the keyboard from you:

```powershell
cargo build -p bc-harness
.\target\debug\bertcut-harness.exe --script .\tools\ui\smoke.bcs
.\tools\run-ui-scripts.ps1        # or all of them
```

It opens a synthesised clip, marks a range, ripples it away, and writes a PNG at each step —
each one printed as `SHOT <path>`. Scripts are a line per command (`open`, `key I`, `goto 90`,
`shot`, `state`, `assert-status …`); `--help` lists the options. Keystrokes are resolved through the
real key map and dispatched through the same entry point the toolbar uses, so no operating
system input is synthesised and nothing competes with the desktop. `tools/ui/sync.bcs` does
the same for the two-angle overlay sync, and `zoom.bcs`, `keyframes.bcs`, `loop.bcs` and
`gif.bcs` for the timeline strip, the keyframe snap, looping and importing a GIF.

A run is also silent: preview audio goes to a sink that consumes it at real time and discards
it, so the whole playback path runs without anything coming out of the speakers. `--audio`
opts in.

Because the app restores a session by content key, each run is given its own state directory
through `BERTCUT_STATE_DIR` and cannot disturb `%USERPROFILE%\.bertcut`.

## Licence

MIT. See [LICENSE](LICENSE).

The installer and the portable build bundle [FFmpeg](https://ffmpeg.org), unmodified, under the
LGPL: BtbN's `win64-lgpl-shared` build of the n8.1 line, whose licence travels alongside the
binaries as `ffmpeg\LICENSE.txt`. Sources and the build recipe are at
[BtbN/FFmpeg-Builds](https://github.com/BtbN/FFmpeg-Builds), and `tools/fetch-ffmpeg.ps1` is the
exact fetch this repository performs.
