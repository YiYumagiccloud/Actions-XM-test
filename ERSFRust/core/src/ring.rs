//! Shares out one piece of memory over and over, in a circle. What was given out comes back when the graphics card has reached
//! a certain number.
use std::collections::VecDeque;

struct Piece {
    /// Counted from the beginning of all times, not from the start of the circle.
    end: u64,
    /// The number that sets it free. Nobody knows it before the work for the card is written down.
    after: u64,
}

pub struct Ring {
    size: u64,
    /// Everything between these two is given out.
    from: u64,
    to: u64,
    pieces: VecDeque<Piece>,
    /// The number of the first one in `pieces`.
    first: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Taken {
    pub number: u64,
    /// In the memory.
    pub at: u64,
}

impl Ring {
    pub fn new(size: u64) -> Self {
        Self { size, from: 0, to: 0, pieces: VecDeque::new(), first: 0 }
    }

    /// Room in one piece, if there is some now.
    pub fn take(&mut self, bytes: u64, align: u64) -> Option<Taken> {
        let mut start = self.to.next_multiple_of(align);
        if start % self.size + bytes > self.size {
            start = start.next_multiple_of(self.size);
        }
        let end = start + bytes;
        if bytes > self.size || end - self.from > self.size {
            return None;
        }
        self.pieces.push_back(Piece { end, after: u64::MAX });
        self.to = end;
        Some(Taken { number: self.first + self.pieces.len() as u64 - 1, at: start % self.size })
    }

    /// It is free once the card has reached `after`.
    pub fn free_after(&mut self, taken: Taken, after: u64) {
        if let Some(piece) = taken.number.checked_sub(self.first).and_then(|i| self.pieces.get_mut(i as usize)) {
            piece.after = after;
        }
    }

    /// The card is this far.
    pub fn reached(&mut self, number: u64) {
        while let Some(piece) = self.pieces.front()
            && piece.after <= number
        {
            self.from = piece.end;
            self.pieces.pop_front();
            self.first += 1;
        }
        if self.pieces.is_empty() {
            self.from = self.to;
        }
    }

    /// What the card has to reach before there can be more room. None if nothing is given out, or if that isn't known yet.
    pub fn next(&self) -> Option<u64> {
        self.pieces.front().map(|p| p.after).filter(|after| *after != u64::MAX)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn goes_round() {
        let mut ring = Ring::new(1000);
        let a = ring.take(400, 1).unwrap();
        let b = ring.take(400, 1).unwrap();
        assert_eq!((a.at, b.at), (0, 400));
        assert_eq!(ring.take(300, 1), None);
        ring.free_after(b, 2);
        ring.reached(5);
        // The first one is still in use, so nothing behind it comes back.
        assert_eq!((ring.take(300, 1), ring.next()), (None, None));
        ring.free_after(a, 1);
        assert_eq!(ring.next(), Some(1));
        ring.reached(1);
        // Too little at the end, so it starts anew at the beginning.
        let c = ring.take(300, 1).unwrap();
        assert_eq!(c.at, 0);
        assert_eq!(ring.take(200, 1), None);
        ring.reached(2);
        assert_eq!(ring.take(200, 1).unwrap().at, 300);
    }

    #[test]
    fn aligns_and_refuses() {
        let mut ring = Ring::new(4096);
        assert_eq!(ring.take(5000, 1), None);
        ring.take(10, 512).unwrap();
        assert_eq!(ring.take(10, 512).unwrap().at, 512);
        assert_eq!(ring.take(4096, 512), None);
    }

    #[test]
    fn never_gives_the_same_twice() {
        let (mut ring, mut out, mut seed, mut card) = (Ring::new(1 << 16), VecDeque::new(), 1u64, 0u64);
        for step in 1..20000u64 {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            let bytes = 1 + (seed >> 33) % 9000;
            while out.front().is_some_and(|(_, _, after)| *after <= card) {
                out.pop_front();
            }
            ring.reached(card);
            match ring.take(bytes, 512) {
                Some(taken) => {
                    let (from, to) = (taken.at, taken.at + bytes);
                    assert!(to <= 1 << 16 && from % 512 == 0);
                    assert!(out.iter().all(|(a, b, _)| to <= *a || from >= *b), "step {step}");
                    ring.free_after(taken, step);
                    out.push_back((from, to, step));
                }
                None => card = ring.next().unwrap(),
            }
        }
    }
}
