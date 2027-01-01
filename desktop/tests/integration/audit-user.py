"""Blind simulated review. Run with uv run --no-project python audit-user.py DIR SEAT ACTION.
Prepare using seat 0 and 'prepare'. For seats 1..3: next, read 1 [2], edit, finish.
Send a JSON object on stdin for finish, e.g. {} to accept the whole batch unchanged.
"""

import json
import random
import secrets
import sys
import time
from pathlib import Path

sys.stdin.reconfigure(encoding="utf-8-sig")
sys.stdout.reconfigure(encoding="utf-8")
folder, seat, action, *args = sys.argv[1:]
folder = Path(folder)
seat = int(seat)
progress = folder / f"review-{seat}.json"


def save(path, data):
    temp = path.with_suffix(".tmp")
    temp.write_text(json.dumps(data, ensure_ascii=False, indent=2), encoding="utf8")
    temp.replace(path)


def cases():
    rows = [
        json.loads(row)
        for row in (folder / "runs.jsonl").read_text(encoding="utf8").splitlines()
    ]
    rows = [r for r in rows if not r["probe"] and r["round"]]
    assert len(rows) == 18
    group = rows[0]["id"][0].lower()
    group = {"a": "aa", "b": "ab"}.get(group, group)
    assert group in ("x", "y", "z", "aa", "ab")
    path = (
        Path(__file__).resolve().parents[3] / f"docs/design/p22-{group}-materials.json"
    )
    specs = {spec["id"]: spec for spec in json.loads(path.read_text(encoding="utf8"))}
    return rows, specs


def prepare():
    rows, specs = cases()
    assert not seat
    key = {}
    for i in range(1, 4):
        path = folder / f"review-{i}.json"
        assert not path.exists()
        queue = []
        for idx, row in enumerate(rows):
            if row["arm"] != "DSI"[(i + int(row["id"][1]) + row["round"]) % 3]:
                continue
            spec = specs[row["id"]]
            code = secrets.token_hex(4)
            key[code] = idx
            items = []
            for doc, item in zip(spec["docs"], row["items"], strict=True):
                items.append(
                    {
                        "title": doc["title"],
                        "question": doc["question"],
                        "answer": item["answer"],
                        "quote": item["quote"],
                        "incomplete": item["status"] != "done",
                        "doubts": [
                            x for x in item["findings"] if x["verdict"] != "supports"
                        ],
                        "text": doc["text"],
                    }
                )
            queue.append(
                {"code": code, "goal": spec["goal"], "items": items, "reads": []}
            )
        assert len(queue) == 6
        random.SystemRandom().shuffle(queue)
        save(path, queue)
    assert len(set(key.values())) == 18
    save(folder / "receipt-key.json", key)


def review():
    assert seat in (1, 2, 3)
    queue = json.loads(progress.read_text(encoding="utf8"))
    for pos, batch in enumerate(queue):
        if "end" in batch:
            continue
        now = time.time_ns()
        if action == "next" or "start" not in batch:
            batch.setdefault("start", now)
            print(f"第 {pos + 1} 批", batch["code"], batch["goal"])
            for n, doc in enumerate(batch["items"], 1):
                print(
                    n,
                    json.dumps(
                        {k: v for k, v in doc.items() if k != "text"},
                        ensure_ascii=False,
                    ),
                )
        elif action == "read":
            assert args
            for index in map(int, args):
                assert index in (1, 2)
                batch["reads"].append(index)
                print(index, batch["items"][index - 1]["text"])
        elif action == "edit":
            batch.setdefault("edit", now)
            print("请提交改动。")
        elif action == "finish":
            change = json.load(sys.stdin)
            assert isinstance(change, dict)
            for key, item in change.items():
                assert key in ("1", "2") and set(item) == {"answer", "quote"}
                assert all(isinstance(v, str) for v in item.values())
            assert not change or "edit" in batch
            batch.update(end=now, change=change)
            save(progress, queue)
            continue
        else:
            raise ValueError(action)
        save(progress, queue)
        break
    else:
        print("六批均已提交。")


if __name__ == "__main__":
    prepare() if action == "prepare" else review()
