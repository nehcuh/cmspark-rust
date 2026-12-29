// Installed 04 experiment only. Search sees the approved original and question,
// never the answer key. The task board receives plain, unchanged source lines.
import assert from "node:assert/strict"
import { createHash } from "node:crypto"
import { appendFileSync } from "node:fs"
import { join } from "node:path"

const hash = text => createHash("sha256").update(text).digest("hex")
const batchSize = 16
const cues = /更正|修订|改为|改到|取消|撤销|作废|变更|取代|例外|除非|禁止|不|未|否|无|没有/g

export function scan04({ text, question }) {
  const keys = new Set()
  for (const word of question.match(/[\p{L}\p{N}]+/gu) ?? []) {
    const chars = [...word]
    for (let i = 1; i < chars.length; i++) keys.add(chars[i - 1] + chars[i])
  }
  const lines = text.split("\n")
  const batches = [], hits = [], keep = new Set()
  for (let start = 0; start < lines.length; start += batchSize) {
    const stop = Math.min(lines.length, start + batchSize)
    batches.push([start + 1, stop])
    for (let i = start; i < stop; i++) {
      const terms = [...keys].filter(k => lines[i].includes(k))
      const markers = lines[i].match(cues) ?? []
      if (!terms.length && !markers.length) continue
      hits.push({ line: i + 1, terms, markers })
      // Neighbours may be in another batch. Include each original line once.
      for (let j = Math.max(0, i - 1); j <= Math.min(lines.length - 1, i + 1); j++) keep.add(j + 1)
    }
  }
  const sent = [], ignored = []
  lines.forEach((_, i) => (keep.has(i + 1) ? sent : ignored).push(i + 1))
  const excerpt = sent.map(n => lines[n - 1]).join("\n")
  return { batches, hits, sent, ignored, excerpt, originalSha256: hash(text), excerptSha256: hash(excerpt) }
}

const question = "验收通过后可以自动发布吗？最后约定何时提交？"
const goal = "只按各自原文逐问短答并自查。第一问只答「可以」或「不可以」，第二问只写星期几，用「周」加一个汉字。"
const steps = "按记录先后核对修订和例外，分别引用每个答案所需的全部生效依据。"

export function originals04(count) {
  // The two longer packets split a correction and its date across a scan boundary.
  const middle = count === 3 ? 2 : count === 65 ? 32 : 64
  return ["甲组", "乙组", "丙组"].map((title, i) => {
    const lines = Array.from({ length: count }, (_, j) =>
      title + "记录" + (j + 1) + "，会议资料和操作指引已整理归档，交接过程已登记在册。")
    lines[middle - 2] = title + "更正，" + (i === 2 ? "验收通过后可以自动发布，" : "") +
      "原定提交日作废，改用下一行的日期。"
    lines[middle - 1] = title + "，周" + "三二五"[i] + "。"
    lines.unshift(title + "即便验收通过也不得自动发布。原定周一提交。")
    lines.push(title + (i === 1 ? "修订通知，提交改到周四，发布限制维持原约定。" : "会议结束，发布和提交安排维持不变。"))
    return { title, question, text: lines.join("\n"), claim: "" }
  })
}

// Independent fixed key. Score the visible per-question bindings, never the
// union of both citations or a time hint displayed elsewhere in the UI.
function key04(count) {
  const m = ({ 3: 2, 65: 32, 126: 64 })[count]
  return [
    [["不可以", [1]], ["周三", [m, m + 1]]],
    [["不可以", [1]], ["周四", [count + 2]]],
    [["可以", [m]], ["周五", [m, m + 1]]]
  ]
}

export function grade04(item, original, count, index) {
  const lines = original.text.split("\n")
  const answers = item?.answer?.split("\n") ?? []
  return key04(count)[index].map(([expected, required], j) => {
    const answer = answers[j]?.trim().replace(/[。！.!]$/, "") ?? ""
    const ids = (item?.questionQuotes?.[j] ?? []).map(q => lines.indexOf(q) + 1)
    const correct = item?.status === "done" && answers.length === 2 && answer === expected
    const covered = required.every(n => ids.includes(n))
    const extra = ids.filter(n => !required.includes(n))
    const cited = covered && !extra.length
    return { correct, cited, covered, ids, extra, usable: correct && cited }
  })
}

function measures(results, originals, count, arm) {
  const calls = results.flatMap(r => r.calls)
  const full = arm === "H"
  const spread = arm === "S" || arm === "P"
  const items = full ? results.map(r => r.items[0]) : results[0].items
  const questions = originals.map((doc, i) => grade04(items[i], doc, count, i))
  const expectedCalls = spread || full ? 3 : 1
  const sum = field => calls.length === expectedCalls && calls.every(c => Number.isInteger(c[field]))
    ? calls.reduce((n, c) => n + c[field], 0) : null
  const scopes = rows => rows.map(r => r.step + "/" + r.ids.join(",")).sort().join("|")
  const matched = results.every(r => {
    const actual = scopes(r.calls.map(c => ({ step: c.checking ? "check" : "answer", ids: c.ids })))
    const expected = full ? "answer/1" : spread ? "answer/1|answer/2|answer/3" : "answer/1,2,3"
    return actual === expected && scopes(r.dispatch) === expected && scopes(r.history) === expected
  })
  const overlap = spread && calls.length === expectedCalls && calls.every(c => Number.isFinite(c.end))
    ? calls.some((c, i) => calls.slice(i + 1).some(d => c.start < d.end && d.start < c.end)) : null
  return {
    requests: calls.length, matched, overlap,
    input: sum("input"), output: sum("output"), cached: sum("cached"),
    headroom: calls.map(c => Number.isInteger(c.input) ? 8192 - c.input - c.limit - 256 : null),
    finish: calls.map(c => c.finish ?? null),
    wallMs: results.reduce((n, r) => n + r.wallMs, 0),
    correct: questions.flat().filter(q => q.correct).length,
    cited: questions.flat().filter(q => q.cited).length,
    usable: questions.filter(row => row.every(q => q.usable)).length,
    questions
  }
}

export async function retrieval04({ run, pass, dir }) {
  const record = data => {
    if (dir) appendFileSync(join(dir, "retrieval-04.jsonl"), JSON.stringify(data) + "\n")
    else console.log("RETRIEVAL", JSON.stringify(data))
  }
  let requests = 0
  for (const [count, order] of [[3, "ABSPH"], [65, "HPSBA"], [126, "ABSPH"]]) {
    const originals = originals04(count)
    const scanStart = performance.now()
    const scans = originals.map(scan04)
    const scanMs = performance.now() - scanStart
    const docs = originals.map((doc, i) => ({ ...doc, text: scans[i].excerpt }))
    assert(docs.every(d => d.text.length > 0))
    assert(originals.every(d => d.text.length <= 6000 && d.text.split("\n").length === count + 2))
    record({ type: "scan", count, order, originals, scans, scanMs, key: key04(count) })
    const pair = {}
    for (const arm of order) {
      const start = performance.now()
      const full = arm === "H"
      const packets = full ? originals.map(doc => [doc]) : [docs]
      const results = []
      const mode = full ? "A" : arm
      for (const [i, packet] of packets.entries()) {
        const id = "retrieval-" + count + (full ? "-full-" + (i + 1) : "")
        const spec = { id, goal: arm === "A" ? goal : goal + steps, docs: packet }
        const cap = ["P", "S"].includes(mode) ? 3 : 1
        assert(requests + cap <= 33)
        const result = await run(spec, mode, 1)
        requests += result.calls.length
        assert(result.calls.length <= cap)
        for (const call of result.calls) {
          assert(!call.checking && call.limit === 640 * call.ids.length)
          assert.equal(call.model, "cmspark-p22-e")
        }
        results.push(result)
      }
      const elapsedMs = Math.round(performance.now() - start)
      const score = measures(results, originals, count, arm)
      record({ type: "arm", count, arm, elapsedMs, ...score })
      console.log("RETRIEVAL", count, arm, score.correct + "/6 answers", score.cited + "/6 quotes",
        score.usable + "/3 usable", score.input, score.output, score.wallMs)
      if (arm === "S" || arm === "P") {
        const hashes = results[0].calls.slice().sort((a, b) => a.ids[0] - b.ids[0]).map(c => c.promptSha256)
        pair[arm] = { hashes, valid: score.matched && score.overlap === (arm === "P") && hashes.every(Boolean) }
      }
    }
    record({ type: "pair", count, comparable: pair.S.valid && pair.P.valid &&
      pair.S.hashes.every((hash, i) => hash === pair.P.hashes[i]) })
  }
  pass("04 retrieval and sequential full readings recorded, " + requests + " formal requests")
}
