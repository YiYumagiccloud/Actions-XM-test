//! The list of blocks with which the engine shares out memory of the graphics card. All blocks hang together in the order of
//! their addresses, the free ones among them also in a list of their own.
//!
//! The engine puts a block back by walking from it to the next free one on both sides, past everything that is in use. Here
//! the links of a free neighbour are used, and without one only the shorter way is walked.
use std::ptr::null_mut;

/// In `tag`. Others: in use, or the queue and the number of the work the block still waits for.
pub const FREE: u64 = u64::MAX;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Block {
    pub tag: u64,
    pub at: u64,
    pub before: *mut Block,
    pub after: *mut Block,
    pub free_before: *mut Block,
    /// For blocks that wait: the next one that waits.
    pub free_after: *mut Block,
}

pub const EMPTY: Block =
    Block { tag: 0, at: 0, before: null_mut(), after: null_mut(), free_before: null_mut(), free_after: null_mut() };

pub struct Given {
    /// The block it became part of, or itself.
    pub block: *mut Block,
    /// Bytes that are free now and weren't before.
    pub size: u64,
    /// How many blocks were looked at to find the free neighbours.
    pub steps: u32,
}

/// Makes a block free and joins it with free neighbours. `end` closes the circle, counts as free and has the address behind
/// the last block. `drop` takes back the memory of a `Block`.
///
/// # Safety
/// The block belongs to the circle, isn't free, and nobody else touches the circle meanwhile.
pub unsafe fn give_back(end: *mut Block, block: *mut Block, mut drop: impl FnMut(*mut Block)) -> Given {
    // SAFETY: as promised by the caller, all blocks of the circle are valid.
    unsafe {
        let size = (*(*block).after).at.wrapping_sub((*block).at);
        let (mut free_before, mut free_after) = (null_mut::<Block>(), null_mut::<Block>());
        let mut after = (*block).after;
        while (*after).tag == FREE && after != end {
            if free_before.is_null() {
                free_before = (*after).free_before;
            }
            free_after = (*after).free_after;
            let next = (*after).after;
            drop(after);
            after = next;
        }
        let mut block = block;
        while (*(*block).before).tag == FREE && (*block).before != end {
            let before = (*block).before;
            if free_after.is_null() {
                free_after = (*before).free_after;
            }
            free_before = (*before).free_before;
            *block = EMPTY;
            drop(block);
            block = before;
        }
        (*block).after = after;
        (*after).before = block;
        let mut steps = 0;
        if free_after.is_null() {
            let (mut up, mut down) = (after, (*block).before);
            loop {
                steps += 1;
                if (*up).tag == FREE {
                    (free_before, free_after) = ((*up).free_before, up);
                    break;
                }
                if (*down).tag == FREE {
                    (free_before, free_after) = (down, (*down).free_after);
                    break;
                }
                (up, down) = ((*up).after, (*down).before);
            }
        }
        (*free_before).free_after = block;
        (*block).free_before = free_before;
        (*block).free_after = free_after;
        (*free_after).free_before = block;
        (*block).tag = FREE;
        Given { block, size, steps }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// As the engine does it.
    unsafe fn original(end: *mut Block, block: *mut Block, mut drop: impl FnMut(*mut Block)) {
        unsafe {
            let mut after = (*block).after;
            while (*after).tag == FREE && after != end {
                let next = (*after).after;
                drop(after);
                after = next;
            }
            let mut block = block;
            while (*(*block).before).tag == FREE && (*block).before != end {
                let before = (*block).before;
                drop(block);
                block = before;
            }
            if after != (*block).after {
                (*block).after = after;
                (*after).before = block;
            }
            let mut up = (*block).after;
            while (*up).tag != FREE {
                up = (*up).after;
            }
            let mut down = (*block).before;
            while (*down).tag != FREE {
                down = (*down).before;
            }
            (*down).free_after = block;
            (*block).free_after = up;
            (*block).free_before = down;
            (*up).free_before = block;
            (*block).tag = FREE;
        }
    }

    struct Heap {
        end: *mut Block,
        used: Vec<*mut Block>,
        fresh: Vec<*mut Block>,
    }

    impl Heap {
        fn new(size: u64) -> Self {
            let make = || Box::into_raw(Box::new(EMPTY));
            let (end, all) = (make(), make());
            unsafe {
                *end = Block { tag: FREE, at: size, before: all, after: all, free_before: all, free_after: all };
                *all = Block { tag: FREE, at: 0, before: end, after: end, free_before: end, free_after: end };
            }
            Self { end, used: Vec::new(), fresh: Vec::new() }
        }

        /// First fit, as the engine does it; `front` leaves a free block in front, as it does for coarser addresses.
        fn take(&mut self, size: u64, front: u64) -> bool {
            unsafe {
                let mut b = (*self.end).free_after;
                while b != self.end {
                    if (*(*b).after).at - (*b).at >= size + front {
                        let (free_before, free_after) = ((*b).free_before, (*b).free_after);
                        let mut last = free_before;
                        let mut link = |new: *mut Block| {
                            (*last).free_after = new;
                            (*new).free_before = last;
                            last = new;
                        };
                        if front != 0 {
                            let new = self.fresh.pop().unwrap_or_else(|| Box::into_raw(Box::new(EMPTY)));
                            *new = Block { tag: FREE, at: (*b).at, before: (*b).before, after: b, ..EMPTY };
                            (*(*b).before).after = new;
                            (*b).before = new;
                            (*b).at += front;
                            link(new);
                        }
                        if (*(*b).after).at - (*b).at > size {
                            let new = self.fresh.pop().unwrap_or_else(|| Box::into_raw(Box::new(EMPTY)));
                            *new = Block { tag: FREE, at: (*b).at + size, before: b, after: (*b).after, ..EMPTY };
                            (*(*b).after).before = new;
                            (*b).after = new;
                            link(new);
                        }
                        link(free_after);
                        (*b).tag = FREE - 1;
                        self.used.push(b);
                        return true;
                    }
                    b = (*b).free_after;
                }
            }
            false
        }

        /// Both lists forwards and backwards, in addresses.
        fn picture(&self) -> [Vec<(u64, u64)>; 4] {
            let go = |next: fn(&Block) -> *mut Block| unsafe {
                let (mut list, mut b) = (Vec::new(), next(&*self.end));
                while b != self.end {
                    list.push(((*b).at, (*b).tag));
                    b = next(&*b);
                }
                list
            };
            [go(|b| b.before), go(|b| b.after), go(|b| b.free_before), go(|b| b.free_after)]
        }
    }

    #[test]
    fn same_as_the_engine() {
        let mut seed = 7u64;
        let mut random = move |n: u64| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed % n
        };
        for round in 0..60 {
            let (mut a, mut b) = (Heap::new(1 << 20), Heap::new(1 << 20));
            for _ in 0..3_000 {
                if random(100) < 52 + round % 5 {
                    let (size, front) = (1 + random(2000), if random(6) == 0 { 1 + random(50) } else { 0 });
                    assert_eq!(a.take(size, front), b.take(size, front));
                } else if !a.used.is_empty() {
                    let i = random(a.used.len() as u64) as usize;
                    let (x, y) = (a.used.swap_remove(i), b.used.swap_remove(i));
                    unsafe {
                        original(a.end, x, |b| a.fresh.push(b));
                        let before = b.fresh.len();
                        let given = give_back(b.end, y, |x| b.fresh.push(x));
                        assert_eq!((*given.block).tag, FREE);
                        assert_eq!(a.fresh.len() + before, b.fresh.len() + before);
                    }
                }
            }
            assert_eq!(a.picture(), b.picture());
            assert_eq!(a.picture()[0].iter().rev().copied().collect::<Vec<_>>(), a.picture()[1]);
            // Everything back: one block is left.
            while let (Some(x), Some(y)) = (a.used.pop(), b.used.pop()) {
                unsafe {
                    original(a.end, x, |_| ());
                    give_back(b.end, y, |_| ());
                }
            }
            assert_eq!((b.picture()[1].clone(), b.picture()[3].clone()), (vec![(0, FREE)], vec![(0, FREE)]));
        }
    }
}
