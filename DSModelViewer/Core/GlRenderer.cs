using System.Numerics;
using System.Reflection;
using System.Runtime.InteropServices;
using OpenTK.Graphics.OpenGL4;

namespace DSModelViewer.Core;

/// <summary>
/// 基于 OpenGL 3.3 Core / OpenGL ES 3.0 的硬件光栅化渲染器。
/// 管线参考 DSAnimStudio：HDR(RGBA16F) 离屏渲染 + MSAA + 色调映射后处理；
/// 光照沿用与 CPU 版一致的 PBR 近似（GGX 高光 + 程序化棚拍环境），保证两条路径观感一致。
/// </summary>
public sealed class GlRenderer : IDisposable
{
    private const int VertexStride = 48; // pos(12) + normal(12) + uv(8) + tangent(16)
    private const float NearPlane = 0.03f;
    private const float FarPlane = 400f;
    private const int MaxAnisotropy = 8;

    private bool _initialized;
    private bool _isEs;

    public bool IsInitialized => _initialized;
    public string BackendDescription { get; private set; } = "OpenGL";
    public string VersionText { get; private set; } = "";
    public string RendererText { get; private set; } = "";

    // ---------- 着色器程序与 uniform 位置 ----------
    private int _sceneProg, _gridProg, _tonemapProg, _lineProg;
    private readonly Dictionary<string, int> _uScene = new();
    private readonly Dictionary<string, int> _uGrid = new();
    private readonly Dictionary<string, int> _uTonemap = new();
    private readonly Dictionary<string, int> _uLine = new();

    // ---------- 资源缓存 ----------
    private sealed class GlMesh
    {
        public int Vao, Vbo, Ibo, WireIbo;
        public int IndexCount, WireIndexCount;
    }

    private sealed class GlTexture
    {
        public int Id;
    }

    private readonly Dictionary<MeshData, GlMesh> _meshes = new();
    private readonly Dictionary<TextureData, GlTexture> _texturesLinear = new();
    private readonly Dictionary<TextureData, GlTexture> _texturesSrgb = new();
    private SceneData? _cachedScene;
    private int _whiteTex, _flatNormalTex;

    // ---------- 固定几何 ----------
    private int _quadVao, _quadVbo;
    private int _emptyVao;
    private int _gizmoVao, _gizmoVbo;

    // ---------- 渲染目标 ----------
    private int _msaaFbo, _msaaColor, _msaaDepth, _msaaW, _msaaH, _msaaSamples;
    private int _resolveFbo, _resolveTex, _resolveW, _resolveH;
    private bool _msaaFloat, _resolveFloat;
    private int _capFbo, _capColor, _capDepth, _capW, _capH;
    private int _samples = 1;
    private bool _aniso;

    public void Dispose()
    {
        if (!_initialized) return;
        try
        {
            ClearCache();
            DeleteTargets();
            foreach (int p in new[] { _sceneProg, _gridProg, _tonemapProg, _lineProg })
                if (p != 0) GL.DeleteProgram(p);
            if (_whiteTex != 0) GL.DeleteTexture(_whiteTex);
            if (_flatNormalTex != 0) GL.DeleteTexture(_flatNormalTex);
            if (_quadVao != 0) GL.DeleteVertexArray(_quadVao);
            if (_quadVbo != 0) GL.DeleteBuffer(_quadVbo);
            if (_emptyVao != 0) GL.DeleteVertexArray(_emptyVao);
            if (_gizmoVao != 0) GL.DeleteVertexArray(_gizmoVao);
            if (_gizmoVbo != 0) GL.DeleteBuffer(_gizmoVbo);
        }
        catch
        {
            // 上下文可能已经销毁，忽略清理异常
        }
        _initialized = false;
    }

    // =====================================================================
    //  初始化
    // =====================================================================

    public void Initialize()
    {
        if (_initialized) return;

        // OpenTK 对缺失的函数指针不做检查，直接 calli 会触发访问冲突（0xc0000005）。
        // 先用入口点自检确认本渲染器用到的每个函数都存在，缺失时抛出托管异常以便回退 CPU。
        EnsureRequiredEntryPoints();

        VersionText = GL.GetString(StringName.Version) ?? "";
        RendererText = GL.GetString(StringName.Renderer) ?? "";
        _isEs = VersionText.Contains("OpenGL ES", StringComparison.OrdinalIgnoreCase);
        _aniso = DetectAnisotropicSupport();

        int maxSamples = 1;
        try { maxSamples = GL.GetInteger((GetPName)0x8D57); } catch { maxSamples = 1; } // GL_MAX_SAMPLES
        _samples = Math.Clamp(maxSamples, 1, 4);

        _sceneProg = BuildProgram(SceneVs, SceneFs);
        _gridProg = BuildProgram(GridVs, GridFs);
        _tonemapProg = BuildProgram(TonemapVs, TonemapFs);
        _lineProg = BuildProgram(LineVs, LineFs);

        foreach (string n in new[]
                 {
                     "uViewProj", "uCamPos", "uKeyDir", "uKeyCol", "uFillDir", "uFillCol", "uRimDir", "uRimCol",
                     "uSkyAmb", "uGroundAmb", "uLightMul", "uKeyPos", "uLightFocus", "uBaseColor", "uMetallicFactor", "uRoughness", "uCrystal", "uMetalChannel",
                     "uUseTextures", "uHasAlbedo", "uHasNormal", "uHasMetal", "uHasTangent",
                     "uAlbedoTex", "uNormalTex", "uMetalTex", "uForceMode", "uDepthBias",
                     "uBreakdown", "uFocus", "uViewport", "uSlant",
                 })
            _uScene[n] = GL.GetUniformLocation(_sceneProg, n);

        foreach (string n in new[] { "uViewProj", "uCamPos", "uTarget", "uExtent" })
            _uGrid[n] = GL.GetUniformLocation(_gridProg, n);

        foreach (string n in new[] { "uSceneTex", "uExposure", "uRes", "uBreakdown", "uFocus", "uSlant" })
            _uTonemap[n] = GL.GetUniformLocation(_tonemapProg, n);

        _uLine["uViewProj"] = GL.GetUniformLocation(_lineProg, "uViewProj");

        // 默认贴图：纯白（无 albedo 时）与平面法线
        _whiteTex = UploadSolid(255, 255, 255, 255, srgb: false);
        _flatNormalTex = UploadSolid(128, 128, 255, 255, srgb: false);

        // 地面网格四边形
        _quadVao = GL.GenVertexArray();
        _quadVbo = GL.GenBuffer();
        GL.BindVertexArray(_quadVao);
        GL.BindBuffer(BufferTarget.ArrayBuffer, _quadVbo);
        unsafe
        {
            const int e = 9;
            float[] verts =
            {
                -e, 0, -e, -e, 0, e, e, 0, e,
                -e, 0, -e, e, 0, e, e, 0, -e,
            };
            fixed (float* p = verts)
                GL.BufferData(BufferTarget.ArrayBuffer, verts.Length * sizeof(float), (IntPtr)p, BufferUsageHint.StaticDraw);
        }
        GL.EnableVertexAttribArray(0);
        GL.VertexAttribPointer(0, 3, VertexAttribPointerType.Float, false, 12, IntPtr.Zero);
        GL.BindVertexArray(0);

        // 原点小坐标轴
        _gizmoVao = GL.GenVertexArray();
        _gizmoVbo = GL.GenBuffer();
        GL.BindVertexArray(_gizmoVao);
        GL.BindBuffer(BufferTarget.ArrayBuffer, _gizmoVbo);
        unsafe
        {
            const float y = 0.002f;
            const float len = 0.24f;
            float[] v =
            {
                0, y, 0, 0.34f, 0.40f, 1.45f,
                len, y, 0, 0.34f, 0.40f, 1.45f,
                0, y, 0, 0.46f, 1.50f, 0.50f,
                0, len, 0, 0.46f, 1.50f, 0.50f,
                0, y, 0, 1.50f, 0.62f, 0.24f,
                0, y, len, 1.50f, 0.62f, 0.24f,
            };
            fixed (float* p = v)
                GL.BufferData(BufferTarget.ArrayBuffer, v.Length * sizeof(float), (IntPtr)p, BufferUsageHint.StaticDraw);
        }
        GL.EnableVertexAttribArray(0);
        GL.VertexAttribPointer(0, 3, VertexAttribPointerType.Float, false, 24, IntPtr.Zero);
        GL.EnableVertexAttribArray(1);
        GL.VertexAttribPointer(1, 3, VertexAttribPointerType.Float, false, 24, (IntPtr)12);
        GL.BindVertexArray(0);

        _emptyVao = GL.GenVertexArray();

        BackendDescription = _isEs
            ? $"OpenGL ES {ExtractEsVersion(VersionText)}"
            : $"OpenGL {ExtractGlVersion(VersionText)}";
        _initialized = true;
    }

    /// <summary>
    /// 本渲染器实际调用到的全部 GL 函数名。OpenTK 在函数缺失时仍会调用空指针并导致进程崩溃，
    /// 因此初始化前逐一校验这些入口点是否已由当前上下文成功解析。
    /// </summary>
    private static readonly string[] RequiredEntryPoints =
    {
        "glActiveTexture", "glAttachShader", "glBindBuffer", "glBindFramebuffer", "glBindRenderbuffer",
        "glBindTexture", "glBindVertexArray", "glBlendFuncSeparate", "glBlitFramebuffer", "glBufferData",
        "glCheckFramebufferStatus", "glClear", "glClearColor", "glColorMask", "glCompileShader",
        "glCreateProgram", "glCreateShader", "glCullFace", "glDeleteBuffers", "glDeleteFramebuffers",
        "glDeleteProgram", "glDeleteRenderbuffers", "glDeleteShader", "glDeleteTextures", "glDeleteVertexArrays",
        "glDepthFunc", "glDepthMask", "glDisable", "glDrawArrays", "glDrawElements", "glEnable",
        "glEnableVertexAttribArray", "glFramebufferRenderbuffer", "glFramebufferTexture2D", "glFrontFace",
        "glGenBuffers", "glGenFramebuffers", "glGenRenderbuffers", "glGenTextures", "glGenVertexArrays",
        "glGetIntegerv", "glGetProgramiv", "glGetProgramInfoLog", "glGetShaderiv", "glGetShaderInfoLog",
        "glGetString", "glGetStringi", "glGetUniformLocation", "glLinkProgram", "glPixelStorei",
        "glReadBuffer", "glReadPixels", "glRenderbufferStorage", "glRenderbufferStorageMultisample",
        "glShaderSource", "glTexImage2D", "glTexParameteri", "glTexParameterf", "glUniform1f", "glUniform1i",
        "glUniform2f", "glUniform3f", "glUniformMatrix4fv", "glUseProgram", "glVertexAttribPointer", "glViewport",
    };

    private static void EnsureRequiredEntryPoints()
    {
        try
        {
            var type = typeof(GL);
            var namesField = type.GetField("EntryPointNames", BindingFlags.Static | BindingFlags.Public | BindingFlags.NonPublic);
            var pointsField = type.GetField("EntryPoints", BindingFlags.Static | BindingFlags.Public | BindingFlags.NonPublic);
            if (namesField?.GetValue(null) is not string[] names || pointsField?.GetValue(null) is not IntPtr[] points)
                return; // OpenTK 内部字段变化时跳过校验，不影响正常使用

            var index = new Dictionary<string, int>(names.Length);
            int n = Math.Min(names.Length, points.Length);
            for (int i = 0; i < n; i++) index[names[i]] = i;

            var missing = new List<string>();
            foreach (string fn in RequiredEntryPoints)
                if (!index.TryGetValue(fn, out int i) || points[i] == IntPtr.Zero)
                    missing.Add(fn);

            if (missing.Count > 0)
            {
                throw new InvalidOperationException(
                    "当前 OpenGL 环境缺少必要函数：" + string.Join(", ", missing.Take(8)) +
                    (missing.Count > 8 ? $" 等 {missing.Count} 个" : ""));
            }
        }
        catch (InvalidOperationException)
        {
            throw;
        }
        catch
        {
            // 反射读取失败（例如裁剪导致字段被移除）时不做拦截
        }
    }

    /// <summary>检测各向异性过滤支持。GL 3.0+ / ES 3.0 用索引枚举扩展，避免调用已移除的 GL_EXTENSIONS 查询。</summary>
    private bool DetectAnisotropicSupport()
    {
        try
        {
            int count = GL.GetInteger((GetPName)0x821D); // GL_NUM_EXTENSIONS
            count = Math.Clamp(count, 0, 8192);
            for (int i = 0; i < count; i++)
            {
                string name = GL.GetString(StringNameIndexed.Extensions, (uint)i) ?? "";
                if (name.Contains("GL_EXT_texture_filter_anisotropic", StringComparison.Ordinal))
                    return true;
            }
            return false;
        }
        catch
        {
            return false;
        }
    }

    private static string ExtractGlVersion(string v)
    {
        int space = v.IndexOf(' ');
        return space > 0 ? v[..space] : v;
    }

    private static string ExtractEsVersion(string v)
    {
        // "OpenGL ES 3.0 (ANGLE ...)" → "3.0"
        int idx = v.IndexOf("ES ", StringComparison.Ordinal);
        if (idx < 0) return v;
        string rest = v[(idx + 3)..];
        int sp = rest.IndexOf(' ');
        return sp > 0 ? rest[..sp] : rest;
    }

    // =====================================================================
    //  主渲染入口
    // =====================================================================

    /// <summary>无场景时清空目标帧缓冲，避免删除全部部件后残留上一帧画面（清成与窗口一致的底色）。</summary>
    public void ClearView(int targetFramebuffer, int width, int height)
    {
        if (!_initialized) return;
        width = Math.Max(1, width);
        height = Math.Max(1, height);
        GL.BindFramebuffer(FramebufferTarget.Framebuffer, targetFramebuffer);
        GL.Viewport(0, 0, width, height);
        GL.Disable(EnableCap.ScissorTest);
        GL.Disable(EnableCap.DepthTest);
        GL.Disable(EnableCap.CullFace);
        GL.Disable(EnableCap.Blend);
        GL.ColorMask(true, true, true, true);
        GL.DepthMask(true);
        GL.ClearColor(21f / 255f, 23f / 255f, 27f / 255f, 1f);
        GL.Clear(ClearBufferMask.ColorBufferBit | ClearBufferMask.DepthBufferBit);
    }

    /// <summary>渲染到指定帧缓冲（0 表示窗口默认帧缓冲），尺寸为物理像素。</summary>
    public void Render(SceneData scene, OrbitCamera camera, int width, int height, RenderSettings settings, int targetFramebuffer)
    {
        if (!_initialized) throw new InvalidOperationException("GlRenderer 尚未初始化");
        width = Math.Max(1, width);
        height = Math.Max(1, height);

        if (!ReferenceEquals(_cachedScene, scene))
        {
            ClearCache();
            _cachedScene = scene;
        }

        EnsureMsaa(width, height);
        EnsureResolve(width, height, _msaaFloat);

        camera.GetBasis(out Vector3 camPos, out Vector3 camRight, out Vector3 camUp, out Vector3 camForward);
        Vector3 toCam = -camForward;
        Lighting.ComputeLightDirs(camRight, camUp, toCam, settings.LightAngle, out Vector3 keyDir, out Vector3 fillDir, out Vector3 rimDir);

        var view = Matrix4x4.CreateLookAt(camPos, camera.Target, Vector3.UnitY);
        var proj = Matrix4x4.CreatePerspectiveFieldOfView(camera.FovYDeg * MathF.PI / 180f, width / (float)height, NearPlane, FarPlane);
        var vp = view * proj;
        var vpData = new float[16]
        {
            vp.M11, vp.M12, vp.M13, vp.M14,
            vp.M21, vp.M22, vp.M23, vp.M24,
            vp.M31, vp.M32, vp.M33, vp.M34,
            vp.M41, vp.M42, vp.M43, vp.M44,
        };

        // ---------- 场景通道（MSAA HDR）----------
        GL.BindFramebuffer(FramebufferTarget.Framebuffer, _msaaFbo);
        GL.Viewport(0, 0, width, height);
        GL.Disable(EnableCap.ScissorTest);
        GL.ColorMask(true, true, true, true);
        GL.DepthMask(true);
        GL.ClearColor(0f, 0f, 0f, 0f);
        // 注意：不要调用 GL.ClearDepth(double)，它会映射到桌面专属的 glClearDepth，
        // 而 OpenGL ES / ANGLE 只提供 glClearDepthf，缺入口点时 OpenTK 会调用空指针导致崩溃。
        // 深度清除值默认就是 1.0，本渲染器从未修改它。
        GL.Clear(ClearBufferMask.ColorBufferBit | ClearBufferMask.DepthBufferBit);
        GL.Enable(EnableCap.DepthTest);
        GL.DepthFunc(DepthFunction.Less);
        GL.Disable(EnableCap.Blend);
        GL.Enable(EnableCap.CullFace);
        GL.CullFace(TriangleFace.Back);
        GL.FrontFace(FrontFaceDirection.Cw);

        GL.UseProgram(_sceneProg);
        GL.UniformMatrix4(_uScene["uViewProj"], 1, false, vpData);
        GL.Uniform3(_uScene["uCamPos"], camPos.X, camPos.Y, camPos.Z);
        Vector3 lightMul = Lighting.Multiplier(settings);
        float lightFocus = Math.Clamp(settings.LightFocus, 0f, 1f);
        float focusBoost = Lighting.FocusBoost(lightFocus);
        Vector3 keyPos = camera.Target + keyDir * Lighting.KeyLightDistance(camera.Distance);
        GL.Uniform3(_uScene["uKeyDir"], keyDir.X, keyDir.Y, keyDir.Z);
        GL.Uniform3(_uScene["uKeyCol"], 4.75f * lightMul.X * focusBoost, 4.50f * lightMul.Y * focusBoost, 4.15f * lightMul.Z * focusBoost);
        GL.Uniform3(_uScene["uKeyPos"], keyPos.X, keyPos.Y, keyPos.Z);
        GL.Uniform1(_uScene["uLightFocus"], lightFocus);
        GL.Uniform3(_uScene["uFillDir"], fillDir.X, fillDir.Y, fillDir.Z);
        GL.Uniform3(_uScene["uFillCol"], 1.30f * lightMul.X, 1.50f * lightMul.Y, 1.85f * lightMul.Z);
        GL.Uniform3(_uScene["uRimDir"], rimDir.X, rimDir.Y, rimDir.Z);
        GL.Uniform3(_uScene["uRimCol"], 2.60f * lightMul.X, 3.00f * lightMul.Y, 3.55f * lightMul.Z);
        GL.Uniform3(_uScene["uSkyAmb"], 0.25f * lightMul.X, 0.28f * lightMul.Y, 0.34f * lightMul.Z);
        GL.Uniform3(_uScene["uGroundAmb"], 0.080f * lightMul.X, 0.075f * lightMul.Y, 0.070f * lightMul.Z);
        GL.Uniform3(_uScene["uLightMul"], lightMul.X, lightMul.Y, lightMul.Z);
        GL.Uniform1(_uScene["uAlbedoTex"], 0);
        GL.Uniform1(_uScene["uNormalTex"], 1);
        GL.Uniform1(_uScene["uMetalTex"], 2);
        GL.Uniform1(_uScene["uDepthBias"], 0f);
        GL.Uniform1(_uScene["uForceMode"], 0);
        bool breakdown = settings.Breakdown;
        int focus = breakdown
            ? Math.Clamp(settings.BreakdownFocus, -1, BreakdownLayout.MaterialBandCount - 1)
            : -1;
        GL.Uniform1(_uScene["uBreakdown"], breakdown ? 1 : 0);
        GL.Uniform1(_uScene["uFocus"], focus);
        GL.Uniform2(_uScene["uViewport"], (float)width, (float)height);
        GL.Uniform1(_uScene["uSlant"], BreakdownLayout.Slant);

        // 分解视图下忽略线框填充模式（拓扑通道自带线框）
        bool wire = settings.Wireframe && !breakdown;
        bool cullState = true;

        for (int pi = 0; pi < scene.Parts.Count; pi++)
        {
            PartData part = scene.Parts[pi];
            if (!part.Visible) continue;
            for (int mi = 0; mi < part.Meshes.Count; mi++)
            {
                MeshData mesh = part.Meshes[mi];
                if (mesh.Indices.Length == 0 || mesh.Vertices.Length == 0) continue;
                GlMesh gm = GetMesh(mesh);

                if (mesh.CullBackfaces != cullState)
                {
                    cullState = mesh.CullBackfaces;
                    if (cullState) GL.Enable(EnableCap.CullFace); else GL.Disable(EnableCap.CullFace);
                }

                if (wire)
                {
                    GL.Uniform1(_uScene["uForceMode"], 1);
                }
                else
                {
                    GL.Uniform1(_uScene["uForceMode"], 0);
                    ApplyMaterial(mesh.Material, settings.UseTextures);
                }

                GL.BindVertexArray(gm.Vao);
                GL.DrawElements(PrimitiveType.Triangles, gm.IndexCount, DrawElementsType.UnsignedInt, IntPtr.Zero);
            }
        }
        GL.BindVertexArray(0);

        // ---------- 地面网格 ----------
        if (settings.ShowGrid && !breakdown)
        {
            GL.UseProgram(_gridProg);
            GL.UniformMatrix4(_uGrid["uViewProj"], 1, false, vpData);
            GL.Uniform3(_uGrid["uCamPos"], camPos.X, camPos.Y, camPos.Z);
            GL.Uniform3(_uGrid["uTarget"], camera.Target.X, camera.Target.Y, camera.Target.Z);
            GL.Uniform1(_uGrid["uExtent"], 9f);
            GL.Enable(EnableCap.DepthTest);
            GL.DepthFunc(DepthFunction.Less);
            GL.DepthMask(false);
            GL.Disable(EnableCap.CullFace);
            GL.Enable(EnableCap.Blend);
            GL.BlendFuncSeparate((BlendingFactorSrc)BlendingFactor.One, (BlendingFactorDest)BlendingFactor.OneMinusSrcAlpha, (BlendingFactorSrc)BlendingFactor.One, (BlendingFactorDest)BlendingFactor.OneMinusSrcAlpha);
            GL.BindVertexArray(_quadVao);
            GL.DrawArrays(PrimitiveType.Triangles, 0, 6);
            GL.BindVertexArray(0);
            GL.DepthMask(true);
            GL.Disable(EnableCap.Blend);
        }

        // ---------- 原点小坐标轴 ----------
        if (settings.ShowOriginGizmo && !breakdown)
        {
            GL.UseProgram(_lineProg);
            GL.UniformMatrix4(_uLine["uViewProj"], 1, false, vpData);
            GL.Enable(EnableCap.DepthTest);
            GL.DepthFunc(DepthFunction.Less);
            GL.Disable(EnableCap.CullFace);
            GL.BindVertexArray(_gizmoVao);
            GL.DrawArrays(PrimitiveType.Lines, 0, 6);
            GL.BindVertexArray(0);
        }

        // ---------- 线框边线 ----------
        // 分解视图下也会绘制：片元着色器只在「拓扑」条带内保留线条
        if (wire || breakdown)
        {
            GL.UseProgram(_sceneProg);
            GL.Uniform1(_uScene["uForceMode"], 2);
            GL.Uniform1(_uScene["uDepthBias"], 0.0009f);
            GL.DepthFunc(DepthFunction.Lequal);
            GL.Enable(EnableCap.Blend);
            GL.BlendFuncSeparate((BlendingFactorSrc)BlendingFactor.SrcAlpha, (BlendingFactorDest)BlendingFactor.OneMinusSrcAlpha, (BlendingFactorSrc)BlendingFactor.One, (BlendingFactorDest)BlendingFactor.OneMinusSrcAlpha);
            bool cs = true;
            // 重新按 CullBackfaces 设置
            GL.Disable(EnableCap.CullFace);
            for (int pi = 0; pi < scene.Parts.Count; pi++)
            {
                PartData part = scene.Parts[pi];
                if (!part.Visible) continue;
                for (int mi = 0; mi < part.Meshes.Count; mi++)
                {
                    MeshData mesh = part.Meshes[mi];
                    if (mesh.WireIndices().Length == 0) continue;
                    GlMesh gm = GetMesh(mesh);
                    if (mesh.CullBackfaces != cs)
                    {
                        cs = mesh.CullBackfaces;
                        if (cs) GL.Enable(EnableCap.CullFace); else GL.Disable(EnableCap.CullFace);
                    }
                    GL.BindVertexArray(gm.Vao);
                    GL.BindBuffer(BufferTarget.ElementArrayBuffer, gm.WireIbo);
                    GL.DrawElements(PrimitiveType.Lines, gm.WireIndexCount, DrawElementsType.UnsignedInt, IntPtr.Zero);
                    GL.BindBuffer(BufferTarget.ElementArrayBuffer, gm.Ibo);
                }
            }
            GL.BindVertexArray(0);
            GL.Disable(EnableCap.Blend);
            GL.Uniform1(_uScene["uDepthBias"], 0f);
            GL.DepthFunc(DepthFunction.Less);
        }

        // ---------- 解析 MSAA ----------
        GL.BindFramebuffer(FramebufferTarget.ReadFramebuffer, _msaaFbo);
        GL.BindFramebuffer(FramebufferTarget.DrawFramebuffer, _resolveFbo);
        GL.BlitFramebuffer(0, 0, width, height, 0, 0, width, height, ClearBufferMask.ColorBufferBit, BlitFramebufferFilter.Nearest);

        // ---------- 色调映射输出 ----------
        GL.BindFramebuffer(FramebufferTarget.Framebuffer, targetFramebuffer);
        GL.Viewport(0, 0, width, height);
        GL.Disable(EnableCap.DepthTest);
        GL.Disable(EnableCap.CullFace);
        GL.Disable(EnableCap.Blend);
        GL.DepthMask(false);
        GL.UseProgram(_tonemapProg);
        GL.ActiveTexture(TextureUnit.Texture0);
        GL.BindTexture(TextureTarget.Texture2D, _resolveTex);
        GL.Uniform1(_uTonemap["uSceneTex"], 0);
        GL.Uniform1(_uTonemap["uExposure"], settings.Exposure);
        GL.Uniform2(_uTonemap["uRes"], (float)width, (float)height);
        GL.Uniform1(_uTonemap["uBreakdown"], breakdown ? 1 : 0);
        GL.Uniform1(_uTonemap["uFocus"], focus);
        GL.Uniform1(_uTonemap["uSlant"], BreakdownLayout.Slant);
        GL.BindVertexArray(_emptyVao);
        GL.DrawArrays(PrimitiveType.Triangles, 0, 3);
        GL.BindVertexArray(0);
        GL.DepthMask(true);
        GL.ActiveTexture(TextureUnit.Texture0);
        GL.BindTexture(TextureTarget.Texture2D, 0);
        GL.UseProgram(0);
    }

    /// <summary>离屏渲染并读回 BGRA 像素（用于截图与自动化测试）。</summary>
    public byte[] RenderToBgra(SceneData scene, OrbitCamera camera, int width, int height, RenderSettings settings)
    {
        width = Math.Max(8, width);
        height = Math.Max(8, height);
        EnsureCapture(width, height);
        Render(scene, camera, width, height, settings, _capFbo);

        GL.BindFramebuffer(FramebufferTarget.ReadFramebuffer, _capFbo);
        GL.ReadBuffer(ReadBufferMode.ColorAttachment0);
        GL.PixelStore(PixelStoreParameter.PackAlignment, 1);
        byte[] rgba = new byte[width * height * 4];
        unsafe
        {
            fixed (byte* p = rgba)
                GL.ReadPixels(0, 0, width, height, PixelFormat.Rgba, PixelType.UnsignedByte, (IntPtr)p);
        }
        byte[] bgra = new byte[width * height * 4];
        for (int y = 0; y < height; y++)
        {
            int src = (height - 1 - y) * width * 4;
            int dst = y * width * 4;
            for (int x = 0; x < width; x++)
            {
                int s = src + x * 4;
                int d = dst + x * 4;
                bgra[d] = rgba[s + 2];
                bgra[d + 1] = rgba[s + 1];
                bgra[d + 2] = rgba[s + 0];
                bgra[d + 3] = 255;
            }
        }
        GL.BindFramebuffer(FramebufferTarget.Framebuffer, 0);
        return bgra;
    }

    private void ApplyMaterial(MaterialData mat, bool useTextures)
    {
        bool albedoOn = useTextures && mat.Albedo != null;
        bool normalOn = useTextures && mat.Normal != null;
        bool metalOn = useTextures && mat.Metallic != null && mat.MetallicFactor > 0.001f;

        GL.ActiveTexture(TextureUnit.Texture0);
        GL.BindTexture(TextureTarget.Texture2D, albedoOn ? GetTexture(mat.Albedo!, srgb: true) : _whiteTex);
        GL.ActiveTexture(TextureUnit.Texture1);
        GL.BindTexture(TextureTarget.Texture2D, normalOn ? GetTexture(mat.Normal!, srgb: false) : _flatNormalTex);
        GL.ActiveTexture(TextureUnit.Texture2);
        GL.BindTexture(TextureTarget.Texture2D, metalOn ? GetTexture(mat.Metallic!, srgb: false) : _whiteTex);

        GL.Uniform1(_uScene["uUseTextures"], useTextures ? 1 : 0);
        GL.Uniform1(_uScene["uHasAlbedo"], albedoOn ? 1 : 0);
        GL.Uniform1(_uScene["uHasNormal"], normalOn ? 1 : 0);
        GL.Uniform1(_uScene["uHasMetal"], metalOn ? 1 : 0);
        GL.Uniform1(_uScene["uHasTangent"], 1);
        GL.Uniform3(_uScene["uBaseColor"], mat.BaseColor.X, mat.BaseColor.Y, mat.BaseColor.Z);
        GL.Uniform1(_uScene["uMetallicFactor"], mat.MetallicFactor);
        GL.Uniform1(_uScene["uMetalChannel"], metalOn ? mat.Metallic!.GetMetalChannel() : 0);
        GL.Uniform1(_uScene["uRoughness"], mat.Roughness);
        GL.Uniform1(_uScene["uCrystal"], mat.IsCrystal ? 1 : 0);
    }

    // =====================================================================
    //  资源上传
    // =====================================================================

    private GlMesh GetMesh(MeshData mesh)
    {
        if (_meshes.TryGetValue(mesh, out GlMesh? gm)) return gm;
        gm = new GlMesh();
        Vertex[] verts = mesh.Vertices;
        int[] idx = mesh.Indices;
        int[] widx = mesh.WireIndices();

        gm.Vao = GL.GenVertexArray();
        gm.Vbo = GL.GenBuffer();
        gm.Ibo = GL.GenBuffer();
        gm.WireIbo = GL.GenBuffer();

        GL.BindVertexArray(gm.Vao);
        GL.BindBuffer(BufferTarget.ArrayBuffer, gm.Vbo);
        unsafe
        {
            fixed (Vertex* p = verts)
                GL.BufferData(BufferTarget.ArrayBuffer, verts.Length * VertexStride, (IntPtr)p, BufferUsageHint.StaticDraw);
        }
        GL.EnableVertexAttribArray(0);
        GL.VertexAttribPointer(0, 3, VertexAttribPointerType.Float, false, VertexStride, IntPtr.Zero);
        GL.EnableVertexAttribArray(1);
        GL.VertexAttribPointer(1, 3, VertexAttribPointerType.Float, false, VertexStride, (IntPtr)12);
        GL.EnableVertexAttribArray(2);
        GL.VertexAttribPointer(2, 2, VertexAttribPointerType.Float, false, VertexStride, (IntPtr)24);
        GL.EnableVertexAttribArray(3);
        GL.VertexAttribPointer(3, 4, VertexAttribPointerType.Float, false, VertexStride, (IntPtr)32);

        GL.BindBuffer(BufferTarget.ElementArrayBuffer, gm.Ibo);
        unsafe
        {
            fixed (int* p = idx)
                GL.BufferData(BufferTarget.ElementArrayBuffer, idx.Length * sizeof(int), (IntPtr)p, BufferUsageHint.StaticDraw);
            fixed (int* p = widx)
            {
                GL.BindBuffer(BufferTarget.ElementArrayBuffer, gm.WireIbo);
                GL.BufferData(BufferTarget.ElementArrayBuffer, widx.Length * sizeof(int), (IntPtr)p, BufferUsageHint.StaticDraw);
            }
        }
        GL.BindBuffer(BufferTarget.ElementArrayBuffer, gm.Ibo);
        GL.BindVertexArray(0);

        gm.IndexCount = idx.Length;
        gm.WireIndexCount = widx.Length;
        _meshes[mesh] = gm;
        return gm;
    }

    private int GetTexture(TextureData tex, bool srgb)
    {
        var cache = srgb ? _texturesSrgb : _texturesLinear;
        if (cache.TryGetValue(tex, out GlTexture? gt)) return gt.Id;

        int id = GL.GenTexture();
        GL.BindTexture(TextureTarget.Texture2D, id);
        GL.PixelStore(PixelStoreParameter.UnpackAlignment, 1);
        PixelInternalFormat internalFormat = srgb
            ? (PixelInternalFormat)0x8C43   // GL_SRGB8_ALPHA8
            : (PixelInternalFormat)0x8058;  // GL_RGBA8

        for (int level = 0; level < tex.Mips.Count; level++)
        {
            MipLevel mip = tex.Mips[level];
            if (mip.Width <= 0 || mip.Height <= 0) continue;
            byte[] px = mip.Pixels;
            int need = mip.Width * mip.Height * 4;
            if (px.Length < need)
            {
                // 数据短于声明尺寸时补齐，避免驱动按 宽×高×4 读取时越界
                byte[] padded = new byte[need];
                System.Buffer.BlockCopy(px, 0, padded, 0, px.Length);
                px = padded;
            }
            unsafe
            {
                fixed (byte* p = px)
                    GL.TexImage2D(TextureTarget.Texture2D, level, internalFormat, mip.Width, mip.Height, 0,
                        PixelFormat.Rgba, PixelType.UnsignedByte, (IntPtr)p);
            }
        }
        GL.TexParameter(TextureTarget.Texture2D, TextureParameterName.TextureMinFilter, (int)TextureMinFilter.LinearMipmapLinear);
        GL.TexParameter(TextureTarget.Texture2D, TextureParameterName.TextureMagFilter, (int)TextureMagFilter.Linear);
        GL.TexParameter(TextureTarget.Texture2D, TextureParameterName.TextureWrapS, (int)TextureWrapMode.Repeat);
        GL.TexParameter(TextureTarget.Texture2D, TextureParameterName.TextureWrapT, (int)TextureWrapMode.Repeat);
        if (_aniso)
            GL.TexParameter(TextureTarget.Texture2D, (TextureParameterName)0x84FE, (float)MaxAnisotropy);

        gt = new GlTexture { Id = id };
        cache[tex] = gt;
        return id;
    }

    private int UploadSolid(byte r, byte g, byte b, byte a, bool srgb)
    {
        int id = GL.GenTexture();
        GL.BindTexture(TextureTarget.Texture2D, id);
        byte[] px = { r, g, b, a };
        PixelInternalFormat internalFormat = srgb ? (PixelInternalFormat)0x8C43 : (PixelInternalFormat)0x8058;
        unsafe
        {
            fixed (byte* p = px)
                GL.TexImage2D(TextureTarget.Texture2D, 0, internalFormat, 1, 1, 0, PixelFormat.Rgba, PixelType.UnsignedByte, (IntPtr)p);
        }
        GL.TexParameter(TextureTarget.Texture2D, TextureParameterName.TextureMinFilter, (int)TextureMinFilter.Nearest);
        GL.TexParameter(TextureTarget.Texture2D, TextureParameterName.TextureMagFilter, (int)TextureMagFilter.Nearest);
        GL.TexParameter(TextureTarget.Texture2D, TextureParameterName.TextureWrapS, (int)TextureWrapMode.Repeat);
        GL.TexParameter(TextureTarget.Texture2D, TextureParameterName.TextureWrapT, (int)TextureWrapMode.Repeat);
        GL.BindTexture(TextureTarget.Texture2D, 0);
        return id;
    }

    private void ClearCache()
    {
        foreach (var gm in _meshes.Values)
        {
            GL.DeleteVertexArray(gm.Vao);
            GL.DeleteBuffer(gm.Vbo);
            GL.DeleteBuffer(gm.Ibo);
            GL.DeleteBuffer(gm.WireIbo);
        }
        _meshes.Clear();
        foreach (var t in _texturesLinear.Values) GL.DeleteTexture(t.Id);
        foreach (var t in _texturesSrgb.Values) GL.DeleteTexture(t.Id);
        _texturesLinear.Clear();
        _texturesSrgb.Clear();
    }

    // =====================================================================
    //  渲染目标管理
    // =====================================================================

    private void EnsureMsaa(int w, int h)
    {
        if (_msaaFbo != 0 && _msaaW == w && _msaaH == h && _msaaSamples == _samples) return;
        DeleteMsaa();
        _msaaW = w;
        _msaaH = h;

        // RGBA16F 优先，失败时退回 RGBA8 / 单采样
        foreach (var (fmt, samples) in new[]
                 {
                     ((int)0x881A, _samples), // RGBA16F
                     ((int)0x8058, _samples), // RGBA8
                     ((int)0x8058, 1),
                 })
        {
            if (TryCreateMsaa(w, h, samples, fmt))
            {
                _msaaSamples = samples;
                _msaaFloat = fmt == 0x881A;
                return;
            }
            DeleteMsaa();
        }
        throw new InvalidOperationException("无法创建 MSAA 渲染目标");
    }

    private bool TryCreateMsaa(int w, int h, int samples, int colorFormat)
    {
        _msaaFbo = GL.GenFramebuffer();
        GL.BindFramebuffer(FramebufferTarget.Framebuffer, _msaaFbo);
        _msaaColor = GL.GenRenderbuffer();
        GL.BindRenderbuffer(RenderbufferTarget.Renderbuffer, _msaaColor);
        GL.RenderbufferStorageMultisample(RenderbufferTarget.Renderbuffer, samples, (RenderbufferStorage)colorFormat, w, h);
        GL.FramebufferRenderbuffer(FramebufferTarget.Framebuffer, FramebufferAttachment.ColorAttachment0, RenderbufferTarget.Renderbuffer, _msaaColor);

        _msaaDepth = GL.GenRenderbuffer();
        GL.BindRenderbuffer(RenderbufferTarget.Renderbuffer, _msaaDepth);
        GL.RenderbufferStorageMultisample(RenderbufferTarget.Renderbuffer, samples, RenderbufferStorage.DepthComponent24, w, h);
        GL.FramebufferRenderbuffer(FramebufferTarget.Framebuffer, FramebufferAttachment.DepthAttachment, RenderbufferTarget.Renderbuffer, _msaaDepth);

        var status = GL.CheckFramebufferStatus(FramebufferTarget.Framebuffer);
        GL.BindFramebuffer(FramebufferTarget.Framebuffer, 0);
        return status == FramebufferErrorCode.FramebufferComplete;
    }

    private void EnsureResolve(int w, int h, bool floatFormat)
    {
        if (_resolveFbo != 0 && _resolveW == w && _resolveH == h && _resolveFloat == floatFormat) return;
        if (_resolveFbo != 0)
        {
            GL.DeleteFramebuffer(_resolveFbo);
            GL.DeleteTexture(_resolveTex);
            _resolveFbo = 0;
            _resolveTex = 0;
        }
        _resolveW = w;
        _resolveH = h;

        // 与 MSAA 颜色缓冲保持相同格式（浮点优先，不支持时退回 RGBA8），
        // 避免 glBlitFramebuffer 因源/目标格式不匹配而失败导致黑屏。
        _resolveFloat = floatFormat;
        if (!TryCreateResolve(w, h, floatFormat) && floatFormat)
        {
            _resolveFloat = false;
            TryCreateResolve(w, h, hdr: false);
        }
    }

    private bool TryCreateResolve(int w, int h, bool hdr)
    {
        _resolveTex = GL.GenTexture();
        GL.BindTexture(TextureTarget.Texture2D, _resolveTex);
        if (hdr)
            GL.TexImage2D(TextureTarget.Texture2D, 0, (PixelInternalFormat)0x881A, w, h, 0, PixelFormat.Rgba, PixelType.HalfFloat, IntPtr.Zero);
        else
            GL.TexImage2D(TextureTarget.Texture2D, 0, PixelInternalFormat.Rgba8, w, h, 0, PixelFormat.Rgba, PixelType.UnsignedByte, IntPtr.Zero);
        GL.TexParameter(TextureTarget.Texture2D, TextureParameterName.TextureMinFilter, (int)TextureMinFilter.Linear);
        GL.TexParameter(TextureTarget.Texture2D, TextureParameterName.TextureMagFilter, (int)TextureMagFilter.Linear);
        GL.TexParameter(TextureTarget.Texture2D, TextureParameterName.TextureWrapS, (int)TextureWrapMode.ClampToEdge);
        GL.TexParameter(TextureTarget.Texture2D, TextureParameterName.TextureWrapT, (int)TextureWrapMode.ClampToEdge);
        GL.BindTexture(TextureTarget.Texture2D, 0);

        _resolveFbo = GL.GenFramebuffer();
        GL.BindFramebuffer(FramebufferTarget.Framebuffer, _resolveFbo);
        GL.FramebufferTexture2D(FramebufferTarget.Framebuffer, FramebufferAttachment.ColorAttachment0, TextureTarget.Texture2D, _resolveTex, 0);
        var status = GL.CheckFramebufferStatus(FramebufferTarget.Framebuffer);
        GL.BindFramebuffer(FramebufferTarget.Framebuffer, 0);
        if (status != FramebufferErrorCode.FramebufferComplete)
        {
            GL.DeleteFramebuffer(_resolveFbo);
            GL.DeleteTexture(_resolveTex);
            _resolveFbo = 0;
            _resolveTex = 0;
            return false;
        }
        return true;
    }

    private void EnsureCapture(int w, int h)
    {
        if (_capFbo != 0 && _capW == w && _capH == h) return;
        if (_capFbo != 0)
        {
            GL.DeleteFramebuffer(_capFbo);
            GL.DeleteRenderbuffer(_capColor);
            GL.DeleteRenderbuffer(_capDepth);
        }
        _capW = w;
        _capH = h;
        _capFbo = GL.GenFramebuffer();
        GL.BindFramebuffer(FramebufferTarget.Framebuffer, _capFbo);
        _capColor = GL.GenRenderbuffer();
        GL.BindRenderbuffer(RenderbufferTarget.Renderbuffer, _capColor);
        GL.RenderbufferStorage(RenderbufferTarget.Renderbuffer, RenderbufferStorage.Rgba8, w, h);
        GL.FramebufferRenderbuffer(FramebufferTarget.Framebuffer, FramebufferAttachment.ColorAttachment0, RenderbufferTarget.Renderbuffer, _capColor);
        _capDepth = GL.GenRenderbuffer();
        GL.BindRenderbuffer(RenderbufferTarget.Renderbuffer, _capDepth);
        GL.RenderbufferStorage(RenderbufferTarget.Renderbuffer, RenderbufferStorage.DepthComponent24, w, h);
        GL.FramebufferRenderbuffer(FramebufferTarget.Framebuffer, FramebufferAttachment.DepthAttachment, RenderbufferTarget.Renderbuffer, _capDepth);
        GL.BindFramebuffer(FramebufferTarget.Framebuffer, 0);
    }

    private void DeleteMsaa()
    {
        if (_msaaFbo != 0) GL.DeleteFramebuffer(_msaaFbo);
        if (_msaaColor != 0) GL.DeleteRenderbuffer(_msaaColor);
        if (_msaaDepth != 0) GL.DeleteRenderbuffer(_msaaDepth);
        _msaaFbo = _msaaColor = _msaaDepth = 0;
    }

    private void DeleteTargets()
    {
        DeleteMsaa();
        if (_resolveFbo != 0) GL.DeleteFramebuffer(_resolveFbo);
        if (_resolveTex != 0) GL.DeleteTexture(_resolveTex);
        _resolveFbo = _resolveTex = 0;
        if (_capFbo != 0) GL.DeleteFramebuffer(_capFbo);
        if (_capColor != 0) GL.DeleteRenderbuffer(_capColor);
        if (_capDepth != 0) GL.DeleteRenderbuffer(_capDepth);
        _capFbo = _capColor = _capDepth = 0;
    }

    // =====================================================================
    //  着色器编译
    // =====================================================================

    private string Header => _isEs
        ? "#version 300 es\nprecision highp float;\nprecision highp int;\nprecision highp sampler2D;\n"
        : "#version 330 core\n";

    private int BuildProgram(string vsBody, string fsBody)
    {
        int vs = Compile(ShaderType.VertexShader, Header + vsBody);
        int fs = Compile(ShaderType.FragmentShader, Header + fsBody);
        int prog = GL.CreateProgram();
        GL.AttachShader(prog, vs);
        GL.AttachShader(prog, fs);
        GL.LinkProgram(prog);
        GL.GetProgram(prog, GetProgramParameterName.LinkStatus, out int ok);
        string log = GL.GetProgramInfoLog(prog) ?? "";
        GL.DeleteShader(vs);
        GL.DeleteShader(fs);
        if (ok == 0)
        {
            GL.DeleteProgram(prog);
            throw new InvalidOperationException("着色器链接失败：" + log);
        }
        return prog;
    }

    private static int Compile(ShaderType type, string src)
    {
        int sh = GL.CreateShader(type);
        // 使用数组 + 显式长度重载，避免不同后端对字符串长度处理不一致
        string[] sources = { src };
        GL.ShaderSource(sh, 1, sources, (int[]?)null);
        GL.CompileShader(sh);
        GL.GetShader(sh, ShaderParameter.CompileStatus, out int ok);
        if (ok == 0)
        {
            string log = GL.GetShaderInfoLog(sh) ?? "";
            try { System.IO.File.WriteAllText("/tmp/failed_shader.glsl", src); } catch { }
            GL.DeleteShader(sh);
            throw new InvalidOperationException($"着色器编译失败（{type}）：{log}");
        }
        return sh;
    }

    // =====================================================================
    //  GLSL 源码
    // =====================================================================

    private const string SceneVs = @"
layout(location=0) in vec3 aPos;
layout(location=1) in vec3 aNormal;
layout(location=2) in vec2 aUV;
layout(location=3) in vec4 aTangent;

uniform mat4 uViewProj;
uniform float uDepthBias;

out vec3 vWorldPos;
out vec3 vNormal;
out vec4 vTangent;
out vec2 vUV;

void main() {
    vWorldPos = aPos;
    vNormal = aNormal;
    vTangent = aTangent;
    vUV = aUV;
    gl_Position = uViewProj * vec4(aPos, 1.0);
    gl_Position.z -= uDepthBias * gl_Position.w;
}
";

    private const string SceneFs = @"
in vec3 vWorldPos;
in vec3 vNormal;
in vec4 vTangent;
in vec2 vUV;
out vec4 outColor;

uniform vec3 uCamPos;
uniform vec3 uKeyDir, uKeyCol, uFillDir, uFillCol, uRimDir, uRimCol;
uniform vec3 uKeyPos;
uniform float uLightFocus;
uniform vec3 uSkyAmb, uGroundAmb;
uniform vec3 uLightMul;
uniform vec3 uBaseColor;
uniform float uMetallicFactor;
uniform int uMetalChannel;
uniform float uRoughness;
uniform int uCrystal;
uniform int uUseTextures;
uniform int uHasAlbedo, uHasNormal, uHasMetal, uHasTangent;
uniform int uForceMode;
uniform int uBreakdown;
uniform int uFocus;
uniform vec2 uViewport;
uniform float uSlant;
uniform sampler2D uAlbedoTex, uNormalTex, uMetalTex;

// uFocus >= 0: fullscreen single material channel; -1: slanted strips (0..4 channels, 5 = final render)
int breakdownBand() {
    if (uFocus >= 0) return uFocus;
    vec2 sc = gl_FragCoord.xy / uViewport;
    float v = 1.0 - sc.y;
    float t = sc.x - (v - 0.5) * uSlant;
    return clamp(int(floor(t * 6.0)), 0, 5);
}

void addLight(vec3 N, vec3 V, float ndv, vec3 f0, vec3 diffuseAlbedo, vec3 L, vec3 lightCol, inout vec3 color) {
    float ndl = dot(N, L);
    if (ndl <= 0.0) return;
    vec3 H = L + V;
    float hlen = length(H);
    if (hlen < 1e-8) return;
    H /= hlen;
    float ndh = max(dot(N, H), 0.0);
    float vdh = max(dot(V, H), 0.0);

    float a = uRoughness * uRoughness;
    float a2 = a * a;
    float d = ndh * ndh * (a2 - 1.0) + 1.0;
    float D = a2 / (3.14159265 * d * d + 1e-6);

    float k = (uRoughness + 1.0) * (uRoughness + 1.0) / 8.0;
    float G = (ndv / (ndv * (1.0 - k) + k)) * (ndl / (ndl * (1.0 - k) + k));

    float fres = pow(1.0 - vdh, 5.0);
    vec3 F = f0 + (vec3(1.0) - f0) * fres;

    vec3 diff = (vec3(1.0) - F) * diffuseAlbedo * (ndl / 3.14159265);
    vec3 spec = F * (D * G / (4.0 * ndv * ndl + 1e-4) * ndl);
    color += (diff + spec) * lightCol;
}

vec3 studioEnv(vec3 r, float rough) {
    vec3 zenith = vec3(0.58, 0.65, 0.75);
    vec3 horizon = vec3(0.36, 0.38, 0.42);
    vec3 ground = vec3(0.09, 0.09, 0.095);
    vec3 c = r.y >= 0.0
        ? mix(horizon, zenith, pow(r.y, 0.55))
        : mix(horizon * 0.5, ground, pow(-r.y, 0.5));

    float sharp = 1.0 - rough;
    float kd = max(dot(r, uKeyDir), 0.0);
    c += vec3(1.0, 0.95, 0.86) * (pow(kd, 6.0 + 70.0 * sharp) * (0.35 + 1.15 * sharp));

    float fd = max(dot(r, uFillDir), 0.0);
    c += vec3(0.55, 0.72, 1.0) * (pow(fd, 8.0 + 40.0 * sharp) * 0.38);

    float rd = max(dot(r, uRimDir), 0.0);
    c += vec3(0.82, 0.90, 1.0) * (pow(rd, 6.0 + 40.0 * sharp) * 0.45);
    return c;
}

void main() {
    if (uForceMode == 1) {
        // solid fill color for wireframe mode (dark backdrop, same as CPU renderer)
        outColor = vec4(24.0 / 255.0, 28.0 / 255.0, 32.0 / 255.0, 1.0);
        return;
    }
    if (uForceMode == 2) {
        if (uBreakdown == 1) {
            // breakdown view: wire lines are only shown inside the topology channel (index 4)
            if (breakdownBand() != 4) discard;
            outColor = vec4(pow(vec3(20.0, 22.0, 26.0) / 255.0, vec3(2.2)), 0.92);
            return;
        }
        // pre-compensated for exposure/tonemap so wire edges land near sRGB(150,235,175)
        outColor = vec4(0.24, 1.10, 0.40, 0.52);
        return;
    }

    vec3 N = vNormal;
    float nlen = length(N);
    if (nlen < 1e-8) discard;
    N /= nlen;
    if (!gl_FrontFacing) N = -N;

    vec3 normalRaw = N * 0.5 + 0.5;
    // DS3 packs gloss (1 - roughness) into the normal map's blue channel, so the
    // material's fallback roughness is only used when no normal map is bound.
    float gloss = 1.0 - clamp(uRoughness, 0.06, 1.0);
    if (uUseTextures == 1 && uHasNormal == 1) {
        vec3 nt = texture(uNormalTex, vUV).xyz;
        gloss = nt.z;
        float nx = nt.x * 2.0 - 1.0;
        float ny = nt.y * 2.0 - 1.0;
        float nz2 = 1.0 - nx * nx - ny * ny;
        float nz = nz2 > 0.0 ? sqrt(nz2) : 0.0;
        // tangent-space normal with the Z rebuilt from RG (B is gloss, not Z)
        normalRaw = vec3(nt.x, nt.y, nz * 0.5 + 0.5);
        if (uHasTangent == 1) {
            vec3 t = vTangent.xyz;
            t -= N * dot(N, t);
            if (dot(t, t) > 1e-8) {
                t = normalize(t);
                float handed = vTangent.w < 0.0 ? -1.0 : 1.0;
                vec3 b = cross(N, t) * handed;
                vec3 nv = t * nx + b * ny + N * nz;
                float l = length(nv);
                if (l > 1e-6) N = nv / l;
            }
        }
    }

    vec3 albedo;
    if (uUseTextures == 1 && uHasAlbedo == 1) {
        vec4 a = texture(uAlbedoTex, vUV);
        if (a.a < 0.04) discard;
        albedo = a.rgb; // SRGB8_ALPHA8 is decoded by hardware, already linear
    } else {
        albedo = uBaseColor;
    }

    float metallic = uMetallicFactor;
    if (uUseTextures == 1 && uHasMetal == 1) {
        // DS3 原版 _m 为 BC4 单通道（读 R）；MOD 的 RGB 灰度图同样读 R，
        // 若作者把灰度数据放在其他通道，由 CPU 端检测后通过 uMetalChannel 指定。
        vec4 mt = texture(uMetalTex, vUV);
        float mv = uMetalChannel == 1 ? mt.g : uMetalChannel == 2 ? mt.b : uMetalChannel == 3 ? mt.a : mt.r;
        metallic *= mv;
    }
    metallic = clamp(metallic, 0.0, 1.0);
    gloss = clamp(gloss, 0.0, 1.0);
    float rough = clamp(1.0 - gloss, 0.06, 1.0);

    if (uBreakdown == 1) {
        int band = breakdownBand();
        if (band < 5) {
            // unlit channel swatches, pre-encoded for the tonemap bypass
            vec3 c;
            if (band == 0) c = normalRaw;
            else if (band == 1) c = pow(max(albedo, vec3(0.0)), vec3(1.0 / 2.2));
            else if (band == 2) c = vec3(metallic);
            else if (band == 3) c = vec3(gloss);
            else {
                // topology: light grey surface with soft half-lambert form shading; dark edges come from the wire pass
                float sh = 0.5 + 0.5 * dot(N, normalize(vec3(0.25, 0.80, -0.45)));
                c = mix(vec3(0.37, 0.38, 0.40), vec3(0.72, 0.73, 0.75), clamp(sh, 0.0, 1.0));
            }
            outColor = vec4(pow(clamp(c, 0.0, 1.0), vec3(2.2)), 1.0);
            return;
        }
        // band 5 is the original shaded render: continue with the normal PBR path below
    }

    if (metallic > 0.5) albedo = min(albedo * 1.18 + vec3(0.015), vec3(1.0));

    vec3 V = uCamPos - vWorldPos;
    float vlen = length(V);
    if (vlen < 1e-8) discard;
    V /= vlen;

    float ndv = max(dot(N, V), 0.001);
    vec3 f0 = mix(vec3(0.04), albedo, metallic);
    vec3 diffuseAlbedo = albedo * (1.0 - metallic);

    vec3 color = vec3(0.0);
    vec3 keyL = uKeyDir;
    float keyAtten = 1.0;
    if (uLightFocus > 0.001) {
        vec3 toLight = uKeyPos - vWorldPos;
        float tlen = length(toLight);
        if (tlen > 1e-6) keyL = toLight / tlen;
        float cosCone = dot(keyL, uKeyDir);
        float inner = cos(radians(mix(55.0, 12.0, uLightFocus)));
        float outer = cos(radians(mix(110.0, 26.0, uLightFocus)));
        float cone = smoothstep(outer, inner, cosCone);
        keyAtten = mix(1.0, cone, uLightFocus);
    }
    addLight(N, V, ndv, f0, diffuseAlbedo, keyL, uKeyCol * keyAtten, color);
    addLight(N, V, ndv, f0, diffuseAlbedo, uFillDir, uFillCol, color);
    addLight(N, V, ndv, f0, diffuseAlbedo, uRimDir, uRimCol, color);

    vec3 amb = diffuseAlbedo * mix(uGroundAmb, uSkyAmb, N.y * 0.5 + 0.5);
    color += amb;

    vec3 R = reflect(-V, N);
    vec3 env = studioEnv(R, rough) * uLightMul;
    vec3 fEnv = f0 + (max(vec3(1.0 - rough), f0) - f0) * pow(1.0 - ndv, 5.0);
    color += env * fEnv * (1.05 + 0.55 * (1.0 - rough));

    if (uCrystal == 1) {
        float fres = pow(1.0 - ndv, 3.0);
        color += vec3(0.05, 0.12, 0.24) * (0.10 + fres * 1.1);
    }

    outColor = vec4(max(color, vec3(0.0)), 1.0);
}
";

    private const string GridVs = @"
layout(location=0) in vec3 aPos;
uniform mat4 uViewProj;
out vec3 vWorldPos;
void main() {
    vWorldPos = aPos;
    gl_Position = uViewProj * vec4(aPos, 1.0);
}
";

    private const string GridFs = @"
in vec3 vWorldPos;
out vec4 outColor;
uniform vec3 uCamPos;
uniform vec3 uTarget;
uniform float uExtent;

float gridMask(vec2 p, float scale) {
    vec2 c = p / scale;
    vec2 w = max(fwidth(c), vec2(1e-6));
    vec2 f = abs(fract(c - 0.5) - 0.5) / w;
    return 1.0 - clamp(min(f.x, f.y), 0.0, 1.0);
}

void main() {
    vec2 p = vWorldPos.xz;
    if (abs(p.x) > uExtent || abs(p.y) > uExtent) discard;

    float d = length(p - uTarget.xz);
    float fade = clamp(1.16 - d * 0.085, 0.0, 1.0);
    if (fade <= 0.004) discard;

    float minor = gridMask(p, 0.25);
    float major = gridMask(p, 1.0);
    float axisX = 1.0 - clamp(abs(p.x) / max(fwidth(p.x) * 1.7, 1e-6), 0.0, 1.0);
    float axisZ = 1.0 - clamp(abs(p.y) / max(fwidth(p.y) * 1.7, 1e-6), 0.0, 1.0);
    float axis = max(axisX, axisZ);

    // linear colors pre-brightened so ACES + gamma lands on the target sRGB values
    vec3 minorCol = vec3(0.010, 0.66, 0.076);
    vec3 majorCol = vec3(0.048, 1.07, 0.153);
    vec3 axisCol = vec3(1.15, 1.01, 0.011);

    vec3 c = mix(minorCol, majorCol, major);
    c = mix(c, axisCol, axis);
    float a = max(max(minor * 0.62, major * 0.92), axis);
    a *= fade;
    outColor = vec4(c * a, a);
}
";

    private const string TonemapVs = @"
out vec2 vUV;
void main() {
    vec2 p = vec2(float((gl_VertexID << 1) & 2), float(gl_VertexID & 2));
    // fullscreen triangle: NDC spans -1..3, and uv inside the screen maps to 0..1
    vUV = p;
    gl_Position = vec4(p * 2.0 - 1.0, 0.0, 1.0);
}
";

    private const string TonemapFs = @"
in vec2 vUV;
out vec4 outColor;
uniform sampler2D uSceneTex;
uniform float uExposure;
uniform vec2 uRes;
uniform int uBreakdown;
uniform int uFocus;
uniform float uSlant;

int breakdownBand() {
    if (uFocus >= 0) return uFocus;
    float v = 1.0 - vUV.y;
    float t = vUV.x - (v - 0.5) * uSlant;
    return clamp(int(floor(t * 6.0)), 0, 5);
}

float acesChannel(float v) {
    if (v < 0.0) v = 0.0;
    return clamp((v * (2.51 * v + 0.03)) / (v * (2.43 * v + 0.59) + 0.14), 0.0, 1.0);
}

void main() {
    vec4 s = texture(uSceneTex, vUV);
    float a = clamp(s.a, 0.0, 1.0);
    vec3 lin = s.rgb / max(a, 1e-4);
    vec3 disp;
    if (uBreakdown == 1 && (uFocus >= 0 || breakdownBand() < 5)) {
        // breakdown channels bypass exposure / ACES and are displayed as authored sRGB
        disp = pow(clamp(lin, 0.0, 1.0), vec3(1.0 / 2.2));
    } else {
        lin = max(lin, vec3(0.0)) * uExposure;
        vec3 tm = vec3(acesChannel(lin.r), acesChannel(lin.g), acesChannel(lin.b));
        disp = pow(tm, vec3(1.0 / 2.2));
    }

    // vertical background gradient (brighter on top): sRGB (59,62,67) -> (37,39,42)
    float t = clamp(1.0 - vUV.y, 0.0, 1.0);
    float sm = t * t * (3.0 - 2.0 * t);
    vec3 bg = mix(vec3(59.0, 62.0, 67.0) / 255.0, vec3(37.0, 39.0, 42.0) / 255.0, sm);

    outColor = vec4(mix(bg, disp, a), 1.0);
}
";

    private const string LineVs = @"
layout(location=0) in vec3 aPos;
layout(location=1) in vec3 aColor;
uniform mat4 uViewProj;
out vec3 vCol;
void main() {
    vCol = aColor;
    gl_Position = uViewProj * vec4(aPos, 1.0);
}
";

    private const string LineFs = @"
in vec3 vCol;
out vec4 outColor;
void main() {
    outColor = vec4(vCol, 1.0);
}
";
}

internal static class MeshDataExtensions
{
    private static readonly System.Runtime.CompilerServices.ConditionalWeakTable<MeshData, int[]> Cache = new();

    /// <summary>把三角形索引展开为线框边索引（每条边 2 个点）。</summary>
    public static int[] WireIndices(this MeshData mesh)
    {
        if (Cache.TryGetValue(mesh, out int[]? cached)) return cached;
        int[] idx = mesh.Indices;
        int tris = idx.Length / 3;
        var w = new int[tris * 6];
        for (int t = 0; t < tris; t++)
        {
            int a = idx[t * 3], b = idx[t * 3 + 1], c = idx[t * 3 + 2];
            int o = t * 6;
            w[o] = a; w[o + 1] = b;
            w[o + 2] = b; w[o + 3] = c;
            w[o + 4] = c; w[o + 5] = a;
        }
        Cache.Add(mesh, w);
        return w;
    }
}
