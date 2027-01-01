using Avalonia;
using Avalonia.Controls;
using Avalonia.Input;
using Avalonia.Layout;
using Avalonia.Media;

namespace DSModelViewer.Ui;

/// <summary>简洁的中文消息对话框（错误提示 / 帮助）。</summary>
public sealed class MessageDialog : Window
{
    public MessageDialog(string title, string message, string okText = "知道了")
    {
        Title = title;
        Width = 540;
        SizeToContent = SizeToContent.Height;
        CanResize = false;
        ShowInTaskbar = false;
        WindowStartupLocation = WindowStartupLocation.CenterOwner;
        Background = new SolidColorBrush(Color.Parse("#1B1F25"));

        var okButton = new Button
        {
            Content = okText,
            Classes = { "accent" },
            HorizontalAlignment = HorizontalAlignment.Right,
            MinWidth = 92,
        };
        okButton.Click += (_, _) => Close();

        var panel = new StackPanel { Spacing = 12 };
        panel.Children.Add(new TextBlock
        {
            Text = title,
            FontSize = 17,
            FontWeight = FontWeight.SemiBold,
            Foreground = new SolidColorBrush(Color.Parse("#EEF2F7")),
        });
        panel.Children.Add(new SelectableTextBlock
        {
            Text = message,
            TextWrapping = TextWrapping.Wrap,
            FontSize = 12.5,
            LineHeight = 21,
            Foreground = new SolidColorBrush(Color.Parse("#B4C0CD")),
        });
        panel.Children.Add(okButton);

        Content = new Border { Padding = new Thickness(22), Child = panel };
        KeyDown += (_, e) =>
        {
            if (e.Key is Key.Escape or Key.Enter or Key.Space)
            {
                Close();
                e.Handled = true;
            }
        };
    }

    public static Task ShowAsync(Window owner, string title, string message, string okText = "知道了")
    {
        var dlg = new MessageDialog(title, message, okText);
        return dlg.ShowDialog(owner);
    }
}
