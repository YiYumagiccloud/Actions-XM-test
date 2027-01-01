using System.Globalization;
using Avalonia;
using Avalonia.Controls;
using Avalonia.Media;
using DSModelViewer.Core;

namespace DSModelViewer.Ui;

/// <summary>
/// 材质分解视图的叠加层：
/// · 斜切分条带模式：绘制分割线、沿斜线方向旋转的通道标签，以及鼠标悬停条带的高亮（提示可点击）；
/// · 单通道全屏模式：左上角显示通道标题与下划线，左下角显示三角形 / 顶点统计（对齐 ArtStation 查看器）。
/// 条带内的通道着色由 GPU / CPU 渲染器根据 <see cref="BreakdownLayout"/> 完成。
/// </summary>
public sealed class BreakdownOverlay : Control
{
    private static readonly FontFamily UiFont = new(
        "Microsoft YaHei UI, Microsoft YaHei, Noto Sans CJK SC, Noto Sans SC, PingFang SC, Segoe UI");

    private static readonly Typeface SemiBoldFace = new(UiFont, FontStyle.Normal, FontWeight.SemiBold);
    private static readonly Typeface MediumFace = new(UiFont, FontStyle.Normal, FontWeight.Medium);
    private static readonly Typeface RegularFace = new(UiFont, FontStyle.Normal, FontWeight.Normal);

    private static readonly IBrush LabelBrush = new SolidColorBrush(Color.Parse("#F4F7FA"));
    private static readonly IBrush ShadowBrush = new SolidColorBrush(Color.FromArgb(150, 0, 0, 0));
    private static readonly IBrush HintBrush = new SolidColorBrush(Color.FromArgb(205, 196, 206, 216));
    private static readonly IBrush SubBrush = new SolidColorBrush(Color.FromArgb(215, 200, 209, 219));
    private static readonly IBrush StatBrush = new SolidColorBrush(Color.FromArgb(200, 176, 187, 198));
    private static readonly IBrush HoverFill = new SolidColorBrush(Color.FromArgb(30, 255, 255, 255));

    private static readonly Pen DividerPen = new(new SolidColorBrush(Color.FromArgb(150, 255, 255, 255)), 1.0);
    private static readonly Pen UnderlinePen = new(new SolidColorBrush(Color.FromArgb(140, 255, 255, 255)), 1.0);

    /// <summary>全屏查看的通道序号（0..4）；-1 表示斜切分条带模式。</summary>
    public int FocusBand { get; private set; } = -1;

    /// <summary>鼠标悬停的条带序号（0..5）；-1 表示无。</summary>
    public int HoverBand { get; private set; } = -1;

    private int _triangles;
    private int _vertices;

    public BreakdownOverlay()
    {
        IsHitTestVisible = false;
    }

    public void SetState(int focusBand, int triangles, int vertices)
    {
        FocusBand = focusBand;
        _triangles = triangles;
        _vertices = vertices;
        if (focusBand >= 0) HoverBand = -1;
        InvalidateVisual();
    }

    public void SetHover(int band)
    {
        if (HoverBand == band) return;
        HoverBand = band;
        InvalidateVisual();
    }

    protected override Size ArrangeOverride(Size finalSize)
    {
        InvalidateVisual();
        return base.ArrangeOverride(finalSize);
    }

    public override void Render(DrawingContext ctx)
    {
        double w = Bounds.Width;
        double h = Bounds.Height;
        if (w < 16 || h < 16) return;

        if (FocusBand >= 0 && FocusBand < BreakdownLayout.MaterialBandCount)
            DrawFocus(ctx, w, h);
        else
            DrawSplit(ctx, w, h);
    }

    // ================= 斜切分条带 =================

    private void DrawSplit(DrawingContext ctx, double w, double h)
    {
        int bands = BreakdownLayout.BandCount;

        // 悬停条带高亮（半透明白），提示条带可点击
        if (HoverBand >= 0 && HoverBand < bands)
        {
            int i = HoverBand;
            double x0t = BreakdownLayout.BoundaryX(i, 0f) * w;
            double x1t = BreakdownLayout.BoundaryX(i + 1, 0f) * w;
            double x0b = BreakdownLayout.BoundaryX(i, 1f) * w;
            double x1b = BreakdownLayout.BoundaryX(i + 1, 1f) * w;
            var geometry = new StreamGeometry();
            using (var g = geometry.Open())
            {
                g.BeginFigure(new Point(x0t, 0), true);
                g.LineTo(new Point(x1t, 0));
                g.LineTo(new Point(x1b, h));
                g.LineTo(new Point(x0b, h));
                g.EndFigure(true);
            }
            ctx.DrawGeometry(HoverFill, null, geometry);
        }

        // 斜切分界线（k = 1..N-1；0 与 N 是画面边界）
        for (int k = 1; k < bands; k++)
        {
            double xTop = BreakdownLayout.BoundaryX(k, 0f) * w;
            double xBottom = BreakdownLayout.BoundaryX(k, 1f) * w;
            ctx.DrawLine(DividerPen, new Point(xTop, 0), new Point(xBottom, h));
        }

        // 文字基线沿分割线方向（向右下），与 ArtStation 材质分解视图一致
        double angle = Math.Atan2(h, BreakdownLayout.Slant * w);
        double anchorV = Math.Clamp(96.0 / h, 0.06, 0.16);
        double fontSize = Math.Clamp(w / 118.0, 10.5, 12.5);

        for (int i = 0; i < bands; i++)
        {
            var ch = BreakdownLayout.Channels[i];
            double cx = BreakdownLayout.BandCenterX(i, (float)anchorV) * w;
            double cy = anchorV * h;

            var text = new FormattedText(
                ch.Name + "  " + ch.English,
                CultureInfo.CurrentUICulture,
                FlowDirection.LeftToRight,
                SemiBoldFace,
                fontSize,
                LabelBrush);
            var shadow = new FormattedText(
                ch.Name + "  " + ch.English,
                CultureInfo.CurrentUICulture,
                FlowDirection.LeftToRight,
                SemiBoldFace,
                fontSize,
                ShadowBrush);

            var m = Matrix.CreateRotation(angle) * Matrix.CreateTranslation(cx, cy);
            using (ctx.PushTransform(m))
            {
                ctx.DrawText(shadow, new Point(-text.Width / 2.0, -text.Height / 2.0 + 1.4));
                ctx.DrawText(text, new Point(-text.Width / 2.0, -text.Height / 2.0));
            }
        }

        // 底部操作提示
        var hint = new FormattedText(
            "材质分解选择 · 点击任意条带全屏查看该通道 · 不作选择再点右上角 /// 或按 B 返回原始视图",
            CultureInfo.CurrentUICulture,
            FlowDirection.LeftToRight,
            RegularFace,
            11.0,
            HintBrush);
        ctx.DrawText(hint, new Point(14, h - hint.Height - 10));
    }

    // ================= 单通道全屏 =================

    private void DrawFocus(DrawingContext ctx, double w, double h)
    {
        var ch = BreakdownLayout.Channels[FocusBand];
        double left = 18;
        double top = 12;

        var title = new FormattedText(
            ch.Name,
            CultureInfo.CurrentUICulture,
            FlowDirection.LeftToRight,
            SemiBoldFace,
            23.0,
            LabelBrush);
        var titleShadow = new FormattedText(
            ch.Name,
            CultureInfo.CurrentUICulture,
            FlowDirection.LeftToRight,
            SemiBoldFace,
            23.0,
            ShadowBrush);
        var english = new FormattedText(
            ch.English,
            CultureInfo.CurrentUICulture,
            FlowDirection.LeftToRight,
            MediumFace,
            11.0,
            SubBrush);

        ctx.DrawText(titleShadow, new Point(left, top + 1.6));
        ctx.DrawText(title, new Point(left, top));
        ctx.DrawText(english, new Point(left + title.Width + 10, top + title.Height - english.Height - 4));

        // 标题下划线（ArtStation 查看器风格，从左侧乳白细线延伸）
        double lineY = top + title.Height + 6;
        double lineLen = Math.Max(210, title.Width + english.Width + 46);
        ctx.DrawLine(UnderlinePen, new Point(left, lineY), new Point(left + lineLen, lineY));

        // 左下角：几何统计
        var statTri = new FormattedText(
            $"三角形：{_triangles:N0}",
            CultureInfo.CurrentUICulture,
            FlowDirection.LeftToRight,
            RegularFace,
            11.5,
            StatBrush);
        var statVert = new FormattedText(
            $"顶点：{_vertices:N0}",
            CultureInfo.CurrentUICulture,
            FlowDirection.LeftToRight,
            RegularFace,
            11.5,
            StatBrush);
        ctx.DrawText(statVert, new Point(left, h - statVert.Height - 12));
        ctx.DrawText(statTri, new Point(left, h - statVert.Height - statTri.Height - 15));

        // 右下角：操作提示
        var hint = new FormattedText(
            "再点右上角 /// 或按 B 返回条带选择界面 · Esc 同样返回选择界面",
            CultureInfo.CurrentUICulture,
            FlowDirection.LeftToRight,
            RegularFace,
            10.5,
            HintBrush);
        ctx.DrawText(hint, new Point(w - hint.Width - 16, h - hint.Height - 12));
    }
}
