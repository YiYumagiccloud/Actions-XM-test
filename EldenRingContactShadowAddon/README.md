# EldenRingContactShadow（ReShade 接触阴影插件）

为《艾尔登法环》的直接光照累加像素着色器注入**屏幕空间接触阴影**的 ReShade 6 插件。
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
4. 注入算法（移植自 ShaderInjector 的 `FastContactShadowClipSpace`，在视空间中实现；
   在原有光照累加 PS 末尾，不新增资源绑定/根签名改动）：
   - 从 `cbLightAccParam`（b0）读取 ndc/深度→相机相对世界位置的矩阵 M（word 0..3）与
     世界→视空间旋转矩阵 R（两族均为 word 8..10），与游戏自身着色器一致地用四项点积
     `N = R * M`（包含 R 行的 w 分量与 M 的 word3 分量）解析出 `Proj^-1` 的稀疏参数，
     用深度纹理（SRV 1 通道 0）重建视空间位置与线性眼深度；
     屏幕分辨率取 `cbSceneParam`（b8）word 1 的 `.zw = 1/W, 1/H`（异常时回退 1920×1080）；
   - 法线直接读取 G-buffer 法线（SRV 0 通道 0..2，`normalize(rgb*2-1)`，已是视空间），
     不再用深度邻域重建；光源方向：方向光取 `cbLight`（b5）中该像素 `t4.w*255`
     对应的光源方向（视空间）；点光/聚光用 M 重建世界位置，取 `cbLightAccLightParam`
     （b1）word 0 的光源世界位置求方向，再乘 R 转到视空间；
   - **两端投影**：从像素位置沿法线做像素尺度偏置、沿光方向做偏置得到射线起点，
     终点为 `起点 + 光方向 * 0.45m`；只投影两端到 clip space，并对近平面与左右上下
     四个视锥面做裁剪（`exitT`），屏幕投影长度不足 0.75px 时直接跳过；
   - **屏幕空间步进**：16 步沿投影线段线性推进 uv；每步的视线深度用倒数插值做透视正确插值，
     得到该步的深度区间 `[rayMin, rayMax]`；采样场景深度后做「深度区间重叠」判定：
     `rayMax > sceneEye + bias` 且 `rayMin < sceneEye + thickness` 即视为遮挡；
   - **自适应厚度**：`thickness = clamp(0.00065 + pixelFootprint * 25, max(0.00065, bias), 0.00325)`（米制，
     与 ShaderInjector 方向光族默认值一致；偏置 `bias = max(1/W,1/H)*0.1 ≈ 0.05mm`），
     `pixelFootprint = 2 * sceneEye * (1/tanHalfFov) / 分辨率`，随像素足迹增长至上限；
   - **接收面自遮挡剔除**：跳过前 `0.5 + (1 - saturate(N·L))` 步（掠射角多跳），
     并丢弃落在起点像素内的采样；
   - **距离衰减与保险**：命中步的权重为 `(t)^2`，取最小值后三次方，`shadow = lerp(1, occ^3, 0.70)`，
     并钳制 `shadow >= 0.30` 作为最后保险，避免任何异常输入把整屏压黑；同时乘到两个
     `SV_Target` 的 RGB 颜色输出（直接光漫反射与高光），alpha 不动。
5. 未覆盖的多光源变体（`PointLight2..12`、`SpotLight2..4` 等）保持原样，
   游戏内会表现为此类多光源 pass 不产生接触阴影（太阳方向光与单光源点/聚光正常）。

## 局限与注意

- 接触阴影只在**屏幕空间、短距离**有效：被遮挡物必须在屏幕内且离表面几厘米到几十厘米；
  屏幕外物体、长距离阴影仍由游戏原生阴影贴图负责（两者叠加）。
- 光方向与厚度、强度等参数已烘焙进着色器常量，修改需要重新生成 `er_cs_twins.bin`。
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
