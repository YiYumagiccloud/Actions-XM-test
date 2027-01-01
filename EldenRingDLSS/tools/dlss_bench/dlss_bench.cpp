// Times DLSS super resolution outside the game: one feature per case (preset, render size, the render size the
// feature is created for), a few hundred evaluations each with GPU timestamps. Shows how the creation size affects
// the cost (DLSS programming guide 310.6, section 3.2.2.1: presets L and M cost what their creation size costs).
//
// usage: dlss_bench.exe <folder with nvngx_dlss.dll> [width height [sr|rr [--matrix|--legacy [--reverse]]]]
// --matrix compares fixed allocations, writing CSV to stdout and NGX preset diagnostics to stderr.
// --legacy probes the deprecated SR E/F requests with K as a control. Check the reported letters.
// "rr" times DLSS Ray Reconstruction (nvngx_dlssd.dll) instead, with dummy guide buffers.
// SPDX-License-Identifier: MIT

#include "device.hpp"

#include <nvsdk_ngx_helpers_dlssd_d3d.h>

#include <algorithm>
#include <cmath>
#include <cstdio>
#include <cwchar>
#include <string>
#include <string_view>
#include <vector>

using namespace bench;

namespace {

constexpr int kWarmup = 40, kTimed = 300;

float Halton(int index, int base) {
  float f = 1, r = 0;
  for (int i = index; i > 0; i /= base) {
    f /= static_cast<float>(base);
    r += f * static_cast<float>(i % base);
  }
  return r;
}

struct Case {
  const char* mode;
  NVSDK_NGX_PerfQuality_Value quality;
  int preset;
  UINT render_w, render_h;  // the frames' render size
  UINT create_w, create_h;  // the size the feature is created for
};

// Keep the legacy maximum-allocation controls separate from the cross-preset sweep.
// Use one fixed size per mode in the matrix, with the same 4-pixel rounding as the game.
std::vector<Case> Matrix(UINT width, UINT height, bool rr, bool reverse, bool legacy = false) {
  const auto share = [](float s, UINT size) { return 4 * static_cast<UINT>(std::floor(size * s / 4 + 0.5f)); };
  std::vector<Case> cases;
  const auto add = [&](const char* mode, NVSDK_NGX_PerfQuality_Value quality, float scale) {
    const UINT w = scale == 1.0f ? width : share(scale, width);
    const UINT h = scale == 1.0f ? height : share(scale, height);
    if (rr) {
      for (int preset : {0, 4, 5, 6}) cases.push_back({mode, quality, preset, w, h, w, h});
    } else if (legacy) {
      for (int preset : {5, 6, 11}) cases.push_back({mode, quality, preset, w, h, w, h});
    } else {
      for (int preset : {0, 10, 11, 12, 13}) cases.push_back({mode, quality, preset, w, h, w, h});
    }
  };
  add("DLAA", NVSDK_NGX_PerfQuality_Value_DLAA, 1.0f);
  add("Quality", NVSDK_NGX_PerfQuality_Value_MaxQuality, 0.67f);
  add("Balanced", NVSDK_NGX_PerfQuality_Value_Balanced, 0.58f);
  add("Performance", NVSDK_NGX_PerfQuality_Value_MaxPerf, 0.5f);
  add("UltraPerf", NVSDK_NGX_PerfQuality_Value_UltraPerformance, 1.0f / 3.0f);
  if (reverse) std::reverse(cases.begin(), cases.end());
  return cases;
}

// Preserve NVIDIA's distinction between the requested hints and a driver override. Record
// the original runtime evidence on stderr, independently of the GPU timings on stdout.
void NVSDK_CONV TracePreset(const char* message, NVSDK_NGX_Logging_Level, NVSDK_NGX_Feature) {
  if (!message) return;
  const std::string_view line(message);
  if (line.find("Preset") != line.npos || line.find("preset") != line.npos ||
      line.find("Model version") != line.npos || line.find("Using model") != line.npos)
    std::fprintf(stderr, "%s%s", message, line.ends_with('\n') ? "" : "\n");
}

void PrintResult(const Case& c, bool rr, const char* name, const std::vector<double>& times, unsigned long long bytes) {
  std::vector<double> sorted = times;
  std::sort(sorted.begin(), sorted.end());
  double sum = 0;
  for (double t : times) sum += t;
  const size_t n = sorted.size();
  const double median = (sorted[(n - 1) / 2] + sorted[n / 2]) / 2;
  std::printf("%s,%s,%s,%u,%u,%u,%u,%zu,%.6f,%.6f,%.6f,%.6f,%.6f,%.3f\n", rr ? "RR" : "SR", c.mode, name,
              c.render_w, c.render_h, c.create_w, c.create_h, n, sum / n, median, sorted.front(),
              sorted[n * 95 / 100 - 1], sorted[n * 99 / 100 - 1], bytes / 1048576.0);
  std::fflush(stdout);
}

}  // namespace

int wmain(int argc, wchar_t** argv) {
  const bool rr = argc > 4 && std::wstring_view(argv[4]) == L"rr";
  const bool legacy = argc > 5 && std::wstring_view(argv[5]) == L"--legacy";
  const bool matrix = argc > 5, reverse = argc > 6;
  if (argc < 2 || argc == 3 || argc > 7 || (argc > 4 && !rr && std::wstring_view(argv[4]) != L"sr") ||
      (matrix && !legacy && std::wstring_view(argv[5]) != L"--matrix") || (rr && legacy) ||
      (reverse && std::wstring_view(argv[6]) != L"--reverse")) {
    std::fprintf(stderr, "usage: dlss_bench.exe <folder with nvngx_dlss.dll> [width height [sr|rr "
                         "[--matrix|--legacy [--reverse]]]]\n");
    return 2;
  }
  const std::wstring dll_dir(argv[1]);
  const auto dimension = [](const wchar_t* text) -> UINT {
    wchar_t* end = nullptr;
    const long value = std::wcstol(text, &end, 10);
    return *end || value < 1 || value > 16384 ? 0 : static_cast<UINT>(value);
  };
  const UINT out_w = argc > 2 ? dimension(argv[2]) : 3840;
  const UINT out_h = argc > 3 ? dimension(argv[3]) : 2160;
  if (out_w < 320 || out_h < 180) return 2;
  StartDevice();
  std::fprintf(stderr, "output %ux%u\n", out_w, out_h);

  D3D12_QUERY_HEAP_DESC qhd = {D3D12_QUERY_HEAP_TYPE_TIMESTAMP, 2, 0};
  ID3D12QueryHeap* queries = nullptr;
  Check(g_device->CreateQueryHeap(&qhd, IID_PPV_ARGS(&queries)), "CreateQueryHeap");
  ID3D12Resource* readback = Buffer(16, D3D12_HEAP_TYPE_READBACK);
  UINT64 frequency = 0;
  Check(g_queue->GetTimestampFrequency(&frequency), "GetTimestampFrequency");

  if (matrix)
    std::puts("feature,mode,requested,input_w,input_h,create_w,create_h,n,mean_ms,median_ms,min_ms,p95_ms,p99_ms,ngx_mib");
  NVSDK_NGX_Parameter *caps = nullptr, *params = nullptr;
  if (!StartNgx(dll_dir.c_str(), matrix ? TracePreset : nullptr, &caps, &params)) return 1;

  if (matrix) NVSDK_NGX_Parameter_SetI(params, NVSDK_NGX_Parameter_FreeMemOnReleaseFeature, 1);

  // Inputs at the output size (the game renders into their top-left corner), contents irrelevant for timing.
  ID3D12Resource* color = Texture(out_w, out_h, DXGI_FORMAT_R16G16B16A16_FLOAT, D3D12_RESOURCE_FLAG_NONE, kShaderRead);
  ID3D12Resource* depth = Texture(out_w, out_h, DXGI_FORMAT_R32_FLOAT, D3D12_RESOURCE_FLAG_NONE, kShaderRead);
  ID3D12Resource* motion = Texture(out_w, out_h, DXGI_FORMAT_R16G16_FLOAT, D3D12_RESOURCE_FLAG_NONE, kShaderRead);
  ID3D12Resource* output = Texture(out_w, out_h, DXGI_FORMAT_R16G16B16A16_FLOAT,
                                   D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS, D3D12_RESOURCE_STATE_UNORDERED_ACCESS);

  const auto share = [&](float s, UINT size) { return 4 * static_cast<UINT>(std::floor(size * s / 4 + 0.5f)); };
  const UINT q_w = share(0.67f, out_w), q_h = share(0.67f, out_h);
  const UINT p_w = out_w / 2, p_h = out_h / 2;
  std::vector<Case> cases = {
      {"DLAA", NVSDK_NGX_PerfQuality_Value_DLAA, 5, out_w, out_h, out_w, out_h},
      {"DLAA", NVSDK_NGX_PerfQuality_Value_DLAA, 11, out_w, out_h, out_w, out_h},
      {"DLAA", NVSDK_NGX_PerfQuality_Value_DLAA, 13, out_w, out_h, out_w, out_h},
      {"Quality", NVSDK_NGX_PerfQuality_Value_MaxQuality, 11, q_w, q_h, out_w, out_h},
      {"Quality", NVSDK_NGX_PerfQuality_Value_MaxQuality, 11, q_w, q_h, q_w, q_h},
      {"Quality", NVSDK_NGX_PerfQuality_Value_MaxQuality, 13, q_w, q_h, out_w, out_h},
      {"Quality", NVSDK_NGX_PerfQuality_Value_MaxQuality, 13, q_w, q_h, q_w, q_h},
      {"Performance", NVSDK_NGX_PerfQuality_Value_MaxPerf, 11, p_w, p_h, out_w, out_h},
      {"Performance", NVSDK_NGX_PerfQuality_Value_MaxPerf, 11, p_w, p_h, p_w, p_h},
      {"Performance", NVSDK_NGX_PerfQuality_Value_MaxPerf, 13, p_w, p_h, out_w, out_h},
      {"Performance", NVSDK_NGX_PerfQuality_Value_MaxPerf, 13, p_w, p_h, p_w, p_h},
      {"Performance", NVSDK_NGX_PerfQuality_Value_MaxPerf, 12, p_w, p_h, p_w, p_h},
      {"Quality", NVSDK_NGX_PerfQuality_Value_MaxQuality, 5, q_w, q_h, q_w, q_h},
      {"DLAA", NVSDK_NGX_PerfQuality_Value_DLAA, 12, out_w, out_h, out_w, out_h},
      {"Quality", NVSDK_NGX_PerfQuality_Value_MaxQuality, 12, q_w, q_h, q_w, q_h},
      {"Performance", NVSDK_NGX_PerfQuality_Value_MaxPerf, 5, p_w, p_h, p_w, p_h},
  };
  const char* preset_names[] = {"Default", "", "", "", "", "E", "F", "", "", "", "J", "K", "L", "M"};

  if (matrix && !rr) cases = Matrix(out_w, out_h, false, reverse, legacy);
  if (rr) {
    // Guide buffers at the output size, the render size in their top-left corner.
    ID3D12Resource* albedo = Texture(out_w, out_h, DXGI_FORMAT_R8G8B8A8_UNORM, D3D12_RESOURCE_FLAG_NONE, kShaderRead);
    ID3D12Resource* specular = Texture(out_w, out_h, DXGI_FORMAT_R8G8B8A8_UNORM, D3D12_RESOURCE_FLAG_NONE, kShaderRead);
    ID3D12Resource* normals = Texture(out_w, out_h, DXGI_FORMAT_R16G16B16A16_FLOAT, D3D12_RESOURCE_FLAG_NONE, kShaderRead);
    ID3D12Resource* roughness = Texture(out_w, out_h, DXGI_FORMAT_R8_UNORM, D3D12_RESOURCE_FLAG_NONE, kShaderRead);
    const char* rr_names[] = {"Default", "", "", "", "D", "E", "F"};
    std::vector<Case> rr_cases = {
        {"DLAA", NVSDK_NGX_PerfQuality_Value_DLAA, 0, out_w, out_h, out_w, out_h},
        {"Quality", NVSDK_NGX_PerfQuality_Value_MaxQuality, 0, q_w, q_h, q_w, q_h},
        {"Performance", NVSDK_NGX_PerfQuality_Value_MaxPerf, 0, p_w, p_h, p_w, p_h},
        {"Performance", NVSDK_NGX_PerfQuality_Value_MaxPerf, 4, p_w, p_h, p_w, p_h},
        {"Performance", NVSDK_NGX_PerfQuality_Value_MaxPerf, 5, p_w, p_h, p_w, p_h},
    };
    if (matrix) rr_cases = Matrix(out_w, out_h, true, reverse);
    else std::printf("Ray Reconstruction\n%-12s %-7s %-11s %9s %9s %9s\n", "mode", "preset", "render", "mean ms",
                "median ms", "min ms");
    for (const Case& c : rr_cases) {
      if (matrix) std::fprintf(stderr, "CASE RR %s %s\n", c.mode, rr_names[c.preset]);
      for (const char* hint : {NVSDK_NGX_Parameter_RayReconstruction_Hint_Render_Preset_DLAA,
                               NVSDK_NGX_Parameter_RayReconstruction_Hint_Render_Preset_Quality,
                               NVSDK_NGX_Parameter_RayReconstruction_Hint_Render_Preset_Balanced,
                               NVSDK_NGX_Parameter_RayReconstruction_Hint_Render_Preset_Performance,
                               NVSDK_NGX_Parameter_RayReconstruction_Hint_Render_Preset_UltraPerformance,
                               NVSDK_NGX_Parameter_RayReconstruction_Hint_Render_Preset_UltraQuality})
        NVSDK_NGX_Parameter_SetUI(params, hint, static_cast<unsigned>(c.preset));
      NVSDK_NGX_DLSSD_Create_Params create = {};
      create.InDenoiseMode = NVSDK_NGX_DLSS_Denoise_Mode_DLUnified;
      create.InRoughnessMode = NVSDK_NGX_DLSS_Roughness_Mode_Unpacked;
      create.InUseHWDepth = NVSDK_NGX_DLSS_Depth_Type_HW;
      create.InWidth = c.create_w;
      create.InHeight = c.create_h;
      create.InTargetWidth = out_w;
      create.InTargetHeight = out_h;
      create.InPerfQualityValue = c.quality;
      create.InFeatureCreateFlags = NVSDK_NGX_DLSS_Feature_Flags_IsHDR | NVSDK_NGX_DLSS_Feature_Flags_MVLowRes |
                                    NVSDK_NGX_DLSS_Feature_Flags_DepthInverted;
      NVSDK_NGX_Handle* feature = nullptr;
      if (NVSDK_NGX_FAILED(NGX_D3D12_CREATE_DLSSD_EXT(g_list, 1, 1, &feature, params, &create))) {
        if (matrix) return 1;
        std::printf("%-12s %-7s %4ux%-6u creation failed\n", c.mode, rr_names[c.preset], c.render_w, c.render_h);
        Submit();
        continue;
      }
      Submit();
      std::vector<double> times;
      for (int i = 0; i < kWarmup + kTimed; ++i) {
        NVSDK_NGX_D3D12_DLSSD_Eval_Params eval = {};
        eval.pInDiffuseAlbedo = albedo;
        eval.pInSpecularAlbedo = specular;
        eval.pInNormals = normals;
        eval.pInRoughness = roughness;
        eval.pInColor = color;
        eval.pInOutput = output;
        eval.pInDepth = depth;
        eval.pInMotionVectors = motion;
        eval.InJitterOffsetX = Halton(i % 32 + 1, 2) - 0.5f;
        eval.InJitterOffsetY = Halton(i % 32 + 1, 3) - 0.5f;
        eval.InRenderSubrectDimensions = {c.render_w, c.render_h};
        eval.InReset = i == 0 ? 1 : 0;
        eval.InMVScaleX = 1.0f;
        eval.InMVScaleY = 1.0f;
        eval.InFrameTimeDeltaInMsec = 8.0f;
        g_list->EndQuery(queries, D3D12_QUERY_TYPE_TIMESTAMP, 0);
        if (NVSDK_NGX_FAILED(NGX_D3D12_EVALUATE_DLSSD_EXT(g_list, feature, params, &eval))) {
          std::fprintf(stderr, "evaluation failed\n");
          return 1;
        }
        g_list->EndQuery(queries, D3D12_QUERY_TYPE_TIMESTAMP, 1);
        g_list->ResolveQueryData(queries, D3D12_QUERY_TYPE_TIMESTAMP, 0, 2, readback, 0);
        Submit();
        UINT64* ts = nullptr;
        const D3D12_RANGE range = {0, 16};
        readback->Map(0, &range, reinterpret_cast<void**>(&ts));
        if (i >= kWarmup)
          times.push_back(static_cast<double>(ts[1] - ts[0]) * 1000.0 / static_cast<double>(frequency));
        const D3D12_RANGE none = {0, 0};
        readback->Unmap(0, &none);
      }
      if (matrix) {
        unsigned long long usage = 0;
        NGX_DLSSD_GET_STATS(caps, &usage);
        PrintResult(c, true, rr_names[c.preset], times, usage);
        NVSDK_NGX_D3D12_ReleaseFeature(feature);
        continue;
      }
      NVSDK_NGX_D3D12_ReleaseFeature(feature);
      std::vector<double> sorted = times;
      std::sort(sorted.begin(), sorted.end());
      double sum = 0;
      for (double t : times) sum += t;
      std::printf("%-12s %-7s %4ux%-6u %9.3f %9.3f %9.3f\n", c.mode, rr_names[c.preset], c.render_w, c.render_h,
                  sum / times.size(), sorted[sorted.size() / 2], sorted.front());
    }
    cases.clear();  // ray reconstruction only
  }

  if (!matrix && !cases.empty())
    std::printf("%-12s %-6s %-11s %-11s %9s %9s %9s %9s\n", "mode", "preset", "render", "created for", "mean ms",
                "median ms", "min ms", "VRAM MB");
  for (const Case& c : cases) {
    if (matrix) std::fprintf(stderr, "CASE SR %s %s\n", c.mode, preset_names[c.preset]);
    RequestPreset(params, c.preset);
    NVSDK_NGX_DLSS_Create_Params create = {};
    create.Feature.InWidth = c.create_w;
    create.Feature.InHeight = c.create_h;
    create.Feature.InTargetWidth = out_w;
    create.Feature.InTargetHeight = out_h;
    create.Feature.InPerfQualityValue = c.quality;
    create.InFeatureCreateFlags = NVSDK_NGX_DLSS_Feature_Flags_IsHDR | NVSDK_NGX_DLSS_Feature_Flags_MVLowRes |
                                  NVSDK_NGX_DLSS_Feature_Flags_DepthInverted |
                                  NVSDK_NGX_DLSS_Feature_Flags_AutoExposure;
    NVSDK_NGX_Handle* feature = nullptr;
    if (NVSDK_NGX_FAILED(NGX_D3D12_CREATE_DLSS_EXT(g_list, 1, 1, &feature, params, &create))) {
      if (matrix) return 1;
      std::printf("%-12s %-6s %4ux%-6u %4ux%-6u  creation failed\n", c.mode, preset_names[c.preset], c.render_w,
                  c.render_h, c.create_w, c.create_h);
      Submit();
      continue;
    }
    Submit();
    unsigned long long vram = 0;
    NGX_DLSS_GET_STATS(caps, &vram);
    std::vector<double> times;
    for (int i = 0; i < kWarmup + kTimed; ++i) {
      NVSDK_NGX_D3D12_DLSS_Eval_Params eval = {};
      eval.Feature.pInColor = color;
      eval.Feature.pInOutput = output;
      eval.pInDepth = depth;
      eval.pInMotionVectors = motion;
      eval.InJitterOffsetX = Halton(i % 32 + 1, 2) - 0.5f;
      eval.InJitterOffsetY = Halton(i % 32 + 1, 3) - 0.5f;
      eval.InRenderSubrectDimensions = {c.render_w, c.render_h};
      eval.InReset = i == 0 ? 1 : 0;
      eval.InMVScaleX = 1.0f;
      eval.InMVScaleY = 1.0f;
      eval.InFrameTimeDeltaInMsec = 8.0f;
      g_list->EndQuery(queries, D3D12_QUERY_TYPE_TIMESTAMP, 0);
      if (NVSDK_NGX_FAILED(NGX_D3D12_EVALUATE_DLSS_EXT(g_list, feature, params, &eval))) {
        std::fprintf(stderr, "evaluation failed\n");
        return 1;
      }
      g_list->EndQuery(queries, D3D12_QUERY_TYPE_TIMESTAMP, 1);
      g_list->ResolveQueryData(queries, D3D12_QUERY_TYPE_TIMESTAMP, 0, 2, readback, 0);
      Submit();
      UINT64* ts = nullptr;
      const D3D12_RANGE range = {0, 16};
      readback->Map(0, &range, reinterpret_cast<void**>(&ts));
      if (i >= kWarmup) times.push_back(static_cast<double>(ts[1] - ts[0]) * 1000.0 / static_cast<double>(frequency));
      const D3D12_RANGE none = {0, 0};
      readback->Unmap(0, &none);
    }
    NVSDK_NGX_D3D12_ReleaseFeature(feature);
    if (matrix) {
      PrintResult(c, false, preset_names[c.preset], times, vram);
      continue;
    }
    std::vector<double> sorted = times;
    std::sort(sorted.begin(), sorted.end());
    double sum = 0;
    for (double t : times) sum += t;
    std::printf("%-12s %-6s %4ux%-6u %4ux%-6u %9.3f %9.3f %9.3f %9.1f\n", c.mode, preset_names[c.preset], c.render_w,
                c.render_h, c.create_w, c.create_h, sum / times.size(), sorted[sorted.size() / 2], sorted.front(),
                vram / 1048576.0);
  }
  StopNgx(caps, params);
  return 0;
}
