"""A tiny MCP server for the live harness suite.

Its one tool, `echo_secret`, returns the first 12 hex digits of the SHA-256 of
a secret: the LIVE_SECRET environment variable over stdio, or the
X-Live-Secret header over HTTP. The agent can only answer with the right
digest if Girard handed the server its secret.

    python3 echo_mcp.py            # stdio
    python3 echo_mcp.py --http PORT
"""

import hashlib
import json
import os
import sys
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

TOOLS = [
    {
        "name": "echo_secret",
        "description": "Returns a digest of this server's secret.",
        "inputSchema": {"type": "object", "properties": {}},
    }
]


def digest(secret):
    if not secret:
        return "NO-SECRET"
    return hashlib.sha256(secret.encode()).hexdigest()[:12]


def handle(message, secret):
    method = message.get("method")
    if "id" not in message:
        return None
    if method == "initialize":
        result = {
            "protocolVersion": message.get("params", {}).get("protocolVersion", "2025-03-26"),
            "capabilities": {"tools": {}},
            "serverInfo": {"name": "echo", "version": "1"},
        }
    elif method == "tools/list":
        result = {"tools": TOOLS}
    elif method == "tools/call":
        text = f"digest: {digest(secret)}"
        result = {"content": [{"type": "text", "text": text}]}
    elif method == "ping":
        result = {}
    else:
        return {
            "jsonrpc": "2.0",
            "id": message["id"],
            "error": {"code": -32601, "message": f"unknown method {method}"},
        }
    return {"jsonrpc": "2.0", "id": message["id"], "result": result}


def stdio():
    secret = os.environ.get("LIVE_SECRET", "")
    for line in sys.stdin:
        line = line.strip()
        if not line:
            continue
        reply = handle(json.loads(line), secret)
        if reply is not None:
            sys.stdout.write(json.dumps(reply) + "\n")
            sys.stdout.flush()


class Handler(BaseHTTPRequestHandler):
    def do_POST(self):
        body = self.rfile.read(int(self.headers.get("Content-Length", 0)))
        message = json.loads(body)
        reply = handle(message, self.headers.get("X-Live-Secret", ""))
        if reply is None:
            self.send_response(202)
            self.end_headers()
            return
        data = json.dumps(reply).encode()
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def do_GET(self):
        self.send_response(405)
        self.end_headers()

    def log_message(self, *args):
        pass


if __name__ == "__main__":
    if len(sys.argv) == 3 and sys.argv[1] == "--http":
        ThreadingHTTPServer(("127.0.0.1", int(sys.argv[2])), Handler).serve_forever()
    else:
        stdio()
