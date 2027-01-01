"""Linux installed Mini OCR smoke test, using only synthetic pixels in a private X server.

uv run --no-project --with pillow python desktop/tests/integration/installed-mini-linux.py <linux-zip> <new-output-directory>

Requires Xvfb, xauth, xcompmgr, xwud (x11-apps), xdotool, xclip, dbus-daemon, Mesa
software rendering and CJK fonts. Use a trusted locally packaged ZIP. Run in
a Linux filesystem, not a Windows-mounted folder. Inspect the output screens
for wording and placement. No existing display, clipboard or model is used.
"""

import base64
import hashlib
import io
import json
import os
import random
import secrets
import struct
import subprocess
import sys
import tempfile
import threading
import time
from contextlib import ExitStack
from http.server import BaseHTTPRequestHandler, HTTPServer
from pathlib import Path
from zipfile import ZipFile

from PIL import Image, ImageDraw, ImageGrab


def make_screen(path):
    # xwud shows 24-bit TrueColor pixels. The blue border is inside the
    # selection, the red border is outside it. Noise ensures a >4 MiB PNG.
    w, h = 2100, 1600
    image = Image.frombytes("RGB", (w, h), random.Random(24).randbytes(w * h * 3))
    draw = ImageDraw.Draw(image)
    draw.rectangle((0, 0, 1899, 1399), outline="red", width=30)
    draw.rectangle((30, 30, 1829, 1329), outline="blue", width=34)
    draw.rectangle((88, 150, 976, 330), fill="white")
    draw.text((133, 169), "X11 LOCAL QA 24", fill="black", font_size=95)
    name = b"CMspark X11 Fixture\0"
    header = struct.pack(
        ">25I",
        100 + len(name),
        7,
        2,
        24,
        w,
        h,
        0,
        0,
        32,
        0,
        32,
        32,
        w * 4,
        4,
        0xFF0000,
        0xFF00,
        0xFF,
        8,
        256,
        0,
        w,
        h,
        0,
        0,
        0,
    )
    path.write_bytes(header + name + image.tobytes("raw", "BGRX"))


def verify_image(request):
    assert request["model"] == "fixture"
    (url,) = (
        part["image_url"]["url"]
        for message in request["messages"]
        if isinstance(message["content"], list)
        for part in message["content"]
        if part["type"] == "image_url"
    )
    prefix, data = url.split(",", 1)
    assert prefix == "data:image/png;base64"
    body = base64.b64decode(data, validate=True)
    assert len(body) <= 4 * 1024 * 1024
    image = Image.open(io.BytesIO(body))
    assert image.format == "PNG"
    w, h = image.size
    assert w < 1800 and h < 1300 and abs(w / h - 1800 / 1300) < 0.005
    for pixel in [(3, 3), (w - 4, 3), (w - 4, h - 4), (3, h - 4)]:
        assert image.getpixel(pixel)[:3] == (0, 0, 255)
    return f"{w}x{h}, {len(body)} bytes, four blue corners"


class Receiver(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def reply(self, payload, stream=False, code=200):
        body = (payload if stream else json.dumps(payload)).encode()
        self.send_response(code)
        self.send_header("Content-Type", "text/event-stream" if stream else "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_GET(self):
        if self.path != "/v1/models":
            return self.reply({}, code=404)
        self.reply({"object": "list", "data": [{"id": "fixture", "object": "model"}]})

    def do_POST(self):
        self.server.calls += 1
        try:
            assert self.server.approved and self.path == "/v1/chat/completions"
            length = int(self.headers["Content-Length"])
            assert 1 <= length < 6 * 1024 * 1024
            request = json.loads(self.rfile.read(length))
            self.server.receipt = verify_image(request)
        except (AssertionError, KeyError, ValueError, TypeError, OSError):
            return self.reply({}, code=400)
        message = {"role": "assistant", "content": "X11 LOCAL QA 24"}
        if request.get("stream"):
            chunk = {"choices": [{"index": 0, "delta": message}]}
            self.reply("data: " + json.dumps(chunk) + "\n\ndata: [DONE]\n\n", True)
        else:
            self.reply({"choices": [{"index": 0, "message": message, "finish_reason": "stop"}]})


def wait_for(test, label):
    for _ in range(100):
        if value := test():
            return value
        time.sleep(0.1)
    raise RuntimeError(f"Timed out waiting for {label}")


def exercise(package, output, temp, stack):
    def start(*cmd):
        proc = subprocess.Popen(cmd)

        def finish():
            if proc.poll() is None:
                proc.terminate()
                proc.wait(timeout=5)

        stack.callback(finish)
        return proc

    home, runtime = temp / "home", temp / "runtime"
    home.mkdir()
    runtime.mkdir(mode=0o700)
    for var in ("WAYLAND_DISPLAY", "WAYLAND_SOCKET", "XDG_SESSION_TYPE", "DISPLAY"):
        os.environ.pop(var, None)
    number = 17000 + secrets.randbelow(12000)
    display = f":{number}"
    lock = Path(f"/tmp/.X{number}-lock")
    if lock.exists() or Path(f"/tmp/.X11-unix/X{number}").exists():
        raise RuntimeError("Random display number in use. Try again.")
    auth = temp / "auth"
    auth.touch(mode=0o600)
    os.environ.update(
        HOME=str(home),
        XDG_RUNTIME_DIR=str(runtime),
        XDG_DATA_HOME=str(temp / "data"),
        XDG_CACHE_HOME=str(temp / "cache"),
        XDG_CONFIG_HOME=str(temp / "config"),
        XAUTHORITY=str(auth),
        DISPLAY=display,
        DBUS_SESSION_BUS_ADDRESS=f"unix:path={runtime}/bus",
        LC_ALL="C.UTF-8",
        VK_ICD_FILENAMES="/dev/null",
        VK_DRIVER_FILES="/dev/null",
        LIBGL_ALWAYS_SOFTWARE="1",
    )
    subprocess.run(["xauth", "add", display, ".", secrets.token_hex(16)], check=True)
    xvfb = start(
        "Xvfb", display, "-nolisten", "tcp", "-auth", auth, "-screen", "0", "2100x1600x24", "-dpi", "96"
    )
    start("dbus-daemon", "--session", "--nofork", "--address=" + os.environ["DBUS_SESSION_BUS_ADDRESS"])
    wait_for(lambda: lock.is_file() and (runtime / "bus").exists(), "isolated desktop")
    if xvfb.poll() is not None or int(lock.read_text()) != xvfb.pid:
        raise RuntimeError("This X display does not belong to the fixture")

    def mouse(*args):
        if xvfb.poll() is not None:
            raise RuntimeError("Private display closed")
        return subprocess.check_output(["xdotool", *map(str, args)], text=True).strip()

    assert mouse("getdisplaygeometry") == "2100 1600"
    start("xcompmgr", "-n")
    make_screen(temp / "noise.xwd")
    start("xwud", "-raw", "-noclick", "-in", temp / "noise.xwd", "-geometry", "+0+0")
    service = stack.enter_context(HTTPServer(("127.0.0.1", 0), Receiver))
    service.approved, service.calls, service.receipt = False, 0, None
    threading.Thread(target=service.serve_forever, daemon=True).start()
    stack.callback(service.shutdown)

    package_bin = temp / "cmspark-native"
    with ZipFile(package) as archive:
        package_bin.write_bytes(archive.read(package_bin.name))
    package_bin.chmod(0o700)
    subprocess.run([package_bin, "--install-user"], check=True)
    binary = temp / "data/cmspark-native-app/cmspark-native"
    assert binary.read_bytes() == package_bin.read_bytes()
    print("Installed SHA-256", hashlib.sha256(binary.read_bytes()).hexdigest())
    owner = start(binary)

    def visible(title):
        # xdotool search --name only looks at legacy titles on some X11 builds.
        try:
            windows = mouse("search", "--onlyvisible", "--pid", owner.pid).split()
        except subprocess.CalledProcessError:
            return None
        return next((wid for wid in windows if mouse("getwindowname", wid) == title), None)

    def window(title):
        return wait_for(lambda: visible(title), title)

    def click(wid, x, y):
        mouse("mousemove", "--window", wid, x, y)
        time.sleep(0.15)
        mouse("mousedown", 1)
        time.sleep(0.09)
        mouse("mouseup", 1)
        time.sleep(0.38)

    def focus(wid):
        # No window manager in Xvfb. Simulate using the desktop window switcher.
        mouse("windowraise", wid, "windowfocus", wid)
        time.sleep(0.35)

    def capture(wid, label):
        geometry = dict(line.split("=") for line in mouse("getwindowgeometry", "--shell", wid).splitlines())
        x, y, w, h = [int(geometry[key]) for key in ("X", "Y", "WIDTH", "HEIGHT")]
        image = ImageGrab.grab((x, y, x + w, y + h), xdisplay=display)
        image.save(output / f"{label}.png")
        return image.crop((183, 54, 285, 126)).tobytes()

    main = window("CMspark")
    assert binary.samefile(f"/proc/{owner.pid}/exe")
    focus(main)
    time.sleep(0.8)
    # Leave General open before taking the screenshot. The preview must
    # reopen the model form, even when Settings was last on a different tab.
    click(main, 194, 731)
    click(main, 752, 92)
    click(main, 433, 293)
    mini = window("CMspark Mini")
    capture(main, "00-general")
    click(main, 528, 329)
    wait_for(lambda: not visible("CMspark"), "background workspace")

    def begin():
        click(mini, 27, 27)
        actions = window("CMspark Actions")
        click(actions, 193, 205)
        capture(actions, "01-tools")
        click(actions, 62, 79)
        window("CMspark Region")
        mouse("mousemove", 30, 30, "mousedown", 1)
        time.sleep(0.15)
        mouse("mousemove", 840, 718)
        time.sleep(0.15)

    title = "CMspark · 识别文字"
    begin()
    mouse("key", "Escape")
    time.sleep(0.15)
    mouse("mouseup", 1)
    window("CMspark Mini")
    assert not visible(title) and not service.calls
    print("PASS Escape during drag: no preview, no model request")
    begin()
    mouse("mousemove", 1830, 1330)
    time.sleep(0.25)
    mouse("mouseup", 1)
    preview = window(title)
    time.sleep(0.55)
    original = capture(preview, "02-oversized")
    click(preview, 185, 196)
    click(preview, 218, 154)
    time.sleep(0.6)
    smaller = capture(preview, "03-compressed")
    assert smaller != original
    click(preview, 151, 155)
    assert capture(preview, "04-restored") == original
    click(preview, 218, 154)
    time.sleep(0.6)
    click(preview, 67, 199)
    focus(window("CMspark"))
    capture(main, "05-configure")
    click(main, 546, 235)
    mouse("key", "ctrl+a")
    mouse("type", "--delay", 35, f"http://127.0.0.1:{service.server_port}/v1")
    click(main, 926, 438)
    time.sleep(0.5)
    capture(main, "06-model")
    click(main, 917, 564)
    focus(preview)
    assert capture(preview, "07-confirm") == smaller
    assert not service.calls
    print("PASS 1800x1300 selection, compress, restore, configure and return: no model request")
    service.approved = True
    click(preview, 65, 198)
    wait_for(lambda: service.calls, "explicit send")
    time.sleep(0.9)
    capture(preview, "08-response")
    click(preview, 150, 197)
    copied = subprocess.check_output(["xclip", "-selection", "clipboard", "-o"], timeout=5)
    assert copied == b"X11 LOCAL QA 24"
    print("PASS copied response in private X11 clipboard")
    subprocess.run([binary, "stop"], timeout=10, check=True)
    assert owner.wait(timeout=8) == 0
    assert service.calls == 1 and service.receipt
    print("PASS exactly one approved PNG:", service.receipt)


if __name__ == "__main__":
    if not __debug__ or sys.platform != "linux" or len(sys.argv) != 3:
        sys.exit("Expected Linux, assertions enabled, a local ZIP and new output directory")
    archive, output = (Path(arg).resolve() for arg in sys.argv[1:])
    output.mkdir(mode=0o700)
    print("Package SHA-256", hashlib.sha256(archive.read_bytes()).hexdigest())
    with tempfile.TemporaryDirectory(dir="/tmp") as tmp, ExitStack() as cleanup:
        exercise(archive, output, Path(tmp), cleanup)
