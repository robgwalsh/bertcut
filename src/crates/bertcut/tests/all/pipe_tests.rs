//! The two conversations over a pipe, held with this process on both ends.

use std::io::Write;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use bc_core::session::launch_args::LaunchArgs;
use bertcut::pipe::{PipeServer, send_line};
use bertcut::single_instance::{SingleInstance, hand_off};

fn unique(name: &str) -> String {
    format!(
        "bertcut-test-{name}-{}-{:?}",
        std::process::id(),
        std::thread::current().id()
    )
    .replace(['(', ')'], "")
}

#[test]
fn a_line_crosses_and_stops_at_its_newline() {
    let name = unique("line");
    let server = PipeServer::create(&name, false).unwrap();

    let writer = {
        let name = name.clone();
        std::thread::spawn(move || {
            send_line(
                &name,
                "C:\\clips\\a.mp4\nand more",
                Duration::from_secs(3),
                || {},
            )
        })
    };

    server.connect().unwrap();
    let (line, finished) = server.read_line(4096).unwrap();

    assert_eq!(String::from_utf8(line).unwrap(), "C:\\clips\\a.mp4");
    assert!(finished);
    writer.join().unwrap().unwrap();
}

#[test]
fn hanging_up_without_a_newline_is_a_line_that_was_never_finished() {
    let name = unique("hangup");
    let server = PipeServer::create(&name, false).unwrap();

    let path = format!(r"\\.\pipe\{name}");
    let writer = std::thread::spawn(move || {
        let mut pipe = std::fs::OpenOptions::new().write(true).open(path).unwrap();
        pipe.write_all(b"half").unwrap();
    });

    server.connect().unwrap();
    writer.join().unwrap();

    let (line, finished) = server.read_line(4096).unwrap();
    assert_eq!(line, b"half");
    assert!(!finished);
}

#[test]
fn a_wait_nobody_answers_can_be_withdrawn() {
    let server = PipeServer::create(&unique("cancel"), false).unwrap();
    let cancel = server.canceller();

    let started = Instant::now();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(150));
        cancel.cancel();
    });

    assert!(server.connect().is_err());
    assert!(started.elapsed() < Duration::from_secs(5));

    // And once withdrawn it stays withdrawn: nothing further is waited on.
    assert!(server.read_line(16).is_err());
}

#[test]
fn a_second_copy_hands_its_file_to_the_first_and_only_one_may_claim_a_root() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();

    let first = SingleInstance::try_claim(root).expect("nothing else has this root");
    assert!(SingleInstance::try_claim(root).is_none());

    // A different root is a different editor altogether.
    let other = tempfile::tempdir().unwrap();
    assert!(SingleInstance::try_claim(other.path()).is_some());

    let (sender, receiver) = mpsc::channel();
    first.listen(move |path| sender.send(path).unwrap());

    let clip = root.join("a clip.mp4");
    std::fs::write(&clip, b"").unwrap();

    let launch = LaunchArgs::parse(
        &[clip.to_string_lossy().into_owned()],
        &root.to_string_lossy(),
    );
    assert!(hand_off(root, &launch));
    assert_eq!(
        receiver
            .recv_timeout(Duration::from_secs(5))
            .unwrap()
            .as_deref(),
        clip.to_str()
    );

    // With nothing to open, it still asks the first to come forward — and the listener is
    // still there for the second request.
    assert!(hand_off(root, &LaunchArgs::NONE));
    assert_eq!(receiver.recv_timeout(Duration::from_secs(5)).unwrap(), None);

    // Once the claim is let go of, the root can be claimed again.
    drop(first);
    assert!(SingleInstance::try_claim(root).is_some());
}
