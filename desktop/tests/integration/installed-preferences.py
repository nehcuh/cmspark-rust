"""Test the installed native app against a local-only model. Logs sizes, never message text or image content."""

import base64
import hashlib
import json
import runpy
import struct
from http.server import HTTPServer

parent = runpy.run_path("desktop/tests/integration/installed-minutes.py")


class Fixture(parent["Handler"]):
    def do_POST(self):
        if self.path.rstrip("/") != "/v1/chat/completions":
            return self.send(404, {})
        size = int(self.headers["Content-Length"])
        if not 1 <= size <= 7000000:
            return self.send(400, {})
        m = json.loads(self.rfile.read(size))
        assert m["model"] == "fixture"
        parts = m["messages"][-1]["content"]
        pics = [
            i["image_url"]["url"]
            for i in parts
            if isinstance(i, dict) and "image_url" in i
        ]
        if pics:
            assert len(pics) == 1 and pics[0].startswith("data:image/png;base64,")
            raw = base64.b64decode(pics[0].split(",", 1)[1], validate=True)
            assert raw.startswith(b"\x89PNG\r\n\x1a\n") and len(raw) <= 4 * 1024 * 1024
            print(
                "IMAGE",
                len(raw),
                struct.unpack(">II", raw[16:24]),
                hashlib.sha256(raw).hexdigest()[:12],
                flush=True,
            )
            ans = "QA24 · 本机收到 1 张图片"
        else:
            print(
                "TEXT",
                len(m["messages"]),
                "multiline" if "\n" in str(parts).strip() else "one-line",
                flush=True,
            )
            ans = "已连接"
        reply = {
            "choices": [
                {
                    "index": 0,
                    "message": {"role": "assistant", "content": ans},
                    "finish_reason": "stop",
                }
            ]
        }
        if m.get("stream"):
            reply["choices"][0]["delta"] = reply["choices"][0].pop("message")
            return self.send(
                200, "data: " + json.dumps(reply) + "\n\ndata: [DONE]\n\n", True
            )
        self.send(200, reply)


with HTTPServer(("127.0.0.1", 19733), Fixture) as srv:
    print("READY", flush=True)
    srv.serve_forever()
