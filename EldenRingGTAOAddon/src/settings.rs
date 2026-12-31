//! 可由 ReShade 中文设置面板实时修改的运行时配置与命中统计。
//!
//! 渲染线程（create_pipeline / create_resource 等）与 UI 线程（overlay）
//! 并发访问，因此设置使用原子变量保存，统计使用短临界区的互斥锁。

use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, AtomicU8, Ordering};
use std::sync::Mutex;

use crate::config::{Config, PROFILE_ALL, PROFILE_CUSTOM, PROFILE_HIGH_ONLY};
use crate::shadow;

pub struct RuntimeSettings {
    pub enabled: AtomicBool,
    pub exact_twin_length: AtomicBool,
    pub min_vanilla_bytes: AtomicU32,
    pub variant_mask: AtomicU8,
    pub verify_ao_signature: AtomicBool,
    pub logging: AtomicBool,
    pub profile: AtomicI32,
    /// 高光截断移除（RemoveGlossClamp）。
    pub gloss: AtomicBool,
    /// AO 着色器方案：0 = XeGTAO，1 = FSS GTAO。
    pub ao_backend: AtomicI32,
}

#[derive(Default)]
pub struct HitEntry {
    pub vanilla_len: u32,
    pub replaced: u32,
    pub skipped: u32,
    /// 命中过的 AO 变体名（如 ScreenSpaceAO2）。
    pub label: Option<String>,
}

#[derive(Default)]
pub struct Stats {
    pub entries: Vec<HitEntry>,
    pub total_replaced: u32,
    pub total_skipped: u32,
    pub gloss_replaced: u32,
}

impl Stats {
    fn record(&mut self, vanilla_len: u32, replaced: bool, label: Option<&str>) {
        if let Some(e) = self.entries.iter_mut().find(|e| e.vanilla_len == vanilla_len) {
            if replaced {
                e.replaced += 1;
            } else {
                e.skipped += 1;
            }
            if e.label.is_none() {
                if let Some(l) = label {
                    e.label = Some(l.to_string());
                }
            }
        } else {
            let mut e = HitEntry {
                vanilla_len,
                label: label.map(|s| s.to_string()),
                ..Default::default()
            };
            if replaced {
                e.replaced = 1;
            } else {
                e.skipped = 1;
            }
            self.entries.push(e);
            self.entries.sort_by_key(|e| e.vanilla_len);
        }
        if replaced {
            self.total_replaced += 1;
        } else {
            self.total_skipped += 1;
        }
    }

    fn record_gloss(&mut self) {
        self.gloss_replaced += 1;
    }
}

pub struct Runtime {
    pub settings: RuntimeSettings,
    pub stats: Mutex<Stats>,
}

impl Runtime {
    pub fn from_config(cfg: &Config) -> Self {
        let profile = if cfg.exact_twin_length {
            PROFILE_HIGH_ONLY
        } else if cfg.min_vanilla_bytes == 0 {
            PROFILE_ALL
        } else {
            PROFILE_CUSTOM
        };
        // 阴影增强是全局静态状态，初始化时同步。
        shadow::DEPTH32.store(cfg.shadow_depth32, Ordering::Relaxed);
        shadow::BIAS_PERCENT.store(
            (cfg.shadow_depth_bias_scale * 100.0).round().clamp(0.0, 200.0) as u32,
            Ordering::Relaxed,
        );
        shadow::CASTER_CULL.store(cfg.shadow_caster_cull, Ordering::Relaxed);
        // XeGTAO 实时调参同为全局静态状态，初始化时同步。
        crate::xegtao::load_params(cfg);
        Self {
            settings: RuntimeSettings {
                enabled: AtomicBool::new(cfg.enabled),
                exact_twin_length: AtomicBool::new(cfg.exact_twin_length),
                min_vanilla_bytes: AtomicU32::new(cfg.min_vanilla_bytes),
                variant_mask: AtomicU8::new(cfg.variant_mask),
                verify_ao_signature: AtomicBool::new(cfg.verify_ao_signature),
                logging: AtomicBool::new(cfg.logging),
                profile: AtomicI32::new(profile),
                gloss: AtomicBool::new(cfg.remove_gloss_clamp),
                ao_backend: AtomicI32::new(cfg.ao_backend),
            },
            stats: Mutex::new(Stats::default()),
        }
    }

    /// 由下拉框切换预设档位。
    pub fn apply_profile(&self, profile: i32) {
        self.settings.profile.store(profile, Ordering::Relaxed);
        match profile {
            PROFILE_HIGH_ONLY => {
                self.settings.exact_twin_length.store(true, Ordering::Relaxed);
                self.settings.min_vanilla_bytes.store(9900, Ordering::Relaxed);
            }
            PROFILE_ALL => {
                self.settings.exact_twin_length.store(false, Ordering::Relaxed);
                self.settings.min_vanilla_bytes.store(0, Ordering::Relaxed);
            }
            _ => {
                self.settings.exact_twin_length.store(false, Ordering::Relaxed);
            }
        }
    }

    pub fn snapshot_config(&self, base: &Config) -> Config {
        let mut cfg = base.clone();
        cfg.enabled = self.settings.enabled.load(Ordering::Relaxed);
        cfg.exact_twin_length = self.settings.exact_twin_length.load(Ordering::Relaxed);
        cfg.min_vanilla_bytes = self.settings.min_vanilla_bytes.load(Ordering::Relaxed);
        cfg.variant_mask = self.settings.variant_mask.load(Ordering::Relaxed);
        cfg.verify_ao_signature = self.settings.verify_ao_signature.load(Ordering::Relaxed);
        cfg.logging = self.settings.logging.load(Ordering::Relaxed);
        cfg.remove_gloss_clamp = self.settings.gloss.load(Ordering::Relaxed);
        cfg.ao_backend = self.settings.ao_backend.load(Ordering::Relaxed);
        cfg.shadow_depth32 = shadow::DEPTH32.load(Ordering::Relaxed);
        cfg.shadow_depth_bias_scale =
            shadow::BIAS_PERCENT.load(Ordering::Relaxed) as f32 / 100.0;
        cfg.shadow_caster_cull = shadow::CASTER_CULL.load(Ordering::Relaxed);
        cfg.ao_strength = crate::xegtao::strength();
        cfg.ao_radius = crate::xegtao::radius();
        cfg.ao_falloff = crate::xegtao::falloff();
        cfg.ao_power = crate::xegtao::power();
        cfg
    }

    pub fn save(&self, base: &Config, dir: &Path) -> std::io::Result<()> {
        let cfg = self.snapshot_config(base);
        cfg.save(dir, self.settings.profile.load(Ordering::Relaxed))
    }

    pub fn record_hit(&self, vanilla_len: u32, replaced: bool, label: Option<&str>) {
        if let Ok(mut stats) = self.stats.lock() {
            stats.record(vanilla_len, replaced, label);
        }
    }

    pub fn record_gloss_hit(&self) {
        if let Ok(mut stats) = self.stats.lock() {
            stats.record_gloss();
        }
    }
}
