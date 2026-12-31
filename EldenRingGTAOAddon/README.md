# ERRE — Elden Ring Rendering Enhancements（XeGTAO 版）

把 XeGTAO 单 pass 版 AO 移植进《艾尔登法环》原生 AO 通道（替换 `ScreenSpaceAO2*` 像素着色器），
并保留原来的 FSS GTAO 作为可切换对照。使用官方 ReShade Add-on API（`addon_event::create_pipeline`），
因此不依赖注入技巧。

当前状态（2026-01）：**已稳定可用**。开/关 DLSS 下掠射斜坡的黑斑与噪点均已消除，
角色脚部接触阴影柔和，和原版 / FSS GTAO 观感一致。

---

## 1. 文件地图

| 路径 | 作用 |
|---|---|
| `shaders/xegtao.hlsl` | **XeGTAO 着色器源码**。所有 AO 参数都在文件顶部的常量里烘焙，改这里 |
| `tools/build_xegtao.sh` | 一键编译两变体（基础 / WithNormal）并重建替换表；`--dll` 还会跑 `cargo build --release` |
| `tools/build_xegtao_table.py` | 把 `x_wn.dxbc`、`x_base.dxbc` 写进 `assets/er_xegtao_twins.bin`（保留条目 0/3 的 FSS 着色器） |
| `assets/er_xegtao_twins.bin` | XeGTAO 替换表，**编译时通过 `include_bytes!` 嵌进 DLL**，发布包里不需要单独带 |
| `assets/er_gtao_twins.bin` | 原 FSS 表，同时作为建表基表、也作为发布包里的外部表 |
| `assets/er_gloss_twins.bin` | 高光截断移除用的替换表 |
| `src/lib.rs` | 插件主体：管线创建回调、着色器匹配与替换、ImGui 面板 |
| `src/twins.rs` | 读取 / 解析 `ERGTATW1` 替换表（`load_xegtao()` 内嵌 XeGTAO 表，`load_twins(cfg, dll_dir)` 读 FSS 表与外部表） |
| `src/config.rs`, `src/settings.rs`, `ERRE.ini` | 配置项读写与默认值 |
| `src/logger.rs` | `ERRE.log` 与 `ERRE_AO_*.dxbc` 导出 |
| `src/shadow.rs`, `src/gloss.rs`, `src/imgui.rs`, `src/reshade.rs` | 阴影实验项、高光截断、面板、ReShade API 绑定 |

发布包 `ERRE-Addon64.zip` 只需 3 个文件：`ERRE.addon64`、`ERRE.ini`、`er_gtao_twins.bin`。

---

## 2. 怎么改 AO 参数（常见操作）

AO 的强度、半径、衰减、对比度**不是运行时读配置**，而是编译期写死在着色器里
（运行时改常量的方案试过三次都失败，见第 6 节，别再走回头路）。

1. 打开 `shaders/xegtao.hlsl`，改文件顶部的 `#define`：

   | 常量 | 当前值 | 含义 | 调大 | 调小 |
   |---|---|---|---|---|
   | `DEF_STRENGTH` | `0.70` | AO 强度，1.0 = 引擎默认 | 更重、更脏 | 更淡（0.5 很轻） |
   | `DEF_RADIUS` | `0.28` | 采样半径（米） | 接触阴影更厚，>0.5 脚底会再出黑圈 | 接触阴影更细、更贴地 |
   | `DEF_FALLOFF` | `0.50` | 半径内衰减区间占比 | 过渡更软 | 过渡更硬 |
   | `DEF_POWER` | `2.0` | 输出对比度 `vis^DEF_POWER` | 凹缝更黑 | 1.0 更平更柔 |
   | `SLICE_COUNT` | `8` | 每像素方向数 | 方向条带更少，略慢 | 更快，噪点更多 |
   | `STEP_COUNT` | `5` | 每方向每侧采样数 | 更准，略慢 | 更快 |

2. 其它可调点（都带注释，按需搜关键字）：
   - 法线混合比例：`N = normalize(N + 0.2 * nTex);` 里的 `0.2`（游戏法线只补细节，权重不建议 >0.3）。
   - 共面样本剔除阈值：`saturate(14.0 * (abs(dot(v, N)) - 0.015))` 里的 `0.015` / `14.0`。
   - 小半径淡出：`vis += saturate((10.0 - radiusPixC) * 0.01) * 0.5;` 里的 `10.0`（像素）。
   - 蓝噪块图案：`BN4[16]`（4×4，改尺寸要同步改 `pix & 3u` 和 `1/16`）。
   - 前景抑制：`w *= saturate(10.0 * (samplePos.z / max(P.z, 1e-4)) - 8.0);`。
3. 重新生成并打包：

   ```bash
   # 沙箱里 DXC 在 /tmp/bin/dxc；本机有 dxc 在 PATH 里则直接可用
   cd EldenRingGTAOAddon
   tools/build_xegtao.sh --dll     # 编译两变体 -> 重建替换表 -> cargo build --release
   ```

   只看着色器的话去掉 `--dll` 即可。产物：`target/release/erre_addon64.dll`（改名为 `ERRE.addon64`）。
   打包 zip：把 `ERRE.addon64`、`ERRE.ini`、`assets/er_gtao_twins.bin` 三个文件压到一起。
4. 装好后**重载关卡或重启游戏**才会重建管线（替换发生在管线创建时）。

> 改完想验证数值方向，可用离线模拟脚本对照纯掠射斜坡的 AO 均值和波动
> （旧版数值：改前 0.972 / 0.025，当前 0.998 / 0.003；脚本在开发临时目录，非仓库必需）。

---

## 3. 着色器实现要点（读 `shaders/xegtao.hlsl` 前先看这段）

流程：深度重建视空间位置 → 由深度算几何法线 → 8 个方向 × 5 步双向 horizon 搜索 →
积分得可见度 → 归一化 → 加引擎的强度/下限与距离淡出 → 输出 `r=AO, gba=255进制压缩深度`。

几个关键设计及原因（都是踩过坑后加的）：

1. **几何法线来自深度单边差分，t1 只混 20%**：原版法线目标在掠射面不稳定，`ddx/ddy 2x2`
   会把邻接像素混进来；改为左右/上下取差值小的一侧（保证同一表面）再叉乘，法线跟着样本对齐。
2. **共面样本剔除**：`|dot(v, N)| < 0.015` 起淡出。斜坡上大量样本其实在自身切平面内，
   以前被当成遮挡，整片坡面发黑。
3. **按空场景基线归一化**：`localVis / (projNLen * (cosNorm + n*sin(n)))`。
   没有它，法线接近垂直视线的坡面会被系统性压暗，且方向随机残留成颗粒。
4. **4×4 蓝噪块（方向偏移）+ 白噪（步进偏移）**：纯逐像素白噪在 DLSS/TSR 时间累积后
   会变成块状污渍，蓝噪块空间分布更均匀，升采样后更干净。
5. **前景抑制**：比中心更靠近相机的样本属于前方物体，权重渐隐，避免物体边缘亮/暗光圈。
6. **小屏半径淡出**：`radiusPix < 10` 时朝未遮挡淡出，避免极小半径退化成采样噪声。
7. **强度作用在最后**：`ao = lerp(1.0, ao, DEF_STRENGTH)`，不改引擎自身的 `P2[9]` 通道，
   所以调强度不会影响深度编码与天空处理。

引擎接口（照着原版 `ScreenSpaceAO2*` 的资源布局，别改名）：

```
t0 DepthTex (.r32_float)          s4 SampDepth
t1 NormalTex (仅 HAS_NORMAL 变体) s2 SampNormal
b0 cbSSAOParam   P0[3]    P0[0].z = 远平面 Z（深度重编码用）
b2 cbSSAOParam2  P2[19]   P2[0..3] 视投影矩阵，P2[5..7] 法线矩阵
                          P2[9].xy 强度/下限，P2[17] 天空阈值 + 距离淡出
b4 cbPostProcessCommon PP[4]  PP[0].xy = 渲染分辨率缩放（采样 UV 用）
输出：r=AO(1=无遮挡)，g/b/a = 两段 255 进制线性深度
```

---

## 4. 配置与面板（`ERRE.ini` / ImGui）

| 配置项 | 默认 | 说明 |
|---|---|---|
| `Enabled` | 1 | AO 替换总开关 |
| `Profile` | 0 | 0=仅高画质档（9951/10499 字节 AO），1=全部，2=自定义阈值 |
| `ExactTwinLength` | 1 | 严格按原版长度匹配（±32 字节） |
| `AoBackend` | `XeGTAO` | 改 `FSS` 可切回原 FSS GTAO 对照（重载关卡生效） |
| `VariantMask` | `0x0f` | 4 个 AO 变体的启用位掩码 |
| `DumpAOShaders` | 0 | 设为 1 才把原版 AO 着色器导出为 `ERRE_AO_*.dxbc`（不再自动导出） |
| `Logging` | 0 | 设为 1 生成 `ERRE.log`（排查用） |
| `RemoveGlossClamp` | 1 | 移除镜面高光 Clamp |
| `ShadowDepth32` / `ShadowDepthBiasScale` / `ShadowCasterCull` | 0 / 1.00 / -1 | 阴影实验项，默认不动 |

面板（Home）里可见「ERRE」窗口：AO 方案切换、导出开关、固定参数文案（强度 70% / 半径 28cm /
衰减 50% / 对比度 200%）。滑块已全部移除，不要再加回去。

---

## 5. 调试速查

- **看不到效果**：先看 `ERRE.log` 的 `[ERRE] init:` 行，确认 `xegtao=4`、`ao_backend=XeGTAO`；
  再确认游戏内 AO 质量是「高」（`Profile=0` 只替换高画质档）、`VariantMask=0x0f`、
  `ExactTwinLength=1` 没被误改。改完配置要重载关卡。
- **要切回原版/FSS 对照**：`AoBackend=FSS`（或 `Enabled=0`），重载关卡。
- **怀疑匹配错**：`DumpAOShaders=1` 导出 `ERRE_AO_*.dxbc` 看命中的是哪几个着色器；
  `Logging=1` 看 `ERRE.log` 的替换日志。
- **想排错着色器**：`tools/build_xegtao.sh` 失败时，先单独跑 `dxc -T ps_6_0 -E main ...` 看报错；
  编译产物默认放 `/tmp/xegtao/`（可用环境变量 `XEGTAO_OUT` 改）。

---

## 6. 已放弃的方案 / 踩过的坑（勿重踩）

- **运行时改常量缓冲（滑块）**：三次尝试（候选缓冲补写、描述符表/根常量诊断、
  `VirtualQuery` + Map/Unmap 扫描）全部无效，最后一次扫描大缓冲拖垮加载导致**游戏直接启动不了**。
  用户要求彻底删除。相关代码（原 `src/xegtao.rs`、事件注册、4 个配置键与面板滑块）已全删。
  **结论：参数烘焙进 HLSL，想调就改常量重编。** 不要再写任何运行时 CB 补丁或扫描钩子。
- **逐像素白噪声**：均值误差更小，但单像素颗粒经 DLSS/TSR 升采样会变成块状污渍 → 改蓝噪块。
- **掠射平面黑斑三根因**：① 逐像素法线抖动；② 共面样本假遮挡；③ 未按空场景基线归一化。
  三者分别由「几何法线」「共面剔除」「基线归一化」解决（2026-01 构建 `53028153932` 起稳定）。
- **脚部黑圈**：半径 0.55m 过大 → 0.28m；不要轻易调回 >0.4。
- **FSS 表条目**：XeGTAO 只替换 `WithNormal`（条目 1）和基础（条目 2），
  重投影两个变体保留 FSS；建表脚本已固定这一点。

---

## 7. 构建环境备忘

- Rust：`cargo build --release`（`profile.release` 开 LTO、strip），产物 `erre_addon64.dll` → 重命名 `ERRE.addon64`。
- DXC：ps_6_0；`-DHAS_NORMAL` 决定变体；着色器无外部 include。
- 测试：`cargo test`（含 `parses_xegtao_table` 校验内嵌替换表 4 条目可解析）。
- 依赖仅 ReShade 官方 Add-on 头文件与 `imgui` crate（见 `Cargo.toml`）。
