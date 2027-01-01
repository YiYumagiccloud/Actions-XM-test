using System.Diagnostics;
using System.Globalization;
using DSModelViewer.Core;

namespace DSModelViewer;

public static class Program
{
    [STAThread]
    public static int Main(string[] args)
    {
        if (args.Length > 0 && (args[0] == "--render" || args[0] == "--info"))
            return RunCli(args).GetAwaiter().GetResult();

        return RunGui(args);
    }

    private static int RunGui(string[] args)
    {
        // GUI 入口在 Ui/App.cs 中实现
        return Ui.GuiEntry.Start(args);
    }

    private static async Task<int> RunCli(string[] args)
    {
        try
        {
            string mode = args[0];
            string? outPath = null;
            int width = 1000, height = 1000;
            float yaw = 180f, pitch = 6f, fov = 34f; float exposure = 1.55f;
            float? distance = null;
            bool noTex = false, wire = false, noGrid = false;
            var inputs = new List<string>();

            for (int i = 1; i < args.Length; i++)
            {
                string a = args[i];
                switch (a)
                {
                    case "--out":
                        outPath = args[++i];
                        break;
                    case "--size":
                        string[] wh = args[++i].Split('x');
                        width = int.Parse(wh[0], CultureInfo.InvariantCulture);
                        height = int.Parse(wh[1], CultureInfo.InvariantCulture);
                        break;
                    case "--yaw":
                        yaw = float.Parse(args[++i], CultureInfo.InvariantCulture);
                        break;
                    case "--pitch":
                        pitch = float.Parse(args[++i], CultureInfo.InvariantCulture);
                        break;
                    case "--fov":
                        fov = float.Parse(args[++i], CultureInfo.InvariantCulture);
                        break;
                    case "--dist":
                        distance = float.Parse(args[++i], CultureInfo.InvariantCulture);
                        break;
                    case "--no-tex":
                        noTex = true;
                        break;
                    case "--wire":
                        wire = true;
                        break;
                    case "--no-grid":
                        noGrid = true;
                        break;
                    case "--exposure":
                        exposure = float.Parse(args[++i], CultureInfo.InvariantCulture);
                        break;
                    default:
                        inputs.Add(a);
                        break;
                }
            }

            var sw = Stopwatch.StartNew();
            var progress = new Progress<LoadProgress>(p => Console.WriteLine($"[{p.Fraction:P0}] {p.Message}"));
            var result = await Task.Run(() => SceneLoader.Load(inputs, progress));
            Console.WriteLine($"Loaded in {sw.ElapsedMilliseconds} ms: parts={result.Scene.Parts.Count} tris={result.Scene.TotalTriangles} verts={result.Scene.TotalVertices} textures={result.Scene.TextureCount}");
            foreach (var part in result.Scene.Parts)
            {
                Console.WriteLine($"  part {part.DisplayName}: meshes={part.Meshes.Count} tris={part.TriangleCount} verts={part.VertexCount} bounds={part.BoundsMin}..{part.BoundsMax}");
                foreach (var m in part.Meshes)
                    Console.WriteLine($"    mesh {m.Material.Name}: tris={m.TriangleCount} cull={m.CullBackfaces} a={(m.Material.Albedo?.Name ?? "null")} n={(m.Material.Normal?.Name ?? "null")} m={(m.Material.Metallic?.Name ?? "null")} metal={m.Material.MetallicFactor} rough={m.Material.Roughness}");
                foreach (var w in part.Warnings) Console.WriteLine("    warn: " + w);
            }
            foreach (var w in result.Warnings) Console.WriteLine("  warn: " + w);

            if (mode == "--info") return 0;

            var cam = new OrbitCamera { FovYDeg = fov, YawDeg = yaw, PitchDeg = pitch };
            result.Scene.TryGetVisibleBounds(out var min, out var max);
            cam.FrameBounds(min, max, resetAngles: false, aspect: width / (float)height);
            cam.YawDeg = yaw;
            cam.PitchDeg = pitch;
            if (distance.HasValue) cam.Distance = distance.Value;

            var renderer = new SceneRenderer();
            var settings = new RenderSettings { UseTextures = !noTex, Wireframe = wire, ShowGrid = !noGrid, Exposure = exposure };
            // 预热 + 正式渲染
            renderer.Render(result.Scene, cam, width, height, settings);
            var output = renderer.Render(result.Scene, cam, width, height, settings);
            Console.WriteLine($"Rendered {output.Width}x{output.Height} in {output.Milliseconds:F1} ms, tris={output.Triangles}");
            if (!string.IsNullOrEmpty(outPath))
            {
                PngWriter.WriteBgra(outPath, output.Width, output.Height, output.Bgra);
                Console.WriteLine("Saved " + outPath);
            }
            return 0;
        }
        catch (Exception ex)
        {
            Console.Error.WriteLine("ERROR: " + ex);
            return 1;
        }
    }
}
