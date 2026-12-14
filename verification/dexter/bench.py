"""Isolated Apple Silicon benchmark. All visual stimuli are generated here."""
import argparse
import json
import math
import platform
import resource
import statistics
import time
from dataclasses import dataclass
from pathlib import Path

from PIL import Image, ImageDraw, ImageFont
import predict

SIZE = 1280, 800
START = 610, 390
MAX_CALLS = 10
SOURCE = 200, 315, 465, 450
DEST = 760, 245, 1090, 570
BUTTONS = [(202, 157, 386, 217), (902, 157, 1086, 217),
           (202, 596, 386, 656), (902, 596, 1086, 656)]
FONTS = "/System/Library/Fonts/Supplemental/"


@dataclass(frozen=True)
class Case:
    name: str
    instruction: str
    target: int | None = None


CASES = [
    Case("click_ne", "Click the Save button.", 1),
    Case("click_sw", "Click the Save button.", 2),
    Case("click_nw", "Click the Save button.", 0),
    Case("click_se", "Click the Save button.", 3),
    Case("drag", "Drag the blue Project card into the Done box."),
    Case("scroll", "Scroll down the page."),
    Case("absent", "Click the Print button."),
    Case("blank", "Click the Save button."),
]


def render(case):
    image = Image.new("RGB", SIZE, "#f7f9fb")
    d = ImageDraw.Draw(image)

    def label(x, y, value, size=20, color="#233447", anchor="mm", bold=False):
        font = ImageFont.truetype(FONTS + ("Arial Bold.ttf" if bold else "Arial.ttf"), size)
        d.text((x, y), value, font=font, fill=color, anchor=anchor)

    if case.name == "blank":
        return image
    d.rectangle((0, 0, SIZE[0], 75), fill="#162e46")
    label(42, 36, "Workboard", 27, "#eef5ff", "lm", True)
    d.rounded_rectangle((110, 102, 1170, 720), radius=14, fill="white", outline="#d2dee9")
    if case.name == "drag":
        d.rounded_rectangle(SOURCE, radius=10, fill="#2265c5")
        label(332, 382, "Project", 26, "white", bold=True)
        d.rounded_rectangle(DEST, radius=10, fill="#ecf9ef", outline="#649f84", width=2)
        label(925, 370, "Done", 29, "#226648", bold=True)
        label(925, 425, "Drop a card here", 19, "#226648")
    elif case.name == "scroll":
        for n in range(10):
            y = 128 + n * 60
            label(172, y, f"Project report {n + 1}", 20, anchor="lm")
            d.line((168, y + 30, 1064, y + 30), "#e4eaf0")
        d.rounded_rectangle((1150, 118, 1161, 699), radius=5, fill="#e0e3e8")
        d.rounded_rectangle((1150, 118, 1161, 240), radius=5, fill="#727c8b")
    else:
        label(640, 330, "Project settings", 32, bold=True)
        label(640, 378, "Workspace preferences", 22, "#6f8298")
        labels = ["Cancel", "Review", "Reset", "Export"]
        if case.target is not None:
            labels[case.target] = "Save"
        for (x, y, x2, y2), text in zip(BUTTONS, labels, strict=True):
            d.rounded_rectangle((x, y, x2, y2), radius=10, fill="#2464c5")
            label((x+x2)//2, (y+y2)//2, text, 22, "white", bold=True)
    return image


def inside(box, point):
    return box[0] <= point.x <= box[2] and box[1] <= point.y <= box[3]


class VirtualMouse:
    """Only evaluates events in synthetic views. Never accesses an OS device."""
    def __init__(self, case):
        from vla_client.screen import ScreenPoint
        self.case = case
        self.point = ScreenPoint(*START)
        self.pressed = False
        self.events = []
        self.result = None

    def apply(self, command):
        if self.result is not None:
            return
        p = self.point = command.position
        new_press = not self.pressed and command.left_down
        release = self.pressed and not command.left_down
        if command.right_down or command.scroll_ticks or new_press or release:
            self.events.append([p.x, p.y, int(command.left_down),
                                int(command.right_down), command.scroll_ticks])
        if command.right_down:
            self.result = "unexpected_right_click"
        elif command.scroll_ticks:
            if self.case.name == "scroll" and command.scroll_ticks < 0 and inside((110, 102, 1170, 720), p):
                self.result = "scrolled_down"
            else:
                self.result = "unexpected_scroll"
        elif new_press:
            if self.case.name == "drag":
                if not inside(SOURCE, p):
                    self.result = "missed_drag_start"
            elif self.case.target is None or not inside(BUTTONS[self.case.target], p):
                self.result = "wrong_press"
        elif release:
            if self.case.name == "drag":
                self.result = "dropped" if inside(DEST, p) else "missed_drop"
            elif self.case.target is not None:
                self.result = "clicked" if inside(BUTTONS[self.case.target], p) else "missed_release"
        self.pressed = command.left_down


def one(runner, case):
    from dexter_server.session import Observation, build_thin_config, decide_step_status
    from vla_client.session import StepPlayer
    from vla_protocol import ActionsMessage, Rect

    image = render(case)
    frame = predict.frame_of(image)
    session = predict.start(runner, image, case.instruction)
    cfg = runner.checkpoint
    cursor = VirtualMouse(case)
    player = StepPlayer(build_thin_config(cfg), Rect(0, 0, *SIZE), cursor)
    calls = []
    current = 0
    stop = "budget"
    pending = None
    end = None
    # Replay observed inference time in a virtual 30 Hz clock. No network,
    # video capture or real input. Stop after the first observable outcome.
    while current < 30 * cfg.control_hz:
        if pending and current >= pending[0]:
            step = player.take_step(pending[1], current)
            if pending[1].step_status.value != "none":
                end = step.end
            pending = None
        player.tick(current)
        if cursor.result:
            stop = cursor.result
            break
        if end and current + 1 >= end:
            stop = calls[-1]["status"]
            break
        sample = player.observe(current, cursor.point)
        request = sample.request and end is None
        if request and len(calls) == MAX_CALLS:
            break
        session.observe(Observation("preview", frame, list(sample.state), current,
                                    current / cfg.control_hz, request))
        if request:
            call = session.take_call()
            t0 = time.perf_counter()
            result = runner.run(call.fire)
            dt = time.perf_counter() - t0
            status = decide_step_status(result.task_status)
            projection = predict.projection(result, SIZE)
            rows = tuple(map(tuple, result.actions.tolist()))
            pending = (current + max(1, math.ceil(dt * cfg.control_hz)),
                       ActionsMessage("preview", rows, current + cfg.action_offset,
                                      current, 1000 * dt, status))
            calls.append({"ms": round(dt * 1000, 2), "status": status.value,
                          "first_xy": projection["actions"][0][:2]})
        current += 1
    session.end("preview")
    outcome = {"drag": "dropped", "scroll": "scrolled_down", "absent": "impossible",
               "blank": "impossible"}.get(case.name, "clicked")
    return {"case": case.name, "passed": stop == outcome, "stop": stop,
            "virtual_ms": round(current * 1000 / cfg.control_hz),
            "events": cursor.events, "calls": calls}


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--model-dir", required=True, type=Path)
    parser.add_argument("--output", required=True, type=Path)
    args = parser.parse_args()
    predict.offline()
    begin = time.perf_counter()
    predict.verify(args.model_dir)
    verified = time.perf_counter()
    runner = predict.load(args.model_dir)
    loaded = time.perf_counter()
    import mlx.core as mx
    import importlib.metadata as meta
    report = {"schema": 1, "device": platform.machine(), "macos": platform.mac_ver()[0],
              "versions": {name: meta.version(name) for name in ("mlx", "torch", "transformers", "lerobot", "pillow")},
              "source": predict.SOURCE, "revision": predict.REVISION,
              "weights_sha256": predict.SHA256["pretrained_model/model.safetensors"],
              "weights_bytes": (args.model_dir / "pretrained_model/model.safetensors").stat().st_size,
              "size": SIZE, "max_calls": MAX_CALLS,
              "verify_ms": round(1000 * (verified - begin)),
              "load_ms": round(1000 * (loaded - verified)),
              "results": []}
    for case in CASES:
        result = one(runner, case)
        report["results"].append(result)
        print(case.name, result["passed"], result["stop"], len(result["calls"]), flush=True)
    durations = [call["ms"] for result in report["results"] for call in result["calls"]]
    report["cold_ms"] = durations.pop(0)
    report["warm_median_ms"] = statistics.median(durations)
    report["warm_p95_ms"] = sorted(durations)[math.ceil(len(durations) * .95) - 1]
    report["peak_rss_bytes"] = resource.getrusage(resource.RUSAGE_SELF).ru_maxrss
    report["mlx_peak_bytes"] = mx.get_peak_memory()
    args.output.write_text(json.dumps(report, indent=2, allow_nan=False) + "\n")


if __name__ == "__main__":
    main()
