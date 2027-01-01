using System.Numerics;
using System.Runtime.InteropServices;
using Avalonia;
using Avalonia.Controls;
using Avalonia.Input;
using Avalonia.Media;
using Avalonia.Media.Imaging;
using Avalonia.Platform;
using Avalonia.Threading;
using DSModelViewer.Core;

namespace DSModelViewer.Ui;

/// <summary>承载 3D 视口的控件：处理鼠标交互、异步软件渲染与位图显示。</summary>
public sealed class ModelViewControl : Control
{
    public event Action<RenderOutput>? RenderCompleted;
    public event Action<Exception>? RenderFailed;

    private readonly SceneRenderer _renderer = new();
    private readonly OrbitCamera _camera = new();
    private readonly RenderSettings _settings = new();

    private SceneData? _scene;
    private int _sceneVersion;
    private WriteableBitmap? _bitmap;
    private RenderOutput? _lastOutput;

    private bool _rendering;
    private bool _pendingRender;
    private bool _usePreviewScale;
    private bool _dragging;
    private bool _dragPan;
    private Point _lastPointer;
    private Size _lastArrangedSize;
    private DispatcherTimer? _idleTimer;

    public ModelViewControl()
    {
        ClipToBounds = true;
        Focusable = true;

        _idleTimer = new DispatcherTimer { Interval = TimeSpan.FromMilliseconds(230) };
        _idleTimer.Tick += (_, _) =>
        {
            _idleTimer!.Stop();
            if (!_dragging)
                RequestRender(false);
        };

        DoubleTapped += (_, e) =>
        {
            if (_scene != null)
            {
                ResetCamera();
                e.Handled = true;
            }
        };
    }

    public bool HasScene => _scene != null;

    public void SetScene(SceneData? scene)
    {
        _scene = scene;
        _sceneVersion++;
        _pendingRender = false;
        if (scene == null)
        {
            _bitmap?.Dispose();
            _bitmap = null;
            _lastOutput = null;
            InvalidateVisual();
            return;
        }
        FrameScene();
        RequestRender(false);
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
    };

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
            while (_pendingRender && _scene != null)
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
                    output = await Task.Run(() => _renderer.Render(scene, cam, w, h, settings));
                }
                catch (Exception ex)
                {
                    Dispatcher.UIThread.Post(() => RenderFailed?.Invoke(ex));
                    break;
                }

                if (version != _sceneVersion || _scene == null)
                    continue;

                UpdateBitmap(output);
                RenderCompleted?.Invoke(output);
            }
        }
        finally
        {
            _rendering = false;
            if (_pendingRender && _scene != null)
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
                Marshal.Copy(output.Bgra, y * rowBytes, fb.Address + y * fb.RowBytes, rowBytes);
        }
        _bitmap?.Dispose();
        _bitmap = bmp;
        _lastOutput = output;
        InvalidateVisual();
    }

    /// <summary>同步渲染一张当前视角的高分辨率截图（BGRA）。</summary>
    public (int Width, int Height, byte[] Bgra)? CaptureRender()
    {
        if (_scene == null || Bounds.Width < 16 || Bounds.Height < 16) return null;
        var cam = SnapshotCamera();
        var settings = SnapshotSettings();
        var (w, h) = GetPixelSize(1.0, 2400);
        // 使用独立的渲染器实例，避免与后台预览渲染共享缓冲区
        var output = new SceneRenderer().Render(_scene, cam, w, h, settings);
        return (output.Width, output.Height, output.Bgra);
    }

    public override void Render(DrawingContext context)
    {
        var rect = new Rect(Bounds.Size);
        if (_bitmap != null)
        {
            context.DrawImage(_bitmap, new Rect(0, 0, _bitmap.PixelSize.Width, _bitmap.PixelSize.Height), rect);
        }
        else
        {
            var brush = new LinearGradientBrush
            {
                StartPoint = new RelativePoint(0, 0, RelativeUnit.Relative),
                EndPoint = new RelativePoint(0, 1, RelativeUnit.Relative),
                GradientStops =
                {
                    new GradientStop(Color.Parse("#3B3E44"), 0),
                    new GradientStop(Color.Parse("#202328"), 1),
                },
            };
            context.FillRectangle(brush, rect);
        }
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
        if (!_dragging || _scene == null) return;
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
        _scene = null;
        _sceneVersion++;
        _pendingRender = false;
        _bitmap?.Dispose();
        _bitmap = null;
    }
}
