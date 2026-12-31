//! Keeps an installed copy current from the GitHub Releases feed its own channel publishes to.
//!
//! Runs once at startup, on a background thread, and swallows every failure — a broken check
//! must never take the editor down mid-edit, and the next launch retries. This is the app's
//! only network access.

use bc_core::updates;
use bc_ui::window::Remote;
use velopack::sources::{AutoSource, GithubSource, NoneSource};
use velopack::{UpdateCheck, UpdateManager, VelopackApp};
use windows::Win32::UI::WindowsAndMessaging::{IDYES, MB_ICONINFORMATION, MB_YESNO, MessageBoxW};
use windows::core::{HSTRING, w};

const REPO_URL: &str = "https://github.com/robgwalsh/bertcut";

/// Points the check at a local `Releases` directory (or any static file host), for end-to-end
/// update testing without touching GitHub.
pub const URL_OVERRIDE_VARIABLE: &str = "BERTCUT_UPDATE_URL";

/// The version this build reports, for the title bar: the string CI handed `vpk pack`, so
/// what the title says and what the installed release is called cannot drift apart.
pub const VERSION: &str = env!("BERTCUT_VERSION");

/// Handles the installer's hooks, which re-launch this exe and expect the process to exit
/// again immediately. **Must run before anything else**: anything above it runs during an
/// install, and it must never wait on another copy.
pub fn run_installer_hooks() {
    VelopackApp::build().run();
}

/// The sentence the user is told once an update is waiting.
pub fn ready_message(version: &str) -> String {
    format!(
        "BertCut {version} has been downloaded and will be installed when you close the app.\r\n\r\n\
         Restart now to update immediately?"
    )
}

/// Which feed an installed copy follows, decided from the version it was installed as.
#[derive(Debug, PartialEq, Eq)]
pub enum Feed {
    /// Nothing to check: a checkout's own build, installed by `install.ps1 -Local`. Asked of
    /// the *installed* version: later local installs only copy files in, so a publish with no
    /// version stamped is still a local install, and taking the last release would replace it.
    None,
    Override(String),

    /// Which GitHub releases to look at; Velopack then picks this build's own channel out of
    /// them. Both arms matter. An unstable build ships as a pre-release, so refusing
    /// pre-releases would leave it unable to ever see its own feed; a release must keep
    /// refusing them, or the newest thing on offer is the unstable pre-release, which carries
    /// no feed for its channel.
    GitHub {
        prerelease: bool,
    },
}

pub fn feed_for(installed_version: &str, this_build: &str, override_url: Option<&str>) -> Feed {
    if let Some(url) = override_url.map(str::trim).filter(|url| !url.is_empty()) {
        return Feed::Override(url.to_owned());
    }

    if updates::is_local(Some(installed_version)) {
        return Feed::None;
    }

    Feed::GitHub {
        prerelease: updates::is_unstable(Some(this_build)),
    }
}

/// Check for a newer release, download it, and stage it to apply on exit.
pub fn check_and_stage(owner: &Remote) {
    // A build run from the tree is not installed by anything; updating is meaningless there.
    let Ok(installed) = UpdateManager::new(NoneSource {}, None, None) else {
        return;
    };
    let installed = installed.get_current_version_as_string();

    let manager = match feed_for(
        &installed,
        VERSION,
        std::env::var(URL_OVERRIDE_VARIABLE).ok().as_deref(),
    ) {
        Feed::None => return,
        Feed::Override(url) => UpdateManager::new(AutoSource::new(&url), None, None),
        Feed::GitHub { prerelease } => {
            UpdateManager::new(GithubSource::new(REPO_URL, None, prerelease), None, None)
        }
    };

    // Never let a failed update check take down the app; next launch retries.
    let Ok(manager) = manager else { return };
    let Ok(UpdateCheck::UpdateAvailable(update)) = manager.check_for_updates() else {
        return;
    };
    let update = *update;

    if manager.download_updates(&update, None).is_err() {
        return;
    }

    // Updates are mandatory: stage the update to apply when the process exits, whether or
    // not the user restarts now. An editor is a long session, and the prompt below can sit
    // unanswered behind a full-screen preview for an hour.
    if manager
        .wait_exit_then_apply_updates(&update, true, false, Vec::<String>::new())
        .is_err()
    {
        return;
    }

    let text = ready_message(&update.TargetFullRelease.Version);

    // SAFETY: the strings outlive the call.
    let answer = unsafe {
        MessageBoxW(
            Some(owner.hwnd()),
            &HSTRING::from(text),
            w!("Update ready"),
            MB_YESNO | MB_ICONINFORMATION,
        )
    };

    if answer == IDYES {
        let _ = manager.apply_updates_and_restart(&update);
    }
}
