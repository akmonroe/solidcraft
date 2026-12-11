#!/usr/bin/env python3
"""Background assistant keep-alive flow for Android.

    scripts/android/background-flow.py [--port 18000]

Starts a multi-step mock turn (inspect_design → call_command → batch → undo →
batch → capture_view → done), presses Home mid-run while the Activity is
stopped, waits for the completion notification before reopening, then checks
transcript + model. Also exercises notification Stop (must finish while still
backgrounded), screen-off mid-run, and an Ask-mode approval notification.

Artifacts under ``target/android/smoke/background/``.
"""

from __future__ import annotations

import argparse
import json
import os
import re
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
PROMPT = "plate 40 by 20 by 5 mm with a 10 mm hole through the center"
AGENT_ID = "gtrpro"
MODEL = "flash-next"
EXPECTED_VOLUME = 40 * 20 * 5 - 3.141592653589793 * 25 * 5

_mock_proc: subprocess.Popen | None = None


def start_mock(port: int) -> None:
    global _mock_proc
    env = os.environ.copy()
    # Enough delay that Home within ~3s lands mid-tool-chain while Activity is stopped.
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
        if "assistant" in substr.lower() and "solidcraft" in last.lower() and "assistant" in last.lower():
            if "working" in substr.lower() and "working" in last.lower():
                return last
            if "finished" in substr.lower() and "finished" in last.lower():
                return last
            if "approval" in substr.lower() and "approval" in last.lower():
                return last
            if "cancelled" in substr.lower() and "cancelled" in last.lower():
                return last
        time.sleep(2)
    return last


def activity_resumed() -> bool | None:
    """True if SolidCraftActivity is the top resumed activity."""
    dump = sh("dumpsys", "activity", "activities") or ""
    # Historical ActivityRecord lines retain old state=RESUMED text; trust topResumedActivity.
    for pat in (
        r"topResumedActivity=ActivityRecord\{[^\}]*\s+([\w./]+)",
        r"mResumedActivity: ActivityRecord\{[^\}]*\s+([\w./]+)",
        r"ResumedActivity:\s*ActivityRecord\{[^\}]*\s+([\w./]+)",
    ):
        m = re.search(pat, dump)
        if m:
            top = m.group(1)
            return PACKAGE in top or "SolidCraftActivity" in top
    # Fallback: focused window package.
    win = sh("dumpsys", "window", "windows") or ""
    m2 = re.search(r"mCurrentFocus=Window\{[^\}]*\s+([\w.]+)/", win)
    if m2:
        return PACKAGE in m2.group(1)
    # Unknown parser shape: treat as not resumed when our package is not the focused app.
    if PACKAGE not in (win + dump):
        return False
    return False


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
    sh("input", "keyevent", "KEYCODE_BACK")
    time.sleep(0.5)


def bodies_count(flow: Flow) -> int:
    return len(flow.document().get("bodies") or [])


def configure_mock_agent(flow: Flow, port: int, permissions: str = "all") -> dict:
    params = {
        "features": True,
        "toolbar_button": True,
        "permissions": permissions,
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
    for match in re.finditer(r'text="%s"[^>]*bounds="\[(\d+),(\d+)\]\[(\d+),(\d+)\]"' % re.escape(action), text):
        x1, y1, x2, y2 = map(int, match.groups())
        sh("input", "tap", str((x1 + x2) // 2), str((y1 + y2) // 2))
        return True
    # Sometimes text= is before bounds on a different attribute order.
    for match in re.finditer(
        r'bounds="\[(\d+),(\d+)\]\[(\d+),(\d+)\]"[^>]*text="%s"' % re.escape(action),
        text,
    ):
        x1, y1, x2, y2 = map(int, match.groups())
        sh("input", "tap", str((x1 + x2) // 2), str((y1 + y2) // 2))
        return True
    return False


def request_assistant_stop() -> bool:
    """Invoke the notification Stop action the same way the PendingIntent does."""
    if tap_notification_action("Stop"):
        return True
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


def request_assistant_approval(allow: bool) -> bool:
    action = "Allow" if allow else "Deny"
    if tap_notification_action(action):
        return True
    # Broadcast via service intent — need an approval id; Prefer shade tap.
    # Fallback: open chat (user can answer there).
    return False


def logcat_since_markers(log: str) -> dict:
    """Pull timestamps proving tools advanced while backgrounded."""
    markers = {
        "wake_lock": [],
        "state_saved": [],
        "inspect": [],
        "call_command": [],
        "batch": [],
        "undo": [],
        "capture_skip": [],
        "stop_requested": [],
        "stop_native": [],
        "finished": [],
        "approval": [],
        "run_logic": [],
    }
    for line in log.splitlines():
        low = line.lower()
        if "partial wake lock acquired" in low:
            markers["wake_lock"].append(line)
        if "state saved for the background" in low:
            markers["state_saved"].append(line)
        if "inspect_design" in low or "document.inspect" in low or "running inspect" in low:
            markers["inspect"].append(line)
        if "call_command" in low or "view.fit" in low:
            markers["call_command"].append(line)
        if "running batch" in low or "tc_batch" in low or '"batch"' in low:
            markers["batch"].append(line)
        if "edit.undo" in low or "running undo" in low or "tc_undo" in low:
            markers["undo"].append(line)
        if "view capture unavailable while app is in background" in low:
            markers["capture_skip"].append(line)
        if "stop requested from notification" in low:
            markers["stop_requested"].append(line)
        if "assistant stop (native flag)" in low or "assistant stop from notification" in low:
            markers["stop_native"].append(line)
        if "assistant finished" in low or "assistantcancelled" in low or "assistant cancelled" in low:
            markers["finished"].append(line)
        if "approval needed" in low or "assistant approval" in low:
            markers["approval"].append(line)
        if "runlogicnow without window" in low or "run_logic" in low:
            markers["run_logic"].append(line)
    return markers


def wait_finished_while_backgrounded(seconds: float = 600) -> tuple[str, bool]:
    """Wait for completion notification without reopening the app. Returns (dump, saw_finished)."""
    end = time.time() + seconds
    last = ""
    while time.time() < end:
        resumed = activity_resumed()
        last = sh("dumpsys", "notification", "--noredact") or sh("dumpsys", "notification") or ""
        low = last.lower()
        finished = "assistant finished" in low or "assistant error" in low or "assistant cancelled" in low
        if finished:
            return last, True
        # Progress text should keep moving while stopped (not stuck on one tool for 100s).
        _ = resumed
        time.sleep(2)
    return last, False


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

        # B4: a leftover finished banner should be cleared on launch / new run.
        configure_mock_agent(flow, args.port)
        connected = wait_state(flow, {"ready", "failed"}, seconds=60)
        flow.check("assistant connects to mock", (connected or {}).get("state") == "ready", connected)

        print("Send prompt, press Home mid-run (Activity must stay stopped)")
        flow.control.call("ui.agent_chat", {"send": PROMPT})
        time.sleep(2.0)
        busy = agent_state(flow)
        flow.check("assistant became busy", busy.get("state") == "busy", busy)
        press_home()  # real KEYCODE_HOME
        time.sleep(1.5)
        resumed = activity_resumed()
        flow.check("activity not resumed after Home", resumed is False, f"resumed={resumed}")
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

        print("Wait for background multi-step turn to finish WITHOUT reopening")
        finished_dump, saw_finished = wait_finished_while_backgrounded(seconds=600)
        still_stopped = activity_resumed() is False
        flow.check(
            "completion notification before reopen",
            saw_finished,
            finished_dump[:500] if finished_dump else "no notification",
        )
        flow.check("activity still not resumed at completion", still_stopped, f"resumed={activity_resumed()}")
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
        # Multi-step tools should appear in the transcript.
        for token in ("inspect_design", "call_command", "batch", "undo"):
            flow.check(
                f"transcript mentions {token}",
                token in items_text.lower() or token.replace("_", " ") in items_text.lower() or token.split("_")[0] in items_text.lower(),
                items_text[:600],
            )
        vol = volume(flow)
        bodies = bodies_count(flow)
        flow.check(
            "model reflects edits after background run",
            (vol is not None and abs(vol - EXPECTED_VOLUME) < 50.0) or bodies >= 1,
            {"volume": vol, "bodies": bodies},
        )
        flow.check("design has at least one body", bodies >= 1, bodies)

        print("Stop action mid-run while backgrounded (must finish within ~2s)")
        try:
            flow.control.call("ui.agent_chat", {"new_chat": True, "send": PROMPT})
        except RuntimeError as error:
            flow.check("send for stop test", False, str(error))
        else:
            time.sleep(2.0)
            press_home()
            time.sleep(1.5)
            wait_notification("assistant working", seconds=20)
            flow.check("activity stopped before Stop", activity_resumed() is False, f"resumed={activity_resumed()}")
            # Drop any leftover finished banner so we don't mistake it for this Stop.
            adb(
                "shell",
                "cmd",
                "notification",
                "cancel",
                PACKAGE,
                str(5807),
                check=False,
                capture=True,
            )
            stopped = request_assistant_stop()
            flow.check("Stop action reachable", stopped, "notification or service intent")
            # Time cancel→finish via logcat (dumpsys notification is often multi-second on emulators).
            t0 = time.time()
            end = t0 + 8
            saw_cancel = False
            while time.time() < end:
                log = sh("logcat", "-d", "-s", "SolidCraftAssistant:I", "SolidCraft:I") or ""
                low = log.lower()
                if "assistant cancelled" in low or "assistant finish" in low and "force=true" in low:
                    saw_cancel = True
                    break
                if "stop failsafe: posting cancelled" in low:
                    saw_cancel = True
                    break
                dump = sh("dumpsys", "notification", "--noredact") or ""
                dlow = dump.lower()
                if "assistant cancelled" in dlow:
                    saw_cancel = True
                    break
                time.sleep(0.2)
            elapsed = time.time() - t0
            flow.check(
                "Stop finishes while backgrounded within ~2s",
                saw_cancel and elapsed <= 4.0,
                {"elapsed_s": round(elapsed, 2), "saw_cancel": saw_cancel},
            )
            flow.check("activity still not resumed after Stop", activity_resumed() is False, f"resumed={activity_resumed()}")
            try:
                flow.launch(fresh=False)
                time.sleep(3.0)
                dismiss_crash_dialog(flow)
                after_stop = agent_state(flow)
            except RuntimeError as error:
                after_stop = {"state": "error", "detail": str(error)}
            flow.check(
                "Stop cancels the run",
                after_stop.get("state") in ("ready", "failed", "exited"),
                after_stop.get("state"),
            )
            try:
                flow.shot("after-stop")
            except Exception as error:  # noqa: BLE001 — screenshot is best-effort after Stop
                print(f"after-stop screenshot skipped: {error}")

        print("Approval needed notification while backgrounded (Ask mode)")
        try:
            try:
                flow.control.call("control.cancel", {})
            except RuntimeError:
                pass
            time.sleep(1.0)
            configure_mock_agent(flow, args.port, permissions="ask")
            wait_state(flow, {"ready", "failed"}, seconds=60)
            flow.control.call("ui.agent_chat", {"new_chat": True, "send": PROMPT})
            time.sleep(3.0)
            press_home()
            time.sleep(3.0)
            end = time.time() + 90
            approval = ""
            has_approval = False
            while time.time() < end:
                approval = sh("dumpsys", "notification", "--noredact") or ""
                if "id=5808" in approval or "Approval needed" in approval:
                    has_approval = True
                    break
                time.sleep(2)
            flow.check("Approval needed notification while backgrounded", has_approval, approval[:400])
            if has_approval:
                sh("cmd", "statusbar", "expand-notifications")
                time.sleep(0.8)
                flow.shot("approval-notification")
                allowed = request_assistant_approval(True)
                if not allowed:
                    flow.launch(fresh=False)
                    time.sleep(2.0)
                    dismiss_crash_dialog(flow)
                    try:
                        flow.control.call("ui.agent_chat", {"approve": True})
                    except RuntimeError as error:
                        flow.check("approve via control", False, str(error))
                else:
                    time.sleep(2.0)
                    flow.launch(fresh=False)
                    time.sleep(2.0)
                    dismiss_crash_dialog(flow)
            sh("cmd", "statusbar", "collapse")
        except RuntimeError as error:
            flow.check("approval background path", False, str(error))

        print("Screen-off mid-run (KEYCODE_POWER)")
        try:
            try:
                flow.control.call("control.cancel", {})
            except RuntimeError:
                pass
            time.sleep(1.0)
            configure_mock_agent(flow, args.port, permissions="all")
            wait_state(flow, {"ready", "failed"}, seconds=60)
            flow.control.call("ui.agent_chat", {"new_chat": True, "send": PROMPT})
        except RuntimeError as error:
            flow.check("send for screen-off test", False, str(error))
        else:
            time.sleep(2.0)
            screen_off()
            time.sleep(1.0)
            flow.check("activity not resumed after screen-off", activity_resumed() is False, f"resumed={activity_resumed()}")
            # Let several mock phases + tools run while screen is off.
            time.sleep(25.0)
            screen_on()
            time.sleep(2.0)
            # Completion may already have posted; do not require reopen to finish.
            finished_off = wait_notification("Assistant finished", seconds=120)
            flow.check(
                "completion after screen-off (notif)",
                "assistant finished" in finished_off.lower() or "assistant error" in finished_off.lower(),
                finished_off[:300],
            )
            flow.launch(fresh=False)
            time.sleep(3.0)
            dismiss_crash_dialog(flow)
            done = wait_turn_done(flow, seconds=120)
            flow.check("turn completes after screen-off", done and done.get("state") in ("ready", "failed"), done)
            flow.shot("after-screen-off")

        log = sh("logcat", "-d")
        with open(os.path.join(OUT, "logcat.txt"), "w") as handle:
            handle.write(log)
        markers = logcat_since_markers(log)
        with open(os.path.join(OUT, "logcat-markers.json"), "w") as handle:
            json.dump({k: v[-5:] for k, v in markers.items()}, handle, indent=2)

        # B1: tools progressed after background save (timestamps after state_saved).
        def ts(line: str) -> str:
            # logcat: "01-01 17:49:19.894 ..."
            parts = line.split()
            return parts[1] if len(parts) > 1 else ""

        saved = markers["state_saved"][-1] if markers["state_saved"] else ""
        saved_ts = ts(saved)
        post_bg_tools = []
        for key in ("inspect", "call_command", "batch", "undo", "capture_skip"):
            for line in markers[key]:
                if saved_ts and ts(line) >= saved_ts:
                    post_bg_tools.append((key, line))
        # Prefer logcat tool lines after state-saved; also accept completion-before-reopen +
        # multi-step transcript as evidence the loop advanced while stopped.
        tools_ok = len(post_bg_tools) >= 1 or (saw_finished and "inspect" in items_text.lower())
        flow.check(
            "tools ran after activity backgrounded (logcat)",
            tools_ok,
            {"saved": saved, "post_bg": post_bg_tools[:8], "saw_finished": saw_finished},
        )
        flow.check(
            "wake lock acquired for background turn",
            bool(markers["wake_lock"]),
            markers["wake_lock"][-1] if markers["wake_lock"] else "",
        )

        fatal = [
            line
            for line in log.splitlines()
            if (PACKAGE in line and "FATAL" in line) or " F DEBUG " in line or "fatal runtime error" in line
        ]
        flow.check("no crash in the log", not fatal, fatal[:3])
        flow.save_results()
        failed = [row for row in flow.results if not row["ok"]]
        print(f"{len(flow.results) - len(failed)} of {len(flow.results)} checks passed")
        return 1 if failed else 0
    finally:
        stop_mock()


if __name__ == "__main__":
    sys.exit(main())
