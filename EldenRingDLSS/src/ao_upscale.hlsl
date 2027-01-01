// The ambient occlusion at the render size while Ray Reconstruction runs, drawn in place of the game's
// ScreenSpaceAO2_BilateralUpScale. That pass averages the 4 nearest half-size AO samples, weighted by depth similarity and
// distance. Inputs as it binds them: the full-size depth and the half-size AO (x = AO, yzw = linear depth packed as the game
// reads it).
//
// PSFull runs with our ray generation shader, which traces the AO at the render size (rt_raygen.hlsl) into the 4th channel of
// the shadow output; t2 is a copy of that. The ray traced AO only covers the surroundings of the camera. Past them the game
// uses its screen-space AO: its half-size pass (ScreenSpaceAO2_WithNormal) changes from one to the other between g_blend.x and
// g_blend.x + g_blend.y meters from the camera. This does the same at the render size, with the game's upscale of the
// half-size AO, which then holds the screen-space AO alone from g_blend.x on (SplitAo in addon.cpp).
//
// PSMain is for raw half-size AO (remote "rrraw all" without our ray generation shader). With raw noise the average turns every
// half-size sample into a 2x2 block, which RR cannot tell from detail. This computes the same weights but picks one sample per
// pixel and frame at random, with probability weight / total: the same expected value, with noise that is independent per
// pixel and per frame.
// SPDX-License-Identifier: MIT

Texture2D<float> g_depth : register(t0);
Texture2D<float4> g_src : register(t1);
Texture2D<float4> g_full : register(t2);
SamplerState g_point : register(s0);

cbuffer Constants : register(b0) {
  float4 g_depth_param;   // cbSSAOParam g_vDepthComputeParam
  float4 g_screen;        // cbSSAOParam2 g_vScreenSize: half size, 1 / half size
  float2 g_percentage;    // cbPostProcessCommon g_dynamicScreenPercentage
  float2 g_inv_viewport;  // 1 / the pass's viewport size
  uint g_frame;
  float2 g_blend;         // cbSSAOParam2 g_vExternalBlendParam: where the screen-space AO starts, over how many meters (0: nowhere)
  uint g_pad;
  float4 g_inv_proj[4];   // cbSSAOParam2 g_mInvProj, one register per view component
};

float4 VSMain(uint id : SV_VertexID) : SV_Position {
  const float2 uv = float2((id << 1) & 2, id & 2);
  return float4(uv * float2(2.0f, -2.0f) + float2(-1.0f, 1.0f), 0.0f, 1.0f);
}

// PCG hash (Jarzynski and Olano, 2020).
uint Hash(uint v) {
  const uint state = v * 747796405u + 2891336453u;
  const uint word = ((state >> ((state >> 28u) + 4u)) ^ state) * 277803737u;
  return (word >> 22u) ^ word;
}

float Depth(float2 uv) { return g_depth.SampleLevel(g_point, uv * g_percentage, 0.0f); }

// The 4 nearest half-size samples and the game's weights for them (their sum is not 1).
struct Taps {
  float4 ao, weight;
};

Taps LoadTaps(float2 uv, float depth) {
  const float2 h = g_screen.zw * 0.5f;
  const float2 lo = (uv - h) * g_percentage, hi = (uv + h) * g_percentage;
  const float4 a = g_src.SampleLevel(g_point, float2(lo.x, lo.y), 0.0f);
  const float4 b = g_src.SampleLevel(g_point, float2(hi.x, lo.y), 0.0f);
  const float4 c = g_src.SampleLevel(g_point, float2(lo.x, hi.y), 0.0f);
  const float4 d = g_src.SampleLevel(g_point, float2(hi.x, hi.y), 0.0f);
  const float2 f = frac(g_screen.xy * uv);
  const float2 near2 = f * f, far2 = (1.0f - f) * (1.0f - f);
  const float4 distance2 = float4(far2.x + far2.y, near2.x + far2.y, far2.x + near2.y, near2.x + near2.y);
  const float3 unpack = float3(1.53787e-05f, 0.00392157f, 1.0f);
  const float4 depths = float4(dot(a.yzw, unpack), dot(b.yzw, unpack), dot(c.yzw, unpack), dot(d.yzw, unpack));
  const float inv_center = (g_depth_param.x - depth) / -g_depth_param.y;
  Taps taps;
  taps.ao = float4(a.x, b.x, c.x, d.x);
  taps.weight = rsqrt(max(distance2, 1e-6f)) / (abs(depths * inv_center - 1.0f) + 0.01f);
  return taps;
}

float PSFull(float4 position : SV_Position) : SV_Target {
  const float traced = g_full.Load(int3(position.xy, 0)).w;
  if (g_blend.y <= 0.0f) return traced;
  const float2 uv = position.xy * g_inv_viewport;  // the game's TEXCOORD
  const float depth = Depth(uv);
  const float4 clip = float4(uv.x * 2.0f - 1.0f, 1.0f - uv.y * 2.0f, depth, 1.0f);
  const float3 view = float3(dot(g_inv_proj[0], clip), dot(g_inv_proj[1], clip), dot(g_inv_proj[2], clip)) /
                      dot(g_inv_proj[3], clip);
  const float screen_space = saturate((length(view) - g_blend.x) / g_blend.y);
  [branch] if (screen_space <= 0.0f) return traced;
  const Taps taps = LoadTaps(uv, depth);
  return lerp(traced, dot(taps.ao, taps.weight) / dot(taps.weight, 1.0f), screen_space);
}

float PSMain(float4 position : SV_Position) : SV_Target {
  const float2 uv = position.xy * g_inv_viewport;
  const Taps taps = LoadTaps(uv, Depth(uv));
  const float3 upto = float3(taps.weight.x, taps.weight.x + taps.weight.y, dot(taps.weight.xyz, 1.0f));
  const uint2 p = uint2(position.xy);
  const float r = (Hash(p.x ^ Hash(p.y ^ Hash(g_frame))) & 0xFFFFFF) / 16777216.0f * (upto.z + taps.weight.w);
  return r < upto.x ? taps.ao.x : r < upto.y ? taps.ao.y : r < upto.z ? taps.ao.z : taps.ao.w;
}
