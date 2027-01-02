using System.Runtime.CompilerServices;
using BCnEncoder.Decoder;
using BCnEncoder.Shared;

namespace DSModelViewer.Core;

/// <summary>单个 mip 层级的 RGBA8 像素数据（行优先，左上角为原点）。</summary>
public sealed class MipLevel
{
    public int Width;
    public int Height;
    public byte[] Pixels = Array.Empty<byte>();
}

/// <summary>解码后的贴图，自带按 2 的幂缩减的 mip 链。</summary>
public sealed class TextureData
{
    public string Name = "";
    public List<MipLevel> Mips = new();
    public bool HasAlpha;

    public int Width => Mips[0].Width;
    public int Height => Mips[0].Height;
    public int MipCount => Mips.Count;

    // 金属度贴图采样通道缓存：-1 未检测，0=R 1=G 2=B 3=A。
    private int _metalChannel = -1;

    /// <summary>
    /// 金属度贴图应读取的通道。DS3 原版 _m 是 BC4 单通道（只有 R 有数据），
    /// 但不少 MOD 作者会直接塞一张完整 RGB/RGBA 灰度图：RGB 三个通道相同（读 R 即可），
    /// 也有人把灰度图只填在 G / B / A 里。这里按内容自动选择：
    /// 优先 R；若 R 是空的（无变化且接近 0/255）则回退到有变化的 G → B → A。
    /// </summary>
    public int GetMetalChannel()
    {
        if (_metalChannel >= 0) return _metalChannel;
        _metalChannel = DetectMetalChannel();
        return _metalChannel;
    }

    private int DetectMetalChannel()
    {
        if (Mips.Count == 0) return 0;
        MipLevel mip = Mips[0];
        int w = mip.Width, h = mip.Height;
        byte[] px = mip.Pixels;
        long n = (long)w * h;
        if (n <= 0 || px.Length < 4) return 0;

        int[] min = { 255, 255, 255, 255 };
        int[] max = { 0, 0, 0, 0 };
        // 大图抽样检测，避免每次打开模型都全图扫描
        long step = Math.Max(1, n / 4096);
        for (long k = 0; k < n; k += step)
        {
            int i = (int)(k * 4);
            if (i + 3 >= px.Length) break;
            for (int c = 0; c < 4; c++)
            {
                int v = px[i + c];
                if (v < min[c]) min[c] = v;
                if (v > max[c]) max[c] = v;
            }
        }

        bool Varies(int c) => max[c] - min[c] > 2;

        // 标准情况：R 通道本身有数据（BC4 或 R=G=B 的灰度 RGB 图）
        if (Varies(0)) return 0;

        // R 没有变化：若 R 是常量 0，优先找有变化的 G / B / A；
        // 若 R 是常量 255（整片金属）但别的通道有变化，则可能是把遮罩放进了别的通道。
        for (int c = 1; c < 4; c++)
            if (Varies(c)) return c;

        // 所有通道都没有变化：选最有可能承载常量灰度值的通道（R 有非零值就用 R）
        if (max[0] > 4 || min[0] < 251) return 0;
        for (int c = 1; c < 4; c++)
            if (max[c] > 4 && min[c] < 251) return c;
        return 0;
    }

    public void Sample(int level, float u, float v, out float r, out float g, out float b, out float a)
    {
        level = Math.Clamp(level, 0, Mips.Count - 1);
        MipLevel mip = Mips[level];
        int w = mip.Width, h = mip.Height;
        byte[] px = mip.Pixels;

        u -= MathF.Floor(u);
        v -= MathF.Floor(v);

        float x = u * w - 0.5f;
        float y = v * h - 0.5f;
        int x0 = (int)MathF.Floor(x);
        int y0 = (int)MathF.Floor(y);
        float fx = x - x0;
        float fy = y - y0;

        int x1 = x0 + 1, y1 = y0 + 1;
        if ((w & (w - 1)) == 0)
        {
            x0 &= w - 1;
            x1 &= w - 1;
        }
        else
        {
            x0 = ((x0 % w) + w) % w;
            x1 = ((x1 % w) + w) % w;
        }
        if ((h & (h - 1)) == 0)
        {
            y0 &= h - 1;
            y1 &= h - 1;
        }
        else
        {
            y0 = ((y0 % h) + h) % h;
            y1 = ((y1 % h) + h) % h;
        }

        int i00 = (y0 * w + x0) * 4;
        int i10 = (y0 * w + x1) * 4;
        int i01 = (y1 * w + x0) * 4;
        int i11 = (y1 * w + x1) * 4;

        float w00 = (1 - fx) * (1 - fy);
        float w10 = fx * (1 - fy);
        float w01 = (1 - fx) * fy;
        float w11 = fx * fy;

        const float inv = 1f / 255f;
        r = (px[i00] * w00 + px[i10] * w10 + px[i01] * w01 + px[i11] * w11) * inv;
        g = (px[i00 + 1] * w00 + px[i10 + 1] * w10 + px[i01 + 1] * w01 + px[i11 + 1] * w11) * inv;
        b = (px[i00 + 2] * w00 + px[i10 + 2] * w10 + px[i01 + 2] * w01 + px[i11 + 2] * w11) * inv;
        a = (px[i00 + 3] * w00 + px[i10 + 3] * w10 + px[i01 + 3] * w01 + px[i11 + 3] * w11) * inv;
    }
}

/// <summary>DDS / TPF 贴图解码。支持 BC1~BC5、BC7（DS3 常见格式）。</summary>
public static class DdsDecoder
{
    // 预览用贴图最大边长，避免 2K/4K 贴图拖慢 CPU 光栅化。
    private const int MaxPreviewSize = 1024;

    public static bool LooksLikeDds(byte[] data) =>
        data.Length >= 128 && data[0] == 'D' && data[1] == 'D' && data[2] == 'S' && data[3] == ' ';

    public static TextureData? TryDecodeDds(byte[] data, string name, out string? error)
    {
        error = null;
        try
        {
            if (!LooksLikeDds(data))
            {
                error = "不是有效的 DDS 数据";
                return null;
            }

            int height = BitConverter.ToInt32(data, 12);
            int width = BitConverter.ToInt32(data, 16);
            if (width <= 0 || height <= 0 || width > 16384 || height > 16384)
            {
                error = $"贴图尺寸异常（{width}x{height}）";
                return null;
            }

            byte[] fourccBytes = new byte[4];
            Buffer.BlockCopy(data, 84, fourccBytes, 0, 4);
            string fourcc = System.Text.Encoding.ASCII.GetString(fourccBytes);
            bool dx10 = fourcc == "DX10";
            int dataOffset = dx10 ? 148 : 128;
            if (data.Length <= dataOffset)
            {
                error = "DDS 数据不完整";
                return null;
            }

            uint dxgi = dx10 ? BitConverter.ToUInt32(data, 128) : 0;
            CompressionFormat format;
            if (dx10)
            {
                format = dxgi switch
                {
                    70 or 71 or 72 => CompressionFormat.Bc1WithAlpha, // BC1 UNORM / SRGB
                    73 or 74 or 75 => CompressionFormat.Bc2,
                    76 or 77 or 78 => CompressionFormat.Bc3,
                    79 or 80 or 81 => CompressionFormat.Bc4,
                    82 or 83 or 84 => CompressionFormat.Bc5,
                    97 or 98 or 99 => CompressionFormat.Bc7,
                    _ => CompressionFormat.Unknown,
                };
            }
            else
            {
                format = fourcc switch
                {
                    "DXT1" => CompressionFormat.Bc1WithAlpha,
                    "DXT3" => CompressionFormat.Bc2,
                    "DXT5" => CompressionFormat.Bc3,
                    "ATI1" or "BC4U" or "BC4S" => CompressionFormat.Bc4,
                    "ATI2" or "BC5U" or "BC5S" => CompressionFormat.Bc5,
                    _ => CompressionFormat.Unknown,
                };
            }

            if (format == CompressionFormat.Unknown)
            {
                error = dx10 ? $"不支持的 DDS DXGI 格式 {dxgi}" : $"不支持的 DDS 压缩格式 {fourcc}";
                return null;
            }

            byte[] blockData = new byte[data.Length - dataOffset];
            Buffer.BlockCopy(data, dataOffset, blockData, 0, blockData.Length);

            var decoder = new BcDecoder();
            ColorRgba32[] pixels = decoder.DecodeRaw(blockData, width, height, format);

            var rgba = new byte[width * height * 4];
            bool hasAlpha = false;
            for (int i = 0; i < pixels.Length; i++)
            {
                ColorRgba32 p = pixels[i];
                rgba[i * 4] = p.r;
                rgba[i * 4 + 1] = p.g;
                rgba[i * 4 + 2] = p.b;
                rgba[i * 4 + 3] = p.a;
                if (p.a < 250) hasAlpha = true;
            }

            while (Math.Max(width, height) > MaxPreviewSize)
            {
                DownsampleHalf(ref rgba, ref width, ref height);
            }

            var tex = new TextureData { Name = name, HasAlpha = hasAlpha };
            var top = new MipLevel { Width = width, Height = height, Pixels = rgba };
            tex.Mips.Add(top);

            int cw = width, ch = height;
            byte[] cur = rgba;
            while (cw > 1 || ch > 1)
            {
                int nw = Math.Max(1, cw / 2);
                int nh = Math.Max(1, ch / 2);
                byte[] next = DownsampleBox(cur, cw, ch, nw, nh);
                tex.Mips.Add(new MipLevel { Width = nw, Height = nh, Pixels = next });
                cur = next;
                cw = nw;
                ch = nh;
            }
            return tex;
        }
        catch (Exception ex)
        {
            error = ex.Message;
            return null;
        }
    }

    private static void DownsampleHalf(ref byte[] rgba, ref int width, ref int height)
    {
        int nw = Math.Max(1, width / 2);
        int nh = Math.Max(1, height / 2);
        rgba = DownsampleBox(rgba, width, height, nw, nh);
        width = nw;
        height = nh;
    }

    private static byte[] DownsampleBox(byte[] src, int sw, int sh, int dw, int dh)
    {
        byte[] dst = new byte[dw * dh * 4];
        for (int y = 0; y < dh; y++)
        {
            int sy0 = y * sh / dh;
            int sy1 = Math.Max(sy0 + 1, (y + 1) * sh / dh);
            for (int x = 0; x < dw; x++)
            {
                int sx0 = x * sw / dw;
                int sx1 = Math.Max(sx0 + 1, (x + 1) * sw / dw);
                int r = 0, g = 0, b = 0, a = 0, n = 0;
                for (int sy = sy0; sy < sy1; sy++)
                {
                    int row = sy * sw * 4;
                    for (int sx = sx0; sx < sx1; sx++)
                    {
                        int i = row + sx * 4;
                        r += src[i];
                        g += src[i + 1];
                        b += src[i + 2];
                        a += src[i + 3];
                        n++;
                    }
                }
                int o = (y * dw + x) * 4;
                dst[o] = (byte)(r / n);
                dst[o + 1] = (byte)(g / n);
                dst[o + 2] = (byte)(b / n);
                dst[o + 3] = (byte)(a / n);
            }
        }
        return dst;
    }
}
