// Runs DLSS super resolution over a still or evenly panning picture with any order of jitter positions, and saves the
// brightness DLSS shows frame by frame. It answers which order leaves the picture steadiest and sharpest with the real
// model, without the wind, the fog and the exposure of the running game. The picture can also be half faded the way the game
// fades things, by a pattern of holes, through which another part of the picture shows.
//
// usage: dlss_replay.exe <folder with nvngx_dlss.dll> <job folder> <orders file>
// tools/dlss_bench/replay.py writes the job and reads the results:
//   picture.bin  Header, the areas to save, which sample is nearest to each place in a pixel, then the sample frames: full
//                size frames of the same picture (R11G11B10 float) whose samples lie at different places in the pixel
//   orders file  a line per order: name, SR preset, render width and height, frames to run first, frames to save, how far the
//                picture moves per frame (output pixels), how much of it is there (1: no holes), the file with the holes ("-":
//                none), the file with frames of the game to take instead ("-": none), then the jitter offsets, x and y in
//                render pixels (repeated)
//   holes        8x8 bytes per frame (repeated): a render pixel is a hole if its byte / 255 reaches what is there
//   frames       frames of the render size (R11G11B10 float; repeated), and optionally as many of depth (float)
// Per order <name>.bin gets log2 of the exposed brightness (float): saved frames x all pixels of the areas.
// SPDX-License-Identifier: MIT

#include "device.hpp"

#include <immintrin.h>

#include <algorithm>
#include <cmath>
#include <cstring>
#include <execution>
#include <fstream>
#include <iterator>
#include <numeric>
#include <sstream>
#include <string>
#include <vector>

using namespace bench;

namespace {

struct Header {
  uint32_t magic, frames, width, height, cells, areas;
  float exposure;
  int32_t behind[2];  // how far away the part is that shows through the holes, output pixels
};
constexpr uint32_t kMagic = 0x32414C50;  // "PLA2"
constexpr uint32_t kSide = 8, kTexels = kSide * kSide;

struct Area {
  uint32_t x, y, width, height;  // output pixels
};

struct Sample {
  int32_t frame, dx, dy;  // in the pixel dx, dy away
};

struct Order {
  std::string name;
  int preset = 13;
  uint32_t width = 0, height = 0;
  int first = 256, saved = 128;
  float pan[2] = {0, 0};
  float strength = 1;
  std::vector<uint8_t> holes;  // kTexels per frame
  std::vector<uint32_t> frames, depths;  // of the game, width x height each
  std::vector<float> jitter;   // x, y per step
};

// Frame `i` of the game's, repeated, into rows of `pitch` texels.
void CopyFrame(const Order& order, const std::vector<uint32_t>& frames, size_t i, uint32_t* out, size_t pitch) {
  const uint32_t* from = frames.data() + i * order.width * order.height % frames.size();
  for (uint32_t y = 0; y < order.height; ++y, from += order.width) std::memcpy(out + y * pitch, from, order.width * sizeof(*out));
}

// The picture as point samples: every place has the value of the nearest sample.
struct Picture {
  Header header = {};
  std::vector<Area> areas;
  std::vector<Sample> nearest;  // cells x cells per output pixel
  std::vector<uint32_t> texels;

  bool Read(const std::string& path) {
    std::ifstream file(path, std::ios::binary);
    const auto read = [&](auto* to, size_t count) {
      file.read(reinterpret_cast<char*>(to), static_cast<std::streamsize>(count * sizeof(*to)));
    };
    read(&header, 1);
    if (!file || header.magic != kMagic || header.frames == 0 || header.frames > 256 || header.areas == 0 ||
        header.areas > 256 || header.cells == 0 || header.cells > 256 || header.width > 8192 || header.height > 8192)
      return false;
    areas.resize(header.areas);
    read(areas.data(), areas.size());
    nearest.resize(static_cast<size_t>(header.cells) * header.cells);
    read(nearest.data(), nearest.size());
    texels.resize(static_cast<size_t>(header.width) * header.height * header.frames);
    read(texels.data(), texels.size());
    return static_cast<bool>(file) &&
           std::all_of(areas.begin(), areas.end(),
                       [&](const Area& a) { return a.x + a.width <= header.width && a.y + a.height <= header.height; }) &&
           std::all_of(nearest.begin(), nearest.end(), [&](const Sample& s) {
             return s.frame >= 0 && s.frame < static_cast<int32_t>(header.frames) && std::abs(s.dx) <= 1 && std::abs(s.dy) <= 1;
           });
  }

  // What the game would render for step `i` of the order, after the picture moved by `moved` output pixels, into rows of
  // `pitch` texels.
  void Render(const Order& order, size_t i, const double* moved, uint32_t* out, size_t pitch) const {
    if (!order.frames.empty()) return CopyFrame(order, order.frames, i, out, pitch);
    const float* const jitter = order.jitter.data() + i * 2 % order.jitter.size();
    const uint8_t* const holes = order.holes.empty() ? nullptr : order.holes.data() + i * kTexels % order.holes.size();
    struct Place {
      int32_t cell, pixel[3];  // pixel - 1, pixel, pixel + 1, inside the picture
    };
    const auto places = [&](uint32_t size, uint32_t full, float offset, double move) {
      std::vector<Place> result(size);
      for (uint32_t i = 0; i < size; ++i) {
        const double at = (i + 0.5 - offset) * full / size - move, pixel = std::floor(at);
        result[i].cell = std::min(static_cast<int32_t>((at - pixel) * header.cells), static_cast<int32_t>(header.cells) - 1);
        for (int d = 0; d < 3; ++d)
          result[i].pixel[d] = std::clamp(static_cast<int32_t>(pixel) + d - 1, 0, static_cast<int32_t>(full) - 1);
      }
      return result;
    };
    std::vector<Place> columns[2], rows[2];  // of the picture, and of what is behind it
    for (int layer = 0; layer < (holes != nullptr ? 2 : 1); ++layer) {
      columns[layer] = places(order.width, header.width, jitter[0], moved[0] - layer * header.behind[0]);
      rows[layer] = places(order.height, header.height, jitter[1], moved[1] - layer * header.behind[1]);
    }
    std::vector<uint32_t> numbers(order.height);
    std::iota(numbers.begin(), numbers.end(), 0u);
    const size_t frame_size = static_cast<size_t>(header.width) * header.height;
    std::for_each(std::execution::par, numbers.begin(), numbers.end(), [&](uint32_t y) {
      uint32_t* to = out + y * pitch;
      for (uint32_t x = 0; x < order.width; ++x) {
        const int layer = holes != nullptr && holes[y % kSide * kSide + x % kSide] >= order.strength * 255.0f ? 1 : 0;
        const Place &column = columns[layer][x], &row = rows[layer][y];
        const Sample& s = nearest[static_cast<size_t>(row.cell) * header.cells + column.cell];
        *to++ = texels[s.frame * frame_size + static_cast<size_t>(row.pixel[s.dy + 1]) * header.width + column.pixel[s.dx + 1]];
      }
    });
  }
};

std::vector<uint8_t> ReadBytes(const std::string& path) {
  std::ifstream file(path, std::ios::binary);
  return std::vector<uint8_t>(std::istreambuf_iterator<char>(file), {});
}

std::vector<Order> ReadOrders(const std::string& folder, const std::string& path) {
  std::vector<Order> orders;
  std::ifstream file(path);
  for (std::string line; std::getline(file, line);) {
    std::istringstream words(line);
    Order order;
    std::string holes, frames;
    if (!(words >> order.name >> order.preset >> order.width >> order.height >> order.first >> order.saved >>
          order.pan[0] >> order.pan[1] >> order.strength >> holes >> frames))
      continue;
    for (float offset; words >> offset;) order.jitter.push_back(offset);
    if (holes != "-") order.holes = ReadBytes(folder + "/" + holes);
    const size_t steps = order.jitter.size() / 2, size = static_cast<size_t>(order.width) * order.height;
    if (frames != "-") {
      const std::vector<uint8_t> bytes = ReadBytes(folder + "/" + frames);
      std::vector<uint32_t> texels(bytes.size() / sizeof(uint32_t));
      std::memcpy(texels.data(), bytes.data(), texels.size() * sizeof(uint32_t));
      const size_t colors = std::min(texels.size(), steps * size);
      order.frames.assign(texels.begin(), texels.begin() + colors);
      order.depths.assign(texels.begin() + colors, texels.end());
    }
    if (order.jitter.size() < 2 || order.jitter.size() % 2 != 0 || size == 0 || order.holes.size() % kTexels != 0 ||
        (holes != "-" && order.holes.empty()) || (frames != "-" && order.frames.size() != steps * size) ||
        (!order.depths.empty() && order.depths.size() != steps * size)) {
      std::fprintf(stderr, "order %s is not usable\n", order.name.c_str());
      std::exit(1);
    }
    orders.push_back(order);
  }
  return orders;
}

// A texture the CPU can fill again every frame.
struct Upload {
  ID3D12Resource *texture = nullptr, *buffer = nullptr;
  D3D12_PLACED_SUBRESOURCE_FOOTPRINT layout = {};
  uint8_t* mapped = nullptr;

  Upload(UINT width, UINT height, DXGI_FORMAT format)
      : texture(Texture(width, height, format, D3D12_RESOURCE_FLAG_NONE, kShaderRead)) {
    const D3D12_RESOURCE_DESC desc = texture->GetDesc();
    UINT64 size = 0;
    g_device->GetCopyableFootprints(&desc, 0, 1, 0, &layout, nullptr, nullptr, &size);
    buffer = Buffer(size, D3D12_HEAP_TYPE_UPLOAD);
    Check(buffer->Map(0, nullptr, reinterpret_cast<void**>(&mapped)), "Map upload");
  }
  void Fill(const float* texel, UINT channels) {
    for (UINT y = 0; y < layout.Footprint.Height; ++y) {
      auto* row = reinterpret_cast<float*>(mapped + static_cast<size_t>(y) * layout.Footprint.RowPitch);
      for (UINT i = 0; i < layout.Footprint.Width * channels; ++i) row[i] = texel[i % channels];
    }
    Copy();
  }
  void Copy() {
    D3D12_RESOURCE_BARRIER barrier = Transition(texture, kShaderRead, D3D12_RESOURCE_STATE_COPY_DEST);
    g_list->ResourceBarrier(1, &barrier);
    const D3D12_TEXTURE_COPY_LOCATION to = {texture, D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX, {}};
    D3D12_TEXTURE_COPY_LOCATION from = {buffer, D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT, {}};
    from.PlacedFootprint = layout;
    g_list->CopyTextureRegion(&to, 0, 0, 0, &from, nullptr);
    std::swap(barrier.Transition.StateBefore, barrier.Transition.StateAfter);
    g_list->ResourceBarrier(1, &barrier);
  }
  void Release() {
    texture->Release();
    buffer->Release();
  }
};

NVSDK_NGX_PerfQuality_Value Quality(float scale) {
  if (scale >= 1.0f) return NVSDK_NGX_PerfQuality_Value_DLAA;
  if (scale >= 0.62f) return NVSDK_NGX_PerfQuality_Value_MaxQuality;
  if (scale >= 0.54f) return NVSDK_NGX_PerfQuality_Value_Balanced;
  return scale >= 0.42f ? NVSDK_NGX_PerfQuality_Value_MaxPerf : NVSDK_NGX_PerfQuality_Value_UltraPerformance;
}

}  // namespace

int wmain(int argc, wchar_t** argv) {
  if (argc != 4) {
    std::fprintf(stderr, "usage: dlss_replay.exe <folder with nvngx_dlss.dll> <job folder> <orders file>\n");
    return 2;
  }
  char folder[MAX_PATH], list[MAX_PATH];
  if (WideCharToMultiByte(CP_ACP, 0, argv[2], -1, folder, MAX_PATH, nullptr, nullptr) == 0 ||
      WideCharToMultiByte(CP_ACP, 0, argv[3], -1, list, MAX_PATH, nullptr, nullptr) == 0)
    return 2;
  Picture picture;
  if (!picture.Read(std::string(folder) + "/picture.bin")) {
    std::fprintf(stderr, "no usable picture.bin in %s\n", folder);
    return 2;
  }
  const Header& header = picture.header;

  StartDevice();
  NVSDK_NGX_Parameter *caps = nullptr, *params = nullptr;
  if (!StartNgx(argv[1], nullptr, &caps, &params)) return 1;
  ID3D12Resource* output = Texture(header.width, header.height, DXGI_FORMAT_R16G16B16A16_FLOAT,
                                   D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS, D3D12_RESOURCE_STATE_UNORDERED_ACCESS);
  Upload exposure(1, 1, DXGI_FORMAT_R32_FLOAT);
  exposure.Fill(&header.exposure, 1);

  std::vector<D3D12_PLACED_SUBRESOURCE_FOOTPRINT> layouts;
  UINT64 bytes = 0;
  size_t saved_pixels = 0;
  for (const Area& area : picture.areas) {
    D3D12_PLACED_SUBRESOURCE_FOOTPRINT layout = {};
    layout.Offset = bytes;
    layout.Footprint = {DXGI_FORMAT_R16G16B16A16_FLOAT, area.width, area.height, 1, (area.width * 8 + 255) & ~255u};
    bytes = (bytes + static_cast<UINT64>(layout.Footprint.RowPitch) * area.height + 511) & ~511ull;
    layouts.push_back(layout);
    saved_pixels += static_cast<size_t>(area.width) * area.height;
  }
  ID3D12Resource* readback = Buffer(bytes, D3D12_HEAP_TYPE_READBACK);
  std::vector<float> shown(saved_pixels);

  for (const Order& order : ReadOrders(folder, list)) {
    Upload color(order.width, order.height, DXGI_FORMAT_R11G11B10_FLOAT);
    Upload depth(order.width, order.height, DXGI_FORMAT_R32_FLOAT);
    Upload motion(order.width, order.height, DXGI_FORMAT_R32G32_FLOAT);
    const float far_away = 0.001f;  // everything is equally far (reverse depth)
    depth.Fill(&far_away, 1);
    const float vector[2] = {-order.pan[0] * order.width / header.width, -order.pan[1] * order.height / header.height};
    motion.Fill(vector, 2);

    RequestPreset(params, order.preset);
    NVSDK_NGX_DLSS_Create_Params create = {};
    create.Feature.InWidth = order.width;
    create.Feature.InHeight = order.height;
    create.Feature.InTargetWidth = header.width;
    create.Feature.InTargetHeight = header.height;
    create.Feature.InPerfQualityValue = Quality(static_cast<float>(order.width) / header.width);
    create.InFeatureCreateFlags = NVSDK_NGX_DLSS_Feature_Flags_IsHDR | NVSDK_NGX_DLSS_Feature_Flags_MVLowRes |
                                  NVSDK_NGX_DLSS_Feature_Flags_DepthInverted;
    NVSDK_NGX_Handle* feature = nullptr;
    if (NVSDK_NGX_FAILED(NGX_D3D12_CREATE_DLSS_EXT(g_list, 1, 1, &feature, params, &create))) {
      std::fprintf(stderr, "DLSS feature creation failed for %s\n", order.name.c_str());
      return 1;
    }
    Submit();
    std::ofstream result(std::string(folder) + "/" + order.name + ".bin", std::ios::binary);
    for (int i = 0; i < order.first + order.saved; ++i) {
      // The picture is in its own place in the middle of the saved frames.
      const int after = i - order.first - order.saved / 2;
      const double moved[2] = {static_cast<double>(order.pan[0]) * after, static_cast<double>(order.pan[1]) * after};
      const float* jitter = order.jitter.data() + static_cast<size_t>(i) * 2 % order.jitter.size();
      picture.Render(order, i, moved, reinterpret_cast<uint32_t*>(color.mapped),
                     color.layout.Footprint.RowPitch / sizeof(uint32_t));
      color.Copy();
      if (!order.depths.empty()) {
        CopyFrame(order, order.depths, i, reinterpret_cast<uint32_t*>(depth.mapped),
                  depth.layout.Footprint.RowPitch / sizeof(uint32_t));
        depth.Copy();
      }
      NVSDK_NGX_D3D12_DLSS_Eval_Params eval = {};
      eval.Feature.pInColor = color.texture;
      eval.Feature.pInOutput = output;
      eval.pInDepth = depth.texture;
      eval.pInMotionVectors = motion.texture;
      eval.pInExposureTexture = exposure.texture;
      eval.InJitterOffsetX = jitter[0];
      eval.InJitterOffsetY = jitter[1];
      eval.InRenderSubrectDimensions = {order.width, order.height};
      eval.InReset = i == 0 ? 1 : 0;
      eval.InMVScaleX = eval.InMVScaleY = 1.0f;
      eval.InPreExposure = eval.InExposureScale = 1.0f;
      eval.InFrameTimeDeltaInMsec = 10.0f;
      if (NVSDK_NGX_FAILED(NGX_D3D12_EVALUATE_DLSS_EXT(g_list, feature, params, &eval))) {
        std::fprintf(stderr, "evaluation failed\n");
        return 1;
      }
      if (i < order.first) {
        Submit();
        continue;
      }
      D3D12_RESOURCE_BARRIER barrier =
          Transition(output, D3D12_RESOURCE_STATE_UNORDERED_ACCESS, D3D12_RESOURCE_STATE_COPY_SOURCE);
      g_list->ResourceBarrier(1, &barrier);
      for (size_t a = 0; a < layouts.size(); ++a) {
        const Area& area = picture.areas[a];
        D3D12_TEXTURE_COPY_LOCATION to = {readback, D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT, {}};
        to.PlacedFootprint = layouts[a];
        const D3D12_TEXTURE_COPY_LOCATION from = {output, D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX, {}};
        const D3D12_BOX box = {area.x, area.y, 0, area.x + area.width, area.y + area.height, 1};
        g_list->CopyTextureRegion(&to, 0, 0, 0, &from, &box);
      }
      std::swap(barrier.Transition.StateBefore, barrier.Transition.StateAfter);
      g_list->ResourceBarrier(1, &barrier);
      Submit();
      uint8_t* mapped = nullptr;
      Check(readback->Map(0, nullptr, reinterpret_cast<void**>(&mapped)), "Map readback");
      size_t at = 0;
      for (const D3D12_PLACED_SUBRESOURCE_FOOTPRINT& layout : layouts)
        for (uint32_t y = 0; y < layout.Footprint.Height; ++y) {
          const uint8_t* texel = mapped + layout.Offset + static_cast<size_t>(y) * layout.Footprint.RowPitch;
          for (uint32_t x = 0; x < layout.Footprint.Width; ++x, texel += 8) {
            alignas(16) float c[4];
            _mm_store_ps(c, _mm_cvtph_ps(_mm_loadl_epi64(reinterpret_cast<const __m128i*>(texel))));
            const float brightness = (0.2126f * c[0] + 0.7152f * c[1] + 0.0722f * c[2]) * header.exposure;
            shown[at++] = std::log2(std::max(brightness, 1e-4f));
          }
        }
      const D3D12_RANGE none = {0, 0};
      readback->Unmap(0, &none);
      result.write(reinterpret_cast<const char*>(shown.data()), static_cast<std::streamsize>(shown.size() * sizeof(float)));
    }
    NVSDK_NGX_D3D12_ReleaseFeature(feature);
    color.Release();
    depth.Release();
    motion.Release();
  }
  StopNgx(caps, params);
  return 0;
}
