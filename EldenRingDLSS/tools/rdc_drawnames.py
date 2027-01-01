"""List every draw and dispatch of a RenderDoc capture with its shaders' debug names, vertex count and targets.

Run inside RenderDoc's embedded Python (qrenderdoc.exe --python tools/rdc_drawnames.py) with:
  ER_RDC   path to the .rdc capture
  ER_OUT   output text file
  ER_MATCH optional: only list draws whose vertex shader name contains one of these comma-separated strings
One line per draw: event, vertices (indices x instances), VS name, PS name, render target size and count, and whether
depth is written. Only the first draw of each pipeline is replayed (the call list says which pipeline a draw uses), so a
frame of 8000 draws takes a minute instead of ten; the targets are those of that first draw.
"""
import os
import re
import traceback

import renderdoc as rd

NAME_RE = re.compile(rb"[\\/]([A-Za-z0-9_\[\]@\.\-]+)\.[pcv]po\.pdb")
MATCH = [m for m in os.environ.get("ER_MATCH", "").split(",") if m]


def debug_name(refl):
    if refl is None:
        return "-"
    m = NAME_RE.search(bytes(refl.rawBytes))
    return m.group(1).decode(errors="replace") if m else "?"


def pipelines(controller):
    """Yields (action, pipeline id) for every draw and dispatch, from the recorded calls."""
    chunks = controller.GetStructuredFile().chunks
    current = [None]
    found = []

    def walk(actions):
        for a in actions:
            for e in a.events:
                chunk = chunks[e.chunkIndex]
                name = chunk.name.rsplit("::", 1)[-1]
                child = chunk.FindChild({"SetPipelineState": "pPipelineState", "SetPipelineState1": "pStateObject",
                                         "Reset": "pInitialState"}.get(name, "?"))
                if child is not None:
                    current[0] = str(child.AsResourceId())
            if a.flags & (rd.ActionFlags.Drawcall | rd.ActionFlags.Dispatch):
                found.append((a, current[0]))
            walk(a.children)

    walk(controller.GetRootActions())
    return found


def main():
    lines = []
    cap = rd.OpenCaptureFile()
    if cap.OpenFile(os.environ["ER_RDC"], "", None) != rd.ResultCode.Succeeded:
        raise RuntimeError("cannot open capture")
    result, controller = cap.OpenCapture(rd.ReplayOptions(), None)
    if result != rd.ResultCode.Succeeded:
        raise RuntimeError("cannot replay capture: %s" % result)
    try:
        textures = {int(t.resourceId): t for t in controller.GetTextures()}
        known = {}
        for a, pipeline in pipelines(controller):
            if pipeline not in known or pipeline is None:
                controller.SetFrameEvent(a.eventId, False)
                pipe = controller.GetPipelineState()
                if a.flags & rd.ActionFlags.Dispatch:
                    known[pipeline] = "compute %s" % debug_name(pipe.GetShaderReflection(rd.ShaderStage.Compute))
                else:
                    targets = [textures.get(int(d.resource)) for d in pipe.GetOutputTargets()]
                    targets = [t for t in targets if t is not None]
                    size = "%dx%d" % (targets[0].width, targets[0].height) if targets else "-"
                    depth = controller.GetD3D12PipelineState().outputMerger.depthStencilState
                    known[pipeline] = "%s %s rt=%d %s zwrite=%d" % (
                        debug_name(pipe.GetShaderReflection(rd.ShaderStage.Vertex)),
                        debug_name(pipe.GetShaderReflection(rd.ShaderStage.Pixel)), len(targets), size, depth.depthWrites)
            if MATCH and not any(m in known[pipeline].split(" ", 1)[0] for m in MATCH):
                continue
            lines.append("%d %d %s" % (a.eventId, a.numIndices * max(1, a.numInstances), known[pipeline]))
    except Exception:
        lines.append(traceback.format_exc())
    finally:
        controller.Shutdown()
        cap.Shutdown()
        with open(os.environ["ER_OUT"], "w", encoding="utf-8") as f:
            f.write("\n".join(lines) + "\n")
        os._exit(0)


main()
