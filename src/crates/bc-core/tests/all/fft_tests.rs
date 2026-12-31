use bc_core::audio::fft::{self, Complex};

/// A small deterministic generator, in [0, 1). The C# `System.Random` has no Rust twin and
/// these tests only need *some* fixed sequence.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> f64 {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (self.0 >> 11) as f64 / (1u64 << 53) as f64
    }
}

fn close(expected: f64, actual: f64, places: i32) {
    let tolerance = 0.5 * 10f64.powi(-places);
    assert!(
        (expected - actual).abs() <= tolerance,
        "expected {expected}, was {actual}"
    );
}

fn magnitude(c: Complex) -> f64 {
    c.re.hypot(c.im)
}

#[test]
fn next_power_of_two_rounds_up() {
    for (value, expected) in [
        (0usize, 1usize),
        (1, 1),
        (2, 2),
        (3, 4),
        (1024, 1024),
        (1025, 2048),
    ] {
        assert_eq!(expected, fft::next_power_of_two(value), "value {value}");
    }
}

#[test]
fn a_constant_signal_transforms_to_a_single_bin() {
    let mut buffer = vec![Complex::ONE; 8];

    fft::transform(&mut buffer, false);

    // All the energy is at DC: bin 0 is n, everything else is zero.
    close(8.0, buffer[0].re, 6);
    for value in &buffer[1..] {
        close(0.0, magnitude(*value), 6);
    }
}

#[test]
fn a_sinusoid_transforms_to_its_own_bin() {
    const N: usize = 64;
    const BIN: usize = 5;

    let mut buffer: Vec<Complex> = (0..N)
        .map(|i| {
            Complex::from((2.0 * std::f64::consts::PI * BIN as f64 * i as f64 / N as f64).cos())
        })
        .collect();

    fft::transform(&mut buffer, false);

    // A real cosine splits its energy between bin k and bin n-k.
    close(N as f64 / 2.0, magnitude(buffer[BIN]), 6);
    close(N as f64 / 2.0, magnitude(buffer[N - BIN]), 6);
    close(0.0, magnitude(buffer[BIN + 1]), 6);
}

#[test]
fn the_inverse_transform_returns_the_original_signal() {
    let mut random = Rng(20260815);
    let original: Vec<Complex> = (0..128)
        .map(|_| Complex::new(random.next() - 0.5, random.next() - 0.5))
        .collect();

    let mut buffer = original.clone();

    fft::transform(&mut buffer, false);
    fft::transform(&mut buffer, true);

    for (expected, actual) in original.iter().zip(&buffer) {
        close(expected.re, actual.re, 9);
        close(expected.im, actual.im, 9);
    }
}

#[test]
#[should_panic(expected = "power of two")]
fn a_non_power_of_two_length_is_rejected() {
    fft::transform(&mut [Complex::ZERO; 6], false);
}

#[test]
fn cross_correlation_peaks_at_the_lag_the_pattern_was_planted_at() {
    const LAG: usize = 37;

    let mut random = Rng(7);
    let signal: Vec<f32> = (0..512).map(|_| random.next() as f32).collect();

    let pattern = signal[LAG..LAG + 24].to_vec();
    let scores = fft::cross_correlate(&signal, &pattern);

    let mut best = 0;
    for i in 1..scores.len() {
        if scores[i] > scores[best] {
            best = i;
        }
    }

    assert_eq!(LAG, best);
}

/// The zero padding inside `cross_correlate` is what stops the transform's periodicity
/// wrapping the end of the signal onto its start. Without it a pattern taken from the very
/// end also scores highly at lag 0, so this is the case that would fail.
#[test]
fn cross_correlation_does_not_wrap_around_the_end_of_the_signal() {
    let mut signal = vec![0f32; 256];
    for value in &mut signal[256 - 8..] {
        *value = 1.0;
    }

    let pattern = vec![1f32; 8];

    let scores = fft::cross_correlate(&signal, &pattern);

    close(8.0, scores[scores.len() - 8], 6);
    close(0.0, scores[0], 6);
}

#[test]
fn cross_correlation_of_an_empty_input_is_empty() {
    assert!(fft::cross_correlate(&[], &[1.0]).is_empty());
    assert!(fft::cross_correlate(&[1.0], &[]).is_empty());
}
