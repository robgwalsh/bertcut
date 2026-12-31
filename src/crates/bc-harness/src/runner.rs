//! Runs a script against a hosted editor.
//!
//! The command set is deliberately small and its vocabulary is the app's own: intents,
//! gestures, frame numbers and the names of the parts of the window. Anything that would put a
//! dialog on the user's screen is refused rather than driven, because a file picker appearing
//! over their work is precisely the failure this harness exists to prevent.

use std::io::Write;
use std::path::{Path, PathBuf};

use bc_app::Editor;
use bc_core::input::{EditorIntent, EditorMode};
use bc_core::model::{OverlayClip, RectI};
use bc_core::picking::PickKind;
use bc_core::time::FrameRange;
use bc_ui::Point;

use crate::gesture;
use crate::options::{HarnessOptions, exit};
use crate::sample_media;
use crate::session::{self, Session};

/// Why a command did not pass: something asserted that is not so, or a command that could not
/// be read or carried out. Both end the line with `FAIL` and the reason.
type Outcome<T = ()> = Result<T, String>;

/// Pointer moves a drag is broken into.
const DRAG_STEPS: i64 = 8;

/// Enough to clear the drag threshold, in the direction of travel.
const NUDGE: f64 = 6.0;

/// Intents that ask for a file, and what to use instead.
///
/// The real pickers reach the screen no matter what — a common file dialog is owned by the
/// desktop — so unposed, they are the one part of the app this harness will not exercise.
fn dialog_instead(intent: EditorIntent) -> Option<&'static str> {
    Some(match intent {
        EditorIntent::OpenFile => "open <path>",
        EditorIntent::ImportSource => "import <path>",
        EditorIntent::AppendSource => "append <path>",
        EditorIntent::ChooseOverlayFile => "overlay-source file <path>",
        EditorIntent::Export => {
            "export is not driven by the harness; EndToEndExportTests covers it headlessly"
        }
        EditorIntent::SaveFrame => {
            "saving a frame opens a save dialog; PreviewEngineTests covers the picture headlessly"
        }
        _ => return None,
    })
}

pub struct ScriptRunner<'a, W: Write> {
    session: &'a mut Session,
    options: &'a HarnessOptions,
    output: &'a mut W,
    shots: u32,
}

impl<'a, W: Write> ScriptRunner<'a, W> {
    pub fn new(session: &'a mut Session, options: &'a HarnessOptions, output: &'a mut W) -> Self {
        Self {
            session,
            options,
            output,
            shots: 0,
        }
    }

    fn say(&mut self, line: &str) {
        let _ = writeln!(self.output, "{line}");
        let _ = self.output.flush();
    }

    /// Runs every command. Returns the process exit code.
    pub fn run(&mut self) -> i32 {
        let mut failed = false;

        for raw in &self.options.commands {
            // Comments and surrounding space go; '#' only starts one at the front of a line.
            let line = raw.trim();

            if line.is_empty() || line.starts_with('#') {
                continue;
            }

            match self.execute(line) {
                Ok(()) => self.say(&format!("OK {line}")),
                Err(why) => {
                    self.say(&format!("FAIL {line} — {why}"));
                    failed = true;

                    if !self.options.keep_going {
                        break;
                    }
                }
            }
        }

        if failed { exit::FAILED } else { exit::OK }
    }

    fn execute(&mut self, line: &str) -> Outcome {
        let (verb, rest) = split(line);

        match verb.to_lowercase().as_str() {
            "echo" => self.say(rest),

            "sample" => self.sample(rest)?,
            "sample-angles" => self.sample_angles(rest)?,
            "sample-cameras" => self.sample_cameras(rest)?,
            "sample-gif" => self.sample_gif(rest)?,
            "open" => self.load(rest, "open", |editor, path| editor.open(path))?,
            "import" => self.load(rest, "import", |editor, path| editor.import(path))?,
            "append" => self.load(rest, "import", |editor, path| editor.append(path))?,

            "key" => self.key(rest)?,
            "intent" => self.intent(rest)?,
            "overlay-source" => self.overlay_source(rest)?,
            "pose-pick" => self.pose_pick(rest)?,
            "assert-picked" => self.assert_picked(rest)?,

            "select-overlay" => self.select_overlay(rest)?,
            "drag-overlay" => {
                let (from, to) = split(rest);
                self.drag_band(
                    number(from, "drag-overlay")?,
                    number(to, "drag-overlay")?,
                    "drag-overlay",
                )?;
            }
            "trim-overlay" => self.trim_overlay(rest)?,
            "select-segment" => self.select_segment(rest)?,
            "drag-segment" => self.drag_segment(rest)?,
            "scrub" => self.scrub(rest)?,
            "drag-playhead" => self.drag_playhead(rest)?,
            "wheel" => self.wheel(rest)?,
            "scroll-timeline" => {
                let frame = number(rest, "scroll-timeline")?;

                // What the scrollbar's thumb writes.
                self.session.editor.scroll_to(frame);
                self.session.settle(0)?;
            }

            "goto" => {
                let frame = number(rest, "goto")?;
                self.session.editor.scrub_to(frame);
                self.session.settle(0)?;
            }
            "play" => self.session.dispatch(EditorIntent::PlayPause),
            "stop" => self.session.dispatch(EditorIntent::Stop),
            "tick" => {
                let times = if rest.is_empty() {
                    1
                } else {
                    number(rest, "tick")?
                };

                for _ in 0..times {
                    self.session.editor.tick();
                }

                self.session.settle(0)?;
            }

            // On the thread everything else happens on, so nothing advances meanwhile: the
            // tick after it is what catches the playhead up.
            "sleep" => std::thread::sleep(std::time::Duration::from_millis(
                number(rest, "sleep")?.max(0) as u64,
            )),
            "reset" => {
                self.session.editor.reset_all();
                self.session.settle(0)?;
            }

            // Through the shell rather than straight to the editor, because releasing the
            // files is only half of it — the window also has to let go of the last picture.
            // The confirmation prompt is not on this path: it belongs to the desktop.
            "close" => {
                self.session.shell.clear_workspace(&mut self.session.editor);
                self.session.settle(0)?;
            }
            "settle" => {
                let quiet = if rest.is_empty() {
                    0
                } else {
                    number(rest, "settle")?.max(0) as u64
                };
                self.session.settle(quiet)?;
            }

            "shot" => self.shot(rest)?,
            "dump-preview" => self.dump_preview(rest)?,
            "state" => {
                let state = state(&self.session.editor);
                self.say(&format!("STATE {state}"));
            }

            "assert-status" => {
                let expected = require(rest, "assert-status")?;
                let actual = self.session.editor.status();

                check(contains(actual, expected), || {
                    format!("expected the status to contain '{expected}', got '{actual}'.")
                })?;
            }
            "assert-mode" => {
                let expected = require(rest, "assert-mode")?;
                let actual = self.session.editor.mode().name();

                check(actual.eq_ignore_ascii_case(expected), || {
                    format!("expected {expected} mode, got {actual}.")
                })?;
            }
            "assert-timecode" => {
                let expected = require(rest, "assert-timecode")?;
                let actual = self.session.editor.timecode_text();

                check(contains(&actual, expected), || {
                    format!("expected the timecode to contain '{expected}', got '{actual}'.")
                })?;
            }
            "assert-frame" => {
                let expected = number(rest, "assert-frame")?;
                let actual = self.session.editor.playhead();

                check(actual == expected, || {
                    format!("expected frame {expected}, got {actual}.")
                })?;
            }

            // Playback advances off a real clock, so the only honest assertion about it is a
            // bounded one. Anything that needs an exact frame should get there with `goto`.
            "assert-frame-between" => {
                let (low, high) = split(rest);
                let (low, high) = (
                    number(low, "assert-frame-between")?,
                    number(high, "assert-frame-between")?,
                );
                let actual = self.session.editor.playhead();

                check((low..=high).contains(&actual), || {
                    format!("expected a frame in [{low}, {high}], got {actual}.")
                })?;
            }
            "assert-zoom" => {
                let expected: f64 = rest
                    .trim()
                    .parse()
                    .map_err(|_| format!("assert-zoom needs a number, got '{rest}'."))?;
                let actual = self.session.editor.timeline_zoom();

                check((actual - expected).abs() <= 0.001, || {
                    format!("expected zoom {expected}, got {actual}.")
                })?;
            }
            "assert-visible-range" => {
                let (start, length) = split(rest);

                if start.is_empty() || length.is_empty() {
                    return Err("assert-visible-range needs a start and a length.".to_owned());
                }

                let expected = (
                    number(start, "assert-visible-range")?,
                    number(length, "assert-visible-range")?,
                );
                let actual = (
                    self.session.editor.visible_start(),
                    self.session.editor.visible_length(),
                );

                check(actual == expected, || {
                    format!(
                        "expected visible [{}, +{}), got [{}, +{}).",
                        expected.0, expected.1, actual.0, actual.1
                    )
                })?;
            }

            // Bounded rather than exact, because the audio sync answers to within a frame or
            // so and pinning it to a single number would make the assertion about the
            // encoder's priming samples rather than about the alignment.
            "assert-overlay-source-start" => {
                let (low, high) = bounds(rest, "assert-overlay-source-start")?;
                let actual = overlay_source_start(&self.session.editor)
                    .ok_or("there is no overlay under the playhead.")?;

                check((low..=high).contains(&actual), || {
                    format!(
                        "expected the overlay to start in source frames [{low}, {high}], got {actual}."
                    )
                })?;
            }
            "assert-overlay-selected" => {
                let actual = self
                    .session
                    .editor
                    .selected_overlay()
                    .ok_or("no overlay is selected.")? as i64;

                if !rest.is_empty() {
                    let expected = number(rest, "assert-overlay-selected")?;

                    check(actual == expected, || {
                        format!("expected overlay {expected} to be selected, got {actual}.")
                    })?;
                }
            }
            "assert-no-overlay-selected" => {
                if let Some(actual) = self.session.editor.selected_overlay() {
                    return Err(format!(
                        "expected no selection, overlay {actual} is selected."
                    ));
                }
            }

            // A range, because a drag is expressed in pixels and lands on whichever frame that
            // column covers. A drag asserted to a single frame would be an assertion about
            // the width of the window.
            "assert-overlay-start" => {
                self.assert_overlay_edge(rest, "assert-overlay-start", true)?
            }
            "assert-overlay-end" => self.assert_overlay_edge(rest, "assert-overlay-end", false)?,

            "draw-rect" => self.drag_rect(rest, "draw-rect", Grab::Anywhere)?,
            "drag-rect-corner" => self.drag_rect(rest, "drag-rect-corner", Grab::Corner)?,
            "drag-rect-side" => self.drag_rect(rest, "drag-rect-side", Grab::Side)?,

            // Through the same helpers the state line reads, so an assertion and a transcript
            // can never disagree about which rectangle "the crop" meant.
            "assert-overlay-src" => {
                let expected = require(rest, "assert-overlay-src")?;
                let actual = overlay_src(&self.session.editor)
                    .map_or_else(|| "none".to_owned(), |rect| rect.to_string());

                check(actual.eq_ignore_ascii_case(expected), || {
                    format!("expected the cut-out region to be {expected}, got {actual}.")
                })?;
            }
            "assert-crop" => {
                let expected = require(rest, "assert-crop")?;
                let actual = crop_in_question(&self.session.editor)
                    .map_or_else(|| "none".to_owned(), |rect| rect.to_string());

                check(actual.eq_ignore_ascii_case(expected), || {
                    format!("expected the crop to be {expected}, got {actual}.")
                })?;
            }
            "assert-delivered" => {
                let expected = require(rest, "assert-delivered")?;
                let (width, height) = self.session.editor.project().delivered_size();
                let actual = format!("{width}x{height}");

                check(actual.eq_ignore_ascii_case(expected), || {
                    format!("expected to deliver {expected}, got {actual}.")
                })?;
            }
            "assert-overlays" => {
                let expected = number(rest, "assert-overlays")?;
                let actual = self.session.editor.project().overlays.len() as i64;

                check(actual == expected, || {
                    format!("expected {expected} overlays, got {actual}.")
                })?;
            }
            "assert-marks" => self.assert_marks(rest)?,
            "assert-no-marks" => self.assert_marks("")?,
            "assert-segments" => {
                let expected = number(rest, "assert-segments")?;
                let actual = self.session.editor.project().base.len() as i64;

                check(actual == expected, || {
                    format!("expected {expected} base segments, got {actual}.")
                })?;
            }
            "assert-segment-selected" => {
                let actual = self
                    .session
                    .editor
                    .selected_segment()
                    .ok_or("no segment is selected.")? as i64;

                if !rest.is_empty() {
                    let expected = number(rest, "assert-segment-selected")?;

                    check(actual == expected, || {
                        format!("expected segment {expected} to be selected, got {actual}.")
                    })?;
                }
            }
            "assert-no-segment-selected" => {
                if let Some(actual) = self.session.editor.selected_segment() {
                    return Err(format!(
                        "expected no selection, segment {actual} is selected."
                    ));
                }
            }
            "assert-muted" => check(self.session.editor.is_muted(), || {
                "expected the preview to be muted, it is not.".to_owned()
            })?,
            "assert-unmuted" => check(!self.session.editor.is_muted(), || {
                "expected the preview to be unmuted, it is not.".to_owned()
            })?,
            "assert-visible" => self.assert_visibility(rest, true)?,
            "assert-hidden" => self.assert_visibility(rest, false)?,
            "assert-has-media" => check(self.session.editor.has_media(), || {
                "no video is open.".to_owned()
            })?,
            "assert-no-media" => check(!self.session.editor.has_media(), || {
                "a video is still open.".to_owned()
            })?,
            "assert-unlocked" => self.assert_unlocked(rest)?,

            _ => {
                return Err(format!(
                    "'{verb}' is not a command. Run with --help for the list."
                ));
            }
        }

        Ok(())
    }

    // ---- loading ----------------------------------------------------------------------

    /// Synthesises a clip: `sample <path> [seconds] [WxH]`.
    ///
    /// The size is optional and last, so every script written before it existed still means
    /// what it said.
    fn sample(&mut self, rest: &str) -> Outcome {
        let (path, tail) = split(rest);

        if path.is_empty() {
            return Err("sample needs a file name.".to_owned());
        }

        let (seconds, size) = split(tail);
        let seconds = if seconds.is_empty() {
            6
        } else {
            count(seconds, "sample")?
        };
        let (width, height) = if size.is_empty() {
            (640, 360)
        } else {
            parse_size(size, "sample")?
        };

        sample_media::write(
            &self.session.runtime.ffmpeg_path(),
            &self.resolve(path),
            seconds,
            width,
            height,
        )
    }

    /// A silent GIF at a fractional rate, for importing as a segment.
    fn sample_gif(&mut self, rest: &str) -> Outcome {
        let (path, tail) = split(rest);

        if path.is_empty() {
            return Err("sample-gif needs a file name.".to_owned());
        }

        let seconds = if tail.is_empty() {
            3
        } else {
            count(tail, "sample-gif")?
        };

        sample_media::write_gif(
            &self.session.runtime.ffmpeg_path(),
            &self.resolve(path),
            seconds,
        )
    }

    /// The two-angle fixture the audio sync is meant for.
    fn sample_angles(&mut self, rest: &str) -> Outcome {
        let (path, tail) = split(rest);

        if path.is_empty() {
            return Err("sample-angles needs a file name.".to_owned());
        }

        let seconds = if tail.is_empty() {
            6
        } else {
            count(tail, "sample-angles")?
        };

        sample_media::write_two_angles(
            &self.session.runtime.ffmpeg_path(),
            &self.resolve(path),
            seconds,
        )
    }

    /// The two-camera fixture: one event in two separate files, heard through two different
    /// rooms and two different microphones.
    ///
    /// Two file names rather than one, because that is the point — a second camera is a
    /// second recording, so nothing is excluded and every offset in it is admissible.
    fn sample_cameras(&mut self, rest: &str) -> Outcome {
        let (near, after_near) = split(rest);
        let (far, tail) = split(after_near);

        if near.is_empty() || far.is_empty() {
            return Err("sample-cameras needs two file names.".to_owned());
        }

        let seconds = if tail.is_empty() {
            12
        } else {
            count(tail, "sample-cameras")?
        };

        sample_media::write_two_cameras(
            &self.session.runtime.ffmpeg_path(),
            &self.resolve(near),
            &self.resolve(far),
            seconds,
        )
    }

    fn load(&mut self, rest: &str, verb: &str, load: impl FnOnce(&mut Editor, &str)) -> Outcome {
        let path = self.existing(require(rest, verb)?)?;

        load(&mut self.session.editor, &path);
        self.session.settle(0)
    }

    // ---- driving ----------------------------------------------------------------------

    fn key(&mut self, rest: &str) -> Outcome {
        let (key, modifiers) = gesture::parse(require(rest, "key")?)?;
        let resolved =
            self.session
                .shell
                .bindings()
                .resolve(key, modifiers, self.session.editor.mode());

        if !self.session.picker.is_posed()
            && let Some(instead) = dialog_instead(resolved)
        {
            return Err(format!(
                "{rest} is bound to {resolved}, which asks for a file. Use: {instead}, or pose-pick first."
            ));
        }

        if self.session.press_key(key, modifiers) == EditorIntent::None {
            return Err(format!(
                "'{rest}' is not bound to anything in {} mode.",
                self.session.editor.mode()
            ));
        }

        self.session.settle(0)
    }

    fn intent(&mut self, rest: &str) -> Outcome {
        let name = require(rest, "intent")?;

        let intent = EditorIntent::ALL
            .iter()
            .copied()
            .find(|intent| {
                *intent != EditorIntent::None && intent.name().eq_ignore_ascii_case(name)
            })
            .ok_or_else(|| format!("'{name}' is not an editor intent."))?;

        if !self.session.picker.is_posed()
            && let Some(instead) = dialog_instead(intent)
        {
            return Err(format!(
                "{intent} asks for a file. Use: {instead}, or pose-pick first."
            ));
        }

        self.session.dispatch(intent);
        self.session.settle(0)
    }

    /// Takes one of the three rows on the overlay source card.
    ///
    /// `range` and `segment` are what `key 1` and `key 2` do and are here only to read as what
    /// they are. `file` is the one that needs its own verb: the row asks for a file, so the
    /// harness supplies the answer the picker would have given and drives everything after
    /// it, exactly as `import` does.
    fn overlay_source(&mut self, rest: &str) -> Outcome {
        let (which, tail) = split(require(rest, "overlay-source")?);

        match which.to_lowercase().as_str() {
            "range" => self
                .session
                .dispatch(EditorIntent::ChooseOverlayMarkedRange),
            "segment" => self.session.dispatch(EditorIntent::ChooseOverlaySegment),
            "cancel" => self.session.dispatch(EditorIntent::Cancel),
            "file" => {
                let path = self.existing(require(tail, "overlay-source file")?)?;
                self.session.editor.import_and_overlay(&path);
            }
            _ => {
                return Err(format!(
                    "'{which}' is not an overlay source. Use range, segment, file <path>, or cancel."
                ));
            }
        }

        self.session.settle(0)
    }

    /// Supplies the answer the next file question will get.
    ///
    /// With an answer posed, the intents that ask — `OpenFile`, `AppendSource`, `Export` and
    /// the rest — can be driven by their own keys, question and all, where they are otherwise
    /// refused. `cancel` poses backing out.
    fn pose_pick(&mut self, rest: &str) -> Outcome {
        let answer = require(rest, "pose-pick")?;
        let posed = (!answer.eq_ignore_ascii_case("cancel"))
            .then(|| self.resolve(answer).to_string_lossy().into_owned());

        self.session.picker.pose(posed);

        Ok(())
    }

    /// Checks what was last asked: `open` or `save`, then a piece of its title.
    fn assert_picked(&mut self, rest: &str) -> Outcome {
        let (kind, title) = split(require(rest, "assert-picked")?);
        let last = self
            .session
            .picker
            .last()
            .ok_or("Nothing has asked for a file.")?;

        let asked = match last.kind {
            PickKind::Open => "Open",
            PickKind::Save => "Save",
        };

        check(asked.eq_ignore_ascii_case(kind), || {
            format!(
                "The last question was {asked} ('{}'), not {kind}.",
                last.title
            )
        })?;

        check(title.is_empty() || contains(&last.title, title), || {
            format!(
                "The last question was titled '{}', which does not mention '{title}'.",
                last.title
            )
        })
    }

    // ---- the timeline's pointer -------------------------------------------------------

    /// Presses on the overlay band at a frame, as a click on the strip does.
    ///
    /// Through the strip's own press-move-release methods — the ones the window procedure
    /// calls — at a point the strip works out for itself. What this exercises is everything
    /// above the operating system's input: the hit test, the grab offset, and the
    /// pixel-to-frame arithmetic that turns a position into an edit.
    fn select_overlay(&mut self, rest: &str) -> Outcome {
        let frame = number(rest, "select-overlay")?;
        let Session { editor, shell, .. } = &mut *self.session;

        let point = shell.strip.overlay_band_point(editor, frame);
        shell.strip.pointer_down(editor, point);
        shell.strip.pointer_up(editor);

        self.session.settle(0)?;
        self.require_selection("select-overlay", frame)
    }

    /// Drags one end of the selected overlay, which trims it rather than moving it.
    ///
    /// The press lands on the clip's own edge, so which of the three gestures happens is still
    /// the strip's decision from a pixel position. The selection is re-checked afterwards
    /// because two clips sitting end to end share an edge, and a press on it belongs to
    /// whichever band the hit test reaches first.
    fn trim_overlay(&mut self, rest: &str) -> Outcome {
        let (edge, to) = split(rest);

        let start = match edge.to_lowercase().as_str() {
            "start" => true,
            "end" => false,
            _ => {
                return Err(format!(
                    "trim-overlay needs 'start' or 'end', got '{edge}'."
                ));
            }
        };

        let to = number(to, "trim-overlay")?;
        let index = self.session.editor.selected_overlay();
        let clip = self
            .session
            .editor
            .selected_overlay_clip()
            .ok_or("trim-overlay: select an overlay first.")?;

        self.drag_band(
            if start {
                clip.range.start
            } else {
                clip.range.end
            },
            to,
            "trim-overlay",
        )?;

        let now = self.session.editor.selected_overlay();

        check(now == index, || {
            format!(
                "trim-overlay: the press on that edge landed on overlay {}, not {}.",
                optional(now),
                optional(index)
            )
        })
    }

    /// Presses on the band at one frame, drags to another, and releases.
    ///
    /// In steps rather than one jump, because that is what a mouse produces and because the
    /// undo history is meant to coalesce them into a single step — a drag that moved in one
    /// call would pass whether it does or not.
    fn drag_band(&mut self, from: i64, to: i64, verb: &str) -> Outcome {
        {
            let Session { editor, shell, .. } = &mut *self.session;
            let point = shell.strip.overlay_band_point(editor, from);
            shell.strip.pointer_down(editor, point);
        }

        self.session.settle(0)?;

        // Before moving anything: a press that missed every band scrubbed instead, and the
        // drag that followed would silently be about nothing.
        self.require_selection(verb, from)?;

        let Session { editor, shell, .. } = &mut *self.session;

        for step in 1..=DRAG_STEPS {
            let point = shell
                .strip
                .overlay_band_point(editor, from + ((to - from) * step / DRAG_STEPS));
            shell.strip.pointer_move(editor, point);
        }

        shell.strip.pointer_up(editor);

        self.session.settle(0)
    }

    fn require_selection(&self, verb: &str, frame: i64) -> Outcome {
        check(self.session.editor.selected_overlay().is_some(), || {
            format!("{verb}: there is no overlay band at frame {frame} to grab.")
        })
    }

    /// Clicks the ruler above the track, which seeks and nothing else.
    ///
    /// The counterpart to `goto`, which reaches past the interface: this is the press a user
    /// makes when they want to move the playhead and not touch anything, and it is the only
    /// way to assert that clicking off the track lets go of a selection.
    fn scrub(&mut self, rest: &str) -> Outcome {
        let frame = number(rest, "scrub")?;
        let Session { editor, shell, .. } = &mut *self.session;

        let point = shell.strip.ruler_point(editor, frame);
        shell.strip.pointer_down(editor, point);
        shell.strip.pointer_up(editor);

        self.session.settle(0)
    }

    /// Drags the playhead along the ruler, as a hand does.
    ///
    /// Different from a run of `scrub`s in the one way that matters: the pointer stays down,
    /// so every position is a move and the playhead outruns the decoder exactly as it does
    /// under a real hand. Nothing built out of press-and-release could have found the preview
    /// showing almost nothing while it moved.
    fn drag_playhead(&mut self, rest: &str) -> Outcome {
        let (from, to) = split(rest);
        let (from, to) = (number(from, "drag-playhead")?, number(to, "drag-playhead")?);

        {
            let Session { editor, shell, .. } = &mut *self.session;
            let point = shell.strip.ruler_point(editor, from);
            shell.strip.pointer_down(editor, point);
        }

        self.session.settle(0)?;

        let Session { editor, shell, .. } = &mut *self.session;

        for step in 1..=DRAG_STEPS {
            let point = shell
                .strip
                .ruler_point(editor, from + ((to - from) * step / DRAG_STEPS));
            shell.strip.pointer_move(editor, point);
        }

        shell.strip.pointer_up(editor);

        self.session.settle(0)
    }

    /// Turns the wheel over the strip, at the frame named.
    ///
    /// The frame is the point of it. The wheel zooms about whatever is under the pointer, so
    /// where the pointer is *is* the behaviour, and a command that only said how far to turn
    /// would leave the anchoring undriven.
    fn wheel(&mut self, rest: &str) -> Outcome {
        let (frame, notches) = split(rest);
        let frame = number(frame, "wheel")?;
        let notches = if notches.is_empty() {
            1
        } else {
            number(notches, "wheel")?
        };

        let Session { editor, shell, .. } = &mut *self.session;
        let point = shell.strip.ruler_point(editor, frame);
        shell.strip.wheel(editor, point, (notches * 120) as i32);

        self.session.settle(0)
    }

    /// Clicks a base segment, on the part of the track clear of any overlay band.
    fn select_segment(&mut self, rest: &str) -> Outcome {
        let frame = number(rest, "select-segment")?;
        let Session { editor, shell, .. } = &mut *self.session;

        let point = shell.strip.segment_point(editor, frame);
        shell.strip.pointer_down(editor, point);
        shell.strip.pointer_up(editor);

        self.session.settle(0)?;
        self.require_segment("select-segment", frame)
    }

    /// Drags a base segment along the track, which rearranges the running order.
    ///
    /// The first move is a nudge a few pixels out of the press. A real pointer crosses the
    /// drag threshold on its way anywhere; a scripted one has to as well, or the press stays
    /// the click that merely selects — which is exactly the distinction the threshold exists
    /// to draw, and therefore the one worth driving through rather than around.
    fn drag_segment(&mut self, rest: &str) -> Outcome {
        let (from, to) = split(rest);
        let (from, to) = (number(from, "drag-segment")?, number(to, "drag-segment")?);

        {
            let Session { editor, shell, .. } = &mut *self.session;
            let point = shell.strip.segment_point(editor, from);
            shell.strip.pointer_down(editor, point);
        }

        self.session.settle(0)?;
        self.require_segment("drag-segment", from)?;

        let Session { editor, shell, .. } = &mut *self.session;
        let press = shell.strip.segment_point(editor, from);

        shell.strip.pointer_move(
            editor,
            Point::new(press.x + if to >= from { NUDGE } else { -NUDGE }, press.y),
        );

        for step in 1..=DRAG_STEPS {
            let point = shell
                .strip
                .segment_point(editor, from + ((to - from) * step / DRAG_STEPS));
            shell.strip.pointer_move(editor, point);
        }

        shell.strip.pointer_up(editor);

        self.session.settle(0)
    }

    fn require_segment(&self, verb: &str, frame: i64) -> Outcome {
        check(self.session.editor.selected_segment().is_some(), || {
            format!("{verb}: there is no base segment at frame {frame} to take hold of.")
        })
    }

    // ---- the placement rectangle ------------------------------------------------------

    /// Presses on the preview, sweeps to a second point of the canvas and lets go.
    ///
    /// Drawing is the only gesture that can give a crop a shape of its own — the keyboard
    /// grows and shrinks a box but never reshapes one — so without this the whole free-shape
    /// feature would be undrivable and a box that quietly snapped back to the output's ratio
    /// would pass every run. The press for a draw has to land outside the box already on
    /// screen, or it moves that box instead, which is what a hand would get too. A corner
    /// reshapes one edge without touching the other; a side moves one edge.
    ///
    /// A trailing `shift` holds the key down for the length of the drag. Held rather than
    /// tapped, because that is what it is: the modifier is read on every move.
    fn drag_rect(&mut self, rest: &str, verb: &str, grab: Grab) -> Outcome {
        let parts: Vec<&str> = rest.split(' ').filter(|part| !part.is_empty()).collect();
        let shift = parts.len() == 5 && parts[4].eq_ignore_ascii_case("shift");

        if parts.len() != 4 && !shift {
            return Err(format!(
                "{verb} needs four numbers and an optional 'shift', got '{rest}'."
            ));
        }

        let at = |index: usize| number(parts[index], verb);
        let (x0, y0, x1, y1) = (at(0)?, at(1)?, at(2)?, at(3)?);

        let Session { editor, shell, .. } = &mut *self.session;
        let placement = &mut shell.placement;

        let press = match grab {
            Grab::Anywhere => placement.point_for(editor, x0 as i32, y0 as i32),
            Grab::Corner => placement.nearest_corner_point(editor, x0 as i32, y0 as i32),
            Grab::Side => placement.nearest_side_point(editor, x0 as i32, y0 as i32),
        };

        placement.pointer_down(editor, press);

        for step in 1..=DRAG_STEPS {
            let point = placement.point_for(
                editor,
                (x0 + ((x1 - x0) * step / DRAG_STEPS)) as i32,
                (y0 + ((y1 - y0) * step / DRAG_STEPS)) as i32,
            );

            placement.pointer_move(editor, point, shift);
        }

        placement.pointer_up();

        self.session.settle(0)
    }

    // ---- capturing --------------------------------------------------------------------

    fn shot(&mut self, rest: &str) -> Outcome {
        let (name, element) = split(rest);

        self.shots += 1;
        let path = self.resolve(&named(name, self.shots));

        let window = self.session.capture()?;

        let picture = if element.is_empty() {
            window
        } else {
            let node = self.find(element)?;
            let part = if node.visible {
                session::crop(&window, node.rect.x, node.rect.y, node.rect.w, node.rect.h)
            } else {
                None
            };

            part.ok_or_else(|| {
                format!(
                    "{element} has no size to capture ({}x{}); it is probably collapsed.",
                    if node.visible {
                        node.rect.w.ceil() as i64
                    } else {
                        0
                    },
                    if node.visible {
                        node.rect.h.ceil() as i64
                    } else {
                        0
                    }
                )
            })?
        };

        check(session::has_content(&picture), || {
            format!(
                "{} is a single flat colour — the window rendered nothing.",
                path.display()
            )
        })?;

        save(&picture, &path)?;

        self.say(&format!("SHOT {}", path.display()));

        if self.options.verbose {
            self.say(&format!("# {}x{}", picture.width(), picture.height()));
        }

        Ok(())
    }

    /// The composited video frame, with no interface around it: the frame actually on screen,
    /// which after a settle is the one the playhead names.
    fn dump_preview(&mut self, rest: &str) -> Outcome {
        self.shots += 1;
        let path = self.resolve(&named(rest, self.shots));

        let frame = self
            .session
            .editor
            .current_frame()
            .ok_or("There is no composited frame; open a video first.")?;

        save(frame, &path)?;
        self.say(&format!("SHOT {}", path.display()));

        Ok(())
    }

    // ---- reading back -----------------------------------------------------------------

    fn assert_overlay_edge(&mut self, rest: &str, verb: &str, start: bool) -> Outcome {
        let (low, high) = bounds(rest, verb)?;
        let range = overlay_range(&self.session.editor)
            .ok_or("there is no overlay selected or under the playhead.")?;
        let actual = if start { range.start } else { range.end };

        check((low..=high).contains(&actual), || {
            format!(
                "expected the overlay to {} in [{low}, {high}], got {actual}.",
                if start { "start" } else { "end" }
            )
        })
    }

    /// Where the in and out marks are, or that there are none.
    ///
    /// Marks are worth asserting on their own because placing an overlay deliberately leaves
    /// them alone — it neither reads them nor spends them — and nothing else about the
    /// document would show it if that stopped being true.
    fn assert_marks(&mut self, rest: &str) -> Outcome {
        let (mark_in, mark_out) = (
            self.session.editor.mark_in(),
            self.session.editor.mark_out(),
        );

        if rest.is_empty() {
            return check(mark_in.is_none() && mark_out.is_none(), || {
                format!(
                    "expected no marks, got in {}, out {}.",
                    optional(mark_in),
                    optional(mark_out)
                )
            });
        }

        let parts: Vec<&str> = rest.split(' ').filter(|part| !part.is_empty()).collect();

        if parts.len() != 2 {
            return Err("assert-marks needs an in and an out.".to_owned());
        }

        let (expected_in, expected_out) = (
            number(parts[0], "assert-marks")?,
            number(parts[1], "assert-marks")?,
        );

        check(
            mark_in == Some(expected_in) && mark_out == Some(expected_out),
            || {
                format!(
                    "expected marks in {expected_in}, out {expected_out}, got in {}, out {}.",
                    optional(mark_in),
                    optional(mark_out)
                )
            },
        )
    }

    fn assert_visibility(&mut self, rest: &str, expected: bool) -> Outcome {
        let name = require(rest, "assert-visible")?;
        let actual = self.find(name)?.visible;

        check(actual == expected, || {
            format!(
                "expected {name} to be {}, it is not.",
                if expected { "visible" } else { "not visible" }
            )
        })
    }

    /// Asserts this process has let go of a file.
    ///
    /// The only honest test of "the handle was released" is to take the file exclusively and
    /// see whether Windows allows it: the decoder opens its files shared for reading, so a
    /// check that asked only for read access would pass while the video was still very much
    /// open. Opened for reading rather than writing so that the assertion never modifies the
    /// file it is asking about, and so it works on a read-only source.
    fn assert_unlocked(&mut self, rest: &str) -> Outcome {
        use std::os::windows::fs::OpenOptionsExt;

        let path = self.resolve(require(rest, "assert-unlocked")?);

        if !path.is_file() {
            return Err(format!(
                "there is no file at '{}' to check.",
                path.display()
            ));
        }

        std::fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(&path)
            .map(|_| ())
            .map_err(|error| format!("'{}' is still held open: {error}", path.display()))
    }

    fn find(&self, name: &str) -> Outcome<bc_ui::shell::Node> {
        self.session
            .shell
            .node(&self.session.editor, name)
            .ok_or_else(|| format!("there is no element named '{name}' in the window."))
    }

    /// Resolves a bare name against the run's output directory.
    fn resolve(&self, path: &str) -> PathBuf {
        let path = Path::new(path);

        if path.is_absolute() {
            path.to_owned()
        } else {
            self.options.output_dir.join(path)
        }
    }

    fn existing(&self, path: &str) -> Outcome<String> {
        let path = self.resolve(path);

        if path.is_file() {
            Ok(path.to_string_lossy().into_owned())
        } else {
            Err(format!("No file at '{}'.", path.display()))
        }
    }
}

enum Grab {
    Anywhere,
    Corner,
    Side,
}

fn save(frame: &bc_media::decode::DecodedFrame, path: &Path) -> Outcome {
    if let Some(directory) = path
        .parent()
        .filter(|directory| !directory.as_os_str().is_empty())
    {
        std::fs::create_dir_all(directory).map_err(|error| error.to_string())?;
    }

    bc_media::png::save_frame(frame, path).map_err(|error| error.to_string())
}

fn named(name: &str, ordinal: u32) -> String {
    if name.is_empty() {
        format!("{ordinal:02}-shot.png")
    } else if name.to_lowercase().ends_with(".png") {
        name.to_owned()
    } else {
        format!("{name}.png")
    }
}

/// Everything worth asserting about, on one line.
///
/// JSON because a run is usually read by whatever asked for it, and one line because a
/// script's output is read as a transcript where a pretty-printed object would bury the
/// commands around it.
pub fn state(editor: &Editor) -> String {
    let project = editor.project();
    let number =
        |value: Option<i64>| value.map_or_else(|| "null".to_owned(), |value| value.to_string());
    let text =
        |value: Option<String>| value.map_or_else(|| "null".to_owned(), |value| quote(&value));
    let flag = |value: bool| if value { "true" } else { "false" }.to_owned();
    let (delivered_width, delivered_height) = project.delivered_size();

    let fields: Vec<(&str, String)> = vec![
        ("playhead", editor.playhead().to_string()),
        ("duration", editor.duration_frames().to_string()),
        ("markIn", number(editor.mark_in())),
        ("markOut", number(editor.mark_out())),
        ("mode", quote(editor.mode().name())),
        ("hasMedia", flag(editor.has_media())),
        ("crops", project.crops.len().to_string()),
        ("overlays", project.overlays.len().to_string()),
        ("segments", project.base.len().to_string()),
        (
            "selectedSegment",
            number(editor.selected_segment().map(|index| index as i64)),
        ),
        // Where the overlay in question reads from in its own source — the number the audio
        // sync moves, and the only way to assert that it landed.
        ("overlaySourceStart", number(overlay_source_start(editor))),
        // Which overlay is picked out on the strip, and where on the timeline the one in
        // question begins and ends — the numbers a drag moves and a trim pulls.
        (
            "selectedOverlay",
            number(editor.selected_overlay().map(|index| index as i64)),
        ),
        (
            "overlayStart",
            number(overlay_range(editor).map(|range| range.start)),
        ),
        (
            "overlayEnd",
            number(overlay_range(editor).map(|range| range.end)),
        ),
        // How long the clip being placed is, settled by the choice of content and not by
        // where it is aimed — the number the clamping exists to protect.
        (
            "overlayLength",
            number(
                editor
                    .pending_overlay_content()
                    .map(|content| content.length_frames),
            ),
        ),
        // The shape of the crop in question and the region an overlay cuts out of its source
        // — both free-shaped, and neither visible in a count.
        (
            "crop",
            text(crop_in_question(editor).map(|rect| rect.to_string())),
        ),
        (
            "overlaySrc",
            text(overlay_src(editor).map(|rect| rect.to_string())),
        ),
        // What comes out, which is the crop's own size when one covers the whole timeline
        // and the output's otherwise.
        (
            "delivered",
            quote(&format!("{delivered_width}x{delivered_height}")),
        ),
        ("muted", flag(editor.is_muted())),
        ("canUndo", flag(editor.can_undo())),
        // What the preview is actually composited at, which is the size it is displayed at
        // rather than the project's own. Nothing else in a run would show it, and a divisor
        // that quietly stopped being applied would look exactly like one that was.
        (
            "previewSize",
            text(
                editor
                    .preview_render_size()
                    .map(|(width, height)| format!("{width}x{height}")),
            ),
        ),
        ("looping", flag(editor.is_looping())),
        // What the strip is actually showing: a mapping that quietly stopped being applied
        // would look exactly like one that was.
        ("zoom", zoom_text(editor.timeline_zoom())),
        ("visibleStart", editor.visible_start().to_string()),
        ("visibleLength", editor.visible_length().to_string()),
        ("status", quote(editor.status())),
    ];

    let body: Vec<String> = fields
        .iter()
        .map(|(name, value)| format!("{}:{value}", quote(name)))
        .collect();

    format!("{{{}}}", body.join(","))
}

/// A zoom to at most two places, with nothing trailing: 1, 2.5, 3.38.
pub fn zoom_text(zoom: f64) -> String {
    let text = format!("{zoom:.2}");
    let text = text.trim_end_matches('0').trim_end_matches('.');

    if text.is_empty() {
        "0".to_owned()
    } else {
        text.to_owned()
    }
}

fn quote(text: &str) -> String {
    format!("\"{}\"", text.replace('\\', "\\\\").replace('"', "\\\""))
}

fn placing(editor: &Editor) -> bool {
    matches!(editor.mode(), EditorMode::Overlay | EditorMode::OverlayCrop)
}

/// The crop being drawn, or the one covering the playhead.
fn crop_in_question(editor: &Editor) -> Option<RectI> {
    if matches!(editor.mode(), EditorMode::Crop | EditorMode::OverlayCrop) {
        return Some(editor.pending_rect());
    }

    editor
        .project()
        .crops
        .iter()
        .find(|crop| crop.range.contains(editor.playhead()))
        .map(|crop| crop.rect)
}

/// The overlay being asked about once nothing is being placed: the selected one, because a
/// clip that has been pointed at is the one in question and trimming its front takes it out
/// from under the playhead; otherwise the one under the playhead, which is what every other
/// overlay command here means by "the overlay".
fn overlay_in_question(editor: &Editor) -> Option<OverlayClip> {
    editor.selected_overlay_clip().or_else(|| {
        editor
            .project()
            .overlays
            .iter()
            .find(|overlay| overlay.range.contains(editor.playhead()))
            .cloned()
    })
}

/// The region the overlay in question cuts out of its source, if any.
fn overlay_src(editor: &Editor) -> Option<RectI> {
    if placing(editor) {
        editor.pending_overlay_src()
    } else {
        overlay_in_question(editor)?.src
    }
}

/// The source in-point of the overlay in question.
///
/// Placement is checked first, because while an overlay is being positioned the pending value
/// is the one the sync key writes and the committed list does not yet contain it.
fn overlay_source_start(editor: &Editor) -> Option<i64> {
    if placing(editor) {
        Some(editor.pending_overlay_source_start())
    } else {
        Some(overlay_in_question(editor)?.source_start_frame)
    }
}

/// What the overlay in question covers on the timeline.
fn overlay_range(editor: &Editor) -> Option<FrameRange> {
    if placing(editor) {
        Some(editor.pending_range())
    } else {
        Some(overlay_in_question(editor)?.range)
    }
}

// ---- odds and ends --------------------------------------------------------------------

/// Splits a line into its first word and everything after it.
fn split(line: &str) -> (&str, &str) {
    match line.split_once(' ') {
        Some((head, tail)) => (head, tail.trim()),
        None => (line, ""),
    }
}

fn require<'t>(rest: &'t str, verb: &str) -> Outcome<&'t str> {
    if rest.is_empty() {
        Err(format!("{verb} needs an argument."))
    } else {
        Ok(rest)
    }
}

fn number(text: &str, verb: &str) -> Outcome<i64> {
    text.trim()
        .parse::<i32>()
        .map(i64::from)
        .map_err(|_| format!("{verb} needs a number, got '{text}'."))
}

/// A number of something, which there cannot be fewer than none of.
fn count(text: &str, verb: &str) -> Outcome<usize> {
    usize::try_from(number(text, verb)?)
        .map_err(|_| format!("{verb} needs a number, got '{text}'."))
}

/// One number, or a low and a high.
fn bounds(rest: &str, verb: &str) -> Outcome<(i64, i64)> {
    let (low, high) = split(rest);
    let low = number(low, verb)?;

    Ok((
        low,
        if high.is_empty() {
            low
        } else {
            number(high, verb)?
        },
    ))
}

/// Parses a `WxH` token.
fn parse_size(text: &str, verb: &str) -> Outcome<(u32, u32)> {
    let parts: Vec<&str> = text.split(['x', 'X']).collect();
    let side = |part: &str| {
        part.parse::<u32>()
            .ok()
            .filter(|side| *side >= 2 && side % 2 == 0)
    };

    match parts.as_slice() {
        [width, height] => side(width).zip(side(height)),
        _ => None,
    }
    .ok_or_else(|| {
        format!("'{text}' is not a size for {verb}. Use WxH, both even, such as 640x480.")
    })
}

fn contains(text: &str, piece: &str) -> bool {
    text.to_lowercase().contains(&piece.to_lowercase())
}

fn optional<T: ToString>(value: Option<T>) -> String {
    value.map_or_else(String::new, |value| value.to_string())
}

fn check(holds: bool, why: impl FnOnce() -> String) -> Outcome {
    if holds { Ok(()) } else { Err(why()) }
}
