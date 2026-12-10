#!/usr/bin/env python3
"""The device side of the emulator flows (smoke-flow.py, phone-flow.py): the app started with a
control token, screenshots, a screen recording, taps and keys with `adb shell input`, the system
keyboard (LatinIME) and the system's document picker (uiautomator).

The control channel (docs/control-protocol.md) only says where things are on the screen and what
the design holds; the input is the device's own.
"""

import json
import os
import re
import secrets
import subprocess
import time

from control import ADB, PACKAGE, adb, connect

ACTIVITY = f"{PACKAGE}/.SolidCraftActivity"
DOCUMENTS_UI = "com.android.documentsui"


def sh(*args):
    return adb("shell", *args, capture=True, check=False) or ""


def download(name):
    return sh("ls", "-l", f"/sdcard/Download/{name}")


class Recorder:
    """The screen, in segments (screenrecord stops at three minutes), joined at the end."""

    def __init__(self, out, size=None, bit_rate=6000000):
        self.out, self.size, self.bit_rate = out, size, bit_rate
        self.segments, self.proc, self.started = [], None, 0.0

    def start(self):
        name = f"/sdcard/flow-{len(self.segments):02d}.mp4"
        self.segments.append(name)
        size = ["--size", self.size] if self.size else []
        self.proc = subprocess.Popen([ADB, "shell", "screenrecord", "--bit-rate", str(self.bit_rate), *size, "--time-limit", "170", name])
        self.started = time.time()

    def tick(self):
        if self.proc and time.time() - self.started > 160:
            self.stop_segment()
            self.start()

    def stop_segment(self):
        sh("pkill", "-INT", "screenrecord")
        if self.proc:
            try:
                self.proc.wait(timeout=15)
            except subprocess.TimeoutExpired:
                self.proc.kill()
            self.proc = None
        time.sleep(1)

    def finish(self, path):
        self.stop_segment()
        parts = []
        for i, name in enumerate(self.segments):
            local = os.path.join(self.out, f"segment-{i:02d}.mp4")
            if adb("pull", name, local, check=False, capture=True) is not None and os.path.exists(local):
                parts.append(local)
            sh("rm", "-f", name)
        self.segments = []
        if not parts:
            return None
        listing = os.path.join(self.out, "segments.txt")
        with open(listing, "w") as f:
            f.writelines(f"file '{p}'\n" for p in parts)
        joined = subprocess.run(["ffmpeg", "-y", "-loglevel", "error", "-f", "concat", "-safe", "0", "-i", listing, "-c", "copy", path])
        for p in parts + [listing]:
            os.remove(p)
        return path if joined.returncode == 0 else None


class Flow:
    def __init__(self, out, recorder=None):
        self.out = out
        os.makedirs(out, exist_ok=True)
        self.token = secrets.token_hex(16)
        # For a look at the app after a failed run: scripts/android/control.py TOKEN '{...}'.
        with open(os.path.join(out, "control-token"), "w") as f:
            f.write(self.token)
        self.step = 0
        self.prefix = ""
        self.control = None
        self.scale = 1.0
        self.results = []
        self.recorder = recorder or Recorder(out)

    # ---- the app -------------------------------------------------------------------------

    def launch(self, fresh=False, tries=120):
        if fresh:
            sh("pm", "clear", PACKAGE)
        sh("am", "start", "-W", "-n", ACTIVITY, "--es", "control_token", self.token)
        adb("forward", "tcp:7878", "tcp:7878", capture=True)
        self.control = connect(self.token, tries=tries)
        self.wait_idle()
        self.settle()

    def settle(self, seconds=1.0):
        time.sleep(seconds)
        self.scale = self.pixels_per_point()

    def pixels_per_point(self):
        density = int(sh("wm", "density").split(":")[-1].strip())
        zoom = float(self.control.call("ui.prefs", {}).get("ui_scale", 1.0))
        return density / 160.0 * zoom

    def inspect(self):
        return self.control.call("ui.inspect")

    def document(self):
        return self.control.call("document.inspect")

    def run(self, command, params=None):
        return self.control.call("engine.execute", {"command": command, "params": params or {}})

    def wait_idle(self, seconds=90):
        end = time.time() + seconds
        while time.time() < end:
            inspect = self.inspect()
            if not inspect.get("file_busy") and not inspect.get("file_picker_busy"):
                return inspect
            time.sleep(0.5)
        raise RuntimeError("the app stayed busy")

    def shot(self, name):
        self.recorder.tick()
        self.step += 1
        path = os.path.join(self.out, f"{self.prefix}{self.step:02d}-{name}.png")
        with open(path, "wb") as f:
            f.write(subprocess.run([ADB, "exec-out", "screencap", "-p"], check=True, capture_output=True).stdout)
        print(f"  screenshot {os.path.basename(path)}")
        return path

    def check(self, what, ok, detail=""):
        what = f"{self.prefix}{what}"
        self.results.append({"check": what, "ok": bool(ok), "detail": str(detail)})
        print(f"  {'ok  ' if ok else 'FAIL'} {what}{(': ' + str(detail)) if detail else ''}")
        return ok

    def top(self):
        listing = sh("dumpsys", "activity", "activities")
        found = re.search(r"topResumedActivity=ActivityRecord\{\S+ \S+ (\S+)/", listing)
        return found.group(1) if found else ""

    def wait_top(self, package, seconds=20):
        end = time.time() + seconds
        while time.time() < end:
            if self.top() == package:
                return True
            time.sleep(0.5)
        return False

    def alive(self):
        return bool(sh("pidof", PACKAGE).strip())

    # ---- input ---------------------------------------------------------------------------

    def px(self, point):
        return int(round(point[0] * self.scale)), int(round(point[1] * self.scale))

    def tap_px(self, x, y, pause=0.8):
        sh("input", "tap", str(int(x)), str(int(y)))
        time.sleep(pause)

    def tap(self, point, pause=0.8):
        self.tap_px(*self.px(point), pause=pause)

    def swipe(self, start, end, ms=500, pause=1.0):
        (x0, y0), (x1, y1) = self.px(start), self.px(end)
        sh("input", "swipe", str(x0), str(y0), str(x1), str(y1), str(ms))
        time.sleep(pause)

    def key(self, code, pause=0.8):
        sh("input", "keyevent", str(code))
        time.sleep(pause)

    def handle(self, name, seconds=20):
        """Where a handle is once it stays put (a layout settles over a frame or two)."""
        end, last = time.time() + seconds, None
        while time.time() < end:
            now = self.control.handles().get(name)
            if now and now == last:
                return now
            last = now
            time.sleep(0.4)
        raise KeyError(f"no handle {name} on screen")

    def tap_handle(self, name, pause=0.8):
        self.tap(self.handle(name), pause=pause)

    def at(self, **target):
        return self.control.at(**target)

    # ---- the system keyboard (LatinIME) and the document picker ----------------------------

    def keyboard_shown(self):
        return "mInputShown=true" in sh("dumpsys", "input_method")

    def keyboard_frame(self):
        found = re.search(r"touchable region=SkRegion\(\((\d+),(\d+),(\d+),(\d+)\)\)", sh("dumpsys", "window", "InputMethod"))
        return tuple(int(v) for v in found.groups()) if found else None

    def smallest_width_dp(self):
        size = sh("wm", "size").strip().splitlines()[-1].split(":")[-1].strip().split("x")
        density = int(sh("wm", "density").strip().splitlines()[-1].split(":")[-1].strip())
        return min(int(size[0]), int(size[1])) * 160 / density

    def keyboard_type_digits(self, digits):
        """Type digits on the keyboard's symbols layout, then Enter. On a phone, either way up, the
        keyboard is four rows of ten keys, the digits the symbols' first row, and Enter is pressed
        as the key it is (on its side the keyboard's own Enter can sit under the navigation bar).
        On a tablet: four rows (the app's field asks for no suggestions, but a strip of them or of
        hints may sit above them); the digits are the first row's first ten keys of eleven, Enter
        ends the second."""
        frame = self.keyboard_frame()
        if not frame:
            return False
        left, top, right, bottom = frame
        if self.smallest_width_dp() < 600:
            row, key = (bottom - top) / 4, (right - left) / 10
            at = lambda column, r: (left + (column + 0.5) * key, top + (r + 0.5) * row)  # noqa: E731
            self.tap_px(*at(0.0, 3), pause=0.8)  # ?123
            for d in digits:
                self.tap_px(*at((int(d) - 1) % 10, 0), pause=0.5)
            self.key(66, pause=1.2)  # Enter
            return True
        rows = min(bottom - top, (right - left) * 0.26)
        strip = bottom - top - rows
        row = rows / 4
        width = (right - left) / 11.1
        at = lambda column, r: (left + (column + 0.5) * width, top + strip + (r + 0.5) * row)  # noqa: E731
        self.tap_px(*at(0.0, 3), pause=0.8)  # ?123
        for d in digits:
            self.tap_px(*at((int(d) - 1) % 10, 0), pause=0.5)
        self.tap_px(*at(9.77, 1), pause=1.2)  # Enter
        return True

    def ui_nodes(self):
        sh("uiautomator", "dump", "/sdcard/ui.xml")
        xml = sh("cat", "/sdcard/ui.xml")
        nodes = []
        for m in re.finditer(r'<node [^>]*?text="([^"]*)"[^>]*?class="([^"]*)"[^>]*?bounds="\[(\d+),(\d+)\]\[(\d+),(\d+)\]"', xml):
            text, cls, x0, y0, x1, y1 = m.group(1), m.group(2), *map(int, m.groups()[2:])
            nodes.append((text, cls, ((x0 + x1) // 2, (y0 + y1) // 2)))
        return nodes

    def picker_tap(self, text, seconds=15):
        end = time.time() + seconds
        while time.time() < end:
            for node_text, _, center in self.ui_nodes():
                if node_text.strip().lower() == text.lower():
                    self.tap_px(*center, pause=1.5)
                    return True
            time.sleep(1)
        return False

    def picker_name(self, name):
        for text, cls, center in self.ui_nodes():
            if cls.endswith("EditText"):
                self.tap_px(*center, pause=0.5)
                self.key(123, pause=0.2)  # to the end
                for _ in range(len(text) + 2):
                    sh("input", "keyevent", "67")
                sh("input", "text", name)
                time.sleep(0.5)
                self.key(111, pause=0.5)  # the keyboard away
                return True
        return False

    def back_to_app(self, seconds=30):
        ok = self.wait_top(PACKAGE, seconds)
        if ok:
            self.wait_idle()
        return ok

    def menu(self, *items, tries=4):
        """File, then each item in turn; a tap that went by unanswered (a slow device's frame) is
        tapped again once what it opens has not come."""
        steps = ["appbar:file"] + [f"menu:{item}" for item in items]
        for step, after in zip(steps, steps[1:] + [None]):
            for _ in range(tries):
                self.tap_handle(step, pause=1.0)
                if after is None or self.wait_handle(after, 10):
                    break

    def wait_handle(self, name, seconds):
        end = time.time() + seconds
        while time.time() < end:
            if name in self.control.handles():
                return True
            time.sleep(0.5)
        return False

    def save_results(self, name="results.json"):
        with open(os.path.join(self.out, name), "w") as f:
            json.dump(self.results, f, indent=2)
