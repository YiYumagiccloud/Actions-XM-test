using System.Numerics;
using Avalonia;
using Avalonia.Controls;
using Avalonia.Input;
using Avalonia.Media;
using Avalonia.Media.Imaging;
using Avalonia.Platform;
using Avalonia.Threading;
using DSModelViewer.Core;

namespace DSModelViewer.Ui;

/// <summary>
/// 3D 视口控件：统一处理鼠标交互、相机与渲染调度。
/// 优先使用 OpenGL（<see cref="GlViewport"/>）硬件渲染；GL 不可用时自动回退到 CPU 软件光栅化。
/// </summary>
public sealed class ModelViewControl : Panel
{
    public event Action<RenderOutput>? RenderCompleted;
    public event Action<Exception>? RenderFailed;
    /// <summary>分解视图下点击了某个条带（0..4 材质通道，5 原始渲染）。</summary>
    public event Action<int>? BreakdownBandClicked;
    /// <summary>分解视图下鼠标悬停的条带序号，移出后为 -1。</summary>
    public event Action<int>? BreakdownBandHovered;

    private readonly OrbitCamera _camera = new();
    private readonly RenderSettings _settings = new();
    private readonly GlViewport? _glView;
    private readonly Image _cpuImage;

    private SceneData? _scene;
    private int _sceneVersion;
    private bool _gpuActive;
    private bool _switching;
    private bool _gpuFrameSeen;
    private DispatcherTimer? _gpuWatchdog;

    // ---------- CPU 回退路径状态 ----------
    private WriteableBitmap? _bitmap;
    private RenderOutput? _lastOutput;
    private bool _rendering;
    private bool _pendingRender;
    private bool _usePreviewScale;
    private DispatcherTimer? _idleTimer;

    // ---------- 交互状态 ----------
    private bool _dragging;
    private bool _dragPan;
    private Point _lastPointer;
    private Size _lastArrangedSize;
    private int _hoverBand = -1;
    private static readonly Cursor HandCursor = new(StandardCursorType.Hand);
    private static readonly Cursor ArrowCursor = Cursor.Default;

    public ModelViewControl()
    {
        ClipToBounds = true;
        Focusable = true;
        Background = Brushes.Transparent;

        _cpuImage = new Image
        {
            Stretch = Stretch.Fill,
            IsHitTestVisible = false,
            IsVisible = false,
        };
        Children.Add(_cpuImage);

        if (ViewportHost.ForceSoftware)
        {
            _cpuImage.IsVisible = true;
        }
        else
        {
            _glView = new GlViewport { IsHitTestVisible = false };
            _glView.FrameRendered += OnGlFrameRendered;
            _glView.Failed_ += OnGlFailed;
            Children.Add(_glView);
            _gpuActive = true;
        }

        _idleTimer = new DispatcherTimer { Interval = TimeSpan.FromMilliseconds(230) };
        _idleTimer.Tick += (_, _) =>
        {
            _idleTimer!.Stop();
            if (!_dragging) RequestRender(false);
        };

        _gpuWatchdog = new DispatcherTimer { Interval = TimeSpan.FromSeconds(4) };
        _gpuWatchdog.Tick += (_, _) =>
        {
            _gpuWatchdog!.Stop();
            if (_gpuActive && !_gpuFrameSeen && _scene != null)
                SwitchToSoftware(new InvalidOperationException("OpenGL 视口在 4 秒内未输出画面"));
        };

        DoubleTapped += (_, e) =>
        {
            if (_scene != null)
            {
                ResetCamera();
                e.Handled = true;
            }
        };

        Tapped += (_, e) =>
        {
            if (_scene == null || !_settings.Breakdown || _settings.BreakdownFocus >= 0) return;
            var pos = e.GetPosition(this);
            if (pos.X < 0 || pos.Y < 0 || pos.X > Bounds.Width || pos.Y > Bounds.Height) return;
            BreakdownBandClicked?.Invoke(BandAtPoint(pos));
            e.Handled = true;
        };
    }

    public bool HasScene => _scene != null;
    public bool IsGpu => _gpuActive;
    public string BackendLabel => _gpuActive && _glView != null ? _glView.BackendText : "CPU 软件光栅";

    public void SetScene(SceneData? scene)
    {
        _scene = scene;
        _sceneVersion++;
        _pendingRender = false;

        if (scene == null)
        {
            if (_glView != null)
            {
                _glView.Scene = null;
                _glView.RequestFrame();
            }
            _bitmap?.Dispose();
            _bitmap = null;
            _cpuImage.Source = null;
            _cpuImage.IsVisible = !_gpuActive;
            _lastOutput = null;
            InvalidateVisual();
            return;
        }

        FrameScene();
        RequestRender(false);
        if (_gpuActive && !_gpuFrameSeen)
        {
            _gpuWatchdog?.Stop();
            _gpuWatchdog?.Start();
        }
    }

    public void SetWireframe(bool enabled)
    {
        if (_settings.Wireframe == enabled) return;
        _settings.Wireframe = enabled;
        RequestRender(false);
    }

    public void SetShowGrid(bool enabled)
    {
        if (_settings.ShowGrid == enabled) return;
        _settings.ShowGrid = enabled;
        RequestRender(false);
    }

    public void SetUseTextures(bool enabled)
    {
        if (_settings.UseTextures == enabled) return;
        _settings.UseTextures = enabled;
        RequestRender(false);
    }

    /// <summary>整体光照强度倍率（<see cref="Lighting.MinIntensity"/>..<see cref="Lighting.MaxIntensity"/>）。</summary>
    public void SetLightIntensity(float intensity)
    {
        intensity = Math.Clamp(intensity, Lighting.MinIntensity, Lighting.MaxIntensity);
        if (Math.Abs(_settings.LightIntensity - intensity) < 1e-4f) return;
        _settings.LightIntensity = intensity;
        RequestRender(false);
    }

    /// <summary>光照色温：-1 冷蓝、0 中性、+1 暖黄。</summary>
    public void SetLightWarmth(float warmth)
    {
        warmth = Math.Clamp(warmth, -1f, 1f);
        if (Math.Abs(_settings.LightWarmth - warmth) < 1e-4f) return;
        _settings.LightWarmth = warmth;
        RequestRender(false);
    }

    /// <summary>光照方向角度（0–360°）：绕相机上方向旋转三点布光。</summary>
    public void SetLightAngle(float degrees)
    {
        degrees = ((degrees % 360f) + 360f) % 360f;
        if (Math.Abs(_settings.LightAngle - degrees) < 1e-4f) return;
        _settings.LightAngle = degrees;
        RequestRender(false);
    }

    /// <summary>光照聚焦：0 = 散光（原三点光），1 = 强聚光。</summary>
    public void SetLightFocus(float focus)
    {
        focus = Math.Clamp(focus, 0f, 1f);
        if (Math.Abs(_settings.LightFocus - focus) < 1e-4f) return;
        _settings.LightFocus = focus;
        RequestRender(false);
    }

    /// <summary>切换材质分解视图（斜切条带：法线 / 反照率 / 反射率 / 光泽 / 拓扑 / 原始渲染）。</summary>
    public void SetBreakdown(bool enabled)
    {
        if (_settings.Breakdown == enabled) return;
        _settings.Breakdown = enabled;
        if (!enabled) _settings.BreakdownFocus = -1;
        UpdateCursor();
        RequestRender(false);
    }

    /// <summary>分解视图下全屏查看某个通道（0..4）；-1 回到斜切条带。</summary>
    public void SetBreakdownFocus(int band)
    {
        band = Math.Clamp(band, -1, BreakdownLayout.MaterialBandCount - 1);
        if (_settings.BreakdownFocus == band) return;
        _settings.BreakdownFocus = band;
        UpdateCursor();
        RequestRender(false);
    }

    /// <summary>当前视口位置对应的条带序号（斜切分条带模式）。</summary>
    public int BandAtPoint(Point p)
    {
        double w = Math.Max(1, Bounds.Width), h = Math.Max(1, Bounds.Height);
        float u = (float)Math.Clamp(p.X / w, 0.0, 0.9999);
        float v = (float)Math.Clamp(p.Y / h, 0.0, 0.9999);
        return BreakdownLayout.BandAt(u, v);
    }

    private void UpdateCursor()
    {
        bool clickable = _settings.Breakdown && _settings.BreakdownFocus < 0;
        Cursor = clickable ? HandCursor : ArrowCursor;
    }

    public void ResetCamera()
    {
        if (_scene == null) return;
        FrameScene();
        RequestRender(false);
    }

    private void FrameScene()
    {
        if (_scene == null) return;
        _scene.TryGetVisibleBounds(out Vector3 min, out Vector3 max);
        float aspect = Bounds.Width > 16 && Bounds.Height > 16 ? (float)(Bounds.Width / Bounds.Height) : 1.2f;
        _camera.FrameBounds(min, max, resetAngles: true, aspect: aspect);
    }

    public void RequestRender(bool interactive)
    {
        if (_scene == null) return;

        if (_gpuActive && _glView != null)
        {
            _glView.Scene = _scene;
            _glView.Camera = SnapshotCamera();
            _glView.Settings = SnapshotSettings();
            _glView.RequestFrame();
            return;
        }

        if (interactive)
        {
            _usePreviewScale = true;
            _idleTimer?.Stop();
            _idleTimer?.Start();
        }
        else
        {
            _usePreviewScale = false;
            _idleTimer?.Stop();
        }
        _pendingRender = true;
        if (!_rendering)
            _ = RenderLoopAsync();
    }

    private OrbitCamera SnapshotCamera() => new()
    {
        Target = _camera.Target,
        Distance = _camera.Distance,
        YawDeg = _camera.YawDeg,
        PitchDeg = _camera.PitchDeg,
        FovYDeg = _camera.FovYDeg,
    };

    private RenderSettings SnapshotSettings() => new()
    {
        ShowGrid = _settings.ShowGrid,
        ShowOriginGizmo = _settings.ShowOriginGizmo,
        UseTextures = _settings.UseTextures,
        Wireframe = _settings.Wireframe,
        Exposure = _settings.Exposure,
        LightIntensity = _settings.LightIntensity,
        LightWarmth = _settings.LightWarmth,
        LightAngle = _settings.LightAngle,
        LightFocus = _settings.LightFocus,
        Breakdown = _settings.Breakdown,
        BreakdownFocus = _settings.BreakdownFocus,
    };

    // ================= GPU 路径回调 =================

    private void OnGlFrameRendered(int w, int h, double ms, string backend)
    {
        if (w == 0 && h == 0)
        {
            // 初始化完成通知
            return;
        }
        _gpuFrameSeen = true;
        _gpuWatchdog?.Stop();
        RenderCompleted?.Invoke(new RenderOutput
        {
            Width = w,
            Height = h,
            Milliseconds = ms,
            Triangles = _scene?.TotalTriangles ?? 0,
            Renderer = backend,
        });
    }

    private void OnGlFailed(Exception ex)
    {
        if (!_gpuActive) return;
        SwitchToSoftware(ex);
    }

    private void SwitchToSoftware(Exception reason)
    {
        if (_switching) return;
        _switching = true;
        _gpuWatchdog?.Stop();
        _gpuActive = false;
        if (_glView != null)
        {
            _glView.IsVisible = false;
            _glView.Scene = null;
        }
        _cpuImage.IsVisible = true;
        _switching = false;
        RenderFailed?.Invoke(reason);
        if (_scene != null) RequestRender(false);
    }

    // ================= CPU 回退路径 =================

    private (int Width, int Height) GetPixelSize(double scale, int maxDim = 2000)
    {
        double rs = TopLevel.GetTopLevel(this)?.RenderScaling ?? 1.0;
        double factor = Math.Min(rs, 1.5) * scale;
        int w = (int)Math.Round(Bounds.Width * factor);
        int h = (int)Math.Round(Bounds.Height * factor);
        w = Math.Clamp(w, 32, maxDim);
        h = Math.Clamp(h, 32, maxDim);
        return (w, h);
    }

    private async Task RenderLoopAsync()
    {
        _rendering = true;
        try
        {
            while (_pendingRender && _scene != null && !_gpuActive)
            {
                _pendingRender = false;
                bool preview = _usePreviewScale;
                var scene = _scene;
                int version = _sceneVersion;
                var cam = SnapshotCamera();
                var settings = SnapshotSettings();
                var (w, h) = GetPixelSize(preview ? 0.5 : 1.0);
                if (Bounds.Width < 16 || Bounds.Height < 16) continue;

                RenderOutput output;
                try
                {
                    output = await Task.Run(() => new SceneRenderer().Render(scene, cam, w, h, settings));
                }
                catch (Exception ex)
                {
                    Dispatcher.UIThread.Post(() => RenderFailed?.Invoke(ex));
                    break;
                }

                if (version != _sceneVersion || _scene == null || _gpuActive)
                    continue;

                UpdateBitmap(output);
                RenderCompleted?.Invoke(output);
            }
        }
        finally
        {
            _rendering = false;
            if (_pendingRender && _scene != null && !_gpuActive)
                _ = RenderLoopAsync();
        }
    }

    private void UpdateBitmap(RenderOutput output)
    {
        var bmp = new WriteableBitmap(new PixelSize(output.Width, output.Height), new Avalonia.Vector(96, 96),
            PixelFormat.Bgra8888, AlphaFormat.Opaque);
        using (var fb = bmp.Lock())
        {
            int rowBytes = output.Width * 4;
            for (int y = 0; y < output.Height; y++)
                System.Runtime.InteropServices.Marshal.Copy(output.Bgra, y * rowBytes, fb.Address + y * fb.RowBytes, rowBytes);
        }
        _cpuImage.Source = bmp;
        _bitmap?.Dispose();
        _bitmap = bmp;
        _lastOutput = output;
    }

    // ================= 截图 =================

    /// <summary>渲染一张当前视角的高分辨率截图（BGRA）。</summary>
    public async Task<(int Width, int Height, byte[] Bgra)?> CaptureAsync()
    {
        if (_scene == null || Bounds.Width < 16 || Bounds.Height < 16) return null;

        if (_gpuActive && _glView != null)
        {
            var cam = SnapshotCamera();
            var settings = SnapshotSettings();
            double rs = TopLevel.GetTopLevel(this)?.RenderScaling ?? 1.0;
            int w = Math.Clamp((int)Math.Round(Bounds.Width * Math.Min(Math.Max(rs, 1.0), 1.5)), 64, 2400);
            int h = Math.Clamp((int)Math.Round(Bounds.Height * Math.Min(Math.Max(rs, 1.0), 1.5)), 64, 2400);
            var result = await _glView.CaptureAsync(_scene, cam, settings, w, h);
            if (result != null) return result;
            // GPU 截图失败时退回 CPU 渲染一次
        }

        var scene = _scene;
        var cpuCam = SnapshotCamera();
        var cpuSettings = SnapshotSettings();
        var (cw, ch) = GetPixelSize(1.0, 2400);
        var output = await Task.Run(() => new SceneRenderer().Render(scene, cpuCam, cw, ch, cpuSettings));
        return (output.Width, output.Height, output.Bgra);
    }

    protected override Size ArrangeOverride(Size finalSize)
    {
        var result = base.ArrangeOverride(finalSize);
        if (!finalSize.Equals(_lastArrangedSize))
        {
            _lastArrangedSize = finalSize;
            if (_scene != null && finalSize.Width >= 16 && finalSize.Height >= 16)
                RequestRender(false);
        }
        return result;
    }

    // ================= 输入处理 =================

    protected override void OnPointerPressed(PointerPressedEventArgs e)
    {
        base.OnPointerPressed(e);
        Focus();
        if (_scene == null) return;
        var point = e.GetCurrentPoint(this);
        if (e.ClickCount == 2 && point.Properties.IsLeftButtonPressed)
        {
            ResetCamera();
            e.Handled = true;
            _dragging = false;
            return;
        }

        bool pan = point.Properties.IsRightButtonPressed || point.Properties.IsMiddleButtonPressed;
        if (point.Properties.IsLeftButtonPressed && e.KeyModifiers.HasFlag(KeyModifiers.Shift))
            pan = true;

        if (point.Properties.IsLeftButtonPressed || point.Properties.IsRightButtonPressed || point.Properties.IsMiddleButtonPressed)
        {
            _dragging = true;
            _dragPan = pan;
            _lastPointer = point.Position;
            e.Pointer.Capture(this);
            e.Handled = true;
        }
    }

    protected override void OnPointerMoved(PointerEventArgs e)
    {
        base.OnPointerMoved(e);
        if (_scene == null) return;
        if (!_dragging)
        {
            UpdateHover(e.GetPosition(this));
            return;
        }
        var pos = e.GetPosition(this);
        double dx = pos.X - _lastPointer.X;
        double dy = pos.Y - _lastPointer.Y;
        _lastPointer = pos;
        if (Math.Abs(dx) < 0.01 && Math.Abs(dy) < 0.01) return;

        if (_dragPan)
            _camera.Pan((float)dx, (float)dy, (float)Bounds.Height);
        else
            _camera.Orbit((float)dx, (float)dy);
        RequestRender(true);
        e.Handled = true;
    }

    protected override void OnPointerReleased(PointerReleasedEventArgs e)
    {
        base.OnPointerReleased(e);
        if (!_dragging) return;
        _dragging = false;
        e.Pointer.Capture(null);
        RequestRender(false);
        e.Handled = true;
    }

    protected override void OnPointerCaptureLost(PointerCaptureLostEventArgs e)
    {
        base.OnPointerCaptureLost(e);
        if (_dragging)
        {
            _dragging = false;
            RequestRender(false);
        }
    }

    private void UpdateHover(Point pos)
    {
        int band = -1;
        if (_settings.Breakdown && _settings.BreakdownFocus < 0 &&
            pos.X >= 0 && pos.Y >= 0 && pos.X <= Bounds.Width && pos.Y <= Bounds.Height)
            band = BandAtPoint(pos);
        if (band == _hoverBand) return;
        _hoverBand = band;
        BreakdownBandHovered?.Invoke(band);
    }

    protected override void OnPointerExited(PointerEventArgs e)
    {
        base.OnPointerExited(e);
        if (_hoverBand == -1) return;
        _hoverBand = -1;
        BreakdownBandHovered?.Invoke(-1);
    }

    protected override void OnPointerWheelChanged(PointerWheelEventArgs e)
    {
        base.OnPointerWheelChanged(e);
        if (_scene == null) return;
        _camera.Zoom((float)e.Delta.Y);
        RequestRender(false);
        e.Handled = true;
    }

    protected override void OnDetachedFromVisualTree(VisualTreeAttachmentEventArgs e)
    {
        base.OnDetachedFromVisualTree(e);
        _idleTimer?.Stop();
        _gpuWatchdog?.Stop();
        _scene = null;
        _sceneVersion++;
        _pendingRender = false;
        _bitmap?.Dispose();
        _bitmap = null;
    }
}
