"""One offline Dexter prediction. No desktop, input device, browser or MCP access."""
import argparse
import base64
import hashlib
import io
import json
import math
import os
from pathlib import Path
import stat
import sys

SOURCE = "959f53a545d23359ad28ee374ba9b7fcd1718692"
REVISION = "145b45ae6225c1623f0da38c93705b7cb0a6a4c6"
# Recomputed from the pinned HF revision after checking Git blob ids and LFS digests.
SHA256 = {
    "pretrained_model/config.json": "95caed4e8ce6f4f0ffd008975ebe009c558ef317a85d4a817bb670e5d35fa63e",
    "pretrained_model/model.safetensors": "55ba0e092d13f1369c4c2966d5d9c35be05011b38d0451a3bd19b5839fa13639",
    "pretrained_model/policy_preprocessor_step_5_normalizer_processor.safetensors": "3f72decee9d0bb0ae2d22153de5542b74efdc28b8c1eadd04c51876bf231101c",
    "processor/chat_template.jinja": "273d8e0e683b885071fb17e08d71e5f2a5ddfb5309756181681de4f5a1822d80",
    "processor/config.json": "84670ee6ab7185bc4b4fe7a65a9d4fc86ea7196ec994b26fc6102b19887cca93",
    "processor/merges.txt": "a9d356d7bdf1ef4949e3e748e95b8e10ad9d4e2e838eddc38a0a7b6b94d1db8d",
    "processor/preprocessor_config.json": "27225450ac9c6529872ee1924fcb0962ff5634834f817040f444118116f4e516",
    "processor/tokenizer.json": "5f9e4d4901a92b997e463c1f46055088b6cca5ca61a6522d1b9f64c4bb81cb42",
    "processor/tokenizer_config.json": "49e2b6e395f959f077f1e992b338919c0d4a9732fc6e613995e06557f843500c",
    "processor/video_preprocessor_config.json": "7768af27c1fafa9cc9011c1dc20067e03f8915e03b63504550e11d5066986d13",
    "processor/vocab.json": "ce99b4cb2983d118806ce0a8b777a35b093e2000a503ebde25853284c9dfa003",
}
SIZES = ((1024, 768), (1280, 800), (1366, 768), (1512, 982))
LINE_LIMIT = 10 * 1024 * 1024


def offline():
    os.environ.update(HF_HUB_OFFLINE="1", TRANSFORMERS_OFFLINE="1",
                      HF_HUB_DISABLE_TELEMETRY="1", TOKENIZERS_PARALLELISM="false",
                      WANDB_MODE="disabled")

    def reject_network(event, args):
        if event in {"socket.connect", "socket.bind", "socket.sendto", "socket.getaddrinfo"}:
            raise PermissionError("offline")

    sys.addaudithook(reject_network)


def verify(root):
    if (not root.is_dir() or root.is_symlink() or
            {p.name for p in root.iterdir()} != {"processor", "pretrained_model"}):
        raise ValueError("invalid model root")
    for name in ("processor", "pretrained_model"):
        directory = root / name
        if directory.is_symlink() or {name + "/" + p.name for p in directory.iterdir()} != {
                path for path in SHA256 if path.startswith(name + "/")}:
            raise ValueError("unexpected model file")
    for name, digest in SHA256.items():
        path = root / name
        if not stat.S_ISREG(path.lstat().st_mode):
            raise ValueError("invalid model file")
        with path.open("rb") as f:
            if hashlib.file_digest(f, "sha256").hexdigest() != digest:
                raise ValueError("invalid model checksum")


def load(root):
    from dexter_server.server import load_runner
    import mlx.core as mx
    if not mx.metal.is_available():
        raise RuntimeError("requires Metal")
    return load_runner(root, "mlx")


def parse(raw):
    def unique(pairs):
        if len(dict(pairs)) != len(pairs):
            raise ValueError("duplicate field")
        return dict(pairs)

    if len(raw) > LINE_LIMIT or not raw.endswith(b"\n") or raw.count(b"\n") != 1:
        raise ValueError("invalid request length")
    data = json.loads(raw.decode("utf-8"), object_pairs_hook=unique)
    integers = ("width", "height", "cursor_x", "cursor_y")
    if not isinstance(data, dict) or data.keys() != {*integers, "image_png_base64", "instruction"}:
        raise ValueError("invalid fields")
    if any(type(data[name]) is not int for name in integers):
        raise ValueError("invalid dimensions")
    w, h, x, y = (data[name] for name in integers)
    prompt = data["instruction"]
    if not isinstance(prompt, str) or not prompt.strip() or not prompt.isprintable() or len(prompt.encode()) > 512:
        raise ValueError("invalid task")
    if (w, h) not in SIZES or not (0 <= x < w and 0 <= y < h):
        raise ValueError("invalid bounds")
    from PIL import Image
    png = base64.b64decode(data["image_png_base64"], validate=True)
    with Image.open(io.BytesIO(png), formats=["PNG"]) as im:
        if im.size != (w, h) or im.is_animated or im.mode not in ("RGB", "RGBA"):
            raise ValueError("invalid image format")
        if im.mode == "RGBA" and im.getchannel("A").getextrema() != (255, 255):
            raise ValueError("non-opaque image")
        return im.convert("RGB"), prompt.strip(), (x, y)


def frame_of(image):
    from dexter_server.session import JpegFrame
    from vla_client.config import JPEG_QUALITY
    buf = io.BytesIO()
    image.save(buf, "JPEG", quality=JPEG_QUALITY)
    return JpegFrame.read(buf.getvalue())


def start(runner, image, prompt):
    from dexter_server.session import ConnectionState, format_task_prompt, PROMPT_DEVICE
    session = ConnectionState(runner.checkpoint, format_task_prompt(prompt, PROMPT_DEVICE, *image.size))
    session.begin("preview")
    return session


def projection(result, size):
    from dexter_server.session import decide_step_status, PLAY_NUMBERS
    from vla_client.screen import MousePolicy, MouseIntent, Rect

    if result.actions.shape != (4, 5) or len(result.task_status) != 3:
        raise ValueError("unexpected model output")
    status = decide_step_status(result.task_status).value
    if not all(math.isfinite(n) and 0 <= n <= 1 for n in result.task_status):
        raise ValueError("invalid probabilities")
    rect = Rect(0, 0, *size)
    policy = MousePolicy(PLAY_NUMBERS)
    actions = []
    for row in result.actions.tolist():
        if not all(math.isfinite(n) for n in row):
            raise ValueError("nonfinite action")
        decision = policy.decide(MouseIntent(*row), rect)
        cmd = decision.command
        if abs(cmd.scroll_ticks) > 120:
            raise ValueError("invalid scroll")
        actions.append([cmd.position.x, cmd.position.y, int(cmd.left_down),
                        int(cmd.right_down), cmd.scroll_ticks])
    return {"status": status, "actions": actions}


def predict(runner, image, prompt, cursor):
    from dexter_server.session import Observation
    session = start(runner, image, prompt)
    state = [cursor[0] / image.width, cursor[1] / image.height, 0.0, 0.0, 0.0]
    session.observe(Observation("preview", frame_of(image), state, 0, 0.0, True))
    return projection(runner.run(session.take_call().fire), image.size)


def preview_intent(runner, image, prompt, cursor):
    """Follow only inert pointer motion on a still image. Never simulate a press."""
    from dexter_server.session import Observation
    from vla_client.screen import ScreenPoint, Rect, screen_to_norm

    if all(lo == hi for lo, hi in image.getextrema()):
        raise ValueError("no visible content")
    cfg = runner.checkpoint
    session = start(runner, image, prompt)
    frame = frame_of(image)
    point = ScreenPoint(*cursor)
    rect = Rect(0, 0, *image.size)
    tick = 0

    def observe(request):
        nonlocal tick
        x, y = screen_to_norm(point, rect)
        session.observe(Observation("preview", frame, [x, y, 0., 0., 0.],
                                    tick, tick / cfg.control_hz, request))
        tick += 1

    for _ in range(5):
        observe(True)
        step = projection(runner.run(session.take_call().fire), image.size)
        if step["status"] != "none" or any(any(r[2:]) for r in step["actions"]):
            return step
        # For static preview the previous movement is recorded at the
        # checkpoint's control frequency. No mouse button is ever held.
        for x, y, *_ in step["actions"]:
            point = ScreenPoint(x, y)
            observe(False)
    raise ValueError("no interaction proposed")


def main():
    # Includes third-party initialization and native logging. Only the fixed
    # response below can be written to the caller's pipe.
    reply = os.dup(1)
    with open(os.devnull, "wb") as sink:
        os.dup2(sink.fileno(), 1)
        os.dup2(sink.fileno(), 2)
    offline()
    parser = argparse.ArgumentParser()
    parser.add_argument("--model-dir", type=Path, required=True)
    parser.add_argument("--until-intent", action="store_true")
    args = parser.parse_args()
    image, task, cursor = parse(sys.stdin.buffer.read(LINE_LIMIT + 1))
    verify(args.model_dir)
    mode = preview_intent if args.until_intent else predict
    result = mode(load(args.model_dir), image, task, cursor)
    os.write(reply, (json.dumps(result, allow_nan=False, separators=(",", ":")) + "\n").encode())
    os.close(reply)


if __name__ == "__main__":
    main()
