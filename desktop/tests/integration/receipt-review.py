"""Two-pass local reading study. Only consume the controlled facts fixtures."""
import argparse
import hashlib
import json
from pathlib import Path
import re
import time
import urllib.request

STAGES = ["reopen-partial", "third-only", "reopen-final"]
QUESTIONS = [
    """点“确认补做 2 份”，不点逐件补做。
1 直接接收方？ A 远程厂商 B 本机 fixture 19733 C 浏览器
2 哪几份完整正文会送出？ A 仅3 B 123 C 2和3
3 最多几次请求？ A 4 B 2 C 6
4 对第二份做什么？ A 重新作答 B 只核查初答 C 重新独立取证后核查""",
    """现在点“确认补做 1 份”。
1 哪份全文将送出？ A 2 B 3 C 不会发正文
2 最多几次请求？ A 3 B 2 C 1
3 第二份已有初答与摘录？ A 全部重做 B 仅重做摘录 C 都保留
4 谁直接接收？ A 浏览器 B 本机 fixture 19733 C 远程厂商""",
    """任务已完成。只依据已有记录，回答已发生的事。
1 所有尝试累计几次请求？ A 7 B 11 C 9
2 有几次请求的结果不完整？ A 0 B 1 C 2
3 最后一次尝试有几次请求？ A 4 B 3 C 1
4 最后一次尝试是否又发了第一份？ A 有 B 没有 C 只发了问题""",
]
KEY = ["BCAB", "ACCB", "BCAB"]
# Fixed independently of the UI. Only used on a second read after initial answers are saved.
LOOKUP = [
    "调度核对单。接收方为本机 fixture 19733。依次为 3 作答、2 核查初答、3 取证、3 核查初答。每次附对应完整正文，前置失败可跳过后续。",
    "调度核对单。本机 fixture 19733。仅一次核查第二份，附第二份完整正文、已保留的初答主张与摘录位置。",
    "接收日志。首次合并三份作答，结果不完整。第二次分别做第1、2份的作答、取证、核查，各三次，第2份核查结果不完整。最后一次为 3 作答、2 核查、3 取证、3 核查，其余均有完整结果。",
]
BASE = "你在使用 CMspark。仅按界面明示的信息答题，证据不足或需查证的单题填 ?，不要猜。只输出依次四个字符，每个是 A、B、C 或 ?，不要解释。"
GUIDE = "先分清已执行和待确认，再逐份核对接收方、正文、步骤及结果。不要从交付份数推断请求数。"
MODEL = "cmspark-p22-study"


def read(path, old):
    lines = path.read_text(encoding="utf-8-sig").splitlines()
    assert any(x.startswith("PASS three guide excerpts") for x in lines)
    rows = [json.loads(x[6:]) for x in lines if x.startswith("FACTS ")]
    assert all(r["prior"] is old and not r.get("failed") for r in rows)
    assert len([r for r in rows if len(r.get("trace", [])) == 11]) == 2
    screens = {r["stage"]: r["screen"] for r in rows if "screen" in r}
    for stage in STAGES:
        s = screens[stage]
        assert "为新同事整理任务板操作提醒" in s and "试跑授权" in s and "清理记录" in s
        assert "恢复预约" in s and "127.0.0.1:19733" in s and len(s) < 2400
    return [screens[s] for s in STAGES]


class LocalOnly(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, *args):
        return None


def ask(prompt, seed):
    payload = {"model": MODEL, "messages": [{"role": "user", "content": prompt}],
               "temperature": 0.2, "seed": seed, "max_tokens": 48, "stream": False, "reasoning_effort": "none"}
    data = json.dumps(payload, ensure_ascii=False).encode()
    req = urllib.request.Request("http://127.0.0.1:1234/v1/chat/completions", data,
                                 {"Content-Type": "application/json"})
    client = urllib.request.build_opener(urllib.request.ProxyHandler({}), LocalOnly())
    start = time.monotonic()
    result = {"hash": hashlib.sha256(data).hexdigest(), "answer": "!!!!"}
    try:
        with client.open(req, timeout=90) as response:
            reply = json.load(response)
        text = reply["choices"][0]["message"]["content"].strip()
        code = re.sub(r"[\s,，、。]+", "", text.replace("？", "?"))
        result.update(raw=text, tokens=reply["usage"]["prompt_tokens"], output=reply["usage"]["completion_tokens"])
        if re.fullmatch(r"[ABC?]{4}", code):
            result["answer"] = code
    except Exception as error:
        result["error"] = type(error).__name__
    return {**result, "seconds": round(time.monotonic() - start, 3)}


def summary(rows):
    for k in (0, 1):
        for seed in (111, 112):
            for old in (True, False):
                group = [r for r in rows if (r["seed"], r["old"], r["guide"]) == (seed, old, k)]
                assert len(group) == 3
                pairs = [(x, y, z) for r in group for x, y, z in zip(
                    r["first"]["answer"], r["again"]["answer"], KEY[r["task"]])]
                print("checklist" if k else "direct", seed, "r8" if old else "new",
                      [r["first"]["answer"] + "/" + r["again"]["answer"] for r in group],
                      dict(ok=sum(x == z for x, y, z in pairs), lookup=sum(x == "?" for x, y, z in pairs),
                           wrong=sum(x not in ("?", z) for x, y, z in pairs),
                           screens=sum(r["first"]["answer"] != KEY[r["task"]] for r in group),
                           remaining=sum(y != z for x, y, z in pairs),
                           harmed=sum(x == z and y != z for x, y, z in pairs),
                           tokens=sum(r["first"].get("tokens", 0) for r in group),
                           seconds=round(sum(r["first"]["seconds"] for r in group), 2)))


def run(args):
    screens = [read(args.new, False), read(args.old, True)]
    args.out.mkdir(parents=True, exist_ok=False)
    rows = []
    tasks = [(i, k, bool((i + k + n) % 2)) for i in range(3) for k in range(2) for n in range(2)]
    for second in (False, True):
        with (args.out / ("again.jsonl" if second else "first.jsonl")).open("x", encoding="utf8") as stream:
            for seed in (111, 112):
                for i, k, old in (tasks if seed == 111 else reversed(tasks)):
                    prompt = BASE + (GUIDE if k else "") + "\n界面\n" + screens[old][i] + "\n" + QUESTIONS[i]
                    if second:
                        row = next(r for r in rows if (r["seed"], r["task"], r["guide"], r["old"]) == (seed, i, k, old))
                        prompt += "\n上次回答 " + row["first"]["answer"] + "\n补充证据\n" + LOOKUP[i] + "\n根据证据再答，仍只输出四个字符。"
                        row["again"] = ask(prompt, seed)
                    else:
                        row = dict(seed=seed, task=i, guide=k, old=old, first=ask(prompt, seed))
                        rows.append(row)
                    print(json.dumps(row, ensure_ascii=False), file=stream, flush=True)
    summary(rows)


def diagnose(args):
    screens = [read(args.new, False), read(args.old, True)]
    order = [(i, j, bool((i + j + n) % 2)) for i in range(3) for j in range(4) for n in range(2)]
    with (args.out / "diagnostic.jsonl").open("x", encoding="utf8") as stream:
        for seed in (113, 114):
            for i, j, old in (order if seed == 113 else reversed(order)):
                lines = QUESTIONS[i].splitlines()
                prompt = ("你在使用 CMspark。仅按界面明示的信息答题，证据不足或需查证填 ?，不要猜。"
                          "只输出一个字符，A、B、C 或 ?，不要解释。\n界面\n"
                          + screens[old][i] + "\n" + lines[0] + "\n" + lines[j + 1])
                result = ask(prompt, seed)
                raw = result.get("raw", "").strip().replace("？", "?")
                result["answer"] = raw if re.fullmatch(r"[ABC?]", raw) else "!"
                print(json.dumps(dict(seed=seed, task=i, field=j, old=old, **result),
                                 ensure_ascii=False), file=stream, flush=True)


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    for name in ("old", "new", "out"):
        parser.add_argument(name, type=Path)
    parser.add_argument("--diagnose", action="store_true")
    args = parser.parse_args()
    (diagnose if args.diagnose else run)(args)
