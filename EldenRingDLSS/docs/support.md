# Elden Ring DLSS player support

## Updating to 0.4.7

From 0.4.3 or later, close the game, back up your profile and replace only `EldenRingDLSS.addon64`. The NVIDIA
files and ReShade 6.9.1 stay the same. The rest of this section is for older versions.

Use [ReShade 6.9.1 with full add-on support](https://reshade.me/). Avoid 6.9.0.
[ReShade 6.9.1](https://reshade.me/releases/10394-6-9) rolls back a D3D12 sampler change linked to
flickering and stutters in some games. The intermittent high-FPS flashes remain under investigation.
ReShade 6.8 cannot load this build. API 21 changed how ray tracing addresses are reported. With an
older add-on, Ray Reconstruction could run while custom rays were missing.

1. Close the game. Back up your working profile, including its INI files.
2. For a standard 0.4.1 or 0.4.2 me3 install, replace `EldenRingDLSS.addon64`, `nvngx_dlss.dll`
   and `nvngx_dlssd.dll` together. On 6.8 or 6.9.0 also replace `ReShade64.asi`. Extract
   `ReShade64.dll` from the full add-on installer and rename it to `ReShade64.asi`.
   Keep your settings. For older or customized installs use the full
   [release zip](https://github.com/masonpetrosky/EldenRingDLSS/releases) and its `INSTALL.txt`.
3. Start Steam and launch the offline me3 profile. Open Home → Add-ons and check that Elden Ring
   DLSS appears once. Start with Frame Generation off. F9 switches between DLSS and game TAA and
   saves the choice. To roll back, restore the whole backed-up folder.

## What to try

| Symptom | First check |
| --- | --- |
| Crash or hang at launch | Try the supplied offline profile with only the supplied files and one full add-on ReShade. If it still fails, close the game, move only `EldenRingDLSS.addon64` out of the folder and try the same profile again. Save the log after each attempt. Check for a second loader in the game folder before combining mod packs. |
| The game takes 14 GB of memory or more with DLSS, or stutters on a PC with 16 GB | Update to 0.4.6. Before, a search of the add-on made Windows back all the memory the game had reserved, about 8 GB more than it used. With 0.4.6 the game took 6 to 6.6 GB on our test PC at 4K. |
| Rain confined to a corner or a zoom when resting | Test 0.4.3 or later in rain or rest at a Site of Grace at the same scale. If another effect is clipped, name the area, effect and camera direction. |
| DLSS switches off at 80% or 85% | Update, check Enabled, then select the scale again. The overlay should say Quality and show the requested render dimensions. At 100% it should say DLAA. |
| With Ray Reconstruction, distant trees and cliffs look flat, or shadows far away seem weaker | Fixed in 0.4.7: from 0.2.0 on, there was no ambient occlusion beyond about 110 m. In older versions, `RtShadowRayGen=0` in the INI uses the game's own rays, which have it. |
| Shimmer with Ray Reconstruction | Keep tree motion vectors on. RR foliage stability defaults to 1.00 for preset F. Try a lower value if branches look soft or leave trails. 0 disables the hint. |
| Distant tree shimmer | Keep `WindTrees=1` and try `WindTreeDistance=50` in the overlay or INI. This fades out tree wind motion between 37.5 and 50 metres. Camera motion stays active. Set the distance to 0 to restore unlimited range. `WindTrees=0` disables tree wind motion at every distance. |
| Strong moving shadows or fine foliage that crawls | Compare the same view with Frame Generation off. Try 67% or 100% with preset K. Restart after setting the scale so the texture mip bias matches it. Lighting, wind and camera motion all matter. |
| Brief dark flashes while moving at high frame rates | Try `FrameGeneration=0` and restart. Try the normal 60 FPS cap separately. Please report whether this happens with ray tracing off, and whether changing scale after launch matters. A [problem report](#problem-reports) helps most. Still under investigation. |
| Lighting that flips between two looks, or drops out | Update to 0.4.5 and keep `LightZoneFix=1`. The game itself can draw the light around you black or too dark for a few frames, mostly in the first seconds after loading, and 0.4.5 works around that. We don't know that every report has this cause. If it still happens, save a [problem report](#problem-reports) right after a flip and say whether it stops with Frame Generation off after a restart. |
| At 50% or 33%, distant grass and ground shimmer about three times a second. Or far trees, and trees close to the camera, show dots, combs or slanted lines | Fixed in 0.4.6. Restart after setting the scale. If you still see it, untick "Steady distant grass while upscaling" (shimmer) or "Smooth fading" (dots and lines) in the overlay and tell us whether that changes it. With ray tracing on, the noise of its shadows still makes some grass flicker at 50%. |
| HDR looks grey or washed out | Compare the same view offline without ReShade. On our test PC, game 1.17.2 looked the same with no mods loaded, so the add-on may not be the cause. Report your GPU, driver, Windows HDR setting and whether it differs. |
| Freeze on a resolution switch with Frame Generation | Select the final resolution with Frame Generation off, restart, then try fixed 2x before Dynamic. If startup fails, set `FrameGeneration=0` in the INI with the game closed. DSR and DLDSR on laptops still need confirmation. |

### Wine and Proton

This build has been tested on Windows. On Linux, first check that ReShade alone loads, then try
`RenderScale=1.00`, `RayReconstruction=0`, `FrameGeneration=0` and `AllowProtonFG=0`. Check that
the NVIDIA GPU and NVAPI are visible to Proton. If only the HUD shows, try F9. A specific NGX
CUDA descriptor failure (NVAPI status `-5`) now pauses DLSS for the session and logs the reason.
That fallback does not repair a missing driver feature. Include the **first** NGX or NVAPI error,
even if the overlay says zero evaluation failures. See also [DXVK-NVAPI #393](https://github.com/jp7677/dxvk-nvapi/issues/393).

Only after ordinary DLSS works, testers with compatible GPUs can put both lines under
`[EldenRingDLSS]` and restart.

```ini
AllowProtonFG=1
FrameGeneration=2
```

This opts in to the normal Streamline startup checks. Linux Frame Generation remains experimental.
Restore both values to 0 before relaunching if it fails.

## Reporting a problem

Use [GitHub issues](https://github.com/masonpetrosky/EldenRingDLSS/issues) or
[Nexus bugs](https://www.nexusmods.com/eldenring/mods/11315?tab=bugs). Say what you saw, the nearest grace and
a short sequence that reproduces it. If other mods are needed, include their load order. Attach a
problem report, or give the same facts by hand: the game, mod, ReShade and loader versions, GPU and driver, output
resolution and HDR state, scale, preset, Frame Generation, ray tracing and Ray Reconstruction settings.

### Problem reports

0.4.5 and later can save what we need in one file. It helps most with things that come and go: flashes, lighting that
flips, stutters.

1. Open Home → Add-ons → Elden Ring DLSS → Problem report and tick **Record the last 20 seconds**. For a problem that
   starts with the game, set `ProblemReport=1` in `EldenRingDLSS.ini` before launching instead.
2. Play until you see the problem, then press **F8** within a few seconds. Windows' notification sound means it is saved.
3. Attach the newest zip from the `reports` folder beside `EldenRingDLSS.addon64` to a
   [GitHub issue](https://github.com/masonpetrosky/EldenRingDLSS/issues). Nexus takes no files: put the zip on a file-sharing
   site and post the link there. Say what you saw, where, and what you were doing, such as turning the camera.
4. Untick the box when you are done. Recording costs a little performance.

The zip holds `report.txt` (versions, graphics card and driver, memory, settings, ReShade effects in use, names of loaded
DLLs), `log.txt` (the lines of ReShade's log that matter) and `lighting.bin` (camera position, frame times, what DLSS and Frame
Generation did, the game's lighting passes, and for each frame a 64 × 36 grey brightness picture and eight 32 × 18 ones of
its light and shadow). Your Windows user name, user folder and PC name are replaced. The add-on sends
nothing by itself. Both text files can be read before sharing. `ReportKey` changes the key.

If the game crashes, there is no zip. Send the log as below.

### By hand

Copy `ReShade.log` from beside ReShade **before launching again**. Share just the relevant
`[ERDLSS]`, NGX and Streamline lines around the first error. Remove account names, personal paths
and IDs. No save file, full system report or crash dump is needed for a public post.

## What was checked

One RTX 5070 Ti, Windows, game 1.17.2. Results on other systems may differ.

- **Rain.** In Mistwood at 3840 × 2160 HDR and 50%, comparing the GPU target immediately before
  and after each rain draw showed 0 changed pixels outside the original 1920 × 1080 area over
  three frames with the correction off. With it on, 113,008 changes fell outside that area,
  with coverage in all four quarters. Rain varies, so the test checks extent. The same boundary
  check passed at 67%. A separate drifting light pass also reached outside its original bounds.
- **Custom scales.** The GPU tests create and evaluate Super Resolution and Ray Reconstruction
  at 67%, 85%, 80%, 99% and 100%, including transitions into and out of DLAA.
- **Tree wind.** At 1080p SDR, 67%, preset L, ray tracing and Frame Generation off, three paired
  runs with a 50 m limit showed about 22% less frame-to-frame variation per pixel in one distant
  canopy region. Larger patches gave mixed results. This measures motion as well as shimmer.
  Unlimited remains the default.
- **Ray tracing.** At 1080p SDR, Maximum with Ray Reconstruction, ReShade 6.9.1 and 2x Frame
  Generation, the add-on redirected rays and copied the ambient occlusion results. Live scale
  and mode changes were tested. The intermittent high-FPS flashes have no confirmed fix yet.
