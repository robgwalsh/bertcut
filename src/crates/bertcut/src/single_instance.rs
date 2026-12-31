//! One editor per state root: the first copy listens, a later one hands over and leaves.
//!
//! Two copies on one state directory write over each other's sessions, and "open with
//! BertCut" from a file browser used to start a new one every time. Now the second launch
//! sends its path to the first and exits, and the window already open comes forward with the
//! file.
//!
//! **A hand-off that fails starts a second copy anyway.** If the running copy does not answer
//! within [`HAND_OFF_TIMEOUT`] it is hung or on its way out, and the person who just opened a
//! video is owed an editor more than the rule is owed its tidiness.

use std::path::Path;
use std::time::Duration;

use bc_core::session::launch_args::LaunchArgs;
use bc_core::session::single_instance_names as names;
use windows::Win32::Foundation::{CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HANDLE};
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::WindowsAndMessaging::{ASFW_ANY, AllowSetForegroundWindow};
use windows::core::HSTRING;

use crate::pipe::{self, PipeServer};

/// How long a second launch waits for the first to take its request.
const HAND_OFF_TIMEOUT: Duration = Duration::from_secs(3);

/// Room for the longest acceptable path in UTF-8, and no more.
const MAX_LINE_BYTES: usize = LaunchArgs::MAX_PATH_LENGTH * 4;

/// This copy's claim on the state root, held for as long as the value is.
pub struct SingleInstance {
    mutex: HANDLE,
    pipe: String,
}

impl SingleInstance {
    /// Becomes the running copy, if nothing else is. `None` when another copy already owns
    /// this state root.
    pub fn try_claim(state_root: &Path) -> Option<SingleInstance> {
        let root = state_root.to_string_lossy();

        // SAFETY: the name outlives the call, and the last error is read straight after it.
        let (mutex, existed) = unsafe {
            let mutex = CreateMutexW(None, false, &HSTRING::from(names::mutex(&root))).ok()?;
            (mutex, GetLastError() == ERROR_ALREADY_EXISTS)
        };

        if existed {
            // SAFETY: a handle this call opened and nothing else holds.
            let _ = unsafe { CloseHandle(mutex) };
            return None;
        }

        Some(SingleInstance {
            mutex,
            pipe: names::pipe(&root),
        })
    }

    /// Starts taking requests from later launches. `on_request` is called on a thread of its
    /// own with the path to open, or `None` for "just come forward".
    pub fn listen(&self, on_request: impl Fn(Option<String>) + Send + 'static) {
        let pipe = self.pipe.clone();

        std::thread::spawn(move || {
            loop {
                let request = PipeServer::create(&pipe, true).and_then(|server| {
                    server.connect()?;
                    server.read_line(MAX_LINE_BYTES)
                });

                match request {
                    // More than a path could ever be is not a request.
                    Ok((bytes, _)) if bytes.len() <= MAX_LINE_BYTES => {
                        let line = String::from_utf8_lossy(&bytes);

                        if let Some(path) = names::try_parse(Some(line.as_ref())) {
                            on_request(path);
                        }
                    }
                    Ok(_) => {}

                    // One bad client must not end the listening. The pause is what keeps a
                    // pipe that cannot be created from becoming a spin.
                    Err(_) => std::thread::sleep(Duration::from_millis(500)),
                }
            }
        });
    }
}

impl Drop for SingleInstance {
    fn drop(&mut self) {
        // SAFETY: the handle is this value's alone.
        let _ = unsafe { CloseHandle(self.mutex) };
    }
}

/// Gives this launch's request to the copy already running. False when nothing took it, and
/// this copy should start after all.
pub fn hand_off(state_root: &Path, args: &LaunchArgs) -> bool {
    let pipe = names::pipe(&state_root.to_string_lossy());

    pipe::send_line(&pipe, &names::format(args), HAND_OFF_TIMEOUT, || {
        // This process was started by a click, so it holds the right to choose the foreground
        // window and the running copy does not. Passing it on is what lets the editor come
        // forward instead of flashing in the taskbar.
        // SAFETY: no pointers.
        let _ = unsafe { AllowSetForegroundWindow(ASFW_ANY) };
    })
    .is_ok()
}
