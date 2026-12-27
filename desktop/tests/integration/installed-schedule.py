"""Loopback receiver for the installed-inbox.py synthetic schedule.
Run from the project root with uv run --no-project python. Select fixture
as the local model. Its alternative is only for testing a receiver change.
Only timestamps are logged. Do not run with other fixtures on port 19733.
"""

import json
import runpy
import time
from http.server import HTTPServer

ns = runpy.run_path("desktop/tests/integration/installed-minutes.py")


class Test(ns["Handler"]):
    def do_GET(self):
        if self.path.rstrip("/") != "/v1/models":
            return self.send(404, {})
        self.send(
            200,
            {
                "object": "list",
                "data": [
                    {"id": v, "object": "model", "owned_by": "local"}
                    for v in ("fixture", "fixture-other")
                ],
            },
        )

    def do_POST(self):
        size = int(self.headers.get("Content-Length", "0"))
        if self.path.rstrip("/") != "/v1/chat/completions" or not 1 <= size <= 65536:
            return self.send(400, {})
        req = json.loads(self.rfile.read(size))
        if req.get("model") != "fixture" or not any(
            t in str(req) for t in ("复核行程", "青松周报", "P14")
        ):
            print("unexpected", flush=True)
            return self.send(400, {})
        print("CALL", time.strftime("%H:%M:%S"), flush=True)
        content = "已确认车次 G800 · P14"
        base = {"id": "chatcmpl-sch14", "model": "fixture"}
        if req.get("stream"):
            base["object"] = "chat.completion.chunk"
            events = [
                {"index": 0, "delta": {"role": "assistant", "content": content}},
                {"index": 0, "delta": {}, "finish_reason": "stop"},
            ]
            body = "".join(
                "data: "
                + json.dumps({**base, "choices": [e]}, ensure_ascii=False)
                + "\n\n"
                for e in events
            )
            self.send(200, body + "data: [DONE]\n\n", True)
        else:
            self.send(
                200,
                {
                    **base,
                    "object": "chat.completion",
                    "choices": [
                        {
                            "index": 0,
                            "message": {"role": "assistant", "content": content},
                            "finish_reason": "stop",
                        }
                    ],
                },
            )


with HTTPServer(("127.0.0.1", 19733), Test) as server:
    print("READY", flush=True)
    server.serve_forever()
