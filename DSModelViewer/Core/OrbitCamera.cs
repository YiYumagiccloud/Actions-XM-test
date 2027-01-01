using System.Numerics;

namespace DSModelViewer.Core;

/// <summary>轨道相机：围绕目标点旋转、平移与缩放。</summary>
public sealed class OrbitCamera
{
    public Vector3 Target { get; set; } = new(0f, 0.95f, 0f);
    public float Distance { get; set; } = 4.2f;
    public float YawDeg { get; set; } = 180f;
    public float PitchDeg { get; set; } = 8f;
    public float FovYDeg { get; set; } = 34f;

    public Vector3 Position
    {
        get
        {
            float yaw = YawDeg * MathF.PI / 180f;
            float pitch = PitchDeg * MathF.PI / 180f;
            float cp = MathF.Cos(pitch);
            return Target + new Vector3(
                MathF.Sin(yaw) * cp * Distance,
                MathF.Sin(pitch) * Distance,
                MathF.Cos(yaw) * cp * Distance);
        }
    }

    public void GetBasis(out Vector3 pos, out Vector3 right, out Vector3 up, out Vector3 forward)
    {
        pos = Position;
        forward = Vector3.Normalize(Target - pos);
        Vector3 worldUp = Vector3.UnitY;
        if (MathF.Abs(Vector3.Dot(forward, worldUp)) > 0.999f)
            worldUp = Vector3.UnitZ;
        right = Vector3.Normalize(Vector3.Cross(forward, worldUp));
        up = Vector3.Cross(right, forward);
    }

    /// <summary>自动取景，使模型完整居中显示。</summary>
    public void FrameBounds(Vector3 min, Vector3 max, bool resetAngles = true, float aspect = 1.2f)
    {
        Vector3 center = (min + max) * 0.5f;
        Vector3 size = Vector3.Max(max - min, new Vector3(0.05f));
        float halfFov = FovYDeg * 0.5f * MathF.PI / 180f;
        float tanHalf = MathF.Tan(halfFov);
        if (aspect < 0.2f) aspect = 0.2f;

        // 同时满足纵向高度与横向宽度（含一定纵深余量）的取景距离
        float distV = size.Y * 0.5f / tanHalf;
        float distH = MathF.Max(size.X, size.Z * 0.9f) * 0.5f / (tanHalf * aspect);
        Target = center;
        Distance = Math.Clamp(MathF.Max(distV, distH) * 1.13f, 0.25f, 100f);
        if (resetAngles)
        {
            YawDeg = 180f;
            PitchDeg = 6f;
        }
    }

    public void Orbit(float dxPixels, float dyPixels)
    {
        YawDeg -= dxPixels * 0.35f;
        PitchDeg = Math.Clamp(PitchDeg + dyPixels * 0.3f, -85f, 85f);
        if (YawDeg > 180f) YawDeg -= 360f;
        if (YawDeg < -180f) YawDeg += 360f;
    }

    public void Pan(float dxPixels, float dyPixels, float viewportHeight)
    {
        GetBasis(out _, out Vector3 right, out Vector3 up, out _);
        float halfFov = FovYDeg * 0.5f * MathF.PI / 180f;
        float worldPerPixel = 2f * Distance * MathF.Tan(halfFov) / MathF.Max(1f, viewportHeight);
        Target -= right * (dxPixels * worldPerPixel);
        Target += up * (dyPixels * worldPerPixel);
    }

    public void Zoom(float wheelDelta)
    {
        Distance = Math.Clamp(Distance * MathF.Pow(0.88f, wheelDelta), 0.15f, 120f);
    }
}
