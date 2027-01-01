using Avalonia;
using Avalonia.X11;

namespace DSModelViewer.Ui;

public static class GuiEntry
{
    public static int Start(string[] args)
    {
        try
        {
            BuildAvaloniaApp().StartWithClassicDesktopLifetime(args);
            return 0;
        }
        catch (Exception ex)
        {
            try
            {
                string log = Path.Combine(AppContext.BaseDirectory, "ds_model_viewer_error.log");
                File.WriteAllText(log, DateTime.Now + "\n" + ex);
            }
            catch
            {
                // 忽略日志写入失败
            }
            return 1;
        }
    }

    public static AppBuilder BuildAvaloniaApp()
    {
        return AppBuilder.Configure<App>()
            .UsePlatformDetect()
            // Linux / X11：优先 EGL 硬件渲染（GL 视口需要 GPU 合成），失败时退回软件合成
            .With(new X11PlatformOptions
            {
                RenderingMode = new[] { X11RenderingMode.Egl, X11RenderingMode.Software },
            })
            .LogToTrace();
    }
}
