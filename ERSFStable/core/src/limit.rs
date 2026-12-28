//! When the next frame begins, for an even limit of the frame rate.
use std::time::Duration;

/// Frames that begin on an even beat.
#[derive(Default)]
pub struct Beat {
    last: Option<Duration>,
}

impl Beat {
    /// Everything has been done for a frame at `now`, and frames are meant to be `time` apart: when the next one begins.
    ///
    /// A frame that is less than one frame late doesn't move the ones after it, so a display with the same rate still gets one
    /// picture for each refresh. After a longer pause a new beat begins, instead of a row of short frames.
    pub fn next(&mut self, now: Duration, time: Duration) -> Duration {
        let next = match self.last {
            Some(last) if now < last + time * 2 => last + time,
            _ => now,
        };
        self.last = Some(next);
        next.max(now)
    }

    /// Nobody waited for the last frame.
    pub fn forget(&mut self) {
        self.last = None;
    }
}

/// How long before the time a thread has to be awake, because the system lets it sleep too long: learned from how much too long it was.
pub struct Early(Duration);

impl Early {
    const LEAST: Duration = Duration::from_micros(100);
    const MOST: Duration = Duration::from_micros(2500);

    pub const fn new() -> Self {
        Self(Duration::from_millis(1))
    }

    /// How long to sleep when so much is left. None: not worth it.
    pub fn sleep(&self, left: Duration) -> Option<Duration> {
        left.checked_sub(self.0).filter(|d| !d.is_zero())
    }

    pub fn slept(&mut self, wanted: Duration, real: Duration) {
        let late = real.saturating_sub(wanted) * 5 / 4;
        // At once when it got worse, slowly when it got better.
        self.0 = late.max(self.0 * 63 / 64).clamp(Self::LEAST, Self::MOST);
    }
}

impl Default for Early {
    fn default() -> Self {
        Self::new()
    }
}

/// Displays with 59.94 or 143.98 pictures per second are reported without what is behind the point.
pub fn real_rate(reported: u32) -> f64 {
    const USUAL: [u32; 20] = [24, 30, 48, 50, 60, 72, 75, 90, 100, 120, 144, 160, 165, 170, 180, 200, 240, 300, 360, 480];
    f64::from(if USUAL.contains(&(reported + 1)) { reported + 1 } else { reported })
}

#[cfg(test)]
mod tests {
    use super::*;

    const MS: Duration = Duration::from_millis(1);

    #[test]
    fn frames_that_are_done_in_time_begin_on_the_beat() {
        let mut beat = Beat::default();
        assert_eq!(beat.next(MS * 100, MS * 7), MS * 100);
        assert_eq!(beat.next(MS * 103, MS * 7), MS * 107);
        assert_eq!(beat.next(MS * 113, MS * 7), MS * 114);
    }

    #[test]
    fn a_late_frame_does_not_move_the_next_one() {
        let mut beat = Beat::default();
        beat.next(MS * 100, MS * 7);
        // Two too late: it begins at once, and the next one is back on the beat.
        assert_eq!(beat.next(MS * 109, MS * 7), MS * 109);
        assert_eq!(beat.next(MS * 112, MS * 7), MS * 114);
    }

    #[test]
    fn a_pause_begins_a_new_beat() {
        let mut beat = Beat::default();
        beat.next(MS * 100, MS * 7);
        assert_eq!(beat.next(MS * 150, MS * 7), MS * 150);
        assert_eq!(beat.next(MS * 151, MS * 7), MS * 157);
        beat.forget();
        assert_eq!(beat.next(MS * 158, MS * 7), MS * 158);
    }

    #[test]
    fn slower_than_the_limit_stays_as_fast_as_it_is() {
        let mut beat = Beat::default();
        let (mut now, mut waited) = (MS * 100, Duration::ZERO);
        for _ in 0..1000 {
            let begin = beat.next(now, MS * 7);
            waited += begin - now;
            now = begin + MS * 9;
        }
        assert!(waited < MS * 10, "{waited:?}");
    }

    #[test]
    fn a_new_rate_holds_from_the_next_frame_on() {
        let mut beat = Beat::default();
        beat.next(MS * 100, MS * 16);
        assert_eq!(beat.next(MS * 101, MS * 5), MS * 105);
    }

    #[test]
    fn wakes_up_early_enough() {
        let mut early = Early::new();
        assert_eq!(early.sleep(MS * 5), Some(MS * 4));
        assert_eq!(early.sleep(Duration::from_micros(900)), None);
        early.slept(MS * 4, MS * 5 + Duration::from_micros(600));
        assert_eq!(early.sleep(MS * 5), Some(MS * 3));
        for _ in 0..1000 {
            early.slept(MS, MS);
        }
        assert_eq!(early.sleep(MS), Some(Duration::from_micros(900)));
        early.slept(MS, MS * 50);
        assert_eq!(early.sleep(MS * 5), Some(Duration::from_micros(2500)));
    }

    #[test]
    fn rates_of_displays() {
        assert_eq!([59, 60, 143, 144, 119, 1, 239, 164].map(real_rate), [60.0, 60.0, 144.0, 144.0, 120.0, 1.0, 240.0, 165.0]);
    }
}
