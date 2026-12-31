//! The file picker a scripted run gets: it answers from the script and puts nothing on screen.
//!
//! A real picker — the Windows dialog, or BertBrowser — belongs to the desktop and would
//! appear over whatever the user is doing. This one records what was asked and returns what
//! `pose-pick` said to, so the code on both sides of the question runs exactly as it does in
//! the app. With nothing posed it backs out, as a user pressing Cancel would.

use std::sync::{Arc, Mutex};

use bc_app::{FilePicker, PickAnswer};
use bc_core::picking::PickRequest;

#[derive(Default)]
struct Inner {
    answer: Option<String>,
    posed: bool,
    last: Option<PickRequest>,
}

#[derive(Clone, Default)]
pub struct FakePicker {
    inner: Arc<Mutex<Inner>>,
}

impl FakePicker {
    /// Whether `pose-pick` has supplied an answer that nothing has asked for yet.
    pub fn is_posed(&self) -> bool {
        self.inner.lock().unwrap().posed
    }

    /// The most recent question, or `None` when nothing has asked.
    pub fn last(&self) -> Option<PickRequest> {
        self.inner.lock().unwrap().last.clone()
    }

    /// What the next question will be answered with; `None` backs out of it.
    pub fn pose(&self, answer: Option<String>) {
        let mut inner = self.inner.lock().unwrap();

        inner.answer = answer;
        inner.posed = true;
    }
}

impl FilePicker for FakePicker {
    fn pick(&mut self, request: PickRequest, answer: PickAnswer) {
        let chosen = {
            let mut inner = self.inner.lock().unwrap();

            inner.last = Some(request);
            inner.posed = false;
            inner.answer.take()
        };

        answer(chosen);
    }
}
