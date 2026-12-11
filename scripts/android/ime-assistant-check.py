#!/usr/bin/env python3
"""Open the AI assistant prompt, show the system IME, and screenshot the layout.

Uses a real soft keyboard (LatinIME / Gboard), not `adb input text` alone:
`settings put secure show_ime_with_hard_keyboard 1`.

    scripts/android/ime-assistant-check.py [--out DIR] [--label after]

Needs a running emulator with a *test* APK installed (control channel).
"""

from __future__ import annotations

import argparse
import json
import os
import sys
import time

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from control import adb  # noqa: E402
from device import Flow, sh  # noqa: E402

ROOT = os.path.abspath(os.path.join(os.path.dirname(__file__), "..", ".."))


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--out", default=os.path.join(ROOT, "target", "android", "smoke", "ime"))
    parser.add_argument("--label", default="after", help="screenshot name fragment")
    args = parser.parse_args()
    os.makedirs(args.out, exist_ok=True)

    adb("root", check=False, capture=True)
    adb("wait-for-device", check=False)
    # Soft keyboard even when a hardware keyboard is attached (emulator host keys).
    sh("settings", "put", "secure", "show_ime_with_hard_keyboard", "1")

    flow = Flow(args.out)
    flow.prefix = f"{args.label}-"
    print("Starting SolidCraft with control channel")
    flow.launch(fresh=True)
    flow.check("AI features on", flow.control.call("ui.prefs", {}).get("ai_features", True))
    # Leave the start page for a design so the Assistant drawer is available.
    opened = False
    for _ in range(4):
        try:
            flow.tap_handle("home:new_mm", pause=1.2)
        except KeyError:
            break
        flow.settle(0.8)
        if not flow.inspect().get("home"):
            opened = True
            break
    if not opened:
        flow.control.call("ui.documents", {"action": "new"})
        flow.control.call("ui.home", {"open": False})
        flow.settle(1.0)
        opened = not flow.inspect().get("home")
    flow.check("new design opened", opened, flow.inspect().get("home"))
    # Wait out "Preparing the 3D view…" so edge taps reach the chrome.
    for _ in range(60):
        if not flow.inspect().get("view_preparing"):
            break
        time.sleep(1.0)
    flow.settle(1.0)
    flow.shot("new-design")
    flow.control.call("ui.agent_chat", {"features": True, "toolbar_button": True, "open": True})
    flow.settle(0.5)

    # Phone layout: open the Assistant drawer via its edge button (control `open` alone
    # does not reveal the phone drawer). Tablet: the docked/panel open from control is enough.
    handles = flow.control.handles()
    phone = flow.inspect().get("phone")
    if phone and "agent_chat:composer_box" not in handles and "agent_chat:send" not in handles:
        for _ in range(4):
            if "phone:assistant" not in flow.control.handles():
                break
            flow.tap_handle("phone:assistant", pause=1.5)
            flow.settle(1.0)
            phone = flow.inspect().get("phone") or {}
            if phone.get("drawer") == "assistant" or "agent_chat:send" in flow.control.handles():
                break
        handles = flow.control.handles()
    elif not phone:
        for name in ("titlebar:assistant", "appbar:assistant", "toolbar:agent_chat"):
            if name in handles:
                flow.tap_handle(name, pause=1.5)
                break
        flow.settle(1.0)
        handles = flow.control.handles()
    flow.shot("assistant-open")
    phone = flow.inspect().get("phone") or {}
    open_ok = ("agent_chat:send" in handles) or ("agent_chat:composer_box" in handles) or phone.get("drawer") == "assistant"
    flow.check("assistant panel or drawer open", open_ok, phone or sorted(handles)[:30])

    composer = next((n for n in ("agent_chat:input", "agent_chat:composer_box") if n in handles), None)
    send = handles.get("agent_chat:send")
    flow.check(
        "assistant composer is on screen",
        composer is not None or send is not None,
        sorted(handles)[:50],
    )
    if composer is None and send is None:
        _write_results(args.out, flow)
        return 1

    def focus_prompt() -> None:
        if composer is not None:
            flow.tap_handle(composer, pause=1.5)
            return
        # Older builds publish send but not the input handle: tap left of Send into the field.
        assert send is not None
        flow.tap((send[0] - 96.0, send[1]), pause=1.5)

    focus_prompt()
    if not flow.keyboard_shown():
        time.sleep(1.0)
        focus_prompt()

    shown = flow.keyboard_shown()
    frame = flow.keyboard_frame()
    flow.check("system IME is shown", shown, frame)
    flow.shot("keyboard-open")

    if frame and shown:
        left, top, right, bottom = frame
        row = (bottom - top) / 4.0
        key_w = (right - left) / 10.0
        # Tap letter keys on LatinIME (not adb input text) so the prompt receives real IME input.
        for col in (1.5, 2.5, 3.5, 4.5, 5.5, 1.5, 2.5, 3.5):
            flow.tap_px(left + col * key_w, top + 2.4 * row, pause=0.3)
        time.sleep(0.8)
        flow.shot("keyboard-typed")

        box = flow.control.handles().get("agent_chat:input") or flow.control.handles().get("agent_chat:composer_box") or flow.control.handles().get(
            "agent_chat:send"
        )
        if box:
            box_y = flow.px(box)[1]
            ime_top = frame[1]
            flow.check(
                "composer sits above the IME",
                box_y < ime_top,
                {"box_y": box_y, "ime_top": ime_top, "box": box, "frame": frame},
            )

    # Hide and show again (Back may also close the phone drawer; reopen it if needed).
    flow.key(4, pause=1.0)  # Back hides the IME first
    time.sleep(0.5)
    flow.check("IME hidden after Back", not flow.keyboard_shown())
    flow.shot("keyboard-closed")
    phone = flow.inspect().get("phone") or {}
    if phone.get("drawer") != "assistant" and "phone:assistant" in flow.control.handles():
        flow.tap_handle("phone:assistant", pause=1.5)
    focus_prompt()
    time.sleep(1.0)
    if not flow.keyboard_shown():
        focus_prompt()
        time.sleep(1.0)
    flow.check("IME shown again after retap", flow.keyboard_shown())
    flow.shot("keyboard-reopen")

    _write_results(args.out, flow)
    ok = all(r["ok"] for r in flow.results)
    print(json.dumps({"ok": ok, "checks": flow.results}, indent=2))
    return 0 if ok else 1


def _write_results(out: str, flow: Flow) -> None:
    path = os.path.join(out, "results.json")
    with open(path, "w") as f:
        json.dump({"checks": flow.results}, f, indent=2)
    print(f"wrote {path}")


if __name__ == "__main__":
    raise SystemExit(main())
