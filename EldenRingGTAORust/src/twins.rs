//! Parser and matcher for the extracted GTAO shader-twin table.
//!
//! Format of `er_gtao_twins.bin` (verified against FSS v0.25):
//!   header : "ERGTATW1" (8) + version: u32 (1) + count: u32 (4)
//!   entry  : key: [u8; 16] + offset: u32 + replacement_len: u32 + original_len: u32
//!   data   : `count` contiguous DXBC 1.0 (SM6 / DXIL) pixel shaders at `offset`
//!
//! The shader names recovered from each blob's ILDN chunk are:
//!   0: PostProcess\ScreenSpaceAO2_WithNormalReProj
//!   1: PostProcess\ScreenSpaceAO2_WithNormal
//!   2: PostProcess\ScreenSpaceAO2
//!   3: PostProcess\ScreenSpaceAO2_ReProj

use crate::config::Config;
use crate::logger;

const TWINS_BIN: &[u8] = include_bytes!("../assets/er_gtao_twins.bin");
const HEADER_MAGIC: &[u8; 8] = b"ERGTATW1";

/// Order matches the four entries in `er_gtao_twins.bin`.
const AO_NAMES: [&str; 4] = [
    "ScreenSpaceAO2_WithNormalReProj",
    "ScreenSpaceAO2_WithNormal",
    "ScreenSpaceAO2",
    "ScreenSpaceAO2_ReProj",
];

/// Last 8 bytes of the `HASH` chunk of each DXBC in the twin table.
const AO_HASH_TAIL: [[u8; 8]; 4] = [
    [0xfb, 0xe8, 0xf6, 0x34, 0xcc, 0x68, 0x21, 0x3f],
    [0x62, 0x0a, 0x79, 0xbb, 0x39, 0xc9, 0xea, 0x3f],
    [0x2b, 0x78, 0x20, 0x0a, 0x6e, 0x68, 0xeb, 0xe8],
    [0x49, 0xbe, 0xe4, 0x5b, 0x36, 0x3a, 0x25, 0xf3],
];

#[allow(dead_code)]
pub struct Twin {
    pub key: [u8; 16],
    pub replacement: &'static [u8],
    pub replacement_len: u32,
    pub original_len: u32,
    pub name: &'static str,
    pub hash_tail: [u8; 8],
}

fn u32_at(data: &[u8], off: usize) -> Option<u32> {
    let bytes = data.get(off..off + 4)?;
    Some(u32::from_le_bytes(bytes.try_into().ok()?))
}

/// Walk DXBC chunks and return (ILDN text, HASH tail, STAT contains AO constants).
pub fn dxbc_info(blob: &[u8]) -> Option<(Option<Vec<u8>>, Option<[u8; 8]>, bool)> {
    if blob.len() < 32 || &blob[0..4] != b"DXBC" {
        return None;
    }
    let nchunk = u32_at(blob, 28)? as usize;
    if nchunk == 0 || nchunk > 32 {
        return None;
    }
    let mut ildn = None;
    let mut hash_tail = None;
    let mut has_ao_constants = false;

    for i in 0..nchunk {
        let Some(off) = u32_at(blob, 32 + i * 4) else { break };
        let off = off as usize;
        let Some(size) = u32_at(blob, off + 4) else { continue };
        let size = size as usize;
        let Some(body) = blob.get(off + 8..off + size) else { continue };
        match &blob[off..off + 4] {
            b"ILDN" => ildn = Some(body.to_vec()),
            b"HASH" => {
                if body.len() >= 8 {
                    let mut tail = [0u8; 8];
                    tail.copy_from_slice(&body[body.len() - 8..]);
                    hash_tail = Some(tail);
                }
            }
            b"STAT" => {
                has_ao_constants = body
                    .windows(14)
                    .any(|w| w == b"g_ExternalAOTex" || w == b"g_vAOScaleOffs");
            }
            _ => {}
        }
    }
    Some((ildn, hash_tail, has_ao_constants))
}

pub fn load_twins() -> Vec<Twin> {
    let mut result = Vec::new();
    if TWINS_BIN.len() < 16 || &TWINS_BIN[0..8] != HEADER_MAGIC {
        logger::log("[gtao-rs] er_gtao_twins.bin embedded header invalid");
        return result;
    }
    let version = u32_at(TWINS_BIN, 8).unwrap_or(0);
    let count = u32_at(TWINS_BIN, 12).unwrap_or(0) as usize;
    if version != 1 || count == 0 || count > 64 || TWINS_BIN.len() < 16 + count * 28 {
        logger::log("[gtao-rs] er_gtao_twins.bin embedded table invalid");
        return result;
    }

    for i in 0..count {
        let base = 16 + i * 28;
        let mut key = [0u8; 16];
        key.copy_from_slice(&TWINS_BIN[base..base + 16]);
        let offset = u32_at(TWINS_BIN, base + 16).unwrap_or(0) as usize;
        let replacement_len = u32_at(TWINS_BIN, base + 20).unwrap_or(0);
        let original_len = u32_at(TWINS_BIN, base + 24).unwrap_or(0);
        let Some(blob) = TWINS_BIN.get(offset..offset + replacement_len as usize) else {
            continue;
        };
        if &blob[0..4] != b"DXBC" {
            continue;
        }
        let (_, hash_tail, _) = dxbc_info(blob).unwrap_or((None, None, false));
        result.push(Twin {
            key,
            replacement: blob,
            replacement_len,
            original_len,
            name: AO_NAMES.get(i).copied().unwrap_or("ScreenSpaceAO2"),
            hash_tail: hash_tail.unwrap_or(AO_HASH_TAIL[i.min(3)]),
        });
        logger::log(&format!(
            "[gtao-rs] twin[{}] key={:02x?} dxbc={} bytes, vanilla={} bytes",
            i, key, replacement_len, original_len
        ));
    }
    result
}

fn name_index(ildn: &[u8]) -> Option<usize> {
    let text = String::from_utf8_lossy(ildn);
    // Longest-name-first: "ScreenSpaceAO2" is a substring of the other three names.
    let mut best: Option<(usize, usize)> = None;
    for (i, name) in AO_NAMES.iter().enumerate() {
        if text.contains(name) && name.len() > best.map(|(_, len)| len).unwrap_or(0) {
            best = Some((i, name.len()));
        }
    }
    best.map(|(i, _)| i)
}

/// Returns the replacement DXBC and the twin index if the PS matches an AO variant.
pub fn find_replacement(
    ps: &[u8],
    twins: &[Twin],
    cfg: &Config,
) -> Option<(&'static [u8], usize)> {
    if ps.len() < 32 || &ps[0..4] != b"DXBC" {
        return None;
    }
    let (ildn, hash_tail, has_ao_constants) = dxbc_info(ps).unwrap_or((None, None, false));
    let idx_by_name = ildn.as_deref().and_then(name_index);
    let idx_by_hash = hash_tail.and_then(|h| AO_HASH_TAIL.iter().position(|t| *t == h));
    let is_ao = idx_by_name.is_some()
        || idx_by_hash.is_some()
        || has_ao_constants
        || ildn
            .as_deref()
            .map(|b| String::from_utf8_lossy(b).contains("ScreenSpaceAO2"))
            .unwrap_or(false);

    if cfg.verify_ao_signature && !is_ao {
        return None;
    }

    let idx = if let Some(i) = idx_by_name.or(idx_by_hash) {
        logger::log(&format!(
            "[gtao-rs] matched variant {} by {}",
            i,
            if idx_by_name.is_some() { "ILDN name" } else { "DXBC HASH" }
        ));
        Some(i)
    } else if cfg.match_by_length {
        twins
            .iter()
            .position(|t| t.original_len as usize == ps.len())
            .or_else(|| twins.iter().position(|t| t.replacement_len as usize == ps.len()))
    } else {
        None
    };

    let idx = idx?;
    let twin = twins.get(idx)?;
    logger::log(&format!(
        "[gtao-rs] replace PS len={} variant={} -> {} ({} bytes)",
        ps.len(),
        idx,
        twin.name,
        twin.replacement.len()
    ));
    Some((twin.replacement, idx))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_all_four_twins() {
        let twins = load_twins();
        assert_eq!(twins.len(), 4);
        assert_eq!(twins[0].replacement_len, 20971);
        assert_eq!(twins[0].original_len, 11175);
        for (i, twin) in twins.iter().enumerate() {
            assert_eq!(&twin.replacement[0..4], b"DXBC");
            assert_eq!(twin.replacement.len(), twin.replacement_len as usize);
            assert_eq!(twin.hash_tail, AO_HASH_TAIL[i]);
            let (ildn, hash, _) = dxbc_info(twin.replacement).unwrap();
            assert_eq!(hash, Some(AO_HASH_TAIL[i]));
            assert!(String::from_utf8_lossy(&ildn.unwrap()).contains(AO_NAMES[i]));
        }
    }

    #[test]
    fn matches_all_four_variants() {
        let twins = load_twins();
        let cfg = Config::default();
        for (i, twin) in twins.iter().enumerate() {
            let (replacement, idx) = find_replacement(twin.replacement, &twins, &cfg).unwrap();
            assert_eq!(idx, i);
            assert_eq!(replacement, twin.replacement);
        }
    }
}
