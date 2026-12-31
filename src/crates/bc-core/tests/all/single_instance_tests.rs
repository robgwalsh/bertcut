//! What a launch asks for, and what one copy of the app will accept from another.
//!
//! The hand-off pipe is reachable by anything running as the user, and what arrives on it
//! goes to a decoder. These hold the line that was written for that.

use bc_core::picking::pick_filter_patterns;
use bc_core::session::launch_args::is_acceptable_path;
use bc_core::session::{LaunchArgs, single_instance_names as names};

fn no_args() -> [&'static str; 0] {
    []
}

#[test]
fn no_arguments_ask_for_nothing() {
    assert_eq!(None, LaunchArgs::parse(&no_args(), r"C:\work").path);
    assert_eq!(None, LaunchArgs::parse(&[""], r"C:\work").path);
}

/// The copy that receives the request has its own working directory, so a relative path
/// has to be settled by the copy that was given it.
#[test]
fn a_relative_path_is_resolved_where_it_was_typed() {
    assert_eq!(
        Some(r"C:\work\clips\a.mp4".to_owned()),
        LaunchArgs::parse(&[r"clips\a.mp4"], r"C:\work").path
    );
    assert_eq!(
        Some(r"D:\b.mp4".to_owned()),
        LaunchArgs::parse(&[r"D:\b.mp4"], r"C:\work").path
    );
}

#[test]
fn only_the_first_argument_is_read() {
    assert_eq!(
        Some(r"C:\a.mp4".to_owned()),
        LaunchArgs::parse(&[r"C:\a.mp4", r"C:\b.mp4"], r"C:\work").path
    );
}

#[test]
fn only_a_plain_full_path_is_accepted() {
    for (path, accepted) in [
        (r"C:\clips\a.mp4", true),
        (r"\\server\share\a.mp4", true),
        (r"clips\a.mp4", false),
        (r"\\.\pipe\something", false),
        (r"\\?\C:\clips\a.mp4", false),
        (r"\\.\PhysicalDrive0", false),
        (r"C:\clips\*.mp4", false),
        ("C:\\clips\\a\tb.mp4", false),
        ("C:\\clips\\a.mp4\nC:\\other.mp4", false),
        ("", false),
    ] {
        assert_eq!(accepted, is_acceptable_path(path), "{path:?}");
    }
}

#[test]
fn a_path_too_long_to_be_one_is_refused() {
    let path = format!(r"C:\{}", "a".repeat(LaunchArgs::MAX_PATH_LENGTH));
    assert!(!is_acceptable_path(&path));
}

#[test]
fn a_request_survives_the_wire() {
    let line = names::format(&LaunchArgs {
        path: Some(r"C:\clips\a b.mp4".to_owned()),
    });

    assert_eq!(
        Some(Some(r"C:\clips\a b.mp4".to_owned())),
        names::try_parse(Some(&line))
    );
}

/// Launching the app a second time with no file still asks to see it.
#[test]
fn an_empty_line_means_come_forward() {
    assert_eq!(
        Some(None),
        names::try_parse(Some(&names::format(&LaunchArgs::NONE)))
    );
}

#[test]
fn a_line_this_app_would_not_have_written_does_nothing() {
    for line in [None, Some("clips\\a.mp4\n"), Some("\\\\.\\pipe\\x\n")] {
        assert_eq!(None, names::try_parse(line), "{line:?}");
    }
}

/// The names follow the state root, so a run on a scratch root cannot reach the user's
/// own editor — and one root is one name however it was spelled.
#[test]
fn the_names_follow_the_state_root() {
    assert_eq!(
        names::pipe(r"C:\Users\x\.bertcut"),
        names::pipe(r"c:\users\X\.bertcut\")
    );
    assert_ne!(
        names::pipe(r"C:\Users\x\.bertcut"),
        names::pipe(r"C:\Temp\scratch")
    );
    assert_ne!(
        names::mutex(r"C:\Users\x\.bertcut"),
        names::mutex(r"C:\Temp\scratch")
    );

    assert!(names::mutex(r"C:\Temp\scratch").starts_with(r"Local\BertCut."));
    assert!(!names::pipe(r"C:\Temp\scratch").contains('\\'));
}

#[test]
fn a_filter_gives_up_its_wildcards() {
    assert_eq!(
        vec!["*.mp4", "*.mkv"],
        pick_filter_patterns("Video files|*.mp4;*.mkv|All files|*.*")
    );

    assert_eq!(
        vec!["*.mp4", "*.gif"],
        pick_filter_patterns("MP4 video|*.mp4|Animated GIF|*.gif")
    );

    assert!(pick_filter_patterns("All files|*.*").is_empty());
}
