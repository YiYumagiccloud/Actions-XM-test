using Avalonia;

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
            .LogToTrace();
    }
}
