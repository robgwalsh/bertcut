//! Asks for a file in BertBrowser, when it is installed; in the Windows dialog otherwise.
//!
//! The conversation: this makes a pipe, starts BertBrowser with `--pick` and the pipe's name,
//! and BertBrowser — the copy already running, if there is one — opens a tab with the question
//! across the top and connects. One line comes back, the path chosen, or the pipe closes with
//! nothing on it, which is backing out. Nothing but that path crosses, and BertBrowser writes
//! nothing: a save is answered with where, and the writing happens here.
//!
//! **Every way it can go wrong ends at the Windows dialog or at "nothing chosen", never at a
//! dead window.** BertBrowser not installed, too old, failing to start, or not connecting
//! within [`CONNECT_TIMEOUT`] all fall back to the dialog. Once it has connected there is no
//! timeout — choosing a file takes as long as it takes — so the window stays live and offers
//! a Cancel of its own, which hangs up; BertBrowser notices and takes its banner down.
//!
//! Looked for on every question rather than once at startup, so installing or removing
//! BertBrowser takes effect without restarting the editor. It is one file probe.

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use bc_app::{FilePicker, PickAnswer};
use bc_core::picking::{PickKind, PickRequest, bert_browser};
use bc_core::session::launch_args::{LaunchArgs, is_acceptable_path};
use bc_ui::shell::PickNotice;
use bc_ui::window::Remote;
use windows::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_SZ, RegGetValueW};
use windows::Win32::UI::WindowsAndMessaging::{
    IDYES, MB_DEFBUTTON2, MB_ICONWARNING, MB_YESNO, MessageBoxW,
};
use windows::core::HSTRING;

use crate::dialog_picker;
use crate::pipe::PipeServer;

/// How long BertBrowser has to take the request. A copy already running answers in
/// milliseconds; this is for one that has to start from cold.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(8);

/// Room for the longest acceptable path in UTF-8, and no more.
const MAX_LINE_BYTES: usize = LaunchArgs::MAX_PATH_LENGTH * 4;

pub struct BertBrowserPicker {
    owner: Remote,
    notice: Arc<PickNotice>,
}

impl BertBrowserPicker {
    pub fn new(owner: Remote, notice: Arc<PickNotice>) -> Self {
        Self { owner, notice }
    }
}

impl FilePicker for BertBrowserPicker {
    fn pick(&mut self, request: PickRequest, answer: PickAnswer) {
        let (owner, notice) = (self.owner.clone(), Arc::clone(&self.notice));

        std::thread::spawn(move || answer(ask(&owner, &notice, &request)));
    }
}

fn ask(owner: &Remote, notice: &Arc<PickNotice>, request: &PickRequest) -> Option<String> {
    let fallback = || dialog_picker::ask(owner.hwnd(), request);

    let Some(exe) = locate() else {
        return fallback();
    };
    let pipe_name = bert_browser::pipe_name(std::process::id(), unique());

    // Both directions, though only BertBrowser writes: reading access is what lets its end
    // notice this one hanging up.
    let Ok(server) = PipeServer::create(&pipe_name, false) else {
        return fallback();
    };

    if !start(&exe, &bert_browser::build_args(request, &pipe_name)) {
        return fallback();
    }

    let cancel = server.canceller();
    let hang_up = cancel.clone();

    notice.show(move || hang_up.cancel());
    owner.post(|_, _| {});

    let hide = || {
        notice.hide();
        owner.post(|_, _| {});
    };

    // It gets a while to take the request, and then as long as the user likes to answer it.
    let connected = Arc::new(AtomicBool::new(false));
    let timed_out = Arc::new(AtomicBool::new(false));

    {
        let (connected, timed_out, cancel) = (
            Arc::clone(&connected),
            Arc::clone(&timed_out),
            cancel.clone(),
        );

        std::thread::spawn(move || {
            std::thread::sleep(CONNECT_TIMEOUT);

            if !connected.load(Ordering::SeqCst) && !cancel.is_cancelled() {
                timed_out.store(true, Ordering::SeqCst);
                cancel.cancel();
            }
        });
    }

    let joined = server.connect();
    connected.store(true, Ordering::SeqCst);

    if joined.is_err() {
        hide();

        // It never took the request. The question still needs an answer — unless the reason
        // it never did is that the user withdrew it.
        return if timed_out.load(Ordering::SeqCst) {
            fallback()
        } else {
            None
        };
    }

    let line = server.read_line(MAX_LINE_BYTES);
    hide();

    // Cancelled here, or BertBrowser went away mid-question, or a line that was never
    // finished: either way, nothing chosen.
    let (bytes, true) = line.ok()? else {
        return None;
    };
    let answer = String::from_utf8(bytes).ok()?;

    owner.bring_forward();

    accept(
        request,
        answer.trim_end_matches('\r'),
        &|path| Path::new(path).is_file(),
        &|path| Path::new(path).is_dir(),
        &|path| confirm_replace(owner, request, path),
    )
}

/// Decides whether what came back is an answer.
///
/// It arrived from another process, so it is checked like anything else that did: a plain
/// full path or nothing. An open must name a file that is there. A save over a file that is
/// there is asked about here, because this is the app that would do the overwriting — and
/// "No" is "nothing chosen", which leaves the user one press from asking again.
pub fn accept(
    request: &PickRequest,
    answer: &str,
    file_exists: &dyn Fn(&str) -> bool,
    directory_exists: &dyn Fn(&str) -> bool,
    replace: &dyn Fn(&str) -> bool,
) -> Option<String> {
    if !is_acceptable_path(answer) {
        return None;
    }

    if request.kind == PickKind::Open {
        return file_exists(answer).then(|| answer.to_owned());
    }

    if directory_exists(answer) {
        return None;
    }

    (!file_exists(answer) || replace(answer)).then(|| answer.to_owned())
}

fn confirm_replace(owner: &Remote, request: &PickRequest, path: &str) -> bool {
    let name = Path::new(path)
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let text = format!("{name} already exists.\r\nDo you want to replace it?");

    // SAFETY: the strings outlive the call.
    let answer = unsafe {
        MessageBoxW(
            Some(owner.hwnd()),
            &HSTRING::from(text),
            &HSTRING::from(request.title.as_str()),
            MB_YESNO | MB_ICONWARNING | MB_DEFBUTTON2,
        )
    };

    answer == IDYES
}

fn start(exe: &str, args: &[String]) -> bool {
    let mut command = std::process::Command::new(exe);
    command.args(args);

    if let Some(directory) = Path::new(exe).parent() {
        command.current_dir(directory);
    }

    command.spawn().is_ok()
}

/// A number no other question from this process has used, and no other process can guess.
fn unique() -> u128 {
    use std::hash::{BuildHasher, Hasher};

    // Two independently keyed hashers: the standard library seeds each from the system's
    // random source, which is what a GUID is for here.
    let half = || {
        let mut hasher = std::collections::hash_map::RandomState::new().build_hasher();
        hasher.write_u128(
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos()),
        );
        hasher.finish()
    };

    (u128::from(half()) << 64) | u128::from(half())
}

fn registry_string(key: &str, value: &str) -> Option<String> {
    let (key, value) = (HSTRING::from(key), HSTRING::from(value));
    let mut size = 0u32;

    // SAFETY: the first call sizes the buffer the second fills, and both strings outlive them.
    unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            &key,
            &value,
            RRF_RT_REG_SZ,
            None,
            None,
            Some(&mut size),
        )
        .ok()
        .ok()?;

        let mut buffer = vec![0u16; (size as usize).div_ceil(2) + 1];
        let mut size = (buffer.len() * 2) as u32;

        RegGetValueW(
            HKEY_CURRENT_USER,
            &key,
            &value,
            RRF_RT_REG_SZ,
            None,
            Some(buffer.as_mut_ptr().cast()),
            Some(&mut size),
        )
        .ok()
        .ok()?;

        let end = buffer
            .iter()
            .position(|&unit| unit == 0)
            .unwrap_or(buffer.len());
        Some(String::from_utf16_lossy(&buffer[..end]))
    }
}

fn locate() -> Option<String> {
    bert_browser::locate(
        std::env::var(bert_browser::OVERRIDE_VARIABLE)
            .ok()
            .as_deref(),
        std::env::var("LOCALAPPDATA").ok().as_deref(),
        &|name| registry_string(bert_browser::UNINSTALL_KEY, name),
        &|path| Path::new(path).is_file(),
        registry_string(bert_browser::PICKER_KEY, bert_browser::PICKER_VALUE).as_deref(),
    )
}
