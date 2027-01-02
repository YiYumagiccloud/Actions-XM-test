using System.Numerics;

namespace DSModelViewer.Core;

/// <summary>
/// 视口光照的全局调节（强度倍率 + 色温色调），GPU 与 CPU 两条渲染路径共用同一套映射，
/// 保证拖到相同滑块位置时两条路径观感一致。
/// </summary>
public static class Lighting
{
    public const float MinIntensity = 0f;
    public const float MaxIntensity = 2.0f;
    public const float DefaultIntensity = 0.5f;
    public const float DefaultWarmth = 0.0f;

    /// <summary>把 -1（冷蓝）~ +1（暖黄）的色温滑块映射为 RGB 乘子，0 为中性白。</summary>
    public static Vector3 WarmthTint(float warmth)
    {
        warmth = Math.Clamp(warmth, -1f, 1f);
        if (warmth >= 0f)
            return Vector3.Lerp(Vector3.One, new Vector3(1.20f, 0.92f, 0.68f), warmth);
        return Vector3.Lerp(Vector3.One, new Vector3(0.70f, 0.90f, 1.26f), -warmth);
    }

    /// <summary>整体光照乘子：色温 × 强度，用于三盏灯、环境漫反射与棚拍环境反射。0 表示完全熄灭。</summary>
    public static Vector3 Multiplier(RenderSettings settings)
    {
        float intensity = Math.Clamp(settings.LightIntensity, MinIntensity, MaxIntensity);
        return WarmthTint(settings.LightWarmth) * intensity;
    }
}
