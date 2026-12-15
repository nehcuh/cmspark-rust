"""The test server uses synthetic images and a fake predictor. No weights needed."""
import base64
import contextlib
import http.client
import io
import json
import secrets
from pathlib import Path
import tempfile
import threading
import unittest
from unittest.mock import patch

from PIL import Image
import bridge


def message(image, instruction="Click Save", stream=True):
    png = io.BytesIO()
    image.save(png, format="PNG")
    url = "data:image/png;base64," + base64.b64encode(png.getvalue()).decode()
    return {"model": bridge.mxfp8.MODEL_ID, "stream": stream, "max_tokens": 256,
            "messages": [{"role": "system", "content": "Respond with a JSON action."},
                         {"role": "user", "content": [
                             {"type": "text", "text": instruction},
                             {"type": "image_url", "image_url": {"url": url}}]}]}


def chat_content(data):
    blocks = data.decode().strip().split("\n\n")
    if blocks.pop() != "data: [DONE]":
        raise AssertionError("no stream terminator")
    parts = [json.loads(block.removeprefix("data: "))["choices"][0] for block in blocks]
    if parts[-1]["finish_reason"] != "stop":
        raise AssertionError("no stop marker")
    return json.loads("".join(p["delta"].get("content", "") for p in parts))


class BridgeTest(unittest.TestCase):
    def setUp(self):
        self.key = secrets.token_urlsafe(32)
        self.server = bridge.LocalServer(0, self.key)
        self.addCleanup(self.server.server_close)
        thread = threading.Thread(target=self.server.serve_forever, args=(0.01,), daemon=True)
        thread.start()
        self.addCleanup(thread.join)
        self.addCleanup(self.server.shutdown)

    def call(self, path="/v1/models", obj=None, **extra):
        conn = http.client.HTTPConnection(bridge.HOST, self.server.server_port, timeout=3)
        try:
            headers = {"Authorization": "Bearer " + self.key, "Content-Type": "application/json", **extra}
            body = None if obj is None else bridge.encoded(obj)
            conn.request("GET" if body is None else "POST", path, body, headers)
            response = conn.getresponse()
            self.assertIsNone(response.getheader("Access-Control-Allow-Origin"))
            return response.status, response.read()
        finally:
            conn.close()

    def test_local_only_and_no_cross_origin_or_access_log(self):
        for key in ("", "short", "a" * 20 + "\n" + "b" * 20):
            with self.assertRaises(ValueError):
                bridge.LocalServer(0, key)
        self.assertEqual(self.server.server_address[0], "127.0.0.1")
        with contextlib.redirect_stderr(io.StringIO()) as logs:
            self.assertEqual(self.call(Authorization="Bearer wrong")[0], 401)
            self.assertEqual(self.call(Origin="https://example.org")[0], 403)
            self.assertEqual(self.call(Host="example.org")[0], 403)
            self.assertEqual(self.call("/unexpected")[0], 404)
            code, data = self.call()
            self.assertEqual(code, 200)
            self.assertEqual(json.loads(data)["data"][0]["id"], bridge.mxfp8.MODEL_ID)
            self.assertNotIn(self.key.encode(), data)
        self.assertEqual(logs.getvalue(), "")

    def test_reject_urls_multiple_images_wrong_model_and_transparency(self):
        obj = message(Image.new("RGB", (128, 72)))
        turns = obj["messages"]
        with patch.object(bridge, "infer") as fake:
            for bad in (obj | {"model": "other"}, obj | {"messages": turns + turns},
                        obj | {"tools": []}, message(Image.new("RGBA", (1024, 768))),
                        message(Image.new("RGB", (128, 72)), "x" * 513)):
                self.assertEqual(self.call("/v1/chat/completions", bad)[0], 400)
            turns[1]["content"][1]["image_url"]["url"] = "https://example.org/private.png"
            self.assertEqual(self.call("/v1/chat/completions", obj)[0], 400)
            fake.assert_not_called()

    def test_reject_unverified_model_before_loading(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory).resolve()
            for name in bridge.mxfp8.FILES:
                target = root / name
                target.parent.mkdir(exist_ok=True)
                target.write_text("untrusted")
            with self.assertRaisesRegex(ValueError, "unrecognized model revision"):
                bridge.mxfp8.load(root)
            (root / "processor" / "extra.py").touch()
            with self.assertRaisesRegex(ValueError, "unexpected model files"):
                bridge.mxfp8.load(root)

    def test_both_response_formats_and_abstention(self):
        answer = {"action": "click", "x": 25, "y": 150}
        with patch.object(bridge, "infer", return_value=answer) as predict:
            req = message(Image.new("RGB", (1600, 900)))
            code, data = self.call("/v1/chat/completions", req)
            self.assertEqual(code, 200)
            self.assertEqual(chat_content(data), answer)
            self.assertEqual(predict.call_args.args[1], "Click Save")
            req["stream"] = False
            _, raw = self.call("/v1/chat/completions", req)
            self.assertEqual(json.loads(json.loads(raw)["choices"][0]["message"]["content"]), answer)
        self.assertEqual(bridge.infer(None, "Click Save", Image.new("RGB", (200, 400))), bridge.NONE)

    def test_mapping_padding_drag_and_mixed_intent(self):
        frame, rect = bridge.fit(Image.new("RGB", (900, 1600)))
        x, y, width, height = rect
        self.assertGreater(x, 0)
        self.assertIn(frame.size, bridge.predict.SIZES)
        down = [x, y, 1, 0, 0]
        up = [x, y, 0, 0, 0]
        def result(rows, status="none"):
            return bridge.suggestion({"status": status, "actions": rows}, rect)
        self.assertEqual(result([down, up, up, up]), {"action": "click", "x": 0, "y": 0})
        scroll = [x + width - 1, y + height - 1, 0, 0, -1]
        self.assertEqual(result([scroll] * 4), {"action": "scroll_down", "x": 1000, "y": 1000})
        for rows in ([down]*4, [down, up, scroll, up], [scroll, [x,y,0,0,1], up, up],
                     [[0,y,0,0,1]]*4, [[x,y,0,1,0]]*4, [down, [x+1,y,0,0,0], up, up]):
            self.assertEqual(result(rows), bridge.NONE)
        self.assertEqual(result([down, up, up, up], "impossible"), bridge.NONE)


if __name__ == "__main__":
    unittest.main(verbosity=2)
