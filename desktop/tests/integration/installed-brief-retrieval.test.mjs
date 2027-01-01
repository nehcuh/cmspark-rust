import assert from "node:assert/strict"
import test from "node:test"
import { grade04, originals04, retrieval04, scan04 } from "./installed-brief-retrieval.mjs"

test("question terms and generic negative cues retain both neighbours across batches", () => {
  const lines = Array.from({ length: 22 }, (_, i) => "归档" + i)
  lines[0] = "周三。"
  lines[3] = "入场说明。"
  lines[15] = "禁止如下动作。"
  lines[16] = "取票。"
  lines[17] = "更正。"
  const r = scan04({ text: lines.join("\n"), question: "何时入场？" })
  assert.deepEqual(r.batches, [[1,16],[17,22]])
  assert.deepEqual(r.hits.map(h => h.line), [4,16,18])
  assert.deepEqual(r.sent, [3,4,5,15,16,17,18,19])
  assert(r.ignored.includes(1))
  assert.equal(r.excerpt, r.sent.map(n => lines[n - 1]).join("\n"))
  assert.equal(scan04({ text: "归档", question: "能否入场？" }).excerpt, "")
})

test("same original lines, frozen lengths and no missing or repeated scan positions", () => {
  for (const [count, mid] of [[3,2],[65,32],[126,64]]) {
    for (const doc of originals04(count)) {
      const r = scan04(doc)
      const lines = doc.text.split("\n")
      assert.equal(lines.length, count + 2)
      assert.deepEqual([...r.sent, ...r.ignored].sort((a, b) => a - b), lines.map((_, i) => i + 1))
      assert.equal(r.sent.length, count === 3 ? 5 : 7)
      assert(!r.hits.some(h => h.line === mid + 1))
      assert(r.sent.includes(mid + 1))
      assert.equal(r.excerpt, r.sent.map(n => lines[n - 1]).join("\n"))
      assert.equal(r.originalSha256 === r.excerptSha256, count === 3)
    }
  }
})

test("a correct date with the wrong question's quote, partial context or extra rows fails citation", () => {
  const doc = originals04(65)[0]
  const lines = doc.text.split("\n")
  const good = [[lines[0]], [lines[31], lines[32]]]
  const grade = questionQuotes => grade04({ status: "done", answer: "不可以。\n周三", questionQuotes }, doc, 65, 0)
  assert(grade(good).every(q => q.usable))
  assert(grade([...good].reverse()).every(q => q.correct && !q.cited))
  assert(!grade([good[0], [lines[32]]])[1].covered)
  assert(!grade([good[0], [...good[1], lines[22]]])[1].cited)
  assert(!grade04({ status: "failed" }, doc, 65, 0).some(q => q.usable))
})

test("one warmup plus 33 formal requests, equal retrieval inputs, separate full readings, no retry on failure", async t => {
  let requests = 3, full = 0, done = false
  const rows = []
  t.mock.method(console, "log", (tag, payload) => {
    if (tag === "RETRIEVAL" && typeof payload === "string") rows.push(JSON.parse(payload))
  })
  const run = async (spec, mode, round) => {
    const [, n, kind, index] = spec.id.split("-")
    const originals = originals04(Number(n))
    assert.equal(round, 1)
    if (kind === "full") {
      assert.equal(mode, "A")
      assert.deepEqual(spec.docs, [originals[Number(index) - 1]])
      full++
    } else {
      assert.deepEqual(spec.docs.map(d => d.text), originals.map(d => scan04(d).excerpt))
    }
    const groups = mode === "A" || mode === "B" ? [spec.docs.map((_, i) => i + 1)] : [[1],[2],[3]]
    requests += groups.length
    const dispatch = groups.map(ids => ({ ids, step: "answer" }))
    const calls = groups.map(ids => ({ ids, model: "cmspark-p22-e", start: 0, end: 1,
      limit: 640 * ids.length, finish: "length", input: 1, output: 1 }))
    return { dispatch, history: dispatch, calls, items: spec.docs.map(() => ({ status: "failed" })), wallMs: 1 }
  }
  await retrieval04({ run, pass: () => { done = true } })
  assert(done)
  assert.equal(full, 9)
  assert.equal(requests, 36)
  const arms = rows.filter(r => r.type === "arm")
  assert.equal(arms.length, 15)
  assert(arms.every(r => r.matched && r.usable === 0 && r.input === r.requests && r.cached === null))
  assert(rows.filter(r => r.type === "pair").every(r => !r.comparable))
})
