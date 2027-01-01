# DLSS preset measurements

Source build, December 2026. The numbers below measure a single DLSS pass with synthetic inputs.
The game also spends time on the scene, motion vectors, ray tracing, HUD, CPU work and presentation.

## What to use

- For Super Resolution (SR), leave Auto on. The render device's LUID identifies the GPU, including on
  hybrid laptops. On known RTX 20 and 30 families request K in all modes. Newer or unknown adapters get
  NVIDIA's per-mode selection. The old value 0 still requests that selection on every adapter.
  [NVIDIA's guidance](https://www.nvidia.com/en-us/geforce/news/nvidia-app-dlss-4-5-dynamic-multi-frame-generation-available-now/)
  explains the cost of L and M on GPUs without hardware FP8. Manual E is the deprecated CNN option.
- For Ray Reconstruction (RR), leave the default F on 310.9.16. The cost ranking changes with input size.
  D and E are manual alternatives. The [RR guide](https://github.com/NVIDIA/DLSS/blob/v310.9.16/doc/DLSS-RR%20Integration%20Guide.pdf)
  distinguishes E's depth-of-field training. RR ignores SR choices. With our custom rays, use RR.
- For Frame Generation (FG), the separate [UI recomposition request](https://github.com/NVIDIA-RTX/Streamline/blob/v2.14.16/docs/ProgrammingGuideDLSS_G.md#66-enabling-user-interface-recomposition)
  supplies the HUD-free image and UI opacity. The driver controls the effective model. In an off/on/on/off
  2× FG check at 4K the runtime reported status 0 and 30/30 scene and UI inputs for both settings.
  A small rate difference cannot establish preset B selection or a general HUD quality improvement.

## Results

RTX 5070 Ti, SDK 310.9.16, 3840×2160 output. Each value is the median of three per-run median GPU
durations in milliseconds. A separate sweep measured the older CNN and repeated K. Lower is faster.

| Input mode | SR E | SR J | SR K | SR L | SR M | RR D | RR E | RR F |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| DLAA | 0.76 | 1.69 | 1.69 | 7.86 | 5.91 | 14.50 | 14.70 | 12.66 |
| Quality | 0.69 | 1.56 | 1.57 | 4.13 | 3.22 | 6.44 | 6.49 | 6.34 |
| Balanced | 0.64 | 1.54 | 1.54 | 3.34 | 2.66 | 4.83 | 4.85 | 5.07 |
| Performance | 0.62 | 1.52 | 1.52 | 2.66 | 2.11 | 3.51 | 3.49 | 4.00 |
| Ultra Performance | 0.70 | 1.47 | 1.47 | 1.72 | 1.41 | 1.92 | 1.90 | 2.46 |

The unforced SR runs reported K, K, K, M and L respectively at 1080p, 1440p and 2160p. RR reported
F at all 15 combinations. At native 4K NGX reported 323 MiB for SR K, 1051 for L and 1083 for M.
These figures cover NGX's own reported allocations. In-game timestamps in the same order were 1.67,
7.67 and 5.89 ms with RT off. With RT on, the RR D/E/F passes took 13.68/13.73/11.99 ms at native
and 3.54/3.55/3.98 ms at 50%. The F foliage hint was off for that three-way comparison.
The [SR guide](https://github.com/NVIDIA/DLSS/blob/v310.9.16/doc/DLSS_Programming_Guide_Release.pdf)
and RR guide provide cross-GPU tables for **Performance mode**. Do not extrapolate them to native.

## Reproduce

Use PowerShell 7.4 or newer, build from the repository root, and clear NVIDIA app model overrides.
Run one sweep per folder. Save native stdout and stderr separately. The original creation-size
experiment is still available by leaving off the flags.

```powershell
.\build.ps1 -Tests
$lib = (Resolve-Path third_party/dlss/bin/rel).Path
New-Item -ItemType Directory -Force -Path build/sr1,build/sr2 | Out-Null
.\build\dlss_bench.exe $lib 3840 2160 sr --matrix > build/sr1/result.csv 2> build/sr1/preset.log
.\build\dlss_bench.exe $lib 3840 2160 sr --matrix --reverse > build/sr2/result.csv 2> build/sr2/preset.log
python tools/dlss_bench/summarize.py --out build/sr.csv build/sr1 build/sr2
python -m unittest discover -s tools/dlss_bench
```

Use `rr --matrix` for RR or `sr --legacy` to test E and F with K as a control. Keep the legacy
summary separate. SR F in this test is a deprecated CNN and unrelated to RR F. Combine only runs
at one output size. For each case create the feature at the actual render size, warm up 40 times,
then time 300 evaluations. Use `--reverse` on alternating sweeps to reduce order effects. Check
run ranges and the reported model before interpreting small differences. The checker rejects
overrides, missing or repeated cases, bad dimensions, non-finite times and conflicting reports.
The main and legacy sweeps used two runs at 1080p and 1440p, three at 4K, for 126,000 timed evaluations.

## Replaying the game's frames

`dlss_replay.exe` runs frames through DLSS outside the game and saves the brightness it shows, frame by frame. That compares jitter
positions and fade patterns with the real models without wind, exposure or fog in between. `replay.py` writes its jobs and reads the
results. `jitter_cycles.py` is the finished comparison (needs numpy and scipy, and a development build with the remote):

1. Write position files into the add-on's `shots` folder: evenly spread sets of n positions (`s16=16/2`) or grids (`4x4=4x4`).
   `python tools/dlss_bench/jitter_cycles.py design <shots> 8x8=8x8 4x4=4x4 s16=16/2`
2. In the game, with DLSS upscaling, the camera still and the remote's `fades off`, dump one round per set: `jitter @4x4`, then
   `mv 16 t4x4`. `jitter 32` takes the first 32 of the game's series. Before and after all others: `jitter @8x8` with `mv 64 tref` and
   `mv 64 tref2`, the true picture. `jitter 0` and `fades on` go back to normal.
3. `python tools/dlss_bench/jitter_cycles.py score <shots> t --models MK`

It prints the flicker (per pixel, slightly blurred, and of the worst tenth) and the error of the still picture. A dumped round repeats
without end, so what the wind moves within it jumps back each time. Compare rounds of similar length, and check the winner in the
running game.
