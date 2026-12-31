//! 解析内嵌的 `er_cs_twins.bin` 并匹配原版光照累加像素着色器。
//!
//! 表格式与 FSS 的 `ER**TW1` 相同：
//!   header : "ERCS_TW1" (8) + version: u32 (1) + count: u32
//!   entry  : key: [u8; 16] + offset: u32 + replacement_len: u32 + original_len: u32
//!   data   : count 个 DXBC 容器（接触阴影补丁后的 `GXLightAcc_*`）
//!
//! 匹配规则与 RemoveGlossClamp 一致：按原版 DXBC 的 `ILDN` 着色器基名做精确
//! 比较（`DPointLight1` 与 `DPointLight10` 必须区分），再用原版字节数 ±32 容差校验。

use crate::logger;

const TABLE_BIN: &[u8] = include_bytes!("../assets/er_cs_twins.bin");
const TABLE_DEBUG_BIN: &[u8] = include_bytes!("../assets/er_cs_debug.bin");

pub struct Twin {
    #[allow(dead_code)]
    pub key: [u8; 16],
    pub replacement: Vec<u8>,
    #[allow(dead_code)]
    pub replacement_len: u32,
    pub original_len: u32,
    pub name: String,
}

fn u32_at(data: &[u8], off: usize) -> Option<u32> {
    let b = data.get(off..off + 4)?;
    Some(u32::from_le_bytes(b.try_into().ok()?))
}

/// 遍历 DXBC 区块，返回 ILDN 文本。
pub fn dxbc_ildn(blob: &[u8]) -> Option<Vec<u8>> {
    if blob.len() < 32 || &blob[0..4] != b"DXBC" {
        return None;
    }
    let nchunk = u32_at(blob, 28)? as usize;
    if nchunk == 0 || nchunk > 32 {
        return None;
    }
    for i in 0..nchunk {
        let off = u32_at(blob, 32 + i * 4)? as usize;
        let size = u32_at(blob, off + 4)? as usize;
        let body = blob.get(off + 8..off + size)?;
        if &blob[off..off + 4] == b"ILDN" {
            return Some(body.to_vec());
        }
    }
    None
}

pub fn name_from_ildn(ildn: Option<&[u8]>, fallback: &str) -> String {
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

pub fn parse_table(data: &[u8], label: &str) -> Vec<Twin> {
    let mut out = Vec::new();
    if data.len() < 16 || &data[0..8] != b"ERCS_TW1" {
        logger::log(&format!("[ECS] {} bad header magic", label));
        return out;
    }
    let version = u32_at(data, 8).unwrap_or(0);
    let count = u32_at(data, 12).unwrap_or(0) as usize;
    if version != 1 || count == 0 || count > 256 || data.len() < 16 + count * 28 {
        logger::log(&format!(
            "[ECS] {} invalid table (v={} count={})",
            label, version, count
        ));
        return out;
    }
    for i in 0..count {
        let base = 16 + i * 28;
        let mut key = [0u8; 16];
        key.copy_from_slice(&data[base..base + 16]);
        let offset = u32_at(data, base + 16).unwrap_or(0) as usize;
        let repl_len = u32_at(data, base + 20).unwrap_or(0);
        let orig_len = u32_at(data, base + 24).unwrap_or(0);
        let Some(blob) = data.get(offset..offset + repl_len as usize) else {
            continue;
        };
        if blob.len() < 32 || &blob[0..4] != b"DXBC" {
            continue;
        }
        let ildn = dxbc_ildn(blob);
        let name = name_from_ildn(ildn.as_deref(), "UnknownLightAcc");
        logger::log(&format!(
            "[ECS] twin[{}] name={} dxbc={} bytes, vanilla={} bytes",
            i, name, repl_len, orig_len
        ));
        out.push(Twin {
            key,
            replacement: blob.to_vec(),
            replacement_len: repl_len,
            original_len: orig_len,
            name,
        });
    }
    out
}

/// 从内嵌表加载替换项（正常接触阴影版）。
pub fn load() -> Vec<Twin> {
    parse_table(TABLE_BIN, "embedded er_cs_twins.bin")
}

/// 从内嵌表加载调试诊断版（输出黑白条码，用于读回实机参数）。
pub fn load_debug() -> Vec<Twin> {
    parse_table(TABLE_DEBUG_BIN, "embedded er_cs_debug.bin")
}

/// 若原版 PS 属于已注入接触阴影的 `GXLightAcc_*` 着色器，返回替换后的 DXBC。
pub fn find_replacement<'a>(ps: &[u8], twins: &'a [Twin]) -> Option<&'a [u8]> {
    if ps.len() < 32 || &ps[0..4] != b"DXBC" {
        return None;
    }
    let ildn = dxbc_ildn(ps);
    let ps_name = name_from_ildn(ildn.as_deref(), "");
    if ps_name.is_empty() {
        return None;
    }
    let twin = twins.iter().find(|t| t.name.eq_ignore_ascii_case(&ps_name))?;
    let diff = (twin.original_len as i64 - ps.len() as i64).abs();
    if diff > 32 {
        return None;
    }
    Some(twin.replacement.as_slice())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_8_contact_shadow_twins() {
        let t = load();
        assert_eq!(t.len(), 8);
        assert!(t.iter().all(|x| &x.replacement[0..4] == b"DXBC"));
        for n in [
            "GXLightAcc_DDirLight1",
            "GXLightAcc_DDirLightShadowed1",
            "GXLightAcc_DDirLightShadowed1_Cloud",
            "GXLightAcc_DPointLight1",
            "GXLightAcc_DSpotLight1",
            "GXLightAcc_DSpotLightShadowed1",
            "GXLightAcc_SpotLightMask1",
            "GXLightAcc_SpotLightMaskShadowed1",
        ] {
            assert!(t.iter().any(|x| x.name == n), "missing {}", n);
        }
    }

    #[test]
    fn debug_table_has_same_8_twins() {
        let t = load_debug();
        assert_eq!(t.len(), 8);
        assert!(t.iter().all(|x| &x.replacement[0..4] == b"DXBC"));
        // debug table must carry different bytecode than the shadow table
        let normal = load();
        let a = t.iter().find(|x| x.name == "GXLightAcc_DDirLight1").unwrap();
        let b = normal.iter().find(|x| x.name == "GXLightAcc_DDirLight1").unwrap();
        assert_ne!(a.replacement.len(), b.replacement.len());
    }

    #[test]
    fn matches_exact_name_not_prefix() {
        let t = load();
        let target = t
            .iter()
            .find(|x| x.name == "GXLightAcc_DPointLight1")
            .unwrap();
        fn fake_ps(name: &str, len: usize) -> Vec<u8> {
            let mut v = vec![0u8; len];
            v[0..4].copy_from_slice(b"DXBC");
            v[20..24].copy_from_slice(&1u32.to_le_bytes());
            v[24..28].copy_from_slice(&((len - 8) as u32).to_le_bytes());
            v[28..32].copy_from_slice(&9u32.to_le_bytes());
            let chunk_off = 32 + 9 * 4;
            for j in 0..9 {
                v[32 + j * 4..36 + j * 4].copy_from_slice(&(chunk_off as u32).to_le_bytes());
            }
            let chunk_size = (8 + name.len() + 1) as u32;
            v[chunk_off..chunk_off + 4].copy_from_slice(b"ILDN");
            v[chunk_off + 4..chunk_off + 8].copy_from_slice(&chunk_size.to_le_bytes());
            v[chunk_off + 8..chunk_off + 8 + name.len()].copy_from_slice(name.as_bytes());
            v
        }
        let ps = fake_ps(
            r"GR\WIN_D3D12_Pdb\Renderer\Filter\GXLightAcc_DPointLight1.ppo",
            target.original_len as usize,
        );
        let rep = find_replacement(&ps, &t).expect("should match exact name");
        assert_eq!(rep.len(), target.replacement_len as usize);
        let other = fake_ps(
            r"GR\WIN_D3D12_Pdb\Renderer\Filter\GXLightAcc_DPointLight10.ppo",
            target.original_len as usize,
        );
        assert!(find_replacement(&other, &t).is_none());
    }
}
