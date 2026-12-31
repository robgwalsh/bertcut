use std::sync::Arc;

use super::{Project, project_invariants};

/// One entry on the undo stack.
#[derive(Debug, Clone)]
pub struct HistoryEntry {
    pub project: Arc<Project>,
    pub label: String,
}

/// Owns the current [`Project`] and its undo history.
///
/// Undo is a stack of whole immutable snapshots rather than a command pattern. A project
/// is tens of small records — a heavily cut half-hour demo might reach a few hundred
/// segments, so 200 levels of history costs a couple of megabytes — while the heavy data
/// (per-frame timestamp tables, waveform peaks, decoded frames) is deliberately held
/// outside the document. Snapshotting is therefore nearly free, and unlike a hand-written
/// inverse for ripple delete it cannot be subtly wrong.
///
/// Only document state is undoable. Playhead, in/out marks, zoom, and selection are not:
/// having Ctrl+Z walk the playhead backwards is a well-known irritant in other editors.
///
/// Owned by the UI thread. Reader threads are handed a clone of [`EditorDocument::current`],
/// which is an immutable object, so they never need a lock and can never observe a
/// half-applied edit.
pub struct EditorDocument {
    history: Vec<HistoryEntry>,
    current: Arc<Project>,
    index: usize,
    open_gesture_id: Option<String>,
    changed: Vec<ChangeListener>,
}

type ChangeListener = Box<dyn FnMut(&Arc<Project>)>;

impl EditorDocument {
    pub const MAX_HISTORY: usize = 200;

    pub fn new(initial: Arc<Project>) -> Self {
        Self::with_label(initial, "New project")
    }

    pub fn with_label(initial: Arc<Project>, label: &str) -> Self {
        Self {
            history: vec![HistoryEntry {
                project: initial.clone(),
                label: label.to_owned(),
            }],
            current: initial,
            index: 0,
            open_gesture_id: None,
            changed: Vec::new(),
        }
    }

    /// The live document.
    pub fn current(&self) -> &Arc<Project> {
        &self.current
    }

    pub fn can_undo(&self) -> bool {
        self.index > 0
    }

    pub fn can_redo(&self) -> bool {
        self.index + 1 < self.history.len()
    }

    /// Label of the edit that Ctrl+Z would reverse.
    pub fn undo_label(&self) -> Option<&str> {
        self.can_undo()
            .then(|| self.history[self.index].label.as_str())
    }

    pub fn redo_label(&self) -> Option<&str> {
        self.can_redo()
            .then(|| self.history[self.index + 1].label.as_str())
    }

    /// Registers a listener called after the current project changes, on the calling thread.
    pub fn on_changed(&mut self, listener: impl FnMut(&Arc<Project>) + 'static) {
        self.changed.push(Box::new(listener));
    }

    /// Applies an edit and pushes the result onto the history. An edit that hands back the
    /// document it was given changed nothing, and leaves no step behind.
    ///
    /// `label` is the human-readable description shown in the "Undo: …" toast. Most of what
    /// "reliable undo" feels like to a user is being told what it just reversed.
    ///
    /// When `gesture_id` is supplied, consecutive applies sharing an id replace the top of
    /// the stack instead of pushing. Used so dragging an overlay rect leaves one undo step,
    /// not one per mouse-move.
    pub fn apply(
        &mut self,
        label: &str,
        edit: impl FnOnce(&Arc<Project>) -> Arc<Project>,
        gesture_id: Option<&str>,
    ) {
        let next = edit(&self.current);
        if Arc::ptr_eq(&next, &self.current) {
            return;
        }

        if cfg!(debug_assertions) {
            project_invariants::check(&next);
        }

        let coalescing =
            gesture_id.is_some() && gesture_id == self.open_gesture_id.as_deref() && self.index > 0;

        let entry = HistoryEntry {
            project: next.clone(),
            label: label.to_owned(),
        };

        if coalescing {
            self.history[self.index] = entry;
        } else {
            // A new edit discards any redo tail.
            self.history.truncate(self.index + 1);
            self.history.push(entry);
            self.index = self.history.len() - 1;

            if self.history.len() > Self::MAX_HISTORY {
                let excess = self.history.len() - Self::MAX_HISTORY;
                self.history.drain(..excess);
                self.index -= excess;
            }
        }

        self.open_gesture_id = gesture_id.map(str::to_owned);
        self.publish(next);
    }

    /// Ends a coalescing gesture so the next edit starts a fresh undo step.
    pub fn end_gesture(&mut self) {
        self.open_gesture_id = None;
    }

    pub fn undo(&mut self) -> bool {
        if !self.can_undo() {
            return false;
        }
        self.open_gesture_id = None;
        self.index -= 1;
        self.publish(self.history[self.index].project.clone());
        true
    }

    pub fn redo(&mut self) -> bool {
        if !self.can_redo() {
            return false;
        }
        self.open_gesture_id = None;
        self.index += 1;
        self.publish(self.history[self.index].project.clone());
        true
    }

    /// Replaces the document wholesale, keeping it undoable.
    ///
    /// Restoring an autosaved session goes through here, so Ctrl+Z discards the restore
    /// and leaves the user with a fresh timeline — which is why reopening a video needs no
    /// modal "restore or start over?" prompt on the fast path.
    pub fn replace(&mut self, label: &str, project: Arc<Project>) {
        self.apply(label, |_| project, None);
    }

    /// The history for autosave, oldest first, with the current index.
    pub fn snapshot(&self) -> (&[HistoryEntry], usize) {
        (&self.history, self.index)
    }

    fn publish(&mut self, project: Arc<Project>) {
        self.current = project;
        for listener in &mut self.changed {
            listener(&self.current);
        }
    }
}
