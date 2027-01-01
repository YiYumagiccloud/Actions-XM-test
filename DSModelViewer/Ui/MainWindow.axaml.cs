using System.Diagnostics;
using System.Globalization;
using Avalonia;
using Avalonia.Controls;
using Avalonia.Controls.Primitives;
using Avalonia.Input;
using Avalonia.Interactivity;
using Avalonia.Layout;
using Avalonia.Markup.Xaml;
using Avalonia.Media;
using Avalonia.Platform.Storage;
using DSModelViewer.Core;

namespace DSModelViewer.Ui;

public partial class MainWindow : Window
{
    private ModelViewControl _view = null!;
    private Button _openButton = null!, _addButton = null!, _resetButton = null!, _shotButton = null!;
    private ToggleButton _wireToggle = null!, _gridToggle = null!, _texToggle = null!;
    private TextBlock _statParts = null!, _statTris = null!, _statVerts = null!, _statTextures = null!;
    private TextBlock _partCountText = null!, _statusText = null!, _statusRight = null!;
    private StackPanel _partsPanel = null!, _warningList = null!;
    private Border _noPartsBorder = null!, _warningPanel = null!, _emptyPanel = null!, _loadingPanel = null!, _viewBadge = null!;
    private TextBlock _loadingText = null!;
    private ProgressBar _loadingBar = null!;

    private SceneData? _scene;
    private List<string> _loadWarnings = new();
    private readonly List<string> _startupFiles = new();
    private bool _busy;
    private bool _ready;

    private static readonly IBrush CardBrush = new SolidColorBrush(Color.Parse("#20262E"));
    private static readonly IBrush CardBorderBrush = new SolidColorBrush(Color.Parse("#2B333D"));
    private static readonly IBrush PrimaryTextBrush = new SolidColorBrush(Color.Parse("#E8EDF3"));
    private static readonly IBrush SecondaryTextBrush = new SolidColorBrush(Color.Parse("#8591A0"));
    private static readonly IBrush MutedTextBrush = new SolidColorBrush(Color.Parse("#6F7C8B"));
    private static readonly IBrush WarningTextBrush = new SolidColorBrush(Color.Parse("#E7C178"));

    public MainWindow()
    {
        AvaloniaXamlLoader.Load(this);
        BindControls();

        AddHandler(DragDrop.DropEvent, OnDrop);
        AddHandler(DragDrop.DragOverEvent, OnDragOver);
        AddHandler(KeyDownEvent, OnWindowKeyDown, RoutingStrategies.Tunnel);

        _view.RenderCompleted += OnRenderCompleted;
        _view.RenderFailed += OnRenderFailed;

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
        _shotButton = C<Button>("ShotButton");
        _wireToggle = C<ToggleButton>("WireToggle");
        _gridToggle = C<ToggleButton>("GridToggle");
        _texToggle = C<ToggleButton>("TexToggle");
        _statParts = C<TextBlock>("StatParts");
        _statTris = C<TextBlock>("StatTris");
        _statVerts = C<TextBlock>("StatVerts");
        _statTextures = C<TextBlock>("StatTextures");
        _partCountText = C<TextBlock>("PartCountText");
        _statusText = C<TextBlock>("StatusText");
        _statusRight = C<TextBlock>("StatusRight");
        _partsPanel = C<StackPanel>("PartsPanel");
        _warningList = C<StackPanel>("WarningList");
        _noPartsBorder = C<Border>("NoPartsBorder");
        _warningPanel = C<Border>("WarningPanel");
        _emptyPanel = C<Border>("EmptyPanel");
        _loadingPanel = C<Border>("LoadingPanel");
        _viewBadge = C<Border>("ViewBadge");
        _loadingText = C<TextBlock>("LoadingText");
        _loadingBar = C<ProgressBar>("LoadingBar");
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
            _ = LoadPathsAsync(paths, add: false);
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
                _loadWarnings.AddRange(result.Warnings);
            }
            else
            {
                _scene = result.Scene;
                _loadWarnings = new List<string>(result.Warnings);
            }

            _view.SetScene(_scene);
            _viewBadge.IsVisible = true;
            _emptyPanel.IsVisible = false;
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
        _shotButton.IsEnabled = enabled;
        _wireToggle.IsEnabled = enabled;
        _gridToggle.IsEnabled = enabled;
        _texToggle.IsEnabled = enabled;
    }

    // ================= 场景信息面板 =================

    private void RefreshSceneUi(long loadMs)
    {
        if (_scene == null) return;
        RefreshStats();
        RefreshPartsList();
        RefreshWarnings();

        double tris = _scene.TotalTriangles;
        _statusText.Text = $"已加载 {_scene.Parts.Count} 个部件 · {tris:N0} 三角面 · {_scene.TotalVertices:N0} 顶点 · {_scene.TextureCount} 张贴图（{loadMs} ms）";
    }

    private void RefreshStats()
    {
        if (_scene == null) return;
        _statParts.Text = _scene.Parts.Count.ToString(CultureInfo.InvariantCulture);
        _statTris.Text = _scene.TotalTriangles.ToString("N0", CultureInfo.InvariantCulture);
        _statVerts.Text = _scene.TotalVertices.ToString("N0", CultureInfo.InvariantCulture);
        _statTextures.Text = _scene.TextureCount.ToString(CultureInfo.InvariantCulture);
        _partCountText.Text = $"{_scene.Parts.Count} 个";
        _noPartsBorder.IsVisible = _scene.Parts.Count == 0;
    }

    private void RefreshPartsList()
    {
        _partsPanel.Children.Clear();
        if (_scene == null) return;
        foreach (var part in _scene.Parts)
        {
            var partRef = part;
            var check = new CheckBox
            {
                IsChecked = part.Visible,
                VerticalAlignment = VerticalAlignment.Center,
                Margin = new Thickness(0, 0, 7, 0),
                MinWidth = 0,
                Padding = new Thickness(0),
            };
            check.IsCheckedChanged += (_, _) => TogglePart(partRef, check.IsChecked == true);

            var nameBlock = new TextBlock
            {
                Text = part.DisplayName,
                FontSize = 12.5,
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

            var grid = new Grid { ColumnDefinitions = new ColumnDefinitions("Auto,*") };
            grid.Children.Add(check);
            Grid.SetColumn(textStack, 1);
            grid.Children.Add(textStack);

            var row = new Border
            {
                Background = CardBrush,
                BorderBrush = CardBorderBrush,
                BorderThickness = new Thickness(1),
                CornerRadius = new CornerRadius(9),
                Padding = new Thickness(9, 8),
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
        RefreshStats();
        if (_scene != null)
            _statusText.Text = visible
                ? $"{part.DisplayName} 已显示 · 当前可见 {_scene.VisiblePartCount}/{_scene.Parts.Count} 个部件"
                : $"{part.DisplayName} 已隐藏 · 当前可见 {_scene.VisiblePartCount}/{_scene.Parts.Count} 个部件";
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

    // ================= 工具栏与快捷键 =================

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

    private async void OnScreenshotClicked(object? sender, RoutedEventArgs e)
    {
        if (_scene == null)
        {
            StatusTextSafe("请先打开模型，再保存截图");
            return;
        }
        try
        {
            var file = await StorageProvider.SaveFilePickerAsync(new FilePickerSaveOptions
            {
                Title = "保存截图",
                SuggestedFileName = $"ds_preview_{DateTime.Now:yyyyMMdd_HHmmss}.png",
                DefaultExtension = "png",
                FileTypeChoices = new[]
                {
                    new FilePickerFileType("PNG 图片") { Patterns = new[] { "*.png" } },
                },
            });
            if (file == null) return;
            var cap = _view.CaptureRender();
            if (cap == null)
            {
                StatusTextSafe("当前视口尚未就绪，无法截图");
                return;
            }
            await using (var stream = await file.OpenWriteAsync())
            {
                PngWriter.WriteBgra(stream, cap.Value.Width, cap.Value.Height, cap.Value.Bgra);
            }
            StatusTextSafe($"截图已保存：{file.Name}（{cap.Value.Width}×{cap.Value.Height}）");
        }
        catch (Exception ex)
        {
            await MessageDialog.ShowAsync(this, "保存截图失败", ex.Message);
        }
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
            "一次拖入 AM（手臂）、BD（身体）、HD（头部）、LG（腿部）等多个 .partsbnd.dcx，程序会按同一套角色坐标自动拼合渲染；也可以用「添加部件」分批加入。\n\n" +
            "【提示】\n" +
            "· 左侧视口：左键旋转，右键 / Shift+左键平移，滚轮缩放，双击重置视角\n" +
            "· 右侧列表可单独隐藏或显示某个部件，方便查看被遮挡的部位\n" +
            "· Dark Souls 3 的 .dcx 使用 Oodle(KRAK) 压缩，程序目录需带 oo2core_9_win64.dll（已随程序附带）",
            "开始使用");
    }

    private void OnWindowKeyDown(object? sender, KeyEventArgs e)
    {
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
        }
    }

    private void OnRenderCompleted(RenderOutput output)
    {
        if (_statusRight != null)
            _statusRight.Text = $"渲染 {output.Milliseconds:F0} ms · {output.Width}×{output.Height}";
    }

    private void OnRenderFailed(Exception ex)
    {
        StatusTextSafe("渲染失败：" + ex.Message);
    }

    private void StatusTextSafe(string text)
    {
        if (_statusText != null) _statusText.Text = text;
    }
}
