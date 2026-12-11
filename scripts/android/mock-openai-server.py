#!/usr/bin/env python3
"""A tiny OpenAI-compatible HTTP server for Android AI assistant smoke tests.

    python3 scripts/android/mock-openai-server.py [--port 18000]

Endpoints:
  GET  /v1/models              -> lists ``flash-next``
  POST /v1/chat/completions    -> multi-step plate agent:
                                  inspect_design → call_command → batch → undo → batch → capture_view → done

Set ``MOCK_BUSY=1`` or pass ``?busy=1`` on chat/completions to return HTTP 429. Accepts any
Bearer token. Request bodies are logged; Authorization values are masked.

``MOCK_DELAY_S`` (default 1.5) sleeps before each completion so Home / screen-off mid-run tests
can leave the Activity before tools finish.
"""

from __future__ import annotations

import argparse
import json
import os
import sys
import time
import uuid
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.parse import parse_qs, urlparse

DONE_TEXT = "Done: 40×20×5 mm plate with Ø10 mm hole."

PLATE_BATCH = {
    "commands": [
        {"command": "sketch.create", "params": {"plane": "XY"}},
        {"command": "sketch.rectangle.two_point", "params": {"p0": [0, 0], "p1": [40, 20]}},
        {"command": "sketch.circle.center", "params": {"center": [20, 10], "radius": 5}},
        {"command": "sketch.finish", "params": {}},
        {"command": "solid.extrude", "params": {"distance": 5}},
    ]
}

# Phases must stay multi-step so background QA can prove tools run while the Activity is stopped.
PHASES = (
    "inspect",
    "call_command",
    "batch",
    "undo",
    "batch2",
    "capture",
    "text",
)


def mask_auth(headers: dict[str, str]) -> dict[str, str]:
    out = dict(headers)
    auth = out.get("Authorization") or out.get("authorization")
    if auth:
        out["Authorization"] = "Bearer ***"
    return out


def user_text(messages: list) -> str:
    for message in reversed(messages):
        if message.get("role") != "user":
            continue
        content = message.get("content")
        if isinstance(content, str):
            return content
        if isinstance(content, list):
            parts = []
            for block in content:
                if isinstance(block, dict) and block.get("type") == "text":
                    parts.append(str(block.get("text", "")))
            return " ".join(parts)
    return ""


def tool_result_count(messages: list) -> int:
    return sum(1 for message in messages if message.get("role") == "tool")


def had_tool(messages: list, token: str) -> bool:
    for message in messages:
        if message.get("role") != "tool":
            continue
        call_id = str(message.get("tool_call_id", ""))
        if token in call_id:
            return True
    return False


def should_plate_agent(messages: list) -> bool:
    if tool_result_count(messages) > 0:
        return True
    text = user_text(messages).lower()
    if "plate" in text or "40x20" in text or "40×20" in text or "hole" in text:
        return True
    users = sum(1 for message in messages if message.get("role") == "user")
    tools = tool_result_count(messages)
    return users >= 1 and tools == 0


def next_phase(messages: list) -> str:
    if not should_plate_agent(messages):
        return "text"
    if not had_tool(messages, "inspect"):
        return "inspect"
    if not had_tool(messages, "callcmd"):
        return "call_command"
    if not had_tool(messages, "batch_1"):
        return "batch"
    if not had_tool(messages, "undo"):
        return "undo"
    if not had_tool(messages, "batch_2"):
        return "batch2"
    if not had_tool(messages, "capture"):
        return "capture"
    return "text"


def tool_call(call_id: str, name: str, arguments: dict) -> dict:
    return {
        "id": call_id,
        "type": "function",
        "function": {"name": name, "arguments": json.dumps(arguments)},
    }


def assistant_message(phase: str) -> dict:
    if phase == "inspect":
        return {
            "role": "assistant",
            "content": "Inspecting the empty design first.",
            "tool_calls": [tool_call("tc_inspect_1", "inspect_design", {"measure": True})],
        }
    if phase == "call_command":
        return {
            "role": "assistant",
            "content": "Fitting the view before modeling.",
            "tool_calls": [
                tool_call(
                    "tc_callcmd_1",
                    "call_command",
                    {"id": "view.fit", "params": {}},
                )
            ],
        }
    if phase == "batch":
        return {
            "role": "assistant",
            "content": "Building the plate with a center hole.",
            "tool_calls": [
                tool_call(
                    "tc_batch_1",
                    "batch",
                    {"commands": PLATE_BATCH["commands"], "rollback": True},
                )
            ],
        }
    if phase == "undo":
        return {
            "role": "assistant",
            "content": "Undoing once to exercise edit.undo while backgrounded.",
            "tool_calls": [tool_call("tc_undo_1", "undo", {})],
        }
    if phase == "batch2":
        return {
            "role": "assistant",
            "content": "Rebuilding after undo.",
            "tool_calls": [
                tool_call(
                    "tc_batch_2",
                    "batch",
                    {"commands": PLATE_BATCH["commands"], "rollback": True},
                )
            ],
        }
    if phase == "capture":
        return {
            "role": "assistant",
            "content": None,
            "tool_calls": [tool_call("tc_capture_1", "capture_view", {"view": "iso"})],
        }
    return {"role": "assistant", "content": DONE_TEXT}


def finish_reason(message: dict) -> str:
    return "tool_calls" if message.get("tool_calls") else "stop"


def stream_sse(handler: BaseHTTPRequestHandler, message: dict) -> None:
    """Emit OpenAI-style SSE chunks for text and a single tool call."""
    handler.send_response(200)
    handler.send_header("Content-Type", "text/event-stream")
    handler.send_header("Cache-Control", "no-cache")
    handler.send_header("Connection", "close")
    handler.end_headers()

    def emit(obj: dict) -> None:
        line = f"data: {json.dumps(obj, separators=(',', ':'))}\n\n"
        handler.wfile.write(line.encode())
        handler.wfile.flush()

    text = message.get("content") or ""
    if text:
        emit({"choices": [{"index": 0, "delta": {"content": text}}]})

    for call in message.get("tool_calls") or []:
        emit(
            {
                "choices": [
                    {
                        "index": 0,
                        "delta": {
                            "tool_calls": [
                                {
                                    "index": 0,
                                    "id": call["id"],
                                    "type": "function",
                                    "function": {
                                        "name": call["function"]["name"],
                                        "arguments": call["function"]["arguments"],
                                    },
                                }
                            ]
                        },
                    }
                ]
            }
        )

    emit({"choices": [{"index": 0, "delta": {}, "finish_reason": finish_reason(message)}]})
    emit({"choices": [], "usage": {"prompt_tokens": 120, "completion_tokens": 40}})
    handler.wfile.write(b"data: [DONE]\n\n")
    handler.wfile.flush()


def json_response(handler: BaseHTTPRequestHandler, status: int, body: dict) -> None:
    payload = json.dumps(body).encode()
    handler.send_response(status)
    handler.send_header("Content-Type", "application/json")
    handler.send_header("Content-Length", str(len(payload)))
    handler.end_headers()
    handler.wfile.write(payload)


class Handler(BaseHTTPRequestHandler):
    server_version = "mock-openai/1"

    def log_message(self, fmt: str, *args) -> None:  # noqa: D401 - stdlib hook
        sys.stdout.write(f"[mock-openai] {self.address_string()} - {fmt % args}\n")

    def do_GET(self) -> None:  # noqa: N802
        path = urlparse(self.path).path
        if path == "/v1/models":
            json_response(
                self,
                200,
                {"object": "list", "data": [{"id": "flash-next", "object": "model"}]},
            )
            return
        json_response(self, 404, {"error": {"message": f"unknown path {path}", "type": "invalid_request_error"}})

    def do_POST(self) -> None:  # noqa: N802
        path = urlparse(self.path).path
        query = parse_qs(urlparse(self.path).query)
        busy = os.environ.get("MOCK_BUSY") == "1" or query.get("busy") == ["1"]
        length = int(self.headers.get("Content-Length", "0") or "0")
        raw = self.rfile.read(length) if length else b"{}"
        try:
            body = json.loads(raw.decode() or "{}")
        except json.JSONDecodeError:
            json_response(self, 400, {"error": {"message": "invalid JSON", "type": "invalid_request_error"}})
            return

        auth_headers = mask_auth({k: v for k, v in self.headers.items()})
        print(
            f"[mock-openai] POST {path} stream={body.get('stream')} model={body.get('model')} "
            f"messages={len(body.get('messages') or [])} headers={auth_headers}",
            flush=True,
        )

        if path != "/v1/chat/completions":
            json_response(self, 404, {"error": {"message": f"unknown path {path}", "type": "invalid_request_error"}})
            return

        if busy:
            json_response(
                self,
                429,
                {"error": {"message": "rate limit (mock busy)", "type": "rate_limit_error"}},
            )
            return

        messages = body.get("messages") or []
        phase = next_phase(messages)
        print(f"[mock-openai] phase={phase} tool_results={tool_result_count(messages)}", flush=True)
        # Delays so background / Home mid-run tests can leave the app before the turn ends.
        delay_s = float(os.environ.get("MOCK_DELAY_S", "1.5") or "0")
        if delay_s > 0:
            time.sleep(delay_s)
        message = assistant_message(phase)
        if body.get("stream"):
            stream_sse(self, message)
            return

        json_response(
            self,
            200,
            {
                "id": f"chatcmpl-{uuid.uuid4().hex[:12]}",
                "object": "chat.completion",
                "created": int(time.time()),
                "model": body.get("model") or "flash-next",
                "choices": [{"index": 0, "message": message, "finish_reason": finish_reason(message)}],
                "usage": {"prompt_tokens": 120, "completion_tokens": 40, "total_tokens": 160},
            },
        )


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--host", default="0.0.0.0")
    parser.add_argument("--port", type=int, default=18000)
    args = parser.parse_args()
    httpd = ThreadingHTTPServer((args.host, args.port), Handler)
    print(f"[mock-openai] listening on http://{args.host}:{args.port}", flush=True)
    try:
        httpd.serve_forever()
    except KeyboardInterrupt:
        print("\n[mock-openai] stopped", flush=True)
    finally:
        httpd.server_close()
    return 0


if __name__ == "__main__":
    sys.exit(main())
