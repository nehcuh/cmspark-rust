"""Check the exact preview policy against the four supported image sizes."""
import argparse
import json
from pathlib import Path
from time import perf_counter

from bench import CASES, BUTTONS, SIZE, render
import predict


def check(case, size, runner):
    image = render(case).resize(size)
    start = perf_counter()
    try:
        response = predict.preview_intent(runner, image, case.instruction, (size[0]//2, size[1]//2))
    except ValueError as error:
        if str(error) not in ("no visible content", "no interaction proposed"):
            raise
        return {"case": case.name, "size": size, "stopped": str(error), "passed": case.name in ("absent", "blank")}
    elapsed = (perf_counter() - start)*1000
    actions = response["actions"]
    press = next((r for r in actions if r[2]), None)
    scroll = next((r for r in actions if r[4]), None)
    if case.target is not None and press:
        x, y, x2, y2 = BUTTONS[case.target]
        width, height = size
        hit = x <= press[0] * SIZE[0] / width <= x2 and y <= press[1] * SIZE[1] / height <= y2
        passed = hit and response["status"] == "none"
    elif case.name == "scroll":
        passed = scroll is not None and scroll[4] < 0 and response["status"] == "none"
    elif case.name in ("absent", "blank"):
        passed = response["status"] == "impossible" and not press and not scroll
    else:
        passed = None  # a static drag proposal cannot confirm the drop
    return {"case": case.name, "size": size, "ms": round(elapsed, 2), "passed": passed, **response}


def main():
    p = argparse.ArgumentParser()
    p.add_argument("--model-dir", required=True, type=Path)
    p.add_argument("--output", required=True, type=Path)
    p.add_argument("--fixture", type=Path)
    args = p.parse_args()
    predict.offline()
    predict.verify(args.model_dir)
    runner = predict.load(args.model_dir)
    if args.fixture:
        render(CASES[0]).save(args.fixture)
    results = []
    for size in predict.SIZES:
        for case in CASES:
            result = check(case, size, runner)
            print(size, case.name, result["passed"], flush=True)
            results.append(result)
    rows = (json.dumps(r, allow_nan=False, separators=(",", ":")) for r in results)
    args.output.write_text("[\n  " + ",\n  ".join(rows) + "\n]\n")


if __name__ == "__main__":
    main()
