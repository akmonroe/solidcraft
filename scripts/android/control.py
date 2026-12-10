#!/usr/bin/env python3
"""A client of a test build's control channel (docs/control-protocol.md), reached through
`adb forward tcp:7878 tcp:7878`, and of the device through adb: what
scripts/android/smoke-flow.py drives the app with.

    python3 scripts/android/control.py TOKEN '{"method": "ui.inspect"}'
"""

import json
import os
import socket
import subprocess
import sys
import time

ADB = os.path.join(os.environ.get("ANDROID_HOME", os.path.expanduser("~/Android/Sdk")), "platform-tools", "adb")
PACKAGE = os.environ.get("SC_ANDROID_PACKAGE", "io.tangencylabs.solidcraft")


class Control:
    """One connection to the app's control channel."""

    def __init__(self, token, port=7878, timeout=120.0):
        self.token = token
        self.sock = socket.create_connection(("127.0.0.1", port), timeout=timeout)
        self.file = self.sock.makefile("rwb")
        self.next_id = 0
        self.authorized = False

    def call(self, method, params=None):
        """Send one request and return its result; raise on an error reply."""
        self.next_id += 1
        request = {"id": self.next_id, "method": method, "params": params or {}}
        if not self.authorized:
            request["token"] = self.token
            self.authorized = True
        self.file.write((json.dumps(request) + "\n").encode())
        self.file.flush()
        while True:
            line = self.file.readline()
            if not line:
                raise RuntimeError(f"{method}: the connection closed")
            reply = json.loads(line)
            if reply.get("id") != self.next_id:
                continue  # an event, or a reply to something else
            if "error" in reply and reply["error"]:
                raise RuntimeError(f"{method}: {reply['error']}")
            return reply.get("result")

    def run(self, command, params=None):
        return self.call("engine.execute", {"command": command, "params": params or {}})

    def handles(self, prefix=""):
        """The named places on screen (`ui.handles`), in points."""
        found = self.call("ui.handles", {})
        items = found.get("handles", []) if isinstance(found, dict) else found
        return {h["name"]: (h["x"], h["y"]) for h in items if h["name"].startswith(prefix)}

    def at(self, **target):
        """Where a target is on screen (`ui.at`: a plane, a sketch point, a dimension…), in points."""
        point = self.call("ui.at", target)
        return tuple(point["point"] if isinstance(point, dict) else point)


def adb(*args, check=True, capture=False):
    result = subprocess.run([ADB, *args], check=check, capture_output=capture, text=capture)
    return result.stdout if capture else None


def connect(token, tries=60, port=7878):
    """Connect once the app listens (it starts listening as its window opens)."""
    last = None
    for _ in range(tries):
        try:
            control = Control(token, port)
            control.call("ui.inspect")
            return control
        except (OSError, RuntimeError) as e:
            last = e
            time.sleep(1)
    raise RuntimeError(f"the app's control channel did not answer: {last}")


if __name__ == "__main__":
    if len(sys.argv) != 3:
        print(__doc__)
        sys.exit(2)
    request = json.loads(sys.argv[2])
    print(json.dumps(connect(sys.argv[1]).call(request["method"], request.get("params")), indent=2))
