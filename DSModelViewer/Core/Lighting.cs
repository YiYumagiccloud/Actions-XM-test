using System.Numerics;

namespace DSModelViewer.Core;

/// <summary>
/// 视口光照的全局调节（强度倍率 + 色温色调 + 方向角度 + 聚光程度），
/// GPU 与 CPU 两条渲染路径共用同一套映射，保证拖到相同滑块位置时两条路径观感一致。
/// </summary>
public static class Lighting
{
    public const float MinIntensity = 0f;
    public const float MaxIntensity = 2.0f;
    public const float DefaultIntensity = 0.5f;
    public const float DefaultWarmth = 0.0f;
    public const float DefaultAngle = 0.0f;
    public const float DefaultFocus = 0.0f;

    /// <summary>把 -1（冷蓝）~ +1（暖黄）的色温滑块映射为 RGB 乘子，0 为中性白。</summary>
    public static Vector3 WarmthTint(float warmth)
    {
        warmth = Math.Clamp(warmth, -1f, 1f);
        if (warmth >= 0f)
            return Vector3.Lerp(Vector3.One, new Vector3(1.20f, 0.92f, 0.68f), warmth);
        return Vector3.Lerp(Vector3.One, new Vector3(0.70f, 0.90f, 1.26f), -warmth);
    }

    /// <summary>
    /// 计算三点布光方向（key / fill / rim，均为从模型指向光源的单位向量）。
    /// angleDeg 绕相机上方向旋转整套灯光：0° 为默认布光，0–360° 可把光绕模型转一圈。
    /// </summary>
    public static void ComputeLightDirs(Vector3 right, Vector3 up, Vector3 toCam, float angleDeg,
        out Vector3 keyDir, out Vector3 fillDir, out Vector3 rimDir)
    {
        keyDir = Vector3.Normalize(-0.46f * right + 0.62f * up + 0.64f * toCam);
        fillDir = Vector3.Normalize(0.72f * right + 0.10f * up + 0.64f * toCam);
        rimDir = Vector3.Normalize(0.25f * right + 0.42f * up - 0.88f * toCam);

        float rad = (angleDeg % 360f + 360f) % 360f * MathF.PI / 180f;
        if (MathF.Abs(rad) < 1e-5f) return;
        Vector3 axis = Vector3.Normalize(up);
        keyDir = RotateAround(keyDir, axis, rad);
        fillDir = RotateAround(fillDir, axis, rad);
        rimDir = RotateAround(rimDir, axis, rad);
    }

    private static Vector3 RotateAround(Vector3 v, Vector3 axis, float rad)
    {
        float c = MathF.Cos(rad), sn = MathF.Sin(rad);
        return v * c + Vector3.Cross(axis, v) * sn + axis * (Vector3.Dot(axis, v) * (1f - c));
    }

    /// <summary>主光（聚光）到模型中心的距离：随相机距离缩放，保证不同取景下聚光感一致。</summary>
    public static float KeyLightDistance(float cameraDistance) => MathF.Max(1f, cameraDistance) * 0.70f;

    /// <summary>
    /// 聚光（光照聚集）衰减：focus 0 = 关闭（返回 1，保持原三点方向光）；
    /// 0→1 时主光变成朝模型中心照射的聚光灯，光锥由宽变窄，中心更亮、边缘渐暗。
    /// GPU 着色器使用同一套角度与公式。
    /// </summary>
    public static float FocusAttenuation(Vector3 worldPos, Vector3 keyPos, Vector3 keyDir, float focus)
    {
        focus = Math.Clamp(focus, 0f, 1f);
        if (focus <= 0.001f) return 1f;
        Vector3 toLight = keyPos - worldPos;
        float len = toLight.Length();
        if (len < 1e-6f) return 1f;
        Vector3 L = toLight / len;
        float cosCone = Vector3.Dot(L, keyDir);
        float innerDeg = 55f + (12f - 55f) * focus;
        float outerDeg = 110f + (26f - 110f) * focus;
        float inner = MathF.Cos(innerDeg * MathF.PI / 180f);
        float outer = MathF.Cos(outerDeg * MathF.PI / 180f);
        float cone = SmoothStep(outer, inner, cosCone);
        return 1f + (cone - 1f) * focus;
    }

    private static float SmoothStep(float edge0, float edge1, float x)
    {
        float t = Math.Clamp((x - edge0) / (edge1 - edge0 + 1e-8f), 0f, 1f);
        return t * t * (3f - 2f * t);
    }

    /// <summary>聚光时主光强度的补偿倍率（光锥变窄后保持中心亮度）。</summary>
    public static float FocusBoost(float focus) => 1f + 0.5f * Math.Clamp(focus, 0f, 1f);

    /// <summary>整体光照乘子：色温 × 强度，用于三盏灯、环境漫反射与棚拍环境反射。0 表示完全熄灭。</summary>
    public static Vector3 Multiplier(RenderSettings settings)
    {
        float intensity = Math.Clamp(settings.LightIntensity, MinIntensity, MaxIntensity);
        return WarmthTint(settings.LightWarmth) * intensity;
    }
}
