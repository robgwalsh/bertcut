//! The intents that begin with a question about a file: open, import, append, save one
//! frame, export.
//!
//! Every one of them asks through the [`FilePicker`] the editor was given and through
//! nothing else. In the app that is BertBrowser or the Windows dialog, both of which belong
//! to the desktop and appear on the user's screen wherever this window is; a scripted run is
//! handed one that answers from the script. A new place that asks for a file asks the
//! picker, never a dialog of its own.

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use bc_core::export::{ExportMode, ExportSettings, GifBlocker, LosslessBlocker, planner};
use bc_core::input::EditorIntent;
use bc_core::picking::{PickKind, PickRequest};
use bc_core::timeline::TimelineResolver;
use bc_media::{CancelToken, CapabilityCache, ExportRunError, ExportRunner, PreviewEngine, png};

use super::Editor;
use crate::changes::Changes;

/// Where an answer to a [`PickRequest`] goes: the chosen path, or `None` for backing out.
pub type PickAnswer = Box<dyn FnOnce(Option<String>) + Send>;

/// Something that can ask the user which file.
///
/// `answer` may be called from any thread, and before or after `pick` returns: a modal
/// dialog answers before it comes back, and a picker living in another program answers
/// whenever that program does. Either way the editor hears about it as a posted task, so a
/// picker never runs editor code itself.
pub trait FilePicker {
    fn pick(&mut self, request: PickRequest, answer: PickAnswer);
}

const VIDEO_FILTER: &str = "Video files|*.mp4;*.mkv;*.mov;*.avi;*.webm;*.m4v;*.gif|All files|*.*";

impl Editor {
    /// Gives the editor its way of asking for a file. Without one, the file intents say so.
    pub fn set_picker(&mut self, picker: Box<dyn FilePicker>) {
        self.picker = Some(picker);
    }

    /// Carries out an intent, whether a key or a toolbar button asked for it.
    ///
    /// The single place the two halves of the app meet. A button that called an operation
    /// directly would be a second implementation of the same action, free to drift from the
    /// key that is supposed to be its equal. The harness enters here too, for the same
    /// reason: a test that reached past this would be testing something the user cannot do.
    ///
    /// `ToggleSettings` is the one intent that is nobody's but the window's, and is not
    /// handled here.
    pub fn invoke(&mut self, intent: EditorIntent) {
        match intent {
            EditorIntent::OpenFile => self.ask(
                PickRequest::new(PickKind::Open, "Open a video", VIDEO_FILTER),
                |editor, path| editor.open(&path),
            ),

            EditorIntent::ImportSource => self.ask(
                PickRequest::new(PickKind::Open, "Import a video to overlay", VIDEO_FILTER),
                |editor, path| editor.import(&path),
            ),

            // Backing out of the picker leaves the card up rather than abandoning the
            // overlay: the user answered "not that file", not "never mind".
            EditorIntent::ChooseOverlayFile => self.ask(
                PickRequest::new(PickKind::Open, "Choose a video to overlay", VIDEO_FILTER),
                |editor, path| editor.import_and_overlay(&path),
            ),

            EditorIntent::AppendSource => self.append_file(),
            EditorIntent::Export => self.export(),
            EditorIntent::SaveFrame => self.save_frame(),
            other => self.dispatch(other),
        }
    }

    /// True while a question about a file is out and unanswered.
    pub fn is_picking(&self) -> bool {
        self.picking
    }

    /// Asks for a file, and carries on with `then` if one is chosen.
    ///
    /// One question at a time: a second press while one is out is ignored rather than
    /// stacked, because the answers would arrive in an order nobody chose.
    fn ask(
        &mut self,
        request: PickRequest,
        then: impl FnOnce(&mut Editor, String) + Send + 'static,
    ) {
        if self.picking {
            return;
        }

        let Some(picker) = self.picker.as_mut() else {
            self.set_status("There is nothing here to choose a file with.");
            return;
        };

        self.picking = true;
        self.changes |= Changes::PICKING;

        let poster = self.poster.clone();

        picker.pick(
            request,
            Box::new(move |path| {
                poster.post(Box::new(move |editor| {
                    editor.picking = false;
                    editor.note(Changes::PICKING);

                    if let Some(path) = path {
                        then(editor, path);
                    }
                }));
            }),
        );
    }

    /// The folder the first source lives in, and its name without the extension.
    fn beside_the_first_source(&self) -> (Option<String>, String) {
        let first = Path::new(&self.project().sources[0].path);

        (
            first
                .parent()
                .map(|folder| folder.to_string_lossy().into_owned()),
            first
                .file_stem()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned(),
        )
    }

    /// Adds a video: the first one, or another onto the end of the timeline.
    ///
    /// This is the toolbar's front door — the one button that says what it is — so on an
    /// empty editor it has to read as "open a video" rather than as an appending operation
    /// against a timeline that does not exist yet. `append` already falls through to an open
    /// in that case; the title is what tells the user so before they commit.
    fn append_file(&mut self) {
        let mut request = PickRequest::new(
            PickKind::Open,
            if self.has_media() {
                "Add a video to the end of the timeline"
            } else {
                "Open a video"
            },
            VIDEO_FILTER,
        );

        // Beside what is already open, because the next clip of one recording session is
        // nearly always in the same folder as the last.
        if self.has_media() {
            request.start_directory = self.beside_the_first_source().0;
        }

        self.ask(request, |editor, path| editor.append(&path));
    }

    /// Writes the frame under the playhead out as a PNG.
    ///
    /// **Rendered again at the delivered size rather than saved from the screen.** The pump
    /// composites at the size the preview is *displayed* at, which is the delivered size
    /// divided by up to four — so saving what is on screen would hand back a
    /// quarter-resolution still of a 4K recording and say nothing about it. A still that is
    /// secretly smaller than the footage it came from is a trap, and it would be found much
    /// later than it was made.
    ///
    /// A throwaway engine on a background thread. The pump keeps its decoders, its ring and
    /// its read-ahead untouched, so pressing F during playback costs the picture nothing.
    fn save_frame(&mut self) {
        if !self.has_media() {
            self.set_status("Nothing to save.");
            return;
        }

        let frame = self.playhead;
        let (folder, stem) = self.beside_the_first_source();

        let request = PickRequest {
            start_directory: folder,
            default_name: Some(format!("{stem}-{frame}.png")),
            ..PickRequest::new(PickKind::Save, "Save this frame", "PNG image|*.png")
        };

        self.ask(request, move |editor, path| {
            let project = editor.project().clone();
            let (width, height) = project.delivered_size();
            let lookups = editor.lookups.clone();
            let destination = PathBuf::from(&path);

            editor.set_status("Saving the frame...");

            editor.background(
                move || -> Result<(), String> {
                    let sources = project.clone();
                    let mut engine = PreviewEngine::for_still(
                        &project,
                        Box::new(move |id| lookups.require_index(id)),
                        Box::new(move |id| PathBuf::from(&sources.require_source(id).path)),
                    );

                    let rendered = engine
                        .render(&mut TimelineResolver::new(project.clone()), frame)
                        .map_err(|error| error.to_string())?;

                    if !rendered {
                        return Err("that frame could not be decoded.".to_owned());
                    }

                    png::save_frame(engine.canvas(), &destination)
                        .map_err(|error| error.to_string())
                },
                move |editor, saved| {
                    editor.set_status(match saved {
                        Ok(()) => format!("Saved {width}x{height} frame to {path}"),
                        Err(message) => {
                            format!("Could not save the frame: {}", first_line(&message))
                        }
                    });
                },
            );
        });
    }

    /// True while an export is running, which is when the Save as button is a stop button.
    pub fn is_exporting(&self) -> bool {
        self.export.is_some()
    }

    /// Writes the edit out, or stops the one already running.
    ///
    /// One button for both, because there is only ever one export and it is the button the
    /// user just pressed — a separate stop control would be dead the whole time nothing is
    /// exporting. `Esc` is deliberately not bound to this: it means "clear the marks"
    /// everywhere else, and a key whose meaning depends on invisible state is one you can
    /// only learn by tripping over it.
    fn export(&mut self) {
        // The second press is the cancel. The runner asks ffmpeg to stop by writing "q" and
        // gives it a grace period, so a cancelled export leaves no half-muxed file behind.
        if let Some(running) = &self.export {
            running.cancel();
            self.set_status("Stopping the export...");
            return;
        }

        if !self.has_media() {
            self.set_status("Nothing to export.");
            return;
        }

        let (folder, stem) = self.beside_the_first_source();

        let request = PickRequest {
            start_directory: folder,
            default_name: Some(format!("{stem}-edit.mp4")),
            ..PickRequest::new(
                PickKind::Save,
                "Save as",
                "MP4 video|*.mp4|Animated GIF|*.gif",
            )
        };

        self.ask(request, |editor, destination| {
            editor.export_to(&destination)
        });
    }

    /// Exports to a destination already chosen.
    pub fn export_to(&mut self, destination: &str) {
        if self.export.is_some() || !self.has_media() {
            return;
        }

        self.flush_session();

        let temp = scratch_directory();
        let planned = planner::plan(
            self.project(),
            &ExportSettings::new(destination),
            self.runtime.capabilities(),
            &|id| self.lookups.require_index(id),
            &temp.to_string_lossy(),
        );

        let plan = match planned {
            Ok(plan) => plan,
            Err(error) => {
                self.set_status(format!("Export failed: {}", first_line(&error.to_string())));
                return;
            }
        };

        // Answered before any work: a GIF of an hour-long edit is a refusal, not a wait.
        if plan.gif_blocker != GifBlocker::None {
            let why = describe_gif_blocker(plan.gif_blocker);
            self.set_status(format!("Cannot write a GIF: {why}."));
            return;
        }

        let mode = match plan.mode {
            ExportMode::LosslessVideo => "lossless".to_owned(),
            ExportMode::Gif => "GIF".to_owned(),
            ExportMode::Render => format!("re-encoding ({})", describe_blocker(plan.blocker)),
        };

        let cancel = CancelToken::new();
        self.export = Some(cancel.clone());
        self.note(Changes::EXPORT);
        self.set_status(format!("Exporting — {mode}..."));

        let runner = ExportRunner::new(&self.runtime);
        let progress = self.poster.clone();
        let destination = destination.to_owned();

        self.background(
            move || {
                let mut report = |status: bc_media::ExportStatus| {
                    let line = format!(
                        "Exporting — {mode} — {:.0}% — {} — Save as stops it",
                        status.fraction * 100.0,
                        status.description
                    );

                    progress.post(Box::new(move |editor| {
                        // A line that was still on its way when the export ended would
                        // otherwise write over how it ended.
                        if editor.export.is_some() {
                            editor.set_status(line);
                        }
                    }));
                };

                let outcome = runner.run(&plan, &temp, Some(&mut report), &cancel);

                // Best effort: the plan's own files are already gone, and a directory that
                // will not delete is in the system's temp either way.
                let _ = std::fs::remove_dir_all(&temp);
                outcome
            },
            move |editor, outcome| {
                editor.export = None;
                editor.note(Changes::EXPORT);
                editor.finish_export(&destination, outcome);
            },
        );
    }

    fn finish_export(&mut self, destination: &str, outcome: Result<(), ExportRunError>) {
        let status = match outcome {
            Ok(()) => format!("Exported to {destination}"),
            Err(ExportRunError::Cancelled) => "Export cancelled.".to_owned(),

            // An encoder that was probed as working and now will not initialise means the
            // machine changed underneath the remembered answer — a card pulled, a driver
            // rolled back. The memo is the thing that is wrong, so throw it away and let the
            // next launch re-probe.
            Err(ExportRunError::Ffmpeg(message)) if looks_like_an_encoder_failure(&message) => {
                CapabilityCache::in_directory(&self.paths.cache).invalidate();

                format!(
                    "Export failed: {} — restart to re-detect your encoders.",
                    first_line(&message)
                )
            }

            Err(error) => format!("Export failed: {}", first_line(&error.to_string())),
        };

        self.set_status(status);
    }
}

/// A directory of this export's own under the system's temp.
fn scratch_directory() -> PathBuf {
    let moment = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_nanos());

    std::env::temp_dir()
        .join("BertCut")
        .join(format!("{:x}-{moment:x}", std::process::id()))
}

fn first_line(message: &str) -> &str {
    message.lines().next().unwrap_or_default()
}

/// Whether an ffmpeg failure is the encoder refusing to start rather than the edit being
/// wrong.
fn looks_like_an_encoder_failure(message: &str) -> bool {
    let message = message.to_ascii_lowercase();

    [
        "nvcuda",
        "cannot load",
        "cannot init",
        "openencodesessionex",
        "no capable devices",
        "error initializing output stream",
    ]
    .iter()
    .any(|sign| message.contains(sign))
}

fn describe_blocker(blocker: LosslessBlocker) -> &'static str {
    match blocker {
        LosslessBlocker::HasCrop => "a crop changes the pixels",
        LosslessBlocker::HasOverlay => "an overlay changes the pixels",
        LosslessBlocker::MultipleSources => "more than one source",
        LosslessBlocker::CutsMissKeyframes => "a cut resumes mid-GOP",
        LosslessBlocker::Disabled => "exact cuts requested",
        LosslessBlocker::None => "",
    }
}

fn describe_gif_blocker(blocker: GifBlocker) -> String {
    match blocker {
        GifBlocker::TooLong => format!(
            "the edit is longer than the {} seconds a GIF is good for",
            ExportSettings::DEFAULT_GIF_MAX_SECONDS
        ),
        GifBlocker::NothingToWrite => "there is nothing on the timeline".to_owned(),
        GifBlocker::None => String::new(),
    }
}
