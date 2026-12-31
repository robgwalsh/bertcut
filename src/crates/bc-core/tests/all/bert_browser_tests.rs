//! Finding BertBrowser and asking it for a file.
//!
//! Both halves are a contract with another program. Where it is installed and which version
//! first understands the question decide whether it is asked at all; the arguments decide
//! whether it accepts — it refuses the whole request over one field it does not like.

use bc_core::picking::bert_browser::{build_args, locate, pipe_name, understands_picking};
use bc_core::picking::{PickKind, PickRequest};

const LOCAL: &str = r"C:\Users\u\AppData\Local";
const DEFAULT: &str = r"C:\Users\u\AppData\Local\BertBrowser\current\BertBrowser.exe";

fn registry(
    version: Option<&'static str>,
    location: Option<&'static str>,
) -> impl Fn(&str) -> Option<String> {
    move |name| match name {
        "DisplayVersion" => version.map(str::to_owned),
        "InstallLocation" => location.map(str::to_owned),
        _ => None,
    }
}

fn only(present: &'static [&'static str]) -> impl Fn(&str) -> bool {
    move |path| present.iter().any(|p| p.eq_ignore_ascii_case(path))
}

fn request(
    kind: PickKind,
    title: &str,
    filter: &str,
    start: Option<&str>,
    name: Option<&str>,
) -> PickRequest {
    PickRequest {
        start_directory: start.map(str::to_owned),
        default_name: name.map(str::to_owned),
        ..PickRequest::new(kind, title, filter)
    }
}

#[test]
fn a_new_enough_copy_in_the_default_place_is_found() {
    assert_eq!(
        Some(DEFAULT.to_owned()),
        locate(
            None,
            Some(LOCAL),
            &registry(Some("2.1.0"), None),
            &only(&[DEFAULT]),
            None
        )
    );
}

/// An older copy opens an ordinary window for a question it does not understand and never
/// answers, so it is as good as absent.
#[test]
fn a_copy_too_old_to_be_asked_is_not_found() {
    for version in [
        Some("2.0.1"),
        Some("2.0.0"),
        Some("1.9.9"),
        Some(""),
        None,
        Some("not a version"),
    ] {
        assert_eq!(
            None,
            locate(
                None,
                Some(LOCAL),
                &registry(version, None),
                &only(&[DEFAULT]),
                None
            ),
            "{version:?}"
        );
    }
}

#[test]
fn a_pre_release_counts_as_the_release_it_leads_to() {
    for (version, understands) in [
        ("2.0.2", true),
        ("2.0.2-unstable.7", true),
        ("v2.1.0", true),
        ("3.0.0+build5", true),
        ("2.0.1-unstable.99", false),
        ("2.0.1", false),
    ] {
        assert_eq!(understands, understands_picking(Some(version)), "{version}");
    }
}

/// `winget install --location` puts it elsewhere, and only the installer's record says where.
#[test]
fn a_relocated_copy_is_found_through_its_install_location() {
    const MOVED: &str = r"D:\Apps\BertBrowser\current\BertBrowser.exe";

    assert_eq!(
        Some(MOVED.to_owned()),
        locate(
            None,
            Some(LOCAL),
            &registry(Some("2.1.0"), Some(r"D:\Apps\BertBrowser")),
            &only(&[MOVED]),
            None
        )
    );
}

/// The stub beside `current` applies updates and drops what it was asked.
#[test]
fn the_stub_beside_current_is_never_the_answer() {
    assert_eq!(
        None,
        locate(
            None,
            Some(LOCAL),
            &registry(Some("2.1.0"), None),
            &only(&[r"C:\Users\u\AppData\Local\BertBrowser\BertBrowser.exe"]),
            None
        )
    );
}

/// A copy built from source is installed nowhere, so it is named outright and not asked its
/// version.
#[test]
fn an_explicit_path_wins_and_skips_the_version() {
    const BUILT: &str = r"C:\Source\bertbrowser\out\release\app\BertBrowser.exe";

    assert_eq!(
        Some(BUILT.to_owned()),
        locate(
            Some(BUILT),
            Some(LOCAL),
            &registry(None, None),
            &only(&[BUILT, DEFAULT]),
            None
        )
    );
    assert_eq!(
        None,
        locate(
            Some(BUILT),
            Some(LOCAL),
            &registry(Some("2.1.0"), None),
            &only(&[DEFAULT]),
            None
        )
    );
    assert_eq!(
        None,
        locate(
            Some(r"relative\BertBrowser.exe"),
            Some(LOCAL),
            &registry(Some("2.1.0"), None),
            &|_| true,
            None
        )
    );
}

/// A BertBrowser that takes `--pick` says where it is each time it starts, which is how a
/// copy that is installed nowhere is found with nothing set up.
#[test]
fn the_copy_that_registered_itself_is_asked_with_no_version_and_before_an_installed_one() {
    const BUILT: &str = r"C:\Source\bertbrowser\out\release\app\BertBrowser.exe";

    assert_eq!(
        Some(BUILT.to_owned()),
        locate(
            None,
            Some(LOCAL),
            &registry(None, None),
            &only(&[BUILT]),
            Some(BUILT)
        )
    );
    assert_eq!(
        Some(BUILT.to_owned()),
        locate(
            None,
            Some(LOCAL),
            &registry(Some("2.1.0"), None),
            &only(&[BUILT, DEFAULT]),
            Some(&format!("\"{BUILT}\""))
        )
    );
}

/// A build directory is deleted without the registry hearing of it.
#[test]
fn a_registered_copy_that_is_gone_or_not_a_full_path_is_passed_over() {
    const GONE: &str = r"C:\Source\bertbrowser\out\release\app\BertBrowser.exe";

    assert_eq!(
        Some(DEFAULT.to_owned()),
        locate(
            None,
            Some(LOCAL),
            &registry(Some("2.1.0"), None),
            &only(&[DEFAULT]),
            Some(GONE)
        )
    );
    assert_eq!(
        None,
        locate(
            None,
            Some(LOCAL),
            &registry(None, None),
            &only(&[DEFAULT]),
            Some(GONE)
        )
    );
    assert_eq!(
        None,
        locate(
            None,
            Some(LOCAL),
            &registry(None, None),
            &|_| true,
            Some(r"relative\BertBrowser.exe")
        )
    );
}

#[test]
fn nothing_installed_is_null() {
    assert_eq!(
        None,
        locate(
            None,
            Some(LOCAL),
            &registry(Some("2.1.0"), None),
            &only(&[]),
            None
        )
    );
    assert_eq!(
        None,
        locate(None, None, &registry(Some("2.1.0"), None), &|_| false, None)
    );
}

#[test]
fn an_open_asks_with_its_title_filter_and_start() {
    let args = build_args(
        &request(
            PickKind::Open,
            "Add a video",
            "Video files|*.mp4;*.mkv|All files|*.*",
            Some(r"C:\my clips\"),
            None,
        ),
        "bertcut-pick-1-abcd",
    );

    assert_eq!(
        vec![
            "--pick",
            "open",
            "--reply-pipe",
            "bertcut-pick-1-abcd",
            "--pick-title",
            "BertCut \u{2014} Add a video",
            "--pick-filter",
            "*.mp4;*.mkv",
            r"C:\my clips",
        ],
        args
    );
}

#[test]
fn a_save_offers_its_name() {
    let args = build_args(
        &request(
            PickKind::Save,
            "Save as",
            "MP4 video|*.mp4|Animated GIF|*.gif",
            Some(r"C:\clips"),
            Some("clip-edit.mp4"),
        ),
        "p1",
    );

    assert_eq!(
        vec![
            "--pick",
            "save",
            "--reply-pipe",
            "p1",
            "--pick-title",
            "BertCut \u{2014} Save as",
            "--pick-filter",
            "*.mp4;*.gif",
            "--pick-name",
            "clip-edit.mp4",
            r"C:\clips",
        ],
        args
    );
}

/// BertBrowser refuses a request over one bad field, so a doubtful one is left out: a
/// picker with no name on offer is better than no picker.
#[test]
fn a_field_that_would_be_refused_is_left_out() {
    let args = build_args(
        &request(
            PickKind::Save,
            "Save\tas\n",
            "All files|*.*",
            Some(r"relative\start"),
            Some(r"..\evil.mp4"),
        ),
        "p1",
    );

    assert_eq!(
        vec![
            "--pick",
            "save",
            "--reply-pipe",
            "p1",
            "--pick-title",
            "BertCut \u{2014} Saveas"
        ],
        args
    );
}

#[test]
fn the_pipe_name_is_one_bert_browser_accepts() {
    let name = pipe_name(123456, 0x0123456789abcdef0123456789abcdef);

    assert!(name.starts_with("bertcut-pick-123456-"), "{name}");
    assert!(name.len() <= 64);
    assert!(
        name.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-')),
        "{name}"
    );
}
