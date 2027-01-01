# Elden Ring DLSS handoff

## 0.4.7 · 2026-12-22

The package was tested on 2026-12-22 from its own zip: offline me3 profile, save copy, ReShade 6.9.1, game 1.17.2, RTX 5070 Ti with
driver 621.47, 4K HDR. SHA-256 of `EldenRingDLSS-0.4.7.zip`: 8c45308c84274cbb69e4cde2753b32c6f4d57f73738e8cc8afe4dc56f0691bfe.
That file is the release. Repeat the checks after a rebuild.

- **AO far from the camera under RR** is the only change
  ([raytracing.md](raytracing.md#far-from-the-camera-where-the-rays-end-2026-12-22-fixed-in-047), with the measurements). One start
  compared it on and off, with the game's rays, without RR and with the game's TAA, at 100 and 50%.
- **RT Maximum, RR and FG 2x** at 50% as a fresh install. 1,556 frames, 0 failed, RR and FG running, 160,618 passes corrected, 0
  constants dropped. Shadow and AO rays redirected, 0 failed or unmapped, `missing` 0. The change by distance was read and drawn in all
  1,473 RR frames.
- **Ray tracing off, DLAA**, with the settings file of 0.4.3 and only the add-on replaced: model K, 2,030 camera offsets right and 0
  wrong, 6.3 GB in memory, no setting written back.
- **Problem report.** 3.6 MB in HDR with RR and FG, with no user name, PC name or Steam ID in it.
- **One start stayed on the loading screen** for the 40 seconds it was given. Other programs had used up the PC's memory at that moment
  (1 GB of commit left), and the same files started normally right after. Its log has no warning the good one lacks.
- **Not covered:** cutscenes (their distances run from 10 to 800 m), the lower ray tracing levels, SSAO off in the menu, other GPUs, places
  beyond the start of Limgrave, combat and long sessions. HDR off, scale changes and combat were last checked for 0.4.6.

## 0.4.6 · 2026-12-22

The package was tested on 2026-12-22 from its own zip: offline me3 profile, save copy, ReShade 6.9.1, game 1.17.2, RTX 5070 Ti with
driver 621.47, 4K. SHA-256 of `EldenRingDLSS-0.4.6.zip`: 658400e004008a73937e22fef30a57f6bfaa4e26bae959e372de4366f0307060.
That file is the release. Repeat the checks after a rebuild.

- **Steady distant grass and smooth fading** (`EvenJitter`, `SmoothFades`; [recon.md](recon.md#the-order-of-the-jitter-changed-in-046)).
  The flicker was measured before and after at 33, 50, 58, 67, 77 and 100% and with ray tracing Low and Maximum, the fading also with
  RR, all with development builds in one view: the valley from the chapel outside the Stranded Graveyard. In the release both
  checkboxes switch at once and save.
- **Camera offset.** In seven starts DLSS was told the right one in 27,399 frames and a wrong one in 6, each at a change of the render
  scale. In two of them, after a longer stay in the menu, the filter was found half a second late, and the order of the game's own
  positions covered it.
- **Memory.** 6.1 to 6.6 GB in the world in every run. With 0.4.5's search it was 14.7 GB.
- **RT Maximum, RR and FG 2x** at 50% as a fresh install. 1,318 frames, 0 failed, RR and FG running, 135,125 passes corrected, 0
  constants dropped. Shadow and AO rays redirected, 0 failed or unmapped, `missing` 0.
- **Upgrade.** Only the add-on replaced over 0.4.5's settings file, which has neither of the new keys. Both changes are on, with 12
  positions at 50% and 18 at 67%. The picture is the same at 50, 67 and 100% and without DLSS.
- **HDR and SDR.** The runs above were in HDR10. One start with HDR off gave the same picture at 50, 67 and 100% and without DLSS (mean
  difference under 2 of 255), with 669,702 passes corrected and 0 failed.
- **Combat, death and loading** at 50% with ray tracing off: the Tree Sentinel, the death and the respawn. The picture stayed clean, and
  all 12,610 offsets were right, also after the loading screen, where the constants were a frame old 152 times.
- **Problem report.** 3.6 MB in HDR with RR and FG, 4.4 MB in SDR, with no user name, PC name or Steam ID in them. New is the line
  "Camera offsets".
- **Not covered:** other GPUs, places beyond the start of Limgrave, and long sessions.
- **Known, not fixed.** With ray tracing on, some grass still flickers at 50%, the noise of its few shadow rays. At 33%, very thin edges
  look slightly more stepped than before.
- **Lead for Frame Generation.** Streamline also gets the camera from the constants of the latest scene draw while the TAA is recorded.
  In one run with FG they were a frame old in 214 of the first 450 frames counted and in none of 8,450 later ones. The right ones are
  known when the lists are submitted.

## 0.4.5 · 2026-12-21

The package was tested on 2026-12-21 from its own zip: offline me3 profile, save copy, ReShade 6.9.1, game 1.17.2, RTX 5070 Ti with
driver 621.47, 4K. SHA-256 of `EldenRingDLSS-0.4.5.zip`: 188a9b0679d2e111e6d5ef70a23e115af7dcf2eb28042a8e3fc71d2e49ca7acf.
That file is the release. Repeat the checks after a rebuild.

- **Steady surrounding light** (`LightZoneFix`, [recon.md](recon.md#light-that-drops-out-for-a-few-frames-worked-around-in-045)).
  In the 70 minutes in which the drop came most, 15 of 17 starts showed it with the workaround off and none of 9 with it on (builds
  before the final one). In the 40 minutes after, 1 of 10 and 0 of 11. All at 4K and 50% with ray tracing off.
- **RT Maximum, RR and FG 2x** at 50% as a fresh install. 851 frames, 0 failed, RR and FG running, 84,405 passes corrected, 0
  constants dropped. Shadow and AO rays redirected in every RR frame, 0 failed or unmapped, `missing` 0.
- **Upgrade.** Only the add-on replaced over 0.4.4's settings file, which has none of the new keys. It runs with the light
  workaround on.
- **HDR and SDR.** The runs above were in HDR10. One start with HDR off gave the same picture at 50, 67 and 100% and without DLSS, with
  170,711 passes corrected and 0 failed. Log and report name the output right in both, also when it is switched in the title menu.
- **Effects at render scales below 1.** At the First Step grace the flame, its glow, sparks, mist, light shafts and distant haze sit
  at the same place and size at 50, 67 and 100% and without DLSS.
- **Problem report.** Twenty seconds save as 3 to 6 MB. Recording costs 0.02 ms a frame at 67% and 0.28 ms at 33%. F8, the notification
  sound, live scale changes while recording and the files' privacy were checked: no user name, PC name or Steam ID in them.
- **Not covered:** other GPUs, combat and long sessions.
- **Known, not fixed** (both fixed in 0.4.6, and the first was not the shadows: see `docs/recon.md`). Both at 50%:
  - Soft shadow edges on grass 50 to 100 m away flicker by 2 to 9 brightness steps out of 255 (0.5 at 100%), in 0.4.4 too. Fewer jitter
    positions helped in some recordings and not in others.
  - Some far trees (top right of the view from the chapel stairs) show combs and slanted lines about 4 pixels apart, faint at 67% and
    gone at 100%. None of these removes them: model K, 8 jitter positions, no tree motion vectors, texture mip bias -1 or 0. The game's
    own dither of far trees is the suspect.

### Problem reports

`ProblemReport=1` or the overlay's "Problem report" keeps 20 seconds in memory and F8 writes `reports/report_<time>.zip`
(`src/problem_report.hpp`, `light_watch.hpp`, `report_picture.hpp`, `report_light.hpp`; steps for players in `docs/support.md`).
Read one with `python tools/light_watch.py report.zip --sheet frames.png`. `ProblemReport=2` is the full development form.

- **Checked offline** (`erdlss_regressions --report <folder>`): names removed, the log picked, a whole report from settings to zip,
  a planted flash found by the reader, and both picture passes on an RTX 5070 Ti.
- Generated frames are not in the pictures. A fault only they show needs `tools/flash_watch`.
- **HDR.** ReShade's tag stays at sRGB when the game switches to HDR on the test PC. The report names the output by the game's last
  pass and adds ReShade's tag when they differ.
- **Frame Generation state.** Streamline's tagging at the TAA now restores the game's list state at once. Before, the ways out that
  leave the draw to the game (first frame, scale changes, loading) skipped it. Found by reading; no symptom was tied to it.
- **Faults that come in stretches.** The light drop-out showed in nearly every start for an hour and then hardly at all. Mix starts
  with and without a change and compare only within the same stretch: clean starts in a quiet one prove nothing.

## 0.4.4 · 2026-12-21

The package was tested on 2026-12-21 from its own zip: offline me3 profile, save copy, ReShade 6.9.1, game 1.17.2,
RTX 5070 Ti. SHA-256 of `EldenRingDLSS-0.4.4.zip`: 1d72cb7a59caafa5179283077448f9f394fed7cb890e1c648c43246a314d22f2.
That file is the release. Repeat the checks after a rebuild.

- **SR, 4K, RT off.** Six scales from 0.33 to 0.85, then 1.00. NGX reported the requested model for E, J, K, L and M. Auto gave K at
  58% and above, M at 50% and L at 33% on this card. An unknown preset falls back to Auto. F9 saves both ways.
- **RR, RT Maximum, 4K and 1080p.** NGX reported D, E and F as requested. Shadow and AO counters advanced once per frame
  with zero failed or unmapped. `missing` was 0 at 4K and 1 at 1080p: the guard for a view that is still loading,
  unchanged since 0.4.3. It stayed at 1 for 6,554 evaluations.
- **FG.** Off, 2x, 4x, 6x and dynamic switch live; so does the UI recomposition request.
- **Upgrade and HDR.** A 0.4.3 settings file works unchanged (`Preset=0` still follows NVIDIA) at 4K HDR10 with the separate
  HDR add-on: DLAA, 67%, off and on.
- **RR and FG in HDR10.** With the HDR add-on, RT Maximum, RR and 2x FG: PQ grid strength 0.998 against 0.004 for sRGB, peak
  about 550 nits. It stayed at 0.998 through FG off, 4x, 6x and dynamic, RR off and on, and 50% and 100% scale.
- **Washed-out HDR is not ours.** The first four runs left out the HDR add-on while the game's HDR was on, so they showed a
  grey picture: sRGB grid 0.990, peak 34 nits. The game with no ReShade or add-on (me3 only) measured the same in the same
  view, as did the package with DLSS off. One PC, game 1.17.2; the driver's source query was unavailable in every run.
- **Stability.** Seven launches, up to 30,000 frames, zero evaluation failures.
- **Not covered:** other GPUs, combat and long sessions.
- **High-FPS flashes: not reproduced.** `tools/flash_watch` recorded 30,151 frames in Stormfoot Catacombs and just
  outside at 1080p, 27,747 of them with FG on: standing, panning, walking, after scale changes, with preset L and with
  RR. None was a whole-screen flash. The recorder sees only part of the generated frames (about half at 2x), and Mistwood
  was not revisited, so this is not evidence of a fix. On PQ images the 4% threshold means roughly 11 to 14% less light, and
  the recorded case was in SDR, which these runs did not match.

## 0.4.4 changes · model selection and HDR checks

Read the [model comparison](../tools/dlss_bench/README.md) and [Summonwater controls](raytracing.md).
SR Auto is -1. Leave 0 as the explicit SDK default to preserve existing settings. RR Auto stays 0.
Use independent controls for the UI request and FG mode. Record the actual NGX model for the active
mode where available. The overlay should distinguish a request, a report and a driver override.
A fixed grid in the water was measurable in the native HDR composite. The user's intermittent shadow
stepping is still open. No new rate limit, history blend or brightness change was introduced.

Local regression suites passed 389 CPU, 391 installed executable, 859 NPC, 521 tree, 437 water and
562 NGX checks (overlapping). The diagnostics ran in a separate offline profile. The normal install
and public 0.4.3 package are unchanged.

## 0.4.3 · 2026-12-20

Use the [upgrade guide](support.md) and [RR capture protocol](raytracing.md). Older notes below describe previous builds.
The public package uses ReShade 6.9.1 with full add-on support and the signed DLSS 310.9.16 runtimes.
Keep the untracked local handoff and capture files out of the public branch.

- All tree animation dispatches and geometry refits pass through. The mod has no throttled raster path.
  Track `rtinfo` after a few seconds of gameplay to separate active refits from title-screen averages.
- `init_pipeline` and `bind_pipeline` select shadow and AO shader identifiers for the bound state object.
  Test `rtgen` for redirects, copies and AO draws with zero failed or unmapped events. Expect zero redirects
  with RT off, with RR off or on an unknown pipeline.
- Use `rr` to check ordered submissions and missing guide buffers. Crossings of the CPU Present counter
  alone are normal. The zip check recorded 2,678 ordered RR evaluations and zero missing across loads,
  render-size transitions, switching RR off/on and a pan. Verified the guide ranges and signed mask at
  3840×2160, 2572×1448 and 1920×1080. A fast pan with 74.9 pixels of median motion had zero active hint pixels.
- With game RT disabled, two eight-frame captures at native and 67% showed tree patches every frame,
  SR and zero custom rays or RR hints. Keep separate reports open for high-FPS flashes and Linux.
- Re-run the CPU, installed executable, NPC, trees, water and NGX suites before publishing. This build passed
  350, 352, 820, 482, 398 and 463 checks respectively (the suites include overlapping checks).

## 0.4.2 · 2026-12-20

Start with the [support guide](support.md) and [changelog](../CHANGELOG.md). This D3D12
add-on uses ReShade API 21. Use the 6.9.1 full add-on runtime and matching headers.
Check any local installation notes in `docs/handoff.local.md` if present. Keep per-machine
instructions, unpublished reports, local captures and logs out of commits.

- **Compatibility.** Source headers match ReShade v6.9.1 (564c6c1b) and its Dear ImGui
  submodule (144727fa). API 21 passes GPU addresses to the acceleration structure and ray
  dispatch events. Check the custom shadow and AO counters as well as the NGX status.
  A running RR feature alone was insufficient to catch missing ray replacements.
- **Weather.** Rain and drifting lights use indirect draws into the upscaled scene.
  `indirectfx off` and `indirectfx on` toggle the correction for comparisons.
  `passlog` marks the draws as `indirect expanded to target`. The state is restored
  before the next graphics draw. Native resolution skips the correction.
- **Tree wind.** `treedistance 50` fades only wind motion from 37.5 to 50 m. Use
  `treedistance 0` to restore unlimited range. Keep separate test cases for distant
  canopy shimmer, strong moving shadows with FG off, and brief high-FPS flashes with FG on.
- **Scale changes.** Check both render dimensions and mip bias. Only the latter needs a
  restart. `--gpu` exercises SR and RR at 67%, 85%, 80%, 99% and 100%. See
  [reconstruction notes](recon.md) for the rest transition and geometry test.
- **Open.** The intermittent high-FPS flash needs a reliable reproducer. At 1080p SDR in
  Mistwood, 67% preset L, a development run with 2x FG showed isolated dark frames.
  Later controls with and without FG were inconclusive. Avoid claiming a fix. The Linux
  fallback, optional Proton FG, DSR on laptops and interactions with other loaders need
  confirmation on the affected systems.

See the [build and GPU checks](../README.md#building). The package script checks NVIDIA
signatures and verifies each archived file against the build. Test the resulting zip offline
with an isolated me3 profile and a separate save. Check that the screen switches into the
intended color space after the title screen. Preserve the original graphics file.

## Historical notes from October 2026

The following entries describe previous builds and test environments. See the release guide
above for current installation instructions.

## Status in October

| Stage | Status |
| --- | --- |
| 1. Recon | Done (2026-10-08) |
| 2. DLAA (DLSS at native resolution) | Done, in the everyday install |
| Wind motion vectors (grass, bushes, trees) | Done, in the everyday install |
| 3. Upscaling (render below native, DLSS upscales) | Works; in the everyday install at 50% with preset M |
| Ray tracing cost (distance-based BLAS refits) | Done, in the everyday install (halves the RT cost on Maximum) |
| DLSS Ray Reconstruction | Everyday and dev installs (2026-10-11); with our own ray generation shaders (below) |
| Own ray generation shaders (render-size AO, 1 ray, blue noise) | Everyday and dev installs (`RtShadowRayGen=3`); 0.2.0 defaults to 4 (temporal) |
| 4. Release | v0.1.0 on GitHub (release zip) and Nexus Mods (2026-10-11) |
| Motion vectors for enemies and animals | Everyday and dev installs (`NpcMotion=1`), +0.2-0.3 ms (2026-10-11) |
| Tree motion vectors at 50% | Were lost from 2026-10-10 (resolve viewport); fixed, everyday install updated |
| Object-only motion blur | Everyday and dev installs (`ObjectBlur=1`), in daily use with the game's blur on (2026-10-12) |
| NVIDIA Reflex (injected at the present) | Everyday and dev installs: GPU queue 8 ms shorter, user feels it; ~3% fps |
| Fast travel left the game at full size (grain under RR) | Fixed (6c124ae), everyday and dev installs (2026-10-12) |
| GPU profile (5 places) | Done (2026-10-12): `docs/raytracing.md`, "GPU profile: where the frame goes" |
| Foliage cost in our rays; leaf-shadow popping; a flicker | **Open**, dev install only (83545fe, visual validation pending): see Next steps 0 |
| 0.2.0 release (fast-travel fix, preset E, RR checkbox, water reflection position) | GitHub + Nexus, everyday install (2026-10-19) |
| Native-size water reflections (`WaterReflections=1`) | Done: in 0.3.0 and the everyday install (2026-10-20); `docs/recon.md` |
| Water flickered between the native and the engine's reflection | Fixed (hooks now run in lists decided at submission); user: "water is great now" |
| A ghost had no motion vectors (drawn in the forward pass, which the NPC path skipped) | Fixed: characters' forward prepasses stream like G-buffer draws; user: "everything looks great" |
| Game update 1.17.2 moved the TAA filter's vtable | Fixed (RTTI lookup) in 0.3.0: GitHub release and everyday install (2026-10-20) |
| DLSS Frame Generation (Streamline DLSS-G, `FrameGeneration`) | Done (2026-10-21), in 0.4.0 (off by default) and the everyday install (off, the user's choice: they played 2x-4x on 2026-10-21 and tried 2x again on 2026-10-23 for a forest at about 50 fps, and don't like it) |
| Castle courtyard at 52 fps: NPC patches took 5.3 ms | Fixed (2026-10-21): lookups run together, 0.2 ms, 70 fps there; verified in game; in 0.4.0; `docs/recon.md` |
| Tree wind patches stalled the G-buffer (trees about 2 ms) | Fixed (2026-10-21): patches run before their lists, trees about 0.5 ms, forest 45.6 -> 48.8 fps; checked in game (`treebatch verify`, alternating A/B); in 0.4.0, which turns the trees on by default |
| The game's anisotropic filtering | Already 16x (2026-10-21; `docs/recon.md`) |
| GitHub issue #1, Proton black screen | NGX and NVAPI start on a thread of their own in 0.4.0; untested under Proton, the reporter was asked to try it (2026-10-21) |
| 0.4.0 release (frame generation, the courtyard and forest speed-ups, trees on by default) | GitHub + Nexus, everyday install (2026-10-21) |
| Particle glitches under upscaling (Nexus report; a Living Jar's break shows it) | Fixed (2026-10-23): lists decided at submission, every particle effect's screen-copy rectangle and screen sizes; user-tested in `dist/test-particles` ("pot break looks good"); 0.4.1 on GitHub + Nexus and in the everyday install (2026-10-23) |

The user chose NVIDIA's placement for the upscale (DLSS at the TAA, before tonemapping; "option 1") over upscaling
the tonemapped image at the final composite.

## Installs

Source changes after the 2026-10-12 audit were deployed to **dev only** at 12:52 local time and the game launched
with `eldenring-dlss-dev`; the everyday install is unchanged. The deployed add-on's SHA-256 is
`1307DF1FCA83C6C143BBD58F1B21EA23AE67206A0FCC72224C3BA39C31804D7F`. Its previous add-on and configuration are
backed up in `build/audit/dev-before-fixes-20261012-125204`. After the user's "ready", remote disable/re-enable,
50% -> 67% -> 50%, RR -> SR -> RR, and 50% -> DLAA -> 50% passed in game. NPC patches matched prior frames
with no refused windows; they measured 0.30-0.33 ms in two 60-frame profiles at this spot (no controlled old-build
comparison). Object-blur off/on at DLAA stopped and restarted its transforms. The user pressed physical F9:
Enabled=0, native rendering, our AO off, and its counters fixed at 20339 across two queries; remote `dlss on`
restored 50% and our AO. Output resolution changed to 2560x1440: RR recreated at 1280x720, AO/blur resumed,
the game remained responsive, and evaluation failures stayed zero. Returning to 3840x2160 also recreated RR at
1920x1080, resumed AO/blur, and kept evaluation failures at zero. After the user quit normally, the dev profile
was launched again at 13:06 with Enabled=1, RenderScale=1, ObjectBlur=0 for the startup check. After the user's
"ready", blur stayed at zero camera copies/transforms while off. `objblur on` initialized it live: 60 copies,
59 transforms after two seconds, then 226/225. The original baseline was restored and its ini matches the
pre-test ini exactly: DLSS/RR on, scale 0.50, object blur on, NPC motion and Reflex on. The user subsequently
quit normally; the game and me3 launcher are confirmed closed. The pre-startup ini is backed up at
`build/audit/in-game/before-native-startup.ini` (Enabled=0 persisted by the physical F9 test, though remote
`dlss on` restored the first session's runtime); the original baseline ini with Enabled=1 is in
`build/audit/dev-before-fixes-20261012-125204`. First-session runtime log:
`build/audit/in-game/ReShade-first-session.log`; startup-check log: `build/audit/in-game/ReShade-native-session.log`.
Computer Use screenshot capture worked, but injected F9 and Escape did not register.
Evidence is `build/audit/in-game-validation.txt` and `build/audit/in-game/` (notes, logs, settings and timings;
the old builds and screenshots were deleted on 2026-12-21). RR processing
now follows the enabled settings and successful evaluations, destroyed textures leave the caches, scale increases
create enough input capacity, NPC bone windows are private to each command-list recording, object blur starts state
tracking when enabled live, and the SDK fetch downloads its complete header set without GitHub CLI. Standalone
regressions are in `tests/regressions.cpp` (`pwsh build.ps1 -Tests`; optional native checks:
`build/erdlss_regressions.exe --gpu third_party/dlss/bin/rel`). The targeted F9, scale, resolution-recreation, and
native-startup blur checks passed. Broader visual checks of NPC motion in crowds and a controlled old/new NPC
performance comparison remain. An unexpected NGX error can still affect the
frame whose lighting was already recorded; later frames restore the game's denoisers and recreate the feature.

Two me3 profiles under `%LOCALAPPDATA%\garyttierney\me3\config\profiles`:

- **Everyday** (`eldenring-default`, Start menu "ELDEN RING (me3)"): UnlockTheFps plus
  `natives\EldenRingDLSS` (release DLSS DLL). **Since 2026-10-23 the 0.4.1 release build** (add-on A2E785A2; undo
  copy of 0.4.0 in `Documents\Backups\EldenRing\2026-10-23-before-dlss-0.4.1`), with the Streamline DLLs
  and `nvngx_dlssg.dll`, frame generation off (`FrameGeneration=0`; tried at 2x on 2026-10-23 and switched off
  again, the user doesn't like it); 0.4.0 from 2026-10-21, 0.3.0 from 2026-10-20 and
  0.2.0 from 2026-10-19 before it; undo copies in `Documents\Backups\EldenRing\2026-10-19-before-dlss-0.2.0`,
  `2026-10-20-before-dlss-0.3.0` and `2026-10-21-before-dlss-0.4.0`. Its ini is the one below with
  `RtShadowRayGen=4`, water reflections on by default. 0.4.0 first ran from this profile on 2026-10-23, and its log is
  clean: Ray Reconstruction at 50%, the TAA filter found with 32 jitter phases, native-size water reflections. With
  frame generation on, Streamline 2.14.16 and DLSS-G 310.9.16 load, the swap chain is created through Streamline,
  and in the world it logs "generating, 2 frames shown per rendered frame ... scene 30, UI 30". Before that the
  profile had not started since 2026-10-12; the in-game tests ran from the test copies. Open: a Limgrave forest
  runs at about 50 fps (48.8 measured on 2026-10-21); profile it like the courtyard (`-Round perf`, `gpu_profile.py`).
  Earlier: the build of commit 6c124ae, installed 2026-10-12 morning with the user's
  OK: d0f03f5 (installed after midnight) plus the fast-travel fix and the dev-only GPU profiler. 50% with preset M, enemy and animal motion vectors (`NpcMotion=1`) and the trees' motion at 50% fixed,
  object-only motion blur (`ObjectBlur=1`) with the game's Motion Blur on: the user tried it in this install and
  keeps it ("It seems great"), NVIDIA Reflex injected at the present (`Reflex=1`; the user noticed an improvement),
  on top of the jitter, distortion/sparks/grace-flame fixes and distance-based ray tracing refits. Ray
  Reconstruction on with our ray generation shaders (`RayReconstruction=1`, `RtShadowRayGen=3`, release
  `nvngx_dlssd.dll` 310.9.1), the dev install's setup, turned on the same night at the user's request: measured +1.9
  ms over DLSS M in its first version, about 1.6 ms of that recovered since (render-size AO, 1 sun shadow ray).
  Its ini: `Preset=13`, `RenderScale=0.50`, game sharpening off, game exposure on, chromatic aberration off,
  `WindMotion=1`, `WindMode=1`, `WindTrees=1`, `NpcMotion=1`, `RayReconstruction=1`, `RtShadowRayGen=3`,
  `ObjectBlur=1`, `Reflex=1`. Backups in `build\everyday-backup\`: d0f03f5 (the previous everyday build, before
  the fast-travel fix), bba1275 (before Reflex), ff56979 (with RR), ff56979-noRR
  (its ini before RR), 91d6b47 (the previous everyday build, 50%, M),
  b2ac485 (58%, K), 7182d94 (67%, K), f0e8c12 (DLAA). Only update it with the user's
  explicit OK and with the game closed (`tools/deploy.ps1 -Target main`).
- **Dev** (`eldenring-dlss-dev`, `natives\EldenRingDLSS-dev`, developer DLSS DLLs including `nvngx_dlssd.dll`):
  test builds only. Latest build: the post-audit fixes (2026-10-12, **targeted regression checks passed** above),
  including the six source fixes above and 83545fe's l_rayGenCB edit fix and refits
  following their animation, on top of 6c124ae, the everyday build. Since 56dbb23: Ray Reconstruction (`RayReconstruction=1`,
  used only while the game's ray tracing runs) fed by our own sun shadow ray generation shader with render-size AO
  (`RtShadowRayGen=3`: blue noise, 1 AO and 1 shadow ray per pixel). Ini: `RenderScale=0.50`, `Preset=13` (M),
  `GameExposure=1`. F9 toggles DLSS and saves `Enabled` to the ini: check `Enabled=1` (and the "Loaded. DLSS on" log
  line) before measuring.
- A test copy of the release zip lives in `dist/test` (profile `dist/test/EldenRingDLSS.me3`, and
  `EldenRingDLSS-fps.me3` with UnlockTheFps for frame-rate measurements); not an install the user plays with.
- `dist/test-0.4.0-fg` (2026-10-21): the 0.3.0 zip's layout with the frame generation build, the Streamline DLLs and
  `nvngx_dlssg.dll`, started with `launch.bat` (`EldenRingDLSS-fps.me3`, UnlockTheFps). Ini: the everyday settings plus
  `FrameGeneration=2`. The frame generation and courtyard tests ran here; `ab_capture.ps1 -Folder` points at its
  `EldenRingDLSS` folder.
- `dist/test-particles` (2026-10-23): the same layout with the particle fix build, the user's everyday settings
  (frame generation off), `launch.bat`. Burst captures of a Living Jar's break are in its `shots` folder
  (`sparks`, `break_night`, `break_day` before the fix, `break_fixed` with the radial blur fixed by name; the
  general fix's burst is in `shots` itself).

The user's game settings: Custom, almost everything Maximum (water, shader and GI quality High), ray tracing
Maximum, motion blur off, 4K, HDR on. Game version: App Ver. 1.17.2 = `eldenring.exe` 2.7.2.0 since 2026-10-20 (1.17.1
= 2.7.1.0 before; a copy of that exe is in `Documents\Tools\Ghidra\input`). After a game update, run
`build/erdlss_regressions.exe --exe <eldenring.exe>` before testing in game.

## Capture notes

- HDR: the vanilla game starts in SDR and switches to HDR at the first main-menu click. ReShade.log's output line
  never sees the switch, so don't conclude HDR is off from it. Remote `capture` shots carry the same stale tag (space 1
  in the .txt while the image is HDR10 PQ, e.g. the 2026-10-11 showcase shots); if a converted shot looks flat and
  grey, decode it as PQ (space 3). RenderDoc sessions do save HDR off; remind the user to turn it back on after one.
  A "Game output: 2560x1600 ... SDR" line means the monitor is off or the user is remote.
- If a launch hangs before the game creates its device (no "Redirecting D3D12CreateDevice" in ReShade.log, process
  not responding) and a relaunch fails with "Steam is required", Steam still lists the game as running: the user
  restarts Steam (Steam > Exit), then launch again (happened once on 2026-10-10).
- Every normal exit ends in a WER crash report (int3 at `eldenring.exe+0xC58DB6` on 2.7.1.0, `+0xC59276` on 2.7.2.0,
  a shutdown allocator check). It
  predates this work and is harmless. Windows sometimes skips repeated identical reports, so a missing report is not
  proof of a crash: ask the user how the game closed (2026-10-11: a normal quit without a report).
- Remote command pitfalls: `dlss` without an argument switches DLSS **off** (it compares the argument with "on");
  `rr on|off` saves to the ini. Use `rtgen`, `rtsamples`, `scale`, `rrraw` without an argument to just read the state.

## Everyday workflow

```
pwsh -NoProfile -File build.ps1                       # VS + CMake + Ninja; shaders via fxc (DXBC) and dxc (DXIL)
pwsh -NoProfile -File tools/deploy.ps1 -Target dev    # use pwsh and absolute paths; game must be closed
"$env:LOCALAPPDATA\Programs\garyttierney\me3\bin\me3.exe" launch --auto-detect -p eldenring-dlss-dev
pwsh -NoProfile -File tools/package.ps1               # release zip in dist\ (version from CMakeLists.txt)
```

- Dev remote control: write a command to `remote.txt` in the dev folder; the answer appears in `remote.done`.
  `tools/remote.ps1 "<command>"` sends one; `tools/ab_capture.ps1 -Round <name>` runs scripted rounds (with
  PresentMon frame-time logs; `-Folder` points it at another install, e.g. `dist/test/EldenRingDLSS`; rounds
  `showcase`/`showcasert` made the README's screenshots and frame rates). Commands include `dlss`, `preset`,
  `mv N name` (TAA input dumps), `capture`, `scale <x>`, the wind and upscaling switches, and for ray tracing
  `rtgen [0-4]` (sun shadow ray generation: game's, port, port + render-size AO with PCG, blue noise, temporal blue
  noise), `rtsamples <ao> <shadow>` (0 = game's/default), `rr`, `rrraw none|shadows|all`, `rrpreset`, `rtinfo`.
- NPC motion (dev remote): `npc` (stats; `npc on|off` switches and saves), `npcstage 1|2|3`, `npctest <m>` (shifts
  every previous pose so everything the path draws shows motion), `npcdist`, `npcbones`. Trees: `windstats`,
  `windtrees on|off`, `treebatch on|off|verify|alternate` (where the wind patches run; `verify` checks each one at its
  draw and adds counts to `windstats`). `Dred=1` in the ini turns on
  D3D12 crash breadcrumbs; after a GPU hang the report is in the log and `shots/dred.txt`.
- `tools/mem.py` reads, searches and writes the running game's memory from outside; works under RenderDoc too.
- Analysis scripts in `tools/` (Python venv at `.tools\venv`): `mv_check.py` (motion dumps), `shots.py`,
  `wind_check.py`, `tree_check.py`, `prepass_check.py`, `blue_noise.py` (regenerates `src/blue_noise.hlsli`).
- RenderDoc 1.46 is in the shared `Documents\Tools\RenderDoc`, launched through an me3 profile whose only native is `renderdoc.dll` with `load_early = true` (F12;
  captures land in `%LOCALAPPDATA%\Temp\RenderDoc`, moved to `captures/`). Newest: `er117_npcs_f978.rdc` (a soldier
  and sheep moving, motion blur off; analysis in `captures/npcs/`), `er117_rtmax_*` (ray tracing; its DXIL libraries
  dumped to `captures/rtlibs/` by `tools/rdc_rtlibs.py`). Scripts: `qrenderdoc.exe --python tools/rdc_*.py` with
  `ER_*` environment variables (each script documents them); `rdc_thumb.py` saves a capture's preview image.

## Release and outreach

- GitHub release v0.1.0 (`EldenRingDLSS-0.1.0.zip`, SHA-256 `0AEBC833...C07A`): an me3 profile, the add-on, NVIDIA's
  release DLSS DLLs, a commented ini (DLAA, F9, wind motion vectors on), `INSTALL.txt`, licenses. ReShade is not
  included (users take `ReShade64.dll` from the installer with 7-Zip). Tested in game from the zip.
- Nexus Mods page 11315 (nexusmods.com/eldenring/mods/11315), published 2026-10-11 by the user: the same zip, mod
  manager download off (Vortex cannot set up me3), requirements me3 and ReShade (off-site), permissions: no
  re-upload, modification/conversion/asset use with credit, tags Performance Optimization, ReShade, AI-Generated
  Content; GitHub as a download mirror; no donation points (NVIDIA asks to be notified before commercial use).
  Since 2026-10-23 the permissions follow the MIT license: other mods that use our files may also earn donation
  points or be sold. Re-upload stays off because the zip and the add-on contain NVIDIA's code, and the author notes
  say forks take those parts from NVIDIA's SDKs under NVIDIA's terms.
- Not posted yet (drafts in `dist/outreach.md`, local): Reddit (r/EldenRingMods, r/nvidia), PCGamingWiki
  (Modifications entry and upscaling row), the ReShade forum.
- For the next release: the comparison slider pairs the game's TAA (sharpened) with unsharpened DLSS, captured 36 s
  apart while the light changed; a fairer pair would be back-to-back, possibly with `GameSharpening=1`.
- **0.2.0, released 2026-10-19**: GitHub release and Nexus file, page and replies (drafts in
  `dist\nexus\page-0.2.0.bbcode` and `replies-2026-10-19.json`, local only). Before it the Nexus page had 323 unique
  downloads and six unanswered comments, two of them about no frame-rate gain: 0.1.0 stops upscaling after the first
  loading screen (fixed in 6c124ae). `ab_capture.ps1 -Round rrshow` made the page's RR images (SR, RR with our rays,
  RR with the game's rays, TAA; each with frame times and the DLSS ones with a GPU profile). The remote control works
  in release builds too, so `dist\test-0.2.0` (the zip plus ReShade64.asi, RenderScale=0.50, `EldenRingDLSS-fps.me3`
  with UnlockTheFps) can run `ab_capture.ps1 -Folder <its EldenRingDLSS folder>` rounds.
- **0.3.0, released 2026-10-20** (the user OK'd the GitHub release, the Nexus update and the everyday install): the
  1.17.2 fix, native-size water reflections, characters of the forward pass (the ghost) and the stencil class rule
  (`CHANGELOG.md`). Tag v0.3.0 at 142a1d0, GitHub release with `EldenRingDLSS-0.3.0.zip` (SHA-256 `581AC40C...789F`;
  notes in `dist\release-notes-0.3.0.md`, local); regression checks and the 2.7.2.0 executable check passed; its
  add-on is the build the user tested in game (`dist\test-0.3.0`) but for the version resource. Nexus: the file as
  the update of 0.2.0 and the page from `dist\nexus\page-0.3.0.bbcode` (local).
- **0.4.0, released 2026-10-21** (the user OK'd the GitHub release, the Nexus update, the issue #1 comment, the
  everyday install and trees on by default: "Yes to all 3"): frame generation, the NPC lookups run together, the tree
  wind patches before their lists, NGX and NVAPI off the device thread, `WindTrees=1` by default (`CHANGELOG.md`).
  Tag v0.4.0 at 45c49aa, GitHub release with `EldenRingDLSS-0.4.0.zip` (SHA-256 `667DF495...CC4A`; notes in
  `dist\release-notes-0.4.0.md`, local); regression checks passed (NGX 57, NPC 497, trees 159, water 75, executable
  29). Its add-on differs from the build the user played (`dist\test-0.4.0-fg`, 78C29770) only in the `WindTrees`
  default, a tooltip and the version resource. Nexus: the file as the update of 0.3.0 (0.3.0 archived, virus scan
  "Safe to use"), version 0.4.0, the summary (350 characters, now naming frame generation), the page from
  `dist\nexus\page-0.4.0.bbcode` (local), and the sticky 177857019 announces 0.4.0.
- **0.4.1, released 2026-10-23** (the user: "Do both, show me the Nexus replies first"): the particle fixes of
  3b865fd. Tag v0.4.1 at 5f37127, GitHub release "Elden Ring DLSS 0.4.1" with `EldenRingDLSS-0.4.1.zip` (SHA-256
  `A3504B24...55EC`; notes in `dist\release-notes-0.4.1.md`, local); regression checks passed (NGX 57, water 75, NPC
  497, trees 159, executable 29). Only the add-on (and INSTALL.txt's version) differs from 0.4.0's zip. Nexus: the file
  "Elden Ring DLSS 0.4.1" as the update of 0.4.0 (archived), version 0.4.1, the page from
  `dist\nexus\page-0.4.1.bbcode` (local: the 0.4.1 changelog and "from 0.4.0, replacing EldenRingDLSS.addon64 is
  enough"); virus scan "Safe to use". Posted 2026-10-23 ~20:45 after the user's "Yes, post all three": reply
  178135107 in Ver3ion's thread 177485424 (the particle fix, and on their frame generation slowdowns, RTX 4090 at 4K
  with an RTSS cap of 156 in Reflex mode: try without the RTSS cap or with the NVIDIA Control Panel's Max Frame Rate,
  since both set Reflex's options), reply 178135122 in YuiAragaki1121's thread 177992826, and the sticky 177857019
  now announces 0.4.1. Checked after a reload: nested in the right threads, the sticky is our only top-level post.

## Ray tracing with our own ray generation shaders (dev)

Details: `docs/raytracing.md`, "Our own shadow ray generation shader in the game's pipeline".
- The add-on hooks the native device's `CreateStateObject` (vtable slot 62) below ReShade, because ReShade 6.8
  rebuilds edited state objects without their local root signatures, and appends `rt_raygen.hlsl`'s library plus an
  association to the game's ray generation local root signature. The sun shadow dispatch runs ours through a copy of
  its ray generation record in the add-on's upload ring; the game's shader table is never written.
- With RR (modes 2-4): 1 AO ray per pixel at the render size into the shadow output's unused 4th channel, copied
  after the dispatch and drawn into the game's AO target (`ao_upscale.hlsl` PSFull); the game's half-size AO dispatch
  is skipped; 1 sun shadow ray per pixel instead of 2. Cheaper than the game's path (about 1.6 ms at 4K/50%).
- The game's sin hash made a "mirage" wave in distant grass under RR; PCG or blue noise fixed it. Temporal blue
  noise (mode 4, a frame index written into `g_sceneCB`'s padding) is the default since 2026-10-19, the user's pick
  ("it looks great"); plain blue noise (mode 3) looked the same in a live A/B.
- Noise the user still sees in grass at 50% is the upscale, not the ray tracing (it stays with the game's AO, with
  the shadow denoiser on and with RR off; calmer at 67% and DLAA). The user keeps 50% for the frame rate (50% 58,
  58% 49, 67% 46 fps at that spot with RR).

## October follow-up

**Done 2026-10-21 (the user's requests of 2026-10-20):** the castle courtyard (52 -> 70 fps: the NPC patches' barriers,
`docs/recon.md`, "The castle courtyard"), DLSS Frame Generation (`docs/recon.md`, "DLSS Frame Generation"; the user
preferred 2x at first, and off once the courtyard ran at 70 fps) and the anisotropic filtering check (the game already
uses 16x). Then, on the user's request, the trees the same way (`docs/recon.md`, "The tree wind patches stalled the
G-buffer"): about 1.5 ms saved in a forest. All of it went out as 0.4.0 the same day.

**Next:**
- **Nexus replies posted 2026-10-21 14:53 with the user's OK** (texts in `dist\nexus\replies-2026-10-21.md`,
  local): to Ver3ion's particle details (177972135), to Kagerrriter's laptop RTX 5060 without a gain at 1440p
  (177972147: version, FPS with F9 off against the 60 cap, preset K or E; asked for F9 on/off FPS and a log), and to
  Maooq that frame generation is in 0.4.0 (177972165, the promised follow-up). Watch for their answers.
- Streamline logged "ERROR RSYNC: Flip queue is empty!!!" once at the title screen (2026-10-21); harmless so far,
  not looked into.
- **Nexus report (Ver3ion, thread 177485424):** light particles under upscaling sometimes move the wrong way for a
  moment and then snap back, with occasional artifacts around them (easy to see after burning the Erdtree). Their
  answer of 2026-10-21 01:06: only while upscaling, too hard to film; easiest to see with an endgame save where fire
  particles are dense, moving the camera. To reproduce, the user needs such a save. The same player sees no visible
  difference from the wind motion vectors (answered: subtle, mostly at 50-58%). **Likely fixed 2026-10-23** (not in
  a release yet): a Living Jar's break reproduced the class of bug, and the fix covers both causes found (lists on a
  new side of the TAA, the screen copy's rectangle); `docs/recon.md`, "Particles under upscaling". The embers
  themselves are untested (no save after the Erdtree burns).
- **GitHub issue #1, Proton black screen (answered 2026-10-20):** the reporter's 0.1.0 log stops while NGX starts
  inside `OnInitDevice` (ReShade's init_device event): under Proton NGX finds the driver through
  `/run/host/usr/lib/nvidia/wine`, then nvapi64.dll creates a D3D11 device and a 1x1 swap chain on another thread,
  and nothing more is logged; likely a deadlock with the device setup. Since 0.2.0 `Reflex::Init` (NvAPI_Initialize)
  runs there too, even with Reflex off. Asked for a ReShade-alone test and a 0.3.0 log. Since 2026-10-21 NGX and
  NVAPI start on a thread the game does not wait on (`StartNvidia` in `src/addon.cpp`), and Streamline is skipped
  under Wine. The reporter answered 2026-10-21 06:10 UTC: ReShade alone runs; the 0.3.0 log stops in the same place.
  Their Proton log (WINEDEBUG with seh and loaddll) shows the device thread loading `nvngx_dlss.dll` and
  `nvngx_dlssd.dll`, then dxvk-nvapi's `NvAPI_D3D12_CreateCubinComputeShaderWithName` (and `...Ex`) returning
  "Invalid argument", and nothing more from that thread. Our comment of 2026-10-21 (issuecomment-6323542495) asks
  them to try 0.4.0: if NGX still hangs there, the game should run on its TAA and log "NGX and NVAPI have not
  finished starting after 20 s".

0. **Broader NPC motion checks, then test the 83545fe foliage changes** (game closed;
   targeted post-audit checks passed; original 50% DLSS/RR settings restored;
   `docs/raytracing.md`, "Foliage in our
   rays, and a flicker"). At the second forest spot (the user's character beside leaves that popped):
   a. After loading in, remote `rtsamples`: more than one distinct set (different shadow fields) confirms the cause.
   b. Screenshot bursts a minute apart (`capture fl_<name><i>` x8; center brightness steady across the 8) and the
      user's eye: no whole-view flicker, no popping leaf shadows. `rtinfo`: refits following their animation
      against the schedule (about 26 per frame there).
   c. If stable: `ab_capture.ps1 -Round rtfoliage` again, then the AO alpha A/B (`rtalpha off on` vs `rtalpha on on`,
      4 s each; the user looks under the trees by brightness). If AO without the alpha test stays invisible, make it
      the default while our AO feeds RR (was in the flickering build, taken out until re-checked).
   d. Then the everyday install, with the user's OK: its 6c124ae writes back only the ray counts and seems free of
      the flicker, but has the refit/animation disagreement (leaf shadows that pop near the player).
1. **Fast-travel fix in everyday play** (6c124ae, in the everyday install since 2026-10-12): before it, after any
   loading screen the engine stayed at full size, DLSS and RR stopped, and the game's denoiser got our 1-ray AO and
   shadows (grain on the character, walls and ground). Tested in the dev install (two fast travels, back at 50% within
   about 150 ms), not yet in the everyday one. If grain shows after a load, the log's last `Scene: screen percentage`
   line tells whether the scale came back (0.500); in the dev install remote `preset 13` recovers it.
2. **Savings from the GPU profile** (`docs/raytracing.md`, "GPU profile: where the frame goes"): no 3-5 ms of
   redundant work; RR is a fixed 4.1 ms. In order: our rays in the forest (1.1 -> 4.5 ms; likely alpha-tested
   leaves: shorter AO rays or opaque foliage for AO), acceleration-structure builds in fights (up to 2.9 ms), the
   game's shadow denoiser still running under RR (0.17 ms), `SharpenFilter` with sharpening off (0.07 ms), the
   stretch (0.5 ms). Profile again with `gpuprofile 60 <place>` and `gpu_profile.py --compare`.
3. **Reflex** (docs/recon.md, "NVIDIA Reflex, injected at the present"): the sleep works (8-9 ms per frame, the frame's
   GPU work queued 8 ms less) and the user noticed an improvement. Open: whether the game reads input after the sleep
   (hook its input call and timestamp it against the markers), and a hook at the game's own frame start if the input
   timing shows the sleep is too late. In the everyday install since 2026-10-12.
4. Object-only blur, open edges: idle with the game's Motion Blur off is untested by measurement (bba1275 gates it on
   the blur pass; with the blur on the user tested this build in the everyday install). Watch for a pixel of blur on
   silhouettes while strafing and on swaying grass and trees (docs/recon.md, "Object-only motion blur").
5. RR's responsivity mask on vegetation (preset F only; negative values favor stability) for the grass at 50%.
6. The outreach drafts above, one at a time with the user.
7. NPC motion edge, addressed 2026-10-20: a part with the game's velocity draws is now drawn here when its draw
   writes the other characters' stencil class (docs/recon.md, "A ghost without motion vectors"). It happened once
   (four materials, just before the user quit); a fight with soldiers in the player's armor would confirm it.
8. Older items: broader robustness (the first frame of a new command-list kind; targeted live scale and resolution
   transitions passed on 2026-10-12), performance of the stretch and full-size post-processing (about 1 ms).

## Earlier commits

See `git log`. 2026-10-12: GPU profiler (fe36062, resolve fixed in 7f1dee1), fast-travel fix
(6c124ae), foliage switches and the refit/flicker fixes (83545fe, untested). 2026-10-11: release packaging and README (bf33a45, d20a54c, 28007e3, 3962d3e); our ray generation
shaders in the game's pipeline (6d7c0b1), render-size AO into RR and PCG noise (9c60c29), blue noise (23b8223),
temporal blue noise option (9ffc216), 1 sun shadow ray (56dbb23), the NPC motion vector finding (7883869).
