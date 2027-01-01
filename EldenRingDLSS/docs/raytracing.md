# Ray tracing: making it affordable, and DLSS Ray Reconstruction

The user's goal: make Elden Ring's ray tracing a practical option instead of an extremely expensive one. Upscaling
(stage 3) is the base for that. This note collects what is known and the plan (2026-10-10).

## Summonwater Village · native HDR grid

Track the fixed screen pattern and the report of uneven shadow motion separately. Compare
the [model sweeps](../tools/dlss_bench/README.md) with still HDR views at 4K, FG off.
In a development build, use `rrdump day` and run
`python tools/check_rr_pattern.py shots/day --check-control` (NumPy, OpenCV). The tool uses
the active input extent, the RR output before the copy back to the game, and the first presented
back buffer after the RR list was submitted. Use the reference bounds only for this scene and
format. Use a new capture name every time. Do not use presents from a burst as matched inputs.

Nine three-stage captures included D, E and F, day and night. The native HDR composite adds a
screen-position dither just before quantization. We confirmed the periods in the game's HDR
BlendUI shader. They correspond to the phase of (171 × x + 231 × y) modulo 107, 97 and 67 for
the three channels. Measure the first harmonic in low-detail pixels after subtracting a local
blur. In both linear stages it was under 0.0023 of the residual standard deviation. The final
PQ signal showed 0.295–0.320 of a 10-bit code, consistent with a sawtooth one code high.
A separate TAA capture with the mod's DLSS and rays disabled also contained the pattern.
Keep the dither to limit banding. This is evidence for the measured grid alone.

A 2,400-frame interval showed 141.2 geometry refits per frame, zero skipped, one TLAS build and
two ray dispatches per frame. Two 192-frame clips of a 112×53 shadow patch had no identical
successive samples and no RMS step over 2.5 times that clip's median. Several of the largest
changes in late clips aligned with rain streaks. Weather and time changed during testing and
desktop clips cannot prove the game updates each light smoothly. For another report, match the
time, weather, camera and shadow edge. Check a dry, static surface as a control and compare the
raw visibility against the corresponding RR output before changing history or ray counts.

### Shadow edge follow-up

The water ripples even if a shadow holds still. Check edge position as well as whole-patch
brightness. At 4K HDR and RR F, track horizontal profiles in the 140×38 area at (1080, 1384).
Keep clear rows spanning both dark and lit water. Interpolate coverage through the middle 40%
of the light range. For each interval take the absolute value of the median signed shift across
those rows. A one-pixel offset of the measurement window on these profiles returned one pixel.

| Mode | Samples per clip | Rows A / B | 95th percentile A / B (px) | Max A / B (px) |
| --- | ---: | ---: | ---: | ---: |
| Native | 192 | 36 / 33 | 0.180 / 0.214 | 0.303 / 0.374 |
| Quality | 240 | 35 / 32 | 0.125 / 0.135 | 0.190 / 0.278 |
| Performance | 272 | 35 / 33 | 0.122 / 0.105 | 0.172 / 0.228 |

With fixed brightness references for each clip instead of local estimates per sample, the
largest step across all six was 0.402 px. This limits the amount of coherent, sustained edge
movement seen at this spot. It would miss a change confined to a small section, or a shadow
that paused. Rates and weather differed. Do not use the table to rank modes for stability.

## 0.4.3 verification · 2026-12-20

This section supersedes the older experiments below. The add-on no longer skips skinned or vegetation animation
or acceleration structure refits for performance. With ray tracing off it never throttled the rasterized trees.
WindTreeDistance only changes how much tree wind contributes to motion vectors. It defaults to unlimited range.

### Feeding Ray Reconstruction

Checked against the [NVIDIA DLSS 310.9.16 RR guide](https://github.com/NVIDIA/DLSS/blob/v310.9.16/doc/DLSS-RR%20Integration%20Guide.pdf).
SR and RR have distinct NGX parameter blocks and optimal-settings callbacks. RR accepts one fixed input size at a
time, including the game's rounding. Its viewport is the active top-left subrect of the larger surfaces.
Use the linear scene before tonemapping with reversed hardware depth and at least 32 jitter positions. Leave
the SR exposure settings and current-colour mask out of RR. The game has no ray-traced reflections here.

- Copy hardware depth from the light pass alongside world normals, packed linear roughness and linear diffuse
  and specular albedo. Later forward draws changed 301,578 of 8,294,400 depth values in one DLAA capture.
  That is a real mismatch, although the two distant trees had matching depths. It cannot by itself explain their noise.
- A CPU Present counter can change between recording the light and TAA lists. Track the actual order in the
  queue. Two consecutive matching light/TAA pairs prime a view. A mismatched submission is detected after
  recording and invalidates history for the next frame. Check the `ordered` and `missing` totals in `rr`.
- `rrdump name` captures the six inputs, the later TAA depth for comparison and, when enabled, the
  responsivity mask with its coverage and stencil. Run `python tools/check_rr_inputs.py shots/name --require-hint`
  on a view with visible trees. Omit the option for an ordinary guide check. This needs NumPy.
- In a camera pan, capture `mv 10 pan` and run `python tools/check_rr_motion.py shots/pan 2572 1448` with
  the render size from `rr`. This uses OpenCV and NumPy. Across nine pairs per size, median absolute log2 green
  reprojection error was 0.097 / 0.107 / 0.115 at native / 67% / 50%, versus 0.266 / 0.273 / 0.261 with
  zero motion. Multiplying by negative render height on both axes beat the opposite direction and ±10% scaling.

### Slow foliage

`RrFoliageStability` is the strength of a signed R16_FLOAT hint for RR preset F (the 310.9.16 default).
The extra R8 target of the wind resolve marks visible fragments by depth. Intersect that with stencil class 3,
which by itself would include stone. Fade the hint from −1 to 0 between 0.15 and 1.35 render pixels of motion.
The other pixels receive zero. The optional pass has no separate colour history. The add-on keeps the normal
motion resolve and ordinary RR if it cannot create the additional targets. Compare `rrhint 0` and `rrhint 1`.

Single-machine measurements at Summonwater Village, 3840×2160 HDR, RTX 5070 Ti, RT Maximum, Frame Generation
off. Full vegetation updates throughout. Two seven-second runs at each setting in on/off/off/on order per size.
Each run was paired with a 72-frame desktop crop. For FPS, divide 1,000 by the mean positive PresentMon
`MsBetweenPresents` in each run, then average the two rates before rounding. For the two tree columns,
take log2 of linear luminance plus 0.008 and subtract a 5×5 Gaussian blur (σ = 0.85 pixels). At each pixel
take the standard deviation of the temporal second differences divided by √6. Find the 90th percentile over
the crop and average the two runs per setting. The reduction is 100 × (1 − on/off). This counts some real
movement as well as shimmer.

| Render size | FPS off | FPS on | Tree by arch | Tree against sky |
| --- | ---: | ---: | ---: | ---: |
| 3840×2160 | 33.50 | 33.44 | 18.95% | 15.83% |
| 2572×1448 | 49.61 | 49.52 | 14.46% | 6.64% |
| 1920×1080 | 61.46 | 61.19 | 29.80% | 21.68% |

At 1920×1080 both runs with the hint measured lower than either run without it at both trees. At native
the two ranges overlapped at the arch, and at 2572×1448 they overlapped against the sky. The decimals
make the calculation reproducible. Two short runs cannot establish that precision across weather or scenes.
Spatial high-pass magnitude fell by up to 6%. Lighting and weather matter. A later rain
sequence showed no consistent improvement in the upper tail at the arch. In a separate comparison with the
previous refit policy, full updates added about 2.3 ms per rendered frame. The cost varies with the scene.

## Elden Ring's ray tracing

Patch 1.09 (March 2023) added ray-traced **shadows and ambient occlusion**, no reflections. FromSoftware's notes warn
of large frame-rate drops and recommend 1080p; reviews found a small visual gain (mostly vegetation shadows outdoors,
AO on rocks and cliffs) for a severe cost, with no upscaler to offset it. Settings: off, low, medium, high, maximum.

### How it works (RenderDoc, 2026-10-10)

Captures `er117_rtmax_scale100_f7202.rdc` and `er117_rtmax_scale50_f9082.rdc` (ray tracing Maximum, night, open
field with grass and trees; the second with the engine scale set to 0.5 through `tools/mem.py`, no add-on).
`tools/rdc_rt.py` lists every action with shader names and the ray tracing calls' parameters. Per frame:

1. About 400 compute dispatches re-animate the moving geometry for the ray tracing scene: SpeedTree trees
   (`SpeedTree_*_Animation`, about 300), grass and bushes (`M[AMSN_V]_Vesitation_Animation`, `..._Edge_`, `[Ov_N]`)
   and skinned characters (`C[...]_Animation_Skin`, `P[ChrCustomize]...`). The rasterizer animates in its vertex
   shaders as before; these copies exist for the acceleration structures.
2. 197 bottom-level acceleration structure refits (`PERFORM_UPDATE | ALLOW_UPDATE | PREFER_FAST_BUILD`), at least
   635k triangles, each after the animation dispatches of its object (groups of 1-3 dispatches, then the refit,
   in one command list).
3. One top-level build (`PREFER_FAST_TRACE`, about 300-320 instances: the ray tracing scene is the area around the
   player, not the whole view distance).
4. Two `DispatchRays` (DXR pipelines with hit groups, 650 hit records): 1920x1080 and 3840x2160 at native,
   960x540 and 1920x1080 at 50%. They follow the render scale. The half-size one is most likely the AO, the
   full-size one the shadows.
5. Denoise in compute: `GXRtPost_VarianceGuidedShadow` at full and half size (temporal: `g_denoiseParam`
   feedbackWeight 0.9 at byte 24, a neighborhood clamp `enableConstrain`, reprojection by `mtxCurToPrevScreen`,
   `prevResolutionScale` for dynamic resolution; inputs only the noisy result and the history), then two
   `GXRtPost_DenoiseATrousFilter` at half size.
6. The raster shadows still run (cascaded shadow maps, screen-space PCF, SSAO); the ray traced results are
   composited with them (`GXRend_CompositeSeparatedShadowMaskBlendPass1/2`).

RenderDoc's GPU duration counters return nothing in headless replay (also for older captures), so the per-pass
cost is still unmeasured; the frame times below and the switches in the dev build (`rtskip`) measure it instead.

### Frame times with the add-on (2026-10-10, 4K, RTX 5070 Ti, GPU busy per frame)

| Setting | RT off | RT Low | RT Max |
| --- | --- | --- | --- |
| 50%, preset K | 8.52 | 14.74 | 13.14 |
| 50%, preset M | 9.15 | 15.34 | 13.81 |
| 67%, preset K | 9.31 | 15.77 | 14.51 |
| DLAA, preset K | 10.98 | 18.15 | 17.38 |
| Game TAA, native | 9.52 | 17.16 | 15.89 |

Each ray tracing setting needs a return to the title screen, so the three columns are from separate loads of the
same spot (Max came out cheaper than Low: the scene changed, probably time of day). Within a column: ray tracing adds
6-7 ms, and only about 1 ms of it goes away between native and 50%. That fits the structure above: the animation,
the refits and the top-level build do not depend on the resolution; only the two ray dispatches and the denoiser do.
Preset M at 50% costs 0.63 ms more than K (the creation-size fix works in game).

### Boiling grass with upscaling (2026-10-10)

With ray tracing on, the grass boiled at 50% and 67% but not at DLAA. Cause: the jitter cycle, not the resolution.
At 50% (ray tracing Low, then Max): 8 and 16 phases calm, 18 calm on Max, 32 boils strongly on Low and a little on
Max; 18 phases at 67% boiled on Low. The ray traced shadows start from the jittered G-buffer positions, so on grass
every jitter position gives a different result. The shadow denoiser keeps 90% history (about 10 frames): with up to
about 16 positions its window covers nearly all of them and the average holds still; with 32 each window sees a
different subset and the average drifts. Fewer rays (Low) mean more variance per position. The denoiser's constants
have no jitter or frame index, so keeping the game's 8-step counter would not help. Static detail shows the dot
pattern at 16 phases, so no cycle length suits both.

Since 0.4.6 SR gets 12 to 24 positions ([recon.md](recon.md#the-order-of-the-jitter-changed-in-046)), inside the denoiser's
window. At the chapel outside the Stranded Graveyard at 50% this calms the far ground (visibly flickering pixels 0.6 to 0.1% on
Low, 2.1 to 0.6% on Maximum) but not the grass about 70 m away: 22 against 21% on Low, 18 against 15% on Maximum, and 14 to 16%
with RR. There the noise of the few rays outweighs the cycle.

Candidate fixes: a longer denoiser history while the jitter cycle is long (feedbackWeight, editable per dispatch like
the post-processing constants: dev remote `rtfeedback <weight>`; risk: shadows lagging behind moving objects), or
Ray Reconstruction (replaces the denoiser and handles jittered noisy input by design).

## Preset M cost (solved)

DLSS presets L and M cost what the size the feature is created for costs (DLSS programming guide 310.6, section
3.2.2.1). The add-on created the feature for the mode's dynamic maximum (the full output), so M at 50% ran like a
4K input. `tools/dlss_bench` (DLSS timed outside the game), RTX 5070 Ti, 4K output:

| Mode (input) | Preset | Created for | GPU time |
| --- | --- | --- | --- |
| DLAA (2160p) | K / M | 2160p | 1.66 / 6.01 ms |
| Quality (1448p) | K | either | 1.55 ms |
| Quality (1448p) | M | 2160p / 1448p | 5.90 / 3.28 ms |
| Performance (1080p) | K | either | 1.52 ms |
| Performance (1080p) | M | 2160p / 1080p | 5.87 / 2.15 ms |
| Performance (1080p) | L | 1080p | 2.72 ms |

Fixed in commit 41e83fa: the feature is created for the engine's render size. NVIDIA's table for the same case
(Performance, 4K): RTX 5070 K 2.11 / M 2.98 ms, RTX 5080 K 1.31 / M 1.74 ms. M is meant for upscaling; at DLAA it is
3.6x K. (Luma's Persona 5 Royal mod creates DLSS for the real render size, so its M cost there likely came from
running at native resolution, where M is expensive.)

Preset E (2026-10-19, asked for on Nexus): the older CNN model, marked deprecated in the 310.x headers, still runs in
the 310.9.1 DLL (`dlss_bench` creates it, and it times apart from K). RTX 5070 Ti, feature created for the render size:

| Output | Mode | E | K | M | L |
| --- | --- | --- | --- | --- | --- |
| 3840x2160 | DLAA | 0.72 ms | 1.65 ms | 6.02 ms | 7.89 ms |
| 3840x2160 | Quality | 0.67 ms | 1.55 ms | 3.21 ms | 4.13 ms |
| 3840x2160 | Performance | 0.61 ms | 1.51 ms | 2.12 ms | 2.70 ms |
| 2560x1440 | DLAA | 0.36 ms | 0.83 ms | 2.62 ms | 3.38 ms |
| 2560x1440 | Quality | 0.34 ms | 0.79 ms | 1.44 ms | 1.81 ms |
| 2560x1440 | Performance | 0.32 ms | 0.77 ms | 0.93 ms | 1.19 ms |

NVIDIA describes M and L as a heavier cost on RTX 20 and 30 cards (no FP8), so E is the light option there. The
overlay lists E since 0.2.0. L (NVIDIA's model for Ultra Performance) costs about 1.25x M at every size, 4.7x K at
DLAA; at 50% it is 0.5 ms over M at 4K.

## DLSS Ray Reconstruction (RR)

From NVIDIA's DLSS-RR Integration Guide (github.com/NVIDIA/DLSS, doc/):
- One model that denoises any ray-traced signal and upscales; it replaces DLSS-SR and the game's denoisers. Same
  placement as DLSS-SR (before tonemapping, depth of field after it). Same quality modes. No dynamic resolution
  (fixed render size, which the add-on now uses anyway). No exposure input. At least 32 jitter positions recommended.
- Separate library `nvngx_dlssd.dll` (fetched by `tools/fetch_dlss_sdk.ps1` into `third_party/dlss/bin/rel|dev`). Headers are already in `third_party/dlss/include` (`nvsdk_ngx_defs_dlssd.h`, helpers).
- Cost on the RTX 5070 Ti, 4K output (`tools/dlss_bench ... rr`, feature created for the render size): Performance
  (1080p in) 4.0 ms with the default preset (F), 3.5 ms with D or E; Quality (1448p) 6.3 ms; DLAA 12.4 ms. DLSS-SR at
  Performance: K 1.5 ms, M 2.15 ms. So RR costs about 2 ms more than SR at 50% and about 4.8 ms more at 67%; it pays
  off only if it replaces more than that in the game's denoising, or lets the game trace fewer rays.
- Inputs at render resolution: the noisy lit color, diffuse albedo, specular albedo (to be derived: average specular
  reflectance for the view direction, from F0/metalness and roughness), shading normals, linear roughness, depth,
  motion vectors; for reflections, specular hit distance or reflection motion vectors (Elden Ring has no RT
  reflections, so not needed). Sky defaults: diffuse albedo 0.5, specular albedo 0, normal 0, roughness 0.
- The noisy input must come from independent samples: no screen-space dithering, no checkerboarding, no sampling
  patterns shared across the screen, no correlated hashes. Games that trace for their own denoiser often use blue
  noise or interleaved patterns; that is the main risk for Elden Ring.

### What porting RR to Elden Ring would take

1. Find the ray tracing passes and the game's shadow and AO denoisers (a RenderDoc capture with ray tracing on).
2. Skip the denoisers so lighting uses the raw ray-traced shadows and AO; the lit image before the TAA becomes the
   noisy input.
3. Build the guide buffers from the G-buffer (albedo, normals, roughness; specular albedo computed) at render size.
4. Evaluate DLSS-RR instead of DLSS-SR at the TAA, everything after it as now (full-size post-processing).
5. If the game's sampling is correlated, replace its random-number generation in the ray tracing shaders (the add-on
   already replaces game shaders for the wind prepass) or add per-frame decorrelation.

## Plan, in order

1. Done: measured ray tracing as it is (frame times above, two RenderDoc captures). The rays follow the render scale;
   most of the cost does not.
2. Next session, dev build with the ray tracing switches (`OnDispatch` / `OnBuildAccelerationStructure` /
   `OnDispatchRays` in `src/addon.cpp`; remote `rtinfo` reports per-frame counts):
   - Cost split with PresentMon: `rtskip 1` (animation dispatches), `rtskip 3` (and the refits), `rtskip 4` (the ray
     dispatches), against `rtskip 0`. Skipped animation should not change the rasterized image (it only feeds the
     acceleration structures); if characters or trees freeze on screen, that assumption is wrong.
   - Amortized refits: `rtrefit 2`, `3`, `4` refit each object every Nth frame (round robin; its animation dispatches
     are skipped with it). Shadows of swaying trees and moving characters lag by up to N-1 frames; check how visible
     that is and what it saves.
   - Boiling: `rtfeedback 0.95` / `0.97` with the 32-phase jitter at 50%, on Low and Max; check grass calm and
     shadow lag behind moving objects.
2. Session 2 (2026-10-10, evening; note: DLSS was off by mistake for the first part, F9 had saved `Enabled=0`, so
   those runs were native resolution with the game's TAA, ray tracing Max, daytime):
   - Cost split (GPU busy, native TAA, RT Max): all on 20.3 ms; without the animation dispatches 19.5 (0.8 ms);
     without animation and refits 15.3 (refits 4.2 ms); without the ray dispatches 15.0 (rays and denoise 5.3 ms at
     native; less at 50%); without all three 10.5. The refits are the big resolution-independent part.
   - Skipping the animation dispatches leaves the rasterized movement normal (they only feed the ray tracing scene),
     but the stale copy of the player casts a large shadow onto the player when they move: characters must be refit
     every frame.
   - Refit every Nth frame (round robin, everything including characters): N=2 saves 2.5 ms, N=3 3.3 ms, N=4 3.7 ms
     (baseline 18.1-18.6 ms). User check at N=4: leaf shadows on a tree in strong wind look staccato next to the
     game's every-frame refits; N=2 is "a good middle ground"; grass looked fine. The user wants the distance-based
     schedule as well.
   - Boiling with DLSS at 50% (preset M, 32 phases), ray tracing Low: "extreme", far worse than the game's TAA at
     native (which boils somewhat on Low too). The `rtfeedback` edit did not apply (0 edits); its buffer is an upload
     heap, so the failure is elsewhere: the next build reports the step where `EditBoundConstants` stops (`rtinfo`).
3. Current dev build: characters (`_Skin` animation groups) always refit; vegetation by distance (`rtdist <near>
   <far>`, default 20 m / 50 m: nearer every frame, up to far every `rtrefit` frames (default 2), beyond every 2N,
   at most 8); distances from the last top-level build's instances against `SC_CameraPos` (instance transforms use the
   map's coordinates: the player was 3.75 m from the camera in the capture). The animation dispatches follow the
   interval their group had last frame. `rtdist 0` + `rtrefit 1` = the game's behavior. Next session: frame times and
   the user's look at near and far trees with the default schedule; `rtinfo` for the denoiser edit failure step;
   then the boiling test with a working `rtfeedback` on Low.
4. Then decide on RR with numbers: its cost on this GPU (above) against the game's denoising cost and the boiling
   fix, and whether the game's sampling suits it.

## Adding ray-traced reflections or GI (feasibility, 2026-10-10)

The user asked whether the add-on could add ray-traced reflections or global illumination.
- ReShade's add-on API reports acceleration-structure builds (`build_acceleration_structure`, with geometry and
  instance inputs) and `dispatch_rays`, so with the game's ray tracing on, the add-on can see the scene structure the
  game builds for its shadow and AO rays and trace its own rays against it (own DXR or inline-ray-query shaders on
  the game's device).
- Denoising: DLSS-RR is designed for exactly these signals.
- Insertion: reflections would replace or augment the game's screen-space reflections (`GXSsr*` passes); GI would
  add indirect light in the lighting pass.
- The hard part is shading at hit points (material and lighting): each hit triangle's textures and UVs, plus sun,
  local lights and sky. If the game's shadow rays already look up materials (alpha-tested foliage), a per-instance
  material table exists to reuse. Otherwise start with the hybrid: on-screen hits take the lit screen color,
  off-screen hits fall back to sky/ambient.
- Order: reflections first (about one ray per pixel on glossy surfaces, replaces SSR, changes the look least), GI
  second (many diffuse rays, full lighting at hits, bigger change to the art direction).
- Deciding questions for the RT-on capture: DXR pipelines with hit shaders or inline ray queries; what the
  acceleration structure contains (terrain, buildings, foliage, characters); whether instances carry material or
  texture indices.

## Ray Reconstruction: first in-game results (2026-10-10, late)

Built (RayReconstruction=1, remote `rr`, `rrraw`, `rrpreset`, `rrdump`): guides drawn at the sun light pass from the
G-buffer (GBuffer0.xyz world normal, GBuffer1.x metalness, .y smoothness -> perceptual roughness
1 - 0.95 sqrt(smoothness), GBuffer2.rgb sRGB base color; specular albedo by NVIDIA's EnvBRDFApprox2 with the view
direction from cbLightAccParam), DLSS-RR evaluated at the TAA, only while DispatchRays run (else DLSS-SR). Raw input:
the shadow denoiser passes through (full size); the AO path (traced at half size, game denoiser, SSAO chain's
temporal pass, bilateral upscale) passes through with the temporal pass's history at 0 and a stochastic upscale
(ao_upscale.hlsl) so AO noise is per pixel. Dumped guides look right (world normals, textured albedo, metal
specular, sky defaults).

- Cost at 50% (RT Max, night): RR 18.2 ms vs DLSS M 16.4 ms (+1.9 ms). The game's denoiser costs ~0.13 ms.
- vs DLSS M with the game's denoiser: RR keeps the grass's ray traced shadows (the game's denoiser smooths them
  away) and ghosts less on swaying trees; preset F (default, "RR2") preferred over E (similar, F recovers more grass
  detail).
- Raw AO through the game's bilateral upscale was much noisier (2x2 blocks); with the stochastic upscale it is as
  quiet as keeping the game's AO denoiser, with a little more AO definition (default now `rrraw all`).
- Open: at 50% and 67% the grass stays shimmery and loses its blades ("running together"); at native (RR DLAA) it is
  clean. Not the refit schedule, not the jitter count (32 at 67% did not help). Suspect: the game's ray tracing
  noise is not fresh per frame (fixed pattern or a short cycle), which NVIDIA's guide names as the main pitfall.
  Next: extract the ray generation shader (DXIL library in CreateStateObject, capture er117_rtmax_*) and see how it
  draws random numbers; if from a short frame counter, feed it a free-running one.

## Ray Reconstruction: the raw signal (2026-10-10, night)

Findings from the session after "first in-game results" (dev build 7b79d8d and later):

- **The game's randomness is fine per frame.** Extracted the ray tracing shaders from the capture (DXIL libraries in
  `CreateStateObject`; `dxc -dumpbin`): ray generation `GXRayGen`, `GXRayGen_ao`, `GXRayGen_dirLightShadow`, miss
  and hit shaders, and per-material hit groups (SpeedTree, vegetation, ...) with any-hit shaders for alpha testing
  (so material lookups at hits exist, which matters for any future reflections). The shadow and AO ray generation
  shaders hash `frac(frac(sin(dot(pixel / size + frameRandom, (26.44, 48.24))) * 347.97) * 578.2)`; `frameRandom`
  (`g_sceneCB` byte 240) logged over 64 frames was a fresh value in [0, 1) every frame (`rtrandom log`). Not the
  cause.
- **Rays per pixel** (`l_rayGenCB`: `aoSampleCount`, `dirLightShadowSampleCount`; a local constant buffer reached
  through the descriptor table in the ray generation record, after the 32-byte shader identifier; `rtsamples <ao>
  <shadow>`): Maximum uses AO 4, shadows 2. With RR at 50%: shadows 4 "a little better" (+0.9 ms), 8 no better than
  4; raw AO with 8 or 16 rays still noisy (16: +3.7 ms more).
- **Why raw AO stays noisy:** the AO is traced at half size. The stochastic upscale turns the differences between the
  4 half-size neighbors into per-pixel noise; in grass (every blade at another depth) that noise is large no matter
  how clean each sample is. Feeding RR the game's fully denoised input is calm, so the noise is the raw signal, not
  RR. The game's denoiser looks calmer because it blurs (a-trous, 10-frame history without motion), losing the fine
  grass shadows; RR keeps detail and needs a denser signal to tell detail from noise (clean at native).
- Current default: RR with raw shadows (`rrraw shadows`), AO from the game's denoiser; shadow rays at the game's 2
  (4 is a reasonable option, +0.9 ms). Measured: RR +1.9 ms over DLSS M at 50%.

How games built for RR do it: every effect traced at the render size (1-2 rays per pixel), well-distributed samples
(blue noise, importance sampling) and sample reuse (ReSTIR), all inputs RR asks for, and performance from low
render scales and frame generation rather than many rays. Foliage is hard for RR everywhere.

## Our own shadow ray generation shader in the game's pipeline (2026-10-11)

The user's call (2026-10-10): stop tuning RR around the game's cheap signal and give it a proper one. First step done:
the add-on can run its own ray generation shader for the game's sun shadow dispatch, with the game's scene, hit
groups and miss shaders.

**The game's shaders** (`tools/rdc_rtlibs.py` dumps every state object's DXIL libraries from a capture; `dxc
-dumpbin` disassembles them). The ray tracing pipeline (one `CreateStateObject` of type RAYTRACING_PIPELINE) holds
`GXRayGen`, `GXRayGen_ao`, `GXRayGen_dirLightShadow`, shadow and radiance miss/closest-hit/any-hit shaders, hit
groups `Model[shadow|radiance]`, `Ignore[...]` and `Dummy`, and ~20 existing collections with the per-material hit
groups (each a collection with its own closest-hit and alpha-testing any-hit shader). The ray generation and miss
shaders share local root signature 6723 (`l_rayGenCB` b16, normal t67, depth t68); the global one (6722) has
`g_sceneCB` b0, the scene t64 and the output u0, all space 0; shader model lib_6_3, payload 12 bytes.
- `GXRayGen_dirLightShadow` (full render size): world position from the depth and `mtxInvProj`/`mtxCamera`; two
  random numbers from the pixel and `frameRandom` (the sin hash above); `dirLightShadowSampleCount` rays toward
  `lightDir` inside a cone (`dirLightShadowConeRadius`, sqrt-radius and van der Corput angle), origin pushed along
  the normal when `adjustRayStartPosition` is set, 1 ray and no cone beyond `dirLightShadowMaxDist`; flags accept
  first hit, skip closest hit, cull back faces (+ force opaque unless `enableShadowAlpha`), instance mask 2.
  Output: (fraction of rays that reach the sky, view depth as a half float split into two bytes, 0).
- `GXRayGen_ao` (half size; half-size depth, full-size normal at 2x the pixel): the same hash; `aoSampleCount`
  cosine-weighted rays around the normal (mask 1), up to `aoMaxDist`; output through `aoScaleOffset`, same layout.
- `l_rayGenCB` is one buffer for all three, so the AO settings are readable in the shadow dispatch.

**How ours gets in** (`src/rt_pipeline.*`, `src/rt_raygen.hlsl`):
- Since 0.4.3, ReShade 6.9.1 reports the ray tracing shader groups through `init_pipeline`. Attach the
  identifiers to that specific state object, read them on `bind_pipeline` for the ray tracing stage and
  use only that command list's bindings on `dispatch_rays`. The state object owns its data. Resetting
  the list or binding an unrelated pipeline clears selection.
- [ReShade 6.9.1's D3D12 implementation](https://github.com/crosire/reshade/blob/v6.9.1/source/d3d12/d3d12_device.cpp#L2677-L2678)
  still omits local root signatures and [their export associations](https://github.com/crosire/reshade/blob/v6.9.1/source/d3d12/d3d12_device.cpp#L2826-L2831).
  Rebuilding through `create_pipeline` would lose the bindings required by the game's shader records.
- So the add-on hooks the native device's `CreateStateObject` (vtable slot 62, checked with `offsetof` on the SDK's
  C declaration) below ReShade, and appends to the game's pipeline description our DXIL library (exports
  `ErdlssShadowRayGen`, `ErdlssShadowAoRayGen`) and an association giving them the game's ray generation local root
  signature. The game's shaders stay; if creation fails, the game's description is used unchanged.
- At each `DispatchRays` whose ray generation record holds `GXRayGen_dirLightShadow`'s identifier, the add-on copies
  the record (identifier + the game's local root arguments) into its own upload ring with our identifier and issues
  the dispatch again with it. The game's shader table is never written (rewriting it could race a frame in flight).
- Remote `rtgen 0|1|2` (ini `RtShadowRayGen`, read only): the game's shader, our port, our port plus AO at the
  render size in the output's 4th channel.

**In game** (dev build, 4K at 50%, preset M, RR on, ray tracing Maximum, daytime):
- The game created its pipeline 8 times while loading; every time with our shaders added, no fallback.
- The port matches the game's shader: alternating screenshots differ by less than two frames of the same shader
  (12x12 area means, max 0.8 vs 2.4 levels); GPU 17.36 ms vs 17.37 ms.
- AO at the render size with the game's 4 rays per pixel: 23.7 ms (+6.4 ms; four times the game's AO rays).
- Our AO in the 4th channel does not change the image (alternating shots within frame-to-frame noise): the
  shadow denoiser and the composite do not visibly read it.

**Render-size AO into Ray Reconstruction** (same day, later):
- `rtgen 2` while RR runs (`OurAoActive`): our shader traces 1 AO ray per pixel at the render size (the game's
  `l_rayGenCB.aoSampleCount` set to 1 unless `rtsamples` says otherwise; the game's AO ray count was 4 at half size,
  the same number of rays), the game's half-size AO dispatch is skipped (its record holds `GXRayGen_ao`'s
  identifier), the render-size region of the shadow output (the dispatch's u0, found through the compute root
  signature's tables: 3840x2160 R8G8B8A8_UNORM) is copied right after our dispatch, and the AO upscale pass draws
  the copy's 4th channel into the game's AO target (`ao_upscale.hlsl` PSFull) instead of upscaling (since 0.4.7 only where the
  rays reach, see "Far from the camera" below). Without RR,
  mode 2 acts as mode 1 (the game's AO path needs its own denoiser input).
- Cost: slightly less than the game's AO path: 15.74 vs 16.00 ms and 12.97 vs 13.17 ms GPU at two spots (4K, 50%,
  M, RR, ray tracing Maximum). Counters per frame: skipped = copied = drawn, no failures.
- First look (user): "the grass blades that used to be dark are darker now" (per-pixel contact occlusion the
  half-size AO blurred away), and a "mirage" wave in distant grass. Cause: the game's random numbers, sin(dot(pixel
  / size + frameRandom, (26.439, 48.236))) hashed, form diagonal bands that the per-frame offset sweeps across the
  screen; the game's denoisers hid them, RR kept them. With the game's AO the wave was gone. Mode 2 now uses PCG
  (per pixel, per frame from `frameRandom`, separate streams for shadow and AO rays); the exact port (mode 1) keeps
  the game's hash. User: "Yeah I think it looks great."
- Blue noise (`rtgen 3`, `ErdlssShadowAoBlueRayGen`): the shader can only use the game's bindings, so the noise is a
  constant array in the shader (`blue_noise.hlsli`, two 64x64 tiles of 8-bit ranks by void and cluster from
  `tools/blue_noise.py`; DXIL keeps it a global constant, no per-thread copy). Per frame and stream the tiles get a
  random toroidal shift and a random value rotation (Cranley-Patterson) from `frameRandom`, so every frame is
  spatially blue and frames differ. Same cost as PCG (12.68 ms both). User, switching live: "not a big difference
  but I think blue is a little less noisy". Dev install default: `RtShadowRayGen=3`; the add-on's default in
  0.2.0 until mode 4 replaced it (below). Since 0.2.0 modes 2-4 also stopped routing the shadow dispatch through the port without RR (the game's own shaders
  run then).
- Temporal blue noise (`rtgen 4`, `ErdlssShadowAoTemporalRayGen`): the add-on writes the frame number into
  `g_sceneCB`'s padding after `frameRandom` (`padd4`, byte 244) at the shadow dispatch; each pixel steps its
  blue-noise value along the R2 sequence (fixed point, exact for any frame). Same cost; the user saw no difference
  from mode 3 ("they look the same"). The add-on's default since 2026-10-19 (0.2.0): the user picked it, as in the FF7 Rebirth SSGI work.
- A spot the user found noisy at 50% stayed noisy with the game's AO (`rtgen 0`), with the game's shadow denoiser
  back on (`rrraw none`) and with RR off (DLSS SR, preset M): not the ray traced signals. Calmer at full size
  (DLAA) and mostly calmer at 67%: the 50% upscale of fine grass. Cost there (RR, ray tracing Maximum): 50% 58.2
  fps / 17.1 ms, 58% 49.3 / 20.2 ms, 67% 45.8 / 21.8 ms. The user chose 50% (frame rate also helps the temporal
  accumulation). NVIDIA's RR guide (SDK 310.9.1, 3.13) recommends the default preset (F) for all modes; its
  responsivity mask (preset F only; negative values favor stability over responsiveness) is a lever for that grass.

- Sun shadows at 1 ray per pixel while our AO feeds RR (`dirLightShadowSampleCount` set to 1 like the AO count;
  `rtsamples 0 2` forces the game's 2): 56.5 fps / 17.7 ms vs 52.3 fps / 19.1 ms with 2 rays (4K, 50%, RR, ray
  tracing Maximum, daylight). User: "No noticeable difference but I'll take the performance win."

**Next:**
1. RR's responsivity mask on vegetation (negative: steadier grass at 50%).
2. Without RR: a denoiser for our AO, or keep the game's path (current).
4. ReSTIR-style reuse matters once there are many lights to choose from (the local lights, e.g. torches, or GI);
   for the sun and AO, RR's own temporal accumulation does the reuse. The pipeline already has radiance miss and
   closest-hit shaders (`GXMiss_radiance`, `GXClosestHit_radiance`, `GXRayGen`), useful for reflections or GI.

### Far from the camera, where the rays end (2026-12-22, fixed in 0.4.7)

A player wrote that RR makes near and middle distance look great but seems to weaken the shadows far away. That was right, and it was
ours: from 0.2.0 to 0.4.6, nothing past the reach of the AO rays had any AO under RR.

How the game goes from its rays to its raster methods, read from its own shaders (`tools/game_shaders.py`, no capture needed):
- **AO.** `ScreenSpaceAO2_WithNormal` (half size; also `ScreenSpaceAO2` and the `ReProj` variants) reads the traced AO
  (`g_ExternalAOTex`, t4) and mixes in its screen-space AO by distance. With `dist` the length of the view position and
  `g_vExternalBlendParam` = (start, range) (cbSSAOParam2, b2, byte 288): only the traced AO up to `start`, then
  `lerp(traced, screen, saturate((dist - start) / range))`, and past `start + range` only the screen-space AO. `..._SeparatedReProj`
  and `..._BilateralUpScale` follow. On every map the change goes from 100 to 110 m, in cutscenes it starts anywhere from 10 to
  800 m (`python tools/game_params.py mapbase raytracing`; remote `rtfarao` prints the running values). With SSAO off in the menu,
  `CopyExternalAOTexture` takes that pass's place, and the rays are all there is.
- **Sun shadows.** `GXRend_CompositeSeparatedShadowMaskBlendPass1` writes the share of the shadow maps, saturate((dist - start) / range)
  (`g_SeparateShadowMaskBlendParam`, cbCompositeShadowMask, b5, byte 48), and `...BlendPass2` adds the rest from the rays. The distances
  are the same. We replace neither pass, so the far shadows are the game's in every mode.
- **The denoisers** (`GXRtPost_*`) have no step by distance.

Our AO replaces the last of these passes, the upscale, and wrote only the traced value, which is 1 past `aoMaxDist`. Now the game's
half-size chain supplies the far part. `SplitAo` reads the two distances and the matrix at the first pass and sets the range there to
almost 0, so the chain holds the screen-space AO alone from `start` on. `PSFull` makes the change per pixel at the render size, with
the game's own upscale weights. The chain keeps its history, since nothing raw is left in it.

Measured in the view over the valley from the chapel stairs (4K, ray tracing Maximum, day; `rtfarao on|off` switches it):

| | AO in the upper half of the picture, points off the game's own | From dark to bright in the distance |
| --- | --- | --- |
| The game's TAA and denoisers | 0 | 1.84 stops |
| RR with the game's rays | 1.5 too little | 1.83 |
| RR with our rays, 0.4.6 | 4.9 too little | 1.61 (at 50%: 1.57) |
| RR with our rays, 0.4.7 | 0.2 too little | 1.86 (at 50%: 1.82) |

The distance does not flicker more than before: at 50%, the 3 to 15 Hz part of a crop is 0.26 and 0.27 of 255 with the change and 0.27
and 0.28 without. Our pass takes 0.06 ms at native 4K instead of 0.04.

## GPU profile: where the frame goes (2026-10-12)

Goal: find 3-5 ms for ray-traced reflections or GI. Dev remote `gpuprofile 60 <place>` (GPU timestamps at every
pass boundary for 60 frames, `tools/gpu_profile.py` sums them; fe36062, its resolve fixed in 7f1dee1), 4K output at
50% with RR, ray tracing Maximum, our ray generation (`RtShadowRayGen=3`), daylight, the user standing still (the
fights: three captures 15 s apart while fighting). CSVs in `captures/gpuprofile/` (local). Milliseconds per frame:

| | Field | Forest | Castle gate | Castle interior | Fight (3) |
| --- | --- | --- | --- | --- | --- |
| GPU busy (union of all queues) | 15.3 | 21.4 | 12.3 | 11.4 | 14.4-16.3 |
| DLSS RR (`ERDLSS DLSS`) | 4.1 | 4.1 | 4.0 | 4.0 | 4.1 |
| G-buffer (5 targets) | 3.8 | 4.4 | 1.0 | 0.8 | 1.6-3.1 |
| Acceleration-structure builds | 1.6 | 2.4 | 1.4 | 1.4 | 2.2-2.9 |
| Our rays (`DispatchRays`) | 1.1 | 4.5 | 1.4 | 0.7 | 1.1-1.6 |
| Depth only (shadow maps, prepasses) | 0.4 | 1.1 | 0.8 | 1.0 | 0.6-0.7 |
| Full-screen passes (lighting, post) | 2.0 | 2.1 | 2.0 | 1.9 | 1.9 |
| Animation compute (SpeedTree, skin) | 0.4 | 0.5 | 0.3 | 0.3 | 0.5-0.7 |
| Add-on: stretch | 0.5 | 0.5 | 0.5 | 0.5 | 0.5 |

- Little that ray tracing makes redundant: SSR (`GXSsrTexBlur2`) 0.03 ms, the game's AO pass
  (`GXLightDeferredAO`) 0.04, the rasterized shadow maps 0.4-1.1 ms (indoors with the local lights' 6144x4096 atlas;
  the sun's are also read by the volumetric fog, `GXVolumetricFog_DirLightShadowReproj`).
- RR is a fixed 4.1 ms, 27-36% of the GPU's time. Of the two `DispatchRays` per frame, the first (the game's
  half-size AO, skipped by our AO) takes nothing; the second (ours: 1 AO + 1 sun shadow ray per pixel at the render
  size) quadruples in the forest. Likely the alpha-tested leaves (any-hit shader invocations on the canopy); lever:
  shorter AO rays, or opaque foliage for AO.
- Small items: the game's shadow denoiser still runs under RR (`GXRtPost_VarianceGuidedShadow` +
  `DenoiseATrousFilter`, 0.17 ms), `SharpenFilter` runs with game sharpening off (0.07 ms), the stretch 0.5 ms.
- The castle gate was first profiled stuck at full size after a fast travel (no DLSS, the game's TAA and denoiser
  on our 1-ray signals: grain, fixed in 6c124ae): our rays 5.46 ms at 3840x2160 vs 1.35 ms at 1920x1080, linear in
  pixels; GPU busy 15.7 vs 12.3 ms.
- Realistic savings: 1.5-2.5 ms in ordinary scenes (forest rays, builds in fights, the small items), more in forests.
  Reflections or GI would cost frame rate rather than replace existing work.

### Foliage in our rays, and a flicker (2026-10-12, later; open)

A second forest spot (`ab_capture.ps1 -Round rtfoliage`, 30-frame profiles; the game's values: AO rays 3 m, alpha
test on for AO and shadows, shadows opaque with 1 ray beyond 110 m). Here our rays cost only 1.2 ms and the
acceleration-structure builds 3.8 ms (413 structures beyond 50 m with the schedule off), so the 4.5 ms of the first
forest spot depends on the view. Our rays, ms: the game's 1.23; AO without the alpha test 0.73; shadows without it
1.14; both 0.65; AO rays 1.5 m 1.05, 0.75 m 0.91; opaque shadows beyond 55 m 1.18. The AO alpha test is most of the
cost; the user saw no difference toggling it every 4 s. Both may have been measured under the flicker below: redo.

- Leaf shadows popped a few times per second near the player. `rtdist 0` + `rtrefit 1` (no schedule) stopped it.
  The animation dispatches decide with the interval their group had last frame, the refit with this frame's: they
  disagreed for about 26 of 135 refits per frame there (a refit of vertices not animated that frame). 83545fe makes
  the refit follow its animation dispatches; rtinfo counts the disagreements.
- The build with that change flickered over the whole view: frames where everything near was in shadow (sunlit
  bushes black) in runs of a few captures, the distant trees unchanged. Screenshot bursts (8 captures, center
  brightness): 0.09-0.16 and 0.10-0.20 while flickering; steady with the game's ray generation (`rtgen 0`), and
  steady with everything (schedule on or off) after switching `rtgen 0` and back to 3. So a state, not the schedule.
- Likely cause: the l_rayGenCB edit introduced for `rtalpha`/`rtaolen`/`rtshadowfar` wrote six fields back from
  values remembered per buffer address. The game writes these buffers every frame from a ring whose addresses the AO
  and the shadow dispatches share over time; values remembered from the AO dispatch's buffer (e.g. a different
  `l_shadowMaxDist`) in the shadow dispatch's buffer give 1 opaque shadow ray (dark under leaves). The ring's
  alignment drifts, and `rtgen 0` changes the allocations per frame. The counts-only edit before it wrote back only
  the ray counts, the same in both buffers. 83545fe writes only the overridden fields onto this frame's values and
  lists the distinct value sets in `rtsamples` (more than one set with different shadow fields confirms it).
  Untested in game.
