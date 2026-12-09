#!/usr/bin/env python3
"""Drive a test build (scripts/android/build-apk.sh --test) through SolidCraft's basic flow on a
running emulator, with the device's own input: start a new design, sketch a rectangle, dimension
it (on the number pad, then on the system keyboard), extrude it, orbit and pinch-zoom the view,
export STEP and STL and save the design through the system's document picker, end the app in the
background as Android does and check the design comes back, turn the screen, press Back, open the
exported STEP again, build the pipe of #17942, and start again on OpenGL ES.

    scripts/android/smoke-flow.py      # screenshots, the log, a recording and results.json
                                       # in target/android/smoke/flow

The control channel (docs/control-protocol.md) only says where things are on the screen and what
the design holds; taps, swipes and keys are `adb shell input`, the pinch is two fingers written to
the touchscreen (gestures.py), and the document picker is driven through uiautomator. Needs the
test APK installed (scripts/android/emulator-smoke.sh does it), `adb root` (an emulator image
without Google Play) and the image's own keyboard (LatinIME), whose keys it taps.
"""

import os
import sys
import time

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from control import PACKAGE, adb  # noqa: E402
from device import DOCUMENTS_UI, Flow, download, sh  # noqa: E402
from gestures import Touchscreen  # noqa: E402

ROOT = os.path.abspath(os.path.join(os.path.dirname(__file__), "..", ".."))
OUT = os.path.join(ROOT, "target", "android", "smoke", "flow")


def main():
    # Root first: adbd restarts for it, which would drop the control channel's forward later.
    adb("root", check=False, capture=True)
    adb("wait-for-device", check=False)
    flow = Flow(OUT)
    sh("rm", "-f", "/sdcard/Download/Bracket.sc", "/sdcard/Download/Bracket.step", "/sdcard/Download/Bracket.stl")
    sh("settings", "put", "system", "accelerometer_rotation", "0")
    sh("settings", "put", "system", "user_rotation", "0")
    sh("logcat", "-c")
    flow.recorder.start()
    print("Starting SolidCraft fresh")
    flow.launch(fresh=True)
    inspect = flow.inspect()
    flow.shot("start-page")
    flow.check("the start page is up", inspect.get("home"))
    prefs = flow.control.call("ui.prefs", {})
    flow.check("a first start sets a touch screen's interface scale", prefs.get("ui_scale", 1.0) > 1.0, prefs.get("ui_scale"))
    flow.check("a first start moves the view with fingers", prefs.get("touchscreen_navigation"))

    print("A new design, a sketch on XY")
    flow.tap_handle("home:new_mm", pause=2.0)
    flow.settle()
    flow.check("New design opens the design", not flow.inspect().get("home"))
    flow.tap_handle("toolbar:sketch.create", pause=1.5)
    # The browser's row: in the view the three planes overlap at the origin, and XZ stands in
    # front of the middle of XY.
    if "row:XY" not in flow.control.handles():
        flow.tap_handle("fold:Origin", pause=1.2)
    flow.tap_handle("row:XY", pause=2.5)
    sketch = flow.run("sketch.inspect")
    flow.check("the sketch is on XY", sketch.get("plane", {}).get("y_dir") == [0.0, 1.0, 0.0], sketch.get("plane"))
    flow.shot("sketch-on-xy")

    print("A rectangle: two taps")
    view = flow.inspect()["viewport"]
    x0, y0, x1, y1 = view
    a = (x0 + 0.36 * (x1 - x0), y0 + 0.66 * (y1 - y0))
    b = (x0 + 0.60 * (x1 - x0), y0 + 0.40 * (y1 - y0))
    flow.tap_handle("toolbar:sketch.rectangle.two_point", pause=1.2)
    flow.tap(a, pause=1.2)
    flow.tap(b, pause=2.0)
    sketch = flow.run("sketch.inspect")
    curves = {c["id"]: c for c in sketch.get("curves", [])}
    flow.check("two taps draw a rectangle", len(curves) == 4 and flow.document()["sketches"][0]["profiles"] == 1, list(curves))
    flow.shot("rectangle")
    flow.key(111)

    print("Dimensions: the number pad, then the system keyboard")
    flow.tap_handle("toolbar:sketch.dimension", pause=1.2)
    bottom = min(curves.values(), key=lambda c: c["start_at"][1] + c["end_at"][1])
    mid = [(bottom["start_at"][0] + bottom["end_at"][0]) / 2, bottom["start_at"][1]]
    # Picked with a finger, the dimension's value opens at once with the number pad beside the
    # edge (where a tap to place the text first would land on a key): typed, it goes where the
    # tool puts it.
    flow.tap(flow.at(sketch=mid), pause=1.5)
    flow.check("a finger's dimension opens the number pad, not the keyboard", flow.control.handles().get("dialog:button::5") and not flow.keyboard_shown())
    flow.shot("number-pad")
    for key in ["Clear", "5", "0", "Enter"]:
        flow.tap_handle(f"dialog:button::{key}", pause=0.6)
    time.sleep(1.0)
    values = [k.get("value") for k in flow.run("sketch.inspect")["constraints"] if k.get("value") is not None]
    flow.check("the pad types 50 mm", 50.0 in values, values)
    curves = {c["id"]: c for c in flow.run("sketch.inspect")["curves"]}
    right = max(curves.values(), key=lambda c: c["start_at"][0] + c["end_at"][0])
    mid = [right["start_at"][0], (right["start_at"][1] + right["end_at"][1]) / 2]
    flow.tap(flow.at(sketch=mid), pause=1.5)
    flow.tap_handle("dialog:button::Keyboard", pause=2.0)
    flow.check("the pad's Keyboard key brings up the system keyboard", flow.keyboard_shown())
    flow.shot("system-keyboard")
    flow.keyboard_type_digits("30")
    time.sleep(1.0)
    values = [k.get("value") for k in flow.run("sketch.inspect")["constraints"] if k.get("value") is not None]
    flow.check("the system keyboard types 30 mm", 30.0 in values, values)
    time.sleep(1.0)
    flow.check("the keyboard goes once nothing types", not flow.keyboard_shown())
    flow.shot("dimensioned")
    flow.key(111)

    print("Extrude 15 mm on the pad")
    flow.tap_handle("toolbar:sketch.finish", pause=2.0)
    flow.tap_handle("toolbar:solid.extrude", pause=2.5)
    flow.tap_handle("dialog:Distance", pause=1.5)
    for key in ["Clear", "1", "5", "Enter"]:
        flow.tap_handle(f"dialog:button::{key}", pause=0.6)
    # Enter in the dialog's value applies it; Done, should the dialog still be open.
    time.sleep(2.0)
    if flow.inspect().get("dialog") and "dialog:ok" in flow.control.handles():
        flow.tap_handle("dialog:ok", pause=2.0)
    flow.wait_idle()
    measure = flow.run("inspect.measure")
    volume = measure.get("total", {}).get("volume_mm3")
    flow.check("the extrusion is 50 x 30 x 15 mm", volume is not None and abs(volume - 22500.0) < 0.01, volume)
    flow.shot("extruded")

    print("Orbit with a finger, zoom with two")
    camera = flow.inspect()["camera"]
    cx, cy = flow.px((x0 + 0.5 * (x1 - x0), y0 + 0.6 * (y1 - y0)))
    sh("input", "swipe", str(cx - 200), str(cy + 100), str(cx + 200), str(cy - 100), "700")
    time.sleep(1.5)
    orbited = flow.inspect()["camera"]
    flow.check("one finger orbits", abs(orbited["yaw"] - camera["yaw"]) > 0.2 or abs(orbited["pitch"] - camera["pitch"]) > 0.2, (camera["yaw"], orbited["yaw"]))
    flow.shot("orbited")
    touchscreen = Touchscreen.find()
    touchscreen.pinch((cx, cy), 150, 650)
    time.sleep(1.5)
    zoomed = flow.inspect()["camera"]
    touchscreen.pinch((cx, cy), 650, 250)
    time.sleep(1.5)
    unzoomed = flow.inspect()["camera"]
    flow.check("two fingers zoom in and out", zoomed["distance"] < orbited["distance"] and unzoomed["distance"] > zoomed["distance"],
               (orbited["distance"], zoomed["distance"], unzoomed["distance"]))
    flow.shot("pinched")

    print("Save As, STEP and STL through the document picker")
    flow.menu("Save As…")
    flow.check("Save As opens the document picker", flow.wait_top(DOCUMENTS_UI))
    flow.picker_name("Bracket.sc")
    flow.shot("picker-save-as")
    flow.picker_tap("save")
    flow.back_to_app()
    time.sleep(3)
    flow.check("the design is saved to Downloads", "Bracket.sc" in download("Bracket.sc"), download("Bracket.sc").strip())
    flow.menu("Export", "CAD & 2D", "STEP…")
    flow.wait_top(DOCUMENTS_UI)
    flow.shot("picker-step")
    flow.picker_tap("save")
    flow.back_to_app()
    time.sleep(4)
    step = sh("head", "-c", "200", "/sdcard/Download/Bracket.step")
    solids = sh("grep", "-c", "MANIFOLD_SOLID_BREP", "/sdcard/Download/Bracket.step").strip()
    flow.check("STEP export reaches Downloads", step.startswith("ISO-10303-21") and solids == "1", f"{len(step)} bytes read, {solids} solid")
    flow.menu("Export", "Mesh", "STL…")
    flow.tap_handle("dialog:ok", pause=1.0)
    flow.wait_top(DOCUMENTS_UI)
    flow.picker_tap("save")
    flow.back_to_app()
    time.sleep(4)
    stl = sh("ls", "-l", "/sdcard/Download/Bracket.stl")
    flow.check("STL export reaches Downloads", "Bracket.stl" in stl, stl.strip())
    flow.shot("exported")

    print("An unsaved change, the app ended in the background, started again")
    flow.run("solid.box", {"length": 5, "width": 5, "height": 30})
    time.sleep(1.5)
    before = flow.document()
    flow.key(3, pause=3.0)
    sh("am", "kill", PACKAGE)
    time.sleep(2)
    flow.check("Android ended the app in the background", not flow.alive())
    flow.launch()
    after = flow.document()
    inspect = flow.inspect()
    flow.check("the design comes back with its unsaved change", after["name"] == "Bracket" and len(after["bodies"]) == len(before["bodies"]) and after["dirty"],
               (after["name"], [b["name"] for b in after["bodies"]]))
    reports = [h for h in flow.control.handles() if h.startswith("crash:")]
    flow.check("no crash report for an end in the background", not inspect.get("dialog") and not reports, inspect.get("status"))
    flow.shot("restored")

    print("The screen turned")
    sh("settings", "put", "system", "user_rotation", "1")
    time.sleep(4)
    portrait = flow.inspect()["viewport"]
    flow.check("portrait lays the app out again, same process and design", portrait[3] > portrait[2] and flow.document()["name"] == "Bracket", portrait)
    flow.shot("portrait")
    sh("settings", "put", "system", "user_rotation", "0")
    time.sleep(4)

    print("Back")
    flow.tap_handle("toolbar:solid.fillet", pause=1.5)
    flow.key(4, pause=1.5)
    flow.check("Back closes a dialog", not flow.inspect().get("dialog"))
    flow.key(4, pause=2.0)
    flow.check("Back with nothing open leaves the app open", flow.top() == PACKAGE and flow.alive())

    print("Open the exported STEP")
    flow.menu("Open…")
    flow.wait_top(DOCUMENTS_UI)
    flow.picker_tap("Bracket.step")
    flow.back_to_app()
    time.sleep(2)
    flow.tap_handle("dialog:ok", pause=4.0)
    flow.wait_idle()
    opened = flow.run("inspect.measure").get("total", {}).get("volume_mm3")
    flow.check("the STEP opens in a new tab with the same solid", opened is not None and abs(opened - 22500.0) < 0.5, opened)
    flow.shot("step-opened")

    print("The pipe of #17942")
    flow.run("sketch.create", {"plane": "XY", "name": "Path"})
    flow.run("sketch.line", {"points": [[0, 0], [800, 0]], "infer": False})
    flow.run("sketch.arc.center_point", {"center": [800, 200], "start": [800, 0], "end": [1000, 200]})
    flow.run("sketch.line", {"points": [[1000, 200], [1000, 1000]], "infer": False})
    path = [c["id"] for c in flow.run("sketch.inspect")["curves"]]
    flow.run("sketch.finish")
    pipe = flow.run("solid.pipe", {"path_sketch": "Path", "path": path, "diameter": 5})
    bodies = flow.run("inspect.measure").get("bodies", [])
    made = [b for b in bodies if b.get("name") in pipe.get("created_bodies", [])]
    expected = (1600 + 3.141592653589793 * 100) * 3.141592653589793 * 2.5 ** 2
    flow.check("the pipe builds", made and abs(made[0]["volume_mm3"] - expected) < 1.0, (made and made[0]["volume_mm3"], round(expected, 1)))
    flow.check("still running", flow.alive())
    flow.shot("pipe")

    print("OpenGL ES")
    flow.control.call("ui.prefs", {"graphics_backend": "gl"})
    time.sleep(1)
    flow.key(3, pause=3.0)
    sh("am", "kill", PACKAGE)
    time.sleep(1)
    flow.launch()
    # The view's pipelines compile for a while on a software renderer.
    up, end = False, time.time() + 90
    while not up and time.time() < end:
        up = "graphics: the view is up on gl" in sh("logcat", "-d", "-s", "SolidCraft:*")
        time.sleep(2)
    flow.check("a start on OpenGL ES draws the view", up)
    flow.shot("opengl-es")
    flow.control.call("ui.prefs", {"graphics_backend": "auto"})

    print("The log")
    log = sh("logcat", "-d")
    with open(os.path.join(OUT, "logcat.txt"), "w") as f:
        f.write(log)
    fatal = [line for line in log.splitlines() if PACKAGE in line and ("FATAL" in line or "fatal runtime" in line)]
    fatal += [line for line in log.splitlines() if " F DEBUG " in line or "fatal runtime error" in line]
    flow.check("no crash in the log", not fatal, fatal[:3])
    video = flow.recorder.finish(os.path.join(OUT, "flow.mp4"))
    print(f"  recording {video}")
    flow.save_results()
    failed = [r for r in flow.results if not r["ok"]]
    print(f"{len(flow.results) - len(failed)} of {len(flow.results)} checks passed")
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
