#![windows_subsystem = "windows"]

//! BertCut: cut, crop, overlay.

use std::path::Path;
use std::sync::Arc;

use bc_app::{Editor, StatePaths};
use bc_core::session::launch_args::LaunchArgs;
use bc_core::session::{app_paths, key_binding_store};
use bc_media::audio::{AudioPeaksCache, DEFAULT_BUDGET_BYTES, WasapiAudioOutput};
use bc_media::{CapabilityCache, FfmpegRuntime};
use bc_ui::shell::Shell;
use bc_ui::window::AppWindow;
use bertcut::bert_browser_picker::BertBrowserPicker;
use bertcut::single_instance::{self, SingleInstance};
use bertcut::updates;
use windows::Win32::UI::WindowsAndMessaging::{MB_ICONERROR, MB_OK, MessageBoxW};
use windows::core::{HSTRING, w};

/// The icon's resource id, as `app.rc` numbers it.
const ICON: u16 = 1;

fn main() {
    // Before anything else: this handles the installer's install, update and uninstall
    // hooks, which re-launch this exe and expect the process to exit again immediately.
    updates::run_installer_hooks();

    // After the hooks, which must never wait on another copy, and before any window: a
    // launch that is only handing its file to the editor already open should cost a pipe
    // write, not a window.
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let directory = std::env::current_dir().unwrap_or_default();
    let launch = LaunchArgs::parse(&arguments, &directory.to_string_lossy());
    let root = app_paths::root();

    // `None` is a copy starting beside one that would not answer — which then takes no
    // requests, because the other one still owns the pipe.
    let instance = SingleInstance::try_claim(&root);

    if instance.is_none() && single_instance::hand_off(&root, &launch) {
        return;
    }

    std::process::exit(run(launch, instance.as_ref()));
}

fn run(launch: LaunchArgs, instance: Option<&SingleInstance>) -> i32 {
    // Before anything reads a session. State used to live in %LOCALAPPDATA%\BertCut, which
    // is now the install directory and emptied by every update.
    app_paths::migrate_legacy_data();
    bc_ui::d2d::ensure_com();

    let cache = app_paths::cache();

    // Points the in-process decoder at the same build the export path shells out to, so the
    // preview and the exported file cannot disagree at the codec level.
    let runtime = FfmpegRuntime::locate(None, &CapabilityCache::in_directory(&cache))
        .map_err(|error| error.to_string())
        .and_then(|runtime| {
            bc_media::decode::ensure_loaded(runtime.directory())
                .map_err(|error| error.to_string())?;
            Ok(runtime)
        });

    let runtime = match runtime {
        Ok(runtime) => Arc::new(runtime),
        Err(message) => {
            let text = format!(
                "{message}\r\n\r\nRunning from a source tree? Run tools/fetch-ffmpeg.ps1 from the \
                 repository root.\r\nInstalled BertCut? This copy is incomplete — reinstall it from \
                 https://github.com/robgwalsh/bertcut/releases/latest."
            );

            // SAFETY: the strings outlive the call.
            unsafe {
                MessageBoxW(
                    None,
                    &HSTRING::from(text),
                    w!("BertCut — FFmpeg not found"),
                    MB_OK | MB_ICONERROR,
                )
            };
            return 1;
        }
    };

    // Neither of these blocks a user action, and both are bounded. The purge reclaims what
    // earlier versions left behind; the trim is what keeps the envelope cache from growing
    // without end, since nothing else ever deletes one.
    std::thread::spawn(move || {
        bc_media::purge_thumbnails(&cache);
        AudioPeaksCache::in_directory(&cache).trim(DEFAULT_BUDGET_BYTES);
    });

    // Which build this is, and with it which channel — "BertCut 1.2.3" against
    // "BertCut 1.2.4-unstable.42".
    let Ok(window) = AppWindow::create(&format!("BertCut {}", updates::VERSION), Some(ICON)) else {
        return 1;
    };
    let remote = window.remote();

    let mut editor = Editor::new(
        runtime,
        StatePaths::under(&app_paths::root()),
        window.queue(),
        Box::new(|| Box::new(WasapiAudioOutput::new())),
    );
    let shell = Shell::new(key_binding_store::load(), Some(app_paths::controls()));

    // BertBrowser when it is installed, the Windows dialog when it is not — decided again at
    // every question, so neither app has to be restarted for the other.
    editor.set_picker(Box::new(BertBrowserPicker::new(
        remote.clone(),
        shell.pick_notice(),
    )));

    if window.attach(editor, shell).is_err() {
        return 1;
    }

    window.show();

    // Opening straight into a file passed on the command line makes "right-click a
    // recording, open with BertCut" a one-step workflow.
    if let Some(path) = launch.path.filter(|path| Path::new(path).is_file()) {
        window.with(|editor, _| editor.open(&path));
    }

    // From here a second launch reaches this window instead of becoming one of its own. The
    // file is opened exactly as Ctrl+O would open it, so it is one behaviour to learn; coming
    // forward happens even with no file, because launching the app twice is asking to see it.
    if let Some(instance) = instance {
        let remote = remote.clone();

        instance.listen(move |handed| {
            remote.bring_forward();

            if let Some(path) = handed.filter(|path| Path::new(path).is_file()) {
                remote.post(move |editor, _| editor.open(&path));
            }
        });
    }

    // Last, and on a background thread: the window is already up, and a copy that was never
    // installed returns from this immediately.
    std::thread::spawn(move || updates::check_and_stage(&remote));

    window.run()
}
