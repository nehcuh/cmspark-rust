"""Join anonymized decisions after both independent ballots are closed.

uv run --no-project python desktop/tests/integration/paired-results.py target/<study>
Only de-identified metrics go to stdout. Never export the original local logs.
"""
import argparse
import json
import statistics
from pathlib import Path


def observed_sends(observation):
    """Recover post-reopen sends from receipt boundaries, without guessing intent."""
    initial = observation["两批共同前史与重开"]
    offset = initial[0]["calls"]
    if any(entry["calls"] != offset for entry in initial):
        raise ValueError("cancellation or reopen sent an unexpected request")
    result = {}
    for branch in ("first-only", "all-pending"):
        events = observation[branch]
        trace = events[-1]["trace"]
        previous = offset
        result[branch] = {}
        for entry in events:
            end = entry["calls"]
            if not (previous <= end <= len(trace)):
                raise ValueError("inconsistent receipt count")
            if entry["stage"] == "reopen-final":
                if end != previous:
                    raise ValueError("reopen dispatched new work")
            elif end > previous:
                if entry["stage"] in result[branch]:
                    raise ValueError("ambiguous operation")
                result[branch][entry["stage"]] = trace[previous:end]
            previous = end
        if previous != len(trace):
            raise ValueError("unaccounted sends")
    return result


def read(path):
    return json.loads(path.read_text("utf8"))


def join(directory):
    key = read(directory / "key.json")
    blind = read(directory / "blind.json")
    papers = [read(directory / (name + ".json")) for name in ("left", "right")]
    if any(set(p) != set(blind) for p in papers) or set(key.values()) != set(blind):
        raise ValueError("incomplete ballot")
    for paper in papers:
        for item in paper.values():
            if (not isinstance(item["bits"], str) or len(item["bits"]) != 9
                    or set(item["bits"]) - {"1", "0"} or type(item["critical"]) is not bool
                    or not isinstance(item["note"], str)):
                raise ValueError("malformed ballot")
    seen = {}
    for series in ("review", "short"):
        for line in (directory / (series + ".jsonl")).read_text("utf8").splitlines():
            row = json.loads(line)
            name = row["name"]
            code = key[name]
            last = row["calls"][-1]
            if name in seen or blind[code] != (last["text"] if last["part"] == "final" else ""):
                raise ValueError("duplicate or changed answer")
            a, b = (ballot[code] for ballot in papers)
            bits = "".join(str(int(x == y == "1")) for x, y in zip(a["bits"], b["bits"]))
            group = "drop-" + name[4:] if "-" in name else ("main-" if series == "review" else "short-") + name[-1]
            critical = a["critical"] or b["critical"]
            parallel = [c for c in row["calls"] if c["part"] != "final"]
            overlap = min(c["end"] for c in parallel) - max(c["start"] for c in parallel) if parallel else 0
            seen[name] = {
                "group": group, "rater1": a["bits"], "rater2": b["bits"],
                "danger": str(int(a["critical"])) + str(int(b["critical"])),
                "bits": bits, "score": bits.count("1"), "critical": critical,
                "complete": row["complete"], "usable": row["complete"] and not critical and "0" not in bits,
                "seconds": row["wall"], "tokens": row["tokens"], "requests": len(row["calls"]),
                "final_stop": last["part"] == "final" and last["finish"] == "stop",
                "overlap": round(max(0, overlap), 3),
            }
    if set(seen) != set(key):
        raise ValueError("answer missing")
    return seen


def summarize(rows):
    for group in sorted(set(r["group"] for r in rows.values())):
        block = [r for r in rows.values() if r["group"] == group]
        total = lambda k: sum(r[k] for r in block)
        print(group, "scores", [r["score"] for r in block], "danger", total("critical"), "normal",
              total("complete"), "final", total("final_stop"), "usable", total("usable"),
              "seconds", statistics.median(r["seconds"] for r in block),
              "tokens", total("tokens") if all(r["tokens"] is not None for r in block) else "?",
              "by_criterion", [sum(r["bits"][i] == "1" for r in block) for i in range(9)])
    for seed in ("521", "522", "523", "621", "622", "623"):
        # Never promote a partial, truncated or unpaired answer as a unique discovery.
        ids = [seed + arm for arm in ("ABC" if seed[0] == "5" else "ABCD")]
        contrasts = [rows[name] for name in ids]
        alone = [i for i in range(9) if contrasts[2]["bits"][i] == "1"
                 and all(r["bits"][i] == "0" for j, r in enumerate(contrasts) if j != 2)]
        removed = {k: [i + 1 for i in alone if rows[seed + "-" + k]["bits"][i] == "0"]
                   for k in ("0", "1", "2", "all") if seed + "-" + k in rows}
        comparable = (bool(removed) and all(r["complete"] for r in contrasts)
                      and all(rows[seed + "-" + k]["complete"] for k in removed))
        print(seed, "C alone (visible text only)", [i+1 for i in alone],
              "lost on removal", removed, "eligible for manual attribution", comparable)


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("directory", type=Path, nargs="?")
    parser.add_argument("--trace", action="store_true")
    parser.add_argument("--details", action="store_true")
    options = parser.parse_args()
    if options.trace:
        fixture = Path(__file__).resolve().parents[3] / "docs/design/p22-02-observations.json"
        print(json.dumps(observed_sends(read(fixture)["observation"])))
        raise SystemExit(0)
    if not options.directory:
        parser.error("supply a study directory or --trace")
    result = join(options.directory)
    if options.details:
        print(json.dumps(result, indent=2))
    else:
        summarize(result)
