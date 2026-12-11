//! A small, fully specified pseudo-random generator.
//!
//! Determinism is the whole point of this crate: a seed printed today must
//! replay the same run on any machine, with any future version of any
//! dependency. So the generator is written out here (xoshiro256**, seeded
//! through SplitMix64) instead of depending on a crate whose output stream
//! could change between releases.

/// What a random stream is used for. Each value gets its own stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stream {
    /// Planning the faults.
    Faults,
    /// One life of a node: its election timeouts. A restarted node gets a
    /// fresh stream.
    Node {
        /// Node index.
        node: usize,
        /// How many times it has been started, from 1.
        incarnation: u64,
    },
    /// One client's choice of keys, operations and pauses.
    Client(usize),
    /// Delay, loss and duplication on one directed link.
    Link(usize),
}

impl Stream {
    /// A distinct number for each purpose: the kind in the top bits, then
    /// the indices.
    fn id(self) -> u64 {
        match self {
            Stream::Faults => 1 << 56,
            Stream::Node { node, incarnation } => (2 << 56) | ((node as u64) << 32) | incarnation,
            Stream::Client(c) => (3 << 56) | c as u64,
            Stream::Link(l) => (4 << 56) | l as u64,
        }
    }
}

/// xoshiro256** by Blackman and Vigna, seeded with SplitMix64.
#[derive(Debug, Clone)]
pub struct Rng {
    s: [u64; 4],
}

fn splitmix64(state: &mut u64) -> u64 {
    *state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
    let mut z = *state;
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

impl Rng {
    /// A generator for `seed`.
    pub fn new(seed: u64) -> Rng {
        let mut st = seed;
        let s = [
            splitmix64(&mut st),
            splitmix64(&mut st),
            splitmix64(&mut st),
            splitmix64(&mut st),
        ];
        Rng { s }
    }

    /// An independent stream for one purpose within a run. Streams never
    /// share state, so drawing more numbers in one (say, because a fault was
    /// removed while shrinking) does not shift the others.
    pub fn stream(seed: u64, purpose: Stream) -> Rng {
        // Multiplying by an odd constant is a bijection on u64, so distinct
        // purposes give distinct starting states for the same seed.
        let mut st = seed ^ purpose.id().wrapping_mul(0xD6E8_FEB8_6659_FD93);
        Rng::new(splitmix64(&mut st))
    }

    /// Next 64 random bits.
    pub fn next_u64(&mut self) -> u64 {
        let result = self.s[1].wrapping_mul(5).rotate_left(7).wrapping_mul(9);
        let t = self.s[1] << 17;
        self.s[2] ^= self.s[0];
        self.s[3] ^= self.s[1];
        self.s[1] ^= self.s[2];
        self.s[0] ^= self.s[3];
        self.s[2] ^= t;
        self.s[3] = self.s[3].rotate_left(45);
        result
    }

    /// Uniform integer in `lo..hi` (`hi > lo`), without modulo bias.
    pub fn range(&mut self, lo: u64, hi: u64) -> u64 {
        debug_assert!(hi > lo);
        let span = hi - lo;
        // Lemire's multiply-and-reject method.
        loop {
            let x = self.next_u64();
            let m = u128::from(x) * u128::from(span);
            let low = m as u64;
            if low >= span.wrapping_neg() % span {
                return lo + (m >> 64) as u64;
            }
        }
    }

    /// Uniform float in [0, 1).
    pub fn unit(&mut self) -> f64 {
        (self.next_u64() >> 11) as f64 * (1.0 / (1u64 << 53) as f64)
    }

    /// An exponentially distributed whole number with the given mean.
    pub fn exponential(&mut self, mean: u64) -> u64 {
        // 1 - unit() lies in (0, 1], so the logarithm is finite.
        (-ln(1.0 - self.unit()) * mean as f64) as u64
    }

    /// True with probability `p`.
    pub fn chance(&mut self, p: f64) -> bool {
        self.unit() < p
    }

    /// A uniformly chosen element index of a slice of length `len > 0`.
    pub fn index(&mut self, len: usize) -> usize {
        self.range(0, len as u64) as usize
    }
}

/// Natural logarithm of `x` in (0, 1], built from addition, multiplication
/// and division only.
///
/// `f64::ln` calls the platform's maths library, and those differ in the last
/// bit between Linux, macOS and Windows. The basic operations are rounded the
/// same way everywhere, so this version gives identical bits on every
/// machine, which a replayable seed needs.
fn ln(x: f64) -> f64 {
    // x = m * 2^e with m in [1, 2), read straight from the bits.
    let bits = x.to_bits();
    let e = ((bits >> 52) & 0x7ff) as i64 - 1023;
    let m = f64::from_bits((bits & ((1 << 52) - 1)) | (1023 << 52));
    // ln m = 2 atanh z with z = (m - 1) / (m + 1) <= 1/3; the series
    // z + z^3/3 + z^5/5 + ... has converged after 30 terms.
    let z = (m - 1.0) / (m + 1.0);
    let z2 = z * z;
    let (mut term, mut sum) = (z, 0.0);
    for k in 0..30 {
        sum += term / f64::from(2 * k + 1);
        term *= z2;
    }
    e as f64 * std::f64::consts::LN_2 + 2.0 * sum
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_reference_output() {
        // Expected values from the reference C code of xoshiro256** (prng.di.unimi.it),
        // compiled and run from state [1, 2, 3, 4].
        let mut r = Rng { s: [1, 2, 3, 4] };
        let got: Vec<u64> = (0..4).map(|_| r.next_u64()).collect();
        assert_eq!(got, [11520, 0, 1509978240, 1215971899390074240]);
    }

    #[test]
    fn range_is_in_bounds_and_covers() {
        let mut r = Rng::new(7);
        let mut seen = [false; 5];
        for _ in 0..1000 {
            let x = r.range(10, 15);
            assert!((10..15).contains(&x));
            seen[(x - 10) as usize] = true;
        }
        assert!(seen.iter().all(|&b| b));
    }

    #[test]
    fn streams_are_independent_and_reproducible() {
        let a: Vec<u64> = (0..3).map(|_| Rng::stream(42, Stream::Client(1)).next_u64()).collect();
        assert!(a.windows(2).all(|w| w[0] == w[1]));
        assert_ne!(
            Rng::stream(42, Stream::Client(1)).next_u64(),
            Rng::stream(42, Stream::Client(2)).next_u64()
        );
        assert_ne!(
            Rng::stream(42, Stream::Client(1)).next_u64(),
            Rng::stream(42, Stream::Link(1)).next_u64()
        );
    }

    #[test]
    fn ln_matches_the_standard_library() {
        let mut r = Rng::new(11);
        for _ in 0..100_000 {
            let x = 1.0 - r.unit();
            let (ours, std) = (ln(x), x.ln());
            assert!(
                (ours - std).abs() <= 4.0 * f64::EPSILON * std.abs().max(1.0),
                "{x}: {ours} vs {std}"
            );
        }
        assert_eq!(ln(1.0), 0.0);
    }
}
