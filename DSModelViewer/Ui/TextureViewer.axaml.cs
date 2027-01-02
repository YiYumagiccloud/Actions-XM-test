using System.Runtime.InteropServices;
using Avalonia;
using Avalonia.Controls;
using Avalonia.Controls.Primitives;
using Avalonia.Input;
using Avalonia.Interactivity;
using Avalonia.Layout;
using Avalonia.Markup.Xaml;
using Avalonia.Media;
using Avalonia.Media.Imaging;
using Avalonia.Platform;
using DSModelViewer.Core;

namespace DSModelViewer.Ui;

/// <summary>贴图查看器中的一条记录：贴图本体 + 用途标签 + 引用它的材质名。</summary>
public sealed class TextureViewItem
{
    public TextureData Texture = null!;
    public string[] Roles = Array.Empty<string>();
    public string[] Materials = Array.Empty<string>();
}

/// <summary>
/// ArtStation 风格的贴图查看器：大图预览、RGBA 分通道查看、通道用途解析与像素统计。
/// </summary>
public partial class TextureViewer : UserControl
{
    public event Action? Closed;

    private readonly TextureCanvas _canvas;
    private readonly TextBlock _titleText, _metaText, _indexText, _roleDesc, _usedByText;
    private readonly TextBlock _activeBadgeText, _activeTitle, _activeDesc, _coverageText;
    private readonly Border _activeBadge;
    private readonly StackPanel _roleChips, _channelButtons;
    private readonly Grid _statsGrid;
    private readonly Button _backButton, _prevButton, _nextButton;

    private IReadOnlyList<TextureViewItem> _items = Array.Empty<TextureViewItem>();
    private int _index;
    private int _mode;
    private bool _suppress;
    private bool _built;

    private readonly Dictionary<int, WriteableBitmap> _bitmaps = new();
    private double[,]? _stats; // [channel, 0=mean 1=min 2=max]
    private double _transparentFraction;

    private static readonly IBrush PrimaryText = new SolidColorBrush(Color.Parse("#E9EDF2"));
    private static readonly IBrush SecondaryText = new SolidColorBrush(Color.Parse("#A8B3BF"));
    private static readonly IBrush MutedText = new SolidColorBrush(Color.Parse("#7C8896"));
    private static readonly IBrush AccentChipBg = new SolidColorBrush(Color.Parse("#1B3A2C"));
    private static readonly IBrush AccentChipFg = new SolidColorBrush(Color.Parse("#A9EDC8"));
    private static readonly IBrush NeutralChipBg = new SolidColorBrush(Color.Parse("#232830"));
    private static readonly IBrush NeutralChipFg = new SolidColorBrush(Color.Parse("#8E99A6"));
    private static readonly IBrush DividerBrush = new SolidColorBrush(Color.Parse("#2A3038"));

    // 通道配色（用于按钮徽标、统计条）
    private static readonly Color[] ChannelColors =
    {
        Color.Parse("#3C4654"), // RGBA
        Color.Parse("#B4454C"), // R
        Color.Parse("#2F8F52"), // G
        Color.Parse("#3B6FC4"), // B
        Color.Parse("#6E7A88"), // A
    };

    private static readonly string[] ModeNames = { "合成显示", "红通道 R", "绿通道 G", "蓝通道 B", "透明度 A" };
    private static readonly string[] ModeBadges = { "RGBA", "R", "G", "B", "A" };
    private static readonly string[] ModeSubs =
    {
        "RGBA 四通道合成，透明处显示棋盘格",
        "单独查看红色分量（灰度显示）",
        "单独查看绿色分量（灰度显示）",
        "单独查看蓝色分量（灰度显示）",
        "单独查看不透明度（灰度显示）",
    };

    public TextureViewer()
    {
        AvaloniaXamlLoader.Load(this);
        _backButton = Find<Button>("BackButton");
        _prevButton = Find<Button>("PrevButton");
        _nextButton = Find<Button>("NextButton");
        _titleText = Find<TextBlock>("TitleText");
        _metaText = Find<TextBlock>("MetaText");
        _indexText = Find<TextBlock>("IndexText");
        _roleDesc = Find<TextBlock>("RoleDesc");
        _usedByText = Find<TextBlock>("UsedByText");
        _activeBadge = Find<Border>("ActiveBadge");
        _activeBadgeText = Find<TextBlock>("ActiveBadgeText");
        _activeTitle = Find<TextBlock>("ActiveTitle");
        _activeDesc = Find<TextBlock>("ActiveDesc");
        _coverageText = Find<TextBlock>("CoverageText");
        _roleChips = Find<StackPanel>("RoleChips");
        _channelButtons = Find<StackPanel>("ChannelButtons");
        _statsGrid = Find<Grid>("StatsGrid");
        _canvas = Find<TextureCanvas>("Canvas");

        _backButton.Click += (_, _) => Close();
        _prevButton.Click += (_, _) => ShowPrev();
        _nextButton.Click += (_, _) => ShowNext();
    }

    private T Find<T>(string name) where T : Control =>
        this.FindControl<T>(name) ?? throw new InvalidOperationException($"缺少查看器控件：{name}");

    // ================= 对外接口 =================

    public bool IsOpen => IsVisible;

    public TextureData? CurrentTexture =>
        _index >= 0 && _index < _items.Count ? _items[_index].Texture : null;

    public void Open(IReadOnlyList<TextureViewItem> items, int index)
    {
        if (items.Count == 0) return;
        _items = items;
        _index = Math.Clamp(index, 0, items.Count - 1);
        IsVisible = true;
        EnsureChannelButtons();
        LoadCurrent();
    }

    public void Close()
    {
        if (!IsVisible) return;
        IsVisible = false;
        ReleaseBitmaps();
        _items = Array.Empty<TextureViewItem>();
        _stats = null;
        _canvas.SetBitmap(null);
        Closed?.Invoke();
    }

    public void ShowPrev()
    {
        if (_items.Count <= 1) return;
        _index = (_index - 1 + _items.Count) % _items.Count;
        LoadCurrent();
    }

    public void ShowNext()
    {
        if (_items.Count <= 1) return;
        _index = (_index + 1) % _items.Count;
        LoadCurrent();
    }

    public void SelectMode(int mode)
    {
        if (mode < 0 || mode > 4) return;
        SetMode(mode);
    }

    // ================= 通道按钮 =================

    private void EnsureChannelButtons()
    {
        if (_built) return;
        _built = true;
        for (int mode = 0; mode < 5; mode++)
        {
            int m = mode;
            var badge = new Border
            {
                Width = 24,
                Height = 24,
                CornerRadius = new CornerRadius(5),
                Background = new SolidColorBrush(ChannelColors[mode]),
                VerticalAlignment = VerticalAlignment.Center,
                Child = new TextBlock
                {
                    Text = ModeBadges[mode],
                    FontSize = mode == 0 ? 8 : 11.5,
                    FontWeight = FontWeight.Bold,
                    Foreground = Brushes.White,
                    HorizontalAlignment = HorizontalAlignment.Center,
                    VerticalAlignment = VerticalAlignment.Center,
                },
            };

            var title = new TextBlock
            {
                Text = ModeNames[mode],
                FontSize = 12,
                Foreground = PrimaryText,
                FontWeight = FontWeight.Medium,
            };
            var sub = new TextBlock
            {
                Text = ModeSubs[mode],
                FontSize = 10,
                Foreground = MutedText,
                TextTrimming = TextTrimming.CharacterEllipsis,
            };
            var texts = new StackPanel
            {
                Spacing = 1,
                Margin = new Thickness(9, 0, 0, 0),
                VerticalAlignment = VerticalAlignment.Center,
            };
            texts.Children.Add(title);
            texts.Children.Add(sub);

            var grid = new Grid { ColumnDefinitions = new ColumnDefinitions("Auto,*") };
            grid.Children.Add(badge);
            Grid.SetColumn(texts, 1);
            grid.Children.Add(texts);

            var btn = new ToggleButton
            {
                Classes = { "channel" },
                Content = grid,
                Tag = mode,
                HorizontalAlignment = HorizontalAlignment.Stretch,
                HorizontalContentAlignment = HorizontalAlignment.Stretch,
            };
            btn.Click += (_, _) =>
            {
                if (_suppress) return;
                SetMode(m);
            };
            _channelButtons.Children.Add(btn);
        }
    }

    private void SetMode(int mode)
    {
        _mode = mode;
        _suppress = true;
        for (int i = 0; i < _channelButtons.Children.Count; i++)
        {
            if (_channelButtons.Children[i] is ToggleButton tb)
                tb.IsChecked = i == mode;
        }
        _suppress = false;
        UpdateImage();
        UpdateChannelPanel();
    }

    // ================= 载入当前贴图 =================

    private void LoadCurrent()
    {
        if (_index < 0 || _index >= _items.Count) return;
        var item = _items[_index];
        var tex = item.Texture;

        ReleaseBitmaps();
        _canvas.SetBitmap(null);

        _titleText.Text = tex.Name;
        bool albedoKind = item.Roles.Contains("基础色");
        string alphaNote = !tex.HasAlpha ? "无 A 数据" : albedoKind ? "含透明 / 镂空通道" : "含 A 通道数据";
        _metaText.Text = $"{tex.Width}×{tex.Height} · Mip {tex.MipCount} 级 · {alphaNote}";
        _indexText.Text = $"{_index + 1} / {_items.Count}";
        _prevButton.IsEnabled = _items.Count > 1;
        _nextButton.IsEnabled = _items.Count > 1;

        BuildRoleChips(item);
        ComputeStats(tex);
        _roleDesc.Text = RoleDescription(item.Roles, tex);
        _usedByText.Text = item.Materials.Length > 0
            ? "被材质引用：" + string.Join("、", item.Materials)
            : "当前没有被任何材质引用。";

        _mode = 0;
        _suppress = true;
        for (int i = 0; i < _channelButtons.Children.Count; i++)
            if (_channelButtons.Children[i] is ToggleButton tb) tb.IsChecked = i == 0;
        _suppress = false;

        UpdateImage();
        UpdateChannelPanel();
    }

    private void BuildRoleChips(TextureViewItem item)
    {
        _roleChips.Children.Clear();
        if (item.Roles.Length == 0)
        {
            _roleChips.Children.Add(MakeChip("未引用", false));
            return;
        }
        foreach (string role in item.Roles)
            _roleChips.Children.Add(MakeChip(role, true));
    }

    private static Border MakeChip(string text, bool accent) => new()
    {
        Background = accent ? AccentChipBg : NeutralChipBg,
        CornerRadius = new CornerRadius(4),
        Padding = new Thickness(6, 1, 6, 2),
        VerticalAlignment = VerticalAlignment.Center,
        Child = new TextBlock
        {
            Text = text,
            FontSize = 10,
            Foreground = accent ? AccentChipFg : NeutralChipFg,
        },
    };

    // ================= 位图生成 =================

    private void ReleaseBitmaps()
    {
        foreach (var bmp in _bitmaps.Values) bmp.Dispose();
        _bitmaps.Clear();
    }

    private void UpdateImage()
    {
        var tex = CurrentTexture;
        if (tex == null) return;
        if (!_bitmaps.TryGetValue(_mode, out var bmp))
        {
            bmp = BuildBitmap(tex, _mode);
            _bitmaps[_mode] = bmp;
        }
        _canvas.SetBitmap(bmp);
    }

    private static WriteableBitmap BuildBitmap(TextureData tex, int mode)
    {
        var mip = tex.Mips[0];
        int w = mip.Width, h = mip.Height;
        var bmp = new WriteableBitmap(new PixelSize(w, h), new Vector(96, 96),
            PixelFormat.Bgra8888, AlphaFormat.Premul);
        byte[] src = mip.Pixels;
        byte[] dst = new byte[w * h * 4];

        switch (mode)
        {
            case 0: // RGBA 合成（预乘 alpha，透明处露出棋盘格）
                for (int i = 0; i < src.Length; i += 4)
                {
                    byte r = src[i], g = src[i + 1], b = src[i + 2], a = src[i + 3];
                    dst[i] = (byte)(b * a / 255);
                    dst[i + 1] = (byte)(g * a / 255);
                    dst[i + 2] = (byte)(r * a / 255);
                    dst[i + 3] = a;
                }
                break;
            case 1: // R
            case 2: // G
            case 3: // B
            case 4: // A
                int offset = mode - 1;
                for (int i = 0; i < src.Length; i += 4)
                {
                    byte v = src[i + offset];
                    dst[i] = v;
                    dst[i + 1] = v;
                    dst[i + 2] = v;
                    dst[i + 3] = 255;
                }
                break;
        }

        using (var fb = bmp.Lock())
        {
            int rowBytes = w * 4;
            for (int y = 0; y < h; y++)
                Marshal.Copy(dst, y * rowBytes, fb.Address + y * fb.RowBytes, rowBytes);
        }
        return bmp;
    }

    // ================= 通道说明与统计 =================

    private void ComputeStats(TextureData tex)
    {
        var mip = tex.Mips[0];
        byte[] px = mip.Pixels;
        long n = mip.Width * (long)mip.Height;
        if (n <= 0)
        {
            _stats = new double[4, 3];
            _transparentFraction = 0;
            return;
        }
        long[] sum = new long[4];
        int[] min = { 255, 255, 255, 255 };
        int[] max = { 0, 0, 0, 0 };
        long transparent = 0;
        for (int i = 0; i < px.Length; i += 4)
        {
            for (int c = 0; c < 4; c++)
            {
                int v = px[i + c];
                sum[c] += v;
                if (v < min[c]) min[c] = v;
                if (v > max[c]) max[c] = v;
            }
            if (px[i + 3] < 10) transparent++;
        }
        var st = new double[4, 3];
        for (int c = 0; c < 4; c++)
        {
            st[c, 0] = sum[c] / (double)n;
            st[c, 1] = min[c];
            st[c, 2] = max[c];
        }
        _stats = st;
        _transparentFraction = transparent / (double)n;
    }

    private static string RoleKind(string[] roles)
    {
        if (roles.Contains("法线")) return "normal";
        if (roles.Contains("金属度")) return "metallic";
        if (roles.Contains("反射率")) return "reflectance";
        if (roles.Contains("基础色")) return "albedo";
        return "unknown";
    }

    /// <summary>用最高级 Mip 的统计判断某通道是否有内容（有变化或不是常量 0）。</summary>
    private bool ChannelVaries(int c) => _stats != null && _stats[c, 2] - _stats[c, 1] > 2;
    private bool ChannelHasData(int c) => ChannelVaries(c) || (_stats != null && _stats[c, 0] > 4);
    private static string ChannelName(int c) => c == 0 ? "R" : c == 1 ? "G" : c == 2 ? "B" : "A";

    private string RoleDescription(string[] roles, TextureData? tex)
    {
        if (roles.Contains("基础色"))
            return "基础色贴图（_a）：模型表面的固有色，按 sRGB 解释。RGB 是颜色本身（Dark Souls 3 的金属区域通常画得较暗），A 通道用作不透明度 / 镂空遮罩。";
        if (roles.Contains("法线"))
            return "法线 + 光泽贴图（_n）：Dark Souls 3 的打包方式很特别——R、G 是切线空间法线的 X / Y 分量，蓝色通道 B 不是法线 Z，而是光泽度 gloss（1 − 粗糙度）；A 通道在部分部件里存放附加遮罩。渲染时用 RG 重建法线 Z，B 决定表面的光滑程度与高光锐利度。";
        if (roles.Contains("金属度"))
        {
            int ch = tex?.GetMetalChannel() ?? 0;
            if (ch != 0)
                return $"金属度贴图（_m）：标准 DS3 金属度贴图是 BC4 单通道（只有 R 有数据），但这张图把灰度内容放在了 {ChannelName(ch)} 通道（R 通道为空）。程序会自动改读 {ChannelName(ch)} 作为金属度——白色表示金属（铠甲、武器），黑色表示非金属（布料、皮革），中间值为过渡；粗糙度 / 光泽不在 _m 里，而在法线贴图 _n 的蓝色通道。";
            bool extra = ChannelHasData(1) || ChannelHasData(2);
            if (extra)
                return "金属度贴图（_m）：这张是 MOD 常见的 RGB 灰度图——作者没有清掉其它通道，R / G / B 都填了内容（通常三者一致）。渲染时只读取 R 通道作为金属度（白色金属、黑色非金属），其它通道不参与计算；粗糙度 / 光泽仍取自法线贴图 _n 的蓝色通道。";
            return "金属度贴图（_m）：单通道灰度图，只有 R 通道有效——白色表示金属（铠甲、武器），黑色表示非金属（布料、皮革），中间值为过渡。G、B 在这套贴图里恒为 0、A 恒为 255，都不承载信息；粗糙度 / 光泽不在这张图里，而在法线贴图 _n 的蓝色通道。";
        }
        if (roles.Contains("反射率"))
            return "反射率贴图（_r）：高光反射颜色 F0（specular workflow），金属的反射颜色写在这里，非金属接近黑色。";
        return "该贴图没有被当前材质引用，或用途未知，仍可逐通道查看其内容。";
    }

    private string CompositeDescription(string[] roles, TextureData? tex)
    {
        if (roles.Contains("基础色"))
            return "按原始 RGBA 显示基础色贴图，透明像素处露出棋盘格。";
        if (roles.Contains("法线"))
            return "按原始 RGBA 显示法线贴图：R / G 是切线空间法线方向，B 通道是光泽度而不是法线 Z，所以它不像常见的蓝紫色法线图，而是偏灰、带明暗斑块——亮的地方更光滑。";
        if (roles.Contains("金属度"))
        {
            int ch = tex?.GetMetalChannel() ?? 0;
            if (ch != 0)
                return $"按原始 RGBA 显示金属度贴图：灰度数据实际存放在 {ChannelName(ch)} 通道，渲染时自动读取该通道，越亮金属度越高。";
            if (ChannelHasData(1) || ChannelHasData(2))
                return "按原始 RGBA 显示金属度贴图：这是 RGB 灰度图（三个颜色通道内容一致），渲染时只读取 R 通道，越亮金属度越高。";
            return "按原始 RGBA 显示金属度贴图：只有红色通道有内容，越亮金属度越高。";
        }
        if (roles.Contains("反射率"))
            return "按原始 RGBA 显示反射率（F0）贴图。";
        return "按原始 RGBA 显示贴图内容。";
    }

    private string ChannelDescription(string[] roles, int mode, TextureData? tex)
    {
        if (mode == 0) return CompositeDescription(roles, tex);
        string kind = RoleKind(roles);
        return kind switch
        {
            "albedo" => mode switch
            {
                1 => "基础色的红色分量（sRGB）。数值越高，表面的红色越强。",
                2 => "基础色的绿色分量（sRGB）。",
                3 => "基础色的蓝色分量（sRGB）。",
                _ => "不透明度 / 镂空遮罩。低于 0.04 的像素在渲染时会被直接丢弃（如布料破口、发丝边缘）。",
            },
            "normal" => mode switch
            {
                1 => "切线空间法线的 X 分量，0.5（中灰）表示不向左右倾斜，越亮 / 越暗表示朝右 / 朝左偏转。渲染时与 G 一起重建法线。",
                2 => "切线空间法线的 Y 分量，0.5（中灰）表示不向上下倾斜。渲染时与 R 一起重建法线。",
                3 => "光泽度 gloss（1 − 粗糙度），不是法线 Z！越亮表面越光滑、高光越锐利；越暗越粗糙、越哑光。渲染时用它决定材质的粗糙度。",
                _ => "附加遮罩 / 强度：部分部件的法线贴图会在 A 通道里存额外数据（如金属度、反射率乘数），其余贴图为全白。当前版本未读取。",
            },
            "metallic" => mode switch
            {
                1 => (tex?.GetMetalChannel() ?? 0) == 0
                    ? "金属度遮罩：越亮金属感越强——白色为金属（高光颜色接近基础色、环境反射强），黑色为非金属（布料、皮革）。"
                    : "这张贴图的 R 通道没有内容，金属度不使用它（程序已自动改读其它通道）。",
                2 => (tex?.GetMetalChannel() ?? 0) == 1
                    ? "金属度遮罩（自动识别）：作者把灰度数据放在了绿色通道，渲染时读取它作为金属度。"
                    : ChannelHasData(1)
                        ? "这张 MOD 贴图在绿色通道也填了内容（通常与 R 相同），但不是金属度的来源——仍然只读取 R 通道。"
                        : "未使用。标准 _m 是单通道（BC4）贴图，绿色通道恒为 0。",
                3 => (tex?.GetMetalChannel() ?? 0) == 2
                    ? "金属度遮罩（自动识别）：作者把灰度数据放在了蓝色通道，渲染时读取它作为金属度。"
                    : ChannelHasData(2)
                        ? "这张 MOD 贴图在蓝色通道也填了内容（通常与 R 相同），但不是金属度的来源——仍然只读取 R 通道。粗糙度 / 光泽也不在 _m 里，而在法线贴图 _n 的蓝色通道。"
                        : "未使用。蓝色通道恒为 0——粗糙度 / 光泽不在 _m 里，而在法线贴图 _n 的蓝色通道。",
                _ => (tex?.GetMetalChannel() ?? 0) == 3
                    ? "金属度遮罩（自动识别）：作者把灰度数据放在了 Alpha 通道，渲染时读取它作为金属度。"
                    : "未使用。Alpha 通道不参与金属度计算（标准 _m 中恒为 255）。",
            },
            "reflectance" => mode switch
            {
                1 => "高光反射颜色 F0 的红色分量。",
                2 => "高光反射颜色 F0 的绿色分量。",
                3 => "高光反射颜色 F0 的蓝色分量。",
                _ => "反射率贴图的附加遮罩。",
            },
            _ => mode switch
            {
                1 => "颜色 / 数据的红色分量。",
                2 => "颜色 / 数据的绿色分量。",
                3 => "颜色 / 数据的蓝色分量。",
                _ => "透明度 / 遮罩分量。",
            },
        };
    }

    private void UpdateChannelPanel()
    {
        var item = _index >= 0 && _index < _items.Count ? _items[_index] : null;
        string[] roles = item?.Roles ?? Array.Empty<string>();
        var tex = item?.Texture;

        _activeBadge.Background = new SolidColorBrush(ChannelColors[_mode]);
        _activeBadgeText.Text = ModeBadges[_mode];
        _activeTitle.Text = ModeNames[_mode];
        _activeDesc.Text = ChannelDescription(roles, _mode, tex);

        _statsGrid.Children.Clear();
        if (_stats != null)
        {
            if (_mode == 0)
            {
                for (int c = 0; c < 4; c++) AddStatRow(c, c);
            }
            else
            {
                AddStatRow(0, _mode - 1);
            }
        }

        if (tex == null || _stats == null)
        {
            _coverageText.Text = "";
            return;
        }
        if (_mode == 0 && tex.HasAlpha)
            _coverageText.Text = roles.Contains("基础色")
                ? $"透明像素（A < 0.04，渲染时会被丢弃）：{_transparentFraction * 100:0.0}%"
                : $"A 通道低于 0.04 的像素：{_transparentFraction * 100:0.0}%";
        else if (_mode == 4)
            _coverageText.Text = roles.Contains("基础色")
                ? $"低于 0.04（镂空阈值，渲染时被丢弃）的像素：{_transparentFraction * 100:0.0}%"
                : $"A 通道低于 0.04 的像素：{_transparentFraction * 100:0.0}%";
        else
            _coverageText.Text = $"统计来自最高级 Mip（{tex.Width}×{tex.Height}，0–255）。";
    }

    private void AddStatRow(int rowIndex, int channel)
    {
        if (_stats == null) return;
        double mean = _stats[channel, 0];
        double min = _stats[channel, 1];
        double max = _stats[channel, 2];

        var label = new TextBlock
        {
            Text = channel == 0 ? "R" : channel == 1 ? "G" : channel == 2 ? "B" : "A",
            FontSize = 10.5,
            FontWeight = FontWeight.SemiBold,
            Foreground = new SolidColorBrush(Lighten(ChannelColors[channel + 1])),
            Width = 14,
            VerticalAlignment = VerticalAlignment.Center,
        };

        var track = new Border
        {
            Height = 4,
            CornerRadius = new CornerRadius(2),
            Background = DividerBrush,
            VerticalAlignment = VerticalAlignment.Center,
            Margin = new Thickness(4, 0, 8, 0),
            ClipToBounds = true,
            Child = new Border
            {
                Height = 4,
                CornerRadius = new CornerRadius(2),
                Background = new SolidColorBrush(ChannelColors[channel + 1]),
                HorizontalAlignment = HorizontalAlignment.Left,
                Width = Math.Max(2, 56 * mean / 255.0),
            },
        };
        // 用固定宽度容器给进度条一个稳定的轨道长度
        var trackHost = new Grid { VerticalAlignment = VerticalAlignment.Center, ColumnDefinitions = new ColumnDefinitions("56,*") };
        track.HorizontalAlignment = HorizontalAlignment.Left;
        track.Width = 56;
        trackHost.Children.Add(track);

        var value = new TextBlock
        {
            Text = $"{mean:0} · {min:0}–{max:0}",
            FontSize = 10,
            Foreground = SecondaryText,
            VerticalAlignment = VerticalAlignment.Center,
            TextAlignment = TextAlignment.Right,
            MinWidth = 74,
        };

        Grid.SetRow(label, rowIndex);
        Grid.SetColumn(label, 0);
        Grid.SetRow(trackHost, rowIndex);
        Grid.SetColumn(trackHost, 1);
        Grid.SetRow(value, rowIndex);
        Grid.SetColumn(value, 2);
        label.Margin = new Thickness(0, 2, 0, 2);

        _statsGrid.Children.Add(label);
        _statsGrid.Children.Add(trackHost);
        _statsGrid.Children.Add(value);
    }

    private static Color Lighten(Color c)
    {
        byte f(byte v) => (byte)Math.Min(255, v + 80);
        return Color.FromRgb(f(c.R), f(c.G), f(c.B));
    }

    private void OnBackClicked(object? sender, RoutedEventArgs e) => Close();
}

/// <summary>
/// 支持缩放与平移的贴图展示控件：透明区域绘制棋盘格，双击在适应窗口与 100% 之间切换。
/// </summary>
public sealed class TextureCanvas : Control
{
    private WriteableBitmap? _bitmap;
    private int _texW, _texH;
    private bool _fit = true;
    private double _zoom = 1;
    private Point _offset;
    private double _lastFitScale = 1;
    private bool _dragging;
    private Point _lastPoint;

    private readonly IBrush _backBrush = new SolidColorBrush(Color.Parse("#0D0F12"));
    private readonly ImageBrush _checker;

    public TextureCanvas()
    {
        ClipToBounds = true;
        Focusable = true;
        _checker = BuildCheckerBrush();

        DoubleTapped += (_, e) =>
        {
            if (_bitmap == null) return;
            if (_fit)
            {
                _fit = false;
                _zoom = 1.0;
                _offset = default;
            }
            else
            {
                _fit = true;
                _offset = default;
            }
            InvalidateVisual();
            e.Handled = true;
        };
    }

    private static ImageBrush BuildCheckerBrush()
    {
        const int size = 16;
        var tile = new WriteableBitmap(new PixelSize(size, size), new Vector(96, 96),
            PixelFormat.Bgra8888, AlphaFormat.Opaque);
        byte[] px = new byte[size * size * 4];
        Color c1 = Color.Parse("#2B313A");
        Color c2 = Color.Parse("#20252B");
        for (int y = 0; y < size; y++)
        {
            for (int x = 0; x < size; x++)
            {
                bool light = (x < 8) == (y < 8);
                Color c = light ? c1 : c2;
                int i = (y * size + x) * 4;
                px[i] = c.B;
                px[i + 1] = c.G;
                px[i + 2] = c.R;
                px[i + 3] = 255;
            }
        }
        using (var fb = tile.Lock())
        {
            for (int y = 0; y < size; y++)
                Marshal.Copy(px, y * size * 4, fb.Address + y * fb.RowBytes, size * 4);
        }
        return new ImageBrush(tile)
        {
            TileMode = TileMode.Tile,
            Stretch = Stretch.None,
            DestinationRect = new RelativeRect(0, 0, size, size, RelativeUnit.Absolute),
        };
    }

    public void SetBitmap(WriteableBitmap? bitmap)
    {
        _bitmap = bitmap;
        _texW = bitmap?.PixelSize.Width ?? 0;
        _texH = bitmap?.PixelSize.Height ?? 0;
        _fit = true;
        _zoom = 1;
        _offset = default;
        InvalidateVisual();
    }

    public override void Render(DrawingContext context)
    {
        var bounds = new Rect(Bounds.Size);
        context.FillRectangle(_backBrush, bounds);

        if (_bitmap == null || _texW <= 0 || _texH <= 0)
        {
            return;
        }

        double vw = bounds.Width, vh = bounds.Height;
        if (vw < 8 || vh < 8) return;

        _lastFitScale = Math.Max(0.02, Math.Min((vw - 56) / _texW, (vh - 56) / _texH));
        double scale = _fit ? _lastFitScale : _zoom;
        double dw = _texW * scale;
        double dh = _texH * scale;
        Point off = _fit ? default : _offset;
        var dest = new Rect((vw - dw) / 2 + off.X, (vh - dh) / 2 + off.Y, dw, dh);

        using (context.PushClip(new Rect(0, 0, vw, vh)))
        {
            // 只在贴图覆盖范围内绘制棋盘格，表示透明区域
            using (context.PushClip(dest))
            {
                context.FillRectangle(_checker, dest);
            }
            context.DrawImage(_bitmap, new Rect(0, 0, _texW, _texH), dest);
        }
    }

    protected override void OnPointerWheelChanged(PointerWheelEventArgs e)
    {
        base.OnPointerWheelChanged(e);
        if (_bitmap == null) return;
        var pos = e.GetPosition(this);
        double cur = _fit ? _lastFitScale : _zoom;
        double next = Math.Clamp(cur * Math.Pow(1.18, e.Delta.Y), 0.05, 40.0);
        if (Math.Abs(next - cur) < 1e-6)
        {
            e.Handled = true;
            return;
        }
        Point off = _fit ? default : _offset;
        double vw = Bounds.Width, vh = Bounds.Height;
        double cx = vw / 2, cy = vh / 2;
        // 保持鼠标所指的像素在缩放前后停在同一位置
        double mx = (pos.X - cx - off.X) / cur;
        double my = (pos.Y - cy - off.Y) / cur;
        _fit = false;
        _zoom = next;
        _offset = new Point(pos.X - cx - mx * next, pos.Y - cy - my * next);
        InvalidateVisual();
        e.Handled = true;
    }

    protected override void OnPointerPressed(PointerPressedEventArgs e)
    {
        base.OnPointerPressed(e);
        if (_bitmap == null) return;
        var pt = e.GetCurrentPoint(this);
        if (!pt.Properties.IsLeftButtonPressed && !pt.Properties.IsMiddleButtonPressed) return;
        _dragging = true;
        _lastPoint = pt.Position;
        e.Pointer.Capture(this);
        e.Handled = true;
    }

    protected override void OnPointerMoved(PointerEventArgs e)
    {
        base.OnPointerMoved(e);
        if (!_dragging || _bitmap == null) return;
        var pos = e.GetPosition(this);
        double dx = pos.X - _lastPoint.X;
        double dy = pos.Y - _lastPoint.Y;
        _lastPoint = pos;
        if (_fit)
        {
            // 从适应窗口状态开始拖动时，先固定当前缩放再平移
            _fit = false;
            _zoom = _lastFitScale;
            _offset = default;
        }
        _offset = new Point(_offset.X + dx, _offset.Y + dy);
        InvalidateVisual();
        e.Handled = true;
    }

    protected override void OnPointerReleased(PointerReleasedEventArgs e)
    {
        base.OnPointerReleased(e);
        if (!_dragging) return;
        _dragging = false;
        e.Pointer.Capture(null);
        e.Handled = true;
    }

    protected override void OnPointerCaptureLost(PointerCaptureLostEventArgs e)
    {
        base.OnPointerCaptureLost(e);
        _dragging = false;
    }
}
