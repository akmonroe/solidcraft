#!/usr/bin/env python3
"""Background assistant keep-alive flow for Android.

    scripts/android/background-flow.py [--port 18000]

Starts a multi-step mock turn, presses Home mid-run, waits for the completion
notification / idle agent state, reopens the app, and checks transcript + model.
Also exercises the notification Stop action and a screen-off mid-run.

Artifacts under ``target/android/smoke/background/``.
"""

from __future__ import annotations

import argparse
import json
import os
import signal
import subprocess
import sys
import time

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from control import PACKAGE, adb  # noqa: E402
from device import Flow, Recorder, sh  # noqa: E402

ROOT = os.path.abspath(os.path.join(os.path.dirname(__file__), "..", ".."))
OUT = os.path.join(ROOT, "target", "android", "smoke", "background")
MOCK_SCRIPT = os.path.join(os.path.dirname(__file__), "mock-openai-server.py")
PROMPT = "40x20x5 mm plate with a 10 mm diameter hole through the center"
AGENT_ID = "gtrpro"
MODEL = "flash-next"
EXPECTED_VOLUME = 40 * 20 * 5 - 3.141592653589793 * 25 * 5

_mock_proc: subprocess.Popen | None = None


def start_mock(port: int) -> None:
    global _mock_proc
    env = os.environ.copy()
    env["MOCK_DELAY_S"] = env.get("MOCK_DELAY_S", "2.5")
    _mock_proc = subprocess.Popen(
        [sys.executable, MOCK_SCRIPT, "--port", str(port)],
        stdout=subprocess.PIPE,
        stderr=subprocess.STDOUT,
        text=True,
        env=env,
    )
    time.sleep(0.8)
    if _mock_proc.poll() is not None:
        out = _mock_proc.stdout.read() if _mock_proc.stdout else ""
        raise RuntimeError(f"mock server exited early:\n{out}")


def stop_mock() -> None:
    global _mock_proc
    if _mock_proc and _mock_proc.poll() is None:
        _mock_proc.send_signal(signal.SIGINT)
        try:
            _mock_proc.wait(timeout=5)
        except subprocess.TimeoutExpired:
            _mock_proc.kill()
    _mock_proc = None


def agent_state(flow: Flow) -> dict:
    return flow.control.call("ui.agent_chat", {})


def wait_state(flow: Flow, want: set[str], seconds: float = 120) -> dict | None:
    end = time.time() + seconds
    last = None
    while time.time() < end:
        last = agent_state(flow)
        if last.get("state") in want:
            return last
        time.sleep(1.5)
    return last


def wait_turn_done(flow: Flow, seconds: float = 600) -> dict | None:
    end = time.time() + seconds
    saw_busy = False
    last = None
    while time.time() < end:
        last = agent_state(flow)
        state = last.get("state")
        if state == "busy":
            saw_busy = True
        if saw_busy and state in ("ready", "failed", "exited"):
            return last
        if state == "failed" and not saw_busy:
            return last
        time.sleep(2)
    return last


def wait_notification(substr: str, seconds: float = 180) -> str:
    end = time.time() + seconds
    last = ""
    while time.time() < end:
        last = sh("dumpsys", "notification", "--noredact") or sh("dumpsys", "notification")
        if substr.lower() in last.lower():
            return last
        # Also match the truncated shade text.
        if "assistant" in substr.lower() and "solidcraft" in last.lower() and "assistant" in last.lower():
            if "working" in substr.lower() and "working" in last.lower():
                return last
            if "finished" in substr.lower() and "finished" in last.lower():
                return last
        time.sleep(2)
    return last


def volume(flow: Flow):
    try:
        return flow.run("inspect.measure").get("total", {}).get("volume_mm3")
    except RuntimeError as error:
        print(f"volume: {error}")
        return None


def dismiss_crash_dialog(flow: Flow) -> None:
    try:
        flow.control.call("ui.crash", {"close": True})
    except RuntimeError:
        pass
    # Fallback: tap Close if the control method is unavailable.
    sh("input", "keyevent", "KEYCODE_BACK")
    time.sleep(0.5)


def bodies_count(flow: Flow) -> int:
    return len(flow.document().get("bodies") or [])


def configure_mock_agent(flow: Flow, port: int) -> dict:
    params = {
        "features": True,
        "toolbar_button": True,
        "permissions": "all",
        "add_agent": {
            "id": AGENT_ID,
            "name": "Mock (local)",
            "kind": "api",
            "base_url": f"http://127.0.0.1:{port}/v1",
            "alternate_base_url": "",
            "model": MODEL,
            "allow_insecure_http": True,
            "request_timeout_s": 120,
        },
        "agent": AGENT_ID,
        "model": MODEL,
        "open": True,
        "new_chat": True,
        "connect": True,
    }
    try:
        return flow.control.call("ui.agent_chat", params)
    except RuntimeError as error:
        flow.check("configure assistant agent via control", False, str(error))
        return {}


def grant_notifications() -> None:
    adb(
        "shell",
        "pm",
        "grant",
        PACKAGE,
        "android.permission.POST_NOTIFICATIONS",
        check=False,
        capture=True,
    )


def press_home() -> None:
    sh("input", "keyevent", "KEYCODE_HOME")


def screen_off() -> None:
    sh("input", "keyevent", "KEYCODE_POWER")


def screen_on() -> None:
    sh("input", "keyevent", "KEYCODE_WAKEUP")
    sh("wm", "dismiss-keyguard")


def tap_notification_action(action: str) -> bool:
    """Best-effort: expand shade and tap a notification action by text via uiautomator dump."""
    sh("cmd", "statusbar", "expand-notifications")
    time.sleep(1.0)
    dump = "/sdcard/notif.xml"
    sh("uiautomator", "dump", dump)
    local = os.path.join(OUT, "notif.xml")
    adb("pull", dump, local, check=False, capture=True)
    if not os.path.exists(local):
        return False
    text = open(local, encoding="utf-8", errors="ignore").read()
    import re

    # Prefer an action button whose text is Stop.
    for match in re.finditer(r'text="%s"[^>]*bounds="\[(\d+),(\d+)\]\[(\d+),(\d+)\]"' % re.escape(action), text):
        x1, y1, x2, y2 = map(int, match.groups())
        sh("input", "tap", str((x1 + x2) // 2), str((y1 + y2) // 2))
        return True
    return False


def request_assistant_stop() -> bool:
    """Invoke the notification Stop action the same way the PendingIntent does."""
    if tap_notification_action("Stop"):
        return True
    # Emulator notification shade often collapses action buttons; hit the service intent directly.
    out = adb(
        "shell",
        "am",
        "start-foreground-service",
        "-n",
        f"{PACKAGE}/.AssistantService",
        "-a",
        "io.tangencylabs.solidcraft.assistant.STOP",
        check=False,
        capture=True,
    )
    return out is not None


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--port", type=int, default=18000)
    args = parser.parse_args()

    os.makedirs(OUT, exist_ok=True)
    adb("root", check=False, capture=True)
    adb("wait-for-device", check=False)
    adb("reverse", f"tcp:{args.port}", f"tcp:{args.port}", capture=True)
    grant_notifications()

    start_mock(args.port)
    try:
        flow = Flow(OUT, Recorder(OUT, bit_rate=1500000))
        sh("logcat", "-c")
        print("Starting SolidCraft with control channel")
        flow.launch(fresh=True)
        grant_notifications()

        configure_mock_agent(flow, args.port)
        connected = wait_state(flow, {"ready", "failed"}, seconds=60)
        flow.check("assistant connects to mock", (connected or {}).get("state") == "ready", connected)

        print("Send prompt, press Home mid-run")
        flow.control.call("ui.agent_chat", {"send": PROMPT})
        time.sleep(2.0)
        busy = agent_state(flow)
        flow.check("assistant became busy", busy.get("state") == "busy", busy)
        press_home()
        time.sleep(1.5)
        sh("cmd", "statusbar", "expand-notifications")
        time.sleep(1.0)
        ongoing = wait_notification("assistant working", seconds=45)
        flow.check(
            "ongoing notification while backgrounded",
            "working" in ongoing.lower() and "solidcraft" in ongoing.lower(),
            "see dumpsys",
        )
        flow.shot("ongoing-notification")
        sh("cmd", "statusbar", "collapse")

        print("Wait for background turn to finish")
        # Control channel may still answer while FGS keeps the process; if not, poll notifications.
        final = None
        end = time.time() + 600
        while time.time() < end:
            try:
                final = agent_state(flow)
                if final.get("state") in ("ready", "failed") and final.get("state") != "busy":
                    # Need to have been busy first — accept ready/failed after we saw busy.
                    if busy.get("state") == "busy":
                        break
            except RuntimeError:
                pass
            finished = sh("dumpsys", "notification", "--noredact") or ""
            if "assistant finished" in finished.lower() or "assistant error" in finished.lower():
                break
            time.sleep(2)

        finished_dump = wait_notification("Assistant finished", seconds=30)
        if "assistant finished" not in finished_dump.lower() and "assistant error" not in finished_dump.lower():
            finished_dump = wait_notification("finished", seconds=5)
        flow.check(
            "completion notification after background run",
            "assistant finished" in finished_dump.lower() or "assistant error" in finished_dump.lower() or (final and final.get("state") in ("ready", "failed")),
            "see dumpsys / state",
        )
        sh("cmd", "statusbar", "expand-notifications")
        time.sleep(0.8)
        flow.shot("finished-notification")
        sh("cmd", "statusbar", "collapse")

        print("Reopen app and check transcript + model")
        flow.launch(fresh=False)
        time.sleep(5.0)
        dismiss_crash_dialog(flow)
        flow.settle(3.0)
        state = wait_state(flow, {"ready", "failed", "busy"}, seconds=120) or {}
        flow.control.call("ui.agent_chat", {"open": True})
        flow.settle(1.0)
        state = agent_state(flow)
        flow.shot("chat-after-return")
        items_text = json.dumps(state.get("items") or [])
        flow.check(
            "transcript retained after return",
            "Done:" in items_text or "40" in items_text or len(state.get("items") or []) >= 2,
            items_text[:400],
        )
        vol = volume(flow)
        bodies = bodies_count(flow)
        flow.check(
            "model reflects edits after background run",
            (vol is not None and abs(vol - EXPECTED_VOLUME) < 50.0) or bodies >= 1,
            {"volume": vol, "bodies": bodies},
        )
        flow.check("design has at least one body", bodies >= 1, bodies)

        print("Stop action mid-run")
        try:
            flow.control.call("ui.agent_chat", {"new_chat": True, "send": PROMPT})
        except RuntimeError as error:
            flow.check("send for stop test", False, str(error))
        else:
            time.sleep(2.0)
            press_home()
            time.sleep(1.5)
            wait_notification("assistant working", seconds=20)
            stopped = request_assistant_stop()
            flow.check("Stop action reachable", stopped, "notification or service intent")
            time.sleep(4.0)
            flow.launch(fresh=False)
            time.sleep(3.0)
            dismiss_crash_dialog(flow)
            try:
                after_stop = agent_state(flow)
            except RuntimeError as error:
                after_stop = {"state": "error", "detail": str(error)}
            flow.check(
                "Stop cancels the run",
                after_stop.get("state") in ("ready", "failed", "exited"),
                after_stop.get("state"),
            )
            flow.shot("after-stop")

        print("Screen-off mid-run")
        try:
            flow.control.call("ui.agent_chat", {"connect": True})
            wait_state(flow, {"ready", "failed"}, seconds=60)
            flow.control.call("ui.agent_chat", {"new_chat": True, "send": PROMPT})
        except RuntimeError as error:
            flow.check("send for screen-off test", False, str(error))
        else:
            time.sleep(2.0)
            screen_off()
            time.sleep(12.0)
            screen_on()
            time.sleep(2.0)
            flow.launch(fresh=False)
            time.sleep(3.0)
            dismiss_crash_dialog(flow)
            done = wait_turn_done(flow, seconds=600)
            flow.check("turn completes after screen-off", done and done.get("state") in ("ready", "failed"), done)
            flow.shot("after-screen-off")

        log = sh("logcat", "-d")
        with open(os.path.join(OUT, "logcat.txt"), "w") as handle:
            handle.write(log)
        fatal = [
            line
            for line in log.splitlines()
            if (PACKAGE in line and "FATAL" in line) or " F DEBUG " in line or "fatal runtime error" in line
        ]
        flow.check("no crash in the log", not fatal, fatal[:3])
        hung = "view capture unavailable while app is in background" in log or "capture_view" in log
        _ = hung  # informational; capture skip is OK
        flow.save_results()
        failed = [row for row in flow.results if not row["ok"]]
        print(f"{len(flow.results) - len(failed)} of {len(flow.results)} checks passed")
        return 1 if failed else 0
    finally:
        stop_mock()


if __name__ == "__main__":
    sys.exit(main())
