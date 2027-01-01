// Shaders with known registers for the test of src/shader_registers.hpp, compiled for shader models 5.0, 5.1 and 6.0
// (CMakeLists.txt). Main reads b0, b3 and b12, t1, t4 (raw), t9 (structured) and t40 to t42; b5 and t6 are declared here
// but unused, so the compiler drops them. None reads nothing.

cbuffer First : register(b0) { float4 g_first[13]; };
cbuffer Fourth : register(b3) { float4 g_fourth; };
cbuffer Unused : register(b5) { float4 g_unused; };
cbuffer Thirteenth : register(b12) { float4 g_thirteenth[40]; };
Texture2D<float4> g_texture : register(t1);
ByteAddressBuffer g_raw : register(t4);
Texture2D<float4> g_unused_texture : register(t6);
StructuredBuffer<float4> g_structured : register(t9);
#ifdef SPACES  // shader model 5.1 and later: another register space (not counted), and a range of registers
cbuffer Elsewhere : register(b7, space1) { float4 g_elsewhere; };
Texture2D<float4> g_elsewhere_texture : register(t3, space1);
Texture2D<float4> g_range[3] : register(t40);
#define MORE(p, i) (g_elsewhere + g_elsewhere_texture.Load(p) + g_range[i % 3].Load(p))
#else
Texture2D<float4> g_range0 : register(t40);
Texture2D<float4> g_range1 : register(t41);
Texture2D<float4> g_range2 : register(t42);
#define MORE(p, i) (g_range0.Load(p) + g_range1.Load(p) + g_range2.Load(p))
#endif

float4 Main(float4 pos : SV_Position) : SV_Target {
  // A table of constants, so the token stream has a block of custom data to step over.
  static const float4 kTable[4] = {float4(1, 2, 3, 4), float4(5, 6, 7, 8), float4(9, 1, 2, 3), float4(4, 5, 6, 7)};
  const uint i = (uint)pos.x & 3;
  const int3 p = int3(pos.xy, 0);
  return g_first[i + 8] * kTable[i] + g_fourth + g_thirteenth[i + 30] + g_texture.Load(p) + asfloat(g_raw.Load4(16 * i)) +
         g_structured[i] + MORE(p, i);
}

float4 None(float4 pos : SV_Position) : SV_Target { return pos; }
