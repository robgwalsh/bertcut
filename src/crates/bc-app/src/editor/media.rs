//! Bringing video in and letting go of it: open, import, append, reset, close.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use bc_core::audio::AudioPeaks;
use bc_core::edits::timeline_edits;
use bc_core::input::EditorMode;
use bc_core::media::SourceIndex;
use bc_core::model::{EditorDocument, OutputFormat, Project, RectI, SourceMedia};
use bc_core::session::session_store;
use bc_core::time::FrameRange;
use bc_media::audio::AudioPeaksCache;
use bc_media::{CancelToken, MediaProber, PreviewPump, ProbeResult, PumpEvents, SourceIndexCache};

use super::{Editor, PeaksMap, empty_project, file_name, peaks_in};
use crate::changes::Changes;

/// What opening a file found, gathered off the editor's thread.
struct Opened {
    probe: ProbeResult,

    /// Last session's edits to this video, with an index for each source they name — or
    /// `None` when there were none, or a file they need has gone.
    restored: Option<(Project, SourceIndices)>,
}

type SourceIndices = Vec<(i32, Arc<SourceIndex>)>;

impl Editor {
    fn prober(&self) -> impl Fn(&Path) -> Result<ProbeResult, String> + Send + Sync + 'static {
        let runtime = self.runtime.clone();
        let cache = self.paths.cache.clone();

        move |path| {
            MediaProber::new(&runtime, SourceIndexCache::in_directory(&cache))
                .probe(path)
                .map_err(|error| error.to_string())
        }
    }

    /// Opens a video as a new project, bringing back last session's edits to it if there
    /// were any. Returns at once; [`is_busy`](Self::is_busy) is true until it lands.
    pub fn open(&mut self, path: &str) {
        self.set_busy(true);
        self.note(Changes::OPENING);
        self.set_status(format!("Reading {}...", file_name(path)));

        let probe = self.prober();
        let sessions = self.paths.sessions.clone();
        let file = PathBuf::from(path);
        let named = path.to_owned();

        self.background(
            move || -> Result<Opened, String> {
                let found = probe(&file)?;

                // Reopening a video silently restores the edits made to it last time.
                let restored = session_store::try_load_in(&sessions, &found.media.content_key)
                    .filter(|project| project.sources.iter().all(|s| Path::new(&s.path).is_file()));

                let restored = match restored {
                    None => None,
                    Some(project) => {
                        // Together rather than one at a time: each of these is an independent
                        // probe of a different file, and a restore is on the path between
                        // launching and being able to edit. Serially, a session holding
                        // three sources waited out three of them.
                        let others: Vec<&SourceMedia> =
                            project.sources.iter().filter(|s| s.id != 1).collect();

                        let indices = std::thread::scope(|scope| {
                            let probes: Vec<_> = others
                                .iter()
                                .map(|source| {
                                    let probe = &probe;
                                    scope.spawn(move || {
                                        probe(Path::new(&source.path)).map(|p| (source.id, p.index))
                                    })
                                })
                                .collect();

                            probes
                                .into_iter()
                                .map(|handle| {
                                    handle
                                        .join()
                                        .unwrap_or_else(|_| Err("probe failed".to_owned()))
                                })
                                .collect::<Result<Vec<_>, String>>()
                        })?;

                        Some((project, indices))
                    }
                };

                Ok(Opened {
                    probe: found,
                    restored,
                })
            },
            move |editor, opened| {
                match opened {
                    Ok(opened) => editor.finish_open(&named, opened),
                    Err(message) => editor
                        .set_status(format!("Could not open {}: {message}", file_name(&named))),
                }

                editor.set_busy(false);
            },
        );
    }

    fn finish_open(&mut self, path: &str, opened: Opened) {
        let Opened { probe, restored } = opened;

        let media = probe.media.clone();
        let output = OutputFormat::new(media.width, media.height, media.frame_rate);
        let fresh =
            timeline_edits::import_source(&Arc::new(Project::empty(output)), media.clone(), true);

        self.session_key = Some(media.content_key.clone());
        self.document = EditorDocument::with_label(fresh, "Open video");

        // Indices are keyed by source id and ids start again at 1 with every open, so
        // anything left from the last video is a keyframe table filed under a number this
        // project is about to reuse: an overlay that was source 2 in the previous video
        // would seek this video's source 2 by the wrong timestamps, silently and with no
        // error to show for it.
        //
        // Cleared here rather than beside the probe so that a probe that fails leaves the
        // video already open still working.
        self.lookups.clear_indices();
        self.lookups.set_index(1, probe.index);

        // Envelopes are keyed by source id for exactly the same reason the indices are, and
        // go stale in exactly the same way. Replaced rather than emptied: a build still
        // running for the last video then finishes into a map nobody reads.
        self.player.stop();
        self.peaks = PeaksMap::default();

        self.dispose_pump();
        self.pump = Some(self.create_pump(output));

        let usable = restored.is_some();

        if let Some((project, indices)) = restored {
            for (id, index) in indices {
                self.lookups.set_index(id, index);
            }

            // The restore is pushed onto the undo stack, so Ctrl+Z discards it — which is
            // why this needs no "restore or start fresh?" prompt.
            self.document.replace("Restore session", Arc::new(project));
        }

        self.playhead = 0;
        self.set_marks(None, None);
        self.reset_timeline_window();
        self.set_mode(EditorMode::Normal);

        for source in self.project().sources.clone().iter() {
            self.begin_peaks(source);
        }

        self.note(Changes::PLAYHEAD);
        self.on_document_changed();

        let name = file_name(path);

        if usable {
            self.set_status(format!(
                "{name} — restored your previous edits (Ctrl+Z to discard)"
            ));
            self.session_restored = Some(name);
        } else {
            self.set_status(describe(&media));
        }
    }

    /// Imports an additional video, available as an overlay source.
    ///
    /// It is not appended to the base track — importing a webcam recording should not
    /// lengthen the timeline, it should give you something to put on top of it.
    pub fn import(&mut self, path: &str) {
        self.import_then(path, |_| {});
    }

    /// Brings a file in and takes it straight into placement, whole.
    ///
    /// The card's third row. Split from the file dialog that normally supplies the path so
    /// a scripted run can drive everything except the picker itself.
    pub fn import_and_overlay(&mut self, path: &str) {
        let before = self.project().sources.len();

        self.import_then(path, move |editor| {
            // A failed import has already said so in the status; saying it again in other
            // words would only cover that up.
            if editor.project().sources.len() == before {
                return;
            }

            if let Some(id) = editor.project().sources.last().map(|source| source.id) {
                editor.choose_overlay_file(id);
            }
        });
    }

    fn import_then(&mut self, path: &str, then: impl FnOnce(&mut Editor) + Send + 'static) {
        if !self.has_media() {
            self.open(path);
            return;
        }

        self.set_busy(true);

        let probe = self.prober();
        let file = PathBuf::from(path);
        let name = file_name(path);

        self.background(
            move || probe(&file),
            move |editor, probed| {
                match probed {
                    Ok(probe) => {
                        let id = editor.add_source(&format!("Import {name}"), probe, false);
                        if id.is_some() {
                            editor.set_status(format!("{name} imported — press P to overlay it"));
                        }
                    }
                    Err(message) => {
                        editor.set_status(format!("Could not import {name}: {message}"));
                    }
                }

                editor.set_busy(false);
                then(editor);
            },
        );
    }

    /// Files a probed source's index and adds it to the document. `None` when the editor
    /// was emptied while the probe ran, and there is no longer anything to add it to.
    fn add_source(&mut self, label: &str, probe: ProbeResult, append_to_base: bool) -> Option<i32> {
        let next_id = self.project().sources.iter().map(|s| s.id).max()? + 1;
        self.lookups.set_index(next_id, probe.index);

        let media = probe.media;
        self.apply(
            label,
            |p| timeline_edits::import_source(p, media, append_to_base),
            None,
        );

        let source = self.project().find_source(next_id)?.clone();
        self.begin_peaks(&source);

        Some(next_id)
    }

    /// Adds a video to the end of the base track, as a new segment.
    ///
    /// The counterpart to [`import`](Self::import): importing gives you something to put on
    /// top of the timeline, appending makes it part of the timeline. Its length is converted
    /// into output frames on the way in, so joining a 60 fps capture onto a 30 fps recording
    /// cannot drift; its picture is scaled to the project's frame, by the preview and the
    /// export alike.
    pub fn append(&mut self, path: &str) {
        if !self.has_media() {
            self.open(path);
            return;
        }

        let name = file_name(path);

        self.set_busy(true);
        self.note(Changes::OPENING);
        self.set_status(format!("Reading {name}..."));

        let probe = self.prober();
        let file = PathBuf::from(path);

        self.background(
            move || probe(&file),
            move |editor, probed| {
                match probed {
                    Ok(probe) => editor.finish_append(&name, probe),
                    Err(message) => editor.set_status(format!("Could not add {name}: {message}")),
                }

                editor.set_busy(false);
            },
        );
    }

    fn finish_append(&mut self, name: &str, probe: ProbeResult) {
        let (width, height) = (probe.media.width, probe.media.height);
        let join = self.duration_frames();

        if self
            .add_source(&format!("Add {name}"), probe, true)
            .is_none()
        {
            return;
        }

        if self.duration_frames() == join {
            self.set_status(format!("{name} has no frames to add."));
            return;
        }

        // Land on the join: that is the frame the user wants to look at, and the one they
        // are most likely to trim from.
        self.playhead = join;
        self.set_marks(None, None);

        self.note(Changes::PLAYHEAD);
        self.follow_playhead();
        self.render_current_frame();

        let output = self.project().output;
        let stretched = if width * output.height != output.width * height {
            format!(
                " — {width}x{height} stretched to the project's {}x{} frame",
                output.width, output.height
            )
        } else {
            String::new()
        };

        self.set_status(format!(
            "{name} added to the end{stretched} — Ctrl+Z to undo"
        ));
    }

    /// Throws away every edit and returns to the video as it was opened.
    ///
    /// Goes through the undo stack like any other edit, so the confirmation prompt in front
    /// of it is about intent rather than about anything being unrecoverable — Ctrl+Z brings
    /// the whole edit back.
    pub fn reset_all(&mut self) {
        if !self.has_media() {
            self.set_status("Nothing to reset.");
            return;
        }

        // The first source is the video the session is keyed to; everything else was
        // imported or appended on top of it and goes away with the edits.
        let original = self.project().sources[0].clone();
        let output = OutputFormat {
            sample_rate: self.project().output.sample_rate,
            ..OutputFormat::new(original.width, original.height, original.frame_rate)
        };

        let fresh = timeline_edits::import_source(
            &Arc::new(Project::empty(output)),
            original.clone(),
            true,
        );

        // Importing renumbers from scratch, so the index has to follow the new id — and so
        // does the envelope, for the same reason: a stale one filed under a number this
        // project is about to reuse would draw the wrong waveform and sync against it.
        let id = fresh.sources[0].id;
        if self.lookups.index(id).is_none() {
            self.lookups
                .set_index(id, self.lookups.require_index(original.id));
        }

        let kept = self.peaks_for(original.id);
        self.player.stop();
        self.peaks = PeaksMap::default();
        if let Some(kept) = kept {
            self.file_peaks(id, Some(kept));
        }

        self.playhead = 0;
        self.set_marks(None, None);
        self.set_mode(EditorMode::Normal);
        self.note(Changes::PLAYHEAD);
        self.reset_timeline_window();

        self.document.replace("Reset everything", fresh);
        self.on_document_changed();

        // Decoders are cached per source, and the sources that were dropped here will never
        // be asked for again.
        if let Some(pump) = &self.pump {
            pump.reset();
        }
        self.render_current_frame();

        self.set_status("Reset to the original video — Ctrl+Z to undo");
    }

    /// Empties the editor and lets go of every file it had open.
    ///
    /// A different thing from [`reset_all`](Self::reset_all), which is an edit: that one
    /// goes on the undo stack and leaves the video open in front of you. This ends the
    /// session. The document, the probe indices, the decoders and the handles behind them
    /// all go, and the window is back to where it was before anything was opened — so there
    /// is nothing left to undo it in, and the prompt in front of this one is doing real work.
    ///
    /// Dropping the preview is the part that actually releases the files. It keeps a decoder
    /// per source and each of those holds its video open for as long as it lives, which is
    /// what stops the user renaming or deleting a file they have finished with.
    ///
    /// The session is flushed on the way out rather than thrown away. Edits autosave against
    /// the video's content key and that is this app's entire persistence story; closing a
    /// video says you are done looking at it, not that the afternoon's cuts should
    /// evaporate. Open the same file again and they come back.
    pub fn close_all(&mut self) {
        // Before anything else: saving gives up the moment the project is empty, so a flush
        // after the teardown would silently write nothing.
        self.flush_session();

        // Stop the transport before the decoders go, so no tick is mid-render when they do,
        // and leave placement mode so the rectangle editor lets go of the pointer. The audio
        // player holds decoders of its own on a device thread, and stopping it joins that
        // thread — without which the file would stay open after the editor said it was
        // closed.
        self.set_shuttle_rate(0);
        self.player.stop();
        self.clock = None;
        self.set_mode(EditorMode::Normal);

        // So the rebuild below is free to drop the selections: a drag left open would tell
        // it the index still means something, against a document that no longer exists.
        self.end_overlay_drag();
        self.end_segment_drag();

        self.dispose_pump();

        self.peaks = PeaksMap::default();
        self.lookups.clear_indices();
        self.session_key = None;

        self.document = EditorDocument::new(empty_project());

        self.playhead = 0;
        self.set_marks(None, None);
        self.reset_timeline_window();

        // The field rather than the setter: the setter renders, and there is nothing left to
        // render with.
        self.pending_rect = RectI::default();
        self.set_pending_range(FrameRange::new(0, 0));
        self.pending_content = None;
        self.pending_src = None;

        // Tells everything drawing this that the project is empty — which is also what puts
        // the strip and the placement layer back.
        self.on_document_changed();

        // That last call armed the autosave, as every document change does. There is nothing
        // to save and no key to save it under.
        self.autosave_due = None;
        self.note(Changes::PLAYHEAD);

        self.set_status("Closed — press Ctrl+O to open a video.");
    }

    // ---- envelopes -------------------------------------------------------------------

    fn file_peaks(&self, source_id: i32, peaks: Option<Arc<AudioPeaks>>) {
        self.peaks
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(source_id, peaks);
    }

    /// Starts building a source's envelope, unless it is already built or under way.
    ///
    /// Off the editor's thread and without `is_busy`: this decodes a whole audio track,
    /// which on a long recording is seconds, and nothing the user is doing needs to wait for
    /// it. The waveform appears when it appears. Pressing the sync key *does* wait, because
    /// at that point the answer is what was asked for.
    pub(super) fn begin_peaks(&mut self, source: &SourceMedia) {
        if !source.has_audio {
            // Recorded as "known to have none", so the sync key can say so immediately
            // rather than waiting for a build that would find nothing.
            self.file_peaks(source.id, None);
            return;
        }

        if self
            .peaks
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .contains_key(&source.id)
        {
            return;
        }

        let load = self.peaks_loader();
        let source = source.clone();

        self.background(
            move || load(&source).is_some(),
            |editor, built| {
                if built {
                    editor.note(Changes::PEAKS);
                }
            },
        );
    }

    /// Builds or loads one source's envelope into the current map. Safe on any thread.
    ///
    /// A failure is cached as "no audio" rather than retried, so a file that cannot be
    /// decoded does not have its whole track re-attempted on every keystroke.
    pub(super) fn peaks_loader(
        &self,
    ) -> impl Fn(&SourceMedia) -> Option<Arc<AudioPeaks>> + Send + Sync + 'static {
        let map = self.peaks.clone();
        let cache = AudioPeaksCache::in_directory(&self.paths.cache);
        let sample_rate = self.project().output.sample_rate;

        move |source| {
            if let Some(existing) = peaks_in(&map, source.id) {
                return Some(existing);
            }

            let built = cache
                .get_or_build(
                    Path::new(&source.path),
                    &source.content_key,
                    sample_rate,
                    None,
                    &CancelToken::new(),
                )
                .ok()
                .flatten()
                .map(Arc::new);

            map.lock()
                .unwrap_or_else(|p| p.into_inner())
                .insert(source.id, built.clone());
            built
        }
    }

    // ---- the pump --------------------------------------------------------------------

    /// Builds the pump for a newly opened project.
    ///
    /// Recreated per open rather than re-pointed, because an open replaces both the indices
    /// and the document it decodes through. The render size the shell last asked for is
    /// carried across, so a second video does not spend its first frame at full resolution
    /// before the next resize corrects it.
    fn create_pump(&self, output: OutputFormat) -> PreviewPump {
        let (indices, paths) = (self.lookups.clone(), self.lookups.clone());
        let (ready, failed) = (self.poster.clone(), self.poster.clone());

        // Both fire on the pump thread, so both hop back.
        let events = PumpEvents {
            frame_ready: Some(Box::new(move || {
                ready.post(Box::new(|editor| editor.present_latest()));
            })),
            failed: Some(Box::new(move |message| {
                let message = format!("Preview failed: {message}");
                failed.post(Box::new(move |editor| editor.set_status(message)));
            })),
        };

        let pump = PreviewPump::new(
            output,
            Box::new(move |id| indices.require_index(id)),
            Box::new(move |id| paths.path(id)),
            events,
        );

        if let Some((width, height)) = self.render_size {
            pump.set_render_size(width, height);
        }

        pump
    }

    pub(super) fn dispose_pump(&mut self) {
        // Dropped first: it is on loan from a ring that is about to go, and holding it past
        // that would keep a frame of a closed video on screen.
        self.frame = None;
        self.requested = None;
        self.pump = None;
    }
}

fn describe(media: &SourceMedia) -> String {
    let vfr = if media.is_variable_frame_rate {
        "  ⚠ variable frame rate"
    } else {
        ""
    };

    format!(
        "{} — {}x{} {} fps, {} frames{vfr}",
        file_name(&media.path),
        media.width,
        media.height,
        up_to_two_decimals(media.frame_rate.approx()),
        media.frame_count
    )
}

/// A number with at most two decimals and no trailing zeros: 30, 29.97, 12.5.
fn up_to_two_decimals(value: f64) -> String {
    let text = format!("{value:.2}");
    text.trim_end_matches('0').trim_end_matches('.').to_owned()
}
