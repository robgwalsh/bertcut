//! What counts as an answer from another process, and how a filter becomes a dialog's.

use std::cell::Cell;

use bc_core::picking::{PickKind, PickRequest};
use bertcut::bert_browser_picker::accept;
use bertcut::dialog_picker::{default_extension, filter_pairs};

const VIDEO: &str = "Video files|*.mp4;*.mkv;*.mov|All files|*.*";

fn answer(
    kind: PickKind,
    path: &str,
    files: &[&str],
    directories: &[&str],
    replace: bool,
) -> (Option<String>, bool) {
    let asked = Cell::new(false);
    let request = PickRequest::new(kind, "Save as", VIDEO);

    let chosen = accept(
        &request,
        path,
        &|candidate| files.contains(&candidate),
        &|candidate| directories.contains(&candidate),
        &|_| {
            asked.set(true);
            replace
        },
    );

    (chosen, asked.get())
}

#[test]
fn an_open_must_name_a_file_that_is_there() {
    let there = r"C:\clips\a.mp4";

    assert_eq!(
        answer(PickKind::Open, there, &[there], &[], false)
            .0
            .as_deref(),
        Some(there)
    );
    assert_eq!(
        answer(PickKind::Open, r"C:\clips\gone.mp4", &[there], &[], false).0,
        None
    );
}

#[test]
fn what_arrives_is_a_plain_full_path_or_nothing() {
    let there = r"C:\clips\a.mp4";

    assert_eq!(
        answer(PickKind::Open, "a.mp4", &["a.mp4"], &[], false).0,
        None
    );
    assert_eq!(answer(PickKind::Open, "", &[""], &[], false).0, None);
    assert_eq!(answer(PickKind::Save, "--pick", &[], &[], true).0, None);
    assert_eq!(
        answer(PickKind::Open, there, &[there], &[], false)
            .0
            .as_deref(),
        Some(there)
    );
}

#[test]
fn a_save_over_a_file_that_is_there_is_asked_about_here() {
    let there = r"C:\clips\a.mp4";
    let fresh = r"C:\clips\new.mp4";

    // Nothing in the way: no question.
    assert_eq!(
        answer(PickKind::Save, fresh, &[there], &[], false),
        (Some(fresh.to_owned()), false)
    );

    // Something in the way: the answer is the user's, and No is nothing chosen.
    assert_eq!(
        answer(PickKind::Save, there, &[there], &[], true),
        (Some(there.to_owned()), true)
    );
    assert_eq!(
        answer(PickKind::Save, there, &[there], &[], false),
        (None, true)
    );

    // A folder is not somewhere a file can be written.
    assert_eq!(
        answer(PickKind::Save, r"C:\clips", &[], &[r"C:\clips"], true),
        (None, false)
    );
}

#[test]
fn a_filter_is_pairs_and_a_save_takes_the_first_extension() {
    assert_eq!(
        filter_pairs(VIDEO),
        [
            ("Video files".to_owned(), "*.mp4;*.mkv;*.mov".to_owned()),
            ("All files".to_owned(), "*.*".to_owned())
        ]
    );

    assert_eq!(
        default_extension("MP4 video|*.mp4|Animated GIF|*.gif").as_deref(),
        Some("mp4")
    );
    assert_eq!(default_extension("PNG image|*.png").as_deref(), Some("png"));
    assert_eq!(default_extension("All files|*.*"), None);
    assert_eq!(default_extension(""), None);
}
