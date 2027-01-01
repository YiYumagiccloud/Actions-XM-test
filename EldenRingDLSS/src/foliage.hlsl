// DLSS-RR integration guide 3.4.14, signed responsivity at the active render size.
// The mask is a hint to RR. No filtered colour or motion is fed into the next frame.
// SPDX-License-Identifier: MIT

Texture2D<float> g_Coverage : register(t0);
Texture2D<float2> g_Motion : register(t1);
Texture2D<uint> g_Stencil : register(t2);
RWTexture2D<float> g_Hint : register(u0);

cbuffer Params : register(b0) {
  uint2 g_Size;
  float g_Strength;
};

[numthreads(8, 8, 1)]
void main(uint3 tid : SV_DispatchThreadID) {
  if (any(tid.xy >= g_Size)) return;
  const int2 p = int2(tid.xy);
  // The low bits alone include stone and other static surfaces. Require a visible
  // fragment in the wind pass too. Its depth test leaves the gaps between leaves open.
  const bool leaf = (g_Stencil[p] & 3u) == 3u && g_Coverage[p] > 0.5;
  // Negative favours stability. Fade out in motion to avoid dragging old edges.
  const float speed = length(g_Motion[p] * float(g_Size.y));
  g_Hint[p] = leaf && speed < 1.35 ? -g_Strength * (1.0 - smoothstep(0.15, 1.35, speed)) : 0;
}
