#!/usr/bin/env python3
"""Round-trip a design through the system document picker and Downloads.

Save As, edit, Save to the same document, reopen and check the edit, save again, export STL.
Screenshots go to target/android/smoke/saf.
"""

import os
import sys
import time

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from control import adb  # noqa: E402
from device import DOCUMENTS_UI, Flow, download, sh  # noqa: E402

ROOT = os.path.abspath(os.path.join(os.path.dirname(__file__), "..", ".."))
OUT = os.path.join(ROOT, "target", "android", "smoke", "saf")


def bodies(flow):
    return [b.get("name") for b in flow.document().get("bodies", [])]


def wait_size(path, previous=None, seconds=40):
    """Wait until a Downloads file has a size, and a different size when `previous` is given."""
    end = time.time() + seconds
    last = ""
    while time.time() < end:
        last = sh("stat", "-c", "%s %Y", path).strip()
        size = last.split(" ", 1)[0] if last else "0"
        if size.isdigit() and int(size) > 0 and (previous is None or last != previous):
            return last
        time.sleep(1)
    return last


def main():
    adb("root", check=False, capture=True)
    adb("wait-for-device", check=False)
    flow = Flow(OUT)
    sh("rm", "-f", "/sdcard/Download/SharedPart.sc", "/sdcard/Download/SharedPart.stl")
    sh("settings", "put", "system", "accelerometer_rotation", "0")
    sh("settings", "put", "system", "user_rotation", "0")
    print("Starting SolidCraft fresh")
    flow.launch(fresh=True)
    flow.shot("start-page")
    flow.tap_handle("home:new_mm", pause=2.0)
    flow.settle()
    # Save and Save As stay disabled while the start page is open.
    flow.control.call("ui.home", {"open": False})
    time.sleep(1)
    flow.settle()
    flow.run("solid.box", {"length": 40, "width": 20, "height": 10})
    time.sleep(1.5)
    flow.shot("model-before-save")
    flow.check("the new design has one body", len(bodies(flow)) == 1, bodies(flow))

    print("Save As through the document picker")
    flow.menu("Save As…")
    opened = flow.wait_top(DOCUMENTS_UI, 60)
    if not opened:
        print("  top after Save As:", flow.top())
        print("  handles:", sorted(flow.control.handles())[:40])
    flow.check("Save As opens the document picker", opened)
    flow.shot("save-as-picker")
    # The picker may already be in Downloads; otherwise open that folder.
    names = [text for text, _, _ in flow.ui_nodes()]
    print("  picker:", names[:20])
    if "Downloads" in names and "SAVE" not in [n.upper() for n in names]:
        flow.picker_tap("Downloads")
        time.sleep(1)
    flow.picker_name("SharedPart.sc")
    flow.shot("save-as-named")
    flow.picker_tap("save")
    flow.back_to_app()
    time.sleep(4)
    saved = download("SharedPart.sc")
    flow.check("Save As writes SharedPart.sc to Downloads", "SharedPart.sc" in saved, saved.strip())
    flow.shot("saved")
    first = wait_size("/sdcard/Download/SharedPart.sc")

    print("Edit and save again to the same document")
    flow.run("solid.box", {"length": 8, "width": 8, "height": 8})
    time.sleep(1.5)
    flow.check("the edit adds a body", len(bodies(flow)) == 2, bodies(flow))
    flow.menu("Save")
    flow.check("Save does not open the picker again", flow.top() != DOCUMENTS_UI, flow.top())
    second = wait_size("/sdcard/Download/SharedPart.sc", first)
    flow.check("Save writes the same Downloads file again", "SharedPart.sc" in download("SharedPart.sc") and second != first, (first, second))
    flow.shot("saved-again")

    print("Close, reopen, and check the edit is intact")
    flow.menu("Open…")
    flow.check("Open shows the document picker", flow.wait_top(DOCUMENTS_UI, 60))
    flow.shot("open-picker")
    flow.picker_tap("Downloads")
    time.sleep(1)
    flow.shot("open-downloads")
    flow.picker_tap("SharedPart.sc")
    flow.back_to_app()
    time.sleep(6)
    try:
        flow.wait_idle(120)
    except Exception as e:
        print("  wait after open:", e)
        time.sleep(8)
    opened = bodies(flow)
    flow.check("reopening keeps both bodies", len(opened) == 2, opened)
    flow.shot("reopened")

    print("Save again after reopen")
    flow.run("solid.box", {"length": 4, "width": 4, "height": 4})
    time.sleep(1.5)
    flow.menu("Save")
    third = wait_size("/sdcard/Download/SharedPart.sc", second)
    flow.check("Save after reopen writes the same document", third != second and flow.top() != DOCUMENTS_UI, (second, third, flow.top()))
    flow.shot("saved-after-reopen")

    print("Export STL through the document picker")
    flow.menu("Export", "Mesh", "STL…")
    if "dialog:action:all_bodies" in flow.control.handles():
        flow.tap_handle("dialog:action:all_bodies", pause=1.0)
    if "dialog:ok" in flow.control.handles():
        flow.tap_handle("dialog:ok", pause=1.0)
    flow.wait_top(DOCUMENTS_UI, 60)
    flow.check("STL export opens the document picker", flow.wait_top(DOCUMENTS_UI))
    flow.shot("stl-export-picker")
    flow.picker_tap("Downloads")
    time.sleep(1)
    flow.picker_tap("save")
    flow.back_to_app()
    time.sleep(5)
    stl = download("SharedPart.stl")
    flow.check("STL export reaches Downloads", "SharedPart.stl" in stl, stl.strip())
    flow.shot("exported")
    flow.save_results()
    failed = [r for r in flow.results if not r["ok"]]
    print(f"{len(flow.results) - len(failed)} passed, {len(failed)} failed")
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
