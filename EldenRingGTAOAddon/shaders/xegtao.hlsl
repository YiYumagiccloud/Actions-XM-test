// ============================================================================
// Single-pass XeGTAO core for Elden Ring's ScreenSpaceAO2 / ScreenSpaceAO2_WithNormal
// ============================================================================
// Build (both variants, then rebuild the embedded twin table):
//   dxc -T ps_6_0 -E main              -Fo x_base.dxbc shaders/xegtao.hlsl
//   dxc -T ps_6_0 -E main -DHAS_NORMAL  -Fo x_wn.dxbc   shaders/xegtao.hlsl
//   python3 tools/build_xegtao_table.py        # -> assets/er_xegtao_twins.bin
//   cargo build --release                      # DLL embeds the table via include_bytes!
// Or just: tools/build_xegtao.sh
//
// Resource layout mirrors the game's original shaders:
//   t0 depth                    s4 depth sampler
//   t1 normal (WithNormal only) s2 normal sampler
//   b0 cbSSAOParam  P0[3]   (P0[0].z = far plane Z, used for depth re-packing)
//   b2 cbSSAOParam2 P2[19]  (P2[0..3] view/proj, P2[5..7] normal matrix,
//                            P2[9].xy strength/floor, P2[17] sky threshold + fade)
//   b4 cbPostProcessCommon PP[4] (PP[0].xy = render resolution scale for UV sampling)
// Output: r = AO (1 = unoccluded), g/b/a = 2-digit 255-base packed linear depth.
//
// All tunables are baked constants below. There is NO runtime patching of the
// game's constant buffers (see README.md: hooking the CB failed and a Map/Unmap
// scan made the game unlaunchable; do not reintroduce it).
// ============================================================================


cbuffer CBSAO : register(b0) { float4 P0[3]; };
cbuffer CBSAO2 : register(b2) { float4 P2[19]; };
cbuffer CBPost : register(b4) { float4 PP[4]; };

Texture2D<float> DepthTex : register(t0);
#ifdef HAS_NORMAL
Texture2D<float4> NormalTex : register(t1);
SamplerState SampNormal : register(s2);
#endif
SamplerState SampDepth : register(s4);

// ---- Baked tunables: edit here, then follow the build steps at the top ----
// DEF_STRENGTH : AO strength. 1.0 = engine default, 0.7 = current (softer).
//                Lower (0.5) = lighter / less muddy, higher (0.9) = stronger.
// DEF_RADIUS   : sampling radius in metres. Current 0.28 (was 0.55 in the first
//                port; 0.28 removed the dark halo under characters' feet).
//                Keep well below 0.5 or contact shadows get heavy again.
// DEF_FALLOFF  : fraction of the radius over which occlusion fades out (0.5).
// DEF_POWER    : output contrast, vis = vis^DEF_POWER (2.0). Raise for darker
//                creases, lower toward 1.0 for flatter/softer AO.
#define DEF_STRENGTH 0.70
#define DEF_RADIUS 0.28
#define DEF_FALLOFF 0.50
#define DEF_POWER 2.0

// Sampling budget. More slices = less directional banding but slower; the
// 4x4 blue-noise offset keeps the remaining error stable under DLSS/TSR.
#define SLICE_COUNT 8
#define STEP_COUNT 5

static const float PI = 3.14159265358979;
static const float HALF_PI = 1.57079632679490;

float FastSqrt(float x) { return asfloat(0x1fbd1df5 + (asint(x) >> 1)); }
float FastACos(float inX) {
    float x = abs(inX);
    float res = (-0.156583 * x + HALF_PI) * FastSqrt(max(1.0 - x, 0.0));
    return (inX >= 0.0) ? res : PI - res;
}

uint HashU(uint x) {
    x ^= x >> 16;
    x *= 0x7feb352du;
    x ^= x >> 15;
    x *= 0x846ca68bu;
    x ^= x >> 16;
    return x;
}

float SampleD(float2 uv) {
    return DepthTex.SampleLevel(SampDepth, uv * PP[0].xy, 0);
}

float3 ViewPos(float2 uv, float d) {
    float2 ndc = float2(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0);
    float4 h = float4(dot(P2[0], float4(ndc, d, 1.0)),
                      dot(P2[1], float4(ndc, d, 1.0)),
                      dot(P2[2], float4(ndc, d, 1.0)),
                      dot(P2[3], float4(ndc, d, 1.0)));
    float w = (h.w >= 0.0) ? max(h.w, 1e-6) : min(h.w, -1e-6);
    return h.xyz / w;
}

float4 main(float4 sp : SV_Position, float2 uvIn : TEXCOORD0) : SV_Target {
    float d0 = SampleD(uvIn);
    float3 P = ViewPos(uvIn, d0);

    float pLen = length(P);
    float3 viewVec = (pLen > 1e-5) ? (-P / pLen) : float3(0.0, 0.0, 1.0);
    bool isSky = !(d0 > P2[17].x);
    float vis = 1.0;

    [branch]
    if (!isSky && pLen > 1e-4) {
        float2 texel = max(abs(float2(ddx(uvIn).x, ddy(uvIn).y)), float2(1e-6, 1e-6));

        // Per-pixel geometric normal from the depth buffer, using one-sided
        // differences that stay on the same surface. The horizon fan must match
        // the depth samples exactly; relying on the game's normal target (t1)
        // or on 2x2 ddx/ddy made grazing slopes unstable (dark patches).
        float dL = SampleD(uvIn - float2(texel.x, 0.0));
        float dR = SampleD(uvIn + float2(texel.x, 0.0));
        float dT = SampleD(uvIn - float2(0.0, texel.y));
        float dB = SampleD(uvIn + float2(0.0, texel.y));
        float3 pL = ViewPos(uvIn - float2(texel.x, 0.0), dL);
        float3 pR = ViewPos(uvIn + float2(texel.x, 0.0), dR);
        float3 pT = ViewPos(uvIn - float2(0.0, texel.y), dT);
        float3 pB = ViewPos(uvIn + float2(0.0, texel.y), dB);
        float3 dxv = (abs(dR - d0) <= abs(dL - d0)) ? (pR - P) : (P - pL);
        float3 dyv = (abs(dB - d0) <= abs(dT - d0)) ? (pB - P) : (P - pT);
        float3 N = normalize(cross(dxv, dyv) + float3(0.0, 0.0, 1e-8));
        if (dot(N, viewVec) < 0.0) N = -N;

#ifdef HAS_NORMAL
        // Blend in the game's normal lightly (only when it agrees with geometry).
        // It carries finer detail but is not trusted to define the horizon fan.
        float3 nraw = NormalTex.SampleLevel(SampNormal, uvIn * PP[0].xy, 0).rgb * 2.0 - 1.0;
        float3 nTex = float3(dot(nraw, P2[5].xyz), dot(nraw, P2[6].xyz), dot(nraw, P2[7].xyz));
        float nl = dot(nTex, nTex);
        nTex *= (nl > 1e-8) ? rsqrt(nl) : 0.0;
        if (dot(nTex, N) < 0.0) nTex = -nTex;
        N = normalize(N + 0.2 * nTex);
#endif

        float strength = DEF_STRENGTH;
        float radius = DEF_RADIUS;
        float falloffF = DEF_FALLOFF;
        float finalPower = DEF_POWER;

        float eps = 0.01;
        float3 A = (ViewPos(uvIn + float2(eps, 0.0), d0) - P) / eps;
        float3 B = (ViewPos(uvIn + float2(0.0, eps), d0) - P) / eps;

        // 4x4 blue-noise tile instead of a per-pixel white hash: white noise is
        // lower in mean error but its single-pixel grain turns into dark smeary
        // blotches after DLSS/TSR upscaling and temporal accumulation, worst on
        // grazing slopes where every slice is near the horizon limit.
        uint2 pix = uint2(sp.xy);
        const float BN4[16] = {
            12.0, 5.0, 6.0, 13.0,
            4.0, 0.0, 1.0, 7.0,
            11.0, 3.0, 2.0, 8.0,
            15.0, 10.0, 9.0, 14.0
        };
        uint bidx = (pix.x & 3u) + ((pix.y & 3u) << 2);
        float noiseSlice = (BN4[bidx] + 0.5) * (1.0 / 16.0);
        uint hSample = HashU((pix.x * 73856093u) ^ (pix.y * 19349663u) ^ 0x9e3779b9u);
        float noiseSample = (hSample & 0xffffffu) * (1.0 / 16777216.0);

        float effectRadius = radius;
        float falloffRange = effectRadius * falloffF;
        float falloffFrom = effectRadius * (1.0 - falloffF);
        float falloffMul = -1.0 / max(falloffRange, 1e-5);
        float falloffAdd = falloffFrom / max(falloffRange, 1e-5) + 1.0;

        float visSum = 0.0;
        [unroll]
        for (int si = 0; si < SLICE_COUNT; ++si) {
            float sliceK = (si + noiseSlice) / SLICE_COUNT;
            float phi = sliceK * PI;
            float2 dirUV = float2(cos(phi), sin(phi));
            float3 dW = dirUV.x * A + dirUV.y * B;
            float worldPerUV = length(dW);
            float3 dirVec = dW / max(worldPerUV, 1e-6);
            float radiusUV = effectRadius / max(worldPerUV, 1e-6);
            float radiusPix = radiusUV / max(0.5 * (texel.x + texel.y), 1e-6);
            float minS = 1.3 / max(radiusPix, 1.3);

            float3 orthoDir = dirVec - dot(dirVec, viewVec) * viewVec;
            float olen = length(orthoDir);
            orthoDir = (olen > 1e-5) ? (orthoDir / olen) : dirVec;
            float3 axisVec = normalize(cross(orthoDir, viewVec) + float3(0.0, 0.0, 1e-8));
            float3 projN = N - axisVec * dot(N, axisVec);
            float projNLen = length(projN);
            float signNorm = (dot(orthoDir, projN) >= 0.0) ? 1.0 : -1.0;
            float cosNorm = saturate(dot(projN, viewVec) / max(projNLen, 1e-5));
            float n = signNorm * FastACos(cosNorm);
            float low0 = cos(n + HALF_PI);
            float low1 = cos(n - HALF_PI);
            float hc0 = low0;
            float hc1 = low1;

            [unroll]
            for (int st = 0; st < STEP_COUNT; ++st) {
                float baseNoise = (si + st * STEP_COUNT) * 0.6180339887498948482;
                float stepNoise = frac(noiseSample + baseNoise);
                float s = (st + stepNoise) / STEP_COUNT;
                s = pow(s, 2.0) + minS;
                float2 off = dirUV * (s * radiusUV);
                off = round(off / texel) * texel;

                {
                    float2 uvS = uvIn + off;
                    float dS = SampleD(uvS);
                    float3 samplePos = ViewPos(uvS, dS);
                    float3 delta = samplePos - P;
                    float dist = length(delta);
                    float w = saturate(dist * falloffMul + falloffAdd);
                    // Foreground suppression (same idea as the vanilla ScreenSpaceAO2 fade):
                    // samples noticeably closer to the camera than the centre pixel belong to
                    // objects in front of this surface, so they must not paint a halo on it.
                    w *= saturate(10.0 * (samplePos.z / max(P.z, 1e-4)) - 8.0);
                    float3 v = delta / max(dist, 1e-5);
                    // Coplanar-sample guard: a sample lying in the local tangent plane
                    // (|dot(v,N)| ~ 0) is the surface continuing itself, not an occluder.
                    // On grazing slopes these dominate and used to darken whole patches.
                    w *= saturate(14.0 * (abs(dot(v, N)) - 0.015));
                    float shc = dot(v, viewVec);
                    hc0 = max(hc0, lerp(low0, shc, w));
                }
                {
                    float2 uvS = uvIn - off;
                    float dS = SampleD(uvS);
                    float3 samplePos = ViewPos(uvS, dS);
                    float3 delta = samplePos - P;
                    float dist = length(delta);
                    float w = saturate(dist * falloffMul + falloffAdd);
                    w *= saturate(10.0 * (samplePos.z / max(P.z, 1e-4)) - 8.0);
                    float3 v = delta / max(dist, 1e-5);
                    w *= saturate(14.0 * (abs(dot(v, N)) - 0.015));
                    float shc = dot(v, viewVec);
                    hc1 = max(hc1, lerp(low1, shc, w));
                }
            }

            projNLen = lerp(projNLen, 1.0, 0.05);
            float H0 = -FastACos(hc1);
            float H1 = FastACos(hc0);
            float iarc0 = (cosNorm + 2.0 * H0 * sin(n) - cos(2.0 * H0 - n)) * 0.25;
            float iarc1 = (cosNorm + 2.0 * H1 * sin(n) - cos(2.0 * H1 - n)) * 0.25;
            float localVis = projNLen * (iarc0 + iarc1);
            // Normalize by the empty-scene baseline of this slice (projNLen * (cos n + n sin n)).
            // Without it, grazing surfaces (normal nearly perpendicular to view) get a small
            // projNLen and/or large n, which systematically darkens flat planes and turns the
            // random slice orientation into visible grain.
            float baseVis = projNLen * max(cosNorm + n * sin(n), 0.0);
            localVis = min(localVis / max(baseVis, 0.15), 1.5);
            visSum += localVis;
        }
        vis = visSum / SLICE_COUNT;
        // XeGTAO's small-screenspace-radius fade: AO much narrower than a few pixels
        // is mostly sampling noise, so fade it toward unoccluded.
        float pixWorld = length(A) * texel.x;
        float radiusPixC = effectRadius / max(pixWorld, 1e-5);
        vis += saturate((10.0 - radiusPixC) * 0.01) * 0.5;
        vis = pow(max(vis, 0.0), finalPower);
        vis = saturate(max(vis, 0.03));
    }

    float ao;
    if (isSky) {
        ao = P2[9].x + P2[9].y;
    } else {
        float fade = saturate(P2[17].y * P.z + P2[17].z);
        float combined = vis + (1.0 - vis) * fade;
        ao = combined * P2[9].x + P2[9].y;
        // Strength: 1.0 = engine default, lower = lighter AO, >1 = stronger.
        ao = lerp(1.0, ao, DEF_STRENGTH);
    }
    ao = saturate(ao);

    float farZ = P0[0].z;
    float enc = (abs(farZ) > 1e-6) ? saturate(P.z / farZ) : 0.0;
    float f1 = frac(enc * 65025.0);
    float f2 = frac(enc * 255.0);
    float3 depthEnc = float3(f1, f2 - f1 * (1.0 / 255.0), enc - f2 * (1.0 / 255.0));
    return float4(ao, depthEnc);
}
