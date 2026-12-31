//! How a run is asked for.

use std::path::Path;

use bc_harness::options::{HarnessOptions, Parsed, exit, parse};
use bc_harness::runner::zoom_text;

fn args(text: &[&str]) -> Vec<String> {
    text.iter().map(|part| (*part).to_owned()).collect()
}

fn run(text: &[&str]) -> Box<HarnessOptions> {
    match parse(
        &args(text),
        "20260101-120000",
        Path::new(r"C:\temp"),
        || "from stdin\n".to_owned(),
    ) {
        Parsed::Run(options) => options,
        Parsed::Exit { message, .. } => panic!("{message}"),
    }
}

fn refused(text: &[&str]) -> (String, i32) {
    match parse(&args(text), "s", Path::new(r"C:\temp"), String::new) {
        Parsed::Exit { message, code } => (message, code),
        Parsed::Run(_) => panic!("expected to be refused"),
    }
}

#[test]
fn inline_commands_are_split_and_trimmed() {
    let options = run(&["-c", " sample c.mp4 6 ; open c.mp4;; shot check "]);

    assert_eq!(
        options.commands,
        ["sample c.mp4 6", "open c.mp4", "shot check"]
    );
    assert_eq!(options.timeout_seconds, 120);
    assert_eq!(options.busy_timeout_ms, 60_000);
    assert!(!options.audio && !options.keep_going && !options.verbose);
}

#[test]
fn a_run_gets_scratch_directories_of_its_own_unless_it_names_them() {
    let scratch = run(&["-c", "state"]);

    assert_eq!(
        scratch.output_dir,
        Path::new(r"C:\temp\bertcut-harness\20260101-120000")
    );
    assert_eq!(
        scratch.state_dir,
        Path::new(r"C:\temp\bertcut-harness\20260101-120000\state")
    );
    assert!(!scratch.keep_state);

    // Naming a state directory is asking for it to be kept: it is how a restore is tested
    // across two runs.
    let named = run(&[
        "-c",
        "state",
        "--state-dir",
        r"C:\keep\me",
        "--out",
        r"C:\shots",
    ]);

    assert_eq!(named.state_dir, Path::new(r"C:\keep\me"));
    assert_eq!(named.output_dir, Path::new(r"C:\shots"));
    assert!(named.keep_state);
    assert!(run(&["-c", "state", "--keep-state"]).keep_state);
}

#[test]
fn with_neither_a_script_nor_inline_commands_they_come_from_stdin() {
    assert_eq!(run(&[]).commands, ["from stdin", ""]);
}

#[test]
fn what_cannot_be_read_is_refused_with_the_right_code() {
    assert_eq!(refused(&["--help"]).1, exit::OK);

    let (message, code) = refused(&["--nope"]);
    assert!(message.starts_with("Unrecognised argument '--nope'."));
    assert_eq!(code, exit::USAGE);

    assert_eq!(refused(&["--timeout"]), refused(&["--timeout"]));
    assert_eq!(refused(&["--timeout", "soon"]).1, exit::USAGE);
    assert_eq!(
        refused(&["--script", r"C:\no\such\script.bcs"]),
        (
            r"No script at 'C:\no\such\script.bcs'.".to_owned(),
            exit::ENVIRONMENT
        )
    );
}

#[test]
fn a_zoom_is_written_to_two_places_with_nothing_trailing() {
    assert_eq!(zoom_text(1.0), "1");
    assert_eq!(zoom_text(2.5), "2.5");
    assert_eq!(zoom_text(3.375), "3.38");
    assert_eq!(zoom_text(10.0), "10");
    assert_eq!(zoom_text(1.004), "1");
}
