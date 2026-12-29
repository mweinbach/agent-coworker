import os
import sys
import socket
import subprocess
import threading
import tempfile
import json

from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path


class Loopback(BaseHTTPRequestHandler):
    # The two sidecars may ask for a catalog before opening the stream.
    def log_message(self, *args):
        pass

    def do_GET(self):
        if self.path == "/v1/models":
            data = json.dumps({"object": "list", "data": [
                {"object": "model", "id": "gpt-5.4", "created": 0, "owned_by": "offline"}
            ]}).encode()
            self.send_response(200)
            self.send_header("Content-Type","application/json")
            self.send_header("Content-Length",str(len(data)))
            self.end_headers()
            self.wfile.write(data)
            return
        self.send_error(404)

    def do_POST(self):
        self.connection.settimeout(5)
        try:
            size = int(self.headers.get("content-length", "0"))
            if not 1 <= size <= 8 * 1024 * 1024 or self.path != "/v1/responses":
                self.send_error(400)
                return
            msg = json.loads(self.rfile.read(size))
            prompt = " ".join(json.dumps(msg.get("input")).replace("\\n", " ").split())
            if not msg.get("stream") or "Say hello to the offline desktop" not in prompt:
                self.send_error(422)
                return
            self.server.turns += 1
            self.send_response(200)
            self.send_header("Content-Type", "text/event-stream")
            self.send_header("Cache-Control", "no-store")
            self.send_header("Connection", "close")
            self.end_headers()
            def emit(kind, **fields):
                data = json.dumps(dict(type=kind, **fields), separators=(",", ":"))
                self.wfile.write(f"event: {kind}\ndata: {data}\n\n".encode())
                self.wfile.flush()
            item = dict(id="msg_fixture", type="message", role="assistant", content=[], status="in_progress")
            result = dict(id="resp_fixture", model=msg["model"], object="response", status="in_progress", output=[])
            ref = dict(output_index=0, item_id=item["id"], content_index=0)
            emit("response.created", response=result)
            emit("response.output_item.added", output_index=0, item=item)
            part = dict(type="output_text", text="", annotations=[])
            emit("response.content_part.added", part=part, **ref)
            for s in ["Hello", " from", " the local fixture."]:
                part["text"] += s
                emit("response.output_text.delta", delta=s, **ref)
            emit("response.output_text.done", text=part["text"], **ref)
            emit("response.content_part.done", part=part, **ref)
            item.update(status="completed", content=[part])
            emit("response.output_item.done", output_index=0, item=item)
            emit("response.completed", response=dict(result, status="completed", output=[item],
                                                       usage=dict(input_tokens=23, output_tokens=9, total_tokens=32)))
        except (BrokenPipeError, ConnectionResetError, ValueError, socket.timeout):
            self.close_connection = True

def verify(application, sidecar):
    app = Path(application).resolve(strict=True)
    binary = Path(sidecar).resolve(strict=True)
    with tempfile.TemporaryDirectory(prefix="cowork-uicheck-") as scratch:
        root = Path(scratch).resolve()
        for folder in ["profile", "session", "project", "temps"]:
            (root/folder).mkdir(mode=0o700)
        with ThreadingHTTPServer(("127.0.0.1", 0), Loopback) as httpd:
            httpd.turns = 0
            thread = threading.Thread(target=httpd.serve_forever, daemon=True)
            thread.start()
            try:
                env = dict(PATH=os.environ.get("PATH", "/usr/bin:/bin"), HOME=str(root/"profile"),
                           TMPDIR=str(root/"temps"), USER="dev", LANG="en_US.UTF-8",
                           COWORK_DESKTOP_TEST_FOLDER=str(root/"project"), COWORK_DESKTOP_TEST_HOME=str(root/"session"),
                           COWORK_DISABLE_RUNTIME="1", COWORK_RUNTIME_ALLOW_NETWORK="0", COWORK_DISABLE_NETWORK_TELEMETRY="1",
                           COWORK_TEST_NO_NETWORK_TELEMETRY="1", COWORK_SERVER_BINARY=str(binary),
                           OPENAI_BASE_URL=f"http://127.0.0.1:{httpd.server_port}/v1")
                result = subprocess.run([str(app), "--verify-loopback"],cwd=root/"project",env=env,stdin=subprocess.DEVNULL,
                                        stdout=subprocess.PIPE,stderr=subprocess.STDOUT,timeout=50)
                if result.returncode != 0 or httpd.turns != 1:
                    print("Unsuccessful offscreen turn",result.returncode,httpd.turns)
                    print(result.stdout.decode("utf-8",errors="replace").strip().splitlines()[-1][:205] if result.stdout else "")
                    raise SystemExit(1)
                print("PASS desktop profile, workspace, editor, streamed turn and resume with", binary.name)
            finally:
                httpd.shutdown()
                thread.join(timeout=3)
if __name__ == "__main__":
    if len(sys.argv) not in (3, 4):
        sys.exit("Usage  loopback.py /path/to/desktop /path/to/server [/path/to/rust-server]")
    verify(sys.argv[1], sys.argv[2])
    if len(sys.argv) == 4:
        if os.name != "posix":
            sys.exit("The reference wrapper currently requires a Unix host")
        import shlex
        rust = Path(sys.argv[3]).resolve(strict=True)
        with tempfile.TemporaryDirectory(prefix="cowork-reference-") as path:
            # The process launcher deliberately strips sign-in data. Rust's client
            # requires a value even for the synthetic loopback provider.
            wrapper = Path(path).resolve() / "rust-sidecar"
            wrapper.write_text(
                '#!/bin/sh\n'
                'case "$OPENAI_BASE_URL" in http://127.0.0.1:*/v1) ;; *) exit 9;; esac\n'
                'export OPENAI_API_KEY=offline-fixture AGENT_PROVIDER=openai AGENT_MODEL=gpt-5.4\n'
                'export COWORK_DISABLE_NETWORK_TELEMETRY=1 COWORK_DESKTOP_PARENT_MANAGED=1\n'
                'export COWORK_RUNTIME_ALLOW_NETWORK=0 COWORK_DISABLE_RUNTIME=1\n'
                'exec ' + shlex.quote(str(rust)) + ' "$@"\n'
            )
            wrapper.chmod(0o700)
            verify(sys.argv[1], wrapper)
