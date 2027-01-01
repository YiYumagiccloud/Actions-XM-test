// Small pictures of what the game's lighting passes read, for problem reports (report_light.hpp). Each pixel is the mean of 64
// samples of its part of the scene, in the bytes of report_picture.hlsl: a tenth of a stop per step from 2^-14 up.
// SPDX-License-Identifier: MIT

Texture2D<float4> g_Source : register(t0);

cbuffer Params : register(b0) {
  float4 g_Weights;
  float2 g_Size;    // the part of the source the scene covers
  float2 g_Corner;  // of the picture in the target
};

float4 VSMain(uint id : SV_VertexID) : SV_Position {
  const float2 uv = float2((id << 1) & 2, id & 2);
  return float4(uv * float2(2, -2) + float2(-1, 1), 0, 1);
}

float PSMain(float4 position : SV_Position) : SV_Target {
  const float2 pixel = floor(position.xy) - g_Corner;
  float sum = 0;
  for (uint y = 0; y < 8; ++y)
    for (uint x = 0; x < 8; ++x) {
      const float2 p = (pixel + (float2(x, y) + 0.5) / 8.0) * g_Size / float2(32, 18);
      // max() also turns a NaN into 0.
      sum += min(max(dot(g_Source.Load(int3(p, 0)), g_Weights), 0.0), 65504.0);
    }
  return saturate((log2(sum / 64.0 + 1e-6) + 14.0) / 25.5);
}
