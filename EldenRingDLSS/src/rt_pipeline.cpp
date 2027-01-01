// SPDX-License-Identifier: MIT

#include "rt_pipeline.hpp"

#include <reshade.hpp>

#include <atomic>
#include <cstdint>
#include <cstdio>
#include <cstring>
#include <cwchar>
#include <mutex>
#include <vector>

#include "kRtRayGen.h"

namespace erdlss::rt_pipeline {
namespace {

constexpr wchar_t kGameExport[] = L"GXRayGen_dirLightShadow";
constexpr wchar_t kGameAoExport[] = L"GXRayGen_ao";
constexpr wchar_t kPortExport[] = L"ErdlssShadowRayGen";
constexpr wchar_t kPortAoExport[] = L"ErdlssShadowAoRayGen";
constexpr wchar_t kPortAoBlueExport[] = L"ErdlssShadowAoBlueRayGen";
constexpr wchar_t kPortAoTemporalExport[] = L"ErdlssShadowAoTemporalRayGen";
// offsetof(ID3D12Device5Vtbl, CreateStateObject) / sizeof(void*) in the Windows SDK's C declaration of the interface
// (COM vtable layouts never change).
constexpr size_t kCreateStateObjectSlot = 62;
// Private to this add-on. Do not hold a COM reference or a raw pointer after the event.
constexpr GUID kRayBindings = {0x30d6229e, 0x7819, 0x4d98, {0xb6, 0x1e, 0x25, 0xe8, 0xd9, 0xc2, 0x41, 0x58}};

using CreateStateObjectFn = HRESULT(STDMETHODCALLTYPE*)(ID3D12Device5*, const D3D12_STATE_OBJECT_DESC*, REFIID,
                                                         void**);
std::atomic<CreateStateObjectFn> g_original{nullptr};
void** g_slot = nullptr;

std::mutex g_mutex;
std::string g_status = "no ray tracing pipeline seen";

void Log(reshade::log::level level, const std::string& text) {
  reshade::log::message(level, ("[ERDLSS] " + text).c_str());
}

bool Exports(const D3D12_DXIL_LIBRARY_DESC& library, const wchar_t* name) {
  for (UINT i = 0; i < library.NumExports; ++i)
    if (library.pExports[i].Name != nullptr && std::wcscmp(library.pExports[i].Name, name) == 0) return true;
  return false;
}

bool Lists(const D3D12_SUBOBJECT_TO_EXPORTS_ASSOCIATION& association, const wchar_t* name) {
  for (UINT i = 0; i < association.NumExports; ++i)
    if (association.pExports[i] != nullptr && std::wcscmp(association.pExports[i], name) == 0) return true;
  return false;
}

HRESULT STDMETHODCALLTYPE HookedCreateStateObject(ID3D12Device5* self, const D3D12_STATE_OBJECT_DESC* desc,
                                                  REFIID riid, void** out) {
  const CreateStateObjectFn original = g_original.load();
  if (desc == nullptr || out == nullptr || desc->Type != D3D12_STATE_OBJECT_TYPE_RAYTRACING_PIPELINE ||
      riid != __uuidof(ID3D12StateObject))
    return original(self, desc, riid, out);

  // The game's pipeline: the library with GXRayGen_dirLightShadow and the local root signature associated with it.
  const D3D12_STATE_SUBOBJECT* const subobjects = desc->pSubobjects;
  const UINT count = desc->NumSubobjects;
  bool has_game_raygen = false;
  ptrdiff_t local_root_signature = -1;
  for (UINT i = 0; i < count; ++i) {
    if (subobjects[i].Type == D3D12_STATE_SUBOBJECT_TYPE_DXIL_LIBRARY &&
        Exports(*static_cast<const D3D12_DXIL_LIBRARY_DESC*>(subobjects[i].pDesc), kGameExport))
      has_game_raygen = true;
    if (subobjects[i].Type == D3D12_STATE_SUBOBJECT_TYPE_SUBOBJECT_TO_EXPORTS_ASSOCIATION) {
      const auto& association = *static_cast<const D3D12_SUBOBJECT_TO_EXPORTS_ASSOCIATION*>(subobjects[i].pDesc);
      const ptrdiff_t target = association.pSubobjectToAssociate - subobjects;
      if (target >= 0 && target < static_cast<ptrdiff_t>(count) &&
          subobjects[target].Type == D3D12_STATE_SUBOBJECT_TYPE_LOCAL_ROOT_SIGNATURE && Lists(association, kGameExport))
        local_root_signature = target;
    }
  }
  if (!has_game_raygen || local_root_signature < 0) return original(self, desc, riid, out);

  // A copy of the description with our library and its association appended. Associations point at subobjects of
  // the description they are part of, so the copied ones are redirected into the copy (which must not reallocate).
  std::vector<D3D12_STATE_SUBOBJECT> extended(subobjects, subobjects + count);
  extended.reserve(count + 2);
  std::vector<D3D12_SUBOBJECT_TO_EXPORTS_ASSOCIATION> associations;
  associations.reserve(count + 1);
  for (UINT i = 0; i < count; ++i) {
    if (extended[i].Type != D3D12_STATE_SUBOBJECT_TYPE_SUBOBJECT_TO_EXPORTS_ASSOCIATION) continue;
    D3D12_SUBOBJECT_TO_EXPORTS_ASSOCIATION association =
        *static_cast<const D3D12_SUBOBJECT_TO_EXPORTS_ASSOCIATION*>(extended[i].pDesc);
    const ptrdiff_t target = association.pSubobjectToAssociate - subobjects;
    if (target >= 0 && target < static_cast<ptrdiff_t>(count)) association.pSubobjectToAssociate = &extended[target];
    associations.push_back(association);
    extended[i].pDesc = &associations.back();
  }
  D3D12_EXPORT_DESC exports[] = {{kPortExport, nullptr, D3D12_EXPORT_FLAG_NONE},
                                 {kPortAoExport, nullptr, D3D12_EXPORT_FLAG_NONE},
                                 {kPortAoBlueExport, nullptr, D3D12_EXPORT_FLAG_NONE},
                                 {kPortAoTemporalExport, nullptr, D3D12_EXPORT_FLAG_NONE}};
  const D3D12_DXIL_LIBRARY_DESC library = {{kRtRayGen, sizeof(kRtRayGen)}, 4, exports};
  extended.push_back({D3D12_STATE_SUBOBJECT_TYPE_DXIL_LIBRARY, &library});
  LPCWSTR names[] = {kPortExport, kPortAoExport, kPortAoBlueExport, kPortAoTemporalExport};
  associations.push_back({&extended[local_root_signature], 4, names});
  extended.push_back({D3D12_STATE_SUBOBJECT_TYPE_SUBOBJECT_TO_EXPORTS_ASSOCIATION, &associations.back()});

  const D3D12_STATE_OBJECT_DESC extended_desc = {desc->Type, static_cast<UINT>(extended.size()), extended.data()};
  const HRESULT hr = original(self, &extended_desc, riid, out);
  if (FAILED(hr)) {
    char text[160];
    std::snprintf(text, sizeof(text), "Adding the shadow ray generation shaders failed (0x%08lX); using the game's "
                  "pipeline as it is.", static_cast<unsigned long>(hr));
    Log(reshade::log::level::warning, text);
    {
      std::lock_guard lock(g_mutex);
      g_status = text;
    }
    return original(self, desc, riid, out);
  }
  // ReShade delivers the completed pipeline via init_pipeline after this call returns.
  return hr;
}

}  // namespace

bool InstallHook(ID3D12Device* device) {
  ID3D12Device5* device5 = nullptr;
  if (device == nullptr || FAILED(device->QueryInterface(IID_PPV_ARGS(&device5)))) return false;
  void** const vtable = *reinterpret_cast<void***>(device5);
  device5->Release();
  void** const slot = &vtable[kCreateStateObjectSlot];
  if (*slot == reinterpret_cast<void*>(&HookedCreateStateObject)) return true;
  DWORD protect = 0;
  if (!VirtualProtect(slot, sizeof(void*), PAGE_READWRITE, &protect)) return false;
  g_original = reinterpret_cast<CreateStateObjectFn>(*slot);
  *slot = reinterpret_cast<void*>(&HookedCreateStateObject);
  VirtualProtect(slot, sizeof(void*), protect, &protect);
  g_slot = slot;
  return true;
}

void RemoveHook() {
  if (g_slot == nullptr || *g_slot != reinterpret_cast<void*>(&HookedCreateStateObject)) return;
  DWORD protect = 0;
  if (!VirtualProtect(g_slot, sizeof(void*), PAGE_READWRITE, &protect)) return;
  *g_slot = reinterpret_cast<void*>(g_original.load());
  VirtualProtect(g_slot, sizeof(void*), protect, &protect);
  g_slot = nullptr;
}

void Initialize(ID3D12StateObject* state) {
  if (state == nullptr) return;
  ID3D12StateObjectProperties* properties = nullptr;
  if (FAILED(state->QueryInterface(IID_PPV_ARGS(&properties)))) return;
  // The game names its exports. ReShade's get_pipeline_shader_group_handles uses index-based
  // names for pipelines it creates itself, which cannot identify these native exports.
  Bindings ids;
  const auto copy = [&](const wchar_t* name, ShaderId& dest) {
    const void* id = properties->GetShaderIdentifier(name);
    if (id) std::memcpy(dest.data(), id, dest.size());
    return id != nullptr;
  };
  ids.valid = copy(kPortExport, ids.shadow[1]) && copy(kGameExport, ids.shadow[0]) &&
              copy(kPortAoExport, ids.shadow[2]) && copy(kPortAoBlueExport, ids.shadow[3]) &&
              copy(kPortAoTemporalExport, ids.shadow[4]) && copy(kGameAoExport, ids.ao);
  properties->Release();
  if (!ids.valid) return;
  const bool stored = SUCCEEDED(state->SetPrivateData(kRayBindings, sizeof(ids), &ids));
  {
    std::lock_guard lock(g_mutex);
    g_status = stored ? "ReShade API 21 matched the shadow and AO pipeline"
                      : "could not store shader identifiers on the pipeline";
  }
  Log(stored ? reshade::log::level::info : reshade::log::level::warning, "Ray tracing pipeline: " + Status() + ".");
}

void Bindings::Bind(ID3D12StateObject* state) {
  UINT bytes = sizeof(*this);
  if (!state || FAILED(state->GetPrivateData(kRayBindings, &bytes, this)) || bytes != sizeof(*this)) valid = false;
}

bool Bindings::Replacement(const void* current, ShadowRayGen wanted, void* out) const {
  const auto index = static_cast<size_t>(wanted);
  if (!valid || !current || !out || index >= shadow.size()) return false;
  for (const auto& id : shadow) {
    if (std::memcmp(current, id.data(), id.size()) != 0) continue;
    if (id == shadow[index]) return false;
    std::memcpy(out, shadow[index].data(), id.size());
    return true;
  }
  return false;
}

bool Bindings::IsGameAo(const void* id) const {
  return valid && id && std::memcmp(id, ao.data(), ao.size()) == 0;
}

std::string Status() {
  std::lock_guard lock(g_mutex);
  return g_status;
}

}  // namespace erdlss::rt_pipeline
