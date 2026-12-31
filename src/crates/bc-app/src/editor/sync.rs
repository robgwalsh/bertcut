//! Lining an overlay up with the base track by its sound.
//!
//! The case it exists for is one recording holding the same event from two angles: take the
//! second angle as the overlay, put it over the first, and this finds the alignment by
//! correlating what the two of them heard.
//!
//! **Which of the two things moves depends on which is still free.** While a clip is being
//! placed its content is what the user just chose and must not change, so what moves is the
//! clip — along the timeline, by way of the playhead it follows. Once it is committed the
//! reverse is true: the clip is where they put it, and the free variable is which of its
//! source's frames it reads. Both directions are `overlay_sync`'s, and both refuse the
//! identity match the same way.
//!
//! Runs off the editor's thread — it may have to decode a whole audio track to build an
//! envelope — and reports through `is_busy`, which is also how a scripted run knows to wait
//! for it. Unlike the background build that starts on import, this one waits: the user
//! pressed a key to get an answer.
//!
//! A low-confidence result changes nothing, but it does not merely say no. Silently jumping
//! an overlay to the wrong place is worse than refusing, because the user's next move is to
//! check the alignment by eye either way — and if it moved, they have lost where it was. So
//! the best offer travels with the refusal instead: the status line names where it is and
//! how strong it is, and `Shift+A` takes it. The decision stays the user's, which it cannot
//! be if they are never told what was found.

use std::sync::Arc;

use bc_core::edits::timeline_edits;
use bc_core::input::EditorMode;
use bc_media::audio::overlay_sync::{
    self, MINIMUM_REFERENCE_SECONDS, SyncFailure, SyncMatch, SyncOutcome, TimelineSyncOutcome,
};

use super::{Editor, peaks_in};

/// What a cached field of matches was an answer to.
///
/// A list of frame numbers means nothing against a different question, and the question can
/// change without the document changing — moving the playhead onto another clip is enough.
/// Neither half names where the thing currently *is*, because that is exactly what a take
/// moves: a committed clip is named by the span it occupies, which changing its source start
/// leaves alone, and a placement by the content the user chose, which is fixed for as long
/// as it is being aimed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct SyncQuestion {
    placing: bool,
    source_id: i32,
    a: i64,
    b: i64,
}

impl Editor {
    /// Applies a match the correlation was not confident enough to apply by itself, and on a
    /// second press the one after that.
    ///
    /// Runs a sync first when there is no field to walk, so this works as the first key the
    /// user presses as well as the second. It wraps round at the end rather than stopping:
    /// there are at most a handful of offsets, and a key that silently does nothing on its
    /// fifth press is one you have to count.
    pub(super) fn take_next_audio_match(&mut self) {
        let current = self.current_sync_question();

        if self.asked.is_some() && self.asked == current && !self.matches.is_empty() {
            self.take_match(self.taken + 1);
        } else {
            self.begin_sync(true);
        }
    }

    pub(super) fn begin_sync(&mut self, take_anyway: bool) {
        if self.mode == EditorMode::Overlay {
            self.sync_pending_overlay(take_anyway);
        } else {
            self.sync_committed_overlay(take_anyway);
        }
    }

    /// What a sync would be asking right now, or `None` when it would ask nothing.
    fn current_sync_question(&self) -> Option<SyncQuestion> {
        match self.mode {
            EditorMode::Overlay => self.pending_content.map(|content| SyncQuestion {
                placing: true,
                source_id: content.source_id,
                a: content.source_start_frame,
                b: content.length_frames,
            }),

            EditorMode::Normal => {
                let clip = self.project().overlays[self.index_of_overlay_at(self.playhead)?];

                Some(SyncQuestion {
                    placing: false,
                    source_id: clip.source_id,
                    a: clip.range.start,
                    b: clip.range.end,
                })
            }

            _ => None,
        }
    }

    /// Applies the nth offset the last sync found, wrapping round at the end.
    fn take_match(&mut self, n: usize) {
        let Some(question) = self.asked.filter(|_| !self.matches.is_empty()) else {
            self.set_status("Nothing to take — press A to look for a match first.");
            return;
        };

        self.taken = n % self.matches.len();

        let found = self.matches[self.taken];
        let more = if self.matches.len() > 1 {
            format!(
                " ({} of {} — Shift+A for the next)",
                self.taken + 1,
                self.matches.len()
            )
        } else {
            String::new()
        };

        if question.placing {
            self.set_playhead(found.frame);
            self.set_status(format!(
                "Took the match at {}, confidence {:.2}{more}",
                self.format(self.pending_range.start),
                found.confidence
            ));
            return;
        }

        let Some(index) = self.index_of_overlay_at(self.playhead) else {
            self.set_status("No overlay under the playhead to sync.");
            return;
        };

        let target = found.frame;
        self.apply_sync_edit(index, target);

        self.set_status(format!(
            "Took the match, reading from {} of its source, confidence {:.2}{more}",
            self.format(target),
            found.confidence
        ));
    }

    /// Rewrites the clip a field of matches describes, without that field being forgotten.
    fn apply_sync_edit(&mut self, index: usize, target: i64) {
        self.taking_match = true;
        self.apply(
            "Sync overlay",
            |p| timeline_edits::set_overlay_source_start(p, index, target),
            None,
        );
        self.taking_match = false;
    }

    /// Drops a field of matches that no longer describes anything.
    pub(super) fn forget_matches(&mut self) {
        self.matches.clear();
        self.asked = None;
        self.taken = 0;
    }

    /// Remembers what a finished sync found, so `Shift+A` can walk it.
    fn remember(&mut self, matches: Vec<SyncMatch>) {
        self.matches = matches;
        self.asked = self.current_sync_question();
        self.taken = 0;
    }

    /// True when a sync has something to line up: a clip being placed, or a committed one
    /// under the playhead.
    ///
    /// This is what the toolbar button is enabled by, and it answers the same two questions
    /// the two halves of the sync do, so a button that can be pressed and a press that does
    /// nothing cannot come apart. The key is left alone: it says why it did nothing in the
    /// status line, which is the right answer for a gesture you make without looking.
    pub fn can_sync_overlay_audio(&self) -> bool {
        match self.mode {
            EditorMode::Overlay => self.pending_content.is_some() && !self.pending_range.is_empty(),
            EditorMode::Normal => self.index_of_overlay_at(self.playhead).is_some(),
            _ => false,
        }
    }

    /// Moves the clip being placed to where its sound fits the base track.
    fn sync_pending_overlay(&mut self, take_anyway: bool) {
        let Some(content) = self.pending_content else {
            return;
        };

        if self.pending_range.is_empty() {
            self.set_status("Nothing to sync.");
            return;
        }

        self.set_shuttle_rate(0);
        self.set_busy(true);
        self.set_status("Matching the audio...");

        let project = self.project().clone();
        let from = self.pending_range.start;
        let (lookups, peaks, load) = (
            self.lookups.clone(),
            self.peaks.clone(),
            self.peaks_loader(),
        );

        self.background(
            move || {
                for source in project.sources.iter() {
                    load(source);
                }

                overlay_sync::solve_timeline_position(
                    &project,
                    content.source_id,
                    content.source_start_frame,
                    content.length_frames,
                    from,
                    &|id| lookups.require_index(id),
                    &|id| peaks_in(&peaks, id),
                )
            },
            move |editor, outcome| editor.apply_pending_sync(outcome, from, take_anyway),
        );
    }

    /// Slides a placed clip's content until it matches the base track under it.
    fn sync_committed_overlay(&mut self, take_anyway: bool) {
        let Some(index) = self.index_of_overlay_at(self.playhead) else {
            self.set_status("No overlay under the playhead to sync.");
            return;
        };

        let clip = self.project().overlays[index];
        let current = clip.source_start_frame;

        if clip.range.is_empty() {
            self.set_status("Nothing to sync.");
            return;
        }

        self.set_shuttle_rate(0);
        self.set_busy(true);
        self.set_status("Matching the audio...");

        // The project is immutable and safe to hand across, and the index table is not
        // written again until the next open.
        let project = self.project().clone();
        let (lookups, peaks, load) = (
            self.lookups.clone(),
            self.peaks.clone(),
            self.peaks_loader(),
        );

        self.background(
            move || {
                for source in project.sources.iter() {
                    load(source);
                }

                overlay_sync::solve(
                    &project,
                    clip.range,
                    clip.source_id,
                    current,
                    &|id| lookups.require_index(id),
                    &|id| peaks_in(&peaks, id),
                )
            },
            move |editor, outcome| editor.apply_sync(outcome, index, current, take_anyway),
        );
    }

    /// Puts the clip being placed where the correlation said it belongs.
    ///
    /// Through the playhead rather than by writing the pending range, which is derived from
    /// it — a direct write would be undone by the next keystroke that moved the playhead.
    /// Taking the playhead along also leaves the user looking at the frame the match was
    /// made against, which is the one they want to check.
    fn apply_pending_sync(&mut self, outcome: TimelineSyncOutcome, from: i64, take_anyway: bool) {
        self.set_busy(false);

        let succeeded = outcome.succeeded();
        self.remember(outcome.matches);

        if !succeeded {
            if take_anyway && !self.matches.is_empty() {
                self.take_match(0);
            } else {
                let status = self.describe_failure(outcome.failure, true);
                self.set_status(status);
            }
            return;
        }

        self.set_playhead(outcome.timeline_start_frame);

        // Reported from where it actually landed: the clamp may have stopped it against a
        // clip or the end of the timeline on the way.
        let moved = self.pending_range.start - from;
        let status = self.summarise(moved, outcome.confidence, outcome.runner);
        self.set_status(status);
    }

    fn apply_sync(&mut self, outcome: SyncOutcome, index: usize, current: i64, take_anyway: bool) {
        self.set_busy(false);

        let succeeded = outcome.succeeded();
        self.remember(outcome.matches);

        if !succeeded {
            if take_anyway && !self.matches.is_empty() {
                self.take_match(0);
            } else {
                let status = self.describe_failure(outcome.failure, false);
                self.set_status(status);
            }
            return;
        }

        // The document may have been edited while the audio was being matched, and the index
        // then names nothing, or somebody else.
        if index >= self.project().overlays.len() {
            self.set_status("No overlay under the playhead to sync.");
            return;
        }

        let target = outcome.source_start_frame;
        self.apply_sync_edit(index, target);

        let status = self.summarise(target - current, outcome.confidence, outcome.runner);
        self.set_status(status);
    }

    /// Why a sync produced nothing, in the words of whichever half asked.
    fn describe_failure(&self, failure: SyncFailure, placing: bool) -> String {
        match failure {
            SyncFailure::NoAudio => {
                "Sync needs sound: one of these clips has no audio track.".to_owned()
            }
            SyncFailure::NotAnalysed => {
                "Still analysing the audio — try again in a moment.".to_owned()
            }
            SyncFailure::RangeTooShort => format!(
                "Too short to match — an overlay needs at least {MINIMUM_REFERENCE_SECONDS} \
                 seconds of sound to be recognised."
            ),
            SyncFailure::MatchNotOnTimeline => {
                "Found the matching sound, but that part of the base track was cut out — \
                 there is nowhere on the timeline to put it."
                    .to_owned()
            }
            _ => self.no_confident_match(placing),
        }
    }

    /// What to say when nothing was strong enough to move a clip on its own.
    ///
    /// The best guess goes in the message whenever there is one. A refusal the user cannot
    /// argue with reads as a feature that does not work, even when it is only being careful
    /// — and the confidence is the one thing that says whether it was close, which decides
    /// whether the next move is to take it or to place the clip by eye.
    fn no_confident_match(&self, placing: bool) -> String {
        let Some(best) = self.matches.first() else {
            return if placing {
                "No audio match at all — move the playhead to place it by eye.".to_owned()
            } else {
                "No audio match at all — drag the clip's edges on the strip to sync by hand."
                    .to_owned()
            };
        };

        let place = if placing {
            format!("at {}", self.format(best.frame))
        } else {
            format!("reading from {} of its source", self.format(best.frame))
        };

        format!(
            "Not confident enough to move it — best match {place}, confidence {:.2}. \
             Shift+A takes it anyway.",
            best.confidence
        )
    }

    /// How far it moved, and how much the answer is to be trusted.
    ///
    /// The runner-up matters as much as the winner: two offsets that score alike mean the
    /// recording says the same thing twice, and the user should look before trusting it.
    fn summarise(&self, moved: i64, confidence: f64, runner: f64) -> String {
        let milliseconds = moved as f64 / self.project().output.frame_rate.approx() * 1000.0;

        let decisive = if confidence - runner > 0.15 {
            ""
        } else {
            " — but another position matches nearly as well, so check it"
        };

        if moved == 0 {
            return format!("Already in sync (confidence {confidence:.2}){decisive}");
        }

        format!(
            "Synced — moved {} frames {} ({:.0} ms), confidence {confidence:.2}{decisive}",
            moved.abs(),
            if moved > 0 { "later" } else { "earlier" },
            milliseconds.abs()
        )
    }
}

// Kept beside the code that hands the project across threads: the outcome types must be
// `Send`, or the sync could not come back.
const _: fn() = || {
    fn sendable<T: Send>() {}
    sendable::<SyncOutcome>();
    sendable::<TimelineSyncOutcome>();
    sendable::<Arc<bc_core::model::Project>>();
};
