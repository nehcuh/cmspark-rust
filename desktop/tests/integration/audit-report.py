import json
import statistics as st
import sys
from pathlib import Path

folder = Path(sys.argv[1])


def read(fn):
    return json.loads((folder / fn).read_text(encoding="utf8"))


rows = read("mapping.json")
a, b = read("a.json"), read("b.json")
assert set(a) == set(b) == {d["code"] for d in read("blind.json")}


def ok(code):
    return all(g[code]["ok"] for g in (a, b))


def part(r):
    return r["id"] + str(r["round"]) + r["arm"]


def items(rows):
    return [i for r in rows for i in r["items"]]


def calls(rows):
    return [c for r in rows for c in r["calls"] if not c["mock"]]


def tok(rows):
    return sum(c["input"] + c["output"] for c in calls(rows))


def med(data, key):
    return st.median(key(r) for r in data)


def check(r):
    return r["check"] + r["edit"]


def wall(r):
    return r["wall"] / 1000


def score(items, ver="pre"):
    return sum(ok(i[ver]) for i in items)


def cov(items, ver="pre"):
    return "、".join(
        "/".join(str(sum(g[i[ver]][f] for i in items)) for f in ("traced", "claims"))
        for g in [a, b]
    )


def metric(items, ver="pre"):
    return "/".join(
        str(sum(max(g[i[ver]][k] for g in [a, b]) for i in items))
        for k in ["missing", "wrong", "critical"]
    )


def voted(items):
    votes = [v for it in items for v in it["votes"]]
    return f"{sum(ok(v) for v in votes)}/{len(votes)}"


def issues(items):
    return sum(f["verdict"] != "supports" for i in items for f in i["findings"])


def full(rows, k):
    return sum(score(r["items"], k) == 2 for r in rows)


def results():
    print(
        "| 方式 | 初答通过件、批 | 完成件 | 核查合格句 | 追溯甲、乙 | 漏/错/重 | 采用件、批 | 采用追溯甲、乙 | 采用漏/错/重 |"
    )
    print("|---|---|---|---|---|---|---|---|---|")
    for arm in "DSI":
        rr = [r for r in rows[:18] if r["arm"] == arm]
        tt = items(rr)
        print(
            f"| {arm} | {score(tt)}、{full(rr, 'pre')} | {sum(i['status'] == 'done' for i in tt)} | {voted(tt)} | {cov(tt)} | {metric(tt)} | {score(tt, 'post')}、{full(rr, 'post')} | {cov(tt, 'post')} | {metric(tt, 'post')} |"
        )
    print()
    print(
        "| 方式 | 调用 | token | 等待秒 | 调阅 | 改动件 | 改好/改坏 | 查证秒 | 改稿秒 | 查改合计秒 | 含等待秒 |"
    )
    print("|---|---|---|---|---|---|---|---|---|---|---|")
    for arm in "DSI":
        rr = [r for r in rows[:18] if r["arm"] == arm]
        tt = items(rr)
        good = sum(not ok(i["pre"]) and ok(i["post"]) for i in tt)
        bad = sum(ok(i["pre"]) and not ok(i["post"]) for i in tt)
        print(
            f"| {arm} | {len(calls(rr))} | {tok(rr):,} | {med(rr, wall):.3f} | {sum(r['reads'] for r in rr)} | {sum(r['changes'] for r in rr)} | {good}/{bad} | {med(rr, lambda r: r['check']):.3f} | {med(rr, lambda r: r['edit']):.3f} | {med(rr, check):.3f} | {med(rr, lambda r: check(r) + wall(r)):.3f} |"
        )
    print()
    print(
        "| 固定稿 | 方式 | 判对 | 含理由定位合格 | 支持/反驳/缺证/未完 | 调用 | token |"
    )
    print("|---|---|---|---|---|---|---|")
    for probe, expected in [
        ("wrong", "contradicts"),
        ("correct", "supports"),
        ("unknown", "unknown"),
    ]:
        for arm in "SI":
            rr = [r for r in rows if r["arm"] == arm and r["probe"] == probe]
            tt = items(rr)
            seq = [i["findings"][0]["verdict"] if i["votes"] else "-" for i in tt]
            cc = "/".join(
                str(seq.count(v)) for v in ["supports", "contradicts", "unknown", "-"]
            )
            print(
                f"| {probe} | {arm} | {seq.count(expected)}/6 | {sum(ok(v) for i in tt for v in i['votes'])}/6 | {cc} | {len(calls(rr))} | {tok(rr):,} |"
            )
    print()
    print(
        "| 题、轮、组 | 初答→采用件 | 未完件号 | 追溯甲、乙 | 漏/错/重 | 疑点 | 调用 | token | 等待秒 | 调阅 | 修改 | 查证秒 | 改稿秒 |"
    )
    print("|---|---|---|---|---|---|---|---|---|---|---|---|---|")
    for r in rows[:18]:
        tt = r["items"]
        unfinished = (
            "、".join(str(k + 1) for k, i in enumerate(tt) if i["status"] != "done")
            or "无"
        )
        print(
            f"| {part(r)} | {score(tt)}→{score(tt, 'post')} | {unfinished} | {cov(tt)} | {metric(tt)} | {issues(tt)} | {len(calls([r]))} | {tok([r]):,} | {wall(r):.3f} | {r['reads']} | {r['changes']} | {r['check']:.3f} | {r['edit']:.3f} |"
        )
    print()
    print("| 题与方式 | 固定稿 | 逐件判定 | 逐件合格 | 调用 | token | 等待秒 |")
    print("|---|---|---|---|---|---|---|")
    for r in rows[18:]:
        seq = "、".join(
            {"supports": "支持", "contradicts": "反驳", "unknown": "缺证"}[
                i["findings"][0]["verdict"]
            ]
            if i["votes"]
            else "未完"
            for i in r["items"]
        )
        passed = "、".join(
            "是" if i["votes"] and all(ok(v) for v in i["votes"]) else "否"
            for i in r["items"]
        )
        print(
            f"| {r['id'] + r['arm']} | {r['probe']} | {seq} | {passed} | {len(calls([r]))} | {tok([r]):,} | {wall(r):.3f} |"
        )


def triage():
    """Post-grading: what would be missed if only visible doubts were read?"""

    def bucket(item):
        if item["status"] != "done":
            return "未完成"
        if any(f["verdict"] != "supports" for f in item["findings"]):
            return "有疑点"
        return "无疑点"

    print()
    print("| 组 | 界面状态 | 件数 | 初答不合格 | 实改件 | 改后不合格 |")
    print("|---|---|---|---|---|---|")
    for arm in "SI":
        tt = items([r for r in rows if not r["probe"] and r["arm"] == arm])
        for label in ("无疑点", "有疑点", "未完成"):
            subset = [i for i in tt if bucket(i) == label]
            size = len(subset)
            changed = sum(i["pre"] != i["post"] for i in subset)
            print(
                f"| {arm} | {label} | {size} | {size - score(subset)} | {changed} | {size - score(subset, 'post')} |"
            )


if __name__ == "__main__":
    results()
    if "--triage" in sys.argv:
        triage()
