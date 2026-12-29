// Offline 03 schedule, masking and scoring. Only installed-brief.mjs can generate answers.
import assert from "node:assert/strict"
import { randomUUID } from "node:crypto"
import { readFileSync, writeFileSync } from "node:fs"
import { join } from "node:path"
import { pathToFileURL } from "node:url"

const read = path => JSON.parse(readFileSync(path, "utf8").replace(/^\uFEFF/, ""))
const sets = new Map([["--followup-03", "b"], ["--transfer-03", "c"], ["--grounding-03", "d"], ["--holdout-03", "e"], ["--actions-03", "f"], ["--fresh-03", "g"]])
const selected = process.argv.filter(flag => sets.has(flag))
assert(selected.length <= 1)
const name = "p22-03" + (sets.get(selected[0]) || "") + "-materials.json"
const [tickets, article] = read(new URL("../../../docs/design/" + name, import.meta.url))
const stepped = { ...tickets, goal: tickets.goal + tickets.steps }
const first = [..."ABSP"].map(arm => ({ arm, spec: arm === "A" ? tickets : stepped }))
first.push({ arm: "A", spec: article })
const order = process.argv.includes("--light-04") ? first.filter(e => ["S","P"].includes(e.arm)) : first
export const schedule = [1, 2].flatMap(round =>
  (round === 1 ? order : order.toReversed()).map(entry => ({ ...entry, round })))

// Collapse only exact duplicates of the same user task. Never expose the extra
// checklist, ordering, mode, completion status, latency or duplicate count.
export function ballots(runs, previous = null) {
  assert.equal(runs.length, schedule.length)
  const seen = new Map()
  const key = runs.map(({ id, arm, round, items, visibleMs }, n) => {
    const entry = schedule[n]
    assert.deepEqual([id, arm, round], [entry.spec.id, entry.arm, entry.round])
    assert.equal(items.length, entry.spec.docs.length)
    assert.equal(visibleMs.length, items.length)
    const codes = items.map(({ answer, quote }, i) => {
      assert.equal(typeof answer, "string")
      assert.equal(typeof quote, "string")
      const { title, text, question } = entry.spec.docs[i]
      const row = { goal: id === tickets.id ? tickets.goal : article.goal, title, text, question, answer, quote }
      const k = JSON.stringify(row)
      if (!seen.has(k)) {
        const code = previous ? previous[n].codes[i] : randomUUID().slice(0, 8)
        seen.set(k, { code, ...row })
      }
      return seen.get(k).code
    })
    return { id, arm, round, codes }
  })
  const blind = [...seen.values()].sort((a, b) => a.code.localeCompare(b.code))
  assert.equal(new Set(blind.map(row => row.code)).size, blind.length)
  return { blind, key }
}

function measures({ calls, items, arm, dispatch, history }) {
  const all = items.map((_, i) => i + 1)
  const spread = arm === "S" || arm === "P"
  const full = calls.length === (spread ? all.length : 1) &&
    calls.every(c => !c.checking && c.ids.length === (spread ? 1 : all.length) &&
      Number.isFinite(c.start) && c.end >= c.start && c.limit === 640 * c.ids.length && c.promptSha256) &&
    calls.flatMap(c => c.ids).sort().join() === all.join()
  let overlapMs = null, threeWayMs = null
  if (full && spread) {
    const times = calls.flatMap(c => [c.start, c.end]).sort((a, b) => a - b)
    overlapMs = threeWayMs = 0
    for (let i = 1; i < times.length; i++) {
      const left = times[i - 1]
      const inFlight = calls.filter(c => c.start <= left && c.end > left).length
      if (inFlight >= 2) overlapMs += times[i] - left
      if (inFlight === 3) threeWayMs += times[i] - left
    }
  }
  const sum = k => calls.length && calls.every(c => Number.isInteger(c[k]))
    ? calls.reduce((n, c) => n + c[k], 0) : null
  const scopes = rows => rows.map(r => r.step + "/" + r.ids.join(",")).sort().join("|")
  const sent = scopes(calls.map(c => ({ step: c.checking ? "check" : "answer", ids: c.ids })))
  const matchedFacts = full && scopes(dispatch) === sent && scopes(history) === sent
  return { requests: calls.length, full, overlapMs, threeWayMs, matchedFacts,
    input: sum("input"), output: sum("output"), finishes: calls.map(c => c.finish) }
}

export function score(runs, key, reviews) {
  assert.equal(reviews.length, 2)
  const codes = [...new Set(key.flatMap(k => k.codes))].sort()
  for (const review of reviews) {
    assert.deepEqual(Object.keys(review).sort(), codes)
    for (const { missing, wrong, cited, note } of Object.values(review)) {
      assert([missing, wrong].every(n => Number.isInteger(n) && n >= 0))
      assert.equal(typeof cited, "boolean")
      assert(typeof note === "string" && (note.trim() || (!missing && !wrong && cited)))
    }
  }
  const report = runs.map((run, n) => {
    const { id, arm, round, visibleMs, wallMs } = run
    const items = key[n].codes.map((code, i) => {
      const votes = reviews.map(r => r[code])
      const ok = votes.map(v => !v.missing && !v.wrong && v.cited)
      const ms = visibleMs[i]
      const usable = ok.every(Boolean) && run.items[i].status === "done" &&
        Number.isFinite(ms) && ms >= 0 && ms <= wallMs
      return { code, visibleMs: ms, usable, disagreement: ok[0] !== ok[1], votes }
    })
    const times = items.filter(i => i.usable).map(i => i.visibleMs)
    return { id, arm, round, wallMs, ...measures(run), usable: times.length,
      rework: items.length - times.length, firstUsableMs: times.length ? Math.min(...times) : null,
      batchUsableMs: times.length === items.length ? Math.max(...times) : null, items }
  })
  for (const round of [1, 2]) {
    const find = arm => report.find(r => r.round === round && r.arm === arm)
    const hashes = r => runs[report.indexOf(r)].calls.toSorted((a,b) => a.ids[0] - b.ids[0])
      .map(c => c.promptSha256)
    const serial = find("S"), parallel = find("P")
    const matched = serial.full && parallel.full && serial.overlapMs === 0 &&
      parallel.overlapMs > 0 && hashes(serial).join() === hashes(parallel).join()
    serial.matchedSchedule = parallel.matchedSchedule = matched
  }
  return report
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  const [dir, ...grades] = process.argv.slice(2).filter(a => !sets.has(a) && a !== "--light-04")
  assert(dir && [0, 2].includes(grades.length), "delivery-03.mjs <run directory> [review-a.json review-b.json]")
  const all = readFileSync(join(dir, "runs.jsonl"), "utf8").trim().split(/\r?\n/).map(line => JSON.parse(line))
  assert.equal(all[0].id, "warmup")
  const runs = all.slice(1)
  const output = (file, data) => writeFileSync(join(dir, file), JSON.stringify(data, null, 2) + "\n", { flag: "wx" })
  if (!grades.length) {
    const { blind, key } = ballots(runs)
    output("key.json", key)
    output("blind.json", blind)
    console.log("03 blind replies", blind.length)
  } else {
    const key = read(join(dir, "key.json"))
    assert.deepEqual(ballots(runs, key), { key, blind: read(join(dir, "blind.json")) })
    const report = score(runs, key, grades.map(read))
    output("report.json", report)
    console.table(report.map(({ items, finishes, ...summary }) => summary))
  }
}
