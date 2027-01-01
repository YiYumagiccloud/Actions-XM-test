# EldenRingDLSS（界面汉化版）

上游项目：<https://github.com/masonpetrosky/EldenRingDLSS>（本目录为 v0.4.7 源码副本）

本目录只做了一件事：**把 ReShade 面板（插件 UI）里的英文显示文本翻译成简体中文**。
其它代码（渲染、DLSS/RR 逻辑、配置键名、命令行、文件格式、日志）都保持原样。

## 汉化范围

- `src/addon.cpp` 的 ReShade 面板（Home 标签里的「EldenRingDLSS」页）：
  所有复选框、下拉框、滑块标签、tooltip 说明文字、状态提示行（如「运行中」「需要开启 DLSS」）、
  「问题报告」和「开发者」折叠栏里的文字。
- `src/dlss_models.hpp`：超分辨率 / 光线重建预设名（「自动」「NVIDIA 默认」等）与其 tooltip 帮助。
- 「立即保存报告」按钮的状态提示（正在保存 / 已保存 / 保存失败）。

**没有翻译**（保持英文，避免改动内部逻辑）：

- `status_` 一类的运行时状态串（例如 `DLSS: ready`、`unavailable: ...`），它们同时用于日志和远程控制，
  而且部分代码用 `== "initialized"` / `== "off"` 之类直接比较（翻译会破坏行为）。
- ReShade 自己的日志（`ReShade.log`）、远程控制（`remote.txt`）和 `EldenRingDLSS.ini` 的键名。

### 中文字体注意事项

ReShade 6.9.1 使用 ImGui 1.93 的动态字形字体：
当 ReShade 界面语言是中文时，会加载微软雅黑（`msyh.ttc`），汉化文字可以正常显示。
如果 ReShade 的 Language 是 English，默认字体 ProggyClean 没有中文字形，中文会变成 `?`。

处理办法（任选一）：在 ReShade 设置里把 Language 改成「简体中文」；或修改 `EldenRingDLSS.ini` 里的
`STYLE` / `Font` 指向 `C:\Windows\Fonts\msyh.ttc`。游戏语言无关，随 Windows 显示语言 / ReShade 设置走。

## 修改位置速查

| 要改什么 | 在哪里 |
|---|---|
| 面板上的标签、tooltip、状态行 | `src/addon.cpp`，`OnOverlay()` 与 `FrameGenerationOverlay()`（约 6975–7290 行） |
| 预设名与预设帮助 | `src/dlss_models.hpp`：`kSrNames`、`kRrNames`、`kSrHelp`、`kRrHelp` |
| 报告保存状态 | `src/addon.cpp` 约 1868、1898 行（`SetReportState`） |

只动了显示用的字符串字面量，C++ 逻辑、格式符（`%s` `%d` `%u` 等）与 `%%` 转义都原样保留。
改写时请保留 `printf` 格式符的数量和顺序。

## 构建

### 方式一：GitHub Actions（推荐，本仓库已配好）

工作流：`.github/workflows/EldenRingDLSS_CN_build.yml`

1. 仓库页面 → Actions → 「构建 EldenRingDLSS (汉化版 .addon64)」→ Run workflow（可填版本号，默认 `v0.4.7-cn`）。
2. 工作流会在 `windows-latest` 上依次：
   - 检查 CMake / Ninja（缺了自动装）
   - 执行上游自带的 `tools/fetch_dlss_sdk.ps1`、`tools/fetch_nvapi.ps1`、`tools/fetch_streamline.ps1`
     下载 NVIDIA DLSS SDK、NVAPI、Streamline（这些不上传进仓库）
   - `build.ps1` 编译出 `build/EldenRingDLSS.addon64`（MSVC + Windows SDK 的 fxc/dxc 编译着色器）
   - `tools/package.ps1` 打出完整发布 zip `dist/EldenRingDLSS-0.4.7.zip`
3. 产物在 Actions 的 Artifacts 里：`EldenRingDLSS.addon64`、`EldenRingDLSS.ini`、`EldenRingDLSS-0.4.7.zip`；
   手动触发时还会创建一个同名 Release。

### 方式二：本地 Windows 构建（需要 VS2022 + CMake + Ninja + Windows SDK + PowerShell 7）

```powershell
cd EldenRingDLSS
pwsh tools/fetch_dlss_sdk.ps1
pwsh tools/fetch_nvapi.ps1
pwsh tools/fetch_streamline.ps1
pwsh build.ps1                 # -> build/EldenRingDLSS.addon64
pwsh tools/package.ps1         # 可选，打完整发布包 -> dist/EldenRingDLSS-0.4.7.zip
```

Linux 沙箱里没法交叉编译（MSVC、D3D12 头文件、fxc/dxc 都是 Windows 专属），所以本仓库用
Windows runner 的 Actions 来出包。

## 安装

按上游 `README.md` 的「Installing」：把 `EldenRingDLSS.addon64`、`EldenRingDLSS.ini` 和 NVIDIA 的运行时 DLL
（`nvngx_dlss*.dll`、`sl.*.dll`）放到 ReShade 基目录，或直接用工作流打出的 `EldenRingDLSS-0.4.7.zip`
（内含 `INSTALL.txt`，配合 ReShade 6.9.1 全 addon 版使用）。需要 ReShade 6.9.1（API 21）。
