//! Numbers of the game that a setting changes. Remembers what they were, so that the setting can change at any time, and
//! sees when the game has written them anew.

/// Always visited in the same order.
pub struct Numbers<T> {
    /// The game's own value, and what was put in its place.
    list: Vec<(T, T)>,
    next: usize,
}

impl<T: Copy + PartialEq> Numbers<T> {
    pub const fn new() -> Self {
        Self { list: Vec::new(), next: 0 }
    }

    pub fn from_the_start(&mut self) {
        self.next = 0;
    }

    /// What has to stand in the place where `now` stands, with `rule` for the game's own value. None if it does already.
    pub fn change(&mut self, now: T, rule: impl FnOnce(T) -> T) -> Option<T> {
        if self.next == self.list.len() {
            self.list.push((now, now));
        }
        let (own, ours) = &mut self.list[self.next];
        self.next += 1;
        if now != *ours {
            *own = now;
        }
        *ours = rule(*own);
        (now != *ours).then_some(*ours)
    }
}

/// No distance gets longer than this.
const LONGEST: f32 = 8192.0;

/// A distance of the game's tables times `scale`. The special values stay: up to 1 it means off or at once (0 switches a
/// step off, -1 a feature, 1 the shadow of an object), and from `never` on that it never happens.
pub fn longer(distance: f32, scale: f32, never: f32) -> f32 {
    if distance <= 1.0 || distance >= never { distance } else { (distance * scale).min(LONGEST.min(never - 1.0)) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pass(numbers: &mut Numbers<f32>, game: &mut [f32], scale: f32) {
        numbers.from_the_start();
        for n in game {
            if let Some(new) = numbers.change(*n, |own| own * scale) {
                *n = new;
            }
        }
    }

    #[test]
    fn a_setting_can_go_up_and_down() {
        let (mut numbers, mut game) = (Numbers::new(), [10.0, 25.0, 0.0]);
        for (scale, expected) in [(2.0, [20.0, 50.0, 0.0]), (2.0, [20.0, 50.0, 0.0]), (3.0, [30.0, 75.0, 0.0]), (1.0, [10.0, 25.0, 0.0])] {
            pass(&mut numbers, &mut game, scale);
            assert_eq!(game, expected);
        }
    }

    #[test]
    fn values_loaded_anew_are_not_scaled_twice() {
        let (mut numbers, mut game) = (Numbers::new(), [10.0, 25.0]);
        pass(&mut numbers, &mut game, 2.0);
        // Another mod changes one of them, the other one stays scaled.
        game[0] = 7.0;
        pass(&mut numbers, &mut game, 2.0);
        assert_eq!(game, [14.0, 50.0]);
        game = [10.0, 25.0];
        pass(&mut numbers, &mut game, 2.0);
        assert_eq!(game, [20.0, 50.0]);
    }

    #[test]
    fn only_real_distances_get_longer() {
        assert_eq!(longer(256.0, 2.0, 9000.0), 512.0);
        assert_eq!(longer(40.0, 1.5, 900.0), 60.0);
        for special in [-1.0, 0.0, 1.0, 9998.0, 9999.0, 99999.0] {
            assert_eq!(longer(special, 4.0, 9000.0), special);
        }
        assert_eq!(longer(999.0, 4.0, 900.0), 999.0);
    }

    #[test]
    fn they_never_become_never() {
        assert_eq!(longer(3500.0, 8.0, 9000.0), LONGEST);
        assert_eq!(longer(500.0, 8.0, 900.0), 899.0);
    }
}
