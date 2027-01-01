# Changelog

## 0.4.7 (2026-12-22)

- From 0.4.3 or later, replace only `EldenRingDLSS.addon64`. The NVIDIA files and ReShade 6.9.1 stay the same. Keep your INI files.
- **Distant trees, rocks and cliffs have their ambient occlusion back under Ray Reconstruction.** The rays for it only reach the
  surroundings of the camera. Farther away the game changes to ambient occlusion computed from the picture, but since 0.2.0 the
  add-on's own rays (`RtShadowRayGen=4`, the default) left that part out. With Ray Reconstruction on, nothing beyond 110 m had any (in
  some cutscenes much nearer), and it looked flat. The game's now takes over there, as it does without Ray Reconstruction. In a test
  view at 4K, the distance has 1.86 stops from dark to bright instead of 1.61, and the game's own picture has 1.84. Sun shadows were not
  affected. Thanks to the player who noticed it.
  [What was found](docs/raytracing.md#far-from-the-camera-where-the-rays-end-2026-12-22-fixed-in-047).

## 0.4.6 (2026-12-22)

- From 0.4.3, 0.4.4 or 0.4.5, replace only `EldenRingDLSS.addon64`. The NVIDIA files and ReShade 6.9.1 stay the same. Keep your
  INI files: the two new settings are on without an entry.
- **Distant grass and ground hold still at Performance and Ultra Performance.** The camera's jitter repeated only every 32 (50%)
  or 64 frames (33%), but the DLSS models that NVIDIA runs there remember about 12, so thin detail grew brighter and darker with
  it, about three times a second. It now goes through 12 positions there. In a test view at 4K, visibly flickering pixels fell
  from 21 and 33% (two starts) to 2 and 4% of the grass about 70 m away at 50%, and from 38 to 7% at 33%. Model K gets 16 to 24
  evenly spread positions, which draw still detail more exactly. `EvenJitter=0` brings back the old order.
- **Things that fade look half-transparent.** The game fades trees close to the camera, far trees and distant grass by leaving out
  pixels in a fixed pattern. DLSS showed that as a screen door in front of you and as combs and slanted lines in far trees. The
  pattern now moves every frame, so DLSS averages it, with Super Resolution and Ray Reconstruction, at no measurable cost.
  `SmoothFades=0` leaves the game's pattern. [What was found](docs/recon.md#fading-by-pattern-changed-in-046).
- These two have a checkbox in the overlay, so you can compare on the spot.
- **The game takes about 8 GB less memory while upscaling.** The add-on looks through the game's memory once for the game's camera.
  Since 0.1.0 it also read what the game had only reserved, and Windows then has to back that with real memory: with upscaling or Ray
  Reconstruction on, the game grew from 6 to 14.7 GB on the test PC. Now it stays at 6 to 6.6 GB.
- **DLSS knows the right camera position from the first frame.** For some seconds after each start it was often told the position of
  the frame before (180 to 350 frames on the test PC), and at 100% scale without Ray Reconstruction that could also happen later. It
  makes the picture shake or softens it. [What was found](docs/recon.md#the-order-of-the-jitter-changed-in-046).
- `RenderScale=0.67` now means exactly two thirds: 2560x1440 for 4K instead of 2572x1448.
- Not better: with ray tracing on, the noise of its shadows still makes some grass flicker at 50%. At 33%, very thin edges look
  slightly more stepped than before.

## 0.4.5 (2026-12-21)

- From 0.4.3 or 0.4.4, replace only `EldenRingDLSS.addon64`. The NVIDIA files and ReShade 6.9.1 stay the same. Keep your INI files.
- Add **problem reports** for faults that come and go, such as flashes, lighting that flips and stutters. Turn on recording
  in the overlay, press F8 right after you see the problem, and attach the zip to a GitHub issue. It holds versions,
  settings, the useful log lines, lighting data and, for the last 20 seconds, small brightness pictures of each frame and of
  its light and shadow. Your Windows user name is taken out and nothing is sent. Off by default. [How it works](docs/support.md#problem-reports).
- Keep the light around you steady (`LightZoneFix=1`, on by default). Some seconds after loading, the game can draw the light of the
  area around you black or much too dark for a few frames, also without this add-on. This works around it; the cause is not known.
  In the hour in which it came most, 15 of 17 test starts showed it without the workaround and none of 9 with it. If light still
  flips for you, please send a problem report.
  [What was found](docs/recon.md#light-that-drops-out-for-a-few-frames-worked-around-in-045).
- After DLSS, correct only the constants a pass really reads, and only while they still hold the values the correction was
  made for. Since 0.4.1 a correction could be written into memory that the game had meanwhile given to another pass. No visible
  fault was traced to it.
- Name HDR output correctly in the log. ReShade's tag can stay at SDR when the game switches to HDR.
- With Frame Generation on, restore the game's rendering state as soon as Streamline has its inputs. In frames where DLSS
  does not run, such as while loading or changing the scale, the game's own pass continued without that.

## 0.4.4 (2026-12-21)

- From 0.4.3, replace only `EldenRingDLSS.addon64`. The NVIDIA files and ReShade 6.9.1 stay the same. Keep your INI files.
- Remove old development commands from the add-on, including one that could end the game.
- Super Resolution Auto requests K on RTX 20 and 30 and follows NVIDIA's per-mode recommendation
  on other GPUs. Retain existing explicit settings, including 0 for NVIDIA default. E remains an
  optional legacy CNN choice.
- Select Ray Reconstruction models independently and show the active mode's NGX report when available.
  The driver can override either request. The foliage hint stays off for D and E.
- Expose the existing Frame Generation UI recomposition request as a separate option. FG remains off by default.
- Extend developer captures through RR output and presentation. Add a native HDR pattern check,
  repeatable SR and RR timing sweeps and a recorder for one-frame flashes.

## 0.4.3 (2026-12-20)

- Use **[ReShade 6.9.1 with full add-on support](https://reshade.me/)**. Upgrade 6.9.0 as well as
  6.8. The [6.9.1 patch](https://reshade.me/releases/10394-6-9) reverses a D3D12 change associated
  with flicker and stutters in some games.
- Keep every animation and geometry update for ray-traced vegetation. This removes a source of
  stepping in moving shadows. Expect higher GPU cost with ray tracing enabled.
- Add **RR foliage stability** for preset F. It reduces shimmer on slow leaves. Set it to 0 in
  the overlay if you prefer the unmodified RR output. Tree motion vectors must be enabled.
- Select shadow and ambient occlusion shaders from the ray tracing pipeline bound to each command
  list. An unrelated or unrecognized pipeline keeps its own shaders.
- Update Super Resolution and Ray Reconstruction to [NVIDIA DLSS 310.9.16](https://github.com/NVIDIA/DLSS/releases/tag/v310.9.16).
  Keep the two features' parameters separate, use the RR settings query and recreate RR at the exact render size.
- Use at least 32 jitter positions for RR. Capture depth alongside the material buffers and wait for
  matching submissions after a load or resize. Retain the game's denoisers until RR is running.
- On 0.4.2 with full ReShade 6.9.1, replace `EldenRingDLSS.addon64`, `nvngx_dlss.dll` and
  `nvngx_dlssd.dll` together. Keep your INI files.
  The intermittent high-FPS flashes remain open.

## 0.4.2 (2026-12-20)

**Use ReShade 6.9.1 with full add-on support (API 21).** When upgrading from
0.4.1 on ReShade 6.8, replace both `ReShade64.asi` and `EldenRingDLSS.addon64`. Keep your INI files.

- Fix rain and drifting light effects confined to the upper-left part of the screen while upscaling.
  Correct the final blur when resting at a Site of Grace so it no longer zooms into that corner.
- Fix custom render scales including 80% and 85% switching DLSS off. These use Quality at the
  requested dimensions. The overlay now shows when texture mip bias needs a restart.
- Fix missing custom shadow and ambient occlusion rays with ReShade API 21. Report their actual activity.
- Add `WindTreeDistance` in metres to the overlay and INI. Try 50 for distant tree shimmer.
  The default of 0 keeps the original unlimited range.
- Share jitter and reset history across DLSS and Frame Generation transitions. Pause interpolation
  before display changes. Ignore unrelated graphics devices. High-FPS flashes and laptop DSR
  freezes still need confirmation.
- Fall back to game TAA on a known NGX CUDA descriptor error. F9 retries DLSS. Add explicit
  `AllowProtonFG=1` for experimental testing on Wine or Proton. Off by default, untested on Linux.
- Mark the bundled me3 profile offline. See the [support guide](docs/support.md) for test steps.

## 0.4.1 (2026-10-23)

Fixes:
- Particle effects under upscaling (render scales below 100%): a new effect's first frames, and an effect drawn on
  the other side of the game's TAA than before, were drawn at the wrong size and place for a frame or two, so
  particles seemed to move the wrong way and snap back (reported on Nexus with the embers after the Erdtree burns).
  The add-on now decides when the effect is sent to the GPU instead of guessing from earlier frames.
- The radial blur when a Living Jar breaks showed a box of a blurred, wrong part of the screen below 100%. Every
  particle effect that reads a copy of the screen now gets its rectangle corrected, not only the heat distortion
  (which also fixes a full-screen distortion the old name check missed), and every particle effect's screen-size
  constants are corrected (lit particles used the render size for their light tiles).

## 0.4.0 (2026-10-21)

New:
- DLSS Frame Generation (`FrameGeneration`, experimental, off; also in the overlay): DLSS-G through NVIDIA Streamline
  shows generated frames between the game's own, made from the game's depth and camera, the add-on's motion vectors
  and the frame without its HUD, so the HUD stays sharp. 2x on RTX 40 and 50 cards, 3x to 6x or dynamic on RTX 50;
  Reflex runs with it. Needs hardware-accelerated GPU scheduling, and a restart to switch on from off. At a castle
  courtyard in 4K at 50% with Ray Reconstruction on an RTX 5070 Ti: 70 fps off, 120 at 2x, 168 at 3x, 208 at 4x,
  evenly paced. Not available under Wine or Proton.

Fixes:
- Places with many enemies or NPCs in view ran slowly with `NpcMotion=1`: each character's previous pose waited for
  the one before, so 300 of them at a castle courtyard took 5.3 ms per frame. They now run together in 0.2 ms; that
  courtyard went from 52 to 70 fps (4K at 50%, Ray Reconstruction, RTX 5070 Ti).
- Tree motion vectors (`WindTrees=1`) cost about 2 ms in forests: each tree draw's wind patch made the GPU wait in
  the middle of the game's G-buffer pass. The patches now run together before it, and the trees cost about 0.5 ms:
  in a Limgrave forest 48.8 fps instead of 45.6, against 49.7 with the trees off (4K at 50%, Ray Reconstruction,
  RTX 5070 Ti).
- Under Proton the game could stay on a black screen at start-up (GitHub issue #1): the add-on started DLSS inside
  the game's device creation, and under Proton that start never returned. DLSS and Reflex now start on a thread of
  their own once the device exists, and the game keeps its TAA until DLSS is ready. Not yet confirmed on Linux.

Changed:
- Tree motion vectors are on by default again (`WindTrees=1`, a checkbox in the overlay), now that they cost about
  0.5 ms in a forest at 4K and 50%. An `EldenRingDLSS.ini` kept from 0.2.0 or 0.3.0 still has `WindTrees=0`.

## 0.3.0 (2026-10-20)

Fixes:
- ELDEN RING App Ver. 1.17.2 (`eldenring.exe` 2.7.2.0): the update moved game code the add-on looks for, so 0.2.0 no
  longer found the TAA filter while upscaling. It upscaled with the game's 8 jitter positions (static detail turns
  into a fine dot pattern) and with the scene's jitter, which is now and then a frame stale (presets M and L make the
  world jump). The add-on now finds the filter by its class name in the game's type information instead of a fixed
  address.
- Ghosts and other characters drawn after the lighting (see-through and glowing ones) had no motion vectors, so DLSS
  smeared them as they moved.
- NPCs wearing the same armor or body mesh as your character had no motion vectors on those parts.

New:
- Water reflections at the native size while upscaling (`WaterReflections=1`, on by default, also in the overlay):
  the game traces the water's screen-space reflections at half the render size, so at 50% they had a quarter of the
  native detail and sparkled. The add-on now traces them at the size the game uses at 100%: about 0.2 ms and 170 MB
  of video memory at 4K and 50%.

## 0.2.0 (2026-10-19)

Fixes:
- Upscaling only lasted until the first loading screen: after fast travel, death or any other loading screen, 0.1.0
  fell back to native resolution with the game's TAA until the game was restarted.
- Water reflected the wrong part of the screen while upscaling (render scale below 1): the reflections came from the
  top-left of the view, so a fire or the stars could shine in the water far from where they are.
- Tree motion vectors were missing while upscaling (render scale below 1).
- With ray tracing on, leaf shadows near the player could pop: the add-on's refit schedule now follows each group's
  animation.
- Switching DLSS and Ray Reconstruction on and off, changing the render scale and changing the output resolution in
  game are more robust.
- F9 no longer switches DLSS while Alt, Ctrl or Shift is held (Alt+F9 is the NVIDIA App's record shortcut).

New:
- Motion vectors for enemies, NPCs and animals (`NpcMotion`, on in the zip's settings, about 0.2-0.3 ms). The game
  writes motion vectors for your own character but not for most other characters, so DLSS smeared them.
- Preset E, the older CNN model (`Preset=5`, also in the overlay): about half of K's cost. DLAA at 1440p on an RTX
  5070 Ti: E 0.36 ms, K 0.83 ms, M 2.62 ms. The overlay's "Default" entry now names the preset NVIDIA picks for the
  mode (M at Performance, not K).
- Object-only motion blur (`ObjectBlur`, off): with the game's Motion Blur on, only moving things blur, not camera
  turns.
- NVIDIA Reflex low-latency mode (`Reflex`, experimental, off).
- Ray Reconstruction in the overlay: a checkbox, with a line that says whether it runs or what it waits for (DLSS,
  the game's ray tracing).
- Under Ray Reconstruction the add-on now traces the ambient occlusion and sun shadows itself (`RtShadowRayGen=4`, the
  new default): one ray each per pixel at the render size with temporal blue noise, where the game traces AO at a
  quarter of the pixels. Sharper contact shadows in grass, no wave pattern in distant grass (the game's random
  numbers made one that its denoisers had hidden), and cheaper. Without Ray Reconstruction the game's own rays run,
  as before.

Changed:
- Tree motion vectors are off by default (`WindTrees=0`, a checkbox in the overlay): they cost about 2 ms at 4K with
  trees in view. Turn them on if swaying canopies smear. Grass and bushes keep theirs.

## 0.1.0 (2026-10-11)

First release: DLSS in place of the game's TAA (DLAA, or upscaling through the engine's dynamic resolution), motion
vectors for swaying grass and trees, cheaper ray tracing, experimental Ray Reconstruction (`RayReconstruction=1`).
