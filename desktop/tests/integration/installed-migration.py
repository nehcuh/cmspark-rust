"""Prepare only synthetic Companion files in a new disposable directory.

uv run --no-project python desktop/tests/integration/installed-migration.py <new-dir>
Import seed then mixed in a disposable desktop installation. Run again with
--repair, then choose 单项重试 for the third entry in mixed and 仅导入此项.
The new fourth entry must not arrive unless separately imported.
"""

import argparse
import json
from pathlib import Path

AT = "2026-12-24T11:20:05Z"
MARKER = ".p14-synthetic-fixture"
STAMP = "cmspark-synthetic-p14-rehearsal-v1"


def dump(path, obj):
    with path.open("x", encoding="utf-8") as f:
        json.dump(obj, f, ensure_ascii=False)


def header(key, title, trashed=False):
    result = {"id": key, "alias": title, "created_at": AT, "updated_at": AT}
    if trashed:
        result["trashed_at"] = AT
    return result


def conversation(folder, name, title, body, trashed=False):
    dump(
        folder / f"{name}.json",
        {
            "messages": [
                {
                    "id": f"{name}_1",
                    "role": "user",
                    "thread_id": name,
                    "content": body,
                    "created_at": AT,
                },
                {
                    "id": f"{name}_2",
                    "role": "assistant",
                    "thread_id": name,
                    "content": "已记录演示事项",
                    "created_at": AT,
                },
            ]
        },
    )
    return header(name, title, trashed)


def mixed_index(fixed):
    rows = [
        header("p14fresh", "青松清单 P14"),
        header("p14prior", "旧版白帆 P14"),
        header("p14restore", "恢复行程 P14", not fixed),
    ]
    if fixed:
        rows.append(header("p14extra", "未选活动 P14"))
    return {"threads": rows}


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("destination", type=Path)
    parser.add_argument("--repair", action="store_true")
    args = parser.parse_args()
    root = args.destination.resolve()
    marker = root / MARKER
    folder = root / "mixed" / "threads"
    index = folder / "index.json"
    if args.repair:
        assert marker.read_text(encoding="utf-8") == STAMP
        assert index.resolve() == index and not index.is_symlink()
        assert json.loads(index.read_text(encoding="utf-8")) == mixed_index(False)
        conversation(folder, "p14extra", "未选活动 P14", "本轮不得同时导入")
        replacement = folder / "index-prepared.tmp"
        dump(replacement, mixed_index(True))
        replacement.replace(index)
        print("Restored #3 and added unselected #4 to synthetic source only.")
        return
    root.mkdir(exist_ok=False)
    marker.write_text(STAMP, encoding="utf-8")
    seed = root / "seed" / "threads"
    seed.mkdir(parents=True)
    folder.mkdir(parents=True)
    row = conversation(seed, "p14prior", "白帆原件 P14", "保留本机版本")
    dump(seed / "index.json", {"threads": [row]})
    conversation(folder, "p14fresh", "青松清单 P14", "仅供合成验收")
    conversation(folder, "p14prior", "旧版白帆 P14", "不要覆盖原件")
    conversation(folder, "p14restore", "恢复行程 P14", "还原之后仅导入本场")
    dump(index, mixed_index(False))
    print("Select seed, then mixed, in the isolated installed app.")


if __name__ == "__main__":
    main()
