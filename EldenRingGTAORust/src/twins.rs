//! Parser and matcher for FSS-style shader-twin tables.
//!
//! Format of `er_gtao_twins.bin` (verified against FSS v0.25):
//!   header : "ERGTATW1" (8) + version: u32 (1) + count: u32 (4)
//!   entry  : key: [u8; 16] + offset: u32 + replacement_len: u32 + original_len: u32
//!   data   : `count` contiguous DXBC 1.0 (SM6 / DXIL) shaders at `offset`
//!
//! Other FSS twin tables (`ERGLSTW1`, `ERPOMTW1`, ...) share the same 28-byte
//! record layout, so a custom `gtao_twins.bin` placed next to the DLL can swap
//! any other AO pass without rebuilding.

use std::path::Path;

use crate::config::Config;
use crate::logger;

const TWINS_BIN: &[u8] = include_bytes!("../assets/er_gtao_twins.bin");
/// Order matches the four entries in the embedded `er_gtao_twins.bin`.
const AO_NAMES: [&str; 4] = [
    "ScreenSpaceAO2_WithNormalReProj",
    "ScreenSpaceAO2_WithNormal",
    "ScreenSpaceAO2",
    "ScreenSpaceAO2_ReProj",
];

/// Last 8 bytes of the `HASH` chunk of each embedded DXBC.
const AO_HASH_TAIL: [[u8; 8]; 4] = [
    [0xfb, 0xe8, 0xf6, 0x34, 0xcc, 0x68, 0x21, 0x3f],
    [0x62, 0x0a, 0x79, 0xbb, 0x39, 0xc9, 0xea, 0x3f],
    [0x2b, 0x78, 0x20, 0x0a, 0x6e, 0x68, 0xeb, 0xe8],
    [0x49, 0xbe, 0xe4, 0x5b, 0x36, 0x3a, 0x25, 0xf3],
];

pub struct Twin {
    pub key: [u8; 16],
    pub replacement: Vec<u8>,
    pub replacement_len: u32,
    pub original_len: u32,
    pub name: String,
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

fn name_from_ildn(ildn: Option<&[u8]>, fallback: &str) -> String {
    let Some(ildn) = ildn else {
        return fallback.to_string();
    };
    let text = String::from_utf8_lossy(ildn);
    let clean: String = text.chars().filter(|c| !c.is_control()).collect();
    let base = clean.rsplit(['\\', '/']).next().unwrap_or(&clean).trim();
    let base = base.rsplit_once('.').map(|(s, _)| s).unwrap_or(base);
    if base.is_empty() {
        fallback.to_string()
    } else {
        base.to_string()
    }
}

fn parse_table(data: &[u8], label: &str) -> Vec<Twin> {
    let mut result = Vec::new();
    if data.len() < 16 || &data[5..8] != b"TW1" {
        logger::log(&format!("[gtao-rs] {} bad header magic", label));
        return result;
    }
    let version = u32_at(data, 8).unwrap_or(0);
    let count = u32_at(data, 12).unwrap_or(0) as usize;
    if version == 0 || version > 2 || count == 0 || count > 1024 || data.len() < 16 + count * 28 {
        logger::log(&format!("[gtao-rs] {} invalid table (v={} count={})", label, version, count));
        return result;
    }

    for i in 0..count {
        let base = 16 + i * 28;
        let mut key = [0u8; 16];
        key.copy_from_slice(&data[base..base + 16]);
        let offset = u32_at(data, base + 16).unwrap_or(0) as usize;
        let replacement_len = u32_at(data, base + 20).unwrap_or(0);
        let original_len = u32_at(data, base + 24).unwrap_or(0);
        let Some(blob) = data.get(offset..offset + replacement_len as usize) else {
            continue;
        };
        if blob.len() < 32 || &blob[0..4] != b"DXBC" {
            continue;
        }
        let (ildn, hash_tail, _) = dxbc_info(blob).unwrap_or((None, None, false));
        let name = name_from_ildn(ildn.as_deref(), AO_NAMES.get(i).copied().unwrap_or("UnknownAO"));
        let hash_tail = hash_tail.unwrap_or(AO_HASH_TAIL[i.min(3)]);
        result.push(Twin {
            key,
            replacement: blob.to_vec(),
            replacement_len,
            original_len,
            name,
            hash_tail,
        });
        logger::log(&format!(
            "[gtao-rs] twin[{}] key={:02x?} name={} dxbc={} bytes, vanilla={} bytes",
            i, key, result[i].name, replacement_len, original_len
        ));
    }
    result
}

/// Loads an external twin table if configured, otherwise the embedded GTAO table.
pub fn load_twins(cfg: &Config, dll_dir: &Path) -> Vec<Twin> {
    if let Some(file) = cfg.twins_file.as_deref() {
        let path = dll_dir.join(file);
        match std::fs::read(&path) {
            Ok(data) => {
                logger::log(&format!("[gtao-rs] loading external twin table '{}'", file));
                let twins = parse_table(&data, &file);
                if !twins.is_empty() {
                    return twins;
                }
            }
            Err(e) => logger::log(&format!("[gtao-rs] cannot read '{}': {}", file, e)),
        }
    }
    parse_table(TWINS_BIN, "embedded er_gtao_twins.bin")
}

/// Longest-name-first match, because "ScreenSpaceAO2" is a substring of
/// "ScreenSpaceAO2_ReProj" / "_WithNormal" / "_WithNormalReProj".
fn name_index(ildn: &[u8], twins: &[Twin]) -> Option<usize> {
    let text = String::from_utf8_lossy(ildn);
    let mut best: Option<(usize, usize)> = None;
    for (i, twin) in twins.iter().enumerate() {
        if twin.name.len() >= 4 && text.contains(&twin.name)
            && twin.name.len() > best.map(|(_, len)| len).unwrap_or(0)
        {
            best = Some((i, twin.name.len()));
        }
    }
    best.map(|(i, _)| i)
}

/// Returns the replacement DXBC and the twin index if the PS matches a variant.
pub fn find_replacement<'a>(
    ps: &[u8],
    twins: &'a [Twin],
    cfg: &Config,
) -> Option<(&'a [u8], usize)> {
    if ps.len() < 32 || &ps[0..4] != b"DXBC" {
        return None;
    }
    let (ildn, hash_tail, has_ao_constants) = dxbc_info(ps).unwrap_or((None, None, false));
    let idx_by_name = ildn.as_deref().and_then(|s| name_index(s, twins));
    let idx_by_hash = hash_tail.and_then(|h| twins.iter().position(|t| t.hash_tail == h));
    let is_ao = idx_by_name.is_some()
        || idx_by_hash.is_some()
        || has_ao_constants
        || ildn
            .as_deref()
            .map(|b| {
                let s = String::from_utf8_lossy(b).to_ascii_lowercase();
                s.contains("screen space ao") || s.contains("screenspaceao") || s.contains("gtao")
            })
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
    Some((twin.replacement.as_slice(), idx))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn embedded() -> Vec<Twin> {
        parse_table(TWINS_BIN, "embedded")
    }

    #[test]
    fn parses_all_four_twins() {
        let twins = embedded();
        assert_eq!(twins.len(), 4);
        assert_eq!(twins[0].replacement_len, 20971);
        assert_eq!(twins[0].original_len, 11175);
        for (i, twin) in twins.iter().enumerate() {
            assert_eq!(&twin.replacement[0..4], b"DXBC");
            assert_eq!(twin.replacement.len(), twin.replacement_len as usize);
            assert_eq!(twin.hash_tail, AO_HASH_TAIL[i]);
            assert_eq!(twin.name, AO_NAMES[i]);
        }
    }

    #[test]
    fn matches_all_four_variants() {
        let twins = embedded();
        let cfg = Config::default();
        for (i, twin) in twins.iter().enumerate() {
            let (replacement, idx) = find_replacement(&twin.replacement, &twins, &cfg).unwrap();
            assert_eq!(idx, i);
            assert_eq!(replacement, twin.replacement.as_slice());
        }
    }
}
