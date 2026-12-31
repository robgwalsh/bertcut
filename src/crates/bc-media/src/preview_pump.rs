use std::collections::VecDeque;
use std::ops::Deref;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::Duration;

use bc_core::model::{OutputFormat, Project};
use bc_core::timeline::TimelineResolver;

use crate::decode::DecodedFrame;
use crate::preview_engine::{IndexOf, PathOf, PreviewEngine};

/// How much memory the read-ahead ring may occupy.
///
/// A count would not do: a frame is 1 MB at 640x384 and 24 MB at 4K, so thirty-two of them
/// is either trivial or three quarters of a gigabyte. Budgeting bytes makes the depth fall
/// out of the resolution on its own — and the resolution is the displayed size, not the
/// project's, so the usual case is well under the ceiling.
const RING_BUDGET_BYTES: i64 = 128 * 1024 * 1024;

/// Deep enough at the top end to hold two reverse windows, which is what lets one be filled
/// while the playhead is still walking through the other.
const MAX_SLOTS: i64 = 32;

const MIN_SLOTS: i64 = 4;

/// Told, on the pump's thread, that the frame asked for can be leased.
pub type ReadyListener = Box<dyn Fn() + Send>;

/// Told, on the pump's thread, why a frame could not be composited.
pub type FailureListener = Box<dyn Fn(&str) + Send>;

/// What the pump says, on its own thread, about the work it was asked for.
#[derive(Default)]
pub struct PumpEvents {
    /// The requested frame is ready to lease.
    pub frame_ready: Option<ReadyListener>,

    /// A frame could not be decoded.
    pub failed: Option<FailureListener>,
}

/// A frame on loan out of the ring.
///
/// A lease, not a copy. The producer will not write over a buffer that is out on loan, so
/// the holder may read it for as long as it keeps this — and dropping it is handing it back.
/// Exactly one is expected to be out at a time: the one on screen. One that outlives the
/// ring it came from, because the render size changed underneath it, simply stays valid
/// until it is dropped.
pub struct FrameLease {
    frame: Arc<DecodedFrame>,
    timeline_frame: i64,
}

impl FrameLease {
    /// Which frame of the timeline this is — not necessarily the one asked for, when it came
    /// from [`PreviewPump::lease_nearest`].
    pub fn timeline_frame(&self) -> i64 {
        self.timeline_frame
    }
}

impl Deref for FrameLease {
    type Target = DecodedFrame;

    fn deref(&self) -> &DecodedFrame {
        &self.frame
    }
}

/// Runs a [`PreviewEngine`] on a thread of its own, and reads ahead of the playhead.
///
/// Decoding used to happen inline in the playhead's setter, on the UI thread. Advancing one
/// frame is cheap enough to get away with, but a genuine seek is not — 115 ms at 1280x768,
/// 195 ms at 1080p — and it was spent on the thread that also has to repaint, so clicking
/// the ruler froze the window and dragging along it froze the window per pointer move.
///
/// **Requests are latest-wins.** There is one slot, and a new request overwrites whatever
/// was in it. A scrub therefore costs one seek per place the pointer actually rested rather
/// than one per pixel it passed through, and the UI thread never waits for either.
///
/// **The ring is what makes a stall invisible.** Having served the frame it was asked for,
/// the pump keeps decoding ahead until it runs out of buffers or a new request arrives. A
/// layout pass or the seek at a cut boundary is then absorbed by frames that were decoded
/// before anyone needed them. Reverse is the same mechanism read the other way: there is no
/// route to an earlier frame but the preceding keyframe, so rather than pay that per frame,
/// the pump fills the whole window behind the playhead in one forward run and serves it
/// backwards.
///
/// Everything that touches the engine — rendering, resizing, resetting, dropping — happens
/// on the pump thread. The decoders under it are not thread-safe, and the engine is moved
/// into that thread and never leaves it.
pub struct PreviewPump {
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
}

struct Shared {
    state: Mutex<State>,

    /// Signalled when [`State::work`] is raised.
    work: Condvar,

    /// Signalled when [`State::idle`] is raised.
    idle: Condvar,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Tells the pump thread there is something to look at.
    fn wake(&self, state: &mut State) {
        state.work = true;
        self.work.notify_one();
    }
}

struct State {
    ring: Vec<Slot>,

    /// Counts invalidations, so a render that was in flight across one knows its picture
    /// belongs to a document nobody is asking about any more and does not file it.
    epoch: u64,

    want_project: Option<Arc<Project>>,
    want_frame: i64,
    want_direction: i32,
    want_pending: bool,

    commands: VecDeque<Command>,
    stopping: bool,
    work: bool,
    idle: bool,

    render_width: i32,
    render_height: i32,
    render_count: usize,
}

impl State {
    /// Drops what has been read ahead without reallocating it.
    ///
    /// **Including the slot out on loan.** Skipping it looks like the careful thing to do,
    /// since it is the frame on screen — but the frame on screen is exactly the one that has
    /// gone wrong. An edit that changes what a frame *looks like* without moving it leaves
    /// that slot still claiming its index, `fill` finds the frame already read ahead and
    /// returns, and nothing is re-rendered: placing an overlay left the picture untouched
    /// until the playhead happened to move. Clearing the index costs the display nothing:
    /// `claim` will not write over a buffer that is on loan, so the old picture stays up
    /// until the new one arrives in a slot of its own.
    fn invalidate(&mut self) {
        self.epoch += 1;
        for slot in &mut self.ring {
            slot.index = None;
        }
    }

    fn holds(&self, frame: i64) -> bool {
        self.ring.iter().any(|slot| slot.index == Some(frame))
    }

    /// Whether there is nothing left that was asked for. Read-ahead does not count.
    fn settled(&self) -> bool {
        !self.want_pending && self.commands.is_empty()
    }
}

struct Slot {
    /// The buffer, or `None` for the length of a render into it — which is what keeps a
    /// lease from ever handing out a half-written one.
    frame: Option<Arc<DecodedFrame>>,

    /// Timeline frame held, or `None` when empty or mid-render.
    index: Option<i64>,
}

impl Slot {
    /// The buffer when nobody else has it: not being filled, and not on loan. A lease is a
    /// second reference to it, so the count is the whole of the bookkeeping — there is no
    /// flag to forget to clear.
    fn free(&self) -> Option<&Arc<DecodedFrame>> {
        self.frame
            .as_ref()
            .filter(|frame| Arc::strong_count(frame) == 1)
    }
}

enum Command {
    SetOutput(OutputFormat),
    SetRenderSize(i32, i32),
    Reset,
}

impl PreviewPump {
    pub fn new(
        output: OutputFormat,
        index_of: IndexOf,
        path_of: PathOf,
        events: PumpEvents,
    ) -> Self {
        let engine = PreviewEngine::new(output, index_of, path_of);

        let shared = Arc::new(Shared {
            state: Mutex::new(State {
                ring: new_ring(&engine),
                epoch: 0,
                want_project: None,
                want_frame: 0,
                want_direction: 0,
                want_pending: false,
                commands: VecDeque::new(),
                stopping: false,
                work: false,
                idle: true,
                render_width: engine.render_width(),
                render_height: engine.render_height(),
                render_count: 0,
            }),
            work: Condvar::new(),
            idle: Condvar::new(),
        });

        let worker = Worker {
            shared: shared.clone(),
            engine,
            resolver: None,
            events,
        };

        let thread = std::thread::Builder::new()
            .name("BertCut preview".to_owned())
            .spawn(move || worker.run())
            .expect("the preview thread could not be started");

        Self {
            shared,
            thread: Some(thread),
        }
    }

    /// The size frames are being composited at.
    pub fn render_width(&self) -> i32 {
        self.shared.lock().render_width
    }

    pub fn render_height(&self) -> i32 {
        self.shared.lock().render_height
    }

    /// How many frames the ring can hold.
    #[doc(hidden)]
    pub fn slots(&self) -> usize {
        self.shared.lock().ring.len()
    }

    /// Frames rendered since construction — the measure a test counts work by.
    #[doc(hidden)]
    pub fn render_count(&self) -> usize {
        self.shared.lock().render_count
    }

    /// Whether the ring holds a frame, without taking it. For tests.
    #[doc(hidden)]
    pub fn holds(&self, frame: i64) -> bool {
        self.shared.lock().holds(frame)
    }

    /// Frames per reverse window — half the ring, so two of them fit.
    #[doc(hidden)]
    pub fn window(&self) -> i64 {
        window_of(self.shared.lock().ring.len())
    }

    /// Asks for `frame` of `project`. Never blocks.
    ///
    /// `direction` is which way the playhead is travelling, which is what the read-ahead
    /// follows. Zero — a seek, or a paused editor — reads ahead forwards, because that is
    /// the direction the next keystroke is most likely to go.
    ///
    /// **A new document invalidates the ring here, on the caller's thread, and not only when
    /// the pump gets round to it.** The pump does it too, because that is where the resolver
    /// is rebuilt — but doing it only there leaves a window: the caller returns from this
    /// and asks for the nearest frame straight away, and the ring is still holding the
    /// previous document's picture at exactly the index being asked for, so it wins on
    /// distance and goes on screen. Nothing is wrong with it except that it is the wrong
    /// picture, and it stays up until something moves. The gap is invisible during playback,
    /// where the document does not change, and unmissable where the picture changes without
    /// the playhead moving — swapping the preview for a clip's own footage, say.
    pub fn request(&self, project: &Arc<Project>, frame: i64, direction: i32) {
        let mut state = self.shared.lock();
        if state.stopping {
            return;
        }

        // The same allocation, exactly as on the pump thread: the document is immutable, so
        // the same `Arc` is the same picture, and a whole run of playback holds one and
        // invalidates nothing.
        if !state
            .want_project
            .as_ref()
            .is_some_and(|wanted| Arc::ptr_eq(wanted, project))
        {
            state.invalidate();
            state.want_project = Some(project.clone());
        }

        state.want_frame = frame;
        state.want_direction = direction;
        state.want_pending = true;
        state.idle = false;

        self.shared.wake(&mut state);
    }

    /// Takes the buffer holding `frame`, or `None` when the pump has not produced it — or
    /// when it is already out on loan.
    pub fn lease(&self, frame: i64) -> Option<FrameLease> {
        let state = self.shared.lock();

        state
            .ring
            .iter()
            .filter(|slot| slot.index == Some(frame))
            .find_map(Slot::free)
            .map(|buffer| FrameLease {
                frame: buffer.clone(),
                timeline_frame: frame,
            })
    }

    /// Takes the buffer nearest `frame`, or `None` when there is nothing closer to it than
    /// `holding` already is.
    ///
    /// What a scrub needs, and the difference between a drag that moves and one that does
    /// not. Insisting on the exact frame looks right — it is what playback wants, and during
    /// playback the ring holds it anyway — but a drag outruns the decoder by construction:
    /// every position is a seek, the playhead has moved again by the time one lands, and a
    /// frame that is no longer the exact answer gets thrown away. The picture then only
    /// changes when the pointer happens to rest.
    ///
    /// So the question is not "is this the frame" but "is this closer than what is on
    /// screen". A frame a few away from the playhead during a drag is worth far more than a
    /// correct one from wherever the pointer started.
    pub fn lease_nearest(&self, frame: i64, holding: Option<i64>) -> Option<FrameLease> {
        let state = self.shared.lock();

        let mut closest = holding.map_or(i64::MAX, |held| (held - frame).abs());
        let mut best = None;

        for slot in &state.ring {
            let (Some(index), Some(buffer)) = (slot.index, slot.free()) else {
                continue;
            };

            let distance = (index - frame).abs();
            if distance < closest {
                closest = distance;
                best = Some(FrameLease {
                    frame: buffer.clone(),
                    timeline_frame: index,
                });
            }
        }

        best
    }

    /// Re-points the engine at a changed output format.
    pub fn set_output(&self, output: OutputFormat) {
        self.post(Command::SetOutput(output));
    }

    /// Composites at this size rather than at the output size.
    pub fn set_render_size(&self, width: i32, height: i32) {
        // Dropped here, on the caller's thread, for the reason `request` does it: the caller
        // asks for the nearest frame the moment this returns, and until the pump gets round
        // to the command the ring still holds the playhead's frame at the old size. It wins
        // on distance, goes up, and is then the right frame at the wrong size — which the
        // harness's settle is satisfied by, and a capture takes.
        //
        // Under the one lock that queues the command, so the pump cannot start another
        // frame at the old size in between and file it against the new epoch.
        let mut state = self.shared.lock();
        if state.stopping {
            return;
        }

        if state.render_width != width || state.render_height != height {
            state.invalidate();
        }

        state
            .commands
            .push_back(Command::SetRenderSize(width, height));
        state.idle = false;

        self.shared.wake(&mut state);
    }

    /// Closes every decoder and drops everything read ahead.
    pub fn reset(&self) {
        self.post(Command::Reset);
    }

    /// Waits until the frame last requested has been rendered and announced. False when the
    /// timeout ran out first.
    ///
    /// Read-ahead deliberately does not hold this open. Idle means "what you asked for is
    /// ready", not "there is no work left" — otherwise every scripted command would wait out
    /// a dozen speculative frames nobody had asked about yet.
    pub fn wait_for_idle(&self, timeout: Duration) -> bool {
        let state = self.shared.lock();

        let (state, _) = self
            .shared
            .idle
            .wait_timeout_while(state, timeout, |state| !state.idle)
            .unwrap_or_else(|poisoned| poisoned.into_inner());

        state.idle
    }

    fn post(&self, command: Command) {
        let mut state = self.shared.lock();
        if state.stopping {
            return;
        }

        state.commands.push_back(command);
        state.idle = false;

        self.shared.wake(&mut state);
    }
}

impl Drop for PreviewPump {
    fn drop(&mut self) {
        {
            let mut state = self.shared.lock();
            state.stopping = true;
            state.want_pending = false;
            self.shared.wake(&mut state);
        }

        // The engine is dropped by the loop on its way out, so the decoders are freed on the
        // thread that used them and never underneath a render in flight.
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn new_ring(engine: &PreviewEngine) -> Vec<Slot> {
    let bytes = i64::from(engine.render_width()) * i64::from(engine.render_height()) * 4;
    let slots = (RING_BUDGET_BYTES / bytes.max(1)).clamp(MIN_SLOTS, MAX_SLOTS);

    (0..slots)
        .map(|_| Slot {
            frame: Some(Arc::new(engine.new_frame())),
            index: None,
        })
        .collect()
}

/// How far ahead a ring may run: one slot short of its length.
///
/// The last slot is kept back for the frame on screen, which is on loan out of the ring and
/// is usually the one the playhead has just left. Filling into it instead would evict the
/// frame about to be asked for, decode it again, and evict the read-ahead to make room — a
/// treadmill that decodes everything twice and delivers nothing early.
fn depth_of(slots: usize) -> i64 {
    slots as i64 - 1
}

fn window_of(slots: usize) -> i64 {
    (depth_of(slots) / 2).max(1)
}

/// Picks the slot to overwrite: an empty one, else the least useful given where the playhead
/// is and which way it is going. `None` when every slot is out on loan.
///
/// Direction is what makes this correct rather than merely plausible. Ranking by plain
/// distance evicts the far end of the read-ahead — which is the frame that will be wanted
/// next — while leaving the ones already behind the playhead untouched, so the ring churns
/// and never gets ahead of anything. Frames the playhead has passed go first, furthest-passed
/// first; only then the ones ahead, least urgent first.
fn claim(ring: &[Slot], playhead: i64, direction: i32) -> Option<usize> {
    let forward = direction >= 0;

    // (slot, whether the playhead has passed it, how far from the playhead)
    let mut worst: Option<(usize, bool, i64)> = None;

    for (at, slot) in ring.iter().enumerate() {
        if slot.free().is_none() {
            continue;
        }

        let Some(index) = slot.index else {
            return Some(at);
        };

        let lookahead = if forward {
            index - playhead
        } else {
            playhead - index
        };
        let passed = lookahead < 0;
        let distance = lookahead.abs();

        let better = worst.is_none_or(|(_, worst_passed, worst_distance)| {
            (passed && !worst_passed) || (passed == worst_passed && distance > worst_distance)
        });

        if better {
            worst = Some((at, passed, distance));
        }
    }

    worst.map(|(at, _, _)| at)
}

// ---- the pump thread ---------------------------------------------------------------------

/// The half of the pump that lives on its thread. Owns the engine; nothing else may touch it.
struct Worker {
    shared: Arc<Shared>,
    engine: PreviewEngine,
    resolver: Option<TimelineResolver>,
    events: PumpEvents,
}

impl Worker {
    fn run(mut self) {
        loop {
            {
                let state = self.shared.lock();
                let mut state = self
                    .shared
                    .work
                    .wait_while(state, |state| !state.work)
                    .unwrap_or_else(|poisoned| poisoned.into_inner());

                state.work = false;
            }

            if !self.drain_commands() || !self.serve() {
                return;
            }
        }
    }

    /// Runs queued engine commands. False when the pump is being dropped.
    fn drain_commands(&mut self) -> bool {
        loop {
            let command = {
                let mut state = self.shared.lock();
                if state.stopping {
                    return false;
                }

                match state.commands.pop_front() {
                    Some(command) => command,
                    None => return true,
                }
            };

            match command {
                Command::SetOutput(output) => {
                    let before = (self.engine.render_width(), self.engine.render_height());
                    self.engine.set_output(output);

                    if before != (self.engine.render_width(), self.engine.render_height()) {
                        self.rebuild_ring();
                    } else {
                        self.shared.lock().invalidate();
                    }
                }

                Command::SetRenderSize(width, height) => {
                    let unchanged = width == self.engine.render_width()
                        && height == self.engine.render_height();

                    if !unchanged {
                        self.engine.set_render_size(width, height);
                        self.rebuild_ring();
                    }
                }

                Command::Reset => {
                    self.engine.reset();
                    self.resolver = None;
                    self.shared.lock().invalidate();
                }
            }
        }
    }

    /// Renders the outstanding request, then reads ahead of it.
    fn serve(&mut self) -> bool {
        let (project, frame, direction) = {
            let mut state = self.shared.lock();
            if state.stopping {
                return false;
            }

            let wanted = state.want_project.clone().filter(|_| state.want_pending);
            let Some(project) = wanted else {
                if state.commands.is_empty() {
                    self.mark_idle(&mut state);
                }
                return true;
            };

            state.want_pending = false;
            (project, state.want_frame, state.want_direction)
        };

        // A different document is a different picture, at every frame the ring is holding.
        // Nothing in a frame's index says which document composited it, so read-ahead from
        // the one before this survives an edit and `fill` answers with it: a crop applied or
        // an overlay moved would leave the preview exactly as it was until the playhead
        // moved off the frame and back. Being the same allocation is the whole test — the
        // document is immutable, so the same `Arc` is the same picture, and playback holds
        // one for its entire run and never invalidates anything.
        let current = self
            .resolver
            .as_ref()
            .is_some_and(|r| Arc::ptr_eq(r.project(), &project));
        if !current {
            self.resolver = Some(TimelineResolver::new(project.clone()));
            self.shared.lock().invalidate();
        }

        if direction < 0 {
            self.serve_reverse(frame);
        } else {
            if self.fill(frame, frame, direction) {
                self.announce();
            }
            self.read_ahead(&project, frame, direction);
        }

        let mut state = self.shared.lock();

        // Turned away by a command that arrived after this request was taken: it is still
        // owed, and nobody is going to ask again on its behalf.
        if !state.commands.is_empty() && !state.holds(frame) {
            state.want_pending = true;
        }

        if state.settled() {
            self.mark_idle(&mut state);
        }

        true
    }

    fn mark_idle(&self, state: &mut State) {
        state.idle = true;
        self.shared.idle.notify_all();
    }

    /// Says the requested frame is leasable, then reports idle.
    ///
    /// That order matters to the harness. The subscriber marshals a repaint onto the UI
    /// thread, and `wait_for_idle` is followed there by a pump of that thread's queue — so
    /// raising first is what guarantees the repaint is already queued by the time the wait
    /// returns, rather than landing after the capture.
    fn announce(&self) {
        if let Some(frame_ready) = &self.events.frame_ready {
            frame_ready();
        }

        let mut state = self.shared.lock();
        if state.settled() {
            self.mark_idle(&mut state);
        }
    }

    fn failed(&self, message: &str) {
        if let Some(failed) = &self.events.failed {
            failed(message);
        }
    }

    fn slots(&self) -> usize {
        self.shared.lock().ring.len()
    }

    /// Decodes the frames after `frame` that the ring does not already hold.
    ///
    /// Each costs one packet, so this is nearly free and is abandoned the moment anything
    /// else is asked for. It is what a hiccup is paid out of: a layout pass or a seek at a
    /// cut boundary lands on frames that were decoded before anyone wanted them.
    fn read_ahead(&mut self, project: &Project, frame: i64, direction: i32) {
        let duration = project.duration_frames();
        let depth = depth_of(self.slots());
        if duration <= 0 || depth < 1 {
            return;
        }

        let end = (duration - 1).min(frame + depth - 1);

        for ahead in frame + 1..=end {
            if self.has_work() {
                return;
            }
            self.fill(ahead, frame, direction);
        }
    }

    /// Serves a backwards-travelling playhead by filling a whole window at a time.
    ///
    /// There is no route to an earlier frame but the preceding keyframe, so a backwards step
    /// is a seek — ~85 ms on a 1280x768 recording with the 250-frame GOP a screen recorder
    /// writes. Served one frame at a time that is not merely slow, it never converges: the
    /// seek outlasts the frame period, so by the time it finishes the playhead has moved and
    /// asked for another, and the speculative fill behind it never gets a turn at all.
    ///
    /// So the window is the unit rather than the frame. Frames are quantised into fixed
    /// chunks half the width of the ring and a chunk is filled in one *ascending* run — one
    /// seek, then a sequential decode — after which the playhead walks back through it for
    /// free. Quantising rather than centring on the playhead is what stops the window
    /// sliding one frame at a time and reintroducing the seek it exists to avoid.
    ///
    /// The run is not abandoned for a request that lands *inside* the window it is already
    /// filling, which would pay the seek again for a frame it was about to reach. One
    /// landing outside it — a scrub, a jump — still wins immediately.
    fn serve_reverse(&mut self, frame: i64) {
        let window = window_of(self.slots());
        let start = frame / window * window;

        if self.holds(frame) {
            self.announce();
        } else {
            for behind in start..=frame {
                if self.interrupted(start, frame) {
                    return;
                }
                self.fill(behind, frame, -1);
            }

            if self.holds(frame) {
                self.announce();
            }
        }

        // The window before this one, decoded while the playhead is still walking through
        // this one. Without it every boundary is a visible hold: the ring runs dry exactly
        // when the next seek has to happen, and the picture stops for the length of it. The
        // ring is sized to hold two windows precisely so this one has somewhere to go.
        let earlier = start - window;
        if earlier < 0 {
            return;
        }

        for behind in earlier..start {
            if self.has_work() {
                return;
            }
            self.fill(behind, frame, -1);
        }
    }

    fn holds(&self, frame: i64) -> bool {
        self.shared.lock().holds(frame)
    }

    fn has_work(&self) -> bool {
        let state = self.shared.lock();
        state.want_pending || !state.commands.is_empty() || state.stopping
    }

    /// Whether something has come up that a fill of this window should stop for.
    fn interrupted(&self, from: i64, to: i64) -> bool {
        let state = self.shared.lock();
        if state.stopping || !state.commands.is_empty() {
            return true;
        }

        state.want_pending && (state.want_frame < from || state.want_frame > to)
    }

    /// Ensures the ring holds `frame`. True when it does, however it got there.
    ///
    /// `playhead` is where the user is, which is what decides who gets evicted to make room.
    /// Not the same as `frame` whenever this is speculative — and a reverse prefetch runs a
    /// whole window away from the playhead, so ranking against the frame being written would
    /// throw out precisely the frames about to be displayed.
    fn fill(&mut self, frame: i64, playhead: i64, direction: i32) -> bool {
        let Some(resolver) = self.resolver.as_mut() else {
            return false;
        };

        let (at, mut buffer, epoch) = {
            let mut state = self.shared.lock();

            // Already read ahead to it — the whole point of the ring.
            if state.holds(frame) {
                return true;
            }

            // A command waiting is about to change what the engine draws, or how big. A
            // frame started now would be finished under the epoch the command's sender has
            // already moved to, and so be filed: the right index, the old size. Once that is
            // on screen nothing replaces it, because the frame that follows is no *nearer*
            // the playhead than it is. `serve` asks again when the commands have run.
            if !state.commands.is_empty() {
                return false;
            }

            let Some(at) = claim(&state.ring, playhead, direction) else {
                return false;
            };

            // Taken out of the slot and left indexless for the duration of the render, so a
            // lease can never hand out a buffer that is half-written.
            let slot = &mut state.ring[at];
            slot.index = None;

            let Some(buffer) = slot.frame.take() else {
                return false;
            };
            (at, buffer, state.epoch)
        };

        // `claim` only offers a buffer nobody else holds, and it has been out of the ring
        // since, so there is no one to have taken a second reference.
        let rendered = match Arc::get_mut(&mut buffer) {
            Some(target) => self.engine.render_into(resolver, frame, target),
            None => Ok(false),
        };

        let filed = {
            let mut state = self.shared.lock();
            state.render_count += 1;

            // A picture finished after the ring was invalidated belongs to the document
            // before this one. It is thrown away rather than filed under an index the new
            // document is about to be asked for.
            let filed = matches!(rendered, Ok(true)) && state.epoch == epoch;

            let slot = &mut state.ring[at];
            slot.frame = Some(buffer);
            slot.index = filed.then_some(frame);

            filed
        };

        if let Err(error) = rendered {
            self.failed(&error.to_string());
        }

        filed
    }

    fn rebuild_ring(&mut self) {
        let ring = new_ring(&self.engine);

        // The frame currently on screen was leased out of the old ring. Its buffer stays
        // valid for as long as the lease does, so the display holds still until the first
        // frame of the new size arrives.
        let mut state = self.shared.lock();
        state.ring = ring;
        state.epoch += 1;
        state.render_width = self.engine.render_width();
        state.render_height = self.engine.render_height();
    }
}
