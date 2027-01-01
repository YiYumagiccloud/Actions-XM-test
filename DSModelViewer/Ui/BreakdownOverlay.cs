using System.Globalization;
using Avalonia;
using Avalonia.Controls;
using Avalonia.Media;
using DSModelViewer.Core;

namespace DSModelViewer.Ui;

/// <summary>
/// 材质分解视图的叠加层：绘制斜切分界线，以及沿斜线方向旋转排布的通道标签。
/// 只负责 2D 叠加，条带内的通道着色由 GPU / CPU 渲染器根据 <see cref="BreakdownLayout"/> 完成。
/// </summary>
public sealed class BreakdownOverlay : Control
{
    private static readonly FontFamily LabelFont = new(
        "Microsoft YaHei UI, Microsoft YaHei, Noto Sans CJK SC, Noto Sans SC, PingFang SC, Segoe UI");

    private static readonly Typeface LabelFace =
        new(LabelFont, FontStyle.Normal, FontWeight.SemiBold);

    private static readonly Typeface HintFace =
        new(LabelFont, FontStyle.Normal, FontWeight.Normal);

    private static readonly IBrush LabelBrush = new SolidColorBrush(Color.Parse("#F4F7FA"));
    private static readonly IBrush ShadowBrush = new SolidColorBrush(Color.FromArgb(150, 0, 0, 0));
    private static readonly IBrush HintBrush = new SolidColorBrush(Color.FromArgb(220, 200, 210, 220));

    private static readonly Pen DividerPen = new(
        new SolidColorBrush(Color.FromArgb(135, 255, 255, 255)), 1.0);

    public BreakdownOverlay()
    {
        IsHitTestVisible = false;
    }

    protected override Size ArrangeOverride(Size finalSize)
    {
        InvalidateVisual();
        return base.ArrangeOverride(finalSize);
    }

    public override void Render(DrawingContext context)
    {
        double w = Bounds.Width;
        double h = Bounds.Height;
        if (w < 16 || h < 16) return;

        float slant = BreakdownLayout.Slant;
        int bands = BreakdownLayout.BandCount;

        // 斜切分界线（k = 1..N-1；0 与 N 是画面边界）
        for (int k = 1; k < bands; k++)
        {
            double xTop = BreakdownLayout.BoundaryX(k, 0f) * w;
            double xBottom = BreakdownLayout.BoundaryX(k, 1f) * w;
            context.DrawLine(DividerPen, new Point(xTop, 0), new Point(xBottom, h));
        }

        // 文字基线沿分割线方向（向右下），与 ArtStation 材质分解视图一致
        double angle = Math.Atan2(h, slant * w);
        double anchorV = Math.Clamp(96.0 / h, 0.06, 0.16);
        double fontSize = Math.Clamp(w / 110.0, 11.0, 13.0);

        for (int i = 0; i < bands; i++)
        {
            var ch = BreakdownLayout.Channels[i];
            double cx = BreakdownLayout.BandCenterX(i, (float)anchorV) * w;
            double cy = anchorV * h;

            var text = new FormattedText(
                ch.Name + "  " + ch.English,
                CultureInfo.CurrentUICulture,
                FlowDirection.LeftToRight,
                LabelFace,
                fontSize,
                LabelBrush);
            var shadow = new FormattedText(
                ch.Name + "  " + ch.English,
                CultureInfo.CurrentUICulture,
                FlowDirection.LeftToRight,
                LabelFace,
                fontSize,
                ShadowBrush);

            var m = Matrix.CreateRotation(angle) * Matrix.CreateTranslation(cx, cy);
            using (context.PushTransform(m))
            {
                context.DrawText(shadow, new Point(-text.Width / 2.0, -text.Height / 2.0 + 1.4));
                context.DrawText(text, new Point(-text.Width / 2.0, -text.Height / 2.0));
            }
        }

        // 底部操作提示
        var hint = new FormattedText(
            "材质分解视图 · 再次点击右上角按钮或按 B 返回正常渲染",
            CultureInfo.CurrentUICulture,
            FlowDirection.LeftToRight,
            HintFace,
            11.0,
            HintBrush);
        context.DrawText(hint, new Point(14, h - hint.Height - 10));
    }
}
