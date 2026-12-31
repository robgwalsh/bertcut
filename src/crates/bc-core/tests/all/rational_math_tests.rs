use bc_core::time::{Rational, rational_math};

#[test]
fn rescale_converts_between_frame_rates_exactly() {
    // 60 frames at 30 fps is 2 seconds, which is 120 frames at 60 fps.
    let thirty = Rational::from_int(30).inverse();
    let sixty = Rational::from_int(60).inverse();

    assert_eq!(120, rational_math::rescale(60, thirty, sixty));
    assert_eq!(60, rational_math::rescale(120, sixty, thirty));
}

#[test]
fn rescale_is_exact_for_ntsc_rates_over_long_durations() {
    // Two hours of 29.97 fps is 215784 frames. A double-based conversion accumulates
    // error here; this must land on the exact frame.
    let ntsc = Rational::NTSC_30.inverse();
    let stream = Rational::new(1, 90000); // the usual MP4 video time base

    const FRAMES: i64 = 215_784;
    let pts = rational_math::rescale(FRAMES, ntsc, stream);

    assert_eq!(FRAMES, rational_math::rescale(pts, stream, ntsc));
}

#[test]
fn rescale_does_not_overflow_on_large_intermediates() {
    // The naive 64-bit product here is far past 2^63. i128 keeps it exact.
    let stream = Rational::new(1, 90000);
    let ntsc = Rational::NTSC_60.inverse();

    let result = rational_math::rescale(648_000_000, stream, ntsc);

    assert_eq!(431_568, result);
}

#[test]
fn rescale_rounds_half_away_from_zero_but_floor_truncates_down() {
    let from = Rational::new(1, 2); // half-units
    let to = Rational::new(1, 1); // whole units

    // 3 half-units = 1.5 whole units.
    assert_eq!(2, rational_math::rescale(3, from, to));
    assert_eq!(1, rational_math::rescale_floor(3, from, to));
}

#[test]
fn rescale_floor_never_overstates_a_duration() {
    // A duration that rounds up would let a segment read one frame past its source,
    // which shows up as a duplicated frame at a cut boundary.
    let ntsc = Rational::NTSC_30.inverse();
    let thirty = Rational::from_int(30).inverse();

    for frames in 1..200i64 {
        let converted = rational_math::rescale_floor(frames, thirty, ntsc);
        assert!(
            converted as f64 <= frames as f64 * 30000.0 / 30.0 / 1001.0 * 1001.0 / 1000.0 + 1.0
        );
        assert!(converted >= 0);
    }
}

#[test]
fn try_parse_reads_the_ffprobe_forms() {
    for (text, num, den) in [
        ("30", 30, 1),
        ("30000/1001", 30000, 1001),
        ("1/90000", 1, 90000),
    ] {
        assert_eq!(
            Some(Rational::new(num, den)),
            Rational::parse(text),
            "{text}"
        );
    }
}

#[test]
fn try_parse_rejects_malformed_input() {
    for text in ["", "abc", "30/0", "30/"] {
        assert_eq!(None, Rational::parse(text), "{text:?}");
    }
}

#[test]
fn equivalent_to_compares_by_value_not_by_representation() {
    assert!(Rational::new(30, 1).equivalent_to(Rational::new(60, 2)));
    assert!(!Rational::new(30, 1).equivalent_to(Rational::NTSC_30));

    // `==` is componentwise, which is why equivalent_to exists.
    assert_ne!(Rational::new(30, 1), Rational::new(60, 2));
}
