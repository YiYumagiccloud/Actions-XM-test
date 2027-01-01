// Adds our ray generation shaders (rt_raygen.hlsl) to the game's ray tracing pipeline, so the game's sun shadow
// dispatch can run them instead of GXRayGen_dirLightShadow.
//
// ReShade 6.9.1 exposes the shader groups but its create_pipeline description still omits local root signatures
// and their export associations. A rebuild from that description would invalidate the game's shader records. The
// native device's CreateStateObject is hooked below ReShade, and the game's description gets two more subobjects:
// our DXIL library and an association that gives our exports the local root signature of the game's ray generation
// shaders. The game's shaders stay in the pipeline; a dispatch runs ours when its ray generation record's shader
// identifier is swapped. API 21 init_pipeline and bind_pipeline select identifiers for this specific state object.
// SPDX-License-Identifier: MIT

#pragma once

#include <d3d12.h>

#include <array>
#include <cstdint>
#include <string>

namespace erdlss {

enum class ShadowRayGen : int {
  kGame = 0,    // the game's GXRayGen_dirLightShadow
  kPort = 1,    // ErdlssShadowRayGen: the same shader, ported (should match the game's output)
  kPortAo = 2,  // ErdlssShadowAoRayGen: plus the AO at the render size in the output's 4th channel, PCG noise
  kPortAoBlue = 3,  // ErdlssShadowAoBlueRayGen: the same with blue noise
  kPortAoTemporal = 4,  // ErdlssShadowAoTemporalRayGen: blue noise animated over frames (needs the frame index)
};

namespace rt_pipeline {

// Hooks the native device's CreateStateObject. Call once, before the game creates its ray tracing pipeline.
bool InstallHook(ID3D12Device* device);
// Restores the device's CreateStateObject (before the add-on unloads).
void RemoveHook();

using ShaderId = std::array<uint8_t, D3D12_SHADER_IDENTIFIER_SIZE_IN_BYTES>;
struct Bindings {
  std::array<ShaderId, 5> shadow{};
  ShaderId ao{};
  bool valid = false;

  bool Replacement(const void* current, ShadowRayGen wanted, void* out) const;
  bool IsGameAo(const void* id) const;
  void Bind(ID3D12StateObject* state);
};

// Store immutable identifiers on the D3D12 object itself. Its destruction also retires its identifiers.
void Initialize(ID3D12StateObject* state);

std::string Status();

}  // namespace rt_pipeline
}  // namespace erdlss
