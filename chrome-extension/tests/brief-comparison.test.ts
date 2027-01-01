import test from "node:test"
import assert from "node:assert/strict"
import React from "react"
import { renderToStaticMarkup } from "react-dom/server"
import { BriefComparison } from "../src/sidepanel/components/BriefComparison"
import { comparisonText } from "../src/sidepanel/utils/brief-comparison"
import type { Run } from "../src/sidepanel/utils/brief-delivery"

const claim = "唯一期限 | 项目A | 2026-12-31"
const revised = "唯一期限 | 项目A | 2027-01-02"
function receipt(...texts: string[]): Run {
  return {
    run_id: "new", receiver: "local", elapsed_ms: 0, running: false, versions: texts.map(() => 1),
    brief: { goal: "核对期限", review: "independent", mode: "parallel",
      docs: texts.map((text, i) => ({ title: "材料" + i, question: "", text, claim })) },
    items: texts.map((quote, i) => ({
      status: "done", answer: { answer: "见原文", quote }, elapsed_ms: 0, error: "",
      check: { verdict: i ? "contradicts" : "supports", reason: "见本件", quote },
    })),
  }
}

function html(run: Run) {
  return renderToStaticMarkup(React.createElement(BriefComparison, { run }))
}

test("a unique dated line on each current source can establish a conflict independently of the model verdicts", () => {
  const run = receipt(claim, revised)
  run.items[1].check!.verdict = "supports"
  run.brief.docs[1].text = "唯一期限 | 项目B | 2028-02-29\r\n" + revised + "\r\n"
  run.versions![1] = 3
  assert.match(html(run), /data-testid="brief-comparison-0" data-kind="conflict"/)
  for (const result of [html(run), comparisonText(run)]) {
    assert.match(result, /两份依据冲突/)
    assert.match(result, /材料1.*第 3 版.*第 2 行/)
    assert.match(result, /2027-01-02/)
    assert.doesNotMatch(result, /项目B/)
  }
  run.brief.docs[1].text = claim + "\n唯一期限 | 项目B | 2028-02-29"
  run.versions![1] = 4
  // A stale quote must not survive a version change.
  assert.doesNotMatch(comparisonText(run), /2027-01-02|两份依据冲突/)
  assert.match(html(run), /data-kind="incomplete"/)
  run.items[1].check!.quote = claim
  assert.match(html(run), /data-kind="compared"/)
  assert.match(comparisonText(run), /第 4 版/)
})

test("opposing model checks alone do not establish a conflict", () => {
  for (const text of [
    "上线期限是明天", "唯一期限 | 项目B | 2027-01-02", "唯一期限 | 未定 | 2027-01-02",
    "唯一期限 | 项目A | 待定", "唯一期限 | 项目A | 2027-02-29", "唯一期限 | 项目A | 2028-04-31",
    "唯一期限 | 项目A | 0000-01-01", "预计" + revised, revised + "（待确认）",
    revised + "\n" + revised, revised + "\n" + claim, "旧版如下\n" + revised,
  ]) {
    const run = receipt(claim, text)
    run.items[1].check!.quote = text.includes(revised) ? revised : text
    assert.match(html(run), /data-kind="disagreement"/, text)
    assert.doesNotMatch(comparisonText(run), /两份依据冲突/, text)
  }
  const run = receipt(claim, revised)
  run.items[0].check!.quote = "2026-12-31"
  assert.match(html(run), /data-kind="disagreement"/)
  run.items[0].check!.quote = claim
  run.versions = undefined
  assert.match(html(run), /版本未记录/)
  assert.match(html(run), /data-kind="disagreement"/)
  run.versions = [1, 1]
  run.brief.docs[1].text += "\n第二行"
  run.items[1].check!.quote = run.brief.docs[1].text
  assert.match(html(run), /data-kind="incomplete"/)
  assert.doesNotMatch(comparisonText(run), /第 0 行|第二行/)
  run.items[1].check!.quote = revised
  run.brief.docs[1].text = revised
  run.brief.docs.forEach(d => { d.claim = "项目A已获批" })
  assert.match(html(run), /data-kind="disagreement"/)
})

test("group only equal nonempty claims, remove withdrawn material and do not infer agreement from missing evidence", () => {
  const run = receipt(claim, revised, "第三份无日期", "另一项")
  run.brief.docs[2].claim = "  " + claim + " "
  run.brief.docs[3].claim = "另一项"
  run.items[2].check = { verdict: "unknown", reason: "缺日期", quote: "" }
  assert.match(comparisonText(run), /两份依据冲突/)
  assert.match(comparisonText(run), /尚未查到/)
  assert.doesNotMatch(comparisonText(run), /另一项|一致/)
  for (const status of ["checking", "waiting", "stopped", "failed"] as const) {
    run.items[1].status = status
    assert.match(html(run), /data-kind="incomplete"/)
    assert.doesNotMatch(comparisonText(run), /两份依据冲突|2027-01-02|一致/)
  }
  run.items[1].status = "withdrawn"
  assert.doesNotMatch(html(run), /材料1|2027-01-02/)
  run.brief.docs[2].claim = ""
  run.brief.docs[3].claim = "  "
  assert.equal(html(run), "")
  assert.equal(comparisonText(run), "")
})
