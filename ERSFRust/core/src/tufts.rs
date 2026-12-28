//! Grass is drawn in clusters of tufts. For each cluster that the border of the picture crosses, the engine goes through all of
//! its tufts: whether the camera can see it, how far away it is. It sorts them by that and copies their places for the card.
//! There are tens of thousands of them in a frame, and this does the same work with fewer steps.
use std::arch::x86_64::{
    __m128, _MM_HINT_T0, _mm_add_ps, _mm_and_ps, _mm_cmplt_ps, _mm_loadu_ps, _mm_movehl_ps, _mm_movemask_ps, _mm_mul_ps, _mm_or_ps, _mm_prefetch,
    _mm_set1_ps, _mm_setr_ps, _mm_shuffle_ps, _mm_storeu_ps, _mm_sub_ps, _mm_unpackhi_ps,
};

pub type Row = [f32; 4];

/// One tuft as the engine keeps it.
#[repr(C)]
pub struct Tuft {
    /// Three kinds of matrices, and of each the one of this frame and the one before it, in turns.
    pub places: [*const Row; 6],
    pub now: i32,
    pub buffers: i32,
    pub parts: u32,
    pub unknown: u16,
    /// Not 0: it didn't move, so there is only the one of this frame.
    pub still: u8,
    pub more: [u8; 0x19],
}

const _: () = assert!(size_of::<Tuft>() == 0x58);

impl Tuft {
    fn before(&self) -> usize {
        let i = if self.still == 0 { self.now - 1 } else { self.now };
        (if i < 0 { i + self.buffers } else { i }) as usize
    }
}

/// What the camera sees: a box around it, and six planes that look outwards. Turned so that one step tests four planes.
pub struct Seen {
    least: __m128,
    most: __m128,
    x: [__m128; 2],
    y: [__m128; 2],
    z: [__m128; 2],
    w: [__m128; 2],
    radius: __m128,
}

impl Seen {
    pub fn new(planes: &[Row; 6], least: Row, most: Row, radius: f32) -> Self {
        // SAFETY: every x86-64 processor has these.
        unsafe {
            let turned = |k: usize| {
                let p = |i: usize| planes[i][k];
                [_mm_setr_ps(p(0), p(1), p(2), p(3)), _mm_setr_ps(p(4), p(5), p(4), p(5))]
            };
            Seen {
                least: _mm_loadu_ps(least.as_ptr()),
                most: _mm_loadu_ps(most.as_ptr()),
                x: turned(0),
                y: turned(1),
                z: turned(2),
                w: turned(3),
                radius: _mm_set1_ps(radius),
            }
        }
    }

    /// Whether a ball around this place reaches into the picture.
    #[inline(always)]
    pub fn sees(&self, at: __m128) -> bool {
        // SAFETY: as above.
        unsafe {
            let below = _mm_cmplt_ps(_mm_add_ps(at, self.radius), self.least);
            let above = _mm_cmplt_ps(self.most, _mm_sub_ps(at, self.radius));
            let (x, y, z) = (_mm_shuffle_ps::<0x00>(at, at), _mm_shuffle_ps::<0x55>(at, at), _mm_shuffle_ps::<0xAA>(at, at));
            let inside = |i: usize| {
                let d = _mm_add_ps(_mm_mul_ps(y, self.y[i]), self.w[i]);
                let d = _mm_add_ps(_mm_add_ps(d, _mm_mul_ps(x, self.x[i])), _mm_mul_ps(z, self.z[i]));
                _mm_cmplt_ps(d, self.radius)
            };
            _mm_movemask_ps(_mm_or_ps(below, above)) & 7 == 0 && _mm_movemask_ps(_mm_and_ps(inside(0), inside(1))) == 15
        }
    }
}

/// How many tufts ahead the memory is asked for: the places, and twice as far what says where they are.
const AHEAD: usize = 12;

/// Asks for something of up to 64 bytes, which can lie in two lines of the cache.
#[inline(always)]
fn ask<T>(at: *const T, size: usize) {
    // SAFETY: only a hint, the address may be anything.
    unsafe {
        _mm_prefetch::<_MM_HINT_T0>(at.cast());
        _mm_prefetch::<_MM_HINT_T0>(at.cast::<i8>().wrapping_add(size - 1));
    }
}

/// Puts the tufts that can be seen into `out`, the key in the upper half and the number in the lower. Returns how many.
///
/// # Safety
/// `tufts` has `count` of them with valid places, and `out` has room for as many.
#[inline(always)]
pub unsafe fn pick(tufts: *const Tuft, count: usize, seen: Option<&Seen>, mut key: impl FnMut(&__m128) -> u32, out: *mut u64) -> usize {
    let mut n = 0;
    // SAFETY: as the caller says.
    unsafe {
        let one = _mm_set1_ps(1.0);
        for i in 0..AHEAD.min(count) {
            ask(tufts.add(i), 0x40);
        }
        for i in 0..count {
            ask(tufts.wrapping_add(i + 2 * AHEAD), 0x40);
            if i + AHEAD < count {
                let next = &*tufts.add(i + AHEAD);
                ask(*next.places.as_ptr().add(next.now as usize), 0x30);
            }
            let tuft = &*tufts.add(i);
            let place = *tuft.places.as_ptr().add(tuft.now as usize);
            let row = |i: usize| _mm_loadu_ps(place.add(i).cast());
            // The last number of each row.
            let at = _mm_movehl_ps(_mm_unpackhi_ps(row(2), one), _mm_unpackhi_ps(row(0), row(1)));
            if seen.is_some_and(|s| !s.sees(at)) {
                continue;
            }
            if tuft.still == 0 {
                ask(*tuft.places.as_ptr().add(tuft.before()), 0x30);
            }
            *out.add(n) = u64::from(key(&at)) << 32 | i as u64;
            n += 1;
        }
    }
    n
}

/// Copies the places of the tufts in `order`, `rows` rows of each, one behind the other.
///
/// # Safety
/// The targets are null or have room, `order` comes from `pick`.
pub unsafe fn copy(tufts: *const Tuft, order: &[u64], rows: usize, now: [*mut Row; 3], before: [*mut Row; 3]) {
    // SAFETY: as the caller says.
    unsafe {
        let put = |to: *mut Row, from: *const Row| {
            for i in 0..rows {
                _mm_storeu_ps(to.add(i).cast(), _mm_loadu_ps(from.add(i).cast()));
            }
        };
        for (n, &entry) in order.iter().enumerate() {
            let tuft = &*tufts.add(entry as u32 as usize);
            let places = tuft.places.as_ptr();
            for (kind, &to) in now.iter().enumerate() {
                if !to.is_null() {
                    put(to.add(n * rows), *places.add(kind * 2 + tuft.now as usize));
                }
            }
            for (kind, &to) in before.iter().enumerate() {
                if !to.is_null() {
                    put(to.add(n * rows), *places.add(kind * 2 + tuft.before()));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The engine's own way.
    fn slow(planes: &[Row; 6], least: Row, most: Row, p: [f32; 3], r: f32) -> bool {
        (0..3).all(|k| !(p[k] + r < least[k]) && !(most[k] < p[k] - r))
            && planes.iter().all(|n| (n[1] * p[1] + n[3]) + n[0] * p[0] + n[2] * p[2] < r)
    }

    struct Dice(u32);

    impl Dice {
        fn next(&mut self) -> f32 {
            self.0 = self.0.wrapping_mul(1664525).wrapping_add(1013904223);
            (self.0 >> 8) as f32 / (1 << 24) as f32
        }

        fn between(&mut self, a: f32, b: f32) -> f32 {
            a + (b - a) * self.next()
        }
    }

    /// Looks along +z with 45 degrees to every side, from 1 to 100 m.
    const PLANES: [Row; 6] = {
        const S: f32 = std::f32::consts::FRAC_1_SQRT_2;
        [[S, 0.0, -S, 0.0], [-S, 0.0, -S, 0.0], [0.0, S, -S, 0.0], [0.0, -S, -S, 0.0], [0.0, 0.0, -1.0, 1.0], [0.0, 0.0, 1.0, -100.0]]
    };
    const LEAST: Row = [-100.0, -100.0, 1.0, 0.0];
    const MOST: Row = [100.0, 100.0, 100.0, 0.0];

    #[test]
    fn sees_what_the_engine_sees() {
        let mut dice = Dice(1);
        let mut some = [0; 2];
        for _ in 0..200_000 {
            let r = dice.between(0.1, 5.0);
            let p = [dice.between(-120.0, 120.0), dice.between(-120.0, 120.0), dice.between(-20.0, 120.0)];
            let seen = Seen::new(&PLANES, LEAST, MOST, r);
            let at = unsafe { _mm_setr_ps(p[0], p[1], p[2], 1.0) };
            let expected = slow(&PLANES, LEAST, MOST, p, r);
            assert_eq!(seen.sees(at), expected, "{p:?} {r}");
            some[usize::from(expected)] += 1;
        }
        assert!(some[0] > 10_000 && some[1] > 10_000, "{some:?}");
    }

    #[test]
    fn nowhere_is_never_seen() {
        let seen = Seen::new(&PLANES, LEAST, MOST, 1.0);
        assert!(!seen.sees(unsafe { _mm_setr_ps(f32::NAN, 0.0, 50.0, 1.0) }));
    }

    struct Meadow {
        _rows: Vec<Row>,
        tufts: Vec<Tuft>,
    }

    fn meadow(count: usize, parts: usize) -> Meadow {
        let mut dice = Dice(7);
        let rows: Vec<Row> = (0..count * 6 * parts * 3).map(|i| [i as f32, 1.0, 2.0, dice.between(-60.0, 60.0)]).collect();
        let tufts = (0..count)
            .map(|i| Tuft {
                places: std::array::from_fn(|k| &rows[(i * 6 + k) * parts * 3] as *const Row),
                now: (i % 2) as i32,
                buffers: 2,
                parts: parts as u32,
                unknown: 0,
                still: u8::from(i % 3 == 0),
                more: [0; 0x19],
            })
            .collect();
        Meadow { _rows: rows, tufts }
    }

    #[test]
    fn picks_and_copies_like_the_engine() {
        for (count, parts) in [(1, 1), (7, 2), (300, 1), (300, 3)] {
            let m = meadow(count, parts);
            let rows = parts * 3;
            let place = |t: &Tuft| {
                let p = unsafe { std::slice::from_raw_parts(t.places[t.now as usize], 3) };
                [p[0][3], p[1][3], p[2][3]]
            };
            let key = |p: [f32; 3]| (p[2] * 8.0 + 1000.0) as u32;
            // The slow way: all steps after each other.
            let mut expected: Vec<(u32, usize)> = (0..count)
                .filter(|&i| slow(&PLANES, LEAST, MOST, place(&m.tufts[i]), 2.0))
                .map(|i| (key(place(&m.tufts[i])), i))
                .collect();
            expected.sort();

            let seen = Seen::new(&PLANES, LEAST, MOST, 2.0);
            let mut order = vec![0u64; count];
            let get = |at: &__m128| key(unsafe { std::mem::transmute::<__m128, [f32; 4]>(*at) }[..3].try_into().unwrap());
            let n = unsafe { pick(m.tufts.as_ptr(), count, Some(&seen), get, order.as_mut_ptr()) };
            order.truncate(n);
            order.sort_unstable();
            let got: Vec<(u32, usize)> = order.iter().map(|e| ((e >> 32) as u32, *e as u32 as usize)).collect();
            assert_eq!(got, expected);

            let mut out = vec![vec![[0.0f32; 4]; n * rows]; 6];
            let targets: Vec<*mut Row> = out.iter_mut().map(|v| v.as_mut_ptr()).collect();
            let (now, before) = ([targets[0], targets[1], targets[2]], [targets[3], std::ptr::null_mut(), targets[5]]);
            unsafe { copy(m.tufts.as_ptr(), &order, rows, now, before) };
            for (k, &(_, i)) in expected.iter().enumerate() {
                let t = &m.tufts[i];
                let was = if t.still != 0 { t.now } else { 1 - t.now } as usize;
                for kind in 0..3 {
                    let from = |b: usize| unsafe { std::slice::from_raw_parts(t.places[kind * 2 + b], rows) };
                    assert_eq!(&out[kind][k * rows..][..rows], from(t.now as usize));
                    if kind != 1 {
                        assert_eq!(&out[3 + kind][k * rows..][..rows], from(was));
                    }
                }
            }
            assert!(out[4].iter().all(|r| *r == [0.0; 4]));
        }
    }

    #[test]
    fn without_a_test_all_are_picked() {
        let m = meadow(50, 1);
        let mut order = vec![0u64; 50];
        assert_eq!(unsafe { pick(m.tufts.as_ptr(), 50, None, |_| 3, order.as_mut_ptr()) }, 50);
        assert_eq!(order[49], 3 << 32 | 49);
    }
}
