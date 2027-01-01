namespace DSModelViewer.Core;

/// <summary>
/// 材质分解视图（ArtStation 3D 查看器风格）的布局与通道定义。
/// 画面沿斜线被切分为若干条带：前 5 条依次是 法线 / 反照率 / 反射率 / 光泽 / 拓扑，
/// 最后一条是「原始渲染」（正常光照画面）；点击任意条带可单独全屏查看该通道，
/// 点击「原始渲染」条带直接回到普通视图。
/// 渲染器（GPU / CPU）与界面叠加层共用这里的几何公式，保证标签、条带与点击判定严格对齐。
/// </summary>
public static class BreakdownLayout
{
    /// <summary>条带总数：5 个材质通道 + 末尾 1 个原始渲染。</summary>
    public const int BandCount = 6;

    /// <summary>材质通道数量（法线 / 反照率 / 反射率 / 光泽 / 拓扑）。</summary>
    public const int MaterialBandCount = 5;

    /// <summary>「拓扑」通道所在的条带序号。</summary>
    public const int TopologyBand = 4;

    /// <summary>「原始渲染」条带序号；点击它直接退出分解视图。</summary>
    public const int FinalBand = 5;

    /// <summary>分割线在整屏高度上的水平位移（按画面宽度归一化）。线条从左上向右下倾斜。</summary>
    public const float Slant = 0.16f;

    public readonly record struct ChannelInfo(string Name, string English, string Desc);

    /// <summary>条带通道顺序（从左到右）。</summary>
    public static readonly ChannelInfo[] Channels =
    {
        new("法线", "NORMAL", "法线贴图（_n）的 RG：切线空间法线 X / Y，Z 由 RG 重建；_n 的蓝色通道是光泽度而不是法线 Z。"),
        new("反照率", "ALBEDO", "基础色贴图（_a.RGB）：物体固有色与花纹，已去除光照。"),
        new("反射率", "REFLECTIVITY", "金属度 / 反射遮罩（_m.R）：越亮越接近金属，环境反射越强。"),
        new("光泽", "GLOSS", "法线贴图 _n 的蓝色通道：光泽度 gloss = 1 − 粗糙度，越亮表面越光滑、高光越锐利。"),
        new("拓扑", "TOPOLOGY", "线框视图：灰色实体表面叠加网格边线，展示布线走向与密度。"),
        new("原始渲染", "FINAL", "正常光照与贴图渲染；点击这一条带直接返回普通视图。"),
    };

    /// <summary>
    /// 把归一化的屏幕坐标（u 向右、v 向下，均 0..1）换算为沿斜切方向的坐标：
    /// 分割线满足 t = k / BandCount；即 u(v) = k/N + (v - 0.5) * Slant，
    /// 顶部与底部各自向两侧倾斜半个位移，所有条带在整个画面内都是完整可见的。
    /// </summary>
    public static float Axis(float u, float v) => u - (v - 0.5f) * Slant;

    /// <summary>返回包含该像素的条带序号（0..BandCount-1）。</summary>
    public static int BandAt(float u, float v) => BandAt(u, v, -1);

    /// <summary>
    /// 返回像素所属条带；<paramref name="focus"/> 为 0..MaterialBandCount-1 时表示全屏查看该通道，
    /// 不再按位置分带。传入负数则为正常的斜切分条带。
    /// </summary>
    public static int BandAt(float u, float v, int focus)
    {
        if (focus >= 0 && focus < MaterialBandCount) return focus;
        int b = (int)MathF.Floor(Axis(u, v) * BandCount);
        return Math.Clamp(b, 0, BandCount - 1);
    }

    /// <summary>第 k 条分割线（k=0..BandCount）在高度 v 处的水平位置 u。</summary>
    public static float BoundaryX(int k, float v) =>
        k / (float)BandCount + (v - 0.5f) * Slant;

    /// <summary>第 i 条带的中心线在高度 v 处的水平位置 u。</summary>
    public static float BandCenterX(int i, float v) =>
        BoundaryX(i, v) + 0.5f / BandCount;
}
