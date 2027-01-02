using System.IO.Compression;
using System.Numerics;
using System.Text;
using SoulsFormats;

namespace DSModelViewer.Core;

public sealed class LoadProgress
{
    public string Message = "";
    public double Fraction;
}

public sealed class LoadResult
{
    public SceneData Scene = new();
    public List<string> Warnings = new();
}

/// <summary>模型加载器：DCX / BND4 / BND3 / ZIP / FLVER / TPF 解包与贴图匹配。</summary>
public static class SceneLoader
{
    static SceneLoader()
    {
        try
        {
            Oodle.SearchPaths.Add(AppContext.BaseDirectory);
            string nativeDir = Path.Combine(AppContext.BaseDirectory, "runtimes", "linux-x64", "native");
            if (Directory.Exists(nativeDir))
                Oodle.SearchPaths.Add(nativeDir);
        }
        catch
        {
            // 忽略：Oodle 仅在使用 KRAK 压缩文件时才需要
        }
    }

    public static readonly string[] SupportedExtensions =
    {
        ".dcx", ".flver", ".tpf", ".zip", ".bnd", ".partsbnd", ".chrbnd", ".objbnd"
    };

    private sealed class RawTpf
    {
        public string Name = "";
        public string BaseName = "";
        public string SourcePath = "";
        public TPF Tpf = null!;
        public Dictionary<string, TextureData> Textures = new(StringComparer.OrdinalIgnoreCase);
        public List<string> Warnings = new();
        public int DecodedCount;
    }

    private sealed class RawPart
    {
        public string Name = "";
        public string SourcePath = "";
        public FLVER2 Flver = null!;
        public List<RawTpf> Tpfs = new();
    }

    public static bool IsSupportedFile(string path)
    {
        string lower = path.ToLowerInvariant();
        return SupportedExtensions.Any(lower.EndsWith) || lower.EndsWith(".flver.dcx") || lower.EndsWith(".tpf.dcx");
    }

    public static LoadResult Load(IEnumerable<string> paths, IProgress<LoadProgress>? progress = null, CancellationToken ct = default)
    {
        var result = new LoadResult();
        var rawParts = new List<RawPart>();
        var rawTpfs = new List<RawTpf>();

        var files = new List<string>();
        foreach (string p in paths)
        {
            if (string.IsNullOrWhiteSpace(p)) continue;
            if (Directory.Exists(p))
            {
                try
                {
                    files.AddRange(Directory.EnumerateFiles(p, "*", SearchOption.AllDirectories)
                        .Where(IsSupportedFile)
                        .OrderBy(x => x, StringComparer.OrdinalIgnoreCase)
                        .Take(400));
                }
                catch (Exception ex)
                {
                    result.Warnings.Add($"无法读取文件夹 {p}：{ex.Message}");
                }
            }
            else if (File.Exists(p))
            {
                files.Add(p);
            }
            else
            {
                result.Warnings.Add($"文件不存在：{p}");
            }
        }

        if (files.Count == 0)
            throw new InvalidDataException("没有找到可打开的文件。\n请拖入 .partsbnd.dcx、.chrbnd.dcx、.flver、.tpf 或 .zip 文件。");

        Report(progress, "正在读取文件…", 0.0);

        for (int i = 0; i < files.Count; i++)
        {
            ct.ThrowIfCancellationRequested();
            string path = files[i];
            string fileName = Path.GetFileName(path);
            Report(progress, $"正在解析 {fileName}…", 0.05 + 0.35 * i / files.Count);

            try
            {
                byte[] bytes = File.ReadAllBytes(path);
                if (IsZip(bytes))
                {
                    LoadZip(path, bytes, rawParts, rawTpfs, result.Warnings, progress, ct);
                }
                else
                {
                    LoadBytes(path, fileName, bytes, rawParts, rawTpfs, result.Warnings, progress, ct);
                }
            }
            catch (OperationCanceledException)
            {
                throw;
            }
            catch (Exception ex)
            {
                string msg = DescribeLoadError(ex);
                result.Warnings.Add($"{fileName}：{msg}");
            }
        }

        if (rawParts.Count == 0)
        {
            string extra = result.Warnings.Count > 0 ? "\n" + string.Join("\n", result.Warnings.Take(4)) : "";
            throw new InvalidDataException("未能从所选文件中解析出 FLVER 模型。" + extra);
        }

        // 为没有随 BND 附带贴图的独立 FLVER 匹配同名 TPF
        foreach (var rp in rawParts)
        {
            if (rp.Tpfs.Count > 0) continue;
            string flverBase = rp.Name;
            var matches = rawTpfs.Where(t => !string.IsNullOrEmpty(t.BaseName) &&
                                             string.Equals(t.BaseName, flverBase, StringComparison.OrdinalIgnoreCase)).ToList();
            rp.Tpfs.AddRange(matches);

            if (rp.Tpfs.Count == 0 && !string.IsNullOrEmpty(rp.SourcePath) && File.Exists(rp.SourcePath))
            {
                string dir = Path.GetDirectoryName(rp.SourcePath) ?? "";
                foreach (string cand in new[] { flverBase + ".tpf", flverBase + ".tpf.dcx" })
                {
                    string tp = Path.Combine(dir, cand);
                    if (!File.Exists(tp)) continue;
                    try
                    {
                        byte[] tb = File.ReadAllBytes(tp);
                        if (tb.Length >= 4 && tb[0] == 'D' && tb[1] == 'C' && tb[2] == 'X' && tb[3] == 0)
                            tb = DCX.Decompress(tb);
                        var rt = new RawTpf
                        {
                            Name = Path.GetFileName(tp),
                            BaseName = flverBase,
                            SourcePath = tp,
                            Tpf = TPF.Read(tb),
                        };
                        rawTpfs.Add(rt);
                        rp.Tpfs.Add(rt);
                        break;
                    }
                    catch (Exception ex)
                    {
                        result.Warnings.Add($"读取 {Path.GetFileName(tp)} 失败：{ex.Message}");
                    }
                }
            }
        }

        // 解码贴图
        int totalTextures = rawTpfs.Sum(t => t.Tpf.Textures.Count);
        int done = 0;
        foreach (var rt in rawTpfs)
        {
            ct.ThrowIfCancellationRequested();
            foreach (var tex in rt.Tpf.Textures)
            {
                ct.ThrowIfCancellationRequested();
                Report(progress, $"正在解码贴图 {ShortName(tex.Name)}…", 0.40 + 0.45 * done / Math.Max(1, totalTextures));
                done++;
                try
                {
                    string texKey = ShortName(tex.Name);
                    byte[] raw = tex.Bytes;
                    if (!DdsDecoder.LooksLikeDds(raw))
                    {
                        try { raw = tex.Headerize(); } catch { /* 部分非 PC 平台贴图无法直接转 DDS */ }
                    }
                    if (raw == null || !DdsDecoder.LooksLikeDds(raw))
                    {
                        rt.Warnings.Add($"贴图 {texKey} 不是可识别的 DDS 数据，已跳过");
                        continue;
                    }
                    var decoded = DdsDecoder.TryDecodeDds(raw, texKey, out string? err);
                    if (decoded == null)
                    {
                        rt.Warnings.Add($"贴图 {texKey} 解码失败：{err}");
                        continue;
                    }
                    rt.Textures[texKey] = decoded;
                    rt.DecodedCount++;
                }
                catch (Exception ex)
                {
                    rt.Warnings.Add($"贴图 {ShortName(tex.Name)} 解码失败：{ex.Message}");
                }
            }
        }

        // 构建场景
        int partIndex = 0;
        foreach (var rp in rawParts)
        {
            ct.ThrowIfCancellationRequested();
            Report(progress, $"正在构建 {rp.Name}…", 0.86 + 0.14 * partIndex / Math.Max(1, rawParts.Count));
            partIndex++;
            try
            {
                var part = BuildPart(rp, result.Warnings);
                if (part.Meshes.Count > 0)
                    result.Scene.Parts.Add(part);
                else
                    result.Warnings.Add($"{rp.Name}：没有可渲染的网格");
            }
            catch (Exception ex)
            {
                result.Warnings.Add($"{rp.Name} 构建失败：{ex.Message}");
            }
        }

        if (result.Scene.Parts.Count == 0)
            throw new InvalidDataException("模型文件中没有可显示的网格。");

        // 收集全部已解码贴图，供贴图面板展示
        var seenTex = new HashSet<TextureData>();
        foreach (var rt in rawTpfs)
        {
            foreach (var kv in rt.Textures)
            {
                if (seenTex.Add(kv.Value))
                    result.Scene.AllTextures.Add(kv.Value);
            }
        }

        Report(progress, "加载完成", 1.0);
        return result;
    }

    private static void Report(IProgress<LoadProgress>? progress, string msg, double fraction)
    {
        progress?.Report(new LoadProgress { Message = msg, Fraction = Math.Clamp(fraction, 0, 1) });
    }

    private static bool IsZip(byte[] bytes) => bytes.Length >= 4 && bytes[0] == 'P' && bytes[1] == 'K' && (bytes[2] == 3 || bytes[2] == 5 || bytes[2] == 7);

    private static void LoadZip(string zipPath, byte[] bytes, List<RawPart> parts, List<RawTpf> tpfs,
        List<string> warnings, IProgress<LoadProgress>? progress, CancellationToken ct)
    {
        using var archive = new ZipArchive(new MemoryStream(bytes), ZipArchiveMode.Read, leaveOpen: false);
        foreach (var entry in archive.Entries)
        {
            ct.ThrowIfCancellationRequested();
            if (string.IsNullOrEmpty(entry.Name)) continue;
            string ext = Path.GetExtension(entry.Name).ToLowerInvariant();
            if (ext is not (".dcx" or ".flver" or ".tpf" or ".bnd")) continue;
            try
            {
                using var es = entry.Open();
                using var ms = new MemoryStream();
                es.CopyTo(ms);
                LoadBytes(zipPath + "!" + entry.FullName, entry.Name, ms.ToArray(), parts, tpfs, warnings, progress, ct);
            }
            catch (Exception ex)
            {
                warnings.Add($"压缩包条目 {entry.Name}：{DescribeLoadError(ex)}");
            }
        }
    }

    private static void LoadBytes(string sourcePath, string fileName, byte[] data, List<RawPart> parts, List<RawTpf> tpfs,
        List<string> warnings, IProgress<LoadProgress>? progress, CancellationToken ct)
    {
        ct.ThrowIfCancellationRequested();
        try
        {
            if (data.Length >= 4 && data[0] == 'D' && data[1] == 'C' && data[2] == 'X' && data[3] == 0)
            {
                data = DCX.Decompress(data);
            }
        }
        catch (Exception ex)
        {
            throw new InvalidDataException(DescribeDcxError(fileName, ex), ex);
        }

        if (data.Length < 16)
            throw new InvalidDataException("文件过小，无法识别格式");

        string magic = Encoding.ASCII.GetString(data, 0, 4);
        if (IsFlverMagic(data))
        {
            if (data.Length >= 8 && data[7] == 'B')
                throw new InvalidDataException("暂不支持大端序 FLVER（主机版）");
            var flver = FLVER2.Read(data);
            string baseName = PartNameFromFileName(fileName, ".flver");
            parts.Add(new RawPart { Name = baseName, SourcePath = sourcePath, Flver = flver });
            return;
        }

        if (IsTpfMagic(data))
        {
            var tpf = TPF.Read(data);
            tpfs.Add(new RawTpf
            {
                Name = fileName,
                BaseName = PartNameFromFileName(fileName, ".tpf"),
                SourcePath = sourcePath,
                Tpf = tpf,
            });
            return;
        }

        if (magic == "BND4")
        {
            var bnd = BND4.Read(data);
            LoadBinder(bnd.Files, sourcePath, parts, tpfs, warnings, progress, ct);
            return;
        }

        if (magic == "BND3")
        {
            var bnd = BND3.Read(data);
            var inner = new List<(string Name, byte[] Bytes)>();
            foreach (var f in bnd.Files)
                inner.Add((f.Name, f.Bytes));
            LoadBinderFiles(inner, sourcePath, parts, tpfs, warnings, progress, ct);
            return;
        }

        if (magic.StartsWith("BND", StringComparison.Ordinal))
            throw new InvalidDataException("暂不支持 BND2 容器，请使用解包后的 FLVER/TPF 文件");

        throw new InvalidDataException($"无法识别的文件格式（文件头：{PrintableMagic(data)}）");
    }

    private static void LoadBinder(List<BinderFile> files, string sourcePath, List<RawPart> parts, List<RawTpf> tpfs,
        List<string> warnings, IProgress<LoadProgress>? progress, CancellationToken ct)
    {
        var inner = new List<(string Name, byte[] Bytes)>();
        foreach (var f in files)
            inner.Add((f.Name, f.Bytes));
        LoadBinderFiles(inner, sourcePath, parts, tpfs, warnings, progress, ct);
    }

    private static void LoadBinderFiles(List<(string Name, byte[] Bytes)> files, string sourcePath, List<RawPart> parts,
        List<RawTpf> tpfs, List<string> warnings, IProgress<LoadProgress>? progress, CancellationToken ct)
    {
        int partStart = parts.Count;
        int tpfStart = tpfs.Count;

        foreach (var (name, bytes) in files)
        {
            ct.ThrowIfCancellationRequested();
            string shortName = ShortName(name);
            byte[] data = bytes;
            try
            {
                if (data.Length >= 4 && data[0] == 'D' && data[1] == 'C' && data[2] == 'X' && data[3] == 0)
                    data = DCX.Decompress(data);

                if (data.Length < 16) continue;
                string magic = Encoding.ASCII.GetString(data, 0, 4);
                if (IsFlverMagic(data))
                {
                    if (data.Length >= 8 && data[7] == 'B')
                    {
                        warnings.Add($"{shortName} 为大端序 FLVER，已跳过");
                        continue;
                    }
                    var flver = FLVER2.Read(data);
                    parts.Add(new RawPart
                    {
                        Name = PartNameFromFileName(shortName, ".flver"),
                        SourcePath = sourcePath,
                        Flver = flver,
                    });
                }
                else if (IsTpfMagic(data))
                {
                    var tpf = TPF.Read(data);
                    tpfs.Add(new RawTpf
                    {
                        Name = shortName,
                        BaseName = PartNameFromFileName(shortName, ".tpf"),
                        SourcePath = sourcePath,
                        Tpf = tpf,
                    });
                }
                // 容器内的 anibnd / hkx / clm2 等动画与碰撞文件与静态预览无关，直接忽略
            }
            catch (Exception ex)
            {
                warnings.Add($"{shortName}：{ex.Message}");
            }
        }

        // 把同一 BND 内的 TPF 关联到其中的 FLVER 上
        var binderTpfs = tpfs.GetRange(tpfStart, tpfs.Count - tpfStart);
        for (int i = partStart; i < parts.Count; i++)
            parts[i].Tpfs.AddRange(binderTpfs);
    }

    private static bool IsTpfMagic(byte[] data) =>
        data.Length >= 3 && data[0] == 'T' && data[1] == 'P' && data[2] == 'F';

    private static bool IsFlverMagic(byte[] data) =>
        data.Length >= 5 && data[0] == 'F' && data[1] == 'L' && data[2] == 'V' && data[3] == 'E' && data[4] == 'R';

    private static string DescribeDcxError(string fileName, Exception ex)
    {
        string all = ex.ToString();
        if (all.Contains("Oodle", StringComparison.OrdinalIgnoreCase) || all.Contains("oo2core", StringComparison.OrdinalIgnoreCase))
            return "该文件使用 Oodle(KRAK) 压缩，但未找到解压库 oo2core_9_win64.dll。请确认它与程序位于同一目录。";
        return $"DCX 解压失败：{ex.Message}";
    }

    private static string DescribeLoadError(Exception ex)
    {
        if (ex is InvalidDataException) return ex.Message;
        string all = ex.ToString();
        if (all.Contains("Oodle", StringComparison.OrdinalIgnoreCase) || all.Contains("oo2core", StringComparison.OrdinalIgnoreCase))
            return "文件使用 Oodle(KRAK) 压缩，但缺少 oo2core_9_win64.dll";
        return ex.Message;
    }

    private static string PrintableMagic(byte[] data)
    {
        var sb = new StringBuilder();
        for (int i = 0; i < Math.Min(4, data.Length); i++)
            sb.Append(data[i] >= 32 && data[i] < 127 ? (char)data[i] : '?');
        return sb.ToString();
    }

    private static string ShortName(string pathOrName)
    {
        if (string.IsNullOrEmpty(pathOrName)) return "";
        string s = pathOrName.Replace('\\', '/');
        int slash = s.LastIndexOf('/');
        if (slash >= 0) s = s[(slash + 1)..];
        int colon = s.LastIndexOf(':');
        if (colon >= 0) s = s[(colon + 1)..];
        return s;
    }

    private static string PartNameFromFileName(string fileName, string knownExt)
    {
        string s = ShortName(fileName);
        string lower = s.ToLowerInvariant();
        if (lower.EndsWith(".dcx")) s = s[..^4];
        lower = s.ToLowerInvariant();
        if (lower.EndsWith(knownExt)) s = s[..^knownExt.Length];
        lower = s.ToLowerInvariant();
        if (lower.EndsWith(".flver")) s = s[..^6];
        if (lower.EndsWith(".tpf")) s = s[..^4];
        if (lower.EndsWith(".partsbnd") || lower.EndsWith(".chrbnd") || lower.EndsWith(".objbnd") || lower.EndsWith(".bnd"))
            s = Path.GetFileNameWithoutExtension(s);
        return string.IsNullOrWhiteSpace(s) ? "Model" : s;
    }

    private static PartData BuildPart(RawPart rp, List<string> globalWarnings)
    {
        var part = new PartData
        {
            Name = rp.Name,
            SourcePath = rp.SourcePath,
            Role = GuessRole(rp.Name),
        };

        var allTextures = new Dictionary<string, TextureData>(StringComparer.OrdinalIgnoreCase);
        var partTextures = new List<TextureData>();
        foreach (var rt in rp.Tpfs)
        {
            foreach (var kv in rt.Textures)
            {
                allTextures[kv.Key] = kv.Value;
                partTextures.Add(kv.Value);
            }
            foreach (var w in rt.Warnings)
                part.Warnings.Add(w);
        }

        if (partTextures.Count == 0)
            part.Warnings.Add("未找到贴图，将使用纯色渲染");

        var materialCache = new Dictionary<int, MaterialData>();
        var modelMin = new Vector3(float.MaxValue);
        var modelMax = new Vector3(float.MinValue);

        for (int mi = 0; mi < rp.Flver.Meshes.Count; mi++)
        {
            var mesh = rp.Flver.Meshes[mi];
            if (mesh.Vertices == null || mesh.Vertices.Count == 0 || mesh.FaceSets == null || mesh.FaceSets.Count == 0)
                continue;

            var faceSet = PickLod0FaceSet(mesh.FaceSets);
            if (faceSet == null || faceSet.Indices == null || faceSet.Indices.Count < 3)
                continue;

            int[] indices = BuildTriangleIndices(faceSet);
            if (indices.Length < 3)
                continue;

            var verts = new Vertex[mesh.Vertices.Count];
            for (int vi = 0; vi < mesh.Vertices.Count; vi++)
            {
                var v = mesh.Vertices[vi];
                Vector3 n = v.Normal;
                if (n.LengthSquared() < 1e-10f) n = Vector3.UnitY;
                else n = Vector3.Normalize(n);

                Vector2 uv = v.UVs != null && v.UVs.Count > 0 ? new Vector2(v.UVs[0].X, v.UVs[0].Y) : Vector2.Zero;
                Vector4 tan = v.Tangents != null && v.Tangents.Count > 0 ? v.Tangents[0] : new Vector4(1, 0, 0, 1);

                verts[vi] = new Vertex
                {
                    Position = v.Position,
                    Normal = n,
                    UV = uv,
                    Tangent = tan,
                };

                modelMin = Vector3.Min(modelMin, v.Position);
                modelMax = Vector3.Max(modelMax, v.Position);
            }

            if (!materialCache.TryGetValue(mesh.MaterialIndex, out MaterialData? matData))
            {
                if (mesh.MaterialIndex < 0 || mesh.MaterialIndex >= rp.Flver.Materials.Count)
                {
                    matData = CreateFallbackMaterial($"Material {mesh.MaterialIndex}");
                }
                else
                {
                    matData = BuildMaterial(rp.Flver.Materials[mesh.MaterialIndex], rp.Name, allTextures, partTextures);
                }
                materialCache[mesh.MaterialIndex] = matData;
            }

            part.Meshes.Add(new MeshData
            {
                Name = matData.Name,
                Material = matData,
                Vertices = verts,
                Indices = indices,
                CullBackfaces = faceSet.CullBackfaces,
            });

            part.VertexCount += verts.Length;
            part.TriangleCount += indices.Length / 3;
        }

        if (part.Meshes.Count > 0)
        {
            part.BoundsMin = modelMin;
            part.BoundsMax = modelMax;
        }
        else
        {
            part.BoundsMin = Vector3.Zero;
            part.BoundsMax = Vector3.One;
        }

        if (allTextures.Count > 0 && part.Meshes.Count > 0)
        {
            bool anyMap = part.Meshes.All(m => m.Material.Albedo == null);
            if (anyMap)
                part.Warnings.Add("贴图与材质未能匹配，部分材质使用纯色渲染");
        }

        return part;
    }

    private static FLVER2.FaceSet? PickLod0FaceSet(List<FLVER2.FaceSet> sets)
    {
        // 只取最高细节层级，且不带 MotionBlur 标志的 FaceSet
        foreach (var fs in sets)
            if (fs.Flags == FLVER2.FaceSet.FSFlags.None && fs.Indices.Count >= 3)
                return fs;
        foreach (var fs in sets)
        {
            if ((fs.Flags & (FLVER2.FaceSet.FSFlags.LodLevel1 | FLVER2.FaceSet.FSFlags.LodLevel2 |
                             FLVER2.FaceSet.FSFlags.LodLevelEx | FLVER2.FaceSet.FSFlags.MotionBlur)) == 0 &&
                !fs.TriangleStrip && fs.Indices.Count >= 3)
                return fs;
        }
        return sets.FirstOrDefault(f => f.Indices != null && f.Indices.Count >= 3);
    }

    private static int[] BuildTriangleIndices(FLVER2.FaceSet fs)
    {
        var src = fs.Indices;
        var list = new List<int>(src.Count);
        if (fs.TriangleStrip)
        {
            for (int i = 0; i + 2 < src.Count; i++)
            {
                if (i % 2 == 0)
                {
                    list.Add(src[i]); list.Add(src[i + 1]); list.Add(src[i + 2]);
                }
                else
                {
                    list.Add(src[i + 1]); list.Add(src[i]); list.Add(src[i + 2]);
                }
            }
        }
        else
        {
            for (int i = 0; i + 2 < src.Count; i += 3)
            {
                list.Add(src[i]); list.Add(src[i + 1]); list.Add(src[i + 2]);
            }
        }
        return list.ToArray();
    }

    private static MaterialData CreateFallbackMaterial(string name) => new()
    {
        Name = name,
        Roughness = 0.65f,
        MetallicFactor = 0.0f,
        BaseColor = new Vector3(0.62f, 0.64f, 0.68f),
    };

    private static MaterialData BuildMaterial(FLVER2.Material mat, string flverBase,
        Dictionary<string, TextureData> allTextures, List<TextureData> partTextures)
    {
        var md = new MaterialData
        {
            Name = mat.Name ?? "",
            Mtd = mat.MTD ?? "",
        };

        string lname = (md.Name + " " + md.Mtd).ToLowerInvariant();
        bool isMetal = lname.Contains("metal");
        bool isCrystal = lname.Contains("crystal");
        bool isFabric = lname.Contains("fabric") || lname.Contains("cloth");
        bool isLeather = lname.Contains("leather");
        bool isRope = lname.Contains("rope") || lname.Contains("belt");

        if (isCrystal)
        {
            md.MetallicFactor = 0.25f;
            md.Roughness = 0.12f;
            md.IsCrystal = true;
            md.BaseColor = new Vector3(0.35f, 0.55f, 0.95f);
        }
        else if (isMetal)
        {
            md.MetallicFactor = 1.0f;
            md.Roughness = 0.30f;
            md.BaseColor = new Vector3(0.62f, 0.64f, 0.68f);
        }
        else if (isFabric)
        {
            md.MetallicFactor = 0.0f;
            md.Roughness = 0.88f;
            md.BaseColor = new Vector3(0.25f, 0.28f, 0.38f);
        }
        else if (isLeather)
        {
            md.MetallicFactor = 0.0f;
            md.Roughness = 0.64f;
            md.BaseColor = new Vector3(0.32f, 0.25f, 0.2f);
        }
        else if (isRope)
        {
            md.MetallicFactor = 0.0f;
            md.Roughness = 0.82f;
            md.BaseColor = new Vector3(0.3f, 0.27f, 0.22f);
        }
        else
        {
            md.MetallicFactor = 0.05f;
            md.Roughness = 0.7f;
            md.BaseColor = new Vector3(0.55f, 0.56f, 0.6f);
        }

        TextureData? albedo = null, normal = null, metallic = null;

        // 1) 优先使用材质里写的贴图路径（适用于贴图路径完整的作品）
        if (mat.Textures != null)
        {
            foreach (var t in mat.Textures)
            {
                if (string.IsNullOrWhiteSpace(t.Path)) continue;
                string key = StripTextureExtension(ShortName(t.Path));
                if (!allTextures.TryGetValue(key, out var tex)) continue;
                string p = (t.ParamName ?? "").ToUpperInvariant();
                if (albedo == null && (p.Contains("ALBEDO") || p.Contains("DIFFUSE"))) albedo = tex;
                else if (normal == null && (p.Contains("NORMAL") || p.Contains("BUMP"))) normal = tex;
                else if (metallic == null && (p.Contains("METALLIC") || p.Contains("SPECULAR") || p.Contains("REFLECTANCE") || p.Contains("SHININESS"))) metallic = tex;
            }
        }

        // 2) DS3 的 matxml 材质路径为空：通过 TPF 贴图命名（xxx_a / xxx_n / xxx_m）匹配
        string baseA = flverBase.ToLowerInvariant();
        if (albedo == null)
        {
            albedo = FindTexture(allTextures, partTextures, baseA, new[] { "_a", "_albedo", "_diffuse", "_d", "_col" })
                     ?? FindTextureBySuffix(partTextures, new[] { "_a", "_albedo", "_diffuse", "_d" });
        }
        if (normal == null)
        {
            normal = FindTexture(allTextures, partTextures, baseA, new[] { "_n", "_normal", "_nrm", "_bump", "_b" })
                     ?? FindTextureBySuffix(partTextures, new[] { "_n", "_normal", "_nrm", "_bump" });
        }
        if (metallic == null)
        {
            metallic = FindTexture(allTextures, partTextures, baseA, new[] { "_m", "_metallic", "_metal", "_spec", "_s" })
                       ?? FindTextureBySuffix(partTextures, new[] { "_m", "_metallic", "_metal" });
        }

        // 3) 如果只有一个贴图，把它当作反照率
        if (albedo == null && partTextures.Count == 1) albedo = partTextures[0];

        md.Albedo = albedo;
        md.Normal = normal;
        md.Metallic = metallic;

        // 有金属度贴图时由贴图决定金属度（系数取 1）。
        // 材质的 naming 启发式（是否含 metal）只适用于没有贴图的模型；
        // MOD 材质名五花八门，不能因为名字里没有 metal 就忽略金属度贴图。
        if (metallic != null && !isCrystal)
            md.MetallicFactor = 1.0f;

        if (albedo != null)
            md.BaseColor = Vector3.One;

        return md;
    }

    private static TextureData? FindTexture(Dictionary<string, TextureData> all, List<TextureData> part, string baseLower, string[] suffixes)
    {
        foreach (string suf in suffixes)
        {
            string key = baseLower + suf;
            if (all.TryGetValue(key, out var tex)) return tex;
            string keyDcx = baseLower + suf + ".dds";
            if (all.TryGetValue(keyDcx, out tex)) return tex;
        }
        return null;
    }

    private static TextureData? FindTextureBySuffix(List<TextureData> textures, string[] suffixes)
    {
        foreach (var tex in textures)
        {
            string n = tex.Name.ToLowerInvariant();
            foreach (string suf in suffixes)
                if (n.EndsWith(suf, StringComparison.Ordinal))
                    return tex;
        }
        return null;
    }

    private static string StripTextureExtension(string name)
    {
        string lower = name.ToLowerInvariant();
        foreach (string ext in new[] { ".dds", ".tif", ".tiff", ".png", ".pvr" })
            if (lower.EndsWith(ext)) return name[..^ext.Length];
        return name;
    }

    private static string GuessRole(string baseName)
    {
        string n = baseName.ToUpperInvariant();
        if (n.StartsWith("AM_")) return "手臂";
        if (n.StartsWith("BD_")) return "身体";
        if (n.StartsWith("HD_")) return "头部";
        if (n.StartsWith("LG_")) return "腿部";
        if (n.StartsWith("WP_")) return "武器";
        if (n.StartsWith("SH_")) return "盾牌";
        if (n.Length > 1 && n[0] == 'C' && char.IsDigit(n[1])) return "角色";
        return "";
    }
}
