// Standalone regressions for the addon callbacks and native wrappers. Including the event implementation keeps
// these checks on the actual helpers without exporting a test-only interface from the addon.
// SPDX-License-Identifier: MIT
#include "../src/addon.cpp"
#include "../src/model_log.hpp"
#include "kTestNone50.h"
#include "kTestNone60.h"
#include "kTestRegisters50.h"
#include "kTestRegisters51.h"
#include "kTestRegisters60.h"

#include <DirectXPackedVector.h>
#include <dxgi1_6.h>
#include <wrl/client.h>
#include <cstdio>
#include <numeric>
#include <random>
#include <set>
#include <stdexcept>

// Dlss's log callback normally runs inside ReShade. Only logging is provided in this standalone process.
extern "C" __declspec(dllexport) void ReShadeRegisterAddon() {}
extern "C" __declspec(dllexport) void ReShadeUnregisterAddon() {}
extern "C" __declspec(dllexport) void ReShadeLogMessage(void*, int, const char*) {}

namespace {
int checks = 0;
void Check(bool ok, const char* description) {
  if (!ok) throw std::runtime_error(description);
  ++checks;
}

// A D3D12 device with the debug layer when it is installed (on the GPU too if asked), a direct queue and one list for the GPU
// checks below.
struct GpuTest {
  bool validated = false;
  Microsoft::WRL::ComPtr<ID3D12Device> device;
  Microsoft::WRL::ComPtr<ID3D12CommandQueue> queue;
  Microsoft::WRL::ComPtr<ID3D12CommandAllocator> allocator;
  Microsoft::WRL::ComPtr<ID3D12GraphicsCommandList> list;
  Microsoft::WRL::ComPtr<ID3D12Fence> fence;
  HANDLE event = nullptr;
  uint64_t fence_value = 0;

  explicit GpuTest(bool on_gpu = false) {
    Microsoft::WRL::ComPtr<ID3D12Debug1> debug;
    validated = SUCCEEDED(D3D12GetDebugInterface(IID_PPV_ARGS(&debug)));
    if (validated) debug->EnableDebugLayer();
    if (validated && on_gpu) debug->SetEnableGPUBasedValidation(TRUE);
    Microsoft::WRL::ComPtr<IDXGIFactory6> factory;
    Microsoft::WRL::ComPtr<IDXGIAdapter1> adapter;
    Check(SUCCEEDED(CreateDXGIFactory2(0, IID_PPV_ARGS(&factory))), "create DXGI factory");
    Check(SUCCEEDED(factory->EnumAdapterByGpuPreference(0, DXGI_GPU_PREFERENCE_HIGH_PERFORMANCE,
                                                       IID_PPV_ARGS(&adapter))), "select GPU");
    Check(SUCCEEDED(D3D12CreateDevice(adapter.Get(), D3D_FEATURE_LEVEL_12_0, IID_PPV_ARGS(&device))),
          "create D3D12 device");
    const D3D12_COMMAND_QUEUE_DESC queue_desc = {};
    Check(SUCCEEDED(device->CreateCommandQueue(&queue_desc, IID_PPV_ARGS(&queue))), "create queue");
    Check(SUCCEEDED(device->CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT, IID_PPV_ARGS(&allocator))),
          "create allocator");
    Check(SUCCEEDED(device->CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, allocator.Get(), nullptr,
                                             IID_PPV_ARGS(&list))), "create list");
    Check(SUCCEEDED(list->Close()), "close the new list");
    Check(SUCCEEDED(device->CreateFence(0, D3D12_FENCE_FLAG_NONE, IID_PPV_ARGS(&fence))), "create fence");
    event = CreateEventW(nullptr, FALSE, FALSE, nullptr);
    Check(event != nullptr, "create completion event");
  }
  ~GpuTest() {
    if (event != nullptr) CloseHandle(event);
  }
  GpuTest(const GpuTest&) = delete;
  GpuTest& operator=(const GpuTest&) = delete;

  ID3D12GraphicsCommandList* Begin() {
    Check(SUCCEEDED(allocator->Reset()) && SUCCEEDED(list->Reset(allocator.Get(), nullptr)), "reset the list");
    return list.Get();
  }
  // Closes and executes the list, then waits until the GPU is done with everything on the queue.
  void Finish(const char* what) {
    Check(SUCCEEDED(list->Close()), "close the list");
    ID3D12CommandList* lists[] = {list.Get()};
    queue->ExecuteCommandLists(1, lists);
    Wait(what);
  }
  // Waits until the GPU is done with everything on the queue.
  void Wait(const char* what) {
    ++fence_value;
    Check(SUCCEEDED(queue->Signal(fence.Get(), fence_value)) &&
              SUCCEEDED(fence->SetEventOnCompletion(fence_value, event)) &&
              WaitForSingleObject(event, 10000) == WAIT_OBJECT_0,
          what);
  }
  // Errors and warnings of the debug layer.
  void CheckDebugLayer() {
    if (!validated) return;
    Microsoft::WRL::ComPtr<ID3D12InfoQueue> info;
    if (FAILED(device.As(&info))) return;
    uint64_t complaints = 0;
    for (UINT64 i = 0, n = info->GetNumStoredMessages(); i < n; ++i) {
      SIZE_T size = 0;
      info->GetMessage(i, nullptr, &size);
      std::vector<uint8_t> buffer(size);
      auto* const message = reinterpret_cast<D3D12_MESSAGE*>(buffer.data());
      if (FAILED(info->GetMessage(i, message, &size)) || message->Severity > D3D12_MESSAGE_SEVERITY_WARNING) continue;
      // Buffers always start in the common state, whatever state they were created with, and a clear to another value than the
      // texture was made for is only slower.
      if (message->ID == D3D12_MESSAGE_ID_CREATERESOURCE_STATE_IGNORED ||
          message->ID == D3D12_MESSAGE_ID_CLEARDEPTHSTENCILVIEW_MISMATCHINGCLEARVALUE)
        continue;
      std::fprintf(stderr, "D3D12: %s\n", message->pDescription);
      ++complaints;
    }
    Check(complaints == 0, "the D3D12 debug layer must have nothing to say");
  }
};

void CheckWeatherParticles() {
  Check(IsWeatherDraw("PS_VFX_SingleTextureCheapAboveShadow") &&
            IsWeatherDraw("PS_VFX_SingleTextureCheapGlowAboveShadow") &&
            !IsWeatherDraw("CS_VFX_StandardParticleForce") && !IsWeatherDraw("CS_VFX_StandardParticleForceYurayura") &&
            !IsWeatherDraw("PS_VFX_SingleTextureCheapAboveShadowExtra") && !IsWeatherDraw(""),
        "limit indirect corrections to identified weather draws");
  for (const auto [width, height] : {std::pair{1920u, 1080u}, {2560u, 1440u}, {2880u, 1800u},
                                    {3440u, 1440u}, {3840u, 2160u}}) {
    for (const float scale : {0.5f, 0.67f, 0.85f, 0.99f, 1.0f}) {
      const auto w = static_cast<int32_t>(EngineRenderSize(width, scale));
      const auto h = static_cast<int32_t>(EngineRenderSize(height, scale));
      CmdData data;
      data.post_fix = data.dual = true;
      data.kind_state = 0;  // rain is the first command in a previously unseen list
      data.out_width = width;
      data.out_height = height;
      data.post_scale[0] = float(w) / width;
      data.post_scale[1] = float(h) / height;
      const viewport vp = {0, 0, float(w), float(h), 0, 1};
      const rect sc{0, 0, w, h};
      Check(WeatherViewport(data, vp, sc, width, height) == (scale < 1), "expand a reduced first rain draw only");
      data.kind_state = 2;
      Check(WeatherViewport(data, vp, sc, width, height) == (scale < 1), "recognize learned after-TAA lists");
      Check(!WeatherViewport(data, vp, {0, 0, w - 10, h}, width, height) &&
                !WeatherViewport(data, vp, {1, 0, w, h}, width, height) &&
                !WeatherViewport(data, vp, sc, width / 2, height / 2),
            "preserve partial scissors, offscreen targets and subregions");
      for (int before : {1, 3, 4}) {
        data.kind_state = before;
        Check(!WeatherViewport(data, vp, sc, width, height), "never override a pre-TAA or mixed list");
      }
      data.kind_state = 2;
      data.has_taa = true;
      Check(!WeatherViewport(data, vp, sc, width, height), "skip a list before DLSS has written its result");
      data.dlss_applied = true;
      Check(WeatherViewport(data, vp, {0, 0, int(width), int(height)}, width, height) == (scale < 1),
            "expand a scaled weather viewport with a full scissor");
      data.post_fix = false;
      Check(!WeatherViewport(data, vp, sc, width, height), "preserve the engine's native path");
    }
  }
}

// Writes a recording with a light missing for 5 frames and a constant overwritten once (tools/light_watch.py reads it).
void CheckLightWatch(const fs::path& path) {
  using erdlss::LightWatch;
  Check(LightWatch::IsLight("GXLightAcc_DPointLight") && !LightWatch::IsLight("GXSimple_BlendUI"), "tell lighting passes");
  LightWatch watch;
  const erdlss::LightDraw early{"GXLightAcc_DPointLight", 0, 36, 1, {}};
  watch.Submit({early}, 0);  // before the start: ignored
  Check(watch.Start(path) && watch.active(), "start a light recording");
  for (uint64_t frame = 0; frame < 200; ++frame) {
    std::vector<erdlss::LightDraw> draws;
    for (uint32_t light = 0; light < 4; ++light) {
      if (light == 2 && frame >= 100 && frame < 105) continue;
      erdlss::LightConstants c;
      c.buffer = light + 1;
      c.reg = 4;
      c.recorded.assign(64, static_cast<uint8_t>(light + 1));
      c.submitted = c.recorded;
      if (light == 1 && frame == 150) c.submitted[8] = 99;
      draws.push_back({"GXLightAcc_DPointLight", frame, 36, 1, {c}, {{0, 7}, {5, frame < 120 ? 8u : 9u}}});
    }
    draws.push_back({"ToneMap_Test", frame, 3, 1, {}});
    watch.Submit(draws, frame);
    // At the frame's end the third light's constants have changed once; the first light's buffer is gone by then.
    if (frame == 160) watch.Forget(1);
    watch.Recheck([frame](uint64_t buffer, uint64_t, std::vector<uint8_t>& bytes) {
      Check(frame != 160 || buffer != 1, "never read a destroyed buffer");
      if (buffer == 4) return false;  // not readable any more
      std::fill(bytes.begin(), bytes.end(), static_cast<uint8_t>(buffer));
      if (buffer == 2 && frame == 150) bytes[8] = 99;
      if (buffer == 3 && frame == 160) bytes[12] = 55;
      return true;
    });
    watch.EndFrame(frame, 1000.0 + frame / 100.0, {{1, 2, 3}, 4, 5});
  }
  const std::string status = watch.Stop();
  Check(!watch.active() &&
            status.rfind("stopped, 200 frames, 995 passes, 1 constants changed before submission, 1 after it, ", 0) == 0,
        status.c_str());
  std::ifstream in(path, std::ios::binary);
  char magic[4] = {};
  Check(in.read(magic, 4) && std::string_view(magic, 4) == "LWT5", "the recording must start with its mark");

  // Kept in memory: only the last half second, with the names of passes and pipelines from before it.
  watch.StartRing(0.5);
  Check(watch.active() && watch.RingParts().empty(), "an empty ring has nothing to save");
  Check(!LightWatch::WriteParts(path, {}), "saving nothing must fail");
  for (uint64_t frame = 0; frame < 200; ++frame) {
    watch.Submit({{"GXLightAcc_DPointLight", frame, 36, 1, {}}}, frame);
    if (frame == 180) watch.Pipeline("Late_Material", 1001.795, 12.5f, 3.0f);
    watch.EndFrame(frame, 1000.0 + frame / 100.0, {{1, 2, 3}, 4, 5});
  }
  const std::vector<LightWatch::Part> parts = watch.RingParts();
  Check(parts.size() >= 51 && parts.size() <= 52, "the ring must hold its seconds and no more");
  fs::path ring = path;
  ring.replace_extension(".ring.bin");
  Check(LightWatch::WriteParts(ring, parts) && fs::file_size(ring) > 51 * 36, "save the ring");
  Check(watch.active() && !watch.RingParts().empty(), "saving must not stop the ring");
  watch.Stop();
  Check(!watch.active() && watch.RingParts().empty(), "stopping empties the ring");
}

std::map<std::string, std::string> ReadZip(const fs::path& path) {
  std::ifstream in(path, std::ios::binary);
  const std::string bytes((std::istreambuf_iterator<char>(in)), {});
  std::map<std::string, std::string> files;
  mz_zip_archive zip = {};
  Check(mz_zip_reader_init_mem(&zip, bytes.data(), bytes.size(), 0) != 0, "a report must be a readable zip");
  for (mz_uint i = 0; i < mz_zip_reader_get_num_files(&zip); ++i) {
    mz_zip_archive_file_stat stat = {};
    size_t size = 0;
    Check(mz_zip_reader_file_stat(&zip, i, &stat) != 0, "read a zip entry");
    void* const data = mz_zip_reader_extract_to_heap(&zip, i, &size, 0);
    Check(data != nullptr, "unpack a zip entry");
    files[stat.m_filename].assign(static_cast<const char*>(data), size);
    mz_free(data);
  }
  mz_zip_reader_end(&zip);
  return files;
}

// The brightness picture on the GPU: left half 1, right half 4, with a NaN that must not spread.
void CheckReportPicture() {
  using Microsoft::WRL::ComPtr;
  GpuTest gpu(true);
  ID3D12Device* const device = gpu.device.Get();
  ID3D12GraphicsCommandList* const list = gpu.Begin();
  ComPtr<ID3D12Resource> scene, upload;
  constexpr uint32_t w = 1280, h = 720, pitch = w * 8;
  D3D12_HEAP_PROPERTIES heap = {};
  heap.Type = D3D12_HEAP_TYPE_DEFAULT;
  D3D12_RESOURCE_DESC desc = {};
  desc.Dimension = D3D12_RESOURCE_DIMENSION_TEXTURE2D;
  desc.Width = w, desc.Height = h, desc.DepthOrArraySize = desc.MipLevels = 1;
  desc.Format = DXGI_FORMAT_R16G16B16A16_FLOAT;
  desc.SampleDesc.Count = 1;
  desc.Flags = D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS;
  Check(SUCCEEDED(device->CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc, D3D12_RESOURCE_STATE_COPY_DEST, nullptr,
                                                  IID_PPV_ARGS(&scene))), "create a scene texture");
  heap.Type = D3D12_HEAP_TYPE_UPLOAD;
  D3D12_RESOURCE_DESC buffer = {};
  buffer.Dimension = D3D12_RESOURCE_DIMENSION_BUFFER;
  buffer.Width = uint64_t{pitch} * h, buffer.Height = buffer.DepthOrArraySize = buffer.MipLevels = 1;
  buffer.SampleDesc.Count = 1;
  buffer.Layout = D3D12_TEXTURE_LAYOUT_ROW_MAJOR;
  Check(SUCCEEDED(device->CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &buffer, D3D12_RESOURCE_STATE_GENERIC_READ,
                                                  nullptr, IID_PPV_ARGS(&upload))), "create an upload buffer");
  uint16_t* pixels = nullptr;
  Check(SUCCEEDED(upload->Map(0, nullptr, reinterpret_cast<void**>(&pixels))), "map the upload buffer");
  const uint16_t one = DirectX::PackedVector::XMConvertFloatToHalf(1.0f), four = DirectX::PackedVector::XMConvertFloatToHalf(4.0f);
  for (uint32_t y = 0; y < h; ++y)
    for (uint32_t x = 0; x < w * 4; ++x) pixels[y * w * 4 + x] = y < 20 && x < 80 ? uint16_t{0x7E00} : x < w * 2 ? one : four;
  upload->Unmap(0, nullptr);
  D3D12_TEXTURE_COPY_LOCATION to = {scene.Get(), D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX, {}}, from = {};
  from.pResource = upload.Get();
  from.Type = D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT;
  from.PlacedFootprint.Footprint = {desc.Format, w, h, 1, pitch};
  list->CopyTextureRegion(&to, 0, 0, 0, &from, nullptr);
  D3D12_RESOURCE_BARRIER barrier = {};
  barrier.Type = D3D12_RESOURCE_BARRIER_TYPE_TRANSITION;
  barrier.Transition = {scene.Get(), 0, D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_UNORDERED_ACCESS};
  list->ResourceBarrier(1, &barrier);
  erdlss::ReportPicture picture;
  Check(picture.Record(list, scene.Get(), 10) && picture.Record(list, scene.Get(), 11), "record two pictures");
  Check(!picture.Record(list, upload.Get(), 12) && !picture.failed(), "an unsupported format is left out, not a failure");
  gpu.Finish("run the picture on the GPU");
  Check(device->GetDeviceRemovedReason() == S_OK, "the picture must not end the device");
  std::vector<uint64_t> taken;
  bool right = true;
  const auto take = [&](uint64_t frame, const uint8_t* tiles) {
    taken.push_back(frame);
    for (uint32_t y = 0; y < 36; ++y)
      for (uint32_t x = 0; x < 64; ++x) {
        const int value = tiles[y * 64 + x], expected = y == 0 && x == 0 ? 0 : x < 32 ? 140 : 160;
        right = right && std::abs(value - expected) <= 1;
      }
  };
  picture.Collect(12, take);
  Check(taken.empty(), "a picture the GPU may still be drawing must wait");
  picture.Collect(16, take);
  Check(taken.size() == 1 && taken[0] == 10, "take the finished picture only");
  picture.Collect(40, take);
  picture.Collect(41, take);
  Check(taken.size() == 2 && taken[1] == 11 && right, "each picture once, with a tenth of a stop per step");
  // More frames than slots, each in a list of its own, as in the game.
  for (uint64_t frame = 100; frame < 130; ++frame) {
    Check(picture.Record(gpu.Begin(), scene.Get(), frame), "record one frame's picture");
    gpu.Finish("run one frame's picture");
    picture.Collect(frame, take);
  }
  picture.Collect(200, take);
  Check(taken.size() == 32 && taken[2] == 100 && taken[31] == 129 && right, "a picture of every frame, in order");

  // The small pictures of the light, by a pixel shader: a channel, the brightness, and a scene in a quarter of its texture.
  erdlss::ReportLight light;
  using Source = erdlss::ReportLight::Source;
  const Source whole[] = {{scene.Get(), 0, {1, 0, 0, 0}}, {scene.Get(), 4}}, quarter[] = {{scene.Get(), 7}}, buffers[] = {{upload.Get(), 1}};
  std::vector<uint64_t> lit;
  right = true;
  const auto take_light = [&](uint64_t frame, const uint8_t* tiles, uint8_t cells) {
    lit.push_back(frame);
    right = right && cells == ((1 << 0) | (1 << 4) | (1 << 7));
    for (uint32_t y = 0; y < 18; ++y)
      for (uint32_t x = 0; x < 32; ++x) {
        const bool corner = x == 0 && y == 0;  // a quarter of it is NaN in the whole scene, all of it in the quarter
        const int all = corner ? 136 : x < 16 ? 140 : 160, part = corner ? 0 : 140;
        const uint8_t* const row = tiles + y * erdlss::ReportLight::kWidth + x;
        right = right && std::abs(row[0] - all) <= 1 && std::abs(row[4 * 32] - all) <= 1 && std::abs(row[7 * 32] - part) <= 1;
      }
  };
  for (uint64_t frame = 300; frame < 330; ++frame) {
    gpu.Begin();
    if (frame == 300) {
      barrier.Transition = {scene.Get(), 0, D3D12_RESOURCE_STATE_UNORDERED_ACCESS, D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE};
      list->ResourceBarrier(1, &barrier);
    }
    Check(light.Record(list, whole, 2, w, h, frame) && light.Record(list, quarter, 1, w / 2, h / 2, frame) &&
              light.Record(list, buffers, 1, w, h, frame) && !light.failed(),
          "draw one frame's light, and leave out what is not a texture");
    gpu.Finish("run one frame's light");
    light.Collect(frame, take_light);
    Check(lit.size() == (frame < 306 ? 0 : frame - 305), "take each frame's light once the GPU is done with it");
  }
  light.Collect(400, take_light);
  Check(lit.size() == 30 && lit[0] == 300 && lit[29] == 329 && right, "the light of every frame, in order");
  gpu.CheckDebugLayer();
  picture.Shutdown();
  light.Shutdown();
}

void CheckProblemReport(const fs::path& folder) {
  namespace report = erdlss::report;
  using erdlss::LightWatch;
  // Names of the player and the PC.
  const std::vector<report::Secret> secrets = {
      {L"C:\\Users\\Jos\u00e9 Ann", L"<user folder>"}, {L"Jos\u00e9 Ann", L"<user>", true}, {L"Al", L"<user>", true}, {L"DESK-7", L"<computer>", true}};
  Check(report::Scrub(report::Utf8(L"load c:/users/jos\u00c9 ann/Mods/x.dll"), secrets) == "load <user folder>/Mods/x.dll",
        "hide the user folder in any case and slash");
  Check(report::Scrub("Al on desk-7: Also ALL Total_Al al", secrets) == "<user> on <computer>: Also ALL Total_Al <user>",
        "hide a short name only as a word");
  Check(report::Scrub("D:\\Users\\someone else\\a.txt \"C:/Users/bob\" E:\\Games", secrets) ==
            "D:\\Users\\<user>\\a.txt \"C:/Users/<user>\" E:\\Games", "hide other accounts' folders");
  std::stringstream log;
  log << "10:00 | INFO  | Initializing crosire's ReShade version '6.9.1'\r\n10:00 | DEBUG | noise\n";
  for (int i = 0; i < 30; ++i) log << "10:01 | INFO  | [ERDLSS] line " << i << "\n";
  log << "10:02 | ERROR | something broke\n";
  const std::string picked = report::PickLog(log, 5, 4);
  Check(picked.find("noise") == std::string::npos && picked.find("6.9.1'\n") != std::string::npos &&
            picked.find("line 3\n... 23 lines left out ...\n") != std::string::npos &&
            picked.find("something broke") != std::string::npos, "keep the log lines that help");
  fs::create_directories(folder);
  {
    const std::u16string game = u"\ufeff<?xml version=\"1.0\" encoding=\"UTF-16\" ?>\r\n<config><ScreenMode>FULLSCREEN</ScreenMode>\r\n"
                                u"<Resolution-FullScreenWidth>3840</Resolution-FullScreenWidth>\r\n<SSAO>MAX</SSAO>\r\n</config>\r\n";
    std::ofstream(folder / L"GraphicsConfig.xml", std::ios::binary)
        .write(reinterpret_cast<const char*>(game.data()), static_cast<std::streamsize>(game.size() * 2));
  }
  Check(report::GameSettings(folder / L"GraphicsConfig.xml") == "ScreenMode FULLSCREEN, SSAO MAX" &&
            report::GameSettings(folder / L"none.xml") == "not found", "read the game's graphics settings");
  Check(report::FileVersion(report::ModulePath(nullptr).parent_path() / L"EldenRingDLSS.addon64") == ERDLSS_VERSION ".0" &&
            report::FileVersion(L"none") == "unknown",
        "read a file version");

  // A whole report, from the settings file to the zip, as F8 makes it.
  std::error_code ec;
  fs::remove_all(folder / L"reports", ec);
  fs::create_directories(folder);
  g_addon_dir = folder;
  g_ini_path = folder / L"EldenRingDLSS.ini";
  wchar_t user[MAX_PATH] = {};
  GetEnvironmentVariableW(L"USERPROFILE", user, MAX_PATH);
  std::ofstream(g_ini_path) << "[EldenRingDLSS]\nEnabled=1\nProblemReport=1\n";
  std::ofstream(folder / L"ReShade.log") << "10:00 | INFO  | [ERDLSS] Loaded from " << report::Utf8(user) << "\\Mods.\n";
  SetReportMode(1);
  Check(g_light_watch.active() && g_light_watch.compact(), "the setting starts the compact recorder");
  for (uint64_t frame = 0; frame < 900; ++frame) {
    std::vector<erdlss::LightDraw> draws;
    for (uint32_t i = 0; i < 40; ++i) draws.push_back({"GXFlver_Test", frame, 300, 2, {}});
    erdlss::LightConstants light, zone;
    light.reg = 1, zone.reg = 3;
    light.recorded = light.submitted = std::vector<uint8_t>(208, static_cast<uint8_t>(frame));
    zone.recorded = zone.submitted = std::vector<uint8_t>(64, 7);
    draws.push_back({"GXEnvMapRegion[Box][DiffSpc][Lerp]", frame, 36, 1, {zone}});
    if (frame < 600 || frame >= 610) draws.push_back({"GXLightAcc_DPointLightShadowed1", frame, 36, 1, {light}});
    erdlss::LightDraw shadow = {"depth target 8192x4096 #a1b0, part 0,0 4096x4096", frame, 50, frame == 650 ? 190000u : 200000u};
    shadow.draws = 50;
    draws.push_back(shadow);
    g_light_watch.Submit(draws, frame);
    std::vector<uint8_t> tiles(erdlss::ReportPicture::kBytes, 100);
    if (frame >= 600 && frame < 610) std::fill(tiles.begin(), tiles.begin() + 1000, uint8_t{85});
    g_light_watch.Picture(frame, tiles.data(), erdlss::ReportPicture::kWidth, erdlss::ReportPicture::kHeight);
    // The same darkening in the light of the zones and in the finished light.
    std::vector<uint8_t> parts(erdlss::ReportLight::kBytes, 100);
    if (frame >= 600 && frame < 610)
      for (uint32_t y = 0; y < 8; ++y)
        for (const uint32_t cell : {4u, 6u}) std::fill_n(parts.begin() + y * 256 + cell * 32, 32, uint8_t{85});
    g_light_watch.Parts(frame, parts.data(), erdlss::ReportLight::kWidth, erdlss::ReportLight::kHeight, 0xFF);
    using Facts = erdlss::FrameFacts;
    Facts facts = {{1, 2, 3}, frame < 700 ? 4.0f : 6.0f, 5, Facts::kDlss | Facts::kFgScene | Facts::kFgUi | Facts::kFgAsked, 2560, 1440};
    if (frame == 400) facts.state |= Facts::kDlssReset;
    if (frame >= 500 && frame < 520) facts.state &= ~(Facts::kFgUi | Facts::kFgAsked);
    if (frame >= 800) facts.width = 1920, facts.height = 1080;
    g_light_watch.EndFrame(frame, 1000.0 + frame / 60.0, facts);
  }
  SaveReport();
  fs::path zip;
  for (int wait = 0; wait < 100 && zip.empty(); ++wait) {
    Sleep(100);
    if (fs::exists(folder / L"reports"))
      for (const auto& file : fs::directory_iterator(folder / L"reports"))
        if (file.path().extension() == L".zip") zip = file.path();
  }
  g_report_thread.Wait();
  Check(!zip.empty() && !fs::exists(zip.string() + ".part"), "the report must be written");
  auto files = ReadZip(zip);
  Check(files.size() == 3 && files["lighting.bin"].rfind("LWT5", 0) == 0, "a report holds its three files");
  Check(files["report.txt"].find("Add-on: " ERDLSS_VERSION "\n") != std::string::npos &&
            files["report.txt"].find("ProblemReport=1") != std::string::npos &&
            files["report.txt"].find("ReShade effects: ") != std::string::npos &&
            files["report.txt"].find("Game settings: ") != std::string::npos &&
            files["report.txt"].find("0 constants dropped because their memory had gone to another pass") != std::string::npos &&
            files["report.txt"].find("Loaded files: ") != std::string::npos, "the text has versions, settings and loaded files");
  Check(files["log.txt"].find("Loaded from <user folder>\\Mods.") != std::string::npos, "the log has no personal folder");
  for (const auto& [name, body] : files)
    Check(body.find(report::Utf8(user)) == std::string::npos, "no file names the user folder");
  Check(fs::file_size(zip) < 1000000, "this report must be small");
  std::printf("%s: %llu KB\n%s", zip.string().c_str(), static_cast<unsigned long long>(fs::file_size(zip) >> 10),
              files["report.txt"].c_str());
  SetReportMode(0);
  Check(!g_light_watch.active(), "switching it off stops the recorder");
  CheckReportPicture();
}

void CheckModelSelection() {  using namespace dlss_models;
  for (auto name : {L"NVIDIA GeForce RTX 2060 SUPER", L"NVIDIA GeForce RTX 3080 Ti Laptop GPU", L"rtx 3060",
                    L"NVIDIA RTX A4000", L"NVIDIA RTX A500 Laptop GPU", L"NVIDIA TITAN RTX", L"Quadro RTX 6000"})
    Check(PreferK(0x10de, name), "prefer SR K on older RTX adapters");
  for (auto name : {L"GeForce RTX 4090", L"RTX 5070 Ti", L"RTX 2000 Ada Generation", L"RTX PRO 2000 Blackwell",
                    L"RTX 6000 Ada Generation", L"Unknown", L"", L"RTX 30", L"GTX 2080"})
    Check(!PreferK(0x10de, name), "use the SDK choice without positive pre-Ada identification");
  Check(!PreferK(0x1002, L"RTX 3060") && !PreferK(nullptr), "skip missing and non-NVIDIA devices");
  Check(SrHint(kAuto, true) == kK && SrHint(kAuto, false) == kSdk, "Auto adjusts SR only");
  for (int m : kSrChoices) {
    Check(kSrChoices[SrIndex(m)] == m, "SR combo round-trip");
    if (m != kAuto) Check(SrHint(m, true) == m && SrHint(m, false) == m, "explicit SR overrides Auto");
  }
  for (int m : kRrChoices)
    Check(RrSetting(m) == m && kRrChoices[RrIndex(m)] == m, "RR combo round-trip");
  Check(SrSetting(4) == kAuto && SrSetting(6) == kAuto && RrSetting(11) == kSdk && RrSetting(-1) == kSdk,
        "invalid presets do not leak across features");
  ModelLog log;
  log.Begin(false, "Performance");
  log.Observe("NgxRayReconstruction:: (Perf) Using Default Overriden Preset Preset_D");
  log.Observe("NgxDltss:: (DLAA) App hint Preset K");
  log.Observe("NgxDltss:: (Perf) App hint Preset M\n");
  Check(log.Finish() == 13, "report only the active feature and quality mode");
  log.Begin(true, "Ultra Performance");
  log.Observe("NgxRayReconstruction:: (UltraPerf) Using Default Overriden Preset Preset_D");
  log.Observe("NgxRayReconstruction:: (UltraPerf) Using DRS Overridden Preset Preset_F\r\n");
  Check(log.Finish() == -6, "show a driver override even if the app hint also appeared");
  log.Begin(false, "Quality");
  log.Observe("NgxDltss:: (Quality) Preset K (ignored)");
  Check(log.Finish() == 0 && ModelStatus(false, -1, 0, 0) == "SR Auto, NVIDIA default", "do not guess at missing data");
}

void CheckRestBlur() {
  Check(BokehLevels("SceneBokeh_DownSamplePS") == 0 && BokehLevels("PointSampleColor1") == 0 &&
            BokehLevels("SceneBokeh_SimpleBlurPS_extra") == 0, "restrict the change to final scene blur passes");
  for (const char* name : {"SceneBokeh_SimpleBlurPS", "SceneBokeh_SimpleBlurCBPS",
                           "SceneBokeh_SimpleBlurFadePS", "SceneBokeh_SimpleBlurCBFadePS"}) {
    const uint32_t n = BokehLevels(name);
    Check(n == (std::strstr(name, "Fade") ? 4u : 3u), "blur and fade read three and four levels respectively");
    for (const float scale : {0.5f, 0.67f, 1.0f}) {
      const float sx = EngineRenderSize(3840, scale) / 3840.0f, sy = EngineRenderSize(2160, scale) / 2160.0f;
      float values[16] = {};
      for (int i = 0; i < 4; ++i) {
        const float w = static_cast<float>(960 >> i), h = static_cast<float>((540 + (1 << i) - 1) >> i);
        values[4*i] = std::round(w * sx) / w;
        values[4*i + 1] = std::round(h * sy) / h;
        values[4*i + 2] = 1 / w;
        values[4*i + 3] = 1 / h;
      }
      float expected[16];
      std::memcpy(expected, values, sizeof(values));
      for (uint32_t i = 0; i < n; ++i) expected[4*i] = expected[4*i + 1] = 1;
      Check(FixBokehScales(values, n, sx, sy) == (scale < 1), "only reduced render sizes need adjustment");
      Check(std::memcmp(values, expected, sizeof(values)) == 0, "use full scene and preserve texel sizes and padding");
      Check(!FixBokehScales(values, n, sx, sy), "a repeated post pass must be a no-op");
    }
  }
  float unrelated[16] = {0.5f, 0.33f, 0, 0, 0, 0, 0, 0, 1, 1, 0, 0, NAN, 0.5f, 0, 0};
  Check(!FixBokehScales(unrelated, 4, 0.5f, 0.5f), "ignore mismatched, unused, native and invalid pairs");
}

void CheckJitterSets() {
  using namespace erdlss::jitter_sets;
  using dlss_models::kK, dlss_models::kL, dlss_models::kM;
  using Numbers = std::span<const uint32_t>;
  const auto choose = [](uint32_t width, uint32_t height, int model, bool even = true) {
    return ChooseJitter(width, height, 3840, 2160, model, false, even);
  };
  const auto same = [](Numbers a, Numbers b) { return std::ranges::equal(a, b); };
  const auto gives = [&](int model, Numbers set, std::initializer_list<std::array<uint32_t, 2>> sizes) {
    return std::ranges::all_of(sizes, [&](const auto& size) { return same(choose(size[0], size[1], model), set); });
  };
  Check(choose(3840, 2160, kK).empty() && choose(3840, 2160, kM).empty() && choose(3840, 2160, 0, false).empty(),
        "the game's jitter at native size");
  Check(ChooseJitter(0, 0, 0, 0, 0, false, true).empty(), "no jitter of ours before the first frame");
  for (const int model : {kL, kM})
    Check(gives(model, kSlanted12, {{1268, 712}, {1920, 1080}, {2228, 1252}, {2560, 1440}, {3264, 1836}}), "a short cycle for L and M");
  for (const int model : {5, 10, kK, 0}) {
    Check(gives(model, kGrid6x4, {{1268, 712}, {2228, 1252}, {2536, 1428}}), "6 x 4 at a third and between a half and two thirds");
    Check(gives(model, kGrid4x4, {{1920, 1080}, {2572, 1448}, {3264, 1836}}), "4 x 4 at a half and above two thirds");
    Check(gives(model, kGrid6x3, {{2560, 1440}}) && same(ChooseJitter(1280, 720, 1920, 1080, model, false, true), kGrid6x3),
          "6 x 3 at exactly two thirds");
  }
  Check(choose(2560, 1440, kK, false).size() == 18 && choose(1920, 1080, kM, false).size() == 32 &&
            choose(1268, 712, kL, false).size() == 64, "the long cycle without EvenJitter");
  Check(RenderScaleSetting(0.67f) == 2.0f / 3.0f && RenderScaleSetting(0.667f) == 2.0f / 3.0f, "Quality is two thirds");
  Check(EngineRenderSize(3840, RenderScaleSetting(0.67f)) == 2560 && EngineRenderSize(2160, RenderScaleSetting(0.67f)) == 1440,
        "Quality renders 1440p for 4K");
  Check(RenderScaleSetting(0.66f) == 0.66f && RenderScaleSetting(0.1f) == kMinRenderScale && RenderScaleSetting(2) == 1.0f,
        "other scales stay as they are, within the limits");

  // The recipes of the sets: the numbers of the game's series closest to these places.
  using erdlss::Halton;
  std::vector<uint32_t> numbers;
  const auto nearest = [](float x, float y) {
    uint32_t best = 0;
    float distance = 0.02f;  // render pixels
    for (uint32_t i = 1; i <= erdlss::TaaJitter::kSeries; ++i)
      if (const float d = std::hypot(Halton(i, 2) - x, Halton(i, 3) - y); d < distance) best = i, distance = d;
    return best;
  };
  for (const uint32_t column : {0, 4, 11, 3, 7, 10, 6, 2, 1, 9, 5, 8})
    numbers.push_back(nearest((column + 0.5f) / 12, ((5 * column + 9) % 12 + 0.5f) / 12));
  Check(same(numbers, kSlanted12), "the slanted set");
  const auto check_grid = [&](uint32_t columns, uint32_t rows, Numbers set) {
    const uint32_t round = std::lcm(columns, rows);  // then the same places would come again: start one row further
    numbers.clear();
    for (uint32_t t = 0; t < columns * rows; ++t) {
      const uint32_t column = t % 2 * columns / 2 + t % columns / 2, row = (t + t / round) % rows;
      numbers.push_back(nearest((column + 0.5f) / columns, (row + 0.5f) / rows));
    }
    Check(same(numbers, set), "the grid");
    Check(std::set(numbers.begin(), numbers.end()).size() == columns * rows, "every place once");
  };
  check_grid(4, 4, kGrid4x4);
  check_grid(6, 3, kGrid6x3);
  check_grid(6, 4, kGrid6x4);
}

void CheckJitterCheck() {
  using erdlss::JitterCheck, erdlss::JitterOffset;
  JitterCheck check;
  // A frame drawn with `drawn`, and what DLSS was told for it.
  const auto told = [&](const JitterOffset* counter, JitterOffset constants, JitterOffset drawn) {
    const JitterCheck::Frame frame = check.Record(counter, constants, 1920, 1080);
    check.SubmitScene(0.9f, 0.9f);  // an earlier list of another frame: the last one before the TAA counts
    check.SubmitScene(drawn.x * 2 / 1920, -drawn.y * 2 / 1080);
    check.SubmitTaa(frame, 1);
    return frame.told;
  };
  const auto is = [](JitterOffset a, JitterOffset b) { return a.x == b.x && a.y == b.y; };
  const auto counts = [&](const char* text) { return check.status().find(text) != std::string::npos; };
  const JitterOffset now{0.25f, -0.125f}, before{-0.375f, 0.4375f};
  Check(is(told(nullptr, before, now), before) && counts("0 right, 1 wrong (") && counts("not known 1,") &&
            check.samples().size() == 1, "the scene constants while nothing else is known");
  check.Reset();
  Check(is(told(&now, before, now), now) && counts("1 right, 0 wrong (") && check.samples().empty(),
        "the counter from the first frame, whatever the constants say");
  for (int i = 0; i < 1000; ++i) told(&now, before, now);
  Check(is(told(&now, before, now), now) && !counts("NOT TRUSTED"), "stale constants never cast doubt on the counter");
  for (int i = 0; i < 1000; ++i) told(&before, before, now);
  Check(!counts("NOT TRUSTED"), "nor do frames that neither source has right");
  for (int i = 0; i < JitterCheck::kDoubts - 1; ++i) told(&before, now, now);
  told(&now, before, now);
  Check(!counts("NOT TRUSTED"), "one right frame ends the doubts");
  for (int i = 0; i < JitterCheck::kDoubts; ++i) Check(is(told(&before, now, now), before), "the counter until it has failed long enough");
  Check(is(told(&before, now, now), now) && counts("NOT TRUSTED"), "then the constants");
  told(&now, now, now);
  Check(is(told(&now, before, now), now) && !counts("NOT TRUSTED"), "and the counter again once it is right");
  check.Reset();
  const JitterCheck::Frame frame = check.Record(&now, before, 1920, 1080);
  check.SubmitTaa(frame, 1);
  check.SubmitTaa({}, 1);
  Check(counts("0 right, 0 wrong ("), "no verdict without a scene list or a TAA");

  // Until the filter is found the game goes through its own positions, so each frame tells the next, however old the constants
  // are, also across a frame without a verdict and with two frames on their way.
  JitterCheck order;
  const auto position = [](uint32_t taa) {
    const uint32_t number = (taa + 3) % 8 + 1;
    return JitterOffset{erdlss::Halton(number, 2) - 0.5f, erdlss::Halton(number, 3) - 0.5f};
  };
  const auto submit = [&](const JitterCheck::Frame& taa, uint32_t i, bool scene) {
    if (scene) order.SubmitScene(position(i).x * 2 / 1920, -position(i).y * 2 / 1080);
    order.SubmitTaa(taa, i);
  };
  for (uint32_t i = 0; i < 40; ++i) submit(order.Record(nullptr, position(i + 7), 1920, 1080), i, i % 10 != 5);
  for (uint32_t i = 40; i < 60; i += 2) {
    const JitterCheck::Frame first = order.Record(nullptr, position(i + 7), 1920, 1080);
    const JitterCheck::Frame second = order.Record(nullptr, position(i + 7), 1920, 1080);
    submit(first, i, true);
    submit(second, i + 1, true);
  }
  Check(order.status().find("55 right, 1 wrong (the filter's counter 0 right, 0 wrong, not known 56, then the game's order 55 right, "
                            "0 wrong;") == 0, "the game's order from the second frame on");
}

// The search for the TAA filters finds an object in the middle of reserved memory and leaves the unused pages around it unused.
void CheckFilterSearch() {
  constexpr size_t kPage = 4096, kPages = 8192;
  auto* const memory = static_cast<uint8_t*>(VirtualAlloc(nullptr, kPages * kPage, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE));
  Check(memory != nullptr, "memory for the search");
  if (memory == nullptr) return;
  const auto in_memory = [&] {
    std::vector<PSAPI_WORKING_SET_EX_INFORMATION> pages(kPages);
    for (size_t i = 0; i < kPages; ++i) pages[i].VirtualAddress = memory + i * kPage;
    Check(QueryWorkingSetEx(GetCurrentProcess(), pages.data(), static_cast<DWORD>(pages.size() * sizeof(pages[0]))),
          "ask which pages are in memory");
    return std::ranges::count_if(pages, [](const auto& page) { return page.VirtualAttributes.Valid != 0; });
  };
  const uintptr_t vtable = reinterpret_cast<uintptr_t>(memory) + 0x1230;  // any value that nothing else holds
  const auto plant = [&](size_t offset, uint32_t mode, uint32_t phases) {
    std::memcpy(memory + offset, &vtable, 8);
    std::memcpy(memory + offset + 0xC, &mode, 4);
    std::memcpy(memory + offset + 0x64, &phases, 4);
    return reinterpret_cast<uintptr_t>(memory) + offset;
  };
  const uintptr_t used = plant(5000 * kPage + 0xAC0, 4, 8), unused = plant(5000 * kPage + 0xEC0, 3, 8);
  const uintptr_t last = plant(5002 * kPage - 0x140, 3, 2048);
  plant(6000 * kPage + 0x10, 977423648, 8);  // the value alone, amid other data
  Check(in_memory() == 3, "three pages in use before the search");
  uint64_t read = 0;
  const std::vector<uintptr_t> found = erdlss::TaaJitter::FindObjects(vtable, &read);
  Check(found == std::vector<uintptr_t>{used, unused, last}, "every filter, and nothing else");
  Check(in_memory() == 3, "the search leaves unused pages alone");
  Check(read >= 3 * kPage, "it read the pages in use");
  VirtualFree(memory, 0, MEM_RELEASE);
}

void CheckRrTransitions() {
  const auto rr_steps = [](uint32_t width, uint32_t height) {
    const auto numbers = ChooseJitter(width, height, 3840, 2160, 6, true, true);
    for (size_t i = 0; i < numbers.size(); ++i) Check(numbers[i] == i + 1, "RR uses the game's series from its start");
    return numbers.size();
  };
  Check(rr_steps(3840, 2160) == 32, "RR uses 32 positions at native size");
  Check(rr_steps(2560, 1440) == 32, "RR uses at least 32 at Quality");
  Check(rr_steps(1920, 1080) == 32, "RR uses 32 at 50%");
  Check(rr_steps(1268, 712) == 64, "RR uses 64 at a third");
  Check(GuideExtent(2560, 1440) != GuideExtent(1440, 2560), "guide dimensions include both axes");
  Check(FoliageStrength(1.0f, 0) == 1.0f && FoliageStrength(0.75f, 6) == 0.75f, "RR F accepts the hint");
  Check(FoliageStrength(1.0f, 5) == 0 && FoliageStrength(1.0f, 4) == 0, "skip hints on older models");
  Check(FoliageStrength(-1, 6) == 0 && FoliageStrength(1.2f, 6) == 1 && FoliageStrength(NAN, 6) == 0,
        "invalid mask strengths cannot reach NGX");
  GuideSubmissions tracker;
  CmdData lighting, taa;
  lighting.guide_extent = GuideExtent(2560, 1440);
  taa.has_taa = true;
  taa.rr_extent = lighting.guide_extent;
  Check(tracker.Submit(lighting, 5) && tracker.Submit(taa, 5), "RR follows the lighting list");
  Check(!tracker.Submit(taa, 5), "never count a guide twice");
  taa.rr_extent = GuideExtent(1920, 1080);
  Check(tracker.Submit(lighting, 5) && !tracker.Submit(taa, 5), "detect a different viewport");
  taa.rr_extent = 0;
  Check(tracker.Submit(lighting, 5) && tracker.Submit(taa, 5) && !tracker.pending, "SR consumes the frame");
  taa.guide_extent = taa.rr_extent = lighting.guide_extent;
  Check(tracker.Submit(taa, 5) && tracker.matched == 2 && tracker.missing == 2, "same list and submission counts");
  const auto extent = lighting.guide_extent;
  Check(tracker.Ready(extent, 6) && !tracker.Ready(extent, 8), "expire stale guides after a loading gap");
  tracker.Reset();
  Check(!tracker.Ready(extent, 6), "expire guides after a device reset");
  taa.rr_extent = 0;
  Check(tracker.Submit(taa, 7) && !tracker.Ready(extent, 8), "one pair does not warm up RR");
  Check(tracker.Submit(taa, 8) && tracker.Ready(extent, 9), "two consecutive pairs warm up RR");
  taa.guide_extent = GuideExtent(1920, 1080);
  Check(tracker.Submit(taa, 9) && !tracker.Ready(extent, 10) && !tracker.Ready(taa.guide_extent, 10),
        "a viewport change requires fresh guides");
  Check(tracker.Submit(taa, 14) && !tracker.Ready(taa.guide_extent, 15), "a loading gap breaks the streak");
  taa.guide_extent = 0;
  Check(tracker.Submit(taa, 15) && !tracker.Ready(0, 16), "missing guides never qualify");
  g_config.enabled = true;
  g_config.ray_reconstruction = true;
  g_config.render_scale = 0.5f;
  g_frame = 100;
  g_recreate = false;
  g_upscale_at_composite = false;
  g_rt_raw = false;
  g_rr_raw_mode = 1;
  g_rt_shadow_raygen = 3;
  auto success = [] { RrEvaluation evaluation; evaluation.Complete(true); };
  success();
  Check(RawMode() == 1 && OurAoActive(), "successful RR should enable its raw lighting");
  using erdlss::IsNgxDescriptorFailure;
  Check(IsNgxDescriptorFailure("error: NvAPI_D3D12_GetCudaMergedTextureSamplerObject failed - nvapi status -5\n") &&
            IsNgxDescriptorFailure("NvAPI_D3D12_GetCudaIndependentDescriptorObject failed - nvapi status -5") &&
            IsNgxDescriptorFailure("NvAPI_D3D12_GetCudaSurfaceObject failed - nvapi status -5"),
        "catch the specific CUDA view failures even if NGX returns success");
  Check(!IsNgxDescriptorFailure("NvAPI_D3D12_GetCudaMergedTextureSamplerObject failed - nvapi status -50") &&
            !IsNgxDescriptorFailure("NvAPI_D3D12_CreateCubinComputeShaderWithName failed - nvapi status -5") &&
            !IsNgxDescriptorFailure("NvAPI_D3D12_GetCudaSurfaceObject succeeded"),
        "ignore unrelated NVIDIA messages and other error codes");
  PauseDlss();
  Check(!DlssEnabled() && g_config.enabled && !g_rr_active && !OurAoActive() && !SsrWanted(),
        "a failed input must restore native rendering without persisting a user toggle");
  SetDlssEnabled(true);
  Check(DlssEnabled() && !OurAoActive(), "explicit retry may use DLSS again but must start with denoised lighting");
  success();
  SetDlssEnabled(false);
  Check(!g_rr_active && RawMode() == 0 && !OurAoActive(), "F9/overlay/remote disable must restore game lighting");
  SetDlssEnabled(true);
  Check(RawMode() == 0, "reenabling DLSS must wait for successful RR");
  success();
  g_config.ray_reconstruction = false;
  Check(RawMode() == 0 && !OurAoActive(), "RR off must override a previously active feature");
  g_config.ray_reconstruction = true;
  g_recreate = true;
  Check(RawMode() == 0 && !OurAoActive(), "feature recreation must restore denoising");
  g_recreate = false;
  g_frame = 101;
  Check(RawMode() == 1, "RR can supply the next frame's lighting");
  g_frame = 103;
  Check(RawMode() == 0, "menus/loading must expire the previous RR result");
  success();
  g_config.render_scale = 0.67f;
  Check(RawMode() == 0, "changed render scale must not reuse previous RR eligibility");
  g_config.render_scale = 0.5f;
  { RrEvaluation failed; }
  Check(!g_rr_active && RawMode() == 0, "early return/evaluation failure must clear RR state");
  success();
  { RrEvaluation sr; sr.Complete(false); }
  Check(RawMode() == 0, "SR must keep the game's denoisers");
  g_rt_raw = true;
  Check(RawMode() == 2, "explicit development raw override should remain available");
  g_rt_raw = false;
}

void CheckRayBindings() {
  using namespace erdlss::rt_pipeline;
  using erdlss::ShadowRayGen;
  Bindings a, b;
  ShaderId out{};
  for (size_t i = 0; i < a.shadow.size(); ++i) {
    a.shadow[i].fill(static_cast<uint8_t>(i + 1));
    b.shadow[i].fill(static_cast<uint8_t>(i + 20));
  }
  a.ao.fill(10);
  b.ao.fill(11);
  constexpr auto temporal = ShadowRayGen::kPortAoTemporal;
  Check(!a.Replacement(a.shadow[0].data(), temporal, out.data()), "unbound rays stay native");
  a.valid = b.valid = true;
  Check(a.Replacement(a.shadow[0].data(), temporal, out.data()) && out == a.shadow[4], "current pipeline redirects");
  Check(!a.Replacement(out.data(), temporal, out.data()), "no repeated redirect");
  Check(!b.Replacement(a.shadow[0].data(), temporal, out.data()), "ignore an unrelated pipeline");
  b.shadow[0] = a.shadow[0];
  Check(b.Replacement(a.shadow[0].data(), temporal, out.data()) && out == b.shadow[4],
        "same game identifier selects the currently bound replacement");
  Check(a.IsGameAo(a.ao.data()) && !b.IsGameAo(a.ao.data()), "only the matching pipeline can skip native AO");
  Check(!a.Replacement(a.ao.data(), temporal, out.data()), "never replace AO with a shadow shader");
  Check(!a.Replacement(a.shadow[0].data(), static_cast<ShadowRayGen>(-1), out.data()), "invalid shader variant");
  a.Bind(nullptr);
  Check(!a.valid && !a.IsGameAo(a.ao.data()), "unbinding clears AO selection");
  Check(!CmdData{}.rays.valid, "reset command lists cannot inherit ray bindings");
}

void CheckRayTableAddresses() {
  // ReShade 6.9 supplies each table's absolute GPU address. No resource handle precedes it.
  static_assert(RESHADE_API_VERSION >= 21);
  const auto previous_frame = g_frame.load();
  g_frame = 100;
  g_rt_ao_copy_frame = 0;
  Check(!CustomRaysRecent(), "requested RR mode alone cannot confirm a shadow dispatch");
  g_rt_ao_copy_frame = 101;
  Check(CustomRaysRecent(), "shadow dispatch in current frame");
  g_frame = 101;
  Check(CustomRaysRecent(), "shadow dispatch in previous frame");
  g_frame = 102;
  Check(!CustomRaysRecent(), "stale shadow result is not active");
  g_rt_ao_copy_frame = 0;
  g_frame = previous_frame;
  const resource ring{0x12345678};
  constexpr uint64_t base = 0x123456780000ull;
  g_upload_buffers.push_back({base, 65536, ring});
  resource actual = {0};
  uint64_t address = base;
  Check(ResolveUpload(&actual, &address, 64) && actual == ring && address == 0, "resolve first ray record");
  address = base + 65536 - 64;
  Check(ResolveUpload(&actual, &address, 64) && actual == ring && address == 65472, "resolve final ray record");
  for (const auto invalid : {uint64_t{0}, base - 1, base + 65536 - 63, UINT64_MAX - 16}) {
    address = invalid;
    actual = {0};
    Check(!ResolveUpload(&actual, &address, 64) && actual == 0 && address == invalid, "reject invalid ray record");
  }
  address = base;
  Check(!ResolveUpload(&actual, &address, 0) && !ResolveUpload(&actual, &address, 65537), "reject invalid table size");
  OnDestroyResource(nullptr, ring);
  Check(!ResolveUpload(&actual, &address, 64), "a destroyed ring is no longer addressable");
}

// The registers a shader reads, from the containers of every compiler. The bytes end where unreadable memory begins, so a
// damaged container that made the reader go too far would end this program.
void CheckShaderRegisters() {
  auto* const pages = static_cast<uint8_t*>(VirtualAlloc(nullptr, 1 << 17, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE));
  DWORD old = 0;
  Check(pages != nullptr && VirtualProtect(pages + (1 << 16), 1 << 16, PAGE_NOACCESS, &old), "make a guarded page");
  const auto read = [pages](const uint8_t* code, size_t size) {
    uint8_t* const at = pages + (1 << 16) - size;
    std::memcpy(at, code, size);
    return erdlss::DeclaredRegisters(at, size);
  };
  constexpr uint32_t kConstants = 1 << 0 | 1 << 3 | 1 << 12;
  constexpr uint64_t kTextures = 1 << 1 | 1 << 4 | 1 << 9 | uint64_t{7} << 40;
  struct Case {
    const uint8_t* code;
    size_t size;
    uint32_t constants;
    uint64_t textures;
  };
  const Case cases[] = {{kTestRegisters50, sizeof(kTestRegisters50), kConstants, kTextures},
                        {kTestRegisters51, sizeof(kTestRegisters51), kConstants, kTextures},
                        {kTestRegisters60, sizeof(kTestRegisters60), kConstants, kTextures},
                        {kTestNone50, sizeof(kTestNone50), 0, 0},
                        {kTestNone60, sizeof(kTestNone60), 0, 0}};
  for (const Case& c : cases) {
    const erdlss::ShaderRegisters all = read(c.code, c.size);
    Check(all.known && all.constants == c.constants && all.textures == c.textures, "read what a shader declares");
    Check(all.HasConstants(3) == (c.constants != 0) && !all.HasConstants(5) && !all.HasConstants(7) && !all.HasConstants(40),
          "tell declared constant buffers from others");
    bool right = true;
    for (size_t size = 0; size < c.size; ++size) {
      const erdlss::ShaderRegisters cut = read(c.code, size);
      right = right && (!cut.known ? cut.constants == 0 && cut.textures == 0
                                   : cut.constants == c.constants && cut.textures == c.textures);
    }
    Check(right, "a cut-off shader gives the right registers or none");
    std::vector<uint8_t> damaged(c.code, c.code + c.size);
    for (size_t at = 0; at + 4 <= c.size; at += 4)
      for (const uint32_t value : {0u, 1u, 0x7FFFFFFFu, 0xFFFFFFFFu, static_cast<uint32_t>(c.size), static_cast<uint32_t>(c.size - at)}) {
        std::memcpy(&damaged[at], &value, 4);
        read(damaged.data(), damaged.size());
        std::memcpy(&damaged[at], c.code + at, 4);
      }
  }
  Check(!read(cases[0].code, 0).known && !erdlss::DeclaredRegisters(nullptr, 100).known, "nothing to read");
  VirtualFree(pages, 0, MEM_RELEASE);
}

// A correction that waited for its list's submission is written only over the values it was made for.
void CheckPendingEdits() {
  const float share[4] = {2573, 1447, 1.0f / 2573, 1.0f / 1447}, full[4] = {3840, 2160, 1.0f / 3840, 1.0f / 2160};
  PendingEdit edit;
  edit.count = 4;
  std::memcpy(edit.before, share, sizeof(share));
  std::memcpy(edit.values, full, sizeof(full));
  float memory[5] = {share[0], share[1], share[2], share[3], 7};
  Check(ApplyPendingEdit(memory, edit) && std::memcmp(memory, full, sizeof(full)) == 0 && memory[4] == 7, "correct the constants");
  Check(ApplyPendingEdit(memory, edit) && std::memcmp(memory, full, sizeof(full)) == 0, "corrected by an earlier draw already");
  float other[4] = {0.25f, 1, 0, 1};
  Check(!ApplyPendingEdit(other, edit) && other[0] == 0.25f && other[1] == 1 && other[2] == 0 && other[3] == 1,
        "leave memory alone that went to another pass");
  float partly[4] = {share[0], share[1], share[2], 1};
  Check(!ApplyPendingEdit(partly, edit) && partly[0] == share[0] && partly[3] == 1, "one other value is enough");
}

void CheckResourceDestruction() {
  const resource destroyed{0x12345000}, other{0x23456000};
  g_depth = g_depth_copy = g_motion_src = g_emissive = g_half_depth = g_taa_source = destroyed.handle;
  g_upload_buffers.push_back({0x1000, 65536, destroyed});
  g_upload_buffers.push_back({0x2000, 65536, other});
  Watch(destroyed.handle);
  Watch(other.handle);
  g_track_resource_states = true;
  const resource_usage read = resource_usage::shader_resource;
  OnBarrier(nullptr, 1, &destroyed, nullptr, &read);
  OnBarrier(nullptr, 1, &other, nullptr, &read);
  g_reset = false;
  g_rr_active = true;
  // The same handle value from an auxiliary device must never invalidate the game's history.
  auto* const auxiliary = reinterpret_cast<device*>(uintptr_t{1});
  OnDestroyResource(auxiliary, destroyed);
  Check(g_depth == destroyed.handle && g_rr_active && !g_reset && g_upload_buffers.size() == 2 &&
            WatchedUsage(destroyed.handle) == read, "ignore resource events from unrelated devices");
  Check(!GamePresent(nullptr, nullptr), "present without an active game device is never a game frame");
  // Native resource destruction can reenter the callback from a guarded pass.
  {
    std::lock_guard lock(g_resource_cache_mutex);
    OnDestroyResource(nullptr, destroyed);
  }
  Check(g_depth == 0 && g_depth_copy == 0 && g_motion_src == 0 && g_emissive == 0 && g_half_depth == 0 &&
            g_taa_source == 0, "destroyed resource must be removed from all texture caches");
  Check(WatchedUsage(destroyed.handle) == resource_usage::undefined, "destroyed resource must lose tracked state");
  Check(WatchedUsage(other.handle) == read, "unrelated resource state must survive invalidation");
  Check(g_upload_buffers.size() == 1 && g_upload_buffers[0].buffer == other, "only destroyed upload entry is removed");
  Check(g_reset && !g_rr_active, "target recreation must reset temporal history and raw RR lighting");
  Watch(destroyed.handle);
  Check(WatchedUsage(destroyed.handle) == resource_usage::undefined, "reused resource address must start with no state");
  OnDestroyResource(nullptr, other);
  OnDestroyResource(nullptr, destroyed);
}

void CheckScaleTransitions() {
  Check(!TextureBiasPending(-2.0f, -1.0f, 0.5f) && TextureBiasPending(-2.0f, -1.0f, 1.0f) &&
            TextureBiasPending(-1.0f, -1.0f, 0.67f) && !TextureBiasPending(-1.0f, -1.0f, 1.0f),
        "show restart guidance only while the texture mip bias differs from the active scale");
  using erdlss::EffectiveFgMode;
  using erdlss::NeedsFgReset;
  Check(EffectiveFgMode(-1, false, 5) == 0 && EffectiveFgMode(-1, true, 5) == -1,
        "an unsupported dynamic mode must never turn into fixed 6x");
  Check(EffectiveFgMode(0, true, 5) == 0 && EffectiveFgMode(6, false, 1) == 2 &&
            EffectiveFgMode(3, true, 5) == 3 && EffectiveFgMode(2, false, 0) == 0,
        "respect fixed multipliers, off and GPU limits");
  Check(NeedsFgReset(1, 0, 100, 100) && NeedsFgReset(4, 2, 100, 100) && NeedsFgReset(2, 1, 80, 100) &&
            NeedsFgReset(2, 1, 100, 0) && !NeedsFgReset(2, 1, 100, 100),
        "reset FG history on startup, gaps, scale changes or a requested reset only");
  Check(!CanStartFg(0, true, true) && !CanStartFg(0, false, true), "opt-in alone must never load Streamline");
  Check(!CanStartFg(2, true, false) && CanStartFg(2, true, true) && CanStartFg(2, false, false),
        "only Wine requires the additional explicit opt-in for frame generation");
  Check(FeatureRenderSize(3840, 1920, 0.67f) == 2572 && FeatureRenderSize(2160, 1080, 0.67f) == 1448,
        "50% input must create a 67% feature at the requested size");
  Check(!AtRequestedRenderSize(3840, 1920, 0.67f), "transitional old size must not trigger shrinking the new feature");
  Check(AtRequestedRenderSize(3840, 2572, 0.67f), "new scale should settle at the engine's rounded dimensions");
  Check(FeatureRenderSize(3840, 2572, 0.5f) == 1920, "scale decreases must not retain the old larger creation size");
  Check(FeatureRenderSize(3840, 3840, 0.5f) == 1920, "native/loading input must still create the requested scaled feature");
  Check(FeatureRenderSize(3840, 1920, 1.0f) == 3840, "returning to DLAA must create native input capacity");
  Check(FeatureRenderSize(3840, 2224, 0.58f) >= 2224, "engine width rounding must remain accepted");
}

void CheckLiveBlur() {
  g_config.render_scale = 1.0f;
  g_config.object_blur = false;
  g_track_resource_states = false;
  const resource motion{0x34567000};
  g_motion_src = motion.handle;
  Watch(motion.handle);
  const resource_usage read = resource_usage::shader_resource;
  OnBarrier(nullptr, 1, &motion, nullptr, &read);
  Check(WatchedUsage(motion.handle) == resource_usage::undefined, "unused barrier listener should be dormant");
  SetObjectBlur(true);
  OnBarrier(nullptr, 1, &motion, nullptr, &read);
  Check(g_config.object_blur && WatchedUsage(motion.handle) == read,
        "enabling object blur at native size must start tracking motion state");
  SetObjectBlur(false);
  Check(!g_config.object_blur, "live object blur disable must apply");
  OnDestroyResource(nullptr, motion);
}

void CheckGpuWrappers(const std::wstring& sdk_dir) {
  Microsoft::WRL::ComPtr<IDXGIFactory6> factory;
  Microsoft::WRL::ComPtr<IDXGIAdapter1> adapter;
  Microsoft::WRL::ComPtr<ID3D12Device> device;
  Check(SUCCEEDED(CreateDXGIFactory2(0, IID_PPV_ARGS(&factory))), "create DXGI factory");
  Check(SUCCEEDED(factory->EnumAdapterByGpuPreference(0, DXGI_GPU_PREFERENCE_HIGH_PERFORMANCE,
                                                     IID_PPV_ARGS(&adapter))), "select GPU");
  Check(SUCCEEDED(D3D12CreateDevice(adapter.Get(), D3D_FEATURE_LEVEL_12_0, IID_PPV_ARGS(&device))), "create D3D12 device");
  Microsoft::WRL::ComPtr<ID3D12CommandQueue> queue;
  Microsoft::WRL::ComPtr<ID3D12CommandAllocator> allocator;
  Microsoft::WRL::ComPtr<ID3D12GraphicsCommandList> list;
  Microsoft::WRL::ComPtr<ID3D12Fence> fence;
  const D3D12_COMMAND_QUEUE_DESC queue_desc = {};
  Check(SUCCEEDED(device->CreateCommandQueue(&queue_desc, IID_PPV_ARGS(&queue))), "create queue");
  Check(SUCCEEDED(device->CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT, IID_PPV_ARGS(&allocator))), "create allocator");
  Check(SUCCEEDED(device->CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, allocator.Get(), nullptr,
                                           IID_PPV_ARGS(&list))), "create list");
  Check(SUCCEEDED(device->CreateFence(0, D3D12_FENCE_FLAG_NONE, IID_PPV_ARGS(&fence))), "create fence");
  erdlss::Dlss dlss;
  const fs::path logs = fs::temp_directory_path() / L"erdlss-regressions";
  fs::create_directories(logs);
  const bool initialized = dlss.Init(device.Get(), sdk_dir, logs.wstring());
  Check(initialized, dlss.status().c_str());
  Check(dlss.rr_available(), "Ray Reconstruction must be available for the GPU checks");
  uint64_t submitted = 0;
  struct ModelCase { float scale; int sr, rr; };
  for (const auto [scale, sr_choice, rr_choice] :
       {ModelCase{0.67f, 13, 0}, {0.85f, 13, 4}, {0.80f, 13, 5}, {0.99f, 13, 6},
        {1.0f, 13, 0}, {1.0f, -1, 6}, {0.50f, -1, 4}, {0.50f, 11, 6}}) {
    for (const bool rr : {false, true}) {
      if (submitted)
        Check(SUCCEEDED(allocator->Reset()) && SUCCEEDED(list->Reset(allocator.Get(), nullptr)), "reset creation list");
      const bool created = dlss.Create(list.Get(), 3840, 2160, FeatureRenderSize(3840, 1920, scale),
                                      FeatureRenderSize(2160, 1080, scale), scale, rr ? rr_choice : sr_choice, true, false, rr);
      std::printf("%.2f %s: %s\n", scale, rr ? "RR" : "SR", dlss.status().c_str());
      Check(created, dlss.status().c_str());
      if (rr) {
        Check(!dlss.accepts(dlss.feature_render_width() - 1, dlss.feature_render_height()),
              "RR refuses a different input width");
        Check(!dlss.accepts(dlss.feature_render_width(), dlss.feature_render_height() - 1),
              "RR refuses a different input height");
      }
      Check(dlss.feature_rr() == rr && dlss.accepts(EngineRenderSize(3840, scale), EngineRenderSize(2160, scale)),
            "feature must accept the requested render size");
      Check(std::fabs(std::clamp(scale, dlss.min_scale(), dlss.max_scale()) - scale) < 0.002f,
            "feature must allow the transition up from 50%");
      Check(SUCCEEDED(list->Close()), "close feature creation list");
      ID3D12CommandList* lists[] = {list.Get()};
      queue->ExecuteCommandLists(1, lists);
      Check(SUCCEEDED(queue->Signal(fence.Get(), ++submitted)), "signal feature creation");
      HANDLE event = CreateEventW(nullptr, FALSE, FALSE, nullptr);
      Check(event != nullptr, "create completion event");
      Check(SUCCEEDED(fence->SetEventOnCompletion(submitted, event)), "set completion event");
      const DWORD wait = WaitForSingleObject(event, 10000);
      CloseHandle(event);
      Check(wait == WAIT_OBJECT_0, "wait for feature creation before release");
    }
  }
  dlss.Shutdown();

  erdlss::SkinMotion skin;
  Check(skin.Init(device.Get()), skin.status().c_str());
  const uint64_t scope_a = skin.BeginList(), scope_b = skin.BeginList();
  erdlss::SkinMotion::Job a, b, a_second;
  // These input addresses are used only for CPU job planning; they are never submitted to the GPU.
  auto prepare = [&](uint64_t scope, uint32_t part, erdlss::SkinMotion::Job* job) {
    return skin.PrepareJob(0x100000, 4096, 0x200000, 4096, 0x300000, 0x400000, 4096, 1, part, 100, scope, job);
  };
  Check(prepare(scope_a, 1, &a) && prepare(scope_b, 2, &b) && prepare(scope_a, 3, &a_second), "prepare parallel NPC jobs");
  Check(a.prev != b.prev && a.store_offset != b.store_offset, "parallel lists must not alias previous-pose windows");
  Check(a_second.prev == a.prev && a_second.store_offset == a.store_offset,
        "draws within a list should still share their window");
  Check(!prepare(0, 1, &a), "an unscoped NPC job must be rejected");
  skin.Shutdown();
}

// The water reflections' depth pass on a synthetic depth buffer, with the D3D12 debug layer when it is installed.
void CheckWaterSsr() {
  GpuTest gpu;
  ID3D12Device* const device = gpu.device.Get();
  ID3D12GraphicsCommandList* const list = gpu.Begin();
  erdlss::WaterSsr ssr;
  using Target = erdlss::WaterSsr::Target;
  Check(ssr.Init(device), ssr.status().c_str());
  Check(!ssr.Prepare(1920, 1080, 1.0f, 1.0f, 1), "a whole share needs no textures");
  Check(ssr.Prepare(1920, 1080, 0.5f, 0.5f, 1) && ssr.width() == 3840 && ssr.height() == 2160 &&
            ssr.share_width() == 1920.0f && ssr.share_height() == 1080.0f,
        "at 50% the share of the textures must be the engine's whole half size");
  Check(ssr.Prepare(1920, 1080, 0.67f, 0.67f, 2) && ssr.width() == 2880 && ssr.height() == 1632 &&
            ssr.share_width() >= 1920.0f && ssr.share_height() >= 1080.0f,
        "at 67% the textures must round up to multiples of 32 and cover the engine's half size");
  Check(ssr.MipWidth(5) == 90 && ssr.MipHeight(5) == 51 && erdlss::WaterSsr::Level(Target::kBlur, 1) == 0,
        "mip sizes and the blur texture's levels");

  // A 4K depth buffer at 0.25 with one nearer texel (0.75) at (101, 51); reversed Z, so the nearer one must win.
  D3D12_HEAP_PROPERTIES heap = {};
  heap.Type = D3D12_HEAP_TYPE_DEFAULT;
  D3D12_RESOURCE_DESC desc = {};
  desc.Dimension = D3D12_RESOURCE_DIMENSION_TEXTURE2D;
  desc.Width = 3840;
  desc.Height = 2160;
  desc.DepthOrArraySize = 1;
  desc.MipLevels = 1;
  desc.Format = DXGI_FORMAT_R32G8X24_TYPELESS;
  desc.SampleDesc.Count = 1;
  desc.Flags = D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL;
  D3D12_CLEAR_VALUE clear = {};
  clear.Format = DXGI_FORMAT_D32_FLOAT_S8X24_UINT;
  Microsoft::WRL::ComPtr<ID3D12Resource> depth;
  Check(SUCCEEDED(device->CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc, D3D12_RESOURCE_STATE_DEPTH_WRITE,
                                                  &clear, IID_PPV_ARGS(&depth))), "create the source depth");
  Microsoft::WRL::ComPtr<ID3D12DescriptorHeap> dsv_heap;
  const D3D12_DESCRIPTOR_HEAP_DESC dsv_desc = {D3D12_DESCRIPTOR_HEAP_TYPE_DSV, 1, D3D12_DESCRIPTOR_HEAP_FLAG_NONE, 0};
  Check(SUCCEEDED(device->CreateDescriptorHeap(&dsv_desc, IID_PPV_ARGS(&dsv_heap))), "create a DSV heap");
  D3D12_DEPTH_STENCIL_VIEW_DESC dv = {};
  dv.Format = DXGI_FORMAT_D32_FLOAT_S8X24_UINT;
  dv.ViewDimension = D3D12_DSV_DIMENSION_TEXTURE2D;
  const D3D12_CPU_DESCRIPTOR_HANDLE dsv = dsv_heap->GetCPUDescriptorHandleForHeapStart();
  device->CreateDepthStencilView(depth.Get(), &dv, dsv);
  list->ClearDepthStencilView(dsv, D3D12_CLEAR_FLAG_DEPTH, 0.25f, 0, 0, nullptr);
  const D3D12_RECT near_texel = {101, 51, 102, 52};
  list->ClearDepthStencilView(dsv, D3D12_CLEAR_FLAG_DEPTH, 0.75f, 0, 1, &near_texel);
  constexpr D3D12_RESOURCE_STATES kRead =
      D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE | D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE;
  D3D12_RESOURCE_BARRIER barrier = erdlss::Transition(depth.Get(), D3D12_RESOURCE_STATE_DEPTH_WRITE, kRead);
  list->ResourceBarrier(1, &barrier);
  const float depth_param[2] = {-5.00679e-06f, 19.9731f};  // g_vDepthComputeParam .x and .z from the 67% capture
  Check(ssr.ConvertDepth(list, depth.Get(), depth_param), "run the depth pass");
  // The other entry points' transitions, for the debug layer.
  ssr.BeginWater(list, 0, 1);
  ssr.EndWater(list);
  Check(!ssr.BeginChain(list, Target::kBlur, 0), "the blur texture has no top mip");
  for (uint32_t mip = 1; mip < erdlss::WaterSsr::kMips; ++mip)
    for (const Target target : {Target::kReflection, Target::kBlur}) {
      Check(ssr.BeginChain(list, target, mip), "begin a mip draw");
      ssr.EndChain(list, target, mip);
    }

  // Read back the linear depth and the depth plane.
  struct Readback {
    ID3D12Resource* texture;
    D3D12_RESOURCE_STATES state;
    DXGI_FORMAT format;
    D3D12_PLACED_SUBRESOURCE_FOOTPRINT footprint;
    UINT64 bytes;
    Microsoft::WRL::ComPtr<ID3D12Resource> buffer;
  };
  Readback reads[2] = {{ssr.linear_depth(), kRead, DXGI_FORMAT_R16_FLOAT, {}, 0, nullptr},
                       {ssr.depth(), D3D12_RESOURCE_STATE_DEPTH_WRITE, DXGI_FORMAT_R32_TYPELESS, {}, 0, nullptr}};
  for (Readback& r : reads) {
    const D3D12_RESOURCE_DESC td = r.texture->GetDesc();
    device->GetCopyableFootprints(&td, 0, 1, 0, &r.footprint, nullptr, nullptr, &r.bytes);
    r.buffer.Attach(erdlss::CreateBuffer(device, r.bytes, D3D12_HEAP_TYPE_READBACK, D3D12_RESOURCE_STATE_COPY_DEST));
    Check(r.buffer != nullptr, "create a readback buffer");
    barrier = erdlss::Transition(r.texture, r.state, D3D12_RESOURCE_STATE_COPY_SOURCE);
    list->ResourceBarrier(1, &barrier);
    D3D12_TEXTURE_COPY_LOCATION dst = {r.buffer.Get(), D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT};
    dst.PlacedFootprint = r.footprint;
    D3D12_TEXTURE_COPY_LOCATION src = {r.texture, D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX};
    src.SubresourceIndex = 0;
    list->CopyTextureRegion(&dst, 0, 0, 0, &src, nullptr);
    barrier = erdlss::Transition(r.texture, D3D12_RESOURCE_STATE_COPY_SOURCE, r.state);
    list->ResourceBarrier(1, &barrier);
  }
  gpu.Finish("run the depth pass");

  const auto texel = [](const Readback& r, uint32_t x, uint32_t y) {
    void* data = nullptr;
    const D3D12_RANGE range = {0, static_cast<SIZE_T>(r.bytes)};
    Check(SUCCEEDED(r.buffer->Map(0, &range, &data)) && data != nullptr, "map a readback buffer");
    const auto* row = static_cast<const uint8_t*>(data) + static_cast<size_t>(y) * r.footprint.Footprint.RowPitch;
    float value;
    if (r.format == DXGI_FORMAT_R16_FLOAT) {
      uint16_t half;
      std::memcpy(&half, row + x * 2, 2);
      value = DirectX::PackedVector::XMConvertHalfToFloat(half);
    } else {
      std::memcpy(&value, row + x * 4, 4);  // the depth plane of D32S8 copies as R32
    }
    const D3D12_RANGE none = {0, 0};
    r.buffer->Unmap(0, &none);
    return value;
  };
  const Readback& lin = reads[0];
  const Readback& dep = reads[1];
  const auto linear = [&](float d) { return -(depth_param[1] * (depth_param[0] - d)); };
  const auto close = [](float a, float b, float tolerance) { return std::fabs(a - b) <= tolerance; };
  // (76, 38) covers the source texel (101, 51): 101.5 / (3840 / 2880) and 51.5 / (2160 / 1632).
  Check(close(texel(dep, 76, 38), 0.75f, 1e-6f) && close(texel(dep, 75, 38), 0.25f, 1e-6f) &&
            close(texel(dep, 77, 38), 0.25f, 1e-6f) && close(texel(dep, 76, 37), 0.25f, 1e-6f) &&
            close(texel(dep, 76, 39), 0.25f, 1e-6f),
        "the nearest full-size texel must win, in the texel that covers it");
  Check(close(texel(lin, 76, 38), linear(0.75f), 0.02f) && close(texel(lin, 75, 38), linear(0.25f), 0.01f),
        "the linear depth must follow GXSsrConvertDepth's formula");
  // The share is 1930 x 1094 texels (67% of 2880 x 1632, rounded up), then a far border of 2 texels.
  Check(close(texel(dep, 1929, 1093), 0.25f, 1e-6f) && texel(dep, 1930, 500) == 0.0f &&
            texel(dep, 1931, 500) == 0.0f && texel(dep, 500, 1095) == 0.0f,
        "the share must hold the scene and the border the far plane");
  Check(close(texel(lin, 1931, 500), linear(0.0f), 1e-6f), "the border's linear depth must be the far plane's");

  gpu.CheckDebugLayer();
  std::printf("water reflections checked (D3D12 debug layer %s)\n", gpu.validated ? "on" : "not installed");
  ssr.Shutdown();
}

// The fade pattern on the GPU: read and checked before it is touched, new for every frame, all 64 levels in each frame and in
// each texel over 64 frames, the game's own again when it should not move, and any other texture left alone.
// The ambient occlusion under Ray Reconstruction (ao_upscale.hlsl): ours, traced at the render size, near the camera and the game's
// farther away, against the same arithmetic on the CPU. The columns stand at 10, 40, 55, 70 and 400 m and in the sky.
void CheckFarAo() {
  constexpr uint32_t kWidth = 96, kHeight = 32, kHalfWidth = kWidth / 2, kHalfHeight = kHeight / 2, kColumn = 16;
  constexpr float kNear = 0.1f, kFar = 1000.0f, kTanX = 1.2f, kTanY = 0.7f, kStart = 45.0f, kRange = 20.0f;
  constexpr float kMeters[] = {10.0f, 40.0f, 55.0f, 70.0f, 400.0f, 0.0f};  // 0: the sky
  const auto depth_at = [&](uint32_t x) { return kMeters[x / kColumn] == 0.0f ? 0.0f : kNear / kMeters[x / kColumn]; };
  GpuTest gpu;
  ID3D12Device* const device = gpu.device.Get();
  ID3D12GraphicsCommandList* const list = gpu.Begin();
  erdlss::AoUpscale upscale;
  Check(upscale.Init(device), upscale.status().c_str());

  constexpr D3D12_RESOURCE_STATES kRead = D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE;
  D3D12_HEAP_PROPERTIES heap = {};
  heap.Type = D3D12_HEAP_TYPE_DEFAULT;
  D3D12_RESOURCE_DESC desc = {};
  desc.Dimension = D3D12_RESOURCE_DIMENSION_TEXTURE2D;
  desc.Width = kWidth;
  desc.Height = kHeight;
  desc.DepthOrArraySize = 1;
  desc.MipLevels = 1;
  desc.Format = DXGI_FORMAT_R32G8X24_TYPELESS;
  desc.SampleDesc.Count = 1;
  desc.Flags = D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL;
  D3D12_CLEAR_VALUE clear = {};
  clear.Format = DXGI_FORMAT_D32_FLOAT_S8X24_UINT;
  Microsoft::WRL::ComPtr<ID3D12Resource> depth;
  Check(SUCCEEDED(device->CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc, D3D12_RESOURCE_STATE_DEPTH_WRITE,
                                                  &clear, IID_PPV_ARGS(&depth))), "create the depth");
  Microsoft::WRL::ComPtr<ID3D12DescriptorHeap> dsv_heap, rtv_heap;
  const D3D12_DESCRIPTOR_HEAP_DESC dsv_desc = {D3D12_DESCRIPTOR_HEAP_TYPE_DSV, 1, D3D12_DESCRIPTOR_HEAP_FLAG_NONE, 0};
  const D3D12_DESCRIPTOR_HEAP_DESC rtv_desc = {D3D12_DESCRIPTOR_HEAP_TYPE_RTV, 1, D3D12_DESCRIPTOR_HEAP_FLAG_NONE, 0};
  Check(SUCCEEDED(device->CreateDescriptorHeap(&dsv_desc, IID_PPV_ARGS(&dsv_heap))) &&
            SUCCEEDED(device->CreateDescriptorHeap(&rtv_desc, IID_PPV_ARGS(&rtv_heap))), "create the view heaps");
  D3D12_DEPTH_STENCIL_VIEW_DESC dv = {};
  dv.Format = DXGI_FORMAT_D32_FLOAT_S8X24_UINT;
  dv.ViewDimension = D3D12_DSV_DIMENSION_TEXTURE2D;
  const D3D12_CPU_DESCRIPTOR_HANDLE dsv = dsv_heap->GetCPUDescriptorHandleForHeapStart();
  device->CreateDepthStencilView(depth.Get(), &dv, dsv);
  for (LONG c = 0; c < static_cast<LONG>(std::size(kMeters)); ++c) {
    const D3D12_RECT column = {c * LONG{kColumn}, 0, (c + 1) * LONG{kColumn}, LONG{kHeight}};
    list->ClearDepthStencilView(dsv, D3D12_CLEAR_FLAG_DEPTH, depth_at(c * kColumn), 0, 1, &column);
  }
  D3D12_RESOURCE_BARRIER barrier = erdlss::Transition(depth.Get(), D3D12_RESOURCE_STATE_DEPTH_WRITE, kRead);
  list->ResourceBarrier(1, &barrier);

  // The half-size AO (x, with the packed linear depth in yzw) and the traced AO (w), both with a different value per texel.
  const auto pack = [&](float meters) {  // as ScreenSpaceAO2_WithNormal writes it
    const float v = meters == 0.0f ? 1.0f : meters / kFar, a = v * 255.0f, b = v * 65025.0f;
    const float mid = a - std::floor(a), low = b - std::floor(b);
    const auto byte = [](float share) { return static_cast<uint8_t>(std::lround(share * 255.0f)); };
    return std::array<uint8_t, 3>{byte(low), byte(mid - low / 255.0f), byte(v - mid / 255.0f)};
  };
  std::vector<uint8_t> half(kHalfWidth * kHalfHeight * 4), full(kWidth * kHeight * 4);
  for (uint32_t y = 0; y < kHalfHeight; ++y)
    for (uint32_t x = 0; x < kHalfWidth; ++x) {
      uint8_t* const t = &half[(y * kHalfWidth + x) * 4];
      const auto packed = pack(kMeters[x * 2 / kColumn]);
      t[0] = static_cast<uint8_t>(60 + (x * 37 + y * 91) % 120);
      t[1] = packed[0], t[2] = packed[1], t[3] = packed[2];
    }
  for (uint32_t i = 0; i < kWidth * kHeight; ++i) full[i * 4 + 3] = static_cast<uint8_t>(200 + (i * 13) % 56);
  std::vector<Microsoft::WRL::ComPtr<ID3D12Resource>> uploads;
  const auto upload = [&](const std::vector<uint8_t>& texels, uint32_t width, uint32_t height) {
    desc.Width = width;
    desc.Height = height;
    desc.Format = DXGI_FORMAT_R8G8B8A8_UNORM;
    desc.Flags = D3D12_RESOURCE_FLAG_NONE;
    Microsoft::WRL::ComPtr<ID3D12Resource> texture;
    Check(SUCCEEDED(device->CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc, D3D12_RESOURCE_STATE_COPY_DEST, nullptr,
                                                    IID_PPV_ARGS(&texture))), "create an AO texture");
    D3D12_PLACED_SUBRESOURCE_FOOTPRINT footprint = {};
    UINT64 bytes = 0;
    device->GetCopyableFootprints(&desc, 0, 1, 0, &footprint, nullptr, nullptr, &bytes);
    Microsoft::WRL::ComPtr<ID3D12Resource> buffer;
    buffer.Attach(erdlss::CreateBuffer(device, bytes, D3D12_HEAP_TYPE_UPLOAD, D3D12_RESOURCE_STATE_GENERIC_READ));
    uint8_t* mapped = nullptr;
    Check(buffer != nullptr && SUCCEEDED(buffer->Map(0, nullptr, reinterpret_cast<void**>(&mapped))), "map an upload buffer");
    for (uint32_t y = 0; y < height; ++y)
      std::memcpy(mapped + size_t{y} * footprint.Footprint.RowPitch, &texels[size_t{y} * width * 4], size_t{width} * 4);
    buffer->Unmap(0, nullptr);
    D3D12_TEXTURE_COPY_LOCATION dst = {texture.Get(), D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX};
    D3D12_TEXTURE_COPY_LOCATION src = {buffer.Get(), D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT};
    src.PlacedFootprint = footprint;
    list->CopyTextureRegion(&dst, 0, 0, 0, &src, nullptr);
    const D3D12_RESOURCE_BARRIER to_read = erdlss::Transition(texture.Get(), D3D12_RESOURCE_STATE_COPY_DEST, kRead);
    list->ResourceBarrier(1, &to_read);
    uploads.push_back(buffer);
    return texture;
  };
  const auto half_texture = upload(half, kHalfWidth, kHalfHeight);
  const auto full_texture = upload(full, kWidth, kHeight);

  erdlss::AoUpscaleInputs in;
  in.depth = depth.Get();
  in.src = half_texture.Get();
  in.full = full_texture.Get();
  in.full_format = DXGI_FORMAT_R8G8B8A8_UNORM;
  in.viewport = {0.0f, 0.0f, float{kWidth}, float{kHeight}, 0.0f, 1.0f};
  in.depth_param[1] = kNear / kFar;  // linear depth / kFar = -y / (x - depth)
  in.screen[0] = float{kHalfWidth}, in.screen[1] = float{kHalfHeight};
  in.screen[2] = 1.0f / in.screen[0], in.screen[3] = 1.0f / in.screen[1];
  in.blend[0] = kStart, in.blend[1] = kRange;
  in.inv_proj[0] = kTanX, in.inv_proj[5] = kTanY, in.inv_proj[11] = 1.0f, in.inv_proj[14] = 1.0f / kNear;

  // Drawn twice: with the change by distance, then without it, which keeps the traced AO everywhere.
  Microsoft::WRL::ComPtr<ID3D12Resource> targets[2], reads[2];
  D3D12_PLACED_SUBRESOURCE_FOOTPRINT footprint = {};
  for (int pass = 0; pass < 2; ++pass) {
    targets[pass].Attach(erdlss::CreateRenderTarget(device, kWidth, kHeight, DXGI_FORMAT_R8_UNORM));
    Check(targets[pass] != nullptr, "create the AO target");
    in.target = rtv_heap->GetCPUDescriptorHandleForHeapStart();
    device->CreateRenderTargetView(targets[pass].Get(), nullptr, in.target);
    if (pass == 1) in.blend[0] = in.blend[1] = 0.0f;
    Check(upscale.Run(list, in), "draw the AO");
    const D3D12_RESOURCE_DESC td = targets[pass]->GetDesc();
    UINT64 bytes = 0;
    device->GetCopyableFootprints(&td, 0, 1, 0, &footprint, nullptr, nullptr, &bytes);
    reads[pass].Attach(erdlss::CreateBuffer(device, bytes, D3D12_HEAP_TYPE_READBACK, D3D12_RESOURCE_STATE_COPY_DEST));
    barrier = erdlss::Transition(targets[pass].Get(), D3D12_RESOURCE_STATE_RENDER_TARGET, D3D12_RESOURCE_STATE_COPY_SOURCE);
    list->ResourceBarrier(1, &barrier);
    D3D12_TEXTURE_COPY_LOCATION dst = {reads[pass].Get(), D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT};
    dst.PlacedFootprint = footprint;
    D3D12_TEXTURE_COPY_LOCATION src = {targets[pass].Get(), D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX};
    src.SubresourceIndex = 0;
    list->CopyTextureRegion(&dst, 0, 0, 0, &src, nullptr);
  }
  gpu.Finish("draw the AO");

  const uint8_t* drawn[2] = {};
  for (int pass = 0; pass < 2; ++pass)
    Check(SUCCEEDED(reads[pass]->Map(0, nullptr, reinterpret_cast<void**>(const_cast<uint8_t**>(&drawn[pass])))), "map the AO");
  int mixed = 0, screen_space = 0;
  for (uint32_t y = 0; y < kHeight; ++y)
    for (uint32_t x = 0; x < kWidth; ++x) {
      const float u = (x + 0.5f) / kWidth, v = (y + 0.5f) / kHeight, d = depth_at(x);
      const float traced = full[(y * kWidth + x) * 4 + 3] / 255.0f;
      const float meters = kMeters[x / kColumn];
      const float away = meters == 0.0f ? 1e30f : meters * std::hypot(1.0f, (u * 2 - 1) * kTanX, (1 - v * 2) * kTanY);
      const float share = std::clamp((away - kStart) / kRange, 0.0f, 1.0f);
      const float fx = u * kHalfWidth - std::floor(u * kHalfWidth), fy = v * kHalfHeight - std::floor(v * kHalfHeight);
      float sum = 0.0f, total = 0.0f;
      for (int tap = 0; tap < 4; ++tap) {
        const int right = tap & 1, down = tap >> 1;
        const int tx = std::clamp(static_cast<int>(std::floor(u * kHalfWidth - 0.5f)) + right, 0, int{kHalfWidth} - 1);
        const int ty = std::clamp(static_cast<int>(std::floor(v * kHalfHeight - 0.5f)) + down, 0, int{kHalfHeight} - 1);
        const uint8_t* const t = &half[(ty * kHalfWidth + tx) * 4];
        const float linear = t[1] / 255.0f * 1.53787e-05f + t[2] / 255.0f * 0.00392157f + t[3] / 255.0f;
        const float gx = right ? fx : 1.0f - fx, gy = down ? fy : 1.0f - fy;
        const float weight = 1.0f / std::hypot(gx, gy) / (std::fabs(linear * (d / in.depth_param[1]) - 1.0f) + 0.01f);
        sum += weight * t[0] / 255.0f;
        total += weight;
      }
      const float want = traced + (sum / total - traced) * share;
      const size_t at = size_t{y} * footprint.Footprint.RowPitch + x;
      if (std::fabs(drawn[0][at] / 255.0f - want) > 1.6f / 255.0f) {
        char text[160];
        std::snprintf(text, sizeof(text), "AO at %u, %u (%.0f m): drew %.3f instead of %.3f", x, y, meters, drawn[0][at] / 255.0f,
                      want);
        throw std::runtime_error(text);
      }
      if (std::fabs(drawn[1][at] / 255.0f - traced) > 0.6f / 255.0f) throw std::runtime_error("without a blend the AO is the traced one");
      mixed += share > 0.0f && share < 1.0f;
      screen_space += share == 1.0f;
    }
  Check(mixed > 100 && screen_space > 1000, "the columns must cover the change and what lies past it");
  for (auto& buffer : reads) buffer->Unmap(0, nullptr);
  gpu.CheckDebugLayer();
  std::printf("AO checked: %d pixels past the reach of the rays, %d in the change\n", screen_space, mixed);
}

void CheckFadePattern() {
  using erdlss::FadePattern;
  using Pattern = FadePattern::Pattern;
  const auto whole = [](Pattern p) {
    std::sort(p.begin(), p.end());
    for (uint32_t i = 0; i < p.size(); ++i)
      if (p[i] != i * 255 / 63) return false;
    return true;
  };
  Check(whole(FadePattern::kGame), "the game's pattern has every level once");
  constexpr std::array<uint8_t, 8> kRead = {255, 191, 29, 94, 247, 183, 21, 85};  // the other texture's first row, read in the game
  Check(std::equal(kRead.begin(), kRead.end(), FadePattern::kInverse.begin()), "and the inverse is what the game has");
  // Per frame, and for one texel over two rounds of the jitter, the thresholds lie evenly over the range.
  const auto even = [](std::vector<uint8_t> values) {
    std::sort(values.begin(), values.end());
    values.erase(std::unique(values.begin(), values.end()), values.end());
    if (values.size() < 12) return false;
    const uint32_t gap = (256 + static_cast<uint32_t>(values.size()) - 1) / static_cast<uint32_t>(values.size());
    uint32_t last = values.back() - 256u;
    for (const uint8_t v : values) {
      if (v - last > gap || v - last < 256 / values.size()) return false;
      last = v;
    }
    return true;
  };
  for (const uint32_t steps : {8u, 12u, 16u, 18u, 24u, 32u, 64u}) {
    std::vector<std::vector<uint8_t>> over_time(FadePattern::kTexels);
    for (uint32_t n = 0; n < 2 * steps; ++n) {
      const Pattern p = FadePattern::Moved(n, steps);
      Check(even({p.begin(), p.end()}) && p == FadePattern::Moved(n + 2 * steps, steps), "every frame has all levels");
      for (uint32_t i = 0; i < p.size(); ++i) over_time[i].push_back(p[i]);
    }
    Check(std::all_of(over_time.begin(), over_time.end(), even), "every texel goes evenly through the range");
  }

  GpuTest gpu(true);
  Microsoft::WRL::ComPtr<ID3D12Resource> upload, readback;
  upload.Attach(erdlss::CreateBuffer(gpu.device.Get(), 2048, D3D12_HEAP_TYPE_UPLOAD, D3D12_RESOURCE_STATE_GENERIC_READ));
  readback.Attach(erdlss::CreateBuffer(gpu.device.Get(), 2048, D3D12_HEAP_TYPE_READBACK, D3D12_RESOURCE_STATE_COPY_DEST));
  Check(upload != nullptr && readback != nullptr, "create the pattern's buffers");
  // The texture as the game keeps it: in the common state between its command lists.
  const auto copy = [&](ID3D12Resource* texture, bool in) {
    D3D12_TEXTURE_COPY_LOCATION own = {texture, D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX, {}}, buffer = {};
    buffer.pResource = in ? upload.Get() : readback.Get();
    buffer.Type = D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT;
    buffer.PlacedFootprint.Footprint = {DXGI_FORMAT_A8_UNORM, 8, 8, 1, 256};
    ID3D12GraphicsCommandList* const list = gpu.Begin();
    const D3D12_RESOURCE_STATES state = in ? D3D12_RESOURCE_STATE_COPY_DEST : D3D12_RESOURCE_STATE_COPY_SOURCE;
    D3D12_RESOURCE_BARRIER barrier = erdlss::Transition(texture, D3D12_RESOURCE_STATE_COMMON, state);
    list->ResourceBarrier(1, &barrier);
    list->CopyTextureRegion(in ? &own : &buffer, 0, 0, 0, in ? &buffer : &own, nullptr);
    barrier = erdlss::Transition(texture, state, D3D12_RESOURCE_STATE_COMMON);
    list->ResourceBarrier(1, &barrier);
    gpu.Finish("copy the pattern");
  };
  const auto make = [&](uint32_t side, const Pattern& content) {
    D3D12_HEAP_PROPERTIES heap = {};
    heap.Type = D3D12_HEAP_TYPE_DEFAULT;
    D3D12_RESOURCE_DESC desc = {};
    desc.Dimension = D3D12_RESOURCE_DIMENSION_TEXTURE2D;
    desc.Width = desc.Height = side, desc.DepthOrArraySize = desc.MipLevels = 1;
    desc.Format = DXGI_FORMAT_A8_UNORM;
    desc.SampleDesc.Count = 1;
    Microsoft::WRL::ComPtr<ID3D12Resource> texture;
    Check(SUCCEEDED(gpu.device->CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc, D3D12_RESOURCE_STATE_COMMON, nullptr,
                                                        IID_PPV_ARGS(&texture))), "create a pattern texture");
    uint8_t* rows = nullptr;
    Check(SUCCEEDED(upload->Map(0, nullptr, reinterpret_cast<void**>(&rows))), "map the pattern's upload buffer");
    for (uint32_t y = 0; y < 8; ++y) std::memcpy(rows + y * 256, content.data() + y * 8, 8);
    upload->Unmap(0, nullptr);
    copy(texture.Get(), true);
    return texture;
  };
  const auto read = [&](ID3D12Resource* texture) {
    copy(texture, false);
    Pattern p;
    uint8_t* rows = nullptr;
    Check(SUCCEEDED(readback->Map(0, nullptr, reinterpret_cast<void**>(&rows))), "map the pattern's readback buffer");
    for (uint32_t y = 0; y < 8; ++y) std::memcpy(p.data() + y * 8, rows + y * 256, 8);
    readback->Unmap(0, nullptr);
    return p;
  };

  erdlss::PreLists pre;
  FadePattern fades;
  // One frame: two lists whose draws read the pattern from `bound`, then the one with the TAA. Returns how often our own list
  // ran before them.
  const auto frame = [&](bool moving, ID3D12Resource* bound) {
    const uint32_t steps = moving ? 12 : 0;
    int ran = 0;
    for (int list = 0; list < 2; ++list) {
      if (fades.searching()) fades.Offer(bound);
      if (!fades.Due(steps, pre.completed())) continue;
      const auto record = [&](ID3D12GraphicsCommandList* cmd, int slot) { return fades.Record(cmd, slot, steps); };
      fades.Submitted(pre.Run(gpu.queue.Get(), record));
      ++ran;
    }
    fades.EndFrame();
    gpu.Wait("run a frame");
    return ran;
  };
  const auto holds = [&](ID3D12Resource* texture, const Pattern& pattern) { return read(texture) == pattern; };
  const auto large = make(16, FadePattern::kGame), own = make(8, FadePattern::kGame), inverse = make(8, FadePattern::kInverse);
  Check(fades.searching() && frame(true, nullptr) == 0 && frame(true, large.Get()) == 0, "another size is not the pattern");
  Check(frame(false, inverse.Get()) == 0 && frame(false, own.Get()) == 0, "without DLSS nothing is read or written");
  Check(frame(true, inverse.Get()) == 1 && holds(own.Get(), FadePattern::kGame), "the first texture is read back");
  Check(frame(true, inverse.Get()) == 1 && holds(inverse.Get(), FadePattern::Moved(0, 12)) && fades.searching(),
        "and moves from the next frame on, while the other one is looked for");
  Check(frame(true, inverse.Get()) == 1 && frame(true, own.Get()) == 1 && holds(own.Get(), FadePattern::kGame),
        "that one is read back first, too");
  uint64_t n = 3;  // patterns written so far
  for (; n < 100; ++n) {
    const Pattern moved = FadePattern::Moved(n, 12);
    Check(frame(true, n % 2 != 0 ? own.Get() : inverse.Get()) == 1 && holds(own.Get(), moved) && holds(inverse.Get(), moved),
          "one new pattern per frame, the same in both textures and for all lists");
  }
  Check(!fades.searching(), "both textures are known");
  Check(frame(false, own.Get()) == 1 && holds(own.Get(), FadePattern::kGame) && holds(inverse.Get(), FadePattern::kInverse) &&
            frame(false, inverse.Get()) == 0, "DLSS off: the game's own two, once");
  ++n;
  fades.Forget(large.Get());
  Check(!fades.searching(), "another texture's end changes nothing");
  fades.Forget(own.Get());
  const auto other = make(8, FadePattern::Moved(1, 16));
  Check(fades.searching() && frame(true, other.Get()) == 1 && holds(inverse.Get(), FadePattern::Moved(n++, 12)),
        "a destroyed texture is looked for again while the other one moves");
  Check(frame(true, other.Get()) == 1 && holds(other.Get(), FadePattern::Moved(1, 16)) && fades.searching(),
        "a texture that holds something else stays as it is, and the search goes on");
  ++n;
  // Filled later, as while the game still loads it.
  const auto late = make(8, FadePattern::kGame);
  gpu.Begin();
  D3D12_RESOURCE_BARRIER states[] = {
      erdlss::Transition(late.Get(), D3D12_RESOURCE_STATE_COMMON, D3D12_RESOURCE_STATE_COPY_SOURCE),
      erdlss::Transition(other.Get(), D3D12_RESOURCE_STATE_COMMON, D3D12_RESOURCE_STATE_COPY_DEST)};
  gpu.list->ResourceBarrier(2, states);
  gpu.list->CopyResource(other.Get(), late.Get());
  for (auto& b : states) std::swap(b.Transition.StateBefore, b.Transition.StateAfter);
  gpu.list->ResourceBarrier(2, states);
  gpu.Finish("fill the texture");
  frame(true, other.Get());
  Check(fades.searching() && holds(other.Get(), FadePattern::kGame), "it is not read again at once");
  for (int wait = 0; wait < 300; ++wait) frame(true, other.Get());
  Check(!fades.searching() && holds(other.Get(), read(inverse.Get())), "but later, and then it moves with the other one");
  fades.Forget(other.Get());
  fades.Forget(inverse.Get());
  Check(fades.searching() && frame(true, nullptr) == 0, "nothing to do without the textures");
  gpu.CheckDebugLayer();
  std::printf("fade pattern checked (D3D12 debug layer %s)\n", gpu.validated ? "on" : "not installed");
  fades.Shutdown();
  pre.Shutdown();
}

// The NPC previous poses on the GPU (skin_motion.hlsl). 16 characters of one model share a bone window and stand still
// 1.5 m apart, each drawn as two mesh parts in a shuffled order, while the bone pool lists them in a new order every
// frame. Every character must get its own bones from the frame before. The lookups of a list run together, so this
// also catches entries lost between them (2026-10-21: soldiers at a castle took their neighbors' poses).
void CheckSkinMotion() {
  GpuTest gpu;
  erdlss::SkinMotion skin;
  Check(skin.Init(gpu.device.Get()), skin.status().c_str());
  erdlss::PreLists pre;

  // Per frame in an upload buffer: the bone window (cbObjMatrix), the instance data (cbInstanceData, 13 float4s per
  // character), one cbInstanceIdxParam per character and the index buffer (g_InstanceIndexBuffer).
  constexpr uint32_t kChars = 16, kBones = 10, kFrames = 12, kFloats = kBones * 12;
  constexpr uint32_t kWindow = kChars * kBones * 48, kInstanceData = kChars * 13 * 16;
  constexpr uint32_t kInstancesAt = kWindow, kIdxAt = kInstancesAt + kInstanceData, kIndexAt = kIdxAt + kChars * 256;
  constexpr uint32_t kFrameBytes = kIndexAt + 256;
  static_assert(kWindow % 256 == 0 && kInstanceData % 256 == 0, "constant buffer views start at multiples of 256");
  Microsoft::WRL::ComPtr<ID3D12Resource> inputs, readback;
  inputs.Attach(erdlss::CreateBuffer(gpu.device.Get(), uint64_t{kFrames} * kFrameBytes, D3D12_HEAP_TYPE_UPLOAD,
                                     D3D12_RESOURCE_STATE_GENERIC_READ));
  readback.Attach(erdlss::CreateBuffer(gpu.device.Get(), kWindow, D3D12_HEAP_TYPE_READBACK,
                                       D3D12_RESOURCE_STATE_COPY_DEST));
  Check(inputs != nullptr && readback != nullptr, "create the NPC input and readback buffers");
  uint8_t* mapped = nullptr;
  const D3D12_RANGE none = {0, 0};
  Check(SUCCEEDED(inputs->Map(0, &none, reinterpret_cast<void**>(&mapped))), "map the NPC inputs");
  const auto bone_value = [](uint32_t frame, uint32_t character, uint32_t value) {
    return static_cast<float>(frame * 10000 + character * 100 + value / 12) + static_cast<float>(value % 12) / 16.0f;
  };

  std::mt19937 random(7);
  std::vector<uint32_t> slot_of(kChars);  // the character's place in this frame's bone pool
  uint32_t mismatches = 0;
  for (uint32_t frame = 0; frame < kFrames; ++frame) {
    std::vector<uint32_t> pool(kChars);
    std::iota(pool.begin(), pool.end(), 0u);
    std::shuffle(pool.begin(), pool.end(), random);
    uint8_t* const base = mapped + static_cast<size_t>(frame) * kFrameBytes;
    for (uint32_t slot = 0; slot < kChars; ++slot) {
      const uint32_t character = pool[slot];
      slot_of[character] = slot;
      auto* const bones = reinterpret_cast<float*>(base) + static_cast<size_t>(slot) * kFloats;
      for (uint32_t v = 0; v < kFloats; ++v) bones[v] = bone_value(frame, character, v);
      // PerInstanceData: mWorld's translation in the .w of its rows, matricesData (the first bone) in row 4.
      auto* const instance = reinterpret_cast<float*>(base + kInstancesAt) + static_cast<size_t>(slot) * 13 * 4;
      std::fill(instance, instance + 13 * 4, 0.0f);
      instance[3] = static_cast<float>(character % 4) * 1.5f;
      instance[7] = 0.0f;
      instance[11] = static_cast<float>(character / 4) * 1.5f;
      const uint32_t first = slot * kBones;
      std::memcpy(&instance[16], &first, 4);
    }
    for (uint32_t character = 0; character < kChars; ++character) {
      const int32_t offset = static_cast<int32_t>(character);  // VC_InstanceIdxOffset: the draw's index entry
      std::memcpy(base + kIdxAt + character * 256, &offset, 4);
      std::memcpy(base + kIndexAt + character * 4, &slot_of[character], 4);
    }

    const D3D12_GPU_VIRTUAL_ADDRESS va = inputs->GetGPUVirtualAddress() + uint64_t{frame} * kFrameBytes;
    const uint64_t scope = skin.BeginList();
    std::vector<erdlss::SkinMotion::Job> jobs;
    for (const uint32_t part : {0x51u, 0x52u})
      for (uint32_t character = 0; character < kChars; ++character) {
        erdlss::SkinMotion::Job job;
        Check(skin.PrepareJob(va, kWindow, va + kInstancesAt, kInstanceData, va + kIdxAt + character * 256,
                              va + kIndexAt, kChars * 4, 1, part, 100 + frame, scope, &job),
              "plan an NPC job");
        jobs.push_back(job);
      }
    std::shuffle(jobs.begin(), jobs.end(), random);
    Check(std::all_of(jobs.begin(), jobs.end(), [&](const auto& job) { return job.prev == jobs[0].prev; }),
          "the draws of one window and list share its previous pose");
    Check(pre.Run(gpu.queue.Get(),
                  [&](ID3D12GraphicsCommandList* cmd, int slot) { return skin.RecordJobs(cmd, slot, jobs); }),
          "submit the NPC jobs");

    // The frame's end (the add-on records it at the TAA), and the previous-pose window for checking.
    ID3D12GraphicsCommandList* const list = gpu.Begin();
    skin.RecordFrameEnd(list);
    list->CopyBufferRegion(readback.Get(), 0, skin.prev_buffer(),
                           jobs[0].prev - skin.prev_buffer()->GetGPUVirtualAddress(), kWindow);
    gpu.Finish("wait for the NPC frame");

    void* data = nullptr;
    const D3D12_RANGE all = {0, kWindow};
    Check(SUCCEEDED(readback->Map(0, &all, &data)) && data != nullptr, "map the readback");
    const auto* const prev = static_cast<const float*>(data);
    for (uint32_t character = 0; character < kChars; ++character) {
      const float* const bones = prev + static_cast<size_t>(slot_of[character]) * kFloats;
      for (uint32_t v = 0; v < kFloats; ++v)
        if (bones[v] != bone_value(frame > 0 ? frame - 1 : 0, character, v)) {
          std::fprintf(stderr, "frame %u: character %u has %.4f where %.4f belongs (frame * 10000 + character * 100)\n",
                       frame, character, bones[v], bone_value(frame > 0 ? frame - 1 : 0, character, v));
          ++mismatches;
          break;
        }
    }
    readback->Unmap(0, &none);
  }
  inputs->Unmap(0, nullptr);
  std::printf("NPC previous poses: %u of %u characters wrong over %u frames\n", mismatches, kChars * kFrames, kFrames);
  Check(mismatches == 0, "every character must get its own bones from the frame before");
  gpu.CheckDebugLayer();
  pre.Shutdown();
  skin.Shutdown();
}

// The SpeedTree wind patches (tree_wind.hlsl). 24 trees of one shader stand still 7 m apart and are drawn in four draws
// that group and order them anew every frame, each tree at a shuffled place of its draw's windows (through the index
// buffer at an offset). The patches of a frame run together before its lists, as the add-on runs them, and every third
// frame inline with barriers ("treebatch off"). Every tree's patched entry must be its wind from the frame before.
// The patches that run before their lists are checked at their draws ("treebatch verify"), which must find nothing
// wrong, except in one frame where the game's wind and a tree's position change between the patches and the draws.
void CheckTreeWind() {
  GpuTest gpu;
  erdlss::WindMotion wind;
  Check(wind.Init(gpu.device.Get(), 3000), wind.status().c_str());
  wind.set_tree_verify(true);
  erdlss::PreLists pre;
  uint32_t counts[7] = {}, last_counts[7] = {};

  constexpr uint32_t kTrees = 24, kDraws = 4, kPerDraw = kTrees / kDraws, kFrames = 12, kEntry = 17 * 16;
  constexpr uint32_t kIdxOffset = 3, kIndexEntries = 16, kModel = 0x5EED, kChangedFrame = 7;
  // Per draw: its cbSpeedTreeWind and cbInstanceData windows, cbInstanceIdxParam and g_InstanceIndexBuffer.
  constexpr uint32_t kWindBytes = (kPerDraw * kEntry + 255) & ~255u, kInstanceBytes = (kPerDraw * 13 * 16 + 255) & ~255u;
  constexpr uint32_t kInstancesAt = kWindBytes, kIdxAt = kInstancesAt + kInstanceBytes, kIndexAt = kIdxAt + 256;
  constexpr uint32_t kDrawBytes = kIndexAt + 256, kFrameBytes = kDraws * kDrawBytes;
  Microsoft::WRL::ComPtr<ID3D12Resource> inputs, readback;
  inputs.Attach(erdlss::CreateBuffer(gpu.device.Get(), uint64_t{kFrames} * kFrameBytes, D3D12_HEAP_TYPE_UPLOAD,
                                     D3D12_RESOURCE_STATE_GENERIC_READ));
  readback.Attach(erdlss::CreateBuffer(gpu.device.Get(), kDraws * kWindBytes, D3D12_HEAP_TYPE_READBACK,
                                       D3D12_RESOURCE_STATE_COPY_DEST));
  Check(inputs != nullptr && readback != nullptr, "create the tree input and readback buffers");
  uint8_t* mapped = nullptr;
  const D3D12_RANGE none = {0, 0};
  Check(SUCCEEDED(inputs->Map(0, &none, reinterpret_cast<void**>(&mapped))), "map the tree inputs");
  const auto wind_value = [](uint32_t frame, uint32_t tree, uint32_t value) {
    return static_cast<float>(frame * 100000 + tree * 1000 + value);
  };

  {
    erdlss::WindMotion::TreeJob job;
    const D3D12_GPU_VIRTUAL_ADDRESS va = inputs->GetGPUVirtualAddress();
    Check(!wind.PrepareTreeJob(va, kWindBytes, va + kInstancesAt, kInstanceBytes, va + kIdxAt, va + kIndexAt,
                               kIndexEntries * 4, 0, kModel, &job) &&
              !wind.PrepareTreeJob(va, 65536 + 256, va + kInstancesAt, kInstanceBytes, va + kIdxAt, va + kIndexAt,
                                   kIndexEntries * 4, kPerDraw, kModel, &job),
          "tree jobs without instances or with a window over 64 KB are refused");
  }

  std::mt19937 random(11);
  uint32_t mismatches = 0;
  for (uint32_t frame = 0; frame < kFrames; ++frame) {
    std::vector<uint32_t> order(kTrees);  // the trees of draw d are order[d * kPerDraw ...]
    // Exercise the fade in both batched and inline dispatches, then return to unlimited.
    const bool limited = frame >= 2 && frame <= 5;
    const float camera[3] = {frame < 4 ? 7.0f : 28.0f, 0.5f, 0.0f};
    std::iota(order.begin(), order.end(), 0u);
    std::shuffle(order.begin(), order.end(), random);
    std::vector<std::vector<uint32_t>> place(kDraws, std::vector<uint32_t>(kPerDraw));  // instance -> window index
    std::vector<erdlss::WindMotion::TreeJob> jobs(kDraws);
    const D3D12_GPU_VIRTUAL_ADDRESS frame_va = inputs->GetGPUVirtualAddress() + uint64_t{frame} * kFrameBytes;
    for (uint32_t d = 0; d < kDraws; ++d) {
      uint8_t* const base = mapped + static_cast<size_t>(frame) * kFrameBytes + static_cast<size_t>(d) * kDrawBytes;
      std::iota(place[d].begin(), place[d].end(), 0u);
      std::shuffle(place[d].begin(), place[d].end(), random);
      std::memset(base, 0, kDrawBytes);
      for (uint32_t k = 0; k < kPerDraw; ++k) {
        const uint32_t tree = order[d * kPerDraw + k], idx = place[d][k];
        auto* const entry = reinterpret_cast<float*>(base) + static_cast<size_t>(idx) * 17 * 4;
        for (uint32_t v = 0; v < 17 * 4; ++v) entry[v] = wind_value(frame, tree, v);
        // PerInstanceData: the tree's position in the .w of mWorld's rows.
        auto* const instance = reinterpret_cast<float*>(base + kInstancesAt) + static_cast<size_t>(idx) * 13 * 4;
        instance[3] = static_cast<float>(tree % 6) * 7.0f;
        instance[7] = 0.5f;
        instance[11] = static_cast<float>(tree / 6) * 7.0f;
        std::memcpy(base + kIndexAt + (kIdxOffset + k) * 4, &idx, 4);
      }
      const int32_t offset = kIdxOffset;  // VC_InstanceIdxOffset
      std::memcpy(base + kIdxAt, &offset, 4);
      const D3D12_GPU_VIRTUAL_ADDRESS va = frame_va + uint64_t{d} * kDrawBytes;
      Check(wind.PrepareTreeJob(va, kWindBytes, va + kInstancesAt, kInstanceBytes, va + kIdxAt, va + kIndexAt,
                                kIndexEntries * 4, kPerDraw, kModel, &jobs[d]),
            "plan a tree job");
      // The 256-byte index window has room for a synthetic SC_CameraPos at byte 48.
      std::memcpy(base + kIdxAt + 48, camera, sizeof(camera));
      jobs[d].scene = va + kIdxAt;
      jobs[d].distance = limited ? 28 : 0;
    }

    const bool inline_patches = frame % 3 == 2;
    if (!inline_patches)
      Check(pre.Run(gpu.queue.Get(),
                    [&](ID3D12GraphicsCommandList* cmd, int) { return wind.RecordTreeJobs(cmd, jobs); }),
            "submit the tree jobs");
    if (frame == kChangedFrame) {
      // After the patches, before the draws: draw 1's wind and the position of draw 2's first tree change.
      gpu.Wait("wait for the tree patches");
      uint8_t* const base = mapped + static_cast<size_t>(frame) * kFrameBytes;
      for (uint32_t idx = 0; idx < kPerDraw; ++idx)
        reinterpret_cast<float*>(base + kDrawBytes + idx * kEntry)[0] += 0.5f;
      reinterpret_cast<float*>(base + 2 * kDrawBytes + kInstancesAt + place[2][0] * 13 * 16)[3] += 100.0f;
    }
    // Each draw: an inline patch, or the check of its patch from before the list.
    ID3D12GraphicsCommandList* const list = gpu.Begin();
    for (uint32_t d = 0; d < kDraws; ++d) wind.RecordTreeWind(list, jobs[d], d == 0, !inline_patches);
    // The frame's end (the add-on records it at the TAA), and the patched copies for checking. Inline patches and
    // checks leave the ring as constant buffers.
    wind.RecordFrameEnd(list);
    ID3D12Resource* const ring = wind.tree_ring_buffer();
    {
      const D3D12_RESOURCE_BARRIER to = erdlss::Transition(ring, D3D12_RESOURCE_STATE_VERTEX_AND_CONSTANT_BUFFER,
                                                           D3D12_RESOURCE_STATE_COPY_SOURCE);
      list->ResourceBarrier(1, &to);
    }
    for (uint32_t d = 0; d < kDraws; ++d)
      list->CopyBufferRegion(readback.Get(), uint64_t{d} * kWindBytes, ring,
                             jobs[d].copy - ring->GetGPUVirtualAddress(), kPerDraw * kEntry);
    gpu.Finish("wait for the tree frame");

    void* data = nullptr;
    const D3D12_RANGE all = {0, kDraws * kWindBytes};
    Check(SUCCEEDED(readback->Map(0, &all, &data)) && data != nullptr, "map the readback");
    for (uint32_t d = 0; d < kDraws; ++d)
      for (uint32_t k = 0; k < kPerDraw; ++k) {
        const uint32_t tree = order[d * kPerDraw + k];
        const float* const entry =
            static_cast<const float*>(data) + (static_cast<size_t>(d) * kWindBytes + place[d][k] * kEntry) / 4;
        const float dist = std::hypot((tree % 6) * 7.0f - camera[0], (tree / 6) * 7.0f);
        const float t = limited ? std::clamp((dist - 21.0f) / 7.0f, 0.0f, 1.0f) : 0.0f;
        for (uint32_t v = 0; v < 17 * 4; ++v) {
          const float expected = wind_value(frame > 0 ? frame - 1 : 0, tree, v) + 100000.0f * t * t * (3 - 2 * t);
          const float tolerance = t > 0 && t < 1 ? 0.25f : 0.0f;
          if (!std::isfinite(entry[v]) || std::fabs(entry[v] - expected) > tolerance) {
            std::fprintf(stderr, "frame %u (%s): tree %u has %.3f where %.3f belongs (frame * 100000 + tree * 1000)\n",
                         frame, inline_patches ? "inline" : "batched", tree, entry[v], expected);
            ++mismatches;
            break;
          }
        }
      }
    readback->Unmap(0, &none);

    // The checks of this frame's patches: trees checked, with last frame's entry, with a differing copy (and an
    // entry), with this frame's entry differing from the draw's wind, missing from this frame's table.
    Check(wind.TreeVerifyCounts(counts), "read the check counts");
    uint32_t delta[7];
    for (int i = 0; i < 7; ++i) delta[i] = counts[i] - last_counts[i];
    std::copy(counts, counts + 7, last_counts);
    const uint32_t checked = inline_patches ? 0 : kTrees, found = frame == 0 ? 0 : checked;
    const bool changed = frame == kChangedFrame;
    const uint32_t expected[7] = {1, checked, found - (changed ? 1 : 0), changed ? 1u : 0u, 0, changed ? kPerDraw : 0,
                                  changed ? 1u : 0u};
    if (!std::equal(delta, delta + 7, expected)) {
      std::fprintf(stderr, "frame %u: check counts %u %u %u %u %u %u %u, expected %u %u %u %u %u %u %u\n", frame,
                   delta[0], delta[1], delta[2], delta[3], delta[4], delta[5], delta[6], expected[0], expected[1],
                   expected[2], expected[3], expected[4], expected[5], expected[6]);
      ++mismatches;
    }
  }
  inputs->Unmap(0, nullptr);
  std::printf("tree wind: %u of %u trees wrong over %u frames (with the checks)\n", mismatches, kTrees * kFrames,
              kFrames);
  Check(mismatches == 0, "every tree must get its own wind from the frame before, and the checks must agree");
  gpu.CheckDebugLayer();
  pre.Shutdown();
  wind.Shutdown();
}

// After a game update: the version-specific lookups (the TAA filter's vtable through the RTTI, the resolution
// scale's code pattern) against an eldenring.exe, mapped as an image without running it.
void CheckGameExe(const std::wstring& path) {
  const HMODULE image = LoadLibraryExW(path.c_str(), nullptr, LOAD_LIBRARY_AS_IMAGE_RESOURCE);
  if (image == nullptr) throw std::runtime_error("the executable could not be mapped as an image");
  // An image-resource handle has its low bits set.
  const auto* const module = reinterpret_cast<const uint8_t*>(reinterpret_cast<uintptr_t>(image) & ~uintptr_t{3});
  const uintptr_t vtable = erdlss::TaaJitter::FindVtable(module);
  erdlss::RenderScale scale;
  const bool pattern = scale.Find(module);
  FreeLibrary(image);
  Check(vtable != 0, "the TAA filter's vtable must be found through the RTTI");
  Check(pattern, "the resolution scale's code pattern must match");
  std::printf("game executable checked: TAA filter vtable at +0x%llX, resolution scale pattern found\n",
              static_cast<unsigned long long>(vtable - reinterpret_cast<uintptr_t>(module)));
}
}  // namespace

int wmain(int argc, wchar_t** argv) {
  try {
    CheckModelSelection();
    CheckRestBlur();
    CheckWeatherParticles();
    CheckJitterSets();
    CheckJitterCheck();
    CheckFilterSearch();
    CheckRrTransitions();
    CheckRayBindings();
    CheckRayTableAddresses();
    CheckShaderRegisters();
    CheckPendingEdits();
    CheckResourceDestruction();
    CheckScaleTransitions();
    CheckLiveBlur();
    if (argc == 3 && std::wstring_view(argv[1]) == L"--gpu") CheckGpuWrappers(fs::absolute(argv[2]).wstring());
    else if (argc == 3 && std::wstring_view(argv[1]) == L"--light") CheckLightWatch(fs::absolute(argv[2]));
    else if (argc == 3 && std::wstring_view(argv[1]) == L"--report") CheckProblemReport(fs::absolute(argv[2]));
    else if (argc == 2 && std::wstring_view(argv[1]) == L"--water") CheckWaterSsr();
    else if (argc == 2 && std::wstring_view(argv[1]) == L"--ao") CheckFarAo();
    else if (argc == 2 && std::wstring_view(argv[1]) == L"--fades") CheckFadePattern();
    else if (argc == 2 && std::wstring_view(argv[1]) == L"--npc") CheckSkinMotion();
    else if (argc == 2 && std::wstring_view(argv[1]) == L"--trees") CheckTreeWind();
    else if (argc == 3 && std::wstring_view(argv[1]) == L"--exe") CheckGameExe(fs::absolute(argv[2]).wstring());
    else if (argc != 1)
      throw std::runtime_error(
          "usage: erdlss_regressions [--gpu <SDK DLL directory> | --light <file> | --report <folder> | --water | --ao | --fades | --npc | --trees | --exe <eldenring.exe>]");
    std::printf("PASS: %d regression checks\n", checks);
    return 0;
  } catch (const std::exception& error) {
    std::fprintf(stderr, "FAIL: %s\n", error.what());
    return 1;
  }
}
