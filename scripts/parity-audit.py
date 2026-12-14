"""Compare two local source trees. No network, git metadata or user data required.

Usage: uv run --no-project python scripts/parity-audit.py --legacy ../cmspark --check
"""
from __future__ import annotations

import argparse
from collections import Counter
import hashlib
import json
from pathlib import Path
import re
import sys

ROOT = Path(__file__).resolve().parents[1]
REPORT = ROOT / "docs/parity/coverage.md"
START, END = "<!-- audit:start -->", "<!-- audit:end -->"
STATUSES = ("已实现", "部分实现", "未实现", "待验收", "不再迁移")
STRINGS = re.compile(r"""["']([a-zA-Z_][\w.-]{1,80})["']""")


def require(condition, message):
    if not condition:
        raise ValueError(message)


def read(path):
    return path.read_text(encoding="utf-8")


def part(text, start, end):
    require(start in text and end in text.split(start, 1)[1], f"找不到定义范围 {start} … {end}")
    return text.split(start, 1)[1].split(end, 1)[0]


def old_tools(src):
    """Mirror getToolDefinitions including injection, before per-thread filtering."""
    load = read(src / "bridge/tool-definitions.ts")
    require("getToolDefinitions(os.platform())" in read(src / "llm/adapter.ts"), "请复核旧版模型工具入口")
    require("ensureBrowserDownloadTool(buildAllToolDefinitions())" in load, "旧版工具注入方式已变")
    names = {v["function"]["name"] for v in json.loads(read(src / "bridge/tool-definitions-catalog.json"))}
    inject = read(src / "bridge/tool-definitions-inject.ts")
    for module in ("bridge/_browser_download_tool_snippet", "skills/tool-definitions",
                   "business-evidence/tool-definitions", "code-review/tool-definitions"):
        require(module.removeprefix("bridge/") in inject, f"旧版注入来源已变 {module}")
        source = read(src / (module + ".ts"))
        found = set(re.findall(r'function:\s*\{\s*name:\s*"([a-z_]+)"', source))
        for group in re.findall(r'\.\.\.\[([^\]]+)\]\.map\(name =>', source):
            found.update(STRINGS.findall(group))
        require(found, f"未识别旧版工具 {module}")
        names.update(found)
    excluded = set(re.findall(r't\.function\.name\s*!==\s*"([a-z_]+)"', load))
    require("osascript_eval" in excluded, "旧版平台过滤已变")
    return names - excluded


def native_tools(src):
    """Read schema registration sites, never dispatch cases or test fixtures."""
    routes = read(src / "host/routes.rs")
    for caller in ("browser::tools()", "browser::local_tools()", "fleet::definitions()",
                   "plugins::mcp_tools(", "progress::definitions(", ".apps.tool(", ".workspace_read_tools("):
        require(caller in routes, f"工具装配入口已变 {caller}")
    names = set()
    for filename, start, end, prefix in (
        ("host/browser/tools.rs", "fn definitions()", ".into_iter()", ""),
        ("host/browser/library.rs", "const ALL:", "];", r"Read::\w+,\s*"),
        ("store/host_threads/reviews/catalog.rs", "const TOOLS:", "];", r"\w+,\s*"),
        ("host/fleet.rs", "const COMMANDS:", ".map(|(name", ""),
        ("host/plugins/mcp/catalog.rs", "fn definitions(", ".into_iter()", ""),
    ):
        zone = part(read(src / filename), start, end)
        fields = set(re.findall(r'\(\s*' + prefix + r'"([a-z_]+)"\s*,\s*"', zone))
        require(fields, f"未识别 Rust 工具 {filename}")
        names.update(fields)
    for filename, key, consumer, usage in (
        ("store/task_loop.rs", "PROPOSE_TOOL", "host/progress.rs", "PROPOSE"),
        ("store/task_loop.rs", "BLOCK_TOOL", "host/progress.rs", "BLOCK_TOOL"),
        ("store/task_loop.rs", "CONTRACT_TOOL", "host/progress.rs", "CONTRACT_TOOL"),
        ("host/plugins/workspace_read.rs", "LIST", "host/plugins/workspace_read.rs", "LIST"),
        ("host/plugins/workspace_read.rs", "FILE", "host/plugins/workspace_read.rs", "FILE"),
        ("host/plugins/mcp/catalog.rs", "DISCOVER", "host/plugins/mcp/catalog.rs", "DISCOVER"),
    ):
        text, usage_text = read(src / filename), read(src / consumer)
        found = re.search(r'const ' + key + r': &str = "([a-z_]+)";', text)
        require(found and key in usage_text and usage in usage_text.split("fn definitions(", 1)[-1],
                f"工具常量已变 {key}")
        names.add(found.group(1))
    launch = part(read(src / "host/apps.rs"), "fn tool(", "fn validate(")
    launch_names = re.findall(r'"name"\s*:\s*"([a-z_]+)"\s*,\s*"description"', launch)
    require(launch_names, "应用工具装配已变")
    return names.union(launch_names)


def literals(folder, suffixes):
    """A lexical shortlist. Dynamic names and placeholders need manual review."""
    names = set()
    for file in folder.rglob("*"):
        if file.suffix not in suffixes or file.stem in {"test", "tests"} or ".test." in file.name:
            continue
        if set(file.relative_to(folder).parts) & {"tests", "__tests__", "fixtures"} or file.is_symlink():
            continue
        text = re.sub(r"(?m)^\s*//[^\n]*", "", read(file))
        if file.suffix == ".rs":
            text = re.sub(r"(?ms)^#\[cfg\(test\)\]\s*mod\s+\w+\s*\{.*?^\}", "", text)
        names.update(STRINGS.findall(text))
    return names


def panel_cases(root):
    code = read(root / "chrome-extension/src/background/index.ts")
    return set(re.findall(r'''(?m)^\s*case\s+["']([\w.-]+)["']\s*:''',
                          code[code.index("function handleRuntimeMessage("):]))


def delta(before, after):
    require(before and after, "清单提取结果为空")
    return {"legacy": sorted(before), "native": sorted(after), "same": sorted(before & after),
            "legacy_only": sorted(before - after), "native_only": sorted(after - before)}


def compare(legacy):
    old_src, src = legacy / "companion/src", ROOT / "desktop/src"
    messages = delta(panel_cases(legacy), panel_cases(ROOT))
    ui = literals(legacy / "chrome-extension/src/sidepanel", {".ts", ".tsx"})
    comp = literals(old_src, {".ts"})
    host = literals(src, {".rs"})
    # getStatus only reads local service worker state and is never a host request.
    messages["review"] = sorted((set(messages["legacy"]) & ui & comp) - {"getStatus"} - host)
    return {"tools": delta(old_tools(old_src), native_tools(src)), "messages": messages}


def tasks(content):
    rows = {}
    for line in content.splitlines():
        if not line.startswith("|") or line.startswith(("| 编号", "| 核查对象", "| ---", "| 模型工具注册名", "| Chrome 后台消息分支")):
            continue
        fields = [cell.strip() for cell in line.strip("|").split("|")]
        require(len(fields) == 5 and all(fields), f"清单行缺字段 {fields[0]}")
        key, task, status, evidence, check = fields
        require(re.fullmatch("[A-Z][0-9]{2}", key) and key not in rows, f"编号有误或重复 {key}")
        require(status in STATUSES, f"未知状态 {key} {status}")
        links = re.findall(r"\]\((\.\./\.\./[^)#]+)(?:#[^)]*)?\)", evidence)
        require(links, f"缺少本仓库的证据路径 {key}")
        for link in links:
            path = (REPORT.parent / link).resolve()
            require(ROOT in path.parents and path.is_file(), f"证据路径无效 {key} {link}")
        rows[key] = {"task": task, "status": status, "evidence": evidence, "check": check}
    require(rows, "清单不能为空")
    return rows


def progress(rows):
    """Keep retired work in the historical total, outside implementation gaps."""
    statuses = Counter(row["status"] for row in rows.values())
    counts = {name: statuses[name] for name in STATUSES}
    return {"counts": counts, "gaps": counts["部分实现"] + counts["未实现"]}


def render(data):
    tool, msg = data["tools"], data["messages"]
    counts = data["progress"]["counts"]
    digest = hashlib.sha256(json.dumps([tool, msg], sort_keys=True).encode()).hexdigest()

    def names(values):
        return "、".join(chr(96) + name + chr(96) for name in values) or "无"

    return "\n".join([
        START,
        "",
        f"按用户任务共 **{sum(counts.values())} 项**，" + "，".join(f"{s} {counts[s]} 项" for s in STATUSES)
        + f"。当前仍有实现差异 {data['progress']['gaps']} 项，待验收与不再迁移的任务单列。",
        "",
        "| 核查对象 | TypeScript | Rust 仓库 | 同名 | 仅旧版 | 仅新版 |",
        "| --- | ---: | ---: | ---: | ---: | ---: |",
        *["| " + title + " | " + " | ".join(str(len(group[x])) for x in
            ("legacy", "native", "same", "legacy_only", "native_only")) + " |"
          for title, group in (("模型工具注册名", tool), ("Chrome 后台消息分支", msg))],
        "",
        f"- 仅旧版注册的工具有 {names(tool['legacy_only'])}。",
        f"- 仅新版登记的名称有 {names(tool['native_only'])}。",
        f"- 原有扩展后台分支中，新版缺少 {names(msg['legacy_only'])}。",
        f"- 新版扩展新增分支有 {names(msg['native_only'])}。",
        f"- 原侧栏、旧后台和扩展分支共同出现，但 Rust 未找到同名字符串的有 {len(msg['review'])} 条。"
        f"候选为 {names(msg['review'])}。",
        "",
        f"<!-- inventory-sha256: {digest} -->",
        END,
    ])


def self_test():
    row = "| A01 | 示例 | 已实现 | [参考](../../desktop/README.md) | 检查回执 |"
    example = "\n".join(row.replace("A01", f"A{i:02}").replace("已实现", label)
                        for i, label in enumerate(STATUSES, 1))
    mixed = progress(tasks(example))
    require(mixed["counts"]["不再迁移"] == 1 and sum(mixed["counts"].values()) == 5,
            "历史任务遗漏或重复")
    require(mixed["gaps"] == 2 and progress(tasks(row.replace("已实现", "不再迁移")))["gaps"] == 0,
            "验收和退出范围的任务不应计入实现差异")
    require(progress(tasks(row))["counts"]["未实现"] == 0, "零值分组缺失")
    require(delta({"a", "b"}, {"a", "c"})["legacy_only"] == ["b"], "差集有误")
    for invalid in ("", row + "\n" + row, row.replace("已实现", "猜测"),
                    row.replace("README.md", "_missing_"), row.replace("A01", "A0"),
                    row.replace("检查回执", ""), row.replace("检查回执", "断|开")):
        try:
            tasks(invalid)
        except ValueError:
            continue
        raise AssertionError("应当拒绝损坏的清单")
    sample = "## 01 · 入口"
    mapped = "| 01 | A01 | 部分 | 已核实 |"
    check_crosswalk(sample, mapped, {"A01"})
    for wrong in ("", mapped.replace("01 | A01", "02 | A01"), mapped + "\n" + mapped,
                  mapped.replace("A01", "D99")):
        try:
            check_crosswalk(sample, wrong, {"A01"})
        except ValueError:
            continue
        raise AssertionError("应当拒绝失效映射")
    print("清单反例通过")


def check_crosswalk(source, review, known):
    """Every independent finding needs a unique row and valid task links."""
    independent = re.findall(r"^## ([0-9]{2}) · ", source, re.M)
    pairs = re.findall(r"^\| ([0-9]{2}) \| ([A-Z0-9、]+) \| [^|\n]+ \| [^|\n]+ \|$", review, re.M)
    require(independent and len(set(independent)) == len(independent), "独立条目缺失或重复")
    require(independent == [i for i, _ in pairs], "交叉核对编号缺失、重复或顺序错误")
    for i, refs in pairs:
        require(all(ref in known for ref in refs.split("、")), f"交叉核对 {i} 存在无效任务编号")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--legacy", type=Path, default=ROOT.parent / "cmspark")
    group = parser.add_mutually_exclusive_group()
    for flag in ("check", "write", "json", "html", "self-test"):
        group.add_argument("--" + flag, action="store_true")
    args = parser.parse_args()
    if args.self_test:
        self_test()
        return
    data = compare(args.legacy)
    content = read(REPORT)
    data["tasks"] = tasks(content)
    data["progress"] = progress(data["tasks"])
    check_crosswalk(read(REPORT.with_name("agy.md")),
                    read(REPORT.with_name("checklist.md")), data["tasks"])
    summary = render(data)
    if args.html:
        review = [line.strip("|").strip().split(" | ") for line in
                  read(REPORT.with_name("checklist.md")).splitlines()
                  if re.match(r"^\| [0-9]{2} \|", line)]
        groups = dict(re.findall(r"^## ([A-Z]) · (.+)$", content, re.M))
        require(all(k[0] in groups for k in data["tasks"]), "未命名的模块")
        export = {"tasks": data["tasks"], "groups": groups, "review": review, "progress": data["progress"]}
        payload = json.dumps(export, ensure_ascii=False).replace("<", "\\u003c")
        template = read(Path(__file__).with_name("parity-report.html"))
        require(template.count("__AUDIT_JSON__") == 1, "报告模板不完整")
        print(template.replace("__AUDIT_JSON__", payload))
        return
    if args.json:
        print(json.dumps(data, ensure_ascii=False, indent=2))
        return
    if args.check or args.write:
        require(content.count(START) == content.count(END) == 1, "统计锚点缺失或重复")
        before, rest = content.split(START)
        existing, after = rest.split(END)
        if args.write:
            REPORT.write_text(before + summary + after, encoding="utf-8")
        else:
            require(START + existing + END == summary, "统计已过期，请人工复核变更后运行 --write")
    print(summary)


if __name__ == "__main__":
    try:
        main()
    except (OSError, ValueError, KeyError) as problem:
        sys.exit(str(problem))
