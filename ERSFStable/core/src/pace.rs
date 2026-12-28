//! How often a value has to be computed again, from how fast it changes.
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

/// The largest relative step of a value that nobody sees: half a level of 256.
const STEP: f32 = 0.002;

/// The largest relative difference between two values made of floats. Anything else in them counts as 1 when it differs.
pub fn difference(before: &[u8], after: &[u8]) -> f32 {
    let float = |x: &[u8]| f32::from_le_bytes([x[0], x[1], x[2], x[3]]);
    if before.len() % 4 != 0 {
        return if before == after { 0.0 } else { 1.0 };
    }
    let mut most = 0f32;
    for (a, b) in before.chunks_exact(4).zip(after.chunks_exact(4)) {
        if a != b {
            let (a, b) = (float(a), float(b));
            // Whole numbers and switches, seen as floats, are too small to be real ones.
            if a.is_subnormal() || b.is_subnormal() || !a.is_finite() || !b.is_finite() {
                return 1.0;
            }
            most = most.max((a - b).abs() / a.abs().max(b.abs()).max(1e-6));
        }
    }
    most
}

/// How many frames the next computation can wait after a change of `difference` within `frames` frames.
pub fn interval(difference: f32, frames: u32, longest: u32) -> u32 {
    let each = difference / frames.max(1) as f32;
    if each * longest as f32 <= STEP { longest } else { ((STEP / each) as u32).clamp(1, longest) }
}

/// What is known about things that come by once per frame, found by their address. Two that share a place push each other
/// out, which only makes them be computed more often.
pub struct Paces<const N: usize>([AtomicU64; N]);

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Pace {
    /// Frames since the last computation, and how many there may be.
    pub since: u32,
    pub interval: u32,
}

impl<const N: usize> Paces<N> {
    #[allow(clippy::new_without_default)]
    pub const fn new() -> Self {
        assert!(N.is_power_of_two() && N <= 1 << 16);
        Self([const { AtomicU64::new(0) }; N])
    }

    fn mix(key: usize) -> u64 {
        (key as u64 >> 3).wrapping_mul(0x9E37_79B9_7F4A_7C15)
    }

    fn place(&self, key: usize) -> &AtomicU64 {
        &self.0[(Self::mix(key) >> 48) as usize & (N - 1)]
    }

    /// The address without its lowest bits, then 8 bits each for the frames. Addresses have at most 47 bits.
    pub fn get(&self, key: usize) -> Option<Pace> {
        let now = self.place(key).load(Relaxed);
        (now >> 16 == key as u64 && now & 0xFF != 0).then_some(Pace { since: (now >> 8) as u32 & 0xFF, interval: now as u32 & 0xFF })
    }

    pub fn set(&self, key: usize, pace: Pace) {
        self.place(key).store((key as u64) << 16 | (pace.since.min(0xFF) << 8 | pace.interval.clamp(1, 0xFF)) as u64, Relaxed);
    }

    /// Where in its interval something starts, so that not all of them have their turn in the same frame.
    pub fn start(key: usize, interval: u32) -> u32 {
        (Self::mix(key) >> 32) as u32 % interval.max(1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn differences() {
        let f = |x: &[f32]| x.iter().flat_map(|x| x.to_le_bytes()).collect::<Vec<u8>>();
        assert_eq!(difference(&f(&[1.0, 2.0]), &f(&[1.0, 2.0])), 0.0);
        assert!((difference(&f(&[1.0, 2.0]), &f(&[1.0, 2.2])) - 0.0909).abs() < 1e-3);
        assert_eq!(difference(&f(&[1.0]), &f(&[f32::NAN])), 1.0);
        assert_eq!(difference(&f(&[0.0]), &f(&[1.0])), 1.0);
        assert_eq!(difference(&[1, 0, 0, 0], &[2, 0, 0, 0]), 1.0);
        assert_eq!(difference(&[1], &[0]), 1.0);
    }

    #[test]
    fn intervals() {
        assert_eq!(interval(0.0, 1, 8), 8);
        assert_eq!(interval(0.0002, 1, 8), 8);
        assert_eq!(interval(0.001, 1, 8), 2);
        assert_eq!(interval(0.004, 8, 8), 4);
        assert_eq!(interval(0.5, 8, 8), 1);
    }

    #[test]
    fn paces() {
        static P: Paces<1024> = Paces::new();
        let key = 0x7FFB_1234_5678;
        assert_eq!(P.get(key), None);
        P.set(key, Pace { since: 3, interval: 8 });
        assert_eq!(P.get(key), Some(Pace { since: 3, interval: 8 }));
        assert_eq!(P.get(key + 8), None);
        // All turns are used.
        let mut turns = [0; 8];
        (0..800).for_each(|i| turns[Paces::<1024>::start(key + i * 0x50, 8) as usize] += 1);
        assert!(turns.iter().all(|t| (50..150).contains(t)), "{turns:?}");
    }
}
