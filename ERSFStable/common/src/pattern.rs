//! Finds code by its bytes. `??` stands for any byte: "48 8B 05 ?? ?? ?? ?? 48 85 C0".
#[cfg(windows)]
use crate::module::Image;

pub struct Pattern {
    bytes: Vec<Option<u8>>,
    /// The longest run without wildcards, which is searched for first.
    anchor: (usize, Vec<u8>),
}

impl Pattern {
    pub fn new(text: &str) -> Self {
        let bytes: Vec<Option<u8>> =
            text.split_whitespace().map(|b| u8::from_str_radix(b, 16).ok()).collect();
        let mut anchor = (0, 0);
        let mut at = 0;
        while at < bytes.len() {
            let len = bytes[at..].iter().take_while(|b| b.is_some()).count();
            if len > anchor.1 {
                anchor = (at, len);
            }
            at += len + 1;
        }
        let run = bytes[anchor.0..anchor.0 + anchor.1].iter().flatten().copied().collect();
        Self { bytes, anchor: (anchor.0, run) }
    }

    fn matches(&self, data: &[u8]) -> bool {
        data.len() >= self.bytes.len() && self.bytes.iter().zip(data).all(|(p, d)| p.is_none_or(|p| p == *d))
    }

    pub fn find_in(&self, data: &[u8]) -> Vec<usize> {
        let (offset, run) = &self.anchor;
        let mut found = Vec::new();
        if run.is_empty() {
            return found;
        }
        // The rarest byte would be best; the last of the run is good enough and never a prefix byte.
        let probe = run.len() - 1;
        let mut from = 0;
        while let Some(hit) = data.get(from + probe..).and_then(|rest| rest.iter().position(|b| *b == run[probe])) {
            let at = from + hit;
            if data[at..].starts_with(run) && at >= *offset && self.matches(&data[at - offset..]) {
                found.push(at - offset);
            }
            from = at + 1;
        }
        found
    }

    /// All places in the module's code.
    #[cfg(windows)]
    pub fn find_all(&self, image: &Image) -> Vec<usize> {
        image.bytes(true).flat_map(|(start, data)| self.find_in(data).into_iter().map(move |o| start + o)).collect()
    }
}

#[cfg(windows)]
/// The one place in the game's code with these bytes. None, and a line in the log, if there isn't exactly one.
pub fn find(what: &str, pattern: &str) -> Option<usize> {
    let game = crate::module::game();
    let found = Pattern::new(pattern).find_all(game);
    match found[..] {
        [one] => Some(one),
        _ => {
            crate::log!("{what}: the pattern is in {} places instead of one", found.len());
            None
        }
    }
}

/// The start of the function with this pattern in it.
#[cfg(windows)]
pub fn find_function(what: &str, pattern: &str) -> Option<usize> {
    let start = crate::module::function_start(find(what, pattern)?);
    if start.is_none() {
        crate::log!("{what}: the pattern isn't in a function");
    }
    start
}

/// The address a RIP-relative instruction refers to: `at` is where its 4-byte offset is, `end` how many bytes from
/// there to the next instruction (4 unless a constant follows).
pub fn relative(at: usize, end: usize) -> usize {
    // SAFETY: only called on code that a pattern matched.
    let offset = unsafe { (at as *const i32).read_unaligned() };
    (at + end).wrapping_add_signed(offset as isize)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_with_wildcards() {
        let data = [0x90, 0x48, 0x8B, 0x05, 1, 2, 3, 4, 0x48, 0x85, 0xC0, 0x48, 0x8B, 0x05, 9, 9, 9, 9, 0x48, 0x85, 0xC0];
        assert_eq!(Pattern::new("48 8B 05 ?? ?? ?? ?? 48 85 C0").find_in(&data), [1, 11]);
        assert_eq!(Pattern::new("?? 8B 05 01").find_in(&data), [1]);
        assert_eq!(Pattern::new("85 C0 00").find_in(&data), Vec::<usize>::new());
        assert_eq!(Pattern::new("48 85 C0").find_in(&data), [8, 18]);
    }
}
