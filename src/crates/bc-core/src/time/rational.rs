use std::cmp::Ordering;
use std::fmt;

/// An exact rational number, used for frame rates and time bases.
///
/// Frame rates are rational in practice, not integral: NTSC-derived rates are 30000/1001
/// and 24000/1001, and screen recorders emit stream time bases like 1/90000. Rounding
/// those to a double and multiplying by a frame count accumulates error until cuts land
/// on the wrong frame, so rates never leave this type.
///
/// `==` compares `num` and `den` componentwise, so 30/1 and 60/2 are distinct to it. Use
/// [`Rational::equivalent_to`] to compare by value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Rational {
    pub num: i32,
    pub den: i32,
}

impl Rational {
    pub const ZERO: Rational = Rational::new(0, 1);

    /// Common frame rate: 30000/1001 ≈ 29.97.
    pub const NTSC_30: Rational = Rational::new(30000, 1001);

    /// Common frame rate: 60000/1001 ≈ 59.94.
    pub const NTSC_60: Rational = Rational::new(60000, 1001);

    pub const fn new(num: i32, den: i32) -> Self {
        Self { num, den }
    }

    pub const fn from_int(n: i32) -> Self {
        Self::new(n, 1)
    }

    /// The reciprocal. A frame rate inverted is a frame duration.
    pub const fn inverse(self) -> Self {
        Self::new(self.den, self.num)
    }

    /// For display and layout only — never for time arithmetic.
    pub fn approx(self) -> f64 {
        f64::from(self.num) / f64::from(self.den)
    }

    /// Reduces to lowest terms with a positive denominator.
    ///
    /// Panics on a zero denominator, which no rate that was parsed or probed can have.
    pub fn normalized(self) -> Self {
        assert!(self.den != 0, "Rational has a zero denominator.");

        let (num, den) = if self.den < 0 {
            (-self.num, -self.den)
        } else {
            (self.num, self.den)
        };
        let g = gcd(num.abs(), den);
        if g <= 1 {
            Self::new(num, den)
        } else {
            Self::new(num / g, den / g)
        }
    }

    /// Value equality after reduction: 30/1 and 60/2 are equal here.
    pub fn equivalent_to(self, other: Rational) -> bool {
        self.normalized() == other.normalized()
    }

    /// Orders by value, by cross-multiplying.
    pub fn compare(self, other: Rational) -> Ordering {
        (i64::from(self.num) * i64::from(other.den))
            .cmp(&(i64::from(other.num) * i64::from(self.den)))
    }

    /// Parses the "num/den" form written by `Display` and emitted by ffprobe.
    /// A bare integer is accepted as "n/1".
    pub fn parse(s: &str) -> Option<Rational> {
        match s.split_once('/') {
            None => Some(Self::new(s.trim().parse().ok()?, 1)),
            Some((num, den)) => {
                let num = num.trim().parse().ok()?;
                let den: i32 = den.trim().parse().ok()?;
                (den != 0).then_some(Self::new(num, den))
            }
        }
    }
}

impl fmt::Display for Rational {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}", self.num, self.den)
    }
}

fn gcd(mut a: i32, mut b: i32) -> i32 {
    while b != 0 {
        (a, b) = (b, a % b);
    }
    a
}
