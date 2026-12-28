//! Signals and locks that behave like those of Windows but live in 32 bits of memory: making one, throwing it away, and
//! using it while nobody has to wait costs no call into the operating system.
use std::sync::atomic::{
    AtomicU32,
    Ordering::{AcqRel, Acquire, Relaxed, Release, SeqCst},
};

use crate::sleep::{Until, thread, wake_all, wake_one, while_it_is};

/// Stays on until it is turned off, for all who wait (a manual reset event).
#[repr(transparent)]
pub struct Signal(AtomicU32);

impl Signal {
    const ON: u32 = 1;
    /// Somebody sleeps.
    const WAITED: u32 = 2;
    /// The rest counts how often it was turned on. Whoever waited at that moment may go on, even if it is turned off
    /// again before they are awake.
    const TURN: u32 = 4;

    pub fn new(on: bool) -> Self {
        // Every signal starts at another count, so that a thread that wakes up late can't mistake a new one, in the place
        // of the one it waited for, for the old one.
        static NEXT: AtomicU32 = AtomicU32::new(0);
        Self(AtomicU32::new(NEXT.fetch_add(0x9E37_79B4, Relaxed) & !3 | on as u32))
    }

    pub fn turn_on(&self) {
        let mut now = self.0.load(Relaxed);
        // Writes also if it is on already: whoever turns it off after this must see what was done before.
        while let Err(other) = {
            let next = if now & Self::ON != 0 { now } else { (now.wrapping_add(Self::TURN) | Self::ON) & !Self::WAITED };
            self.0.compare_exchange_weak(now, next, SeqCst, Relaxed)
        } {
            now = other;
        }
        // From here on the signal may be gone, if the one who waited threw it away.
        if now & (Self::ON | Self::WAITED) == Self::WAITED {
            wake_all(&self.0);
        }
    }

    pub fn turn_off(&self) {
        self.0.fetch_and(!Self::ON, SeqCst);
    }

    pub fn is_on(&self) -> bool {
        self.0.load(Acquire) & Self::ON != 0
    }

    /// False if the time was over first.
    pub fn wait(&self, until: Until) -> bool {
        let mut now = self.0.load(Acquire);
        let turn = now & !(Self::ON | Self::WAITED);
        loop {
            if now & Self::ON != 0 || now & !Self::WAITED != turn {
                return true;
            }
            if until.over() {
                return false;
            }
            if now & Self::WAITED == 0
                && let Err(other) = self.0.compare_exchange(now, now | Self::WAITED, SeqCst, Acquire)
            {
                now = other;
                continue;
            }
            while_it_is(&self.0, now | Self::WAITED, until);
            now = self.0.load(Acquire);
        }
    }
}

/// Lets one thread through for each time it is turned on (an auto reset event).
#[repr(transparent)]
pub struct Gate(AtomicU32);

impl Gate {
    const ON: u32 = 1 << 31;
    /// Threads that wait and weren't let through yet.
    const WAITS: u32 = 1;
    const WAITING: u32 = 0x7FFF;
    /// How many of those that slept may go.
    const PASS: u32 = 1 << 16;
    const PASSES: u32 = 0x7FFF << 16;

    pub fn new(on: bool) -> Self {
        Self(AtomicU32::new(if on { Self::ON } else { 0 }))
    }

    pub fn turn_on(&self) {
        let mut now = self.0.load(Relaxed);
        while let Err(other) = {
            let next = if now & Self::WAITING != 0 { now - Self::WAITS + Self::PASS } else { now | Self::ON };
            self.0.compare_exchange_weak(now, next, SeqCst, Relaxed)
        } {
            now = other;
        }
        if now & Self::WAITING != 0 {
            wake_one(&self.0);
        }
    }

    pub fn try_pass(&self) -> bool {
        self.0.load(Relaxed) & Self::ON != 0 && self.0.fetch_and(!Self::ON, SeqCst) & Self::ON != 0
    }

    pub fn wait(&self, until: Until) -> bool {
        let mut now = self.0.load(Relaxed);
        while let Err(other) = {
            let next = if now & Self::ON != 0 { now & !Self::ON } else { now + Self::WAITS };
            self.0.compare_exchange_weak(now, next, SeqCst, Relaxed)
        } {
            now = other;
        }
        if now & Self::ON != 0 {
            return true;
        }
        now = self.0.load(Acquire);
        loop {
            let over = now & Self::PASSES == 0 && until.over();
            let next = if now & Self::PASSES != 0 {
                now - Self::PASS
            } else if over {
                now - Self::WAITS
            } else {
                while_it_is(&self.0, now, until);
                now = self.0.load(Acquire);
                continue;
            };
            match self.0.compare_exchange_weak(now, next, SeqCst, Acquire) {
                Ok(_) => return !over,
                Err(other) => now = other,
            }
        }
    }
}

/// Counts, and makes threads wait at 0.
#[repr(transparent)]
pub struct Semaphore(AtomicU32);

impl Semaphore {
    const WAITED: u32 = 1 << 31;

    pub fn new(count: u32) -> Self {
        Self(AtomicU32::new(count & !Self::WAITED))
    }

    /// False, and nothing changes, if there would be more than `most`.
    pub fn give(&self, count: u32, most: u32) -> bool {
        let mut now = self.0.load(Relaxed);
        loop {
            if (now & !Self::WAITED).saturating_add(count) > most || count == 0 {
                return false;
            }
            match self.0.compare_exchange_weak(now, (now & !Self::WAITED) + count, SeqCst, Relaxed) {
                Ok(_) => break,
                Err(other) => now = other,
            }
        }
        if now & Self::WAITED != 0 {
            wake_all(&self.0);
        }
        true
    }

    pub fn try_take(&self) -> bool {
        let mut now = self.0.load(Relaxed);
        while now & !Self::WAITED != 0 {
            match self.0.compare_exchange_weak(now, now - 1, SeqCst, Relaxed) {
                Ok(_) => return true,
                Err(other) => now = other,
            }
        }
        false
    }

    pub fn take(&self, until: Until) -> bool {
        loop {
            if self.try_take() {
                return true;
            }
            if until.over() {
                return false;
            }
            if self.0.compare_exchange(0, Self::WAITED, SeqCst, Relaxed).map_or_else(|now| now == Self::WAITED, |_| true) {
                while_it_is(&self.0, Self::WAITED, until);
            }
        }
    }
}

/// Many readers or one writer. A reader never waits for a writer that only waits itself, so a thread may read twice.
#[repr(transparent)]
pub struct ReadWrite(AtomicU32);

impl ReadWrite {
    const WRITES: u32 = 1 << 31;
    const WAITED: u32 = 1 << 30;
    const READERS: u32 = !(Self::WRITES | Self::WAITED);

    #[allow(clippy::new_without_default)]
    pub fn new() -> Self {
        Self(AtomicU32::new(0))
    }

    /// Takes it as soon as nothing of `blocked` is there. False if the time was over first.
    fn take(&self, blocked: u32, add: u32, until: Option<Until>) -> bool {
        let mut now = self.0.load(Relaxed);
        loop {
            if now & blocked == 0 {
                match self.0.compare_exchange_weak(now, now + add, Acquire, Relaxed) {
                    Ok(_) => return true,
                    Err(other) => now = other,
                }
                continue;
            }
            let Some(until) = until else { return false };
            if until.over() {
                return false;
            }
            if now & Self::WAITED == 0
                && let Err(other) = self.0.compare_exchange(now, now | Self::WAITED, AcqRel, Relaxed)
            {
                now = other;
                continue;
            }
            while_it_is(&self.0, now | Self::WAITED, until);
            now = self.0.load(Relaxed);
        }
    }

    pub fn read(&self, until: Until) -> bool {
        self.take(Self::WRITES, 1, Some(until))
    }

    pub fn try_read(&self) -> bool {
        self.take(Self::WRITES, 1, None)
    }

    pub fn write(&self, until: Until) -> bool {
        self.take(Self::WRITES | Self::READERS, Self::WRITES, Some(until))
    }

    pub fn try_write(&self) -> bool {
        self.take(Self::WRITES | Self::READERS, Self::WRITES, None)
    }

    pub fn end_read(&self) {
        let before = self.0.fetch_sub(1, Release);
        // The last one: whoever writes next may be asleep.
        if before & Self::READERS == 1 && before & Self::WAITED != 0 && self.0.fetch_and(!Self::WAITED, Relaxed) & Self::WAITED != 0 {
            wake_all(&self.0);
        }
    }

    pub fn end_write(&self) {
        if self.0.fetch_and(!(Self::WRITES | Self::WAITED), Release) & Self::WAITED != 0 {
            wake_all(&self.0);
        }
    }
}

/// One thread at a time, which may take it several times.
#[repr(C)]
pub struct Mutex {
    owner: AtomicU32,
    /// How often its owner took it on top, in the lower 16 bits. The upper ones are left alone.
    again: AtomicU32,
}

impl Mutex {
    /// In the owner's number, which is a multiple of 4.
    const WAITED: u32 = 1;

    /// `mark` can be anything with nothing in its lower 16 bits, to know a mutex by.
    pub fn new(mark: u32) -> Self {
        Self { owner: AtomicU32::new(0), again: AtomicU32::new(mark) }
    }

    fn mine(&self, me: u32) -> bool {
        let mine = self.owner.load(Relaxed) & !Self::WAITED == me;
        if mine {
            self.again.store(self.again.load(Relaxed) + 1, Relaxed);
        }
        mine
    }

    pub fn try_lock(&self) -> bool {
        let me = thread();
        self.mine(me) || self.owner.compare_exchange(0, me, Acquire, Relaxed).is_ok()
    }

    pub fn lock(&self, until: Until) -> bool {
        let me = thread();
        if self.mine(me) || self.owner.compare_exchange(0, me, Acquire, Relaxed).is_ok() {
            return true;
        }
        let mut slept = false;
        loop {
            let now = self.owner.load(Relaxed);
            if now == 0 {
                // Others may still sleep, so the next unlock has to wake.
                if self.owner.compare_exchange(0, me | Self::WAITED, Acquire, Relaxed).is_ok() {
                    return true;
                }
                continue;
            }
            if until.over() {
                // The unlock may have woken this thread, just as it gave up. Then it is the turn of the next.
                if slept {
                    wake_one(&self.owner);
                }
                return false;
            }
            if now & Self::WAITED != 0 || self.owner.compare_exchange(now, now | Self::WAITED, Relaxed, Relaxed).is_ok() {
                while_it_is(&self.owner, now | Self::WAITED, until);
                slept = true;
            }
        }
    }

    /// False if another thread has it.
    pub fn unlock(&self) -> bool {
        if self.owner.load(Relaxed) & !Self::WAITED != thread() {
            return false;
        }
        let again = self.again.load(Relaxed);
        if again & 0xFFFF != 0 {
            self.again.store(again - 1, Relaxed);
        } else if self.owner.swap(0, Release) & Self::WAITED != 0 {
            wake_one(&self.owner);
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use std::{
        cell::UnsafeCell,
        sync::{Arc, atomic::AtomicUsize},
        thread as threads,
        time::{Duration, Instant},
    };

    use super::*;

    fn soon() -> Until {
        Until::from_micros(20_000)
    }

    #[test]
    fn signal_basics() {
        let s = Signal::new(false);
        assert!(!s.is_on() && !s.wait(Until::from_micros(0)));
        let start = Instant::now();
        assert!(!s.wait(soon()));
        assert!(start.elapsed() >= Duration::from_millis(20));
        s.turn_on();
        assert!(s.is_on() && s.wait(Until::Never) && s.wait(Until::Never));
        s.turn_off();
        assert!(!s.is_on());
        assert!(Signal::new(true).is_on());
    }

    /// A signal that is turned off right after it was turned on still lets everybody go who waited.
    #[test]
    fn signal_pulse_frees_all() {
        for _ in 0..300 {
            let (s, asleep) = (Arc::new(Signal::new(false)), Arc::new(AtomicUsize::new(0)));
            let waiting: Vec<_> = (0..4)
                .map(|_| {
                    let (s, asleep) = (s.clone(), asleep.clone());
                    threads::spawn(move || {
                        asleep.fetch_add(1, SeqCst);
                        s.wait(Until::from_micros(2_000_000))
                    })
                })
                .collect();
            while asleep.load(SeqCst) < 4 || s.0.load(SeqCst) & Signal::WAITED == 0 {
                threads::yield_now();
            }
            threads::sleep(Duration::from_micros(300));
            s.turn_on();
            s.turn_off();
            assert!(waiting.into_iter().all(|t| t.join().unwrap()));
        }
    }

    /// Two threads that hand over to each other, as the engine's workers do.
    #[test]
    fn signal_ping_pong() {
        let s: Arc<[Signal; 2]> = Arc::new([Signal::new(false), Signal::new(false)]);
        let count = Arc::new(AtomicUsize::new(0));
        let run = |me: usize| {
            let (s, count) = (s.clone(), count.clone());
            threads::spawn(move || {
                for i in 0..100_000 {
                    if me == 0 {
                        s[1].turn_on();
                    }
                    assert!(s[me].wait(Until::from_micros(5_000_000)));
                    s[me].turn_off();
                    if me == 1 {
                        count.store(i, Relaxed);
                        s[0].turn_on();
                    } else {
                        assert_eq!(count.load(Relaxed), i);
                    }
                }
            })
        };
        let (a, b) = (run(0), run(1));
        a.join().unwrap();
        b.join().unwrap();
    }

    /// The one who waits throws the signal away and puts a new one in the same place.
    #[test]
    fn signal_can_be_thrown_away() {
        struct Place(UnsafeCell<Signal>);
        // SAFETY: only touched through the signal's own atomics.
        unsafe impl Sync for Place {}
        let place = Arc::new(Place(UnsafeCell::new(Signal::new(false))));
        let (turn, stop) = (Arc::new(AtomicUsize::new(0)), 50_000);
        let other = {
            let (place, turn) = (place.clone(), turn.clone());
            threads::spawn(move || {
                for i in 0..stop {
                    while turn.load(Acquire) <= i {
                        std::hint::spin_loop();
                    }
                    // SAFETY: the waiter keeps the place.
                    unsafe { (*place.0.get()).turn_on() };
                }
            })
        };
        for i in 0..stop {
            turn.store(i + 1, Release);
            // SAFETY: as above.
            unsafe {
                assert!((*place.0.get()).wait(Until::from_micros(5_000_000)), "{i}");
                (*place.0.get()).0.store(Signal::new(false).0.into_inner(), SeqCst);
            }
        }
        other.join().unwrap();
    }

    #[test]
    fn gate_lets_one_through_each_time() {
        let g = Arc::new(Gate::new(true));
        assert!(g.try_pass() && !g.try_pass() && !g.wait(soon()));
        g.turn_on();
        g.turn_on();
        assert!(g.wait(Until::Never) && !g.wait(Until::from_micros(1000)));
        assert_eq!(g.0.load(SeqCst), 0);
        let through = Arc::new(AtomicUsize::new(0));
        let waiting: Vec<_> = (0..6)
            .map(|_| {
                let (g, through) = (g.clone(), through.clone());
                threads::spawn(move || {
                    for _ in 0..20_000 {
                        assert!(g.wait(Until::from_micros(5_000_000)));
                        through.fetch_add(1, SeqCst);
                    }
                })
            })
            .collect();
        for _ in 0..120_000 {
            // Twice without anybody waiting would only count once, so wait for one.
            while g.0.load(SeqCst) & Gate::WAITING == 0 {
                threads::yield_now();
            }
            g.turn_on();
        }
        waiting.into_iter().for_each(|t| t.join().unwrap());
        assert_eq!((through.load(SeqCst), g.0.load(SeqCst)), (120_000, 0));
    }

    #[test]
    fn semaphore_counts() {
        let s = Arc::new(Semaphore::new(1));
        assert!(s.take(Until::Never) && !s.take(soon()));
        assert!(!s.give(3, 2) && s.give(2, 2) && s.try_take() && s.try_take() && !s.try_take());
        let takers: Vec<_> = (0..6)
            .map(|_| {
                let s = s.clone();
                threads::spawn(move || (0..20_000).for_each(|_| assert!(s.take(Until::from_micros(5_000_000)))))
            })
            .collect();
        (0..60_000).for_each(|_| assert!(s.give(2, 1 << 20)));
        takers.into_iter().for_each(|t| t.join().unwrap());
        assert_eq!(s.0.load(SeqCst) & !Semaphore::WAITED, 0);
    }

    struct Shared<L>(L, UnsafeCell<[usize; 2]>);
    // SAFETY: the lock under test guards the numbers.
    unsafe impl<L> Sync for Shared<L> {}
    // SAFETY: as above.
    unsafe impl<L> Send for Shared<L> {}

    #[test]
    fn readers_and_writers() {
        let l = Arc::new(Shared(ReadWrite::new(), UnsafeCell::new([0; 2])));
        assert!(l.0.read(Until::Never) && l.0.try_read() && !l.0.try_write() && !l.0.write(soon()));
        l.0.end_read();
        assert!(!l.0.try_write());
        l.0.end_read();
        assert!(l.0.try_write() && !l.0.try_read() && !l.0.read(soon()));
        l.0.end_write();
        let all: Vec<_> = (0..8)
            .map(|n| {
                let l = l.clone();
                threads::spawn(move || {
                    for i in 0..40_000 {
                        if (i + n) % 4 == 0 {
                            assert!(l.0.write(Until::from_micros(5_000_000)));
                            // SAFETY: nobody else is in.
                            let both = unsafe { &mut *l.1.get() };
                            both[0] += 1;
                            both[1] += 1;
                            l.0.end_write();
                        } else {
                            assert!(l.0.read(Until::from_micros(5_000_000)));
                            // SAFETY: only readers are in.
                            let both = unsafe { l.1.get().read_volatile() };
                            assert_eq!(both[0], both[1]);
                            l.0.end_read();
                        }
                    }
                })
            })
            .collect();
        all.into_iter().for_each(|t| t.join().unwrap());
        // SAFETY: all are done.
        assert_eq!(unsafe { *l.1.get() }, [80_000; 2]);
        assert_eq!(l.0.0.load(SeqCst) & !ReadWrite::WAITED, 0);
    }

    #[test]
    fn mutex_of_one_thread() {
        let l = Arc::new(Shared(Mutex::new(0x5300_0000), UnsafeCell::new([0; 2])));
        assert!(l.0.lock(Until::Never) && l.0.try_lock());
        let other = l.clone();
        threads::spawn(move || assert!(!other.0.try_lock() && !other.0.lock(soon()) && !other.0.unlock())).join().unwrap();
        assert!(l.0.unlock() && l.0.unlock() && !l.0.unlock());
        assert_eq!((l.0.owner.load(SeqCst), l.0.again.load(SeqCst)), (0, 0x5300_0000));
        let all: Vec<_> = (0..8)
            .map(|_| {
                let l = l.clone();
                threads::spawn(move || {
                    for i in 0..40_000 {
                        assert!(l.0.lock(Until::from_micros(5_000_000)));
                        if i % 3 == 0 {
                            assert!(l.0.lock(Until::Never) && l.0.unlock());
                        }
                        // SAFETY: nobody else is in.
                        unsafe { (*l.1.get())[0] += 1 };
                        assert!(l.0.unlock());
                    }
                })
            })
            .collect();
        all.into_iter().for_each(|t| t.join().unwrap());
        // SAFETY: all are done.
        assert_eq!(unsafe { (*l.1.get())[0] }, 320_000);
        assert_eq!((l.0.owner.load(SeqCst), l.0.again.load(SeqCst)), (0, 0x5300_0000));
    }
}
