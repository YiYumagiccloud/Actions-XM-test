// SPDX-License-Identifier: MIT

#include "dlss.hpp"

#include "dlss_models.hpp"
#include "model_log.hpp"

#include <reshade.hpp>

#include <nvsdk_ngx.h>
#include <nvsdk_ngx_helpers.h>
#include <nvsdk_ngx_helpers_dlssd_d3d.h>

#include <algorithm>
#include <atomic>
#include <cmath>
#include <cstdio>

namespace erdlss {

bool IsNgxDescriptorFailure(std::string_view line) {
  constexpr std::string_view calls[] = {"NvAPI_D3D12_GetCudaMergedTextureSamplerObject",
                                        "NvAPI_D3D12_GetCudaIndependentDescriptorObject",
                                        "NvAPI_D3D12_GetCudaSurfaceObject"};
  constexpr std::string_view failure = " failed - nvapi status -5";
  for (const auto call : calls) {
    const auto pos = line.find(call);
    if (pos == line.npos) continue;
    const auto tail = line.substr(pos + call.size());
    if (!tail.starts_with(failure)) continue;
    const auto end = tail.substr(failure.size());
    if (end.empty() || end.front() < '0' || end.front() > '9') return true;
  }
  return false;
}

namespace {

// Identifies this integration to NGX (any stable GUID).
constexpr char kProjectId[] = "5b9d6c1e-3f2a-4e8b-a7d4-0c6e2f19b384";

std::string Hex(NVSDK_NGX_Result result) {
  char text[16];
  std::snprintf(text, sizeof(text), "0x%08X", static_cast<unsigned>(result));
  return text;
}

// DLSS's quality modes with their nominal render / output ratios and preset hints.
struct Mode {
  NVSDK_NGX_PerfQuality_Value value;
  float scale;
  const char* name;
  const char* preset_hint;
  int model;  // NVIDIA's default in this DLSS version
};
constexpr Mode kModes[] = {
    {NVSDK_NGX_PerfQuality_Value_DLAA, 1.0f, "DLAA", NVSDK_NGX_Parameter_DLSS_Hint_Render_Preset_DLAA, dlss_models::kK},
    {NVSDK_NGX_PerfQuality_Value_MaxQuality, 0.667f, "Quality", NVSDK_NGX_Parameter_DLSS_Hint_Render_Preset_Quality,
     dlss_models::kK},
    {NVSDK_NGX_PerfQuality_Value_Balanced, 0.58f, "Balanced", NVSDK_NGX_Parameter_DLSS_Hint_Render_Preset_Balanced,
     dlss_models::kK},
    {NVSDK_NGX_PerfQuality_Value_MaxPerf, 0.5f, "Performance", NVSDK_NGX_Parameter_DLSS_Hint_Render_Preset_Performance,
     dlss_models::kM},
    {NVSDK_NGX_PerfQuality_Value_UltraPerformance, 0.333f, "Ultra Performance",
     NVSDK_NGX_Parameter_DLSS_Hint_Render_Preset_UltraPerformance, dlss_models::kL},
};

// UltraQuality exists in the API, but NGX 310.9 rejects it with 0xBAD00010. Use Quality for
// custom ratios above 67% and pass the actual input size through unchanged. Reserve DLAA for native.
const Mode& PickMode(float scale) {
  if (scale >= 0.999f) return kModes[0];
  const Mode* best = &kModes[1];
  for (const Mode& mode : kModes)
    if (mode.value != NVSDK_NGX_PerfQuality_Value_DLAA &&
        std::fabs(mode.scale - scale) < std::fabs(best->scale - scale))
      best = &mode;
  return *best;
}

// One NGX instance per add-on. The callback may run on a worker and cannot take g_dlss_mutex.
std::atomic<bool> g_invalid_descriptor{false};

dlss_models::ModelLog g_model_log;

void NVSDK_CONV OnNgxLog(const char* message, NVSDK_NGX_Logging_Level, NVSDK_NGX_Feature) {
  if (!message) return;
  g_model_log.Observe(message);
  if (IsNgxDescriptorFailure(message) && g_invalid_descriptor.exchange(true)) return;
  std::string line = message;
  while (!line.empty() && (line.back() == '\n' || line.back() == '\r')) line.pop_back();
  // NGX is chatty; only pass on problems.
  if (line.find("error") != std::string::npos || line.find("Error") != std::string::npos ||
      line.find("warning") != std::string::npos || line.find("Warning") != std::string::npos)
    reshade::log::message(reshade::log::level::warning, ("[ERDLSS] NGX: " + line).c_str());
}

}  // namespace

bool Dlss::Init(ID3D12Device* device, const std::wstring& dll_dir, const std::wstring& log_dir) {
  device_ = device;
  prefer_k_ = dlss_models::PreferK(device);
  const wchar_t* paths[] = {dll_dir.c_str()};
  NVSDK_NGX_FeatureCommonInfo info = {};
  info.PathListInfo.Path = paths;
  info.PathListInfo.Length = 1;
  info.LoggingInfo.LoggingCallback = OnNgxLog;
  info.LoggingInfo.MinimumLoggingLevel = NVSDK_NGX_LOGGING_LEVEL_ON;

  NVSDK_NGX_Result result = NVSDK_NGX_D3D12_Init_with_ProjectID(kProjectId, NVSDK_NGX_ENGINE_TYPE_CUSTOM, "1.0",
                                                                log_dir.c_str(), device, &info);
  if (NVSDK_NGX_FAILED(result)) {
    status_ = "NGX init failed " + Hex(result);
    return false;
  }
  initialized_ = true;
  reshade::log::message(reshade::log::level::info, "[ERDLSS] NGX started; reading DLSS's capabilities ...");

  NVSDK_NGX_Parameter* caps = nullptr;
  result = NVSDK_NGX_D3D12_GetCapabilityParameters(&caps);
  if (NVSDK_NGX_FAILED(result) || caps == nullptr) {
    status_ = "NGX capability query failed " + Hex(result);
    return false;
  }
  int dlss_available = 0, needs_driver = 0, rr_available = 0;
  NVSDK_NGX_Parameter_GetI(caps, NVSDK_NGX_Parameter_SuperSampling_Available, &dlss_available);
  NVSDK_NGX_Parameter_GetI(caps, NVSDK_NGX_Parameter_SuperSampling_NeedsUpdatedDriver, &needs_driver);
  NVSDK_NGX_Parameter_GetI(caps, NVSDK_NGX_Parameter_SuperSamplingDenoising_Available, &rr_available);
  rr_available_ = rr_available != 0;
  NVSDK_NGX_D3D12_DestroyParameters(caps);
  if (needs_driver) {
    status_ = "DLSS needs a newer NVIDIA driver";
    return false;
  }
  if (!dlss_available) {
    status_ = "DLSS is not available on this GPU (or nvngx_dlss.dll was not found)";
    return false;
  }

  result = NVSDK_NGX_D3D12_AllocateParameters(&params_);
  if (NVSDK_NGX_FAILED(result)) {
    status_ = "NGX parameter allocation failed " + Hex(result);
    return false;
  }
  if (rr_available_ && NVSDK_NGX_FAILED(NVSDK_NGX_D3D12_AllocateParameters(&rr_params_))) {
    rr_params_ = nullptr;
    rr_available_ = false;
  }
  available_ = true;
  status_ = "ready";
  return true;
}

void Dlss::Shutdown() {
  ReleaseFeature();
  if (rr_params_ != nullptr) NVSDK_NGX_D3D12_DestroyParameters(rr_params_);
  rr_params_ = nullptr;
  rr_available_ = false;
  if (params_ != nullptr) NVSDK_NGX_D3D12_DestroyParameters(params_);
  params_ = nullptr;
  if (initialized_) NVSDK_NGX_D3D12_Shutdown1(device_);
  initialized_ = false;
  available_ = false;
  device_ = nullptr;
  status_ = "shut down";
}

bool Dlss::Create(ID3D12GraphicsCommandList* cmd, uint32_t width, uint32_t height, uint32_t render_width,
                  uint32_t render_height, float scale, int preset, bool hdr, bool auto_exposure,
                  bool ray_reconstruction) {
  if (!available_ || (ray_reconstruction && !rr_available_)) return false;
  ReleaseFeature();
  descriptor_failed_ = false;
  g_invalid_descriptor = false;
  const int model = ray_reconstruction ? dlss_models::RrSetting(preset) : dlss_models::SrHint(preset, prefer_k_);
  if (!ray_reconstruction)
    for (const Mode& m : kModes) NVSDK_NGX_Parameter_SetUI(params_, m.preset_hint, static_cast<unsigned>(model));
  // Ray Reconstruction's presets (0 default, 4 D, 5 E, 6 F) have their own hints.
  static const char* const kRrHints[] = {
      NVSDK_NGX_Parameter_RayReconstruction_Hint_Render_Preset_DLAA,
      NVSDK_NGX_Parameter_RayReconstruction_Hint_Render_Preset_UltraQuality,
      NVSDK_NGX_Parameter_RayReconstruction_Hint_Render_Preset_Quality,
      NVSDK_NGX_Parameter_RayReconstruction_Hint_Render_Preset_Balanced,
      NVSDK_NGX_Parameter_RayReconstruction_Hint_Render_Preset_Performance,
      NVSDK_NGX_Parameter_RayReconstruction_Hint_Render_Preset_UltraPerformance};
  if (ray_reconstruction)
    for (const char* hint : kRrHints) NVSDK_NGX_Parameter_SetUI(rr_params_, hint, static_cast<unsigned>(model));

  // The smallest render size the mode accepts; the feature is created for the size the game renders at, not the
  // mode's largest (that would make presets L and M cost a full-size input).
  const Mode& mode = PickMode(scale);
  uint32_t optimal_w = 0, optimal_h = 0, max_w = 0, max_h = 0, min_w = 0, min_h = 0;
  float sharpness = 0;
  NVSDK_NGX_Parameter* caps = nullptr;
  if (NVSDK_NGX_SUCCEED(NVSDK_NGX_D3D12_GetCapabilityParameters(&caps)) && caps != nullptr) {
    // RR has a separate optimal-settings callback (RR guide section 5.5).
    const auto query = ray_reconstruction ? NGX_DLSSD_GET_OPTIMAL_SETTINGS : NGX_DLSS_GET_OPTIMAL_SETTINGS;
    if (NVSDK_NGX_FAILED(query(caps, width, height, mode.value, &optimal_w, &optimal_h, &max_w, &max_h,
                               &min_w, &min_h, &sharpness)))
      max_w = 0;
    NVSDK_NGX_D3D12_DestroyParameters(caps);
  }
  if (max_w == 0 || max_h == 0 || min_w > max_w || min_h > max_h) min_w = min_h = 1;  // no usable answer
  max_w = (std::clamp)(render_width, (std::min)(min_w, width), width);
  max_h = (std::clamp)(render_height, (std::min)(min_h, height), height);
  min_w = (std::min)(min_w, max_w);
  min_h = (std::min)(min_h, max_h);

  // Motion vectors at render resolution without jitter, reverse-Z depth; HDR: linear color.
  int flags = NVSDK_NGX_DLSS_Feature_Flags_MVLowRes | NVSDK_NGX_DLSS_Feature_Flags_DepthInverted;
  if (hdr) flags |= NVSDK_NGX_DLSS_Feature_Flags_IsHDR;
  NVSDK_NGX_Result result;
  g_model_log.Begin(ray_reconstruction, mode.name);
  if (ray_reconstruction) {
    NVSDK_NGX_DLSSD_Create_Params create = {};
    create.InDenoiseMode = NVSDK_NGX_DLSS_Denoise_Mode_DLUnified;
    create.InRoughnessMode = NVSDK_NGX_DLSS_Roughness_Mode_Packed;  // roughness in the normals' alpha
    create.InUseHWDepth = NVSDK_NGX_DLSS_Depth_Type_HW;
    create.InWidth = max_w;
    create.InHeight = max_h;
    create.InTargetWidth = width;
    create.InTargetHeight = height;
    create.InPerfQualityValue = mode.value;
    create.InFeatureCreateFlags = flags;
    result = NGX_D3D12_CREATE_DLSSD_EXT(cmd, 1, 1, &feature_, rr_params_, &create);
  } else {
    NVSDK_NGX_DLSS_Create_Params create = {};
    create.Feature.InWidth = max_w;
    create.Feature.InHeight = max_h;
    create.Feature.InTargetWidth = width;
    create.Feature.InTargetHeight = height;
    create.Feature.InPerfQualityValue = mode.value;
    create.InFeatureCreateFlags = flags;
    if (hdr && auto_exposure) create.InFeatureCreateFlags |= NVSDK_NGX_DLSS_Feature_Flags_AutoExposure;
    result = NGX_D3D12_CREATE_DLSS_EXT(cmd, 1, 1, &feature_, params_, &create);
  }
  const int reported = g_model_log.Finish();
  if (NVSDK_NGX_FAILED(result)) {
    feature_ = nullptr;
    status_ = "DLSS feature creation failed " + Hex(result);
    return false;
  }
  width_ = width;
  height_ = height;
  scale_ = scale;
  min_width_ = min_w;
  min_height_ = min_h;
  max_width_ = max_w;
  max_height_ = max_h;
  hdr_ = hdr;
  auto_exposure_ = auto_exposure;
  rr_ = ray_reconstruction;
  preset_ = preset;
  char text[192];
  if (ray_reconstruction)
    std::snprintf(text, sizeof(text), "running Ray Reconstruction %s (preset %d), render %ux%u, output %ux%u",
                  mode.name, preset, max_w, max_h, width, height);
  else
    std::snprintf(text, sizeof(text), "running %s (preset %d), input range %ux%u to %ux%u, output %ux%u (%s)",
                  mode.name, preset, min_w, min_h, max_w, max_h, width, height,
                  !hdr ? "after tonemapping" : auto_exposure ? "auto-exposure" : "game exposure");
  model_ = reported != 0 ? std::abs(reported) : model != 0 || ray_reconstruction ? model : mode.model;
  status_ = text;
  status_ += " [" + dlss_models::ModelStatus(ray_reconstruction, preset, model, reported) + "]";
  return true;
}

void Dlss::ReleaseFeature() {
  model_ = 0;
  preset_ = 0;
  if (feature_ != nullptr) NVSDK_NGX_D3D12_ReleaseFeature(feature_);
  feature_ = nullptr;
  rr_ = false;
  width_ = height_ = 0;
  min_width_ = min_height_ = max_width_ = max_height_ = 0;
}

bool Dlss::CheckDescriptorFailure() {
  if (!g_invalid_descriptor.load()) return false;
  descriptor_failed_ = true;
  status_ = "NGX could not access a CUDA descriptor (NVAPI -5). On Proton try full add-on ReShade 6.9.1 or newer.";
  return true;
}

bool Dlss::Evaluate(ID3D12GraphicsCommandList* cmd, const DlssInputs& in) {
  if (feature_ == nullptr) return false;
  if (CheckDescriptorFailure()) return false;
  if (rr_) {
    if (!accepts(in.width, in.height)) return false;
    if (in.normal_roughness == nullptr || in.diffuse_albedo == nullptr || in.specular_albedo == nullptr) return false;
    NVSDK_NGX_D3D12_DLSSD_Eval_Params eval = {};
    eval.pInColor = in.color;
    eval.pInOutput = in.output;
    eval.pInDepth = in.depth;
    eval.pInMotionVectors = in.motion;
    eval.pInDiffuseAlbedo = in.diffuse_albedo;
    eval.pInSpecularAlbedo = in.specular_albedo;
    eval.pInResponsivityMask = in.responsivity;
    eval.pInNormals = in.normal_roughness;
    eval.pInRoughness = in.normal_roughness;  // packed: read from the normals' alpha
    eval.InJitterOffsetX = in.jitter_x;
    eval.InJitterOffsetY = in.jitter_y;
    eval.InRenderSubrectDimensions = {in.width, in.height};
    eval.InReset = in.reset ? 1 : 0;
    eval.InMVScaleX = in.mv_scale_x;
    eval.InMVScaleY = in.mv_scale_y;
    eval.InFrameTimeDeltaInMsec = in.frame_time_ms;
    const NVSDK_NGX_Result result = NGX_D3D12_EVALUATE_DLSSD_EXT(cmd, feature_, rr_params_, &eval);
    if (CheckDescriptorFailure()) return false;
    if (NVSDK_NGX_FAILED(result)) {
      status_ = "Ray Reconstruction evaluation failed " + Hex(result);
      return false;
    }
    return true;
  }
  NVSDK_NGX_D3D12_DLSS_Eval_Params eval = {};
  eval.Feature.pInColor = in.color;
  eval.Feature.pInOutput = in.output;
  eval.pInDepth = in.depth;
  eval.pInMotionVectors = in.motion;
  eval.InJitterOffsetX = in.jitter_x;
  eval.InJitterOffsetY = in.jitter_y;
  eval.InRenderSubrectDimensions = {in.width, in.height};
  eval.InReset = in.reset ? 1 : 0;
  eval.InMVScaleX = in.mv_scale_x;
  eval.InMVScaleY = in.mv_scale_y;
  eval.pInExposureTexture = in.exposure;
  eval.pInBiasCurrentColorMask = in.bias_mask;
  eval.InPreExposure = 1.0f;
  eval.InExposureScale = 1.0f;
  eval.InFrameTimeDeltaInMsec = in.frame_time_ms;
  const NVSDK_NGX_Result result = NGX_D3D12_EVALUATE_DLSS_EXT(cmd, feature_, params_, &eval);
  if (CheckDescriptorFailure()) return false;
  if (NVSDK_NGX_FAILED(result)) {
    status_ = "DLSS evaluation failed " + Hex(result);
    return false;
  }
  return true;
}

}  // namespace erdlss
