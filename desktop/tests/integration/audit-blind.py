"""Mix both versions before grading. Keep identifiers and timing separate."""

import json
import random
import secrets
import sys
from pathlib import Path

folder = Path(sys.argv[1])


def read(filename):
    return json.loads((folder / filename).read_text(encoding="utf8"))


def save(filename, value):
    with (folder / filename).open("x", encoding="utf8") as f:
        json.dump(value, f, ensure_ascii=False, indent=2)


ids = {}


def label(case, n, **fields):
    data = json.dumps(
        dict(case=case, n=n, **fields), ensure_ascii=False, sort_keys=True
    )
    if data not in ids:
        ids[data] = secrets.token_hex(3)
    return ids[data]


key = read("receipt-key.json")
edits = {}
for i in range(1, 4):
    for batch in read(f"review-{i}.json"):
        start = batch["start"]
        end = batch["end"]
        edit = batch.get("edit", end)
        idx = key[batch["code"]]
        assert start <= edit <= end and idx not in edits
        edits[idx] = {
            "check": (edit - start) / 1e9,
            "edit": (end - edit) / 1e9,
            "reads": len(batch["reads"]),
            "change": batch["change"],
            "seat": i,
        }
rows = [
    json.loads(s)
    for s in (folder / "runs.jsonl").read_text(encoding="utf8").splitlines()
]
rows = [r for r in rows if r["round"]]
assert len(rows) == 36 and len(edits) == 18
for i, row in enumerate(rows):
    assert (i < 18) == (not row["probe"])
    changes = {}
    if i in edits:
        changes = edits[i].pop("change")
        row.update(edits[i], changes=len(changes))
    for n, item in enumerate(row["items"], 1):
        if not row["probe"]:
            answer = {"answer": item["answer"], "quote": item["quote"]}
            item["pre"] = label(row["id"], n, **answer)
            item["post"] = label(row["id"], n, **changes.get(str(n), answer))
        item["votes"] = [label(row["id"], n, **v) for v in item["findings"]]
assert len(set(ids.values())) == len(ids)
blind = [dict(code=value, **json.loads(data)) for data, value in ids.items()]
random.SystemRandom().shuffle(blind)
save("blind.json", blind)
save("mapping.json", rows)
print(len(blind), "anonymous records")
