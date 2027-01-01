using System.Numerics;

namespace DSModelViewer.Core;

public sealed class MaterialData
{
    public string Name = "";
    public string Mtd = "";
    public TextureData? Albedo;
    public TextureData? Normal;
    public TextureData? Metallic;
    public float MetallicFactor;
    public float Roughness = 0.65f;
    public Vector3 BaseColor = new(0.62f, 0.64f, 0.68f);
    public bool IsCrystal;
}

public struct Vertex
{
    public Vector3 Position;
    public Vector3 Normal;
    public Vector2 UV;
    public Vector4 Tangent;
}

public sealed class MeshData
{
    public string Name = "";
    public MaterialData Material = new();
    public Vertex[] Vertices = Array.Empty<Vertex>();
    public int[] Indices = Array.Empty<int>();
    public bool CullBackfaces = true;

    public int TriangleCount => Indices.Length / 3;
}

public sealed class PartData
{
    public string Name = "";
    public string Role = "";
    public string DisplayName => string.IsNullOrEmpty(Role) ? Name : $"{Name}（{Role}）";
    public string SourcePath = "";
    public bool Visible = true;
    public List<MeshData> Meshes = new();
    public int VertexCount;
    public int TriangleCount;
    public Vector3 BoundsMin;
    public Vector3 BoundsMax;
    public List<string> Warnings = new();
}

public sealed class SceneData
{
    public List<PartData> Parts { get; } = new();

    /// <summary>本次加载中解码出的全部贴图（含未被材质引用的）。</summary>
    public List<TextureData> AllTextures { get; } = new();

    public int TotalTriangles => Parts.Sum(p => p.TriangleCount);
    public int TotalVertices => Parts.Sum(p => p.VertexCount);
    public int VisiblePartCount => Parts.Count(p => p.Visible);

    public int TextureCount
    {
        get
        {
            var set = new HashSet<TextureData>();
            foreach (var p in Parts)
                foreach (var m in p.Meshes)
                {
                    if (m.Material.Albedo != null) set.Add(m.Material.Albedo);
                    if (m.Material.Normal != null) set.Add(m.Material.Normal);
                    if (m.Material.Metallic != null) set.Add(m.Material.Metallic);
                }
            return set.Count;
        }
    }

    public bool TryGetVisibleBounds(out Vector3 min, out Vector3 max)
    {
        min = new Vector3(float.MaxValue);
        max = new Vector3(float.MinValue);
        bool any = false;
        foreach (var part in Parts)
        {
            if (!part.Visible || part.TriangleCount == 0) continue;
            min = Vector3.Min(min, part.BoundsMin);
            max = Vector3.Max(max, part.BoundsMax);
            any = true;
        }
        if (!any)
        {
            min = new Vector3(-0.5f, 0f, -0.5f);
            max = new Vector3(0.5f, 1.8f, 0.5f);
        }
        return any;
    }
}
