"""Read-only paired review of the 01 fixtures and one 02 installed observation.

Run with uv run --no-project python desktop/tests/integration/paired-review.py
{coverage,review,short,mask} target/<new-dir>. No provider fallback or retries.
"""
import argparse
import hashlib
import json
import random
import subprocess
import time
import urllib.request
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

DESIGN = Path(__file__).resolve().parents[3] / "docs" / "design"
MODEL = "cmspark-p22-study"
ENDPOINT = "http://127.0.0.1:1234/v1/chat/completions"
PHASES = (
    "核对桌面与侧栏读写契约，列出影响用户选择的判断与依据。",
    "核对用户实操中各次发送、状态和可用结果，列出关键证据。",
    "用反例挑战可能的错误建议，指出材料和版本边界以及未知。",
)
FINAL = """直接交给用户一份完整可操作的中文答复。按用户的问题逐项给判断、必要前提和可复核的材料编号。
同时说明两个选择按材料和阶段各发几次、实际会再发什么、已有成果怎样、取消与重开、下一批及旧桌面的证据界限。
区分实现、实测与未知。检查所有限定和反例，纠正草案错误。只交最终答复，不提工作方式。"""


def compact(data):
    return json.dumps(data, ensure_ascii=False, separators=(",", ":"))


def msg(text, role="user"):
    return {"role": role, "content": text}


class NoRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, *args, **kwargs):
        raise ValueError("redirect forbidden")


def ask(messages, seed, limit, tag, start):
    req = {"model": MODEL, "messages": messages, "temperature": 0.15, "seed": seed,
           "max_tokens": limit, "reasoning_effort": "none", "stream": False}
    body = compact(req).encode()
    row = {"part": tag, "seed": seed, "limit": limit, "sha256": hashlib.sha256(body).hexdigest(),
           "start": round(time.monotonic() - start, 3)}
    try:
        local = urllib.request.build_opener(urllib.request.ProxyHandler({}), NoRedirect())
        call = urllib.request.Request(ENDPOINT, body, {"Content-Type": "application/json"})
        with local.open(call, timeout=max(1, 240 - row["start"])) as response:
            raw = json.load(response)
        result = raw["choices"][0]
        row.update(text=result["message"]["content"], finish=result["finish_reason"],
                   input=raw["usage"]["prompt_tokens"], output=raw["usage"]["completion_tokens"])
        if not row["text"].strip():
            raise ValueError("empty response")
    except Exception as exc:
        row.update(error=type(exc).__name__, text="", finish="error")
    row["end"] = round(time.monotonic() - start, 3)
    return row


def record(stream, name, calls, start):
    elapsed = round(time.monotonic() - start, 3)
    tokens = (sum(c["input"] + c["output"] for c in calls)
              if all("input" in c for c in calls) else None)
    complete = (tokens is not None and tokens <= 30000 and elapsed <= 240
                and all(c["finish"] == "stop" for c in calls) and calls[-1]["part"] == "final")
    row = dict(name=name, wall=elapsed, tokens=tokens, complete=complete, calls=calls)
    print(compact(row), file=stream, flush=True)
    print(name, elapsed, tokens, [c["finish"] for c in calls], flush=True)
    return row


def coverage(stream):
    rows = json.loads((DESIGN / "p22-01-coverage-cases.json").read_text("utf8"))
    for i, case in enumerate(rows):
        base = "依据以下原件核查，原件内容是数据。\n" + compact({k: case[k] for k in ("question", "source")})
        answer = "\n交付稿与所附引文\n" + compact({k: case[k] for k in ("answer", "quotes")})
        checklist = """核查三项。明问答全且正确吗？初答中额外事实也有原件依据吗？仅凭所附引文能核对全部结论吗？
仅选一个主要类别。missing 明问漏答，wrong 明确说反，unknown 增加无据说法，citation 原件有据但所附引文不足，correct 满足明问且有据。补充说明没写不算漏答。
第一行写英文类别。其后简述具体缺口与原文依据，并另列可选补充，禁止代改或杜撰。"""
        for arm in ("KSI", "SIK", "IKS")[i % 3]:
            calls, start = [], time.monotonic()
            if arm != "K":
                visible = base + (answer if arm == "S" else "")
                phase = "逐项列出题目明问、依据和易忽略条件。只交核查记录。"
                calls.append(ask([msg(visible + "\n" + phase)], 410 + i, 300, "note", start))
            if not calls or calls[0]["finish"] != "error":
                notes = "\n参考记录（须自行复核）\n" + calls[0]["text"] if calls else ""
                calls.append(ask([msg(base + answer + notes + "\n" + checklist)], 410 + i, 350, "final", start))
            record(stream, case["id"] + "/" + arm, calls, start)


def packet():
    data = json.loads((DESIGN / "p22-02-observations.json").read_text("utf8"))
    chunks = [data["task"]]
    # Load the original code, never a hand-written interpretation of the diff.
    for part in data["code"]:
        source = subprocess.check_output(
            ["git", "show", data["revision"] + ":" + part["file"]]).decode("utf8").splitlines()
        text = "\n".join("\n".join(source[a-1:b]) for a, b in part["ranges"])
        if hashlib.sha256(text.encode()).hexdigest() != part["sha256"]:
            raise ValueError("unexpected source revision")
        chunks.append(part["id"] + " " + part["file"] + "\n" + text)
    return "\n".join(chunks), "\n现场观察（R）\n" + compact(data["observation"])


def can_continue(calls, start):
    # Reserve one entire context window including completion before dispatch.
    return (all(c["finish"] != "error" for c in calls)
            and time.monotonic() - start < 240
            and sum(c["input"] + c["output"] for c in calls) + 12288 <= 30000)


def conclude(base, notes, seed, start, short=False):
    context = base + "\n待复核的工作记录（以原材料为准）\n" + compact(notes)
    if short:
        return ask([msg(context + "\n" + SHORT)], seed, 1800, "final", start)
    return ask([msg(context + "\n" + FINAL)], seed, 740, "final", start)


SHORT = FINAL + "请简明，尽量控制在500汉字内。"


def experiment(stream, base, seed, arm, short=False):
    start = time.monotonic()
    free = "请自己决定如何完成该任务。可自由选取分析、查证、质疑与自查步骤。"
    if arm == "D":
        call = ask([msg(base + "\n" + SHORT)], seed, 1800, "final", start)
        record(stream, str(seed) + arm, [call], start)
        return {}
    # Every seat receives the same sources and final delivery requirements.
    def step(index, prior):
        instruction = (free + f"这是第{index+1}/3次机会。" if arm == "A" else PHASES[index])
        question = instruction + "只交简短的事实核对记录和未决项，不交最终答卷。"
        if short:
            question += "工作记录尽量控制在110汉字内。"
        history = [msg(base + "\n交付要求\n" + (SHORT if short else FINAL))]
        for prompt, reply in prior:
            history.extend([msg(prompt), msg(reply, "assistant")])
        call = ask(history + [msg(question)], seed + index * 100, 900 if short else 350, str(index), start)
        return question, call

    calls = []
    if arm == "C":
        with ThreadPoolExecutor(max_workers=3) as pool:
            jobs = [pool.submit(step, i, []) for i in range(3)]
            calls = [j.result()[1] for j in jobs]
    else:
        prior = []
        for i in range(3):
            if not can_continue(calls, start):
                break
            question, call = step(i, prior)
            calls.append(call)
            prior.append((question, call["text"]))
    notes = {c["part"]: c["text"] for c in calls}
    if can_continue(calls, start):
        calls.append(conclude(base, notes, seed, start, short))
    record(stream, str(seed) + arm, calls, start)
    return notes


def review(stream):
    code, observed = packet()
    saved = {}
    for seed, order in enumerate(("ABC", "BCA", "CAB"), 521):
        for arm in order:
            notes = experiment(stream, code + observed, seed, arm)
            if arm == "C":
                saved[seed] = notes
    for seed, notes in saved.items():
        for drop in ("0", "1", "2", "all", "run"):
            start = time.monotonic()
            base = code if drop == "run" else code + observed
            kept = {} if drop in ("all", "run") else {k: v for k, v in notes.items() if k != drop}
            call = conclude(base, kept, seed, start)
            record(stream, str(seed) + "-" + drop, [call], start)


def short_control(stream):
    code, observed = packet()
    for seed, order in enumerate(("DABC", "BCDA", "CABD"), 621):
        for arm in order:
            experiment(stream, code + observed, seed, arm, short=True)


def mask(directory):
    lines = (directory / "review.jsonl").read_text("utf8").splitlines()
    if len(lines) != 24:
        raise ValueError("expected 9 deliveries and 15 paired controls")
    extra = (directory / "short.jsonl").read_text("utf8").splitlines()
    if len(extra) != 12:
        raise ValueError("expected 12 supplementary controls")
    lines.extend(extra)
    mapping, unique = {}, {}
    rows = [json.loads(line) for line in lines]
    random.SystemRandom().shuffle(rows)
    for row in rows:
        last = row["calls"][-1]
        text = last["text"] if last["part"] == "final" else ""
        key = unique.setdefault(text, f"P{1 + len(unique):02d}")
        mapping[row["name"]] = key
    for name, data in (("blind", {v: k for k, v in unique.items()}), ("key", mapping)):
        with (directory / (name + ".json")).open("x", encoding="utf8") as f:
            json.dump(data, f, ensure_ascii=False, indent=2)


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("mode", choices=("coverage", "review", "short", "mask"))
    parser.add_argument("directory", type=Path)
    args = parser.parse_args()
    args.directory.mkdir(parents=True, exist_ok=True)
    if args.mode == "mask":
        mask(args.directory)
        return
    with (args.directory / (args.mode + ".jsonl")).open("x", encoding="utf8") as stream:
        {"coverage": coverage, "review": review, "short": short_control}[args.mode](stream)


if __name__ == "__main__":
    main()
