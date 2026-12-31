use std::sync::Mutex;
use std::sync::mpsc::{Receiver, Sender, channel};

use crate::editor::Editor;

/// Something to run against the editor, on the thread that owns it.
pub type EditorTask = Box<dyn FnOnce(&mut Editor) + Send>;

/// How work that finished somewhere else gets back to the editor.
///
/// The editor is owned by one thread and is not shared. A probe, an envelope build, a sync
/// or the preview pump finishing a frame all happen on threads of their own, and each hands
/// its result back as a task for the owning thread to run — a window message in the app, the
/// harness's own pump in a scripted run, a plain drain in a test.
pub trait UiPoster: Send + Sync {
    fn post(&self, task: EditorTask);
}

/// A queue of tasks and a way of saying that one has arrived.
///
/// The one implementation of [`UiPoster`] everything uses. What differs between hosts is
/// only `wake`: the app posts itself a window message, a test does nothing at all and drains
/// when it likes.
pub struct TaskQueue {
    sender: Mutex<Sender<EditorTask>>,
    receiver: Mutex<Receiver<EditorTask>>,
    wake: Box<dyn Fn() + Send + Sync>,
}

impl TaskQueue {
    pub fn new(wake: impl Fn() + Send + Sync + 'static) -> Self {
        let (sender, receiver) = channel();
        Self {
            sender: Mutex::new(sender),
            receiver: Mutex::new(receiver),
            wake: Box::new(wake),
        }
    }

    /// A queue nobody is woken by, for a host that polls.
    pub fn polled() -> Self {
        Self::new(|| {})
    }

    /// Runs everything that has arrived, on the calling thread, which must be the editor's.
    /// Returns how many tasks ran.
    pub fn run_pending(&self, editor: &mut Editor) -> usize {
        let mut ran = 0;

        loop {
            // Taken one at a time and with the lock let go before it runs: a task is free to
            // start work that posts another.
            let next = self
                .receiver
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .try_recv();
            let Ok(task) = next else { return ran };

            task(editor);
            ran += 1;
        }
    }
}

impl UiPoster for TaskQueue {
    fn post(&self, task: EditorTask) {
        let sent = self
            .sender
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .send(task)
            .is_ok();
        if sent {
            (self.wake)();
        }
    }
}
