#!/usr/bin/env python3
"""Touch gestures `adb shell input` cannot make: two fingers at once (a pinch), written to the
device's multi-touch screen as Linux input events (protocol B), a frame every 16 ms. Needs
`adb root` (an emulator image without Google Play, or a userdebug build).

    from gestures import Touchscreen
    Touchscreen.find().pinch((1056, 660), 200, 600)
"""

import os
import re
import struct
import subprocess
import tempfile

from control import ADB, adb

EV_SYN, EV_KEY, EV_ABS = 0x00, 0x01, 0x03
SYN_REPORT = 0
BTN_TOUCH = 0x14A
ABS_MT_SLOT, ABS_MT_POSITION_X, ABS_MT_POSITION_Y, ABS_MT_TRACKING_ID, ABS_MT_PRESSURE = 0x2F, 0x35, 0x36, 0x39, 0x3A
FRAME_S = 0.016


def event(kind, code, value):
    """One `struct input_event` of a 64-bit kernel; the kernel stamps the time."""
    return struct.pack("<qqHHi", 0, 0, kind, code, value)


class Touchscreen:
    def __init__(self, node, max_x, max_y, width, height, rotation=0):
        self.node, self.max_x, self.max_y, self.width, self.height = node, max_x, max_y, width, height
        self.rotation = rotation

    @staticmethod
    def find():
        """The first multi-touch screen, and the display size its range covers."""
        adb("root", check=False, capture=True)
        listing = adb("shell", "getevent", "-lp", capture=True)
        node, ranges = None, {}
        for line in listing.splitlines():
            if line.startswith("add device"):
                if node and "ABS_MT_POSITION_X" in ranges:
                    break
                node, ranges = line.split(":", 1)[1].strip(), {}
            for axis in ("ABS_MT_POSITION_X", "ABS_MT_POSITION_Y"):
                if axis in line and "max" in line:
                    ranges[axis] = int(line.split("max")[1].split(",")[0])
        if not node or "ABS_MT_POSITION_X" not in ranges:
            raise RuntimeError("no multi-touch screen found")
        # The panel's whole range covers the display as it is laid out: an override's size
        # (wm size WxH, listed last) when there is one.
        size = adb("shell", "wm", "size", capture=True).strip().splitlines()[-1].split(":")[-1].strip().split("x")
        width, height = int(size[0]), int(size[1])
        found = re.search(r"SurfaceOrientation: (\d)", adb("shell", "dumpsys", "input", capture=True))
        rotation = int(found.group(1)) if found else 0
        return Touchscreen(node, ranges["ABS_MT_POSITION_X"], ranges["ABS_MT_POSITION_Y"], width, height, rotation)

    def scaled(self, x, y):
        """A point of the screen as the display shows it, in the panel's range: the panel's axes
        are those of the display's natural orientation."""
        w, h = self.width, self.height
        if self.rotation == 1:
            x, y = w - 1 - y, x
        elif self.rotation == 2:
            x, y = w - 1 - x, h - 1 - y
        elif self.rotation == 3:
            x, y = y, h - 1 - x
        return int(x * self.max_x / max(w - 1, 1)), int(y * self.max_y / max(h - 1, 1))

    def play(self, frames):
        """Write each frame's events, one frame every FRAME_S, in one shell on the device."""
        with tempfile.TemporaryDirectory() as folder:
            names = []
            for i, frame in enumerate(frames):
                name = f"f{i:04d}"
                with open(os.path.join(folder, name), "wb") as f:
                    f.write(b"".join(frame))
                names.append(name)
            adb("shell", "rm", "-rf", "/data/local/tmp/gesture", check=False)
            adb("push", folder, "/data/local/tmp/gesture", capture=True)
        script = "; ".join(f"cat /data/local/tmp/gesture/{n} > {self.node}; sleep {FRAME_S}" for n in names)
        subprocess.run([ADB, "shell", script], check=True)

    def fingers(self, paths):
        """Fingers that go down together, follow their paths (lists of screen points, the same
        length) and lift together."""
        steps = len(paths[0])
        frames = []
        for step in range(steps):
            frame = []
            for slot, path in enumerate(paths):
                x, y = self.scaled(*path[step])
                frame.append(event(EV_ABS, ABS_MT_SLOT, slot))
                if step == 0:
                    frame.append(event(EV_ABS, ABS_MT_TRACKING_ID, 100 + slot))
                    frame.append(event(EV_ABS, ABS_MT_PRESSURE, 512))
                frame.append(event(EV_ABS, ABS_MT_POSITION_X, x))
                frame.append(event(EV_ABS, ABS_MT_POSITION_Y, y))
            if step == 0:
                frame.append(event(EV_KEY, BTN_TOUCH, 1))
            frame.append(event(EV_SYN, SYN_REPORT, 0))
            frames.append(frame)
        up = []
        for slot in range(len(paths)):
            up.append(event(EV_ABS, ABS_MT_SLOT, slot))
            up.append(event(EV_ABS, ABS_MT_TRACKING_ID, -1))
        up += [event(EV_KEY, BTN_TOUCH, 0), event(EV_SYN, SYN_REPORT, 0)]
        frames.append(up)
        self.play(frames)

    def pinch(self, center, gap_from, gap_to, steps=24):
        """Two fingers either side of `center`, `gap_from` pixels apart, to `gap_to` apart: apart
        to zoom in, together to zoom out."""
        cx, cy = center
        left, right = [], []
        for i in range(steps):
            half = (gap_from + (gap_to - gap_from) * i / (steps - 1)) / 2
            left.append((cx - half, cy))
            right.append((cx + half, cy))
        self.fingers([left, right])

    def pan(self, center, delta, gap=300, steps=24):
        """Two fingers `gap` pixels apart either side of `center`, moved together by `delta`."""
        (cx, cy), (dx, dy) = center, delta
        paths = [[], []]
        for i in range(steps):
            f = i / (steps - 1)
            for side, path in zip((-1, 1), paths):
                path.append((cx + side * gap / 2 + dx * f, cy + dy * f))
        self.fingers(paths)
