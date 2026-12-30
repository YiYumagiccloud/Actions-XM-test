# EldenRingPOMAddon（ReShade 固定材质 POM 插件）

从 FSS Mod（`EldenRingShaderUpgradeMod V0.25`）的「POM 材质工作室」中拆出的**固定材质视差遮蔽映射（POM）**插件：
只保留固定材质 profile，去掉工作室 UI、材质扫描/编辑功能，也不代理 D3D12。

> 适用 ReShade 6.8.0（RESHADE_API_VERSION 20）；6.9.x（API 21）的 `addon_event::create_pipeline` 与所用结构布局一致，ABI 单元测试覆盖了这一点。

## 安装

把压缩包内文件放到游戏目录（与 `d3d12.dll` / `ReShade64.dll` 同级）：

```
EldenRingPOM.addon64   （由 er_pom_addon64.dll 重命名）
EldenRingPOM.ini
er_pom_fixed.bin       （内置替换表，若已编译进 DLL 可省略；用于外部热替换调试）
```

启动游戏后按 `Home` 打开 ReShade，可在「EldenRingPOM」窗口或「插件」页中开关 POM、切换档位。

## 配置（EldenRingPOM.ini）

| 键 | 默认 | 说明 |
|---|---|---|
| `Enabled` | `true` | 是否启用 POM 替换 |
| `Profile` | `1` | `0` 浅浮雕（砖石，Depth 0.0074）；`1` 标准（岩石/地面，Depth 0.0149）；`2` 强烈（洞穴/粗石，Depth 0.0350） |
| `ExactLength` | `true` | 仅替换长度与表记录的原版着色器完全一致的 PS，避免误替换 |
| `MatchByLength` | `true` | ILDN 名称缺失/未命中时，允许按目标档位中唯一的原版长度回退匹配 |
| `Logging` | `false` | 写入 `EldenRingPOM.log`，并在 ReShade 日志输出未匹配的 G-buffer 着色器诊断 |

档位修改后，已创建的管线不会自动重建；请重载关卡或切换一次画质选项。

## 工作原理

1. `EldenRingPOM.addon64` 监听 ReShade 的 `addon_event::create_pipeline`，只处理 `pipeline_subobject_type::pixel_shader`。
2. 用原版像素着色器的 `ILDN` 基名（如 `M[Cave_Ore_001]_Gbuf`）与长度，在 `er_pom_fixed.bin` 中查找当前档位的替换着色器。
3. 内置表包含 **24 个常用环境/建筑 G-buffer 材质 × 3 档 profile = 72 个**修补后的 DXBC（全部通过 DXC 校验）。
4. 替换着色器由 FSS 的 POM twin 改写得到：
   - 额外的 `pom.cbParam` 常量缓冲区已内联为编译期常量（不再需要 FSS 的扩展根签名）；
   - `pom.cbScene` 已重定位到原版 G-buffer 根签名使用的 `space0 b8`（场景常量缓冲区）；
   - 高度取自原有着色器第 3 张纹理的 alpha 通道，不额外占用纹理槽位，因此可直接通过原版 PSO 根签名工作。

## 构建

GitHub Actions 工作流：`.github/workflows/EldenRingPOMAddon_build.yml`，运行 ABI / 匹配单元测试后交叉编译 Windows 64 位 DLL，并把 `EldenRingPOM.addon64`、`EldenRingPOM.ini`、`er_pom_fixed.bin`、`README.md` 打包为 `EldenRingPOM-Addon64` 产物。
