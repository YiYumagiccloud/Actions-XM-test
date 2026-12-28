//! RemoveGlossClamp：替换 29 个 `GXLightAcc_*` 光照累加像素着色器，
//! 去掉镜面高光的 clamp 限制（与 FSS `er_gloss_twins.bin` 同源）。
//!
//! 与原版匹配方式：按 DXBC 的 ILDN 基础名与 twin 表记录的着色器名做
//! 精确比较（`DPointLight1` 与 `DPointLight10` 必须区分开，不能用子串匹配），
//! 再用原版字节数做容差校验，避免游戏更新后错配。

use crate::twins::{self, Twin};

const GLOSS_BIN: &[u8] = include_bytes!("../assets/er_gloss_twins.bin");

/// 解析内嵌的 `er_gloss_twins.bin`（ERGLSTW1，29 条）。
pub fn load() -> Vec<Twin> {
    twins::parse_table(GLOSS_BIN, "embedded er_gloss_twins.bin")
}

/// 如果该原版 PS 属于高光截断着色器，则返回替换后的 DXBC。
pub fn find_replacement<'a>(ps: &[u8], twins: &'a [Twin]) -> Option<&'a [u8]> {
    if ps.len() < 32 || &ps[0..4] != b"DXBC" {
        return None;
    }
    let (ildn, _, _) = twins::dxbc_info(ps)?;
    let ps_name = twins::name_from_ildn(ildn.as_deref(), "");
    if ps_name.is_empty() {
        return None;
    }
    let twin = twins
        .iter()
        .find(|t| t.name.eq_ignore_ascii_case(&ps_name))?;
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
    fn parses_29_gloss_twins() {
        let t = load();
        assert_eq!(t.len(), 29);
        assert!(t.iter().all(|x| x.name.starts_with("GXLightAcc_")));
        assert!(t.iter().all(|x| &x.replacement[0..4] == b"DXBC"));
        assert!(t.iter().any(|x| x.name == "GXLightAcc_DPointLight1"));
        assert!(t.iter().any(|x| x.name == "GXLightAcc_DPointLight10"));
        assert!(t.iter().any(|x| x.name == "GXLightAcc_DDirLightShadowed1_Cloud"));
    }

    #[test]
    fn matches_exact_name_not_prefix() {
        let t = load();
        let target = t
            .iter()
            .find(|x| x.name == "GXLightAcc_DPointLight1")
            .unwrap();
        // 构造带 ILDN 的原版 DXBC，长度等于 original_len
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
        // 前缀相同但更长/更短的名字不应误配
        let other = fake_ps(
            r"GR\WIN_D3D12_Pdb\Renderer\Filter\GXLightAcc_DPointLight13.ppo",
            target.original_len as usize,
        );
        assert!(find_replacement(&other, &t).is_none());
    }
}
