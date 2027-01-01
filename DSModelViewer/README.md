# DS 模型预览器（DSModelViewer）

从 [DSAnimStudio](https://github.com/Meowmaritus/DSAnimStudio) 中拆出来的**独立魂系模型预览工具**，只保留模型预览相关的解包、解析、贴图匹配与渲染能力，做成一个可以拖放文件、也可以点「打开文件」的 Windows 桌面软件。界面语言为简体中文。

![界面预览](docs/preview.png)

> 图中为测试模型 `AM_M_1500 + BD_M_1500 + HD_M_1500 + LG_M_1500`（黑暗之魂 3 的骑士套部件）一次拖入后自动拼装渲染的效果。

## 功能

- **拖放 / 打开文件**：把模型文件或 `zip` 压缩包直接拖进窗口，或点击「打开文件」多选打开；支持把整个文件夹拖进来。
- **自动解包**：内置 `DCX`（含 Oodle/KRAK）、`BND4`、`BND3`、`ZIP` 解析，`partsbnd.dcx` / `chrbnd.dcx` 等容器会自动取出其中的 `FLVER` 和 `TPF`。
- **整套装备拼装**：一次拖入 `AM`（手臂）、`BD`（身体）、`HD`（头部）、`LG`（腿部）等多个部件，会按同一套角色坐标自动拼成完整角色；之后还可以用「添加部件」分批追加。
- **贴图自动匹配**：按 DS3 的 `xxx_a / xxx_n / xxx_m` 命名规则匹配反照率、法线、金属度贴图；支持 BC1、BC2、BC3、BC4、BC5、BC7 DDS 解码。
- **接近游戏观的渲染**：PBR 近似光照（GGX 高光 + 金属反射 + 程序化棚拍环境）、法线贴图、sRGB/ACES 色调映射、mip 贴图采样；深灰背景 + 绿色地面网格 + 黄色主轴，风格对齐 DSAnimStudio 的模型预览。
- **完整的查看操作**：左键旋转、右键/Shift+左键平移、滚轮缩放、双击/R 重置视角；`W` 线框、`G` 网格、`T` 贴图；右侧面板可单独隐藏/显示每个部件，并显示部件、面数、顶点、贴图统计。
- **PNG 截图**：一键把当前视角按视口分辨率保存为 PNG。
- **中文界面**：全部菜单、状态、报错与提示均为简体中文。

## 下载与运行

在 GitHub Actions 的构建产物（Artifact）`DSModelViewer-win-x64` 中下载 `DSModelViewer-win-x64.zip`，解压后直接运行 `DSModelViewer.exe` 即可（Windows x64，自包含运行时，无需安装 .NET）。

也可以手动触发工作流 `构建 DS 模型预览器 (DSModelViewer)` 并填写版本号，会自动创建带版本号的 Release 并附带压缩包。

> 首次运行若提示缺少 `oo2core_9_win64.dll`，请确认它和 `DSModelViewer.exe` 在同一个文件夹中（发布包已经自带）。

## 使用说明

1. 打开软件后，把 `parts.zip`（或解包后的 4 个 `.partsbnd.dcx`）直接拖进窗口；也可以点击「打开文件」选择。
2. 程序会自动完成 `ZIP → DCX → BND4 → FLVER + TPF` 解包、贴图解码、材质匹配，并拼装渲染。
3. 右侧「已加载部件」的复选框可以单独开关某个部件；勾选掉不想看的部件即可观察被遮挡的位置。
4. 点击「截图」保存当前视角的 PNG 图片。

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
| `Ctrl + O` | 打开文件 |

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

# 直接渲染成 PNG（默认 1000x1000，正面视角）
DSModelViewer --render --out preview.png --size 800x950 parts.zip

# 可选参数：--yaw 180 --pitch 6 --fov 34 --dist 3.4 --exposure 1.55 --no-tex --wire --no-grid
```

## 技术说明

- **模型解析**：使用 [SoulsFormatsNEXT](https://github.com/soulsmods/SoulsFormatsNEXT) 的 NuGet 包 `SoulsFormatsNEXT 2.0.0` 读取 DCX / BND / FLVER2 / TPF。
- **贴图解码**：使用 `BCnEncoder.Net` 在 CPU 上解码 BC1~BC7 DDS；为提升预览性能，超过 1024 的贴图会按 2× 降采样并生成完整 mip 链。
- **渲染**：自研 CPU 软件光栅化器（64×64 瓦片并行、近平面裁剪、透视校正插值、Z-Buffer、平面网格与坐标轴深度测试），不依赖显卡驱动/OpenGL，远程桌面或虚拟机中也能稳定显示。
- **材质规则**：根据材质名中的 `Metal / Crystal / Fabric / Cloth / Leather / Rope / Belt` 推断金属度与粗糙度；DS3 的 matxml 材质在 FLVER 中没有贴图路径，因此通过 TPF 中的 `xxx_a / xxx_n / xxx_m` 后缀匹配。
- **蒙皮**：DS3 部件 FLVER 的顶点已经是绑定姿态下的模型空间坐标（DSAnimStudio 在参考姿态下蒙皮矩阵为单位矩阵），因此静态预览直接渲染原始顶点即可。
- **Oodle 解压**：DS3 PC 版 `partsbnd.dcx` 使用 KRAK 压缩，需要 `oo2core_9_win64.dll`；`Assets/` 中已附带，发布时会复制到程序目录，`Oodle.SearchPaths` 指向程序目录。

### 当前限制

- 仅支持小端序 FLVER2；暂不支持大端序 / 主机版文件与 BND2 容器。
- 当前展示的是**静态绑定姿态**（T-Pose）。测试包内的 `BD_M_1500.anibnd` 只有 `Skeleton.hkx`，不包含动作；护甲本身也没有附带武器模型，所以暂时不会出现游戏中的持剑盾待机动作，这部分可后续再扩展动画与装备挂载。
- 不支持 BND 内嵌的 `MTD / MATXML` 细节贴图（如 DS3 的第二套细节层），仅使用 TPF 中的 `_a / _n / _m` 三张基础贴图。
- 软件渲染在 6~7 万面 + 1024 贴图规模下约 0.15~0.35 秒/帧；拖动时自动降为半分辨率预览，松开后恢复全分辨率。

## 目录结构

```
DSModelViewer/
├─ DSModelViewer.csproj
├─ Program.cs                  入口（GUI / 命令行调试）
├─ App.axaml                   全局深色主题与控件样式
├─ Assets/
│  ├─ app.ico                  应用图标
│  └─ oo2core_9_win64.dll      Oodle 解压库（x64）
├─ Core/
│  ├─ SceneLoader.cs           DCX / BND / ZIP / FLVER / TPF 加载与材质匹配
│  ├─ SceneModel.cs            场景、部件、网格、材质数据结构
│  ├─ Textures.cs              DDS 解码、降采样与 mip 链
│  ├─ SoftwareRenderer.cs      瓦片并行软件光栅化 + PBR 近似着色
│  ├─ OrbitCamera.cs           轨道相机与自动取景
│  └─ PngWriter.cs             PNG 编码（截图输出）
├─ Ui/
│  ├─ MainWindow.axaml(.cs)    主界面与交互逻辑
│  ├─ ModelViewControl.cs      视口控件（鼠标、异步渲染、位图显示）
│  ├─ MessageDialog.cs         中文提示对话框
│  └─ GuiEntry.cs              Avalonia 启动入口
└─ docs/preview.png            界面预览图
```

工作流位于仓库根目录的 `.github/workflows/DSModelViewer_build.yml`，会在 `DSModelViewer/` 有改动时自动编译，也可以手动触发。

## 致谢与许可

- [DSAnimStudio](https://github.com/Meowmaritus/DSAnimStudio)（GPL-3.0）：模型预览的参考实现，包括 FLVER 绑定姿态处理、DS3 材质分类与 PBR 预览风格。
- [SoulsFormatsNEXT](https://github.com/soulsmods/SoulsFormatsNEXT)（GPL-3.0）：DCX / BND / FLVER / TPF 文件格式解析。
- [BCnEncoder.NET](https://github.com/Nominom/BCnEncoder.NET)（MIT）：BC1~BC7 贴图解码。
- [Avalonia](https://avaloniaui.net/)（MIT）：跨平台界面框架。
- `oo2core_9_win64.dll` 版权归 Epic Games / FromSoftware 所有，仅用于解压游戏自带的 Oodle 压缩数据，如介意可删除该文件并从自己的游戏目录复制。

本项目遵循 GPL-3.0 许可，详见 `LICENSE`。
