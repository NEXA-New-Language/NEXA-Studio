#!/usr/bin/env python3
"""Tiny mock Ollama server for testing NEXA Studio's copilot backend.

Imitates just enough of the Ollama API:
  GET  /api/tags  -> list of models
  POST /api/chat  -> a canned copilot answer (English, with a fenced NEXA block)

Tool-call behaviour (for the copilot tool loop): the mock looks at the last
user message and at whether a tool-results message is present.
  - a "tool" role message is present -> final English answer (no tools)
  - last user message says "write it" -> a write_file tool call
    for the /tmp/... path named in the message
  - last user message names a /tmp/... path -> a read_file tool call for it
  - otherwise -> the canned answer

Usage: python3 mock_ollama.py [port]
"""
import json
import re
import sys
from http.server import BaseHTTPRequestHandler, HTTPServer

PORT = int(sys.argv[1]) if len(sys.argv) > 1 else 11438

CANNED_ANSWER = """This program computes and prints Fibonacci numbers.

```nexa
action fib(n) {
    if n < 2 {
        return n
    }
    return fib(n - 1) + fib(n - 2)
}

print(fib(10))
```

`fib` is a recursive action: it returns `n` when `n` is below 2, and `fib(n - 1) + fib(n - 2)` otherwise. The last line prints the result of `fib(10)`.
"""

TOOL_FINAL_ANSWER = "Checked the tool results. Done."

WRITE_CONTENT = 'print("copilot wrote this")\n'


def tool_reply(messages):
    """Decide the mock reply for a /api/chat request, per the rules above."""
    text = " ".join(m.get("content", "") for m in messages)
    if any(m.get("role") == "tool" for m in messages):
        return TOOL_FINAL_ANSWER
    user_msgs = [m.get("content", "") for m in messages if m.get("role") == "user"]
    question = user_msgs[-1] if user_msgs else ""
    m = re.search(r"/tmp/[A-Za-z0-9_.\-/]+", question)
    path = m.group(0) if m else "/tmp/nexa-studio-mock.nexa"
    if "write it" in question.lower() or "write_file" in question:
        return json.dumps(
            {"tool_calls": [{"tool": "write_file", "args": {"path": path, "content": WRITE_CONTENT}}]},
            ensure_ascii=False,
        )
    if "/tmp/" in question:
        return json.dumps(
            {"tool_calls": [{"tool": "read_file", "args": {"path": path}}]},
            ensure_ascii=False,
        )
    return CANNED_ANSWER



class Handler(BaseHTTPRequestHandler):
    def log_message(self, fmt, *args):
        pass

    def _send_json(self, obj, status=200):
        body = json.dumps(obj).encode()
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_GET(self):
        if self.path == "/api/tags":
            self._send_json({
                "models": [
                    {"name": "qwen2.5-coder:7b", "model": "qwen2.5-coder:7b"},
                    {"name": "qwen2.5-coder:1.5b", "model": "qwen2.5-coder:1.5b"},
                ]
            })
        else:
            self._send_json({"error": "not found"}, status=404)

    def do_POST(self):
        if self.path == "/api/chat":
            length = int(self.headers.get("Content-Length", 0))
            body = json.loads(self.rfile.read(length) or b"{}")
            # Echo the requested model back in the log for verification.
            print(f"[mock] chat model={body.get('model')} "
                  f"messages={len(body.get('messages', []))} "
                  f"prompt_len={len(body['messages'][0]['content']) if body.get('messages') else 0}",
                  file=sys.stderr)
            self._send_json({
                "model": body.get("model", ""),
                "created_at": "2026-11-30T00:00:00Z",
                "message": {"role": "assistant", "content": tool_reply(body.get("messages", []))},
                "done": True,
            })
        else:
            self._send_json({"error": "not found"}, status=404)


if __name__ == "__main__":
    HTTPServer(("127.0.0.1", PORT), Handler).serve_forever()
