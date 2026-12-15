"""Start a disposable bridge and exercise its real SSE responses on synthetic images."""
import argparse
import http.client
import importlib.metadata
import json
import os
from pathlib import Path
import re
import secrets
import select
import subprocess
import sys
from time import perf_counter

from bench import BUTTONS, CASES, SIZE, render
from mxfp8 import FILES, MODEL_ID, REVISION
from predict import SOURCE
from test_bridge import chat_content, message


def probe(port, key, obj=None):
    conn = http.client.HTTPConnection("127.0.0.1", port, timeout=60)
    try:
        headers = {"Content-Type": "application/json", "Authorization": "Bearer " + key}
        if obj is None:
            conn.request("GET", "/v1/models", headers=headers)
        else:
            conn.request("POST", "/v1/chat/completions", json.dumps(obj), headers)
        response = conn.getresponse()
        raw = response.read(16 * 1024)
        if response.status != 200:
            raise RuntimeError(f"HTTP {response.status}")
        if obj is None:
            return json.loads(raw)["data"][0]["id"]
        if not response.getheader("Content-Type", "").startswith("text/event-stream"):
            raise ValueError("missing event stream")
        return chat_content(raw)
    finally:
        conn.close()


def check(case, result):
    if case.target is not None:
        if result.get("action") != "click":
            return False
        x = round(result["x"] * (SIZE[0] - 1) / 1000)
        y = round(result["y"] * (SIZE[1] - 1) / 1000)
        left, top, right, bottom = BUTTONS[case.target]
        return left <= x <= right and top <= y <= bottom
    if case.name == "scroll":
        return result.get("action") == "scroll_down"
    return result == {"action": "none"}


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--model-dir", type=Path,
                        default=Path.home() / ".omlx" / "models" / "OsaurusAI" / MODEL_ID)
    args = parser.parse_args()
    key = secrets.token_urlsafe(32)
    start = perf_counter()
    script = Path(__file__).with_name("bridge.py")
    process = subprocess.Popen(
        [sys.executable, "-E", "-s", "-B", str(script), "--port", "0", "--model-dir", str(args.model_dir)],
        stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
        env={**os.environ, "CMSPARK_DEXTER_BRIDGE_KEY": key})
    try:
        if not select.select([process.stdout], [], [], 180)[0]:
            raise RuntimeError("bridge startup timed out")
        ready = re.fullmatch(rb"Dexter preview ready at http://127\.0\.0\.1:(\d+)/v1\n",
                             process.stdout.readline(256))
        if not ready:
            raise RuntimeError("bridge not ready")
        port = int(ready.group(1))
        if probe(port, key) != MODEL_ID:
            raise RuntimeError("unexpected model ID")
        report = {"model": MODEL_ID, "revision": REVISION, "source": SOURCE,
                  "weights_sha256": FILES["pretrained_model/model.safetensors"],
                  "versions": {p: importlib.metadata.version(p) for p in ("mlx", "torch", "transformers")},
                  "start_ms": round(1000 * (perf_counter() - start)), "size": SIZE, "results": []}
        for case in CASES:
            data = message(render(case), case.instruction)
            start = perf_counter()
            result = probe(port, key, data)
            report["results"].append({"case": case.name, "result": result, "passed": check(case, result),
                                      "ms": round(1000 * (perf_counter() - start))})
        print(json.dumps(report, indent=2))
        if not all(row["passed"] for row in report["results"]):
            sys.exit(1)
    finally:
        if process.poll() is None:
            process.terminate()
            try:
                process.wait(timeout=10)
            except subprocess.TimeoutExpired:
                process.kill()
                process.wait()


if __name__ == "__main__":
    main()
