"""List every draw that touched chosen pixels of a render target in a RenderDoc capture, and why it was rejected.

Run inside RenderDoc's embedded Python (qrenderdoc.exe --python tools/rdc_pixelhistory.py) with:
  ER_RDC     path to the .rdc capture
  ER_OUT     output text file (written after every pixel)
  ER_PIXELS  x,y pairs separated by spaces
  ER_AT      event whose first render target is read, e.g. the last G-buffer draw
One block per pixel: event, primitive, vertex and pixel shader name, passed or the test that failed, depth and color.
"""
import os
import re
import traceback

import renderdoc as rd

NAME_RE = re.compile(rb"[\\/]([A-Za-z0-9_\[\]@\.\-]+)\.[pcv]po\.pdb")
TESTS = ("sampleMasked", "backfaceCulled", "depthClipped", "depthBoundsFailed", "viewClipped", "scissorClipped",
         "shaderDiscarded", "depthTestFailed", "stencilTestFailed", "predicationSkipped", "unboundPS")


def debug_name(refl):
    m = NAME_RE.search(bytes(refl.rawBytes)) if refl is not None else None
    return m.group(1).decode(errors="replace") if m else "-"


def main():
    lines = []

    def save():
        with open(os.environ["ER_OUT"], "w", encoding="utf-8") as f:
            f.write("\n".join(lines) + "\n")

    cap = rd.OpenCaptureFile()
    if cap.OpenFile(os.environ["ER_RDC"], "", None) != rd.ResultCode.Succeeded:
        raise RuntimeError("cannot open capture")
    result, controller = cap.OpenCapture(rd.ReplayOptions(), None)
    if result != rd.ResultCode.Succeeded:
        raise RuntimeError("cannot replay capture: %s" % result)
    try:
        names = {}

        def name(event):
            if event not in names:
                controller.SetFrameEvent(event, False)
                pipe = controller.GetPipelineState()
                names[event] = "%s / %s" % (debug_name(pipe.GetShaderReflection(rd.ShaderStage.Vertex)),
                                            debug_name(pipe.GetShaderReflection(rd.ShaderStage.Pixel)))
            return names[event]

        at = int(os.environ["ER_AT"])
        controller.SetFrameEvent(at, True)
        target = controller.GetPipelineState().GetOutputTargets()[0].resource
        lines.append("event %d %s, target %s" % (at, name(at), target))
        save()
        for pair in os.environ["ER_PIXELS"].split():
            x, y = (int(v) for v in pair.split(","))
            controller.SetFrameEvent(at, True)
            history = controller.PixelHistory(target, x, y, rd.Subresource(0, 0, 0), rd.CompType.Typeless)
            lines.append("== pixel %d,%d: %d entries" % (x, y, len(history)))
            for h in history:
                failed = [t for t in TESTS if getattr(h, t, False)]
                lines.append("%7d prim %5d %-60s %s depth %.7f color %s" % (
                    h.eventId, h.primitiveID, name(h.eventId), ",".join(failed) or "PASSED", h.shaderOut.depth,
                    " ".join("%.3f" % v for v in h.shaderOut.col.floatValue)))
            save()
    except Exception:
        lines.append(traceback.format_exc())
    finally:
        controller.Shutdown()
        cap.Shutdown()
        save()
        os._exit(0)


main()
