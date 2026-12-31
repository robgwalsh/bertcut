# BertCut

A video editor: cut, crop, overlay. Rust, a cargo workspace, `x86_64-pc-windows-msvc` only.
The window is Win32 drawn with Direct2D and DirectWrite through the `windows` crate; there is no
UI framework and no C or C++ of ours.

```
src/crates/bc-core         timeline model, edits, export planner, key map, audio correlation,
                           session and state paths                      (std + serde only)
src/crates/bc-ffmpeg-sys   checked-in bindings for the FFmpeg n8.1 DLLs, loaded by path
src/crates/bc-media        ffmpeg decode, probing, preview compositing, PNG, the caches,
                           audio decode and WASAPI playback
src/crates/bc-app          `Editor`: the whole editor as a state machine with no window
src/crates/bc-ui           `Shell` (the window's contents), `Strip`, `RectEditor`, settings,
                           `Graphics` (Direct2D) and `AppWindow` (the Win32 window)
src/crates/bertcut         `BertCut.exe`: `main`, single instance, pickers, updates
src/crates/bc-harness      `bertcut-harness.exe`: drives the real UI with no window, see below
src/crates/bc-test-support an `Editor` on a scratch state root, for tests
```

It was ported from C#/WPF, and the reasoning below was mostly learned there. Where a remark
says something "used to" happen, that was usually the C# app; the rule it produced still holds.

How the layers meet:

- **The document is an `Arc<Project>` and never changes.** "The same document" is
  `Arc::ptr_eq`, which is what the pump invalidates on.
- **`Editor` is single-threaded and owns no window.** Background work (probes, peaks, a sync,
  an export) posts closures to its `TaskQueue`, and whoever owns the editor drains them with
  `run_pending`: the window on a posted message, the harness and the tests by hand. After any
  call, `Changes` says what moved.
- **Widgets do not draw.** `Shell::paint` fills a `Scene`, and `Graphics` replays a scene into
  the window or into a bitmap in memory. That second target is what a harness `shot` is.
- **Everything that can be pressed is a named node** (`Timeline`, `PreviewPane`, `StatusLabel`,
  `ExportButton`, `OverlaySourceCard`, ...), which is what `shot <name> <element>`,
  `assert-visible` and `assert-hidden` look up.
- **A frame of playback is one pass of the compositor.** `AppWindow::run` sleeps in
  `GetMessage` while nothing moves, and while the transport runs it calls `DwmFlush` and ticks
  once per composition.

## Audio

Sound is decoded through `bc_media::decode::AudioDecoder` (the counterpart to
`VideoDecoder`: addressed by seconds rather than frames, resampled to the project's rate and
to stereo) and played by `bc_media::audio::AudioPlayer` through an `AudioOutput` — WASAPI in the app,
`SilentAudioOutput` in the harness.

Three things are worth knowing before touching any of it:

- **The audio device is the master clock.** At 1x forward `Editor::tick` takes the
  playhead from `AudioPlayer::position_frames` rather than from its stopwatch, so the picture
  follows the sound. Sound cannot be nudged a frame to catch up without a click; a video frame
  can be dropped without anyone noticing. Reverse and 2x-8x are silent and fall back to the
  stopwatch.
- **The export mixes the base track and nothing else**, and the preview plays the same thing.
  `OverlayClip::muted` is still written and still serialized, but nothing reads it: the case
  overlays exist for is one event filmed twice, and summing two near-identical tracks combs.
  `export_planner_tests::an_overlay_contributes_no_audio_of_its_own` pins that.
- **Audio sync must exclude the identity match.** An overlay's source is usually the base's
  source — one recording holding two angles — so correlating the base window against that file
  finds the second angle *and* finds the window matching itself at a perfect 1.0. Taking the
  highest peak returns the useless one every time. See the module remarks on
  `bc_core::audio::sync`, and the pair of tests in `audio_sync_tests` that hold both
  halves of it in place.
- **Sync runs in two directions, and `bc_media::audio::overlay_sync` is the seam.** Which of
  the two things moves depends on which is still free. `solve` is for a *committed* clip: it is
  where the user put it, so the free variable is which of its source's frames it reads.
  `solve_timeline_position` is for one being *placed*: its content is what the user just chose on
  the card, so what moves is the clip, along the timeline. Reference and candidate simply swap,
  and both go through the same private `correlate` — one copy, so the identity exclusion cannot
  be fixed in one direction and forgotten in the other. Only the second can fail with
  `MatchNotOnTimeline`, which means the sound was found on footage that has been cut away.

- **The coarse pass judges; the fine pass only confirms.** A sync correlates the cached 100 Hz
  envelopes over the whole of both recordings, then re-correlates decoded audio around the
  answer at `FINE_RATE`. Which of those two numbers the confidence gate reads is the whole
  feature. It used to read the fine one, taken at 1000 Hz — 48 samples at 48 kHz, about one
  cycle of a 1 kHz tone, at which point peak-to-peak has stopped being a level and become
  waveform detail. Two microphones standing in different places disagree about waveform detail
  however well they agree about the sound, which is the reason `AudioPeaks` correlates an
  envelope at all — thrown away by measuring one that finely. Measured on the two-camera
  fixture in `overlay_sync_tests`, one correct alignment scores 0.87 at 100 Hz, 0.83 at 250 Hz,
  0.62 at 500 Hz and 0.59 at 1000 Hz; swept across 24 reference positions the old arrangement
  refused 6 outright and scraped the 0.55 gate on the rest (0.556 to 0.680), while the coarse
  pass saw all 24 at about 0.86 with a decisive runner-up. Same footage, different marked
  range, worked or failed near enough at random. So `MINIMUM_CONFIDENCE` is read against the
  coarse score, `MINIMUM_FINE_CONFIDENCE` is looser and asks only "does this survive a closer
  look", and `FINE_RATE` is 250 Hz — 4 ms, an eighth of a frame, and still a measure of
  loudness. Resolution was never the scarce thing here; agreement was.
- **Every offset the coarse pass proposed is looked at, and they all come back.**
  `audio::sync::find_offsets` returns a ranked field precisely so the best is not the only one
  considered; `correlate` used to check the first and discard the rest, so a true match ranked
  second failed the whole operation while sitting unexamined in the list. The fine pass also
  picks the most *varying* stretch of the reference rather than its first four seconds — a
  twenty-second match confirmed against whatever sits at its front is confirmed against room
  tone as often as not, and a flat window correlates with nothing at all.
- **A refusal carries its best guess.** `SyncOutcome::matches` is populated even on
  `NoConfidentMatch`, the status line names where the best offer is and how strong, and
  `Shift+A` (`TakeNextAudioMatch`) applies it — pressing again walks down the field and wraps.
  A refusal the user cannot argue with is indistinguishable from a feature that does not work,
  and the confidence is the only thing that says whether it was close. The editor caches
  that field against a `SyncQuestion` naming what was asked, because the question changes when
  the playhead moves onto another clip without the document changing at all.

`AudioPeaksCache` keeps a 100 Hz min/max envelope per source under the state root's `cache`
directory, keyed by content key exactly as the filmstrip is. It feeds both the waveform lane
and the coarse correlation pass.

## Where a frame comes from

Nothing decodes on the UI thread. `bc_media::PreviewPump` owns the `PreviewEngine`, runs
it on a thread of its own, and reads ahead of the playhead; `Editor` posts a request
and carries on. Four things follow, and each was got wrong first.

- **Requests are latest-wins and the pump never blocks anybody.** A scrub costs one seek per
  place the pointer rested rather than one per pixel it crossed. A real seek is 115 ms at
  1280x768 and 195 ms at 1080p; paid inline on the thread that also repaints, that was the
  window freezing for the length of a drag.
- **What gets displayed is the nearest frame, not the playhead's.** During playback they are
  the same thing, which is what made the mistake so easy: the ring holds the exact frame, so
  demanding it looks right everywhere. A *drag* outruns the decoder by construction — every
  position is a seek and the playhead has moved again by the time one lands — so an exact
  match threw away every frame that arrived while the pointer was moving, and the picture
  only changed when the hand paused. Dragging backwards, where nothing read ahead helps, that
  was 0.3 fps; taking whatever is closer than what is on screen makes it 33. Driving it needs
  a pointer that stays down: `drag-playhead` in the harness, not a run of `scrub`s.
- **The ring is what makes a stall invisible.** Having served the frame it was asked for, the
  pump keeps decoding until it runs out of buffers or something new is asked for, so a GC
  pause, a layout pass or the seek at a cut boundary lands on frames decoded before anyone
  wanted them. A 250 ms hiccup now costs 250 ms of playback and nothing else. The ring is
  budgeted in **bytes**, not frames — a frame is 1 MB at 640x384 and 24 MB at 4K, so a count
  would be either trivial or most of a gigabyte.
- **A new document throws the ring away, and the shell lets go of what it is holding.**
  Nothing in a frame's index says which document composited it, so read-ahead survives an
  edit and gets served back: applying a crop or nudging an overlay box left the picture
  exactly as it was until the playhead moved off the frame and back. The pump invalidates on
  the project *reference* changing — the document is immutable, so the same reference is the
  same picture, and a whole run of playback holds one and invalidates nothing. The other half
  is in `Editor::render_current_frame`: the buffer on screen is the last thing still
  claiming to be this frame, and holding the playhead's own frame is exactly the condition
  `lease_nearest` reads as "nothing better is available". Nothing flickers in between, because
  the shell copied the pixels out when it was handed them. **The invalidation happens inside
  `request`, on the calling thread**, and not only where the pump rebuilds its resolver — doing
  it only there leaves a window one statement wide: `render_current_frame` asks for the nearest
  frame the moment it returns from `request`, the ring is still holding the previous document's
  picture at exactly the index being asked for, so it wins on distance and goes up. It is then
  the right frame of the wrong document, `preview_settled` is satisfied by it, and a scripted
  capture takes it. Invisible during playback, where the document does not change; unmissable
  where the picture changes and the playhead does not, which is what cropping a clip's content
  does.
- **Reverse is served a window at a time, not a frame at a time.** A backwards step has no
  route but the preceding keyframe, so it is a seek — longer than a frame lasts, which means
  serving one at a time never converges: the seek outlasts the frame period, the playhead has
  moved on before it lands, and the speculative fill behind it never gets a turn. Frames are
  quantised into fixed windows half the ring wide and a window is filled in one *ascending*
  run — one seek, then a sequential decode — while the window before it is filled behind. That
  took reverse from 12 fps to 29. Quantising rather than centring on the playhead is what
  stops the window sliding a frame at a time and reintroducing the seek it exists to avoid.
- **Eviction is ranked against the playhead and its direction**, not against the frame being
  written. Ranking by plain distance throws out the far end of the read-ahead — the frame
  wanted next — and leaves the ones already passed, so the ring churns and never gets ahead
  of anything. Frames the playhead has passed go first; then the ones ahead, furthest first.

A buffer is **leased**, not copied: the producer will not write over a slot that is out on
loan, and the shell holds one for exactly as long as it is on screen. `wait_for_idle` reports
when *the frame asked for* is ready and deliberately not when the speculative ones behind it
are, so a scripted run does not wait out a dozen frames nobody asked about.

`PreviewEngine` itself is unchanged in kind — synchronous, single-threaded, driven directly by
`preview_engine_tests` with no window. Everything that touches it, including `SetOutput`,
`Reset` and dropping it, is a command the pump thread drains: freeing a decoder from the UI
thread mid-`sws_scale` is a use-after-free rather than a race with a wrong answer.

## The shape of a crop

A crop is **any shape the user draws**. Nothing holds it to the output's ratio, and its only
rules are the frame it is drawn on, a minimum edge, and even dimensions — ffmpeg's crop
filter fails outright on an odd one with yuv420p.

A free ratio has to land somewhere, and it lands on `Project::delivered_size`:

- **A crop covering the whole timeline is delivered at its own size.** Reframing an entire
  recording to a tall strip writes a tall file. The alternative is stretching the strip back
  to a landscape frame, which is the one thing a crop must never do, or padding it out, which
  delivers a frame mostly made of black.
- **A crop over part of the timeline zooms to fill, as it always did.** One stretch of an edit
  does not get a resolution of its own: every segment of one export scales to the same size or
  the concat that joins them has two stream descriptions and no way to reconcile them. A
  partial crop of a shape the output is not will therefore distort, and that is the user's
  call — they drew it.
- It is **derived, not stored**, so it cannot disagree with the crop it describes. Undo the
  crop and the delivered size goes back in the same edit.

That splits one coordinate space into two, and the split is load-bearing:

- **A crop rect is in output space** — the frame as it arrives, before anything is cropped
  away. That is the picture the user drew it on.
- **An overlay's `Dest` is in delivered space** — where it lands on the finished frame.
- **An overlay's `Src` is in its source's own pixels.** It names a region of a recording,
  which no later edit moves, and it is what ffmpeg's crop filter wants with no mapping.

`Editor::canvas_size` is the space the box being placed is measured in, and both the
preview's composite size and `RectEditor`'s screen mapping come from it, so a box is always
drawn in the space it is measured in. In crop mode it answers with the *output*, because
`preview_project` takes the existing crop off the preview while a new one is being chosen — you
cannot choose a region out of a frame that has already had one taken out of it, and a box drawn
over the zoomed result of the first crop would land somewhere other than where it was drawn.

`zoom_crop_into` in `preview_engine.rs` maps the crop onto the source through the **output** size and not
through the canvas. They are proportional right up until a whole-timeline crop makes the canvas
the crop's own shape, at which point reading the ratio off the canvas maps the rectangle
through its own effect.

Only the mouse can reshape a box: `Shift+↑/↓` scales both edges together, a corner handle
moves two edges, and a side handle — on a free box only — moves one. That is why `draw-rect`,
`drag-rect-corner` and `drag-rect-side` exist in the harness,
and why `RectEditor`'s gestures live in `pointer_down`/`pointer_move`/`pointer_up` rather than in
its mouse handlers.

**Holding Shift during a drag lends the free crop the video's own ratio** — the same lock an
overlay's box lives under, borrowed for as long as the key is down. It is read on every pointer
move rather than once at the press, because a user reaches for Shift partway through a drag as
readily as before it, and letting go hands the shape straight back. Two different gestures wear
the key: `Shift+↑/↓` on the keyboard scales the box, Shift held under the pointer constrains it.
Like every locked drag it **covers** what was dragged rather than fitting inside it, so nothing
the pointer went over is given up — a 240x340 drag on a 16:9 video comes back 576x324.

## The preview's own resolution

The preview is composited at the size it is **displayed** at, not the project's output size.
`Shell::apply_preview_size` divides the delivered size by the smallest integer that still
meets the pane's physical pixels, capped at 4. A 3840x2160 project in this window renders at
1280x720 — a ninth of the pixels — and a 1280x768 one on a 200%-scaled 4K display correctly
stays at full size, because the pane really does have 2286x1019 pixels to fill.

Snapping to an integer divisor rather than tracking the pane exactly is the point: every
cached decoder scales on output, so following a window edge would rebuild all of them and
their scaler contexts continuously. There are four possible sizes and a resize usually changes
nothing.

Two things this is *not*. It is not a change to geometry — crop and overlay rectangles stay in
output space and are mapped onto the canvas on the way in, which is why `RectEditor` needed no
change. And it is not a loss of quality: it is sharper, because ffmpeg's scaler does the
reduction instead of Direct2D resampling an oversized bitmap on every frame.

The size the preview is actually running at is in the harness `state` line as `previewSize`.
Nothing else in a run would show it, and a divisor that quietly stopped being applied looks
exactly like one that was.

## Decoding a frame

`VideoDecoder` is addressed by exact frame index, and landing on one means decoding forward
to it from somewhere, discarding what comes first. There are two somewheres — the preceding
keyframe, or wherever the decoder already stands — and it takes whichever is fewer frames
away. Advancing by one never seeks, which is the playback path.

That comparison is the whole of it, but it is worth knowing why it is not just "seek unless
sequential", which is what it was:

- **The playhead follows wall-clock time, so a late frame is recovered by skipping one.**
  Seeking to serve the skip cost half a GOP — on a 1280x768 recording with the 250-frame GOP
  a screen recorder writes, 115 ms against 1.8 ms for a sequential frame. The recovery was
  60x dearer than what it recovered from, so it left the decoder further behind than it
  started, and playback never caught up. One 40 ms hiccup took a clip from 30 fps to 13 for
  as long as it played. The cost scales with resolution times GOP length, which is why only
  the big files showed it.
- **Backwards is still a seek**, because there is no route to an earlier frame but the
  keyframe. Nothing here can fix that; it is fixed a level up, by the pump filling a whole
  window behind the playhead in one forward run.
- **Standing on the frame already is not a decode.** The last picture is still in the decoder's `frame` —
  nothing unrefs it between calls — so delivering it into a *different* buffer is one scale.
  Without that, the comparison above would see a target it is not ahead of and seek to the
  preceding keyframe to redeliver a frame already in hand, which is how a pool of read-ahead
  buffers turns into a seek per frame.
- The two `video_decoder_tests` around `seek_count` pin the first two. They count seeks rather
  than timing them: the cost is real, but a stopwatch in a test fails on a busy machine.

Frame-level threading is **on** (`FF_THREAD_FRAME | FF_THREAD_SLICE`, `thread_count = 0`). It
used to be off, on the grounds that reordering complicated the discard loop for no benefit —
but `avcodec_receive_frame` returns frames in presentation order either way, so there was
nothing to complicate. Re-measured on that same file it is worth 2.5x on a sequential frame
(1.52 → 0.59 ms) and 3x on a seek (84 → 28 ms). What it genuinely costs is a few frames of
latency after every flush, which is why it only became clearly right alongside a read-ahead
that hides it.

## The timeline strip

Three lanes, and which one a press lands in decides what it means. `Strip` (`bc-ui`) owns
that decision because it is a question about pixels; `Editor` owns what happens next
because the answer is an edit.

- **The ruler** (the top 16px) and **the waveform lane** are the only things that move the
  playhead. They are also where a press lets go of a selection. A press there stops the
  transport for as long as it lasts and hands it back on the drop — `begin_scrub`/`end_scrub`,
  in the editor because it is a question about the transport, remember the rate the press
  found. Stopping is a side effect of pointing at a frame rather than an instruction to stop,
  and a click resumes on the same rule as a drag: whether the pointer happened to travel is
  not a distinction the user makes.
- **The track** selects a base segment and nothing else — clicking a clip does not seek, so
  picking one up never costs you your place. Dragging one past the middle of its neighbour
  reorders the running order; that waits for the pointer to travel `DRAG_THRESHOLD`, so
  selecting a segment survives a shaky hand. With a single segment there is nothing to
  reorder and the drag simply ends.
- **The green band** along the bottom of the track is an overlay clip: body moves it, either
  end trims it. The band takes the press before the segment under it. A faint band in the same
  lane is an overlay being placed — the span `Enter` would commit. It starts at the playhead and
  follows it, so aiming a clip is just moving the playhead, by key or by the ruler.

One lane for time, one for clips, and no exceptions in either direction — a track that seeked
when it happened to have nothing to select would be a rule you could only learn by tripping
over it.

Two things are only right because they were got wrong first:

- **The hit test decides which clip, not the frame.** Ranges are half-open, so the last pixel
  column of a clip belongs to a frame the clip does not contain — and that column is exactly
  where its out-point is grabbed. The control passes the index it hit.
- **The selected item wins a shared boundary column.** Two clips that touch both answer to a
  press on the seam. Without this, the front of a clip could never be trimmed once something
  abutted it.

Selections are indices, and `on_document_changed` drops them on every edit — an index means
nothing against a document that has been renumbered. The two drags are the exception: they
keep their own index in step with what they are rewriting, which is also why they are the
only callers allowed to survive a change.

**The strip zooms, by three routes into the same three intents.** `=`, `-` and `\` were bound to
`ZoomIn`/`ZoomOut`/`ZoomToFit` from the first commit and listed on the Controls page, and nothing
anywhere handled them — unlike the razor tool and `Ctrl+S`, which are absent deliberately and say
so. Without it `x_of` mapped the whole recording across the width, so on an hour of footage a pixel
was three seconds and a cut could be placed by keyboard but not by pointer. The wheel over the
strip and the three buttons left of the transport go to those same intents, so there is one
implementation and the buttons print whatever the keys have since been rebound to.

- **Zooming holds an anchor frame at the same fraction of the strip.** The keys anchor on the
  playhead; the wheel anchors on the frame under the pointer, which is the whole reason a wheel
  gesture is worth having — getting closer to a cut is one motion instead of a zoom followed by
  hunting for where it went. `zoom_by(factor, anchor)` is the one path both take.
- **The visible window is a position of its own, and that is a deliberate reversal.** It began
  derived — centred on the playhead, recomputed in its setter, needing no scrollbar, no pan
  gesture and no state to keep in step. Two costs sank it. A scrollbar cannot exist over a derived
  window, because dragging the thumb has nowhere to write and the next repaint puts it back. And a
  window centred on the playhead moves on *every frame of playback*, which threw away the waveform
  cache — keyed on the window, and rightly — sixty times a second at any zoom above 1, to scroll
  the picture by a pixel.
- **So the window moves only when the playhead leaves it.** That is the whole of
  `Editor::follow_playhead`, and it is what keeps the old promise: scrolling still happens
  by moving the playhead, by whatever means it already moves — a key, the ruler, an audio sync.
  What changed is that a playhead moving *inside* the window now moves nothing. Playback at zoom
  pages once a screenful instead of sliding continuously, keeping an eighth of a screen behind the
  direction of travel, and one rebuild a screenful is the cost the cache was written for.
- **Only `x_of` and `frame_at` changed.** Every placement and both hit tests already went through
  that pair, so segment fills, overlay bands, the playhead and every drag followed for free. The
  pair being each other's exact inverse is the thing most likely to break and the thing
  `tools/ui/zoom.bcs` spends most of its assertions on — a scrub is the one gesture that goes
  through both.
- **The scrollbar is hidden, not collapsed, when there is nothing to scroll.** Collapsing it would
  hand its ten pixels to the preview pane, and the pane's height is what `apply_preview_size` divides
  to choose a composite size — so zooming the timeline could rebuild every cached decoder and its
  scaler context. It would also move the strip out from under a pointer in the middle of turning a
  wheel on it. Ten pixels of nothing is much the cheaper of the two.
- **The scrollbar only ever writes through `Editor::scroll_to`**, from a press or a drag on it.
  It is drawn from the editor's window on every paint and never writes back on its own, so
  playback moving the window cannot loop through it.

**Keyframe marks appear in the ruler when the window is short enough to aim at one.** A cut that
lands on a keyframe lets the whole export be stream-copied rather than re-encoded, and that was
invisible until an export had already started and mentioned it in passing. They are drawn only
below `MAX_TICK_WINDOW_FRAMES`: at zoom 1 an hour of screen recording holds several thousand and the
lane would be a solid bar, which is noise wearing the shape of information. They are cached on the
same key as the waveform, so the repaint the playhead causes every frame rebuilds neither.

**No ruler text.** The strip is painted on every playhead move, which during playback is every
frame, and laying out text per tick per frame is exactly the cost the thumbnails were removed for. Where
the window sits is said once, in the status line, when the zoom changes.

## Placing an overlay

Two questions, deliberately separated, because one keypress used to answer both silently.

**What** is answered by a card — `EditorMode::OverlaySource`, a mode rather than a panel that
swallows keystrokes, so its digits resolve through the key map like every other key and a
scripted run presses them exactly as a user does. Three choices, all of which collapse to the
same `OverlayContent` — which source, from which of its frames, for how long — after which the
kind is forgotten. The arithmetic is `bc_core::edits::overlay_placement`, in Core so it is
testable without a window.

There is a fourth way in, and it does not come through the card. **`O` in crop mode lays the
drawn region back over the video instead of cropping to it** — the same rectangle, answering
the other question it could have answered. Cutting a shape out of the picture and deciding what
to do with it is one gesture, so the choice is a keypress at the end of it rather than a mode
picked before there is anything to choose about. It hands over to placement rather than
committing: the region becomes the clip's *content*, converted to the source's own pixels on
the way through, and the box that follows is where it lands — locked to the region's ratio, so
what was cut out is never stretched. The base stays whole underneath, and the delivered size
does not move.

**`C` while a clip is being aimed crops what it shows.** That is the same question from the
other end — `O` starts from a rectangle and asks what to do with it, this starts from a clip
already chosen and asks for the rectangle it never had. All three card rows overlay the whole
picture, so without it a square cannot be cut out of a 4:3 recording and laid over the video,
and the one path that could was reachable only for the base under the marks. It is opt-in, so
the one-step flows are exactly as they were.

- **The canvas becomes the footage, not the frame.** `canvas_size` answers the mode with the
  overlay source's own size and `preview_project` stages a document whose output is that size,
  crops off, with the clip covering the whole of it — so the picture on screen is the clip's own,
  filling the pane at its own shape. That is what makes `to_source_pixels` an identity here and
  `Src` fall out of the drag with nothing to map. A box drawn on a letterboxed picture would be
  measured in a space it was not drawn in, which is the mistake the crop's canvas rule already
  exists to prevent. `previewSize` in the harness `state` line is the only thing in a run that
  shows which canvas was used, and `tools/ui/overlay-place.bcs` overlays a 16:9 file onto a 4:3
  project for exactly that reason — on a source already the output's shape, a canvas that
  quietly stayed the output's looks identical to one that did not.
- **`pending_range` freezes and the playhead is held inside it.** The playhead there runs through
  the clip's own picture to find a frame worth drawing on — `,` and `.` are bound for it — so
  reading a position off it would move a clip nobody is looking at. Aiming a clip and choosing
  its content are the two questions this feature keeps apart, and only one of them is being
  asked. The clamp lives in `set_playhead` so a key, the ruler and a scripted scrub are
  all safe without any of them knowing about the mode.
- **`Enter` hands back to aiming and `Esc` goes back too.** Neither commits: a region is part of
  what the clip shows, and the clip is not in the document yet. Escape backs out of the thing
  being drawn and lands where that thing was started from — crop mode was entered from Normal
  and returns there, this was entered from placement and returns there. The destination box is
  reshaped to the region's ratio at the width it already had rather than dropped back in the
  corner, so an aim already taken survives. The delivered size does not move: a cut-out is laid
  over the picture, never taken out of it.
- **There is one `pending_rect` and, for the length of this, two rectangles wanting it.** The
  destination waits in `pending_dest` — they cannot share a field across the step without one of
  them being lost, and the destination is the one nobody is looking at.

**Where** is answered by the playhead. `pending_range` is a function of it, recomputed in
`set_playhead`, so moving the playhead by any means — a key, the ruler, an audio sync —
carries the clip and its ghost band along. Two rules follow:

- **The content never changes while the clip is being aimed.** It is what the user chose. This
  is why `Alt+←/→` is no longer bound in overlay mode, and why a sync during placement moves the
  clip rather than sliding its in-point.
- **A clip stops against what is in the way rather than being cut down by it.** The length was
  settled by the choice, and a clip that quietly came out shorter would break that promise.
  Truncation survives only for a gap smaller than the content, where no position fits. The
  payoff is that this path can never overlap an existing clip, so `add_overlay`'s truncation of
  its neighbours cannot fire from here — a hazard removed by construction rather than by a
  special case. `overlay_placement_tests` pins both as properties over every playhead position.

Marks name *what*, never *where*. A leftover mark cannot drag a placement away from where the
user is looking, because the placement always starts at the playhead. They are not spent on
commit either: a crop *is* the range they named, but an overlay only borrowed them.

`is_placing` asks for `Crop or Overlay` by name rather than "not Normal" — `RectEditor` watches
it, and a box appearing behind the card would answer a question nobody had asked yet.

## Exporting

One button and one save dialog. What comes out is decided by the name the user typed and by what
the edit does to the pixels — never by a settings page, because a settings page is where an
editor stops being the fast way to do three things.

- **The out point is what decides whether the video can be copied.** `find_lossless_blocker` checks
  every flat segment's source start; after a ripple delete of `[in, out)` the kept segments start
  at source frame 0 and at `out`, and frame 0 is always a keyframe. So `out` is the only boundary
  that can fail, and `Shift+K` (`SnapMarksToKeyframes`) walks it forward to the next one. Forward
  and never to the nearest: snapping backwards would keep footage the user asked to remove, and
  quietly keeping frames is worse than quietly losing a few they can see are gone.
- **It is said when it can still be acted on.** The status line after a ripple delete names
  whether the edit exports by copying or will re-encode, and names `Shift+K` when that is the
  reason. `snapped_boundaries` had computed this from the beginning and nothing read it; the
  blocker was reported from inside a running export, which is after the only moment a user could
  do anything with it.
- **`Shift+K` searches in timeline frames rather than converting into source space and back.**
  The inverse mapping is the part that would have to know about rate conversion and segment
  boundaries, and getting it a frame wrong reads as the feature not working. A GOP is a few
  hundred frames, so the scan is bounded, and it asks the export's own question.

**A GIF is asked for by naming one.** The save dialog offers `*.mp4` and `*.gif`, the extension
picks the mode, and there is no second dialog and no new setting.

- **It reuses the render path** and appends two steps rather than building a graph of its own,
  which is what makes a crop and an overlay come along for free. The extra pass is accepted: at
  thirty seconds it is cheap, and sharing the geometry is worth more than saving it.
- **Two passes, because one is visibly worse.** `palettegen` chooses 256 colours over the whole
  clip and `paletteuse` maps to them; letting the GIF encoder pick per frame bands every gradient.
  `diff_mode=rectangle` stores only the changed rectangle per frame, which on a screen recording
  is most of the file size, and the dither is ordered rather than error-diffused — error diffusion
  re-dithers static pixels differently every frame, so a still background shimmers and, worse,
  defeats the rectangle optimisation above it.
- **Length is refused up front, not discovered.** A GIF stores whole palettised frames with no
  motion compensation, so size grows with duration far faster than a video's — measured on
  high-entropy content at 640 wide and 12 fps, ten seconds is 1.4 MB and thirty is 6.3 MB.
  `GifBlocker` is checked before any work and named in the status line, because a progress bar
  that runs for two minutes and produces something unusable is worse than a refusal.
- **Never scaled up.** Enlarging a frame inside a 256-colour palette adds bytes and no detail, so
  `gif_max_width` is a ceiling and a narrower delivered size wins.

**A GIF imports as a segment too**, and needed nothing but the file dialog filters — it probes
through `MediaProber` unchanged. It is the awkward source on both counts: no audio, and a rate
(12.5 fps for one written at 12 in a 1/100 time base) that is neither whole nor the project's. It
has one keyframe, so a backward seek decodes from the start; that needs no special case, because
`VideoDecoder` already takes whichever of seek-or-decode-forward is fewer frames.

**Export is cancellable, by the button that started it.** `ExportRunner` always honoured a token —
it asks ffmpeg to stop by writing `q` and gives it a grace period — and nothing ever passed one.
The Save as button becomes a stop button while one is running, because there is only ever one
export and it is the button the user just pressed; a separate control would be dead the rest of
the time. `Esc` is deliberately not bound to it: it means "clear the marks" everywhere else, and a
key whose meaning depends on invisible state is one you can only learn by tripping over it.

**An encoder that fails to initialise invalidates the capability cache.** A remembered NVENC that
now will not start means the machine changed under the answer — a card pulled, a driver rolled
back — so the memo is thrown away and the next launch re-probes.

## Saving one frame

`F` writes the frame under the playhead out as a PNG, through `png::save`, which the tests and
`dump-preview` already used.

**It renders again at the delivered size rather than saving what is on screen**, through
`PreviewEngine::for_still`. The delivered size is that engine's *render* size; its output format
stays the project's, because crops are measured against it. The pump
composites at the size the preview is *displayed* at, which is the delivered size over an integer
divisor of up to four — so saving the buffer on screen would hand back a quarter-resolution still
of a 4K recording and say nothing about it. A throwaway `PreviewEngine` on a background thread is
how `preview_engine_tests` already drives one with no window, and it leaves the pump's decoders,
ring and read-ahead untouched, so pressing `F` during playback costs the picture nothing.

## Looping the marked range

`Shift+Space` rounds playback on the marked range instead of running past it — mark roughly, watch
the seam, nudge a mark, watch again without stopping.

- **The range is read live rather than captured when the loop starts**, so moving a mark changes
  the loop on the next pass. That is the whole gesture.
- **A wrap re-opens the audio device.** At 1x forward the device is the master clock, so moving
  the playhead alone would be undone by the next tick reading the device's position. It is the
  same thing an undo during playback already does. There is an audible seam at the wrap, which is
  honest and is the same seam a cut boundary has.
- The wrap is checked **before** the end-of-timeline case, or a loop ending on the last frame
  would stop there once instead of rounding.

## Never launch the GUI

`BertCut.exe` — `cargo run -p bertcut`, `target\debug\BertCut.exe`, `target\release\BertCut.exe`,
`publish\BertCut.exe` — puts a real window on the user's screen, takes keyboard focus, and
competes with whatever they are doing. They multitask while you work. **Do not run it, ever**,
including "just to check something quickly". The only exception is the user explicitly asking
you to launch it. Building it is fine; nothing in a build or a test run starts it.

To exercise or see the UI, use the harness. It runs the same `Editor` and the same `Shell` the
window does and **creates no window at all**, so there is nothing that could reach the screen.

Nothing else may put a window up either. The tests in `bc-ui` create an `AppWindow` and never
show it; keep it that way, and never call `AppWindow::show` or `run` from a test or a tool.

`pwsh .\install.ps1 -Local [-Build] [-Watch]` puts this checkout's `publish\` into the real install
(`docs/build-and-release.md`, "Installing from the command line"). It closes the user's installed
BertCut, and when there is no `-local` install yet (or with `-Repack`) it runs Setup, which **opens
the app** - so never run that first install or `-Repack` yourself, and run a later one only when the
user asked for local installs.

## Building and testing

```powershell
cargo build --workspace
cargo test  --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all --check
pwsh tools\run-ui-scripts.ps1          # every tools\ui\*.bcs through the harness
```

Run them from the repository root. The test, clippy and fmt lines are what CI runs (its tests in
`--release`), and a clippy warning or an unformatted file fails a release, so run them before
calling a change done. `cargo fmt` reflows a lot: format before you patch a file by exact text.

- **Tests are one integration binary per crate**, `tests/all/main.rs`, with a module per area.
  The libraries have `test = false`, so a `#[cfg(test)]` module inside `src/` never runs. Put
  a new test in `tests/all/`.
- **The debug profile optimises dependencies and `bc-core`** (see `Cargo.toml`). Unoptimised,
  the audio correlation tests are most of a run.
- **The C runtime is linked statically** (`.cargo/config.toml`), so the package carries no
  redistributable.
- **`Cargo.lock` holds `ureq` at 3.5.0.** Velopack pulls it in, and 3.6 switches to a TLS
  backend (`aws-lc-sys`) that needs NASM and does not build here. Do not `cargo update` it
  without checking that; `--locked` in CI and the scripts is what keeps it pinned.
- **The `velopack` crate and the `vpk` tool must be the same version**, 1.2.161 today. The
  workflows and `install.ps1` name it; change all of them together.

FFmpeg lives in `tools/ffmpeg/` (gitignored, ~200 MB, reproduced by `tools/fetch-ffmpeg.ps1`).
It is already installed here. Tests that need it skip when it is absent. It is DLLs only, with
no headers and no import libraries, which is why `bc-ffmpeg-sys` holds bindings generated once
by `tools/gen-ffmpeg-bindings.ps1` and loads the libraries by path at run time: a stale system
FFmpeg can never be picked up, and a build needs no libclang. A debug build finds `tools/ffmpeg`
by walking up from the executable to the directory holding `Cargo.lock`.

The application icon is `src/crates/bertcut/app.ico`, checked in and drawn by
`tools/make-icon.ps1`. Change the mark in the script and re-run it rather than editing the file:
each of the eight sizes in it is composed for the size it is displayed at, and the small ones
are deliberately not the 256 scaled down. It is what `app.rc` embeds in `BertCut.exe`
and what the workflows and `scripts/pack.ps1` hand to `vpk`.

## Releasing

**The tag is the release.** No file carries a version: `git push origin vX.Y.Z` and
`.github/workflows/release.yml` tests, builds, packs with Velopack, uploads six
assets to a GitHub Release and opens a winget PR. `unstable.yml` does the same off every push to
`main`, on its own channel and its own rolling pre-release, and the two cannot reach each other.
The version reaches the executable through `BERTCUT_VERSION`, which `bertcut`'s `build.rs` bakes
in; an unstamped build calls itself `0.0.0-dev`. Installed copies update themselves from that
feed through `bertcut::updates`, and `main` runs Velopack's installer hooks before anything else.

`scripts/publish.ps1 -Version <v>` is the one place a package directory is made: a release
build, then `publish\` holding `BertCut.exe` with `ffmpeg\` beside it. The workflows,
`scripts/pack.ps1` and `install.ps1 -Build` all go through it.

Two things about this repo in particular, both of which fail silently:

- **A package is only as good as `tools/ffmpeg` was at publish time.** It is gitignored, and a
  package staged without it would install cleanly and decode nothing. `publish.ps1` fetches it
  and refuses to finish without `publish\ffmpeg\ffmpeg.exe`. CI fetches it before the *tests*,
  not just before the publish, because the ffmpeg-dependent tests skip silently too.
- **Nothing may be written to `%LOCALAPPDATA%\BertCut`.** That is the Velopack install directory
  and the installer empties it on every update. See **State** below.

Full detail, including the winget manifest and how to exercise the update path locally, is in
[docs/build-and-release.md](docs/build-and-release.md). The `release` skill is the procedure.

## The harness

```powershell
cargo build -p bc-harness
$harness = "C:\Source\bertcut\target\debug\bertcut-harness.exe"

& $harness --script C:\Source\bertcut\tools\ui\smoke.bcs
& $harness -c "sample c.mp4 6; open c.mp4; goto 90; shot check"
```

`tools\run-ui-scripts.ps1` builds it and runs every script in `tools\ui`, or one with
`-Script <name>`. CI does not run them, because several assert on real-clock playback.

Each command echoes `OK <command>`; captures print `SHOT <absolute path>` on their own line —
`Read` those paths to look at the UI. Exit codes: 0 pass, 1 a command or assertion failed,
2 the environment is wrong, 3 the watchdog fired.

```
sample <path> [seconds] [WxH]  synthesise a testsrc2 clip (its frame number is printed in the
                            picture) over a tone with an aperiodic envelope. 640x360 unless a
                            size is given — worth giving when the question is about shapes,
                            which a source already the output's shape cannot pose
sample-cameras <a> <b> [sec]  two clips of one event, through two rooms and two microphones.
                            The far camera starts 4s late and stops with the near one, so it
                            is that much shorter and its frame 0 is the base's frame 120. Two
                            files, so nothing is excluded — the case `sample-angles` cannot
                            make and the one the confidence gate used to refuse.
sample-angles <path> [sec]  one clip holding the same event twice: an angle, then the same
                            event again quieter and noisier — the audio-sync fixture
sample-gif <path> [sec]     a silent GIF at 12.5 fps — no audio and a rate that is neither the
                            project's nor a whole number, which is the shape that exposed the
                            mixed-rate invariant
open|import|append <path>
key <gesture>               through the live key map:  key I  ·  key Ctrl+Z  ·  key >
intent <EditorIntent>       straight to the window's dispatch point
overlay-source range|segment|file <path>|cancel
                            take a row on the card `P` puts up. range and segment are what
                            `key 1` and `key 2` do; `file` supplies the answer the file picker
                            would have given, since that dialog belongs to the desktop
select-overlay <frame>      press and release on that overlay's band in the strip
drag-overlay <from> <to>    press on the band at <from> and drag until the grabbed point is
                            over <to>, in steps, as a mouse would
trim-overlay start|end <to> drag that end of the *selected* clip to <to>, which trims it
select-segment <frame>      click the base track there, which picks that segment out
drag-segment <from> <to>    drag that segment along the track, reordering as it goes
scrub <frame>               click the ruler above the track — seeks, and deselects
drag-playhead <from> <to>   press on the ruler and drag, so the playhead outruns the decoder
                            the way it does under a hand. Not the same test as a run of
                            scrubs: the pointer never lifts.
wheel <frame> [notches]     turn the wheel over the strip at that frame, which zooms about it.
                            The frame is the point: the anchoring is the behaviour, and a
                            command that only said how far to turn would leave it undriven.
                            One notch is one press of `=`. Negative zooms out.
scroll-timeline <frame>     move the strip's window to begin there, which is what the
                            scrollbar's thumb writes: `Editor::scroll_to`, which is where
                            a drag on the thumb ends up.
draw-rect <x0> <y0> <x1> <y1> [shift]
                                    drag a new crop or overlay box out on the preview, in
                                    canvas pixels — the only gesture that gives a box a shape
                                    of its own. The press must land outside the box already
                                    there, or it moves that one instead. `shift` holds the key
                                    down for the length of the drag, snapping to the video's
                                    ratio. In `OverlayCrop` the canvas pixels are the overlay
                                    source's own, not the delivered frame's.
drag-rect-corner <x0> <y0> <x1> <y1> [shift]
                                    grab the corner nearest the first point and drag it to
                                    the second, which reshapes one edge and leaves the other
drag-rect-side <x0> <y0> <x1> <y1>  grab the side handle nearest the first point and drag it
                                    to the second, which moves that one edge. Free boxes only.
goto <frame> | play | stop | tick [n] | sleep <ms> | reset | close | settle [ms]
shot <name> [element]       PNG of the window, or of any named node (Timeline, PreviewPane,
                            StatusLabel, Toolbar, OverlaySourceCard, ...)
dump-preview <name>.png     the composited video frame alone, no interface
state                       one JSON line: playhead, duration, marks, mode, hasMedia, crops,
                            overlays, segments, selectedSegment, overlaySourceStart,
                            selectedOverlay, overlayStart, overlayEnd, overlayLength, crop,
                            overlaySrc, delivered, muted, canUndo, previewSize, looping, zoom,
                            visibleStart, visibleLength, status
assert-status <substring> | assert-timecode <text> | assert-frame <n>
assert-mode Normal|Crop|Overlay|OverlaySource|OverlayCrop
                                                the card is a mode, and this is what says
                                                a choice has been taken. OverlayCrop is the
                                                step that says which part of its own picture
                                                a pending clip shows
assert-frame-between <a> <b> | assert-visible <Name> | assert-hidden <Name>
assert-overlay-source-start <a> [b]   where the overlay in question reads from
assert-overlay-start <a> [b] | assert-overlay-end <a> [b]
                                      what it covers on the timeline. "The overlay in
                                      question" is the one being placed, else the selected
                                      one, else the one under the playhead — a trim moves a
                                      clip out from under it.
assert-crop <WxH+X+Y>                 the box being drawn, or the crop over the playhead
assert-overlay-src <WxH+X+Y>|none     the region the clip cuts out of its source
assert-delivered <WxH>                the size the finished picture comes out at
assert-overlay-selected [index] | assert-no-overlay-selected | assert-overlays <n>
assert-segment-selected [index] | assert-no-segment-selected | assert-segments <n>
assert-zoom <n>                       how far the strip is zoomed, 1 being all of it
assert-visible-range <start> <len>    the span the strip is showing. Zoom alone does not say
                                      it: the window is anchored on the playhead and clamped
                                      at both ends
assert-marks <in> <out> | assert-no-marks    an overlay of the marked range borrows the marks
                                             without spending them, and nothing else shows it
assert-muted | assert-unmuted
assert-has-media | assert-no-media | assert-unlocked <path>   (exclusive open, so it
                                                               really tests the handle)
```

Options: `--out <dir>`, `--state-dir <dir>`, `--keep-state`, `--timeout <sec>`,
`--busy-timeout <ms>`, `--keep-going`, `--audio`, `--scale <n>`, `--verbose`.

`--scale` is the display scale the preview is sized for, which otherwise is the system's. Pass
it when a script's `previewSize` must not depend on the machine it runs on.

### Rules

**The mouse is not synthesised.** There is no window for a cursor to be over and the only real one
belongs to the user, so `select-overlay` and `drag-overlay` drive `Strip`'s own
`pointer_down`/`pointer_move`/`pointer_up` — the three methods the window procedure calls — at points
the strip works out from a frame number. Everything above the OS input layer is therefore
under test: the hit test, the grab offset, the pixel-to-frame arithmetic. Keep new pointer
gestures in that shape rather than in the window procedure, or they become undrivable.

**Prefer the cheapest tier.** Anything about *video* pixels — where a crop landed, which frame
shows after a ripple delete, whether an overlay is in the right place — belongs in
`bc-media`'s tests against `PreviewEngine::canvas` with `png::save`, with no interface at
all. See `preview_engine_tests`. A rule about the editor's *state* (what a key does in a mode,
where the playhead may go) belongs in `bc-app`'s tests, against an `Editor` from
`bc-test-support`. Use the harness for questions about the *interface*.

**A run is silent unless you ask for sound.** The harness injects a null audio sink, so the
whole playback path runs — decoders, segment boundaries, the clock the playhead follows — into
something that consumes it at real time and discards it. `--audio` lets it reach the speakers,
which is as intrusive as putting a window on screen; do not pass it without being asked to.

**Every file question goes through `FilePicker`, and the harness's answers from the script.**
`OpenFile`, `ImportSource`, `AppendSource`, `ChooseOverlayFile`, `SaveFrame` and `Export` ask
through the window's picker — the Windows dialog in the app, which is owned by the desktop and
*would* appear on the user's screen. A run is given
`FakePicker` instead. Unposed, those intents are still refused and the replacement named
(`open`/`import`/`append`); after `pose-pick <path>|cancel` the next one runs by its own key,
and `assert-picked open|save [title]` says what it asked. `tools/ui/picker.bcs` is the script.
A new place that asks for a file asks the picker, never a dialog of its own.

**One editor per state root.** `SingleInstance` (mutex and pipe named from `app_paths::root()`, so a
scratch root never meets the user's editor) is claimed in `main` after Velopack's hooks; a second
launch sends its path and exits, and the first brings its window forward and opens the path as
`Ctrl+O` would. The harness never runs `main`, so it never claims anything. What arrives on the pipe is checked by
`LaunchArgs::is_acceptable_path` — the pipe is open to everything the user runs.

**The app's picker is BertBrowser when it is installed, and the Windows dialog otherwise.**
`BertBrowserPicker` makes a pipe, starts BertBrowser with `--pick open|save --reply-pipe <name>`
(`bert_browser::build_args`), and reads one line back — the path — or an empty close, which is backing out.
Every failure lands on the Windows dialog or on "nothing chosen": not installed, older than
`LAST_WITHOUT_PICKING` (an older copy opens an ordinary window and never answers),
failing to start, or not connecting in 8 s. After it connects there is no timeout, so the status bar
grows a Cancel that hangs up. A save is only answered with *where*; overwriting is asked about here,
because this is the app that writes. Which copy: `BERTCUT_BERTBROWSER` if set, then the one that
registered itself (`HKCU\Software\BertBrowser` `PickerExe`, written by every BertBrowser start that
understands `--pick` — so a source build is found, version unasked), then an installed one past the gate. None of this runs under the harness, which is given `FakePicker`; the locator and the
arguments are pinned in `bert_browser_tests`, and BertBrowser's half in its own `tools/ui/pick.bbs`.

**Do not compare UI screenshots pixel for pixel.** Text rasterisation varies with font version
and DPI. Captures are for looking at; assert through `state`, `assert-status` and
`assert-visible`. Pixel-exact comparison is fine on `dump-preview` output, which is
ffmpeg-deterministic.

**Playback assertions must be bounded.** Playback runs off a real clock — the audio device's
own position at 1x forward, a stopwatch otherwise — so use `assert-frame-between`. For an exact
frame, `goto` there. And `sleep` does not advance playback on its own: it sleeps the one thread
everything happens on, so nothing ticks meanwhile. Follow a `sleep` with `tick`: `Editor::tick`
derives position from elapsed time, so one call catches up. `tools/ui/playback.bcs`
is the script for this ground, including a run of scrubs — the gesture that used to freeze the
window for the length of a seek apiece.

**`settle` waits for the picture, and it loops.** Frames are composited on the pump's thread,
so the editor having nothing queued does not mean the frame is ready; `Session::settle` waits for
the pump too, and every command that changes anything ends in one, so captures need nothing of
their own. It loops because presenting a frame can ask for another: the preview pane sizes
itself to the picture, so the first frame of a newly opened video is what settles how much
detail is worth compositing, and that answer sends it back to be rendered again at the size it
should have been. The stopping condition is `Editor::preview_settled` — the frame on
screen is the playhead's — not "the pump is idle".

## State

The app keeps sessions, key bindings, audio envelopes, timestamp indices and the ffmpeg
capability probe under `%USERPROFILE%\.bertcut`, autosaves every 750 ms, and restores by content
key — so without isolation a test run would be
restored into the user's editor next time they opened the same file. `BERTCUT_STATE_DIR`
relocates that root (`bc_core::session::app_paths`); the harness points it at a scratch
directory per run and deletes it afterwards. `--keep-state` keeps it, which is how session
restore gets tested across two runs.

**`cargo test` stays out of the profile by never asking for the root.** Only `main` and the
harness ask `app_paths` where state lives. Everything below them is handed its directories: an `Editor`
takes `StatePaths`, the caches are built `in_directory`, and the session store has `_in` forms.
Tests pass a temporary directory (`bc-test-support`'s `Rig` does it for an editor). Keep it that
way: probing a file *writes* an index as an ordinary part of its job, so a test that reached the
real root would leave one behind in the profile for a clip that has already been deleted.

**It is the profile rather than `%LOCALAPPDATA%\BertCut` because that is now the Velopack install
directory, and the installer deletes it** on install and on every update. State kept there would
survive exactly until the first update landed. `app_paths::migrate_legacy_data` moves what earlier
builds left behind, once, and is skipped entirely when `BERTCUT_STATE_DIR` is set — a scripted run
must not reach into the real profile in either direction. Nothing new goes under `%LOCALAPPDATA%`.

FFmpeg discovery deliberately does *not* follow that variable — it is an installed tool, not
state. It probes `%USERPROFILE%\.bertcut\ffmpeg` ahead of the old `%LOCALAPPDATA%` path for the
same reason as above: a copy installed into the install directory would not survive an update.

### The caches

Everything under `cache/` is keyed by **content key**, so it survives a rename and a move and is
never orphaned by an edit. Three things live there, and the first rule is about all of them.

**They share a directory per content key, so nothing may delete one wholesale.** `peaks.bin` and
`index.bin` sit in the same `cache/<contentKey>/` a filmstrip used to. The filmstrip cache's trim was a
recursive directory delete and ran at every startup with a zero budget — which made every
directory over budget — so the audio envelope was deleted on every launch and rebuilt by a full
audio decode on the first open after each one. Nothing pointed at the cause, because the cost
landed on the next thing the user did rather than where it was spent. `purge_thumbnails` removes
files and only then an emptied directory; `AudioPeaksCache::trim` evicts by last access against a
byte budget, which is the eviction it never had.

- **`peaks.bin`** — the 100 Hz min/max envelope, built in the background per source, feeding the
  waveform lane and the coarse correlation pass. About 3 MB an hour.
- **`index.bin`** — `SourceIndexCache`. The timestamp and keyframe table, which is three ffprobe
  launches to build, the last of which walks every packet in the container. It was rebuilt on
  every open, every append and every session restore of a file already indexed, and
  `SourceIndex`'s own remarks had claimed it was cached on disk since before anything wrote it.
  About 864 KB an hour at 30 fps.
- **`ffmpeg-capabilities.json`** — `CapabilityCache`. Fingerprinted by the exe's path,
  length and write time, so a hit launches **nothing at all**, not even `-version`, whose banner is
  stored rather than re-read. What it removes is five to eight ffmpeg child processes running
  synchronously on the UI thread *before the window exists*, each mapping ~139 MB of
  shared libraries: measured at 612 ms on this machine with a warm file cache, and worse cold. An
  update changes the fingerprint; an encoder that fails to initialise invalidates the file.

Both new caches count their process launches (`FfmpegRuntime::probe_launches`,
`MediaProber::probe_launches`) so the rule can be pinned by counting rather than by timing, which is
the trade `VideoDecoder::seek_count` already makes: the cost is real, but a stopwatch in a test
fails on a busy machine.

Session restore probes its sources **together** rather than one at a time. A restore sits between
launching and being able to edit, and serially a session holding three sources waited out three
probes end to end.

## What the harness is, measured

Worth knowing, because each of these was checked rather than assumed:

- **There is no window.** `Session` holds an `Editor`, a `Shell` and a `Graphics`, lays the shell
  out at a fixed 1167x725 (the client area the app opens at) and calls the same `sync`, `paint`,
  `invoke` and pointer methods `AppWindow` does. Nothing is created that could be shown, focused
  or brought forward. The C# harness hosted a real window parked offscreen, and on this machine
  it reached the screen anyway.
- **Captures are real.** `shot` paints the live shell into a WIC bitmap through the same `Scene`
  replay the window uses, so it is what the window would draw, not a screen grab. The harness
  fails a `shot` that comes back a single flat colour.
- **An element capture is the window's capture, cropped** to that node's rectangle. A node that
  is hidden has no rectangle and the `shot` fails saying so.
- **Nothing advances between commands.** There is no message loop: `settle` is the loop, and it
  ticks the editor while the transport runs. `play; sleep 600` alone leaves the playhead where it
  was; `play; sleep 600; tick` moves it 18 frames at 30 fps.
- **Animations are settled before a capture** — `Shell::settle_animations` finishes the
  settings, card and toast fades, so the same overlay captured twice is byte-identical.
- **The preview pump is a real thread** in a run, so anything that depends on what it has
  composited goes through `settle`. A capture taken without one can show the previous frame.
- **Sample clips are deterministic.** `sample` and its siblings write their own WAV from a port of
  .NET's seeded `Random`, so the audio fixtures are the ones the C# harness made and the sync
  scripts' expected offsets still hold.