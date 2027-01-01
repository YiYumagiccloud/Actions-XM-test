// A 64x36 brightness picture of the finished scene for problem reports (report_picture.hpp). Each tile is the mean of 64
// samples, stored as one byte: a tenth of a stop per step from 2^-14 up.
// SPDX-License-Identifier: MIT

Texture2D<float4> g_Scene : register(t0);
RWByteAddressBuffer g_Tiles : register(u0);

cbuffer Params : register(b0) {
  uint2 g_Size;
};

uint Tile(uint2 tile) {
  float sum = 0;
  for (uint y = 0; y < 8; ++y)
    for (uint x = 0; x < 8; ++x) {
      const uint2 p = uint2((float2(tile) + (float2(x, y) + 0.5) / 8.0) * float2(g_Size) / float2(64, 36));
      // max() also turns a NaN into 0.
      sum += min(max(dot(g_Scene.Load(int3(min(p, g_Size - 1), 0)).rgb, float3(0.2126, 0.7152, 0.0722)), 0.0), 65504.0);
    }
  return uint(clamp((log2(sum / 64.0 + 1e-6) + 14.0) * 10.0, 0.0, 255.0));
}

[numthreads(8, 4, 1)]
void main(uint3 id : SV_DispatchThreadID) {
  uint packed = 0;
  for (uint i = 0; i < 4; ++i) packed |= Tile(uint2(id.x * 4 + i, id.y)) << (8 * i);
  g_Tiles.Store((id.y * 16 + id.x) * 4, packed);
}
