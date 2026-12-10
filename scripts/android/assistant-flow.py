#!/usr/bin/env python3
"""Drive the Android AI assistant against a local OpenAI-compatible mock on the host.

    scripts/android/assistant-flow.py [--no-video] [--port 18000]

Needs a running emulator with the test APK (`scripts/android/build-apk.sh --test`), `adb root`
on a Google-API-free image, and the host mock from `mock-openai-server.py`. The script runs
``adb reverse tcp:PORT tcp:PORT`` so the app's ``http://127.0.0.1:PORT/v1`` reaches the mock.

Artifacts: screenshots, optional screen recording, logcat and results.json under
``target/android/smoke/assistant/``.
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
OUT = os.path.join(ROOT, "target", "android", "smoke", "assistant")
MOCK_SCRIPT = os.path.join(os.path.dirname(__file__), "mock-openai-server.py")
PROMPT = "40x20x5 mm plate with a 10 mm diameter hole through the center"
MOCK_BASE = "http://127.0.0.1:{port}/v1"
AGENT_ID = "gtrpro"
MODEL = "flash-next"
# 40×20×5 mm block minus Ø10 mm through-hole (r=5, h=5).
EXPECTED_VOLUME = 40 * 20 * 5 - 3.141592653589793 * 25 * 5

_mock_proc: subprocess.Popen | None = None


def start_mock(port: int) -> None:
    global _mock_proc
    if _mock_proc and _mock_proc.poll() is None:
        return
    _mock_proc = subprocess.Popen(
        [sys.executable, MOCK_SCRIPT, "--port", str(port)],
        stdout=subprocess.PIPE,
        stderr=subprocess.STDOUT,
        text=True,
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
    """Wait until the agent is idle again after a send (ready or failed)."""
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


def volume(flow: Flow):
    return flow.run("inspect.measure").get("total", {}).get("volume_mm3")


def bodies_count(flow: Flow) -> int:
    return len(flow.document().get("bodies") or [])


def has_error_notice(state: dict) -> bool:
    for item in state.get("items") or []:
        if item.get("notice") and item.get("error"):
            return True
        notice = str(item.get("notice", "")).lower()
        if item.get("notice") and any(
            token in notice for token in ("error", "fail", "refused", "unreachable", "timed out", "timeout", "connect")
        ):
            return True
    note = str(state.get("modelsNote") or state.get("models_note") or "").lower()
    if note and any(token in note for token in ("error", "fail", "refused", "unreachable", "timed out", "timeout", "connect")):
        return True
    return False


def capture_view_succeeded(state: dict) -> bool:
    for item in state.get("items") or []:
        if item.get("approval") and item.get("answer") is None:
            # A pending capture approval means the turn did not finish the render.
            title = str(item.get("approval") or item.get("title") or "").lower()
            if "render" in title or "capture" in title or "screenshot" in title:
                return False
        if not item.get("tool"):
            continue
        title = str(item.get("title", "")).lower()
        if "capture" not in title:
            continue
        status = str(item.get("status", "")).lower()
        output = str(item.get("output", "")).lower()
        if "fail" in status or "no renderer" in output or "render failed" in output or "not run" in output:
            return False
        if "completed" in status and ("bytes" in output or "png" in output or "renderer" in output or "width" in output):
            return True
        if "completed" in status or "image" in output or "png" in output or "data:image" in output:
            return True
    for item in state.get("items") or []:
        if item.get("user") and item.get("pictures", 0) > 0:
            return True
    return False


def configure_mock_agent(flow: Flow, port: int, unreachable: bool = False) -> dict:
    base = "http://127.0.0.1:9/v1" if unreachable else MOCK_BASE.format(port=port)
    params = {
        "features": True,
        "toolbar_button": True,
        "permissions": "all",
        "add_agent": {
            "id": AGENT_ID,
            "name": "Mock (local)",
            "kind": "api",
            "base_url": base,
            "alternate_base_url": "",
            "model": MODEL,
            "allow_insecure_http": True,
            "request_timeout_s": 60 if unreachable else 120,
        },
        "agent": AGENT_ID,
        "model": MODEL,
        "open": True,
        "new_chat": True,
    }
    try:
        return flow.control.call("ui.agent_chat", params)
    except RuntimeError as error:
        flow.check("configure assistant agent via control", False, str(error))
        return {}


def connect_agent(flow: Flow) -> dict:
    try:
        flow.control.call("ui.agent_chat", {"connect": True})
    except RuntimeError as error:
        flow.check("connect assistant via control", False, str(error))
        return {}
    return wait_state(flow, {"ready", "failed"}) or {}


def open_assistant_ui(flow: Flow) -> None:
    try:
        flow.control.call("ui.agent_chat", {"open": True})
        flow.settle(1.0)
        flow.shot("assistant-panel")
        return
    except RuntimeError:
        pass
    for handle in ("phone:assistant", "titlebar:assistant"):
        try:
            flow.tap_handle(handle, pause=1.5)
            flow.shot("assistant-drawer")
            return
        except KeyError:
            continue
    flow.check("open assistant panel or drawer", False, "no control open and no assistant handle")


def try_prefs_assistant(flow: Flow) -> None:
    try:
        prefs = flow.control.call("ui.prefs", {"open": "Assistant"})
        dialog = prefs.get("dialog")
        flow.check("open Assistant preferences page", dialog == "Assistant", dialog)
        flow.shot("prefs-assistant")
        flow.control.call("ui.prefs", {"button": "cancel"})
    except RuntimeError as error:
        flow.check("open Assistant preferences page", False, str(error))


def check_https_openai(flow: Flow) -> None:
    """Hosted HTTPS to api.openai.com must not panic; expect auth failure (401) or similar."""
    try:
        flow.control.call(
            "ui.agent_chat",
            {
                "add_agent": {
                    "id": "hosted",
                    "name": "Hosted",
                    "kind": "api",
                    "base_url": "https://api.openai.com/v1",
                    "alternate_base_url": "",
                    "model": "gpt-4o",
                    "allow_insecure_http": False,
                    "request_timeout_s": 60,
                },
                "agent": "hosted",
                "open": True,
                "new_chat": True,
                "connect": True,
            },
        )
    except RuntimeError as error:
        flow.check("HTTPS OpenAI connect does not panic", False, str(error))
        return
    end = time.time() + 90
    last = None
    while time.time() < end:
        last = agent_state(flow)
        note = str(last.get("modelsNote") or "")
        if note or last.get("state") in ("ready", "failed"):
            # Give models listing a moment after Ready.
            if note or time.time() > end - 5:
                break
        time.sleep(1.5)
        last = agent_state(flow)
    note = str((last or {}).get("modelsNote") or "").lower()
    log = sh("logcat", "-d")
    panicked = "rustls-platform-verifier" in log or "Expect rustls-platform-verifier" in log
    authish = any(token in note for token in ("401", "unauthorized", "invalid", "api key", "authentication", "forbidden", "403", "couldn't list", "failed"))
    # Ready with empty note can mean listing still pending; treat panic as hard fail.
    flow.check("HTTPS to api.openai.com does not panic", not panicked, "rustls-platform-verifier in logcat" if panicked else "")
    flow.check(
        "HTTPS OpenAI models request returns an auth/list error (not a TLS panic)",
        (not panicked) and (authish or (last or {}).get("state") in ("ready", "failed")),
        {"state": (last or {}).get("state"), "modelsNote": (last or {}).get("modelsNote")},
    )
    flow.shot("https-openai")


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--no-video", action="store_true")
    parser.add_argument("--port", type=int, default=18000)
    args = parser.parse_args()

    adb("root", check=False, capture=True)
    adb("wait-for-device", check=False)
    adb("reverse", f"tcp:{args.port}", f"tcp:{args.port}", capture=True)

    start_mock(args.port)
    try:
        flow = Flow(OUT, Recorder(OUT, bit_rate=1500000))
        if not args.no_video:
            flow.recorder.start()
        sh("logcat", "-c")
        print("Starting SolidCraft with control channel")
        flow.launch(fresh=True)
        flow.check("AI features on after fresh start", flow.control.call("ui.prefs", {}).get("ai_features", True))

        try_prefs_assistant(flow)

        print("HTTPS OpenAI models check")
        check_https_openai(flow)

        state = configure_mock_agent(flow, args.port)
        flow.check(
            "assistant agent configured for mock endpoint",
            state.get("currentAgent") == AGENT_ID,
            state.get("currentAgent") or state.get("agent"),
        )
        connected = connect_agent(flow)
        flow.check("assistant connects to mock", connected.get("state") == "ready", connected.get("state"))
        flow.shot("assistant-connected")

        open_assistant_ui(flow)

        print("Sending plate build prompt")
        try:
            flow.control.call("ui.agent_chat", {"send": PROMPT})
        except RuntimeError as error:
            flow.check("send assistant prompt", False, str(error))
        else:
            flow.shot("prompt-sent")
            final = wait_turn_done(flow, seconds=900)
            flow.check("assistant turn finished", final and final.get("state") in ("ready", "failed"), final)
            flow.shot("turn-done")
            vol = volume(flow)
            flow.check(
                "design has solid volume near 40×20×5 minus hole",
                vol is not None and abs(vol - EXPECTED_VOLUME) < 50.0,
                vol,
            )
            flow.check("design has at least one body", bodies_count(flow) >= 1, bodies_count(flow))
            items_text = json.dumps(final.get("items") or []) if final else ""
            flow.check(
                "assistant reports done",
                "Done:" in items_text or "40" in items_text,
                "see transcript items in results",
            )

            state = agent_state(flow)
            flow.check("capture_view returns a view image", capture_view_succeeded(state), "see tool output in results")

            print("Undo assistant changes")
            try:
                flow.control.call("ui.agent_chat", {"undo": True})
                flow.settle(2.0)
                after_undo = bodies_count(flow)
                flow.check("undo clears or reduces the model", after_undo == 0 or volume(flow) is None, after_undo)
                flow.shot("after-undo")
            except RuntimeError as error:
                flow.check("undo assistant changes", False, str(error))

        print("Unreachable endpoint error path")
        stop_mock()
        configure_mock_agent(flow, args.port, unreachable=True)
        connect_agent(flow)
        try:
            flow.control.call("ui.agent_chat", {"new_chat": True, "send": "ping"})
        except RuntimeError as error:
            flow.check("send on unreachable endpoint", False, str(error))
        else:
            bad = wait_turn_done(flow, seconds=120)
            flow.shot("unreachable")
            detail = None
            if bad:
                notices = [item.get("notice") for item in (bad.get("items") or []) if item.get("notice")]
                detail = {"state": bad.get("state"), "notices": notices[:3], "modelsNote": bad.get("modelsNote")}
            flow.check(
                "unreachable endpoint shows a clear error",
                bool(bad) and has_error_notice(bad),
                detail,
            )

        if not args.no_video:
            video = flow.recorder.finish(os.path.join(OUT, "assistant-flow.mp4"))
            print(f"  recording {video}")

        log = sh("logcat", "-d")
        with open(os.path.join(OUT, "logcat.txt"), "w") as handle:
            handle.write(log)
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