//! Functions that were built without optimisation, with the compiler's checks for mistakes. Each fills its frame on the stack
//! with a pattern before it does anything:
//!
//! ```text
//! mov rdi, rsp
//! mov ecx, COUNT
//! mov eax, 0xCCCCCCCC
//! rep stosd
//! ```
//!
//! The last instruction has to be started up by the processor, which takes longer than most of these functions themselves.
//! A few plain stores do the same.
use iced_x86::{Decoder, DecoderOptions, FlowControl};
use std::collections::HashMap;

pub const FILL: &str = "48 8B FC B9 ?? ?? ?? ?? B8 CC CC CC CC F3 AB";
pub const LENGTH: usize = 15;

/// The lowest part of a frame when the function calls others: room for the arguments of those. They write there first, so
/// what was there before is never seen.
const ARGUMENTS: usize = 32;
/// From here on the instruction is as fast as anything else.
const LARGE: usize = 512;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Frame {
    pub size: usize,
    pub calls: bool,
}

impl Frame {
    /// `code` starts with the fill and goes on for as long as the function can be.
    pub fn read(code: &[u8]) -> Option<Self> {
        let count = u32::from_le_bytes(code.get(4..8)?.try_into().ok()?);
        let mut calls = false;
        for i in Decoder::new(64, code.get(LENGTH..)?, DecoderOptions::NONE) {
            match i.flow_control() {
                FlowControl::Call | FlowControl::IndirectCall => {
                    calls = true;
                    break;
                }
                // Such functions have one way out, at their end.
                FlowControl::Return | FlowControl::Exception => break,
                _ => {}
            }
        }
        Some(Self { size: count as usize * 4, calls })
    }

    /// Where 16 bytes at a time have to go to cover what matters.
    fn stores(self) -> Vec<usize> {
        let from = if self.calls { ARGUMENTS } else { 0 };
        (from..self.size).step_by(16).map(|at| at.min(self.size - 16)).collect()
    }
}

/// Makes the replacements, and the code that they call.
pub struct Filler {
    /// Where the code will be.
    start: usize,
    pub code: Vec<u8>,
    known: HashMap<Frame, usize>,
}

/// movups [rsp + at], xmm5
fn store(code: &mut Vec<u8>, at: usize) {
    if at < 128 {
        code.extend([0x0F, 0x11, 0x6C, 0x24, at as u8]);
    } else {
        code.extend([0x0F, 0x11, 0xAC, 0x24]);
        code.extend((at as u32).to_le_bytes());
    }
}

impl Filler {
    pub fn new(start: usize) -> Self {
        Self { start, code: vec![0xCC; 16], known: HashMap::new() }
    }

    /// movups xmm5, [the pattern]. No function gets an argument in xmm5, and none expects it to keep its value.
    fn load(&self, code: &mut Vec<u8>, at: usize) -> Option<()> {
        let distance = i32::try_from(self.start.wrapping_sub(at + 7) as isize).ok()?;
        code.extend([0x0F, 0x10, 0x2D]);
        code.extend(distance.to_le_bytes());
        Some(())
    }

    /// What goes to `at` in place of the fill. None when it is better left alone.
    pub fn piece(&mut self, at: usize, frame: Frame) -> Option<[u8; LENGTH]> {
        if !(16..LARGE).contains(&frame.size) {
            return None;
        }
        let stores = frame.stores();
        let mut piece = Vec::with_capacity(LENGTH);
        match stores[..] {
            [] => {}
            [one] if one < 128 => {
                self.load(&mut piece, at)?;
                store(&mut piece, one);
            }
            _ => {
                let to = match self.known.get(&frame) {
                    Some(to) => *to,
                    None => {
                        let to = self.start + self.code.len();
                        let mut code = Vec::new();
                        self.load(&mut code, to)?;
                        // The address to return to lies below the frame.
                        stores.iter().for_each(|s| store(&mut code, s + 8));
                        code.push(0xC3);
                        code.resize(code.len().next_multiple_of(16), 0xCC);
                        self.code.extend(code);
                        self.known.insert(frame, to);
                        to
                    }
                };
                piece.push(0xE8);
                piece.extend(i32::try_from(to.wrapping_sub(at + 5) as isize).ok()?.to_le_bytes());
            }
        }
        // What is left does nothing, in as few instructions as possible.
        const NOTHING: [&[u8]; 4] =
            [&[0x0F, 0x1F, 0x00], &[0x0F, 0x1F, 0x44, 0, 0], &[0x66, 0x0F, 0x1F, 0x44, 0, 0], &[0x66, 0x0F, 0x1F, 0x84, 0, 0, 0, 0, 0]];
        match LENGTH - piece.len() {
            3 => piece.extend(NOTHING[0]),
            10 => [NOTHING[1], NOTHING[1]].iter().for_each(|n| piece.extend(*n)),
            15 => [NOTHING[3], NOTHING[2]].iter().for_each(|n| piece.extend(*n)),
            _ => return None,
        }
        piece.try_into().ok()
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    /// Memory for code, never given back.
    fn room(size: usize) -> usize {
        let at: usize;
        // SAFETY: the mmap call for new memory of its own.
        unsafe {
            std::arch::asm!("syscall", inlateout("rax") 9usize => at, in("rdi") 0, in("rsi") size, in("rdx") 7, in("r10") 0x22,
                in("r8") -1isize, in("r9") 0, out("rcx") _, out("r11") _)
        }
        assert!(at as isize > 0);
        at
    }

    fn original(size: usize) -> [u8; LENGTH] {
        let mut code = [0x48, 0x8B, 0xFC, 0xB9, 0, 0, 0, 0, 0xB8, 0xCC, 0xCC, 0xCC, 0xCC, 0xF3, 0xAB];
        code[4..8].copy_from_slice(&(size as u32 / 4).to_le_bytes());
        code
    }

    /// Runs `piece` in a function with a frame full of 0x11 and returns the frame, 64 bytes above it and 0 to 5 in the
    /// registers that arguments come in.
    fn run(at: usize, piece: [u8; LENGTH], size: usize) -> Vec<u8> {
        let mut code: Vec<u8> = vec![0x53, 0x55, 0x48, 0x89, 0xFB, 0x48, 0x89, 0xE5]; // push rbx; push rbp; mov rbx, rdi; mov rbp, rsp
        let whole = (size + 64) as u32;
        code.extend([0x48, 0x81, 0xEC]); // sub rsp, whole
        code.extend(whole.to_le_bytes());
        code.extend([0x48, 0x89, 0xE7, 0xB9]); // mov rdi, rsp; mov ecx, whole
        code.extend(whole.to_le_bytes());
        code.extend([0xB0, 0x11, 0xF3, 0xAA]); // mov al, 0x11; rep stosb
        assert!(code.len() <= 64);
        code.resize(64, 0x90);
        code.extend(piece);
        code.extend([0x48, 0x89, 0xE6, 0x48, 0x89, 0xDF, 0xB9]); // mov rsi, rsp; mov rdi, rbx; mov ecx, whole
        code.extend(whole.to_le_bytes());
        code.extend([0xF3, 0xA4, 0x48, 0x89, 0xEC, 0x5D, 0x5B, 0xC3]); // rep movsb; mov rsp, rbp; pop rbp; pop rbx; ret
        let mut out = vec![0u8; whole as usize];
        // SAFETY: our own room, large enough, and a function that keeps the rules.
        unsafe {
            std::ptr::copy_nonoverlapping(code.as_ptr(), at as *mut u8, code.len());
            std::mem::transmute::<usize, extern "sysv64" fn(*mut u8)>(at)(out.as_mut_ptr());
        }
        out
    }

    #[test]
    fn same_as_the_original() {
        let (at, helpers) = (room(0x1000), room(0x10000));
        let mut filler = Filler::new(helpers);
        for size in (16..LARGE).step_by(4) {
            for calls in [false, true] {
                let piece = filler.piece(at + 64, Frame { size, calls }).unwrap();
                // SAFETY: our own room.
                unsafe { std::ptr::copy_nonoverlapping(filler.code.as_ptr(), helpers as *mut u8, filler.code.len()) };
                let (theirs, ours) = (run(at, original(size), size), run(at, piece, size));
                assert!(theirs[..size].iter().all(|b| *b == 0xCC) && theirs[size..].iter().all(|b| *b == 0x11));
                let from = if calls { ARGUMENTS } else { 0 };
                assert_eq!(theirs[from.min(size)..], ours[from.min(size)..], "size {size}, calls {calls}");
            }
        }
        assert!(filler.code.len() < 0x10000);
    }

    #[test]
    fn reads_frames() {
        let mut code = original(48).to_vec();
        code.extend([0x48, 0x8B, 0x4C, 0x24, 0x40, 0xE8, 1, 0, 0, 0, 0xC3]);
        assert_eq!(Frame::read(&code), Some(Frame { size: 48, calls: true }));
        let mut code = original(32).to_vec();
        code.extend([0x48, 0x8B, 0x4C, 0x24, 0x40, 0xC3, 0xE8, 1, 0, 0, 0]);
        assert_eq!(Frame::read(&code), Some(Frame { size: 32, calls: false }));
    }

    #[test]
    fn leaves_large_ones() {
        assert_eq!(Filler::new(0).piece(0x1000, Frame { size: 1024, calls: true }), None);
        assert_eq!(Filler::new(0).piece(0x1000, Frame { size: 8, calls: false }), None);
    }
}
