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
    #[allow(dead_code)]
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

/// 语义变体位：与中文面板勾选顺序一致。
/// bit0=基础 AO(ScreenSpaceAO2), bit1=带法线(WithNormal),
/// bit2=重投影(ReProj), bit3=带法线+重投影(WithNormalReProj)。
pub fn variant_bit(name: &str) -> u8 {
    if name.contains("WithNormalReProj") {
        1 << 3
    } else if name.contains("WithNormal") {
        1 << 1
    } else if name.contains("ReProj") {
        1 << 2
    } else {
        1 << 0
    }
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

pub(crate) fn name_from_ildn(ildn: Option<&[u8]>, fallback: &str) -> String {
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

pub(crate) fn parse_table(data: &[u8], label: &str) -> Vec<Twin> {
    let mut result = Vec::new();
    if data.len() < 16 || &data[5..8] != b"TW1" {
        logger::log(&format!("[ERRE] {} bad header magic", label));
        return result;
    }
    let version = u32_at(data, 8).unwrap_or(0);
    let count = u32_at(data, 12).unwrap_or(0) as usize;
    if version == 0 || version > 2 || count == 0 || count > 1024 || data.len() < 16 + count * 28 {
        logger::log(&format!("[ERRE] {} invalid table (v={} count={})", label, version, count));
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
        let hash_tail = hash_tail.unwrap_or_else(|| {
            if label.contains("gtao") && i < AO_HASH_TAIL.len() {
                AO_HASH_TAIL[i]
            } else {
                [0u8; 8]
            }
        });
        result.push(Twin {
            key,
            replacement: blob.to_vec(),
            replacement_len,
            original_len,
            name,
            hash_tail,
        });
        logger::log(&format!(
            "[ERRE] twin[{}] key={:02x?} name={} dxbc={} bytes, vanilla={} bytes",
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
                logger::log(&format!("[ERRE] loading external twin table '{}'", file));
                let twins = parse_table(&data, &file);
                if !twins.is_empty() {
                    return twins;
                }
            }
            Err(e) => logger::log(&format!("[ERRE] cannot read '{}': {}", file, e)),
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

/// 运行时匹配过滤条件（由中文设置面板控制）。
#[derive(Clone, Copy)]
pub struct MatchFilter {
    /// 仅当原版着色器长度与 twin 表记录的 `original_len` 相符时才替换。
    /// 这样可以跳过游戏低/中画质档的轻量 AO 变体，让游戏内 AO 质量选项恢复生效。
    pub exact_twin_length: bool,
    /// 自定义模式下的原版着色器最小字节数；0 表示不限。
    pub min_vanilla_bytes: u32,
    /// 四个变体的启用位掩码。
    pub variant_mask: u8,
    /// `exact_twin_length` 模式的字节容差。
    pub length_tolerance: u32,
}

impl MatchFilter {
    #[allow(dead_code)]
    pub fn from_config(cfg: &Config) -> Self {
        Self {
            exact_twin_length: cfg.exact_twin_length,
            min_vanilla_bytes: cfg.min_vanilla_bytes,
            variant_mask: cfg.variant_mask,
            length_tolerance: 32,
        }
    }
}

/// 匹配结果：替换 / 是 AO 但被过滤跳过 / 非 AO 着色器。
pub enum MatchOutcome<'a> {
    #[allow(dead_code)]
    Replace(&'a [u8], usize),
    Filtered,
    NotAo,
}

/// 记录被过滤的 AO 着色器（同一 variant + 长度只记一次），方便确认
/// 游戏在哪个画质档实际加载了哪个变体。
fn log_skip(idx: usize, len: usize, name: &str, reason: &str) {
    use std::sync::Mutex;
    static SEEN: Mutex<Vec<(usize, usize)>> = Mutex::new(Vec::new());
    let Ok(mut seen) = SEEN.lock() else { return };
    let key = (idx, len);
    if seen.contains(&key) {
        return;
    }
    if seen.len() < 64 {
        seen.push(key);
    }
    drop(seen);
    logger::log(&format!(
        "[ERRE] skip PS len={} variant={} ({}) reason={}",
        len, idx, name, reason
    ));
}

/// Returns the replacement DXBC and the twin index if the PS matches a variant
/// and passes the runtime filter.
pub fn find_replacement_filtered<'a>(
    ps: &[u8],
    twins: &'a [Twin],
    cfg: &Config,
    filter: MatchFilter,
) -> MatchOutcome<'a> {
    if ps.len() < 32 || &ps[0..4] != b"DXBC" {
        return MatchOutcome::NotAo;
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
        return MatchOutcome::NotAo;
    }
    if !is_ao {
        return MatchOutcome::NotAo;
    }

    let idx = if let Some(i) = idx_by_name.or(idx_by_hash) {
        logger::log(&format!(
            "[ERRE] matched variant {} by {}",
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

    let Some(idx) = idx else {
        return MatchOutcome::NotAo;
    };
    let Some(twin) = twins.get(idx) else {
        return MatchOutcome::NotAo;
    };
    if filter.variant_mask & variant_bit(&twin.name) == 0 {
        log_skip(idx, ps.len(), &twin.name, "mask");
        return MatchOutcome::Filtered;
    }

    // 关键：只替换 twin 表记录的原版高画质 AO 着色器，跳过低画质档。
    if filter.exact_twin_length {
        let tol = filter.length_tolerance as i64;
        let matches_original = (twin.original_len as i64 - ps.len() as i64).abs() <= tol;
        let matches_replacement = (twin.replacement_len as i64 - ps.len() as i64).abs() <= tol;
        if !matches_original && !matches_replacement {
            log_skip(idx, ps.len(), &twin.name, "length");
            return MatchOutcome::Filtered;
        }
    } else if filter.min_vanilla_bytes > 0 && (ps.len() as u32) < filter.min_vanilla_bytes {
        log_skip(idx, ps.len(), &twin.name, "min_length");
        return MatchOutcome::Filtered;
    }

    logger::log(&format!(
        "[ERRE] replace PS len={} variant={} -> {} ({} bytes)",
        ps.len(),
        idx,
        twin.name,
        twin.replacement.len()
    ));
    MatchOutcome::Replace(twin.replacement.as_slice(), idx)
}

#[allow(dead_code)]
pub fn find_replacement<'a>(
    ps: &[u8],
    twins: &'a [Twin],
    cfg: &Config,
) -> Option<(&'a [u8], usize)> {
    match find_replacement_filtered(ps, twins, cfg, MatchFilter::from_config(cfg)) {
        MatchOutcome::Replace(b, i) => Some((b, i)),
        _ => None,
    }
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
        let mut cfg = Config::default();
        cfg.variant_mask = 0x0f;
        for (i, twin) in twins.iter().enumerate() {
            let (replacement, idx) = find_replacement(&twin.replacement, &twins, &cfg).unwrap();
            assert_eq!(idx, i);
            assert_eq!(replacement, twin.replacement.as_slice());
        }
    }

    #[test]
    fn default_mask_only_replaces_highest_variant() {
        let twins = embedded();
        let cfg = Config::default();
        assert_eq!(cfg.variant_mask, 0x08);
        for (i, twin) in twins.iter().enumerate() {
            let outcome = find_replacement_filtered(
                &twin.replacement,
                &twins,
                &cfg,
                MatchFilter::from_config(&cfg),
            );
            assert_eq!(
                matches!(outcome, MatchOutcome::Replace(..)),
                i == 0,
                "variant {} ({}) should {}",
                i,
                twin.name,
                if i == 0 { "replace" } else { "be filtered" }
            );
        }
    }
}
