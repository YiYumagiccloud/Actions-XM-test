//! 固定材质 POM 替换表（`ERPOMFX1`）的解析与运行时匹配。
//!
//! 表格式（小端）：
//!   header : "ERPOMFX1" (8) + version: u32 (=1) + count: u32
//!   entry  : key1: u64 + key2: u64 + original_len: u32 + offset: u32
//!            + replacement_len: u32 + name_off: u32 + name_len: u16 + profile: u16
//!   names  : 以 UTF-8 存储的材质着色器基名（不含 `.ppo` / `.pdb` 后缀）
//!   data   : 每条记录对应的修补后 DXBC (SM6 / DXIL) 像素着色器
//!
//! 表中的替换着色器已由 FSS POM twin 改写而来：
//!   - 额外添加的 `pom.cbParam` 常量缓冲区已内联为编译期常量（3 档固定 profile）；
//!   - `pom.cbScene` 已重定位到原版 G-buffer 根签名使用的 space0 b8，
//!     因此不需要 FSS 的扩展根签名，可通过 ReShade `create_pipeline` 直接替换 PS。

use crate::logger;

const TABLE_MAGIC: &[u8; 8] = b"ERPOMFX1";
const ENTRY_SIZE: usize = 36;
const PROFILE_COUNT: u32 = 3;

/// 一个材质着色器在某个固定 profile 下的替换条目。
pub struct PomEntry {
    /// FSS 原始 twin 表的 16 字节 key（仅用于日志/身份标识）。
    #[allow(dead_code)]
    pub key: [u8; 16],
    pub original_len: u32,
    pub replacement_len: u32,
    pub replacement: Vec<u8>,
    /// 归一化后的材质着色器基名，例如 `M[Cave_Ore_001]_Gbuf`。
    pub name: String,
    pub profile: u16,
}

fn u16_at(data: &[u8], off: usize) -> Option<u16> {
    Some(u16::from_le_bytes(data.get(off..off + 2)?.try_into().ok()?))
}

fn u32_at(data: &[u8], off: usize) -> Option<u32> {
    Some(u32::from_le_bytes(data.get(off..off + 4)?.try_into().ok()?))
}

fn u64_at(data: &[u8], off: usize) -> Option<u64> {
    Some(u64::from_le_bytes(data.get(off..off + 8)?.try_into().ok()?))
}

/// 解析 `ERPOMFX1` 替换表；格式非法时返回空表并记录日志。
pub fn parse_table(data: &[u8], label: &str) -> Vec<PomEntry> {
    let mut result = Vec::new();
    if data.len() < 16 || data.get(0..8) != Some(TABLE_MAGIC.as_slice()) {
        logger::log(&format!("[POM] {} bad header magic", label));
        return result;
    }
    let version = u32_at(data, 8).unwrap_or(0);
    let count = u32_at(data, 12).unwrap_or(0) as usize;
    if version != 1 || count == 0 || count > 512 || data.len() < 16 + count * ENTRY_SIZE {
        logger::log(&format!(
            "[POM] {} invalid table (v={} count={} size={})",
            label,
            version,
            count,
            data.len()
        ));
        return result;
    }

    for i in 0..count {
        let base = 16 + i * ENTRY_SIZE;
        let mut key = [0u8; 16];
        key[0..8].copy_from_slice(&u64_at(data, base).unwrap_or(0).to_le_bytes());
        key[8..16].copy_from_slice(&u64_at(data, base + 8).unwrap_or(0).to_le_bytes());
        let original_len = u32_at(data, base + 16).unwrap_or(0);
        let offset = u32_at(data, base + 20).unwrap_or(0) as usize;
        let replacement_len = u32_at(data, base + 24).unwrap_or(0) as usize;
        let name_off = u32_at(data, base + 28).unwrap_or(0) as usize;
        let name_len = u16_at(data, base + 32).unwrap_or(0) as usize;
        let profile = u16_at(data, base + 34).unwrap_or(0);

        let Some(blob) = data.get(offset..offset + replacement_len) else {
            logger::log(&format!("[POM] {} entry {} out of bounds", label, i));
            continue;
        };
        if blob.len() < 32 || &blob[0..4] != b"DXBC" {
            logger::log(&format!("[POM] {} entry {} is not DXBC", label, i));
            continue;
        }
        let Some(name_bytes) = data.get(name_off..name_off + name_len) else {
            continue;
        };
        let name = String::from_utf8_lossy(name_bytes).to_string();
        result.push(PomEntry {
            key,
            original_len,
            replacement_len: replacement_len as u32,
            replacement: blob.to_vec(),
            name,
            profile,
        });
    }
    result
}

/// 从 DXBC 的 `ILDN` chunk 提取着色器基名（去掉 `.pdb` / `.ppo` 后缀）。
/// 找不到 ILDN 或内容异常时返回 `None`。
pub fn dxbc_ildn_name(blob: &[u8]) -> Option<String> {
    if blob.len() < 32 || &blob[0..4] != b"DXBC" {
        return None;
    }
    let nchunk = u32_at(blob, 28)? as usize;
    if nchunk == 0 || nchunk > 64 {
        return None;
    }
    for i in 0..nchunk {
        let Some(off) = u32_at(blob, 32 + i * 4).map(|v| v as usize) else {
            break;
        };
        let Some(size) = u32_at(blob, off + 4).map(|v| v as usize) else {
            continue;
        };
        if blob.get(off..off + 4) != Some(b"ILDN".as_slice()) {
            continue;
        }
        let body = blob.get(off + 8..off + 8 + size)?;
        if body.len() < 5 {
            continue;
        }
        // body 前 4 字节为长度头，其后是以 NUL 结尾的路径字符串。
        let raw = &body[4..];
        let end = raw.iter().position(|&b| b == 0).unwrap_or(raw.len());
        let text = String::from_utf8_lossy(&raw[..end]);
        let base = text
            .replace('\\', "/")
            .rsplit('/')
            .next()
            .unwrap_or("")
            .trim()
            .to_string();
        let base = base.strip_suffix(".pdb").unwrap_or(&base).to_string();
        let base = base.strip_suffix(".ppo").unwrap_or(&base).to_string();
        if base.is_empty() {
            return None;
        }
        return Some(base);
    }
    None
}

/// 命中结果：替换某个条目，或已是我们替换后的着色器（无需处理）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MatchOutcome {
    Replace(usize),
    AlreadyReplaced,
    NotMatched,
}

/// 判断 `ps` 是否已经是表中某条替换着色器（长度相等且字节一致）。
fn already_replaced(ps: &[u8], entries: &[PomEntry], profile: u16) -> bool {
    entries.iter().any(|e| {
        e.profile == profile && e.replacement_len == ps.len() as u32 && e.replacement == ps
    })
}

/// 在指定 profile 的条目中匹配原版像素着色器。
///
/// 优先按 ILDN 基名 + 原版长度精确匹配；名称缺失或未命中且允许长度回退时，
/// 只接受在目标 profile 中长度唯一的候选，避免误替换。
pub fn find_match(
    ps: &[u8],
    entries: &[PomEntry],
    profile: u16,
    exact_length: bool,
    match_by_length: bool,
) -> MatchOutcome {
    if ps.len() < 32 || &ps[0..4] != b"DXBC" {
        return MatchOutcome::NotMatched;
    }
    if profile >= PROFILE_COUNT as u16 {
        return MatchOutcome::NotMatched;
    }
    if already_replaced(ps, entries, profile) {
        return MatchOutcome::AlreadyReplaced;
    }

    let ps_len = ps.len() as u32;
    let ps_name = dxbc_ildn_name(ps);

    if let Some(name) = ps_name.as_deref() {
        let mut by_name = entries.iter().enumerate().filter(|(_, e)| {
            e.profile == profile
                && e.name.eq_ignore_ascii_case(name)
                && (!exact_length || e.original_len == ps_len)
        });
        if let Some((idx, _)) = by_name.next() {
            if by_name.next().is_none() {
                return MatchOutcome::Replace(idx);
            }
        }
    }

    if match_by_length {
        let mut by_len = entries
            .iter()
            .enumerate()
            .filter(|(_, e)| e.profile == profile && e.original_len == ps_len);
        if let Some((idx, _)) = by_len.next() {
            if by_len.next().is_none() {
                return MatchOutcome::Replace(idx);
            }
        }
    }
    MatchOutcome::NotMatched
}

/// 为日志/面板提供档位说明。
pub fn profile_label(profile: u16) -> &'static str {
    match profile {
        0 => "浅浮雕（砖石）",
        1 => "标准（岩石/地面）",
        2 => "强烈（洞穴/粗石）",
        _ => "未知",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TABLE: &[u8] = include_bytes!("../assets/er_pom_fixed.bin");

    fn embedded() -> Vec<PomEntry> {
        parse_table(TABLE, "embedded")
    }

    fn fake_dxbc(name: Option<&str>, total_len: usize) -> Vec<u8> {
        let mut out = vec![0u8; total_len.max(32)];
        out[0..4].copy_from_slice(b"DXBC");
        if let Some(name) = name {
            let path = format!(
                "N:\\GR\\data\\INTERROOT_win64\\shader\\sat\\rasterize\\{}\\Shader\\{}.ppo.pdb",
                name, name
            );
            let mut body = vec![0u8; 4];
            body[2..4].copy_from_slice(&(path.len() as u16).to_le_bytes());
            body.extend_from_slice(path.as_bytes());
            body.push(0);
            while body.len() % 4 != 0 {
                body.push(0);
            }
            let chunk_off = 36usize;
            assert!(chunk_off + 8 + body.len() <= out.len(), "fake shader too small");
            out[28..32].copy_from_slice(&1u32.to_le_bytes());
            out[32..36].copy_from_slice(&(chunk_off as u32).to_le_bytes());
            out[chunk_off..chunk_off + 4].copy_from_slice(b"ILDN");
            out[chunk_off + 4..chunk_off + 8]
                .copy_from_slice(&(body.len() as u32).to_le_bytes());
            out[chunk_off + 8..chunk_off + 8 + body.len()].copy_from_slice(&body);
        }
        out
    }

    #[test]
    fn embedded_table_is_complete() {
        let entries = embedded();
        assert_eq!(entries.len(), 72);
        let mut names: Vec<&str> = entries.iter().map(|e| e.name.as_str()).collect();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), 24);
        for p in 0..PROFILE_COUNT as u16 {
            assert_eq!(entries.iter().filter(|e| e.profile == p).count(), 24);
        }
        for e in &entries {
            assert_eq!(&e.replacement[0..4], b"DXBC");
            assert_eq!(e.replacement.len(), e.replacement_len as usize);
            assert!(e.original_len > 0);
            assert!(!e.name.contains(".ppo"));
            assert!(!e.name.contains(".pdb"));
        }
    }

    #[test]
    fn matches_by_ildn_name_and_original_length() {
        let entries = embedded();
        let target = entries
            .iter()
            .find(|e| e.profile == 1 && e.name == "M[Cave_Ore_001]_Gbuf")
            .unwrap();
        let fake = fake_dxbc(Some(&target.name), target.original_len as usize);
        let MatchOutcome::Replace(idx) =
            find_match(&fake, &entries, 1, true, false)
        else {
            panic!("should match by name");
        };
        assert_eq!(&entries[idx].name, "M[Cave_Ore_001]_Gbuf");
        assert_eq!(entries[idx].profile, 1);
        assert_eq!(entries[idx].replacement_len, target.replacement_len);

        // 关闭 exact_length 时，名称相同即可命中（长度可以不同）。
        let fake_short = fake_dxbc(Some(&target.name), 1024);
        assert!(matches!(
            find_match(&fake_short, &entries, 1, false, false),
            MatchOutcome::Replace(_)
        ));
        // 开启 exact_length 时长度不符不能命中。
        assert_eq!(
            find_match(&fake_short, &entries, 1, true, false),
            MatchOutcome::NotMatched
        );
    }

    #[test]
    fn length_fallback_requires_unique_candidate() {
        let entries = embedded();
        let target = entries
            .iter()
            .find(|e| e.profile == 2 && e.name == "M[Cave_Ice_001]_Gbuf_[A]")
            .unwrap();
        let no_name = fake_dxbc(None, target.original_len as usize);
        let MatchOutcome::Replace(idx) = find_match(&no_name, &entries, 2, true, true) else {
            panic!("unique length should match");
        };
        assert_eq!(entries[idx].name, target.name);

        // 不允许长度回退时不命中。
        assert_eq!(
            find_match(&no_name, &entries, 2, true, false),
            MatchOutcome::NotMatched
        );
    }

    #[test]
    fn different_profiles_pick_different_entries() {
        let entries = embedded();
        let target = entries
            .iter()
            .find(|e| e.profile == 0 && e.name == "M[AMSN_V][Ov_AN][UniqueNormal]_Gbuf")
            .unwrap();
        let fake = fake_dxbc(Some(&target.name), target.original_len as usize);
        let mut picked = Vec::new();
        for p in 0..PROFILE_COUNT as u16 {
            let MatchOutcome::Replace(idx) = find_match(&fake, &entries, p, true, true) else {
                panic!("profile {} should match", p);
            };
            assert_eq!(entries[idx].profile, p);
            assert_eq!(entries[idx].name, target.name);
            picked.push(idx);
        }
        picked.sort_unstable();
        picked.dedup();
        assert_eq!(picked.len(), 3);
    }

    #[test]
    fn replacements_are_never_rematched() {
        let entries = embedded();
        for e in &entries {
            assert_eq!(
                find_match(&e.replacement, &entries, e.profile, false, true),
                MatchOutcome::AlreadyReplaced
            );
        }
    }
}
