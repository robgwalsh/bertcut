use bc_core::export::{ExportProgress, ProgressParser, ProgressUpdate};

fn feed_block(parser: &mut ProgressParser, lines: &[&str]) -> ProgressUpdate {
    let mut last = None;
    for line in lines {
        if let Some(update) = parser.feed(line) {
            last = Some(update);
        }
    }

    last.expect("the block produced no update")
}

fn assert_close(expected: f64, actual: f64, tolerance: f64) {
    assert!(
        (expected - actual).abs() < tolerance,
        "expected {expected}, got {actual}"
    );
}

/// ffmpeg prints the same microsecond value for out_time_us and out_time_ms — the
/// latter has been misnamed for over a decade (see fftools/ffmpeg.c). Reading it as
/// milliseconds makes every progress bar run 1000x fast.
#[test]
fn out_time_ms_is_parsed_as_microseconds_not_milliseconds() {
    let mut parser = ProgressParser::new();

    let update = feed_block(
        &mut parser,
        &[
            "frame=720",
            "out_time_ms=24120000",
            "out_time=00:00:24.120000",
            "progress=continue",
        ],
    );

    assert_eq!(24_120_000, update.out_time_microseconds);
    assert_close(24.12, update.out_time().as_secs_f64(), 1e-3);
}

#[test]
fn out_time_us_is_parsed_identically() {
    let mut parser = ProgressParser::new();

    let update = feed_block(&mut parser, &["out_time_us=5000000", "progress=continue"]);

    assert_close(5.0, update.out_time().as_secs_f64(), 1e-3);
}

#[test]
fn a_full_realistic_block_is_parsed() {
    let mut parser = ProgressParser::new();

    let update = feed_block(
        &mut parser,
        &[
            "frame=1234",
            "fps=245.30",
            "stream_0_0_q=23.0",
            "bitrate=4521.7kbits/s",
            "total_size=13631488",
            "out_time_us=24120000",
            "out_time_ms=24120000",
            "out_time=00:00:24.120000",
            "dup_frames=0",
            "drop_frames=0",
            "speed=8.14x",
            "progress=continue",
        ],
    );

    assert_eq!(1234, update.frame);
    assert_close(245.30, update.fps.unwrap(), 5e-3);
    assert_close(8.14, update.speed_multiple.unwrap(), 5e-3);
    assert_eq!(Some(13_631_488), update.total_size_bytes);
    assert!(!update.is_final);
}

/// Every numeric field is literally "N/A" in the first block of every encode, before
/// any frame has been written.
#[test]
fn not_available_values_do_not_throw_and_leave_fields_unset() {
    let mut parser = ProgressParser::new();

    let update = feed_block(
        &mut parser,
        &[
            "frame=0",
            "fps=N/A",
            "bitrate=N/A",
            "total_size=N/A",
            "out_time_us=N/A",
            "out_time_ms=N/A",
            "out_time=N/A",
            "speed=N/A",
            "progress=continue",
        ],
    );

    assert_eq!(0, update.out_time_microseconds);
    assert_eq!(None, update.fps);
    assert_eq!(None, update.speed_multiple);
    assert_eq!(None, update.total_size_bytes);
}

#[test]
fn the_final_block_is_flagged() {
    let mut parser = ProgressParser::new();

    let update = feed_block(&mut parser, &["out_time_us=30000000", "progress=end"]);

    assert!(update.is_final);
}

#[test]
fn values_carry_forward_across_blocks() {
    let mut parser = ProgressParser::new();

    feed_block(
        &mut parser,
        &[
            "frame=100",
            "out_time_us=1000000",
            "speed=5.0x",
            "progress=continue",
        ],
    );
    let second = feed_block(&mut parser, &["out_time_us=2000000", "progress=continue"]);

    assert_eq!(100, second.frame);
    assert_close(2.0, second.out_time().as_secs_f64(), 1e-3);
}

#[test]
fn lines_without_an_equals_sign_are_ignored() {
    let mut parser = ProgressParser::new();

    assert_eq!(None, parser.feed(""));
    assert_eq!(None, parser.feed("garbage"));
    assert_eq!(None, parser.feed("=leading"));
}

#[test]
fn the_timestamp_string_is_used_when_numeric_keys_are_absent() {
    let mut parser = ProgressParser::new();

    let update = feed_block(
        &mut parser,
        &["out_time=00:01:02.500000", "progress=continue"],
    );

    assert_close(62.5, update.out_time().as_secs_f64(), 1e-3);
}

#[test]
fn aggregate_progress_advances_across_weighted_steps() {
    let mut progress = ExportProgress::new(vec![10.0, 10.0, 5.0]);

    progress.report(5.0, 10.0);
    assert_close(0.2, progress.fraction(), 1e-3); // half of the first 10 of 25

    progress.complete_step();
    assert_close(0.4, progress.fraction(), 1e-3);

    progress.complete_step();
    progress.complete_step();
    assert_close(1.0, progress.fraction(), 1e-3);
}
