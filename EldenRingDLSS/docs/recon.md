# Stage 1 recon: ELDEN RING's TAA inputs

Capture: game App Ver. 1.17.1 (`eldenring.exe` 2.7.1.0), 3840x2160, exclusive fullscreen, Antialiasing HIGH,
motion blur off, ray tracing off. One RenderDoc 1.46 frame (`er117_openworld_f17976.rdc`, mine tunnel, player
running). Analysis scripts live in `tools/` (`rdc_survey.py`, `rdc_inspect.py`, `rdc_events.py`,
`rdc_bufdump.py`, `survey_query.py`, `jitter_check.py`, `viz_capture.py`).

**Verdict: go.** Everything DLSS needs exists in the frame and the game's shaders keep their resource names.

## Pass order around TAA (draws are full-screen triangles)

| Event | Shader (debug name) | Reads | Writes |
| --- | --- | --- | --- |
| 56953 | `MotionBlurWriteCMBVelocityPS` | `g_DepthTex` (depth copy) | camera motion into `MoveTex` (R16G16_FLOAT) |
| 56975-57340 | per-object velocity draws (skinned/moving meshes) | | object motion into the same `MoveTex`, depth-tested against the main depth |
| 57539 | motion/stencil prep | `g_DepthTex`, `g_MoveTex`, `g_StencilTexForCopy` (main depth) | stencil copy (R8_UINT) + `g_MoveTex` for TAA (R16G16_FLOAT) |
| 57551 | `TempAAPS` (`PostProcess\TempAA[StencilMask]`) | `SourceTex`, `PrevFrameTex`, `g_MoveTex`, `g_PrevMoveTex`, `g_StencilTex`, `g_PrevStencilTex` | TAA result (R11G11B10_FLOAT) |
| 57569 | `SharpenFilterPS` | TAA result | sharpened image back into the scene color (`SourceTex` resource) |

Replacing TAA = at the `TempAAPS` draw, skip the draw and write DLSS output into its render target. The rest of
the frame (sharpen, post-processing, UI) continues unchanged.

## DLSS inputs

- **Color**: `SourceTex`, R11G11B10_FLOAT, linear HDR radiance, not pre-exposed
  (`cbSceneParam.SC_PreExposure` = 1, `SC_SceneExposure` = 12.56 in this frame). Use HDR + auto-exposure, or
  feed `SC_SceneExposure` as the exposure value.
- **Depth**: main depth (D32_FLOAT_S8X24 typeless), reverse-Z (`FC_MatrixProj`: z = -5.0e-6 + 0.0500673 / w,
  near about 0.05). Set the depth-inverted flag. A second depth copy (`g_DepthTex`) matches on 98.3% of pixels.
- **Motion vectors**: `g_MoveTex`, R16G16_FLOAT at full resolution. Encoding (from `TempAAPS` and the camera
  pass): `stored = (cur_uv - prev_uv) * (16/9, 1)`, i.e. both axes in units of screen height; TAA decodes
  `prev_uv = uv - stored * g_vOrignalVelocityEncode.xy` with `.xy` = (0.5625, 1). In pixels:
  `prev - cur = -(stored.x * 0.5625 * W, stored.y * H)`, so the DLSS MV scale is (-2160, -2160) at 4K.
  Typical values this frame: median 21 px, p99 62 px.
- **Jitter**: Halton(2,3) sub-pixel offsets in the projection matrix. `cbSceneParam.FC_MatrixProj` (byte 256)
  is stored column-major; NDC jitter x at byte **264**, y at byte **280** (-0.000130208, -0.000154321 here =
  (-0.25, +0.1667) px with x right / y down). The render view-projection is jittered.
- **Motion vectors exclude jitter**: the previous-frame view-projection is built with the current frame's
  jitter, so the camera reprojection matrix (`g_mCurToPrevScreen`) cancels it (fit error 1.5e-5, the print
  precision). A still camera on a still scene gives zero motion. Do not set the "MV jittered" flag.

## Resource states at the TAA draw

All shader inputs use `D3D12_RESOURCE_STATE_ALL_SHADER_RESOURCE` (PS + non-PS), which compute can read. The TAA
render target is in `RENDER_TARGET`. The main depth stays readable until the barrier right after the
sharpen-pass setup, which moves it back to `DEPTH_WRITE`. SRVs and CBVs are bound with
`SetGraphicsRootDescriptorTable`.

## Dynamic resolution (stage 3)

The engine carries dynamic-resolution parameters everywhere: `cbPostProcessCommon.g_dynamicScreenPercentage*`,
`CB_AA.g_vScreenPercentage*` and `cbSceneParam.SC_DynamicResolution_ScreenPercentage` (byte 1376),
`SC_ScreenResolutionScale` (byte 1420), all 1.0 on PC. TAA already handles a history at a different screen
percentage, so forcing a lower percentage and letting DLSS upscale looks feasible.

## Other constants worth knowing

- `CB_AA` (TAA): `g_SharpenIntensity` 0.25 (used by the sharpen pass), `g_PrevRelativeExposure` 1,
  feedback weights.
- `cbSceneParam` (2048 bytes, register b8 in the object-velocity VS): `FC_ScreenSize` @16,
  `FC_MatrixProj` @256, `VC_MatrixViewProj` @384, `VC_PrevMatrixViewProj` @464, `FC_VelocityEncodeParam`
  @1120, `SC_SceneExposure` @1152, `SC_PreExposure` @1160, `SC_BackBufferSize` @1360.

## Stage 2 result (2026-10-08)

The prototype add-on (ReShade 6.8.0 loaded as `ReShade64.asi` through the `eldenring-dlss-dev` me3 profile, next
to UnlockTheFps) detected the TAA inputs in game and ran DLSS 310.9.1 DLAA at 3840x2160 with no evaluation
failures. Toggling with F9 showed less noise than the game's TAA. Jitter from `FC_MatrixProj` with the
"projection offset in pixels, y down" convention and motion scale (-H, -H) gave a stable image (no smearing
reported).

## Polish result (2026-10-08)

With the game in HDR, DLAA with the game's sharpening pass skipped looked clearly best (grass blades much
cleaner; the sharpening filter's artifacts stand out in HDR). In SDR the unsharpened DLAA reads as softer.
Feeding DLSS the tonemapper exposure instead of auto-exposure made a small difference (some highlights
popped more). Defaults: game sharpening off, game exposure on.

## Sharpness A/B (2026-10-09)

The game's samplers have no mip bias, so DLAA sampled textures as blurry as the engine's own TAA expects. A -1.0
bias (NVIDIA's value for DLAA) on the anisotropic and wrapping samplers was a "noticeable improvement" in game.

The user still found grass "noisy with TAA + sharpening, a little blurry with DLAA + no sharpening". Shots taken
through the add-on's remote control (`tools/ab_capture.ps1`, `tools/shots.py`, SDR, standing still in a Limgrave
field) with RMS detail per feature size:

| region (640x360 crop) | variant | 1 px | 2 px | 4 px | 8 px |
| --- | --- | --- | --- | --- | --- |
| midground grass | TAA + sharpen 0.25 | 20.9 | 19.5 | 16.5 | 12.5 |
| | DLAA | 10.1 | 13.4 | 14.0 | 12.0 |
| | DLAA + sharpen 0.10 | 12.2 | 14.8 | 14.8 | 12.0 |
| | DLAA + sharpen 0.25 | 14.7 | 16.5 | 15.5 | 12.3 |
| distant trees | TAA + sharpen 0.25 | 14.4 | 12.2 | 10.2 | 9.6 |
| | DLAA | 6.3 | 7.9 | 8.7 | 9.0 |
| | DLAA + sharpen 0.25 | 9.7 | 10.0 | 9.5 | 9.1 |
| stone ruin | TAA + sharpen 0.25 | 18.0 | 17.0 | 15.1 | 14.4 |
| | DLAA | 12.1 | 13.6 | 13.9 | 14.0 |
| | DLAA + sharpen 0.25 | 18.3 | 16.7 | 14.9 | 14.2 |

- Brightness and everything at 8 px and up match, so DLSS doesn't change the image's tone or shapes.
- On stone, DLAA plus the game's sharpening at its own strength (0.25) equals TAA, so the sharpen pass is the only
  difference there.
- On vegetation, TAA keeps 1.5-2x more 1-2 px detail even against sharpened DLAA, and its pixel noise (Laplacian
  energy) is 4-9x DLAA's. Most of that is the shimmer the user calls noise; it also reads as the grass's crunchy
  texture.
- Preset J measured the same as K.
- Untested so far: presets L/M (NVIDIA: sharper and less ghosting than K, but they cost more and always use
  auto-exposure). Another open question is whether wind-animated vegetation writes motion vectors. NVIDIA's guide
  names animated foliage as the most common place where motion vectors go missing.
- In game the user found preset M about 30 FPS slower (~70 FPS in the field) with more flicker in trees, and chose
  preset K without sharpening.

## Chromatic aberration (2026-10-09)

The tonemapping constants (`cbToneMap`, 512 bytes) include `g_vChromaticAberrationRG` (byte 224),
`g_vChromaticAberrationB` (byte 240) and `g_vChromaticAberrationShapeParam` (byte 320). The dungeon capture had
RG (0, 0, -0.00075, -0.00015), B (-0.0015, -0.0003) and shape (1.778, 1, 2, -1.5). Its
`ToneMap_TabledToneMapLUTPS` variant samples the scene once, so the offsets are used elsewhere, probably in
`ToneMap_PostOETFPS` (the pass after it, which also binds `cbToneMap`).

`tools/ca_measure.py` on the Limgrave shots shows the effect in game: red and blue shift horizontally in opposite
directions against green, about 0.8-0.95 px at the left and right edges, 0.2-0.5 px a quarter of the way in, and 0
at the center. There is no vertical shift. TAA and DLAA measure the same, because it runs after anti-aliasing. In
brightness terms it is a slight sideways smear at the screen sides.

The add-on's `ChromaticAberration=0` (overlay checkbox) zeroes both offset vectors in every `ToneMap_*` pass. It finds
the buffer by `g_vScreenSize` (byte 336: width, height, 1/width, 1/height).

In-game test (`ab_capture.ps1 -Round ca`, Limgrave, SDR): the add-on found `cbToneMap` at b1 with open-world offsets
RG (0, 0, -0.0002, 0) and B (-0.0004, 0), i.e. green and blue shifted horizontally only. With the offsets zeroed,
`ca_measure.py` reads 0.00 px in every column. Sharpness (mean gradient) rose 29% on the stone ruin at the right
edge and 13% on leaves at the left edge. The center was unchanged apart from grass moving in the wind.

## Stage 3 findings so far (2026-10-08)

- Strings in `eldenring.exe` show the engine's dynamic-resolution plumbing: the system property
  `Performance.IsEnableDynamicResolution` (next to `Performance.IsEnableLoadBalancer_GX`, in the
  `CSSystemProperties` block), the `CSGxLoadBalancerHelper` singleton, and a `ToneMapDynamicResolutionVS` shader.
- `LoadBalancerParam` (80-byte `LOAD_BALANCER_PARAM_ST` rows, layout from libER/Paramdex) holds the console
  dynamic-resolution settings: `dynamicResolution` (byte 42, load level at which it starts) and
  `dynamicResolutionPercentageMin/Max` (bytes 48/49). The game has 16 rows (e.g. 70-100% at 30 FPS, 70-100% at
  60 FPS, 40-75%). `tools/param_patch.py` finds the table in the running game by its type name and patches it.
- Test 1 (RenderDoc capture `er117_drs67_f12837`): property on, all rows patched to level 0 and 67-67% while in
  game. Every screen percentage at the TAA stayed 1.0; viewport 3840x2160.
- Test 2 (dev profile, add-on logging): properties `IsEnableDynamicResolution` and `IsEnableLoadBalancer_GX` on,
  params patched at the title screen before loading. Scene still at 100% and a 3840x2160 viewport. The PC build
  does not drive dynamic resolution from these.
- The CPU side: the function around `0x141A34560` fills the CPU copy of `cbSceneParam` from a per-view structure
  (array of 0x120-byte entries at `[r12]`). `SC_DynamicResolution_ScreenPercentage` comes from view+0xF4..0x100
  and the secondary percentage from view+0x104 onward; view+0xA0/0xA4 feed `FC_ProjectionType`/`FC_SsrMipScale`.
  `0x141B68C81` then copies the struct field by field into the mapped constant buffer.
- Next: find who writes view+0xF4 (and whether scene viewports follow it), then force it from the add-on.
- Note: under RenderDoc the game reports HDR as unsupported and saves HDR off; turn it back on after captures.
- One level further: the per-frame view setup around `0x140A3AD20` fills view+0xD4..0xF0 from a render context
  (`r13`, fields +0x964/+0x980/+0x994..0x9A8) and copies view+0xF4 = context+0x9AC (16 bytes, primary
  percentages) and view+0x104 = context+0x9BC (secondary). It also fills view+0x114.. from calls to
  `0x14025FA70`/`0x14025FA40` (render target sizes per index). No direct SIMD or float store to context+0x9AC
  exists in the code, so it is filled indirectly (bulk copy or through a pointer). Next: capture `r13` at
  runtime (hook or hardware breakpoint at `0x140A3ADBE`), write 0.67 there, and check whether the scene
  viewports follow (the add-on logs "Scene: screen percentage ..., geometry viewport ...").

## Wind-blown vegetation has no motion vectors (2026-10-09)

Test: dev remote command `mv 8 <name>` (`tools/ab_capture.ps1 -Round mv`) copies the TAA's `g_MoveTex` and
`SourceTex` of 8 consecutive frames into readback buffers and saves them to `shots/`; `tools/mv_check.py` analyzes
them. Limgrave grass field, grass and trees swaying in the wind, player idle, camera at rest, DLAA preset K.

- Only the player character carries motion: torso, cape and sword (idle breathing, 0.1-0.3 px). Grass, bushes and
  trees read exactly 0 in every frame (3.7% of the screen moves at all, all of it the character).
- The vegetation did move. Between two dumps 1 s apart (each averaged over its frames to cancel the jitter) the
  display brightness changed by 5.6-6.2% on grass and tree canopies against 0.7-2.1% on the static rock and
  ruin. Frame-to-frame change, which includes the jitter, is 2.6-4.6% everywhere.

| region | 1-frame change | 1-second change | pixels with motion |
| --- | --- | --- | --- |
| grass, lower left | 4.6% | 6.1% | 0.0% |
| grass, right | 4.3% | 5.6% | 0.0% |
| tree canopy | 4.3% | 6.2% | 0.0% |
| rock, center | 2.6% | 0.7% | 0.0% |
| stone ruin | 4.3% | 2.1% | 0.0% |
| character torso | 6.2% | 8.5% | 87.6% |

So the wind is a vertex-shader effect without a velocity output. DLSS reprojects swaying blades as if they
were static and blends their positions over time. That fits the user's "vegetation a little blurry" with DLAA.

How the game's TAA copes: `TempAA[StencilMask]` reads `g_StencilTex` (R8_UINT copy of the stencil). For motion
under 1.5 px its history factor is `w = a[s & 3] + (1 - a[s & 3]) * b[(s >> 2) & 3]` from
`CB_AA.g_FeedbackWeightScale[4]` (byte 160; open world: a = .x = 0.9, 0.85, 0.85, 0.8 and b = .y = 0, 0.2, 0.4,
0.8). For larger motion it rejects history when the low two stencil bits of the current and previous pixel differ.
Not known yet: which stencil class grass and trees get. If they get a class of their own, that is a vegetation mask.

### Stencil classes (2026-10-09)

The dump also saves `g_StencilTex` (R8_UINT); `tools/stencil_check.py` maps each value. Two Limgrave views (a grass
field at night, then close to a ruin wall):

| value | low bits / next bits | covers | TAA history factor `a + (1 - a) * b` |
| --- | --- | --- | --- |
| 0 | 0 / 0 | terrain, the ruin wall, wooden posts | 0.90 |
| 1 | 1 / 0 | the player character | 0.85 |
| 3 | 3 / 0 | grass, bushes, trees, natural rock humps | 0.80 |
| 4, 8 | 0 / 1, 0 / 2 | distant terrain and a far tree | 0.92, 0.94 |
| 7, 11 | 3 / 1, 3 / 2 | the same class-3 kinds of objects farther away | 0.84, 0.88 |
| 12 | 0 / 3 | sky | 0.98 |

The low two bits are an object class; the next two look like distance bands (more history further away). Class 3 is
"vegetation and natural rocks" rather than vegetation alone (the close ruin wall is class 0). It lines up with the
wind motion. In the ruin view, class 3 (58% of the screen) had 33% of its pixels change by more than 6% over one
second, with motion vectors on 0.1% of them. Class 0 (38%) changed on 1.6%. The game's TAA handles this by
giving class 3 the least history (0.80 against 0.90 for terrain).

### DLSS bias-current-color mask: no effect (2026-10-09)

The add-on can pass class 3 to DLSS as `pInBiasCurrentColorMask` (`src/vegetation_mask.hlsl` turns the stencil copy
into an R8_UNORM mask; ini `VegetationMask`, remote `vmask <strength>`, `vmaskall on` masks the whole screen).
The dumped mask was correct: 255 on every pixel in whole-screen mode, and 255 on exactly the class-3 pixels
otherwise (99% agreement with the same frame's stencil; the rest is one frame of wind). Captures at the ruin wall
(`ab_capture.ps1 -Round vmask` and `-Round vmaskpresets`) showed no effect with DLSS 310.x at DLAA. With the
whole screen masked at strength 1, the static wall changed by RMS 7.3-10.2 (x1000) for presets F, K, L and M.
Two unmasked captures differ by 6.8, so that is just capture noise. Fine noise on the wall stayed within ±5%. A
mask DLSS honored would have handed the wall the raw, aliased current frame. So this DLSS version ignores the input
for DLAA, even on the CNN preset F. Option 1 for the wind problem is out; the mask pipeline can be reused for a
vegetation-only post effect.

### Where the wind comes from (2026-10-09, capture `er117_drs67_f12837`)

`captures/inspect_veg` has the vertex shaders of one draw per vegetation material (`rdc_inspect.py`).

- Grass (`M[AMSN_V]_Grass2_Gbuf`, `_Grass2_LOD1_Gbuf`) and generic vegetation (`M[AMSN_V]_Vesitation_Gbuf`,
  `_Vesitation_Emissive_Glow_Gbuf`) share one vertex shader family. Wind time is
  `cbPerFrame.FC_GlobalTime` (b9, byte 432) plus a per-vertex phase (`TEXCOORD1.x` times a material float). Each
  instance lists up to 8 force sources (`cbInstanceData`, entry 7) in `StructuredBuffer<ForceParamStruct>
  g_forceParam` (t26, 24 KB; flags, position, direction, period, amplitude, gust pulse parameters). The vertex is
  displaced with sine waves and gust pulses, then weighted by a vertex attribute (`TEXCOORD2.z`).
- `M[AMSN][Sway]_Gbuf` and `M[WorldTree_Leaves]_Gbuf` also read `FC_GlobalTime` (no force buffer).
- All of them end the same way: `clip = (world - cbSceneParam.SC_CameraPos) * VC_MatrixViewProj` (b8). cbSceneParam
  also has `SC_PrevCameraPos` (byte 448) and `VC_PrevMatrixViewProj` (byte 464); cbPerFrame has `FC_GlobalDt`
  (byte 440).
- So the previous-frame position of any wind-animated vertex is the game's own vertex shader run with
  `FC_GlobalTime - FC_GlobalDt`, `SC_PrevCameraPos` and `VC_PrevMatrixViewProj` (ideally with last frame's
  `g_forceParam` as well). No velocity variant of these shaders is drawn.
- G-buffer vertex counts in that capture (index count x instances): Grass2 4.66 M, Vesitation 2.12 M, Grass2_LOD1
  1.07 M, WorldTree leaves 0.94 M, Sway 0.32 M. That's about 9 M per frame for the animated materials.

## Wind motion vectors: working for grass, visually negligible (2026-10-09)

`src/wind.*` (ini `WindMotion`, off by default; overlay checkbox "Wind motion vectors (experimental)"). For every
G-buffer draw of a wind-animated material (`Grass`, `Vesitation`, `SpeedTree`, `WorldTree_Leaves`, `[Sway]`), the
add-on replays the game's own vertex shader twice with stream output. The first pass uses the previous camera and
wind time; a compute shader builds those from the game's `cbSceneParam`/`cbPerFrame`, which live in GPU memory. The
second pass uses the current ones. At the TAA draw the streamed triangles are rasterized into `g_MoveTex` where
their depth matches the scene, in the game's own velocity encoding (from `C[DetailBlend]_Velo_Skin`).

What it took:
- The previous constants can't be read on the CPU, so `wind_patch.hlsl` copies and patches them on the GPU.
- Both stream buffers must stay bound for a whole command list, each in its own output slot. Re-binding per pass
  reloads the fill counters before earlier draws have written them back; appends get lost and the two streams drift
  apart, which made screen-sized garbage motion.

Result at a Limgrave grass field (`ab_capture.ps1 -Round winddiag`, `tools/wind_check.py`):
- Both streams hold 9.68 M vertices per frame and stay aligned. Near grass gets 0.7 px/frame of motion (92% of its
  pixels), mid grass 0.08 px. With a 0.5 s step the near grass reads 12 px, so the motion scales as it should.
- Trees (SpeedTree) get no motion: the resolve never writes on them. Not diagnosed (the depth may come from a
  `DptA` prepass that doesn't match the G-buffer replay).
- Cost at 4K: 9.0 -> 16.4 ms per frame (+5.8 ms for the two replays, +1.6 ms for the resolve).
- The user toggled it in game while looking at grass: "the difference is almost imperceptible". At ~0.7 px/frame of
  sway, DLSS's own history rejection already hides most of what the missing motion vectors cost. The softness on
  vegetation is DLAA's character, not missing motion.

Left in the code, off by default, for future use. Ideas if it's ever revisited: replace the game's draw with an
SO-enabled copy (saves one replay), early-Z in the resolve, skip far-LOD grass, fix the trees.

## Wind motion vectors, take 2: a port of the grass vertex shader (2026-10-09)

The stream-output version costs ~6 ms because stream output gives up the GPU's vertex reuse (one heavy wind-shader run
per index). `src/wind_port.*` (WindMode=1, the default) instead reimplements the grass family's position math in
`wind_port.hlsl`, decompiled from `M[AMSN_V]_Grass2_Gbuf` and `_Grass2_LOD1_Gbuf`:

- World position: an instance-indirected object matrix (`g_InstanceIndexBuffer`, `cbInstanceData` row 4,
  `cbObjMatrix`). Up to 8 forces (`cbInstanceData` row 7, `g_forceParam`) add up to a displacement: a sine sway with
  distance falloff and an optional cone, plus travelling gust pulses. The blade is rotated about its pivot (TEXCOORD3,
  or TEXCOORD2 for LOD1) by `log2(|D| + 1) * k` around `cross(up, D)`, weighted by `1 - TEXCOORD2.z` (LOD1: by the
  height above the pivot, after shrinking distant blades toward the pivot).
- Grass2 and Vesitation are the same shader apart from which `cbMtdParam` components scale the phase and the bend
  (.y/.z vs .x/.w). LOD1 adds the distance shrink.
- The shader reads the game's `cbSceneParam`/`cbPerFrame` itself (both poses in one pass) and runs on the game's own
  root signature. It is drawn right after the game's draw into a velocity and a depth side target, with a
  greater-equal test against the game's depth. `wind_merge.hlsl` copies the velocity into the TAA's `g_MoveTex` where
  the recorded depth is still the final one.
- Grass2 and Vesitation draw every batch twice: a `GBufDpt` depth prepass, then shading with the same vertex shader.
  Only the prepass gets the velocity pass, with its pixel shader's alpha test ported (texture alpha, camera fades
  with the 8x8 dither, per-instance LOD dither, `FC_AlphaRef`). LOD1 has a single pass; its G-buffer shader's test
  (`FC_CameraFadeParam`) is ported too.

Limgrave grass field at 4K (`ab_capture.ps1 -Round windcov`, coverage markers via `windmerge drawn|merged`):

| | stream output | port |
| --- | --- | --- |
| frame time, wind off -> on | 8.9 -> 14.95 ms (+6.05) | 9.28 -> 10.25 ms (+0.97) |
| near grass motion (median) | 0.64 px | 0.60-0.63 px |
| near grass pixels with motion | 92% | 95% |
| mid grass pixels with motion | 56% | 69% (the rest is mostly bushes and rocks drawn over it) |

Not covered: SpeedTree trees (their sway does not follow `FC_GlobalTime`; SpeedTree keeps its own wind state), and
grass materials outside the three ported ones (`M[AMSN_V]_Grass_Gbuf`, `M[A]_Grass`, emissive variants).

### Cost breakdown and the final selection rule (2026-10-09)

Dev remote `windcost <mode>` (`ab_capture.ps1 -Round windcost` and `-Round windpixel`), GPU time above wind off:

| mode | cost |
| --- | --- |
| normal (fused shader) | +0.99 / +1.00 ms |
| unfused shader | +0.99 ms |
| static vertex shader (no wind math) | +0.97 ms |
| pixel shader that only discards | +0.87 ms |
| no pixel shader | +0.87 ms |
| no alpha test | +0.97 ms |
| pipeline and target switches only | +0.13 ms |
| only intercepting the game's draw | +0.05 ms |

Nearly all of the cost is resubmitting and rasterizing the grass geometry; the shaders are almost free, so fusing
the two poses (kept for simplicity) changed nothing measurable. Replacing the game's depth prepass with the ported
shader would remove the extra geometry pass, but `tools/rdc_depthstate.py` shows the shading passes after a prepass
use `Equal` without depth writes. The port's positions match only to float rounding, so that would punch holes in
the grass. Not done.

Depth states (capture f12837): the Grass2 prepass `GBufDpt` writes with `GreaterEqual` and its shading uses `Equal`;
the same goes for Vesitation's few prepasses. Vesitation's usual draw (`_Gbuf_[A]`, 123 of 131 draws) and LOD1 are
standalone and write depth with `GreaterEqual`. The port therefore follows every grass-family draw whose pipeline
writes depth. Limgrave grass field: 408 draws per frame, +1.14 ms, near grass 95%, mid grass 71%.

### Prepass replacement: correct, but slower (2026-10-09)

To drop the second geometry pass for the prepass batches, `WindPrepass=1` (dev remote `windprepass on|off`) keeps the
game's vertex shader in the Grass2/Vesitation `GBufDpt` prepass and swaps only its pixel shader for
`wind_prepass.hlsl`, so depth and stencil stay the game's own. That shader repeats the game's alpha test (the
prepass shader's only work; same inputs and the same order of operations as the decompiled `GBufDpt` shaders) and
writes the motion into the side targets. It rebuilds the motion per pixel from the game vertex shader's outputs:
world position from `POSITION1` through `FC_MatrixInvViewProj` (as the game's shader does for its fade), the instance
from `NORMAL.w`, pivot `TEXCOORD5.xyz`, phase `TEXCOORD0.z` and stiffness `TEXCOORD0.w`. The current bend is inverted
in closed form (in the plane across the bend axis, the blend of rest and rotated position is a scaled rotation) and
the rest position is bent again with the previous wind. Prerequisites checked in capture f12837: all 435 grass-family
draws have `VC_InstanceIdxOffset` 0 and an identity `g_InstanceIndexBuffer`, so `NORMAL.w` is the raw instance. The
game's shaders are DXIL, so this one is built with dxc; the pixel stage lacks `cbPerFrame` and `g_forceParam`, so the
replacement root signature is the game's layout plus a root CBV and a root SRV in space 1.

Limgrave grass field (`ab_capture.ps1 -Round windprepass`, `tools/prepass_check.py`): 77 of 409 grass draws per frame
are prepasses (the rest are standalone Vesitation and LOD1 draws, which keep the extra draw). Screenshots show no
holes or specks, and coverage matches the extra-draw path (vegetation drawn 55.7% against 55.0%, merged 53.1% against
52.5%).

| | frame time |
| --- | --- |
| wind off | 9.63 ms |
| extra velocity draws | 10.59 ms (+0.96) |
| prepass replacement | 11.27 ms (+1.64) |

The extra draw evaluates the wind once per vertex and, testing against the finished depth without writing it, shades
roughly one fragment per pixel. The replacement evaluates it for every fragment the prepass rasterizes, overdraw
included, and that costs more than the geometry pass it saves. Off by default.

## Trees and the other swaying materials (2026-10-09, capture `er117_drs67_f12837`)

`tools/rdc_drawnames.py` lists every draw with its shader names (`captures/drawnames_f12837.txt`);
`captures/inspect_tree` has four SpeedTree G-buffer draws.

| material | G-buffer vertices | wind driven by |
| --- | --- | --- |
| SpeedTree (5 shader variants, `SpeedTree_*_w*_Gbuf`) | 1.06 M | per-tree wind state from the CPU |
| `M[WorldTree_Leaves]` (+ `_Emissive_Glow`) | 0.97 M | `FC_GlobalTime` |
| `M[AMSN][Sway]` | 0.32 M | `FC_GlobalTime` |

- `[Sway]` and `WorldTree_Leaves` work like grass: short vertex shaders (435 and 552 decompiled lines) driven by
  `FC_GlobalTime` and a few `cbMtdParam` floats, so the previous pose is the same math at `FC_GlobalTime -
  FC_GlobalDt`. The Erdtree leaves are far away almost everywhere, so their motion is mostly sub-pixel.
- SpeedTree draws are standalone (they write depth, no G-buffer prepass), so an extra velocity draw would fit. Each
  tree's transform comes from a per-instance vertex stream (position and scale, up and right vectors). The wind is in
  `cbSpeedTreeWind` (b13): one 272-byte `sSpeedTreeWind` (17 float4s: direction, anchor, global, two branch levels,
  two leaf levels, frond ripple, strength, interaction) per tree, indexed by `g_InstanceIndexBuffer[offset +
  instance] * 17`. The trees of a draw share every parameter except the clocks (global time, branch times, leaf
  ripple, tumble and twitch times), which carry one per-tree offset (34.78 to 35.26 for the five trees of event
  66998). Only the current clocks are there: the game keeps no previous wind state.
- A previous tree pose therefore needs last frame's clocks of the same tree. The trees must be matched between frames
  (by instance position, on the GPU), or the per-frame clock advance has to be learned per tree model. Then either
  SpeedTree's wind math gets ported (five shader variants of 26-49 KB of decompiled code each), or the game's own
  shader is replayed with the previous clocks (the stream-output approach).

### What still moves without motion vectors: survey at a forest edge (2026-10-09)

Dev build with the grass wind motion on, Limgrave forest edge with grass, bushes and trees in view
(`ab_capture.ps1 -Round survey`, `mv_check.py surv_a --compare surv_b`, a second apart). Of the pixels whose brightness
changed by more than 6%, 61% had motion vectors and 39% had none:

| region | changed pixels without motion vectors | share of all uncovered changes |
| --- | --- | --- |
| tree canopy, left | 100% | 43% |
| trees, right | 97% | 17% |
| bush mass | 55% (leaf edges) | 19% |
| grass | 3% | 4% |

Which materials those are, from a RenderDoc capture of the same view (`er117_trees_f2056.rdc`;
`tools/rdc_pixelsource.py` takes the last G-buffer draw passing depth at 2304 grid pixels, and
`tools/pixelsource_summary.py` groups them):

| region | SpeedTree | other |
| --- | --- | --- |
| whole frame | 45% | grass family (covered) 37%, WorldTree leaves 3%, the rest scattered |
| canopies | 83% | `M[WorldTree_Leaves]_Emissive_Glow` (golden trees) 13% |
| trees right | 60% | `M[AMSN_V][Ov_N]` ground and rocks 25% |
| bushes | 75% | the character 12%, grass 5% |

So the bushes here are SpeedTree shrubs too, and SpeedTree is nearly all the motion left uncovered. Each tree's eight
wind clocks share one per-tree offset, so every tree of a model advances by the same amounts per frame: matching
one tree per model between frames gives last frame's clocks for all of them.

### Last frame's tree wind can be rebuilt (2026-10-09)

Dev remote `treedump <frames>` (`ab_capture.ps1 -Round treedump`, `src/tree_dump.*`, `tools/tree_check.py`): for every
SpeedTree G-buffer draw of 8 consecutive frames, a compute shader gathers each tree's position (`cbInstanceData`,
pixel b4, translation in `.w` of the first three float4s) and its 17-float4 wind entry, indexed like the game's vertex
shader. Forest edge, 43 SpeedTree draws and about 233 trees per frame:

- Tree positions are identical from frame to frame, so trees match by shader and position.
- Wind parameters other than the clocks (sway distance, strength, the leaf twitch sharpness) drift slightly every
  frame with the gusts; the anchor stays. A tree model is therefore a shader plus its wind anchor (21 here).
- Per frame every tree of a model advances each clock by exactly the same amount (differences of 6e-8). Typical
  advances: global 0.0022, branch 0.0044 and 0.0059, leaf ripple 0.015 and 0.025, tumble 0.012 and 0.005, twitch
  0.008; the second leaf twitch clock stands still. Different models advance differently (by up to 0.008), so the
  advance is per model.
- Rebuilding last frame's clocks of every tree from one matched tree per model reproduces them for all 1484 matched
  trees with a largest error of 6e-8; every tree's model had a matched tree.

Found on the way: ReShade only submits its immediate command list when something was recorded into it through its
API, so commands recorded natively into it are silently dropped. The dump's readback copy now goes through ReShade's
`copy_buffer_region`. `StartWind`'s native setup recordings (`WindPort::RecordSetup`, `WindMotion::RecordSetup`) have
the same problem; they appear harmless because committed resources start zeroed and buffers promote from the common
state implicitly.

## Tree motion vectors: working (2026-10-09)

With the ported grass path (`WindMode=1`), `WindTrees=1` (dev remote `windtrees on|off`) also starts the stream-output
path for SpeedTree only (not billboards). Its root signature copy now also takes the vertex stage's `b13`
(`cbSpeedTreeWind`) out of the table into a root CBV. Before each tree draw, `tree_wind.hlsl` looks every tree up by
position and shader in two GPU hash tables (this frame's and last frame's wind entries, swapped and cleared at the
TAA, where a GPU frame counter advances) and writes a copy of the draw's `cbSpeedTreeWind` with last frame's entry per
tree; the previous-pose pass replays the game's vertex shader with it. Trees not drawn last frame keep the current
entry (no wind motion). `WindTreeCapacity` (millions of streamed vertices, default 4).

Same forest edge as the survey (`ab_capture.ps1 -Round trees`): 44 tree draws, 0.6 M vertices per frame.

| | trees off | trees on |
| --- | --- | --- |
| changed pixels without motion vectors, whole frame | 42.7% | 4.4% |
| tree canopy: changed without motion vectors | 100% | 4.6% |
| tree canopy: pixels with motion | 0% | 80% (median 0.36 px) |
| bushes: changed without motion vectors | 66% | 5.7% |

What stays uncovered is mostly sky (clouds), the character's outlines and the golden `WorldTree_Leaves` tree. The user
saw nothing wrong on the trees.

Cost (4K DLAA, `-Round trees` and `-Round treecost`): wind off 9.26 ms, grass only 10.07-10.20 ms, grass and trees
11.23-11.38 ms, so trees add about 1.2 ms. The resolve draw is 0.23 ms of it (it runs over the whole 4 M vertex
capacity); the rest is the stream-output passes (the previous-pose replay and the game's draw, both without vertex
reuse) and the per-draw wind patches.

### The golden `WorldTree_Leaves` trees barely move (2026-10-09)

Their vertex shader (captures/inspect_veg/eid_75818) does use `FC_GlobalTime`, but only to rock each leaf cluster
about a pivot: angle = 0.1 * float_0 (0.3) * smoothstep of a triangle wave with phase (float_1 (32) * a per-vertex
value + time) * float_11 (0.12), i.e. at most 0.03 rad (1.7 degrees) over an 8.3 s cycle. That is a few hundredths
of a pixel per frame at 4K, invisible (the user never noticed them move) and not worth motion vectors.

## Stage 3, round 2: looking for the dynamic-resolution switch (2026-10-09)

The experiments named here (`engine_resolution`, `hw_breakpoints`, `drs_probe` and their `drs*` and `hw*` remotes) did
their job and were removed on 2026-12-21; their source is in the Git history up to 64dd9aa.

Corrections to the 2026-10-08 notes above:
- `0x141A340F0` does not fill cbSceneParam. Decompiled, it builds 0x160-byte per-view blocks (`memset(.., 0x160)`)
  from its 0x120-byte view list; view+0xF4 lands in such a block, not in `SC_DynamicResolution_ScreenPercentage`.
  A hardware-breakpoint snapshot of that list showed +0xF4 = (0.008, 1, 1.1, 1) per view.
- The render context `[[0x143D61F98] + 8]` (the per-frame view setup at `0x140A3A3A0`) feeds another view: its
  +0x9AC percentages are 0 in game, and forcing them to 0.67 (`src/engine_resolution.*`, dev remotes `drs`,
  `drsforce`) changed nothing.

The renderer is dynamic-resolution aware on PC (RenderDoc, forest capture):
- TAA (`TempAA`) reads `CB_AA` with `g_vScreenPercentage`, `_Primary`, `_Prev`, `_PrevPrimary` (bytes 240-271) and
  `cbPostProcessCommon` (b4: `g_dynamicScreenPercentage` with `g_texSizeReciprocal`, the same four pairs, 64 bytes).
- The tonemap and light-shaft passes run `ToneMapDynamicResolutionVS`, which scales its UVs by
  `g_dynamicScreenPercentage`. All values are 1.0.
- The GPU load balancer's list of features it may degrade (`0x142F29E50`, 24-byte entries: id, name, level) ends with
  item 19 "Dynamic Resolution" at level 0 (others: light shafts 12, bloom 5, AA 15, SSAO 7, DOF 7, motion blur 12,
  shadow cascade halving 13, ...). The table has no direct references (reached through obfuscated code).

Tools:
- Hardware breakpoints through the debug registers (`src/hw_breakpoints.*`, remotes `hwfill`, `hwexec`, `hwwatch`)
  work, but the game crashes silently about 30 s after they are armed (anti-tamper). Not usable.
- Ghidra 12.1.4 headless (portable, with its JDK and project in `Documents\Tools\Ghidra`, 70 min first analysis) with
  `tools/ghidra/ErQuery.java` and `query.ps1`: decompile, decompileat, xrefs, calls, writes, symbols, near, ptrs,
  bytepair. RTTI names survive (`GXBS::GXAntiAliasingFilter`, `GXBS::GXToneMapFilter`, `GXSR::GXRenderingPipeline`,
  `CS::CSGxLoadBalancerHelperImp`, ...). The property registration for `Performance.IsEnableDynamicResolution`
  and the code around the load balancer are obfuscated (jump chains), which stops both Ghidra and manual tracing.
- `tools/funcs.py` (function ranges from .pdata, direct callers), `tools/find_stores.py` (store search that decodes
  SSE stores correctly), `tools/rdc_drawnames.py`, `tools/rdc_drsusage.py`.

Found on the way: the AA pass is `GXBS::GXAntiAliasingFilter` at graphics-manager offset 0xBAC0 (setup
`0x141AD7640`, jitter `0x141AD7470` = Halton(2, 3) - 0.5); its `CB_AA` is the 0x110-byte constant buffer at
filter+0xB8. The post-process chain runs as `GXSgBaseSceneImpl` vtable slot 4 (`0x141B668B0`) ->
`0x141C7A580` -> `0x141C7CB90` (a `GXSR::GXRenderingPipeline`).

Next: `ab_capture.ps1 -Round drsprobe` (`src/drs_probe.*`) sets every float equal to 1.0 in the graphics manager
(`[0x1447F37A8]`, 0x14000 bytes), two of its sub-objects and the render context to 0.67 for a few frames each and
reports what changes in `CB_AA`, `cbPostProcessCommon`, cbSceneParam's percentages and the scene viewport
(`shots/drsprobe_<name>.txt`). The engine must keep the previous frame's percentages in a persistent object,
which this should find if it lives in one of those objects.

## Stage 3, round 3: the dynamic-resolution scale, found (2026-10-10)

The probe (`drsprobe`, 927 floats equal to 1.0 in the graphics manager, two sub-objects and the render context)
moved nothing. The engine never stores the percentages there; they come from the chain below (static analysis of
the per-frame AA code, then live reads and writes with `tools/mem.py`).

- `[0x1447F33E0]` holds the console dynamic-resolution state: requested percentages at +0xEDC..+0xEEB (4 floats),
  a render size at +0xEFC/+0xF00 (3840x2160), a scale at **+0xF04** (1.0) and the effective percentages
  +0xEEC..+0xEFB = scale x requested. `FUN_1419EFB70(obj, w, h)` sets the size and scale = max(w/W, h/H)
  (clamped to 1; W, H at `[obj+0x128]+0x108/+0x10C`); `FUN_1419ECBF0(obj, &four)` sets the requested ones.
- `FUN_141A0B840` (per frame) fills the render context from the scene object (`param_2`) and that state:
  context+0x78C/+0x790/+0x794/+0x798 = the effective percentages (current, primary, previous, previous primary)
  when scene+0xB0 is set (else constants), +0x79C = 0 (use +0x78C) when they are not 1.0, else 2 (use 1.0),
  +0x7A0 = `FUN_141AD78C0(aa filter)` && byte `0x143C28801` (1 on PC), +0x7A1 = byte `0x143C28803`.
  `FUN_141AD78C0` is true when the AA filter is TAA (filter+0xC == 4) with +0x9 and +0x21 set.
- The context's view block at +0x570 (percentage +0x21C, primary +0x220, mode +0x22C, read by `FUN_141A309F0`)
  sizes the passes' viewports (`FUN_141A53E00(target, percentage)` before setting render targets). The context's
  camera is inline at +0x7B0 (pointer at +0x448); its resolution block at camera+0xA0 is
  {W, H, w, h, w, h, w/W, h/H, percentage} (`FUN_141A55190`; `FUN_141A54AA0` rounds the size to multiples of
  4 or 8 pixels, as on the consoles).
- The AA filter is not at graphics manager+0xBAC0: the scene object is (main world scene, live: `0x7FF1D2ACE000`,
  with +0xB0 = 1 and a TAA filter at +0xBAC0, vtable `0x142F242B8`). Earlier notes mixed the two up.

Live tests (dev build, outdoors, 4K):
- Writing the effective percentages directly: overwritten within a frame.
- Writing **scale +0xF04 = 0.67**: it stays, `CB_AA` and `cbPostProcessCommon` read 0.67, and the scene renders
  into the top-left 67% of the full-size targets. Nothing upscales it afterwards: with DLSS (which ignores the
  percentages) and with the game's own TAA alike, the final image shows the whole view shrunk into the top-left
  67% with stale pixels around it (captures `taa100`/`taa67`, `drs67_scale`). GPU busy 9.61 -> 7.42 ms (PresentMon
  medians, `pm_taa100`/`pm_taa67`).
- Also writing the render size (+0xEFC/+0xF00 = 2573x1447) changed nothing more.
- The add-on's scene observation (`drsstatus` "scene", "Scene:" log line) only accepts draws whose screen size
  matches the TAA size, so it cannot see a shrunk scene; its 1.0 / 3840x2160 during the tests is stale.

Next: force the scale from the add-on and give DLSS the sub-rectangle (size from `CB_AA` g_vScreenPercentage,
which is the rounded w/W), output full size, scale jitter and motion vectors to match; then check in RenderDoc
which post-TAA passes still apply the percentages.

## Stage 3, round 4: where to upscale (2026-10-10)

The add-on now holds the engine's scale (`RenderScale`, `src/render_scale.*`) and DLSS takes the scene's top-left
share (Quality mode accepts 1920x1080 to 3840x2160 at 4K). At 0.67 the scene renders at 2572x1448 (the engine
rounds to 4/8 pixels); the jitter arrives as exact Halton values in render pixels; frame times at 4K, wind on:
8.1 ms (67%), 10.9 ms (DLAA), 9.6 ms (game TAA). But the final image was the top-left 67% of the full DLSS output.

Captures `er117_scale67_f2898` / `er117_scale100_f4572` (same spot, no add-on, scale set with `tools/mem.py`),
listed with `tools/rdc_passes.py` (viewport, targets, inputs and every screen-percentage constant per draw after the
TAA):
- Every pass after the TAA runs at the render size: sharpen, the particles (`GXFfx*`, `VS_VFX_*`, with
  `g_dynamicResolution_UVScale`), the particle simulation (`dynamicResolutionX/Y`), depth of field (`LensSimu2_*`),
  glow, bloom, light shafts, the tonemap, down to `ToneMap_PostOETFPS` writing `HDRScene`. Only the final composite
  `GXSimple_BlendUI_*` works at full size and reads `HDRScene` one to one (no upscale on PC).
- Between 67% and 100%, those passes differ only in viewports and percentage constants: same textures, same targets.
- Inputs they read that the scene rendered at the render size: the depth buffer (particles depth-test,
  `GreaterEqual`, no depth writes, no stencil), its copy `g_DepthTex` (soft particles, light shafts), the half-size
  depth (depth of field), the emissive buffer (R11G11B10, glow; particles also draw into it), the scene's motion
  (R16G16, the bloom's temporal bright pass).

NVIDIA's DLSS programming guide (310.6, section 3.1): DLSS "must occur during the post-processing phase ... before
tone mapping", as early as possible; LDR (tonemapped) input is quantized to 8 bits; section 3.8 recommends nearest
upsampling of G-buffer data for post-processing that needs it. So the upscale stays at the TAA:
- A first try upscaled at the composite (`upscaleat composite`, tonemapped input): kept as a development option only.
- The default now: DLSS at the TAA, then `src/stretch.*` scales the five inputs above up to full size (nearest, in
  place from a copy; depth through `SV_Depth`, stencil untouched) and `src/post_resolution.*` switches the render
  context to full size for the passes recorded after the TAA (percentages +0x78C..0x798 = 1, mode +0x79C = 2, flag
  +0x7A0 = 0, camera block = full size), restored at the composite. The context is found on the recording thread's
  stack (no code hook): its camera pointer +0x448 points at its own +0x7B0.

Not yet run in game. Test: `tools/ab_capture.ps1 -Round upscale` (pass logs `shots/passlog_*.txt`, captures, frame
times); remote commands `ctx`, `passlog`, `postfull <mask>|off`, `upscaleat taa|composite`, `scale <x>`.

### The switch at the TAA cannot work (2026-10-10, in game)

The stack search never found a render context. A stack dump at the TAA draw (remote `stackdump`) shows why: the TAA
runs on a worker thread, called from a command executor (`0x141E881ED`, `0x141B3D9C2`..`0x141B3E311`) with
`FUN_141AD79A0` and the full-screen draw helper `FUN_141A5D9E0` on the stack, but not the post chain
(`FUN_141C7A580`). The chain runs on the render thread and queues each filter as a job with its own copy of the
render context (`FUN_141B2EBA0` builds contexts, `FUN_141AD35B0` queues callbacks with them), all before any of them
runs. So nothing changed at the TAA reaches the later filters.

`tools/rdc_cbbinds.py` (constant buffers per draw) on the 67% capture: every pass after the TAA has its own
allocation of `cbPostProcessCommon`, `PSCommonBuffer` and so on; shared ones (`cbToneMap`, `cbGlowParam`) are shared
only among passes after the TAA. `CB_AA` is shared by the motion prep, the TAA and the sharpen pass. So the passes
after the TAA can be corrected one by one at the D3D12 level instead: full-size viewports and their percentage
constants patched in the upload heap before each draw (as `SetSharpenStrength` already does).

The add-on's barrier listener (states for the stretch) may slow the loading screens (reported by the user);
measure, and limit it to upscaled frames.

### Upscaling works (2026-10-10, in game)

- The pass log (remote `passlog`, every named draw with its command list) shows the engine records its jobs'
  command lists in parallel: the glow and tonemap, the depth of field and the particles after the TAA each have their
  own list. Correcting only the TAA's own list did nothing. Lists are now recognized by their first pipeline; at
  submission, every list after the TAA's in a frame (frames with a TAA only; menus and loading screens have none) is
  post-processing, and such kinds are corrected when recorded in later frames. The particle lists before the TAA
  (`...BlendSoftMultiTextureGlowD`, the fog list) stay as they are.
- Result (67%, 4K, wind motion vectors on, GPU-bound): correct full image; 9.04 ms vs 10.97 ms DLAA vs 9.38 ms game
  TAA. Screenshot sharpness and detail match DLAA. The full-size post-processing and the stretch passes take about 1 ms
  of the 2 ms the lower render size saves.
- Dot pattern on static detail (statue, walls; user report): the game's jitter cycles through 8 Halton positions
  (AA filter +0x64; counter +0x124). DLSS needs about 8 x (output / render)^2. The filter copies its settings from the
  area's graphics parameters every frame (`0x141AD8F90`, found with a 1-second hardware write watch) unless its byte
  +0x8 is set. `src/taa_jitter.*` finds the TAA filter by its vtable (one background scan), holds its settings with
  18 phases at 67% while upscaling, and releases them otherwise. 32 phases by hand and 18 automatically both removed
  the dots; the user confirmed in game. (Since 0.4.6 the add-on writes the counter too and brings its own positions, see
  [The order of the jitter](#the-order-of-the-jitter-changed-in-046).)
- Lesson: blocks found by content in memory can be transient copies (command packets, job stacks); writing to them
  is unsafe. Only write to verified persistent objects (vtable checked).
- User check at 67%: static detail, motion, effects, menus and the map all fine. The developer DLSS DLL in the dev
  profile shows a "DLSS SDK - DO NOT DISTRIBUTE" watermark; the release DLL does not.

## Stage 3: the fire's heat distortion and sparks (2026-10-10)

At 50% the smoke above a brazier showed flat rectangles, and later, after list-kind changes, the sparks drifted toward
the top-left. Causes and fixes (`src/addon.cpp`):
- The squares are the heat distortion (`GXFfxdistortionSoftBump`): each particle copies its rectangle of the screen
  (`PointSampleColor1`, full-size viewport, scissor = the rectangle) and samples the copy inside `g_resolveRectUV`
  (PSCommonBuffer byte 16). The engine gives both in the scene's share. Fixed: `g_resolveRectUV` divided by the share
  while `g_dynamicResolution_UVScale` still shows it, and the copy's scissor scaled up (log "Distortion copy scissor
  1067,545-1186,664 -> 2134,1090-2372,1328"). Captures `er117_fire_scale100_f3330.rdc` / `er117_fire_scale50_4894.rdc`
  (no add-on; rdc_cbdump diff).
- The distortion and the sparks (`GXFfxtessellateQuadLineColorOnlyGlowD`) share one command list that comes after
  the TAA almost always but before it every 10-20 s; the title screen orders some lists differently too. Without
  upscaling the order does not matter (everything after the TAA is render size), so the game does not keep it.
  A kind marked "both" for good left the list uncorrected (sparks displaced). List kinds are now decided by the
  majority of their last 64 frames with a TAA, and a kind's signature includes the first draw's target (particle
  lists start with the same pipelines before and after the TAA). Ending the frame at the UI composite instead of at
  present was tried and changed nothing (no next-frame lists come before present).
- The pass log now shows per draw the list signature, its kind, the target (`*` = the TAA's input) and the
  submission order of the lists.

## Stage 3: open issue, the world judders at a grace (2026-10-10)

At 50%, looking at a site of grace (light beam, full-screen heat distortion: the log showed a distortion copy with the
whole render area as scissor), the 3D world (not the HUD) jumps for single frames a few times per second, camera
still; looking away stops it. DLAA and DLSS off are fine; frame pacing is smooth (15 ms, max 16 ms); not ray tracing
(`rtskip 4`), not the main-camera selection (`sceneinfo`: 0 rejected), not the submission-time decision (`dual off`
judders too). A 16-shot burst caught no shifted frame.

The pass log there shows two lists of the same kind every frame, one before the TAA (distortion particles) and one
after it (distortion and glow particles). Hypothesis: both use the same constant buffer allocations (one per emitter
per frame), so correcting the post-TAA draws in place (at record time, or at submission in dual mode) changes the
constants of pre-TAA draws the GPU has not run yet: the distortion that goes into DLSS is wrong in those frames.
With `dual off` the kind's 64-frame history sits near 50/50 and flips between corrected and not, which would
judder as well. Next: log the constant buffer addresses of the distortion draws in both lists (shared or not); if
shared, give corrected draws private copies of their constants instead of editing the game's memory.

Other notes from this session:
- The rest camera at that grace looked toward the (then displaced) flame; check again once the flame is right, and
  compare with DLSS off.
- Changing ray tracing between Low and Maximum applies at once; only off <-> on needs a return to the title screen.

Resolved later the same evening: the judder followed the DLSS preset, not the add-on's corrections: M and L judder
at the grace (also with the 8-phase jitter, less often), K does not. The user chose K at Balanced (58%), NVIDIA's
default preset for that mode. 58% first looped (DLSS recreated every frame: the engine rounds the width to 8 pixels
in some cases, 2224 instead of the estimated 2228; 0x141A54AA0 uses 8 when FUN_141c1ede0 returns true, apparently
with ray tracing on); fixed with a 16-pixel tolerance. The grace flame then flashed in the wrong place every few
seconds (its list's 64-frame history fell back to "before"); list kinds seen on both sides now stay decided at
submission.

Root cause after all (same evening): not the presets. The TAA list has no scene draws, so DLSS took its jitter from
the latest scene constants recorded in another list, which were the previous frame's in 2-3% of frames at the grace
(every logged mismatch was the previous Halton position, e.g. counter 24 with position 23's offset). M and L show a
misregistered frame as the whole world jumping; K smooths it. The jitter now comes from the TAA filter's counter
(+0x124, already advanced when the TAA draw is recorded, so this frame's offset is Halton(counter) - 0.5), checked
against the scene constants every frame (`jitterinfo`: "prev" matched 2266 times, other combinations are the stale
frames). With it, M at 50% looked "perfect" at the grace; the everyday install moved to 50% with M. (Until 0.4.6 the
constants were still used in the first seconds and at 100%: "What DLSS is told" in
[The order of the jitter](#the-order-of-the-jitter-changed-in-046).)

## Rest transition crop at Seaside Ruins (2026-12-16, fixed in 0.4.2)

In offline 0.4.1 at 50% M, 4K HDR, ray tracing and frame generation off,
two 60 fps recordings show a one-frame change to a 2.005x and 2.003x
enlargement of the upper-left quarter of the world. The compass and
prompts stay aligned. The normal view returns 2.45 and 2.43 seconds
later, during fade-in. The earlier subpixel jitter fix addresses a
separate symptom.

The second capture has 142 sampled pass logs. Only samples 55–67 show
the SceneBokeh sequence. Samples 54/55 bracket the jump at 11.47 s
and 67/68 bracket its end at 13.90 s in the untrimmed recording.
Submission order in sample 55 is ToneMap_PostOETFPS, PointSampleColor1
and five SceneBokeh_DownSamplePS draws followed by SceneBokeh_SimpleBlurPS
in the same list as the copy, then GXSimple_BlendUI_F. Three samples use
SceneBokeh_SimpleBlurFadePS instead. Both blur variants write the
tone-mapped scene target (5e77 on this run), with a 1920×1080 original
viewport on a 3840×2160 target. The log's fix tag only indicated that
the draw went through the correction path.

The downsample uses the common b4 scale, which was already corrected.
The final blur also has its own dynamicScreenPercentage array in pixel
CB_BOKEH_PARAM (b0, byte 144). The live trace showed 0.5 on both axes
for all three blur levels and all four fade levels. The post-upscale
correction sets matching xy pairs to 1, preserving the reciprocal texel
sizes in zw, weights and fade. Only the four SimpleBlur variants use
this correction. The regression tests cover all four at 50%, 67% and
100%, including rounding and leaving unrelated inputs alone.

Local 4K clips in `captures/grace-camera-20261216` cover the full fade
at 50% M. Run `python tools/check_grace_crop.py <clip>`. The tool tests
the second edge backwards to compare against the uncropped scene again.
The 0.4.1 clip `Seaside-Ruins-rest.mp4` reports 2.003× at 1.467 s and
2.000× at 3.900 s (exit 1). On 0.4.2 `Seaside-Ruins-fixed.mp4` passes
both edges (exit 0). Full-resolution landmark checks across the opening
and returning frames in that clip gave 1.0013× and 0.9998×. The usual
camera move, blur, fade and rest menu remain visible. At frame 12000
the game still reported zero DLSS evaluation failures, with 4K 239.99 Hz
and full-range 10-bit HDR10. The other scales have automated coverage
only. For new recordings include the whole fade and both stable views
(exit 2 if inconclusive), and supply `--scale 0.67` for 67%.

## Other characters have no motion vectors (2026-10-11)

The user noticed enemies looking blurry around the edges with DLSS. A TAA input dump (remote `mv 4 enemy`, camera
and player at rest, dev build at 50% with RR) with a soldier and two sheep moving in view: the player character
carries motion on 99.6% of its pixels (idle animation), but the soldier and both sheep read exactly 0 while their
pixels change between the frames (in the motion map each sheep is a black silhouette in the moving grass). So only
the player's skinned meshes get the per-object velocity draws (`C[...]_Velo_Skin` and the player's `P[...]`
materials); NPCs are reprojected as static, which DLSS shows as smeared edges and the game's TAA hides with its
clamping.

Next: a RenderDoc capture with moving NPCs. Do their materials have velocity variants that are simply not drawn
(a per-character flag to switch on), and does the game keep their previous bone palettes? Otherwise generate the
motion like the trees' (`src/wind.*`): a stream-output replay of the NPC skinning with last frame's bones.

RenderDoc capture `er117_npcs_f978.rdc` (same spot, motion blur off): all 36 velocity draws (events
124272-124637) belong to the player (they match the player's G-buffer draws 111520-111830 by index count); the NPC
G-buffer draws (from 112034: soldier-size meshes 6x each, `C[Fur]` sheep 5x, fur and shell meshes 3x) have none.
The player's `*_Velo_Skin` vertex shaders bind `cbObjMatrix` and `cbPrevObjMatrix` (3 KB bone palettes) and the
cloth-cancel matrices with their previous copies; the NPC draws bind only the current `cbObjMatrix` (64 KB, several
instances through `cbInstanceData`/`cbInstanceIdxParam`), so no previous pose exists for them. With the game's
motion blur set to High, a new dump showed the same: still no motion on the soldier and the sheep. The plan is in
`docs/handoff.md`, next steps 1 and 2.

### How the skinned draws are laid out (2026-10-11, `tools/rdc_skin.py` on the same capture)

`captures/npcs/skin.txt` lists every skinned draw with its instancing. What the NPC motion vectors build on:

- **One draw per character and mesh part.** Every skinned G-buffer draw has one instance. The "6x" and "5x" draws
  are the same mesh part drawn once per character: the five sheep's `C[Fur]_Gbuf_Skin` draws 112519-112547 share
  index range and vertex buffer, and differ only in `cbInstanceIdxParam` (`VC_InstanceIdxOffset` 0-4), which picks
  the character's entry in `g_InstanceIndexBuffer` (t25) and from there its `PerInstanceData` in `cbInstanceData`.
- **One bone pool per model and frame.** All characters of a model share one `cbObjMatrix` window (soldiers 64 KB,
  sheep 24 KB) in the game's 160 MB constant ring; each `PerInstanceData` (13 float4s) holds `mWorld` (translation in
  `.w` of its three rows, equal to bone 0) and `matricesData`, the first bone of that character in the pool (soldiers
  at 0, 178, 356; sheep at 0, 75, 150, 225, 300). The vertex shader reads bone `matricesData + BLENDINDICES` from
  `cbObjMatrix` (b5) and the same entry from `cbClothCancelObjMatrix` (b12, identity for these NPCs), then projects
  `world - SC_CameraPos` with `VC_MatrixViewProj`. The other ints behind `matricesData` (`cmMatricesOffset`,
  `ccMatricesOffset`, `prevMatricesOffset`) hold leftover memory for NPCs and the player alike; nothing uses them.
- **The player's velocity shader** (`C[DetailBlend]_Velo_Skin`) reads the previous pose from `cbPrevObjMatrix` (b6)
  and `cbPrevClothCancelObjMatrix` (b13) at the same `matricesData` offset, and projects it with `SC_PrevCameraPos`
  and `VC_PrevMatrixViewProj`. So a previous pose only needs last frame's bones at the current character's offset.
- **Identifying the player's parts.** The velocity draws use the same index buffer, first index and index count as
  the player's G-buffer draws (e.g. 111819 and 124316: `ib=74776+0`, first 0, 18684 indices).
- NPC materials seen: `C[DetailBlend]_Gbuf_Skin` (+ `[S2]`, `_cloth_`, `_FurBlur_`), `C[AMSN]`, `C[Fur]`,
  `C[Shell]_FurBlur`, `C[c4190]_*`, and skinned map objects `M[AMSN_V][Ov_AN]_Skin_Gbuf`. None has a velocity
  variant drawn; their shadow (`_Dpt_Skin`) and fur-direction (`_FurDir_Skin`, 1920x1080) draws do not matter here.

Plan taken: like the trees' wind, stream out each NPC G-buffer draw twice with the game's own vertex shader, once
with last frame's camera and bones, and rasterize the difference at the TAA (`src/skin_motion.hlsl`). Characters are
matched to last frame's by mesh part and nearest position, since their pool order and offsets can change.

## Enemy and animal motion vectors: working (2026-10-11)

`NpcMotion=1` (overlay checkbox "Enemy and animal motion vectors", dev remote `npc on|off`) runs every skinned
G-buffer draw the game gives no velocity draw (all but the player's, learned from the velocity pass by mesh part)
through the stream-output path (`wind.cpp`) with a copy of the pipeline that takes `cbObjMatrix` (b5) as a root CBV.
For the previous pose it binds a window that `skin_motion.hlsl` fills with each character's bones from last frame:
two GPU tables (this frame's, last frame's) hold, per mesh part and character, its position and where its bones were
copied (a 32 MB store ring); a character takes last frame's nearest entry of the same part within 2 m. The game
creates about 1190 skinned G-buffer pipelines; the copies take no noticeable time at startup.

What went wrong on the way, each found in game:

- **GPU hang on loading in.** `cond ? storeLoad : boneLoad` in HLSL evaluates both loads, and without a match the store
  offset was 0xFFFFFFFF, 4 GB past a root UAV that has no bounds checks. Every load now uses a valid address and the
  results are selected afterwards. `tree_wind.hlsl` had the same pattern; its unused load happened to land inside the
  table (offset +32 wraps), so it never faulted.
- **Nothing reached the screen below full size.** The stream resolve drew with the motion texture's size as viewport,
  but at render scales below 1 the scene fills only the top-left render-size part of the full-size targets, so every
  streamed triangle landed at twice its position and failed the depth test. The resolve now uses the scene's size
  (`FC_ScreenSize`). This also broke the **trees' motion vectors at 50%** since upscaling went into the everyday
  install (2026-10-10; trees were verified at DLAA on 2026-10-09). A motion dump after the fix shows the canopy moving
  again.
- **1.8 ms for 80 character draws.** Each patch was a compute dispatch with barriers in the middle of the G-buffer
  pass, stalling the GPU 80 times a frame. The draws now only plan their patches; when the game executes the list,
  `SkinMotion::SubmitJobs` runs all of them in a command list of the add-on's own on the same queue just before it.

Tests (dev remote): `npctest 0.3` shifts every previous pose 0.3 m along x, so everything the path draws lights up in
an `mv` dump; `npcstage 1|2|3` (streams with current bones / patch without using it / full) separates the costs; `npc`
reports draws, matches and why draws were skipped. Limgrave, soldiers with torches and animals, 4K at 50%, preset M,
RR on:

| | frame time |
| --- | --- |
| NPC motion off | 17.6 ms, later view 20.7 ms |
| per-draw patches (first version) | 19.4 ms (+1.8) |
| streams only, no patch (`npcstage 1`) | 17.65 ms |
| patches before the list (current) | 20.9-21.0 ms in the later view (+0.2-0.3) |

With `npctest 0.3` all soldiers and animals in view light up; without it the walking soldiers carry their real motion
(the game's own data had them at exactly 0). The user toggled it while watching a torch-carrying soldier walk: "a
noticeable improvement when it's on". Not covered: a part shared with the player's equipment keeps no motion (it is in
the velocity set; covered since 2026-10-20, below), two identical characters can swap previous poses if they cross
within a frame's movement of each other (one frame of wrong motion). Cloth is not a gap for enemies as far as the
capture shows: their `_cloth_` draws read all vertex streams from the model's own buffer (bone-driven, e.g. 105277 and
106085: vb0-2 in 110289 and 99931), so the bone matching covers them; only the player's cape uses per-frame cloth
buffers (111712: vb0 76484, vb2 76485), and the game draws the player's velocity itself.

### A ghost without motion vectors (2026-10-20)

The user, at night in Limgrave (4K at 50%, RR): a glowing ghost walking on a hill "might not have motion vectors". TAA
dumps with the camera at rest (`mv 4 ghost`, `mv 4 ghost2` two seconds later): the ghost's silhouette (class 2 in the
TAA's stencil copy, like the animals) moved about 0.8 render pixels per frame, and its motion vectors averaged 0.001 px
(the animal in front of it 0.26-0.32 px). With `npctest 0.3` every streamed character lit up and the ghost stayed at the
background's 0.01 px, so its draws never reached the NPC path. `vegstats 30` showed why: the ghost is not in the
G-buffer. It is drawn after the lighting by the forward pass's skinned shaders (`C[DetailBlend]_Fwd_Skin`, 14 draws per
frame there), and the NPC path only took `_Gbuf_Skin` shaders.

Every skinned forward material comes as two pipelines (the skinned material log, one line per depth state: 186 lines in
one session; `tools/rdc_fwdskin.py` on `er117_npcs_f978.rdc` for the player's hair): an alpha-tested prepass that writes
depth and the stencil class (greater-equal, as in the G-buffer), then the shading pass, which blends where the depth is
equal and writes none. Both draw into the lit image (two R11G11B10 targets) with the main depth buffer and bind the
G-buffer's constant buffers (`cbSceneParam` b8, `cbInstanceData` b4, `cbObjMatrix` b5, `cbInstanceIdxParam` b10,
`g_InstanceIndexBuffer` t25). The prepass makes the ghost's depth the scene's, so the G-buffer's rule (motion where the
streamed depth matches the scene's) covers it: prepass pipelines get vertex-only copies (the game's draws stay as they
are), shading passes get none, and `PrepareStreamDraw` takes a draw with other than the G-buffer's five targets when it
draws with the main depth buffer. The player's hair and body hair have velocity draws and stay the game's. Only effect
meshes (`S[AMSN]_di_*`) draw see-through without a prepass, and they keep no motion of their own: a test build gave them
a resolve pass of its own (motion wherever they are in front of the scene), but no character used it, and an effect's
motion would move the background seen through it with the character.

In game (a test build, 22:15): `npc` counted 8.6 forward-pass draws streamed per frame. The ghost's class-2 pixels moved
0.53-0.57 px per frame on average in one direction (median 0.61-0.67 px; before, 0.001-0.008 px), and with `npctest 0.3`
95-96% of them read more than 5 px (about 15 px on average), so the motion is this path's. The user watched the ghost
walk: "everything looks great". The final build (no see-through pass, forward draws known by the depth buffer, the
class-2 rule below), 22:24: 16-24 forward-pass draws streamed per frame, none rejected, no skinned pipeline without
copies; the ghost at 0.56-0.67 px, and 96% of it above 5 px with `npctest 0.3`.

The rule for the game's velocity changed on the way. A mesh part is known by its index buffer, first index and count, so
a human NPC whose armor or body mesh is the player's was left to the game with the player's parts (the gap noted above).
The G-buffer draws write an object class into the stencil's top two bits (`tools/rdc_stencilref.py` on the goat and NPC
captures): every skinned G-buffer pipeline replaces the stencil (write mask 0xFF) with 0x50 for the player (0x58 for
skin), 0x90 for the other characters (0xB8 for fur) and 0x10 for skinned map objects; the TAA's stencil copy turns the
top bits into its classes 1 and 2. The player's forward prepasses write 0x44 (hair) and 0x28 (body hair, class 0). A
part with velocity draws of the game's is now drawn here when its draw writes the other characters' class (2), and left
to the game otherwise. In the ghost session the player's parts all stayed the game's (`npc`: 0.0 others); once, just
before the user quit, four materials with velocity draws came with class 2 (`C[DetailBlend]_Gbuf_Skin`,
`C[AMSN]_Gbuf_Skin`, `C[DetailBlend]_cloth_Gbuf_Skin`, `P[ChrCustomize][Skin]_Gbuf_Skin`, named in the log): a character
sharing the player's meshes, which now gets its motion here. With the game's motion blur on, creatures it draws velocity
for are drawn here too.

## Object-only motion blur (2026-10-12, capture `er117_mblur_goat_f1921.rdc`)

The user likes object motion blur but not camera motion blur. Capture with the game's motion blur on High, vanilla game
at 4K (no add-on), a goat rolling in front of the player (`tools/rdc_flow.py` follows the textures):

- `MotionBlurWriteCMBVelocity` (85720) writes the camera's motion from depth into the scene's motion texture (49228,
  R16G16_FLOAT): screen uv minus the uv reprojected through `cbFilterParam.g_mCurToPrevScreen`, times
  `g_vIntensity` (aspect, 1) and the linear `g_vSrcVelocityEncode` (1, 1). The velocity draws then add the player
  and, with the blur on, nearby creatures: the goat's `C[...]_FurBlur_Velo_Skin` draws bind `cbPrevObjMatrix` with a
  real previous pose (the game gives some characters velocity when its blur is on; the soldier and sheep further
  away got none). The add-on's NPC exclusion now expires two frames after the game last drew a part's velocity.
- `StencilAndMotionVectorPreprocess` (86578) copies it, per pixel the motion of the nearest-depth texel of a 2x2
  neighborhood, into the TAA's input (56757). The add-on's NPC, tree and grass motion goes into that copy at the TAA,
  and DLSS reads it.
- The fur blur (86462-86551, `MotionBlur_*` on a 1920x1080 fur-direction texture from the `_FurDir` draws) smears
  fur along its direction before the TAA; it is not motion blur.
- The motion blur proper runs after the TAA, the transparent effects and depth of field: `MotionBlur_WriteVelocity
  AndDepthPack_DownScale` (86919) reads the original motion texture 49228, then tile max, dilation in x and y, and
  `MotionBlur_WriteMotionBlurPS[Reconstruction][Bidir]` (86991) blurs the full-size image (a per-pixel
  reconstruction filter). So DLSS gets unblurred frames, and at render scales below 1 the add-on's existing stretch
  of the motion source (`g_motion_src`) already gives the blur a full-size texture.

Built (`ObjectBlur=1`, overlay checkbox, remote `objblur on|off`, `object_blur.*`): the camera pass draws through the
add-on, which copies its output; at the TAA, after the NPC and vegetation motion is in the TAA's copy, a full-screen
pass rewrites the blur's input over the render-size area with, per pixel, the full motion (the TAA's copy) or the full
motion minus the camera's, whichever is shorter. Only what moves both on the screen and in the world blurs; the
character the camera follows and a standing enemy during a pan stay sharp, as does the world when the camera turns.
The game's own setting (Low, Medium, High) still switches and scales the blur. Cost 0.05-0.1 ms (16.10 vs
16.14-16.19 ms, 4K at 50%). The user switched it live while turning the camera, swinging and rolling: "works as
intended".

Possible rough edges, not seen yet: the TAA's copy is depth-dilated, so silhouettes of static things can keep a pixel
of parallax motion while strafing; swaying grass and trees carry their small wind motion into the blur.

## NVIDIA Reflex, injected at the present (2026-10-12)

`Reflex=1` (overlay checkbox, dev remote `reflex on|off`, `reflex.*`, NVAPI from `tools/fetch_nvapi.ps1`, MIT,
statically linked): low-latency mode through `NvAPI_D3D_SetSleepMode`, `NvAPI_D3D_Sleep` right after each present
(ReShade's `finish_present`), markers around the present and a simulation start after the sleep. The add-on cannot
see where the game samples input or starts its frame, so this is the spot a mod can reach; built-in Reflex sleeps
right before the game's input sampling.

First test (dev, 4K at 50%, RR, ray tracing Maximum, GPU-bound at about 50 fps; G-Sync on, the control panel forces
V-Sync on). The driver confirmed low-latency mode on and saw the sleep calls (`reflex`: "game sleep seen"), but
PresentMon (10 s each, medians, twice):

| | frame time | `MsGPULatency` (CPU start to GPU start) | `MsCPUBusy` |
| --- | --- | --- | --- |
| off | 19.76-19.83 ms | 17.22-17.24 ms | 19.49-19.55 ms |
| on | 20.37-20.39 ms | 17.46-17.51 ms | 20.10-20.14 ms |

No latency gained and about 3% fewer frames. A working sleep would have moved most of the 17 ms from GPU latency into
CPU time. Either the game already waits on the GPU inside its own loop and submits most of a frame's work only at the
end of the CPU's work (then there is no queue to remove, and no Reflex would gain much), or the next frame starts on
another thread before the presenting thread returns (then the sleep is at the wrong spot). The dev build now reports
the sleep's actual duration and the driver's frame timeline (remote `reflexlat`, with `reflexlat markers on` for the
timeline while Reflex is off), with the frame's first `ExecuteCommandLists` as its render-submit start.

Diagnosis (same spot type, remote `reflexlat`, medians over the driver's last 64 frames; the frame's start is the
marker after the sleep, its first submission the first `ExecuteCommandLists` after that):

| | off | on |
| --- | --- | --- |
| sleep per frame | 0 ms | 8-9 ms (max ~10.7) |
| frame start to first submission | 6.0 ms | 6.0 ms |
| first submission to present | 12.8 ms | 4.3 ms |
| OS render queue | 29.4 ms | 21.2 ms |
| frame start to GPU end | 35.6 ms | 27.4 ms |
| GPU frame time | 19.0 ms | 19.6 ms |

Without Reflex the presenting thread already waits about 8.5 ms per frame between its first submission and the
present; with it, that wait moves into the sleep before the frame starts, and the frame's GPU work sits about 8 ms less
in the queue. PresentMon's CPU-start-to-GPU-start stays the same because it counts from the previous present, before
the sleep. Whether input gets 8 ms fresher depends on where the game reads it (not measured: an input hook would tell).
The user switched it live and noticed an improvement with it on. Cost about 3% frame rate.

## Water reflections at render scales below 1 (2026-10-19)

User report at night by a river (50%, RR): a fire's reflection in the water "in the wrong place", and the water
sparkled. Burst captures per mode at that spot (`capture` x8 per state): the orange blob and star-like sparkles were
in the water at 50% (RR and SR alike), fewer at 67%, gone at 100% and with the game's TAA (the region's mean luma
14.5 at 50%, 7.8 at 100%). The blob was the lit pillar left of the player, sampled at half its screen coordinates.

The chain (`tools/rdc_flow.py` on `er117_trees_f2056.rdc`; the scale from `er117_scale67_f2898.rdc`, no add-on):
- After the depth of field, `ScreenSpaceQuadScaleShader` / `SampleColor1` copies the frame (65090, full size) into a
  half-size R11G11B10 texture (65092). At 67% the engine draws it into the scene's share (viewport 1286x724 of
  1920x1080) and reads the source's share (`cbPostProcessCommon` `g_dynamicScreenPercentage` = 0.67 in the vertex
  shader; the pixel shader has no constants).
- The next frame, before the TAA, the water's SSR draws (`M[Water]*_FwdSsr`, `M[PlacidLake]_FwdSsr`) read it as
  `g_PrevFrameTexture` with the scene's percentages, write the reflection into a half-size target, and
  `GXSsrTexDownScale` / `GXSsrTexBlur2` blur it for the water's forward draw.
- The add-on corrected `SampleColor1` like every pass after the TAA (full viewport, percentages 1), so the copy held
  the whole view in the whole texture and the water read its top-left share: the top-left part of the screen.

Fix: `SampleColor1` keeps the engine's viewport (the share) and only gets the percentages set to 1, so it reads the
whole full-size frame into the share, the layout the water expects.

## Water reflections at the native size (2026-10-19, in game 2026-10-20)

With the reflection in the right place, the water at 50% was still much rougher than at native resolution with the
game's TAA: the engine traces the reflection in its half-size targets, and with dynamic resolution only in the
scene's share of them (at 4K and 50% 960x540 texels instead of 1920x1080). The add-on (`src/water_ssr.*`,
`WaterReflections=1`) keeps its own copies of the chain's textures, sized so the scene's share of them is the native
half size: T = min(2E, align32(ceil(E / p))) for an engine size E at percentage p.

- At `GXSsrConvertDepth` it runs its own depth pass from the full-size depth copy: the linear depth the rays march
  through and the depth buffer the water draws test against (the nearest of the covered texels, as the engine's 2x2
  downscale).
- The water's `*_FwdSsr` draws are drawn again into those textures (the game's own still run, because their depth
  writes feed later passes), the `GXSsrTexDownScale` / `GXSsrTexBlur2` draws are drawn there instead (blur offsets
  scaled to the larger mips, `mipLvF` - 1 on the blur texture, which has no top mip), and the water's lit forward
  draw (`FwdSdw`, t44) reads the add-on's reflection. `SampleColor1` fills its whole target and the water draws get
  `SC_DynamicResolution_SecondaryScreenPercentage.zw` = 1. Slots are overwritten in place in the game's per-draw
  descriptor ring (`tools/rdc_descslots.py`).

The first in-game run did nothing: the chain never started ("the depth parameters were not readable" every frame).
The depth pass needs `cbPerScene.g_vDepthComputeParam` (pixel b0, byte 272), and that buffer is a placed resource
in a default heap (GPU-only memory), so the add-on cannot map it. Every other constant buffer the chain reads or
edits (`cbMipGenerate`, the water draws' `cbSceneParam`, and the TAA's `CB_AA` and `cbPostProcessCommon` for
comparison) is in the upload heap (structured data of `er117_scale67_f2898.rdc`). `g_vDepthComputeParam` is the
projection's depth terms (scale, bias, 1 / bias, 0): -5.00679e-06, 0.0500673, 19.9731, 0 in that capture, where
`FC_MatrixProj` [10] and [11] hold the same, so the add-on now takes them from the `cbSceneParam` it reads at the
main camera's scene draws.

In game (4K, 50%, RR, the night river): the chain runs in 3840x2160 textures with a 1920x1080 share, 167 MB. The
user: "Reflection looks great now", "it's night and day" (no A/B needed). Cost at that spot: the add-on's passes
0.05 ms, the water's lit draw +0.14 ms (it reads the larger reflection); PresentMon GPU busy 13.2 -> 13.5 ms, 75.6 ->
74.0 fps. Whole-frame temporal noise (8-shot bursts, `tools/flicker.py`): 6.9 with and without, 9.7 with the game's
TAA at 100%.

The water then flickered while the user ran through it, and sometimes while standing still: "switching back and forth
between what it looks like now and what it looked like before" (native and engine reflection). The chain ran every
frame (2 water draws and 15 mip draws per chain, misses only at the start, nothing else in the log). Remote toggles at
one spot: with `ssr off` the flicker was gone, with `rr off` (super resolution) it stayed. The cause was the add-on's
own list handling. The hooks before the TAA (the half-depth note, the chain start, the mip draws, the water draws and
the lit draws) only ran in lists not marked for the corrections after the TAA, and a list decided at submission (a
kind seen on both sides of the TAA, recorded with predicated draws) is marked. About one such list per frame, nearly
all landing before the TAA. A list's kind is its first draw (pipeline and target), and the water's lit draws
sometimes record in a list that starts with a particle effect of such a kind, so that frame's water read the
engine's reflection. With remote `dual off` (those lists back to the majority rule) the flicker was gone, and a flame
glitched once, as expected without the predicates. The water hooks now also run in lists decided at submission
(`BeforeTaaList`). The add-on's own draws there are not predicated, and the water draws' constant edit is written
at once (only the corrections after the TAA wait for the submission). `ssr` counts the lit draws redirected in such
lists: 612 in the first seconds after such lists started (about 25 s after loading in). The user, at the same spot
and running through the water: "water is great now".

## The game update to App Ver. 1.17.2 (`eldenring.exe` 2.7.2.0, 2026-10-20)

Steam replaced `eldenring.exe`, `regulation.bin` and parts of `Data0`/`Data3`. The shaders the add-on logs at
startup have the same sizes (245 material pixel shaders), and the resolution scale's code pattern still matches once,
but `GXBS::GXAntiAliasingFilter`'s vtable moved from 0x142F242B8 to 0x142F26558, and 0.2.0 had it hard-coded: while
upscaling, the jitter stayed at the game's 8 positions and DLSS fell back to the scene constants' jitter, silently.
The add-on now finds the vtable through the RTTI (type descriptor `.?AVGXAntiAliasingFilter@GXBS@@`, the complete
object locator that points to it, the vtable whose slot -1 points to the locator); in game: "1 TAA filter(s) found
in 1 search(es) (vtable +0x2F26558), 32 jitter phases". `erdlss_regressions --exe <eldenring.exe>` checks both
lookups on a file (2.7.1.0: +0x2F242B8, 2.7.2.0: +0x2F26558).

## Anisotropic filtering (2026-10-21)

Checked at the user's request: `tools/rdc_samplers.py` on `er117_trees_f2056.rdc` (the material draws, events
56780-64878) shows the materials' samplers s0-s2 as anisotropic with `maxAnisotropy` 16; the others are point samplers
(lookups) and trilinear ones. The game already filters at 16x with the user's settings, so there is nothing to add.
Below a render scale of 1 the add-on only moves the material samplers' mip bias (`mip bias -2.00 on 19 samplers`).

## DLSS Frame Generation (2026-10-21)

`FrameGeneration=0|2-6|-1` (overlay "Frame generation", dev remote `fg [0|2-6|dynamic]`, `frame_generation.*`): DLSS-G
through NVIDIA Streamline 2.14.16 (`tools/fetch_streamline.ps1`; the signed `sl.interposer.dll`, `sl.common.dll`,
`sl.dlss_g.dll`, `sl.reflex.dll`, `sl.pcl.dll` and `nvngx_dlssg.dll` ship next to the add-on). DLSS-G is only offered
through Streamline, and Streamline has to own the swap chain: its DXGI proxy creates the real one, and its Present runs
the generation and shows the generated frames before the game's own.

How it fits under ReShade:
- At `init_device` (inside the game's `D3D12CreateDevice`, before any queue or swap chain exists) the add-on loads
  Streamline in manual-hooking mode and patches three slots of the native vtables beneath ReShade's proxies:
  `ID3D12Device::CreateCommandQueue` and `IDXGIFactory::CreateSwapChain` / `CreateSwapChainForHwnd`. Only calls from
  ReShade's module (by return address) are routed, so ReShade's proxies stay on top of Streamline's: the queue is
  created through Streamline's device proxy and ReShade keeps the native one (the add-on maps it back), and the swap
  chain is created through Streamline's factory proxy, which ReShade then wraps.
- Streamline's Reflex replaces the add-on's NVAPI Reflex while Streamline runs (DLSS-G requires it; `Reflex` maps to its
  low-latency mode, which is on whatever the setting while frames are generated).
- Inputs per frame, tagged on the game's command lists. At the TAA: the depth and the add-on's motion texture (with the
  NPC, wind and object-blur motion), the scene's share of them as the extent, `mvecScale` (-in_height / in_width, -1),
  the jitter, and the camera from `cbSceneParam` (`VC_MatrixViewProj` @384, `SC_PrevCameraPos` @448,
  `VC_PrevMatrixViewProj` @464, which carries this frame's jitter; column-major for row vectors, relative to the
  camera's position). At the game's UI composite: the frame without its UI and the UI's alpha.
- The UI composite (`GXSimple_BlendUI_SDR2SDR_F`, in HDR `GXSimple_BlendUI_F`, one draw into the swap chain's image) computes
  `UIScene.a * HDRScene + UIScene.rgb`, with `UIScene` an R8G8B8A8_UNORM layer at the output size whose alpha is how
  much of the scene shows through. At that draw the add-on stores the UI layer, makes DLSS-G's UI alpha (1 -
  `UIScene.a`, `ui_alpha.hlsl`), clears the layer to "no UI" (0, 0, 0, 1), draws the composite into its own target (the
  HUD-less image, in the composite's format), puts the layer back and lets the game's draw run. With
  `enableUserInterfaceRecomposition` DLSS-G generates from the HUD-less image and lays the UI over the generated frames.
  One capture per frame (the first composite).

Learned on the way with `tools/fg_smoke` (a window with a turning camera and a UI box, Streamline set up exactly like
the add-on's, DLSS super resolution beside it):
- DLSS-G generates only for the focused window (`sl.log`: "DLSS-G disabled: window not focused").
- `numFramesActuallyPresented` in DLSS-G's state is the number of frames shown for the last present (the rendered one
  plus the generated ones), not a count since the last query.
- Two NGX starts in one process (Streamline's for DLSS-G, the add-on's own for DLSS) share the feature DLL folder of the
  first. With separate folders the second's feature was "not available", in either order; with `nvngx_dlssg.dll` next
  to `nvngx_dlss.dll` in the add-on's folder both work.
- On the RTX 5070 Ti (driver 617.42) DLSS-G goes up to 6x (`numFramesToGenerateMax` 5) and supports dynamic
  multi-frame generation. It needs hardware-accelerated GPU scheduling.
- One-time Streamline warnings at the first frames, harmless: "Invalid backbuffer resource extent", "unsupported
  alignment ... overridden to 0", "slDLSSGGetState must be synchronized with the present thread".

In game (the castle courtyard below; 4K, 50%, RR, ray tracing Maximum, UnlockTheFps at 237): Streamline started before
the add-on's NGX, "the game's swap chain was created through Streamline (CreateSwapChain)", "capturing the UI at
3840x2160", and DLSS-G generated with every frame's inputs (`inputs in the last 30 frames: scene 30, UI 30`, status
0x0). PresentMon, 5 s per mode at one spot (`ab_capture.ps1 -Round fg`):

| | presents per second | rendered per second | GPU per rendered frame | display interval (sd) | present to display |
| --- | --- | --- | --- | --- | --- |
| off | 51.9 | 52.1 | 19.2 ms | 19.26 ms (0.39) | 16.8 ms |
| 2x | 91.3 | 45.7 | 21.8 ms | 10.94 ms (0.32) | 24.8 ms |
| 3x | 129.4 | 43.1 | 23.2 ms | 7.73 ms (0.42) | 26.2 ms |
| 4x | 163.4 | 40.8 | 24.5 ms | 6.12 ms (0.39) | 28.2 ms |

Every present reached the screen, evenly spaced. Generation costs about 2.6 ms per rendered frame at 2x and 1.3-1.4 ms
for each further frame, so the rendered rate drops 12-22%. The user played at 2x, 3x and 4x: "working correctly"; they
prefer 2x to off and to the higher multipliers. Distant enemies animate at a reduced rate, as in the base game. With
the courtyard fix below (about 70 fps rendered there) they prefer it off: "frame gen is working as intended", a
personal preference.

## The castle courtyard: 52 fps (2026-10-21)

The user's slow spot: a castle courtyard with many soldiers in view (4K, 50%, RR, ray tracing Maximum). `ab_capture.ps1
-Round perf` (5 s each, frame generation off, one thing off at a time):

| | fps | GPU busy |
| --- | --- | --- |
| everyday settings | 51.8 | 19.2 ms |
| the game's shadow ray generation (`rtgen 0`) | 50.8 | 19.6 ms |
| super resolution instead of RR | 56.1 | 17.8 ms |
| water reflections off | 51.9 | 19.2 ms |
| tree wind off | 52.6 | 18.9 ms |
| wind motion off | 53.7 | 18.5 ms |
| NPC motion off | 72.9 | 13.7 ms |
| object blur off | 51.6 | 19.3 ms |
| Reflex off | 51.6 | 19.3 ms |
| render scale 0.33 | 59.0 | 16.8 ms |
| the game's TAA at full size | 46.7 | 21.4 ms |

The GPU profile (60 frames, `tools/gpu_profile.py`): the NPC patches took 5.32 ms of the frame's 18.85 ms, more than
Ray Reconstruction (3.93 ms), the full-screen passes (2.23), the G-buffer (2.17) and the ray-tracing scene build
(1.57). `npc`: 300 draws per frame in 6 patch submissions, 17 bone windows, 344 instances patched, 342 of them matched
to last frame.

`SkinMotion::SubmitJobs` recorded each draw's patch as its own dispatch (a 64-thread group per instance, the table
lookup in one thread) followed by a UAV barrier, so the GPU ran 300 lookups one after another, each a chain of
dependent memory reads and atomics: about 18 us each. Now all lookups of a submission run together and write their
results to a list (the instance's first bone in the window, the most bones to write, last frame's match), and after one
barrier a pass per bone window (`Resolve`) copies the window to the store and writes its previous-pose copy. A bone
belongs to the drawn character with the greatest first bone at or below it, since the game lays a model's characters
out one after another. That no longer depends on the order of the draws: before, each patch wrote from its character's
first bone to the end of the window, and the last patch in draw order won.

After the change, at the same spot (`-Round perf` and `-Round fg` again, one after the other):

| | before | after |
| --- | --- | --- |
| everyday settings | 51.8 fps | 69.9-71.2 fps (GPU 14.0-14.2 ms) |
| NPC motion off | 72.9 | 74.3 |
| super resolution instead of RR | 56.1 | 80.4 |
| render scale 0.33 | 59.0 | 86.5 |
| the game's TAA at full size | 46.7 | 64.5 |
| NPC patches (GPU profile) | 5.32 ms | 0.14 ms, 0.20 ms with the race fixes below (8 submissions) |

With frame generation, presents per second (rendered): off 71.2 (present to display 11.9 ms), 2x 120.0 (60.0; display
interval sd 0.40 ms, present to display 18.0 ms), 3x 167.7 (55.8), 4x 208.4 (51.9). The 2x rate is not a cap: 14.0 ms
plus the 2.6 ms of generation make 60 fps, and 3x and 4x fit the same cost per generated frame.

With `npctest 0.3` (every previous pose shifted 0.3 m) and the camera still, 75-80% of the other characters' pixels
(stencil class 2) read more than 5 px of motion, as before the change; the rest are one-pixel silhouette edges.

Running the lookups together opened two races in the table:
- A slot just claimed by one lookup still held the part and position of its entry from two frames ago until the
  claimer wrote its own. Another lookup of the same part that met the slot in between could take it for a duplicate of
  itself and insert nothing, so the next frame that character matched a neighbor within `npcdist` (2 m). In game,
  distant soldiers about 1.5 m apart jumped by about 60 px for one frame in the motion texture now and then (`mv` dumps
  with the camera still), and the jumps went away at `npcdist 0.3`. Clearing whole slots in `Clear` ended them in game
  (none in 32 frames; 393.2 of 393.5 characters matched per frame).
- A GPU test made for this (`erdlss_regressions --npc`: 16 characters of two mesh parts on a grid 1.5 m apart, 12
  frames, the draws and the bone pool shuffled every frame, each character's previous pose checked bone by bone) still
  failed 14 of 25 runs: a lookup could also read a position that was half written. Now the claim word is the entry's
  key, a hash of its part and position written in the one atomic operation, and a duplicate is recognized by the claim
  alone; `Clear` empties only the claims again. 40 of 40 runs pass. In game at the courtyard: 385 characters patched
  and 385 matched per frame, and a 16-frame `mv` dump with the camera still showed no jumps, only the base game's
  reduced-rate animation of two distant soldiers (1-2 px every fifth frame).

## The tree wind patches stalled the G-buffer (2026-10-21)

In a Limgrave forest (4K, 50%, RR, frame generation off; `ab_capture.ps1 -Round treebatch`): 180 tree draws and 112
wind patches per frame. Each patch (`RecordTreeWind`) was a compute dispatch between the game's G-buffer draws, with a
UAV barrier and two ring transitions around it, so the GPU drained its graphics work about 110 times per frame. The
patches now run like the NPC lookups (`src/pre_lists.*`, shared by both): a draw records its job, and when the game
submits the command list the add-on first submits a list of its own on the same queue with all of that list's
patches, without barriers between them. The copies decay to the common state after that submission and are promoted
to constant buffers in the game's list. Two patches adding the same tree at once can leave a duplicate table entry,
which is harmless: entries match exactly (position and shader), and both hold the same wind.

| | fps | GPU busy |
| --- | --- | --- |
| patches before their lists (two runs) | 48.8, 48.5 | 20.4, 20.5 ms |
| inline, as before (`treebatch off`) | 45.6 | 21.9 ms |
| trees off | 49.7 | 20.0 ms |

GPU profile: the G-buffer lists went from 4.61 to 3.13 ms, and the patches' own lists take 0.14 ms (4.8 submissions
per frame). The copies take about 0.2 MB per frame of the 8 MB ring.

Whether the patches are still right when they run before the list:
- The order on the GPU (from the profile): the game submits a frame's lists from the shadow maps to the HUD together,
  and the add-on's lists run right before them, after the previous frame's TAA, where the table's frame counter
  advances.
- Comparing 8-frame motion dumps taken seconds apart misled: the canopy moved about 1.5 times as much in the two dumps
  with the patches before their lists as in the inline one between them (distant trees 2.5-3 times), but the wind
  gusts that much: within one dump the canopy's motion grew 1.6 times in 8 frames. Distant trees seem to get new wind
  only every fourth or fifth frame (one-frame bursts of motion in both placements), like distant enemies' animation.
- `treebatch verify` checks every patch at its draw (`Verify` in `tree_wind.hlsl`: the copy recomputed from the draw's
  inputs as they are at the draw, and this frame's table entry against the draw's wind). Over 140 frames, 48,000
  trees, 99.8% of them with last frame's entry: no copy or entry differed and no tree was missing.
  `erdlss_regressions --trees` covers `Verify` too: it must count a wind value and a tree position changed between
  the patches and the draws.
- `treebatch alternate` places the patches before their lists in odd frames and inline in even ones, and the dump's
  `.txt` files name each frame's placement. Two 16-frame dumps (`ab_capture.ps1 -Round treecheck`,
  `tools/tree_alternate.py`): canopy motion inline / before their lists 1.001, from neighboring frames (0.989-1.007).

## Particles under upscaling (2026-10-23)

The Nexus report (light particles under upscaling briefly move the wrong way and snap back; dense embers after the
Erdtree burns) got a repro without an endgame save: breaking a Living Jar looked wrong at 50% and fine with F9 (the
game's TAA) and at 100% (DLAA). Two causes, both after the TAA:

- **List kinds on a new side.** The engine records its post-processing and particle lists in parallel, and the add-on
  learns per list kind (first pipeline and target) whether it comes before or after the TAA. A kind's first frames on
  a side it had not been seen on were drawn with the wrong correction: uncorrected after the TAA (the effect at its
  render-size place, toward the top-left) or corrected before it. The release build's counters (`dualinfo`; the
  everyday install answers the remote too) showed 202 lists uncorrected after the TAA and 420 corrected before it in
  the first 11 minutes of a session (lists counted while DLSS was off inflated the first number until now). At the
  jar, a burst of new particle kinds (`GXFfxtessellate*`) drew uncorrected for a frame each. Now every list that may
  be corrected is decided at submission (recorded twice under a GPU predicate, as the kinds seen on both sides already
  were): kinds not seen yet, kinds seen only after the TAA, and particle lists seen only before it (`g_dual_rule` 3;
  remote `dualrule 0-3`, `surprises`). Lists on the unexpected side since: one, at the first upscaled frame of a
  session. About 8 lists and 90 draws per frame are recorded twice.
- **The screen copy's rectangle.** That alone did not fix the jar. A burst capture at the break (remote `burst 16
  radialBlur`: the TAA's inputs and the final image of 16 frames from the first draw of a pipeline whose name contains
  the pattern) showed a box of a brighter, blurred copy of another part of the screen with hard edges (horizontal
  streaks at night). The jar's `GXFfxradialBlur` reads the screen copy inside `g_resolveRectUV` (PSCommonBuffer byte
  16), given in the scene's share, like the heat distortion fixed on 2026-10-10, but only names containing
  "distortion" were corrected. Values at the break: rectangle (0.112, 0.0002)-(0.381, 0.472), UV scale (0.5, 0.5, 1,
  1). Now every particle pipeline gets the correction while its UV scale shows the share, if the rectangle lies
  inside the share (`prect on|off`). In game it applied to `GXFfxdistortionSoftBump`, `GXFfxdistortionBump`,
  `GXFfxradialBlur` and `GXFfxbumpDistorsionTexture`, a full-screen distortion the name check had missed (the game
  spells it "Distorsion"). User: "pot break looks good, looked around at other effects too and it seems good".

A scan of the particle pipelines' constant buffers (b0-b3, vertex and pixel, at each pipeline's first draws) for the
render size and its reciprocal found 128 places in 47 pipelines, and 0.4.1 to 0.4.4 set them to the output size. Most were
not theirs: the shaders do not read those registers (next section). 0.4.5 dropped the scan. The vertex shaders that do read b0
(point sprites, distortion, radial blur and a few plain textures) still get the two screen sizes at bytes 208 and 608. A tessellated
effect's vertex shader reads no constants at all; its domain shader has a b0 of its own, which was never corrected. No fault was
seen from that, and it is the place to look if smoke or sparks are ever lit from the wrong side of the screen.

## A register the shader does not read is not its own (2026-12-21, fixed in 0.4.5)

The game binds one descriptor table with a slot for every register and leaves the slots a shader does not declare as they
were. `BoundConstantRange` and `BoundResource` find those too: memory and textures of some earlier pass. Until 0.4.4 the
corrections after the TAA edited them whenever the values looked right. For lists decided at submission, which since 0.4.1 is
nearly every list after the TAA, the new values were also written later without a second look, and by then the game may have
given the memory to a pass the GPU has still to run.

- **What a shader reads** comes from its container (`src/shader_registers.hpp`): the `PSV0` part in DXIL, which all of the game's
  shaders are, or the declarations in DXBC. `passlog` prints it for each draw. `EditBoundConstants` leaves other registers alone.
- **A waiting edit** is written only over the values it was made for (`ApplyPendingEdit`). A problem report says how many were
  dropped: 0 of several hundred thousand in normal starts.
- **A material's b4** is `cbInstanceData`, matrices whose values can look like a screen share. It is never taken for
  `cbPostProcessCommon` any more.

No visible fault was traced to the blind write. In normal starts none of more than a million stored writes hit memory that had
changed hands. With the places the scan had found in one start with flickering light, about one per second did, none of them in
a lighting pass's own constants. That light had another cause (next section).

## The lighting of a frame (2026-12-21)

For reading problem reports, and for light that changes when it should not. All of it runs before the TAA.

- **Order.** The AO (`ScreenSpaceAO2_*`), the sun's cascaded shadow (`GXScreenSpaceCascadedShadow_*`), both in one mask
  (`GXRend_CompositeShadowMask`, with ray tracing `GXRend_CompositeSeparatedShadowMaskBlendPass1` and `2`), the environment-map
  zones (`GXEnvMapRegion[Stencil]`, `[Box]`), `GXLightDeferredAO` (their light times the mask), the sun
  (`GXLightAcc_DDirLightShadowed1`), lamps (`GXLightAcc_*`, or `GXLightOrganize8` and `GXRend_TileBasedLighting`), then
  `GXLightCmbAlbedo` and `GXLightComposite`.
- **Textures.** `GXLightDeferredAO`: t0 normals, t1 depth, t3 and t4 G-buffer, t6 and t7 the zones' diffuse and mirrored light,
  t32 the mask. `GXLightComposite`: t6 and t7 the finished diffuse and mirrored light. The mask's red is the ambient occlusion,
  green a second, faint one, blue always 1 and alpha the sun's shadow. A problem report has a small picture of each.
- **Zones.** `[Stencil]` marks a zone's pixels with its rank (0x10 is the finest, 0x17 the coarsest) and `[Box]` lights them, coarse
  zones first: about 7 marks and 18 boxes a frame, nearly all indexed draws. The variants (`[DiffSpc]`, `[Diff]`, `[DiffSpcPcc]`,
  with `[Lerp]` or `[LerpDiff]`) differ in what they blend. The game swaps their pipelines (front or back faces, with or without
  the depth test) as the camera moves.
  - b3 is `CB_ENVMAP_REGION`, 576 bytes: world matrix at 0, its inverse at 64, size 128, colour scale 144, soft edge 148 and 152,
    fade rate 320, diffuse scale 324, the blend between two times of day 416 (`g_envMapInterpRatio`). b8 is `cbSceneParam`.
  - t0 normals, t1 depth, t3 G-buffer, t25 the mirrored cube, t27 to t30 the irradiance volume (four textures of 64 x 64 x 64), t31 to
    t34 the same for the second time of day. The volume's brightness scales the mirrored light too, so both go wrong together.
  - A `[LerpDiff]` zone's cube is blended between two times of day in every frame by `GXEnvMapRegion_CopyCubeToCubeLerp`
    (b0: 128, the blend weight, 5, 0).

### Light that drops out for a few frames (worked around in 0.4.5)

Some seconds after loading, the light of the zone around the camera comes out black with a hard edge, or 1.4 to 3.2 stops too dark,
strongest near the camera. Each drop lasts 1 to 36 frames and several can follow within a second or two. Seen at the chapel door
outside the Stranded Graveyard (zone centre (-3, 1.5, 94), half size 129.5 m), 3 to 7 seconds after loading, on an RTX 5070 Ti with
driver 621.47.

- **The game does it by itself.** 1 of 3 starts without ReShade and the add-on showed it.
- **It comes in stretches.** At 4K and 50% with ray tracing, RR, FG and the workaround off, it came in 15 of 17 starts within 70
  minutes and in 1 of 10 in the next 40, with the same save and settings. What starts and ends such a stretch is not known; eight busy
  processes beside the game did not bring it back. At 67% it came in 2 of about 24 starts.
- **One draw is wrong although its inputs are right:** the zone's `[Box][DiffSpc][LerpDiff]` draw. In recorded drops its constants,
  every cell of its eight volumes, the cube, normals, depth, stencil, G-buffer, samplers, pipeline, targets and the order of the
  draws were as in the good frames. A pipeline finished late, the recording thread, leftover bytes in its constants and reused
  constant memory were ruled out. That leaves something between the game and the graphics card, such as the driver or a missing
  cache flush. Which one is not known.
- **The workaround** (`LightZoneFix=1`, `ZoneDraw` in `src/addon.cpp`) puts each `[Box]` draw inside an occlusion query of its own
  and never reads the result. 0 of 20 starts with it showed the drop: 9 mixed in among the 17 above and 11 after them. The picture
  is the same, and no cost could be measured: all zone draws together take 0.10 ms at 4K and 50% with and without it.
- **A long form, seen once:** 64 switches in 20 seconds, same place and same zone. It never came back, so the workaround has not
  been tested against it.
- **In a report** the two pictures of surrounding light drop with the finished picture while the zone's constants stay the same, and
  `tools/light_watch.py` names the surrounding light at each flip. The first flip after a load is the loading screen going away.

## Fading by pattern (changed in 0.4.6)

2026-12-22. Below 100% far trees showed combs and slanted lines about 4 pixels apart, and a tree that faded in front of the camera a
screen-door pattern.

- **What the game does.** It fades without blending. The pixel shader throws a pixel away where the object's strength is below the
  texel of `g_DitherTexture` (t38, 8x8, A8_UNORM, alpha x 0.99 + 0.01) at that place of the screen. The strength is
  `ditherFadeAlpha` in `cbInstanceData` (distant grass, trees that turn into flat pictures) or follows from the distance to the
  camera (`FC_CameraFadeParam` in `cbMatDynParam`). The sun's shadow hands over between its cascades by the same texture
  (`g_ScreenDitherTexture`).
- **Two textures in turn.** The passes with colour targets read a pattern in one frame (first row 0 64 226 161 8 72 234 170) and its
  inverse, 255 minus it, in the next. The shadow maps read a third one, always the same (0 129 32 161 8 137 40 170).
- **Why DLSS shows it.** The jitter changes to the other half of the render pixel, sideways, in every frame, and every cycle has an
  even number of positions. At 50% an output pixel is half a render pixel wide. So it gets its samples in every second frame, always
  with the same one of the two textures, and keeps one threshold for good. At 100% it sees both.
- **What the add-on does** (`SmoothFades`, `src/fade_pattern.hpp`). Before the frame's first list that reads the pattern, both
  textures get the same new content: every threshold moves on by about 0.42 of the range, and after two rounds of the jitter it has
  gone evenly through all of it. The textures are found by what is in them: the one bound to a draw is read back once, and only
  those that hold one of the game's two patterns are ever written. With DLSS off they get their own content back.
- **Measured** with `tools/dlss_bench/dlss_replay`, a half-faded picture through the real models. Flicker, the same slightly
  blurred, and the error of the still picture, in 1/100 stops:

  | Render size, model, positions | The game's pair | One of the two moving | Both moving |
  | --- | --- | --- | --- |
  | 33%, L, 12 | 1.67, 1.12, 28.6 | 3.67, 1.75, 24.6 | 1.77, 0.93, 16.5 |
  | 50%, M, 12 | 1.07, 0.76, 19.3 | 2.21, 0.89, 16.7 | 1.71, 0.76, 12.4 |
  | 50%, K, 16 | 1.37, 0.49, 42.4 | 3.77, 0.90, 33.3 | 5.23, 1.16, 13.4 |
  | 67%, K, 18 | 1.69, 0.36, 25.2 | 3.93, 0.71, 20.0 | 5.16, 0.88, 8.7 |
  | 100%, K, 8 | 0.53, 0.11, 18.3 | 1.36, 0.23, 19.6 | 0.95, 0.21, 4.8 |

  Going through the range in one round of the jitter flickers less with K but leaves more of it standing (at 67% 1.90, 0.44, 19.8).
- **In the game** the lines are gone at 33, 50, 58 and 67%, and a tree in front of the camera looks half-transparent with SR and with
  RR. With SR it also flickers less (37 to 42% of its blocks against 53%), with RR as before. No cost could be measured: the GPU
  needs 9.85 ms a frame at 50% against 9.84 without, and 11.96 against 12.02 ms at 100%.
- **A wrong turn.** The first version moved only one texture. A list of the textures at t38 had been cut off after 60 of its 145
  lines, so the inverse went unseen, and most of the lines disappeared anyway.

## The order of the jitter (changed in 0.4.6)

2026-12-22. At 50% the grass and ground 65 to 130 m away shimmered in patches, three times a second.

- **Cause.** 94 frames a second through 32 positions is 2.9 Hz, and the rate follows the number of positions (18 give 5 Hz). Thin
  detail is hit by some positions and missed by others. DLSS evens that out as far back as it remembers: M and L about 12 frames, K
  and J 16 and more. In a longer cycle it knows only the latest part, and the picture goes up and down with the cycle. Soft
  shadow edges looked like the cause at first, but the patches lie in fully lit ground. NVIDIA's 8 x (output / render size)^2
  positions give 32 at 50% and 72 at 33%, just where its models are M and L.
- **More positions draw still detail truer**, so the number should be as high as the model can hold, and evenly spread. With the
  real models on frames of the game, flicker, the same slightly blurred, and the error of the still picture in 1/100 stops:

  | | 8 | 12 slanted | 4x4 grid | 6x4 grid | First 32 |
  | --- | --- | --- | --- | --- | --- |
  | 50%, M | 0.44, 0.16, 15.1 | **0.71, 0.27, 12.8** | 1.06, 0.47, 12.1 | | 2.34, 1.11, 10.6 |
  | 50%, K | | 0.38, 0.10, 12.4 | **0.17, 0.08, 11.3** | 1.26, 0.37, 10.2 | 2.11, 0.65, 10.9 |

  | | 12 slanted | 4x4 | 6x3 | 6x4 | Before |
  | --- | --- | --- | --- | --- | --- |
  | 33%, L | **0.60, 0.29, 18.2** | | | | 2.63, 1.40, 14.0 |
  | 33%, K | | | | **0.47, 0.29, 15.1** | 2.31, 0.91, 13.0 |
  | 58%, K | | | | **2.07, 0.76, 13.7** | 2.10, 0.79, 14.6 |
  | 67%, K | | | **0.90, 0.25, 10.2** | | 0.97, 0.26, 12.1 |
  | 77%, K | 0.75, 0.24, 17.4 | **1.32, 0.53, 14.7** | | 2.82, 1.37, 13.9 | 1.11, 0.45, 16.7 |
- **The rule** (`ChooseJitter` in `src/addon.cpp`, bold above): 12 slanted positions for M and L at any size. For the other models a
  6x3 grid at exactly two thirds, 6x4 below 45% and from 53% to two thirds, else 4x4. Native size keeps the game's 8. Ray
  Reconstruction keeps the first 32 to 64 of the series, which its guide asks for.
- **In the game**, chapel outside the Stranded Graveyard, 4K, ray tracing off. Share of pixels that visibly flicker on the ground
  about 135 m away and on the grass about 70 m away, medians of two to four recordings:

  | Render size, model | Before | 0.4.6 |
  | --- | --- | --- |
  | 33%, L | 16 and 38 | 0 and 7 |
  | 50%, M (two starts) | 24 and 33, 1.5 and 21 | 0 and 4, 0 and 2 |
  | 58%, K | 0 and 0 | 0 and 0 |
  | 67%, K | 0 and 0 | 0 and 0 |
  | 77%, K (windy) | 1 and 8 | 1 and 6 |

- **How the camera follows.** The position is Halton(counter + 1) of the TAA filter. The add-on sets the cycle to 2048 and writes the
  counter after every TAA (`src/taa_jitter.*`), with the numbers of the series' points nearest to the places it wants, at most 0.02
  render pixels off.
- **What DLSS is told.** The list with the TAA has no scene draws. While it is recorded, the offset can come from the counter or from
  the constants of the latest scene draw in another list. What the picture was drawn with shows once the lists are submitted, in the
  last scene list before the TAA's. In seven starts of the release, with walking, a fight, a death and its loading screen, the counter
  was right in 27,247 frames and wrong in 6, each at a change of the render scale, when the positions are swapped. The constants were
  a frame old in 1,122, most of them in the first seconds after loading. Up to 0.4.5 DLSS was told the constants until the filter was
  found, some three seconds after the first frame, and until both had agreed 60 times. At 100% without Ray Reconstruction the filter
  was never looked for. So the offset was wrong in 177 to 345 frames of the first seconds at 50% (six starts), and in 113 of the first
  1,266 at 100%. Now the counter counts from the first frame (`JitterCheck`). `jitterinfo` and the problem report say how often DLSS
  was told right. If a game update changes the counter's meaning, the constants take over after 60 frames.
- **Until the filter is found** the game goes through its own eight positions in order, so the one the last frame was drawn with tells
  the next. That was right in all 148 frames that needed it, and in all 3,239 of a build that never looks for the filter.
- **Finding the filter.** Several objects of its class exist from the start of the game, all off. The one that gets used comes on while
  the world loads. The search starts with the game, every second at first and later every five, and at once when a frame had to do
  without. It found the filter 0.1 to 7 seconds before the first frame, and up to 0.6 seconds after it when the game had been in the
  menu for longer. It reads only pages that are in memory (`QueryWorkingSetEx`): 5.4 GB in 0.6 to 0.8 seconds, on one thread of low
  priority. Up to 0.4.5 it read all 15 to 20 GB the game had reserved. Windows backs a page with real memory at the first read, and
  the game went from 6.1 GB in memory (at 100%, without the search) to 14.7 GB (at 50%).
- **Two thirds.** 0.67 of 3840 gave 2572 pixels, and the samples landed in other places in every output pixel. It now means two
  thirds: 2560, where every output pixel gets the same eight.
- **Repeat it** with `tools/dlss_bench/jitter_cycles.py` (steps in its README). Use the game's own frames: positions tuned on a
  smoother test picture promised more than they held.
