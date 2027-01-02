// Elden Ring DLSS
// ReShade add-on that replaces ELDEN RING's temporal anti-aliasing (TAA) pass with NVIDIA DLSS.
// At the TAA draw it feeds the game's own color, depth, motion vectors and camera jitter to DLSS, writes the
// result into the TAA's render target and skips the original draw. Optionally it also turns off the game's
// chromatic aberration.
// SPDX-License-Identifier: MIT

#define WIN32_LEAN_AND_MEAN
#define NOMINMAX
#include <windows.h>
#include <d3d12.h>

#define ImTextureID ImU64
#include <imgui.h>
#include <reshade.hpp>

#include <algorithm>
#include <array>
#include <bit>
#include <atomic>
#include <cmath>
#include <cstdio>
#include <cstring>
#include <filesystem>
#include <map>
#include <fstream>
#include <mutex>
#include <numeric>
#include <shared_mutex>
#include <span>
#include <sstream>
#include <string>
#include <string_view>
#include <thread>
#include <unordered_map>
#include <unordered_set>
#include <vector>

#include "descriptors.hpp"
#include "dred.hpp"
#include "dlss.hpp"
#include "dlss_models.hpp"
#include "fade_pattern.hpp"
#include "frame_generation.hpp"
#include "pre_lists.hpp"
#include "problem_report.hpp"
#include "render_scale.hpp"
#include "report_light.hpp"
#include "report_picture.hpp"
#include "rr_guides.hpp"
#include "rt_pipeline.hpp"
#include "shader_registers.hpp"
#include "skin_motion.hpp"
#include "ao_upscale.hpp"
#include "state_tracking.hpp"
#include "stretch.hpp"
#include "taa_jitter.hpp"
#include "kVegetationMaskCs.h"
#include "gpu_profiler.hpp"
#include "light_watch.hpp"
#include "object_blur.hpp"
#include "reflex.hpp"
#include "tree_dump.hpp"
#include "water_ssr.hpp"
#include "wind.hpp"
#include "foliage.hpp"
#include "wind_port.hpp"

extern "C" __declspec(dllexport) const char* NAME = "Elden Ring DLSS";
extern "C" __declspec(dllexport) const char* DESCRIPTION =
    "Replaces ELDEN RING's temporal anti-aliasing with NVIDIA DLSS (DLAA or upscaling). Uses the NVIDIA DLSS SDK. "
    "https://github.com/masonpetrosky/EldenRingDLSS";

using namespace reshade::api;
using erdlss::RegisterKind;

namespace {

namespace fs = std::filesystem;

// Passes recognized by the shader debug names the game ships in its bytecode.
enum class Pass : uint8_t {
  kOther, kScene, kMotionPrep, kTaa, kSharpen, kToneMap, kBlendUi,
  kEmissiveGlow,  // the glow pass that reads the scene's emissive buffer
  kDofCoc,        // the depth of field pass that reads the half-size depth
  kLightZone,     // GXEnvMapRegion[Box]: the surrounding light of one of the game's environment-map zones (ZoneDraw)
  kLightAmbient,  // GXLightDeferredAO: the light of the environment-map zones and the mask of shadows and AO put together
  kLightDir,      // the sun light pass, which reads the complete G-buffer (Ray Reconstruction's guides)
  kLightSum,      // GXLightComposite: the finished light, diffuse and specular
  kAoScreen,      // the AO chain's first pass (half size): the screen-space AO, near the camera the ray traced one instead
  kAoReproj,      // the AO chain's temporal pass (half size)
  kAoUpscale,     // the AO chain's bilateral upscale to full size
  kCameraMotion,  // MotionBlurWriteCMBVelocity: the camera's motion from depth, under the velocity draws
  kMotionBlur,    // the motion blur's first pass after the TAA (runs only with the game's motion blur on)
  // The water's screen-space reflections (water_ssr.hpp): the half-size depth's 2x2 downscale, the linear depth, the
  // water's reflection draws (M[...]_FwdSsr), the reflection's mip downscale and blur, and the forward draws (the
  // water's lighting reads the reflection there).
  kDepthHalf, kSsrConvert, kSsrWater, kSsrDown, kSsrBlur, kForward,
};

// cbSceneParam, bound at vertex shader register b8 by the scene shaders. Offsets are in floats.
constexpr uint32_t kSceneParamRegister = 8;
constexpr uint32_t kSceneParamBytes = 1424;
constexpr size_t kScreenSize = 16 / 4;           // float4 FC_ScreenSize
constexpr size_t kCameraPos = 48 / 4;            // float4 SC_CameraPos (the map's coordinates)
constexpr size_t kMatrixProj = 256 / 4;          // float4x4 FC_MatrixProj, column-major
constexpr size_t kMatrixViewProj = 384 / 4;      // float4x4 VC_MatrixViewProj, relative to SC_CameraPos
constexpr size_t kPrevCameraPos = 448 / 4;       // float4 SC_PrevCameraPos
constexpr size_t kPrevMatrixViewProj = 464 / 4;  // float4x4 VC_PrevMatrixViewProj, relative to SC_PrevCameraPos
constexpr size_t kSceneExposure = 1152 / 4;      // float SC_SceneExposure
constexpr size_t kPreExposure = 1160 / 4;        // float SC_PreExposure
constexpr size_t kScreenPercentage = 1376 / 4;   // float4 SC_DynamicResolution_ScreenPercentage
constexpr size_t kVelocityEncode = 1120 / 4;     // float4 FC_VelocityEncodeParam (scale, bias)

struct SceneParams {
  float width = 0, height = 0;
  float jitter_ndc_x = 0, jitter_ndc_y = 0;
  float exposure = 1, pre_exposure = 1;
  float screen_percentage = 1;
  float percentages[8] = {1, 1, 1, 1, 1, 1, 1, 1};  // SC_DynamicResolution_ScreenPercentage and the secondary
  float velocity_scale = 1, velocity_bias = 0;
  float camera[3] = {0, 0, 0};
  // FC_MatrixProj's depth terms (reversed Z): device depth = depth_scale + depth_bias / view depth.
  float depth_scale = 0, depth_bias = 0;
  erdlss::FgCamera fg;  // the camera for frame generation
};

// A constant edit to apply when its command list is submitted after the TAA: what the memory held at the recording, and
// what to write.
struct PendingEdit {
  resource buffer = {0};
  uint64_t offset = 0;
  uint32_t count = 0;
  float before[16] = {}, values[16] = {};
};

// Writes a pending edit. Not if the memory holds neither what was read nor the edit itself (draws can share an
// allocation): then the game has given it to another pass since, perhaps one the GPU has still to run.
bool ApplyPendingEdit(void* memory, const PendingEdit& edit) {
  const size_t size = edit.count * sizeof(float);
  if (std::memcmp(memory, edit.values, size) == 0) return true;
  if (std::memcmp(memory, edit.before, size) != 0) return false;
  std::memcpy(memory, edit.values, size);
  return true;
}

// How the game changes from the ray traced AO to its screen-space AO with the distance (SplitAo).
struct AoBlend {
  bool known = false;
  float start = 0.0f, range = 0.0f;  // meters from the camera
  float inv_proj[16] = {};
};

struct __declspec(uuid("2b0f6a0e-6a47-4c2b-9d2a-5b3c6a1f9e11")) CmdData {
  pipeline current = {0};
  erdlss::rt_pipeline::Bindings rays;
  Pass pass = Pass::kOther;
  int scene_attempts = 0;
  bool scene_valid = false;
  SceneParams scene;
  resource depth = {0};       // main depth, bound to the motion-vector prep pass as its stencil source
  resource depth_copy = {0};  // the depth copy the same pass samples
  bool dlss_applied = false;  // DLSS replaced the TAA in this command list
  bool taa_passthrough = false;  // the TAA only passed the image on (upscaling: DLSS runs at the UI composite)
  // Upscaling at the TAA: this command list's passes come after an upscaled TAA (its own draws after the TAA, or the
  // whole list when its kind was seen submitted after the TAA's), sized for the scene's share `post_scale` of the
  // `out_width` x `out_height` targets.
  bool post_fix = false;
  bool indirect_viewport = false;  // temporarily overridden for an ExecuteIndirect particle draw
  float post_scale[2] = {1, 1};
  uint32_t out_width = 0, out_height = 0;
  // The kind of list: the pipeline of its first draw or dispatch (one engine job records one list).
  uint64_t signature = 0;
  bool signed_ = false;
  bool wind_coverage = false;
  bool has_taa = false;  // the TAA was recorded here
  erdlss::JitterCheck::Frame jitter;  // and the camera offset DLSS was told for it
  AoBlend ao_blend;      // the AO chain's first pass was recorded here
  bool rr_dump = false;  // copy the back buffer at the first present after this RR output is submitted
  uint64_t guide_extent = 0, rr_extent = 0;  // scene size written / consumed by this list
  uint64_t first_target = 0;  // the texture the first draw drew into (part of the signature)
  int kind_state = -1;        // the kind's state (KindState) when the list was signed, for the logs
  bool has_ui = false;        // the final UI composite was recorded here: the frame's last list
  bool fades = false;         // the bound pipeline fades by the game's pattern into color targets (fade_pattern.hpp)
  bool fade_list = false;     // one of this list's pipelines does
  bool fade_offered = false;  // and one of its draws has shown the texture it reads, or none is wanted
  // A list whose kind comes both before and after the TAA (the fire's distortion and sparks, the grace flame):
  // decided when it is submitted. Its corrected draws are recorded twice under a GPU predicate (slot `pred_slot`,
  // written at submission) and its constant edits wait for the submission (`edits`).
  bool dual = false;
  uint32_t pred_slot = 0;
  std::vector<struct PendingEdit> edits;
  // Wind: the game's cbSceneParam/cbPerFrame addresses last patched in this command list and the patched slot.
  uint64_t wind_scene = 0, wind_frame = 0, wind_prev = 0;
  bool wind_streams_bound = false;  // the wind stream buffers are bound as stream-output targets
  bool tree_wind_patched = false;   // a tree wind copy was written in this command list (inline patches)
  int tree_batch = -1;  // this list's tree patches: before it (1, or 2 also checked at the draws), inline (0)
  std::vector<erdlss::WindMotion::TreeJob> tree_jobs;  // tree wind patches, run right before this list is executed
  std::vector<erdlss::SkinMotion::Job> skin_jobs;  // NPC patches, likewise
  uint64_t skin_scope = 0;  // bone windows belong to this recording, not to another parallel list
  uint64_t index_va = 0;            // GPU address of the bound index buffer view (identifies NPC mesh parts)
  // GPU profiler (dev): the next draw or dispatch starts a segment; draws in the current one, its kind (1 draws,
  // 2 dispatches, 3 rays, 4 acceleration-structure builds) and compute pipeline.
  bool prof_dirty = true;
  uint32_t prof_draws = 0;
  int prof_kind = 0;
  uint64_t prof_pipeline = 0;
  std::vector<erdlss::LightDraw> lights;  // the named passes recorded here (problem reports, dev remote "lightwatch")
  uint64_t shadow_part = 0;               // the last draw into a depth target alone: its target and viewport,
  size_t shadow_at = 0;                   // and where `lights` counts that
};

struct Config {
  std::atomic<bool> enabled{false};
  int preset = dlss_models::kAuto;
  // Share of the output size (per axis) the scene renders at while DLSS is on, through the engine's dynamic
  // resolution (render_scale.hpp); DLSS upscales the rest. 1 = DLAA.
  std::atomic<float> render_scale{1.0f};
  int toggle_key = VK_F9;
  bool game_sharpening = false;  // run the game's TAA sharpening filter on the DLSS output
  float sharpen_strength = 0.25f;  // its strength while DLSS is on (the game uses 0.25)
  bool game_exposure = true;     // give DLSS the tonemapper's exposure instead of letting it estimate one
  // Texture LOD bias for material samplers. NVIDIA's guidance is native bias + log2(render / display) - 1, i.e.
  // -1 for DLAA; the game's own samplers use 0. Samplers are created at startup, so changes need a restart.
  float mip_bias = -1.0f;
  // The game's lens effect that pulls red and blue apart toward the left and right screen edges.
  bool chromatic_aberration = true;
  // Wind sways the game's vegetation without motion vectors. This is the strength of DLSS's bias-current-color mask
  // on the TAA's object class 3 (vegetation and natural rocks): 0 = off, 1 = rely on the current frame there.
  // DLSS 310.x ignores the mask for DLAA with every preset (F, K, L, M tested), so it stays an ini/remote setting
  // for testing newer DLSS versions.
  float vegetation_mask = 0.0f;
  bool mask_everything = false;  // development test: mask the whole screen (not saved)
  // Motion vectors for wind-animated vegetation (wind.hpp). Experimental; costs GPU time and about 16 * 2 * capacity
  // bytes of video memory.
  bool wind_motion = false;
  // 1: ported vertex shader for the grass family (wind_port.hpp); 0: stream output of the game's own shaders for all
  // animated materials (wind.hpp). Read at startup.
  int wind_mode = 1;
  int wind_capacity = 8;  // stream output: millions of streamed vertices per frame
  // Ported path: SpeedTree trees and shrubs through the stream-output path, with last frame's tree wind rebuilt on the
  // GPU (tree_wind.hlsl); WindTreeCapacity is its millions of streamed vertices per frame.
  bool wind_trees = false;
  std::atomic<float> rr_foliage{1.0f};
  std::atomic<int> wind_tree_distance{0};  // metres from the camera, 0 = unlimited
  // DLSS Ray Reconstruction instead of super resolution (docs/raytracing.md): it denoises the game's ray traced
  // shadows and AO itself (the game's denoiser passes its input through while RR runs) and upscales.
  std::atomic<bool> ray_reconstruction{false};
  int wind_tree_capacity = 4;
  // Ported path, development option: replace the grass depth prepasses' pixel shader so they write the motion
  // themselves instead of drawing the batch a second time (wind_prepass.hlsl). Works, but costs more than the second
  // draw: the wind math runs for every prepass fragment, overdraw included (docs/recon.md).
  bool wind_prepass = false;
  // Motion vectors for enemies and animals (skin_motion.hpp), through the wind's stream-output path.
  bool npc_motion = false;
  // Object-only motion blur (object_blur.hpp): the game's motion blur without the camera's motion.
  bool object_blur = false;
  bool reflex = false;  // NVIDIA Reflex low-latency mode, injected at the present (reflex.hpp)
  // DLSS Frame Generation (frame_generation.hpp): 0 off (Streamline is not loaded), 2 to 6 the frame multiplier, -1
  // dynamic. Loading Streamline is decided at startup; the multiplier can change while the game runs.
  int frame_generation = 0;
  bool frame_generation_ui = true;
  bool allow_proton_fg = false;  // startup-only experimental opt-in
  // While upscaling, the water's screen-space reflections at the size the game uses at a 100% render scale
  // (water_ssr.hpp) instead of its share of it.
  bool water_reflections = true;
  bool light_zone_fix = true;  // keeps the game's surrounding light from dropping out for a few frames (ZoneDraw)
  std::atomic<bool> smooth_fades{true};  // moves the game's fade pattern every frame, so DLSS averages it (fade_pattern.hpp)
  std::atomic<bool> even_jitter{true};  // few and even camera positions while upscaling, by the DLSS model (ChooseJitter)
  bool dred = false;  // development: D3D12 crash breadcrumbs (dred.hpp), read at startup
  bool flip_jitter_x = false;
  bool flip_jitter_y = false;
  bool flip_motion = false;
  bool use_depth_copy = false;
};

constexpr float kMinRenderScale = 0.33f;

// A render scale as set by the player. 0.67 stands for DLSS's Quality mode, which is two thirds: only the exact size gives
// every output pixel the same samples (ChooseJitter).
float RenderScaleSetting(float value) {
  if (std::fabs(value - 0.67f) < 0.005f) return 2.0f / 3.0f;
  return std::clamp(value, kMinRenderScale, 1.0f);
}

Config g_config;
fs::path g_addon_dir;
fs::path g_ini_path;

// ReShade also reports events from other APIs (for example NVAPI's small D3D11 device).
// Only the game's D3D12 device owns our resources, command-list metadata and frame clock.
std::atomic<device*> g_device{nullptr};
erdlss::Dlss g_dlss;

// NGX (DLSS) and NVAPI (Reflex) start on a thread of their own once the game's device exists (StartNvidia). ReShade
// reports the device from inside the game's D3D12CreateDevice, and under Proton NGX's start never returned there
// (GitHub issue #1). Until g_nvidia_ready, g_dlss and g_reflex belong to that thread and the game keeps its TAA.
std::thread g_nvidia_thread;
std::atomic<bool> g_nvidia_ready{false};
std::atomic<uint64_t> g_nvidia_start_ms{0};  // GetTickCount64() when the thread started

// Wind motion vectors. Animated materials' G-buffer pipelines are kept from pipeline creation (shaders and states),
// so the stream-output copies can be built whenever the feature is switched on.
struct WindSource {
  std::string name;
  pipeline_layout layout = {0};
  std::vector<uint8_t> vs, ps;
  std::vector<std::string> semantics;  // one per input element
  std::vector<input_element> elements;  // semantic pointers are refreshed from `semantics` before use
  blend_desc blend;
  rasterizer_desc rasterizer;
  depth_stencil_desc depth_stencil;
  std::vector<format> render_targets;
  format depth_format = format::unknown;
  uint32_t sample_mask = UINT32_MAX, sample_count = 1;
  primitive_topology topology = primitive_topology::triangle_list;
  bool other_stages = false;  // hull, domain or geometry shader: no full copy
};
std::mutex g_wind_mutex;
std::unordered_map<uint64_t, WindSource> g_wind_sources;
erdlss::WindMotion g_wind;
erdlss::WindPort g_wind_port;
std::atomic<bool> g_wind_ready{false};
std::atomic<bool> g_port_ready{false};
std::atomic<bool> g_wind_failed{false};
std::atomic<bool> g_trees_failed{false};
erdlss::SkinMotion g_skin;  // NPC motion vectors: previous-pose bones for the stream-output path
erdlss::PreLists g_pre;     // the tree wind and NPC patches, run right before the command list that planned them
erdlss::FadePattern g_fades;  // the frame's fade pattern, written by g_pre before the first list that reads it
// Development (remote "treebatch"): where tree wind patches run. 1 (default): before the command list that drew them;
// 0 ("off"): inline at their draws, as before 2026-10-21; 2 ("verify"): before the list and checked at each draw;
// 3 ("alternate"): before the list in odd frames and inline in even ones, for A/B dumps of neighboring frames.
std::atomic<int> g_tree_mode{1};
std::atomic<uint64_t> g_tree_jobs_before{0}, g_tree_jobs_inline{0};    // tree patches recorded, by placement
std::atomic<uint64_t> g_tree_frame_before{0}, g_tree_frame_inline{0};  // of those, the frame's (at its TAA)
std::atomic<bool> g_skin_failed{false};
std::atomic<int> g_npc_stage{3};  // development (ini NpcStage, remote "npcstage"): see StreamSkinDraw
// Development counts of skinned main-camera draws: seen, left to the game (velocity), and where the others stopped.
struct NpcCounts {
  std::atomic<uint64_t> seen{0}, velocity{0}, prepare{0}, inputs{0}, patch{0}, streamed{0}, replaced{0};
  std::atomic<uint64_t> not_player{0};  // of `streamed`, parts the game draws velocity for that are not the player's
  std::atomic<uint64_t> forward{0};     // of `streamed`, forward-pass draws (IsForwardSkinMaterial)
};
NpcCounts g_npc_counts;
// Mesh parts (PartKey) that the game draws velocity for, with the frame it last did: the player's always; with the
// game's motion blur on, also nearby creatures, which the game may stop drawing velocity for. The player's are left to
// the game while it does (StreamSkinDraw).
std::shared_mutex g_velocity_mutex;
std::unordered_map<uint32_t, uint64_t> g_velocity_parts;
// Skinned pipelines that write the stencil's object class (the top two bits, replaced by the reference value), with
// their material names; read at every skinned draw the game also draws velocity for.
std::shared_mutex g_stencil_writers_mutex;
std::unordered_map<uint64_t, std::string> g_stencil_writers;
erdlss::ObjectBlur g_object_blur;
std::atomic<bool> g_object_blur_failed{false};
erdlss::Reflex g_reflex;
// DLSS Frame Generation through Streamline (ini FrameGeneration); while Streamline runs, its Reflex replaces g_reflex.
erdlss::FrameGeneration g_fg;
erdlss::GpuProfiler g_profiler;  // dev remote "gpuprofile"
erdlss::LightWatch g_light_watch;  // problem reports, dev remote "lightwatch"
erdlss::ReportPicture g_report_picture;
erdlss::ReportLight g_report_light;
// Ini ProblemReport: 0 off, 1 keep the last seconds for a report, 2 in full detail (development). ReportKey (F8) saves.
std::atomic<int> g_report_mode{0};
int g_report_key = VK_F8;
std::mutex g_report_mutex;
std::string g_report_state;  // for the overlay
std::string g_report_effects = "unknown";  // the ReShade effects that are on, under g_report_mutex
std::atomic<uint32_t> g_frame_state{0};  // FrameFacts bits of the frame being made
// The thread that writes a report runs this add-on's code, so the add-on waits for it before it goes.
struct ReportThread {
  std::thread thread;
  void Wait() {
    if (thread.joinable()) thread.join();
  }
  ~ReportThread() {
    if (thread.joinable()) thread.detach();  // the process is ending
  }
} g_report_thread;
std::atomic<uint64_t> g_blur_frame{0};  // g_frame of the game's last motion blur (0: not seen)
std::atomic<uint64_t> g_wind_errors{0};
std::atomic<uint64_t> g_wind_resolves{0};
std::string g_wind_error;  // first error, under g_wind_mutex
std::mutex g_dlss_mutex;

std::shared_mutex g_pipeline_mutex;
struct PipelineUse {
  Pass pass = Pass::kOther;
  bool fades = false;  // CmdData::fades
};
std::unordered_map<uint64_t, PipelineUse> g_pipelines;
std::unordered_set<uint64_t> g_hdr_composites;  // those of kBlendUi that write HDR, under g_pipeline_mutex
std::atomic<bool> g_output_hdr{false};          // the game's last composite was one of them

std::mutex g_scene_mutex;
SceneParams g_scene;  // most recent valid scene constants, for command lists without their own
std::atomic<uint64_t> g_scene_rejected{0};  // scene constants of the right size from other cameras (other depth)
std::atomic<uint64_t> g_scene_accept_frame{0};
std::atomic<uint64_t> g_depth{0};
std::atomic<uint64_t> g_depth_copy{0};
std::atomic<uint32_t> g_render_width{0};   // the TAA's target size (= output size)
std::atomic<uint32_t> g_render_height{0};
std::atomic<uint32_t> g_input_width{0};    // the scene's top-left share of it at the last TAA
std::atomic<uint32_t> g_input_height{0};

// The engine's dynamic-resolution scale, held at the render scale while DLSS is on, and the TAA's jitter cycle,
// lengthened while upscaling.
erdlss::RenderScale g_render_scale;
erdlss::TaaJitter g_taa_jitter;
bool g_render_scale_missing = false;  // the pattern was not found
bool g_render_scale_set = false;      // a scale below 1 was written
bool g_mv_full_basis = false;         // development: motion vectors in output instead of render heights

// Upscaling (render scale below 1). Everything after the TAA runs at the render size, as the engine intends, and on
// PC nothing scales the finished scene up: the final composite (GXSimple_BlendUI) reads HDRScene one to one. So the
// TAA only passes the jittered image on and records the frame's DLSS inputs, and DLSS upscales HDRScene (tonemapped,
// display-encoded) at the composite, before the UI goes on top at full size.
struct UpscaleInputs {
  resource depth = {0}, motion = {0};
  uint32_t width = 0, height = 0;  // render size: the scene's top-left share of the targets
  float jitter_x = 0, jitter_y = 0, mv_scale = 0;
  bool reset = false;
  uint64_t frame = 0;  // g_frame when recorded; used in that frame only
};
UpscaleInputs g_upscale;                     // under g_dlss_mutex
std::atomic<uint64_t> g_last_upscale{0};     // g_frame of the last upscaled frame (either path)
std::atomic<uint64_t> g_last_dlss{0};        // g_frame of the last frame DLSS made, at any render scale
// g_frame when DLSS last asked for the render scale without upscaling: when the feature was created, and when the
// engine renders at full size with a feature for the scale (e.g. after a loading screen, where nothing upscaled and
// the scale went back to 1). The feature only takes the scaled size, so the engine switches first.
std::atomic<uint64_t> g_scale_requested{0};
bool g_upscale_at_composite = false;         // development (remote "upscaleat"): the composite path above
std::vector<uint32_t> g_jitter_override;      // development (remote "jitter"; empty = ChooseJitter), present thread

// Upscaling at the TAA (the default, NVIDIA's placement): DLSS runs where DLAA does. The engine queues the passes
// after the TAA with render-size viewports and constants before the TAA even runs (docs/recon.md, round 4), so each
// one recorded after the TAA in its command list is corrected as it is recorded (CorrectPostPass), and the buffers
// they read that the scene rendered at the render size are stretched to full size first (stretch.hpp).
erdlss::Stretch g_stretch;
bool g_stretch_failed = false;
bool g_post_fix = true;                       // development (remote "postfix on|off")
bool g_stretch_inputs = true;                 // development (remote "stretch on|off")
// Ray Reconstruction (MakeRrGuides, ReplaceTaa): its guide buffers, drawn at the sun light pass, and whether the last
// TAA ran it (the game's ray tracing denoiser passes its input through meanwhile).
erdlss::RrGuides g_rr_guides;
erdlss::AoUpscale g_ao_upscale;
bool g_ao_upscale_failed = false;
bool g_rr_guides_failed = false;
std::atomic<uint64_t> g_guides_frame{0}, g_guides_runs{0};
std::atomic<uint64_t> g_guide_extent{0};
constexpr uint64_t GuideExtent(uint32_t width, uint32_t height) {
  return (uint64_t{width} << 32) | height;
}
// Lighting and TAA can be recorded in parallel across a Present. Check the actual
// submission order. Each TAA consumes the guides preceding it on the game's graphics queue.
struct GuideSubmissions {
  std::atomic<uint64_t> pending{0}, matched{0}, missing{0};
  // A loading screen or a resolution change can leave textures from the old view alive.
  // Require two consecutive lighting/TAA pairs on the queue before denoising a new view.
  std::atomic<uint64_t> last{0}, ready{0}, submitted_at{0};
  void Reset() {
    pending = last = ready = submitted_at = 0;
  }
  bool Ready(uint64_t extent, uint64_t frame) const {
    return extent != 0 && ready.load() == extent && submitted_at.load() + 2 >= frame;
  }
  bool Submit(const CmdData& data, uint64_t frame) {
    if (data.guide_extent) pending = data.guide_extent;
    if (!data.has_taa) return true;
    const uint64_t actual = pending.exchange(0);
    const uint64_t previous = last.exchange(actual);
    const uint64_t previous_at = submitted_at.exchange(frame);
    ready = previous == actual && previous_at + 2 >= frame ? actual : 0;
    if (data.rr_extent == 0) return true;
    if (data.rr_extent != actual) {
      ++missing;
      return false;
    }
    ++matched;
    return true;
  }
};
GuideSubmissions g_guide_submissions;
std::atomic<uint64_t> g_guide_late{0};  // TAA recorded on a different Present counter
std::atomic<bool> g_rr_active{false};
std::atomic<uint64_t> g_rr_last_frame{0};
std::atomic<float> g_rr_scale{1.0f};
std::atomic<int> g_rr_preset{0};
std::atomic<int> g_rr_model{0};  // Last successful RR creation. NGX may override the hint.
// The frame of the last DispatchRays: Ray Reconstruction only runs while the game's ray tracing is on (without it
// there is nothing to denoise and DLSS super resolution is cheaper).
std::atomic<uint64_t> g_last_rays_frame{0};
std::string g_rr_dump_name;  // next RR inputs and output (under g_dump_mutex)
std::atomic<bool> g_rr_dump_present{false};
// The scene color the TAA reads (its SourceTex), for the pass log. (Not a rule for corrections: the game draws into it
// again after the TAA.)
std::atomic<uint64_t> g_taa_source{0};
// Command list kinds: the pipeline name of each signature, for logs.
std::mutex g_kind_names_mutex;
std::unordered_map<uint64_t, std::string> g_kind_names;
std::atomic<uint64_t> g_post_fixes{0};        // corrected passes, for the overlay and logs
// The engine records its jobs' command lists in parallel, so the passes after the TAA are mostly in other lists,
// recorded at the same time. Their order shows when they are submitted: every list submitted after the TAA's in a
// frame is post-processing. Lists are recognized by their first pipeline; kinds seen only after the TAA are corrected
// when they are recorded in later frames. Kinds not seen yet, and those that may change sides (g_dual_rule), are
// decided at submission.
std::mutex g_kinds_mutex;
// Signature -> where it was submitted in its last 64 frames with a TAA (bit set = after the TAA). The game does not
// keep every list on one side: the list with the fire's heat distortion and sparks comes after the TAA almost always
// but before it every 10-20 seconds (without upscaling both orders give the same image), and the title screen orders
// some lists differently. The majority decides; a kind marked as both for good stayed uncorrected in the world.
struct ListKind {
  uint64_t history = 0;
  uint32_t count = 0;
  uint64_t last_log = 0;
  bool mixed = false;  // seen on both sides at some point: decided at submission from then on
};
std::unordered_map<uint64_t, ListKind> g_list_kinds;  // under g_kinds_mutex

// This frame's submitted lists (signature, after the TAA), learned at present only if the frame had a TAA: menus and
// loading screens have none.
std::vector<std::pair<uint64_t, bool>> g_frame_lists;  // under g_kinds_mutex
bool g_frame_taa_submitted = false;  // under g_kinds_mutex; reset at the frame's end
bool g_frame_closed_by_ui = false;   // the frame's UI composite list was submitted (under g_kinds_mutex)
uint64_t g_early_list_frames = 0;    // frames whose next-frame lists came before present
std::atomic<float> g_last_post_scale_x{1.0f}, g_last_post_scale_y{1.0f};  // the last upscaled TAA's share
std::atomic<uint32_t> g_last_out_width{0}, g_last_out_height{0};
std::atomic<uint64_t> g_motion_src{0};       // the scene's motion: the motion prep pass's g_MoveTex
std::atomic<uint64_t> g_emissive{0};         // the emissive buffer: EmissiveToGlowPS's source
std::atomic<uint64_t> g_half_depth{0};       // the half-size depth: LensSimu2_ComputeCoCF's

// Water reflections at the native size while upscaling (water_ssr.hpp; docs/recon.md). The engine's chain is recorded
// in one command list: the half-size depth's 2x2 downscale (whose source, a copy of the full-size depth, the add-on's
// depth pass reads), GXSsrConvertDepth (where the add-on decides for the chain and runs that pass), the water's
// reflection draws, then a downscale and two blurs per mip. The water's lighting reads the result in the forward pass,
// recorded in another list.
erdlss::WaterSsr g_water_ssr;  // under g_ssr_mutex
std::mutex g_ssr_mutex;
bool g_ssr_failed = false;                   // its pipeline could not be made (under g_ssr_mutex)
std::atomic<bool> g_ssr_chain{false};        // the latest chain was drawn into the add-on's textures
std::atomic<uint64_t> g_ssr_chain_frame{0};  // g_frame of the latest such chain
std::atomic<uint64_t> g_ssr_prev_full{0};    // g_frame of the latest SampleColor1 that filled its whole target
// The engine's textures: the reflection (g_RLRTexture), the blur's intermediate and the linear depth.
std::atomic<uint64_t> g_ssr_reflection{0}, g_ssr_blur{0}, g_ssr_linear{0};
std::mutex g_ssr_sources_mutex;
std::unordered_map<uint64_t, uint64_t> g_ssr_depth_sources;  // half-size depth -> the full-size depth it came from
std::atomic<uint64_t> g_ssr_chains{0}, g_ssr_water{0}, g_ssr_steps{0}, g_ssr_lit{0}, g_ssr_misses{0};
std::atomic<uint64_t> g_ssr_lit_dual{0};  // of g_ssr_lit, those in lists decided at submission

// Development pass log (remote "passlog"): every draw after the TAA in one frame, with its viewport and targets.
std::mutex g_passlog_mutex;
std::atomic<uint64_t> g_passlog_frame{0};  // the frame to log, 0 = off
std::vector<std::string> g_passlog;
// The queries of ZoneDraw.
std::mutex g_zone_mutex;
Microsoft::WRL::ComPtr<ID3D12QueryHeap> g_zone_queries;
std::atomic<uint64_t> g_zone_draws{0};

// The pixel (or compute) shader's name of every pipeline, empty for materials, and the registers its shaders declare.
struct PipelineShaders {
  std::string name;
  erdlss::ShaderRegisters vertex, pixel, compute;
};
std::shared_mutex g_name_mutex;
std::unordered_map<uint64_t, PipelineShaders> g_pipeline_shaders;

// States the game leaves a few textures in, from its barriers, for the add-on's own transitions of them.
struct Watched {
  std::atomic<uint64_t> res{0};
  std::atomic<uint32_t> usage{0};  // resource_usage, 0 = no barrier seen yet
};
Watched g_watched[12];
// ReShade calls destroy_resource before Release. Serialize cache use with invalidation; recursive because native
// passes can create/destroy their own resources and reenter the callbacks on the same thread.
std::recursive_mutex g_resource_cache_mutex;
std::atomic<bool> g_track_resource_states{false};

void Watch(uint64_t res) {
  if (res == 0) return;
  std::lock_guard lock(g_resource_cache_mutex);
  for (Watched& w : g_watched)
    if (w.res.load() == res) return;
  for (int round = 0; round < 2; ++round) {
    for (Watched& w : g_watched) {
      uint64_t expected = 0;
      if (w.res.compare_exchange_strong(expected, res)) {
        w.usage = 0;
        return;
      }
    }
    for (Watched& w : g_watched) w.res = 0;  // full: the game recreated its targets; start over
  }
}

resource_usage WatchedUsage(uint64_t res) {
  std::lock_guard lock(g_resource_cache_mutex);
  for (const Watched& w : g_watched)
    if (w.res.load() == res) return static_cast<resource_usage>(w.usage.load());
  return resource_usage::undefined;
}

// resource_usage and D3D12 states share their bits for textures; "general" is COMMON.
D3D12_RESOURCE_STATES ToD3D12(resource_usage usage) {
  const auto v = static_cast<uint32_t>(usage);
  if (v & 0x80000000u) return D3D12_RESOURCE_STATE_COMMON;
  return static_cast<D3D12_RESOURCE_STATES>((v & 0x7FFFu) | ((v & 0x8000u) ? 0x1u : 0u));
}

std::atomic<uint64_t> g_frame{0};
bool RayTracingActive() {
  const uint64_t last = g_last_rays_frame.load();
  return last != 0 && g_frame.load() - last < 30;
}

// 0 unknown, 1 only before the TAA, 2 only after it, 3 both but mostly before, 4 both but mostly after. Kinds 2 and 4
// are corrected. Caller holds g_kinds_mutex.
int KindState(uint64_t signature) {
  const auto it = g_list_kinds.find(signature);
  if (it == g_list_kinds.end() || it->second.count == 0) return 0;
  const uint32_t n = it->second.count;
  const uint64_t mask = n >= 64 ? ~0ull : (1ull << n) - 1;
  const uint32_t after = static_cast<uint32_t>(std::popcount(it->second.history & mask));
  // A kind once seen on both sides keeps being decided at submission (correct on either side): with a plain window
  // the grace flame's list fell back to "before" after 64 frames and flashed in the wrong place when it next came
  // after the TAA.
  if (after == 0) return it->second.mixed ? 3 : 1;
  if (after == n) return it->second.mixed ? 4 : 2;
  return after * 2 > n ? 4 : 3;
}
std::atomic<float> g_frame_time_ms{16.7f};
std::atomic<bool> g_reset{true};
std::atomic<bool> g_recreate{false};

// DLSS writes here (it needs a UAV); the result is then copied into the game's TAA render target.
erdlss::foliage::Hint g_foliage;  // under g_dlss_mutex
std::atomic<uint64_t> g_hint_frames{0};

// DLSS 310.9.16 uses F for the default RR model. Older RR presets do not support the mask.
float FoliageStrength(float strength, int preset) {
  return (preset == 0 || preset == 6) && std::isfinite(strength) ? std::clamp(strength, 0.0f, 1.0f) : 0.0f;
}
resource g_output = {0};
uint32_t g_output_width = 0, g_output_height = 0;
format g_output_format = format::unknown;
struct Retired {
  resource res;
  uint64_t frame;
};
std::vector<Retired> g_retired;

// The tonemapper's exposure (cbSceneParam.SC_SceneExposure, equal to cbToneMap.g_ToneMapSceneLumScale) for DLSS,
// uploaded every frame through a small ring in an upload heap.
constexpr uint32_t kExposureSlots = 8;
constexpr uint32_t kExposureSlotBytes = 512;  // D3D12 texture copies need 512-byte aligned buffer offsets
resource g_exposure = {0};
resource g_exposure_upload = {0};
uint8_t* g_exposure_mapped = nullptr;

// Bias-current-color mask for DLSS, computed from the TAA's stencil copy by vegetation_mask.hlsl.
constexpr uint32_t kVegetationClass = 3;
pipeline_layout g_mask_layout = {0};
pipeline g_mask_pipeline = {0};
bool g_mask_failed = false;
resource g_mask = {0};
resource_view g_mask_uav = {0};
std::unordered_map<uint64_t, resource_view> g_stencil_views;  // stencil copy -> its R8_UINT view

float g_applied_mip_bias = 0.0f;  // bias in effect for this session (fixed at startup)
float TextureBias(float base, float scale) { return base + std::log2(scale); }
bool TextureBiasPending(float current, float base, float scale) {
  return std::fabs(current - TextureBias(base, scale)) >= 0.005f;
}
std::atomic<uint64_t> g_biased_samplers{0};

// Development dump of the TAA's inputs (remote command "mv <frames> [name]"): the rendered part of g_MoveTex, SourceTex
// and g_StencilTex of up to 64 consecutive frames, copied into readback buffers at the TAA draw and saved to shots/ a
// few frames later.
struct Readback {
  resource buffer;
  uint32_t width, height, row_pitch, bytes_per_pixel;
  format fmt;
  uint64_t frame;
  std::string name;
  std::string note;  // appended to the .txt line
};
std::mutex g_dump_mutex;
std::atomic<int> g_dump_remaining{0};
std::string g_dump_name;
uint64_t g_dump_start = 0, g_dump_last = 0;
std::vector<Readback> g_dumps;

// Development statistics of the game's material draws (remote command "vegstats <frames>"). Material vertex shaders
// keep their debug names (...\rasterize\M[...]\Shader\<name>@[cl].vpo.pdb); wind-animated ones read
// cbPerFrame.FC_GlobalTime.
struct MaterialVs {
  std::string name;
  pipeline_layout layout = {0};
  bool reads_time = false;
  bool reads_forces = false;
};
std::shared_mutex g_material_mutex;
std::unordered_map<uint64_t, MaterialVs> g_material_vs;  // pipeline -> its material vertex shader

// Development dump of SpeedTree wind (remote "treedump <frames>"): the frames [first, end) are recorded.
erdlss::TreeDump g_tree_dump;
std::atomic<uint64_t> g_tree_first{0}, g_tree_end{0};
struct MaterialStat {
  uint64_t draws = 0, vertices = 0;
  bool reads_time = false, reads_forces = false;
  pipeline_layout layout = {0};
};
struct TimeSample {
  uint64_t frame;
  float time, dt;
};
std::mutex g_stats_mutex;
std::atomic<int> g_stats_remaining{0};          // frames left to count
std::map<std::string, MaterialStat> g_stats;  // "<pass> <shader>"
std::vector<TimeSample> g_time_samples;

std::atomic<uint64_t> g_taa_draws{0};
std::atomic<uint64_t> g_dlss_frames{0};
std::atomic<uint64_t> g_failures{0};
std::mutex g_info_mutex;
std::string g_taa_info = "尚未看到 TAA 绘制。";
std::string g_logged_info;

void Log(reshade::log::level level, const std::string& message) {
  reshade::log::message(level, ("[ERDLSS] " + message).c_str());
}

// Which ray generation shader the sun shadow dispatch runs (rt_pipeline.hpp): 0 the game's, 1 our port, 2 our port
// plus the AO at the render size (PCG noise), 3 the same with blue noise, 4 (default) with blue noise animated over
// frames. Ini RtShadowRayGen (read only), remote "rtgen".
std::atomic<int> g_rt_shadow_raygen{4};

// Saving another overlay setting after a failed creation or a bad NGX input must not
// change the player's preferred Enabled state.
std::atomic<bool> g_dlss_paused{false};
bool DlssEnabled() { return g_config.enabled && !g_dlss_paused; }

void PauseDlss() {
  g_dlss_paused = true;
  g_rr_active = false;
  g_reset = true;
  g_fg.ResetHistory();
}

// Modes 2-4 (1 AO and 1 sun shadow ray per pixel at the render size, unless rtsamples says otherwise) replace the
// game's ray generation only while Ray Reconstruction runs, which denoises them; otherwise the game's own shaders run.
bool RrProcessingActive() {
  return DlssEnabled() && g_config.ray_reconstruction && !g_upscale_at_composite && !g_recreate.load() &&
         g_rr_active.load() && g_rr_scale.load() == g_config.render_scale &&
         g_frame.load() <= g_rr_last_frame.load() + 1;
}
bool OurAoActive() { return g_rt_shadow_raygen.load() >= 2 && RrProcessingActive(); }

// Every early return restores denoising for subsequent frames. Only a successful RR evaluation enables raw
// processing; its settings and frame also have to match at the earlier lighting passes.
struct RrEvaluation {
  bool applied = false;
  ~RrEvaluation() {
    if (!applied) g_rr_active = false;
  }
  void Complete(bool rr) {
    applied = true;
    g_rr_scale = g_config.render_scale.load();
    g_rr_last_frame = g_frame.load();
    g_rr_active = rr;
  }
};

void SetDlssEnabled(bool enabled) {
  g_rr_active = false;
  g_config.enabled = enabled;
  g_dlss_paused = false;
  g_reset = true;
  g_fg.ResetHistory();
}

void SetRayReconstruction(bool enabled) {
  g_rr_active = false;
  g_config.ray_reconstruction = enabled;
  g_recreate = true;
}

void SetObjectBlur(bool enabled) {
  if (enabled) g_track_resource_states = true;
  g_config.object_blur = enabled;
}
std::mutex g_rt_ao_mutex;
resource g_rt_ao_copy = {0};                  // the shadow output copied after our dispatch, under g_rt_ao_mutex
std::atomic<uint64_t> g_rt_ao_copy_frame{0};  // frame of the last copy + 1 (0: none)

// A requested mode does not prove the replacement shader ran. Only the custom shadow dispatch
// produces this copy, and the overlay can be recorded one frame later.
bool CustomRaysRecent() {
  const uint64_t stamp = g_rt_ao_copy_frame.load();
  return stamp && stamp >= g_frame.load();
}

// --- Configuration -----------------------------------------------------------------------------------------

int ReadInt(const wchar_t* key, int fallback) {
  return static_cast<int>(GetPrivateProfileIntW(L"EldenRingDLSS", key, fallback, g_ini_path.c_str()));
}

void WriteInt(const wchar_t* key, int value) {
  WritePrivateProfileStringW(L"EldenRingDLSS", key, std::to_wstring(value).c_str(), g_ini_path.c_str());
}

float ReadFloat(const wchar_t* key, float fallback) {
  wchar_t text[32] = {};
  GetPrivateProfileStringW(L"EldenRingDLSS", key, L"", text, 32, g_ini_path.c_str());
  wchar_t* end = nullptr;
  const float value = std::wcstof(text, &end);
  return end != text ? value : fallback;
}

void WriteFloat(const wchar_t* key, float value) {
  wchar_t text[32];
  std::swprintf(text, 32, L"%.2f", value);
  WritePrivateProfileStringW(L"EldenRingDLSS", key, text, g_ini_path.c_str());
}

void LoadConfig() {
  g_config.enabled = ReadInt(L"Enabled", 0) != 0;
  g_config.preset = dlss_models::SrSetting(ReadInt(L"Preset", dlss_models::kAuto));
  g_rr_preset = dlss_models::RrSetting(ReadInt(L"RayReconstructionPreset", 0));
  g_config.render_scale = RenderScaleSetting(ReadFloat(L"RenderScale", 1.0f));
  g_config.toggle_key = ReadInt(L"ToggleKey", VK_F9);
  g_report_mode = std::clamp(ReadInt(L"ProblemReport", 0), 0, 2);
  g_report_key = ReadInt(L"ReportKey", VK_F8);
  g_config.game_sharpening = ReadInt(L"GameSharpening", 0) != 0;
  g_config.sharpen_strength = ReadFloat(L"SharpenStrength", 0.25f);
  g_config.game_exposure = ReadInt(L"GameExposure", 1) != 0;
  g_config.mip_bias = ReadFloat(L"MipBias", -1.0f);
  g_config.chromatic_aberration = ReadInt(L"ChromaticAberration", 1) != 0;
  g_config.vegetation_mask = ReadFloat(L"VegetationMask", 0.0f);
  g_config.wind_motion = ReadInt(L"WindMotion", 0) != 0;
  g_config.wind_capacity = std::max(1, std::min(ReadInt(L"WindCapacity", 8), 24));
  g_config.wind_mode = ReadInt(L"WindMode", 1) == 0 ? 0 : 1;
  g_config.wind_prepass = ReadInt(L"WindPrepass", 0) != 0;
  g_config.wind_trees = ReadInt(L"WindTrees", 1) != 0;
  g_config.rr_foliage = FoliageStrength(ReadFloat(L"RrFoliageStability", 1.0f), 0);
  g_config.wind_tree_distance = std::clamp(ReadInt(L"WindTreeDistance", 0), 0, 500);
  g_config.npc_motion = ReadInt(L"NpcMotion", 0) != 0;
  g_config.object_blur = ReadInt(L"ObjectBlur", 0) != 0;
  g_config.reflex = ReadInt(L"Reflex", 0) != 0;
  const int frame_generation = ReadInt(L"FrameGeneration", 0);
  g_config.frame_generation_ui = ReadInt(L"FrameGenerationUI", 1) != 0;
  g_fg.SetUiRecomposition(g_config.frame_generation_ui);
  g_config.allow_proton_fg = ReadInt(L"AllowProtonFG", 0) == 1;
  g_config.frame_generation = frame_generation < 0 ? -1 : frame_generation < 2 ? 0 : std::min(frame_generation, 6);
  g_config.water_reflections = ReadInt(L"WaterReflections", 1) != 0;
  g_config.light_zone_fix = ReadInt(L"LightZoneFix", 1) != 0;
  g_config.smooth_fades = ReadInt(L"SmoothFades", 1) != 0;
  g_config.even_jitter = ReadInt(L"EvenJitter", 1) != 0;
  g_npc_stage = std::clamp(ReadInt(L"NpcStage", 3), 1, 3);
  g_config.dred = ReadInt(L"Dred", 0) != 0;
  g_config.ray_reconstruction = ReadInt(L"RayReconstruction", 0) != 0;
  g_rt_shadow_raygen = std::clamp(ReadInt(L"RtShadowRayGen", 4), 0, 4);
  g_config.wind_tree_capacity = std::max(1, std::min(ReadInt(L"WindTreeCapacity", 4), 16));
  g_config.flip_jitter_x = ReadInt(L"FlipJitterX", 0) != 0;
  g_config.flip_jitter_y = ReadInt(L"FlipJitterY", 0) != 0;
  g_config.flip_motion = ReadInt(L"FlipMotion", 0) != 0;
  g_config.use_depth_copy = ReadInt(L"UseDepthCopy", 0) != 0;
  g_track_resource_states = g_config.render_scale < 1.0f || g_config.object_blur || g_config.frame_generation != 0;
}

void SaveConfig() {
  WriteInt(L"Enabled", g_config.enabled);
  WriteInt(L"Preset", g_config.preset);
  WriteInt(L"RayReconstructionPreset", g_rr_preset.load());
  WriteFloat(L"RenderScale", g_config.render_scale);
  WriteInt(L"ToggleKey", g_config.toggle_key);
  WriteInt(L"ProblemReport", g_report_mode);
  WriteInt(L"ReportKey", g_report_key);
  WriteInt(L"GameSharpening", g_config.game_sharpening);
  WriteFloat(L"SharpenStrength", g_config.sharpen_strength);
  WriteInt(L"GameExposure", g_config.game_exposure);
  WriteFloat(L"MipBias", g_config.mip_bias);
  WriteInt(L"ChromaticAberration", g_config.chromatic_aberration);
  WriteFloat(L"VegetationMask", g_config.vegetation_mask);
  WriteInt(L"WindMotion", g_config.wind_motion);
  WriteInt(L"WindCapacity", g_config.wind_capacity);
  WriteInt(L"WindMode", g_config.wind_mode);
  WriteInt(L"WindPrepass", g_config.wind_prepass);
  WriteInt(L"WindTrees", g_config.wind_trees);
  WriteFloat(L"RrFoliageStability", g_config.rr_foliage.load());
  WriteInt(L"WindTreeDistance", g_config.wind_tree_distance);
  WriteInt(L"NpcMotion", g_config.npc_motion);
  WriteInt(L"ObjectBlur", g_config.object_blur);
  WriteInt(L"Reflex", g_config.reflex);
  WriteInt(L"FrameGeneration", g_config.frame_generation);
  WriteInt(L"FrameGenerationUI", g_config.frame_generation_ui ? 1 : 0);
  WriteInt(L"WaterReflections", g_config.water_reflections);
  WriteInt(L"LightZoneFix", g_config.light_zone_fix);
  WriteInt(L"SmoothFades", g_config.smooth_fades);
  WriteInt(L"EvenJitter", g_config.even_jitter);
  WriteInt(L"RayReconstruction", g_config.ray_reconstruction);
  WriteInt(L"WindTreeCapacity", g_config.wind_tree_capacity);
  WriteInt(L"FlipJitterX", g_config.flip_jitter_x);
  WriteInt(L"FlipJitterY", g_config.flip_jitter_y);
  WriteInt(L"FlipMotion", g_config.flip_motion);
  WriteInt(L"UseDepthCopy", g_config.use_depth_copy);
}

// --- Pass detection ----------------------------------------------------------------------------------------

bool Contains(const shader_desc* shader, std::string_view needle) {
  if (shader == nullptr || shader->code == nullptr || shader->code_size < needle.size()) return false;
  const std::string_view code(static_cast<const char*>(shader->code), shader->code_size);
  return code.find(needle) != std::string_view::npos;
}

Pass Classify(uint32_t count, const pipeline_subobject* subobjects) {
  const shader_desc* vs = nullptr;
  const shader_desc* ps = nullptr;
  for (uint32_t i = 0; i < count; ++i) {
    if (subobjects[i].type == pipeline_subobject_type::vertex_shader)
      vs = static_cast<const shader_desc*>(subobjects[i].data);
    else if (subobjects[i].type == pipeline_subobject_type::pixel_shader)
      ps = static_cast<const shader_desc*>(subobjects[i].data);
  }
  if (Contains(ps, "\\PostProcess\\TempAA")) return Pass::kTaa;
  if (Contains(ps, "\\PostProcess\\StencilAndMotionVectorPreprocess")) return Pass::kMotionPrep;
  if (Contains(ps, "\\PostProcess\\SharpenFilter")) return Pass::kSharpen;
  if (Contains(ps, "\\PostProcess\\ToneMap_")) return Pass::kToneMap;
  if (Contains(ps, "GXSimple_BlendUI")) return Pass::kBlendUi;  // final composite: the UI over the finished scene
  if (Contains(ps, "EmissiveToGlowPS")) return Pass::kEmissiveGlow;
  if (Contains(ps, "LensSimu2_ComputeCoC")) return Pass::kDofCoc;
  if (Contains(ps, "GXLightAcc_DDirLightShadowed")) return Pass::kLightDir;
  if (Contains(ps, "GXEnvMapRegion[Box]")) return Pass::kLightZone;
  if (Contains(ps, "GXLightDeferredAO")) return Pass::kLightAmbient;
  if (Contains(ps, "GXLightComposite")) return Pass::kLightSum;
  if (Contains(ps, "ScreenSpaceAO2_SeparatedReProj")) return Pass::kAoReproj;
  if (Contains(ps, "ScreenSpaceAO2_BilateralUpScale")) return Pass::kAoUpscale;
  if (Contains(ps, "ScreenSpaceAO2")) return Pass::kAoScreen;  // alone, _WithNormal, _ReProj or _WithNormalReProj
  if (Contains(ps, "MotionBlurWriteCMBVelocity")) return Pass::kCameraMotion;
  if (Contains(ps, "MotionBlur_WriteVelocityAndDepthPack_DownScale")) return Pass::kMotionBlur;
  if (Contains(ps, "DepthScale2x2OutputDepth")) return Pass::kDepthHalf;
  if (Contains(ps, "GXSsrConvertDepth")) return Pass::kSsrConvert;
  if (Contains(ps, "GXSsrTexDownScale")) return Pass::kSsrDown;
  if (Contains(ps, "GXSsrTexBlur2")) return Pass::kSsrBlur;
  if (Contains(ps, "_FwdSsr")) return Pass::kSsrWater;
  if (Contains(vs, "_Velo")) return Pass::kScene;
  if (Contains(ps, "_Fwd")) return Pass::kForward;
  return Pass::kOther;
}

// --- Binding lookups ---------------------------------------------------------------------------------------

// The descriptor tables bound for a stage, or end().
auto BoundTables(state_tracking& state, shader_stage stage) {
  auto it = state.descriptor_tables.find(stage == shader_stage::compute ? shader_stage::all_compute
                                                                         : shader_stage::all_graphics);
  // Compute tables are not always tracked under all_compute (the ray tracing denoiser's were not): take any key with
  // the compute stage.
  if (it == state.descriptor_tables.end() && stage == shader_stage::compute)
    it = std::find_if(state.descriptor_tables.begin(), state.descriptor_tables.end(),
                      [](const auto& entry) { return (entry.first & shader_stage::compute) != 0; });
  return it;
}

resource BoundResource(command_list* cmd_list, shader_stage stage, uint32_t reg) {
  device* const dev = cmd_list->get_device();
  auto* const state = cmd_list->get_private_data<state_tracking>();
  auto* const descriptors = dev->get_private_data<erdlss::Descriptors>();
  if (state == nullptr || descriptors == nullptr) return {0};
  const auto it = BoundTables(*state, stage);
  if (it == state->descriptor_tables.end()) return {0};
  descriptor_heap heap = {0};
  uint32_t offset = 0;
  if (!descriptors->Find(dev, it->second.first, it->second.second, stage, RegisterKind::kShaderResource, reg, 0,
                         &heap, &offset))
    return {0};
  const resource_view view = descriptors->View(heap, offset);
  return view == 0 ? resource{0} : dev->get_resource_from_view(view);
}

bool ReadSceneParams(command_list* cmd_list, SceneParams* out) {
  device* const dev = cmd_list->get_device();
  auto* const state = cmd_list->get_private_data<state_tracking>();
  auto* const descriptors = dev->get_private_data<erdlss::Descriptors>();
  if (state == nullptr || descriptors == nullptr) return false;
  const auto it = state->descriptor_tables.find(shader_stage::all_graphics);
  if (it == state->descriptor_tables.end()) return false;
  descriptor_heap heap = {0};
  uint32_t offset = 0;
  if (!descriptors->Find(dev, it->second.first, it->second.second, shader_stage::vertex,
                         RegisterKind::kConstantBuffer, kSceneParamRegister, 0, &heap, &offset))
    return false;
  const buffer_range range = descriptors->Buffer(heap, offset);
  if (range.buffer == 0 || range.size < kSceneParamBytes) return false;

  void* mapped = nullptr;
  if (!dev->map_buffer_region(range.buffer, range.offset, kSceneParamBytes, map_access::read_only, &mapped))
    return false;
  float f[kSceneParamBytes / 4];
  std::memcpy(f, mapped, sizeof(f));
  dev->unmap_buffer_region(range.buffer);

  // A perspective projection stored column-major ends in the column (0, 0, 1, 0); the jitter lives in the
  // z row of the first two columns and is a fraction of a pixel.
  const float* proj = f + kMatrixProj;
  if (!(proj[0] > 0 && proj[5] > 0 && proj[12] == 0 && proj[13] == 0 && proj[14] == 1 && proj[15] == 0 &&
        std::fabs(proj[2]) < 0.01f && std::fabs(proj[6]) < 0.01f && f[kScreenSize] >= 64 &&
        f[kScreenSize + 1] >= 64))
    return false;
  out->width = f[kScreenSize];
  out->height = f[kScreenSize + 1];
  out->jitter_ndc_x = proj[2];
  out->jitter_ndc_y = proj[6];
  out->exposure = f[kSceneExposure];
  out->pre_exposure = f[kPreExposure];
  out->screen_percentage = f[kScreenPercentage];
  std::memcpy(out->percentages, f + kScreenPercentage, sizeof(out->percentages));
  out->velocity_scale = f[kVelocityEncode];
  out->velocity_bias = f[kVelocityEncode + 1];
  std::memcpy(out->camera, f + kCameraPos, sizeof(out->camera));
  out->depth_scale = proj[10];
  out->depth_bias = proj[11];
  std::memcpy(out->fg.proj, proj, sizeof(out->fg.proj));
  std::memcpy(out->fg.view_proj, f + kMatrixViewProj, sizeof(out->fg.view_proj));
  std::memcpy(out->fg.prev_view_proj, f + kPrevMatrixViewProj, sizeof(out->fg.prev_view_proj));
  std::memcpy(out->fg.position, f + kCameraPos, sizeof(out->fg.position));
  std::memcpy(out->fg.prev_position, f + kPrevCameraPos, sizeof(out->fg.prev_position));
  return true;
}

const char* FormatName(format f) {
  switch (f) {
    case format::r11g11b10_float: return "R11G11B10_FLOAT";
    case format::r16g16_float: return "R16G16_FLOAT";
    case format::r16g16b16a16_float: return "R16G16B16A16_FLOAT";
    case format::r32_g8_typeless: return "R32G8X24_TYPELESS";
    case format::d32_float_s8_uint: return "D32_FLOAT_S8X24_UINT";
    case format::r32_typeless: return "R32_TYPELESS";
    case format::r8g8b8a8_unorm: return "R8G8B8A8_UNORM";
    case format::r10g10b10a2_unorm: return "R10G10B10A2_UNORM";
    default: return "other";
  }
}

std::string Describe(device* dev, resource res) {
  if (res == 0) return "none";
  const resource_desc d = dev->get_resource_desc(res);
  char text[96];
  std::snprintf(text, sizeof(text), "%ux%u %s (%d)", d.texture.width, d.texture.height,
                FormatName(d.texture.format), static_cast<int>(d.texture.format));
  return text;
}

// --- DLSS --------------------------------------------------------------------------------------------------

void RetireOutput() {
  if (g_foliage.coverage != 0)
    g_foliage.ReleaseTextures(g_device.load(), [](resource r) { g_retired.push_back({r, g_frame.load()}); });
  if (g_output != 0) g_retired.push_back({g_output, g_frame.load()});
  g_output = {0};
  g_output_width = g_output_height = 0;
}

bool EnsureOutput(device* dev, uint32_t width, uint32_t height, format fmt) {
  if (g_output != 0 && g_output_width == width && g_output_height == height && g_output_format == fmt) return true;
  RetireOutput();
  const resource_desc desc(width, height, 1, 1, fmt, 1, memory_heap::default_,
                           resource_usage::unordered_access | resource_usage::copy_source |
                               resource_usage::shader_resource);
  if (!dev->create_resource(desc, nullptr, resource_usage::unordered_access, &g_output)) {
    g_output = {0};
    Log(reshade::log::level::error, "Could not create the DLSS output texture.");
    return false;
  }
  dev->set_resource_name(g_output, "EldenRingDLSS output");
  g_output_width = width;
  g_output_height = height;
  g_output_format = fmt;
  return true;
}

bool EnsureExposure(device* dev) {
  if (g_exposure != 0) return true;
  const resource_desc tex(1, 1, 1, 1, format::r32_float, 1, memory_heap::default_,
                          resource_usage::shader_resource | resource_usage::copy_dest);
  const resource_desc upload(kExposureSlots * kExposureSlotBytes, memory_heap::upload, resource_usage::copy_source);
  void* mapped = nullptr;
  if (!dev->create_resource(tex, nullptr, resource_usage::shader_resource, &g_exposure) ||
      !dev->create_resource(upload, nullptr, resource_usage::cpu_access, &g_exposure_upload) ||
      !dev->map_buffer_region(g_exposure_upload, 0, UINT64_MAX, map_access::write_only, &mapped)) {
    Log(reshade::log::level::error, "Could not create the DLSS exposure texture; using auto-exposure.");
    if (g_exposure_upload != 0) dev->destroy_resource(g_exposure_upload);
    if (g_exposure != 0) dev->destroy_resource(g_exposure);
    g_exposure = g_exposure_upload = {0};
    g_config.game_exposure = false;
    return false;
  }
  dev->set_resource_name(g_exposure, "EldenRingDLSS exposure");
  g_exposure_mapped = static_cast<uint8_t*>(mapped);
  return true;
}

// Records the copy of this frame's exposure into the 1x1 texture DLSS reads.
void UploadExposure(command_list* cmd_list, float exposure) {
  const uint64_t offset = (g_frame.load() % kExposureSlots) * kExposureSlotBytes;
  std::memcpy(g_exposure_mapped + offset, &exposure, sizeof(exposure));
  cmd_list->barrier(g_exposure, resource_usage::shader_resource, resource_usage::copy_dest);
  cmd_list->copy_buffer_to_texture(g_exposure_upload, offset, 1, 1, g_exposure, 0);
  cmd_list->barrier(g_exposure, resource_usage::copy_dest, resource_usage::shader_resource);
}

// NGX records its own descriptor heaps, compute root signature and pipeline state into the game's command
// list. Put the game's back: descriptor heaps and compute root signature directly (ReShade still believes the
// game's are bound), then every descriptor table the game has set and its current pipeline.
void RestoreState(command_list* cmd_list, const CmdData& data) {
  auto* const state = cmd_list->get_private_data<state_tracking>();
  device* const dev = cmd_list->get_device();
  auto* const native = reinterpret_cast<ID3D12GraphicsCommandList*>(cmd_list->get_native());
  if (state == nullptr) return;

  ID3D12DescriptorHeap* heaps[2] = {};  // CBV/SRV/UAV, sampler
  for (const auto& [stages, tables] : state->descriptor_tables) {
    for (const descriptor_table table : tables.second) {
      if (table == 0) continue;
      descriptor_heap heap = {0};
      dev->get_descriptor_heap_offset(table, 0, 0, &heap, nullptr);
      auto* const h = reinterpret_cast<ID3D12DescriptorHeap*>(heap.handle);
      if (h == nullptr) continue;
      const int slot = h->GetDesc().Type == D3D12_DESCRIPTOR_HEAP_TYPE_SAMPLER ? 1 : 0;
      if (heaps[slot] == nullptr) heaps[slot] = h;
    }
  }
  ID3D12DescriptorHeap* bound[2];
  UINT count = 0;
  for (ID3D12DescriptorHeap* h : heaps)
    if (h != nullptr) bound[count++] = h;
  if (count != 0) native->SetDescriptorHeaps(count, bound);

  for (const auto& [stages, tables] : state->descriptor_tables) {
    if (tables.first == 0) continue;
    if ((stages & shader_stage::all_compute) != 0)
      native->SetComputeRootSignature(reinterpret_cast<ID3D12RootSignature*>(tables.first.handle));
    for (uint32_t i = 0; i < tables.second.size(); ++i)
      if (tables.second[i] != 0) cmd_list->bind_descriptor_tables(stages, tables.first, i, 1, &tables.second[i]);
  }
  if (data.current != 0) cmd_list->bind_pipeline(pipeline_stage::all, data.current);
}

void SetInfo(const std::string& info) {
  std::lock_guard lock(g_info_mutex);
  g_taa_info = info;
  if (info != g_logged_info) {
    g_logged_info = info;
    Log(reshade::log::level::info, info);
  }
}

bool CopyToReadback(command_list* cmd_list, resource res, uint64_t frame, const std::string& name,
                    resource_usage state = resource_usage::shader_resource, uint32_t part_width = 0,
                    uint32_t part_height = 0) {  // the top left part to copy (0: all of it)
  device* const dev = cmd_list->get_device();
  const resource_desc d = dev->get_resource_desc(res);
  // Plane zero of a depth/stencil texture can have a different pitch from the combined format.
  const auto desc = reinterpret_cast<ID3D12Resource*>(res.handle)->GetDesc();
  D3D12_PLACED_SUBRESOURCE_FOOTPRINT layout{};
  UINT rows = 0;
  UINT64 bytes = 0;
  reinterpret_cast<ID3D12Device*>(dev->get_native())->GetCopyableFootprints(
      &desc, 0, 1, 0, &layout, &rows, &bytes, nullptr);
  if (d.texture.width == 0 || rows != d.texture.height || !bytes || bytes % d.texture.width != 0) return false;
  const uint32_t bpp = static_cast<uint32_t>(bytes / d.texture.width);
  const uint32_t width = part_width != 0 ? std::min(part_width, d.texture.width) : d.texture.width;
  const uint32_t height = part_height != 0 ? std::min(part_height, d.texture.height) : d.texture.height;
  constexpr uint32_t kAlign = D3D12_TEXTURE_DATA_PITCH_ALIGNMENT;
  const uint32_t row_pitch = (width * bpp + kAlign - 1) / kAlign * kAlign;
  resource buffer = {0};
  if (!dev->create_resource(resource_desc(static_cast<uint64_t>(row_pitch) * height, memory_heap::readback,
                                          resource_usage::copy_dest),
                            nullptr, resource_usage::copy_dest, &buffer))
    return false;
  auto* const texture = reinterpret_cast<ID3D12Resource*>(res.handle);
  D3D12_TEXTURE_COPY_LOCATION from{texture, D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX, {}}, to{};
  to.pResource = reinterpret_cast<ID3D12Resource*>(buffer.handle);
  to.Type = D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT;
  to.PlacedFootprint.Footprint = {layout.Footprint.Format, width, height, 1, row_pitch};
  const D3D12_BOX part{0, 0, 0, width, height, 1};
  cmd_list->barrier(res, state, resource_usage::copy_source);
  reinterpret_cast<ID3D12GraphicsCommandList*>(cmd_list->get_native())->CopyTextureRegion(&to, 0, 0, 0, &from, &part);
  cmd_list->barrier(res, resource_usage::copy_source, state);
  g_dumps.push_back({buffer, width, height, row_pitch, bpp, d.texture.format, frame, name});
  return true;
}

// Called at the TAA draw while a dump is pending; copies once per frame. `screen`: the rendered part of the size.
void DumpTaaInputs(command_list* cmd_list, const float (&screen)[2]) {
  // Match the lock order of RR evaluation and device teardown.
  std::lock_guard dlss_lock(g_dlss_mutex);
  std::lock_guard lock(g_dump_mutex);
  const uint64_t frame = g_frame.load();
  if (g_dump_remaining.load() <= 0 || frame == g_dump_last) return;
  device* const dev = cmd_list->get_device();
  const resource color = BoundResource(cmd_list, shader_stage::pixel, 0);   // SourceTex
  if (color != 0) g_taa_source = color.handle;
  const resource motion = BoundResource(cmd_list, shader_stage::pixel, 3);  // g_MoveTex
  const resource stencil = BoundResource(cmd_list, shader_stage::pixel, 5);  // g_StencilTex
  if (color == 0 || motion == 0) return;
  const resource_desc md = dev->get_resource_desc(motion);
  const resource_desc cd = dev->get_resource_desc(color);
  if (md.texture.format != format::r16g16_float || cd.texture.format != format::r11g11b10_float ||
      md.texture.width != cd.texture.width || md.texture.height != cd.texture.height)
    return;
  if (g_dump_last == 0) g_dump_start = frame;  // the request may arrive while this frame's draw is already recorded
  const int index = static_cast<int>(frame - g_dump_start);
  const size_t first = g_dumps.size();
  char suffix[16];
  std::snprintf(suffix, sizeof(suffix), "_%02d", index);
  const auto width = static_cast<uint32_t>(std::lround(static_cast<float>(md.texture.width) * screen[0]));
  const auto height = static_cast<uint32_t>(std::lround(static_cast<float>(md.texture.height) * screen[1]));
  const auto copy = [&](resource res, const char* kind, resource_usage state = resource_usage::shader_resource) {
    return CopyToReadback(cmd_list, res, frame, g_dump_name + kind + suffix, state, width, height);
  };
  if (!copy(motion, "_mv") || !copy(color, "_color") ||
      (stencil != 0 && format_to_typeless(dev->get_resource_desc(stencil).texture.format) == format::r8_typeless &&
       !copy(stencil, "_stencil"))) {
    Log(reshade::log::level::error, "Could not create a readback buffer for the TAA dump.");
    g_dump_remaining = 0;
    return;
  }
  {
    // The vegetation mask as DLSS saw it in the previous frame (it stays in the unordered-access state between frames).
    if (g_mask != 0 && g_config.vegetation_mask > 0.0f) copy(g_mask, "_mask", resource_usage::unordered_access);
  }
  // The frame's tree wind patches by placement (before their lists, inline), for "treebatch alternate" dumps.
  const std::string note = std::to_string(g_tree_frame_before.load()) + " " + std::to_string(g_tree_frame_inline.load());
  for (size_t i = first; i < g_dumps.size(); ++i) g_dumps[i].note = note;
  g_dump_last = frame;
  --g_dump_remaining;
}

// The jitter DLSS gets for the frame just dumped (render pixels).
void NoteDumpJitter(float x, float y) {
  std::lock_guard lock(g_dump_mutex);
  if (g_dumps.empty() || g_dump_last != g_frame.load()) return;
  char text[48];
  std::snprintf(text, sizeof(text), " %+.5f %+.5f", x, y);
  for (Readback& r : g_dumps)
    if (r.frame == g_dump_last && !r.note.empty()) r.note += text;
}

// Saves the dumped frames once the GPU has finished them: raw rows without padding plus a .txt with
// width, height, format, frame index, the scene exposure, the frame's tree wind patches recorded before their lists
// and inline, and its jitter. Returns the result line for remote.done.
std::string WriteDumps(command_queue* queue, bool rr) {
  queue->wait_idle();
  std::lock_guard lock(g_dump_mutex);
  const fs::path dir = g_addon_dir / L"shots";
  std::error_code ec;
  fs::create_directories(dir, ec);
  float exposure;
  {
    std::lock_guard scene_lock(g_scene_mutex);
    exposure = g_scene.exposure;
  }
  size_t frames = 0, stencils = 0, masks = 0, saved = 0;
  for (const Readback& r : g_dumps) {
    void* mapped = nullptr;
    if (g_device.load()->map_buffer_region(r.buffer, 0, UINT64_MAX, map_access::read_only, &mapped)) {
      std::ofstream out(dir / (r.name + ".bin"), std::ios::binary);
      for (uint32_t y = 0; y < r.height; ++y)
        out.write(static_cast<const char*>(mapped) + static_cast<size_t>(y) * r.row_pitch,
                  static_cast<std::streamsize>(r.width) * r.bytes_per_pixel);
      g_device.load()->unmap_buffer_region(r.buffer);
      std::ofstream(dir / (r.name + ".txt")) << r.width << " " << r.height << " " << static_cast<int>(r.fmt) << " "
                                             << (r.frame - g_dump_start) << " " << exposure
                                             << (r.note.empty() ? "" : " ") << r.note << "\n";
      saved += out.good();
      frames += r.fmt == format::r16g16_float;
      stencils += r.bytes_per_pixel == 1 && r.fmt != format::r8_unorm;
      masks += r.fmt == format::r8_unorm;
    }
    g_device.load()->destroy_resource(r.buffer);
  }
  g_dumps.clear();
  if (rr) return "saved " + std::to_string(saved) + " buffers (RR inputs, output, present and diagnostics) as shots/" +
                 g_dump_name + "_*.bin";
  return "saved " + std::to_string(frames) + " frames (" + std::to_string(stencils) + " with stencil, " +
         std::to_string(masks) + " with mask) as shots/" +
         g_dump_name + "_mv_NN.bin";
}

// A burst saved from the first draw of a pipeline whose name contains a pattern (remote "burst <frames> <pattern>"),
// e.g. a pot's shards the moment it breaks: the TAA's inputs as in "mv" and the final image of each frame
// (burst_final_NN, the back buffer before present).
std::mutex g_burst_mutex;
std::string g_burst_pattern;  // under g_burst_mutex
std::atomic<bool> g_burst_armed{false}, g_burst_fired{false};
std::atomic<int> g_burst_frames{0}, g_burst_finals{0};  // frames asked for, final images still to copy

void CheckBurst(const std::string& name) {
  {
    std::lock_guard lock(g_burst_mutex);
    if (g_burst_pattern.empty() || name.find(g_burst_pattern) == std::string::npos) return;
  }
  if (!g_burst_armed.exchange(false)) return;
  {
    std::lock_guard lock(g_dump_mutex);
    g_dump_name = "burst";
    g_dump_start = g_frame.load();
    g_dump_last = 0;
    g_dump_remaining = g_burst_frames.load();
  }
  g_burst_finals = g_burst_frames.load();
  g_burst_fired = true;
  g_passlog_frame = g_frame.load() + 1;  // and every named draw of the next frame (shots/passlog.txt)
  Log(reshade::log::level::info, "Burst: " + name + " drew in frame " + std::to_string(g_frame.load()) + "; saving " +
                                     std::to_string(g_burst_frames.load()) + " frames");
}

// Copy through ReShade's immediate command list after the requested game list was submitted.
void CopyFinalImage(effect_runtime* runtime, bool rr) {
  command_queue* const queue = runtime->get_command_queue();
  const resource back_buffer = runtime->get_current_back_buffer();
  {
    std::lock_guard lock(g_dump_mutex);
    char suffix[32] = "_present";
    if (!rr) std::snprintf(suffix, sizeof(suffix), "_final_%02d", g_burst_frames.load() - g_burst_finals.load());
    if (!CopyToReadback(queue->get_immediate_command_list(), back_buffer, g_frame.load(),
                        g_dump_name + suffix, resource_usage::present)) {
      Log(reshade::log::level::error, "Could not create a readback buffer for the final image.");
      if (!rr) g_burst_finals = 0;
      return;
    }
  }
  queue->flush_immediate_command_list();
  if (!rr) --g_burst_finals;
}

void DestroyMask(device* dev) {
  for (const auto& [res, view] : g_stencil_views) dev->destroy_resource_view(view);
  g_stencil_views.clear();
  if (g_mask_uav != 0) dev->destroy_resource_view(g_mask_uav);
  if (g_mask != 0) dev->destroy_resource(g_mask);
  g_mask_uav = {0};
  g_mask = {0};
}

bool EnsureMask(device* dev, uint32_t width, uint32_t height) {
  if (g_mask_failed) return false;
  if (g_mask_pipeline == 0) {
    const pipeline_layout_param params[] = {
        constant_range{0, 0, 0, 4, shader_stage::compute},
        descriptor_range{0, 0, 0, 1, shader_stage::compute, 1, descriptor_type::texture_shader_resource_view},
        descriptor_range{0, 0, 0, 1, shader_stage::compute, 1, descriptor_type::texture_unordered_access_view},
    };
    shader_desc cs = {};
    cs.code = kVegetationMaskCs;
    cs.code_size = sizeof(kVegetationMaskCs);
    const pipeline_subobject subobject = {pipeline_subobject_type::compute_shader, 1, &cs};
    if (!dev->create_pipeline_layout(3, params, &g_mask_layout) ||
        !dev->create_pipeline(g_mask_layout, 1, &subobject, &g_mask_pipeline)) {
      Log(reshade::log::level::error, "Could not create the vegetation mask shader; mask disabled.");
      g_mask_failed = true;
      return false;
    }
  }
  if (g_mask != 0) {
    const resource_desc d = dev->get_resource_desc(g_mask);
    if (d.texture.width == width && d.texture.height == height) return true;
    DestroyMask(dev);  // new size: the game recreated its render targets, so cached stencil views are stale too
  }
  const resource_desc desc(width, height, 1, 1, format::r8_unorm, 1, memory_heap::default_,
                           resource_usage::unordered_access | resource_usage::shader_resource);
  if (!dev->create_resource(desc, nullptr, resource_usage::unordered_access, &g_mask) ||
      !dev->create_resource_view(g_mask, resource_usage::unordered_access, resource_view_desc(format::r8_unorm),
                                 &g_mask_uav)) {
    Log(reshade::log::level::error, "Could not create the vegetation mask texture; mask disabled.");
    DestroyMask(dev);
    g_mask_failed = true;
    return false;
  }
  dev->set_resource_name(g_mask, "EldenRingDLSS vegetation mask");
  return true;
}

// Records the mask computation and leaves the mask readable for DLSS. Returns false without a usable stencil.
bool BuildMask(command_list* cmd_list, resource stencil, uint32_t width, uint32_t height) {
  device* const dev = cmd_list->get_device();
  if (stencil == 0) return false;
  const resource_desc sd = dev->get_resource_desc(stencil);
  if (format_to_typeless(sd.texture.format) != format::r8_typeless || sd.texture.width != width ||
      sd.texture.height != height || !EnsureMask(dev, width, height))
    return false;
  resource_view& view = g_stencil_views[stencil.handle];
  if (view == 0 && !dev->create_resource_view(stencil, resource_usage::shader_resource,
                                              resource_view_desc(format::r8_uint), &view)) {
    g_stencil_views.erase(stencil.handle);
    return false;
  }
  const struct {
    float strength;
    uint32_t object_class, everything, unused;
  } constants = {g_config.vegetation_mask, kVegetationClass, g_config.mask_everything ? 1u : 0u, 0u};
  cmd_list->bind_pipeline(pipeline_stage::all_compute, g_mask_pipeline);
  cmd_list->push_constants(shader_stage::compute, g_mask_layout, 0, 0, 4, &constants);
  cmd_list->push_descriptors(shader_stage::compute, g_mask_layout, 1,
                             descriptor_table_update{{}, 0, 0, 1, descriptor_type::texture_shader_resource_view,
                                                     &view});
  cmd_list->push_descriptors(shader_stage::compute, g_mask_layout, 2,
                             descriptor_table_update{{}, 0, 0, 1, descriptor_type::texture_unordered_access_view,
                                                     &g_mask_uav});
  cmd_list->dispatch((width + 7) / 8, (height + 7) / 8, 1);
  cmd_list->barrier(g_mask, resource_usage::unordered_access, resource_usage::shader_resource);
  static std::atomic<bool> logged{false};
  if (!logged.exchange(true))
    Log(reshade::log::level::info, "Vegetation mask active (strength " + std::to_string(g_config.vegetation_mask) +
                                       (g_config.mask_everything ? ", whole screen)." : ")."));
  return true;
}

// The engine's render size for a scale, before it renders at it: its dynamic resolution rounds to multiples of 4
// pixels, the width to 8 under a condition (0x141A54AA0; with ray tracing on, 58% gave 2224 wide, not 2228). An
// estimate for SR and for negotiating the new size. RR then needs an exact match.
constexpr uint32_t kRenderSizeSlack = 16;
uint32_t EngineRenderSize(uint32_t size, float scale) {
  return std::min(size, 4 * static_cast<uint32_t>(std::floor(size * scale / 4.0f + 0.5f)));
}

bool AtRequestedRenderSize(uint32_t size, uint32_t input, float scale) {
  const uint32_t want = EngineRenderSize(size, scale);
  return input <= want + kRenderSizeSlack && want <= input + kRenderSizeSlack;
}

uint32_t FeatureRenderSize(uint32_t size, uint32_t input, float scale) {
  const uint32_t want = EngineRenderSize(size, scale);
  // Honor the game's rounding near the requested size. A transitional frame at the old scale must not cap the
  // new feature there, or ApplyRenderScale can never reach a larger requested scale.
  return AtRequestedRenderSize(size, input, scale) ? std::max(want, input) : want;
}

// Which camera positions suit these sizes and the running DLSS model, as numbers in the game's series; none: the game's own
// eight, for super resolution at native size. Measured with the real DLSS on frames from the game (docs/recon.md, "The order
// of the jitter"): more positions draw still detail truer, but once the cycle is longer than the model remembers, thin detail
// shimmers in step with it. M and L remember about 12 frames, the others 16 and more. Without `even`, and for Ray
// Reconstruction, whose guide (3.6) asks for at least 32 positions, also at native size: the first 8 x (output / render
// size)^2 of the series.
std::span<const uint32_t> ChooseJitter(uint32_t in_width, uint32_t in_height, uint32_t width, uint32_t height, int model,
                                       bool rr, bool even) {
  using namespace erdlss::jitter_sets;
  if (in_width == 0 || in_height == 0) return {};
  const float scale = static_cast<float>(in_width) / width;
  if (!rr && scale >= 1.0f) return {};
  if (rr || !even) {
    static constexpr auto kFirst = [] {
      std::array<uint32_t, 64> numbers{};
      std::iota(numbers.begin(), numbers.end(), 1u);
      return numbers;
    }();
    const auto steps = static_cast<size_t>(std::ceil(8.0f / (scale * scale)));
    return std::span(kFirst).first(std::clamp(steps, size_t{rr ? 32u : 9u}, kFirst.size()));
  }
  if (model == dlss_models::kM || model == dlss_models::kL) return kSlanted12;
  // At exactly two thirds this gives every output pixel eight samples at the same places.
  if (in_width * 3 == width * 2 && in_height * 3 == height * 2) return kGrid6x3;
  if (scale < 0.45f || (scale > 0.53f && scale < 2.0f / 3.0f)) return kGrid6x4;
  return kGrid4x4;
}

erdlss::JitterCheck g_jitter_check;

// Upscaling: replaces the TAA draw by a copy of its input into its target (the next frame's history, and whatever
// else reads it, gets the current image) and records the DLSS inputs for FinishUpscale. Under g_dlss_mutex.
bool PassThroughTaa(command_list* cmd_list, CmdData& data, resource color, resource target, resource motion,
                    float jitter_x, float jitter_y, uint32_t width, uint32_t height, uint32_t in_width, uint32_t in_height) {
  device* const dev = cmd_list->get_device();
  // The depth copy the post-processing samples; the depth buffer itself is bound again while the UI is drawn.
  const resource depth = data.depth_copy != 0 ? data.depth_copy : resource{g_depth_copy.load()};
  if (depth == 0) return false;
  const resource_desc dd = dev->get_resource_desc(depth);
  if (dd.texture.width != width || dd.texture.height != height) return false;

  cmd_list->barrier(color, resource_usage::shader_resource, resource_usage::copy_source);
  cmd_list->barrier(target, resource_usage::render_target, resource_usage::copy_dest);
  cmd_list->copy_resource(color, target);
  cmd_list->barrier(target, resource_usage::copy_dest, resource_usage::render_target);
  cmd_list->barrier(color, resource_usage::copy_source, resource_usage::shader_resource);

  g_upscale.depth = depth;
  g_upscale.motion = motion;
  g_upscale.width = in_width;
  g_upscale.height = in_height;
  g_upscale.jitter_x = jitter_x;
  g_upscale.jitter_y = jitter_y;
  g_upscale.mv_scale =
      (g_config.flip_motion ? 1.0f : -1.0f) * static_cast<float>(g_mv_full_basis ? height : in_height);
  g_upscale.reset = g_reset.exchange(false);
  g_upscale.frame = g_frame.load();
  data.taa_passthrough = true;
  return true;
}

void RestoreTaaState(command_list* cmd_list, const CmdData& data);

// Upscaling at the TAA, after DLSS wrote the full image: stretches the buffers the passes after the TAA read that the
// scene rendered at the render size (depth buffer and its copy for the particles and light shafts, the scene's motion
// for the bloom, the emissive buffer for the glow, the half-size depth for the depth of field).
void StretchPostInputs(command_list* cmd_list, CmdData& data, uint32_t width, uint32_t height, uint32_t in_width,
                       uint32_t in_height) {
  std::lock_guard resource_lock(g_resource_cache_mutex);
  device* const dev = cmd_list->get_device();
  auto* const native = reinterpret_cast<ID3D12GraphicsCommandList*>(cmd_list->get_native());
  if (!g_stretch.ready() && !g_stretch_failed &&
      !g_stretch.Init(reinterpret_cast<ID3D12Device*>(dev->get_native()))) {
    g_stretch_failed = true;
    Log(reshade::log::level::error, "Stretch passes unavailable: " + g_stretch.status());
  }
  erdlss::Marker(native, L"ERDLSS stretch");
  const resource depth = data.depth != 0 ? data.depth : resource{g_depth.load()};
  const resource depth_copy = data.depth_copy != 0 ? data.depth_copy : resource{g_depth_copy.load()};
  const uint64_t inputs[] = {depth.handle, depth_copy.handle, g_motion_src.load(), g_emissive.load(),
                             g_half_depth.load()};
  uint32_t stretched = 0, skipped = 0;
  for (const uint64_t res : inputs) {
    if (res == 0) continue;
    Watch(res);
    const resource_usage usage = WatchedUsage(res);
    const resource_desc d = dev->get_resource_desc(resource{res});
    // The share of this texture the scene used (the half-size depth is half the output size).
    const auto w = static_cast<uint32_t>(std::lround(double(d.texture.width) * in_width / width));
    const auto h = static_cast<uint32_t>(std::lround(double(d.texture.height) * in_height / height));
    if (g_stretch_failed || usage == resource_usage::undefined ||
        !g_stretch.Run(native, reinterpret_cast<ID3D12Resource*>(res), ToD3D12(usage), w, h))
      ++skipped;
    else
      ++stretched;
  }
  RestoreTaaState(cmd_list, data);
  static uint32_t last_stretched = ~0u;
  if (stretched != last_stretched) {
    last_stretched = stretched;
    Log(reshade::log::level::info, "Upscaling: " + std::to_string(stretched) + " buffers stretched to full size, " +
                                       std::to_string(skipped) + " skipped (unknown yet).");
  }
}

std::string PipelineName(uint64_t pipeline) {
  std::shared_lock lock(g_name_mutex);
  const auto it = g_pipeline_shaders.find(pipeline);
  return it == g_pipeline_shaders.end() ? std::string() : it->second.name;
}

// The name of a pipeline's material, or else of its shader; empty if neither is known.
std::string DrawName(uint64_t pipeline) {
  {
    std::shared_lock lock(g_material_mutex);
    const auto it = g_material_vs.find(pipeline);
    if (it != g_material_vs.end()) return it->second.name;
  }
  return PipelineName(pipeline);
}

// The registers a pipeline's vertex, pixel or compute shader declares.
erdlss::ShaderRegisters RegistersOf(uint64_t pipeline, shader_stage stage) {
  std::shared_lock lock(g_name_mutex);
  const auto it = g_pipeline_shaders.find(pipeline);
  if (it == g_pipeline_shaders.end()) return {};
  return stage == shader_stage::vertex ? it->second.vertex : stage == shader_stage::pixel ? it->second.pixel : it->second.compute;
}

// Whether a pipeline's shader reads constant buffer `reg`. The game's descriptor tables have a slot for every register,
// and one the shader does not declare still holds what an earlier draw left there: memory that may belong to any other
// pass by now. True where it is not known.
bool DeclaresConstants(uint64_t pipeline, shader_stage stage, uint32_t reg) {
  const erdlss::ShaderRegisters declared = RegistersOf(pipeline, stage);
  return !declared.known || declared.HasConstants(reg);
}

// While set (CorrectPostPass for a list decided at submission), EditBoundConstants computes its edits into this list
// instead of writing them.
thread_local std::vector<PendingEdit>* t_defer = nullptr;

// The buffer range behind the constant buffer bound to `reg` of `stage`. `at` tells where it stopped: 1 no tracking,
// 2 no bound tables, 3 register not found in the bound tables, 4 no buffer behind the descriptor.
bool BoundConstantRange(command_list* cmd_list, shader_stage stage, uint32_t reg, buffer_range* range, int& at) {
  device* const dev = cmd_list->get_device();
  auto* const state = cmd_list->get_private_data<state_tracking>();
  auto* const descriptors = dev->get_private_data<erdlss::Descriptors>();
  at = 1;
  if (state == nullptr || descriptors == nullptr) return false;
  const auto it = BoundTables(*state, stage);
  at = 2;
  if (it == state->descriptor_tables.end()) return false;
  descriptor_heap heap = {0};
  uint32_t slot = 0;
  at = 3;
  if (!descriptors->Find(dev, it->second.first, it->second.second, stage, RegisterKind::kConstantBuffer, reg, 0, &heap,
                         &slot))
    return false;
  *range = descriptors->Buffer(heap, slot);
  at = 4;
  return range->buffer != 0;
}

// Edits `count` floats at byte `offset` of the constant buffer bound to `reg` of `stage`, in the upload heap before
// the GPU reads them (every pass after the TAA has its own allocations: tools/rdc_cbbinds.py). `edit` gets the
// values and returns whether it changed them. `step` (optional) tells where it stopped: 1-4 as in BoundConstantRange
// (4 also when the buffer is too small), 5 mapping failed, 6 the edit kept the values, 7 the shader does not read `reg`.
template <typename Edit>
bool EditBoundConstants(command_list* cmd_list, shader_stage stage, uint32_t reg, uint32_t offset, uint32_t count,
                        Edit edit, int* step = nullptr) {
  int unused = 0;
  int& at = step != nullptr ? *step : unused;
  device* const dev = cmd_list->get_device();
  at = 1;
  if (count > 16) return false;
  if (const auto* const data = cmd_list->get_private_data<CmdData>();
      data != nullptr && !DeclaresConstants(data->current.handle, stage, reg)) {
    at = 7;
    return false;
  }
  buffer_range range = {};
  if (!BoundConstantRange(cmd_list, stage, reg, &range, at) || range.size < offset + count * 4) return false;
  void* mapped = nullptr;
  at = 5;
  if (!dev->map_buffer_region(range.buffer, range.offset + offset, count * 4, map_access::read_write, &mapped))
    return false;
  PendingEdit pending;
  pending.buffer = range.buffer;
  pending.offset = range.offset + offset;
  pending.count = count;
  std::memcpy(pending.before, mapped, count * 4);
  std::memcpy(pending.values, pending.before, count * 4);
  const bool changed = edit(pending.values);
  at = changed ? 0 : 6;
  if (changed && t_defer != nullptr)
    t_defer->push_back(pending);
  else if (changed)
    std::memcpy(mapped, pending.values, count * 4);
  dev->unmap_buffer_region(range.buffer);
  return changed;
}

bool IsShare(float v) { return v > 0.2f && v < 0.999f; }

// Unlike SceneBokeh_DownSamplePS (handled by cbPostProcessCommon), the final blur uses its own
// dynamicScreenPercentage[4] in CB_BOKEH_PARAM (pixel b0, byte 144). xy multiply sample UVs, zw are
// reciprocal texture sizes for half-texel clamps. The fade variant blends in a fourth level.
constexpr uint32_t BokehLevels(std::string_view name) {
  if (name == "SceneBokeh_SimpleBlurPS" || name == "SceneBokeh_SimpleBlurCBPS") return 3;
  if (name == "SceneBokeh_SimpleBlurFadePS" || name == "SceneBokeh_SimpleBlurCBFadePS") return 4;
  return 0;
}

bool FixBokehScales(float* levels, uint32_t count, float sx, float sy) {
  if (!IsShare(sx) || !IsShare(sy) || (count != 3 && count != 4)) return false;
  bool changed = false;
  for (uint32_t i = 0; i < count; ++i) {
    float* p = levels + 4 * i;
    // The lower levels are rounded to whole pixels. Leave unrelated and already full-size pairs alone.
    if (IsShare(p[0]) && IsShare(p[1]) && std::fabs(p[0] - sx) <= 0.02f && std::fabs(p[1] - sy) <= 0.02f) {
      p[0] = p[1] = 1.0f;
      changed = true;
    }
  }
  return changed;
}

// A material draw while a report is kept. Into a depth target alone it is a shadow map's (or the depth prepass's): counted
// per target and part of it, so an object missing from a shadow map shows.
void WatchShadowDraw(command_list* cmd_list, CmdData& data, uint32_t indices, uint32_t instances) {
  auto* const state = cmd_list->get_private_data<state_tracking>();
  if (state == nullptr || state->depth_stencil == 0 || state->viewports.empty()) return;
  for (const resource_view target : state->render_targets)
    if (target != 0) return;
  const viewport& vp = state->viewports[0];
  const uint32_t part[4] = {static_cast<uint32_t>(vp.x), static_cast<uint32_t>(vp.y), static_cast<uint32_t>(vp.width),
                            static_cast<uint32_t>(vp.height)};
  uint64_t key = state->depth_stencil.handle;
  for (const uint32_t v : part) key = (key ^ v) * 0x9E3779B97F4A7C15ull;
  if (data.shadow_at >= data.lights.size() || data.shadow_part != key) {
    device* const dev = cmd_list->get_device();
    const resource target = dev->get_resource_from_view(state->depth_stencil);
    if (target == 0) return;
    const resource_desc desc = dev->get_resource_desc(target);
    char name[96];
    std::snprintf(name, sizeof(name), "depth target %ux%u #%04llx, part %u,%u %ux%u", desc.texture.width, desc.texture.height,
                  static_cast<unsigned long long>((target.handle >> 8) & 0xFFFF), part[0], part[1], part[2], part[3]);
    data.shadow_part = key;
    data.shadow_at = data.lights.size();
    data.lights.push_back({name, g_frame.load()});
    data.lights.back().draws = 0;
  }
  erdlss::LightDraw& all = data.lights[data.shadow_at];
  ++all.draws;
  all.count = all.draws;
  all.instances += indices / 3 * (std::max)(instances, 1u);
}

// Problem reports and dev remote "lightwatch": notes a named draw or dispatch, for lighting passes with the constants and
// textures its shader reads.
void WatchLight(command_list* cmd_list, CmdData& data, bool compute, uint32_t count, uint32_t instances) {
  if (!g_light_watch.active()) return;
  erdlss::LightDraw draw;
  draw.name = PipelineName(data.current.handle);
  if (draw.name.empty()) {
    if (!compute) WatchShadowDraw(cmd_list, data, count, instances);
    return;
  }
  draw.frame = g_frame.load();
  draw.count = count;
  draw.instances = instances;
  const bool compact = g_light_watch.compact();
  if (compact ? erdlss::LightWatch::Compact(draw.name) : erdlss::LightWatch::IsLight(draw.name)) {
    device* const dev = cmd_list->get_device();
    const shader_stage main = compute ? shader_stage::compute : shader_stage::pixel;
    const erdlss::ShaderRegisters declared = RegistersOf(data.current.handle, main);
    for (uint64_t left = declared.known ? declared.textures : 0xFF; left != 0 && draw.textures.size() < 16; left &= left - 1) {
      const auto reg = static_cast<uint8_t>(std::countr_zero(left));
      draw.textures.push_back({reg, BoundResource(cmd_list, main, reg).handle});
    }
    for (const shader_stage stage : {main, shader_stage::vertex})
      for (uint8_t reg = 0; reg < 14 && !(compute && stage == shader_stage::vertex); ++reg) {
        const uint32_t most =
            compact ? erdlss::LightWatch::CompactBytes(draw.name, reg) : erdlss::LightWatch::kConstantBytes;
        buffer_range range = {};
        int at = 0;
        if (most == 0 || !DeclaresConstants(data.current.handle, stage, reg) ||
            !BoundConstantRange(cmd_list, stage, reg, &range, at) ||
            std::any_of(draw.constants.begin(), draw.constants.end(), [&](const erdlss::LightConstants& c) {
              return c.buffer == range.buffer.handle && c.offset == range.offset;  // the same for both shaders
            }))
          continue;
        const uint64_t size = (std::min<uint64_t>)(range.size, most) & ~uint64_t{3};
        void* mapped = nullptr;
        if (size == 0 || !dev->map_buffer_region(range.buffer, range.offset, size, map_access::read_only, &mapped))
          continue;
        erdlss::LightConstants c;
        c.buffer = range.buffer.handle;
        c.offset = range.offset;
        c.reg = stage == shader_stage::vertex ? static_cast<uint8_t>(reg | erdlss::LightConstants::kVertex) : reg;
        const auto* bytes = static_cast<const uint8_t*>(mapped);
        c.recorded.assign(bytes, bytes + size);
        dev->unmap_buffer_region(range.buffer);
        draw.constants.push_back(std::move(c));
      }
  }
  data.lights.push_back(std::move(draw));
}

// The list is submitted: reads the lighting constants again and writes its passes.
void SubmitLights(device* dev, CmdData& data) {
  if (data.lights.empty()) return;
  if (g_light_watch.active()) {
    for (erdlss::LightDraw& draw : data.lights)
      for (erdlss::LightConstants& c : draw.constants) {
        void* mapped = nullptr;
        if (!dev->map_buffer_region({c.buffer}, c.offset, c.recorded.size(), map_access::read_only, &mapped)) continue;
        const auto* bytes = static_cast<const uint8_t*>(mapped);
        c.submitted.assign(bytes, bytes + c.recorded.size());
        dev->unmap_buffer_region({c.buffer});
      }
    g_light_watch.Submit(data.lights, g_frame.load());
  }
  data.lights.clear();
  data.shadow_part = 0;
}

double QpcSeconds() {
  LARGE_INTEGER now, frequency;
  QueryPerformanceCounter(&now);
  QueryPerformanceFrequency(&frequency);
  return static_cast<double>(now.QuadPart) / static_cast<double>(frequency.QuadPart);
}

std::atomic<bool> g_report_wanted{false};  // saved at the next present

void SetReportState(const std::string& state) {
  std::lock_guard lock(g_report_mutex);
  g_report_state = state;
}

// 0 off, 1 the players' compact 20 seconds, 2 everything for 30 (light_watch.hpp).
void SetReportMode(int mode) {
  g_report_mode = std::clamp(mode, 0, 2);
  if (g_report_mode == 0)
    g_light_watch.Stop();
  else
    g_light_watch.StartRing(g_report_mode == 2 ? 30 : 20, g_report_mode == 1);
  SetReportState("");
}

// Right after DLSS wrote g_output, before RestoreState.
void PictureForReport(ID3D12GraphicsCommandList* native) {
  if (g_report_mode == 0 || !g_light_watch.active()) return;
  erdlss::Marker(native, L"ERDLSS report picture");
  g_report_picture.Record(native, reinterpret_cast<ID3D12Resource*>(g_output.handle), g_frame.load());
}

// Before the game's draw of these two passes: what the frame's light is made of, as small pictures. The pass that adds the AO
// reads the shadows with the AO and the light of the environment-map zones; the composite reads the finished light, after the
// sun and the lamps were added.
void LightForReport(command_list* cmd_list, const CmdData& data) {
  auto* const state = cmd_list->get_private_data<state_tracking>();
  if (g_report_mode == 0 || state == nullptr || state->viewports.empty()) return;
  device* const dev = cmd_list->get_device();
  std::lock_guard resource_lock(g_resource_cache_mutex);
  erdlss::ReportLight::Source sources[6];
  uint32_t count = 0;
  std::string other;  // what was there instead
  // Only what the shader reads: anything can be left at the other registers.
  const erdlss::ShaderRegisters declared = RegistersOf(data.current.handle, shader_stage::pixel);
  const auto bound = [&](uint32_t reg) {
    return (declared.textures >> reg & 1) != 0 ? BoundResource(cmd_list, shader_stage::pixel, reg) : resource{0};
  };
  const auto add = [&](uint32_t reg, uint32_t cell) {
    const resource texture = bound(reg);
    const resource_desc desc = texture != 0 ? dev->get_resource_desc(texture) : resource_desc();
    if (texture == 0 || desc.type != resource_type::texture_2d || desc.texture.format != format::r11g11b10_float) {
      other += " t" + std::to_string(reg) + (texture == 0 ? " nothing" : " " + std::to_string(desc.texture.width) + "x" +
               std::to_string(desc.texture.height) + " format " + std::to_string(static_cast<uint32_t>(desc.texture.format)));
      return;
    }
    sources[count++] = {reinterpret_cast<ID3D12Resource*>(texture.handle), cell};
  };
  const bool sum = data.pass == Pass::kLightSum;
  if (!sum) {
    // The mask: written by GXRend_CompositeShadowMask, with ray tracing by GXRend_CompositeSeparatedShadowMaskBlendPass2.
    const resource mask = bound(32);
    if (mask != 0 && format_to_default_typed(dev->get_resource_desc(mask).texture.format) == format::r8g8b8a8_unorm) {
      for (uint32_t i = 0; i < 4; ++i)
        sources[count++] = {reinterpret_cast<ID3D12Resource*>(mask.handle), i,
                            {i == 0 ? 1.0f : 0.0f, i == 1 ? 1.0f : 0.0f, i == 2 ? 1.0f : 0.0f, i == 3 ? 1.0f : 0.0f}};
    } else {
      other += " t32 not the shadow mask";
    }
  }
  add(6, sum ? 6 : 4);
  add(7, sum ? 7 : 5);
  static std::string logged[2];
  static int left = 12;
  if (std::string& last = logged[sum]; other != last && left > 0) {
    last = other;
    --left;
    Log(reshade::log::level::info, "Problem report: " + PipelineName(data.current.handle) +
                                       (other.empty() ? " has the expected textures." : " has other textures:" + other));
  }
  if (count == 0) return;
  auto* const native = reinterpret_cast<ID3D12GraphicsCommandList*>(cmd_list->get_native());
  erdlss::Marker(native, L"ERDLSS report light");
  const viewport& vp = state->viewports[0];
  if (g_report_light.Record(native, sources, count, static_cast<uint32_t>(vp.x + vp.width),
                            static_cast<uint32_t>(vp.y + vp.height), g_frame.load()))
    RestoreTaaState(cmd_list, data);
}

std::string ReportState();

// Writes the last seconds as a zip for a bug report, on a thread of its own, then tells the development screen recorder
// (flash_watch --moments) to do the same. Windows' notification sound says it is saved.
void SaveReport() {
  static std::atomic<bool> busy{false};
  if (busy.exchange(true)) return;
  g_report_thread.Wait();  // the last report's thread, already done
  SYSTEMTIME t;
  GetLocalTime(&t);
  wchar_t name[64];
  std::swprintf(name, 64, L"report_%04u%02u%02u_%02u%02u%02u.zip", t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond);
  SetReportState("正在保存...");
  device* const dev = g_device.load();
  const LUID adapter = dev != nullptr ? reinterpret_cast<ID3D12Device*>(dev->get_native())->GetAdapterLuid() : LUID();
  g_report_thread.thread = std::thread([parts = g_light_watch.RingParts(), state = ReportState(), adapter,
                                        path = g_addon_dir / L"reports" / name] {
    namespace report = erdlss::report;
    bool ok = false;
    try {
      const std::vector<report::Secret> secrets = report::Secrets();
      const auto entry = [&](const char* file, const std::string& body) {
        const std::string clean = report::Scrub(body, secrets);
        return report::Entry{file, {clean.begin(), clean.end()}};
      };
      std::ostringstream text;
      text << "Elden Ring DLSS problem report\n\nAdd-on: " << ERDLSS_VERSION
           << "\nGame: " << report::FileVersion(report::ModulePath(nullptr))
           << "\nReShade: " << report::FileVersion(report::ModulePath(reshade::internal::get_reshade_module_handle())) << "\n"
           << report::System(adapter) << state << "Game settings: " << report::GameSettings(report::GameSettingsFile())
           << "\nLoaded files: " << report::LoadedFiles() << "\n\nSettings\n";
      if (std::ifstream ini(g_ini_path); ini.peek() != std::ifstream::traits_type::eof()) text << ini.rdbuf();
      // ReShade writes its log beside itself, which in the supported setup is beside the add-on.
      std::ifstream log(g_addon_dir / L"ReShade.log");
      if (!log) log = std::ifstream(report::ModulePath(reshade::internal::get_reshade_module_handle()).parent_path() / L"ReShade.log");
      std::vector<report::Entry> entries = {
          entry("report.txt", text.str()), entry("log.txt", log ? report::PickLog(log) : "ReShade.log was not found.\n")};
      if (!parts.empty()) entries.push_back({"lighting.bin", erdlss::LightWatch::Join(parts)});
      ok = report::WriteZip(path, entries);
    } catch (const std::exception&) {  // out of memory or a file system error
    }
    const std::string where = "reports\\" + report::Utf8(path.filename().wstring());
    SetReportState(ok ? "已保存到 " + where + "（位于 EldenRingDLSS.addon64 同级目录）。" : "报告保存失败。");
    Log(ok ? reshade::log::level::info : reshade::log::level::warning,
        ok ? "Problem report saved: " + where : "The problem report could not be saved.");
    if (const HANDLE event = OpenEventW(EVENT_MODIFY_STATE, FALSE, L"Local\\ERDLSS_Moment")) {
      SetEvent(event);
      CloseHandle(event);
    }
    MessageBeep(ok ? MB_OK : MB_ICONHAND);
    busy = false;
  });
}

// The screen copy's rectangle of particle effects after the TAA (development switch: remote "prect on|off").
std::atomic<bool> g_screen_rect_fix{true};

// Logs each particle pipeline name the first time its screen-copy rectangle is scaled (40 names at most).
void NoteScreenRect(const std::string& name, const float* before, float sx, float sy) {
  static std::mutex mutex;
  static std::unordered_set<std::string> seen;
  {
    std::lock_guard lock(mutex);
    if (seen.size() >= 40 || !seen.insert(name).second) return;
  }
  char text[256];
  std::snprintf(text, sizeof(text), "Screen copy rectangle: %s (%g, %g)-(%g, %g) -> (%g, %g)-(%g, %g)", name.c_str(),
                before[0], before[1], before[2], before[3], before[0] / sx, before[1] / sy, before[2] / sx,
                before[3] / sy);
  Log(reshade::log::level::info, text);
}

// GPU predicates for the lists decided at submission: one 64-bit slot per list, 1 = after the TAA. An upload buffer
// (GENERIC_READ includes the PREDICATION state), mapped for good.
struct Predicates {
  static constexpr uint32_t kSlots = 4096;  // about 40 frames of such lists
  std::mutex mutex;
  ID3D12Resource* buffer = nullptr;
  uint64_t* mapped = nullptr;
  std::atomic<uint32_t> next{0};
  bool failed = false;

  bool Ready(ID3D12Device* device) {
    std::lock_guard lock(mutex);
    if (buffer != nullptr) return true;
    if (failed || device == nullptr) return false;
    D3D12_HEAP_PROPERTIES heap = {D3D12_HEAP_TYPE_UPLOAD};
    D3D12_RESOURCE_DESC desc = {};
    desc.Dimension = D3D12_RESOURCE_DIMENSION_BUFFER;
    desc.Width = kSlots * sizeof(uint64_t);
    desc.Height = desc.DepthOrArraySize = desc.MipLevels = 1;
    desc.SampleDesc.Count = 1;
    desc.Layout = D3D12_TEXTURE_LAYOUT_ROW_MAJOR;
    void* data = nullptr;
    const D3D12_RANGE none = {0, 0};
    if (FAILED(device->CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc, D3D12_RESOURCE_STATE_GENERIC_READ,
                                               nullptr, IID_PPV_ARGS(&buffer))) ||
        FAILED(buffer->Map(0, &none, &data))) {
      if (buffer != nullptr) buffer->Release();
      buffer = nullptr;
      failed = true;
      return false;
    }
    buffer->SetName(L"EldenRingDLSS predicates");
    mapped = static_cast<uint64_t*>(data);
    std::memset(mapped, 0, kSlots * sizeof(uint64_t));
    return true;
  }
};
Predicates g_predicates;
std::atomic<uint64_t> g_dual_lists{0}, g_dual_after{0}, g_dual_draws{0};
std::atomic<uint64_t> g_edits_dropped{0};  // their memory had changed hands between the recording and the submission
// Lists that landed on the side their (single) correction did not expect: uncorrected after the TAA, or corrected
// before it. The first time a kind changes sides it is one of these; after that it is decided at submission.
std::atomic<uint64_t> g_unhandled_after{0}, g_unhandled_before{0};
std::atomic<bool> g_dual_enabled{true};  // development (remote "dual on|off"): off = the majority rule alone
// Which lists are decided at submission besides the kinds seen on both sides (remote "dualrule 0-3"): 1 adds the
// kinds not seen yet, 2 also the kinds seen only after the TAA, 3 also the particle lists seen only before it. Before,
// a kind's first frames on a side it had not been seen on drew uncorrected after the TAA or corrected before it: its
// particle effect at the wrong size and place for a frame or two (the Nexus report of particles that move the wrong
// way and snap back; 622 such lists in the first 11 minutes of a session on 2026-10-23).
std::atomic<int> g_dual_rule{3};
// Lists drawn on the unexpected side, per kind, for the log and the remote "surprises" (under g_kinds_mutex).
struct Surprise {
  uint64_t after = 0, before = 0;  // drawn uncorrected after the TAA, corrected before it
  int state = -1;                  // the kind's state when the last one was signed
  uint64_t last_log = 0;
};
std::unordered_map<uint64_t, Surprise> g_surprises;
uint32_t g_surprise_lines = 0;  // log lines written so far (capped)

// The viewport and scissor a corrected draw needs, when it is recorded twice instead of corrected in place.
struct DrawFix {
  bool viewport = false, scissor = false;
  reshade::api::viewport vp = {};
  rect sc = {};
};

// Upscaling at the TAA: corrects a pass recorded after the TAA in the same command list. The engine sized it for the
// scene's share of the targets; DLSS made the frame full size. Every correction checks the values it replaces, so a
// pass that is already full size stays as it is. The values (docs/recon.md, round 4; tools/rdc_cbdump.py on the 67%
// and 100% captures): full-size viewports, cbPostProcessCommon's four screen-percentage pairs, the particles'
// g_dynamicResolution_UVScale and screen sizes, the particle simulation's dynamicResolutionX/Y, and the glow blur's
// viewport-derived scales.
void CorrectPostPassImpl(command_list* cmd_list, CmdData& data, bool compute, DrawFix* fix);

// For a list decided at submission (`data.dual`), the constant edits wait for the submission and the viewport and
// scissor go to `fix` for a draw recorded twice; otherwise everything is applied now.
void CorrectPostPass(command_list* cmd_list, CmdData& data, bool compute, DrawFix* fix = nullptr) {
  if (!data.dual) return CorrectPostPassImpl(cmd_list, data, compute, nullptr);
  t_defer = &data.edits;
  CorrectPostPassImpl(cmd_list, data, compute, fix);
  t_defer = nullptr;
}

void CorrectPostPassImpl(command_list* cmd_list, CmdData& data, bool compute, DrawFix* fix) {
  auto* const state = cmd_list->get_private_data<state_tracking>();
  if (state == nullptr) return;
  const std::string name = PipelineName(data.current.handle);
  bool fixed = false;
  const float sx = data.post_scale[0], sy = data.post_scale[1];
  const float out_w = static_cast<float>(data.out_width), out_h = static_cast<float>(data.out_height);
  if (compute) {
    if (name == "CS_VFX_StandardParticleForce")  // ccbSceneParam (b0): dynamicResolutionX/Y at byte 568
      fixed = EditBoundConstants(cmd_list, shader_stage::compute, 0, 568, 2, [](float* v) {
        if (!IsShare(v[0]) || !IsShare(v[1])) return false;
        v[0] = v[1] = 1.0f;
        return true;
      });
    if (fixed) ++g_post_fixes;
    return;
  }
  device* const dev = cmd_list->get_device();

  // The viewport: the scene's share of the target becomes the whole target. Except for the water's screen-space
  // reflection source (SampleColor1 after the depth of field: a half-size copy of the frame that the next frame's
  // M[Water]*_FwdSsr draws read as g_PrevFrameTexture before the TAA, in the scene's share like everything there):
  // it keeps the share and only reads the whole full-size frame (cbPostProcessCommon below). Filled whole, the water
  // reflected the top-left part of the screen (a lit pillar, the stars) at render scales below 1, unless the water
  // draws are told to read all of it too: with the native-size water reflections (SsrWaterDraw), which want a
  // native-size image to reflect.
  float old_vp[2] = {0, 0}, new_vp[2] = {0, 0};
  const bool reflection_source = name == "SampleColor1";
  if (!state->viewports.empty() && (!reflection_source || g_config.water_reflections)) {
    const viewport vp = state->viewports[0];
    resource target = {0};
    if (!state->render_targets.empty() && state->render_targets[0] != 0)
      target = dev->get_resource_from_view(state->render_targets[0]);
    else if (state->depth_stencil != 0)
      target = dev->get_resource_from_view(state->depth_stencil);
    if (target != 0 && vp.x == 0 && vp.y == 0) {
      const resource_desc td = dev->get_resource_desc(target);
      const auto tw = static_cast<float>(td.texture.width), th = static_cast<float>(td.texture.height);
      if (vp.width < tw && std::fabs(vp.width - std::round(tw * sx)) <= 1.0f &&
          std::fabs(vp.height - std::round(th * sy)) <= 1.0f) {
        viewport full = vp;
        full.width = tw;
        full.height = th;
        const rect scissor = {0, 0, static_cast<int32_t>(tw), static_cast<int32_t>(th)};
        if (fix != nullptr) {
          fix->viewport = fix->scissor = true;
          fix->vp = full;
          fix->sc = scissor;
        } else {
          cmd_list->bind_viewports(0, 1, &full);
          cmd_list->bind_scissor_rects(0, 1, &scissor);
        }
        old_vp[0] = vp.width, old_vp[1] = vp.height, new_vp[0] = tw, new_vp[1] = th;
        fixed = true;
        if (reflection_source) g_ssr_prev_full = g_frame.load();
      }
    }
  }
  const bool particles = name.rfind("GXFfx", 0) == 0 || name.rfind("PS_VFX_", 0) == 0;
  // cbPostProcessCommon (b4, vertex or pixel shader): g_dynamicScreenPercentage, _Primary, _Prev, _PrevPrimary
  // (bytes 0, 16, 32, 48), each followed by a texel size. Particles (often hundreds of draws) have none, and a material's
  // b4 is cbInstanceData: matrices, whose values can look like a share.
  if (!particles && !name.empty())
    for (const shader_stage stage : {shader_stage::vertex, shader_stage::pixel})
      fixed |= EditBoundConstants(cmd_list, stage, 4, 0, 14, [](float* v) {
        if (!IsShare(v[0]) || !IsShare(v[1]) || std::fabs(v[0] - v[4]) > 0.01f) return false;
        for (const int i : {0, 1, 4, 5, 8, 9, 12, 13})
          if (IsShare(v[i])) v[i] = 1.0f;
        return true;
      });
  if (particles) {
    // Effects that read a copy of the screen (the heat distortion GXFfxdistortion*, the radial blur of a breaking jar
    // GXFfxradialBlur) sample it inside g_resolveRectUV (PSCommonBuffer byte 16: min u, v, max u, v), which the engine
    // gives in the scene's share; the copy is full size after DLSS. Scaled for every particle pipeline while
    // g_dynamicResolution_UVScale still shows the share (it is set to 1 just below), if the rectangle lies inside the
    // share (unused, it holds 1s or zeros). Only the distortion was corrected until 2026-10-23, when the jar's radial
    // blur smeared a box of the wrong part of the screen at 50%.
    bool share = false;
    EditBoundConstants(cmd_list, shader_stage::pixel, 0, 816, 2, [&share](float* v) {
      share = IsShare(v[0]) && IsShare(v[1]);
      return false;
    });
    if (share && g_screen_rect_fix.load()) {
      float before[4] = {};
      const bool scaled = EditBoundConstants(cmd_list, shader_stage::pixel, 0, 16, 4, [&](float* v) {
        if (v[0] < 0.0f || v[1] < 0.0f || v[0] > v[2] || v[1] > v[3] || v[2] > sx + 1e-3f || v[3] > sy + 1e-3f ||
            (v[2] == 0.0f && v[3] == 0.0f))
          return false;
        std::memcpy(before, v, sizeof(before));
        v[0] /= sx, v[1] /= sy, v[2] /= sx, v[3] /= sy;
        return true;
      });
      fixed |= scaled;
      if (scaled) NoteScreenRect(name, before, sx, sy);
    }
    // PSCommonBuffer (pixel b0): g_dynamicResolution_UVScale (byte 816) = (share x, share y, 1, 1).
    fixed |= EditBoundConstants(cmd_list, shader_stage::pixel, 0, 816, 4, [](float* v) {
      if (!IsShare(v[0]) || !IsShare(v[1]) || v[2] != 1.0f || v[3] != 1.0f) return false;
      v[0] = v[1] = 1.0f;
      return true;
    });
    // VSCommonBuffer (vertex b0): g_screenSize and g_recScreenSize (bytes 208, 216) and the tile lighting's screenSize
    // (608: size and its reciprocal). Effects whose vertex shader does not read b0, like the tessellated ones, are left
    // alone by EditBoundConstants.
    for (const uint32_t offset : {208u, 608u})
      fixed |= EditBoundConstants(cmd_list, shader_stage::vertex, 0, offset, 4, [&](float* v) {
        if (std::fabs(v[0] - std::round(out_w * sx)) > 1.0f || std::fabs(v[1] - std::round(out_h * sy)) > 1.0f)
          return false;
        v[0] = out_w, v[1] = out_h, v[2] = 1.0f / out_w, v[3] = 1.0f / out_h;
        return true;
      });
  }
  // The heat distortion's screen copy (PointSampleColor1 before each GXFfxdistortion* draw) copies one particle's
  // rectangle: a full-size viewport with a scissor in the scene's share. Scaled with g_resolveRectUV.
  if (name == "PointSampleColor1" && new_vp[0] == 0 && !state->scissor_rects.empty() && !state->viewports.empty() &&
      !state->render_targets.empty() && state->render_targets[0] != 0) {
    const rect r = state->scissor_rects[0];
    const resource_desc td = dev->get_resource_desc(dev->get_resource_from_view(state->render_targets[0]));
    const auto tw = static_cast<int32_t>(td.texture.width), th = static_cast<int32_t>(td.texture.height);
    const auto share_w = static_cast<int32_t>(std::lround(tw * sx)), share_h = static_cast<int32_t>(std::lround(th * sy));
    if (state->viewports[0].width >= static_cast<float>(tw) && r.right <= share_w + 1 && r.bottom <= share_h + 1 &&
        (r.right - r.left < tw || r.bottom - r.top < th)) {
      const rect scaled = {static_cast<int32_t>(std::floor(r.left / sx)), static_cast<int32_t>(std::floor(r.top / sy)),
                           (std::min)(tw, static_cast<int32_t>(std::ceil(r.right / sx))),
                           (std::min)(th, static_cast<int32_t>(std::ceil(r.bottom / sy)))};
      if (fix != nullptr) {
        fix->scissor = true;
        fix->sc = scaled;
      } else {
        cmd_list->bind_scissor_rects(0, 1, &scaled);
      }
      fixed = true;
      static std::atomic<uint32_t> logged{0};
      if (logged++ < 2)
        Log(reshade::log::level::info, "Distortion copy scissor " + std::to_string(r.left) + "," +
                                           std::to_string(r.top) + "-" + std::to_string(r.right) + "," +
                                           std::to_string(r.bottom) + " -> " + std::to_string(scaled.left) + "," +
                                           std::to_string(scaled.top) + "-" + std::to_string(scaled.right) + "," +
                                           std::to_string(scaled.bottom) + " (target " + std::to_string(tw) + "x" +
                                           std::to_string(th) + ")");
    } else {
      static std::atomic<uint32_t> logged{0};
      if (logged++ < 2)
        Log(reshade::log::level::info, "PointSampleColor1 in a corrected list left as it is: scissor " +
                                           std::to_string(r.left) + "," + std::to_string(r.top) + "-" +
                                           std::to_string(r.right) + "," + std::to_string(r.bottom) + ", viewport " +
                                           std::to_string(static_cast<int>(state->viewports[0].width)) + ", target " +
                                           std::to_string(tw) + "x" + std::to_string(th));
    }
  }
  if (const uint32_t levels = BokehLevels(name); levels != 0) {
    float before[16] = {};
    int step = 0;
    const bool adjusted = EditBoundConstants(cmd_list, shader_stage::pixel, 0, 144, levels * 4, [&](float* v) {
      std::memcpy(before, v, levels * 4 * sizeof(float));
      return FixBokehScales(v, levels, sx, sy);
    }, &step);
    fixed |= adjusted;
    static std::atomic<unsigned> logged{0};
    const unsigned bit = 1u << (levels + (adjusted ? 0 : 2));
    if (!(logged.fetch_or(bit) & bit)) {
      char line[300];
      std::snprintf(line, sizeof(line),
                    "%s: scene %.4fx%.4f, blur inputs (%.4f %.4f) (%.4f %.4f) (%.4f %.4f) (%.4f %.4f), "
                    "%u levels, %s (step %d)",
                    name.c_str(), sx, sy, before[0], before[1], before[4], before[5], before[8], before[9],
                    before[12], before[13], levels, adjusted ? "expanded to full size" : "unchanged", step);
      Log(reshade::log::level::info, line);
    }
  }
  if (name == "Sample13Weight" && new_vp[0] != 0) {
    // cbFilterParam (pixel b0): g_vRandomRatationTexScale (byte 0) is the viewport over the 64-texel noise texture,
    // g_vScreenSpaceTexCoordScale (16) one over the viewport.
    fixed |= EditBoundConstants(cmd_list, shader_stage::pixel, 0, 0, 6, [&](float* v) {
      v[0] *= new_vp[0] / old_vp[0], v[1] *= new_vp[1] / old_vp[1];
      v[4] = 1.0f / new_vp[0], v[5] = 1.0f / new_vp[1];
      return true;
    });
  }
  if (fixed) ++g_post_fixes;
}

// DLSS Frame Generation's inputs at the TAA: the frame's camera, depth and motion vectors (the same as DLSS's), in
// the states the game left them in; skipped until those are known.
void TagFrameGeneration(command_list* cmd_list, resource depth, resource motion, const SceneParams& scene,
                        uint32_t height, uint32_t in_width, uint32_t in_height, float jitter_x, float jitter_y) {
  Watch(depth.handle);
  Watch(motion.handle);
  const resource_usage depth_usage = WatchedUsage(depth.handle), motion_usage = WatchedUsage(motion.handle);
  if (depth_usage == resource_usage::undefined || motion_usage == resource_usage::undefined) return;
  erdlss::FgSceneInputs in;
  in.cmd = reinterpret_cast<ID3D12GraphicsCommandList*>(cmd_list->get_native());
  in.depth = reinterpret_cast<ID3D12Resource*>(depth.handle);
  in.motion = reinterpret_cast<ID3D12Resource*>(motion.handle);
  in.depth_state = ToD3D12(depth_usage);
  in.motion_state = ToD3D12(motion_usage);
  in.width = in_width;
  in.height = in_height;
  // As for DLSS (ReplaceTaa), in UV units instead of render pixels.
  const float mv_scale =
      (g_config.flip_motion ? 1.0f : -1.0f) * static_cast<float>(g_mv_full_basis ? height : in_height);
  in.mv_scale[0] = mv_scale / static_cast<float>(in_width);
  in.mv_scale[1] = mv_scale / static_cast<float>(in_height);
  in.jitter[0] = jitter_x;
  in.jitter[1] = jitter_y;
  in.camera = scene.fg;
  g_fg.TagScene(in);
}

// Returns true when DLSS replaced the draw. `screen` is CB_AA's g_vScreenPercentage: the share of the targets the
// scene was rendered into (top-left), below 1 with the engine's dynamic resolution.
bool ReplaceTaa(command_list* cmd_list, CmdData& data, const float screen[2], bool screen_known) {
  RrEvaluation rr_evaluation;
  const uint64_t draw = ++g_taa_draws;
  // Why the game's TAA was kept instead of DLSS; each reason is logged once so a log names the blocking step.
  static std::atomic<uint32_t> noted{0};
  const auto note = [](uint32_t bit, const char* text) {
    if ((noted.fetch_or(bit) & bit) == 0) Log(reshade::log::level::info, std::string("TAA: ") + text);
  };
  device* const dev = cmd_list->get_device();
  auto* const state = cmd_list->get_private_data<state_tracking>();
  if (state == nullptr || state->render_targets.empty()) return false;

  std::unique_lock resource_lock(g_resource_cache_mutex);
  const resource color = BoundResource(cmd_list, shader_stage::pixel, 0);   // SourceTex
  if (color != 0) g_taa_source = color.handle;
  const resource motion = BoundResource(cmd_list, shader_stage::pixel, 3);  // g_MoveTex
  const resource target = dev->get_resource_from_view(state->render_targets[0]);
  resource depth = g_config.use_depth_copy ? data.depth_copy : data.depth;
  if (depth == 0) depth = {g_config.use_depth_copy ? g_depth_copy.load() : g_depth.load()};

  SceneParams scene;
  bool have_scene = data.scene_valid;
  if (have_scene) {
    scene = data.scene;
  } else {
    std::lock_guard lock(g_scene_mutex);
    scene = g_scene;
    have_scene = scene.width > 0;
  }

  const resource_desc td = target != 0 ? dev->get_resource_desc(target) : resource_desc();
  const uint32_t width = td.texture.width, height = td.texture.height;
  const auto share = [](uint32_t size, float percentage) {
    if (!(percentage > 0.2f && percentage < 1.0f)) return size;
    return std::min(size, std::max(1u, static_cast<uint32_t>(std::lround(size * percentage))));
  };
  // The TAA's own screen percentage is the share the scene was rendered at. When those constants cannot be read,
  // the scene's screen percentage (cbSceneParam) is the same share, instead of assuming the full target.
  float share_screen[2] = {screen[0], screen[1]};
  if (!screen_known && have_scene && scene.screen_percentage > 0.2f && scene.screen_percentage <= 1.0f)
    share_screen[0] = share_screen[1] = scene.screen_percentage;
  const uint32_t in_width = share(width, share_screen[0]), in_height = share(height, share_screen[1]);
  g_render_width = width;
  g_render_height = height;
  g_input_width = in_width;
  g_input_height = in_height;
  bool valid = color != 0 && motion != 0 && target != 0 && depth != 0;
  if (valid) {
    const resource_desc cd = dev->get_resource_desc(color);
    const resource_desc md = dev->get_resource_desc(motion);
    const resource_desc dd = dev->get_resource_desc(depth);
    valid = cd.texture.width == width && cd.texture.height == height && cd.texture.format == td.texture.format &&
            md.texture.width == width && md.texture.height == height && md.texture.format == format::r16g16_float &&
            dd.texture.width == width && dd.texture.height == height;
  }
  resource_lock.unlock();
  // The scene constants' screen size is the full one or, with dynamic resolution, possibly the render size.
  const bool scene_ok =
      have_scene && ((scene.width == static_cast<float>(width) && scene.height == static_cast<float>(height)) ||
                     (scene.width == static_cast<float>(in_width) && scene.height == static_cast<float>(in_height)));

  static uint32_t last_in_width = 0, last_in_height = 0;
  if (draw == 1 || !valid || !scene_ok || in_width != last_in_width || in_height != last_in_height) {
    last_in_width = in_width;
    last_in_height = in_height;
    char text[512];
    std::snprintf(text, sizeof(text),
                  "TAA pass: color %s, motion %s, depth %s, target %s, scene rendered at %ux%u; scene constants %s "
                  "(%.0fx%.0f, exposure %.3g, pre-exposure %.3g, screen %% %.3g)%s",
                  Describe(dev, color).c_str(), Describe(dev, motion).c_str(), Describe(dev, depth).c_str(),
                  Describe(dev, target).c_str(), in_width, in_height,
                  have_scene ? (scene_ok ? "ok" : "size mismatch") : "missing", scene.width, scene.height,
                  scene.exposure, scene.pre_exposure, scene.screen_percentage,
                  valid ? "" : " - inputs incomplete, keeping the game's TAA");
    SetInfo(text);
  }
  {
    static float last_screen[2] = {-1.0f, -1.0f};
    static bool last_known = false;
    if (screen[0] != last_screen[0] || screen[1] != last_screen[1] || screen_known != last_known) {
      last_screen[0] = screen[0], last_screen[1] = screen[1], last_known = screen_known;
      char text[256];
      std::snprintf(text, sizeof(text),
                    "screen percentage %.4g/%.4g (%s) -> input %ux%u of %ux%u, render scale %.3g", screen[0], screen[1],
                    screen_known ? "read from CB_AA" : "unreadable, fallback to the scene's", in_width, in_height,
                    width, height, g_config.render_scale.load());
      Log(reshade::log::level::info, std::string("TAA: ") + text);
    }
  }
  if (!valid || !scene_ok)
    note(1u, "keeping the game's TAA: the inputs or the scene constants do not match (see the TAA pass line above)");
  if (!valid || !scene_ok || (!DlssEnabled() && !g_fg.attached())) return false;
  // Streamline and NGX get the same offset, also while DLSS is being switched.
  erdlss::JitterOffset counter;
  const bool counted = g_taa_jitter.ReadOffset(&counter);
  data.jitter = g_jitter_check.Record(counted ? &counter : nullptr,
                                      {scene.jitter_ndc_x * 0.5f * in_width, -scene.jitter_ndc_y * 0.5f * in_height},
                                      in_width, in_height);
  const float jitter_x = g_config.flip_jitter_x ? -data.jitter.told.x : data.jitter.told.x;
  const float jitter_y = g_config.flip_jitter_y ? -data.jitter.told.y : data.jitter.told.y;
  NoteDumpJitter(jitter_x, jitter_y);
  g_taa_jitter.Advance();
  if (g_fg.attached()) {
    TagFrameGeneration(cmd_list, depth, motion, scene, height, in_width, in_height, jitter_x, jitter_y);
    // Streamline records into the list. Below, several ways out leave this draw to the game.
    RestoreState(cmd_list, data);
  }
  if (!DlssEnabled() || !g_nvidia_ready) {
    if (g_dlss_paused) note(2u, "DLSS is paused after a failure; toggle DLSS to retry");
    else if (!g_config.enabled) note(4u, "DLSS is switched off");
    else note(8u, "NGX/NVAPI have not finished starting; the game's TAA runs until they do");
    return false;
  }

  std::lock_guard lock(g_dlss_mutex);
  if (!g_dlss.available()) {
    note(16u, "NGX has no usable DLSS feature (see the NGX init/creation log lines)");
    return false;
  }
  if (g_config.render_scale < 1.0f && g_upscale_at_composite)
    return PassThroughTaa(cmd_list, data, color, target, motion, jitter_x, jitter_y, width, height, in_width, in_height);
  auto* const native = reinterpret_cast<ID3D12GraphicsCommandList*>(cmd_list->get_native());
  if (!EnsureOutput(dev, width, height, td.texture.format)) return false;
  const bool render_settled = AtRequestedRenderSize(width, in_width, g_config.render_scale) &&
                              AtRequestedRenderSize(height, in_height, g_config.render_scale);
  // The lighting list can be recorded one Present earlier. Verify its actual order at submission.
  const bool want_rr = g_config.ray_reconstruction && g_dlss.rr_available() && g_guides_frame.load() != 0 &&
                       g_guides_frame.load() + 1 >= g_frame.load() && !g_rr_guides_failed &&
                       g_rr_guides.normal_roughness() != nullptr && g_rr_guides.diffuse_albedo() != nullptr &&
                       g_rr_guides.specular_albedo() != nullptr && g_rr_guides.depth() != nullptr && RayTracingActive();
  // Section 3.3 of the RR guide excludes dynamic input sizes. Wait out viewport changes,
  // then recreate at the exact dimensions the engine selected, including its rounding.
  const bool game_exposure = !want_rr && g_config.game_exposure && EnsureExposure(dev);
  const bool auto_exposure = !want_rr && !game_exposure;
  const int preset = want_rr ? g_rr_preset.load() : g_config.preset;
  const uint32_t create_w = want_rr && render_settled ? in_width : FeatureRenderSize(width, in_width, g_config.render_scale);
  const uint32_t create_h = want_rr && render_settled ? in_height : FeatureRenderSize(height, in_height, g_config.render_scale);
  if (g_dlss.has_feature() && (g_dlss.feature_rr() != want_rr || g_dlss.feature_preset() != preset ||
                               g_dlss.feature_width() != width ||
                               g_dlss.feature_height() != height ||
                               g_dlss.feature_scale() != g_config.render_scale || !g_dlss.feature_hdr() ||
                               g_dlss.feature_auto_exposure() != auto_exposure ||
                               (render_settled && (want_rr || in_width < width || in_height < height) &&
                                (!g_dlss.accepts(in_width, in_height) ||
                                 g_dlss.feature_render_width() > in_width + kRenderSizeSlack ||
                                 g_dlss.feature_render_height() > in_height + kRenderSizeSlack)))) {
    g_recreate = true;  // the old feature may still be in flight; it is released at present once the GPU is idle
    {
      char text[256];
      std::snprintf(text, sizeof(text),
                    "recreating the DLSS feature: feature %ux%u (render %ux%u, scale %.3g, hdr %d, auto exposure %d) "
                    "vs requested %ux%u (scale %.3g, hdr 1, auto exposure %d), input %ux%u",
                    g_dlss.feature_width(), g_dlss.feature_height(), g_dlss.feature_render_width(),
                    g_dlss.feature_render_height(), g_dlss.feature_scale(), g_dlss.feature_hdr() ? 1 : 0,
                    g_dlss.feature_auto_exposure() ? 1 : 0, width, height, g_config.render_scale.load(),
                    auto_exposure ? 1 : 0, in_width, in_height);
      note(32u, text);
    }
    return false;
  }
  if (!g_dlss.has_feature()) {
    const bool created =
        g_dlss.Create(native, width, height, create_w, create_h, g_config.render_scale,
                      preset, true, auto_exposure, want_rr);
    RestoreState(cmd_list, data);
    if (!created) {
      PauseDlss();
      Log(reshade::log::level::error, g_dlss.status() + ". Using game TAA. Toggle DLSS to retry.");
    } else {
      g_rr_model = want_rr ? g_dlss.model() : 0;
      g_scale_requested = g_frame.load();
      Log(reshade::log::level::info, "Created DLSS feature for render scale " +
                                         std::to_string(g_config.render_scale) + ", preset " +
                                         std::to_string(preset) + ": " + g_dlss.status());
    }
    g_reset = true;
    return false;  // DLSS takes over from the next frame
  }
  // E.g. the frame after the feature was created, before the engine follows the render scale, or the first frames
  // after a loading screen.
  if (!g_dlss.accepts(in_width, in_height) ||
      (want_rr && (g_guide_extent.load() != GuideExtent(in_width, in_height) ||
                   !g_guide_submissions.Ready(GuideExtent(in_width, in_height), g_frame.load())))) {
    if (!g_dlss.accepts(in_width, in_height)) {
      char text[256];
      std::snprintf(text, sizeof(text),
                    "render size %ux%u is outside the DLSS feature's accepted range (created for up to %ux%u, output "
                    "%ux%u)", in_width, in_height, g_dlss.feature_render_width(), g_dlss.feature_render_height(),
                    g_dlss.feature_width(), g_dlss.feature_height());
      note(64u, text);
    }
    g_scale_requested = g_frame.load();
    if (want_rr) {
      g_rr_active = false;
      g_reset = true;
    }
    return false;
  }
  if (game_exposure) UploadExposure(cmd_list, scene.exposure);
  const bool masked = !want_rr && g_config.vegetation_mask > 0.0f &&
                      BuildMask(cmd_list, BoundResource(cmd_list, shader_stage::pixel, 5) /* g_StencilTex */, width,
                                height);

  erdlss::DlssInputs in;
  in.color = reinterpret_cast<ID3D12Resource*>(color.handle);
  in.depth = reinterpret_cast<ID3D12Resource*>(depth.handle);
  in.motion = reinterpret_cast<ID3D12Resource*>(motion.handle);
  in.output = reinterpret_cast<ID3D12Resource*>(g_output.handle);
  in.exposure = game_exposure && !g_dlss.feature_rr() ? reinterpret_cast<ID3D12Resource*>(g_exposure.handle) : nullptr;
  bool dump_rr_output = false;
  if (g_dlss.feature_rr()) {
    in.depth = g_rr_guides.depth();
    in.normal_roughness = g_rr_guides.normal_roughness();
    in.diffuse_albedo = g_rr_guides.diffuse_albedo();
    in.specular_albedo = g_rr_guides.specular_albedo();
    const float hint = FoliageStrength(g_config.rr_foliage.load(), g_rr_model.load());
    if (hint > 0 && data.wind_coverage &&
        g_foliage.EnsureHint(dev, in_width, in_height, [](resource r) { g_retired.push_back({r, g_frame.load()}); })) {
      const resource stencil = BoundResource(cmd_list, shader_stage::pixel, 5);
      erdlss::Marker(native, L"ERDLSS RR responsivity");
      if (g_foliage.Record(cmd_list, motion, stencil, hint)) {
        ++g_hint_frames;
        in.responsivity = reinterpret_cast<ID3D12Resource*>(g_foliage.hint.handle);
        RestoreState(cmd_list, data);
      }
    }
    std::lock_guard dump_lock(g_dump_mutex);
    if (!g_rr_dump_name.empty()) {
      const uint64_t frame = g_frame.load();
      g_dump_start = g_dump_last = frame;
      const std::string& n = g_rr_dump_name;
      CopyToReadback(cmd_list, resource{reinterpret_cast<uint64_t>(in.normal_roughness)}, frame, n + "_normal",
                     resource_usage::shader_resource_non_pixel);
      CopyToReadback(cmd_list, resource{reinterpret_cast<uint64_t>(in.diffuse_albedo)}, frame, n + "_diffuse",
                     resource_usage::shader_resource_non_pixel);
      CopyToReadback(cmd_list, resource{reinterpret_cast<uint64_t>(in.specular_albedo)}, frame, n + "_specular",
                     resource_usage::shader_resource_non_pixel);
      CopyToReadback(cmd_list, color, frame, n + "_color");
      CopyToReadback(cmd_list, resource{reinterpret_cast<uint64_t>(in.depth)}, frame, n + "_depth",
                     resource_usage::shader_resource_non_pixel);
      CopyToReadback(cmd_list, depth, frame, n + "_taadepth");
      if (in.responsivity) {
        CopyToReadback(cmd_list, g_foliage.hint, frame, n + "_responsivity");
        CopyToReadback(cmd_list, g_foliage.coverage, frame, n + "_coverage", resource_usage::render_target);
        const resource stencil = BoundResource(cmd_list, shader_stage::pixel, 5);
        if (stencil != 0) CopyToReadback(cmd_list, stencil, frame, n + "_stencil");
      }
      if (CopyToReadback(cmd_list, motion, frame, n + "_mv")) {
        g_dumps.back().note = std::to_string(in_width) + " " + std::to_string(in_height) + " " +
                              std::to_string(jitter_x) + " " + std::to_string(jitter_y) + " " +
                              std::to_string(frame) + " " + std::to_string(g_guides_frame.load()) + " " +
                              (in.responsivity ? std::to_string(hint) : "0");
      }
      dump_rr_output = true;
      g_rr_dump_name.clear();
    }
  }
  in.bias_mask = masked ? reinterpret_cast<ID3D12Resource*>(g_mask.handle) : nullptr;
  in.width = in_width;
  in.height = in_height;
  in.jitter_x = jitter_x;
  in.jitter_y = jitter_y;
  // The game stores (current - previous) UV with x scaled by the aspect ratio, i.e. both axes in screen
  // heights; DLSS wants previous - current in render pixels.
  const float mv_scale =
      (g_config.flip_motion ? 1.0f : -1.0f) * static_cast<float>(g_mv_full_basis ? height : in_height);
  in.mv_scale_x = mv_scale;
  in.mv_scale_y = mv_scale;
  in.reset = g_reset.exchange(false);
  in.frame_time_ms = g_frame_time_ms.load();
  erdlss::Marker(native, L"ERDLSS DLSS");
  const bool ok = g_dlss.Evaluate(native, in);
  if (ok) PictureForReport(native);
  if (in.responsivity != nullptr)
    cmd_list->barrier(g_foliage.hint, resource_usage::shader_resource, resource_usage::unordered_access);
  if (masked) cmd_list->barrier(g_mask, resource_usage::shader_resource, resource_usage::unordered_access);
  RestoreState(cmd_list, data);
  if (!ok) {
    g_reset = true;
    g_recreate = true;
    if (g_dlss.descriptor_failed()) {
      PauseDlss();
      g_recreate = true;
    }
    if (++g_failures == 1 || g_dlss.descriptor_failed()) Log(reshade::log::level::error, g_dlss.status());
    return false;
  }
  rr_evaluation.Complete(g_dlss.feature_rr());
  using Facts = erdlss::FrameFacts;
  g_frame_state |= Facts::kDlss | (in.reset ? Facts::kDlssReset : 0u) | (g_dlss.feature_rr() ? Facts::kRr : 0u);
  g_last_dlss = g_frame.load();
  if (g_dlss.feature_rr()) {
    data.rr_extent = GuideExtent(in_width, in_height);
    if (dump_rr_output) {
      std::lock_guard dump_lock(g_dump_mutex);
      data.rr_dump = CopyToReadback(cmd_list, g_output, g_dump_start, g_dump_name + "_output",
                                    resource_usage::unordered_access);
    }
    if (g_guides_frame.load() != g_frame.load()) ++g_guide_late;
  }

  cmd_list->barrier(g_output, resource_usage::unordered_access, resource_usage::copy_source);
  cmd_list->barrier(target, resource_usage::render_target, resource_usage::copy_dest);
  cmd_list->copy_resource(g_output, target);
  cmd_list->barrier(target, resource_usage::copy_dest, resource_usage::render_target);
  cmd_list->barrier(g_output, resource_usage::copy_source, resource_usage::unordered_access);
  data.dlss_applied = true;
  // Upscaled: the passes after the TAA have to follow to full size (before the engine applies the scale, the frame is
  // already full size). The render scale is only held while DLSS keeps upscaling.
  if (g_config.render_scale < 1.0f) {
    g_last_upscale = g_frame.load();
    if (in_width < width || in_height < height) {
      if (g_stretch_inputs) StretchPostInputs(cmd_list, data, width, height, in_width, in_height);
      data.post_fix = g_post_fix;
      data.post_scale[0] = static_cast<float>(in_width) / static_cast<float>(width);
      data.post_scale[1] = static_cast<float>(in_height) / static_cast<float>(height);
      data.out_width = width;
      data.out_height = height;
      g_last_post_scale_x = data.post_scale[0];
      g_last_post_scale_y = data.post_scale[1];
      g_last_out_width = width;
      g_last_out_height = height;
    }
  }
  const uint64_t frames = ++g_dlss_frames;
  if (frames == 1 || frames % 3000 == 0) {
    char text[384];
    std::snprintf(text, sizeof(text),
                  "DLSS frame %llu: render %ux%u of %ux%u, jitter %+.3f %+.3f px, exposure %.3g (%s), failures %llu, "
                  "game sharpening %s, mip bias %+.2f on %llu samplers",
                  static_cast<unsigned long long>(frames), in_width, in_height, width, height, in.jitter_x,
                  in.jitter_y, scene.exposure,
                  game_exposure ? "game" : "auto", static_cast<unsigned long long>(g_failures.load()),
                  g_config.game_sharpening ? "on" : "off", g_applied_mip_bias,
                  static_cast<unsigned long long>(g_biased_samplers.load()));
    Log(reshade::log::level::info, std::string(text) + "; " + g_taa_jitter.status());
    if (frames > 1 && OurAoActive() && !CustomRaysRecent())
      Log(reshade::log::level::warning, "Ray Reconstruction is running without recent custom shadow output.");
  }
  return true;
}

// Upscaling, at the final composite: DLSS turns HDRScene's top-left share into the full image (written back into
// HDRScene), with the inputs PassThroughTaa recorded in this frame. The composite then adds the UI as usual.
void FinishUpscale(command_list* cmd_list, CmdData& data) {
  device* const dev = cmd_list->get_device();
  const resource scene = BoundResource(cmd_list, shader_stage::pixel, 0);  // HDRScene
  if (scene == 0) return;
  Watch(scene.handle);  // a new texture's state is known once the game transitions it again
  const resource_usage scene_usage = WatchedUsage(scene.handle);
  if (!g_nvidia_ready) return;
  std::lock_guard lock(g_dlss_mutex);
  if (g_upscale.frame != g_frame.load() || scene_usage == resource_usage::undefined || !g_dlss.available()) return;
  const UpscaleInputs in = g_upscale;
  g_upscale.frame = 0;
  const resource_desc sd = dev->get_resource_desc(scene);
  const uint32_t width = sd.texture.width, height = sd.texture.height;
  if (width != g_render_width.load() || height != g_render_height.load()) return;
  auto* const native = reinterpret_cast<ID3D12GraphicsCommandList*>(cmd_list->get_native());
  if (!EnsureOutput(dev, width, height, sd.texture.format)) return;
  if (g_dlss.has_feature() && (g_dlss.feature_width() != width || g_dlss.feature_height() != height ||
                               g_dlss.feature_preset() != g_config.preset ||
                               g_dlss.feature_scale() != g_config.render_scale || g_dlss.feature_hdr())) {
    g_recreate = true;
    return;
  }
  if (!g_dlss.has_feature()) {
    const bool created =
        g_dlss.Create(native, width, height,
                      FeatureRenderSize(width, in.width, g_config.render_scale),
                      FeatureRenderSize(height, in.height, g_config.render_scale),
                      g_config.render_scale, g_config.preset, false, false);
    RestoreState(cmd_list, data);
    if (!created) {
      PauseDlss();
      Log(reshade::log::level::error, g_dlss.status() + ". Using game TAA. Toggle DLSS to retry.");
    } else {
      g_rr_model = 0;
      g_scale_requested = g_frame.load();
      Log(reshade::log::level::info, "Created DLSS feature for render scale " +
                                         std::to_string(g_config.render_scale) + ", preset " +
                                         std::to_string(g_config.preset) + ": " + g_dlss.status());
    }
    g_reset = true;
    return;
  }
  if (!g_dlss.accepts(in.width, in.height)) {
    g_scale_requested = g_frame.load();
    return;
  }

  erdlss::DlssInputs dl;
  dl.color = reinterpret_cast<ID3D12Resource*>(scene.handle);
  dl.depth = reinterpret_cast<ID3D12Resource*>(in.depth.handle);
  dl.motion = reinterpret_cast<ID3D12Resource*>(in.motion.handle);
  dl.output = reinterpret_cast<ID3D12Resource*>(g_output.handle);
  dl.width = in.width;
  dl.height = in.height;
  dl.jitter_x = in.jitter_x;
  dl.jitter_y = in.jitter_y;
  dl.mv_scale_x = in.mv_scale;
  dl.mv_scale_y = in.mv_scale;
  dl.reset = in.reset;
  dl.frame_time_ms = g_frame_time_ms.load();
  erdlss::Marker(native, L"ERDLSS DLSS");
  const bool ok = g_dlss.Evaluate(native, dl);
  if (ok) PictureForReport(native);
  RestoreState(cmd_list, data);
  if (!ok) {
    if (g_dlss.descriptor_failed()) {
      PauseDlss();
      g_recreate = true;
    }
    if (++g_failures == 1 || g_dlss.descriptor_failed()) Log(reshade::log::level::error, g_dlss.status());
    return;
  }
  cmd_list->barrier(g_output, resource_usage::unordered_access, resource_usage::copy_source);
  cmd_list->barrier(scene, scene_usage, resource_usage::copy_dest);
  cmd_list->copy_resource(g_output, scene);
  cmd_list->barrier(scene, resource_usage::copy_dest, scene_usage);
  cmd_list->barrier(g_output, resource_usage::copy_source, resource_usage::unordered_access);
  g_frame_state |= erdlss::FrameFacts::kDlss | (dl.reset ? erdlss::FrameFacts::kDlssReset : 0u);
  g_last_dlss = g_frame.load();
  g_last_upscale = g_frame.load();
  const uint64_t frames = ++g_dlss_frames;
  if (frames == 1 || frames % 3000 == 0) {
    char text[256];
    std::snprintf(text, sizeof(text),
                  "DLSS frame %llu (upscaling at the composite): render %ux%u of %ux%u %s, jitter %+.3f %+.3f px, "
                  "failures %llu, mip bias %+.2f",
                  static_cast<unsigned long long>(frames), in.width, in.height, width, height,
                  FormatName(sd.texture.format), in.jitter_x, in.jitter_y,
                  static_cast<unsigned long long>(g_failures.load()), g_applied_mip_bias);
    Log(reshade::log::level::info, text);
  }
}

// Remembers the states the game leaves the watched textures in.
void OnBarrier(command_list* cmd_list, uint32_t count, const resource* resources, const resource_usage*,
               const resource_usage* new_states) {
  if (!g_track_resource_states.load(std::memory_order_relaxed)) return;
  if (cmd_list && cmd_list->get_device() != g_device) return;
  for (uint32_t i = 0; i < count; ++i) {
    if (resources[i].handle == 0) continue;
    for (Watched& w : g_watched)
      if (w.res.load(std::memory_order_relaxed) == resources[i].handle) {
        std::lock_guard lock(g_resource_cache_mutex);
        if (w.res.load(std::memory_order_relaxed) == resources[i].handle)
          w.usage.store(static_cast<uint32_t>(new_states[i]), std::memory_order_relaxed);
      }
  }
}

// The sharpen pass reads g_SharpenIntensity from CB_AA (pixel shader b0, byte 152; the game uses 0.25). The
// constants for this frame are already in the upload heap but not yet read by the GPU, so they can be edited.
void SetSharpenStrength(command_list* cmd_list, float strength) {
  device* const dev = cmd_list->get_device();
  auto* const state = cmd_list->get_private_data<state_tracking>();
  auto* const descriptors = dev->get_private_data<erdlss::Descriptors>();
  if (state == nullptr || descriptors == nullptr) return;
  const auto it = state->descriptor_tables.find(shader_stage::all_graphics);
  if (it == state->descriptor_tables.end()) return;
  descriptor_heap heap = {0};
  uint32_t offset = 0;
  if (!descriptors->Find(dev, it->second.first, it->second.second, shader_stage::pixel, RegisterKind::kConstantBuffer,
                         0, 0, &heap, &offset))
    return;
  const buffer_range range = descriptors->Buffer(heap, offset);
  constexpr uint64_t kSharpenIntensity = 152;
  if (range.buffer == 0 || range.size < kSharpenIntensity + 4) return;
  void* mapped = nullptr;
  if (!dev->map_buffer_region(range.buffer, range.offset + kSharpenIntensity, 4, map_access::write_only, &mapped))
    return;
  std::memcpy(mapped, &strength, sizeof(strength));
  dev->unmap_buffer_region(range.buffer);
}

// Without the game's sharpening, the sharpen pass becomes a plain copy of the DLSS result into the scene color.
bool SkipSharpen(command_list* cmd_list) {
  device* const dev = cmd_list->get_device();
  auto* const state = cmd_list->get_private_data<state_tracking>();
  if (state == nullptr || state->render_targets.size() != 1) return false;
  const resource source = BoundResource(cmd_list, shader_stage::pixel, 0);  // SourceTex: the TAA/DLSS result
  const resource target = dev->get_resource_from_view(state->render_targets[0]);
  if (source == 0 || target == 0 || source == target) return false;
  const resource_desc sd = dev->get_resource_desc(source);
  const resource_desc td = dev->get_resource_desc(target);
  if (sd.texture.width != td.texture.width || sd.texture.height != td.texture.height ||
      sd.texture.format != td.texture.format)
    return false;
  cmd_list->barrier(source, resource_usage::shader_resource, resource_usage::copy_source);
  cmd_list->barrier(target, resource_usage::render_target, resource_usage::copy_dest);
  cmd_list->copy_resource(source, target);
  cmd_list->barrier(target, resource_usage::copy_dest, resource_usage::render_target);
  cmd_list->barrier(source, resource_usage::copy_source, resource_usage::shader_resource);
  return true;
}

// The chromatic aberration offsets live in cbToneMap (g_vChromaticAberrationRG at byte 224, g_vChromaticAberrationB
// at byte 240). The tonemapping passes bind that buffer at different registers, so it is recognized by
// g_vScreenSize (byte 336: width, height, 1/width, 1/height). Zero offsets sample all three channels at the same
// spot. Like the sharpen strength, this frame's constants can still be edited before the GPU reads them.
void RemoveChromaticAberration(command_list* cmd_list) {
  device* const dev = cmd_list->get_device();
  auto* const state = cmd_list->get_private_data<state_tracking>();
  auto* const descriptors = dev->get_private_data<erdlss::Descriptors>();
  if (state == nullptr || descriptors == nullptr) return;
  const auto it = state->descriptor_tables.find(shader_stage::all_graphics);
  if (it == state->descriptor_tables.end()) return;
  constexpr uint64_t kAberration = 224, kToneMapScreenSize = 336, kBytes = kToneMapScreenSize + 16 - kAberration;
  for (uint32_t reg = 0; reg < 8; ++reg) {
    descriptor_heap heap = {0};
    uint32_t offset = 0;
    if (!descriptors->Find(dev, it->second.first, it->second.second, shader_stage::pixel,
                           RegisterKind::kConstantBuffer, reg, 0, &heap, &offset))
      continue;
    const buffer_range range = descriptors->Buffer(heap, offset);
    if (range.buffer == 0 || range.size < kToneMapScreenSize + 16) continue;
    void* mapped = nullptr;
    if (!dev->map_buffer_region(range.buffer, range.offset + kAberration, kBytes, map_access::read_write, &mapped))
      continue;
    float* const f = static_cast<float*>(mapped);
    const float* const size = f + (kToneMapScreenSize - kAberration) / 4;
    const bool tonemap = size[0] >= 16 && size[1] >= 16 && std::fabs(size[0] * size[2] - 1) < 1e-3f &&
                         std::fabs(size[1] * size[3] - 1) < 1e-3f;
    static std::atomic<bool> logged{false};
    if (tonemap && !logged.exchange(true)) {
      char text[200];
      std::snprintf(text, sizeof(text),
                    "Removing chromatic aberration (cbToneMap at b%u; game offsets RG %+.5f %+.5f %+.5f %+.5f, "
                    "B %+.5f %+.5f).", reg, f[0], f[1], f[2], f[3], f[4], f[5]);
      Log(reshade::log::level::info, text);
    }
    if (tonemap) std::memset(f, 0, 32);
    dev->unmap_buffer_region(range.buffer);
    if (tonemap) return;
  }
}

// --- Events ------------------------------------------------------------------------------------------------

// The thread that starts NGX and NVAPI (see g_nvidia_ready). It touches g_dlss and g_reflex without their locks:
// nothing else does until it has finished.
void StartNvidia(ID3D12Device* device) {
  const fs::path log_dir = g_addon_dir / L"ngx";
  std::error_code ec;
  fs::create_directories(log_dir, ec);
  Log(reshade::log::level::info, "Starting NGX ...");
  if (g_dlss.Init(device, g_addon_dir.wstring(), log_dir.wstring()))
    Log(reshade::log::level::info, "DLSS is available.");
  else
    Log(reshade::log::level::warning, "DLSS unavailable: " + g_dlss.status());
  if (g_fg.loaded()) {
    Log(reshade::log::level::info, "Reflex runs through Streamline (frame generation).");
  } else if (g_reflex.Init(device)) {
    if (g_config.reflex) g_reflex.SetEnabled(true);
    Log(reshade::log::level::info, "Reflex available; low-latency mode " + g_reflex.status() + ".");
  } else {
    Log(reshade::log::level::warning, "Reflex unavailable: " + g_reflex.status());
  }
  g_nvidia_ready = true;
}

// Streamline has to wrap the command queues and the swap chain the game creates right after its device, so it starts
// here rather than on the NVIDIA thread; its NGX for DLSS-G starts before the add-on's. NGX keeps the DLL folder of
// the first start for both (tools/fg_smoke: with separate folders the second one's feature is "not available"), so
// nvngx_dlssg.dll lies next to nvngx_dlss.dll in the add-on's folder.
bool IsWine() {
  return GetProcAddress(GetModuleHandleW(L"ntdll.dll"), "wine_get_version") != nullptr;
}

constexpr bool CanStartFg(int mode, bool wine, bool opt_in) {
  return mode != 0 && (!wine || opt_in);
}

void StartFrameGeneration(ID3D12Device* device) {
  if (g_config.frame_generation == 0) return;
  const bool wine = IsWine();
  if (!CanStartFg(g_config.frame_generation, wine, g_config.allow_proton_fg)) {
    Log(reshade::log::level::warning, "Frame generation skipped under Wine/Proton. Experimental opt-in requires "
                                      "AllowProtonFG=1 and a restart.");
    return;
  }
  if (wine)
    Log(reshade::log::level::warning, "Experimental Wine/Proton frame generation requested. "
                                      "If startup fails, set FrameGeneration=0 before relaunching.");
  const fs::path log_dir = g_addon_dir / L"streamline";
  std::error_code ec;
  fs::create_directories(log_dir, ec);
  const auto log = [](int level, const char* text) {
    Log(level == 1   ? reshade::log::level::error
        : level == 2 ? reshade::log::level::warning
                     : reshade::log::level::info,
        text);
  };
  if (!g_fg.Init(device, g_addon_dir.wstring(), log_dir.wstring(), reshade::internal::get_reshade_module_handle(),
                 log)) {
    Log(reshade::log::level::warning, "Frame generation unavailable: " + g_fg.status());
    return;
  }
  g_fg.SetMode(g_config.frame_generation);
  g_fg.SetReflex(g_config.reflex);
}

void OnInitDevice(device* dev) {
  device* expected = nullptr;
  if (dev->get_api() != device_api::d3d12 || !g_device.compare_exchange_strong(expected, dev)) return;
  auto* const native = reinterpret_cast<ID3D12Device*>(dev->get_native());
  if (!erdlss::rt_pipeline::InstallHook(native))
    Log(reshade::log::level::warning, "Could not hook CreateStateObject; the shadow ray generation shaders are off.");
  StartFrameGeneration(native);
  g_nvidia_start_ms = GetTickCount64();
  g_nvidia_thread = std::thread(StartNvidia, native);
}

// DLSS's state for the overlay and the remote control.
std::string DlssStatus() {
  if (!g_nvidia_ready) return "starting NVIDIA's libraries";
  std::lock_guard lock(g_dlss_mutex);
  return g_dlss.status();
}

void DestroyRayGenRing(device* dev);

void OnDestroyDevice(device* dev) {
  if (dev != g_device) return;
  g_report_thread.Wait();
  g_rr_active = false;
  // A start that never finished keeps its thread (and NGX) to itself.
  const bool nvidia = g_nvidia_ready.load();
  if (g_nvidia_thread.joinable()) {
    if (nvidia) {
      g_nvidia_thread.join();
    } else {
      Log(reshade::log::level::warning, "NGX and NVAPI never finished starting.");
      g_nvidia_thread.detach();
    }
  }
  std::lock_guard lock(g_dlss_mutex);
  RetireOutput();
  for (const Retired& r : g_retired) dev->destroy_resource(r.res);
  g_retired.clear();
  {
    std::lock_guard dump_lock(g_dump_mutex);
    for (const Readback& r : g_dumps) dev->destroy_resource(r.buffer);
    g_dumps.clear();
    g_dump_remaining = 0;
    g_rr_dump_name.clear();
    g_rr_dump_present = false;
  }
  if (g_exposure_upload != 0) {
    dev->unmap_buffer_region(g_exposure_upload);
    dev->destroy_resource(g_exposure_upload);
  }
  if (g_exposure != 0) dev->destroy_resource(g_exposure);
  g_exposure = g_exposure_upload = {0};
  g_exposure_mapped = nullptr;
  DestroyRayGenRing(dev);
  {
    std::lock_guard ao_lock(g_rt_ao_mutex);
    if (g_rt_ao_copy != 0) dev->destroy_resource(g_rt_ao_copy);
    g_rt_ao_copy = {0};
    g_rt_ao_copy_frame = 0;
  }
  g_report_picture.Shutdown();
  g_report_light.Shutdown();
  {
    std::lock_guard zone_lock(g_zone_mutex);
    g_zone_queries.Reset();
  }
  DestroyMask(dev);
  if (g_mask_pipeline != 0) dev->destroy_pipeline(g_mask_pipeline);
  if (g_mask_layout != 0) dev->destroy_pipeline_layout(g_mask_layout);
  g_mask_pipeline = {0};
  g_mask_layout = {0};
  {
    std::lock_guard wind_lock(g_wind_mutex);
    g_wind_ready = false;
    g_wind.Shutdown();
    g_port_ready = false;
    g_wind_port.Shutdown();
    g_skin.Shutdown();
    g_fades.Shutdown();
    g_pre.Shutdown();
  }
  g_object_blur.Shutdown();
  {
    std::lock_guard ssr_lock(g_ssr_mutex);
    g_ssr_chain = false;
    g_water_ssr.Shutdown();
  }
  g_tree_end = 0;
  g_tree_dump.Shutdown();
  if (nvidia) g_dlss.Shutdown();
  g_foliage.Shutdown(dev);
  g_rr_guides.Shutdown();
  g_rr_guides_failed = false;
  g_guide_submissions.Reset();
  g_guides_frame = 0;
  g_guide_extent = 0;
  g_ao_upscale.Shutdown();
  g_ao_upscale_failed = false;
  g_stretch.Shutdown();
  g_stretch_failed = false;
  g_fg.Shutdown();  // after DLSS: Streamline's shutdown ends NGX
  g_device = nullptr;
}

// Material textures use anisotropic or wrapping samplers with a mip chain; post-processing, UI and shadow
// lookups use clamped or comparison samplers, which keep the game's bias.
bool OnCreateSampler(device* dev, sampler_desc& desc) {
  if (dev != g_device) return false;
  if (g_applied_mip_bias == 0.0f || desc.max_lod <= 0.0f) return false;
  const auto filter = static_cast<uint32_t>(desc.filter);
  if ((filter & 0x80) != 0) return false;  // comparison filter
  const bool anisotropic = desc.filter == filter_mode::anisotropic ||
                           desc.filter == filter_mode::min_mag_anisotropic_mip_point;
  const bool wraps = desc.address_u == texture_address_mode::wrap || desc.address_v == texture_address_mode::wrap;
  if (!anisotropic && !wraps) return false;
  desc.mip_lod_bias += g_applied_mip_bias;
  ++g_biased_samplers;
  return true;
}

void OnInitCommandList(command_list* cmd_list) {
  if (cmd_list->get_device() == g_device) cmd_list->create_private_data<CmdData>();
}

void OnDestroyCommandList(command_list* cmd_list) { cmd_list->destroy_private_data<CmdData>(); }

void OnResetCommandList(command_list* cmd_list) {
  auto* const data = cmd_list->get_private_data<CmdData>();
  if (data == nullptr) return;
  *data = CmdData();
  if (g_profiler.armed()) g_profiler.ListStart(reinterpret_cast<ID3D12GraphicsCommandList*>(cmd_list->get_native()));
}

void OnCloseCommandList(command_list* cmd_list) {
  if (!g_profiler.armed() || cmd_list->get_device() != g_device) return;
  auto* const data = cmd_list->get_private_data<CmdData>();
  g_profiler.ListEnd(reinterpret_cast<ID3D12GraphicsCommandList*>(cmd_list->get_native()), g_frame.load(),
                     data != nullptr ? data->prof_draws : 0);
}

void OnBindRenderTargets(command_list* cmd_list, uint32_t, const resource_view*, resource_view) {
  if (auto* data = cmd_list->get_private_data<CmdData>()) data->prof_dirty = true;
}

// GPU profiler: the label of a segment: its first shader and, for draws, its render targets and depth.
std::string ProfileLabel(command_list* cmd_list, const CmdData& data, int kind) {
  if (kind == 3) return "DispatchRays";
  if (kind == 4) return "AccelerationStructureBuild";
  std::string name = DrawName(data.current.handle);
  if (name.empty()) name = "?";
  if (kind == 2) return "CS " + name;
  auto* const state = cmd_list->get_private_data<state_tracking>();
  device* const dev = cmd_list->get_device();
  char targets[128] = "no targets";
  if (state != nullptr) {
    uint32_t w = 0, h = 0, f = 0, dw = 0, dh = 0;
    if (!state->render_targets.empty() && state->render_targets[0] != 0) {
      const resource r = dev->get_resource_from_view(state->render_targets[0]);
      if (r != 0) {
        const resource_desc d = dev->get_resource_desc(r);
        w = d.texture.width;
        h = d.texture.height;
        f = static_cast<uint32_t>(d.texture.format);
      }
    }
    if (state->depth_stencil != 0) {
      const resource r = dev->get_resource_from_view(state->depth_stencil);
      if (r != 0) {
        const resource_desc d = dev->get_resource_desc(r);
        dw = d.texture.width;
        dh = d.texture.height;
      }
    }
    std::snprintf(targets, sizeof(targets), "%zurt %ux%u f%u ds %ux%u", state->render_targets.size(), w, h, f, dw, dh);
  }
  return name + " | " + targets;
}

// GPU profiler: a timestamp where the game's work changes target or kind (and at every new compute shader and ray
// dispatch), then the work is counted into the current segment.
void ProfileWork(command_list* cmd_list, CmdData& data, int kind) {
  const uint64_t frame = g_frame.load();
  if (!g_profiler.capturing(frame)) return;
  auto* const native = reinterpret_cast<ID3D12GraphicsCommandList*>(cmd_list->get_native());
  bool fresh = data.prof_dirty || kind != data.prof_kind || kind == 3 || g_profiler.TakeForced(native);
  if (kind == 2 && data.current.handle != data.prof_pipeline) fresh = true;
  if (fresh) {
    g_profiler.Boundary(native, frame, ProfileLabel(cmd_list, data, kind), data.prof_draws);
    data.prof_dirty = false;
    data.prof_kind = kind;
    data.prof_pipeline = data.current.handle;
    data.prof_draws = 0;
  }
  ++data.prof_draws;
}

// GPU profiler: the add-on's own passes (from their markers) as segments of their own; the game's next draw starts
// another.
void ProfileMarker(ID3D12GraphicsCommandList* cmd, const wchar_t* text) {
  const std::wstring_view t(text);
  static const wchar_t* const kPasses[] = {L"ERDLSS stream resolve", L"ERDLSS npc frame end", L"ERDLSS tree frame end",
                                           L"ERDLSS object blur motion", L"ERDLSS camera motion copy",
                                           L"ERDLSS tree wind", L"ERDLSS npc patches", L"ERDLSS DLSS",
                                           L"ERDLSS stretch", L"ERDLSS water reflections", L"ERDLSS <end>"};
  if (std::none_of(std::begin(kPasses), std::end(kPasses), [&](const wchar_t* p) { return t == p; })) return;
  std::string label;
  for (const wchar_t c : t) label.push_back(static_cast<char>(c));  // the markers are ASCII
  if (t == L"ERDLSS <end>")
    g_profiler.ListEnd(cmd, g_frame.load(), 0);
  else
    g_profiler.Boundary(cmd, g_frame.load(), label, UINT32_MAX);
  g_profiler.Force(cmd);
}

// The material name from a vertex shader's debug path, or empty for shaders outside the material library.
std::string MaterialName(const shader_desc* vs) {
  if (vs == nullptr || vs->code == nullptr) return {};
  const std::string_view code(static_cast<const char*>(vs->code), vs->code_size);
  const size_t end = code.find(".vpo.pdb");
  if (end == std::string_view::npos || code.rfind("\\rasterize\\", end) == std::string_view::npos) return {};
  const size_t start = code.rfind('\\', end);
  return std::string(code.substr(start + 1, end - start - 1));
}

// G-buffer shaders of the materials the game sways in the wind (grass, bushes, SpeedTree trees, Erdtree leaves).
bool IsWindMaterial(const std::string& name) {
  if (name.find("_Gbuf@") == std::string::npos) return false;
  for (const char* key : {"Grass", "Vesitation", "SpeedTree", "WorldTree_Leaves", "[Sway]"})
    if (name.find(key) != std::string::npos) return true;
  return false;
}

// Skinned characters drawn in the forward pass, after the lighting: see-through ones such as ghosts, hair, fur fringes
// and glowing parts. Each material comes as an alpha-tested prepass that writes depth and the stencil class, and a
// shading pass that blends over it where the depth is equal.
bool IsForwardSkinMaterial(const std::string& name) { return name.find("_Fwd_Skin@") != std::string::npos; }

// Skinned shaders of the G-buffer (characters, and skinned map objects such as banners) and of the forward pass. The
// game draws velocity only for the player's; the others get theirs from the stream-output path with last frame's
// bones (skin_motion.hpp).
bool IsSkinMaterial(const std::string& name) {
  return name.find("_Gbuf_Skin@") != std::string::npos || name.find("_Skin_Gbuf@") != std::string::npos ||
         IsForwardSkinMaterial(name);
}

// A mesh part across frames: its index buffer view's address, first index and index count.
uint32_t PartKey(uint64_t index_va, uint32_t first_index, uint32_t index_count) {
  uint64_t h = index_va * 0x9E3779B97F4A7C15ull;
  h ^= ((static_cast<uint64_t>(first_index) << 32) | index_count) * 0xC2B2AE3D27D4EB4Full;
  h ^= h >> 31;
  return static_cast<uint32_t>(h ^ (h >> 32)) | 1;
}

// SpeedTree G-buffer shaders whose trees sway (billboards are flat far-away stand-ins without wind).
bool IsTreeMaterial(const std::string& name) {
  return name.rfind("SpeedTree_", 0) == 0 && name.find("_Gbuf@") != std::string::npos &&
         name.find("billboard") == std::string::npos;
}

// Whether a remembered pipeline gets stream-output copies once that path runs: all animated vegetation with the
// stream-output path for everything (wind mode 0), else SpeedTree; characters while NPC motion is on.
bool WantsStreamCopies(const std::string& name) {
  if (IsSkinMaterial(name)) return g_config.npc_motion;
  return g_config.wind_mode == 0 || IsTreeMaterial(name);
}

void SetWindError(const std::string& error) {
  ++g_wind_errors;
  if (g_wind_error.empty()) {
    g_wind_error = error;
    Log(reshade::log::level::warning, "Wind motion: " + error);
  }
}

D3D12_SHADER_VISIBILITY ToVisibility(shader_stage stage) {
  switch (stage) {
    case shader_stage::vertex: return D3D12_SHADER_VISIBILITY_VERTEX;
    case shader_stage::hull: return D3D12_SHADER_VISIBILITY_HULL;
    case shader_stage::domain: return D3D12_SHADER_VISIBILITY_DOMAIN;
    case shader_stage::geometry: return D3D12_SHADER_VISIBILITY_GEOMETRY;
    case shader_stage::pixel: return D3D12_SHADER_VISIBILITY_PIXEL;
    default: return D3D12_SHADER_VISIBILITY_ALL;
  }
}

// The game's root layout in D3D12 terms. Only descriptor tables are supported: the state tracking can restore them
// after the stream passes switch root signatures, but not root constants or root descriptors.
bool ToRootParams(const std::vector<erdlss::Descriptors::ParamInfo>& params,
                  std::vector<erdlss::WindMotion::RootParam>* out) {
  for (const erdlss::Descriptors::ParamInfo& param : params) {
    if ((param.type != pipeline_layout_param_type::descriptor_table &&
         param.type != pipeline_layout_param_type::descriptor_table_with_flags) ||
        param.ranges.empty())
      return false;
    erdlss::WindMotion::RootParam root;
    root.visibility = ToVisibility(param.ranges[0].visibility);
    for (const descriptor_range& r : param.ranges) {
      D3D12_DESCRIPTOR_RANGE_TYPE type;
      switch (r.type) {
        case descriptor_type::sampler: type = D3D12_DESCRIPTOR_RANGE_TYPE_SAMPLER; break;
        case descriptor_type::constant_buffer: type = D3D12_DESCRIPTOR_RANGE_TYPE_CBV; break;
        case descriptor_type::shader_resource_view:
        case descriptor_type::buffer_shader_resource_view:
        case descriptor_type::acceleration_structure: type = D3D12_DESCRIPTOR_RANGE_TYPE_SRV; break;
        case descriptor_type::unordered_access_view:
        case descriptor_type::buffer_unordered_access_view: type = D3D12_DESCRIPTOR_RANGE_TYPE_UAV; break;
        default: return false;
      }
      root.ranges.push_back({type, r.count, r.dx_register_index, r.dx_register_space, r.binding});
    }
    out->push_back(std::move(root));
  }
  return true;
}

// The game's pipeline in D3D12 terms (ReShade's enums are Vulkan-ordered). `input_layout` receives the elements the
// description points to.
D3D12_GRAPHICS_PIPELINE_STATE_DESC ToPipelineDesc(const WindSource& source,
                                                  std::vector<D3D12_INPUT_ELEMENT_DESC>* input_layout) {
  static const D3D12_BLEND kBlend[] = {
      D3D12_BLEND_ZERO,           D3D12_BLEND_ONE,           D3D12_BLEND_SRC_COLOR,      D3D12_BLEND_INV_SRC_COLOR,
      D3D12_BLEND_DEST_COLOR,     D3D12_BLEND_INV_DEST_COLOR, D3D12_BLEND_SRC_ALPHA,     D3D12_BLEND_INV_SRC_ALPHA,
      D3D12_BLEND_DEST_ALPHA,     D3D12_BLEND_INV_DEST_ALPHA, D3D12_BLEND_BLEND_FACTOR,  D3D12_BLEND_INV_BLEND_FACTOR,
      D3D12_BLEND_BLEND_FACTOR,   D3D12_BLEND_INV_BLEND_FACTOR, D3D12_BLEND_SRC_ALPHA_SAT, D3D12_BLEND_SRC1_COLOR,
      D3D12_BLEND_INV_SRC1_COLOR, D3D12_BLEND_SRC1_ALPHA,    D3D12_BLEND_INV_SRC1_ALPHA,
  };
  static const D3D12_LOGIC_OP kLogic[] = {
      D3D12_LOGIC_OP_CLEAR,  D3D12_LOGIC_OP_AND,   D3D12_LOGIC_OP_AND_REVERSE,   D3D12_LOGIC_OP_COPY,
      D3D12_LOGIC_OP_AND_INVERTED, D3D12_LOGIC_OP_NOOP, D3D12_LOGIC_OP_XOR,     D3D12_LOGIC_OP_OR,
      D3D12_LOGIC_OP_NOR,    D3D12_LOGIC_OP_EQUIV, D3D12_LOGIC_OP_INVERT,        D3D12_LOGIC_OP_OR_REVERSE,
      D3D12_LOGIC_OP_COPY_INVERTED, D3D12_LOGIC_OP_OR_INVERTED, D3D12_LOGIC_OP_NAND, D3D12_LOGIC_OP_SET,
  };
  auto blend = [](blend_factor f) { return kBlend[std::min<uint32_t>(static_cast<uint32_t>(f), 18)]; };
  auto op = [](auto value) { return static_cast<uint32_t>(value) + 1; };  // blend, compare and stencil ops

  input_layout->resize(source.elements.size());
  for (size_t i = 0; i < source.elements.size(); ++i) {
    const input_element& e = source.elements[i];
    (*input_layout)[i] = {source.semantics[i].c_str(), e.semantic_index, static_cast<DXGI_FORMAT>(e.format),
                          e.buffer_binding, e.offset,
                          e.instance_step_rate != 0 ? D3D12_INPUT_CLASSIFICATION_PER_INSTANCE_DATA
                                                    : D3D12_INPUT_CLASSIFICATION_PER_VERTEX_DATA,
                          e.instance_step_rate};
  }
  D3D12_GRAPHICS_PIPELINE_STATE_DESC d = {};
  d.VS = {source.vs.data(), source.vs.size()};
  if (!source.ps.empty() && !source.other_stages && source.topology == primitive_topology::triangle_list)
    d.PS = {source.ps.data(), source.ps.size()};
  const blend_desc& b = source.blend;
  d.BlendState.AlphaToCoverageEnable = b.alpha_to_coverage_enable;
  d.BlendState.IndependentBlendEnable = TRUE;
  for (int i = 0; i < 8; ++i) {
    D3D12_RENDER_TARGET_BLEND_DESC& rt = d.BlendState.RenderTarget[i];
    rt.BlendEnable = b.blend_enable[i];
    rt.LogicOpEnable = b.logic_op_enable[i];
    rt.SrcBlend = blend(b.source_color_blend_factor[i]);
    rt.DestBlend = blend(b.dest_color_blend_factor[i]);
    rt.BlendOp = static_cast<D3D12_BLEND_OP>(op(b.color_blend_op[i]));
    rt.SrcBlendAlpha = blend(b.source_alpha_blend_factor[i]);
    rt.DestBlendAlpha = blend(b.dest_alpha_blend_factor[i]);
    rt.BlendOpAlpha = static_cast<D3D12_BLEND_OP>(op(b.alpha_blend_op[i]));
    rt.LogicOp = kLogic[std::min<uint32_t>(static_cast<uint32_t>(b.logic_op[i]), 15)];
    rt.RenderTargetWriteMask = b.render_target_write_mask[i];
  }
  d.SampleMask = source.sample_mask;
  const rasterizer_desc& r = source.rasterizer;
  d.RasterizerState.FillMode = r.fill_mode == fill_mode::wireframe ? D3D12_FILL_MODE_WIREFRAME : D3D12_FILL_MODE_SOLID;
  d.RasterizerState.CullMode = r.cull_mode == cull_mode::front  ? D3D12_CULL_MODE_FRONT
                               : r.cull_mode == cull_mode::back ? D3D12_CULL_MODE_BACK
                                                                : D3D12_CULL_MODE_NONE;
  d.RasterizerState.FrontCounterClockwise = r.front_counter_clockwise;
  d.RasterizerState.DepthBias = static_cast<INT>(r.depth_bias);
  d.RasterizerState.DepthBiasClamp = r.depth_bias_clamp;
  d.RasterizerState.SlopeScaledDepthBias = r.slope_scaled_depth_bias;
  d.RasterizerState.DepthClipEnable = r.depth_clip_enable;
  d.RasterizerState.MultisampleEnable = r.multisample_enable;
  d.RasterizerState.AntialiasedLineEnable = r.antialiased_line_enable;
  d.RasterizerState.ConservativeRaster = r.conservative_rasterization != 0 ? D3D12_CONSERVATIVE_RASTERIZATION_MODE_ON
                                                                           : D3D12_CONSERVATIVE_RASTERIZATION_MODE_OFF;
  const depth_stencil_desc& ds = source.depth_stencil;
  d.DepthStencilState.DepthEnable = ds.depth_enable;
  d.DepthStencilState.DepthWriteMask = ds.depth_write_mask ? D3D12_DEPTH_WRITE_MASK_ALL : D3D12_DEPTH_WRITE_MASK_ZERO;
  d.DepthStencilState.DepthFunc = static_cast<D3D12_COMPARISON_FUNC>(op(ds.depth_func));
  d.DepthStencilState.StencilEnable = ds.stencil_enable;
  d.DepthStencilState.StencilReadMask = ds.front_stencil_read_mask;
  d.DepthStencilState.StencilWriteMask = ds.front_stencil_write_mask;
  d.DepthStencilState.FrontFace = {static_cast<D3D12_STENCIL_OP>(op(ds.front_stencil_fail_op)),
                                   static_cast<D3D12_STENCIL_OP>(op(ds.front_stencil_depth_fail_op)),
                                   static_cast<D3D12_STENCIL_OP>(op(ds.front_stencil_pass_op)),
                                   static_cast<D3D12_COMPARISON_FUNC>(op(ds.front_stencil_func))};
  d.DepthStencilState.BackFace = {static_cast<D3D12_STENCIL_OP>(op(ds.back_stencil_fail_op)),
                                  static_cast<D3D12_STENCIL_OP>(op(ds.back_stencil_depth_fail_op)),
                                  static_cast<D3D12_STENCIL_OP>(op(ds.back_stencil_pass_op)),
                                  static_cast<D3D12_COMPARISON_FUNC>(op(ds.back_stencil_func))};
  d.InputLayout = {input_layout->data(), static_cast<UINT>(input_layout->size())};
  d.IBStripCutValue = D3D12_INDEX_BUFFER_STRIP_CUT_VALUE_DISABLED;
  d.PrimitiveTopologyType = source.topology == primitive_topology::point_list ? D3D12_PRIMITIVE_TOPOLOGY_TYPE_POINT
                            : source.topology == primitive_topology::line_list ||
                                    source.topology == primitive_topology::line_strip
                                ? D3D12_PRIMITIVE_TOPOLOGY_TYPE_LINE
                                : D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE;
  d.NumRenderTargets = static_cast<UINT>(std::min<size_t>(source.render_targets.size(), 8));
  for (UINT i = 0; i < d.NumRenderTargets; ++i) d.RTVFormats[i] = static_cast<DXGI_FORMAT>(source.render_targets[i]);
  d.DSVFormat = static_cast<DXGI_FORMAT>(source.depth_format);
  d.SampleDesc.Count = std::max<uint32_t>(1, source.sample_count);
  return d;
}

// The ported shader variant for a material's pipeline, if it gets one. Every grass-family G-buffer draw that writes
// depth gets the velocity pass: the depth prepasses of Grass2 and Vesitation and the standalone draws (Vesitation's
// usual draw, LOD1). Their shading draws after a prepass test depth for equality without writing it and are skipped
// (the batch was handled at its prepass). The alpha tests of all of these are ported.
bool PortVariant(const WindSource& source, erdlss::WindPort::Variant* variant) {
  if (!source.depth_stencil.depth_enable || !source.depth_stencil.depth_write_mask) return false;
  if (source.name.rfind("M[AMSN_V]_Grass2_Gbuf@", 0) == 0) {
    *variant = erdlss::WindPort::Variant::kGrass2;
    return true;
  }
  if (source.name.rfind("M[AMSN_V]_Vesitation_Gbuf@", 0) == 0) {
    *variant = erdlss::WindPort::Variant::kVesitation;
    return true;
  }
  if (source.name.rfind("M[AMSN_V]_Grass2_LOD1_Gbuf@", 0) == 0) {
    *variant = erdlss::WindPort::Variant::kGrass2Lod1;
    return true;
  }
  return false;
}

// True for the depth prepass of a Grass2 or Vesitation batch (pixel shader M[AMSN_V]_*_GBufDpt): the pipelines whose
// pixel shader the prepass replacement swaps.
bool IsPrepass(const WindSource& source, erdlss::WindPort::Variant variant) {
  if (variant == erdlss::WindPort::Variant::kGrass2Lod1 || source.ps.empty()) return false;
  const std::string_view code(reinterpret_cast<const char*>(source.ps.data()), source.ps.size());
  return code.find("_GBufDpt") != std::string_view::npos;
}

// Builds the ported velocity pipeline of a remembered pipeline, and for a depth prepass its replacement. Called with
// g_wind_mutex held.
void AddPortPipeline(uint64_t pipeline, WindSource& source) {
  erdlss::WindPort::Variant variant;
  if (!PortVariant(source, &variant)) return;
  std::vector<D3D12_INPUT_ELEMENT_DESC> input_layout;
  const D3D12_GRAPHICS_PIPELINE_STATE_DESC desc = ToPipelineDesc(source, &input_layout);
  if (!g_wind_port.AddPipeline(pipeline, source.name, variant,
                               reinterpret_cast<ID3D12RootSignature*>(source.layout.handle), desc))
    SetWindError(g_wind_port.status());
  if (!IsPrepass(source, variant)) return;
  auto* const descriptors = g_device != nullptr ? g_device.load()->get_private_data<erdlss::Descriptors>() : nullptr;
  std::vector<erdlss::RootParam> layout;
  if (descriptors == nullptr || !ToRootParams(descriptors->Params(source.layout), &layout)) {
    SetWindError("unsupported root layout for the prepass of " + source.name);
    return;
  }
  if (!g_wind_port.AddReplacement(pipeline, source.name, variant, source.layout.handle, layout, desc))
    SetWindError(g_wind_port.status());
}

// A pipeline of the forward pass that writes no depth: a shading pass over its prepass, or an effect mesh drawn
// see-through without one (S[AMSN]_di_*). Neither gets stream copies: the prepass already streams the shading pass's
// triangles, and an effect's motion would move the background seen through it with the character.
bool ForwardWithoutDepth(const WindSource& source) {
  return IsForwardSkinMaterial(source.name) &&
         !(source.depth_stencil.depth_enable && source.depth_stencil.depth_write_mask);
}

// Builds the stream-output copies of a remembered pipeline. Called with g_wind_mutex held.
void AddWindPipeline(uint64_t pipeline, WindSource& source) {
  // The vertex-only copies drop hull, domain and geometry stages and assume triangle lists, which the game's draw
  // must match; characters drawn otherwise keep the game's draw (vegetation never is).
  if (IsSkinMaterial(source.name) &&
      (source.other_stages || source.topology != primitive_topology::triangle_list))
    return;
  if (ForwardWithoutDepth(source)) return;
  auto* const descriptors = g_device != nullptr ? g_device.load()->get_private_data<erdlss::Descriptors>() : nullptr;
  std::vector<erdlss::WindMotion::RootParam> layout;
  if (descriptors == nullptr || !ToRootParams(descriptors->Params(source.layout), &layout)) {
    SetWindError("unsupported root layout for " + source.name);
    return;
  }
  std::vector<D3D12_INPUT_ELEMENT_DESC> input_layout;
  D3D12_GRAPHICS_PIPELINE_STATE_DESC desc = ToPipelineDesc(source, &input_layout);
  // A forward prepass is the visible surface where its depth is the scene's, as in the G-buffer, and keeps the game's
  // draw: vertex-only copies.
  if (IsForwardSkinMaterial(source.name)) desc.PS = {};
  if (!g_wind.AddPipeline(pipeline, source.name, source.layout.handle, layout, desc, IsSkinMaterial(source.name)))
    SetWindError(g_wind.status());
}

void RememberWindPipeline(device* dev, pipeline_layout layout, uint32_t count, const pipeline_subobject* subobjects,
                          pipeline p, const shader_desc* vs, const std::string& name) {
  auto* const descriptors = dev->get_private_data<erdlss::Descriptors>();
  if (descriptors == nullptr || !descriptors->HasMaterialVertexTables(layout)) {
    std::lock_guard lock(g_wind_mutex);
    SetWindError("unexpected root layout for " + name);
    return;
  }
  WindSource source;
  source.name = name;
  source.layout = layout;
  source.vs.assign(static_cast<const uint8_t*>(vs->code), static_cast<const uint8_t*>(vs->code) + vs->code_size);
  for (uint32_t i = 0; i < count; ++i) {
    const pipeline_subobject& sub = subobjects[i];
    if (sub.count == 0 || sub.data == nullptr) continue;
    switch (sub.type) {
      case pipeline_subobject_type::pixel_shader: {
        const auto* ps = static_cast<const shader_desc*>(sub.data);
        const auto* code = static_cast<const uint8_t*>(ps->code);
        if (code != nullptr) source.ps.assign(code, code + ps->code_size);
        break;
      }
      case pipeline_subobject_type::hull_shader:
      case pipeline_subobject_type::domain_shader:
      case pipeline_subobject_type::geometry_shader:
        if (static_cast<const shader_desc*>(sub.data)->code != nullptr) source.other_stages = true;
        break;
      case pipeline_subobject_type::input_layout: {
        const auto* elements = static_cast<const input_element*>(sub.data);
        for (uint32_t k = 0; k < sub.count; ++k) {
          source.semantics.emplace_back(elements[k].semantic != nullptr ? elements[k].semantic : "");
          source.elements.push_back(elements[k]);
        }
        break;
      }
      case pipeline_subobject_type::blend_state: source.blend = *static_cast<const blend_desc*>(sub.data); break;
      case pipeline_subobject_type::rasterizer_state:
        source.rasterizer = *static_cast<const rasterizer_desc*>(sub.data);
        break;
      case pipeline_subobject_type::depth_stencil_state:
        source.depth_stencil = *static_cast<const depth_stencil_desc*>(sub.data);
        break;
      case pipeline_subobject_type::primitive_topology:
        source.topology = *static_cast<const primitive_topology*>(sub.data);
        break;
      case pipeline_subobject_type::render_target_formats: {
        const auto* formats = static_cast<const format*>(sub.data);
        source.render_targets.assign(formats, formats + sub.count);
        break;
      }
      case pipeline_subobject_type::depth_stencil_format:
        source.depth_format = *static_cast<const format*>(sub.data);
        break;
      case pipeline_subobject_type::sample_mask: source.sample_mask = *static_cast<const uint32_t*>(sub.data); break;
      case pipeline_subobject_type::sample_count: source.sample_count = *static_cast<const uint32_t*>(sub.data); break;
      default: break;
    }
  }
  std::lock_guard lock(g_wind_mutex);
  // One log line per material: how its G-buffer pass tests depth (a depth prepass shows as no depth writes); for the
  // forward pass's, one for the prepass and one for the shading pass.
  static std::vector<std::string> logged;
  const std::string material = name.substr(0, name.find('@'));
  const std::string log_key = material + (ForwardWithoutDepth(source) ? " without depth writes" : "");
  if (std::find(logged.begin(), logged.end(), log_key) == logged.end()) {
    logged.push_back(log_key);
    char text[256];
    std::snprintf(text, sizeof(text),
                  "%s material %s: depth test %d, write %d, func %u, stencil %d, cull %u, PS %zu B, topology %u%s",
                  IsSkinMaterial(name) ? "Skinned" : "Wind", material.c_str(), source.depth_stencil.depth_enable, source.depth_stencil.depth_write_mask,
                  static_cast<uint32_t>(source.depth_stencil.depth_func), source.depth_stencil.stencil_enable,
                  static_cast<uint32_t>(source.rasterizer.cull_mode), source.ps.size(),
                  static_cast<uint32_t>(source.topology), source.other_stages ? ", other stages" : "");
    Log(reshade::log::level::info, text);
  }
  const depth_stencil_desc& ds = source.depth_stencil;
  if (IsSkinMaterial(name) && ds.stencil_enable && (ds.front_stencil_write_mask & 0xC0) == 0xC0 &&
      ds.front_stencil_pass_op == stencil_op::replace) {
    std::unique_lock writers_lock(g_stencil_writers_mutex);
    g_stencil_writers[p.handle] = material;
  }
  WindSource& stored = g_wind_sources[p.handle];
  stored = std::move(source);
  if (g_wind_ready.load() && WantsStreamCopies(stored.name)) AddWindPipeline(p.handle, stored);
  if (g_port_ready.load()) AddPortPipeline(p.handle, stored);
}

void OnInitPipeline(device* dev, pipeline_layout layout, uint32_t count, const pipeline_subobject* subobjects,
                    pipeline p) {
  if (dev != g_device) return;
  bool material = false;
  for (uint32_t i = 0; i < count; ++i) {
    if (subobjects[i].type == pipeline_subobject_type::shader_groups && subobjects[i].count != 0) {
      erdlss::rt_pipeline::Initialize(reinterpret_cast<ID3D12StateObject*>(p.handle));
      return;
    }
    if (subobjects[i].type != pipeline_subobject_type::vertex_shader) continue;
    const auto* vs = static_cast<const shader_desc*>(subobjects[i].data);
    std::string name = MaterialName(vs);
    if (name.empty()) break;
    material = true;
    if (IsWindMaterial(name) || IsSkinMaterial(name)) RememberWindPipeline(dev, layout, count, subobjects, p, vs, name);
    std::unique_lock lock(g_material_mutex);
    g_material_vs[p.handle] = {std::move(name), layout, Contains(vs, "FC_GlobalTime"), Contains(vs, "g_forceParam")};
    break;
  }
  PipelineShaders shaders;
  bool color = false;
  for (uint32_t i = 0; i < count; ++i) {
    color |= subobjects[i].type == pipeline_subobject_type::render_target_formats && subobjects[i].count != 0;
    const bool vertex = subobjects[i].type == pipeline_subobject_type::vertex_shader;
    const bool compute = subobjects[i].type == pipeline_subobject_type::compute_shader;
    if (subobjects[i].type != pipeline_subobject_type::pixel_shader && !vertex && !compute) continue;
    const auto* shader = static_cast<const shader_desc*>(subobjects[i].data);
    if (shader == nullptr || shader->code == nullptr) continue;
    (vertex ? shaders.vertex : compute ? shaders.compute : shaders.pixel) =
        erdlss::DeclaredRegisters(shader->code, shader->code_size);
    if (material || vertex) continue;
    // The name comes from the shader's debug path (...\<name>.ppo.pdb, .cpo.pdb), for the corrections after the TAA and
    // the pass log.
    const std::string_view code(static_cast<const char*>(shader->code), shader->code_size);
    const size_t end = code.find(compute ? ".cpo.pdb" : ".ppo.pdb");
    const size_t start = end == std::string_view::npos ? end : code.find_last_of("\\/", end);
    if (start != std::string_view::npos) shaders.name = std::string(code.substr(start + 1, end - start - 1));
  }
  const bool sdr = shaders.name.find("SDR2SDR") != std::string::npos;
  // Shadow maps have no color targets, and a pattern of their own.
  const bool fades = color && (shaders.pixel.textures >> erdlss::FadePattern::kRegister & 1) != 0;
  {
    std::unique_lock lock(g_name_mutex);
    g_pipeline_shaders[p.handle] = std::move(shaders);
  }
  const Pass pass = Classify(count, subobjects);
  if (pass == Pass::kOther && !fades) return;
  std::unique_lock lock(g_pipeline_mutex);
  g_pipelines[p.handle] = {pass, fades};
  // GXSimple_BlendUI_F in HDR, GXSimple_BlendUI_SDR2SDR_F and GXSimple_BlendUI_Upsample_SDR2SDR_F in SDR.
  if (pass == Pass::kBlendUi && !sdr) g_hdr_composites.insert(p.handle);
}

// While a problem report is kept: the time the driver takes for each pipeline (between these two events, on one thread), and
// what OnInitPipeline adds with the add-on's own copies.
thread_local double t_pipeline_start = 0;

bool OnCreatePipeline(device*, pipeline_layout, uint32_t, const pipeline_subobject*) {
  t_pipeline_start = QpcSeconds();
  return false;
}

void OnInitPipelineTimed(device* dev, pipeline_layout layout, uint32_t count, const pipeline_subobject* subobjects,
                         pipeline p) {
  const double made = QpcSeconds(), start = std::exchange(t_pipeline_start, 0.0);
  OnInitPipeline(dev, layout, count, subobjects, p);
  if (dev != g_device || !g_light_watch.active()) return;
  std::string name = DrawName(p.handle);
  if (name.empty()) name = "unnamed";
  const double end = QpcSeconds();
  g_light_watch.Pipeline(name, end, start > 0 ? static_cast<float>(1000 * (made - start)) : -1.0f,
                         static_cast<float>(1000 * (end - made)));
}

void OnDestroyPipeline(device* dev, pipeline p) {
  if (dev != g_device) return;
  {
    std::unique_lock lock(g_material_mutex);
    g_material_vs.erase(p.handle);
  }
  {
    std::unique_lock lock(g_name_mutex);
    g_pipeline_shaders.erase(p.handle);
  }
  {
    std::lock_guard lock(g_wind_mutex);
    if (g_wind_sources.erase(p.handle) != 0) {
      g_wind.RemovePipeline(p.handle);
      g_wind_port.RemovePipeline(p.handle);
    }
  }
  {
    std::unique_lock lock(g_stencil_writers_mutex);
    g_stencil_writers.erase(p.handle);
  }
  std::unique_lock lock(g_pipeline_mutex);
  g_pipelines.erase(p.handle);
  g_hdr_composites.erase(p.handle);
}

void OnBindIndexBuffer(command_list* cmd_list, resource buffer, uint64_t offset, uint32_t) {
  auto* const data = cmd_list->get_private_data<CmdData>();
  if (data == nullptr) return;
  data->index_va =
      buffer != 0 ? reinterpret_cast<ID3D12Resource*>(buffer.handle)->GetGPUVirtualAddress() + offset : 0;
}

void OnBindPipeline(command_list* cmd_list, pipeline_stage stages, pipeline p) {
  auto* const data = cmd_list->get_private_data<CmdData>();
  if (data == nullptr) return;
  data->current = p;
  if (stages == pipeline_stage::all_ray_tracing) {
    data->rays.Bind(reinterpret_cast<ID3D12StateObject*>(p.handle));
    data->pass = Pass::kOther;
    data->fades = false;
    return;
  }
  data->rays.valid = false;
  std::shared_lock lock(g_pipeline_mutex);
  const auto it = g_pipelines.find(p.handle);
  const PipelineUse use = it == g_pipelines.end() ? PipelineUse{} : it->second;
  data->pass = use.pass;
  data->fades = use.fades;
  data->fade_list |= use.fades;
  if (data->pass == Pass::kBlendUi) {
    data->has_ui = true;
    g_output_hdr = g_hdr_composites.contains(p.handle);
  }
}

// Logs the scene's render size whenever it changes (dynamic resolution experiments).
void LogSceneResolution(command_list* cmd_list, const SceneParams& scene) {
  static float last_percentage = -1;
  static float last_width = -1, last_height = -1;
  auto* const state = cmd_list->get_private_data<state_tracking>();
  const float vp_w = state != nullptr && !state->viewports.empty() ? state->viewports[0].width : 0;
  const float vp_h = state != nullptr && !state->viewports.empty() ? state->viewports[0].height : 0;
  if (scene.screen_percentage == last_percentage && vp_w == last_width && vp_h == last_height) return;
  last_percentage = scene.screen_percentage;
  last_width = vp_w;
  last_height = vp_h;
  char text[160];
  std::snprintf(text, sizeof(text), "Scene: screen percentage %.3f, geometry viewport %.0fx%.0f, screen size %.0fx%.0f",
                scene.screen_percentage, vp_w, vp_h, scene.width, scene.height);
  Log(reshade::log::level::info, text);
}

// cbPerFrame (vertex shader b9): FC_GlobalTime at byte 432, FC_GlobalDt at byte 440.
bool ReadFrameTime(command_list* cmd_list, float* time, float* dt) {
  device* const dev = cmd_list->get_device();
  auto* const state = cmd_list->get_private_data<state_tracking>();
  auto* const descriptors = dev->get_private_data<erdlss::Descriptors>();
  if (state == nullptr || descriptors == nullptr) return false;
  const auto it = state->descriptor_tables.find(shader_stage::all_graphics);
  if (it == state->descriptor_tables.end()) return false;
  descriptor_heap heap = {0};
  uint32_t offset = 0;
  if (!descriptors->Find(dev, it->second.first, it->second.second, shader_stage::vertex, RegisterKind::kConstantBuffer,
                         9, 0, &heap, &offset))
    return false;
  const buffer_range range = descriptors->Buffer(heap, offset);
  if (range.buffer == 0 || range.size < 448) return false;
  void* mapped = nullptr;
  if (!dev->map_buffer_region(range.buffer, range.offset + 432, 12, map_access::read_only, &mapped)) return false;
  const float* const f = static_cast<const float*>(mapped);
  *time = f[0];
  *dt = f[2];
  dev->unmap_buffer_region(range.buffer);
  return true;
}

void CountMaterialDraw(command_list* cmd_list, const CmdData& data, uint32_t index_count, uint32_t instance_count) {
  MaterialVs vs;
  {
    std::shared_lock lock(g_material_mutex);
    const auto it = g_material_vs.find(data.current.handle);
    if (it == g_material_vs.end()) return;
    vs = it->second;
  }
  auto* const state = cmd_list->get_private_data<state_tracking>();
  const size_t targets = state != nullptr ? state->render_targets.size() : 0;
  const bool gbuffer = targets == 5;
  const char* const pass = gbuffer ? "gbuf " : targets == 0 ? "depth" : "other";
  const uint64_t frame = g_frame.load();
  bool want_time;
  {
    std::lock_guard lock(g_stats_mutex);
    if (g_stats_remaining.load() <= 0) return;
    MaterialStat& stat = g_stats[std::string(pass) + " " + vs.name];
    ++stat.draws;
    stat.vertices += static_cast<uint64_t>(index_count) * instance_count;
    stat.reads_time = vs.reads_time;
    stat.reads_forces = vs.reads_forces;
    stat.layout = vs.layout;
    want_time = gbuffer && vs.reads_time && (g_time_samples.empty() || g_time_samples.back().frame != frame);
  }
  float time = 0, dt = 0;
  if (!want_time || !ReadFrameTime(cmd_list, &time, &dt)) return;
  std::lock_guard lock(g_stats_mutex);
  if (g_time_samples.empty() || g_time_samples.back().frame != frame) g_time_samples.push_back({frame, time, dt});
}

// Writes shots/vegstats.txt: per pass and material shader the draws and vertices per frame, the root parameters of
// the wind-animated G-buffer shaders, and FC_GlobalTime/FC_GlobalDt per frame.
std::string WriteMaterialStats(int frames) {
  std::lock_guard lock(g_stats_mutex);
  const fs::path dir = g_addon_dir / L"shots";
  std::error_code ec;
  fs::create_directories(dir, ec);
  std::ofstream out(dir / L"vegstats.txt");
  out << "frames " << frames << "\n\npass  draws/frame  vertices/frame  time forces  shader\n";
  std::vector<std::pair<uint64_t, std::string>> order;
  for (const auto& [key, stat] : g_stats) order.push_back({stat.vertices, key});
  std::sort(order.rbegin(), order.rend());
  char line[256];
  for (const auto& [vertices, key] : order) {
    const MaterialStat& stat = g_stats[key];
    std::snprintf(line, sizeof(line), "%s %9.1f %14.0f  %-4s %-6s %s\n", key.substr(0, 5).c_str(),
                  static_cast<double>(stat.draws) / frames, static_cast<double>(stat.vertices) / frames,
                  stat.reads_time ? "yes" : "-", stat.reads_forces ? "yes" : "-", key.substr(6).c_str());
    out << line;
  }
  auto* const descriptors = g_device != nullptr ? g_device.load()->get_private_data<erdlss::Descriptors>() : nullptr;
  std::vector<uint64_t> described;
  for (const auto& [key, stat] : g_stats) {
    if (key.rfind("gbuf", 0) != 0 || !stat.reads_time || descriptors == nullptr) continue;
    if (std::find(described.begin(), described.end(), stat.layout.handle) != described.end()) continue;
    described.push_back(stat.layout.handle);
    out << "\nroot parameters of " << key.substr(6) << ":\n" << descriptors->Describe(stat.layout);
  }
  out << "\nframe  FC_GlobalTime  FC_GlobalDt  time step\n";
  for (size_t i = 0; i < g_time_samples.size(); ++i) {
    const TimeSample& t = g_time_samples[i];
    std::snprintf(line, sizeof(line), "%llu %12.5f %10.6f %10.6f\n", static_cast<unsigned long long>(t.frame), t.time,
                  t.dt, i == 0 ? 0.0 : static_cast<double>(t.time - g_time_samples[i - 1].time));
    out << line;
  }
  g_stats.clear();
  g_time_samples.clear();
  return "wrote shots/vegstats.txt (" + std::to_string(order.size()) + " shader/pass entries)";
}

// Streams the previous and current positions of an animated vegetation draw in the main camera's G-buffer pass.
// Puts back the compute root signature and descriptor tables the game had bound, after an add-on compute pass.
void RestoreCompute(command_list* cmd_list) {
  auto* const state = cmd_list->get_private_data<state_tracking>();
  auto* const native = reinterpret_cast<ID3D12GraphicsCommandList*>(cmd_list->get_native());
  if (state == nullptr) return;
  for (const auto& [stages, entry] : state->descriptor_tables) {
    if ((stages & shader_stage::all_compute) == 0 || entry.first == 0) continue;
    native->SetComputeRootSignature(reinterpret_cast<ID3D12RootSignature*>(entry.first.handle));
    for (uint32_t i = 0; i < entry.second.size(); ++i)
      if (entry.second[i] != 0) cmd_list->bind_descriptor_tables(stages, entry.first, i, 1, &entry.second[i]);
  }
}

// GPU addresses and sizes (bytes) of the views bound to four registers at the current draw (constant buffers and
// buffer SRVs; constant buffers at most 64 KB).
struct InputSource {
  shader_stage stage;
  RegisterKind kind;
  uint32_t reg;
};
bool FindInputs(device* dev, pipeline_layout layout, const std::vector<descriptor_table>& tables,
                const InputSource (&sources)[4], D3D12_GPU_VIRTUAL_ADDRESS (&va)[4], uint64_t (&sizes)[4]) {
  auto* const descriptors = dev->get_private_data<erdlss::Descriptors>();
  if (descriptors == nullptr) return false;
  for (int i = 0; i < 4; ++i) {
    descriptor_heap heap = {0};
    uint32_t offset = 0;
    if (!descriptors->Find(dev, layout, tables, sources[i].stage, sources[i].kind, sources[i].reg, 0, &heap, &offset))
      return false;
    if (sources[i].kind == RegisterKind::kConstantBuffer) {
      const buffer_range range = descriptors->Buffer(heap, offset);
      if (range.buffer == 0) return false;
      va[i] = reinterpret_cast<ID3D12Resource*>(range.buffer.handle)->GetGPUVirtualAddress() + range.offset;
      sizes[i] = std::min<uint64_t>(range.size, 65536);
    } else {
      const resource_view view = descriptors->View(heap, offset);
      const resource buffer = view != 0 ? dev->get_resource_from_view(view) : resource{0};
      // A texture left in the slot has no GPU address to read through a root view.
      if (buffer == 0 || dev->get_resource_desc(buffer).type != resource_type::buffer) return false;
      const resource_view_desc desc = dev->get_resource_view_desc(view);
      const uint64_t total = dev->get_resource_desc(buffer).buffer.size;
      if (desc.buffer.offset >= total) return false;
      va[i] = reinterpret_cast<ID3D12Resource*>(buffer.handle)->GetGPUVirtualAddress() + desc.buffer.offset;
      sizes[i] = std::min(desc.buffer.size, total - desc.buffer.offset);
    }
  }
  return true;
}

// GPU addresses of a SpeedTree draw's wind inputs: cbSpeedTreeWind (vertex b13), cbInstanceData (pixel b4),
// cbInstanceIdxParam (vertex b10) and g_InstanceIndexBuffer (vertex t25), with the sizes of their views.
struct TreeInputs {
  D3D12_GPU_VIRTUAL_ADDRESS wind = 0, instances = 0, idx_param = 0, index_buffer = 0;
  uint32_t wind_size = 0, instances_size = 0;
  uint64_t index_size = 0;
};
bool FindTreeInputs(device* dev, pipeline_layout layout, const std::vector<descriptor_table>& tables,
                    TreeInputs* out) {
  static const InputSource kSources[4] = {{shader_stage::vertex, RegisterKind::kConstantBuffer, 13},
                                          {shader_stage::pixel, RegisterKind::kConstantBuffer, 4},
                                          {shader_stage::vertex, RegisterKind::kConstantBuffer, 10},
                                          {shader_stage::vertex, RegisterKind::kShaderResource, 25}};
  D3D12_GPU_VIRTUAL_ADDRESS va[4] = {};
  uint64_t sizes[4] = {};
  if (!FindInputs(dev, layout, tables, kSources, va, sizes)) return false;
  out->wind_size = static_cast<uint32_t>(sizes[0]);
  out->instances_size = static_cast<uint32_t>(sizes[1]);
  out->index_size = sizes[3];
  out->wind = va[0];
  out->instances = va[1];
  out->idx_param = va[2];
  out->index_buffer = va[3];
  return true;
}

// GPU addresses of a skinned draw's bone inputs: cbObjMatrix (vertex b5, and its size), cbInstanceData (vertex b4),
// cbInstanceIdxParam (vertex b10) and g_InstanceIndexBuffer (vertex t25).
struct SkinInputs {
  D3D12_GPU_VIRTUAL_ADDRESS bones = 0, instances = 0, idx_param = 0, index_buffer = 0;
  uint32_t bones_size = 0, instances_size = 0;
  uint64_t index_size = 0;
};
bool FindSkinInputs(device* dev, pipeline_layout layout, const std::vector<descriptor_table>& tables,
                    SkinInputs* out) {
  static const InputSource kSources[4] = {{shader_stage::vertex, RegisterKind::kConstantBuffer, 5},
                                          {shader_stage::vertex, RegisterKind::kConstantBuffer, 4},
                                          {shader_stage::vertex, RegisterKind::kConstantBuffer, 10},
                                          {shader_stage::vertex, RegisterKind::kShaderResource, 25}};
  D3D12_GPU_VIRTUAL_ADDRESS va[4] = {};
  uint64_t sizes[4] = {};
  if (!FindInputs(dev, layout, tables, kSources, va, sizes)) return false;
  out->bones_size = static_cast<uint32_t>(sizes[0]);
  out->instances_size = static_cast<uint32_t>(sizes[1]);
  out->index_size = sizes[3];
  out->bones = va[0];
  out->instances = va[1];
  out->idx_param = va[2];
  out->index_buffer = va[3];
  return true;
}

// The vertex stage's cbSpeedTreeWind (b13) of the current draw, if it has one.
D3D12_GPU_VIRTUAL_ADDRESS FindWind(device* dev, pipeline_layout layout, const std::vector<descriptor_table>& tables) {
  auto* const descriptors = dev->get_private_data<erdlss::Descriptors>();
  descriptor_heap heap = {0};
  uint32_t offset = 0;
  buffer_range range = {};
  if (descriptors == nullptr ||
      !descriptors->Find(dev, layout, tables, shader_stage::vertex, RegisterKind::kConstantBuffer, 13, 0, &heap,
                         &offset) ||
      (range = descriptors->Buffer(heap, offset)).buffer == 0)
    return 0;
  return reinterpret_cast<ID3D12Resource*>(range.buffer.handle)->GetGPUVirtualAddress() + range.offset;
}

// What both stream-output paths (vegetation and characters) need at a main-camera G-buffer draw (or a characters'
// forward prepass): its root layout and tables, the root signature of its pipeline's copies, and its cbSceneParam and
// cbPerFrame with the previous frame's copies (patched once per command list and pair of buffers).
struct StreamDraw {
  pipeline_layout layout = {0};
  std::vector<descriptor_table> tables;
  ID3D12RootSignature* stream_rs = nullptr;
  D3D12_GPU_VIRTUAL_ADDRESS scene = 0, frame = 0, prev_scene = 0, prev_frame = 0;
  bool forward = false;  // a draw of the forward pass
};
bool PrepareStreamDraw(command_list* cmd_list, CmdData& data, const char* what, StreamDraw* out) {
  device* const dev = cmd_list->get_device();
  auto* const state = cmd_list->get_private_data<state_tracking>();
  auto* const descriptors = dev->get_private_data<erdlss::Descriptors>();
  if (state == nullptr || descriptors == nullptr) return false;
  // The main camera's G-buffer pass draws into five targets of the render width. Its forward pass draws into the lit
  // image (two targets, none for a depth-only prepass) with the main depth buffer, which other cameras do not use.
  out->forward = state->render_targets.size() != 5;
  if (out->forward) {
    const uint64_t main_depth = g_depth.load();
    if (main_depth == 0 || state->depth_stencil == 0 ||
        dev->get_resource_from_view(state->depth_stencil).handle != main_depth)
      return false;
  } else {
    const resource rt0 = dev->get_resource_from_view(state->render_targets[0]);
    const uint32_t width = g_render_width.load();
    if (rt0 == 0 || (width != 0 && dev->get_resource_desc(rt0).texture.width != width)) return false;
  }
  const auto it = state->descriptor_tables.find(shader_stage::all_graphics);
  if (it == state->descriptor_tables.end() || it->second.second.size() < 7) return false;
  out->stream_rs = g_wind.root_signature(data.current.handle);
  if (out->stream_rs == nullptr) return false;
  out->layout = it->second.first;
  out->tables = it->second.second;

  // cbSceneParam (b8) and cbPerFrame (b9) of this draw.
  D3D12_GPU_VIRTUAL_ADDRESS va[2];
  for (uint32_t i = 0; i < 2; ++i) {
    descriptor_heap heap = {0};
    uint32_t offset = 0;
    buffer_range range = {};
    if (!descriptors->Find(dev, out->layout, out->tables, shader_stage::vertex, RegisterKind::kConstantBuffer, 8 + i,
                           0, &heap, &offset) ||
        (range = descriptors->Buffer(heap, offset)).buffer == 0 || range.size < (i == 0 ? 2016u : 448u)) {
      std::lock_guard lock(g_wind_mutex);
      SetWindError(std::string("no usable ") + (i == 0 ? "cbSceneParam" : "cbPerFrame") + " at a " + what + " draw");
      return false;
    }
    va[i] = reinterpret_cast<ID3D12Resource*>(range.buffer.handle)->GetGPUVirtualAddress() + range.offset;
  }
  if (data.wind_scene != va[0] || data.wind_frame != va[1] || data.wind_prev == 0) {
    data.wind_prev = g_wind.RecordPrevious(reinterpret_cast<ID3D12GraphicsCommandList*>(cmd_list->get_native()),
                                           va[0], va[1]);
    data.wind_scene = va[0];
    data.wind_frame = va[1];
    RestoreCompute(cmd_list);  // the patch replaced the compute root signature and its arguments
  }
  out->scene = va[0];
  out->frame = va[1];
  out->prev_scene = data.wind_prev;
  out->prev_frame = data.wind_prev + erdlss::WindMotion::kPrevFrameOffset;
  return true;
}

// Records the previous-pose pass and the draw with its stream-output copies. Returns true when the game's draw was
// recorded here, so the caller skips the original.
bool RecordStreamDraw(command_list* cmd_list, CmdData& data, const StreamDraw& draw, D3D12_GPU_VIRTUAL_ADDRESS wind,
                      D3D12_GPU_VIRTUAL_ADDRESS prev_wind, D3D12_GPU_VIRTUAL_ADDRESS bones,
                      D3D12_GPU_VIRTUAL_ADDRESS prev_bones, uint32_t index_count, uint32_t instance_count,
                      uint32_t first_index, int32_t vertex_offset, uint32_t first_instance) {
  auto* const native = reinterpret_cast<ID3D12GraphicsCommandList*>(cmd_list->get_native());
  // The copies' root signature has the game's parameters at the same indices (b8/b9/b13, for characters b5, come as
  // root CBVs on top).
  const pipeline_layout stream_layout = {reinterpret_cast<uint64_t>(draw.stream_rs)};
  for (uint32_t i = 0; i < draw.tables.size(); ++i)
    if (draw.tables[i] != 0)
      cmd_list->bind_descriptor_tables(shader_stage::all_graphics, stream_layout, i, 1, &draw.tables[i]);
  if (!data.wind_streams_bound) {
    g_wind.BindStreams(native);
    data.wind_streams_bound = true;
  }
  const bool replaced = g_wind.RecordStreams(native, data.current.handle, draw.scene, draw.frame, draw.prev_scene,
                                             draw.prev_frame, wind, prev_wind, index_count, instance_count,
                                             first_index, vertex_offset, first_instance, bones, prev_bones);
  // Changing the root signature dropped every root argument; put the game's back, then its pipeline.
  for (uint32_t i = 0; i < draw.tables.size(); ++i)
    if (draw.tables[i] != 0)
      cmd_list->bind_descriptor_tables(shader_stage::all_graphics, draw.layout, i, 1, &draw.tables[i]);
  cmd_list->bind_pipeline(pipeline_stage::all, data.current);
  return replaced;
}

// Returns true when the game's draw was recorded here (with the stream-output copy of its pipeline), so the caller
// skips the original.
bool StreamWindDraw(command_list* cmd_list, CmdData& data, uint32_t index_count, uint32_t instance_count,
                    uint32_t first_index, int32_t vertex_offset, uint32_t first_instance) {
  StreamDraw draw;
  if (!PrepareStreamDraw(cmd_list, data, "vegetation", &draw)) return false;
  device* const dev = cmd_list->get_device();
  auto* const native = reinterpret_cast<ID3D12GraphicsCommandList*>(cmd_list->get_native());

  // SpeedTree: a copy of the draw's wind with every tree's wind from the previous frame, for the previous pose.
  const std::string name = DrawName(data.current.handle);
  D3D12_GPU_VIRTUAL_ADDRESS wind = 0, prev_wind = 0;
  TreeInputs tree;
  if (IsTreeMaterial(name) && FindTreeInputs(dev, draw.layout, draw.tables, &tree)) {
    wind = tree.wind;
    prev_wind = tree.wind;  // without a patch: no wind motion, but the camera's
    erdlss::WindMotion::TreeJob job;
    if (g_wind.PrepareTreeJob(tree.wind, tree.wind_size, tree.instances, tree.instances_size, tree.idx_param,
                              tree.index_buffer, tree.index_size, instance_count,
                              static_cast<uint32_t>(std::hash<std::string>()(name)), &job)) {
      job.scene = draw.scene;
      job.distance = static_cast<uint32_t>(g_config.wind_tree_distance.load());
      prev_wind = job.copy;
      if (data.tree_batch < 0) {
        const int mode = g_tree_mode.load();
        data.tree_batch = mode == 3 ? static_cast<int>(g_frame.load() & 1) : mode;
      }
      if (data.tree_batch != 0) {
        data.tree_jobs.push_back(job);  // runs when the list is executed (OnExecuteCommandList)
        ++g_tree_jobs_before;
        if (data.tree_batch == 2) {  // development: whether the copy is still right at the draw
          g_wind.RecordTreeWind(native, job, !data.tree_wind_patched, true);
          data.tree_wind_patched = true;
          RestoreCompute(cmd_list);
        }
      } else {
        g_wind.RecordTreeWind(native, job, !data.tree_wind_patched);
        data.tree_wind_patched = true;
        RestoreCompute(cmd_list);
        ++g_tree_jobs_inline;
      }
    }
  } else {
    // Other shaders may still read b13, which the copies take out of the table.
    wind = FindWind(dev, draw.layout, draw.tables);
  }
  return RecordStreamDraw(cmd_list, data, draw, wind, prev_wind, 0, 0, index_count, instance_count, first_index,
                          vertex_offset, first_instance);
}

// The game draws velocity for these mesh parts itself (the player's), seen at its velocity pass.
void NoteVelocityPart(uint32_t part) {
  const uint64_t frame = g_frame.load();
  {
    std::shared_lock lock(g_velocity_mutex);
    const auto it = g_velocity_parts.find(part);
    if (it != g_velocity_parts.end() && it->second == frame) return;
  }
  std::unique_lock lock(g_velocity_mutex);
  if (g_velocity_parts.size() > 4096)
    std::erase_if(g_velocity_parts, [frame](const auto& entry) { return entry.second + 120 < frame; });
  g_velocity_parts[part] = frame;
}

// True when the game drew velocity for `part` in one of the last frames (its velocity pass comes after the G-buffer,
// so this frame's is not known yet).
bool GameDrawsVelocity(uint32_t part) {
  std::shared_lock lock(g_velocity_mutex);
  const auto it = g_velocity_parts.find(part);
  return it != g_velocity_parts.end() && it->second + 2 >= g_frame.load();
}

// The object class a skinned draw writes into the stencil's top two bits, which the TAA's stencil copy turns into its
// classes ("Stencil classes" in docs/recon.md). G-buffer references: 0x50 for the player (0x58 for skin), 0x90 for the
// other characters (0xB8 for fur), 0x10 for skinned map objects (tools/rdc_stencilref.py); the player's forward
// prepasses write 0x44 (hair) and 0x28 (body hair, class 0). -1 when the pipeline writes no class (the reference value
// is then left over from another draw).
int StencilClass(command_list* cmd_list, pipeline pipe, std::string* material) {
  auto* const state = cmd_list->get_private_data<state_tracking>();
  if (state == nullptr) return -1;
  std::shared_lock lock(g_stencil_writers_mutex);
  const auto it = g_stencil_writers.find(pipe.handle);
  if (it == g_stencil_writers.end()) return -1;
  *material = it->second;
  return static_cast<int>((state->front_stencil_reference_value >> 6) & 3);
}

// An enemy's or animal's G-buffer or forward-pass draw: its previous pose from last frame's bones (skin_motion.hpp)
// and camera. Returns true when the game's draw was recorded here, so the caller skips the original (never for the
// forward pass, whose draws only stream their positions).
bool StreamSkinDraw(command_list* cmd_list, CmdData& data, uint32_t index_count, uint32_t instance_count,
                    uint32_t first_index, int32_t vertex_offset, uint32_t first_instance) {
  ++g_npc_counts.seen;
  if (data.index_va == 0) {
    ++g_npc_counts.inputs;
    return false;
  }
  const uint32_t part = PartKey(data.index_va, first_index, index_count);
  // Only the player's parts keep the game's velocity. A part can have the game's velocity draws without being the
  // player's: a creature's while the game's motion blur is on, and a human NPC's mesh shared with the player's
  // equipment or body (the same index buffer). Those drawn with the other characters' class in the stencil are drawn
  // here.
  bool not_player = false;
  if (GameDrawsVelocity(part)) {
    std::string material;
    if (StencilClass(cmd_list, data.current, &material) != 2) {
      ++g_npc_counts.velocity;
      return false;
    }
    not_player = true;
    static std::mutex logged_mutex;
    static std::vector<std::string> logged;
    std::lock_guard lock(logged_mutex);
    if (logged.size() < 32 && std::find(logged.begin(), logged.end(), material) == logged.end()) {
      logged.push_back(material);
      Log(reshade::log::level::info, "NPC motion: " + material +
                                         " has velocity draws of the game's but another character's stencil class: "
                                         "drawn here");
    }
  }
  StreamDraw draw;
  if (!PrepareStreamDraw(cmd_list, data, "character", &draw)) {
    ++g_npc_counts.prepare;  // includes draws of other cameras (shadows, reflections)
    return false;
  }
  device* const dev = cmd_list->get_device();
  SkinInputs skin;
  if (!FindSkinInputs(dev, draw.layout, draw.tables, &skin)) {
    ++g_npc_counts.inputs;
    return false;
  }
  // Development stages (remote "npcstage"): 1 streams both poses with the current bones (no patch), 2 also runs
  // the patch but still streams the current bones, 3 uses the patched bones.
  const int stage = g_npc_stage.load();
  D3D12_GPU_VIRTUAL_ADDRESS prev_bones = skin.bones;
  if (stage >= 2) {
    erdlss::SkinMotion::Job job;
    if (data.skin_scope == 0) data.skin_scope = g_skin.BeginList();
    if (!g_skin.PrepareJob(skin.bones, skin.bones_size, skin.instances, skin.instances_size, skin.idx_param,
                           skin.index_buffer, skin.index_size, instance_count, part, g_frame.load(), data.skin_scope,
                           &job)) {
      ++g_npc_counts.patch;
      return false;
    }
    data.skin_jobs.push_back(job);  // runs when the list is executed (OnExecuteCommandList)
    if (stage >= 3) prev_bones = job.prev;
  }
  ++g_npc_counts.streamed;
  if (not_player) ++g_npc_counts.not_player;
  if (draw.forward) ++g_npc_counts.forward;
  const bool replaced = RecordStreamDraw(cmd_list, data, draw, FindWind(dev, draw.layout, draw.tables), 0, skin.bones,
                                         prev_bones, index_count, instance_count, first_index, vertex_offset,
                                         first_instance);
  if (replaced) ++g_npc_counts.replaced;
  return replaced;
}

// Development: the draw counts per frame since the last call, and the skinned pipelines without stream copies.
std::string NpcDrawStats() {
  static uint64_t last_frame = 0, last[9] = {};
  const uint64_t frame = g_frame.load();
  const uint64_t now[9] = {g_npc_counts.seen.load(),  g_npc_counts.velocity.load(), g_npc_counts.prepare.load(),
                           g_npc_counts.inputs.load(), g_npc_counts.patch.load(),  g_npc_counts.streamed.load(),
                           g_npc_counts.replaced.load(), g_npc_counts.not_player.load(), g_npc_counts.forward.load()};
  const double frames = static_cast<double>(std::max<uint64_t>(1, frame - last_frame));
  double d[9];
  for (int i = 0; i < 9; ++i) d[i] = (now[i] - last[i]) / frames;
  size_t without = 0;
  {
    std::lock_guard lock(g_wind_mutex);
    for (const auto& [pipeline, source] : g_wind_sources)
      if (IsSkinMaterial(source.name) && !ForwardWithoutDepth(source) && !g_wind.IsWindPipeline(pipeline)) ++without;
  }
  char text[448];
  std::snprintf(text, sizeof(text),
                "skinned draws per frame: %.1f seen, %.1f the game's (velocity), %.1f other cameras or no copy, %.1f "
                "without inputs, %.1f patch refused, %.1f streamed (%.1f replaced; %.1f with velocity draws of the "
                "game's but not the player's; %.1f of the forward pass); %zu skinned pipelines without copies",
                d[0], d[1], d[2], d[3], d[4], d[5], d[6], d[7], d[8], without);
  last_frame = frame;
  std::copy(now, now + 9, last);
  return text;
}

// Draws an animated grass-family draw of the main camera's G-buffer pass and then its motion with the ported shader.
// Returns true when it did (the caller skips the original draw).
bool PortWindDraw(command_list* cmd_list, const CmdData& data, uint32_t index_count, uint32_t instance_count,
                  uint32_t first_index, int32_t vertex_offset, uint32_t first_instance) {
  device* const dev = cmd_list->get_device();
  auto* const state = cmd_list->get_private_data<state_tracking>();
  if (state == nullptr || state->render_targets.size() != 5 || state->depth_stencil == 0) return false;
  const resource rt0 = dev->get_resource_from_view(state->render_targets[0]);
  if (rt0 == 0) return false;
  const resource_desc rd = dev->get_resource_desc(rt0);
  if (rd.texture.width != g_wind_port.width() || rd.texture.height != g_wind_port.height()) return false;
  const D3D12_CPU_DESCRIPTOR_HANDLE dsv = {static_cast<SIZE_T>(state->depth_stencil.handle)};
  const auto drawn = g_wind_port.RecordDraw(reinterpret_cast<ID3D12GraphicsCommandList*>(cmd_list->get_native()),
                                            data.current.handle, dsv, index_count, instance_count, first_index,
                                            vertex_offset, first_instance);
  if (drawn == erdlss::WindPort::Drawn::kNo) return false;
  if (drawn == erdlss::WindPort::Drawn::kGameOnly) return true;
  cmd_list->bind_render_targets_and_depth_stencil(static_cast<uint32_t>(state->render_targets.size()),
                                                  state->render_targets.data(), state->depth_stencil);
  cmd_list->bind_pipeline(pipeline_stage::all, data.current);
  return true;
}

// Draws a Grass2 or Vesitation depth prepass with its replacement pipeline, which also writes the batch's motion.
// Returns true when it did (the caller skips the original draw).
bool ReplaceWindDraw(command_list* cmd_list, const CmdData& data, uint32_t index_count, uint32_t instance_count,
                     uint32_t first_index, int32_t vertex_offset, uint32_t first_instance) {
  device* const dev = cmd_list->get_device();
  auto* const state = cmd_list->get_private_data<state_tracking>();
  auto* const descriptors = dev->get_private_data<erdlss::Descriptors>();
  if (state == nullptr || descriptors == nullptr || state->render_targets.size() != 5 || state->depth_stencil == 0)
    return false;
  const resource rt0 = dev->get_resource_from_view(state->render_targets[0]);
  if (rt0 == 0) return false;
  const resource_desc rd = dev->get_resource_desc(rt0);
  if (rd.texture.width != g_wind_port.width() || rd.texture.height != g_wind_port.height()) return false;
  const auto it = state->descriptor_tables.find(shader_stage::all_graphics);
  if (it == state->descriptor_tables.end() || it->second.first == 0) return false;
  ID3D12RootSignature* const root = g_wind_port.replacement_root(data.current.handle);
  if (root == nullptr) return false;
  const pipeline_layout layout = it->second.first;
  const std::vector<descriptor_table> tables = it->second.second;

  // The vertex stage's cbPerFrame (b9) and g_forceParam (t26), which the replacement gets as root descriptors.
  descriptor_heap heap = {0};
  uint32_t offset = 0;
  buffer_range frame = {};
  if (!descriptors->Find(dev, layout, tables, shader_stage::vertex, RegisterKind::kConstantBuffer, 9, 0, &heap,
                         &offset) ||
      (frame = descriptors->Buffer(heap, offset)).buffer == 0 || frame.size < 448) {
    std::lock_guard lock(g_wind_mutex);
    SetWindError("no usable cbPerFrame at a grass prepass");
    return false;
  }
  resource_view forces = {0};
  if (!descriptors->Find(dev, layout, tables, shader_stage::vertex, RegisterKind::kShaderResource, 26, 0, &heap,
                         &offset) ||
      (forces = descriptors->View(heap, offset)) == 0) {
    std::lock_guard lock(g_wind_mutex);
    SetWindError("no usable g_forceParam at a grass prepass");
    return false;
  }
  const resource forces_buffer = dev->get_resource_from_view(forces);
  const resource_view_desc forces_view = dev->get_resource_view_desc(forces);
  if (forces_buffer == 0 || forces_view.type != resource_view_type::buffer) {
    std::lock_guard lock(g_wind_mutex);
    SetWindError("g_forceParam at a grass prepass is not a buffer view");
    return false;
  }
  const D3D12_GPU_VIRTUAL_ADDRESS frame_va =
      reinterpret_cast<ID3D12Resource*>(frame.buffer.handle)->GetGPUVirtualAddress() + frame.offset;
  const D3D12_GPU_VIRTUAL_ADDRESS forces_va =
      reinterpret_cast<ID3D12Resource*>(forces_buffer.handle)->GetGPUVirtualAddress() + forces_view.buffer.offset;

  // The replacement's root signature has the game's parameters at the same indices.
  const pipeline_layout replacement_layout = {reinterpret_cast<uint64_t>(root)};
  for (uint32_t i = 0; i < tables.size(); ++i)
    if (tables[i] != 0)
      cmd_list->bind_descriptor_tables(shader_stage::all_graphics, replacement_layout, i, 1, &tables[i]);
  const D3D12_CPU_DESCRIPTOR_HANDLE dsv = {static_cast<SIZE_T>(state->depth_stencil.handle)};
  const bool drawn = g_wind_port.RecordReplacedDraw(
      reinterpret_cast<ID3D12GraphicsCommandList*>(cmd_list->get_native()), data.current.handle, frame_va, forces_va,
      dsv, index_count, instance_count, first_index, vertex_offset, first_instance);
  // Changing the root signature dropped every root argument; put the game's back, then its targets and pipeline.
  for (uint32_t i = 0; i < tables.size(); ++i)
    if (tables[i] != 0) cmd_list->bind_descriptor_tables(shader_stage::all_graphics, layout, i, 1, &tables[i]);
  cmd_list->bind_render_targets_and_depth_stencil(static_cast<uint32_t>(state->render_targets.size()),
                                                  state->render_targets.data(), state->depth_stencil);
  cmd_list->bind_pipeline(pipeline_stage::all, data.current);
  return drawn;
}

// Puts the TAA draw's state back after the wind resolve or merge bound their own.
void RestoreTaaState(command_list* cmd_list, const CmdData& data) {
  auto* const state = cmd_list->get_private_data<state_tracking>();
  auto* const native = reinterpret_cast<ID3D12GraphicsCommandList*>(cmd_list->get_native());
  const auto it = state->descriptor_tables.find(shader_stage::all_graphics);
  if (it != state->descriptor_tables.end() && it->second.first != 0)
    native->SetGraphicsRootSignature(reinterpret_cast<ID3D12RootSignature*>(it->second.first.handle));
  RestoreState(cmd_list, data);
  cmd_list->bind_render_targets_and_depth_stencil(static_cast<uint32_t>(state->render_targets.size()),
                                                  state->render_targets.data(), state->depth_stencil);
  if (!state->viewports.empty())
    cmd_list->bind_viewports(0, static_cast<uint32_t>(state->viewports.size()), state->viewports.data());
  if (!state->scissor_rects.empty())
    cmd_list->bind_scissor_rects(0, static_cast<uint32_t>(state->scissor_rects.size()), state->scissor_rects.data());
  if (state->primitive_topology != primitive_topology::undefined) {
    const dynamic_state topology_state = dynamic_state::primitive_topology;
    const auto topology = static_cast<uint32_t>(state->primitive_topology);
    cmd_list->bind_pipeline_states(1, &topology_state, &topology);
  }
}

// Merges the ported pass's motion into the TAA's motion texture.
void MergeWind(command_list* cmd_list, const CmdData& data) {
  std::unique_lock resource_lock(g_resource_cache_mutex);
  device* const dev = cmd_list->get_device();
  if (cmd_list->get_private_data<state_tracking>() == nullptr) return;
  const resource motion = BoundResource(cmd_list, shader_stage::pixel, 3);  // g_MoveTex
  const resource depth = data.depth != 0 ? data.depth : resource{g_depth.load()};
  if (motion == 0 || depth == 0 || dev->get_resource_desc(motion).texture.format != format::r16g16_float) return;
  if (!g_wind_port.Merge(reinterpret_cast<ID3D12GraphicsCommandList*>(cmd_list->get_native()),
                         reinterpret_cast<ID3D12Resource*>(motion.handle),
                         reinterpret_cast<ID3D12Resource*>(depth.handle))) {
    resource_lock.unlock();
    std::lock_guard lock(g_wind_mutex);
    SetWindError("could not merge (depth format or size)");
    return;
  }
  RestoreTaaState(cmd_list, data);
}

// Writes the streamed vegetation's motion into the TAA's motion texture, then puts the TAA draw's state back.
// Return a second render target for the motion resolve only when the native-size
// RR pass can use it. Any failure leaves the regular wind path intact.
D3D12_CPU_DESCRIPTOR_HANDLE PrepareFoliage(command_list* cmd, uint32_t& width, uint32_t& height) {
  if (FoliageStrength(g_config.rr_foliage.load(), g_rr_model.load()) <= 0 || !RrProcessingActive() ||
      !g_config.wind_trees || !g_config.wind_motion)
    return {};
  std::lock_guard lock(g_dlss_mutex);
  if (g_output == 0 || g_foliage.failed) return {};
  device* dev = cmd->get_device();
  if (g_foliage.coverage == 0 && !g_foliage.Init(dev, g_output_width, g_output_height)) {
    g_foliage.Shutdown(dev);
    g_foliage.failed = true;
    Log(reshade::log::level::warning, "Could not create the foliage pass. Continuing without the RR mask.");
    return {};
  }
  width = g_foliage.width;
  height = g_foliage.height;
  return {g_foliage.rtv.handle};
}

void ResolveWind(command_list* cmd_list, CmdData& data) {
  // Acquire the DLSS lock before the resource cache lock. Initialization can create resources.
  uint32_t mask_w = 0, mask_h = 0;
  auto coverage = PrepareFoliage(cmd_list, mask_w, mask_h);
  std::unique_lock resource_lock(g_resource_cache_mutex);
  device* const dev = cmd_list->get_device();
  auto* const state = cmd_list->get_private_data<state_tracking>();
  if (state == nullptr) return;
  const resource motion = BoundResource(cmd_list, shader_stage::pixel, 3);  // g_MoveTex
  const resource depth = data.depth != 0 ? data.depth : resource{g_depth.load()};
  if (motion == 0 || depth == 0) return;
  const resource_desc md = dev->get_resource_desc(motion);
  if (md.texture.format != format::r16g16_float) return;
  SceneParams scene;
  if (data.scene_valid) {
    scene = data.scene;
  } else {
    std::lock_guard lock(g_scene_mutex);
    scene = g_scene;
  }
  auto* const native = reinterpret_cast<ID3D12GraphicsCommandList*>(cmd_list->get_native());
  {  // the frame's tree patches by placement, for the TAA dump
    static uint64_t last_before = 0, last_inline = 0;
    const uint64_t before = g_tree_jobs_before.load(), inlined = g_tree_jobs_inline.load();
    g_tree_frame_before = before - last_before;
    g_tree_frame_inline = inlined - last_inline;
    last_before = before;
    last_inline = inlined;
  }
  g_wind.RecordFrameEnd(native);  // the tree wind table counts frames here, whether or not trees are drawn
  if (g_skin.ready()) g_skin.RecordFrameEnd(native);  // so does the NPC table
  // Below full size the scene fills the top-left render-size part of the full-size motion and depth textures; the
  // streamed clip positions map onto that part, not the whole texture.
  uint32_t width = md.texture.width, height = md.texture.height;
  if (scene.width >= 1.0f && scene.height >= 1.0f) {
    width = std::min(width, static_cast<uint32_t>(scene.width));
    height = std::min(height, static_cast<uint32_t>(scene.height));
  }
  if ((g_config.wind_motion && (g_config.wind_mode == 0 || g_config.wind_trees)) || g_config.npc_motion) {
    if (mask_w != md.texture.width || mask_h != md.texture.height) coverage = {};
    const auto resolve = [&](D3D12_CPU_DESCRIPTOR_HANDLE rtv) {
      return g_wind.Resolve(native, reinterpret_cast<ID3D12Resource*>(motion.handle),
                            reinterpret_cast<ID3D12Resource*>(depth.handle), width, height, scene.velocity_scale,
                            scene.velocity_bias, rtv);
    };
    if (coverage.ptr != 0) {
      const float clear[4] = {};
      cmd_list->clear_render_target_view(resource_view{coverage.ptr}, clear);
      data.wind_coverage = resolve(coverage);
    }
    // Failure to create the optional second-target pipeline must not suppress motion vectors.
    if (data.wind_coverage || resolve({})) {
      ++g_wind_resolves;
    } else {
      resource_lock.unlock();
      std::lock_guard lock(g_wind_mutex);
      SetWindError("unexpected depth format at the TAA");
    }
  }
  RestoreTaaState(cmd_list, data);  // also the compute state and pipeline the frame count replaced
}

// Creates the wind resources on first use (they take video memory) and builds the stream-output pipelines.
void StartWind(effect_runtime* runtime) {
  std::lock_guard lock(g_wind_mutex);
  if (g_device == nullptr) return;
  if (g_config.wind_mode == 1) {
    const uint32_t width = g_render_width.load(), height = g_render_height.load();
    if (width == 0 || height == 0) return;  // the TAA size is not known yet; try again next frame
    if (!g_wind_port.Init(reinterpret_cast<ID3D12Device*>(g_device.load()->get_native()), width, height)) {
      Log(reshade::log::level::error, "Wind motion vectors unavailable: " + g_wind_port.status());
      g_wind_port.Shutdown();
      g_wind_failed = true;
      return;
    }
    command_queue* const queue = runtime->get_command_queue();
    g_wind_port.RecordSetup(
        reinterpret_cast<ID3D12GraphicsCommandList*>(queue->get_immediate_command_list()->get_native()));
    queue->flush_immediate_command_list();
    queue->wait_idle();
    for (auto& [pipeline, source] : g_wind_sources) AddPortPipeline(pipeline, source);
    g_wind_port.MarkReady();
    g_port_ready = true;
    Log(reshade::log::level::info, "Wind motion vectors on (ported shader): " +
                                       std::to_string(g_wind_port.pipeline_count()) + " grass-family pipelines, " +
                                       std::to_string(g_wind_port.replacement_count()) + " prepass replacements.");
    return;
  }
  const uint32_t capacity = static_cast<uint32_t>(g_config.wind_capacity) * 1000000u;
  if (!g_wind.Init(reinterpret_cast<ID3D12Device*>(g_device.load()->get_native()), capacity)) {
    Log(reshade::log::level::error, "Wind motion vectors unavailable: " + g_wind.status());
    g_wind.Shutdown();
    g_wind_failed = true;
    return;
  }
  command_queue* const queue = runtime->get_command_queue();
  g_wind.RecordSetup(reinterpret_cast<ID3D12GraphicsCommandList*>(queue->get_immediate_command_list()->get_native()));
  queue->flush_immediate_command_list();
  queue->wait_idle();
  for (auto& [pipeline, source] : g_wind_sources)
    if (WantsStreamCopies(source.name)) AddWindPipeline(pipeline, source);
  g_wind.MarkReady();
  g_wind_ready = true;
  Log(reshade::log::level::info, "Wind motion vectors on: " + std::to_string(g_wind.pipeline_count()) + " of " +
                                     std::to_string(g_wind_sources.size()) + " vegetation pipelines, room for " +
                                     std::to_string(capacity) + " vertices per frame.");
}

// Trees next to the ported grass path, and enemies and animals: the stream-output path for SpeedTree and skinned
// characters only, started the first time trees or NPC motion are on (so it takes no video memory while they are off).
void StartTrees(effect_runtime* runtime) {
  std::lock_guard lock(g_wind_mutex);
  if (g_device == nullptr) return;
  const uint32_t capacity = static_cast<uint32_t>(g_config.wind_tree_capacity) * 1000000u;
  if (!g_wind.Init(reinterpret_cast<ID3D12Device*>(g_device.load()->get_native()), capacity)) {
    Log(reshade::log::level::error, "Tree motion vectors unavailable: " + g_wind.status());
    g_wind.Shutdown();
    g_trees_failed = true;
    return;
  }
  command_queue* const queue = runtime->get_command_queue();
  g_wind.RecordSetup(reinterpret_cast<ID3D12GraphicsCommandList*>(queue->get_immediate_command_list()->get_native()));
  queue->flush_immediate_command_list();
  queue->wait_idle();
  for (auto& [pipeline, source] : g_wind_sources)
    if (WantsStreamCopies(source.name)) AddWindPipeline(pipeline, source);
  g_wind.MarkReady();
  g_wind_ready = true;
  Log(reshade::log::level::info, "Stream-output motion vectors on: " +
                                     std::to_string(g_wind.pipeline_count() - g_wind.skin_pipeline_count()) +
                                     " SpeedTree and " + std::to_string(g_wind.skin_pipeline_count()) +
                                     " character pipelines, room for " + std::to_string(capacity) +
                                     " vertices per frame.");
}

// NPC motion vectors on top of the stream-output path: the previous-pose tables and rings (about 64 MB).
void StartSkin() {
  std::lock_guard lock(g_wind_mutex);
  if (g_device == nullptr) return;
  if (!g_skin.Init(reinterpret_cast<ID3D12Device*>(g_device.load()->get_native()))) {
    Log(reshade::log::level::error, "NPC motion vectors unavailable: " + g_skin.status());
    g_skin_failed = true;
    return;
  }
  // Characters' pipelines get their stream-output copies only while NPC motion is on.
  for (auto& [pipeline, source] : g_wind_sources)
    if (IsSkinMaterial(source.name) && !g_wind.IsWindPipeline(pipeline)) AddWindPipeline(pipeline, source);
  Log(reshade::log::level::info, "NPC motion vectors on: " + std::to_string(g_wind.skin_pipeline_count()) +
                                     " character pipelines.");
}

std::string PortStats() {
  static uint64_t last_frame = 0, last_draws = 0, last_merges = 0, last_replaced = 0;
  const uint64_t frame = g_frame.load(), draws = g_wind_port.draws(), merges = g_wind_port.merges();
  const uint64_t replaced = g_wind_port.replaced_draws();
  const double frames = static_cast<double>(std::max<uint64_t>(1, frame - last_frame));
  char text[256];
  std::snprintf(text, sizeof(text),
                "wind (ported): %zu pipelines (%zu prepass replacements, %s), %.0f velocity draws, %.0f replaced "
                "prepasses and %.2f merges per frame, %llu errors",
                g_wind_port.pipeline_count(), g_wind_port.replacement_count(), g_config.wind_prepass ? "on" : "off",
                (draws - last_draws) / frames, (replaced - last_replaced) / frames, (merges - last_merges) / frames,
                static_cast<unsigned long long>(g_wind_errors.load()));
  last_frame = frame;
  last_draws = draws;
  last_merges = merges;
  last_replaced = replaced;
  return text;
}

std::string TreeStats() {
  static uint64_t last_frame = 0, last_draws = 0, last_patches = 0, last_vertices = 0, last_ring = 0;
  static uint32_t last_counts[7] = {};
  static const char* const kModes[] = {"inline", "before their lists", "before their lists, checked", "alternating"};
  const uint64_t frame = g_frame.load(), draws = g_wind.streamed_draws(), patches = g_wind.tree_patches();
  const uint64_t vertices = g_wind.streamed_vertices(), ring = g_wind.tree_ring_bytes();
  const double frames = static_cast<double>(std::max<uint64_t>(1, frame - last_frame));
  char text[320];
  std::snprintf(text, sizeof(text), "; trees (%s): %zu pipelines, %.0f draws, %.0f wind patches (%s, %.2f MB of "
                "copies) and %.2f M vertices streamed per frame", g_config.wind_trees ? "on" : "off",
                g_wind.pipeline_count(), (draws - last_draws) / frames, (patches - last_patches) / frames,
                kModes[std::clamp(g_tree_mode.load(), 0, 3)], (ring - last_ring) / frames / 1048576.0,
                (vertices - last_vertices) / frames / 1e6);
  std::string out = text;
  uint32_t counts[7];
  if (g_wind.tree_verify() && g_wind.TreeVerifyCounts(counts)) {
    const auto delta = [&](int i) { return counts[i] - last_counts[i]; };
    std::snprintf(text, sizeof(text), "; check over %u frames: %u trees, %u with last frame's entry, %u copies "
                  "differ (%u with an entry), %u entries differ from the draw's wind, %u trees not in the table",
                  delta(0), delta(1), delta(2), delta(3), delta(4), delta(5), delta(6));
    out += text;
    std::copy(counts, counts + 7, last_counts);
  }
  last_frame = frame;
  last_draws = draws;
  last_patches = patches;
  last_vertices = vertices;
  last_ring = ring;
  return out;
}

std::string WindStats() {
  if (g_port_ready.load()) return PortStats() + (g_wind_ready.load() ? TreeStats() : std::string());
  static uint64_t last_frame = 0, last_draws = 0, last_vertices = 0, last_resolves = 0, last_patches = 0,
                  last_replaced = 0;
  const uint64_t frame = g_frame.load(), draws = g_wind.streamed_draws(), vertices = g_wind.streamed_vertices();
  const uint64_t resolves = g_wind_resolves.load();
  const double frames = static_cast<double>(std::max<uint64_t>(1, frame - last_frame));
  char text[256];
  std::snprintf(text, sizeof(text),
                "wind: %zu pipelines (%zu full copies), %.0f draws (%.0f replaced) and %.2f M vertices streamed per "
                "frame, %.1f constant patches and %.2f resolves per frame, %llu errors",
                g_wind.pipeline_count(), g_wind.full_pipeline_count(), (draws - last_draws) / frames,
                (g_wind.replaced_draws() - last_replaced) / frames, (vertices - last_vertices) / frames / 1e6,
                (g_wind.patches() - last_patches) / frames, (resolves - last_resolves) / frames,
                static_cast<unsigned long long>(g_wind_errors.load()));
  last_patches = g_wind.patches();
  last_replaced = g_wind.replaced_draws();
  last_frame = frame;
  last_draws = draws;
  last_vertices = vertices;
  last_resolves = resolves;
  return text;
}

// Dev remote "treedump": gathers the trees and their wind entries of a SpeedTree G-buffer draw of the main camera.
void TreeDumpDraw(command_list* cmd_list, const CmdData& data, uint32_t instance_count) {
  const uint64_t frame = g_frame.load();
  if (frame < g_tree_first.load() || frame >= g_tree_end.load()) return;
  const std::string name = DrawName(data.current.handle);
  if (!IsTreeMaterial(name)) return;
  device* const dev = cmd_list->get_device();
  auto* const state = cmd_list->get_private_data<state_tracking>();
  if (state == nullptr || state->render_targets.size() != 5) return;
  const resource rt0 = dev->get_resource_from_view(state->render_targets[0]);
  if (rt0 == 0 || dev->get_resource_desc(rt0).texture.width != g_render_width.load()) return;
  const auto it = state->descriptor_tables.find(shader_stage::all_graphics);
  if (it == state->descriptor_tables.end() || it->second.first == 0) return;
  TreeInputs tree;
  if (!FindTreeInputs(dev, it->second.first, it->second.second, &tree)) return;
  auto* const native = reinterpret_cast<ID3D12GraphicsCommandList*>(cmd_list->get_native());
  if (!g_tree_dump.Record(native, frame, name, tree.wind, tree.instances, tree.idx_param, tree.index_buffer,
                          instance_count))
    return;
  RestoreCompute(cmd_list);  // the gather replaced the compute root signature and the pipeline
  cmd_list->bind_pipeline(pipeline_stage::all, data.current);
}

// Records a corrected draw of a list decided at submission twice: corrected (runs if the list lands after the TAA)
// and as the game made it (runs otherwise), chosen by the list's predicate slot. Returns false if it cannot.
template <typename Draw>
bool DualDraw(command_list* cmd_list, const CmdData& data, const DrawFix& fix, Draw draw) {
  auto* const state = cmd_list->get_private_data<state_tracking>();
  if (state == nullptr || g_predicates.buffer == nullptr) return false;
  auto* const native = reinterpret_cast<ID3D12GraphicsCommandList*>(cmd_list->get_native());
  const UINT64 slot = UINT64{data.pred_slot} * sizeof(uint64_t);
  std::vector<D3D12_VIEWPORT> viewports;
  for (const viewport& v : state->viewports) viewports.push_back({v.x, v.y, v.width, v.height, v.min_depth, v.max_depth});
  std::vector<D3D12_RECT> scissors;
  for (const rect& r : state->scissor_rects) scissors.push_back({r.left, r.top, r.right, r.bottom});
  if (viewports.empty() || scissors.empty()) return false;
  // Predication skips the draws while the condition holds: EQUAL_ZERO skips them before the TAA (slot 0).
  native->SetPredication(g_predicates.buffer, slot, D3D12_PREDICATION_OP_EQUAL_ZERO);
  if (fix.viewport) {
    const D3D12_VIEWPORT v = {fix.vp.x, fix.vp.y, fix.vp.width, fix.vp.height, fix.vp.min_depth, fix.vp.max_depth};
    native->RSSetViewports(1, &v);
  }
  if (fix.scissor) {
    const D3D12_RECT r = {fix.sc.left, fix.sc.top, fix.sc.right, fix.sc.bottom};
    native->RSSetScissorRects(1, &r);
  }
  draw(native);
  native->SetPredication(g_predicates.buffer, slot, D3D12_PREDICATION_OP_NOT_EQUAL_ZERO);
  native->RSSetViewports(static_cast<UINT>(viewports.size()), viewports.data());
  native->RSSetScissorRects(static_cast<UINT>(scissors.size()), scissors.data());
  draw(native);
  native->SetPredication(nullptr, 0, D3D12_PREDICATION_OP_EQUAL_ZERO);
  ++g_dual_draws;
  return true;
}

// The first draw or dispatch names the command list's kind: its pipeline and, for a draw, the texture it draws into.
// A kind only ever submitted after the TAA (learned in OnExecuteCommandList) is corrected throughout. The target is
// part of the kind because the particle lists start with the same few pipelines before and after the TAA, depending
// on which effects are on screen (scene particles before the TAA drew as flat squares when their list was mistaken
// for a post-processing one).
void SignList(command_list* cmd_list, CmdData& data, bool draw) {
  if (data.signed_) return;
  data.signed_ = true;
  uint64_t target = 0;
  if (draw) {
    if (auto* const state = cmd_list->get_private_data<state_tracking>()) {
      device* const dev = cmd_list->get_device();
      if (!state->render_targets.empty() && state->render_targets[0] != 0)
        target = dev->get_resource_from_view(state->render_targets[0]).handle;
      else if (state->depth_stencil != 0)
        target = dev->get_resource_from_view(state->depth_stencil).handle;
    }
  }
  data.signature = data.current.handle ^ (target * 0x9E3779B97F4A7C15ull);
  data.first_target = target;
  const std::string first = PipelineName(data.current.handle);
  {
    std::lock_guard names_lock(g_kind_names_mutex);
    if (g_kind_names.size() < 4096) g_kind_names.try_emplace(data.signature, first);
  }
  if (!g_post_fix || !DlssEnabled() || g_config.render_scale >= 1.0f || g_last_out_width.load() == 0) return;
  // Particle lists start with an effect's pipeline (GXFfx*, *_VFX_*), before the TAA as well as after it.
  const bool particles = first.rfind("GXFfx", 0) == 0 || first.find("_VFX_") != std::string::npos;
  {
    std::lock_guard lock(g_kinds_mutex);
    const int state = KindState(data.signature);
    data.kind_state = state;
    const int rule = g_dual_rule.load();
    const bool decide = state == 3 || state == 4 || (rule >= 1 && state == 0) || (rule >= 2 && state == 2) ||
                        (rule >= 3 && state == 1 && particles);
    if (decide && g_dual_enabled.load() &&
        g_predicates.Ready(reinterpret_cast<ID3D12Device*>(cmd_list->get_device()->get_native()))) {
      data.dual = true;
      data.pred_slot = g_predicates.next++ % Predicates::kSlots;
      ++g_dual_lists;
    } else if (state != 2 && state != 4) {
      return;  // before the TAA, or without predicates the old majority rule: corrected only if mostly after
    }
  }
  data.post_fix = true;
  data.post_scale[0] = g_last_post_scale_x.load();
  data.post_scale[1] = g_last_post_scale_y.load();
  data.out_width = g_last_out_width.load();
  data.out_height = g_last_out_height.load();
}

void LearnListKindsLocked();
void NoteSurpriseLocked(const CmdData& data, bool after);

// Command lists in GPU order: every list submitted after the one holding the TAA, until the UI composite, is
// post-processing.
void OnExecuteCommandList(command_queue* queue, command_list* cmd_list) {
  if (queue->get_device() != g_device) return;
  if (g_fg.loaded())
    g_fg.OnSubmit();
  else
    g_reflex.OnSubmit();
  auto* const data = cmd_list->get_private_data<CmdData>();
  if (data != nullptr) SubmitLights(cmd_list->get_device(), *data);
  // Recording can run ahead of presentation. Arm only once the list with these inputs is submitted.
  if (data != nullptr && data->rr_dump) {
    data->rr_dump = false;
    g_rr_dump_present = true;
  }
  if (data != nullptr && (data->guide_extent || data->has_taa) && !g_guide_submissions.Submit(*data, g_frame.load())) {
    // The list is closed. Reset history and keep the game denoisers for the next frame.
    g_rr_active = false;
    g_reset = true;
  }
  // The trees' previous wind and the NPCs' previous poses its draws read, written just before them on the same queue, and
  // the frame's fade pattern.
  const uint32_t fade_steps =
      g_config.smooth_fades && DlssEnabled() && g_frame.load() <= g_last_dlss.load() + 2 ? g_taa_jitter.steps() : 0;
  const bool fade = data != nullptr && data->fade_list && g_fades.Due(fade_steps, g_pre.completed());
  const bool jobs = data != nullptr && (!data->tree_jobs.empty() || !data->skin_jobs.empty());
  if (fade || jobs) {
    const bool skin = !data->skin_jobs.empty() && g_skin.ready();
    const uint64_t ran = g_pre.Run(reinterpret_cast<ID3D12CommandQueue*>(queue->get_native()),
                                   [&](ID3D12GraphicsCommandList* cmd, int slot) {
                                     bool any = fade && g_fades.Record(cmd, slot, fade_steps);
                                     if (!data->tree_jobs.empty()) any = g_wind.RecordTreeJobs(cmd, data->tree_jobs) || any;
                                     if (skin) any = g_skin.RecordJobs(cmd, slot, data->skin_jobs) || any;
                                     return any;
                                   });
    if (fade) g_fades.Submitted(ran);
    if (ran == 0 && jobs) {
      if (skin) ++g_npc_counts.patch;
      static std::atomic<bool> warned{false};
      if (!warned.exchange(true))
        Log(reshade::log::level::warning, "The tree wind and NPC patches could not run before a command list: the "
                                          "motion vectors of its trees and characters can be wrong.");
    }
  }
  if (data != nullptr && data->scene_valid) g_jitter_check.SubmitScene(data->scene.jitter_ndc_x, data->scene.jitter_ndc_y);
  if (data != nullptr && data->has_taa) {
    g_jitter_check.SubmitTaa(data->jitter, g_frame.load());
    g_fades.EndFrame();
  }
  if (g_config.render_scale >= 1.0f) return;
  if (data == nullptr || !data->signed_) return;
  std::lock_guard lock(g_kinds_mutex);
  // Counted only while the passes after the TAA are corrected: with DLSS off (F9) none are, on purpose.
  if (!data->dual && data->post_fix != g_frame_taa_submitted && !data->has_taa && !data->has_ui && g_post_fix &&
      DlssEnabled() && g_last_out_width.load() != 0) {
    ++(g_frame_taa_submitted ? g_unhandled_after : g_unhandled_before);
    NoteSurpriseLocked(*data, g_frame_taa_submitted);
  }
  if (data->dual && g_predicates.mapped != nullptr) {
    const bool after = g_frame_taa_submitted;
    g_predicates.mapped[data->pred_slot] = after ? 1 : 0;
    if (after) {
      ++g_dual_after;
      device* const dev = cmd_list->get_device();
      for (const PendingEdit& e : data->edits) {
        void* mapped = nullptr;
        if (!dev->map_buffer_region(e.buffer, e.offset, e.count * 4, map_access::read_write, &mapped)) continue;
        if (!ApplyPendingEdit(mapped, e)) ++g_edits_dropped;
        dev->unmap_buffer_region(e.buffer);
      }
    }
  }
  g_frame_lists.emplace_back(data->signature, g_frame_taa_submitted);
  if (g_passlog_frame.load() != 0 && g_passlog_frame.load() == g_frame.load()) {
    const int state = KindState(data->signature);
    char text[160];
    std::snprintf(text, sizeof(text), "submit list %04llx sig %04llx kind %d %s%s first target %04llx",
                  static_cast<unsigned long long>(reinterpret_cast<uintptr_t>(cmd_list) & 0xFFFF),
                  static_cast<unsigned long long>(data->signature & 0xFFFF), state,
                  g_frame_taa_submitted ? "after the TAA" : "before the TAA", data->has_taa ? " (has the TAA)" : "",
                  static_cast<unsigned long long>((data->first_target >> 4) & 0xFFFF));
    std::lock_guard passlog_lock(g_passlog_mutex);
    g_passlog.push_back(text);
  }
  if (data->has_taa) g_frame_taa_submitted = true;
  // The UI composite ends the frame. The game submits some of the next frame's lists (scene particles among them)
  // before it presents, so ending the frame at present counted those as post-processing.
  if (data->has_ui) {
    LearnListKindsLocked();
    g_frame_closed_by_ui = true;
  }
}

std::string KindName(uint64_t signature) {
  std::lock_guard lock(g_kind_names_mutex);
  const auto it = g_kind_names.find(signature);
  char id[24];
  std::snprintf(id, sizeof(id), " %04llx", static_cast<unsigned long long>(signature & 0xFFFF));
  return (it == g_kind_names.end() ? std::string("?") : it->second) + id;
}

// A list drawn on the unexpected side of the TAA (not decided at submission): logged per kind the first time and
// then at most every 600 frames, 400 lines in all.
void NoteSurpriseLocked(const CmdData& data, bool after) {
  Surprise& s = g_surprises[data.signature];
  ++(after ? s.after : s.before);
  s.state = data.kind_state;
  const uint64_t frame = g_frame.load();
  if (g_surprise_lines >= 400 || (s.last_log != 0 && frame - s.last_log < 600)) return;
  s.last_log = frame;
  ++g_surprise_lines;
  Log(reshade::log::level::info, "Unexpected side: " + KindName(data.signature) + " (state " +
                                     std::to_string(data.kind_state) + " when recorded) drawn " +
                                     (after ? "uncorrected after the TAA" : "corrected before the TAA") + ", frame " +
                                     std::to_string(frame) + " (" + std::to_string(s.after) + " after, " +
                                     std::to_string(s.before) + " before so far)");
}

// Learns the list kinds collected since the last frame end if they had a TAA; the caller holds g_kinds_mutex.
void LearnListKindsLocked() {
  if (g_frame_taa_submitted) {
    for (const auto& [signature, after] : g_frame_lists) {
      ListKind& kind = g_list_kinds[signature];
      kind.history = (kind.history << 1) | (after ? 1u : 0u);
      kind.count = (std::min)(kind.count + 1, 64u);
      const int state = KindState(signature);
      if (state == 3 || state == 4) kind.mixed = true;
      if ((state == 3 || state == 4) && g_frame.load() - kind.last_log > 3600) {
        kind.last_log = g_frame.load();
        Log(reshade::log::level::info, "A command list kind (" + KindName(signature) + ") came both before and after "
                                       "the TAA; " + (state == 4 ? "mostly after: corrected." : "mostly before: not "
                                       "corrected."));
      }
    }
  }
  g_frame_lists.clear();
  g_frame_taa_submitted = false;
}

// At present: frames that ended at their UI composite were learned there, and the lists collected since belong to the
// next frame; other frames (menus, no UI composite) are learned here.
void LearnListKinds() {
  std::lock_guard lock(g_kinds_mutex);
  if (!g_frame_closed_by_ui) {
    LearnListKindsLocked();
    return;
  }
  g_frame_closed_by_ui = false;
  if (!g_frame_lists.empty() && g_early_list_frames++ == 0)
    Log(reshade::log::level::info, std::to_string(g_frame_lists.size()) +
                                       " command lists of the next frame came before present; they count as before "
                                       "the TAA.");
}

// The registers a pipeline's shaders read, for the pass log: "vs b0 b8 ps b8 t1 t27".
std::string RegisterText(uint64_t pipeline) {
  std::string text;
  for (const auto& [stage, name] :
       {std::pair{shader_stage::vertex, " vs"}, {shader_stage::pixel, " ps"}, {shader_stage::compute, " cs"}}) {
    const erdlss::ShaderRegisters r = RegistersOf(pipeline, stage);
    if (r.known) text += name;
    for (uint32_t i = 0; i < 32; ++i)
      if (r.HasConstants(i)) text += " b" + std::to_string(i);
    for (uint32_t i = 0; i < 64; ++i)
      if (r.textures >> i & 1) text += " t" + std::to_string(i);
  }
  return text;
}

// Every draw of the frame but the materials nothing here changes, with its command list and thread, whether it follows an
// upscaled TAA in its command list (corrected), its viewport and targets as the game set them, and what its shaders read.
void LogPass(command_list* cmd_list, const CmdData& data, bool indirect = false, bool expanded = false) {
  if (g_passlog_frame.load() != g_frame.load()) return;
  std::string name = data.pass == Pass::kTaa ? "TempAA" : PipelineName(data.current.handle);
  if (name.empty()) {
    if (!indirect && !data.post_fix && data.pass == Pass::kOther) return;
    std::shared_lock lock(g_material_mutex);
    if (const auto it = g_material_vs.find(data.current.handle); it != g_material_vs.end()) name = it->second.name;
  }
  device* const dev = cmd_list->get_device();
  auto* const state = cmd_list->get_private_data<state_tracking>();
  char text[448];
  float vw = 0, vh = 0;
  uint32_t rw = 0, rh = 0, dw = 0, dh = 0;
  if (state != nullptr) {
    if (!state->viewports.empty()) vw = state->viewports[0].width, vh = state->viewports[0].height;
    if (!state->render_targets.empty() && state->render_targets[0] != 0) {
      const resource_desc d = dev->get_resource_desc(dev->get_resource_from_view(state->render_targets[0]));
      rw = d.texture.width, rh = d.texture.height;
    }
    if (state->depth_stencil != 0) {
      const resource_desc d = dev->get_resource_desc(dev->get_resource_from_view(state->depth_stencil));
      dw = d.texture.width, dh = d.texture.height;
    }
  }
  uint64_t target = 0, depth = 0;
  if (state != nullptr) {
    if (!state->render_targets.empty() && state->render_targets[0] != 0)
      target = dev->get_resource_from_view(state->render_targets[0]).handle;
    if (state->depth_stencil != 0) depth = dev->get_resource_from_view(state->depth_stencil).handle;
  }
  int kind = 0;
  {
    std::lock_guard kinds_lock(g_kinds_mutex);
    kind = KindState(data.signature);
  }
  char ids[96];
  std::snprintf(ids, sizeof(ids), "  sig %04llx kind %d tgt %04llx%s dsv %04llx",
                static_cast<unsigned long long>(data.signature & 0xFFFF), kind,
                static_cast<unsigned long long>((target >> 4) & 0xFFFF), target == g_taa_source.load() ? "*" : " ",
                static_cast<unsigned long long>((depth >> 4) & 0xFFFF));
  std::snprintf(text, sizeof(text), "list %04llx thread %5lu %s %-44s viewport %.0fx%.0f  target %ux%u  depth %ux%u%s",
                static_cast<unsigned long long>(reinterpret_cast<uintptr_t>(cmd_list) & 0xFFFF), GetCurrentThreadId(),
                data.post_fix ? "fix" : "   ", name.c_str(), vw, vh, rw, rh, dw, dh, ids);
  rect sc = {};
  if (state && !state->scissor_rects.empty()) sc = state->scissor_rects[0];
  char tail[128];
  std::snprintf(tail, sizeof(tail), "  scissor %d,%d-%d,%d%s%s", sc.left, sc.top, sc.right, sc.bottom,
                data.dual ? " dual" : "", expanded ? " indirect expanded to target" : indirect ? " indirect" : "");
  // OnExecuteCommandList takes the kind lock before the log lock. Never do the reverse here.
  std::lock_guard lock(g_passlog_mutex);
  if (g_passlog_frame.load() == g_frame.load())
    g_passlog.emplace_back(std::string(text) + tail + "  reads" + RegisterText(data.current.handle));
}

// Rain and falling particles are issued with ExecuteIndirect. ReShade's D3D12 event does not
// include the signature or count buffer, so leave the original GPU command intact. These specific
// effects draw onto the full scene after TAA, and can be the first draw in their command list.
bool IsWeatherDraw(std::string_view name) {
  return name == "PS_VFX_SingleTextureCheapAboveShadow" || name == "PS_VFX_SingleTextureCheapGlowAboveShadow";
}

bool WeatherViewport(const CmdData& data, const viewport& vp, const rect& sc, uint32_t width, uint32_t height) {
  if (!data.post_fix || (data.has_taa && !data.dlss_applied) || (data.kind_state != 0 && data.kind_state != 2) ||
      width != data.out_width || height != data.out_height || !width || !height ||
      vp.x != 0 || vp.y != 0 || sc.left != 0 || sc.top != 0 ||
      !IsShare(data.post_scale[0]) || !IsShare(data.post_scale[1]))
    return false;
  const float w = std::round(width * data.post_scale[0]), h = std::round(height * data.post_scale[1]);
  return std::fabs(vp.width - w) <= 1 && std::fabs(vp.height - h) <= 1 &&
         ((std::fabs(sc.right - w) <= 1 && std::fabs(sc.bottom - h) <= 1) ||
          (sc.right == static_cast<int>(width) && sc.bottom == static_cast<int>(height)));
}

// ReShade tracks the game's own binds. Restore its latest values before any other graphics
// draw on this list, including when the game changed just one of the two in between.
void RestoreIndirectViewport(command_list* cmd_list, CmdData& data) {
  if (!data.indirect_viewport) return;
  data.indirect_viewport = false;
  const auto* state = cmd_list->get_private_data<state_tracking>();
  if (!state) return;
  if (!state->viewports.empty())
    cmd_list->bind_viewports(0, static_cast<uint32_t>(state->viewports.size()), state->viewports.data());
  if (!state->scissor_rects.empty())
    cmd_list->bind_scissor_rects(0, static_cast<uint32_t>(state->scissor_rects.size()), state->scissor_rects.data());
}

std::atomic<bool> g_indirect_fx{true};
std::atomic<uint64_t> g_weather_draws{0};

bool ExpandWeatherDraw(command_list* cmd_list, CmdData& data) {
  if (!g_indirect_fx || !DlssEnabled() || g_config.render_scale >= 1.0f || !g_post_fix ||
      !IsWeatherDraw(PipelineName(data.current.handle)))
    return false;
  const auto* state = cmd_list->get_private_data<state_tracking>();
  if (!state || state->viewports.size() != 1 || state->scissor_rects.size() != 1 ||
      state->render_targets.empty() || state->render_targets[0] == 0) return false;
  auto* dev = cmd_list->get_device();
  const resource target = dev->get_resource_from_view(state->render_targets[0]);
  if (!target.handle || target.handle != g_taa_source.load()) return false;
  SignList(cmd_list, data, true);
  const auto td = dev->get_resource_desc(target);
  const auto vp = state->viewports[0];
  if (!WeatherViewport(data, vp, state->scissor_rects[0], td.texture.width, td.texture.height)) return false;

  // No edits to shared particle buffers or to the simulation dispatch are needed.
  const viewport full = {0, 0, static_cast<float>(td.texture.width), static_cast<float>(td.texture.height),
                         vp.min_depth, vp.max_depth};
  const rect sc = {0, 0, static_cast<int32_t>(td.texture.width), static_cast<int32_t>(td.texture.height)};
  cmd_list->bind_viewports(0, 1, &full);
  cmd_list->bind_scissor_rects(0, 1, &sc);
  data.indirect_viewport = true;
  ++g_weather_draws;
  return true;
}

bool OnIndirect(command_list* cmd_list, indirect_command, resource, uint64_t, uint32_t, uint32_t) {
  auto* const data = cmd_list->get_private_data<CmdData>();
  if (!data) return false;
  RestoreIndirectViewport(cmd_list, *data);
  WatchLight(cmd_list, *data, false, 0, 1);  // the draw count is on the GPU
  const bool expanded = ExpandWeatherDraw(cmd_list, *data);
  if (g_passlog_frame.load() != 0) LogPass(cmd_list, *data, true, expanded);
  return false;
}

// --- Water reflections (water_ssr.hpp) ---------------------------------------------------------------------

bool ReadBoundConstants(command_list* cmd_list, shader_stage stage, uint32_t reg, uint32_t offset, void* out,
                        uint32_t size);

bool SsrWanted() { return g_config.water_reflections && DlssEnabled() && g_config.render_scale < 0.99f; }

// The water's reflection passes and lit draws come before the TAA: they run in lists before it and in lists decided
// at submission (`dual`), which nearly always land before it. The water's lit draws sometimes record in a list whose
// kind (its first draw, often a particle effect) also comes after the TAA; skipped there, that frame's water showed
// the engine's coarse reflection, and the water flickered between the two (most while running through it).
bool BeforeTaaList(const CmdData& data) { return !data.post_fix || data.dual; }

void SsrMiss(const std::string& what) {
  if (g_ssr_misses++ < 4) Log(reshade::log::level::warning, "Water reflections: " + what);
}

bool IsReflectionTexture(device* dev, resource res) {
  if (res == 0) return false;
  const resource_desc d = dev->get_resource_desc(res);
  return d.texture.format == format::r16g16b16a16_float && d.texture.levels == erdlss::WaterSsr::kMips;
}

// Points shader register `reg` of `stage` at `srv` (a descriptor in a non-shader-visible heap) for the coming draw.
// The game gives every draw its own copies of the descriptor tables it sets, from a ring that wraps within a frame
// (tools/rdc_descslots.py on er117_scale67_f2898.rdc: no other event reads the SSR draws' slots), so the write
// reaches this draw only, and the game writes the slot anew when the ring comes round.
bool RedirectShaderResource(command_list* cmd_list, shader_stage stage, uint32_t reg,
                            D3D12_CPU_DESCRIPTOR_HANDLE srv) {
  device* const dev = cmd_list->get_device();
  auto* const state = cmd_list->get_private_data<state_tracking>();
  auto* const descriptors = dev->get_private_data<erdlss::Descriptors>();
  if (state == nullptr || descriptors == nullptr) return false;
  const auto it = state->descriptor_tables.find(shader_stage::all_graphics);
  if (it == state->descriptor_tables.end()) return false;
  descriptor_heap heap = {0};
  uint32_t offset = 0;
  if (!descriptors->Find(dev, it->second.first, it->second.second, stage, RegisterKind::kShaderResource, reg, 0,
                         &heap, &offset))
    return false;
  // ReShade reports the game's own heap object, whose CPU handles are the real ones.
  auto* const h = reinterpret_cast<ID3D12DescriptorHeap*>(heap.handle);
  if (h == nullptr) return false;
  const D3D12_DESCRIPTOR_HEAP_DESC hd = h->GetDesc();
  if (hd.Type != D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV || offset >= hd.NumDescriptors) return false;
  auto* const native = reinterpret_cast<ID3D12Device*>(dev->get_native());
  D3D12_CPU_DESCRIPTOR_HANDLE dst = h->GetCPUDescriptorHandleForHeapStart();
  dst.ptr += static_cast<SIZE_T>(offset) *
             native->GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV);
  native->CopyDescriptorsSimple(1, dst, srv, D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV);
  return true;
}

// Puts the game's render targets, viewports and scissors back after the add-on drew into its own targets natively.
void RestoreTargets(command_list* cmd_list) {
  auto* const state = cmd_list->get_private_data<state_tracking>();
  cmd_list->bind_render_targets_and_depth_stencil(static_cast<uint32_t>(state->render_targets.size()),
                                                  state->render_targets.data(), state->depth_stencil);
  if (!state->viewports.empty())
    cmd_list->bind_viewports(0, static_cast<uint32_t>(state->viewports.size()), state->viewports.data());
  if (!state->scissor_rects.empty())
    cmd_list->bind_scissor_rects(0, static_cast<uint32_t>(state->scissor_rects.size()), state->scissor_rects.data());
}

// DepthScale2x2OutputDepth: remembers which full-size depth each half-size depth is made from. The SSR's comes from a
// copy of the main depth, which the add-on's depth pass reads instead.
void NoteHalfDepth(command_list* cmd_list) {
  auto* const state = cmd_list->get_private_data<state_tracking>();
  if (state == nullptr || state->depth_stencil == 0) return;
  device* const dev = cmd_list->get_device();
  std::lock_guard resource_lock(g_resource_cache_mutex);
  const resource source = BoundResource(cmd_list, shader_stage::pixel, 1);  // g_DepthTex
  const resource half = dev->get_resource_from_view(state->depth_stencil);
  if (source == 0 || half == 0) return;
  std::lock_guard lock(g_ssr_sources_mutex);
  g_ssr_depth_sources[half.handle] = source.handle;
}

// GXSsrConvertDepth, the chain's first draw: decides whether the chain runs in the add-on's textures and if so writes
// their depth inputs. The engine's own draw runs as well (nothing reads its result then).
void StartSsrChain(command_list* cmd_list, CmdData& data) {
  auto* const state = cmd_list->get_private_data<state_tracking>();
  if (!SsrWanted() || state == nullptr || state->render_targets.empty() || state->render_targets[0] == 0 ||
      state->viewports.empty()) {
    g_ssr_chain = false;
    return;
  }
  device* const dev = cmd_list->get_device();
  auto* const native = reinterpret_cast<ID3D12GraphicsCommandList*>(cmd_list->get_native());
  std::lock_guard resource_lock(g_resource_cache_mutex);
  bool chain = false;
  const resource linear = dev->get_resource_from_view(state->render_targets[0]);
  const resource half = BoundResource(cmd_list, shader_stage::pixel, 1);  // g_DepthTexture, the half-size depth
  uint64_t full = 0;
  {
    std::lock_guard lock(g_ssr_sources_mutex);
    const auto it = g_ssr_depth_sources.find(half.handle);
    if (it != g_ssr_depth_sources.end()) full = it->second;
  }
  // The screen percentage the water draws use (SC_DynamicResolution_ScreenPercentage), if this draw's viewport (the
  // share of the half-size target) agrees.
  const resource_desc ld = dev->get_resource_desc(linear);
  const auto ew = static_cast<float>(ld.texture.width), eh = static_cast<float>(ld.texture.height);
  // The engine's depth conversion uses cbPerScene.g_vDepthComputeParam (pixel b0, byte 272), the projection's depth
  // terms (scale, bias, 1 / bias, 0): -5.00679e-06, 0.0500673, 19.9731, 0 in er117_scale67_f2898.rdc, where
  // FC_MatrixProj holds the same. That buffer lives in GPU-only memory (a placed resource in a default heap), so the
  // terms come from the cbSceneParam the scene draws gave this frame (or the last).
  float px, py, depth_scale, depth_bias;
  {
    std::lock_guard lock(g_scene_mutex);
    px = g_scene.percentages[0];
    py = g_scene.percentages[1];
    depth_scale = g_scene.depth_scale;
    depth_bias = g_scene.depth_bias;
  }
  const viewport vp = state->viewports[0];
  if (!(std::fabs(ew * px - vp.width) <= 1.5f && std::fabs(eh * py - vp.height) <= 1.5f)) {
    px = vp.width / ew;
    py = vp.height / eh;
  }
  if (linear == 0 || full == 0) {
    SsrMiss("the depth inputs were not found");
  } else if (!(depth_bias > 0.0f) || !std::isfinite(depth_scale)) {
    SsrMiss("the scene's projection is not known yet");
  } else {
    const float depth_param[2] = {depth_scale, 1.0f / depth_bias};
    std::lock_guard lock(g_ssr_mutex);
    if (!g_water_ssr.ready() && !g_ssr_failed &&
        !g_water_ssr.Init(reinterpret_cast<ID3D12Device*>(dev->get_native()))) {
      g_ssr_failed = true;
      Log(reshade::log::level::error, "Water reflections unavailable: " + g_water_ssr.status());
    }
    const uint32_t old_width = g_water_ssr.width(), old_height = g_water_ssr.height();
    if (g_water_ssr.ready() && g_water_ssr.Prepare(ld.texture.width, ld.texture.height, px, py, g_frame.load())) {
      if (g_water_ssr.width() != old_width || g_water_ssr.height() != old_height) {
        char text[200];
        std::snprintf(text, sizeof(text),
                      "Water reflections: %ux%u in %ux%u textures (%.0f MB) instead of the engine's %ux%u at %.0f%%",
                      static_cast<unsigned>(std::lround(g_water_ssr.share_width())),
                      static_cast<unsigned>(std::lround(g_water_ssr.share_height())), g_water_ssr.width(),
                      g_water_ssr.height(), static_cast<double>(g_water_ssr.bytes()) / 1048576.0,
                      static_cast<unsigned>(vp.width), static_cast<unsigned>(vp.height), px * 100.0f);
        Log(reshade::log::level::info, text);
      }
      erdlss::Marker(native, L"ERDLSS water reflections");
      chain = g_water_ssr.ConvertDepth(native, reinterpret_cast<ID3D12Resource*>(full), depth_param);
      if (!chain) SsrMiss("the depth pass could not run");
    } else if (g_water_ssr.ready() && !g_water_ssr.sized()) {
      SsrMiss(g_water_ssr.status());
    }
  }
  if (chain) {
    RestoreTaaState(cmd_list, data);
    g_ssr_linear = linear.handle;
    g_ssr_chain_frame = g_frame.load();
    ++g_ssr_chains;
  }
  g_ssr_chain = chain;
}

// The water's reflection draws (M[...]_FwdSsr), drawn again into the add-on's textures. The engine's draw runs as well:
// it also writes the water's surface into the half-size depth, which later passes test against.
template <typename Draw>
void SsrWaterDraw(command_list* cmd_list, Draw draw) {
  // The previous frame's image the rays sample (g_PrevFrameTexture): all of it after SampleColor1 filled it whole
  // (CorrectPostPassImpl). SC_DynamicResolution_SecondaryScreenPercentage.zw (cbSceneParam, pixel b8, byte 1400)
  // scales its UV; the allocation belongs to the water draws alone (tools/rdc_cbbinds.py).
  const uint64_t full = g_ssr_prev_full.load(), frame = g_frame.load();
  if (full != 0 && full + 2 >= frame)
    EditBoundConstants(cmd_list, shader_stage::pixel, 8, 1392, 4, [](float* v) {
      if (!IsShare(v[2]) || !IsShare(v[3])) return false;
      v[2] = v[3] = 1.0f;
      return true;
    });
  if (!g_ssr_chain.load()) return;
  auto* const state = cmd_list->get_private_data<state_tracking>();
  device* const dev = cmd_list->get_device();
  if (state == nullptr || state->render_targets.empty() || state->render_targets[0] == 0) return;
  std::lock_guard resource_lock(g_resource_cache_mutex);
  const resource target = dev->get_resource_from_view(state->render_targets[0]);
  if (g_ssr_reflection.load() == 0 && IsReflectionTexture(dev, target)) g_ssr_reflection = target.handle;
  if (target.handle != g_ssr_reflection.load() ||
      BoundResource(cmd_list, shader_stage::pixel, 27).handle != g_ssr_linear.load()) {  // g_ConvertedDepthTexture
    SsrMiss("a water reflection draw with other targets or depth");
    return;
  }
  auto* const native = reinterpret_cast<ID3D12GraphicsCommandList*>(cmd_list->get_native());
  {
    std::lock_guard lock(g_ssr_mutex);
    if (!g_water_ssr.sized() ||
        !RedirectShaderResource(cmd_list, shader_stage::pixel, 27, g_water_ssr.LinearDepthSrv())) {
      SsrMiss("could not point a water reflection draw at the linear depth");
      return;
    }
    const viewport vp = state->viewports.empty() ? viewport{0, 0, 0, 0, 0, 1} : state->viewports[0];
    g_water_ssr.BeginWater(native, vp.min_depth, vp.max_depth);
    draw(native);
    g_water_ssr.EndWater(native);
  }
  RestoreTargets(cmd_list);
  ++g_ssr_water;
}

// The reflection's mips: GXSsrTexDownScale (mip k of the reflection from k - 1), then GXSsrTexBlur2 from the reflection
// into the blur texture and back, at mip k. Drawn into the add-on's textures instead of the engine's; true if so.
template <typename Draw>
bool SsrMipDraw(command_list* cmd_list, const CmdData& data, Draw draw) {
  using Target = erdlss::WaterSsr::Target;
  auto* const state = cmd_list->get_private_data<state_tracking>();
  if (!g_ssr_chain.load() || state == nullptr || state->render_targets.empty() || state->render_targets[0] == 0)
    return false;
  device* const dev = cmd_list->get_device();
  std::lock_guard resource_lock(g_resource_cache_mutex);
  const uint32_t mip = dev->get_resource_view_desc(state->render_targets[0]).texture.first_level;
  const resource target = dev->get_resource_from_view(state->render_targets[0]);
  const resource source = BoundResource(cmd_list, shader_stage::pixel, 11);  // g_PrevFrameTexture
  const bool blur_pass = data.pass == Pass::kSsrBlur;
  if (!blur_pass && g_ssr_reflection.load() == 0 && target == source && IsReflectionTexture(dev, target))
    g_ssr_reflection = target.handle;
  const uint64_t reflection = g_ssr_reflection.load();
  if (blur_pass && reflection != 0 && source.handle == reflection && target.handle != reflection &&
      IsReflectionTexture(dev, target))
    g_ssr_blur = target.handle;
  const uint64_t blur = g_ssr_blur.load();
  const auto which = [&](resource res, Target* out) {
    if (res.handle == reflection && reflection != 0) *out = Target::kReflection;
    else if (res.handle == blur && blur != 0) *out = Target::kBlur;
    else return false;
    return true;
  };
  Target to, from;
  if (!which(target, &to) || !which(source, &from) || mip == 0 || mip >= erdlss::WaterSsr::kMips) {
    SsrMiss("a reflection mip draw with unknown textures");
    return false;
  }
  auto* const native = reinterpret_cast<ID3D12GraphicsCommandList*>(cmd_list->get_native());
  {
    std::lock_guard lock(g_ssr_mutex);
    if (!g_water_ssr.sized()) return false;
    // cbMipGenerate (pixel b0): textureSize (byte 0), the engine's mip size; mipLvF (byte 20), the level read;
    // blurOffsetAndWeights[5] (byte 96: UV offset .xy, weight .z) in UV of the engine's mip. The add-on's mips are
    // larger: the same offsets in texels keep the blur as wide on the screen as at native, where the engine's mip is
    // the whole screen.
    if (blur_pass) {
      float size[2];
      if (!ReadBoundConstants(cmd_list, shader_stage::pixel, 0, 0, size, sizeof(size)) || size[0] < 1 ||
          size[1] < 1) {
        SsrMiss("the blur constants were not readable");
        return false;
      }
      const float sx = size[0] / static_cast<float>(g_water_ssr.MipWidth(mip));
      const float sy = size[1] / static_cast<float>(g_water_ssr.MipHeight(mip));
      const auto scale = [sx, sy](float* v, int count) {
        for (int i = 0; i < count; ++i) v[4 * i] *= sx, v[4 * i + 1] *= sy;
        return true;
      };
      EditBoundConstants(cmd_list, shader_stage::pixel, 0, 96, 16, [&](float* v) { return scale(v, 4); });
      EditBoundConstants(cmd_list, shader_stage::pixel, 0, 160, 4, [&](float* v) { return scale(v, 1); });
    }
    if (from == Target::kBlur)  // the add-on's blur texture has no top mip: its levels are the engine's mips - 1
      EditBoundConstants(cmd_list, shader_stage::pixel, 0, 20, 1, [](float* v) {
        v[0] -= 1.0f;
        return true;
      });
    if (!RedirectShaderResource(cmd_list, shader_stage::pixel, 11, g_water_ssr.Srv(from)) ||
        !g_water_ssr.BeginChain(native, to, mip)) {
      SsrMiss("could not draw a reflection mip into the add-on's textures");
      return false;
    }
    draw(native);
    g_water_ssr.EndChain(native, to, mip);
  }
  RestoreTargets(cmd_list);
  ++g_ssr_steps;
  return true;
}

// The forward pass: the water's lighting reads the reflection (g_RLRTexture, t44) at the scene's share; from the
// add-on's textures while their chain runs.
void SsrLitDraw(command_list* cmd_list, const CmdData& data) {
  const uint64_t reflection = g_ssr_reflection.load(), frame = g_frame.load(), chain = g_ssr_chain_frame.load();
  if (reflection == 0 || !g_ssr_chain.load() || chain == 0 || chain + 2 < frame) return;
  std::lock_guard resource_lock(g_resource_cache_mutex);
  if (BoundResource(cmd_list, shader_stage::pixel, 44).handle != reflection) return;
  std::lock_guard lock(g_ssr_mutex);
  if (g_water_ssr.sized() && RedirectShaderResource(cmd_list, shader_stage::pixel, 44,
                                                    g_water_ssr.Srv(erdlss::WaterSsr::Target::kReflection))) {
    ++g_ssr_lit;
    if (data.dual) ++g_ssr_lit_dual;
  }
}

// Work at the draws after the TAA: learning the buffers the stretch needs, the pass log, and the composite.
void OnPostPass(command_list* cmd_list, CmdData& data) {
  if (g_passlog_frame.load() != 0) LogPass(cmd_list, data);
  if (g_config.render_scale >= 1.0f || !DlssEnabled()) return;
  if (data.pass == Pass::kEmissiveGlow || data.pass == Pass::kDofCoc) {
    std::lock_guard resource_lock(g_resource_cache_mutex);
    device* const dev = cmd_list->get_device();
    for (uint32_t reg = 0; reg < 4; ++reg) {
      const resource r = BoundResource(cmd_list, shader_stage::pixel, reg);
      if (r == 0) continue;
      const resource_desc d = dev->get_resource_desc(r);
      const format typeless = format_to_typeless(d.texture.format);
      if (data.pass == Pass::kEmissiveGlow && d.texture.format == format::r11g11b10_float &&
          d.texture.width == g_render_width.load()) {
        g_emissive = r.handle;
        Watch(r.handle);
        break;
      }
      if (data.pass == Pass::kDofCoc && (typeless == format::r32_g8_typeless || typeless == format::r32_typeless)) {
        g_half_depth = r.handle;
        Watch(r.handle);
        break;
      }
    }
  }
  if (data.pass == Pass::kBlendUi && g_upscale_at_composite) FinishUpscale(cmd_list, data);
}

// The light of one of the game's environment-map zones (GXEnvMapRegion[Box]), drawn inside an occlusion query that nothing
// reads. Some seconds after loading, the zone around the camera can come out black or too dark for a few frames, in the game
// without the add-on too, although everything the draw reads is right then. Inside a query it never did (docs/recon.md, "The
// lighting of a frame"). Returns false if the game should draw it.
template <typename Draw>
bool ZoneDraw(command_list* cmd_list, Draw draw) {
  if (!g_config.light_zone_fix) return false;
  constexpr uint32_t kQueries = 256;
  ID3D12QueryHeap* heap = nullptr;
  uint32_t query = 0;
  {
    std::lock_guard lock(g_zone_mutex);
    if (g_zone_queries == nullptr) {
      const D3D12_QUERY_HEAP_DESC desc = {D3D12_QUERY_HEAP_TYPE_OCCLUSION, kQueries, 0};
      auto* const dev = reinterpret_cast<ID3D12Device*>(cmd_list->get_device()->get_native());
      if (FAILED(dev->CreateQueryHeap(&desc, IID_PPV_ARGS(&g_zone_queries)))) return false;
    }
    heap = g_zone_queries.Get();
    query = static_cast<uint32_t>(g_zone_draws++ % kQueries);
  }
  auto* const native = reinterpret_cast<ID3D12GraphicsCommandList*>(cmd_list->get_native());
  native->BeginQuery(heap, D3D12_QUERY_TYPE_OCCLUSION, query);
  draw(native);
  native->EndQuery(heap, D3D12_QUERY_TYPE_OCCLUSION, query);
  return true;
}

// The game's fade pattern, from the first draw of a list that reads it.
void OfferFadePattern(command_list* cmd_list, CmdData& data) {
  data.fade_offered = true;
  if (!g_fades.searching()) return;
  const resource texture = BoundResource(cmd_list, shader_stage::pixel, erdlss::FadePattern::kRegister);
  if (texture != 0) g_fades.Offer(reinterpret_cast<ID3D12Resource*>(texture.handle));
}

bool OnDrawIndexed(command_list* cmd_list, uint32_t index_count, uint32_t instance_count, uint32_t first_index,
                   int32_t vertex_offset, uint32_t first_instance) {
  auto* const data = cmd_list->get_private_data<CmdData>();
  if (data == nullptr) return false;
  RestoreIndirectViewport(cmd_list, *data);
  SignList(cmd_list, *data, true);
  ProfileWork(cmd_list, *data, 1);
  WatchLight(cmd_list, *data, false, index_count, instance_count);
  if (g_burst_armed.load()) CheckBurst(PipelineName(data->current.handle));
  if (data->fades && !data->fade_offered) OfferFadePattern(cmd_list, *data);
  const auto draw = [&](ID3D12GraphicsCommandList* native) {
    native->DrawIndexedInstanced(index_count, instance_count, first_index, vertex_offset, first_instance);
  };
  if (data->pass == Pass::kSsrWater && BeforeTaaList(*data)) SsrWaterDraw(cmd_list, draw);
  if (data->pass == Pass::kForward && BeforeTaaList(*data)) SsrLitDraw(cmd_list, *data);
  DrawFix fix;
  if (data->post_fix) CorrectPostPass(cmd_list, *data, false, &fix);
  OnPostPass(cmd_list, *data);
  if ((fix.viewport || fix.scissor) && DualDraw(cmd_list, *data, fix, draw)) return true;
  if (data->pass == Pass::kLightZone) return ZoneDraw(cmd_list, draw);
  if (data->pass == Pass::kBlendUi) return false;
  if (g_tree_end.load() != 0) TreeDumpDraw(cmd_list, *data, instance_count);
  if ((g_config.wind_motion || g_config.npc_motion) && g_wind_ready.load() &&
      g_wind.IsWindPipeline(data->current.handle)) {
    if (g_wind.IsSkinPipeline(data->current.handle)) {
      if (g_config.npc_motion && g_skin.ready() &&
          StreamSkinDraw(cmd_list, *data, index_count, instance_count, first_index, vertex_offset, first_instance))
        return true;  // drawn by the stream-output copy of the game's pipeline, after the previous pose
    } else if (g_config.wind_motion && (g_config.wind_mode == 0 || g_config.wind_trees) &&
               StreamWindDraw(cmd_list, *data, index_count, instance_count, first_index, vertex_offset,
                              first_instance)) {
      return true;  // drawn by the stream-output copy of the game's pipeline
    }
  }
  if (g_config.wind_motion && g_config.wind_prepass && g_port_ready.load() &&
      g_wind_port.IsReplaceable(data->current.handle) &&
      ReplaceWindDraw(cmd_list, *data, index_count, instance_count, first_index, vertex_offset, first_instance))
    return true;  // the grass prepass, drawn here with a pixel shader that also writes its motion
  if (g_config.wind_motion && g_port_ready.load() && g_wind_port.IsPortPipeline(data->current.handle) &&
      PortWindDraw(cmd_list, *data, index_count, instance_count, first_index, vertex_offset, first_instance))
    return true;  // drawn here, followed by its motion
  if (g_stats_remaining.load() > 0) CountMaterialDraw(cmd_list, *data, index_count, instance_count);
  if (data->pass == Pass::kToneMap) {
    if (!g_config.chromatic_aberration) RemoveChromaticAberration(cmd_list);
    return false;
  }
  // The velocity pass (the player's parts): their G-buffer draws keep the game's motion.
  if (data->pass == Pass::kScene && g_config.npc_motion && data->index_va != 0)
    NoteVelocityPart(PartKey(data->index_va, first_index, index_count));
  if (data->pass != Pass::kScene || data->scene_valid || data->scene_attempts >= 8) return false;
  ++data->scene_attempts;
  SceneParams scene;
  if (!ReadSceneParams(cmd_list, &scene)) return false;
  // Other cameras (shadows, probes) use other sizes; once the TAA size is known, only accept matching ones (the full
  // size or, with dynamic resolution, possibly the render size).
  const uint32_t w = g_render_width.load(), h = g_render_height.load();
  const uint32_t iw = g_input_width.load(), ih = g_input_height.load();
  if (w != 0 && !(scene.width == static_cast<float>(w) && scene.height == static_cast<float>(h)) &&
      !(scene.width == static_cast<float>(iw) && scene.height == static_cast<float>(ih)))
    return false;
  // The size alone is not enough: at 50% the main camera renders at 1920x1080, the size of a half-resolution
  // camera at 4K, and its jitter in DLSS made the image jump a few times a second in some places. The main camera
  // draws into the main depth buffer (the one the motion prep pass reads), other cameras into their own.
  if (const uint64_t main_depth = g_depth.load(); main_depth != 0) {
    auto* const state = cmd_list->get_private_data<state_tracking>();
    const uint64_t bound = state != nullptr && state->depth_stencil != 0
                               ? cmd_list->get_device()->get_resource_from_view(state->depth_stencil).handle
                               : 0;
    // Safety net: if nothing passed for 30 frames, the main camera draws elsewhere after all; accept and say so.
    if (bound != main_depth) {
      if (g_frame.load() - g_scene_accept_frame.load() < 30) {
        ++g_scene_rejected;
        return false;
      }
      static std::atomic<bool> logged{false};
      if (!logged.exchange(true))
        Log(reshade::log::level::warning, "No scene constants from draws into the main depth buffer for 30 frames; "
                                          "accepting them by size alone.");
    }
  }
  g_scene_accept_frame = g_frame.load();
  data->scene = scene;
  data->scene_valid = true;
  std::lock_guard lock(g_scene_mutex);
  g_scene = scene;
  LogSceneResolution(cmd_list, scene);
  return false;
}

// Reads `size` bytes at `offset` of the constant buffer bound to `reg` of `stage` (constant buffers live in upload
// memory the CPU can read).
bool ReadBoundConstants(command_list* cmd_list, shader_stage stage, uint32_t reg, uint32_t offset, void* out,
                        uint32_t size) {
  device* const dev = cmd_list->get_device();
  auto* const state = cmd_list->get_private_data<state_tracking>();
  auto* const descriptors = dev->get_private_data<erdlss::Descriptors>();
  if (state == nullptr || descriptors == nullptr) return false;
  const auto it = state->descriptor_tables.find(shader_stage::all_graphics);
  if (it == state->descriptor_tables.end()) return false;
  descriptor_heap heap = {0};
  uint32_t slot = 0;
  if (!descriptors->Find(dev, it->second.first, it->second.second, stage, RegisterKind::kConstantBuffer, reg, 0,
                         &heap, &slot))
    return false;
  const buffer_range range = descriptors->Buffer(heap, slot);
  if (range.buffer == 0 || range.size < offset + size) return false;
  void* mapped = nullptr;
  if (!dev->map_buffer_region(range.buffer, range.offset + offset, size, map_access::read_only, &mapped)) return false;
  std::memcpy(out, mapped, size);
  dev->unmap_buffer_region(range.buffer);
  return true;
}

// CB_AA's screen percentages (pixel b0, byte 240) and cbPostProcessCommon's (pixel b4, byte 0). `screen` receives
// g_vScreenPercentage, the share of the targets the scene was rendered into; it stays 1 when unreadable. Returns
// whether the constants could be read.
bool ObserveTaaResolution(command_list* cmd_list, float screen[2]) {
  float aa[8], post[4];
  if (!ReadBoundConstants(cmd_list, shader_stage::pixel, 0, 240, aa, sizeof(aa)) ||
      !ReadBoundConstants(cmd_list, shader_stage::pixel, 4, 0, post, sizeof(post)))
    return false;
  screen[0] = aa[0];
  screen[1] = aa[1];
  return true;
}

// Ray Reconstruction's guides, drawn at the sun light pass from the G-buffer it reads: GBuffer0 at t0, the depth at
// t1, GBuffer1 at t3, GBuffer2 at t4, and cbLightAccParam at b0 (g_InvProjMatrix at byte 0, g_CameraMatrix at 128).
// Only the main camera's pass: its target is the output size.
void MakeRrGuides(command_list* cmd_list, CmdData& data) {
  auto* const state = cmd_list->get_private_data<state_tracking>();
  device* const dev = cmd_list->get_device();
  if (state == nullptr || state->viewports.empty() || state->render_targets.empty() || state->render_targets[0] == 0)
    return;
  const resource_desc td = dev->get_resource_desc(dev->get_resource_from_view(state->render_targets[0]));
  if (td.texture.width != g_render_width.load() || td.texture.height != g_render_height.load()) return;
  if (!g_rr_guides.ready() && !g_rr_guides_failed &&
      !g_rr_guides.Init(reinterpret_cast<ID3D12Device*>(dev->get_native()))) {
    g_rr_guides_failed = true;
    Log(reshade::log::level::error, "Ray Reconstruction guides unavailable: " + g_rr_guides.status());
  }
  if (g_rr_guides_failed) return;
  erdlss::GuideInputs in;
  in.gbuffer0 = reinterpret_cast<ID3D12Resource*>(BoundResource(cmd_list, shader_stage::pixel, 0).handle);
  in.depth = reinterpret_cast<ID3D12Resource*>(BoundResource(cmd_list, shader_stage::pixel, 1).handle);
  in.gbuffer1 = reinterpret_cast<ID3D12Resource*>(BoundResource(cmd_list, shader_stage::pixel, 3).handle);
  in.gbuffer2 = reinterpret_cast<ID3D12Resource*>(BoundResource(cmd_list, shader_stage::pixel, 4).handle);
  bool have_proj = false, have_camera = false;
  EditBoundConstants(cmd_list, shader_stage::pixel, 0, 0, 16, [&](float* v) {
    std::memcpy(in.inv_proj, v, sizeof(in.inv_proj));
    have_proj = true;
    return false;
  });
  EditBoundConstants(cmd_list, shader_stage::pixel, 0, 128, 12, [&](float* v) {
    std::memcpy(in.camera, v, sizeof(in.camera));
    have_camera = true;
    return false;
  });
  in.width = static_cast<uint32_t>(state->viewports[0].width);
  in.height = static_cast<uint32_t>(state->viewports[0].height);
  if (!have_proj || !have_camera) return;
  if (!g_rr_guides.Run(reinterpret_cast<ID3D12GraphicsCommandList*>(cmd_list->get_native()), in, td.texture.width,
                       td.texture.height))
    return;
  data.guide_extent = GuideExtent(in.width, in.height);
  g_guide_extent = data.guide_extent;
  g_guides_frame = g_frame.load();
  ++g_guides_runs;
  RestoreTaaState(cmd_list, data);
}

// The AO chain's upscale, replaced while RR gets raw AO: the game binds the full-size depth at t0 and the half-size AO
// at t1 (x = AO, yzw = packed depth), cbSSAOParam at b0, cbSSAOParam2 at b2 and cbPostProcessCommon at b4.
int RawMode();  // with the ray tracing switches further down


std::atomic<uint64_t> g_ao_upscales{0};

// The rays only reach the surroundings of the camera. Past them the game uses its screen-space AO: the half-size pass
// (ScreenSpaceAO2_WithNormal and its variants) mixes the two by distance (cbSSAOParam2 at b2: g_mInvProj at byte 0;
// g_vExternalBlendParam at 288: where the change starts, and over how many meters). Our AO replaces the upscale of that, so it has to
// make the same change, at the render size (ao_upscale.hlsl): up to 0.4.6 nothing far away had any AO under Ray Reconstruction. From
// the start of the change on, the half-size pass is to hold the screen-space AO alone, since the ray traced AO it would mix in is no
// longer traced. With SSAO off in the game's menu that pass does not run (CopyExternalAOTexture does), and ours is all there is.
constexpr float kNoBlend = 1e-4f;       // meters
std::atomic<bool> g_rt_far_ao{true};    // remote "rtfarao on|off"
std::atomic<uint64_t> g_rt_far_ao_draws{0}, g_rt_far_ao_unknown{0};
std::atomic<float> g_rt_far_ao_start{0.0f}, g_rt_far_ao_range{0.0f};

void SplitAo(command_list* cmd_list, AoBlend& blend) {
  blend = {};
  EditBoundConstants(cmd_list, shader_stage::pixel, 2, 0, 16, [&blend](float* v) {
    std::memcpy(blend.inv_proj, v, sizeof(blend.inv_proj));
    return false;
  });
  EditBoundConstants(cmd_list, shader_stage::pixel, 2, 288, 2, [&blend](float* v) {
    blend.start = v[0];
    blend.range = v[1];
    blend.known = std::isfinite(v[0]) && std::isfinite(v[1]) && blend.inv_proj[0] != 0.0f;
    if (!blend.known || v[1] <= kNoBlend) return false;
    v[1] = kNoBlend;
    return true;
  });
  g_rt_far_ao_start = blend.start;
  g_rt_far_ao_range = blend.range;
  if (!blend.known && ++g_rt_far_ao_unknown == 1)
    Log(reshade::log::level::warning, "Ambient occlusion: the game's change by distance was not readable, so far away there is none");
}

bool ReplaceAoUpscale(command_list* cmd_list, CmdData& data) {
  auto* const state = cmd_list->get_private_data<state_tracking>();
  device* const dev = cmd_list->get_device();
  if (state == nullptr || state->viewports.empty() || state->render_targets.empty() || state->render_targets[0] == 0)
    return false;
  if (!g_ao_upscale.ready() && !g_ao_upscale_failed &&
      !g_ao_upscale.Init(reinterpret_cast<ID3D12Device*>(dev->get_native()))) {
    g_ao_upscale_failed = true;
    Log(reshade::log::level::error, "AO at the render size unavailable: " + g_ao_upscale.status());
  }
  if (g_ao_upscale_failed) return false;
  erdlss::AoUpscaleInputs in;
  in.depth = reinterpret_cast<ID3D12Resource*>(BoundResource(cmd_list, shader_stage::pixel, 0).handle);
  in.src = reinterpret_cast<ID3D12Resource*>(BoundResource(cmd_list, shader_stage::pixel, 1).handle);
  in.target.ptr = static_cast<SIZE_T>(state->render_targets[0].handle);
  const viewport& vp = state->viewports[0];
  in.viewport = {vp.x, vp.y, vp.width, vp.height, vp.min_depth, vp.max_depth};
  bool ok = true;
  ok &= EditBoundConstants(cmd_list, shader_stage::pixel, 0, 0, 4, [&](float* v) {
    std::memcpy(in.depth_param, v, sizeof(in.depth_param));
    return false;
  }, nullptr) || in.depth_param[1] != 0.0f;
  EditBoundConstants(cmd_list, shader_stage::pixel, 2, 64, 4, [&](float* v) {
    std::memcpy(in.screen, v, sizeof(in.screen));
    return false;
  });
  EditBoundConstants(cmd_list, shader_stage::pixel, 4, 0, 2, [&](float* v) {
    std::memcpy(in.percentage, v, sizeof(in.percentage));
    return false;
  });
  in.frame = static_cast<uint32_t>(g_frame.load());
  if (OurAoActive()) {
    std::lock_guard lock(g_rt_ao_mutex);
    if (g_rt_ao_copy == 0 || g_rt_ao_copy_frame.load() != g_frame.load() + 1) return false;
    in.full = reinterpret_cast<ID3D12Resource*>(g_rt_ao_copy.handle);
    in.full_format =
        static_cast<DXGI_FORMAT>(format_to_default_typed(dev->get_resource_desc(g_rt_ao_copy).texture.format));
    if (const AoBlend& blend = data.ao_blend; blend.known) {
      in.blend[0] = blend.start;
      in.blend[1] = (std::max)(blend.range, kNoBlend);
      std::memcpy(in.inv_proj, blend.inv_proj, sizeof(in.inv_proj));
      if (++g_rt_far_ao_draws == 1) {
        char line[160];
        std::snprintf(line, sizeof(line), "Ambient occlusion: our rays up to %.0f m, the game's screen-space AO from %.0f m on",
                      blend.start + blend.range, blend.start);
        Log(reshade::log::level::info, line);
      }
    }
  }
  if (!ok || in.screen[2] == 0.0f || dev->get_resource_desc(dev->get_resource_from_view(state->render_targets[0]))
                                          .texture.format != format::r8_unorm)
    return false;
  if (!g_ao_upscale.Run(reinterpret_cast<ID3D12GraphicsCommandList*>(cmd_list->get_native()), in)) return false;
  ++g_ao_upscales;
  RestoreTaaState(cmd_list, data);
  return true;
}

// The game's motion blur ran in the last second (the first frame after it is turned on keeps the camera's motion).
bool BlurRunning() {
  const uint64_t last = g_blur_frame.load();
  return last != 0 && g_frame.load() - last < 60;
}

// Object-only motion blur: the camera pass's output, copied right after it draws (it draws here, then the copy).
bool CameraMotionDraw(command_list* cmd_list, uint32_t vertex_count, uint32_t instance_count, uint32_t first_vertex,
                      uint32_t first_instance) {
  auto* const state = cmd_list->get_private_data<state_tracking>();
  device* const dev = cmd_list->get_device();
  if (state == nullptr || state->render_targets.empty()) return false;
  const resource target = dev->get_resource_from_view(state->render_targets[0]);
  if (target == 0 || dev->get_resource_desc(target).texture.format != format::r16g16_float) return false;
  if (!g_object_blur.ready()) {
    if (g_object_blur_failed.load()) return false;
    if (!g_object_blur.Init(reinterpret_cast<ID3D12Device*>(dev->get_native()))) {
      g_object_blur_failed = true;
      Log(reshade::log::level::error, "Object motion blur unavailable: " + g_object_blur.status());
      return false;
    }
    Log(reshade::log::level::info, "Object motion blur on.");
  }
  auto* const native = reinterpret_cast<ID3D12GraphicsCommandList*>(cmd_list->get_native());
  native->DrawInstanced(vertex_count, instance_count, first_vertex, first_instance);
  g_object_blur.RecordCameraCopy(native, reinterpret_cast<ID3D12Resource*>(target.handle));
  return true;
}

// Object-only motion blur: at the TAA, the blur's motion texture (the motion prep's source) without the camera.
void ObjectBlurTransform(command_list* cmd_list, const CmdData& data) {
  std::lock_guard resource_lock(g_resource_cache_mutex);
  device* const dev = cmd_list->get_device();
  const resource full = BoundResource(cmd_list, shader_stage::pixel, 3);  // g_MoveTex
  const uint64_t blur_motion = g_motion_src.load();
  if (!g_object_blur.ready() || full == 0 || blur_motion == 0 || blur_motion == full.handle) return;
  const resource_usage usage = WatchedUsage(blur_motion);
  if (usage == resource_usage::undefined) return;
  SceneParams scene;
  if (data.scene_valid) {
    scene = data.scene;
  } else {
    std::lock_guard lock(g_scene_mutex);
    scene = g_scene;
  }
  const resource_desc fd = dev->get_resource_desc(full);
  uint32_t width = fd.texture.width, height = fd.texture.height;
  if (scene.width >= 1.0f && scene.height >= 1.0f) {
    width = std::min(width, static_cast<uint32_t>(scene.width));
    height = std::min(height, static_cast<uint32_t>(scene.height));
  }
  if (g_object_blur.RecordTransform(reinterpret_cast<ID3D12GraphicsCommandList*>(cmd_list->get_native()),
                                    reinterpret_cast<ID3D12Resource*>(full.handle),
                                    reinterpret_cast<ID3D12Resource*>(blur_motion), ToD3D12(usage), width, height))
    RestoreTaaState(cmd_list, data);
}

// DLSS Frame Generation's UI inputs at the game's final composite (GXSimple_BlendUI: the UI layer UIScene over the
// finished scene, into the back buffer): the composite drawn once more without the UI into frame generation's own
// target, and the UI's alpha. The game's draw then follows as usual.
void CaptureUi(command_list* cmd_list, const CmdData& data, uint32_t vertex_count, uint32_t instance_count,
               uint32_t first_vertex, uint32_t first_instance) {
  auto* const state = cmd_list->get_private_data<state_tracking>();
  if (state == nullptr || state->render_targets.size() != 1 || state->render_targets[0] == 0) return;
  device* const dev = cmd_list->get_device();
  resource ui = {0};
  resource_usage usage = resource_usage::undefined;
  {
    std::lock_guard resource_lock(g_resource_cache_mutex);
    ui = BoundResource(cmd_list, shader_stage::pixel, 1);  // UIScene
    if (ui == 0) return;
    Watch(ui.handle);  // its state is known from the game's next barrier on
    usage = WatchedUsage(ui.handle);
  }
  const resource target = dev->get_resource_from_view(state->render_targets[0]);
  if (usage == resource_usage::undefined || target == 0) return;
  const resource_desc td = dev->get_resource_desc(target);
  const format view_format = dev->get_resource_view_desc(state->render_targets[0]).format;
  auto* const native = reinterpret_cast<ID3D12GraphicsCommandList*>(cmd_list->get_native());
  auto* const ui_texture = reinterpret_cast<ID3D12Resource*>(ui.handle);
  const D3D12_RESOURCE_STATES ui_state = ToD3D12(usage);
  D3D12_CPU_DESCRIPTOR_HANDLE hudless = {};
  if (!g_fg.BeginUi(native, ui_texture, ui_state, static_cast<DXGI_FORMAT>(view_format), td.texture.width,
                    td.texture.height, &hudless))
    return;
  RestoreState(cmd_list, data);
  const D3D12_CPU_DESCRIPTOR_HANDLE dsv = {static_cast<SIZE_T>(state->depth_stencil.handle)};
  native->OMSetRenderTargets(1, &hudless, FALSE, state->depth_stencil != 0 ? &dsv : nullptr);
  native->DrawInstanced(vertex_count, instance_count, first_vertex, first_instance);
  g_fg.EndUi(native, ui_texture, ui_state);
  RestoreTargets(cmd_list);
}

bool OnDraw(command_list* cmd_list, uint32_t vertex_count, uint32_t instance_count, uint32_t first_vertex,
            uint32_t first_instance) {
  auto* const data = cmd_list->get_private_data<CmdData>();
  if (data == nullptr) return false;
  RestoreIndirectViewport(cmd_list, *data);
  SignList(cmd_list, *data, true);
  ProfileWork(cmd_list, *data, 1);
  WatchLight(cmd_list, *data, false, vertex_count, instance_count);
  if (g_burst_armed.load()) CheckBurst(PipelineName(data->current.handle));
  if (data->fades && !data->fade_offered) OfferFadePattern(cmd_list, *data);
  const auto draw = [&](ID3D12GraphicsCommandList* native) {
    native->DrawInstanced(vertex_count, instance_count, first_vertex, first_instance);
  };
  if ((data->pass == Pass::kLightAmbient || data->pass == Pass::kLightSum) && g_light_watch.active())
    LightForReport(cmd_list, *data);
  // Object-only motion blur only while the game's motion blur runs (its passes are skipped when it is off).
  if (data->pass == Pass::kMotionBlur) g_blur_frame = g_frame.load();
  if (data->pass == Pass::kCameraMotion && g_config.object_blur && BlurRunning() &&
      CameraMotionDraw(cmd_list, vertex_count, instance_count, first_vertex, first_instance))
    return true;
  if (data->pass == Pass::kLightDir && DlssEnabled() && g_config.ray_reconstruction && g_nvidia_ready &&
      g_dlss.rr_available() && RayTracingActive())
    MakeRrGuides(cmd_list, *data);
  if (data->pass == Pass::kAoScreen && g_rt_far_ao.load() && OurAoActive()) SplitAo(cmd_list, data->ao_blend);
  if (data->pass == Pass::kAoReproj && RawMode() == 2 && !OurAoActive())
    EditBoundConstants(cmd_list, shader_stage::pixel, 2, 240, 1, [](float* v) {
      if (v[0] == 0.0f) return false;
      v[0] = 0.0f;  // g_vPrevFrameStrengh.x: no history
      return true;
    });
  if (data->pass == Pass::kAoUpscale && (RawMode() == 2 || OurAoActive()) && ReplaceAoUpscale(cmd_list, *data))
    return true;
  if (data->pass == Pass::kMotionPrep) {
    std::lock_guard resource_lock(g_resource_cache_mutex);
    data->depth = BoundResource(cmd_list, shader_stage::pixel, 0);       // g_StencilTexForCopy
    data->depth_copy = BoundResource(cmd_list, shader_stage::pixel, 2);  // g_DepthTex
    if (data->depth != 0) g_depth = data->depth.handle;
    if (data->depth_copy != 0) g_depth_copy = data->depth_copy.handle;
    if (g_config.render_scale < 1.0f || g_config.object_blur || g_config.frame_generation != 0) {
      // The scene's motion (g_MoveTex, R16G16_FLOAT), which the motion blur reads after the TAA. The depth buffers'
      // states are tracked from here on for the stretch and frame generation.
      for (uint32_t reg = 0; reg < 4; ++reg) {
        const resource r = BoundResource(cmd_list, shader_stage::pixel, reg);
        if (r != 0 && cmd_list->get_device()->get_resource_desc(r).texture.format == format::r16g16_float) {
          g_motion_src = r.handle;
          Watch(r.handle);
          break;
        }
      }
      Watch(data->depth.handle);
      Watch(data->depth_copy.handle);
    }
    return false;
  }
  if (BeforeTaaList(*data)) {
    if (data->pass == Pass::kDepthHalf && SsrWanted()) NoteHalfDepth(cmd_list);
    if (data->pass == Pass::kSsrConvert) StartSsrChain(cmd_list, *data);
    if ((data->pass == Pass::kSsrDown || data->pass == Pass::kSsrBlur) && SsrMipDraw(cmd_list, *data, draw)) return true;
  }
  if (data->pass == Pass::kTaa && vertex_count == 3 && instance_count == 1) {
    data->has_taa = true;
    data->wind_coverage = false;
    if (g_passlog_frame.load() != 0) LogPass(cmd_list, *data);
    float screen[2] = {1, 1};
    const bool screen_known = ObserveTaaResolution(cmd_list, screen);
    if ((g_config.wind_motion || g_config.npc_motion) && g_wind_ready.load()) ResolveWind(cmd_list, *data);
    if (g_config.wind_motion && g_port_ready.load()) MergeWind(cmd_list, *data);
    if (g_config.object_blur && BlurRunning()) ObjectBlurTransform(cmd_list, *data);  // before ReplaceTaa's stretch
    if (g_dump_remaining.load() > 0) DumpTaaInputs(cmd_list, screen);
    return ReplaceTaa(cmd_list, *data, screen, screen_known);
  }
  DrawFix fix;
  if (data->post_fix) CorrectPostPass(cmd_list, *data, false, &fix);
  if ((fix.viewport || fix.scissor) && DualDraw(cmd_list, *data, fix, draw)) {
    OnPostPass(cmd_list, *data);
    return true;
  }
  // Its target is the TAA's input, which already holds the image after a pass-through.
  if (data->pass == Pass::kSharpen && data->taa_passthrough) return true;
  if (data->pass == Pass::kSharpen && data->dlss_applied && vertex_count == 3 && instance_count == 1) {
    if (!g_config.game_sharpening) return SkipSharpen(cmd_list);
    SetSharpenStrength(cmd_list, g_config.sharpen_strength);
  }
  OnPostPass(cmd_list, *data);
  if (data->pass == Pass::kLightZone) return ZoneDraw(cmd_list, draw);
  if (data->pass == Pass::kToneMap && !g_config.chromatic_aberration) RemoveChromaticAberration(cmd_list);
  if (data->pass == Pass::kBlendUi && instance_count == 1 && g_fg.attached() && !g_upscale_at_composite)
    CaptureUi(cmd_list, *data, vertex_count, instance_count, first_vertex, first_instance);
  return false;
}

// Ray tracing (docs/raytracing.md; captures er117_rtmax_*). With the game's ray tracing on, every frame re-animates
// the swaying vegetation and the skinned characters in compute ("..._Animation" shaders) for the ray tracing scene and
// refits their bottom-level acceleration structures (about 200 refits, in groups: a few animation dispatches, then the
// refit), rebuilds the top level, traces two DispatchRays (AO at half size, shadows at full size; both follow the
// render scale) and denoises the shadows (GXRtPost_*: a temporal pass with 90% history, then a-trous filters).
// Preserve the game's animation and refit cadence. Skipping distant vegetation made leaf shadows
// jump even at a steady frame rate. Only the explicit diagnostic mask can bypass these calls.
std::atomic<uint32_t> g_rt_skip{0};         // remote "rtskip <mask>": 1 animation dispatches, 2 refits, 4 DispatchRays
std::atomic<float> g_rt_feedback{0.0f};     // remote "rtfeedback <weight>": the denoiser's history weight, 0 = game's
std::atomic<int> g_rt_constrain{-1};        // remote "rtconstrain 0|1|-1": its neighborhood clamp, -1 = game's (1)
// remote "rtraw on|off": the denoiser passes pass their input through (no history, no a-trous blend), so lighting
// gets the raw ray traced shadows and AO, as Ray Reconstruction wants them. rtskip 8 skips the denoiser dispatches
// altogether (their outputs keep the last values; for measuring their cost).
std::atomic<bool> g_rt_raw{false};
// remote "rrraw none|shadows|all": what the game's denoiser passes through while RR runs. The shadows are traced at
// the render size, the AO at half of it and upscaled afterwards, so raw AO reaches RR as 2x2 blocks of noise, which RR
// cannot tell from detail; "shadows" keeps the game's AO denoiser (the half-size pass and the a-trous filters). "all"
// also turns off the AO chain's own temporal pass (ScreenSpaceAO2_SeparatedReProj: g_vPrevFrameStrengh.x, the
// history weight, at cbSSAOParam2 byte 240) and replaces its upscale with a stochastic one (ao_upscale.hlsl). In
// grass the 4 half-size neighbors differ strongly, so picking one at random is noise of its own that more AO rays
// do not remove: "shadows" is the default until the AO is traced at full size (docs/raytracing.md).
std::atomic<int> g_rr_raw_mode{1};
int RawMode() { return g_rt_raw.load() ? 2 : RrProcessingActive() ? g_rr_raw_mode.load() : 0; }
bool RawDenoise() { return RawMode() != 0; }
std::atomic<uint64_t> g_rt_anim{0}, g_rt_refits{0}, g_rt_skipped{0}, g_rt_rays{0}, g_rt_tlas{0}, g_rt_edits{0};
std::atomic<uint64_t> g_rt_denoise{0};    // denoiser dispatches seen
std::atomic<uint64_t> g_rt_edit_fail[7];  // where the denoiser edit stopped (EditBoundConstants `step`)

// ReShade API 21 reports the ray generation record by GPU address. Track the game's
// upload buffers for shader table lookups without reading back the instance list.
struct UploadBuffer {
  uint64_t address = 0, size = 0;
  resource buffer = {0};
};
std::mutex g_upload_mutex;
std::vector<UploadBuffer> g_upload_buffers;

void OnInitResource(device* dev, const resource_desc& desc, const subresource_data*, resource_usage, resource res) {
  if (dev != g_device) return;
  if (desc.type != resource_type::buffer || desc.heap != memory_heap::upload || desc.buffer.size < (64u << 10))
    return;
  auto* const native = reinterpret_cast<ID3D12Resource*>(res.handle);
  if (native == nullptr) return;
  std::lock_guard lock(g_upload_mutex);
  g_upload_buffers.push_back({native->GetGPUVirtualAddress(), desc.buffer.size, res});
}

void OnDestroyResource(device* dev, resource res) {
  if (dev != g_device) return;
  {
    std::lock_guard lock(g_upload_mutex);
    std::erase_if(g_upload_buffers, [res](const UploadBuffer& b) { return b.buffer == res; });
  }
  if (res == 0) return;
  g_light_watch.Forget(res.handle);
  g_fades.Forget(reinterpret_cast<ID3D12Resource*>(res.handle));
  std::lock_guard lock(g_resource_cache_mutex);
  bool invalidated = false;
  for (auto* cached : {&g_depth, &g_depth_copy, &g_motion_src, &g_emissive, &g_half_depth, &g_taa_source}) {
    uint64_t expected = res.handle;
    invalidated |= cached->compare_exchange_strong(expected, 0);
  }
  for (Watched& w : g_watched) {
    if (w.res.load() == res.handle) {
      w.res = 0;
      w.usage = 0;
    }
  }
  bool ssr = false;
  for (auto* cached : {&g_ssr_reflection, &g_ssr_blur, &g_ssr_linear}) {
    uint64_t expected = res.handle;
    ssr |= cached->compare_exchange_strong(expected, 0);
  }
  if (ssr) g_ssr_chain = false;
  {
    std::lock_guard sources_lock(g_ssr_sources_mutex);
    std::erase_if(g_ssr_depth_sources, [res](const auto& entry) {
      return entry.first == res.handle || entry.second == res.handle;
    });
  }
  if (invalidated) {
    g_rr_active = false;
    g_reset = true;
  }
}

// The buffer and offset of `size` bytes at `buffer`/`offset` as ReShade passed them, or false.
bool ResolveUpload(resource* buffer, uint64_t* offset, uint64_t size) {
  if (!*offset || !size) return false;
  std::lock_guard lock(g_upload_mutex);
  for (const UploadBuffer& b : g_upload_buffers)
    if (b.address && *offset >= b.address && size <= b.size && *offset - b.address <= b.size - size) {
      *buffer = b.buffer;
      *offset -= b.address;
      return true;
    }
  return false;
}

bool OnDispatch(command_list* cmd_list, uint32_t groups_x, uint32_t groups_y, uint32_t groups_z) {
  auto* const data = cmd_list->get_private_data<CmdData>();
  if (data == nullptr) return false;
  SignList(cmd_list, *data, false);
  ProfileWork(cmd_list, *data, 2);
  WatchLight(cmd_list, *data, true, groups_x * groups_y * groups_z, 1);
  if (data->post_fix) CorrectPostPass(cmd_list, *data, true);
  const std::string name = PipelineName(data->current.handle);
  if (name.find("_Animation") != std::string::npos) {
    ++g_rt_anim;
    if (g_rt_skip.load() & 1) return true;
  } else if ((g_rt_skip.load() & 8) && name.rfind("GXRtPost_", 0) == 0) {
    return true;
  } else if (RawMode() == 2 && name == "GXRtPost_DenoiseATrousFilter") {
    // g_denoiseParam (b0): blendWeight at byte 136 (1 and 0.4 in the game's two passes); 0 keeps the input
    EditBoundConstants(cmd_list, shader_stage::compute, 0, 136, 1, [](float* v) {
      if (v[0] == 0.0f) return false;
      v[0] = 0.0f;
      return true;
    });
  } else if (name == "GXRtPost_VarianceGuidedShadow") {
    ++g_rt_denoise;
    // g_denoiseParam (b0) starts with TextureRect (uint2): the render size for the shadows, half of it for the AO.
    bool shadows = true;
    if (RawMode() == 1)
      EditBoundConstants(cmd_list, shader_stage::compute, 0, 0, 1, [&shadows](float* v) {
        uint32_t width = 0;
        std::memcpy(&width, v, sizeof(width));
        shadows = width + 4 >= g_input_width.load();
        return false;
      });
    const bool pass_raw = RawMode() == 2 || (RawMode() == 1 && shadows);
    const float weight = pass_raw ? 0.0001f : g_rt_feedback.load();
    const int constrain = pass_raw ? 0 : g_rt_constrain.load();
    // g_denoiseParam (b0): int enableConstrain at byte 16, int denoiseWidth at 20, float feedbackWeight at 24
    if (weight > 0.0f || constrain >= 0) {
      int step = 0;
      const bool raw = pass_raw;
      if (EditBoundConstants(cmd_list, shader_stage::compute, 0, 16, 3, [weight, constrain, raw](float* v) {
            if (v[2] <= 0.0f || v[2] >= 1.0f) return false;  // not the layout this expects
            if (weight > 0.0f) v[2] = weight;
            if (constrain >= 0) {
              const int32_t value = constrain;
              std::memcpy(&v[0], &value, sizeof(value));
            }
            if (raw) {
              const int32_t width = 0;  // denoiseWidth: no spatial filter either
              std::memcpy(&v[1], &width, sizeof(width));
            }
            return true;
          }, &step))
        ++g_rt_edits;
      else if (++g_rt_edit_fail[std::clamp(step, 0, 6)] == 1) {
        std::string keys;
        if (auto* const state = cmd_list->get_private_data<state_tracking>())
          for (const auto& entry : state->descriptor_tables) keys += " " + std::to_string(uint32_t(entry.first));
        Log(reshade::log::level::warning, "Denoiser edit stopped at step " + std::to_string(step) +
                                              "; descriptor table stages tracked:" + keys);
      }
    }
  }
  return false;
}

bool OnBuildAccelerationStructure(command_list* cmd_list, acceleration_structure_type type,
                                  acceleration_structure_build_flags, uint32_t,
                                  const acceleration_structure_build_input*, resource, uint64_t, resource_view,
                                  resource_view, acceleration_structure_build_mode mode) {
  auto* const data = cmd_list->get_private_data<CmdData>();
  if (data == nullptr) return false;
  ProfileWork(cmd_list, *data, 4);
  if (type == acceleration_structure_type::top_level) {
    ++g_rt_tlas;
    return false;
  }
  if (mode != acceleration_structure_build_mode::update) return false;
  ++g_rt_refits;
  if ((g_rt_skip.load() & 2) == 0) return false;
  ++g_rt_skipped;
  return true;
}

// The ray generation shaders (GXRayGen_dirLightShadow, GXRayGen_ao) draw their random numbers with a sin hash of
// (pixel / size + frameRandom), frameRandom at byte 240 of g_sceneCB (cb0 of the global root signature). Ray
// Reconstruction needs fresh noise every frame; remote "rtrandom log" records frameRandom over 64 frames,
// "rtrandom free" replaces it with a new random value every frame, "rtrandom game" leaves it.
std::atomic<int> g_rt_random_mode{0};  // 0 game's, 1 free (a hash of the frame number)
// Rays per pixel: l_rayGenCB starts with uint aoSampleCount and uint dirLightShadowSampleCount. It is a local
// constant buffer: its GPU address sits in the ray generation record of the shader table, after the 32-byte shader
// identifier. Remote "rtsamples <ao> <shadow>" (0 = the game's) raises them for Ray Reconstruction; remote "rtalpha",
// "rtaolen" and "rtshadowfar" set the fields that decide the cost of alpha-tested foliage. The game writes these
// buffers every frame (about one edit per frame), from a ring whose addresses the AO and the shadow dispatches share
// over time, so only the overridden fields are written, onto this frame's values: writing back values remembered by
// address put one dispatch's values into the other's buffer (2026-10-12: shadows beyond l_shadowMaxDist, 1 opaque
// ray, every few frames: the screen flickered dark under the leaves).
std::atomic<uint32_t> g_rt_ao_samples{0}, g_rt_shadow_samples{0};
std::atomic<int> g_rt_ao_alpha{-1}, g_rt_shadow_alpha{-1};  // l_enableAoAlpha, l_enableShadowAlpha; -1 = the game's
std::atomic<float> g_rt_ao_length{0.0f};   // l_aoRayLengthRange.y in meters; 0 = the game's
std::atomic<float> g_rt_shadow_far{0.0f};  // l_shadowMaxDist (1 opaque ray beyond it) in meters; 0 = the game's

// Remote "rtgen" and "rtfarao": where the screen-space AO takes over from our rays.
std::string FarAoText() {
  char text[200];
  std::snprintf(text, sizeof(text), "far AO %s: the screen-space AO from %.1f m on, all of it %.1f m farther (drawn %llu, unknown %llu)",
                g_rt_far_ao.load() ? "on" : "off", g_rt_far_ao_start.load(), g_rt_far_ao_range.load(),
                static_cast<unsigned long long>(g_rt_far_ao_draws.load()),
                static_cast<unsigned long long>(g_rt_far_ao_unknown.load()));
  return text;
}

// The fields of l_rayGenCB (96 bytes, rt_raygen.hlsl) the overrides touch.
struct RayGenFields {
  uint32_t ao_samples = 0, shadow_samples = 0;  // bytes 0 and 4
  float ao_length = 0;                          // byte 52 (l_aoRayLengthRange.y)
  uint32_t ao_alpha = 0, shadow_alpha = 0;      // bytes 72 and 76
  float shadow_far = 0;                         // byte 88 (l_shadowMaxDist)
  float ao_far = 0;                             // byte 92 (l_aoMaxDist), only read

  static RayGenFields Read(const uint8_t* cb) {
    RayGenFields f;
    std::memcpy(&f.ao_samples, cb, 4);
    std::memcpy(&f.shadow_samples, cb + 4, 4);
    std::memcpy(&f.ao_length, cb + 52, 4);
    std::memcpy(&f.ao_alpha, cb + 72, 4);
    std::memcpy(&f.shadow_alpha, cb + 76, 4);
    std::memcpy(&f.shadow_far, cb + 88, 4);
    std::memcpy(&f.ao_far, cb + 92, 4);
    return f;
  }
  void Write(uint8_t* cb) const {
    std::memcpy(cb, &ao_samples, 4);
    std::memcpy(cb + 4, &shadow_samples, 4);
    std::memcpy(cb + 52, &ao_length, 4);
    std::memcpy(cb + 72, &ao_alpha, 4);
    std::memcpy(cb + 76, &shadow_alpha, 4);
    std::memcpy(cb + 88, &shadow_far, 4);
  }
  bool operator==(const RayGenFields&) const = default;
};
std::atomic<uint64_t> g_rt_sample_edits{0}, g_rt_sample_misses{0};
std::mutex g_rt_samples_mutex;
RayGenFields g_rt_game_fields;                 // under g_rt_samples_mutex: the last seen before the edit
std::vector<RayGenFields> g_rt_seen_fields;    // under g_rt_samples_mutex: the distinct sets seen (at most 8)

std::atomic<uint64_t> g_rt_sample_no_record{0};

void EditRayGenSamples(device* dev, uint64_t raygen_offset, uint64_t raygen_size) {
  resource raygen = {0};
  void* record = nullptr;
  if (raygen_size < 40 || raygen_size > 4096 || !ResolveUpload(&raygen, &raygen_offset, raygen_size) ||
      !dev->map_buffer_region(raygen, raygen_offset, raygen_size, map_access::read_only, &record)) {
    ++g_rt_sample_no_record;
    return;
  }
  uint64_t args[4] = {};
  const size_t count = (std::min)(static_cast<size_t>((raygen_size - 32) / 8), size_t{4});
  std::memcpy(args, static_cast<const uint8_t*>(record) + 32, count * 8);
  dev->unmap_buffer_region(raygen);
  uint32_t shadow = g_rt_shadow_samples.load();
  uint32_t ao = g_rt_ao_samples.load();
  // While our AO feeds Ray Reconstruction, our shader traces both at 1 ray per pixel and RR denoises them (the game
  // uses 2 shadow rays on Maximum); the game's half-size AO dispatch is skipped then, so the AO count is ours alone.
  if (ao == 0 && OurAoActive()) ao = 1;
  if (shadow == 0 && OurAoActive()) shadow = 1;
  static std::atomic<bool> logged{false};
  const bool log_now = !logged.exchange(true);
  std::string log_text;
  auto* const descriptors = dev->get_private_data<erdlss::Descriptors>();
  for (size_t i = 0; i < count; ++i) {
    resource buffer = {0};
    uint64_t offset = args[i];
    bool resolved = offset != 0 && ResolveUpload(&buffer, &offset, 96);
    const char* how = "address";
    if (!resolved && offset != 0 && descriptors != nullptr) {
      // A local descriptor table: its first descriptor is l_rayGenCB's CBV (register b16 is the table's only CBV).
      descriptor_heap heap = {0};
      uint32_t slot = 0;
      dev->get_descriptor_heap_offset(descriptor_table{args[i]}, 0, 0, &heap, &slot);
      const buffer_range range = heap != 0 ? descriptors->Buffer(heap, slot) : buffer_range{};
      if (range.buffer != 0) {
        buffer = range.buffer;
        offset = range.offset;
        resolved = true;
        how = "table";
      }
    }
    if (log_now) {
      char text[96];
      std::snprintf(text, sizeof(text), " [%zu] %016llx %s", i, static_cast<unsigned long long>(args[i]),
                    resolved ? how : "unresolved");
      log_text += text;
    }
    if (!resolved) continue;
    void* cb = nullptr;
    if (!dev->map_buffer_region(buffer, offset, 96, map_access::read_write, &cb)) continue;
    uint32_t counts[2];
    std::memcpy(counts, cb, sizeof(counts));
    bool found = false;
    if (counts[0] <= 64 && counts[1] <= 64 && (counts[0] | counts[1]) != 0) {
      found = true;
      const RayGenFields now = RayGenFields::Read(static_cast<const uint8_t*>(cb));
      std::lock_guard lock(g_rt_samples_mutex);
      g_rt_game_fields = now;
      if (g_rt_seen_fields.size() < 8 &&
          std::find(g_rt_seen_fields.begin(), g_rt_seen_fields.end(), now) == g_rt_seen_fields.end())
        g_rt_seen_fields.push_back(now);
      RayGenFields want = now;
      if (ao != 0) want.ao_samples = ao;
      if (shadow != 0) want.shadow_samples = shadow;
      if (g_rt_ao_alpha.load() >= 0) want.ao_alpha = static_cast<uint32_t>(g_rt_ao_alpha.load());
      if (g_rt_shadow_alpha.load() >= 0) want.shadow_alpha = static_cast<uint32_t>(g_rt_shadow_alpha.load());
      if (g_rt_ao_length.load() > 0.0f) want.ao_length = g_rt_ao_length.load();
      if (g_rt_shadow_far.load() > 0.0f) want.shadow_far = g_rt_shadow_far.load();
      if (!(want == now)) {
        want.Write(static_cast<uint8_t*>(cb));
        ++g_rt_sample_edits;
      }
    }
    if (log_now) {
      char text[48];
      std::snprintf(text, sizeof(text), " (counts %u %u)", counts[0], counts[1]);
      log_text += text;
    }
    dev->unmap_buffer_region(buffer);
    if (found) {
      if (log_now) Log(reshade::log::level::info, "Ray generation record:" + log_text);
      return;
    }
  }
  if (log_now) Log(reshade::log::level::info, "Ray generation record:" + log_text);
  ++g_rt_sample_misses;
}

// Remote "rtsamples", "rtalpha", "rtaolen", "rtshadowfar": the game's values, the distinct sets seen, the overrides.
std::string RayGenFieldsText() {
  RayGenFields game;
  std::vector<RayGenFields> seen;
  {
    std::lock_guard lock(g_rt_samples_mutex);
    game = g_rt_game_fields;
    seen = g_rt_seen_fields;
  }
  const auto describe = [](const RayGenFields& f) {
    char text[192];
    std::snprintf(text, sizeof(text), "rays AO %u, shadows %u; alpha test AO %u, shadows %u; AO length %.2f m, traced up to "
                  "%.1f m; shadows opaque (1 ray) beyond %.1f m", f.ao_samples, f.shadow_samples, f.ao_alpha, f.shadow_alpha,
                  f.ao_length, f.ao_far, f.shadow_far);
    return std::string(text);
  };
  const auto alpha = [](int v) { return std::string(v < 0 ? "game" : v != 0 ? "on" : "off"); };
  std::string result = "game's (last): " + describe(game) + ". Distinct sets seen: " + std::to_string(seen.size());
  for (const RayGenFields& f : seen) result += " [" + describe(f) + "]";
  char text[512];
  std::snprintf(text, sizeof(text),
                ". Overrides (0/game = the game's; with our AO 1 ray each): rays AO %u, shadows %u; alpha AO %s, "
                "shadows %s; AO length %.2f; shadow far %.1f. Edits %llu, records without the buffer %llu, records not "
                "readable %llu",
                g_rt_ao_samples.load(), g_rt_shadow_samples.load(), alpha(g_rt_ao_alpha).c_str(),
                alpha(g_rt_shadow_alpha).c_str(), g_rt_ao_length.load(), g_rt_shadow_far.load(),
                static_cast<unsigned long long>(g_rt_sample_edits.load()),
                static_cast<unsigned long long>(g_rt_sample_misses.load()),
                static_cast<unsigned long long>(g_rt_sample_no_record.load()));
  return result + text;
}
std::mutex g_rt_random_mutex;
std::vector<float> g_rt_random_log;  // under g_rt_random_mutex
bool g_rt_random_logging = false;
uint64_t g_rt_random_last_frame = 0;
std::atomic<uint64_t> g_rt_random_edits{0}, g_rt_random_fails{0};

float FrameRandom(uint64_t frame) {
  uint32_t v = static_cast<uint32_t>(frame) * 747796405u + 2891336453u;
  v = ((v >> ((v >> 28u) + 4u)) ^ v) * 277803737u;
  v = (v >> 22u) ^ v;
  return static_cast<float>(v & 0xFFFFFF) / 16777216.0f;
}

// The sun shadow dispatch runs one of our ray generation shaders (rt_pipeline.hpp) through a copy of its ray
// generation record with our shader identifier, in a ring of the add-on's upload memory, and the dispatch is issued
// again with that record. The game's shader table stays untouched (rewriting it could race a frame in flight).
constexpr uint32_t kRayGenSlots = 16;
constexpr uint32_t kRayGenSlotBytes = 256;  // multiple of the 64-byte shader table alignment
std::mutex g_raygen_ring_mutex;
resource g_raygen_ring = {0};
uint8_t* g_raygen_ring_mapped = nullptr;
bool g_raygen_ring_failed = false;
std::atomic<uint32_t> g_raygen_ring_next{0};
std::atomic<uint64_t> g_rt_raygen_redirects{0}, g_rt_raygen_unmapped{0};

bool EnsureRayGenRing(device* dev) {
  std::lock_guard lock(g_raygen_ring_mutex);
  if (g_raygen_ring != 0) return true;
  if (g_raygen_ring_failed) return false;
  const resource_desc desc(kRayGenSlots * kRayGenSlotBytes, memory_heap::upload, resource_usage::shader_resource);
  void* mapped = nullptr;
  if (!dev->create_resource(desc, nullptr, resource_usage::cpu_access, &g_raygen_ring) ||
      !dev->map_buffer_region(g_raygen_ring, 0, UINT64_MAX, map_access::write_only, &mapped)) {
    Log(reshade::log::level::error, "Could not create the ray generation record ring; using the game's shader.");
    if (g_raygen_ring != 0) dev->destroy_resource(g_raygen_ring);
    g_raygen_ring = {0};
    g_raygen_ring_failed = true;
    return false;
  }
  dev->set_resource_name(g_raygen_ring, "EldenRingDLSS ray generation records");
  g_raygen_ring_mapped = static_cast<uint8_t*>(mapped);
  return true;
}

void DestroyRayGenRing(device* dev) {
  std::lock_guard lock(g_raygen_ring_mutex);
  if (g_raygen_ring == 0) return;
  dev->unmap_buffer_region(g_raygen_ring);
  dev->destroy_resource(g_raygen_ring);
  g_raygen_ring = {0};
  g_raygen_ring_mapped = nullptr;
}

// The UAV bound at compute register u<reg> (ray tracing dispatches use the compute root signature), or 0.
resource BoundComputeUav(command_list* cmd_list, uint32_t reg) {
  device* const dev = cmd_list->get_device();
  auto* const state = cmd_list->get_private_data<state_tracking>();
  auto* const descriptors = dev->get_private_data<erdlss::Descriptors>();
  if (state == nullptr || descriptors == nullptr) return {0};
  auto it = state->descriptor_tables.find(shader_stage::all_compute);
  if (it == state->descriptor_tables.end())
    it = std::find_if(state->descriptor_tables.begin(), state->descriptor_tables.end(),
                      [](const auto& entry) { return (entry.first & shader_stage::compute) != 0; });
  if (it == state->descriptor_tables.end()) return {0};
  descriptor_heap heap = {0};
  uint32_t slot = 0;
  if (!descriptors->Find(dev, it->second.first, it->second.second, shader_stage::compute,
                         RegisterKind::kUnorderedAccess, reg, 0, &heap, &slot))
    return {0};
  const resource_view view = descriptors->View(heap, slot);
  return view == 0 ? resource{0} : dev->get_resource_from_view(view);
}

// Mode 2's AO leaves the shadow dispatch in the 4th channel of its output; the game's shadow denoiser writes that
// output again later, so the render-size region is copied right after our dispatch (into g_rt_ao_copy, declared with
// OurAoActive) and the AO upscale reads the copy.
std::atomic<uint64_t> g_rt_ao_skipped{0}, g_rt_ao_copies{0}, g_rt_ao_copy_failed{0};

void CopyShadowOutput(command_list* cmd_list, uint32_t width, uint32_t height) {
  device* const dev = cmd_list->get_device();
  const resource output = BoundComputeUav(cmd_list, 0);
  if (output == 0) {
    ++g_rt_ao_copy_failed;
    return;
  }
  const resource_desc desc = dev->get_resource_desc(output);
  std::lock_guard lock(g_rt_ao_mutex);
  if (g_rt_ao_copy != 0) {
    const resource_desc have = dev->get_resource_desc(g_rt_ao_copy);
    if (have.texture.width != desc.texture.width || have.texture.height != desc.texture.height ||
        have.texture.format != desc.texture.format) {
      std::lock_guard retire(g_dlss_mutex);
      g_retired.push_back({g_rt_ao_copy, g_frame.load()});
      g_rt_ao_copy = {0};
    }
  }
  if (g_rt_ao_copy == 0) {
    const resource_desc copy(desc.texture.width, desc.texture.height, 1, 1, desc.texture.format, 1,
                             memory_heap::default_, resource_usage::copy_dest | resource_usage::shader_resource);
    if (desc.type != resource_type::texture_2d ||
        !dev->create_resource(copy, nullptr, resource_usage::shader_resource, &g_rt_ao_copy)) {
      g_rt_ao_copy = {0};
      ++g_rt_ao_copy_failed;
      return;
    }
    dev->set_resource_name(g_rt_ao_copy, "EldenRingDLSS render-size AO");
    Log(reshade::log::level::info, "Render-size AO from the shadow output: " + Describe(dev, output) + ".");
  }
  const resource resources[2] = {output, g_rt_ao_copy};
  const resource_usage before[2] = {resource_usage::unordered_access, resource_usage::shader_resource};
  const resource_usage during[2] = {resource_usage::copy_source, resource_usage::copy_dest};
  cmd_list->barrier(2, resources, before, during);
  const subresource_box box = {0, 0, 0, width, height, 1};
  cmd_list->copy_texture_region(output, 0, &box, g_rt_ao_copy, 0, &box);
  cmd_list->barrier(2, resources, during, before);
  g_rt_ao_copy_frame = g_frame.load() + 1;
  ++g_rt_ao_copies;
}

// Mode 4's frame index, written into g_sceneCB's padding after frameRandom (padd4, byte 244; 0 in the game's data).
std::atomic<uint64_t> g_rt_frame_index_writes{0}, g_rt_frame_index_fails{0};

void WriteFrameIndex(command_list* cmd_list) {
  const uint32_t frame = static_cast<uint32_t>(g_frame.load());
  uint32_t seen = 0;
  const bool written = EditBoundConstants(cmd_list, shader_stage::compute, 0, 244, 1, [&](float* v) {
    std::memcpy(&seen, v, sizeof(seen));
    if (seen == frame) return false;
    std::memcpy(v, &frame, sizeof(frame));
    return true;
  });
  if (written || seen == frame) {
    ++g_rt_frame_index_writes;
  } else {
    ++g_rt_frame_index_fails;
  }
}

// Routes the game's ray generation dispatches: rtgen 1 (the exact port) always, 2-4 only while Ray Reconstruction
// runs (OurAoActive); otherwise the game's own shaders run. True when the game's dispatch is to be skipped: the sun
// shadows ran with our shader instead, or the game's half-size AO is not needed.
bool RouteRayGen(command_list* cmd_list, const erdlss::rt_pipeline::Bindings& rays,
                 uint64_t raygen_address, uint64_t raygen_size,
                 uint64_t miss_address, uint64_t miss_size, uint64_t miss_stride,
                 uint64_t hit_address, uint64_t hit_size, uint64_t hit_stride,
                 uint64_t callable_address, uint64_t callable_size, uint64_t callable_stride,
                 uint32_t width, uint32_t height, uint32_t depth) {
  const int mode = g_rt_shadow_raygen.load();
  const bool our_ao = OurAoActive();
  if (!rays.valid || mode == 0 || (mode >= 2 && !our_ao) || raygen_size < D3D12_SHADER_IDENTIFIER_SIZE_IN_BYTES ||
      raygen_size > kRayGenSlotBytes)
    return false;
  device* const dev = cmd_list->get_device();
  resource buffer = {0};
  uint64_t offset = raygen_address;
  void* mapped = nullptr;
  if (!ResolveUpload(&buffer, &offset, raygen_size) ||
      !dev->map_buffer_region(buffer, offset, raygen_size, map_access::read_only, &mapped)) {
    ++g_rt_raygen_unmapped;
    return false;
  }
  uint8_t record[kRayGenSlotBytes];
  std::memcpy(record, mapped, static_cast<size_t>(raygen_size));
  dev->unmap_buffer_region(buffer);
  if (rays.IsGameAo(record)) {
    if (!our_ao || !EnsureRayGenRing(dev) || !dev->get_resource_gpu_address(g_raygen_ring)) return false;
    ++g_rt_ao_skipped;
    return true;
  }
  const auto wanted = !our_ao   ? erdlss::ShadowRayGen::kPort
                      : mode == 4 ? erdlss::ShadowRayGen::kPortAoTemporal
                      : mode == 3 ? erdlss::ShadowRayGen::kPortAoBlue
                                  : erdlss::ShadowRayGen::kPortAo;
  uint8_t id[D3D12_SHADER_IDENTIFIER_SIZE_IN_BYTES];
  if (!rays.Replacement(record, wanted, id) || !EnsureRayGenRing(dev)) return false;
  const uint64_t ring_address = dev->get_resource_gpu_address(g_raygen_ring);
  if (!ring_address) return false;
  if (wanted == erdlss::ShadowRayGen::kPortAoTemporal) WriteFrameIndex(cmd_list);
  std::memcpy(record, id, sizeof(id));  // the local root arguments after the identifier stay the game's
  const uint64_t slot = (g_raygen_ring_next++ % kRayGenSlots) * uint64_t{kRayGenSlotBytes};
  std::memcpy(g_raygen_ring_mapped + slot, record, static_cast<size_t>(raygen_size));
  cmd_list->dispatch_rays(ring_address + slot, raygen_size, miss_address, miss_size, miss_stride,
                          hit_address, hit_size, hit_stride, callable_address, callable_size, callable_stride,
                          width, height, depth);
  ++g_rt_raygen_redirects;
  if (our_ao) CopyShadowOutput(cmd_list, width, height);
  return true;
}

bool OnDispatchRays(command_list* cmd_list, uint64_t raygen_address, uint64_t raygen_size,
                    uint64_t miss_address, uint64_t miss_size, uint64_t miss_stride,
                    uint64_t hit_address, uint64_t hit_size, uint64_t hit_stride,
                    uint64_t callable_address, uint64_t callable_size, uint64_t callable_stride,
                    uint32_t width, uint32_t height, uint32_t depth) {
  auto* const data = cmd_list->get_private_data<CmdData>();
  if (data == nullptr) return false;
  ProfileWork(cmd_list, *data, 3);
  ++g_rt_rays;
  g_last_rays_frame = g_frame.load();
  EditRayGenSamples(cmd_list->get_device(), raygen_address, raygen_size);
  const int mode = g_rt_random_mode.load();
  bool logging;
  {
    std::lock_guard lock(g_rt_random_mutex);
    logging = g_rt_random_logging;
  }
  if (mode != 0 || logging) {
    const uint64_t frame = g_frame.load();
    float seen = 0.0f;
    const bool read = EditBoundConstants(cmd_list, shader_stage::compute, 0, 240, 1, [&](float* v) {
      seen = v[0];
      if (mode != 1) return false;
      v[0] = FrameRandom(frame);
      return true;
    }) || mode == 0;
    if (mode == 1) ++(read ? g_rt_random_edits : g_rt_random_fails);
    std::lock_guard lock(g_rt_random_mutex);
    if (g_rt_random_logging && frame != g_rt_random_last_frame) {
      g_rt_random_last_frame = frame;
      g_rt_random_log.push_back(seen);
      if (g_rt_random_log.size() >= 64) {
        g_rt_random_logging = false;
        std::string text = "frameRandom over 64 frames:";
        char value[16];
        for (const float f : g_rt_random_log) std::snprintf(value, sizeof(value), " %.4f", f), text += value;
        Log(reshade::log::level::info, text);
      }
    }
  }
  if ((g_rt_skip.load() & 4) != 0) return true;
  return RouteRayGen(cmd_list, data->rays, raygen_address, raygen_size, miss_address, miss_size, miss_stride,
                     hit_address, hit_size, hit_stride, callable_address, callable_size, callable_stride,
                     width, height, depth);
}

bool KeyPressed(int vk) {
  static bool was_down[256] = {};
  if (vk <= 0 || vk >= 256) return false;
  const bool down = (GetAsyncKeyState(vk) & 0x8000) != 0;
  const bool pressed = down && !was_down[vk];
  was_down[vk] = down;
  return pressed;
}

const char* ColorSpaceName(color_space cs) {
  switch (cs) {
    case color_space::srgb_nonlinear: return "SDR (sRGB)";
    case color_space::extended_srgb_linear: return "scRGB (linear HDR)";
    case color_space::hdr10_st2084: return "HDR10 (PQ)";
    case color_space::hdr10_hlg: return "HDR (HLG)";
    default: return "unknown";
  }
}

std::atomic<color_space> g_output_space{color_space::unknown};  // by ReShade's tag

// The game can switch the display to HDR past the swap chain, and ReShade's tag then stays at sRGB. Its last pass knows.
color_space OutputSpace() {
  const color_space tag = g_output_space;
  return tag == color_space::srgb_nonlinear && g_output_hdr ? color_space::hdr10_st2084 : tag;
}

// Logs the game's output whenever it changes, e.g. when HDR is switched in the game's options.
void LogOutputMode(swapchain* sc) {
  static format last_format = format::unknown;
  static color_space last_space = color_space::unknown;
  const resource back_buffer = sc->get_current_back_buffer();
  if (back_buffer == 0) return;
  const format fmt = sc->get_device()->get_resource_desc(back_buffer).texture.format;
  g_output_space = sc->get_color_space();
  const color_space space = OutputSpace();
  if (fmt == last_format && space == last_space) return;
  last_format = fmt;
  last_space = space;
  Log(reshade::log::level::info, std::string("Game output: ") + Describe(sc->get_device(), back_buffer) + ", " +
                                     ColorSpaceName(space) + ".");
}

// Holds the engine's dynamic-resolution scale at the render scale while DLSS upscales the frames, and at 1 otherwise
// (menus and loading screens without the composite included): nothing else upscales the scene. Applies from the
// next frame.
void ApplyRenderScale() {
  float scale = 1.0f;
  int model = 0;
  const uint64_t frame = g_frame.load();
  if (DlssEnabled() && g_config.render_scale < 1.0f && g_nvidia_ready &&
      (frame <= g_last_upscale.load() + 4 || frame <= g_scale_requested.load() + 30)) {
    std::lock_guard lock(g_dlss_mutex);
    if (g_dlss.has_feature() && g_dlss.feature_hdr() != g_upscale_at_composite &&
        g_dlss.feature_scale() == g_config.render_scale) {
      scale = std::clamp(g_config.render_scale.load(), g_dlss.min_scale(), g_dlss.max_scale());
      model = g_dlss.model();
    }
  }
  static int found = 0;
  if (g_nvidia_ready && (DlssEnabled() || g_fg.attached()) && g_taa_jitter.Find() && ++found <= 20)
    Log(reshade::log::level::info, "Following the game's camera: " + g_taa_jitter.status() + ".");
  const bool rr = RrProcessingActive() && RayTracingActive();
  // The sizes are the last frame's: after a change of the scale the scene follows within a few frames.
  const uint32_t width = g_render_width.load(), height = g_render_height.load();
  const uint32_t in_width = scale < 1.0f ? g_input_width.load() : width;
  const uint32_t in_height = scale < 1.0f ? g_input_height.load() : height;
  if (DlssEnabled() && !g_jitter_override.empty())
    g_taa_jitter.Apply(g_jitter_override);
  else
    g_taa_jitter.Apply(ChooseJitter(in_width, in_height, width, height, model, rr, g_config.even_jitter));
  if (scale == 1.0f && !g_render_scale_set) return;  // never touch the engine without a reason
  if (!g_render_scale.found()) {
    if (g_render_scale_missing) return;
    if (!g_render_scale.Find()) {
      g_render_scale_missing = true;
      Log(reshade::log::level::warning, "The engine's dynamic-resolution scale was not found (game version?); the "
                                        "scene keeps rendering at full size.");
      return;
    }
  }
  if (g_render_scale.Set(scale)) g_render_scale_set = scale < 1.0f;
}

// With DRED on, describes the first device removal in the log and in shots/dred.txt.
void CheckDeviceRemoved() {
  static std::atomic<bool> reported{false};
  if (!g_config.dred || g_device == nullptr || reported.load()) return;
  const std::string report = erdlss::DredReport(reinterpret_cast<ID3D12Device*>(g_device.load()->get_native()));
  if (report.empty() || reported.exchange(true)) return;
  Log(reshade::log::level::error, "DRED report:\n" + report);
  const fs::path dir = g_addon_dir / L"shots";
  std::error_code ec;
  fs::create_directories(dir, ec);
  std::ofstream(dir / L"dred.txt", std::ios::app) << "== frame " << g_frame.load() << "\n" << report;
}

bool GamePresent(command_queue* queue, swapchain* sc) {
  device* const dev = g_device.load();
  return dev && queue && queue->get_device() == dev && sc && sc->get_device() == dev;
}

// The state a bug report needs, in words. Runs on the presenting thread.
std::string ReportState() {
  std::ostringstream out;
  out << "Output: " << g_render_width << "x" << g_render_height << ", scene rendered at " << g_input_width << "x"
      << g_input_height << ", " << ColorSpaceName(OutputSpace());
  if (OutputSpace() != g_output_space) out << " (ReShade's tag: " << ColorSpaceName(g_output_space) << ")";
  out << "\n";
  out << "DLSS: " << (DlssEnabled() ? "on" : "off") << (g_dlss_paused ? " (paused)" : "") << ", " << DlssStatus() << "\n";
  out << "Ray Reconstruction: " << (g_rr_active ? "running" : "not running") << "; the game's ray tracing: "
      << (RayTracingActive() ? "on" : "off") << "\n";
  out << "Frame Generation: " << g_fg.status() << "\n";
  out << "Frames: " << g_frame << " shown by the game, " << g_dlss_frames << " by DLSS, " << g_failures << " failed; last frame "
      << g_frame_time_ms << " ms\n";
  {
    std::lock_guard lock(g_info_mutex);
    out << g_taa_info << "\n";
  }
  {
    std::lock_guard lock(g_report_mutex);
    out << "ReShade effects: " << g_report_effects << "\n";
  }
  out << "Corrections after DLSS: " << g_post_fixes << " passes; " << g_edits_dropped
      << " constants dropped because their memory had gone to another pass\n";
  out << "Camera offsets: " << g_jitter_check.status() << "; " << g_taa_jitter.status() << "\n";
  out << "Light zones: " << g_zone_draws << " draws inside a query\n";
  out << "Recorder: " << g_light_watch.Status() << (g_report_picture.failed() ? "; no brightness pictures" : "")
      << (g_report_light.failed() ? "; no pictures of the light" : "") << "\n";
  return out.str();
}

// The names of the ReShade effects that are on: they change the finished image.
std::string EffectsInUse(effect_runtime* runtime) {
  std::string names;
  int count = 0;
  runtime->enumerate_techniques(nullptr, [&](effect_runtime* rt, effect_technique technique) {
    if (!rt->get_technique_state(technique)) return;
    char name[128] = {};
    rt->get_technique_name(technique, name);
    names += (count++ == 0 ? "" : ", ") + std::string(name);
  });
  if (count == 0) return "none on";
  return (runtime->get_effects_state() ? std::to_string(count) + " on: " : "switched off, else " + std::to_string(count) + ": ") + names;
}

void OnPresent(command_queue* queue, swapchain* sc, const rect*, const rect*, uint32_t, const rect*) {
  if (!GamePresent(queue, sc)) return;
  const uint64_t frame = ++g_frame;
  if (g_profiler.armed()) {
    UINT64 ticks = 0;
    if (SUCCEEDED(reinterpret_cast<ID3D12CommandQueue*>(queue->get_native())->GetTimestampFrequency(&ticks)))
      g_profiler.set_frequency(ticks);
  }
  CheckDeviceRemoved();
  if (sc != nullptr) LogOutputMode(sc);
  static bool nvidia_late = false;
  if (!nvidia_late && !g_nvidia_ready && g_nvidia_start_ms != 0 && GetTickCount64() > g_nvidia_start_ms + 20000) {
    nvidia_late = true;
    Log(reshade::log::level::warning, "NGX and NVAPI have not finished starting after 20 s; the game's TAA runs "
                                      "until they do.");
  }
  static LARGE_INTEGER frequency = {}, last = {};
  LARGE_INTEGER now;
  QueryPerformanceCounter(&now);
  if (frequency.QuadPart == 0) QueryPerformanceFrequency(&frequency);
  if (last.QuadPart != 0)
    g_frame_time_ms = static_cast<float>(1000.0 * (now.QuadPart - last.QuadPart) / frequency.QuadPart);
  last = now;
  const uint32_t frame_state = g_frame_state.exchange(0);
  if (g_light_watch.active()) {
    erdlss::FrameFacts facts;
    {
      std::lock_guard lock(g_scene_mutex);
      static_assert(sizeof(facts.camera) == sizeof(g_scene.camera));
      std::memcpy(facts.camera, g_scene.camera, sizeof(facts.camera));
      facts.exposure = g_scene.exposure;
      facts.pre_exposure = g_scene.pre_exposure;
    }
    facts.state = frame_state | g_fg.FrameState() * erdlss::FrameFacts::kFgScene;
    facts.width = static_cast<uint16_t>(g_input_width.load());
    facts.height = static_cast<uint16_t>(g_input_height.load());
    g_report_picture.Collect(frame, [](uint64_t at, const uint8_t* tiles) {
      g_light_watch.Picture(at, tiles, erdlss::ReportPicture::kWidth, erdlss::ReportPicture::kHeight);
    });
    g_report_light.Collect(frame, [](uint64_t at, const uint8_t* tiles, uint8_t cells) {
      g_light_watch.Parts(at, tiles, erdlss::ReportLight::kWidth, erdlss::ReportLight::kHeight, cells);
    });
    g_light_watch.Recheck([dev = queue->get_device()](uint64_t buffer, uint64_t offset, std::vector<uint8_t>& bytes) {
      void* mapped = nullptr;
      if (!dev->map_buffer_region({buffer}, offset, bytes.size(), map_access::read_only, &mapped)) return false;
      std::memcpy(bytes.data(), mapped, bytes.size());
      dev->unmap_buffer_region({buffer});
      return true;
    });
    g_light_watch.EndFrame(frame, static_cast<double>(now.QuadPart) / frequency.QuadPart, facts);
  }
  // Not with Alt, Ctrl or Shift held: Alt+F9 is the NVIDIA App's record shortcut.
  const bool modifier =
      ((GetAsyncKeyState(VK_MENU) | GetAsyncKeyState(VK_CONTROL) | GetAsyncKeyState(VK_SHIFT)) & 0x8000) != 0;
  if (KeyPressed(g_config.toggle_key) && !modifier) {
    SetDlssEnabled(!DlssEnabled());
    SaveConfig();
    Log(reshade::log::level::info, DlssEnabled() ? "DLSS on." : "DLSS off (game TAA).");
  }
  if (g_report_mode != 0 && KeyPressed(g_report_key) && !modifier) {
    DWORD process = 0;
    GetWindowThreadProcessId(GetForegroundWindow(), &process);
    if (process == GetCurrentProcessId()) g_report_wanted = true;
  }
  if (g_report_wanted.exchange(false)) SaveReport();

  if (g_recreate.exchange(false) && g_nvidia_ready) {
    g_rr_active = false;
    g_fg.ResetHistory();
    queue->wait_idle();
    std::lock_guard lock(g_dlss_mutex);
    g_dlss.ReleaseFeature();
  }
  LearnListKinds();
  ApplyRenderScale();
  const uint64_t passlog = g_passlog_frame.load();
  if (passlog != 0 && frame > passlog) {
    std::lock_guard lock(g_passlog_mutex);
    std::error_code ec;
    fs::create_directories(g_addon_dir / L"shots", ec);
    std::ofstream out(g_addon_dir / L"shots" / L"passlog.txt");
    out << "frame " << passlog << ", render scale " << g_config.render_scale << ", rendering "
        << g_input_width.load() << "x" << g_input_height.load() << "\n";
    for (const std::string& line : g_passlog) out << line << "\n";
    Log(reshade::log::level::info, "Pass log: " + std::to_string(g_passlog.size()) + " draws in shots/passlog.txt");
    g_passlog.clear();
    g_passlog_frame = 0;
  }
  if (g_device != nullptr) {
    std::lock_guard lock(g_dlss_mutex);
    for (auto it = g_retired.begin(); it != g_retired.end();) {
      if (frame > it->frame + 8) {
        g_device.load()->destroy_resource(it->res);
        it = g_retired.erase(it);
      } else {
        ++it;
      }
    }
  }
}

// Saves the back buffer (game image without the ReShade overlay) as raw pixels plus a size/format line.
std::string CaptureScreenshot(effect_runtime* runtime, const std::string& name) {
  uint32_t width = 0, height = 0;
  runtime->get_screenshot_width_and_height(&width, &height);
  const resource back_buffer = runtime->get_current_back_buffer();
  const format fmt = runtime->get_device()->get_resource_desc(back_buffer).texture.format;
  const uint32_t bytes = fmt == format::r16g16b16a16_float ? 8 : 4;
  std::vector<uint8_t> pixels(static_cast<size_t>(width) * height * bytes);
  if (width == 0 || !runtime->capture_screenshot(pixels.data())) return "capture failed";
  const fs::path dir = g_addon_dir / L"shots";
  std::error_code ec;
  fs::create_directories(dir, ec);
  std::ofstream(dir / (name + ".bin"), std::ios::binary).write(reinterpret_cast<const char*>(pixels.data()),
                                                               static_cast<std::streamsize>(pixels.size()));
  std::ofstream(dir / (name + ".txt")) << width << " " << height << " " << static_cast<int>(fmt) << " "
                                       << static_cast<int>(OutputSpace()) << "\n";
  return "saved shots/" + name + ".bin";
}

void FinishRemote(const std::string& request, const std::string& result) {
  std::ofstream(g_addon_dir / L"remote.done") << request << ": " << result << "\n";
  Log(reshade::log::level::info, "Remote: " + request + " -> " + result);
}

// Development remote control: commands written to remote.txt next to the add-on, e.g. "capture taa",
// "dlss off", "sharpen on", "strength 0.1", "preset 10", "ca off", "mv 8 grass", "vmask 1", "vmaskall on". The
// result goes to remote.done.
void OnReshadePresent(effect_runtime* runtime) {
  if (runtime->get_device() != g_device) return;
  if (g_light_watch.active() && g_frame.load() % 64 == 0) {
    std::string effects = EffectsInUse(runtime);
    std::lock_guard lock(g_report_mutex);
    g_report_effects = std::move(effects);
  }
  // The ported grass path (mode 1) or the stream-output path for everything (mode 0); then the stream-output path for
  // trees (mode 1) or characters, if the full one is not running.
  if (g_config.wind_motion && !(g_config.wind_mode == 1 ? g_port_ready.load() : g_wind_ready.load()) &&
      !g_wind_failed.load())
    StartWind(runtime);
  const bool trees = g_config.wind_motion && g_config.wind_mode == 1 && g_config.wind_trees && g_port_ready.load();
  if ((trees || g_config.npc_motion) && !(g_config.wind_motion && g_config.wind_mode == 0) && !g_wind_ready.load() &&
      !g_trees_failed.load())
    StartTrees(runtime);
  if (g_config.npc_motion && g_wind_ready.load() && !g_skin.ready() && !g_skin_failed.load()) StartSkin();
  static std::string dump_request;  // the pending "mv" command, answered once its frames are saved
  static std::string burst_request;  // the armed "burst" command, pending as a dump once it fires
  if (g_burst_finals.load() > 0) CopyFinalImage(runtime, false);
  if (g_rr_dump_present.load() && g_rr_dump_present.exchange(false)) CopyFinalImage(runtime, true);
  if (g_burst_fired.exchange(false)) {
    dump_request = burst_request;
    burst_request.clear();
  }
  static std::string stats_request;  // the pending "vegstats" command
  static int stats_frames = 0;
  static std::string wind_debug_request;  // the pending "winddebug" command
  static uint64_t wind_debug_frame = 0;
  static std::string tree_request;  // the pending "treedump" command
  static std::string profile_request;  // the pending "gpuprofile" command
  if (!profile_request.empty()) {
    if (g_frame.load() > g_profiler.end() + 3) {
      command_queue* const queue = runtime->get_command_queue();
      queue->wait_idle();
      erdlss::g_marker_hook = nullptr;
      // Through ReShade's API: the immediate list is only submitted when ReShade recorded something into it.
      if (const uint32_t used = g_profiler.used(); used != 0)
        queue->get_immediate_command_list()->copy_query_heap_results(
            {reinterpret_cast<uint64_t>(g_profiler.heap())}, query_type::timestamp, 0, used,
            {reinterpret_cast<uint64_t>(g_profiler.readback())}, 0, sizeof(uint64_t));
      queue->flush_immediate_command_list();
      queue->wait_idle();
      FinishRemote(profile_request, g_profiler.Write(g_addon_dir / L"shots"));
      profile_request.clear();
    }
    return;
  }
  if (!tree_request.empty()) {
    if (g_frame.load() > g_tree_end.load() + 3) {
      command_queue* const queue = runtime->get_command_queue();
      queue->wait_idle();
      // Through ReShade's API: the immediate list is only submitted when ReShade recorded something into it.
      queue->get_immediate_command_list()->copy_buffer_region(
          {reinterpret_cast<uint64_t>(g_tree_dump.output())}, 0, {reinterpret_cast<uint64_t>(g_tree_dump.readback())}, 0,
          erdlss::TreeDump::size());
      queue->flush_immediate_command_list();
      queue->wait_idle();
      FinishRemote(tree_request, g_tree_dump.Write(g_addon_dir / L"shots"));
      tree_request.clear();
      g_tree_end = 0;
    }
    return;
  }
  if (!wind_debug_request.empty()) {
    if (g_wind.debug_captured() || g_frame.load() > wind_debug_frame + 300) {
      runtime->get_command_queue()->wait_idle();
      std::string text = g_wind.DebugText();
      const fs::path dir = g_addon_dir / L"shots";
      std::error_code dir_ec;
      fs::create_directories(dir, dir_ec);
      std::ofstream(dir / L"winddebug.txt", std::ios::app) << "== frame " << g_frame.load() << "\n" << text;
      FinishRemote(wind_debug_request, "appended to shots/winddebug.txt");
      wind_debug_request.clear();
    }
    return;
  }
  if (!stats_request.empty()) {
    if (--g_stats_remaining <= 0) {
      g_stats_remaining = 0;
      FinishRemote(stats_request, WriteMaterialStats(stats_frames));
      stats_request.clear();
    }
    return;
  }
  if (!dump_request.empty()) {
    const uint64_t frame = g_frame.load();
    bool done;
    {
      std::lock_guard lock(g_dump_mutex);
      if (g_dump_remaining.load() > 0 && frame > g_dump_start + 600) g_dump_remaining = 0;  // no TAA (menu?)
      if (!g_rr_dump_name.empty() && frame > g_dump_start + 240) g_rr_dump_name.clear();
      done = g_rr_dump_name.empty() && !g_rr_dump_present.load() && g_dump_remaining.load() == 0 &&
             g_burst_finals.load() == 0 && frame > g_dump_last + 3;
    }
    if (done) {
      FinishRemote(dump_request, WriteDumps(runtime->get_command_queue(), dump_request.rfind("rrdump ", 0) == 0));
      dump_request.clear();
    }
    return;
  }
  static uint64_t counter = 0;
  if (++counter % 10 != 0) return;
  const fs::path request = g_addon_dir / L"remote.txt";
  std::error_code ec;
  if (!fs::exists(request, ec)) return;
  std::string line, command, arg, arg2;
  {
    std::ifstream in(request);
    std::getline(in, line);
    std::istringstream(line) >> command >> arg >> arg2;
  }
  fs::remove(request, ec);
  std::string result = "ok";
  if (command == "vegstats") {
    stats_frames = std::max(1, std::min(std::atoi(arg.c_str()), 600));
    {
      std::lock_guard lock(g_stats_mutex);
      g_stats.clear();
      g_time_samples.clear();
    }
    g_stats_remaining = stats_frames;
    stats_request = command + " " + arg;
    return;
  }
  if (command == "burst") {  // "burst <frames> <part of a pipeline name>": armed until such a pipeline draws
    if (arg2.empty()) {
      FinishRemote(command, "usage: burst <frames> <part of a pipeline name>");
      return;
    }
    {
      std::lock_guard lock(g_burst_mutex);
      g_burst_pattern = arg2;
    }
    g_burst_frames = std::clamp(std::atoi(arg.c_str()), 1, 16);
    g_burst_armed = true;
    burst_request = command + " " + arg + " " + arg2;
    FinishRemote(burst_request, "armed: waiting for a draw of a pipeline named *" + arg2 + "*");
    return;
  }
  if (command == "mv") {
    std::lock_guard lock(g_dump_mutex);
    g_dump_name = arg2.empty() ? "taa" : arg2;
    g_dump_start = g_frame.load() + 1;
    g_dump_last = 0;
    g_dump_remaining = std::clamp(std::atoi(arg.c_str()), 1, 64);
    dump_request = command + " " + arg + " " + arg2;
    return;
  }
  if (command == "gpuprofile") {  // "gpuprofile <frames> <name>"
    if (!g_profiler.ready() &&
        (g_device == nullptr || !g_profiler.Init(reinterpret_cast<ID3D12Device*>(g_device.load()->get_native())))) {
      FinishRemote(command + " " + arg, "could not create the timestamp heap");
      return;
    }
    const int frames = std::clamp(std::atoi(arg.c_str()), 1, 240);
    g_profiler.Arm(g_frame.load() + 2, static_cast<uint32_t>(frames), arg2.empty() ? "frame" : arg2);
    erdlss::g_marker_hook = &ProfileMarker;
    profile_request = command + " " + arg + " " + arg2;
    return;
  }
  if (command == "treedump") {
    if (!g_tree_dump.ready() &&
        (g_device == nullptr || !g_tree_dump.Init(reinterpret_cast<ID3D12Device*>(g_device.load()->get_native())))) {
      FinishRemote(command + " " + arg, "could not create the tree dump pipeline");
      return;
    }
    const uint64_t first = g_frame.load() + 1;
    g_tree_first = first;
    g_tree_end = first + std::max(1, std::min(std::atoi(arg.c_str()), 16));
    tree_request = command + " " + arg;
    return;
  }
  if (command == "capture") {
    result = CaptureScreenshot(runtime, arg.empty() ? "shot" : arg);
  } else if (command == "dlss") {
    SetDlssEnabled(arg == "on");
  } else if (command == "sharpen") {
    g_config.game_sharpening = arg == "on";
  } else if (command == "strength") {
    g_config.sharpen_strength = std::strtof(arg.c_str(), nullptr);
  } else if (command == "preset") {
    if (!arg.empty()) {
      g_config.preset = dlss_models::SrSetting(std::atoi(arg.c_str()));
      if (!RrProcessingActive()) g_recreate = true;
    }
    result = "SR preset " + std::to_string(g_config.preset) + ", " + DlssStatus();
  } else if (command == "wind") {
    g_config.wind_motion = arg == "on";
  } else if (command == "windstats") {
    result = WindStats();
  } else if (command == "windtime") {
    g_wind.set_time_step(std::strtof(arg.c_str(), nullptr));
  } else if (command == "windresolve") {
    g_wind.set_resolve_draw(arg != "off");
  } else if (command == "winddepth") {
    g_wind.set_depth_tolerance(std::strtof(arg.c_str(), nullptr));
    g_wind_port.set_depth_tolerance(std::strtof(arg.c_str(), nullptr));
  } else if (command == "npc") {  // "npc" alone reports; "npc on|off" switches (and saves)
    if (!arg.empty()) {
      g_config.npc_motion = arg == "on";
      SaveConfig();
    }
    runtime->get_command_queue()->wait_idle();
    result = std::string(g_config.npc_motion ? "on" : "off") + ", " +
             (g_skin.ready() ? g_skin.Stats(g_frame.load()) : "not running: " + g_skin.status()) + "; " +
             std::to_string(g_wind.skin_pipeline_count()) + " character pipelines, " +
             std::to_string(g_wind.skin_draws()) + " streamed draws so far; " + NpcDrawStats();
  } else if (command == "reflex") {  // "reflex" alone reports; "reflex on|off" switches (and saves)
    if (!arg.empty()) {
      g_config.reflex = arg == "on";
      if (g_fg.loaded())
        g_fg.SetReflex(g_config.reflex);
      else if (g_nvidia_ready)
        g_reflex.SetEnabled(g_config.reflex);
      SaveConfig();
    }
    result = g_fg.loaded()    ? "through Streamline: " + g_fg.status()
             : g_nvidia_ready ? g_reflex.SleepStatus()
                              : DlssStatus();
  } else if (command == "fgui") {
    if (arg == "on" || arg == "off") {
      g_config.frame_generation_ui = arg == "on";
      g_fg.SetUiRecomposition(g_config.frame_generation_ui);
      SaveConfig();
    }
    result = std::string("UI recomposition requested ") + (g_config.frame_generation_ui ? "on" : "off") +
             ", " + g_fg.status();
  } else if (command == "fg") {  // "fg" alone reports; "fg 0|2-6|dynamic" switches (and saves)
    if (!arg.empty()) {
      const int mode = arg == "dynamic" ? -1 : std::atoi(arg.c_str());
      g_config.frame_generation = mode < 0 ? -1 : mode < 2 ? 0 : std::min(mode, 6);
      g_fg.SetMode(g_config.frame_generation);
      SaveConfig();
    }
    result = "FrameGeneration=" + std::to_string(g_config.frame_generation) + ", " +
             (g_fg.loaded() ? g_fg.status() : "Streamline not loaded: " + g_fg.status());
  } else if (command == "ssr") {  // "ssr" alone reports; "ssr on|off" switches (and saves)
    if (!arg.empty()) {
      g_config.water_reflections = arg == "on";
      SaveConfig();
    }
    std::lock_guard lock(g_ssr_mutex);
    char text[400];
    std::snprintf(text, sizeof(text),
                  "%s, %s; textures %ux%u, share %.1fx%.1f, %.0f MB; chains %llu, water draws %llu, mip draws %llu, "
                  "lit draws %llu (%llu in lists decided at submission), misses %llu; previous frame whole: %s",
                  g_config.water_reflections ? "on" : "off",
                  g_ssr_failed ? g_water_ssr.status().c_str() : g_ssr_chain.load() ? "running" : "not running",
                  g_water_ssr.width(), g_water_ssr.height(), g_water_ssr.share_width(), g_water_ssr.share_height(),
                  static_cast<double>(g_water_ssr.bytes()) / 1048576.0,
                  static_cast<unsigned long long>(g_ssr_chains.load()),
                  static_cast<unsigned long long>(g_ssr_water.load()),
                  static_cast<unsigned long long>(g_ssr_steps.load()), static_cast<unsigned long long>(g_ssr_lit.load()),
                  static_cast<unsigned long long>(g_ssr_lit_dual.load()),
                  static_cast<unsigned long long>(g_ssr_misses.load()),
                  g_ssr_prev_full.load() + 2 >= g_frame.load() && g_ssr_prev_full.load() != 0 ? "yes" : "no");
    result = text;
  } else if (command == "reflexlat") {  // the frame timeline; "reflexlat markers on|off" also marks with Reflex off
    if (arg == "markers") g_reflex.set_markers(arg2 == "on");
    result = g_nvidia_ready ? g_reflex.Timeline() : DlssStatus();
  } else if (command == "objblur") {  // "objblur" alone reports; "objblur on|off" switches (and saves)
    if (!arg.empty()) {
      SetObjectBlur(arg == "on");
      SaveConfig();
    }
    result = std::string(g_config.object_blur ? "on" : "off") + ", " + g_object_blur.status() + ", " +
             std::to_string(g_object_blur.copies()) + " camera copies, " + std::to_string(g_object_blur.transforms()) +
             " transforms";
  } else if (command == "npcstage") {
    if (!arg.empty()) g_npc_stage = std::clamp(std::atoi(arg.c_str()), 1, 3);
    result = "stage " + std::to_string(g_npc_stage.load());
  } else if (command == "npctest") {  // "npctest <m>": shift every previous pose (0 = off)
    g_skin.set_test_offset(std::strtof(arg.c_str(), nullptr));
  } else if (command == "npcdist") {
    g_skin.set_max_distance(std::strtof(arg.c_str(), nullptr));
  } else if (command == "npcbones") {
    g_skin.set_max_bones(static_cast<uint32_t>(std::clamp(std::atoi(arg.c_str()), 1, 1365)));
  } else if (command == "windtrees") {
    g_config.wind_trees = arg != "off";
  } else if (command == "rrhint") {
    if (!arg.empty()) g_config.rr_foliage = FoliageStrength(std::strtof(arg.c_str(), nullptr), 0);
    result = "RR foliage stability " + std::to_string(g_config.rr_foliage.load()) +
             ", masks submitted " + std::to_string(g_hint_frames.load());
  } else if (command == "treedistance") {
    if (!arg.empty()) g_config.wind_tree_distance = std::clamp(std::atoi(arg.c_str()), 0, 500);
    result = "tree wind distance " + std::to_string(g_config.wind_tree_distance.load()) + " m (0 = unlimited)";
  } else if (command == "treebatch") {  // "on", "off" (inline, as before), "verify", "alternate": see g_tree_mode
    if (!arg.empty()) {
      g_tree_mode = arg == "off" ? 0 : arg == "verify" ? 2 : arg == "alternate" ? 3 : 1;
      g_wind.set_tree_verify(g_tree_mode.load() == 2);
    }
    static const char* const kResults[] = {"tree wind patches inline", "tree wind patches run before their lists",
                                           "tree wind patches run before their lists, checked at each draw",
                                           "tree wind patches before their lists in odd frames, inline in even ones"};
    result = kResults[std::clamp(g_tree_mode.load(), 0, 3)];
  } else if (command == "windprepass") {
    g_config.wind_prepass = arg != "off";
  } else if (command == "windcost") {
    g_wind_port.set_cost_mode(std::atoi(arg.c_str()));
  } else if (command == "windmerge") {
    g_wind_port.set_merge(arg != "off");
    g_wind_port.set_merge_debug(arg == "drawn" ? 2 : arg == "merged" ? 1 : 0);
  } else if (command == "windfull") {
    g_wind.set_full_draw(arg != "off");
  } else if (command == "winddebug") {
    g_wind.RequestDebug();
    wind_debug_request = command;
    wind_debug_frame = g_frame.load();
    return;
  } else if (command == "vmask") {
    g_config.vegetation_mask = std::strtof(arg.c_str(), nullptr);
  } else if (command == "vmaskall") {
    g_config.mask_everything = arg == "on";
  } else if (command == "ca") {
    g_config.chromatic_aberration = arg == "on";
  } else if (command == "scale") {
    // scale <render scale>: not saved
    if (!arg.empty()) {
      g_rr_active = false;
      g_config.render_scale = RenderScaleSetting(std::strtof(arg.c_str(), nullptr));
      if (g_config.render_scale < 1.0f) g_track_resource_states = true;
    }
    char text[160];
    std::snprintf(text, sizeof(text), "render scale %.3f, engine %.3f, rendering %ux%u of %ux%u",
                  g_config.render_scale.load(), g_render_scale.Get(), g_input_width.load(), g_input_height.load(),
                  g_render_width.load(), g_render_height.load());
    result = text;
  } else if (command == "stretch") {
    // stretch on|off: stretch the render-size inputs of the passes after the TAA (development)
    if (!arg.empty()) g_stretch_inputs = arg != "off";
    result = g_stretch_inputs ? "stretch on" : "stretch off";
  } else if (command == "jitter") {
    // jitter 0|<n>|@<name>: automatic, the first n of the game's series (8 = as the game), or the numbers in
    // shots/jitter_<name>.txt (development)
    if (!arg.empty()) {
      constexpr uint32_t kLast = erdlss::TaaJitter::kSeries;
      g_jitter_override.clear();
      if (arg[0] == '@') {
        std::ifstream file(g_addon_dir / L"shots" / ("jitter_" + arg.substr(1) + ".txt"));
        for (uint32_t number; file >> number;) g_jitter_override.push_back(std::clamp(number, 1u, kLast));
      } else {
        g_jitter_override.resize(std::clamp(std::atoi(arg.c_str()), 0, static_cast<int>(kLast)));
        std::iota(g_jitter_override.begin(), g_jitter_override.end(), 1u);
      }
    }
    result = g_taa_jitter.status();
  } else if (command == "rtskip" || command == "rtfeedback" || command == "rtinfo" ||
             command == "rtconstrain" || command == "rtraw") {
    if (command == "rtraw" && !arg.empty()) g_rt_raw = arg == "on";
    if (command == "rtconstrain" && !arg.empty()) g_rt_constrain = std::clamp(std::atoi(arg.c_str()), -1, 1);
    // ray tracing development switches (see OnDispatch); rtinfo: per-frame counts since the last rtinfo
    if (command == "rtskip" && !arg.empty()) g_rt_skip = static_cast<uint32_t>(std::atoi(arg.c_str()));
    if (command == "rtfeedback" && !arg.empty()) g_rt_feedback = std::clamp(std::strtof(arg.c_str(), nullptr), 0.0f, 0.995f);
    static uint64_t last_frame = 0, last[6] = {};
    const uint64_t now[6] = {g_rt_anim.load(), g_rt_refits.load(), g_rt_skipped.load(), g_rt_tlas.load(),
                             g_rt_rays.load(), g_rt_edits.load()};
    const uint64_t frames = (std::max)(uint64_t{1}, g_frame.load() - last_frame);
    double per[6];
    for (int i = 0; i < 6; ++i) per[i] = double(now[i] - last[i]) / double(frames), last[i] = now[i];
    last_frame = g_frame.load();
    char text[768];
    std::snprintf(text, sizeof(text),
                  "full-rate vegetation, raw %d, skip %u, feedback %.3f, constrain %d; per frame over %llu: "
                  "%.1f animation dispatches, %.1f refits (%.1f skipped), %.2f top-level builds, %.2f DispatchRays, "
                  "%.2f denoiser edits; totals: %llu denoiser dispatches, edit failures at steps 1-6: "
                  "%llu %llu %llu %llu %llu %llu",
                  g_rt_raw.load() ? 1 : 0, g_rt_skip.load(), g_rt_feedback.load(), g_rt_constrain.load(),
                  static_cast<unsigned long long>(frames), per[0], per[1], per[2], per[3], per[4], per[5],
                  static_cast<unsigned long long>(g_rt_denoise.load()),
                  static_cast<unsigned long long>(g_rt_edit_fail[1].load()),
                  static_cast<unsigned long long>(g_rt_edit_fail[2].load()),
                  static_cast<unsigned long long>(g_rt_edit_fail[3].load()),
                  static_cast<unsigned long long>(g_rt_edit_fail[4].load()),
                  static_cast<unsigned long long>(g_rt_edit_fail[5].load()),
                  static_cast<unsigned long long>(g_rt_edit_fail[6].load()));
    result = text;
  } else if (command == "report") {  // "report [0-2]" sets ProblemReport for this run; "report save" does what F8 does
    if (arg == "save")
      g_report_wanted = true;
    else if (!arg.empty())
      SetReportMode(std::atoi(arg.c_str()));
    result = "mode " + std::to_string(g_report_mode) + ": " + g_light_watch.Status();
  } else if (command == "lightwatch") {  // "lightwatch <name>" records until "lightwatch stop"; alone it reports
    if (arg == "stop")
      result = g_light_watch.Stop();
    else if (arg.empty())
      result = g_light_watch.Status();
    else
      result = g_light_watch.Start(g_addon_dir / L"shots" / ("lightwatch_" + arg + ".bin")) ? "recording" : "no file";
  } else if (command == "fades") {
    if (!arg.empty()) g_config.smooth_fades = arg != "off";  // fades [on|off]: the game's fade pattern moves every frame
    result = (g_config.smooth_fades ? "on, " : "off, ") + g_fades.Status();
  } else if (command == "passlog") {
    g_passlog_frame = g_frame.load() + 1;
    result = "logging the next frame's named draws to shots/passlog.txt";
  } else if (command == "rtgen") {
    // rtgen [0-4]: the sun shadow dispatch's ray generation shader: the game's, our port, our port + render-size AO
    // with PCG noise, the same with blue noise, the same with blue noise animated over frames
    if (!arg.empty()) g_rt_shadow_raygen = std::clamp(std::atoi(arg.c_str()), 0, 4);
    result = "shadow ray generation " + std::to_string(g_rt_shadow_raygen.load()) + "; " +
             erdlss::rt_pipeline::Status() + "; redirected " + std::to_string(g_rt_raygen_redirects.load()) + ", unmapped " +
             std::to_string(g_rt_raygen_unmapped.load()) + "; our AO " +
             (OurAoActive() ? (CustomRaysRecent() ? "on" : "waiting for output") : "off") +
             ": game AO dispatches skipped " + std::to_string(g_rt_ao_skipped.load()) + ", copies " +
             std::to_string(g_rt_ao_copies.load()) + " (failed " + std::to_string(g_rt_ao_copy_failed.load()) +
             "), drawn " + std::to_string(g_ao_upscales.load()) + "; " + FarAoText() + "; frame index writes " +
             std::to_string(g_rt_frame_index_writes.load()) + " (failed " + std::to_string(g_rt_frame_index_fails.load()) +
             ")";
  } else if (command == "rtfarao") {  // "rtfarao on|off": the game's screen-space AO past the reach of our AO rays
    if (!arg.empty()) g_rt_far_ao = arg != "off";
    result = FarAoText();
  } else if (command == "rtsamples") {
    if (!arg.empty()) {
      g_rt_ao_samples = static_cast<uint32_t>(std::clamp(std::atoi(arg.c_str()), 0, 16));
      g_rt_shadow_samples = static_cast<uint32_t>(std::clamp(std::atoi(arg2.c_str()), 0, 16));
    }
    result = RayGenFieldsText();
  } else if (command == "rtalpha") {  // "rtalpha <ao> <shadow>": the alpha test per ray kind, on|off|game
    const auto parse = [](const std::string& v) { return v == "on" ? 1 : v == "off" ? 0 : -1; };
    if (!arg.empty()) {
      g_rt_ao_alpha = parse(arg);
      g_rt_shadow_alpha = parse(arg2.empty() ? std::string("game") : arg2);
    }
    result = RayGenFieldsText();
  } else if (command == "rtaolen") {  // "rtaolen <meters>": the AO rays' length; 0 = the game's
    if (!arg.empty()) g_rt_ao_length = (std::max)(0.0f, std::strtof(arg.c_str(), nullptr));
    result = RayGenFieldsText();
  } else if (command == "rtshadowfar") {  // "rtshadowfar <meters>": 1 opaque shadow ray beyond it; 0 = the game's
    if (!arg.empty()) g_rt_shadow_far = (std::max)(0.0f, std::strtof(arg.c_str(), nullptr));
    result = RayGenFieldsText();
  } else if (command == "rtrandom") {
    if (arg == "log") {
      std::lock_guard lock(g_rt_random_mutex);
      g_rt_random_log.clear();
      g_rt_random_logging = true;
    } else if (arg == "free" || arg == "game") {
      g_rt_random_mode = arg == "free" ? 1 : 0;
    }
    result = std::string("frameRandom ") + (g_rt_random_mode.load() == 1 ? "free" : "game's") + ", edits " +
             std::to_string(g_rt_random_edits.load()) + ", failed " + std::to_string(g_rt_random_fails.load()) +
             " (rtrandom log writes 64 values to the log)";
  } else if (command == "rrraw" || command == "rrpreset") {
    if (command == "rrraw" && !arg.empty()) g_rr_raw_mode = arg == "none" ? 0 : arg == "all" ? 2 : 1;
    if (command == "rrpreset" && !arg.empty()) {
      g_rr_preset = dlss_models::RrSetting(std::atoi(arg.c_str()));
      if (RrProcessingActive()) g_recreate = true;
    }
    static const char* const kRaw[3] = {"none", "shadows", "all"};
    result = std::string("raw ") + kRaw[std::clamp(g_rr_raw_mode.load(), 0, 2)] + " (stochastic AO upscales " +
             std::to_string(g_ao_upscales.load()) + ")" + ", RR preset " +
             std::to_string(g_rr_preset.load()) + "; " + DlssStatus();
  } else if (command == "rrdump") {
    std::lock_guard lock(g_dump_mutex);
    g_dump_name = arg.empty() ? "rr" : arg;
    g_dump_start = g_frame.load() + 1;
    g_dump_last = 0;
    g_rr_dump_name = g_dump_name;
    dump_request = command + " " + arg;
    return;
  } else if (command == "rr") {
    // rr on|off: Ray Reconstruction instead of super resolution (saved)
    if (!arg.empty()) {
      SetRayReconstruction(arg == "on");
      SaveConfig();
    }
    result = std::string("Ray Reconstruction ") + (g_config.ray_reconstruction ? "on" : "off") +
             (g_nvidia_ready && g_dlss.rr_available() ? "" : " (not available)") + ", ray tracing " +
             (RayTracingActive() ? "on" : "off") + ", feature " +
             (g_nvidia_ready && g_dlss.has_feature() ? (g_dlss.feature_rr() ? "RR" : "SR") : "none") +
             ", guides drawn " +
             std::to_string(g_guides_runs.load()) + " times (last frame " + std::to_string(g_guides_frame.load()) +
             ", now " + std::to_string(g_frame.load()) + ")" + (g_rr_guides_failed ? ", guides failed" : "") +
             ", ordered " + std::to_string(g_guide_submissions.matched.load()) + ", missing " +
             std::to_string(g_guide_submissions.missing.load()) + ", across present " + std::to_string(g_guide_late.load()) +
             "; " + DlssStatus();
  } else if (command == "jitterinfo") {
    // jitterinfo [reset]: how often DLSS was told the camera offset the picture was drawn with (then starts counting again)
    result = g_jitter_check.status();
    for (const std::string& sample : g_jitter_check.samples()) Log(reshade::log::level::info, "Wrong camera offset, " + sample);
    if (arg == "reset") g_jitter_check.Reset();
  } else if (command == "sceneinfo") {
    result = "scene constants from other cameras rejected: " + std::to_string(g_scene_rejected.load());
  } else if (command == "prect") {
    // prect on|off: the screen copy's rectangle of particle effects after the TAA
    if (!arg.empty()) g_screen_rect_fix = arg != "off";
    result = std::string("screen copy rectangles ") + (g_screen_rect_fix.load() ? "on" : "off");
  } else if (command == "indirectfx") {
    if (!arg.empty()) g_indirect_fx = arg != "off" && arg != "0";
    result = std::string("weather correction ") + (g_indirect_fx.load() ? "on" : "off") + ", expanded " +
             std::to_string(g_weather_draws.load()) + " draws";
  } else if (command == "dualrule") {
    if (!arg.empty()) g_dual_rule = std::clamp(std::atoi(arg.c_str()), 0, 3);
    result = "dual rule " + std::to_string(g_dual_rule.load());
  } else if (command == "surprises") {
    // surprises [reset]: the kinds drawn on the unexpected side of the TAA, most often first
    std::lock_guard lock(g_kinds_mutex);
    if (arg == "reset") {
      g_surprises.clear();
      g_surprise_lines = 0;
      result = "reset";
    } else {
      std::vector<std::pair<uint64_t, Surprise>> top(g_surprises.begin(), g_surprises.end());
      std::sort(top.begin(), top.end(), [](const auto& a, const auto& b) {
        return a.second.after + a.second.before > b.second.after + b.second.before;
      });
      result = std::to_string(top.size()) + " kinds";
      for (size_t i = 0; i < top.size() && i < 12; ++i)
        result += "; " + KindName(top[i].first) + ": " + std::to_string(top[i].second.after) + " after, " +
                  std::to_string(top[i].second.before) + " before (state " + std::to_string(top[i].second.state) +
                  ")";
    }
  } else if (command == "dualinfo" || command == "dual") {
    if (command == "dual" && !arg.empty()) g_dual_enabled = arg != "off";
    result = std::string(g_dual_enabled.load() ? "on" : "off") + ", rule " + std::to_string(g_dual_rule.load()) +
             "; lists decided at submission: " +
             std::to_string(g_dual_lists.load()) + " (" +
             std::to_string(g_dual_after.load()) + " landed after the TAA), draws recorded twice: " +
             std::to_string(g_dual_draws.load()) + "; lists on the unexpected side: " +
             std::to_string(g_unhandled_after.load()) + " uncorrected after the TAA, " +
             std::to_string(g_unhandled_before.load()) + " corrected before it";
  } else if (command == "postinfo" || command == "postfix") {
    // postfix on|off: correct the passes after the TAA to full size (development)
    if (command == "postfix") g_post_fix = arg != "off";
    char text[256];
    std::snprintf(text, sizeof(text), "post fixes %s, %llu passes corrected; stretch %s (%llu runs); motion %s, "
                  "emissive %s, half depth %s",
                  g_post_fix ? "on" : "off", static_cast<unsigned long long>(g_post_fixes.load()),
                  g_stretch_failed ? "failed" : g_stretch.ready() ? "ready" : "not started",
                  static_cast<unsigned long long>(g_stretch.runs()), g_motion_src.load() ? "known" : "unknown",
                  g_emissive.load() ? "known" : "unknown", g_half_depth.load() ? "known" : "unknown");
    result = std::string(text) + "; " + g_taa_jitter.status();
  } else if (command == "upscaleat") {
    g_upscale_at_composite = arg == "composite";
    g_recreate = true;
    result = g_upscale_at_composite ? "upscaling at the composite (tonemapped input)" : "upscaling at the TAA";
  } else if (command == "mvbasis") {
    g_mv_full_basis = arg == "full";
    g_reset = true;
    result = g_mv_full_basis ? "motion vectors in output heights" : "motion vectors in render heights";
  } else {
    result = "unknown command";
  }
  FinishRemote(command + " " + arg, result);
}

// DLSS Frame Generation (FrameGeneration in the ini). Streamline loads with the game, so switching it on from off
// takes a restart; while it runs, the multiplier changes live.
void FrameGenerationOverlay() {
  const bool loaded = g_fg.loaded();
  // Off, 2x up to the GPU's maximum (4x until Streamline has said), and dynamic where supported.
  const int max = loaded ? std::clamp(g_fg.max_multiplier(), 2, 6) : 4;
  const bool dynamic = loaded && g_fg.dynamic_supported();
  const char* const names[] = {"关闭", "2x", "3x", "4x", "5x", "6x", "动态（最高至刷新率）"};
  const int values[] = {0, 2, 3, 4, 5, 6, -1};
  int index = 0;
  for (int i = 0; i < 7; ++i)
    if (values[i] == g_config.frame_generation) index = i;
  const char* const preview = names[index];
  if (ImGui::BeginCombo("帧生成", preview)) {
    for (int i = 0; i < 7; ++i) {
      if ((i >= 1 && i <= 5 && values[i] > max) || (i == 6 && !dynamic && g_config.frame_generation != -1)) continue;
      if (ImGui::Selectable(names[i], i == index)) {
        g_config.frame_generation = values[i];
        g_fg.SetMode(values[i]);
        SaveConfig();
      }
    }
    ImGui::EndCombo();
  }
  ImGui::SetItemTooltip("NVIDIA DLSS 帧生成：在游戏自身帧之间插入生成的帧，依据深度与运动矢量以及不含界面的画面生成。"
                        "需要 RTX 40 或 50 系显卡；高于 2x 需要 RTX 50 系。"
                        "需要开启硬件加速 GPU 计划（Windows 图形设置），并会同时启用 Reflex。"
                        "在游戏启动时加载：从关闭状态开启后，需下次启动才生效。");
  if (g_config.frame_generation != 0) {
    if (ImGui::Checkbox("帧生成界面重组（request B）", &g_config.frame_generation_ui)) {
      g_fg.SetUiRecomposition(g_config.frame_generation_ui);
      SaveConfig();
    }
    ImGui::SetItemTooltip("利用不含 HUD 的场景和界面透明度，使静态 HUD 元素在生成的帧里保持清晰。\n"
                          "会额外占用 GPU 时间和显存。NVIDIA 应用可以覆盖此请求。");
  }
  if (loaded && g_config.frame_generation < 0 && !dynamic)
    ImGui::TextUnformatted("  动态多帧生成不可用。帧生成已关闭。请选择固定倍率尝试。");
  else if (loaded)
    ImGui::Text("  %s", g_fg.status().c_str());
  else if (g_config.frame_generation != 0 && !g_config.allow_proton_fg && IsWine())
    ImGui::TextUnformatted("  在 Wine/Proton 下测试需要在 ini 中设置 AllowProtonFG=1 并重启。");
  else if (g_config.frame_generation != 0)
    ImGui::Text("  %s", g_fg.status() == "off" ? "下次启动游戏时生效"
                                                 : ("不可用：" + g_fg.status()).c_str());
}

void OnOverlay(effect_runtime* runtime) {
  if (runtime->get_device() != g_device) return;
  bool enabled = DlssEnabled();
  if (ImGui::Checkbox("使用 DLSS 替代游戏 TAA", &enabled)) {
    SetDlssEnabled(enabled);
    SaveConfig();
  }
  ImGui::SetItemTooltip("游戏内按 F9 切换（可在 EldenRingDLSS.ini 中修改 ToggleKey）。");
  if (g_dlss_paused) ImGui::TextWrapped("正在使用游戏 TAA。%s 切换 DLSS 可重试。", DlssStatus().c_str());
  bool rr = g_config.ray_reconstruction;
  if (ImGui::Checkbox("光线重建", &rr)) {
    SetRayReconstruction(rr);
    SaveConfig();
  }
  ImGui::SetItemTooltip("DLSS 光线重建替换游戏的实时光线追踪降噪器——它们会模糊草叶的太阳阴影，并在树下产生拖影。"
                        "需要在游戏设置中开启光线追踪（光线追踪质量）。"
                        "开启后插件会自行追踪太阳阴影和 AO 光线，"
                        "按渲染分辨率每像素各一条（EldenRingDLSS.ini 中的 RtShadowRayGen，0 表示保留游戏自身的实现）。"
                        "配合超分辨率效果最佳：4K 下 RTX 5070 Ti 在 50%% 渲染比例约 4 ms，"
                        "100%%（DLAA）约 12 ms，部分开销被被替换掉的降噪器抵消。");
  const bool rr_running = RrProcessingActive();
  if (g_config.ray_reconstruction) {
    const char* state = "  运行中";
    if (!DlssEnabled())
      state = "  需要开启 DLSS";
    else if (!g_nvidia_ready)
      state = "  正在启动";
    else if (!g_dlss.rr_available())
      state = "  不可用：缺少 nvngx_dlssd.dll 或驱动版本过旧";
    else if (g_rr_guides_failed)
      state = "  不可用：无法创建引导缓冲区（见 ReShade.log）";
    else if (!RayTracingActive())
      state = "  等待游戏开启光线追踪（设置中的光线追踪质量）";
    else if (!rr_running)
      state = "  正在启动";
    else if (OurAoActive())
      state = CustomRaysRecent() ? "  运行中（使用插件的追踪光线）"
                                 : "  运行中，等待插件的阴影输出";
    ImGui::TextUnformatted(state);
    int rr_index = dlss_models::RrIndex(g_rr_preset.load());
    if (ImGui::Combo("光线重建预设", &rr_index, dlss_models::kRrNames, dlss_models::kRrCount)) {
      g_rr_preset = dlss_models::kRrChoices[rr_index];
      if (rr_running) g_recreate = true;
      SaveConfig();
    }
    ImGui::SetItemTooltip("%s", dlss_models::kRrHelp);
    if (g_config.wind_motion && g_config.wind_trees) {
      const int model = rr_running ? g_rr_model.load() : g_rr_preset.load();
      ImGui::BeginDisabled(model != 0 && model != 6);
      float strength = g_config.rr_foliage.load();
      if (ImGui::SliderFloat("RR 植被稳定性", &strength, 0.0f, 1.0f, "%.2f", ImGuiSliderFlags_AlwaysClamp)) {
        g_config.rr_foliage = FoliageStrength(strength, 0);
        SaveConfig();
      }
      ImGui::SetItemTooltip("让光线重建减少缓慢摆动的树叶上的闪烁。如果树叶看起来发糊或出现拖影，请调低此值。"
                            "0 表示关闭该提示。需要 RR 预设 F 以及树木运动矢量。"
                            "不会改变树木或阴影的更新频率。");
      ImGui::EndDisabled();
    }
  } else if (DlssEnabled() && g_nvidia_ready && g_dlss.rr_available() && RayTracingActive()) {
    ImGui::TextUnformatted("  建议开启：游戏的光线追踪已打开");
  }

  int sr_index = dlss_models::SrIndex(g_config.preset);
  ImGui::BeginDisabled(rr_running);
  if (ImGui::Combo("超分辨率预设", &sr_index, dlss_models::kSrNames, dlss_models::kSrCount)) {
    g_config.preset = dlss_models::kSrChoices[sr_index];
    g_recreate = true;
    SaveConfig();
  }
  ImGui::EndDisabled();
  ImGui::SetItemTooltip("%s", dlss_models::kSrHelp);
  if (rr_running) ImGui::TextUnformatted("  光线重建运行时，超分辨率不生效。");
  // Applied on release: every change recreates the DLSS feature.
  static int scale_percent = 0;
  if (!ImGui::IsAnyItemActive()) scale_percent = static_cast<int>(std::lround(g_config.render_scale * 100.0f));
  ImGui::SliderInt("渲染比例", &scale_percent, static_cast<int>(kMinRenderScale * 100.0f), 100, "%d%%");
  if (ImGui::IsItemDeactivatedAfterEdit()) {
    g_rr_active = false;
    g_config.render_scale = RenderScaleSetting(scale_percent / 100.0f);
    if (g_config.render_scale < 1.0f) g_track_resource_states = true;
    SaveConfig();
  }
  ImGui::SetItemTooltip("场景按此比例（每轴）的屏幕尺寸渲染，再由 DLSS 放大：100%% 即 DLAA，"
                        "67%% 对应 DLSS 质量，58%% 平衡，50%% 性能。纹理 mip 偏移"
                        "会在下次启动时跟随改变。");
  if (DlssEnabled() && g_input_width.load() != 0)
    ImGui::Text("  实际渲染 %ux%u / %ux%u", g_input_width.load(), g_input_height.load(), g_render_width.load(),
                g_render_height.load());
  if (DlssEnabled() && TextureBiasPending(g_applied_mip_bias, g_config.mip_bias, g_config.render_scale.load()))
    ImGui::Text("  比例已即时生效。重启后纹理 mip 偏移将从 %+.2f 更新为 %+.2f。",
                g_applied_mip_bias, TextureBias(g_config.mip_bias, g_config.render_scale.load()));
  if (g_render_scale_missing) ImGui::Text("  未找到引擎的缩放控制点；按全尺寸渲染");
  if (ImGui::Checkbox("原生尺寸水面反射", &g_config.water_reflections)) SaveConfig();
  ImGui::SetItemTooltip("渲染比例低于 100%% 时，游戏也会按渲染比例追踪水面反射："
                        "4K 屏幕 50%% 时只有 960x540 而不是 1920x1080，反射显得粗糙且"
                        "充满噪点。此选项按 100%% 时的尺寸追踪，使用插件自己的缓冲区"
                        "（4K 屏幕 50%% 约 170 MB 显存，渲染比例越高占用越少）。");
  if (g_config.water_reflections && SsrWanted()) {
    std::unique_lock lock(g_ssr_mutex, std::try_to_lock);
    if (lock.owns_lock()) {
      if (g_ssr_failed)
        ImGui::Text("  不可用：%s", g_water_ssr.status().c_str());
      else if (g_water_ssr.sized() && g_ssr_chain.load())
        ImGui::Text("  追踪尺寸 %ldx%ld（%.0f MB）", std::lround(g_water_ssr.share_width()),
                    std::lround(g_water_ssr.share_height()), static_cast<double>(g_water_ssr.bytes()) / 1048576.0);
      else
        ImGui::TextUnformatted("  等待游戏的水面反射");
    }
  }
  const auto checkbox = [](const char* label, std::atomic<bool>& setting) {
    bool value = setting;
    if (!ImGui::Checkbox(label, &value)) return;
    setting = value;
    SaveConfig();
  };
  checkbox("平滑淡出", g_config.smooth_fades);
  ImGui::SetItemTooltip("游戏用固定的镂空图案来淡出靠近镜头的树、远处的树和草地，"
                        "DLSS 会把它显示成点阵、梳齿和斜线。此选项让图案每帧移动，DLSS "
                        "会将其平均，使它们看起来呈半透明。");
  checkbox("超分辨率时稳定远处草地", g_config.even_jitter);
  ImGui::SetItemTooltip("让相机在一个像素内均匀分布的几个位置间移动，数量与 DLSS "
                        "模型记忆的相当。关闭时使用 0.4.6 之前更长的那组序列，远处草地和地面"
                        "会闪烁，在 50%% 和 33%% 时最明显。光线重建始终使用较长的序列。");
  if (ImGui::Checkbox("在 DLSS 之上叠加游戏锐化", &g_config.game_sharpening)) SaveConfig();
  ImGui::SetItemTooltip("游戏自带的 TAA 锐化滤镜。关闭时直接显示 DLSS 的输出。");
  if (g_config.game_sharpening) {
    if (ImGui::SliderFloat("锐化强度", &g_config.sharpen_strength, 0.0f, 0.5f, "%.2f")) SaveConfig();
    ImGui::SetItemTooltip("游戏使用自身 TAA 时该值为 0.25。");
  }
  if (ImGui::Checkbox("使用游戏的曝光值", &g_config.game_exposure)) {
    g_reset = true;
    SaveConfig();
  }
  ImGui::SetItemTooltip("将色调映射的曝光值传给 DLSS。关闭时由 DLSS 自行估算曝光。");
  if (ImGui::Checkbox("色差（游戏默认）", &g_config.chromatic_aberration)) SaveConfig();
  ImGui::SetItemTooltip("游戏的镜头效果：红、蓝通道向左右边缘偏移最多一个像素，"
                        "使画面边缘变软。无论 DLSS 开启与否都生效。");
  if (ImGui::Checkbox("风力运动矢量", &g_config.wind_motion)) SaveConfig();
  ImGui::SetItemTooltip("为在风中摇曳的草和灌木提供运动矢量，让 DLSS（或游戏的 TAA）"
                        "能跟随它们而不是拖影。会消耗 GPU 时间（4K 草地在 1 ms 左右）。");
  if (g_config.wind_motion && g_config.wind_mode == 1) {
    ImGui::Indent();
    if (ImGui::Checkbox("树木运动矢量", &g_config.wind_trees)) SaveConfig();
    ImGui::SetItemTooltip("同时为 SpeedTree 的树木和灌木提供运动矢量。在 4K、渲染比例 0.50 的森林中"
                          "约多花 0.5 ms，并多占用约 %d MB 显存。",
                          g_config.wind_tree_capacity * 32 + 13);
    if (g_config.wind_trees) {
      int distance = g_config.wind_tree_distance.load();
      if (ImGui::SliderInt("树木风效距离", &distance, 0, 500, distance ? "%d 米" : "不限",
                           ImGuiSliderFlags_AlwaysClamp))
        g_config.wind_tree_distance = distance;
      if (ImGui::IsItemDeactivatedAfterEdit()) SaveConfig();
      ImGui::SetItemTooltip("如果远处的树闪烁，可以试试 50 米。风力运动在范围的最后四分之一内"
                            "逐渐淡出。镜头运动仍然保留。设为 0 表示不限距离。");
    }
    ImGui::Unindent();
  }
  if (ImGui::Checkbox("敌人、NPC 与动物的运动矢量", &g_config.npc_motion)) SaveConfig();
  ImGui::SetItemTooltip("游戏只为玩家角色提供运动矢量，因此 DLSS 会让移动中的敌人、"
                        "NPC 和动物出现拖影。此选项依据上一帧的姿态为它们生成运动（约 0.2-0.3 ms）。"
                        "占用约 64 MB 显存，外加树木路径的流输出缓冲区。");
  if (g_config.npc_motion && g_skin_failed.load()) ImGui::Text("  不可用：%s", g_skin.status().c_str());
  bool object_blur = g_config.object_blur;
  if (ImGui::Checkbox("仅物体运动模糊", &object_blur)) {
    SetObjectBlur(object_blur);
    SaveConfig();
  }
  ImGui::SetItemTooltip("在游戏开启运动模糊（低/中/高）时，只模糊在屏幕上和世界中"
                        "都在移动的东西：敌人、动物、挥砍。转动镜头不再使整个场景变模糊。");
  if (ImGui::Checkbox("NVIDIA Reflex 低延迟（实验性）", &g_config.reflex)) {
    if (g_fg.loaded())
      g_fg.SetReflex(g_config.reflex);
    else if (g_nvidia_ready)
      g_reflex.SetEnabled(g_config.reflex);
    SaveConfig();
  }
  ImGui::SetItemTooltip("防止 CPU 提前向 GPU 排队帧，在 GPU "
                        "成为瓶颈时降低输入延迟。由插件在呈现时添加，而非游戏本身。%s",
                        g_fg.loaded()        ? "通过 Streamline 运行，并在帧生成开启时始终启用。"
                        : g_nvidia_ready ? g_reflex.status().c_str()
                                         : "正在启动。");
  FrameGenerationOverlay();
  if (g_config.wind_motion) {
    std::unique_lock lock(g_wind_mutex, std::try_to_lock);
    if (lock.owns_lock()) {
      if (g_config.wind_mode == 1)
        ImGui::Text("  草地：%s，%zu 个管线；树木：%s，%zu 个管线；%llu 个错误%s%s",
                    g_port_ready.load() ? "运行中" : g_wind_port.status().c_str(), g_wind_port.pipeline_count(),
                    g_wind_ready.load() ? (g_config.wind_trees ? "运行中" : "已暂停")
                    : g_config.wind_trees ? g_wind.status().c_str()
                                          : "关闭",
                    g_wind.pipeline_count(), static_cast<unsigned long long>(g_wind_errors.load()),
                    g_wind_error.empty() ? "" : ": ", g_wind_error.c_str());
      else
        ImGui::Text("  %s，%zu 个管线，%llu 个错误%s%s",
                    g_wind_ready.load() ? "运行中（流输出）" : g_wind.status().c_str(),
                    g_wind.pipeline_count(), static_cast<unsigned long long>(g_wind_errors.load()),
                    g_wind_error.empty() ? "" : ": ", g_wind_error.c_str());
    }
  }
  ImGui::Text("纹理 mip 偏移：%+.2f，作用于 %llu 个采样器（EldenRingDLSS.ini 中的 MipBias 加上渲染比例的"
              "对数，启动时设定）",
              g_applied_mip_bias, static_cast<unsigned long long>(g_biased_samplers.load()));

  if (!g_nvidia_ready) {
    ImGui::TextUnformatted("DLSS：正在启动 NVIDIA 库");
  } else {
    std::unique_lock lock(g_dlss_mutex, std::try_to_lock);
    if (lock.owns_lock()) ImGui::Text("DLSS：%s", g_dlss.status().c_str());
  }
  ImGui::Text("TAA 绘制：%llu   DLSS 帧：%llu   失败：%llu",
              static_cast<unsigned long long>(g_taa_draws.load()),
              static_cast<unsigned long long>(g_dlss_frames.load()),
              static_cast<unsigned long long>(g_failures.load()));
  {
    std::lock_guard lock(g_info_mutex);
    ImGui::TextWrapped("%s", g_taa_info.c_str());
  }
  {
    std::lock_guard lock(g_scene_mutex);
    ImGui::Text("抖动（NDC）：%+.6f %+.6f   曝光 %.3g", g_scene.jitter_ndc_x, g_scene.jitter_ndc_y,
                g_scene.exposure);
  }

  if (ImGui::CollapsingHeader("问题报告")) {
    bool keep = g_report_mode != 0;
    if (ImGui::Checkbox("为问题报告记录最近 20 秒", &keep)) {
      SetReportMode(keep ? 1 : 0);
      SaveConfig();
    }
    ImGui::TextWrapped("游玩时保持开启。看到问题后立刻按 %s 或点击下方按钮：它会写出一个 zip 文件用于反馈。"
                       "可将其附在 GitHub issue 中，或把链接发到 Nexus（Nexus 不支持直接传文件）。"
                       "zip 内包含版本、设置、日志行、光照数据以及"
                       "每帧的微型灰度亮度图。其中已移除你的 Windows 用户名。不会向任何地方发送数据。"
                       "用完后请关闭：它会占用少量性能。",
                       g_report_key == VK_F8 ? "F8" : ("按键 " + std::to_string(g_report_key)).c_str());
    if (keep && ImGui::Button("立即保存报告")) g_report_wanted = true;
    std::lock_guard lock(g_report_mutex);
    if (!g_report_state.empty()) ImGui::TextWrapped("%s", g_report_state.c_str());
  }

  if (ImGui::CollapsingHeader("开发者")) {
    bool changed = ImGui::Checkbox("翻转抖动 X", &g_config.flip_jitter_x);
    changed |= ImGui::Checkbox("翻转抖动 Y", &g_config.flip_jitter_y);
    changed |= ImGui::Checkbox("翻转运动矢量", &g_config.flip_motion);
    changed |= ImGui::Checkbox("使用深度副本", &g_config.use_depth_copy);
    if (changed) {
      g_reset = true;
      SaveConfig();
    }
  }
}

void Initialize(HMODULE module) {
  wchar_t path[MAX_PATH] = {};
  GetModuleFileNameW(module, path, MAX_PATH);
  g_addon_dir = fs::path(path).parent_path();
  g_ini_path = g_addon_dir / L"EldenRingDLSS.ini";
  LoadConfig();
  // The bias is baked into samplers as the game creates them, so it follows the DLSS settings at startup. Below full
  // size, textures need log2(render / output) more (NVIDIA's guidance).
  g_applied_mip_bias = g_config.enabled ? TextureBias(g_config.mip_bias, g_config.render_scale.load()) : 0.0f;
  char text[160];
  std::snprintf(text, sizeof(text), "Loaded. DLSS %s; render scale %.2f; toggle key %d; texture mip bias %+.2f.",
                g_config.enabled ? "on" : "off", g_config.render_scale.load(), g_config.toggle_key, g_applied_mip_bias);
  Log(reshade::log::level::info, text);
}

// DRED has to be on before the device exists, and its debug interface cannot be loaded from DllMain.
bool OnCreateDevice(device_api api, uint32_t&) {
  static bool tried = false;
  if (api == device_api::d3d12 && g_config.dred && !tried) {
    tried = true;
    const bool on = erdlss::EnableDred();
    Log(on ? reshade::log::level::info : reshade::log::level::warning,
        on ? "DRED on: breadcrumbs and page faults are reported if the GPU stops."
           : "DRED unavailable (no D3D12 debug interface).");
  }
  return false;  // the API version stays as it is
}

}  // namespace

BOOL APIENTRY DllMain(HMODULE module, DWORD reason, LPVOID) {
  switch (reason) {
    case DLL_PROCESS_ATTACH:
      if (!reshade::register_addon(module)) return FALSE;
      Initialize(module);
      erdlss::Descriptors::RegisterEvents();
      state_tracking::register_events();
      reshade::register_event<reshade::addon_event::create_device>(OnCreateDevice);
      reshade::register_event<reshade::addon_event::init_device>(OnInitDevice);
      reshade::register_event<reshade::addon_event::destroy_device>(OnDestroyDevice);
      reshade::register_event<reshade::addon_event::init_command_list>(OnInitCommandList);
      reshade::register_event<reshade::addon_event::destroy_command_list>(OnDestroyCommandList);
      reshade::register_event<reshade::addon_event::reset_command_list>(OnResetCommandList);
      reshade::register_event<reshade::addon_event::close_command_list>(OnCloseCommandList);
      reshade::register_event<reshade::addon_event::bind_render_targets_and_depth_stencil>(OnBindRenderTargets);
      reshade::register_event<reshade::addon_event::create_sampler>(OnCreateSampler);
      if (g_report_mode != 0) {
        SetReportMode(g_report_mode);
        reshade::register_event<reshade::addon_event::create_pipeline>(OnCreatePipeline);
        reshade::register_event<reshade::addon_event::init_pipeline>(OnInitPipelineTimed);
      } else {
        reshade::register_event<reshade::addon_event::init_pipeline>(OnInitPipeline);
      }
      reshade::register_event<reshade::addon_event::destroy_pipeline>(OnDestroyPipeline);
      reshade::register_event<reshade::addon_event::bind_pipeline>(OnBindPipeline);
      reshade::register_event<reshade::addon_event::bind_index_buffer>(OnBindIndexBuffer);
      reshade::register_event<reshade::addon_event::draw_indexed>(OnDrawIndexed);
      reshade::register_event<reshade::addon_event::draw>(OnDraw);
      reshade::register_event<reshade::addon_event::draw_or_dispatch_indirect>(OnIndirect);
      reshade::register_event<reshade::addon_event::dispatch>(OnDispatch);
      reshade::register_event<reshade::addon_event::dispatch_rays>(OnDispatchRays);
      reshade::register_event<reshade::addon_event::build_acceleration_structure>(OnBuildAccelerationStructure);
      reshade::register_event<reshade::addon_event::init_resource>(OnInitResource);
      reshade::register_event<reshade::addon_event::destroy_resource>(OnDestroyResource);
      reshade::register_event<reshade::addon_event::execute_command_list>(OnExecuteCommandList);
      // Always available for live settings changes; the callback exits immediately until state tracking is needed.
      reshade::register_event<reshade::addon_event::barrier>(OnBarrier);
      reshade::register_event<reshade::addon_event::present>(OnPresent);
      // After every other present callback, right before the swap chain presents, and right after it.
      reshade::register_event<reshade::addon_event::present>(
          [](command_queue* queue, swapchain* sc, const rect*, const rect*, uint32_t, const rect*) {
            if (!GamePresent(queue, sc)) return;
            if (g_fg.loaded())
              g_fg.BeforePresent();
            else
              g_reflex.BeforePresent();
          });
      reshade::register_event<reshade::addon_event::finish_present>([](command_queue* queue, swapchain* sc) {
        if (!GamePresent(queue, sc)) return;
        if (g_fg.loaded())
          g_fg.AfterPresent();
        else
          g_reflex.AfterPresent();
      });
      // Frame generation pauses around fullscreen changes and resizes.
      reshade::register_event<reshade::addon_event::set_fullscreen_state>([](swapchain* sc, bool, void*) {
        if (sc->get_device() == g_device) g_fg.HoldOff();
        return false;
      });
      reshade::register_event<reshade::addon_event::destroy_swapchain>([](swapchain* sc, bool resize) {
        if (resize && sc->get_device() == g_device) g_fg.HoldOff();
      });
      reshade::register_event<reshade::addon_event::reshade_present>(OnReshadePresent);
      reshade::register_overlay(nullptr, OnOverlay);
      break;
    case DLL_PROCESS_DETACH:
      erdlss::rt_pipeline::RemoveHook();
      erdlss::FrameGeneration::RemoveHooks();
      reshade::unregister_addon(module);
      break;
  }
  return TRUE;
}
