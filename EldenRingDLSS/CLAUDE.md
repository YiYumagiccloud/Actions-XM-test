# EldenRingDLSS: state page

Start here. This page is for any agent and stays short: update it when the state changes, and put the detail in the
docs below. This repository is public, so per-machine notes, player reports and unpublished plans go in
`docs/handoff.local.md` (git-ignored; read its "Current state" section if it exists).

## State (2026-12-22)

- A ReShade add-on (D3D12, C++) loaded offline through me3. It replaces Elden Ring's TAA with DLSS or Ray
  Reconstruction (RR), and adds motion vectors for foliage, trees and characters, native-size water reflections, our own
  shadow and AO rays, Reflex and optional Frame Generation (FG).
- Released: **0.4.7** (2026-12-22, tag `v0.4.7`) on GitHub and Nexus 11315. Needs ReShade 6.9.1 with full
  add-on support (API 21); ships DLSS 310.9.16. Tested on game 1.17.2 (`eldenring.exe` 2.7.2.0).
- 0.4.7 gives the distance its AO back under RR: with our rays, nothing past their reach (110 m on the maps) had any since 0.2.0. The
  game's screen-space AO now takes over there (`docs/raytracing.md`, "Far from the camera").
- 0.4.6 holds distant grass still at 50% and 33% (`EvenJitter`: camera positions chosen for the running DLSS model) and shows what
  the game fades as half-transparent (`SmoothFades`: its dither pattern moves every frame). DLSS is told the right camera offset from
  the first frame, and the game takes 8 GB less memory while upscaling. 0.4.5 added problem reports (F8 saves a zip) and works around
  light that drops out after loading (`LightZoneFix`). What the zip passed in the game, and what was not covered:
  `docs/handoff.md`, first section.

## Where to look

Search the long documents by heading and read only the section you need.

| Need | Read |
| --- | --- |
| Latest release checks and what to retest | `docs/handoff.md`, down to "Historical notes" (the rest is October 2026) |
| Player symptoms, first checks, reporting | `docs/support.md` |
| Reading a player's report zip | `python tools/light_watch.py <report.zip>`; `docs/handoff.md`, "Problem reports" |
| TAA inputs, upscaling, wind and character motion, water, FG, particles, fading, jitter | `docs/recon.md` (112 KB) |
| Ray tracing, RR, our ray generation shaders, GPU profile | `docs/raytracing.md` (45 KB) |
| Settings, limits, building, installing | `README.md` |
| What a pass of the game computes, and what its constants are | `python tools/game_shaders.py get <bundle> <part of a shader's name>`: disassembled, no game start (header lists the bundles) |
| The game's lighting, fog, AO and ray tracing parameters of an area or cutscene | `python tools/game_params.py mapbase raytracing` |
| SR and RR model timings, comparing jitter positions with the real models | `tools/dlss_bench/README.md` |
| Recording one-frame flashes, and what the recorder misses | `tools/flash_watch/README.md` |

Code: `src/addon.cpp` holds the ReShade events and the frame flow; `dlss`, `render_scale`, `stretch`, `taa_jitter`, `fade_pattern` do the
upscaling; `wind*`, `tree_*`, `skin_motion`, `pre_lists` the motion vectors; `rt_*`, `rr_guides`, `ao_upscale` the ray
tracing; `water_ssr`, `object_blur`, `reflex`, `frame_generation` are what they say.

## Build and test

```
pwsh build.ps1 -Tests                                          # add-on plus the offline regression checks
build/erdlss_regressions.exe --gpu third_party/dlss/bin/rel    # NGX; also --npc, --trees, --water, --fades, --ao, --report <folder>
build/erdlss_regressions.exe --exe "<path to eldenring.exe>"   # version-specific lookups; first step after a game update
pwsh tools/deploy.ps1 -Target dev                              # game closed; profile eldenring-dlss-dev
pwsh tools/remote.ps1 "<command>"                              # drive the running dev build
pwsh tools/ab_capture.ps1 -Round <name>                        # scripted in-game rounds (header lists them)
pwsh tools/package.ps1                                         # release zip in dist/, version from CMakeLists.txt
```

`-Target main` is the everyday install: only with the owner's OK, the game closed and a backup. The SDK fetch scripts
(`tools/fetch_*.ps1`) fill `third_party/` once.

## Known traps

- **Never arm hardware breakpoints** in the game: its anti-tamper ends it about 30 s later.
- RR counts as working only when the custom ray counters move too (`rtgen`, `rtinfo`, `rr`). RR once ran with every ray
  replacement missing. RR needs the game's own ray tracing on.
- The remote's `dlss` without an argument switches DLSS **off**. F9 saves `Enabled` to the ini, so check `Enabled=1` before
  measuring. Texture mip bias changes need a restart.
- ReShade's tag can call an HDR image SDR: the game switches to HDR after the title screen, past the swap chain. Since 0.4.5 the
  log, reports and capture tags go by the game's last pass; older ones do not, so decode a flat grey shot as PQ. A RenderDoc
  session leaves HDR off in the game's settings.
- Before replacing a pass of the game, read the whole pass (`tools/game_shaders.py`). Our AO upscale left out its change by distance.
  It showed only far away and only with RR on, and a player found it after ten weeks.
- A bound register the shader does not declare still holds some earlier pass's memory. Check `src/shader_registers.hpp` before editing
  or reading constants by slot.
- Reading memory the game has only reserved makes it real: one full scan of its heaps added 8 GB to the game. Scan pages that are in
  memory (`TaaJitter::FindObjects`), and compare the game's memory with and without a change like that.
- While a list is recorded, the constants of other lists can be a frame old. What a frame was drawn with shows at submission.
- Tune the DLSS jitter on frames of the game (`tools/dlss_bench/jitter_cycles.py`): a smoother test picture misled us. Judge flicker
  in the running game, since a replayed loop jumps where it ends.
- Faults can come in stretches: the light drop-out showed in 15 of 17 starts in one hour and in 1 of 10 after it. Mix starts with and
  without a change and compare only within the same stretch.
- Wind gusts change motion within frames, so A/B foliage by alternating frames (`treebatch alternate`), not by separate dumps.
- For "this draw gets no motion", first check that it reaches the path at all (`npctest`, `vegstats`), then its rules.
- Effects drawn at the wrong place while upscaling: a screen-size or rectangle constant, or a command list on the wrong
  side of the TAA. `burst <frames> <pipeline name>` captures the moment (`docs/recon.md`, "Particles under upscaling").
- DLSS 310.x ignores the bias-current-color mask in presets F, K, L and M at DLAA. Rebuilding wind per pixel in the
  prepass costs more than drawing the grass again. Both were measured; don't retry them.
- A crash report at `eldenring.exe+0xC59276` on normal exit is the game's own and harmless.

## Decisions that stand

- DLSS runs at the TAA, before tonemapping. Game sharpening stays off.
- FG is off by default, and is not the answer to a low frame rate: find the cost instead.
- `RtShadowRayGen=4` (temporal blue noise) is the default. Vegetation in ray tracing updates every frame, never throttled.
- `Preset=0` keeps meaning NVIDIA's default, so existing settings survive.

## Open

1. With ray tracing on, some grass still flickers at 50%, the noise of its few shadow rays (`docs/raytracing.md`, "Boiling grass").
   0.4.6 calmed only the ground farther away there.
2. Watch for player reports on 0.4.7 (Nexus posts, GitHub issues). For faults we cannot reproduce, ask for a report zip instead of
   hunting them in long play sessions.
3. Brief dark flashes at high frame rates: no reliable reproducer, so claim no fix (`docs/support.md`). Record suspects with
   `tools/flash_watch`; Mistwood is the next place to try.
4. Shadows that step now and then at Summonwater Village, separate from the game's own static HDR dither grid (`docs/raytracing.md`).
5. Waiting for affected systems: Proton startup (issue #1) and Proton FG, DSR on laptops, other loaders.
6. Frame Generation gets its camera from constants that can be a frame old (`docs/handoff.md`, 0.4.6, last point).
7. The Limgrave forest measured 48.8 fps on 2026-10-21 (4K, 50%, ray tracing Maximum); our rays through foliage were the
   largest saving left (`docs/raytracing.md`, "GPU profile").
