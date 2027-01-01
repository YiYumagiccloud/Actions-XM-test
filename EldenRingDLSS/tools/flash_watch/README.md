# flash_watch

Finds flashes that last one to three frames. The recorder saves a small thumbnail of each frame the display shows
(Windows desktop duplication, reduced on the GPU); the script flags frames darker or brighter than their neighbours.

From a Visual Studio x64 developer prompt in the repository folder:

```
cl /std:c++20 /O2 /EHsc /DNOMINMAX /DWIN32_LEAN_AND_MEAN /Fobuild\ /Febuild\flash_watch.exe tools\flash_watch\flash_watch.cpp d3d11.lib dxgi.lib user32.lib
build\flash_watch.exe out.bin 10
python tools\flash_watch\analyze.py out.bin
```

The script needs numpy. It records the first output of the primary adapter.

**What it misses.** Without Frame Generation it recorded every frame (0% missed at 4K 65 fps and 1080p 130 fps). With
Frame Generation, Windows hands over only part of what the display shows: about half at 2x and 6x, 55 to 65% at 4x and
dynamic. The "missed" figure does not include all of these, so count displayed frames with PresentMon at the same time and
compare. A clean 2x recording may hold only one frame of each pair.

**Checks.** One-frame dips planted in real recordings were all found (102 of 102 at each of 30%, 10% and 5% over the
whole screen, and 30% and 15% over a quarter of it) with no false alarms. These are changes in the stored pixel value. In an
HDR (PQ) picture 5% lower means about 13 to 18% less light, so weaker flashes can pass; lower `--threshold` there. A "dark tile" can be scenery passing close to the
camera: look at the frames before calling it a flash.

## Lighting that flips with the camera angle

`light_flip.py` looks for the other kind of fault: light on parts of the scene that changes and stays changed. Pan the camera
slowly to one side and back, twice, while recording, then run `python tools\flash_watch\light_flip.py out.bin`. It compares
each view with the same view in the other passes and lists sudden changes between neighbouring frames. `--sheet pair.png`
(needs Pillow) saves the clearest pair.

In synthetic pans over a screenshot it found every planted change of 20% or more over half the picture, with no false
alarms on two clean pans. Those pans have no depth, so record the same movement with Frame Generation off as a baseline.

## Flashes too rare to record on purpose

Set `ProblemReport=2` in `EldenRingDLSS.ini` before the start: the add-on then keeps the last 30 seconds of its light watch
in memory (named passes, the constants and textures of the lighting passes, frame times, and every pipeline the game creates
with the driver's time and ours). Start the screen recorder before the game; it waits for it and ends with it:

    flash_watch --moments <game copy>\EldenRingDLSS\reports 30

F8 (`ReportKey`, a virtual key code) writes `report_<date>_<time>.zip`, then the screen recorder writes
`moment_<time>_screen.bin` and `.start`. Remote `report save` does the same. Read them with `tools/light_watch.py`, which
takes the zip as it is, `analyze.py` and `light_flip.py`; the `.start` value plus a frame's time is the clock of the light file.

`ProblemReport=1` is the players' form of the same recorder (`docs/support.md`, "Problem reports"): 20 seconds, less detail, and a
64x36 brightness picture of each rendered frame in place of the screen recorder. Generated frames are not in it.
