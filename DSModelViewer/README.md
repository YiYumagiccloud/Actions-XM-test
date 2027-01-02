# DS 模型预览器（DSModelViewer）

从 [DSAnimStudio](https://github.com/Meowmaritus/DSAnimStudio) 中拆出来的**独立魂系模型预览工具**，只保留模型预览相关的解包、解析、贴图匹配与渲染能力，做成一个可以拖放文件、也可以点「打开文件」的桌面软件。界面语言为简体中文，视口默认使用 **OpenGL GPU 加速**渲染。

![界面预览](docs/preview.png)

> 图中为测试模型 `AM_M_1500 + BD_M_1500 + HD_M_1500 + LG_M_1500`（黑暗之魂 3 的骑士套部件）一次拖入后自动拼装渲染的效果，视口左上角为 Blender 风格的实时统计，右侧为贴图 / 部件页签。

![贴图查看器](docs/viewer.png)

> 点击右侧任意贴图会打开 ArtStation 风格的贴图查看器：大图缩放平移、R / G / B / A 分通道查看，并给出每个通道在该贴图里的具体用途、像素统计与引用材质。

![材质分解视图](docs/breakdown.png)

> 点击视口右上角的圆角按钮（或按 `B`）进入**材质分解选择界面**（ArtStation 3D 查看器的 breakdown 效果）：同一模型被斜线切成 6 个条带，从左到右分别以 **法线 / 反照率 / 反射率 / 光泽 / 拓扑 / 原始渲染** 显示，标签沿分割线方向排布，一眼就能看出每张贴图在模型上的作用。鼠标悬停条带会高亮，**点击任意条带即可全屏查看该通道**（点击最后一条「原始渲染」直接回到原始视图）；在条带选择界面不作选择、再点一次按钮就返回原始视图。

![单通道全屏：拓扑](docs/breakdown-focus.png)

> 在分解条带里点「拓扑」后全屏显示该通道（灰色实体表面 + 深色线框边线），左上角为通道标题与下划线，左下角为三角形 / 顶点统计；此时再点右上角按钮或按 `B` 会回到条带选择界面，按 `Esc` 也可以逐级返回（全屏 → 条带选择 → 原始视图）。

## 功能

- **拖放 / 打开文件**：把模型文件或 `zip` 压缩包直接拖进窗口，或点击「打开文件」多选打开；支持把整个文件夹拖进来。
- **两种拖入模式（右上角开关）**：顶栏右侧的开关默认是「拖入替换」——每次拖入新文件会重新加载并替换当前场景；点开后变成「拖入追加」——拖入的文件会作为新部件追加到当前场景，不会清掉已有部件（与「添加部件」按钮相同）。
- **自动解包**：内置 `DCX`（含 Oodle/KRAK）、`BND4`、`BND3`、`ZIP` 解析，`partsbnd.dcx` / `chrbnd.dcx` 等容器会自动取出其中的 `FLVER` 和 `TPF`。
- **整套装备拼装**：一次拖入 `AM`（手臂）、`BD`（身体）、`HD`（头部）、`LG`（腿部）等多个部件，会按同一套角色坐标自动拼成完整角色；之后还可以用「添加部件」分批追加，或者打开「拖入追加」开关后直接拖入追加。
- **贴图自动匹配**：按 DS3 的 `xxx_a / xxx_n / xxx_m` 命名规则匹配基础色、法线（含光泽）、金属度贴图；支持 BC1、BC2、BC3、BC4、BC5、BC7 DDS 解码。
- **按 DS3 的真实通道解读贴图**（参考 [Souls Modding Wiki](https://www.soulsmodding.com/) 与 [DS3 Codex](https://www.fig14.com/ds3/assets.html) 并对照贴图实测）：

  | 贴图 | 通道 | 含义 |
  | --- | --- | --- |
  | `_a` 基础色 | RGB / A | 固有色（sRGB，金属区域画得较暗）/ 不透明度与镂空遮罩 |
  | `_n` 法线 + 光泽 | R、G / **B** / A | 切线空间法线的 X、Y（Z 由 RG 重建）/ **光泽度 gloss = 1 − 粗糙度**（不是法线 Z！）/ 部分部件的附加遮罩 |
  | `_m` 金属度 | R / G、B、A | 金属度遮罩（单通道，白 = 金属）/ 不使用（恒为 0、0、255）；也兼容 MOD 直接放入的 RGB 灰度图 |

  渲染时粗糙度直接取 `_n` 的蓝色通道，金属度取 `_m` 的红色通道；整套贴图缺少对应贴图时才退回按材质名推断的近似值。
- **金属度贴图兼容（MOD）**：原版 `_m` 是 BC4 单通道（只有 R 有数据），但有些 MOD 作者会直接把一张普通灰度图塞进去，R / G / B 三个通道都填了同样的内容。程序默认始终只读 R，所以这种 RGB 灰度图也能正常显示金属度；如果作者把灰度内容只放在 G / B / A 里（R 为空），程序会按贴图内容自动识别并改读有数据的通道。另外，只要材质带有金属度贴图，就由贴图决定金属度，不再因为材质名里没有 `metal` 而忽略贴图。
- **光照调节（顶栏中部）**：顶栏提供四个滑块实时微调 ——「亮度」把整体光照缩放到 0%–200%（同时作用于主光、补光、轮廓光、环境光与棚拍环境反射，默认 50%；设为 0% 会关闭全部灯光，适合在极暗环境下观察材质），「色温」在冷蓝与暖黄之间偏移（默认中性），「方向」让整套三点布光绕模型旋转 0°–360°（默认 0°，模型不方便转动时可以直接转光看不同角度的受光），「聚焦」让主光从原来的宽泛散光（0%，默认）逐渐收拢成聚光（100%）：光锥收窄、光线集中在模型中心，中心更亮、边缘渐暗。四个滑块双击均可恢复默认。GPU 与 CPU 两条渲染路径使用同一套映射与光锥公式（`Core/Lighting.cs`），调到相同位置观感一致；调节只影响光照，不会改通道色值。
- **GPU 硬件渲染（OpenGL）**：把 DSAnimStudio 的渲染管线搬到 OpenGL —— HDR（RGBA16F）离屏渲染 + MSAA + 解析 + ACES 色调映射后处理，着色器与 CPU 版共用同一套 PBR 近似（GGX 高光 + 三点光 + 程序化棚拍环境 + 法线贴图 + 金属度遮罩 + 取自法线贴图蓝通道的光泽度），观感与游戏接近。支持 OpenGL 3.3 Core 与 OpenGL ES 3.0（Windows 上 Avalonia 走 ANGLE / Direct3D11），并开启各向异性过滤与硬件 sRGB 解码。
- **CPU 自动回退**：如果显卡驱动 / OpenGL 不可用（远程桌面、虚拟机、部分 Linux 环境），会自动回退到自研的 CPU 软件光栅化器，并在状态栏右侧标明当前是 `GPU` 还是 `CPU 软件光栅`；也可用环境变量 `DSMV_SOFTWARE=1` 强制使用 CPU 渲染。
- **Blender 风格视口叠加**：部件 / 顶点 / 三角形 / 贴图数量直接显示在视口左上角，右上与右侧空间留给工具面板。
- **材质分解视图（ArtStation breakdown 风格）**：点击视口右上角的圆角按钮（三条斜线图标）或按 `B`，整个视口被斜向分割线切成 6 个条带，同一模型在各条带内分别渲染：
  - **法线**：由 `_n` 的 RG 重建 Z 后得到的切线空间法线（`_n` 的蓝通道是光泽度而不是法线 Z，所以条带里显示的仍是常见的蓝紫色法线）；
  - **反照率**：基础色贴图 `_a` 去光照；
  - **反射率**：金属度遮罩 `_m` 的 R 通道灰度（越亮越接近金属，环境反射越强）；
  - **光泽**：`_n` 的蓝色通道 gloss（1 − 粗糙度），越亮表面越光滑、高光越锐利；
  - **拓扑**：灰色实体表面（半兰伯特明暗）+ 深色线框边线；
  - **原始渲染**：正常的光照 + 贴图画面，点击这一条带直接回到原始视图。
  - **点击条带全屏查看**：分解模式下鼠标悬停条带会高亮，点击任一材质条带后整个视口切换为该通道的全屏视图（左上角通道标题 + 下划线，左下角三角形 / 顶点统计）。
  - **按钮的三段切换（与 ArtStation 一致）**：原始视图点 `///` → 条带选择界面；在条带选择界面点击条带 → 全屏查看该通道；全屏查看时再点 `///` → 回到条带选择界面；若已经在条带选择界面且没有作选择，再点一次 `///` → 返回原始视图。`B` 键与 `///` 按钮行为完全一致，`Esc` 逐级返回（全屏 → 条带选择 → 原始视图）。
  - 分割线角度、条带归属与点击判定由 `BreakdownLayout` 统一计算，GPU 与 CPU 两条渲染路径结果一致；分解视图下会自动隐藏地面网格、坐标轴与视口 HUD，各材质通道旁路曝光 / ACES 色调映射以保证通道色值所见即所得，「原始渲染」条带仍走完整的光照与色调映射。
- **贴图查看器（ArtStation 风格）**：
  - 右侧「贴图」页列出 TPF 中的每一张贴图：缩略图、名称、用途标签（基础色 / 法线 + 光泽 / 金属度 / 未引用）、分辨率；
  - 点击任意贴图打开全屏查看器：滚轮缩放、拖动平移、双击在「适应窗口 / 100%」间切换；
  - 可切换「合成显示 / 红通道 R / 绿通道 G / 蓝通道 B / 透明度 A」，每个通道都有针对当前贴图用途的中文说明（例如基础色贴图的 A 是镂空遮罩、`_n` 的 R / G 是切线空间法线 X / Y、`_n` 的 B 是光泽度而不是法线 Z、`_m` 只有 R 是金属度遮罩）；
  - 显示四个通道的平均值 / 最小值 / 最大值进度条、透明像素比例、Mip 级数，以及引用它的材质名；可用 ← → 在多张贴图间切换。
- **部件管理**：「部件」页签可单独隐藏 / 显示每个部件，方便查看被遮挡的部位；每行右侧的 `✕` 可把该部件从当前场景移除（同步更新贴图列表、统计与渲染，仅被它引用的贴图会一起移除），删空后回到空状态，可重新打开或拖入文件。
- **中文界面**：全部菜单、状态、报错与提示均为简体中文。

## 下载与运行

在 GitHub Actions 的构建产物（Artifact）`DSModelViewer-win-x64` 中下载 `DSModelViewer-win-x64.zip`，解压后直接运行 `DSModelViewer.exe` 即可（Windows x64，自包含运行时，无需安装 .NET）。

也可以手动触发工作流 `构建 DS 模型预览器 (DSModelViewer)` 并填写版本号，会自动创建带版本号的 Release 并附带压缩包。

> 首次运行若提示缺少 `oo2core_9_win64.dll`，请确认它和 `DSModelViewer.exe` 在同一个文件夹中（发布包已经自带）。

## 使用说明

1. 打开软件后，把 `parts.zip`（或解包后的 4 个 `.partsbnd.dcx`）直接拖进窗口；也可以点击「打开文件」选择。
2. 程序会自动完成 `ZIP → DCX → BND4 → FLVER + TPF` 解包、贴图解码、材质匹配，并拼装渲染。
3. 视口左上角显示当前部件数、顶点数、三角形数、贴图数与渲染后端（统计信息只在这里显示一份，底部状态栏只显示当前模式提示）；状态栏右下角显示实际帧耗时与 `GPU · OpenGL ...` / `CPU 软件光栅`。
4. 点击视口右上角的圆角按钮（或按 `B`）进入材质分解选择界面，沿斜切条带对比法线 / 反照率 / 反射率 / 光泽 / 拓扑 / 原始渲染；点击任意条带可全屏查看该通道；在全屏通道里再点按钮或按 `B` 会回到选择界面，在选择界面不作选择再点一次按钮（或按 `B`）则返回原始视图，也可直接点击「原始渲染」条带返回。
5. 在右侧「贴图」页点击任意贴图即可打开查看器，按 `R / G / B / A` 或数字键 `1–5` 检查各通道；按 `Esc` 返回模型。
6. 在「部件」页可以单独开关某个部件，点右侧 `✕` 可将它从场景中移除；拖入很多文件后可以随时删掉多余的部件。
7. 顶栏中部「亮度」「色温」滑块可随时调整灯光强度与冷暖；拖入行为由顶栏右侧「拖入替换 / 拖入追加」开关切换。

### 支持格式

| 输入 | 说明 |
| --- | --- |
| `.partsbnd.dcx` / `.chrbnd.dcx` / `.objbnd.dcx` / `.bnd` | BND4 / BND3 容器，自动读取内部 FLVER 与 TPF |
| `.flver` / `.flver.dcx` | FLVER2 模型（黑暗之魂 3、血源、只狼、艾尔登法环等） |
| `.tpf` / `.tpf.dcx` | 贴图包，按同名规则匹配给模型 |
| `.zip` | 自动解压其中的模型文件，可直接把模型压缩包拖进来 |
| 文件夹 | 递归扫描文件夹中的受支持文件（最多 400 个） |

### 快捷键

| 操作 | 功能 |
| --- | --- |
| 左键拖动 | 旋转视角 |
| 右键拖动 / Shift + 左键拖动 | 平移视角 |
| 滚轮 | 缩放 |
| 双击 / `R` | 重置视角并重新取景 |
| `W` | 线框模式 |
| `G` | 显示 / 隐藏地面网格 |
| `T` | 开启 / 关闭贴图 |
| `B` | 材质分解：原始视图 ↔ 条带选择界面；全屏通道 → 条带选择界面 |
| 条带选择界面点击条带 | 全屏查看该材质通道（点「原始渲染」条带直接回原始视图） |
| 分解视图内 `Esc` | 逐级返回：全屏通道 → 条带选择界面 → 原始视图 |
| `Ctrl + O` | 打开文件 |
| 查看器内 `1`–`5` | 合成 / R / G / B / A 通道 |
| 查看器内 `←` `→` | 上一张 / 下一张贴图 |
| 查看器内 `Esc` | 返回模型视图 |

## 从源码构建

需要 .NET 9 SDK。

```powershell
# 调试运行
dotnet run --project DSModelViewer\DSModelViewer.csproj

# 发布 Windows x64 自包含版本
dotnet publish DSModelViewer\DSModelViewer.csproj -c Release -r win-x64 --self-contained true -o publish
```

Linux 下也可以交叉发布 Windows 版本：

```bash
dotnet publish DSModelViewer/DSModelViewer.csproj -c Release -r win-x64 --self-contained true -o publish
```

### 命令行调试模式

程序内置了无界面的调试入口，方便批量验证渲染结果：

```bash
# 查看解析统计
DSModelViewer --info parts.zip

# 直接渲染成 PNG（默认 1000x1000，正面视角，CPU 渲染器）
DSModelViewer --render --out preview.png --size 800x950 parts.zip

# 可选参数：--yaw 180 --pitch 6 --fov 34 --dist 3.4 --exposure 1.55 --no-tex --wire --no-grid
```

## 技术说明

- **模型解析**：使用 [SoulsFormatsNEXT](https://github.com/soulsmods/SoulsFormatsNEXT) 的 NuGet 包 `SoulsFormatsNEXT 2.0.0` 读取 DCX / BND / FLVER2 / TPF。
- **贴图解码**：使用 `BCnEncoder.Net` 在 CPU 上解码 BC1~BC7 DDS；为提升预览性能，超过 1024 的贴图会按 2× 降采样并生成完整 mip 链。
- **GPU 渲染（主路径）**：`Core/GlRenderer.cs` + `Ui/GlViewport.cs`。`GlViewport` 继承 Avalonia 的 `OpenGlControlBase`，在 GL 线程里通过 OpenTK 绑定调用 OpenGL；`GlRenderer` 使用 HDR RGBA16F 离屏 MSAA 渲染 + 解析 + 全屏三角形色调映射（ACES + gamma 2.2，背景渐变对齐参考效果），实心渲染 / 格子地面 / 坐标轴 / 线框边线分通道绘制。着色器同时兼容 `#version 330 core` 与 `#version 300 es`。窗口合成需要 GPU 后端：Windows 使用 ANGLE（Direct3D11），Linux 在启动时优先请求 X11 EGL 模式。
- **CPU 回退**：`Core/SoftwareRenderer.cs` 为自研软件光栅化器（64×64 瓦片并行、近平面裁剪、透视校正插值、Z-Buffer、平面网格与坐标轴深度测试），在 OpenGL 初始化失败、上下文丢失或 4 秒内没有输出画面时自动接管视口；`DSMV_SOFTWARE=1` 可强制使用。
- **贴图查看器**：`Ui/TextureViewer.axaml(.cs)`，读取已解码的 `TextureData` 顶层 Mip 生成各通道位图（合成模式做 alpha 预乘并叠加棋盘格），文字说明按贴图用途（`_a / _n / _m`）与通道区分；缩略图和查看器位图均使用 `WriteableBitmap`，不产生额外文件。
- **贴图通道（DS3）**：`_a` 的 RGB 是 sRGB 基础色、A 是镂空遮罩；`_n` 的 R / G 是切线空间法线 X / Y（Z 由 `1 − x² − y²` 重建），**B 是光泽度 gloss（1 − 粗糙度）**，A 在部分部件里有附加数据但当前未读取；`_m` 默认是单通道（BC4）金属度遮罩，只读 R；MOD 常见的 RGB 灰度图同样只读 R，R 通道为空时按内容自动回退到 G / B / A。GPU 与 CPU 两条渲染路径都按这套规则取 gloss 与 metallic。
- **材质规则**：DS3 的 matxml 材质在 FLVER 中没有贴图路径，因此通过 TPF 中的 `xxx_a / xxx_n / xxx_m` 后缀匹配。有金属度贴图时直接以贴图为准（系数为 1，金属度 = 贴图对应通道）；没有贴图时退回按材质名中的 `Metal / Crystal / Fabric / Cloth / Leather / Rope / Belt` 推断近似值。粗糙度 = `1 − _n.B`。
- **蒙皮**：DS3 部件 FLVER 的顶点已经是绑定姿态下的模型空间坐标（DSAnimStudio 在参考姿态下蒙皮矩阵为单位矩阵），因此静态预览直接渲染原始顶点即可。
- **Oodle 解压**：DS3 PC 版 `partsbnd.dcx` 使用 KRAK 压缩，需要 `oo2core_9_win64.dll`；`Assets/` 中已附带，发布时会复制到程序目录，`Oodle.SearchPaths` 指向程序目录。

### 当前限制

- 仅支持小端序 FLVER2；暂不支持大端序 / 主机版文件与 BND2 容器。
- 当前展示的是**静态绑定姿态**（T-Pose）。测试包内的 `BD_M_1500.anibnd` 只有 `Skeleton.hkx`，不包含动作；护甲本身也没有附带武器模型，所以暂时不会出现游戏中的持剑盾待机动作，这部分可后续再扩展动画与装备挂载。
- 不支持 BND 内嵌的 `MTD / MATXML` 细节贴图（如 DS3 的第二套细节层）与 `_r` 反射率（F0）贴图，仅使用 TPF 中的 `_a / _n / _m` 三张基础贴图；`_n` 的 A 通道附加遮罩与 `_s`（shininess）贴图暂未使用，金属区域的高光颜色用基础色近似。
- 在缺少 GPU 合成后端的系统（无显卡驱动的远程桌面 / 虚拟机 / Xvfb 等）上，Avalonia 的 `OpenGlControlBase` 无法初始化，程序会在 4 秒后自动回退到 CPU 软件光栅化（6~7 万面 + 1024 贴图约 0.15~0.35 秒/帧，拖动时自动降为半分辨率预览）。
- 贴图列表最多显示前 80 张缩略图，但查看器内可翻阅全部贴图。

## 目录结构

```
DSModelViewer/
├─ DSModelViewer.csproj
├─ Program.cs                  入口（GUI / 命令行调试）
├─ App.axaml                   全局深色主题、设计令牌与控件样式
├─ Assets/
│  ├─ app.ico                  应用图标
│  └─ oo2core_9_win64.dll      Oodle 解压库（x64）
├─ Core/
│  ├─ SceneLoader.cs           DCX / BND / ZIP / FLVER / TPF 加载与材质匹配
│  ├─ SceneModel.cs            场景、部件、网格、材质数据结构
│  ├─ Textures.cs              DDS 解码、降采样与 mip 链
│  ├─ GlRenderer.cs            OpenGL / OpenGL ES 硬件渲染器（HDR + MSAA + 色调映射）
│  ├─ SoftwareRenderer.cs      CPU 回退：瓦片并行软件光栅化 + PBR 近似着色
│  ├─ BreakdownLayout.cs       材质分解视图的条带几何与 6 个条带定义（GPU / CPU / 叠加层共用）
│  ├─ Lighting.cs              光照调节（整体强度、色温、布光方向旋转与聚光光锥，GPU / CPU 共用）
│  ├─ OrbitCamera.cs           轨道相机与自动取景
│  └─ PngWriter.cs             PNG 编码（截图输出）
├─ Ui/
│  ├─ MainWindow.axaml(.cs)    主界面：顶栏、视口 HUD、贴图/部件侧栏、状态栏
│  ├─ ModelViewControl.cs      视口控件（GPU/CPU 双路径、鼠标交互、条带点击）
│  ├─ GlViewport.cs            Avalonia GL 视口与渲染线程桥接
│  ├─ BreakdownOverlay.cs      材质分解视图叠加层（分割线、通道标签、悬停高亮、全屏通道标题）
│  ├─ TextureViewer.axaml(.cs) 贴图查看器（RGBA 分通道、用途解析、像素统计）
│  ├─ MessageDialog.cs         中文提示对话框
│  └─ GuiEntry.cs              Avalonia 启动入口
└─ docs/
   ├─ preview.png              界面预览图
   ├─ viewer.png               贴图查看器预览图
   ├─ breakdown.png            材质分解视图（斜切 6 条带）预览图
   └─ breakdown-focus.png      单通道全屏（拓扑）预览图
```

工作流位于仓库根目录的 `.github/workflows/DSModelViewer_build.yml`，会在 `DSModelViewer/` 有改动时自动编译，也可以手动触发。

## 致谢与许可

- [DSAnimStudio](https://github.com/Meowmaritus/DSAnimStudio)（GPL-3.0）：模型预览的参考实现，包括 FLVER 绑定姿态处理、DS3 材质分类、PBR 预览风格以及 HDR + MSAA + 色调映射的渲染管线。
- [SoulsFormatsNEXT](https://github.com/soulsmods/SoulsFormatsNEXT)（GPL-3.0）：DCX / BND / FLVER / TPF 文件格式解析。
- [BCnEncoder.NET](https://github.com/Nominom/BCnEncoder.NET)（MIT）：BC1~BC7 贴图解码。
- [Avalonia](https://avaloniaui.net/)（MIT）：跨平台界面框架。
- [OpenTK](https://opentk.net/)（MIT）：OpenGL 绑定。
- `oo2core_9_win64.dll` 版权归 Epic Games / FromSoftware 所有，仅用于解压游戏自带的 Oodle 压缩数据，如介意可删除该文件并从自己的游戏目录复制。

本项目遵循 GPL-3.0 许可，详见 `LICENSE`。
