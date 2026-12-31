# EldenRingContactShadow（ReShade 接触阴影插件）

为《艾尔登法环》的直接光照累加像素着色器**强化游戏自带的屏幕空间接触阴影**（放大采样距离/半径/强度）的 ReShade 6 插件。
不代理 D3D12、不写系统 DLL，只通过官方 `addon_event::create_pipeline` 替换像素着色器。

> 适用 ReShade 6.8.0（RESHADE_API_VERSION 20）与 6.9.x（API 21），所用 ABI 与 `ERRE.addon64` 一致，
> 单元测试覆盖了结构体尺寸/偏移。

## 安装

把压缩包内文件放到游戏目录（与 `d3d12.dll` / `ReShade64.dll` 同级）：

```
EldenRingContactShadow.addon64   （由 er_cs_addon64.dll 重命名）
EldenRingContactShadow.ini
er_cs_twins.bin                  （内置替换表，若已编译进 DLL 可省略；用于外部热替换调试）
```

启动游戏后按 `Home` 打开 ReShade，可在「ContactShadow」窗口或「插件」页中开关；
需重载关卡（或切换一次画质）让已创建的管线应用新设置。

可与 `EldenRingGTAOAddon`（`ERRE.addon64`，含 GTAO / RemoveGlossClamp）同时使用：
本插件的替换着色器是在 RemoveGlossClamp 的 29 个 gloss twin 基础上再注入接触阴影，
无论两个 addon 的加载顺序如何，最终都会得到带接触阴影的版本。

## 配置（EldenRingContactShadow.ini）

| 键 | 默认 | 说明 |
|---|---|---|
| `Enabled` | `true` | 是否启用接触阴影替换 |
| `Logging` | `false` | 追加日志到 `EldenRingContactShadow.log`（同时转发 ReShade 日志） |
| `DebugView` | `false` | 替换为黑白诊断条码（读回屏幕尺寸/深度/映射误差），需重载关卡 |
| `TwinsFile` | 空 | 可选外部替换表（`ERCS_TW1` 格式） |

## 工作原理

1. 监听 ReShade `addon_event::create_pipeline`，只处理 `pixel_shader` 子对象。
2. 用原版 PS 的 `ILDN` 基名（如 `GXLightAcc_DDirLight1`）与长度（±32 字节）匹配 `er_cs_twins.bin`。
3. 内置表包含 8 个 `GXLightAcc_*` 光照累加 PS 的接触阴影版本（DXIL 全部通过 DXC 校验）：
   - 方向光（太阳/月光）：`DDirLight1`、`DDirLightShadowed1`、`DDirLightShadowed1_Cloud`
   - 单光源点光/聚光：`DPointLight1`、`DSpotLight1`、`DSpotLightShadowed1`、
     `SpotLightMask1`、`SpotLightMaskShadowed1`
4. 参数化游戏**自带的屏幕空间接触阴影**（不重写任何算法/不注入自研代码，只替换常量）：
   原版 `GXLightAcc_*` 末尾本身就有 5 个沿光方向的采样点，用引擎自己的相机矩阵、
   `cbLightAccParam` 与深度纹理重建视空间位置，做严格的深度前后与垂直距离判定
   （采样点沿光投影落在窗口内、垂直于光的距离小于半径、且采样到的场景点比射线点更靠近相机），
   5 个采样取最大权重后乘到直接光颜色（两个 `SV_Target` 的 RGB，alpha 不动）。
   本插件只把其中硬编码的数值调大，让这套已经正确工作的逻辑够得着、打得中：
   - 采样偏移：`0.03 / 0.075 / 0.14 / 0.23 / 0.36 m` → **`0.05 / 0.12 / 0.24 / 0.40 / 0.60 m`**
   - 垂直判定半径：`3.65 / 3.88 / 4.20 / 4.65 / 5.30 cm` → **`5.5 / 6.5 / 8.0 / 10.0 / 12.5 cm`**
   - 沿光窗口：`(0.012, 0.42) m` → **`(0.012, 0.70) m`**
   - 最终强度：`0.85` → **`0.92`**（权重 `0.975 / 0.9375 / 0.883 / 0.808 / 0.70` 保持不变）
   数值全部烘焙在 `er_cs_twins.bin` 内，改参数需重新生成替换表（见「构建」）。
5. 未覆盖的多光源变体（`PointLight2..12`、`SpotLight2..4` 等）保持原样，
   游戏内会表现为此类多光源 pass 不产生接触阴影（太阳方向光与单光源点/聚光正常）。

## 局限与注意

- 接触阴影只在**屏幕空间、短距离（最长 0.6 m）**有效：被遮挡物必须在屏幕内；
  屏幕外物体、长距离阴影仍由游戏原生阴影贴图负责（两者叠加）。
- 偏移、半径、强度等参数已烘焙进着色器常量，修改需要重新生成 `er_cs_twins.bin`。
- 若画面出现异常，把 ini 的 `Enabled=0`（或面板取消勾选）即可在下次重载关卡后恢复原版光照。

## 构建

GitHub Actions 工作流：`.github/workflows/EldenRingContactShadowAddon_build.yml`，
运行 ABI / 替换表匹配单元测试后交叉编译 Windows 64 位 DLL，并打包
`EldenRingContactShadow.addon64`、`EldenRingContactShadow.ini`、`er_cs_twins.bin`、`README.md`
为 `EldenRingContactShadow-Addon64` 产物。

## 调试视图（诊断条码）

把 `EldenRingContactShadow.ini` 里 `DebugView=1` 后重载关卡（或切换画质），
8 个 `GXLightAcc_*` 着色器会替换为诊断版：不再输出光照，而是输出全屏黑白条码，
用于从一张截图读回实机参数（黑白二值编码，不受色调映射/曝光影响）。

条码布局（基于 `SV_Position` 绝对像素，按 1080p 显示）：

- 行高 **48 px**，块宽 **96 px**；每 8 块为一个 8 位二进制数（块 0 是最低位）。
- **第 0–5 行**（8 位数字，从 x 方向依次读 8 个黑白块，白=1，黑=0）：
  - 行 0：`cbSceneParam` word1 `.z` 的 IEEE 指数位
  - 行 1：word1 `.z` 的尾数高 8 位
  - 行 2：word1 `.w` 的指数位
  - 行 3：word1 `.w` 的尾数高 8 位
  - 行 4：`sat(W / 4096)`，其中 `W = 1/word1.z`
  - 行 5：`sat(H / 4096)`，其中 `H = 1/word1.w`
- **第 6–14 行**（逐像素灰度，0=黑 1=白）：
  - 行 6：映射误差 `< 2px` 标志（整行应为白 = 正常）
  - 行 7：`|ndc| <= 1.05` 标志（整行应为白）
  - 行 8：深度值在 `[0, 1.02]` 标志（整行应为白）
  - 行 9：`sat(err/32)`，err 为用 W/H 反推的像素位置与 `SV_Position` 的偏差（整行应为黑）
  - 行 10：`sat(ndc.x*0.5+0.5)`（左黑右白横向渐变）
  - 行 11：`sat(0.5-ndc.y*0.5)`（上黑下白纵向渐变）
  - 行 12：W/H 落在常见分辨率范围标志（整行应为白）
  - 行 13：`sat(px0/4096)`、行 14：`sat(py0/2304)`（坐标斜坡校验）

正常情况下整屏应出现规则的黑白块；如果画面仍是普通游戏画面，说明替换的
着色器输出没有进入最终画面。读完数据后把 `DebugView` 改回 `0` 并重载关卡即可。

## 原始着色器转储（`Logging=1` 时自动）

开启 `Logging=1` 后，插件会把游戏**原始**（被替换前）的以下像素着色器字节码一次性写到
插件目录的 `ECS_dump/<名字>.dxbc`：`ScreenSpaceAO2*`、`GXLightAcc_*`、`GXLightDeferredAO*`。
用于离线反汇编原版 AO / 光照着色器的资源绑定与常量含义（也是后续接入 XeGTAO 类 AO 的接口依据）。
每个名字只写一次，已存在则跳过。

## 诊断日志（`Logging=1`）

打开日志后，日志文件会额外输出三类诊断行，用于判断替换是否真正在画面中生效：

- `[ECS] PS seen: <名字> len=<字节数> [twin_vanilla=.. diff=..]`
  游戏创建的每个像素着色器（首次出现时）都会记录：名字 + 字节数；
  若名字在替换表里，还会给出原版长度差；若是 `GXLightAcc_*` 但表里没有，标 `NO_TWIN_WITH_THIS_NAME`。
- `[ECS] tracked replaced pipeline handle=0x... name=...`
  我们替换过的着色器被编译成的 PSO 句柄。
- `[ECS] BOUND replaced pipeline ...` / `[ECS] DRAW #n while replaced pipeline bound`
  证明该 PSO 是否真的被命令列表绑定、是否真的被绘制（第一行只出现一次，DRAW 首次及每 2000 次记一次）。

这些只需重新加载一次存档即可收集完整，用于定位「替换了但画面没变」时真正生效的是哪条着色器/管线。
