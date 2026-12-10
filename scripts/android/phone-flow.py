#!/usr/bin/env python3
"""Drive a test build (scripts/android/build-apk.sh --test) through the phone layout on a running
phone-sized emulator (docs/android.md, "On a phone"), with the device's own input, held upright
and then on its side: a first start, a new design, a sketch on XY picked in the Browser drawer, a
rectangle, its dimensions typed (30 mm on the number pad, 20 mm on the system keyboard), an
extrusion of 10 mm in the editor's sheet, one finger orbiting, two pinching and panning, each
drawer opened and closed (a tap outside, a swipe, Back, its close button), Save As and Open again
through the document picker, and an STL export. Then a pass at a tablet's size (the same emulator,
its display set to 2112 x 1320 at 240 dpi) shows the tablet layout as before.

    scripts/android/phone-flow.py              # screenshots, the log, a recording and results.json
    scripts/android/phone-flow.py --no-video   # in target/android/smoke/phone

Needs the test APK installed, `adb root` (an emulator image without Google Play) and the image's
own keyboard (LatinIME), whose keys it taps.
"""

import argparse
import os
import re
import subprocess
import sys
import time

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from control import PACKAGE, adb  # noqa: E402
from device import DOCUMENTS_UI, Flow, Recorder, download, sh  # noqa: E402
from gestures import Touchscreen  # noqa: E402

ROOT = os.path.abspath(os.path.join(os.path.dirname(__file__), "..", ".."))
OUT = os.path.join(ROOT, "target", "android", "smoke", "phone")
TABLET = ("2112x1320", "240")
# The application bar's height in points (ui-kit's app_bar::HEIGHT): the view starts below it.
APP_BAR = 34.0


def values(flow):
    return [k.get("value") for k in flow.run("sketch.inspect")["constraints"] if k.get("value") is not None]


def curves(flow):
    return {c["id"]: c for c in flow.run("sketch.inspect").get("curves", [])}


def view_point(view, fx, fy):
    x, y, w, h = view
    return (x + fx * w, y + fy * h)


def volume(flow):
    return flow.run("inspect.measure").get("total", {}).get("volume_mm3")


def drawer(flow):
    return (flow.inspect().get("phone") or {}).get("drawer")


def until(flow, ready, seconds):
    end = time.time() + seconds
    while time.time() < end:
        if ready(flow.inspect()):
            return True
        time.sleep(2)
    return False


def wait_started(flow, seconds=300):
    """The start page drawn with its samples: until then a software-emulated device answers taps
    too slowly for them to be taps."""
    ok = until(flow, lambda i: i.get("sample_thumbnails_ready", 0) >= 1 and i.get("frame_ms", 1e9) < 400, seconds)
    # The first frame sets a first start's interface scale: points become pixels at it from now.
    flow.settle(3.0)
    return ok


def wait_view(flow, seconds=480):
    """The 3D view's pipelines built: on a software GPU that takes minutes, and the view says it is
    being prepared until then."""
    ok = until(flow, lambda i: not i.get("home") and not i.get("view_preparing"), seconds)
    flow.settle(2.0)
    return ok


def tap_until(flow, name, done, tries=5, seconds=20):
    """Tap a handle and wait for `done(inspect)`; again when a busy frame let the tap go by."""
    for taps in range(1, tries + 1):
        flow.settle(0.0)
        try:
            flow.tap_handle(name, pause=0.5)
        except KeyError:
            # Gone before the tap: what it was for may have happened already.
            return taps if done(flow.inspect()) else None
        if until(flow, done, seconds):
            return taps
    return None


def new_design(flow):
    return tap_until(flow, "home:new_mm", lambda i: not i.get("home"), tries=4)


def extrude_distance(flow):
    """The distance the open Extrude editor would extrude by."""
    for command in (flow.inspect().get("dialog") or {}).get("commands") or []:
        if command.get("command") == "solid.extrude":
            return (command.get("params") or {}).get("distance")
    return None


def shaped(landscape, seconds):
    """Wait until the display is wider than tall (on its side) or taller than wide."""
    end = time.time() + seconds
    while time.time() < end:
        found = re.search(r"cur=(\d+)x(\d+)", sh("dumpsys", "window", "displays"))
        if found and (int(found.group(1)) > int(found.group(2))) == landscape:
            time.sleep(2)
            return True
        time.sleep(1)
    return False


def rotate(landscape, seconds=15):
    """Lock the display upright or on its side. A size override (the tablet pass) can leave the
    rotations shifted, so each is tried until the display has the shape asked for."""
    for rotation in ("1", "3", "0", "2") if landscape else ("0", "2", "1", "3"):
        sh("wm", "user-rotation", "lock", rotation)
        if shaped(landscape, seconds):
            return True
    return False


def ensure_tool(flow, command):
    """The tool of `command` running: its bar button tapped unless it already runs."""
    if flow.inspect().get("tool") != command:
        tap_until(flow, f"phone:tool:{command}", lambda i: i.get("tool") == command)


def drawer_is(name):
    return lambda i: (i.get("phone") or {}).get("drawer") == name


def rectangle(flow, view, landscape, tries=3):
    """Two taps in the view: the rectangle tool's corners. A corner tap that went by leaves the
    tool half done: Escape ends it, and the tool starts over."""
    # Above the status line, which takes the bottom of a short view on a phone on its side.
    a = view_point(view, 0.32, 0.55 if landscape else 0.62)
    b = view_point(view, 0.58, 0.22 if landscape else 0.42)
    for _ in range(tries):
        tap_until(flow, "phone:tool:sketch.rectangle.two_point", lambda i: (i.get("tool") or "").startswith("sketch.rect"))
        flow.tap(a, pause=1.5)
        flow.tap(b, pause=2.0)
        if until(flow, lambda i: len(curves(flow)) == 4, 10):
            return True
        flow.key(111, pause=1.5)
    return False


def dimension(flow, at, keys, tries=3):
    """The Dimension tool's pick at `at` and the pad's keys; the value starts selected, so no Clear
    first. A key that went by is found in the value: Escape cancels it, and the pick starts over."""
    typed = float("".join(k for k in keys if k.isdigit()))
    for _ in range(tries):
        before = values(flow)
        ensure_tool(flow, "sketch.dimension")
        for _ in range(3):
            flow.tap(at, pause=1.5)
            if until(flow, lambda i: "dialog:button::5" in flow.control.handles(), 15):
                break
        try:
            for key in keys:
                flow.tap_handle(f"dialog:button::{key}", pause=0.8)
        except KeyError:
            pass
        if until(flow, lambda i: typed in values(flow), 10):
            return True
        # A key went by: the box is cancelled, and a dimension a lost digit placed is undone.
        flow.key(111, pause=1.5)
        if len(values(flow)) > len(before):
            flow.run("edit.undo")
    return False


def cutout_insets():
    """The display cutout's insets in pixels (left, top, right, bottom) as the window manager has
    them now, or None without a cutout."""
    found = re.search(r"DisplayCutout\{insets=Rect\((\d+), (\d+) - (\d+), (\d+)\)", sh("dumpsys", "window"))
    return tuple(int(v) for v in found.groups()) if found else None


def phone_pass(flow, side):
    landscape = side == "landscape"
    flow.prefix, flow.step = f"{side}-", 0
    flow.check("the display turns " + ("on its side" if landscape else "upright"), rotate(landscape))
    name = f"Phone-{side}"
    sh("rm", "-f", f"/sdcard/Download/{name}.sc", f"/sdcard/Download/{name}.stl")

    print(f"Held {'on its side' if landscape else 'upright'}: a first start")
    flow.launch(fresh=True)
    flow.check("the start page comes up", wait_started(flow))
    flow.shot("start-page")
    prefs = flow.control.call("ui.prefs", {})
    flow.check("a phone's first start takes interface scale 1.15", abs(float(prefs.get("ui_scale", 0)) - 1.15) < 0.01, prefs.get("ui_scale"))
    taps = new_design(flow)
    flow.check("New design opens the design", taps is not None, f"{taps} tap(s)")
    flow.check("the 3D view comes up", wait_view(flow))
    phone = flow.inspect().get("phone")
    flow.check("the window has the phone layout", phone is not None and phone.get("landscape") == landscape, phone)
    handles = flow.control.handles()
    flow.check("no ribbon or docked Browser", "tab:MODEL" not in handles and "row:Origin" not in handles and "phone:more" in handles, sorted(h for h in handles if h.startswith("phone:")))
    cutout = cutout_insets()
    if cutout and phone:
        # The application bar starts below a cutout at the top; the tool bar down the left starts
        # right of one at the left, and the view ends left of one at the right.
        top = flow.px((0, phone["view"][1] - APP_BAR))[1]
        bar = phone.get("bar") or [0, 0, 0, 0]
        left = flow.px((bar[0], 0))[0] if landscape else 0
        right = flow.px((phone["view"][0] + phone["view"][2], 0))[0]
        width = int(sh("wm", "size").split(":")[-1].strip().split("x")[1 if landscape else 0])
        clear = top >= cutout[1] - 1 and left >= cutout[0] - 1 and right <= width - cutout[2] + 1
        flow.check("the layout keeps out of the camera cutout", clear, {"cutout": cutout, "app_bar_top": top, "left": left, "right": right})
    flow.shot("new-design")

    print("A sketch on XY, picked in the Browser drawer")
    tap_until(flow, "phone:tool:sketch.create", lambda i: i.get("dialog") is not None)
    flow.check("New Sketch asks for a plane", flow.inspect().get("dialog") is not None, flow.inspect().get("dialog"))
    flow.shot("plane-sheet")
    tap_until(flow, "phone:browser", drawer_is("browser"))
    flow.check("the Browser drawer opens", drawer(flow) == "browser", drawer(flow))
    # The Create Sketch sheet must still be waiting: a plane pick in the Browser starts that sketch.
    flow.check("Create Sketch still waits while the Browser is open", flow.inspect().get("dialog") is not None, flow.inspect().get("dialog"))
    if "row:XY" not in flow.control.handles():
        tap_until(flow, "fold:Origin", lambda i: "row:XY" in flow.control.handles())
    flow.shot("browser-drawer")
    if not tap_until(flow, "row:XY", lambda i: (i.get("ui") or {}).get("tab") == "SKETCH", tries=6, seconds=30):
        flow.check("a plane picked in the Browser starts the sketch", False, flow.document().get("sketches"))
    sketch = flow.run("sketch.inspect") if (flow.inspect().get("ui") or {}).get("tab") == "SKETCH" else {}
    flow.check("the sketch is on XY", sketch.get("plane", {}).get("y_dir") == [0.0, 1.0, 0.0], sketch.get("plane"))
    flow.check("the sketch starting closed the drawer", until(flow, drawer_is(None), 10), drawer(flow))
    flow.shot("sketch-on-xy")

    print("A rectangle: two taps")
    view = flow.inspect()["phone"]["view"]
    flow.check("two taps draw a rectangle", rectangle(flow, view, landscape) and flow.document()["sketches"][0]["profiles"] == 1, list(curves(flow)))
    flow.shot("rectangle")
    flow.key(111)

    drawn = curves(flow)
    bottom = min(drawn.values(), key=lambda c: c["start_at"][1] + c["end_at"][1])
    right = max(drawn.values(), key=lambda c: c["start_at"][0] + c["end_at"][0])
    width_at = flow.at(sketch=[(bottom["start_at"][0] + bottom["end_at"][0]) / 2, bottom["start_at"][1]])
    height_at = flow.at(sketch=[right["start_at"][0], (right["start_at"][1] + right["end_at"][1]) / 2])
    if landscape:
        print("Dimensions: 30 mm and 20 mm on the system keyboard (no room for the number pad)")
        for value, at, shot in [(30.0, width_at, "system-keyboard"), (20.0, height_at, "dimensioned")]:
            ensure_tool(flow, "sketch.dimension")
            for _ in range(3):
                flow.tap(at, pause=1.5)
                if until(flow, lambda i: flow.keyboard_shown(), 20):
                    break
            if value == 30.0:
                flow.check("a finger's dimension brings up the system keyboard where the pad has no room",
                           flow.keyboard_shown() and "dialog:button::5" not in flow.control.handles())
                flow.check("the tool bar gives the keyboard its room", until(flow, lambda i: (i.get("phone") or {}).get("bar") is None, 30))
                frame, box = flow.keyboard_frame(), flow.control.handles().get("dim:edit")
                flow.check("the value being typed stays above the keyboard", frame and box and flow.px(box)[1] < frame[1], (box and flow.px(box), frame))
            flow.shot(shot)
            flow.keyboard_type_digits(str(int(value)))
            flow.check(f"typing {int(value)} on the system keyboard gives {int(value)} mm", until(flow, lambda i: value in values(flow), 15), values(flow))
            flow.key(111)
    else:
        print("Dimensions: 30 mm on the number pad, 20 mm on the system keyboard")
        ensure_tool(flow, "sketch.dimension")
        for _ in range(3):
            flow.tap(width_at, pause=1.5)
            if until(flow, lambda i: "dialog:button::5" in flow.control.handles(), 15):
                break
        flow.check("a finger's dimension opens the number pad", "dialog:button::5" in flow.control.handles() and not flow.keyboard_shown())
        flow.shot("number-pad")
        flow.key(111, pause=1.5)
        flow.check("typing 3, 0 on the pad gives 30 mm", dimension(flow, width_at, ["3", "0", "Enter"]), values(flow))
        ensure_tool(flow, "sketch.dimension")
        for _ in range(3):
            flow.tap(height_at, pause=1.5)
            if until(flow, lambda i: "dialog:button::Keyboard" in flow.control.handles(), 15):
                break
        tap_until(flow, "dialog:button::Keyboard", lambda i: flow.keyboard_shown())
        flow.check("the pad's Keyboard key brings up the system keyboard", flow.keyboard_shown())
        flow.check("the tool bar gives the keyboard its room", until(flow, lambda i: (i.get("phone") or {}).get("bar") is None, 30))
        frame, box = flow.keyboard_frame(), flow.control.handles().get("dim:edit")
        flow.check("the value being typed stays above the keyboard", frame and box and flow.px(box)[1] < frame[1], (box and flow.px(box), frame))
        flow.shot("system-keyboard")
        flow.keyboard_type_digits("20")
        flow.check("the system keyboard types 20 mm", until(flow, lambda i: 20.0 in values(flow), 15), values(flow))
        flow.shot("dimensioned")
        flow.key(111)

    print("The sketch's options drawer")
    tap_until(flow, "phone:options", drawer_is("options"))
    flow.check("Sketch options open from the right", drawer(flow) == "options", drawer(flow))
    flow.shot("options-drawer")
    tap_until(flow, "phone:drawer:close", drawer_is(None))
    flow.check("its close button closes it", drawer(flow) is None, drawer(flow))
    tap_until(flow, "phone:tool:sketch.finish", lambda i: (i.get("ui") or {}).get("tab") != "SKETCH")

    print("Extrude 10 mm in the editor's sheet")
    tap_until(flow, "phone:tool:solid.extrude", lambda i: i.get("dialog") is not None)
    flow.shot("extrude-sheet")
    if landscape:
        # The editor's rows below its fold scroll; the distance is typed in the view's own box,
        # on the system keyboard, as the pad has no room. Its first tap selects the value.
        for _ in range(3):
            flow.tap_handle("view:value:Distance", pause=1.5)
            if until(flow, lambda i: flow.keyboard_shown(), 20):
                break
        flow.check("a tap on the view's Distance box brings up the system keyboard", flow.keyboard_shown())
        flow.shot("extrude-keyboard")
        flow.keyboard_type_digits("10")
    else:
        first = None
        for attempt in range(3):
            for _ in range(3):
                flow.tap_handle("dialog:Distance", pause=1.5)
                if until(flow, lambda i: "dialog:button::5" in flow.control.handles(), 15):
                    break
            # The first tap selects the value, so the digits replace it; a retry clears it first.
            try:
                for key in (["1", "0"] if attempt == 0 else ["Clear", "1", "0"]):
                    flow.tap_handle(f"dialog:button::{key}", pause=0.8)
            except KeyError:
                pass
            done = until(flow, lambda i: extrude_distance(flow) in (10, 10.0, "10"), 10)
            first = done if first is None else first
            if done:
                break
        flow.check("typing 1, 0 over Extrude's distance gives 10 mm", first, extrude_distance(flow))
    if not landscape:
        tap_until(flow, "dialog:button::Enter", lambda i: i.get("dialog") is None or "dialog:button::5" not in flow.control.handles())
    if flow.inspect().get("dialog") and "dialog:ok" in flow.control.handles():
        tap_until(flow, "dialog:ok", lambda i: i.get("dialog") is None)
    flow.wait_idle()
    made = volume(flow)
    flow.check("the extrusion is 30 x 20 x 10 mm", made is not None and abs(made - 6000.0) < 0.01, made)
    flow.shot("extruded")

    print("One finger orbits, two pinch and pan")
    view = flow.inspect()["phone"]["view"]
    centre = flow.px(view_point(view, 0.5, 0.5))
    camera = flow.inspect()["camera"]
    sh("input", "swipe", str(centre[0] - 150), str(centre[1] + 60), str(centre[0] + 150), str(centre[1] - 60), "700")
    time.sleep(2.0)
    orbited = flow.inspect()["camera"]
    flow.check("one finger orbits", abs(orbited["yaw"] - camera["yaw"]) > 0.2 or abs(orbited["pitch"] - camera["pitch"]) > 0.2,
               (camera["yaw"], orbited["yaw"]))
    flow.shot("orbited")
    touchscreen = Touchscreen.find()
    touchscreen.pinch(centre, 120, 420)
    time.sleep(2.0)
    zoomed = flow.inspect()["camera"]
    flow.check("two fingers pinch to zoom", zoomed["distance"] < orbited["distance"], (orbited["distance"], zoomed["distance"]))
    flow.shot("pinched")
    touchscreen.pan(centre, (180, 120), gap=240)
    time.sleep(2.0)
    panned = flow.inspect()["camera"]
    moved = sum((a - b) ** 2 for a, b in zip(panned["target"], zoomed["target"])) ** 0.5
    flow.check("two fingers pan", moved > 0.5, (zoomed["target"], panned["target"]))
    flow.shot("panned")

    print("Every drawer")
    tap_until(flow, "phone:history", drawer_is("history"))
    flow.check("History opens as a sheet", drawer(flow) == "history", drawer(flow))
    flow.shot("history-sheet")
    for _ in range(3):
        flow.tap(view_point(view, 0.5, 0.15), pause=1.5)
        if until(flow, drawer_is(None), 15):
            break
    flow.check("a tap outside closes it", drawer(flow) is None, drawer(flow))
    tap_until(flow, "phone:more", drawer_is("more"))
    flow.check("More opens every tool", drawer(flow) == "more" and "phone:tile:solid.revolve" in flow.control.handles(), drawer(flow))
    flow.shot("more-sheet")
    flow.key(4, pause=1.5)
    flow.check("Back closes it", until(flow, drawer_is(None), 20), drawer(flow))
    tap_until(flow, "phone:browser", drawer_is("browser"))
    flow.shot("browser-drawer-bodies")
    close = flow.handle("phone:drawer:close")
    for _ in range(3):
        flow.swipe((close[0] - 60, close[1]), (close[0] - 260, close[1]), ms=2000, pause=1.5)
        if until(flow, drawer_is(None), 15):
            break
    flow.check("a swipe toward its edge closes it", drawer(flow) is None, drawer(flow))

    print("Save As, then Open again")
    for _ in range(3):
        flow.menu("Save As…")
        if flow.wait_top(DOCUMENTS_UI):
            break
    flow.check("Save As opens the document picker", flow.top() == DOCUMENTS_UI)
    flow.picker_name(f"{name}.sc")
    flow.shot("picker-save-as")
    flow.picker_tap("save")
    flow.back_to_app()
    time.sleep(3)
    flow.check("the design is saved to Downloads", f"{name}.sc" in download(f"{name}.sc"), download(f"{name}.sc").strip())
    flow.control.call("ui.documents", {"action": "close", "force": True})
    time.sleep(2)
    for _ in range(3):
        flow.menu("Open…")
        if flow.wait_top(DOCUMENTS_UI):
            break
    flow.picker_tap(f"{name}.sc")
    flow.back_to_app()
    flow.wait_idle()
    until(flow, lambda i: not i.get("home") and not i.get("file_busy"), 60)
    opened = volume(flow)
    flow.check("the saved design opens again with its solid", opened is not None and abs(opened - 6000.0) < 0.01 and flow.document()["name"] == name,
               (flow.document().get("name"), opened))
    flow.shot("reopened")

    print("Export STL")
    for _ in range(3):
        flow.menu("Export", "Mesh", "STL…")
        if until(flow, lambda i: "dialog:ok" in flow.control.handles(), 15):
            break
    flow.shot("stl-options")
    for _ in range(3):
        flow.tap_handle("dialog:ok", pause=1.0)
        if flow.wait_top(DOCUMENTS_UI, 15):
            break
    flow.picker_tap("save")
    flow.back_to_app()
    time.sleep(4)
    stl = download(f"{name}.stl")
    size = int(stl.split()[4]) if len(stl.split()) > 4 and stl.split()[4].isdigit() else 0
    flow.check("STL export reaches Downloads", f"{name}.stl" in stl and size > 0, stl.strip())
    flow.shot("stl-exported")


def tablet_pass(flow):
    flow.prefix, flow.step = "tablet-", 0
    print("At a tablet's size: the tablet layout as before")
    rotate(False)
    sh("wm", "size", TABLET[0])
    sh("wm", "density", TABLET[1])
    time.sleep(4)
    flow.launch(fresh=True)
    flow.check("the start page comes up", wait_started(flow))
    prefs = flow.control.call("ui.prefs", {})
    flow.check("a tablet's first start keeps its scale", abs(float(prefs.get("ui_scale", 0)) - 1.25) < 0.01, prefs.get("ui_scale"))
    taps = new_design(flow)
    flow.check("New design opens the design", taps is not None, f"{taps} tap(s)")
    flow.check("the 3D view comes up", wait_view(flow))
    inspect = flow.inspect()
    handles = flow.control.handles()
    flow.check("no phone layout", inspect.get("phone") is None and "phone:more" not in handles, inspect.get("phone"))
    flow.check("the ribbon and the docked Browser", "tab:MODEL" in handles and "row:Origin" in handles, len(handles))
    flow.shot("new-design")
    flow.tap_handle("toolbar:sketch.create", pause=1.5)
    if "row:XY" not in flow.control.handles():
        flow.tap_handle("fold:Origin", pause=1.2)
    flow.tap_handle("row:XY", pause=2.5)
    view = flow.inspect()["viewport"]
    flow.tap_handle("toolbar:sketch.rectangle.two_point", pause=1.2)
    flow.tap(view_point(view, 0.36, 0.66), pause=1.2)
    flow.tap(view_point(view, 0.60, 0.40), pause=2.0)
    flow.check("the rectangle as before", len(curves(flow)) == 4, list(curves(flow)))
    flow.shot("rectangle")
    flow.key(111)
    flow.tap_handle("toolbar:sketch.finish", pause=2.0)
    flow.tap_handle("toolbar:solid.extrude", pause=2.5)
    flow.shot("extrude-dialog")
    flow.key(4, pause=1.5)
    sh("wm", "size", "reset")
    sh("wm", "density", "reset")
    time.sleep(3)


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--no-video", action="store_true", help="no screen recording (it slows a software-emulated device)")
    parser.add_argument("--only", choices=["portrait", "landscape", "tablet"], action="append", help="run only these passes")
    parser.add_argument("--cutout", default="hole", help="the emulated camera cutout for the phone passes (hole, corner, tall, ...; empty: none)")
    args = parser.parse_args()
    passes = args.only or ["portrait", "landscape", "tablet"]
    # Root first: adbd restarts for it, which would drop the control channel's forward later.
    adb("root", check=False, capture=True)
    adb("wait-for-device", check=False)
    # Native display size: a fixed 540x1170 (or 1170x540) is not an AVC size on many emulator
    # images, so screenrecord fails with "unable to configure video/avc codec".
    flow = Flow(OUT, Recorder(OUT, bit_rate=1500000))
    sh("settings", "put", "system", "accelerometer_rotation", "0")
    sh("logcat", "-c")
    if args.cutout:
        sh("cmd", "overlay", "enable-exclusive", "--category", f"com.android.internal.display.cutout.emulation.{args.cutout}")
    for side in [p for p in passes if p != "tablet"]:
        rotate(side == "landscape")
        if not args.no_video:
            flow.recorder.size = None
            flow.recorder.start()
        try:
            phone_pass(flow, side)
        except Exception as error:  # a step that cannot go on: record it, keep the other passes
            flow.check(f"the {side} pass ran to its end", False, repr(error))
            flow.shot("stopped")
        if not args.no_video:
            video = flow.recorder.finish(os.path.join(OUT, f"{side}-flow.mp4"))
            print(f"  recording {video}")
            if video:
                # A software-emulated device is slow: the short version plays it eight times as fast.
                fast = os.path.join(OUT, f"{side}-flow-8x.mp4")
                subprocess.run(["ffmpeg", "-y", "-loglevel", "error", "-i", video, "-filter:v", "setpts=PTS/8", "-an", "-r", "30", fast])
                print(f"  short recording {fast}")
    if args.cutout:
        sh("cmd", "overlay", "disable", f"com.android.internal.display.cutout.emulation.{args.cutout}")
    if "tablet" in passes:
        try:
            tablet_pass(flow)
        except Exception as error:
            flow.check("the tablet pass ran to its end", False, repr(error))
            flow.shot("stopped")
            sh("wm", "size", "reset")
            sh("wm", "density", "reset")
    flow.prefix = ""
    log = sh("logcat", "-d")
    with open(os.path.join(OUT, "logcat.txt"), "w") as f:
        f.write(log)
    fatal = [line for line in log.splitlines() if (PACKAGE in line and "FATAL" in line) or " F DEBUG " in line or "fatal runtime error" in line]
    flow.check("no crash in the log", not fatal, fatal[:3])
    flow.save_results()
    failed = [r for r in flow.results if not r["ok"]]
    print(f"{len(flow.results) - len(failed)} of {len(flow.results)} checks passed")
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
