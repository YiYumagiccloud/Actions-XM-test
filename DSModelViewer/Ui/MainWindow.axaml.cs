using System.Diagnostics;
using System.Globalization;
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
using Avalonia.Platform.Storage;
using Avalonia.VisualTree;
using DSModelViewer.Core;

namespace DSModelViewer.Ui;

public partial class MainWindow : Window
{
    private ModelViewControl _view = null!;
    private Button _openButton = null!, _addButton = null!, _resetButton = null!;
    private ToggleButton _wireToggle = null!, _gridToggle = null!, _texToggle = null!;
    private Button _breakdownButton = null!;
    private BreakdownOverlay _breakdownOverlay = null!;
    private Slider _lightIntensitySlider = null!, _lightWarmthSlider = null!, _lightAngleSlider = null!, _lightFocusSlider = null!;
    private TextBlock _lightIntensityText = null!, _lightWarmthText = null!, _lightAngleText = null!, _lightFocusText = null!;
    private ToggleSwitch _appendDropSwitch = null!;
    private ToggleButton _tabTextures = null!, _tabParts = null!;
    private DockPanel _texturePage = null!, _partsPage = null!;
    private StackPanel _textureList = null!, _partsPanel = null!, _warningList = null!;
    private Border _textureEmpty = null!, _noPartsBorder = null!, _warningPanel = null!;
    private Border _emptyPanel = null!, _loadingPanel = null!;
    private StackPanel _viewHud = null!;
    private TextBlock _hudSubtitle = null!, _hudParts = null!, _hudVerts = null!, _hudTris = null!, _hudTextures = null!;
    private TextBlock _viewHint = null!;
    private TextBlock _textureCount = null!, _partCountText = null!, _statusText = null!, _statusRight = null!, _rendererBadge = null!;
    private TextBlock _loadingText = null!;
    private ProgressBar _loadingBar = null!;
    private TextureViewer _viewer = null!;

    private SceneData? _scene;
    private readonly List<TextureViewItem> _textureItems = new();
    private List<string> _loadWarnings = new();
    private readonly List<string> _startupFiles = new();
    private bool _busy;
    private bool _ready;
    private bool _breakdownActive;
    private int _breakdownFocus = -1;
    /// <summary>拖入模式：false（默认）拖入即重新加载；true 拖入的文件追加到当前场景。</summary>
    private bool _appendOnDrop;

    private string DefaultStatus => _appendOnDrop
        ? "就绪 · 拖动文件到窗口会追加到当前部件 · 关闭右上角开关可改为替换"
        : "就绪 · 拖动文件到窗口会重新载入 · 打开右上角开关可改为追加";

    private static readonly IBrush PrimaryTextBrush = new SolidColorBrush(Color.Parse("#E8ECF1"));
    private static readonly IBrush SecondaryTextBrush = new SolidColorBrush(Color.Parse("#9AA6B4"));
    private static readonly IBrush MutedTextBrush = new SolidColorBrush(Color.Parse("#6E7987"));
    private static readonly IBrush WarningTextBrush = new SolidColorBrush(Color.Parse("#E4B45E"));
    private static readonly IBrush AccentChipBg = new SolidColorBrush(Color.Parse("#1B3A2C"));
    private static readonly IBrush AccentChipFg = new SolidColorBrush(Color.Parse("#A9EDC8"));
    private static readonly IBrush NeutralChipBg = new SolidColorBrush(Color.Parse("#262B33"));
    private static readonly IBrush NeutralChipFg = new SolidColorBrush(Color.Parse("#8E99A6"));
    private static readonly IBrush ThumbBg = new SolidColorBrush(Color.Parse("#0F1115"));
    private static readonly IBrush ThumbBorder = new SolidColorBrush(Color.Parse("#2B313A"));
    private static readonly IBrush GpuTextBrush = new SolidColorBrush(Color.Parse("#6FCB9A"));
    private static readonly IBrush CpuTextBrush = new SolidColorBrush(Color.Parse("#8A95A3"));
    private static readonly IBrush WarmLightBrush = new SolidColorBrush(Color.Parse("#FFB25C"));
    private static readonly IBrush CoolLightBrush = new SolidColorBrush(Color.Parse("#6FB8FF"));
    private static readonly IBrush NeutralLightBrush = new SolidColorBrush(Color.Parse("#C3CDD8"));

    public MainWindow()
    {
        AvaloniaXamlLoader.Load(this);
        BindControls();

        AddHandler(DragDrop.DropEvent, OnDrop);
        AddHandler(DragDrop.DragOverEvent, OnDragOver);
        AddHandler(KeyDownEvent, OnWindowKeyDown, RoutingStrategies.Tunnel);

        _view.RenderCompleted += OnRenderCompleted;
        _view.RenderFailed += OnRenderFailed;
        _view.BreakdownBandClicked += OnBreakdownBandClicked;
        _view.BreakdownBandHovered += OnBreakdownBandHovered;
        _viewer.Closed += OnViewerClosed;

        Opened += OnWindowOpened;
        _ready = true;
    }

    private void BindControls()
    {
        T C<T>(string name) where T : Control =>
            this.FindControl<T>(name) ?? throw new InvalidOperationException($"缺少界面控件：{name}");

        _view = C<ModelViewControl>("View");
        _openButton = C<Button>("OpenButton");
        _addButton = C<Button>("AddButton");
        _resetButton = C<Button>("ResetButton");
        _wireToggle = C<ToggleButton>("WireToggle");
        _gridToggle = C<ToggleButton>("GridToggle");
        _texToggle = C<ToggleButton>("TexToggle");
        _breakdownButton = C<Button>("BreakdownButton");
        _breakdownOverlay = C<BreakdownOverlay>("BreakdownOverlay");
        _breakdownButton.IsEnabled = false;
        _lightIntensitySlider = C<Slider>("LightIntensitySlider");
        _lightWarmthSlider = C<Slider>("LightWarmthSlider");
        _lightAngleSlider = C<Slider>("LightAngleSlider");
        _lightFocusSlider = C<Slider>("LightFocusSlider");
        // 双击滑块恢复默认：用 tunnel 事件在第二次按下时拦截，避免先被滑到点击位置
        _lightIntensitySlider.AddHandler(PointerPressedEvent, OnLightSliderDoubleClicked, RoutingStrategies.Tunnel);
        _lightWarmthSlider.AddHandler(PointerPressedEvent, OnLightSliderDoubleClicked, RoutingStrategies.Tunnel);
        _lightAngleSlider.AddHandler(PointerPressedEvent, OnLightSliderDoubleClicked, RoutingStrategies.Tunnel);
        _lightFocusSlider.AddHandler(PointerPressedEvent, OnLightSliderDoubleClicked, RoutingStrategies.Tunnel);
        _lightIntensityText = C<TextBlock>("LightIntensityText");
        _lightWarmthText = C<TextBlock>("LightWarmthText");
        _lightAngleText = C<TextBlock>("LightAngleText");
        _lightFocusText = C<TextBlock>("LightFocusText");
        _appendDropSwitch = C<ToggleSwitch>("AppendDropSwitch");
        _tabTextures = C<ToggleButton>("TabTextures");
        _tabParts = C<ToggleButton>("TabParts");
        _texturePage = C<DockPanel>("TexturePage");
        _partsPage = C<DockPanel>("PartsPage");
        _textureList = C<StackPanel>("TextureList");
        _textureEmpty = C<Border>("TextureEmpty");
        _textureCount = C<TextBlock>("TextureCount");
        _partsPanel = C<StackPanel>("PartsPanel");
        _partCountText = C<TextBlock>("PartCountText");
        _noPartsBorder = C<Border>("NoPartsBorder");
        _warningPanel = C<Border>("WarningPanel");
        _warningList = C<StackPanel>("WarningList");
        _viewHud = C<StackPanel>("ViewHud");
        _viewHint = C<TextBlock>("ViewHint");
        _hudSubtitle = C<TextBlock>("HudSubtitle");
        _hudParts = C<TextBlock>("HudParts");
        _hudVerts = C<TextBlock>("HudVerts");
        _hudTris = C<TextBlock>("HudTris");
        _hudTextures = C<TextBlock>("HudTextures");
        _emptyPanel = C<Border>("EmptyPanel");
        _loadingPanel = C<Border>("LoadingPanel");
        _loadingText = C<TextBlock>("LoadingText");
        _loadingBar = C<ProgressBar>("LoadingBar");
        _statusText = C<TextBlock>("StatusText");
        _statusRight = C<TextBlock>("StatusRight");
        _rendererBadge = C<TextBlock>("RendererBadge");
        _viewer = C<TextureViewer>("Viewer");
    }

    public void QueueStartupFiles(string[] args)
    {
        foreach (string a in args)
        {
            if (string.IsNullOrWhiteSpace(a) || a.StartsWith("--", StringComparison.Ordinal)) continue;
            if (File.Exists(a) || Directory.Exists(a))
                _startupFiles.Add(a);
        }
    }

    private async void OnWindowOpened(object? sender, EventArgs e)
    {
        ApplyLightWarmthTint((float)(_lightWarmthSlider.Value / 100.0));
        if (_startupFiles.Count > 0)
            await LoadPathsAsync(_startupFiles.ToList(), add: false);
    }

    // ================= 文件选择与拖放 =================

    private async void OnOpenClicked(object? sender, RoutedEventArgs e) => await PickAndLoadAsync(add: false);

    private async void OnAddClicked(object? sender, RoutedEventArgs e) => await PickAndLoadAsync(add: true);

    private async Task PickAndLoadAsync(bool add)
    {
        if (_busy) return;
        try
        {
            var files = await StorageProvider.OpenFilePickerAsync(new FilePickerOpenOptions
            {
                Title = add ? "添加部件" : "选择模型文件",
                AllowMultiple = true,
                FileTypeFilter = new[]
                {
                    new FilePickerFileType("模型与容器文件")
                    {
                        Patterns = new[] { "*.dcx", "*.flver", "*.tpf", "*.zip", "*.bnd" },
                    },
                    new FilePickerFileType("所有文件") { Patterns = new[] { "*" } },
                },
            });
            var paths = files.Select(f => f.TryGetLocalPath())
                .Where(p => !string.IsNullOrEmpty(p))
                .Cast<string>()
                .ToList();
            if (paths.Count > 0)
                await LoadPathsAsync(paths, add);
        }
        catch (Exception ex)
        {
            StatusTextSafe("无法打开文件选择窗口：" + ex.Message);
        }
    }

    private void OnDragOver(object? sender, DragEventArgs e)
    {
        e.DragEffects = DragDropEffects.Copy;
        e.Handled = true;
    }

#pragma warning disable CS0618 // Avalonia 11 兼容写法：Data.GetFiles 在新版本中才迁移到 DataTransfer
    private void OnDrop(object? sender, DragEventArgs e)
    {
        e.Handled = true;
        if (_busy) return;
        var files = e.Data.GetFiles();
        if (files == null) return;
        var paths = files.Select(f => f.TryGetLocalPath())
            .Where(p => !string.IsNullOrEmpty(p))
            .Cast<string>()
            .ToList();
        if (paths.Count > 0)
            _ = LoadPathsAsync(paths, add: _appendOnDrop);
        else
            StatusTextSafe("没有识别到拖入的文件");
    }
#pragma warning restore CS0618

    private async Task LoadPathsAsync(IReadOnlyList<string> paths, bool add)
    {
        if (_busy || paths.Count == 0) return;
        _busy = true;
        SetToolbarEnabled(false);
        SetLoading(true, "正在读取文件…");
        StatusTextSafe("正在加载模型…");
        var sw = Stopwatch.StartNew();

        try
        {
            var progress = new Progress<LoadProgress>(p =>
            {
                if (_loadingText != null) _loadingText.Text = p.Message;
                if (_loadingBar != null) _loadingBar.Value = p.Fraction;
            });

            var result = await Task.Run(() => SceneLoader.Load(paths, progress));
            sw.Stop();

            if (add && _scene != null)
            {
                foreach (var part in result.Scene.Parts)
                    _scene.Parts.Add(part);
                var existing = new HashSet<TextureData>(_scene.AllTextures);
                foreach (var tex in result.Scene.AllTextures)
                    if (existing.Add(tex))
                        _scene.AllTextures.Add(tex);
                _loadWarnings.AddRange(result.Warnings);
            }
            else
            {
                _scene = result.Scene;
                _loadWarnings = new List<string>(result.Warnings);
            }

            _view.SetScene(_scene);
            _emptyPanel.IsVisible = false;
            _breakdownFocus = -1;
            ApplyBreakdownState(updateStatus: false);
            RefreshSceneUi(sw.ElapsedMilliseconds);
        }
        catch (Exception ex)
        {
            SetLoading(false);
            StatusTextSafe("加载失败");
            await MessageDialog.ShowAsync(this, "无法打开模型", DescribeException(ex));
        }
        finally
        {
            _busy = false;
            SetToolbarEnabled(true);
            SetLoading(false);
        }
    }

    private static string DescribeException(Exception ex)
    {
        if (ex is InvalidDataException or FileNotFoundException) return ex.Message;
        return "解析文件时出现异常：\n" + ex.Message;
    }

    private void SetLoading(bool visible, string text = "")
    {
        _loadingPanel.IsVisible = visible;
        if (visible)
        {
            _loadingText.Text = text;
            _loadingBar.Value = 0;
        }
    }

    private void SetToolbarEnabled(bool enabled)
    {
        _openButton.IsEnabled = enabled;
        _addButton.IsEnabled = enabled;
        _resetButton.IsEnabled = enabled;
        _wireToggle.IsEnabled = enabled;
        _gridToggle.IsEnabled = enabled;
        _texToggle.IsEnabled = enabled;
        _breakdownButton.IsEnabled = enabled && _scene != null;
    }

    // ================= 场景信息 =================

    private void RefreshSceneUi(long loadMs)
    {
        RefreshHud();
        RefreshTextureList();
        RefreshPartsList();
        RefreshWarnings();
        if (_scene != null) _statusText.Text = DefaultStatus;
    }

    private void RefreshHud()
    {
        if (_scene == null) return;
        _hudSubtitle.Text = _view.IsGpu ? "静态绑定姿态 · GPU 渲染" : "静态绑定姿态 · CPU 渲染";
        _hudParts.Text = $"{_scene.VisiblePartCount} / {_scene.Parts.Count}";
        _hudVerts.Text = _scene.TotalVertices.ToString("N0", CultureInfo.InvariantCulture);
        _hudTris.Text = _scene.TotalTriangles.ToString("N0", CultureInfo.InvariantCulture);
        _hudTextures.Text = _scene.AllTextures.Count.ToString(CultureInfo.InvariantCulture);
    }

    // ================= 贴图列表 =================

    private void RefreshTextureList()
    {
        _textureList.Children.Clear();
        _textureItems.Clear();
        if (_scene == null)
        {
            _textureCount.Text = "0 张";
            _textureEmpty.IsVisible = true;
            return;
        }

        var roles = new Dictionary<TextureData, List<string>>();
        var materials = new Dictionary<TextureData, List<string>>();
        void AddRole(TextureData? tex, string role, string material)
        {
            if (tex == null) return;
            if (!roles.TryGetValue(tex, out var list))
            {
                list = new List<string>();
                roles[tex] = list;
            }
            if (!list.Contains(role)) list.Add(role);
            if (!materials.TryGetValue(tex, out var mats))
            {
                mats = new List<string>();
                materials[tex] = mats;
            }
            if (!mats.Contains(material)) mats.Add(material);
        }
        foreach (var part in _scene.Parts)
            foreach (var mesh in part.Meshes)
            {
                string matName = string.IsNullOrEmpty(mesh.Material.Name) ? "未命名材质" : mesh.Material.Name;
                AddRole(mesh.Material.Albedo, "基础色", matName);
                AddRole(mesh.Material.Normal, "法线", matName);
                AddRole(mesh.Material.Normal, "光泽", matName); // _n 的 B 通道存放光泽度（1 − 粗糙度）
                AddRole(mesh.Material.Metallic, "金属度", matName);
            }

        var all = _scene.AllTextures;
        _textureEmpty.IsVisible = all.Count == 0;
        _textureCount.Text = $"{all.Count} 张";

        for (int i = 0; i < all.Count; i++)
        {
            var tex = all[i];
            roles.TryGetValue(tex, out var list);
            materials.TryGetValue(tex, out var mats);
            _textureItems.Add(new TextureViewItem
            {
                Texture = tex,
                Roles = list?.ToArray() ?? Array.Empty<string>(),
                Materials = mats?.ToArray() ?? Array.Empty<string>(),
            });
        }

        for (int i = 0; i < all.Count && i < 80; i++)
        {
            roles.TryGetValue(all[i], out var list);
            _textureList.Children.Add(BuildTextureRow(all[i], list, i));
        }
    }

    private void OpenTextureViewer(int index)
    {
        if (_textureItems.Count == 0) return;
        _viewer.Open(_textureItems, index);
        StatusTextSafe($"正在查看贴图：{_textureItems[Math.Clamp(index, 0, _textureItems.Count - 1)].Texture.Name}");
    }

    private void OnViewerClosed()
    {
        if (_scene != null)
            _statusText.Text = DefaultStatus;
    }

    private Control BuildTextureRow(TextureData tex, List<string>? roles, int index)
    {
        var thumb = new Border
        {
            Width = 40,
            Height = 40,
            CornerRadius = new CornerRadius(6),
            Background = ThumbBg,
            BorderBrush = ThumbBorder,
            BorderThickness = new Thickness(1),
            ClipToBounds = true,
            Child = new Image
            {
                Source = MakeThumbnail(tex, 40),
                Stretch = Stretch.UniformToFill,
                IsHitTestVisible = false,
            },
        };

        var nameBlock = new TextBlock
        {
            Text = tex.Name,
            FontSize = 11.5,
            Foreground = PrimaryTextBrush,
            TextTrimming = TextTrimming.CharacterEllipsis,
            VerticalAlignment = VerticalAlignment.Center,
        };

        var chips = new StackPanel
        {
            Orientation = Orientation.Horizontal,
            Spacing = 4,
            Margin = new Thickness(0, 3, 0, 0),
        };
        if (roles != null && roles.Count > 0)
        {
            foreach (string role in roles.Take(2))
                chips.Children.Add(MakeChip(role, accent: true));
        }
        else
        {
            chips.Children.Add(MakeChip("未引用", accent: false));
        }

        var textStack = new StackPanel { VerticalAlignment = VerticalAlignment.Center, Spacing = 0 };
        textStack.Children.Add(nameBlock);
        textStack.Children.Add(chips);

        var sizeBlock = new TextBlock
        {
            Text = $"{tex.Width}×{tex.Height}",
            FontSize = 10,
            Foreground = MutedTextBrush,
            VerticalAlignment = VerticalAlignment.Center,
            Margin = new Thickness(6, 0, 4, 0),
        };

        var grid = new Grid { ColumnDefinitions = new ColumnDefinitions("Auto,*,Auto") };
        grid.Children.Add(thumb);
        Grid.SetColumn(textStack, 1);
        textStack.Margin = new Thickness(9, 0, 0, 0);
        grid.Children.Add(textStack);
        Grid.SetColumn(sizeBlock, 2);
        grid.Children.Add(sizeBlock);

        string tipRoles = roles != null && roles.Count > 0 ? string.Join(" / ", roles) : "未被当前材质引用";
        var row = new Border
        {
            Classes = { "row" },
            Child = grid,
        };
        var tip = $"{tex.Name}\n用途：{tipRoles}\n分辨率：{tex.Width}×{tex.Height} · Mip {tex.MipCount} 级"
                  + (tex.HasAlpha ? (roles != null && roles.Contains("基础色") ? " · 含透明 / 镂空通道" : " · 含 A 通道数据") : "")
                  + "\n点击查看大图与 R / G / B / A 各通道";
        ToolTip.SetTip(row, tip);
        row.PointerPressed += (_, e) =>
        {
            OpenTextureViewer(index);
            e.Handled = true;
        };
        return row;
    }

    private static Border MakeChip(string text, bool accent) => new()
    {
        Background = accent ? AccentChipBg : NeutralChipBg,
        CornerRadius = new CornerRadius(4),
        Padding = new Thickness(5, 1, 5, 2),
        Child = new TextBlock
        {
            Text = text,
            FontSize = 9.5,
            Foreground = accent ? AccentChipFg : NeutralChipFg,
        },
    };

    private static WriteableBitmap MakeThumbnail(TextureData tex, int size)
    {
        var bmp = new WriteableBitmap(new PixelSize(size, size), new Avalonia.Vector(96, 96),
            PixelFormat.Bgra8888, AlphaFormat.Premul);
        if (tex.Mips.Count == 0) return bmp;
        var mip = tex.Mips[0];
        int sw = mip.Width, sh = mip.Height;
        byte[] src = mip.Pixels;
        byte[] dst = new byte[size * size * 4];
        for (int y = 0; y < size; y++)
        {
            int sy = Math.Min(sh - 1, y * sh / size);
            for (int x = 0; x < size; x++)
            {
                int sx = Math.Min(sw - 1, x * sw / size);
                int si = (sy * sw + sx) * 4;
                byte r = src[si], g = src[si + 1], b = src[si + 2], a = src[si + 3];
                int di = (y * size + x) * 4;
                // 预乘 alpha，避免透明区域在缩略图中显得发黑或发亮
                dst[di] = (byte)(b * a / 255);
                dst[di + 1] = (byte)(g * a / 255);
                dst[di + 2] = (byte)(r * a / 255);
                dst[di + 3] = a;
            }
        }
        using (var fb = bmp.Lock())
        {
            int rowBytes = size * 4;
            for (int y = 0; y < size; y++)
                Marshal.Copy(dst, y * rowBytes, fb.Address + y * fb.RowBytes, rowBytes);
        }
        return bmp;
    }

    // ================= 部件列表 =================

    private void RefreshPartsList()
    {
        _partsPanel.Children.Clear();
        if (_scene == null)
        {
            _partCountText.Text = "0 个";
            _noPartsBorder.IsVisible = true;
            return;
        }
        _partCountText.Text = $"{_scene.Parts.Count} 个";
        _noPartsBorder.IsVisible = _scene.Parts.Count == 0;

        foreach (var part in _scene.Parts)
        {
            var partRef = part;
            var check = new CheckBox
            {
                IsChecked = part.Visible,
                VerticalAlignment = VerticalAlignment.Center,
                Margin = new Thickness(0, 0, 8, 0),
                MinWidth = 0,
                Padding = new Thickness(0),
            };
            check.IsCheckedChanged += (_, _) => TogglePart(partRef, check.IsChecked == true);

            var nameBlock = new TextBlock
            {
                Text = part.DisplayName,
                FontSize = 12,
                FontWeight = FontWeight.SemiBold,
                Foreground = PrimaryTextBrush,
                TextTrimming = TextTrimming.CharacterEllipsis,
            };
            string sub = $"{part.Meshes.Count} 个网格 · {part.TriangleCount:N0} 面";
            if (part.Warnings.Count > 0) sub += " · 有提示";
            var subBlock = new TextBlock
            {
                Text = sub,
                FontSize = 10.5,
                Foreground = part.Warnings.Count > 0 ? WarningTextBrush : SecondaryTextBrush,
            };
            var textStack = new StackPanel { Spacing = 1, VerticalAlignment = VerticalAlignment.Center };
            textStack.Children.Add(nameBlock);
            textStack.Children.Add(subBlock);

            var grid = new Grid { ColumnDefinitions = new ColumnDefinitions("Auto,*,Auto") };
            grid.Children.Add(check);
            Grid.SetColumn(textStack, 1);
            grid.Children.Add(textStack);

            var removeButton = new Button
            {
                Classes = { "rowAction" },
                Content = "✕",
                VerticalAlignment = VerticalAlignment.Center,
                Margin = new Thickness(6, 0, 0, 0),
            };
            ToolTip.SetTip(removeButton, $"从场景中移除部件「{part.DisplayName}」");
            removeButton.Click += (_, _) => RemovePart(partRef);
            Grid.SetColumn(removeButton, 2);
            grid.Children.Add(removeButton);

            var row = new Border
            {
                Classes = { "row" },
                Child = grid,
            };
            _partsPanel.Children.Add(row);
        }
    }

    private void TogglePart(PartData part, bool visible)
    {
        if (!_ready) return;
        part.Visible = visible;
        _view.RequestRender(false);
        RefreshHud();
        if (_scene != null)
            _statusText.Text = visible
                ? $"{part.DisplayName} 已显示 · 当前可见 {_scene.VisiblePartCount}/{_scene.Parts.Count} 个部件"
                : $"{part.DisplayName} 已隐藏 · 当前可见 {_scene.VisiblePartCount}/{_scene.Parts.Count} 个部件";
    }

    /// <summary>收集一批部件引用到的全部贴图实例（用于删除部件后清理孤立的贴图条目）。</summary>
    private static HashSet<TextureData> CollectMaterialTextures(IEnumerable<PartData> parts)
    {
        var set = new HashSet<TextureData>();
        foreach (var p in parts)
            foreach (var m in p.Meshes)
            {
                if (m.Material.Albedo != null) set.Add(m.Material.Albedo);
                if (m.Material.Normal != null) set.Add(m.Material.Normal);
                if (m.Material.Metallic != null) set.Add(m.Material.Metallic);
            }
        return set;
    }

    /// <summary>从当前场景中移除一个部件，并同步刷新贴图、HUD 与渲染。</summary>
    private void RemovePart(PartData part)
    {
        if (_scene == null || _busy) return;
        if (!_scene.Parts.Contains(part)) return;

        var before = CollectMaterialTextures(_scene.Parts);
        _scene.Parts.Remove(part);
        var after = CollectMaterialTextures(_scene.Parts);
        // 只移除"仅被这个部件引用"的贴图；TPF 里本来就没被引用的贴图保持原样
        _scene.AllTextures.RemoveAll(t => before.Contains(t) && !after.Contains(t));

        // 该部件带来的加载提示不再展示
        var partWarnings = new HashSet<string>(part.Warnings);
        _loadWarnings.RemoveAll(w => partWarnings.Contains(w));

        if (_scene.Parts.Count == 0)
        {
            // 删空后回到初始空状态
            _scene = null;
            _view.SetScene(null);
            _emptyPanel.IsVisible = true;
            _viewHud.IsVisible = false;
            _viewHint.IsVisible = false;
            _breakdownActive = false;
            _breakdownFocus = -1;
            ApplyBreakdownState(updateStatus: false);
            _loadWarnings.Clear();
            SetToolbarEnabled(true);
            RefreshSceneUi(0);
            StatusTextSafe("就绪 · 把模型文件拖入窗口，或点击「打开文件」");
            return;
        }

        _view.RequestRender(false);
        RefreshSceneUi(0);
        StatusTextSafe($"已移除部件「{part.DisplayName}」 · 剩余 {_scene.Parts.Count} 个部件");
    }

    private void RefreshWarnings()
    {
        _warningList.Children.Clear();
        var warns = new List<string>();
        if (_scene != null)
        {
            foreach (var part in _scene.Parts)
                warns.AddRange(part.Warnings);
        }
        warns.AddRange(_loadWarnings);
        var distinct = warns.Where(w => !string.IsNullOrWhiteSpace(w)).Distinct().Take(8).ToList();
        _warningPanel.IsVisible = distinct.Count > 0;
        foreach (string w in distinct)
        {
            _warningList.Children.Add(new TextBlock
            {
                Text = "· " + w,
                FontSize = 11,
                Foreground = WarningTextBrush,
                TextWrapping = TextWrapping.Wrap,
                LineHeight = 17,
            });
        }
    }

    // ================= 页签与工具 =================

    private bool _showParts;
    private bool _updatingTabs;

    private void OnTabChanged(object? sender, RoutedEventArgs e)
    {
        if (!_ready || _updatingTabs) return;
        bool isPartsTab = ReferenceEquals(sender, _tabParts);
        // 点击已经选中的页签时 ToggleButton 会自行取消选中，这里恢复为选中，保持单选语义
        if (isPartsTab && _showParts && _tabParts.IsChecked != true)
        {
            _updatingTabs = true;
            _tabParts.IsChecked = true;
            _updatingTabs = false;
            return;
        }
        if (!isPartsTab && !_showParts && _tabTextures.IsChecked != true)
        {
            _updatingTabs = true;
            _tabTextures.IsChecked = true;
            _updatingTabs = false;
            return;
        }
        _showParts = isPartsTab;
        _updatingTabs = true;
        _tabTextures.IsChecked = !_showParts;
        _tabParts.IsChecked = _showParts;
        _updatingTabs = false;
        _partsPage.IsVisible = _showParts;
        _texturePage.IsVisible = !_showParts;
    }

    private void OnResetClicked(object? sender, RoutedEventArgs e)
    {
        if (_scene == null) return;
        _view.ResetCamera();
        StatusTextSafe("视角已重置");
    }

    private void OnWireChanged(object? sender, RoutedEventArgs e)
    {
        if (!_ready) return;
        _view.SetWireframe(_wireToggle.IsChecked == true);
    }

    private void OnGridChanged(object? sender, RoutedEventArgs e)
    {
        if (!_ready) return;
        _view.SetShowGrid(_gridToggle.IsChecked == true);
    }

    private void OnTexChanged(object? sender, RoutedEventArgs e)
    {
        if (!_ready) return;
        _view.SetUseTextures(_texToggle.IsChecked == true);
    }

    // ================= 光照调节与拖入模式 =================

    private void OnLightIntensityChanged(object? sender, RangeBaseValueChangedEventArgs e)
    {
        if (!_ready) return;
        float intensity = (float)(_lightIntensitySlider.Value / 100.0);
        _view.SetLightIntensity(intensity);
        _lightIntensityText.Text = $"{(int)Math.Round(intensity * 100)}%";
    }

    private void OnLightWarmthChanged(object? sender, RangeBaseValueChangedEventArgs e)
    {
        if (!_ready) return;
        float warmth = (float)(_lightWarmthSlider.Value / 100.0);
        _view.SetLightWarmth(warmth);
        _lightWarmthText.Text = DescribeWarmth(warmth);
        ApplyLightWarmthTint(warmth);
    }

    private void OnLightAngleChanged(object? sender, RangeBaseValueChangedEventArgs e)
    {
        if (!_ready) return;
        float angle = (float)_lightAngleSlider.Value;
        _view.SetLightAngle(angle);
        _lightAngleText.Text = $"{(int)Math.Round(angle)}°";
    }

    private void OnLightFocusChanged(object? sender, RangeBaseValueChangedEventArgs e)
    {
        if (!_ready) return;
        float focus = (float)(_lightFocusSlider.Value / 100.0);
        _view.SetLightFocus(focus);
        _lightFocusText.Text = focus < 0.02f ? "散光" : $"{Math.Round(focus * 100)}%";
    }

    /// <summary>让色温滑块自身的已填充轨道与圆点随色温变色（暖=橙，冷=蓝，中性=浅灰）。</summary>
    private void ApplyLightWarmthTint(float warmth)
    {
        IBrush brush = warmth > 0.04f ? WarmLightBrush : warmth < -0.04f ? CoolLightBrush : NeutralLightBrush;
        var track = _lightWarmthSlider.GetVisualDescendants().OfType<Track>().FirstOrDefault();
        if (track == null) return;
        if (track.DecreaseButton != null) track.DecreaseButton.Background = brush;
        if (track.Thumb != null) track.Thumb.Background = brush;
    }

    private static string DescribeWarmth(float warmth)
    {
        int pct = (int)Math.Round(Math.Abs(warmth) * 100);
        if (pct < 5) return "中性";
        return warmth > 0 ? $"暖 {pct}%" : $"冷 {pct}%";
    }

    private void OnLightSliderDoubleClicked(object? sender, PointerPressedEventArgs e)
    {
        if (e.ClickCount != 2 || sender is not Slider slider) return;
        if (!e.GetCurrentPoint(slider).Properties.IsLeftButtonPressed) return;
        if (ReferenceEquals(slider, _lightIntensitySlider)) slider.Value = 50;
        else slider.Value = 0; // 色温回中性、方向回 0°、聚焦回 0%（散光）
        e.Handled = true;
    }

    private void OnAppendDropChanged(object? sender, RoutedEventArgs e)
    {
        if (!_ready) return;
        _appendOnDrop = _appendDropSwitch.IsChecked == true;
        if (_scene != null && !_breakdownActive)
            StatusTextSafe(DefaultStatus);
        else if (_scene == null)
            StatusTextSafe(_appendOnDrop
                ? "就绪 · 拖入的文件会作为部件加入当前场景"
                : "就绪 · 把模型文件拖入窗口，或点击「打开文件」");
    }

    /// <summary>
    /// 右上角分解按钮（///）的统一入口，三种状态循环切换：
    /// 原始视图 → 条带选择界面 →（未选择）再点 → 原始视图；全屏查看某通道时再点 → 回到条带选择界面。
    /// </summary>
    private void OnBreakdownClicked(object? sender, RoutedEventArgs e) => HandleBreakdownButton();

    private void HandleBreakdownButton()
    {
        if (_scene == null) return;
        if (!_breakdownActive)
            EnterBreakdownSelect();
        else if (_breakdownFocus >= 0)
            BackToBreakdownSplit();
        else
            ExitBreakdown();
    }

    /// <summary>进入条带选择界面：斜线切成 法线 / 反照率 / 反射率 / 光泽 / 拓扑 / 原始渲染 六个可选视口。</summary>
    private void EnterBreakdownSelect()
    {
        if (_scene == null) return;
        _breakdownActive = true;
        _breakdownFocus = -1;
        ApplyBreakdownState();
    }

    /// <summary>返回原始视图。</summary>
    private void ExitBreakdown(string? status = null)
    {
        _breakdownActive = false;
        _breakdownFocus = -1;
        ApplyBreakdownState();
        StatusTextSafe(status ?? DefaultStatus);
    }

    /// <summary>从全屏通道回到条带选择界面。</summary>
    private void BackToBreakdownSplit()
    {
        if (!_breakdownActive || _breakdownFocus < 0) return;
        _breakdownFocus = -1;
        ApplyBreakdownState();
    }

    /// <summary>把当前分解状态同步到渲染器、叠加层、HUD 与按钮高亮。</summary>
    private void ApplyBreakdownState(bool updateStatus = true)
    {
        bool active = _breakdownActive && _scene != null;
        if (!active) _breakdownFocus = -1;
        _view.SetBreakdown(active);
        _view.SetBreakdownFocus(active ? _breakdownFocus : -1);
        _breakdownOverlay.IsVisible = active;
        _breakdownButton.Classes.Set("active", active);
        if (_scene != null)
        {
            _viewHud.IsVisible = !active;
            _viewHint.IsVisible = !active;
        }
        UpdateBreakdownOverlay();
        if (!updateStatus) return;
        if (active && _breakdownFocus >= 0)
        {
            var ch = BreakdownLayout.Channels[_breakdownFocus];
            StatusTextSafe($"材质分解 · 全屏查看「{ch.Name} {ch.English}」");
        }
        else if (active)
        {
            StatusTextSafe("材质分解 · 条带选择界面");
        }
        else
        {
            StatusTextSafe(_scene != null ? DefaultStatus : "就绪 · 把模型文件拖入窗口，或点击「打开文件」");
        }
    }

    private void UpdateBreakdownOverlay()
    {
        _breakdownOverlay.SetState(_breakdownActive ? _breakdownFocus : -1,
            _scene?.TotalTriangles ?? 0, _scene?.TotalVertices ?? 0);
        if (_breakdownFocus >= 0)
            _breakdownOverlay.SetHover(-1);
    }

    private void OnBreakdownBandHovered(int band)
    {
        if (!_breakdownActive || _breakdownFocus >= 0) return;
        _breakdownOverlay.SetHover(band);
    }

    private void OnBreakdownBandClicked(int band)
    {
        if (_scene == null || !_breakdownActive || _breakdownFocus >= 0) return;
        if (band >= BreakdownLayout.FinalBand || band < 0)
        {
            // 点到「原始渲染」条带：直接回到原始视图
            ExitBreakdown("已返回正常渲染");
            return;
        }
        _breakdownFocus = band;
        ApplyBreakdownState();
    }

    private async void OnHelpClicked(object? sender, RoutedEventArgs e)
    {
        await MessageDialog.ShowAsync(this, "支持的格式与使用方法",
            "【模型文件】\n" +
            "· .partsbnd.dcx / .chrbnd.dcx / .objbnd.dcx / .bnd：BND 容器，自动拆包并读取其中的 FLVER 与 TPF\n" +
            "· .flver / .flver.dcx：FLVER2 模型（Dark Souls 3、血源、只狼、艾尔登法环等）\n" +
            "· .tpf / .tpf.dcx：贴图包，自动匹配同名模型\n" +
            "· .zip：自动解压其中的模型文件，可直接把收到的模型压缩包拖进来\n" +
            "· 也可以把整个文件夹拖入窗口\n\n" +
            "【拼装整套装备】\n" +
            "一次拖入 AM（手臂）、BD（身体）、HD（头部）、LG（腿部）等多个 .partsbnd.dcx，程序会按同一套角色坐标自动拼合渲染；\n" +
            "默认拖入新文件会替换当前场景，也可以点「添加部件」分批加入；打开顶栏右侧的「拖入追加」开关后，直接拖入文件就会追加到当前部件，不再清掉已有部件。\n\n" +
            "【界面说明】\n" +
            "· 视口左上角实时显示部件、顶点、三角形与贴图数量\n" +
            "· 顶栏中部的光照滑块：亮度缩放主光 / 补光 / 轮廓光与环境光（0%–200%，默认 50%，设为 0% 会关闭全部灯光）；色温偏冷或偏暖；方向（0°–360°）绕模型旋转整套灯光，模型不方便转动时可以转光看不同角度；聚焦（0%–100%）从原来的宽泛散光逐渐收拢成聚光，中心更亮、边缘渐暗。四个滑块都支持双击恢复默认（50% / 中性 / 0° / 散光）\n" +
            "· 视口右上角的圆角按钮（三条斜线图标）用于切换「材质分解视图」：在原始视图点击它进入条带选择界面（模型沿斜线分成 法线 / 反照率 / 反射率 / 光泽 / 拓扑 / 原始渲染 六个条带），点击任意条带即可全屏查看该通道；在全屏通道里再点这个按钮（或按 B）回到条带选择界面；若在条带选择界面不作选择、再点一次按钮（或再按 B），则返回原始视图。全屏查看时按 Esc 也回到条带选择界面，在条带选择界面按 Esc 直接返回原始视图\n" +
            "· 右侧「贴图」页列出全部贴图及用途，点击任意贴图可打开查看器：大图缩放平移，R / G / B / A 分通道查看，并显示通道用途、像素统计与引用材质\n" +
            "· DS3 贴图通道：_a 的 RGB 是基础色、A 是镂空遮罩；_n 的 RG 是切线空间法线 X / Y，B 是光泽度 gloss（1 − 粗糙度），不是法线 Z；_m 默认只有 R 是金属度遮罩，MOD 的 RGB 灰度图同样只读 R，R 为空时会自动识别 G / B / A\n" +
            "· 右侧「部件」页可单独隐藏或显示某个部件，点部件右侧的 ✕ 可把它从当前场景移除（拖入很多文件后可以随时删掉多余的部件）\n" +
            "· 查看器快捷键：1–5 切换通道，← → 切换贴图，Esc 返回\n" +
            "· 视口使用 OpenGL GPU 加速渲染；若显卡驱动不可用会自动回退到 CPU 软件渲染，并在状态栏右侧标明\n\n" +
            "【快捷键】\n" +
            "· 左键旋转，右键 / Shift+左键平移，滚轮缩放，双击重置视角\n" +
            "· Ctrl+O 打开文件，R 重置视角，W 线框，G 网格，T 贴图，B 材质分解视图\n" +
            "· Dark Souls 3 的 .dcx 使用 Oodle(KRAK) 压缩，程序目录需带 oo2core_9_win64.dll（已随程序附带）",
            "开始使用");
    }

    private void HandleViewerKey(KeyEventArgs e)
    {
        bool handled = true;
        switch (e.Key)
        {
            case Key.Escape:
                _viewer.Close();
                break;
            case Key.Left:
                _viewer.ShowPrev();
                break;
            case Key.Right:
                _viewer.ShowNext();
                break;
            case Key.D1 or Key.NumPad1:
                _viewer.SelectMode(0);
                break;
            case Key.D2 or Key.NumPad2:
                _viewer.SelectMode(1);
                break;
            case Key.D3 or Key.NumPad3:
                _viewer.SelectMode(2);
                break;
            case Key.D4 or Key.NumPad4:
                _viewer.SelectMode(3);
                break;
            case Key.D5 or Key.NumPad5:
                _viewer.SelectMode(4);
                break;
            default:
                handled = false;
                break;
        }
        if (handled) e.Handled = true;
    }

    private void OnWindowKeyDown(object? sender, KeyEventArgs e)
    {
        if (_viewer.IsOpen)
        {
            HandleViewerKey(e);
            return;
        }
        if (_busy) return;
        bool ctrl = e.KeyModifiers.HasFlag(KeyModifiers.Control);
        if (ctrl && e.Key == Key.O)
        {
            e.Handled = true;
            _ = PickAndLoadAsync(false);
            return;
        }
        if (ctrl) return;

        switch (e.Key)
        {
            case Key.R:
                if (_scene != null)
                {
                    _view.ResetCamera();
                    StatusTextSafe("视角已重置");
                    e.Handled = true;
                }
                break;
            case Key.W:
                _wireToggle.IsChecked = !(_wireToggle.IsChecked == true);
                e.Handled = true;
                break;
            case Key.G:
                _gridToggle.IsChecked = !(_gridToggle.IsChecked == true);
                e.Handled = true;
                break;
            case Key.T:
                _texToggle.IsChecked = !(_texToggle.IsChecked == true);
                e.Handled = true;
                break;
            case Key.B:
                if (_scene != null)
                {
                    HandleBreakdownButton();
                    e.Handled = true;
                }
                break;
            case Key.Escape:
                if (_breakdownActive && _breakdownFocus >= 0)
                {
                    BackToBreakdownSplit();
                    e.Handled = true;
                }
                else if (_breakdownActive)
                {
                    ExitBreakdown();
                    e.Handled = true;
                }
                break;
        }
    }

    private void OnRenderCompleted(RenderOutput output)
    {
        if (_statusRight != null)
            _statusRight.Text = $"渲染 {output.Milliseconds:F1} ms · {output.Width}×{output.Height}";
        if (_rendererBadge != null)
        {
            if (_view.IsGpu)
            {
                _rendererBadge.Text = $"GPU · {output.Renderer}";
                _rendererBadge.Foreground = GpuTextBrush;
            }
            else
            {
                _rendererBadge.Text = "CPU 软件光栅";
                _rendererBadge.Foreground = CpuTextBrush;
            }
        }
        if (_scene != null && _viewHud.IsVisible)
            _hudSubtitle.Text = _view.IsGpu ? "静态绑定姿态 · GPU 渲染" : "静态绑定姿态 · CPU 渲染";
    }

    private void OnRenderFailed(Exception ex)
    {
        StatusTextSafe("OpenGL 不可用，已回退到 CPU 软件渲染：" + ex.Message);
        RefreshHud();
    }

    private void StatusTextSafe(string text)
    {
        if (_statusText != null) _statusText.Text = text;
    }
}
