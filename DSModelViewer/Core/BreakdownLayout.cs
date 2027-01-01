namespace DSModelViewer.Core;

/// <summary>
/// 材质分解视图（ArtStation 3D 查看器风格）的布局与通道定义。
/// 画面沿斜线被切分为若干条带，每个条带渲染同模型的一种材质通道；
/// 渲染器（GPU / CPU）与界面叠加层共用这里的几何公式，保证标签与条带严格对齐。
/// </summary>
public static class BreakdownLayout
{
    public const int BandCount = 5;

    /// <summary>分割线在整屏高度上的水平位移（按画面宽度归一化）。线条从左上向右下倾斜。</summary>
    public const float Slant = 0.16f;

    public readonly record struct ChannelInfo(string Name, string English, string Desc);

    /// <summary>条带通道顺序（从左到右）。</summary>
    public static readonly ChannelInfo[] Channels =
    {
        new("法线", "NORMAL", "法线贴图（切线空间）：RGB 记录表面微观朝向，主色为蓝紫。"),
        new("反照率", "ALBEDO", "基础色贴图（去除光照）：物体固有色与花纹。"),
        new("反射率", "REFLECTIVITY", "金属度贴图：越亮越接近金属，环境反射越强。"),
        new("光泽", "GLOSS", "1 − 粗糙度：越亮表面越光滑，高光越锐利。"),
        new("拓扑", "TOPOLOGY", "线框视图：展示网格的布线走向与密度。"),
    };

    /// <summary>
    /// 把归一化的屏幕坐标（u 向右、v 向下，均 0..1）换算为沿斜切方向的坐标：
    /// 分割线满足 t = k / BandCount；即 u(v) = k/N + (v - 0.5) * Slant，
    /// 顶部与底部各自向两侧倾斜半个位移，五个条带在整个画面内都是完整可见的。
    /// </summary>
    public static float Axis(float u, float v) => u - (v - 0.5f) * Slant;

    /// <summary>返回包含该像素的条带序号（0..BandCount-1）。</summary>
    public static int BandAt(float u, float v)
    {
        float t = Axis(u, v) * BandCount;
        int b = (int)MathF.Floor(t);
        return Math.Clamp(b, 0, BandCount - 1);
    }

    /// <summary>第 k 条分割线（k=0..BandCount）在高度 v 处的水平位置 u。</summary>
    public static float BoundaryX(int k, float v) =>
        k / (float)BandCount + (v - 0.5f) * Slant;

    /// <summary>第 i 条带的中心线在高度 v 处的水平位置 u。</summary>
    public static float BandCenterX(int i, float v) =>
        BoundaryX(i, v) + 0.5f / BandCount;
}
