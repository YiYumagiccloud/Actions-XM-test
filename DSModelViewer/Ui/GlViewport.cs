using System.Diagnostics;
using Avalonia;
using Avalonia.Controls;
using Avalonia.OpenGL;
using Avalonia.OpenGL.Controls;
using Avalonia.Threading;
using DSModelViewer.Core;

namespace DSModelViewer.Ui;

/// <summary>全局视口后端开关：环境变量 DSMV_SOFTWARE=1 时强制走 CPU 软件光栅化。</summary>
public static class ViewportHost
{
    public static readonly bool ForceSoftware =
        string.Equals(Environment.GetEnvironmentVariable("DSMV_SOFTWARE"), "1", StringComparison.Ordinal);
}

/// <summary>
/// Avalonia 的 OpenGL 视口控件：把真正的绘制交给 <see cref="GlRenderer"/>。
/// 所有回调都在 Avalonia 的 GL 线程里执行，界面线程只负责更新场景/相机引用。
/// </summary>
public sealed class GlViewport : OpenGlControlBase
{
    private sealed class Bindings : OpenTK.IBindingsContext
    {
        private readonly GlInterface _gl;
        public Bindings(GlInterface gl) => _gl = gl;
        public IntPtr GetProcAddress(string procName) => _gl.GetProcAddress(procName);
    }

    private static bool _bindingsLoaded;
    private readonly GlRenderer _renderer = new();
    private bool _failed;

    public bool Failed => _failed;
    public string BackendText => _renderer.BackendDescription;

    // 以下字段由界面线程写入、GL 线程读取（引用读写是原子的）
    public volatile SceneData? Scene;
    public volatile OrbitCamera? Camera;
    public volatile RenderSettings? Settings;

    // 截图请求
    private volatile CaptureRequest? _capture;

    private sealed class CaptureRequest
    {
        public SceneData Scene = null!;
        public OrbitCamera Camera = null!;
        public RenderSettings Settings = null!;
        public int Width, Height;
        public TaskCompletionSource<(int Width, int Height, byte[] Bgra)?> Tcs = null!;
    }

    /// <summary>一帧绘制完成（已切回界面线程）。</summary>
    public event Action<int, int, double, string>? FrameRendered;

    /// <summary>GL 初始化或绘制失败（已切回界面线程）。</summary>
    public event Action<Exception>? Failed_;

    public void RequestFrame() => RequestNextFrameRendering();

    public async Task<(int Width, int Height, byte[] Bgra)?> CaptureAsync(SceneData scene, OrbitCamera camera,
        RenderSettings settings, int width, int height)
    {
        var req = new CaptureRequest
        {
            Scene = scene,
            Camera = camera,
            Settings = settings,
            Width = width,
            Height = height,
            Tcs = new TaskCompletionSource<(int, int, byte[])?>(TaskCreationOptions.RunContinuationsAsynchronously),
        };
        _capture = req;
        RequestNextFrameRendering();
        return await req.Tcs.Task;
    }

    protected override void OnOpenGlInit(GlInterface gl)
    {
        try
        {
            if (!_bindingsLoaded)
            {
                OpenTK.Graphics.OpenGL4.GL.LoadBindings(new Bindings(gl));
                _bindingsLoaded = true;
            }
            _renderer.Initialize();
            _failed = false;
            Dispatcher.UIThread.Post(() => FrameRendered?.Invoke(0, 0, 0, _renderer.BackendDescription));
        }
        catch (Exception ex)
        {
            _failed = true;
            Dispatcher.UIThread.Post(() => Failed_?.Invoke(ex));
        }
    }

    protected override void OnOpenGlDeinit(GlInterface gl)
    {
        try { _renderer.Dispose(); } catch { /* 忽略 */ }
    }

    protected override void OnOpenGlLost()
    {
        base.OnOpenGlLost();
        _failed = true;
        Dispatcher.UIThread.Post(() => Failed_?.Invoke(new InvalidOperationException("OpenGL 上下文丢失")));
    }

    protected override void OnOpenGlRender(GlInterface gl, int fb)
    {
        if (_failed) return;

        try
        {
            // 先处理挂起的截图请求（离屏渲染到独立 FBO，不影响当前画面）
            var cap = _capture;
            if (cap != null)
            {
                _capture = null;
                try
                {
                    byte[] bgra = _renderer.RenderToBgra(cap.Scene, cap.Camera, cap.Width, cap.Height, cap.Settings);
                    cap.Tcs.TrySetResult((cap.Width, cap.Height, bgra));
                }
                catch (Exception ex)
                {
                    cap.Tcs.TrySetException(ex);
                }
            }

            SceneData? scene = Scene;
            OrbitCamera? cam = Camera;
            RenderSettings? st = Settings;

            double scaling = TopLevel.GetTopLevel(this)?.RenderScaling ?? 1.0;
            int w = (int)Math.Round(Bounds.Width * scaling);
            int h = (int)Math.Round(Bounds.Height * scaling);
            if (w < 8 || h < 8) return;

            if (scene == null || cam == null || st == null)
            {
                // 场景被清空（例如删除了全部部件）时擦掉上一帧，避免旧模型残留在空状态面板后面
                _renderer.ClearView(fb, w, h);
                return;
            }

            var sw = Stopwatch.StartNew();
            _renderer.Render(scene, cam, w, h, st, fb);
            sw.Stop();
            double ms = sw.Elapsed.TotalMilliseconds;
            string backend = _renderer.BackendDescription;
            Dispatcher.UIThread.Post(() => FrameRendered?.Invoke(w, h, ms, backend));
        }
        catch (Exception ex)
        {
            _failed = true;
            var cap = _capture;
            _capture = null;
            cap?.Tcs.TrySetException(ex);
            Dispatcher.UIThread.Post(() => Failed_?.Invoke(ex));
        }
    }
}
