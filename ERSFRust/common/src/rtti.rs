//! Finds a class of the game by its name. Every MSVC class with virtual functions has its name in the exe, and the
//! table of its functions refers to it.
use std::{collections::HashMap, sync::OnceLock};

use crate::module::game;

/// `CS::CSFlipper` is stored as `.?AVCSFlipper@CS@@`.
fn decorated(name: &str) -> String {
    let mut out = String::from(".?AV");
    for part in name.rsplit("::") {
        out.push_str(part);
        out.push('@');
    }
    out.push('@');
    out
}

/// Every class name with the addresses of its function tables, base class first.
fn tables() -> &'static HashMap<String, Vec<usize>> {
    static TABLES: OnceLock<HashMap<String, Vec<usize>>> = OnceLock::new();
    TABLES.get_or_init(|| {
        let game = game();
        let base = game.base;
        let u32_at = |address: usize| {
            // SAFETY: only used within the exe's sections, checked by the callers.
            unsafe { (address as *const u32).read_unaligned() }
        };
        // Type descriptors: two pointers, then the name.
        let mut names: HashMap<u32, String> = HashMap::new();
        for (start, data) in game.bytes(false) {
            let mut at = 0;
            while let Some(hit) = data.get(at..).and_then(|d| d.windows(4).position(|w| w == b".?AV" || w == b".?AU")) {
                let from = at + hit;
                let end = data[from..].iter().position(|b| *b == 0).unwrap_or(0);
                if from >= 16 && (from - 16 + start) % 8 == 0 {
                    let name = String::from_utf8_lossy(&data[from..from + end]).replacen(".?AU", ".?AV", 1);
                    names.insert((start + from - 16 - base) as u32, name);
                }
                at = from + end.max(4);
            }
        }
        let mut found: HashMap<String, Vec<(u32, usize)>> = HashMap::new();
        for (start, data) in game.bytes(false) {
            // A function table has a pointer to its locator in front.
            for (i, slot) in data.chunks_exact(8).enumerate() {
                let locator = usize::from_le_bytes(slot.try_into().unwrap_or_default());
                if locator % 4 != 0 || !game.contains(locator) || !game.contains(locator + 24) {
                    continue;
                }
                // The locator names itself in its last field.
                if u32_at(locator) == 1 && u32_at(locator + 20) as usize == locator - base {
                    if let Some(name) = names.get(&u32_at(locator + 12)) {
                        found.entry(name.clone()).or_default().push((u32_at(locator + 4), start + i * 8 + 8));
                    }
                }
            }
        }
        found
            .into_iter()
            .map(|(name, mut list)| {
                list.sort_unstable();
                (name, list.into_iter().map(|(_, table)| table).collect())
            })
            .collect()
    })
}

/// The function table of a class, written as in C++: `CS::CSFlipper`.
pub fn vtable(name: &str) -> Option<usize> {
    let found = tables().get(&decorated(name)).and_then(|t| t.first()).copied();
    if found.is_none() {
        crate::log!("class {name} not found");
    }
    found
}

/// The class name behind an object, for looking around.
pub fn class_of(object: usize) -> Option<String> {
    let table = crate::memory::read::<usize>(object)?;
    tables().iter().find(|(_, t)| t.contains(&table)).map(|(name, _)| name.clone())
}

pub fn class_names() -> impl Iterator<Item = (&'static String, &'static Vec<usize>)> {
    tables().iter()
}

#[cfg(test)]
mod tests {
    #[test]
    fn decorates_names() {
        assert_eq!(super::decorated("CS::CSFlipper"), ".?AVCSFlipper@CS@@");
        assert_eq!(super::decorated("CSFD4LocationAddParam"), ".?AVCSFD4LocationAddParam@@");
    }
}
