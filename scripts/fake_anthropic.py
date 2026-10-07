#!/usr/bin/env python3
"""Minimal fake Anthropic Messages API for offline harness testing.

First turn: asks to run a Bash tool. After a tool_result: replies with text.
"""
import json, uuid, os, sys
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

def sse(ev, data):
    return f"event: {ev}\ndata: {json.dumps(data)}\n\n".encode()

class H(BaseHTTPRequestHandler):
    def log_message(self, *a):
        sys.stderr.write("fake: " + (a[0] % a[1:]) + "\n")

    def do_GET(self):
        self.send_response(200); self.send_header("content-type", "application/json"); self.end_headers()
        self.wfile.write(b'{"data":[],"has_more":false}')

    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers.get("content-length", 0))) or b"{}")
        if "count_tokens" in self.path:
            self.send_response(200); self.send_header("content-type", "application/json"); self.end_headers()
            self.wfile.write(b'{"input_tokens": 10}'); return
        msgs = body.get("messages", [])
        last = msgs[-1] if msgs else {}
        content = last.get("content")
        tool_result = None
        if isinstance(content, list):
            for b in content:
                if b.get("type") == "tool_result":
                    tool_result = b
        has_bash = any(t.get("name") == "Bash" for t in body.get("tools", []))
        model = body.get("model", "fake")
        self.send_response(200)
        self.send_header("content-type", "text/event-stream"); self.end_headers()
        out = [sse("message_start", {"type": "message_start", "message": {"id": "msg_fake", "type": "message", "role": "assistant", "model": model, "content": [], "stop_reason": None, "usage": {"input_tokens": 5, "output_tokens": 0}}})]
        if has_bash and tool_result is None:
            out += [
                sse("content_block_start", {"type": "content_block_start", "index": 0, "content_block": {"type": "text", "text": ""}}),
                sse("content_block_delta", {"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": "Running it."}}),
                sse("content_block_stop", {"type": "content_block_stop", "index": 0}),
                sse("content_block_start", {"type": "content_block_start", "index": 1, "content_block": {"type": "tool_use", "id": "toolu_" + uuid.uuid4().hex[:12], "name": "Bash", "input": {}}}),
                sse("content_block_delta", {"type": "content_block_delta", "index": 1, "delta": {"type": "input_json_delta", "partial_json": json.dumps({"command": os.environ.get("FAKE_CMD", "echo hello-from-tool"), "description": "Run command"})}}),
                sse("content_block_stop", {"type": "content_block_stop", "index": 1}),
                sse("message_delta", {"type": "message_delta", "delta": {"stop_reason": "tool_use"}, "usage": {"output_tokens": 9}}),
            ]
        else:
            text = "Done. Output was: " + json.dumps(tool_result.get("content")) if tool_result else "Fake title"
            out += [
                sse("content_block_start", {"type": "content_block_start", "index": 0, "content_block": {"type": "text", "text": ""}}),
                sse("content_block_delta", {"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": text}}),
                sse("content_block_stop", {"type": "content_block_stop", "index": 0}),
                sse("message_delta", {"type": "message_delta", "delta": {"stop_reason": "end_turn"}, "usage": {"output_tokens": 4}}),
            ]
        out.append(sse("message_stop", {"type": "message_stop"}))
        for chunk in out:
            self.wfile.write(chunk)
        self.wfile.flush()

port = int(sys.argv[1]) if len(sys.argv) > 1 else 8765
print(f"fake anthropic on http://127.0.0.1:{port}", flush=True)
ThreadingHTTPServer(("127.0.0.1", port), H).serve_forever()
