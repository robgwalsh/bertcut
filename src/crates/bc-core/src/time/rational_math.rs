//! Exact conversion of a value from one time base to another — the equivalent of FFmpeg's
//! `av_rescale_q`.
//!
//! The intermediate product overflows `i64` for realistic inputs: a two-hour recording at a
//! 1/90000 time base is ~6.5e8 ticks, and multiplying that by another time base's numerator
//! passes 2^63 easily. `i128` makes the intermediate free of overflow without giving up
//! exactness the way a double would.

use super::Rational;

/// Rescales `value` from `from` units to `to` units, rounding half away from zero.
///
/// Use this for positions (an instant in time). Rounding to nearest keeps a position
/// stable across a round trip, which is what frame stepping and seeking depend on.
pub fn rescale(value: i64, from: Rational, to: Rational) -> i64 {
    let (n, d) = rescale_parts(value, from, to);
    let half = d / 2;
    let q = if n >= 0 {
        (n + half) / d
    } else {
        (n - half) / d
    };
    narrow(q)
}

/// Rescales toward negative infinity.
///
/// Use this for durations that must not overstate their extent — most importantly the
/// count of whole output frames a source span covers. Rounding a duration up produces
/// a segment that reads one frame past its source, which is how a stray duplicated
/// frame appears at a cut boundary.
pub fn rescale_floor(value: i64, from: Rational, to: Rational) -> i64 {
    let (n, d) = rescale_parts(value, from, to);
    narrow(n.div_euclid(d))
}

/// Converts a frame index at `rate` to whole seconds and the remaining frames — for
/// timecode display only.
pub fn split_seconds(frame: i64, rate: Rational) -> (i64, i64) {
    assert!(rate.num != 0, "Frame rate cannot be zero.");

    // frame / (num/den) seconds = frame * den / num
    let total_den = i128::from(frame) * i128::from(rate.den);
    let seconds = total_den / i128::from(rate.num);
    let remainder = frame - narrow(seconds * i128::from(rate.num) / i128::from(rate.den));
    (narrow(seconds), remainder)
}

fn rescale_parts(value: i64, from: Rational, to: Rational) -> (i128, i128) {
    // value * (from.num / from.den) / (to.num / to.den)
    //   = value * from.num * to.den / (from.den * to.num)
    let n = i128::from(value) * i128::from(from.num) * i128::from(to.den);
    let d = i128::from(from.den) * i128::from(to.num);
    assert!(d != 0, "Cannot rescale to a zero-valued time base.");

    // Keep the denominator positive so the rounding branches stay correct.
    if d < 0 { (-n, -d) } else { (n, d) }
}

fn narrow(value: i128) -> i64 {
    i64::try_from(value).expect("rescaled value does not fit in 64 bits")
}
