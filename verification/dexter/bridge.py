"""Optional loopback-only, suggestion-only OpenAI adapter for Dexter MXFP8."""
import argparse
import base64
import getpass
import hmac
import io
import json
import logging
import os
from pathlib import Path
import re
import socketserver
import sys
import time
import warnings
from http.server import BaseHTTPRequestHandler, HTTPServer

import mxfp8
import predict

HOST = "127.0.0.1"
MAX_REQUEST = 6 * 1024 * 1024
NONE = {"action": "none"}


def decode(body):
    from PIL import Image

    def unique(pairs):
        if len(dict(pairs)) != len(pairs):
            raise ValueError
        return dict(pairs)

    data = json.loads(body.decode("utf8"), object_pairs_hook=unique)
    if (not isinstance(data, dict) or data.get("model") != mxfp8.MODEL_ID or
            type(data.get("stream", False)) is not bool or "tools" in data):
        raise ValueError
    turns = data["messages"]
    if not isinstance(turns, list) or len(turns) not in (1, 2):
        raise ValueError
    if len(turns) == 2 and (turns[0]["role"] != "system" or not isinstance(turns[0]["content"], str)):
        raise ValueError
    # The optional system message describes output formatting. The policy
    # only takes the user's single instruction, never a conversation history.
    parts = turns[-1]["content"]
    if turns[-1]["role"] != "user" or not isinstance(parts, list) or len(parts) != 2:
        raise ValueError
    by_type = {part["type"]: part for part in parts}
    task = by_type["text"]["text"].strip()
    if not task or not task.isprintable() or len(task.encode()) > 512:
        raise ValueError
    uri = by_type["image_url"]["image_url"]["url"]
    prefix = "data:image/png;base64,"
    if not uri.startswith(prefix):
        raise ValueError
    png = base64.b64decode(uri[len(prefix):], validate=True)
    if len(png) > 4 * 1024 * 1024 or not png.endswith(b"\x00\x00\x00\x00IEND\xaeB\x60\x82"):
        raise ValueError
    with Image.open(io.BytesIO(png), formats=["PNG"]) as image:
        w, h = image.size
        if (not (64 <= w <= 4096 and 64 <= h <= 4096) or w * h > 8_388_608 or
                image.is_animated or image.mode not in ("RGB", "RGBA") or "transparency" in image.info):
            raise ValueError
        if image.mode == "RGBA" and image.getchannel("A").getextrema() != (255, 255):
            raise ValueError
        return task, image.convert("RGB"), data.get("stream", False)


def fit(image):
    """Keep the aspect ratio. Return the active rectangle in model pixels."""
    from PIL import Image
    w, h = image.size
    # Choose the grid with least padding. Leave native-sized inputs unchanged.
    def utilization(size):
        x, y = size[0] / w, size[1] / h
        return min(x, y) / max(x, y)

    width, height = max(predict.SIZES, key=utilization)
    scale = min(width / w, height / h)
    rw, rh = round(w * scale), round(h * scale)
    left, top = (width - rw) // 2, (height - rh) // 2
    if image.size == (width, height):
        return image, (0, 0, width, height)
    canvas = Image.new("RGB", (width, height), "white")
    canvas.paste(image.resize((rw, rh), Image.Resampling.LANCZOS), (left, top))
    return canvas, (left, top, rw, rh)


def suggestion(reply, rect):
    """Accept one stationary left press+release or one scroll direction."""
    if reply["status"] != "none" or len(reply["actions"]) != 4:
        return NONE
    x0, y0, w, h = rect
    click = wheel = None
    released = False
    for x, y, left, right, delta in reply["actions"]:
        if right or left not in (0, 1) or abs(delta) > 120:
            return NONE
        if delta:
            direction = "scroll_up" if delta > 0 else "scroll_down"
            if left or click or (wheel and wheel[2] != direction):
                return NONE
            wheel = wheel or (x, y, direction)
        elif left:
            if wheel or released or (click and click != (x, y)):
                return NONE
            click = x, y
        elif click and not released:
            if click != (x, y):
                return NONE
            released = True
    if click and released:
        x, y = click
        action = "click"
    elif wheel:
        x, y, action = wheel
    else:
        return NONE
    if not (x0 <= x < x0 + w and y0 <= y < y0 + h):
        return NONE
    return {"action": action, "x": round((x - x0) * 1000 / (w - 1)),
            "y": round((y - y0) * 1000 / (h - 1))}


def infer(runner, task, image):
    if all(lo == hi for lo, hi in image.getextrema()):
        return NONE
    frame, rect = fit(image)
    try:
        result = predict.preview_intent(runner, frame, task, (frame.width // 2, frame.height // 2))
    except ValueError as exc:
        if str(exc) in ("no visible content", "no interaction proposed"):
            return NONE
        raise
    return suggestion(result, rect)


def encoded(obj):
    return json.dumps(obj, allow_nan=False, separators=(",", ":")).encode()


class LocalServer(HTTPServer):
    # A single request at a time keeps one MLX model on one thread.
    def __init__(self, port, key):
        if not re.fullmatch(r"[a-zA-Z0-9._~+=/-]{24,128}", key):
            raise ValueError("expected a private 24–128 character bearer key")
        self.authorization = "Bearer " + key
        self.runner = None
        super().__init__((HOST, port), Handler)

    def server_bind(self):
        socketserver.TCPServer.server_bind(self)  # no DNS lookup
        self.server_name, self.server_port = self.server_address

    def handle_error(self, request, client_address):
        pass  # no request traces


class Handler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"
    timeout = 8

    def log_message(self, *args):
        pass

    def start(self, code, media, length=None):
        self.close_connection = True
        self.send_response_only(code)
        self.send_header("Content-Type", media)
        self.send_header("Cache-Control", "no-store")
        self.send_header("Connection", "close")
        if length is not None:
            self.send_header("Content-Length", str(length))
        self.end_headers()

    def reply(self, obj, status=200):
        body = encoded(obj)
        self.start(status, "application/json", len(body))
        self.wfile.write(body)

    def send_error(self, code, *args):
        self.reply({"error": {"message": "Request refused."}}, code)

    def handle_expect_100(self):
        self.send_error(417)
        return False

    def accept_route(self, path):
        headers = self.headers
        host = f"{HOST}:{self.server.server_port}"
        if (headers.get_all("Host") != [host] or "Origin" in headers or
                "Referer" in headers or "Transfer-Encoding" in headers or
                "Content-Encoding" in headers or "Sec-Fetch-Site" in headers):
            self.send_error(403)
            return False
        auth = headers.get_all("Authorization", [])
        if len(auth) != 1 or not auth[0].isascii() or not hmac.compare_digest(
                auth[0], self.server.authorization):
            self.send_error(401)
            return False
        if self.path != path:
            self.send_error(404)
            return False
        return True

    def do_GET(self):
        if self.accept_route("/v1/models"):
            self.reply({"object": "list", "data": [
                {"id": mxfp8.MODEL_ID, "object": "model", "owned_by": "local"}]})

    def do_POST(self):
        if not self.accept_route("/v1/chat/completions"):
            return
        lengths = self.headers.get_all("Content-Length", [])
        if (len(lengths) != 1 or not re.fullmatch(r"[0-9]{1,7}", lengths[0]) or
                not 0 < int(lengths[0]) <= MAX_REQUEST or
                self.headers.get_content_type() != "application/json"):
            self.send_error(400)
            return
        try:
            raw = self.rfile.read(int(lengths[0]))
            if len(raw) != int(lengths[0]):
                raise ValueError
            task, image, stream = decode(raw)
        except Exception:
            self.send_error(400)
            return
        try:
            text = encoded(infer(self.server.runner, task, image)).decode()
        except Exception:
            self.send_error(500)
            return
        base = {"id": "chatcmpl-" + os.urandom(12).hex(), "model": mxfp8.MODEL_ID,
                "created": int(time.time())}
        if not stream:
            self.reply({**base, "object": "chat.completion", "choices": [{
                "index": 0, "message": {"role": "assistant", "content": text},
                "finish_reason": "stop"}]})
            return
        self.start(200, "text/event-stream; charset=utf-8")
        for delta in ({"role": "assistant"}, {"content": text[:10]}, {"content": text[10:]}, {}):
            chunk = {**base, "object": "chat.completion.chunk", "choices": [{
                "index": 0, "delta": delta, "finish_reason": None if delta else "stop"}]}
            self.wfile.write(b"data: " + encoded(chunk) + b"\n\n")
        self.wfile.write(b"data: [DONE]\n\n")


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--model-dir", type=Path,
                        default=Path.home() / ".omlx" / "models" / "OsaurusAI" / mxfp8.MODEL_ID)
    parser.add_argument("--port", type=int, default=18083)
    args = parser.parse_args()
    key = os.environ.pop("CMSPARK_DEXTER_BRIDGE_KEY", "")
    try:
        if not key and sys.stdin.isatty():
            with warnings.catch_warnings():
                warnings.simplefilter("error", getpass.GetPassWarning)
                key = getpass.getpass("Dedicated Dexter bridge key: ")
        with LocalServer(args.port, key) as server:
            predict.offline()
            logging.disable(logging.CRITICAL)
            server.runner = mxfp8.load(args.model_dir)
            print(f"Dexter preview ready at http://{HOST}:{server.server_port}/v1", flush=True)
            server.serve_forever()
    except KeyboardInterrupt:
        pass
    except (OSError, ValueError, RuntimeError, ImportError, EOFError, getpass.GetPassWarning):
        sys.exit("Unable to start. Check the dedicated key, port, model and pinned runtime.")


if __name__ == "__main__":
    main()
