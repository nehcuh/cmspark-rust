import test from "node:test"
import assert from "node:assert/strict"
import { execFileSync } from "node:child_process"
import { createHash } from "node:crypto"
import { schedule, ballots, score } from "./delivery-03.mjs"

test("03 frozen text matches the repository, S/P share inputs and order reverses", () => {
  assert.deepEqual(schedule.map(r => r.arm).join(""), "ABSPAAPSBA")
  const [a,b,s,p,n] = schedule.map(r => r.spec)
  assert.equal(a.goal + a.steps, b.goal)
  assert.deepEqual(a.docs, b.docs)
  assert.deepEqual(b, s)
  assert.deepEqual(s, p)
  assert.equal(n.docs.length, 1)
  for (const spec of [a,n]) for (const [i,src] of spec.sources.entries()) {
    const text = execFileSync("git", ["show", src.revision + ":" + src.path], { encoding: "utf8" })
      .split(/\r?\n/).slice(src.start_line - 1, src.end_line).join("\n")
    assert.equal(text, spec.docs[i].text)
    assert.equal(spec.docs[i].claim, "")
    assert.equal(createHash("sha256").update(text).digest("hex"), src.sha256)
  }
})

function sample() {
  const runs = schedule.map(({ spec, arm, round }) => {
    const ids = spec.docs.map((_, i) => i + 1)
    const groups = ["S","P"].includes(arm) ? ids.map(id => [id]) : [ids]
    const calls = groups.map((ids, i) => {
      const start = i * (arm === "P" ? 1 : 10)
      return { ids, checking: false, promptSha256: "hash" + i, start, end: start + 10,
        input: 70, output: 10, finish: "stop", limit: 640 * ids.length }
    })
    const items = spec.docs.map(doc => ({ status: "done", answer: doc.title, quote: doc.title }))
    const dispatch = groups.map(ids => ({ step: "answer", ids }))
    const history = dispatch.map(c => ({ ...c, outcome: "returned" }))
    return { id: spec.id, arm, round, calls, items, wallMs: 35,
      dispatch, history, visibleMs: spec.docs.map((_, i) => calls[i]?.end ?? calls[0].end) }
  })
  const { blind, key } = ballots(runs)
  const positive = Object.fromEntries(blind.map(({ code }) =>
    [code, { missing: 0, wrong: 0, cited: true, note: "" }]))
  return { runs, blind, key, positive }
}

test("03 ballot omits treatment and timing, validates exact run order and both votes", () => {
  const { runs, blind, key, positive } = sample()
  assert.equal(blind.length, 4)
  assert.deepEqual(Object.keys(blind[0]).sort(), ["answer","code","goal","question","quote","text","title"])
  assert.deepEqual(ballots(runs, key), { blind, key })
  assert.throws(() => ballots(runs.slice(1)))
  assert.throws(() => ballots(runs.toReversed()))
  assert.throws(() => score(runs, key, [positive, {}]))
  const other = structuredClone(positive)
  other[key[0].codes[0]].cited = false
  assert.throws(() => score(runs, key, [positive, other]))
  other[key[0].codes[0]].note = "引文无法定位"
  const result = score(runs, key, [positive, other])
  assert.equal(result[2].firstUsableMs, 20)
  assert.equal(result[2].batchUsableMs, null)
  assert.equal(result[2].items[0].disagreement, true)
  assert.equal(result[2].rework, 1)
  assert.equal(result[4].usable, 1)
})

test("03 measures in-flight overlap, prompt mismatch, failure and incomplete usage", () => {
  const { runs, key, positive } = sample()
  const rate = () => score(runs, key, [positive, positive])
  const [,,s,p] = rate()
  assert.equal(s.overlapMs, 0)
  assert.equal(p.overlapMs, 10)
  assert.equal(p.threeWayMs, 8)
  assert.equal(p.matchedSchedule, true)
  assert.equal(p.batchUsableMs, 12)
  assert.equal(p.input, 210)
  assert.equal(p.matchedFacts, true)
  runs[3].history.pop()
  assert.equal(rate()[3].matchedFacts, false)
  runs[2].calls[0].promptSha256 = "different"
  assert.equal(rate()[3].matchedSchedule, false)
  runs[2].items[0].status = "stopped"
  runs[3].visibleMs[1] = null
  runs[3].calls[1].input = undefined
  assert.equal(rate()[2].firstUsableMs, 20)
  assert.equal(rate()[3].batchUsableMs, null)
  assert.equal(rate()[3].input, null)
})
