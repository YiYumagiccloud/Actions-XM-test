using System.Diagnostics;
using System.Numerics;

namespace DSModelViewer.Core;

public sealed class RenderSettings
{
    public bool ShowGrid = true;
    public bool ShowOriginGizmo = true;
    public bool UseTextures = true;
    public bool Wireframe = false;
    public float Exposure = 1.55f;
    /// <summary>整体光照强度倍率（<see cref="Lighting.MinIntensity"/>..<see cref="Lighting.MaxIntensity"/>），默认 0.5。</summary>
    public float LightIntensity = Lighting.DefaultIntensity;
    /// <summary>光照色温：-1 冷蓝、0 中性、+1 暖黄（见 <see cref="Lighting.WarmthTint"/>）。</summary>
    public float LightWarmth = Lighting.DefaultWarmth;
    /// <summary>光照方向角度（0–360°）：绕相机上方向旋转三点布光，0° 为默认。</summary>
    public float LightAngle = Lighting.DefaultAngle;
    /// <summary>光照聚焦（0 = 散光 / 原三点光，1 = 强聚光）。</summary>
    public float LightFocus = Lighting.DefaultFocus;
    /// <summary>材质分解视图：沿斜线分条带显示 法线 / 反照率 / 反射率 / 光泽 / 拓扑 / 原始渲染。</summary>
    public bool Breakdown = false;
    /// <summary>分解视图下的全屏通道：-1 为斜切分条带；0..4 为 法线 / 反照率 / 反射率 / 光泽 / 拓扑。</summary>
    public int BreakdownFocus = -1;
}

public sealed class RenderOutput
{
    public int Width;
    public int Height;
    public byte[] Bgra = Array.Empty<byte>();
    public double Milliseconds;
    public int Triangles;
    public string Renderer = "CPU 软件光栅化";
}

/// <summary>基于 CPU 瓦片并行的软件光栅化器（PBR 近似光照 + 法线贴图 + 贴图 mip 采样）。</summary>
public sealed class SceneRenderer
{
    private const int TileSize = 64;
    private const float NearPlane = 0.03f;

    private struct ViewVert
    {
        public Vector3 V;      // 视图空间：x 右，y 上，z = -深度
        public Vector3 W;      // 世界坐标
        public Vector3 N;      // 世界法线
        public Vector4 T;      // 世界切线（w 为副切线方向）
        public Vector2 UV;
    }

    private struct ScreenVert
    {
        public float X, Y;
        public float InvW;
        public float Z;
        public Vector3 W;
        public Vector3 N;
        public Vector4 T;
        public Vector2 UV;
    }

    private struct ProjectedTri
    {
        public ScreenVert A, B, C;
        public MaterialData Mat;
        public bool FlipNormal;
        public bool HasTangent;
        public int Lod0, Lod1, Lod2;
    }

    private struct Edge
    {
        public ScreenVert A, B;
    }

    private sealed class TileBuf
    {
        public readonly byte[] Color = new byte[TileSize * TileSize * 4];
        public readonly float[] Depth = new float[TileSize * TileSize];
    }

    private sealed class ShadeContext
    {
        public Vector3 CamPos;
        public Vector3 KeyDir, FillDir, RimDir;
        public Vector3 KeyCol, FillCol, RimCol;
        public Vector3 EnvKey, EnvFill, EnvRim;
        public Vector3 KeyPos;
        public float Focus;
        public Vector3 SkyAmb, GroundAmb;
        /// <summary>光照乘子（色温 × 强度），同时作用于三盏灯、环境漫反射与棚拍环境反射。</summary>
        public Vector3 LightMul;
        public float Exposure;
        public bool UseTextures;
        public bool Breakdown;
        public int BreakdownFocus;

        /// <summary>该像素所属的条带（全屏通道时固定为 BreakdownFocus）。</summary>
        public int BandAtPixel(int px, int py, int width, int height)
            => BreakdownFocus >= 0 && BreakdownFocus < BreakdownLayout.MaterialBandCount
                ? BreakdownFocus
                : BreakdownLayout.BandAt((px + 0.5f) / width, (py + 0.5f) / height);
    }

    // 预计算 sRGB -> 线性 查找表
    private static readonly float[] SrgbToLinearLut = BuildSrgbLut();

    private ProjectedTri[] _tris = new ProjectedTri[4096];
    private int _triCount;
    private ViewVert[] _viewVerts = new ViewVert[2048];
    private List<int>[]? _tileLists;
    private int _tilesX, _tilesY;
    private List<Edge> _edges = new();
    private float[] _gDepth = Array.Empty<float>();
    private byte[] _bg = Array.Empty<byte>();
    private int _width, _height;

    private static float[] BuildSrgbLut()
    {
        var lut = new float[256];
        for (int i = 0; i < 256; i++)
            lut[i] = MathF.Pow(i / 255f, 2.2f);
        return lut;
    }

    public RenderOutput Render(SceneData scene, OrbitCamera camera, int width, int height, RenderSettings settings,
        CancellationToken ct = default)
    {
        var sw = Stopwatch.StartNew();
        width = Math.Max(1, width);
        height = Math.Max(1, height);
        _width = width;
        _height = height;

        if (_gDepth.Length < width * height)
            _gDepth = new float[width * height];
        var output = new RenderOutput { Width = width, Height = height };
        if (output.Bgra.Length != width * height * 4)
            output.Bgra = new byte[width * height * 4];
        byte[] bgra = output.Bgra;

        // 背景渐变（行缓存）
        if (_bg.Length != height * 3)
        {
            _bg = new byte[height * 3];
            for (int y = 0; y < height; y++)
            {
                float t = height <= 1 ? 0 : y / (float)(height - 1);
                float s = t * t * (3 - 2 * t);
                _bg[y * 3 + 0] = (byte)(67 - 25 * s);   // B
                _bg[y * 3 + 1] = (byte)(62 - 23 * s);   // G
                _bg[y * 3 + 2] = (byte)(59 - 22 * s);   // R
            }
        }
        for (int y = 0; y < height; y++)
        {
            byte bb = _bg[y * 3], bg = _bg[y * 3 + 1], br = _bg[y * 3 + 2];
            int row = y * width * 4;
            for (int x = 0; x < width; x++)
            {
                int i = row + x * 4;
                bgra[i] = bb;
                bgra[i + 1] = bg;
                bgra[i + 2] = br;
                bgra[i + 3] = 255;
            }
        }
        Array.Fill(_gDepth, float.PositiveInfinity, 0, width * height);

        camera.GetBasis(out Vector3 camPos, out Vector3 camRight, out Vector3 camUp, out Vector3 camForward);
        Vector3 toCam = -camForward;
        float tanHalf = MathF.Tan(camera.FovYDeg * 0.5f * MathF.PI / 180f);
        float aspect = width / (float)height;

        var ctx = BuildShadeContext(camPos, camRight, camUp, toCam, camera.Target, camera.Distance, settings);

        // 瓦片列表
        int tilesX = (width + TileSize - 1) / TileSize;
        int tilesY = (height + TileSize - 1) / TileSize;
        if (_tilesX != tilesX || _tilesY != tilesY || _tileLists == null)
        {
            _tilesX = tilesX;
            _tilesY = tilesY;
            _tileLists = new List<int>[tilesX * tilesY];
            for (int i = 0; i < _tileLists.Length; i++)
                _tileLists[i] = new List<int>(128);
        }
        else
        {
            foreach (var l in _tileLists) l.Clear();
        }

        _triCount = 0;
        _edges.Clear();

        // 1) 顶点变换、剔除、裁剪、投影、按瓦片分桶
        foreach (var part in scene.Parts)
        {
            if (!part.Visible) continue;
            foreach (var mesh in part.Meshes)
            {
                ct.ThrowIfCancellationRequested();
                ProjectMesh(mesh, camPos, camRight, camUp, camForward, tanHalf, aspect,
                    camPos, width, height, settings);
            }
        }

        // 2) 并行光栅化各瓦片
        var pOptions = new ParallelOptions { CancellationToken = ct };
        Parallel.For(0, tilesX * tilesY, pOptions,
            () => new TileBuf(),
            (tileIndex, _, buf) =>
            {
                RasterTile(tileIndex, buf, bgra, ctx, settings);
                return buf;
            },
            _ => { });

        // 3) 网格地面与原点坐标轴（分解视图下不显示，保持条带画面干净）
        if (!settings.Breakdown)
        {
            if (settings.ShowGrid)
                DrawGrid(bgra, camera, camPos, camRight, camUp, camForward, tanHalf, aspect, width, height, settings);
            else if (settings.ShowOriginGizmo)
                DrawOriginGizmo(bgra, camPos, camRight, camUp, camForward, tanHalf, aspect, width, height);
        }

        // 4) 线框边线（深度填充后绘制，实现消隐）
        if (settings.Breakdown)
        {
            // 分解视图：只在「拓扑」条带（或全屏拓扑通道）内绘制深色细线框
            foreach (var e in _edges)
                DrawScreenLine(bgra, _gDepth, width, height, e.A, e.B, 20, 22, 26, 0.92f, 1.0f, 0.006f, true, topoOnly: true, topoFocus: ctx.BreakdownFocus);
        }
        else if (settings.Wireframe)
        {
            foreach (var e in _edges)
                DrawScreenLine(bgra, _gDepth, width, height, e.A, e.B, 150, 235, 175, 0.92f, 1.0f, 0.006f, true);
        }

        sw.Stop();
        output.Milliseconds = sw.Elapsed.TotalMilliseconds;
        output.Triangles = _triCount;
        return output;
    }

    private static ShadeContext BuildShadeContext(Vector3 camPos, Vector3 right, Vector3 up, Vector3 toCam,
        Vector3 target, float camDistance, RenderSettings settings)
    {
        Lighting.ComputeLightDirs(right, up, toCam, settings.LightAngle, out Vector3 key, out Vector3 fill, out Vector3 rim);
        Vector3 mul = Lighting.Multiplier(settings);
        float focus = Math.Clamp(settings.LightFocus, 0f, 1f);
        Vector3 keyPos = target + key * Lighting.KeyLightDistance(camDistance);
        return new ShadeContext
        {
            CamPos = camPos,
            KeyDir = key,
            FillDir = fill,
            RimDir = rim,
            KeyPos = keyPos,
            Focus = focus,
            KeyCol = new Vector3(4.75f, 4.50f, 4.15f) * mul * Lighting.FocusBoost(focus),
            FillCol = new Vector3(1.30f, 1.50f, 1.85f) * mul,
            RimCol = new Vector3(2.60f, 3.00f, 3.55f) * mul,
            EnvKey = key,
            EnvFill = fill,
            EnvRim = rim,
            SkyAmb = new Vector3(0.25f, 0.28f, 0.34f) * mul,
            GroundAmb = new Vector3(0.080f, 0.075f, 0.070f) * mul,
            LightMul = mul,
            Exposure = settings.Exposure,
            UseTextures = settings.UseTextures,
            Breakdown = settings.Breakdown,
            BreakdownFocus = settings.BreakdownFocus,
        };
    }

    private void ProjectMesh(MeshData mesh, Vector3 camPos, Vector3 camRight, Vector3 camUp, Vector3 camForward,
        float tanHalf, float aspect, Vector3 camOrigin, int width, int height, RenderSettings settings)
    {
        var verts = mesh.Vertices;
        var indices = mesh.Indices;
        int vcount = verts.Length;
        if (_viewVerts.Length < vcount)
            _viewVerts = new ViewVert[Math.Max(vcount, _viewVerts.Length * 2)];

        for (int i = 0; i < vcount; i++)
        {
            Vertex v = verts[i];
            Vector3 rel = v.Position - camPos;
            _viewVerts[i] = new ViewVert
            {
                V = new Vector3(Vector3.Dot(rel, camRight), Vector3.Dot(rel, camUp), -Vector3.Dot(rel, camForward)),
                W = v.Position,
                N = v.Normal,
                T = v.Tangent,
                UV = v.UV,
            };
        }

        Span<ViewVert> input = stackalloc ViewVert[3];
        Span<ViewVert> poly = stackalloc ViewVert[8];
        Span<ScreenVert> sv = stackalloc ScreenVert[8];

        for (int t = 0; t + 2 < indices.Length; t += 3)
        {
            int i0 = indices[t], i1 = indices[t + 1], i2 = indices[t + 2];
            if ((uint)i0 >= (uint)vcount || (uint)i1 >= (uint)vcount || (uint)i2 >= (uint)vcount) continue;

            Vector3 p0 = verts[i0].Position, p1 = verts[i1].Position, p2 = verts[i2].Position;
            Vector3 gn = Vector3.Cross(p1 - p0, p2 - p0);
            float facing = Vector3.Dot(gn, camPos - p0);
            if (mesh.CullBackfaces && facing >= 0f) continue;
            bool flipNormal = facing >= 0f;

            float d0 = -_viewVerts[i0].V.Z, d1 = -_viewVerts[i1].V.Z, d2 = -_viewVerts[i2].V.Z;
            if (d0 < NearPlane && d1 < NearPlane && d2 < NearPlane) continue;

            input[0] = _viewVerts[i0];
            input[1] = _viewVerts[i1];
            input[2] = _viewVerts[i2];

            int pn;
            if (d0 >= NearPlane && d1 >= NearPlane && d2 >= NearPlane)
            {
                poly[0] = input[0];
                poly[1] = input[1];
                poly[2] = input[2];
                pn = 3;
            }
            else
            {
                pn = ClipNear(input, poly);
                if (pn < 3) continue;
            }

            for (int k = 0; k < pn; k++)
                sv[k] = ProjectVert(poly[k], tanHalf, aspect, width, height);

            for (int k = 1; k + 1 < pn; k++)
                EmitTriangle(sv[0], sv[k], sv[k + 1], mesh.Material, flipNormal, width, height, settings);
        }
    }

    private static int ClipNear(ReadOnlySpan<ViewVert> input, Span<ViewVert> output)
    {
        int n = 0;
        for (int i = 0; i < 3; i++)
        {
            ViewVert cur = input[i];
            ViewVert nxt = input[(i + 1) % 3];
            float dc = -cur.V.Z, dn = -nxt.V.Z;
            bool cin = dc >= NearPlane, nin = dn >= NearPlane;
            if (cin) output[n++] = cur;
            if (cin != nin)
            {
                float t = (NearPlane - dc) / (dn - dc);
                output[n++] = LerpView(cur, nxt, t);
            }
        }
        return n;
    }

    private static ViewVert LerpView(in ViewVert a, in ViewVert b, float t)
    {
        return new ViewVert
        {
            V = Vector3.Lerp(a.V, b.V, t),
            W = Vector3.Lerp(a.W, b.W, t),
            N = Vector3.Lerp(a.N, b.N, t),
            T = Vector4.Lerp(a.T, b.T, t),
            UV = Vector2.Lerp(a.UV, b.UV, t),
        };
    }

    private static ScreenVert ProjectVert(in ViewVert v, float tanHalf, float aspect, int width, int height)
    {
        float depth = MathF.Max(NearPlane * 0.5f, -v.V.Z);
        float invW = 1f / depth;
        float ndcX = v.V.X * invW / (tanHalf * aspect);
        float ndcY = v.V.Y * invW / tanHalf;
        return new ScreenVert
        {
            X = (ndcX * 0.5f + 0.5f) * width,
            Y = (1f - (ndcY * 0.5f + 0.5f)) * height,
            InvW = invW,
            Z = depth,
            W = v.W,
            N = v.N,
            T = v.T,
            UV = v.UV,
        };
    }

    private void EmitTriangle(in ScreenVert a, in ScreenVert b, in ScreenVert c, MaterialData mat, bool flipNormal,
        int width, int height, RenderSettings settings)
    {
        if (float.IsNaN(a.X + b.X + c.X + a.Y + b.Y + c.Y)) return;
        float minX = MathF.Min(a.X, MathF.Min(b.X, c.X));
        float maxX = MathF.Max(a.X, MathF.Max(b.X, c.X));
        float minY = MathF.Min(a.Y, MathF.Min(b.Y, c.Y));
        float maxY = MathF.Max(a.Y, MathF.Max(b.Y, c.Y));
        if (maxX < 0 || maxY < 0 || minX >= width || minY >= height) return;
        // 退化或完全在相机背后的巨大三角形直接丢弃
        if (maxX - minX > width * 6f || maxY - minY > height * 6f) return;

        if (_triCount >= _tris.Length)
            Array.Resize(ref _tris, _tris.Length * 2);

        var tri = new ProjectedTri
        {
            A = a, B = b, C = c,
            Mat = mat,
            FlipNormal = flipNormal,
            HasTangent = new Vector3(a.T.X, a.T.Y, a.T.Z).LengthSquared() > 1e-8f,
            Lod0 = ComputeLod(mat.Albedo, a, b, c),
            Lod1 = ComputeLod(mat.Metallic, a, b, c),
            Lod2 = ComputeLod(mat.Normal, a, b, c),
        };
        int triIndex = _triCount;
        _tris[_triCount++] = tri;

        if (settings.Wireframe || settings.Breakdown)
        {
            _edges.Add(new Edge { A = a, B = b });
            _edges.Add(new Edge { A = b, B = c });
            _edges.Add(new Edge { A = c, B = a });
        }

        int px0 = Math.Max(0, (int)MathF.Floor(minX));
        int px1 = Math.Min(width - 1, (int)MathF.Ceiling(maxX));
        int py0 = Math.Max(0, (int)MathF.Floor(minY));
        int py1 = Math.Min(height - 1, (int)MathF.Ceiling(maxY));
        if (px1 < px0 || py1 < py0) return;

        int tx0 = px0 / TileSize, tx1 = px1 / TileSize;
        int ty0 = py0 / TileSize, ty1 = py1 / TileSize;
        var lists = _tileLists!;
        for (int ty = ty0; ty <= ty1; ty++)
        {
            int row = ty * _tilesX;
            for (int tx = tx0; tx <= tx1; tx++)
                lists[row + tx].Add(triIndex);
        }
    }

    private static int ComputeLod(TextureData? tex, in ScreenVert a, in ScreenVert b, in ScreenVert c)
    {
        if (tex == null || tex.MipCount <= 1) return 0;
        float dx1 = b.X - a.X, dy1 = b.Y - a.Y;
        float dx2 = c.X - a.X, dy2 = c.Y - a.Y;
        float det = dx1 * dy2 - dx2 * dy1;
        if (MathF.Abs(det) < 1e-5f) return 0;
        float invDet = 1f / det;
        float du1 = b.UV.X - a.UV.X, du2 = c.UV.X - a.UV.X;
        float dv1 = b.UV.Y - a.UV.Y, dv2 = c.UV.Y - a.UV.Y;
        float dudx = (du1 * dy2 - du2 * dy1) * invDet;
        float dvdx = (dv1 * dy2 - dv2 * dy1) * invDet;
        float dudy = (dx1 * du2 - dx2 * du1) * invDet;
        float dvdy = (dx1 * dv2 - dx2 * dv1) * invDet;

        float sx = MathF.Sqrt(dudx * dudx + dvdx * dvdx) * tex.Width;
        float sy = MathF.Sqrt(dudy * dudy + dvdy * dvdy) * tex.Height;
        float texelsPerPixel = MathF.Max(sx, sy);
        if (texelsPerPixel <= 1f) return 0;
        int lod = (int)MathF.Floor(MathF.Log2(texelsPerPixel) + 0.5f);
        return Math.Clamp(lod, 0, tex.MipCount - 1);
    }

    private void RasterTile(int tileIndex, TileBuf buf, byte[] bgra, ShadeContext ctx, RenderSettings settings)
    {
        int tx = tileIndex % _tilesX;
        int ty = tileIndex / _tilesX;
        int tileX = tx * TileSize;
        int tileY = ty * TileSize;
        int tw = Math.Min(TileSize, _width - tileX);
        int th = Math.Min(TileSize, _height - tileY);
        if (tw <= 0 || th <= 0) return;

        var list = _tileLists![tileIndex];
        float[] tileDepth = buf.Depth;
        byte[] tileColor = buf.Color;

        if (list.Count == 0)
        {
            for (int ly = 0; ly < th; ly++)
                Array.Fill(_gDepth, float.PositiveInfinity, (tileY + ly) * _width + tileX, tw);
            return;
        }

        Array.Fill(tileDepth, float.PositiveInfinity);
        for (int ly = 0; ly < th; ly++)
        {
            int y = tileY + ly;
            byte bb = _bg[y * 3], bg = _bg[y * 3 + 1], br = _bg[y * 3 + 2];
            int row = ly * TileSize * 4;
            for (int lx = 0; lx < tw; lx++)
            {
                int i = row + lx * 4;
                tileColor[i] = bb; tileColor[i + 1] = bg; tileColor[i + 2] = br; tileColor[i + 3] = 255;
            }
        }

        for (int li = 0; li < list.Count; li++)
            RasterTriangle(_tris[list[li]], buf, tileX, tileY, tw, th, ctx, settings);

        for (int ly = 0; ly < th; ly++)
        {
            int dstRow = (tileY + ly) * _width + tileX;
            Buffer.BlockCopy(tileColor, ly * TileSize * 4, bgra, dstRow * 4, tw * 4);
            Array.Copy(tileDepth, ly * TileSize, _gDepth, dstRow, tw);
        }
    }

    private void RasterTriangle(in ProjectedTri tri, TileBuf buf, int tileX, int tileY, int tw, int th,
        ShadeContext ctx, RenderSettings settings)
    {
        float minX = MathF.Min(tri.A.X, MathF.Min(tri.B.X, tri.C.X));
        float maxX = MathF.Max(tri.A.X, MathF.Max(tri.B.X, tri.C.X));
        float minY = MathF.Min(tri.A.Y, MathF.Min(tri.B.Y, tri.C.Y));
        float maxY = MathF.Max(tri.A.Y, MathF.Max(tri.B.Y, tri.C.Y));

        int px0 = Math.Max(tileX, (int)MathF.Floor(minX));
        int px1 = Math.Min(tileX + tw - 1, (int)MathF.Ceiling(maxX));
        int py0 = Math.Max(tileY, (int)MathF.Floor(minY));
        int py1 = Math.Min(tileY + th - 1, (int)MathF.Ceiling(maxY));
        if (px1 < px0 || py1 < py0) return;

        ref readonly ScreenVert a = ref tri.A;
        ref readonly ScreenVert b = ref tri.B;
        ref readonly ScreenVert c = ref tri.C;

        float area = (b.X - a.X) * (c.Y - a.Y) - (c.X - a.X) * (b.Y - a.Y);
        if (MathF.Abs(area) < 1e-6f) return;
        float invArea = 1f / area;

        byte[] tileColor = buf.Color;
        float[] tileDepth = buf.Depth;
        var mat = tri.Mat;
        bool wire = settings.Wireframe && !ctx.Breakdown;

        for (int py = py0; py <= py1; py++)
        {
            float y = py + 0.5f;
            int ly = py - tileY;
            for (int px = px0; px <= px1; px++)
            {
                float x = px + 0.5f;
                float w0 = ((b.Y - c.Y) * (x - c.X) + (c.X - b.X) * (y - c.Y)) * invArea;
                float w1 = ((c.Y - a.Y) * (x - c.X) + (a.X - c.X) * (y - c.Y)) * invArea;
                float w2 = 1f - w0 - w1;
                if (w0 < -1e-5f || w1 < -1e-5f || w2 < -1e-5f) continue;

                float invW = w0 * a.InvW + w1 * b.InvW + w2 * c.InvW;
                if (invW <= 0f) continue;
                float z = 1f / invW;

                int lx = px - tileX;
                int di = ly * TileSize + lx;
                if (z >= tileDepth[di]) continue;

                if (wire)
                {
                    tileDepth[di] = z;
                    int ci = di * 4;
                    tileColor[ci] = 24; tileColor[ci + 1] = 28; tileColor[ci + 2] = 32; tileColor[ci + 3] = 255;
                    continue;
                }

                // 透视校正权重
                float c0 = w0 * a.InvW;
                float c1 = w1 * b.InvW;
                float c2 = w2 * c.InvW;
                float invSum = 1f / (c0 + c1 + c2);
                c0 *= invSum;
                c1 *= invSum;
                c2 *= invSum;

                Vector3 P = c0 * a.W + c1 * b.W + c2 * c.W;
                Vector3 N = c0 * a.N + c1 * b.N + c2 * c.N;
                Vector4 T = c0 * a.T + c1 * b.T + c2 * c.T;
                Vector2 uv = c0 * a.UV + c1 * b.UV + c2 * c.UV;

                byte ob, og, or;
                if (ctx.Breakdown && ctx.BandAtPixel(px, py, _width, _height) != BreakdownLayout.FinalBand)
                {
                    if (!ShadeBreakdownPixel(ctx, tri, mat, N, T, uv, px, py, _width, _height, out ob, out og, out or))
                        continue;
                }
                else if (!ShadePixel(ctx, tri, mat, P, N, T, uv, out ob, out og, out or))
                {
                    continue;
                }

                tileDepth[di] = z;
                int o = di * 4;
                tileColor[o] = ob;
                tileColor[o + 1] = og;
                tileColor[o + 2] = or;
                tileColor[o + 3] = 255;
            }
        }
    }

    /// <summary>
    /// 材质分解视图的单像素着色：按像素位置决定所属条带（法线 / 反照率 / 反射率 / 光泽 / 拓扑），
    /// 直接输出无光照的通道色值（与 GPU 着色器保持一致）。
    /// </summary>
    private static bool ShadeBreakdownPixel(in ShadeContext ctx, in ProjectedTri tri, MaterialData mat,
        Vector3 normalIn, Vector4 tangentIn, Vector2 uv, int px, int py, int width, int height,
        out byte ob, out byte og, out byte or)
    {
        ob = og = or = 0;
        int band = ctx.BandAtPixel(px, py, width, height);

        Vector3 N = normalIn;
        float nlen = N.Length();
        if (nlen < 1e-8f) return false;
        N /= nlen;
        if (tri.FlipNormal) N = -N;
        _ = tangentIn;

        // 反照率（先采样，保证与正常视图一样按 alpha 镂空）
        Vector3 albedo;
        if (ctx.UseTextures && mat.Albedo != null)
        {
            mat.Albedo.Sample(tri.Lod0, uv.X, uv.Y, out float ar, out float ag, out float ab, out float aa);
            if (aa < 0.04f) return false;
            albedo = new Vector3(SrgbToLinear(ar), SrgbToLinear(ag), SrgbToLinear(ab));
        }
        else
        {
            albedo = mat.BaseColor;
        }

        if (band == 0)
        {
            if (ctx.UseTextures && mat.Normal != null)
            {
                // 法线贴图：R/G 是切线空间 X/Y，B 是光泽度而非 Z，因此用 RG 重建 Z 再显示
                mat.Normal.Sample(tri.Lod2, uv.X, uv.Y, out float nr, out float ng, out _, out _);
                float nx = nr * 2f - 1f;
                float ny = ng * 2f - 1f;
                float nz2 = 1f - nx * nx - ny * ny;
                float nz = nz2 > 0f ? MathF.Sqrt(nz2) : 0f;
                float nbNorm = nz * 0.5f + 0.5f;
                ob = (byte)(Math.Clamp(nbNorm, 0f, 1f) * 255f + 0.5f);
                og = (byte)(Math.Clamp(ng, 0f, 1f) * 255f + 0.5f);
                or = (byte)(Math.Clamp(nr, 0f, 1f) * 255f + 0.5f);
            }
            else
            {
                Vector3 nc = N * 0.5f + new Vector3(0.5f);
                ob = (byte)(Math.Clamp(nc.Z, 0f, 1f) * 255f + 0.5f);
                og = (byte)(Math.Clamp(nc.Y, 0f, 1f) * 255f + 0.5f);
                or = (byte)(Math.Clamp(nc.X, 0f, 1f) * 255f + 0.5f);
            }
            return true;
        }

        if (band == 1)
        {
            ob = ToSrgbByte(albedo.Z);
            og = ToSrgbByte(albedo.Y);
            or = ToSrgbByte(albedo.X);
            return true;
        }

        if (band == 2)
        {
            float metallic = mat.MetallicFactor;
            if (ctx.UseTextures && mat.Metallic != null && mat.MetallicFactor > 0.001f)
            {
                metallic *= SampleMetal(mat.Metallic, tri.Lod1, uv.X, uv.Y);
            }
            byte m = (byte)(Math.Clamp(metallic, 0f, 1f) * 255f + 0.5f);
            ob = og = or = m;
            return true;
        }

        if (band == 3)
        {
            // 光泽度：存在法线贴图时取 _n.B（DS3 把 gloss = 1 - 粗糙度 打包在法线贴图蓝通道）
            float gloss = 1f - Math.Clamp(mat.Roughness, 0.06f, 1f);
            if (ctx.UseTextures && mat.Normal != null)
            {
                mat.Normal.Sample(tri.Lod2, uv.X, uv.Y, out _, out _, out float nb, out _);
                gloss = nb;
            }
            byte g = (byte)(Math.Clamp(gloss, 0f, 1f) * 255f + 0.5f);
            ob = og = or = g;
            return true;
        }

        // 拓扑通道：灰色实体表面（柔和半兰伯特明暗，和 GPU 着色器一致），深色边线由随后绘制的线框叠加
        Vector3 formLight = Vector3.Normalize(new Vector3(0.25f, 0.80f, -0.45f));
        float sh = 0.5f + 0.5f * Vector3.Dot(N, formLight);
        float grey = 0.37f + 0.35f * Math.Clamp(sh, 0f, 1f);
        byte gb = (byte)(grey * 255f + 0.5f);
        ob = (byte)((grey - 0.02f) * 255f + 0.5f);
        og = gb;
        or = (byte)(Math.Min(1f, grey + 0.01f) * 255f + 0.5f);
        return true;
    }

    private static bool ShadePixel(in ShadeContext ctx, in ProjectedTri tri, MaterialData mat,
        Vector3 P, Vector3 normalIn, Vector4 tangentIn, Vector2 uv, out byte ob, out byte og, out byte or)
    {
        ob = og = or = 0;
        Vector3 N = normalIn;
        float nlen = N.Length();
        if (nlen < 1e-8f) return false;
        N /= nlen;
        if (tri.FlipNormal) N = -N;

        // 光泽度回退值：法线贴图不可用时的材质近似
        float gloss = 1f - Math.Clamp(mat.Roughness, 0.06f, 1f);
        if (ctx.UseTextures && mat.Normal != null)
        {
            mat.Normal.Sample(tri.Lod2, uv.X, uv.Y, out float nr, out float ng, out float nb, out _);
            // DS3：法线贴图蓝通道存放光泽度（1 - 粗糙度），不是法线 Z
            gloss = nb;
            if (tri.HasTangent)
            {
                Vector3 t = new(tangentIn.X, tangentIn.Y, tangentIn.Z);
                t -= N * Vector3.Dot(N, t);
                if (t.LengthSquared() > 1e-8f)
                {
                    t = Vector3.Normalize(t);
                    float handed = tangentIn.W < 0 ? -1f : 1f;
                    Vector3 b = Vector3.Cross(N, t) * handed;
                    float nx = nr * 2f - 1f;
                    float ny = ng * 2f - 1f;
                    float nz2 = 1f - nx * nx - ny * ny;
                    float nz = nz2 > 0f ? MathF.Sqrt(nz2) : 0f;
                    N = t * nx + b * ny + N * nz;
                    float l = N.Length();
                    if (l > 1e-6f) N /= l; else N = normalIn;
                }
            }
        }

        Vector3 albedo;
        if (ctx.UseTextures && mat.Albedo != null)
        {
            mat.Albedo.Sample(tri.Lod0, uv.X, uv.Y, out float ar, out float ag, out float ab, out float aa);
            if (aa < 0.04f) return false;
            albedo = new Vector3(SrgbToLinear(ar), SrgbToLinear(ag), SrgbToLinear(ab));
        }
        else
        {
            albedo = mat.BaseColor;
        }

        float metallic = mat.MetallicFactor;
        if (ctx.UseTextures && mat.Metallic != null && mat.MetallicFactor > 0.001f)
        {
            metallic *= SampleMetal(mat.Metallic, tri.Lod1, uv.X, uv.Y);
        }
        metallic = Math.Clamp(metallic, 0f, 1f);
        if (metallic > 0.5f)
            albedo = Vector3.Min(albedo * 1.18f + new Vector3(0.015f), Vector3.One);
        float rough = Math.Clamp(1f - gloss, 0.06f, 1f);

        Vector3 V = ctx.CamPos - P;
        float vlen = V.Length();
        if (vlen < 1e-8f) return false;
        V /= vlen;

        float ndv = MathF.Max(Vector3.Dot(N, V), 0.001f);
        Vector3 f0 = Vector3.Lerp(new Vector3(0.04f, 0.04f, 0.04f), albedo, metallic);
        Vector3 diffuseAlbedo = albedo * (1f - metallic);

        Vector3 color = Vector3.Zero;

        // 直接光照（三点式棚拍光；聚光开启时主光改为朝模型中心照射的聚光灯）
        Vector3 keyL = ctx.KeyDir;
        float keyAtten = 1f;
        if (ctx.Focus > 0.001f)
        {
            Vector3 toLight = ctx.KeyPos - P;
            float tlen = toLight.Length();
            if (tlen > 1e-6f) keyL = toLight / tlen;
            keyAtten = Lighting.FocusAttenuation(P, ctx.KeyPos, ctx.KeyDir, ctx.Focus);
        }
        AddLight(N, V, ndv, f0, diffuseAlbedo, metallic, rough, keyL, ctx.KeyCol * keyAtten, ref color);
        AddLight(N, V, ndv, f0, diffuseAlbedo, metallic, rough, ctx.FillDir, ctx.FillCol, ref color);
        AddLight(N, V, ndv, f0, diffuseAlbedo, metallic, rough, ctx.RimDir, ctx.RimCol, ref color);

        // 环境漫反射
        Vector3 amb = diffuseAlbedo * Vector3.Lerp(ctx.GroundAmb, ctx.SkyAmb, N.Y * 0.5f + 0.5f);
        color += amb;

        // 环境镜面反射（程序化棚拍环境）
        Vector3 R = Vector3.Reflect(-V, N);
        Vector3 env = StudioEnv(R, rough, ctx) * ctx.LightMul;
        Vector3 fEnv = f0 + (Vector3.Max(new Vector3(1f - rough), f0) - f0) * MathF.Pow(1f - ndv, 5f);
        color += env * fEnv * (1.05f + 0.55f * (1f - rough));

        if (mat.IsCrystal)
        {
            float fres = MathF.Pow(1f - ndv, 3f);
            color += new Vector3(0.05f, 0.12f, 0.24f) * (0.10f + fres * 1.1f);
        }

        // 色调映射 + gamma
        color *= ctx.Exposure;
        color = AcesToneMap(color);
        ob = ToSrgbByte(color.Z);
        og = ToSrgbByte(color.Y);
        or = ToSrgbByte(color.X);
        return true;
    }

    /// <summary>按检测出的通道读取金属度贴图（兼容 BC4 的 R 与 RGB 灰度图 / 其他通道填充）。</summary>
    private static float SampleMetal(TextureData tex, int lod, float u, float v)
    {
        tex.Sample(lod, u, v, out float r, out float g, out float b, out float a);
        return tex.GetMetalChannel() switch
        {
            1 => g,
            2 => b,
            3 => a,
            _ => r,
        };
    }

    private static void AddLight(Vector3 N, Vector3 V, float ndv, Vector3 f0, Vector3 diffuseAlbedo, float metallic,
        float rough, Vector3 L, Vector3 lightCol, ref Vector3 color)
    {
        float ndl = Vector3.Dot(N, L);
        if (ndl <= 0f) return;

        Vector3 H = L + V;
        float hlen = H.Length();
        if (hlen < 1e-8f) return;
        H /= hlen;
        float ndh = MathF.Max(Vector3.Dot(N, H), 0f);
        float vdh = MathF.Max(Vector3.Dot(V, H), 0f);

        float a = rough * rough;
        float a2 = a * a;
        float d = ndh * ndh * (a2 - 1f) + 1f;
        float D = a2 / (MathF.PI * d * d + 1e-6f);

        float k = (rough + 1f) * (rough + 1f) / 8f;
        float G = (ndv / (ndv * (1f - k) + k)) * (ndl / (ndl * (1f - k) + k));

        float fres = MathF.Pow(1f - vdh, 5f);
        Vector3 F = f0 + (Vector3.One - f0) * fres;

        Vector3 diff = (Vector3.One - F) * diffuseAlbedo * (ndl / MathF.PI);
        Vector3 spec = F * (D * G / (4f * ndv * ndl + 1e-4f) * ndl);

        color += (diff + spec) * lightCol;
    }

    private static Vector3 StudioEnv(Vector3 r, float rough, in ShadeContext ctx)
    {
        Vector3 zenith = new(0.58f, 0.65f, 0.75f);
        Vector3 horizon = new(0.36f, 0.38f, 0.42f);
        Vector3 ground = new(0.09f, 0.09f, 0.095f);
        Vector3 c = r.Y >= 0f
            ? Vector3.Lerp(horizon, zenith, MathF.Pow(r.Y, 0.55f))
            : Vector3.Lerp(horizon * 0.5f, ground, MathF.Pow(-r.Y, 0.5f));

        float sharp = 1f - rough;
        float kd = MathF.Max(0f, Vector3.Dot(r, ctx.EnvKey));
        c += new Vector3(1.0f, 0.95f, 0.86f) * (MathF.Pow(kd, 6f + 70f * sharp) * (0.35f + 1.15f * sharp));

        float fd = MathF.Max(0f, Vector3.Dot(r, ctx.EnvFill));
        c += new Vector3(0.55f, 0.72f, 1.0f) * (MathF.Pow(fd, 8f + 40f * sharp) * 0.38f);

        float rd = MathF.Max(0f, Vector3.Dot(r, ctx.EnvRim));
        c += new Vector3(0.82f, 0.90f, 1.0f) * (MathF.Pow(rd, 6f + 40f * sharp) * 0.45f);
        return c;
    }

    private static Vector3 AcesToneMap(Vector3 x)
    {
        return new Vector3(AcesChannel(x.X), AcesChannel(x.Y), AcesChannel(x.Z));
    }

    private static float AcesChannel(float v)
    {
        if (v < 0f) v = 0f;
        return Math.Clamp((v * (2.51f * v + 0.03f)) / (v * (2.43f * v + 0.59f) + 0.14f), 0f, 1f);
    }

    private static float SrgbToLinear(float c)
    {
        int i = (int)(c * 255f + 0.5f);
        if (i < 0) i = 0; else if (i > 255) i = 255;
        return SrgbToLinearLut[i];
    }

    private static byte ToSrgbByte(float linear)
    {
        float c = Math.Clamp(linear, 0f, 1f);
        return (byte)(MathF.Pow(c, 1f / 2.2f) * 255f + 0.5f);
    }

    // ================= 网格与线条渲染 =================

    private void DrawGrid(byte[] bgra, OrbitCamera camera, Vector3 camPos, Vector3 right, Vector3 up, Vector3 forward,
        float tanHalf, float aspect, int W, int H, RenderSettings settings)
    {
        const float extent = 8f;
        const float cell = 0.25f;
        int n = (int)(extent / cell);
        for (int i = -n; i <= n; i++)
        {
            if (i == 0) continue;
            float v = i * cell;
            bool major = (i % 4) == 0;
            byte cr = major ? (byte)55 : (byte)22;
            byte cg = major ? (byte)238 : (byte)192;
            byte cb = major ? (byte)98 : (byte)70;
            float alpha = major ? 0.95f : 0.76f;
            float width = major ? 1.5f : 1.0f;
            DrawWorldLine(bgra, camPos, right, up, forward, tanHalf, aspect, W, H, camera.Target,
                new Vector3(v, 0, -extent), new Vector3(v, 0, extent), cr, cg, cb, alpha, width, 0.006f, 0.13f);
            DrawWorldLine(bgra, camPos, right, up, forward, tanHalf, aspect, W, H, camera.Target,
                new Vector3(-extent, 0, v), new Vector3(extent, 0, v), cr, cg, cb, alpha, width, 0.006f, 0.13f);
        }

        // 两条黄色主轴
        DrawWorldLine(bgra, camPos, right, up, forward, tanHalf, aspect, W, H, camera.Target,
            new Vector3(0, 0, -extent), new Vector3(0, 0, extent), 246, 232, 24, 1.0f, 2.5f, 0.005f, 0.10f);
        DrawWorldLine(bgra, camPos, right, up, forward, tanHalf, aspect, W, H, camera.Target,
            new Vector3(-extent, 0, 0), new Vector3(extent, 0, 0), 246, 232, 24, 1.0f, 2.5f, 0.005f, 0.10f);

        if (settings.ShowOriginGizmo)
            DrawOriginGizmo(bgra, camPos, right, up, forward, tanHalf, aspect, W, H);
    }

    private void DrawOriginGizmo(byte[] bgra, Vector3 camPos, Vector3 right, Vector3 up, Vector3 forward,
        float tanHalf, float aspect, int W, int H)
    {
        const float len = 0.24f;
        DrawWorldLine(bgra, camPos, right, up, forward, tanHalf, aspect, W, H, camPos,
            new Vector3(0, 0.002f, 0), new Vector3(len, 0.002f, 0), 52, 52, 235, 1.0f, 2.4f, 0.0f, 0f);
        DrawWorldLine(bgra, camPos, right, up, forward, tanHalf, aspect, W, H, camPos,
            new Vector3(0, 0.002f, 0), new Vector3(0, len, 0), 70, 215, 70, 1.0f, 2.4f, 0.0f, 0f);
        DrawWorldLine(bgra, camPos, right, up, forward, tanHalf, aspect, W, H, camPos,
            new Vector3(0, 0.002f, 0), new Vector3(0, 0.002f, len), 235, 120, 50, 1.0f, 2.4f, 0.0f, 0f);
    }

    private void DrawWorldLine(byte[] bgra, Vector3 camPos, Vector3 right, Vector3 up, Vector3 forward,
        float tanHalf, float aspect, int W, int H, Vector3 fadeCenter,
        Vector3 wa, Vector3 wb, byte r, byte g, byte b, float alpha, float width, float depthBias, float fadeStart)
    {
        Vector3 ra = wa - camPos, rb = wb - camPos;
        Vector3 va = new(Vector3.Dot(ra, right), Vector3.Dot(ra, up), -Vector3.Dot(ra, forward));
        Vector3 vb = new(Vector3.Dot(rb, right), Vector3.Dot(rb, up), -Vector3.Dot(rb, forward));
        float da = -va.Z, db = -vb.Z;
        if (da < NearPlane && db < NearPlane) return;
        if (da < NearPlane)
        {
            float t = (NearPlane - da) / (db - da);
            va = Vector3.Lerp(va, vb, t);
        }
        else if (db < NearPlane)
        {
            float t = (NearPlane - db) / (da - db);
            vb = Vector3.Lerp(vb, va, t);
        }

        float depthA = -va.Z, depthB = -vb.Z;
        float invA = 1f / depthA, invB = 1f / depthB;
        float ax = ((va.X * invA) / (tanHalf * aspect) * 0.5f + 0.5f) * W;
        float ay = (1f - ((va.Y * invA) / tanHalf * 0.5f + 0.5f)) * H;
        float bx = ((vb.X * invB) / (tanHalf * aspect) * 0.5f + 0.5f) * W;
        float by = (1f - ((vb.Y * invB) / tanHalf * 0.5f + 0.5f)) * H;

        // 依据与目标点的距离做淡出
        if (fadeStart > 0f)
        {
            Vector3 mid = (wa + wb) * 0.5f;
            float dist = Vector3.Distance(mid, fadeCenter);
            alpha *= Math.Clamp(1.18f - dist * 0.085f, 0.10f, 1f);
        }
        if (alpha <= 0.01f) return;

        var sa = new ScreenVert { X = ax, Y = ay, InvW = invA, Z = depthA };
        var sb = new ScreenVert { X = bx, Y = by, InvW = invB, Z = depthB };
        DrawScreenLine(bgra, _gDepth, W, H, sa, sb, r, g, b, alpha, width, depthBias, true);
    }

    private static void DrawScreenLine(byte[] bgra, float[] depthBuf, int W, int H, in ScreenVert a, in ScreenVert b,
        byte r, byte g, byte bl, float alpha, float width, float depthBias, bool depthTest, bool topoOnly = false, int topoFocus = -1)
    {
        float dx = b.X - a.X, dy = b.Y - a.Y;
        float len = MathF.Sqrt(dx * dx + dy * dy);
        if (len < 0.01f) return;
        if (float.IsNaN(len)) return;

        float stepsF = MathF.Max(MathF.Abs(dx), MathF.Abs(dy));
        int steps = Math.Max(1, (int)MathF.Ceiling(stepsF));
        float nx = -dy / len, ny = dx / len;
        int ink = width <= 1.25f ? 1 : Math.Max(1, (int)MathF.Round(width));
        int kStart = -(ink / 2);
        int kEnd = kStart + ink - 1;

        for (int i = 0; i <= steps; i++)
        {
            float t = i / (float)steps;
            float x = a.X + dx * t;
            float y = a.Y + dy * t;
            float invW = a.InvW + (b.InvW - a.InvW) * t;
            float z = 1f / invW;

            for (int k = kStart; k <= kEnd; k++)
            {
                int px = (int)MathF.Round(x + nx * k - 0.5f);
                int py = (int)MathF.Round(y + ny * k - 0.5f);
                if (px < 0 || py < 0 || px >= W || py >= H) continue;
                if (topoOnly && BreakdownLayout.BandAt((px + 0.5f) / W, (py + 0.5f) / H, topoFocus) != BreakdownLayout.TopologyBand) continue;
                int di = py * W + px;
                if (depthTest && z - depthBias > depthBuf[di]) continue;
                int ci = di * 4;
                if (alpha >= 0.995f)
                {
                    bgra[ci] = bl; bgra[ci + 1] = g; bgra[ci + 2] = r;
                }
                else
                {
                    float inv = 1f - alpha;
                    bgra[ci] = (byte)(bgra[ci] * inv + bl * alpha);
                    bgra[ci + 1] = (byte)(bgra[ci + 1] * inv + g * alpha);
                    bgra[ci + 2] = (byte)(bgra[ci + 2] * inv + r * alpha);
                }
                bgra[ci + 3] = 255;
            }
        }
    }
}
