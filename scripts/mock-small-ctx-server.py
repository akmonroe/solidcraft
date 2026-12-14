#!/usr/bin/env python3
"""OpenAI-compatible proxy that enforces a small context limit for compaction QA.

Forwards chat completions to a real base URL (default: local gtrpro / llama.cpp), but
rejects requests whose estimated tokens exceed --limit with the same error body
gufo-flashnext / gtrpro returns on overflow:

  HTTP 400 {"error":{"message":"prompt exceeds the N-token context; ...",
                     "type":"invalid_request_error","code":"context_length_exceeded"}}

Token estimate: len(request_body_bytes) // --bytes-per-token (default 2).

Usage:
  scripts/mock-small-ctx-server.py --listen 127.0.0.1:18080 \\
      --upstream http://127.0.0.1:8080 --limit 8192

Point SolidCraft's agent base URL at http://127.0.0.1:18080/v1
"""

from __future__ import annotations

import argparse
import json
import sys
import urllib.error
import urllib.request
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from typing import Optional
from urllib.parse import urljoin, urlparse


def estimate_tokens(body: bytes, bytes_per_token: int) -> int:
    if bytes_per_token < 1:
        bytes_per_token = 1
    return max(1, len(body) // bytes_per_token) if body else 0


def overflow_body(limit: int) -> bytes:
    payload = {
        "error": {
            "message": (
                f"prompt exceeds the {limit}-token context; "
                "increase --context or shorten the conversation"
            ),
            "type": "invalid_request_error",
            "code": "context_length_exceeded",
        }
    }
    return json.dumps(payload).encode("utf-8")


class Handler(BaseHTTPRequestHandler):
    upstream: str = ""
    limit: int = 8192
    bytes_per_token: int = 2

    def log_message(self, fmt: str, *args) -> None:  # quieter default
        sys.stderr.write("%s - %s\n" % (self.address_string(), fmt % args))

    def _read_body(self) -> bytes:
        length = int(self.headers.get("Content-Length", "0") or "0")
        if length <= 0:
            return b""
        return self.rfile.read(length)

    def _send(self, status: int, body: bytes, content_type: str = "application/json") -> None:
        self.send_response(status)
        self.send_header("Content-Type", content_type)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def _proxy(self, method: str, path: str, body: Optional[bytes]) -> None:
        target = urljoin(self.upstream.rstrip("/") + "/", path.lstrip("/"))
        headers = {k: v for k, v in self.headers.items() if k.lower() not in ("host", "content-length")}
        req = urllib.request.Request(target, data=body if method != "GET" else None, headers=headers, method=method)
        try:
            with urllib.request.urlopen(req, timeout=600) as resp:
                data = resp.read()
                self.send_response(resp.status)
                for key, value in resp.headers.items():
                    if key.lower() in ("transfer-encoding", "connection", "content-encoding"):
                        continue
                    self.send_header(key, value)
                self.send_header("Content-Length", str(len(data)))
                self.end_headers()
                self.wfile.write(data)
        except urllib.error.HTTPError as e:
            data = e.read()
            self._send(e.code, data, e.headers.get("Content-Type", "application/json"))
        except Exception as e:  # noqa: BLE001 — surface upstream connect errors to the client
            self._send(502, json.dumps({"error": {"message": str(e)}}).encode("utf-8"))

    def do_GET(self) -> None:  # noqa: N802
        path = urlparse(self.path).path
        if path.endswith("/props") or path == "/props":
            # Advertise the enforced limit so the client can learn it.
            body = json.dumps({"default_generation_settings": {"n_ctx": self.limit}}).encode("utf-8")
            self._send(200, body)
            return
        self._proxy("GET", self.path, None)

    def do_POST(self) -> None:  # noqa: N802
        body = self._read_body()
        path = urlparse(self.path).path
        if path.endswith("/chat/completions") or path.endswith("/completions") or path.endswith("/messages"):
            tokens = estimate_tokens(body, self.bytes_per_token)
            if tokens > self.limit:
                self.log_message("reject %s tokens=%s limit=%s", path, tokens, self.limit)
                self._send(400, overflow_body(self.limit))
                return
        self._proxy("POST", self.path, body)


def main() -> int:
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--listen", default="127.0.0.1:18080", help="bind host:port")
    p.add_argument("--upstream", default="http://127.0.0.1:8080", help="real OpenAI-compatible base (no /v1 required)")
    p.add_argument("--limit", type=int, default=8192, help="hard token limit")
    p.add_argument("--bytes-per-token", type=int, default=2, help="estimate: body_bytes // this")
    args = p.parse_args()
    host, _, port_s = args.listen.partition(":")
    port = int(port_s or "18080")

    class Bound(Handler):
        upstream = args.upstream
        limit = args.limit
        bytes_per_token = args.bytes_per_token

    httpd = ThreadingHTTPServer((host, port), Bound)
    print(
        f"mock-small-ctx listening on http://{host}:{port}/v1  "
        f"(upstream={args.upstream} limit={args.limit} bytes/token={args.bytes_per_token})",
        flush=True,
    )
    try:
        httpd.serve_forever()
    except KeyboardInterrupt:
        print("stopped", flush=True)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
