//! Which feed a copy follows, decided from versions alone.

use bertcut::updates::{Feed, feed_for, ready_message};

#[test]
fn a_release_refuses_pre_releases_and_an_unstable_build_needs_them() {
    assert_eq!(
        feed_for("1.4.2", "1.4.2", None),
        Feed::GitHub { prerelease: false }
    );
    assert_eq!(
        feed_for("1.4.3-unstable.42", "1.4.3-unstable.42", None),
        Feed::GitHub { prerelease: true }
    );
}

#[test]
fn a_local_install_is_never_replaced_from_github() {
    // Asked of the installed version: a publish with no version stamped is still a local
    // install, and taking the last release would replace it.
    assert_eq!(
        feed_for("1.4.3-local.20261111093000", "0.0.0-dev", None),
        Feed::None
    );
}

#[test]
fn an_override_wins_even_over_a_local_install() {
    assert_eq!(
        feed_for("1.4.3-local.1", "0.0.0-dev", Some(r" C:\Releases ")),
        Feed::Override(r"C:\Releases".to_owned())
    );
    assert_eq!(
        feed_for("1.4.2", "1.4.2", Some("  ")),
        Feed::GitHub { prerelease: false }
    );
}

#[test]
fn the_ready_message_names_the_version_and_the_restart() {
    let message = ready_message("2.1.0");

    assert!(message.starts_with("BertCut 2.1.0 has been downloaded"));
    assert!(message.ends_with("Restart now to update immediately?"));
}
