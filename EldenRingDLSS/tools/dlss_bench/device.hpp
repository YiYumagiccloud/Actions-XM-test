// The D3D12 device, command list and NGX setup shared by the DLSS tools in this folder.
// SPDX-License-Identifier: MIT
#pragma once

#define WIN32_LEAN_AND_MEAN
#define NOMINMAX
#include <windows.h>
#include <d3d12.h>
#include <dxgi1_6.h>

#include <nvsdk_ngx.h>
#include <nvsdk_ngx_helpers.h>

#include <cstdio>
#include <cstdlib>
#include <initializer_list>

namespace bench {

constexpr char kProjectId[] = "5b9d6c1e-3f2a-4e8b-a7d4-0c6e2f19b384";
constexpr D3D12_RESOURCE_STATES kShaderRead = static_cast<D3D12_RESOURCE_STATES>(
    D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE | D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE);

inline ID3D12Device* g_device = nullptr;
inline ID3D12CommandQueue* g_queue = nullptr;
inline ID3D12CommandAllocator* g_alloc = nullptr;
inline ID3D12GraphicsCommandList* g_list = nullptr;
inline ID3D12Fence* g_fence = nullptr;
inline HANDLE g_event = nullptr;
inline UINT64 g_fence_value = 0;

inline void Check(HRESULT hr, const char* what) {
  if (FAILED(hr)) {
    std::fprintf(stderr, "%s failed: 0x%08lx\n", what, static_cast<unsigned long>(hr));
    std::exit(1);
  }
}

// Runs what the list holds, waits for it and starts the list again.
inline void Submit() {
  Check(g_list->Close(), "Close");
  ID3D12CommandList* lists[] = {g_list};
  g_queue->ExecuteCommandLists(1, lists);
  Check(g_queue->Signal(g_fence, ++g_fence_value), "Signal");
  Check(g_fence->SetEventOnCompletion(g_fence_value, g_event), "SetEventOnCompletion");
  Check(WaitForSingleObject(g_event, 30000) == WAIT_OBJECT_0 ? S_OK : E_FAIL, "GPU fence wait");
  Check(g_alloc->Reset(), "Reset allocator");
  Check(g_list->Reset(g_alloc, nullptr), "Reset list");
}

inline ID3D12Resource* Texture(UINT w, UINT h, DXGI_FORMAT format, D3D12_RESOURCE_FLAGS flags,
                               D3D12_RESOURCE_STATES state) {
  D3D12_HEAP_PROPERTIES heap = {};
  heap.Type = D3D12_HEAP_TYPE_DEFAULT;
  D3D12_RESOURCE_DESC desc = {};
  desc.Dimension = D3D12_RESOURCE_DIMENSION_TEXTURE2D;
  desc.Width = w;
  desc.Height = h;
  desc.DepthOrArraySize = 1;
  desc.MipLevels = 1;
  desc.Format = format;
  desc.SampleDesc.Count = 1;
  desc.Flags = flags;
  ID3D12Resource* res = nullptr;
  Check(g_device->CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc, state, nullptr, IID_PPV_ARGS(&res)),
        "CreateCommittedResource");
  return res;
}

// A buffer the CPU writes (upload) or reads (readback).
inline ID3D12Resource* Buffer(UINT64 size, D3D12_HEAP_TYPE type) {
  D3D12_HEAP_PROPERTIES heap = {};
  heap.Type = type;
  D3D12_RESOURCE_DESC desc = {};
  desc.Dimension = D3D12_RESOURCE_DIMENSION_BUFFER;
  desc.Width = size;
  desc.Height = 1;
  desc.DepthOrArraySize = 1;
  desc.MipLevels = 1;
  desc.SampleDesc.Count = 1;
  desc.Layout = D3D12_TEXTURE_LAYOUT_ROW_MAJOR;
  ID3D12Resource* res = nullptr;
  Check(g_device->CreateCommittedResource(
            &heap, D3D12_HEAP_FLAG_NONE, &desc,
            type == D3D12_HEAP_TYPE_READBACK ? D3D12_RESOURCE_STATE_COPY_DEST : D3D12_RESOURCE_STATE_GENERIC_READ, nullptr,
            IID_PPV_ARGS(&res)),
        "CreateCommittedResource (buffer)");
  return res;
}

inline D3D12_RESOURCE_BARRIER Transition(ID3D12Resource* res, D3D12_RESOURCE_STATES before, D3D12_RESOURCE_STATES after) {
  D3D12_RESOURCE_BARRIER barrier = {};
  barrier.Transition = {res, D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES, before, after};
  return barrier;
}

// The fastest GPU's device, with one direct queue and an open command list.
inline void StartDevice() {
  IDXGIFactory6* factory = nullptr;
  Check(CreateDXGIFactory2(0, IID_PPV_ARGS(&factory)), "CreateDXGIFactory2");
  IDXGIAdapter1* adapter = nullptr;
  Check(factory->EnumAdapterByGpuPreference(0, DXGI_GPU_PREFERENCE_HIGH_PERFORMANCE, IID_PPV_ARGS(&adapter)),
        "EnumAdapterByGpuPreference");
  DXGI_ADAPTER_DESC1 ad = {};
  adapter->GetDesc1(&ad);
  std::fprintf(stderr, "GPU: %ls\n", ad.Description);
  Check(D3D12CreateDevice(adapter, D3D_FEATURE_LEVEL_12_0, IID_PPV_ARGS(&g_device)), "D3D12CreateDevice");
  D3D12_COMMAND_QUEUE_DESC qd = {};
  qd.Type = D3D12_COMMAND_LIST_TYPE_DIRECT;
  Check(g_device->CreateCommandQueue(&qd, IID_PPV_ARGS(&g_queue)), "CreateCommandQueue");
  Check(g_device->CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT, IID_PPV_ARGS(&g_alloc)), "allocator");
  Check(g_device->CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, g_alloc, nullptr, IID_PPV_ARGS(&g_list)),
        "CreateCommandList");
  Check(g_device->CreateFence(0, D3D12_FENCE_FLAG_NONE, IID_PPV_ARGS(&g_fence)), "CreateFence");
  g_event = CreateEventW(nullptr, FALSE, FALSE, nullptr);
}

// NGX with the DLSS files in `dll_dir`. With `trace`, NGX's messages go there only and its own files into the current
// folder instead of the temporary one. False when DLSS super resolution cannot run.
inline bool StartNgx(const wchar_t* dll_dir, NVSDK_NGX_AppLogCallback trace, NVSDK_NGX_Parameter** caps,
                     NVSDK_NGX_Parameter** params) {
  const wchar_t* paths[] = {dll_dir};
  NVSDK_NGX_FeatureCommonInfo info = {};
  info.PathListInfo.Path = paths;
  info.PathListInfo.Length = 1;
  if (trace != nullptr) {
    info.LoggingInfo.LoggingCallback = trace;
    info.LoggingInfo.MinimumLoggingLevel = NVSDK_NGX_LOGGING_LEVEL_ON;
    info.LoggingInfo.DisableOtherLoggingSinks = true;
  }
  wchar_t folder[MAX_PATH];
  const DWORD length = trace != nullptr ? GetCurrentDirectoryW(MAX_PATH, folder) : GetTempPathW(MAX_PATH, folder);
  if (length == 0 || length >= MAX_PATH) return false;
  if (NVSDK_NGX_FAILED(NVSDK_NGX_D3D12_Init_with_ProjectID(kProjectId, NVSDK_NGX_ENGINE_TYPE_CUSTOM, "1.0", folder,
                                                           g_device, &info))) {
    std::fprintf(stderr, "NGX init failed\n");
    return false;
  }
  NVSDK_NGX_D3D12_GetCapabilityParameters(caps);
  int available = 0;
  NVSDK_NGX_Parameter_GetI(*caps, NVSDK_NGX_Parameter_SuperSampling_Available, &available);
  if (!available) {
    std::fprintf(stderr, "DLSS not available\n");
    return false;
  }
  NVSDK_NGX_D3D12_AllocateParameters(params);
  return true;
}

inline void StopNgx(NVSDK_NGX_Parameter* caps, NVSDK_NGX_Parameter* params) {
  NVSDK_NGX_D3D12_DestroyParameters(params);
  NVSDK_NGX_D3D12_DestroyParameters(caps);
  NVSDK_NGX_D3D12_Shutdown1(g_device);
}

// Asks for one super resolution preset in every quality mode.
inline void RequestPreset(NVSDK_NGX_Parameter* params, int preset) {
  for (const char* hint :
       {NVSDK_NGX_Parameter_DLSS_Hint_Render_Preset_DLAA, NVSDK_NGX_Parameter_DLSS_Hint_Render_Preset_Quality,
        NVSDK_NGX_Parameter_DLSS_Hint_Render_Preset_Balanced, NVSDK_NGX_Parameter_DLSS_Hint_Render_Preset_Performance,
        NVSDK_NGX_Parameter_DLSS_Hint_Render_Preset_UltraPerformance,
        NVSDK_NGX_Parameter_DLSS_Hint_Render_Preset_UltraQuality})
    NVSDK_NGX_Parameter_SetUI(params, hint, static_cast<unsigned>(preset));
}

}  // namespace bench
