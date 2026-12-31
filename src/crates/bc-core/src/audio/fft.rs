//! An in-place radix-2 fast Fourier transform, and the cross-correlation built on it.
//!
//! Hand-written because this crate depends on nothing that has an FFT, and because the only
//! caller needs one specific thing: the lag at which two amplitude envelopes line up. That
//! is a correlation over the whole of both signals, which is O(n log n) through the
//! frequency domain and O(n²) done directly. For a pair of one-hour recordings at the
//! 100 Hz envelope rate that is the difference between a few milliseconds and a couple of
//! minutes.
//!
//! Radix-2 only, so [`transform`] requires a power-of-two length; [`next_power_of_two`] is
//! how callers get there. Mixed-radix would save memory on awkward lengths and buy nothing
//! else.

use std::ops::{Add, Mul, Sub};

/// A complex number, as much of one as the transform needs.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Complex {
    pub re: f64,
    pub im: f64,
}

impl Complex {
    pub const ZERO: Complex = Complex::new(0.0, 0.0);
    pub const ONE: Complex = Complex::new(1.0, 0.0);

    pub const fn new(re: f64, im: f64) -> Self {
        Self { re, im }
    }
}

impl From<f64> for Complex {
    fn from(re: f64) -> Self {
        Self::new(re, 0.0)
    }
}

impl Add for Complex {
    type Output = Self;
    fn add(self, rhs: Self) -> Self {
        Self::new(self.re + rhs.re, self.im + rhs.im)
    }
}

impl Sub for Complex {
    type Output = Self;
    fn sub(self, rhs: Self) -> Self {
        Self::new(self.re - rhs.re, self.im - rhs.im)
    }
}

impl Mul for Complex {
    type Output = Self;
    fn mul(self, rhs: Self) -> Self {
        Self::new(
            self.re * rhs.re - self.im * rhs.im,
            self.re * rhs.im + self.im * rhs.re,
        )
    }
}

/// The smallest power of two greater than or equal to `value`.
pub fn next_power_of_two(value: usize) -> usize {
    value.max(1).next_power_of_two()
}

/// Transforms `buffer` in place. Its length must be a power of two.
///
/// When `inverse` is true, computes the inverse transform and scales by 1/n, so that a
/// forward transform followed by an inverse one returns the original signal.
pub fn transform(buffer: &mut [Complex], inverse: bool) {
    let n = buffer.len();
    if n <= 1 {
        return;
    }

    assert!(
        n.is_power_of_two(),
        "Length must be a power of two, was {n}."
    );

    // Decimation in time: reorder into bit-reversed index order, after which the
    // butterflies below run over contiguous pairs.
    let mut j = 0usize;
    for i in 1..n {
        let mut bit = n >> 1;
        while j & bit != 0 {
            j ^= bit;
            bit >>= 1;
        }
        j ^= bit;

        if i < j {
            buffer.swap(i, j);
        }
    }

    let mut length = 2;
    while length <= n {
        let angle = 2.0 * std::f64::consts::PI / length as f64 * if inverse { 1.0 } else { -1.0 };
        let step = Complex::new(angle.cos(), angle.sin());
        let half = length / 2;

        for block in buffer.chunks_exact_mut(length) {
            let mut w = Complex::ONE;

            for k in 0..half {
                let even = block[k];
                let odd = block[k + half] * w;

                block[k] = even + odd;
                block[k + half] = even - odd;

                w = w * step;
            }
        }

        length <<= 1;
    }

    if inverse {
        let scale = 1.0 / n as f64;
        for value in buffer.iter_mut() {
            *value = Complex::new(value.re * scale, value.im * scale);
        }
    }
}

/// Cross-correlates `signal` against `pattern`.
///
/// Returns one score per lag, where index `k` is how well `pattern` matches `signal`
/// starting at sample `k`. The result has `signal.len()` entries; lags where the pattern
/// would run off the end are included but score low, because the overlap is short.
///
/// Correlation is convolution with one input reversed, and convolution is a pointwise
/// product in the frequency domain. Both inputs are zero-padded to at least the sum of
/// their lengths first: without that padding the transform's inherent periodicity wraps the
/// tail of one signal onto the head of the other and invents a match that is not there.
pub fn cross_correlate(signal: &[f32], pattern: &[f32]) -> Vec<f64> {
    if signal.is_empty() || pattern.is_empty() {
        return Vec::new();
    }

    let size = next_power_of_two(signal.len() + pattern.len());

    let mut a = vec![Complex::ZERO; size];
    let mut b = vec![Complex::ZERO; size];

    for (slot, &value) in a.iter_mut().zip(signal) {
        *slot = Complex::from(f64::from(value));
    }

    // Reversed, which turns the convolution the transform computes into a correlation.
    for (slot, &value) in b.iter_mut().zip(pattern.iter().rev()) {
        *slot = Complex::from(f64::from(value));
    }

    transform(&mut a, false);
    transform(&mut b, false);

    for (x, y) in a.iter_mut().zip(&b) {
        *x = *x * *y;
    }

    transform(&mut a, true);

    // Reversing the pattern shifted every lag by its length, so lag k lands at
    // k + pattern.len() - 1.
    (0..signal.len())
        .map(|k| a.get(k + pattern.len() - 1).map_or(0.0, |value| value.re))
        .collect()
}
