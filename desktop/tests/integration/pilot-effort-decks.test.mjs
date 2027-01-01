import assert from "node:assert/strict"
import { spawnSync } from "node:child_process"
import { createHash } from "node:crypto"
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { test } from "node:test"
import { fileURLToPath } from "node:url"

const program = fileURLToPath(new URL("./pilot-effort-decks.mjs", import.meta.url))
const effort = fileURLToPath(new URL("./pilot-effort.mjs", import.meta.url))
const sorted = values => [...values].sort()

function fixture(t, study = "H") {
  const dir = mkdtempSync(join(tmpdir(), "effort-decks-"))
  t.after(() => rmSync(dir, {recursive:true, force:true}))
  mkdirSync(join(dir, "sealed"))
  const jobs = [1,2,3,4].map(n => ({
    id:study + n, goal:"模拟任务" + n, docs:["甲","乙","丙","丁"].map(s => s + n), private:"禁止外传"
  }))
  const source = jobs.map(({id, goal, docs}) => ({
    id, goal, docs, originals:docs.slice(), partitions:[[0,2],[1,3],[]], sourceLabel:"原件", perQuestion:true
  }))
  const jobsHash = createHash("sha256").update(JSON.stringify(source)).digest("hex")
  const plan = []
  for (const repeat of [0,1]) for (const {id} of jobs) {
    for (const method of repeat ? ["split","self"] : ["self","split"]) {
      plan.push({id, repeat, method, code:"b" + plan.length})
    }
  }
  const transfer = plan.map(({id, code}, i) => ({id, code, answer:i ? "原答🌲\n" + i : ""})).reverse()
  const seal = {study, jobsHash, plan}
  const paths = [..."abcd"].map(letter => join(dir, "deck-" + letter + ".json"))
  const put = (name, value) => writeFileSync(join(dir, name), "\uFEFF" + JSON.stringify(value))
  function run(ok = true) {
    put("sealed/plan.json", seal)
    put("transfer.json", transfer)
    put("任务.json", {jobs})
    const {status, stdout, stderr} = spawnSync(process.execPath, [program, dir, join(dir, "任务.json")], {encoding:"utf8"})
    assert.equal(status, ok ? 0 : 1, stdout + stderr)
    assert.doesNotMatch(stdout + stderr, /模拟任务|原答|禁止外传|self|split/)
    return stderr
  }
  return {dir, jobs, seal, transfer, paths, run}
}

// Check invariants independently of both random permutations and the starting method.
for (const study of ["H", "J","K","L"]) test(study + " deals all answers exactly once in balanced, anonymous decks", t => {
  const {dir, jobs, seal, transfer, paths, run} = fixture(t, study)
  run()
  const decks = paths.map(path => JSON.parse(readFileSync(path)))
  const spec = card => seal.plan.find(p => p.code === card.code)
  const ids = jobs.map(j => j.id)
  assert.deepEqual(sorted(decks.flat().map(c => c.code)), sorted(transfer.map(c => c.code)))
  for (const [i, deck] of decks.entries()) {
    assert.deepEqual(sorted(deck.map(c => c.id)), ids)
    assert.deepEqual(sorted(decks.map(d => d[i].id)), ids)
    assert.deepEqual(sorted(decks.map(d => spec(d[i]).method)), ["self","self","split","split"])
    assert.deepEqual(sorted(decks.map(d => spec(d[i]).repeat)), [0,0,1,1])
    assert.deepEqual(sorted(deck.map(c => spec(c).repeat + spec(c).method)), ["0self","0split","1self","1split"])
    for (const [j, card] of deck.entries()) {
      if (j) assert.notEqual(spec(card).method, spec(deck[j-1]).method)
      const {id, code, answer} = transfer.find(a => a.code === card.code)
      const {goal, docs} = jobs.find(job => job.id === id)
      assert.deepEqual(card, {id, code, goal, docs, answer})
    }
  }
  const result = spawnSync(process.execPath, [effort, join(dir, "operator"), "begin", paths[0]], {encoding:"utf8"})
  assert.equal(result.status, 0, result.stderr)
  assert.ok(result.stdout.includes(decks[0][0].code))
})

for (const [description, change] of [
  ["mixed study groups", ({seal}) => seal.study = "J"],
  ["altered source", ({jobs}) => jobs[2].docs[0] += "改"],
  ["missing job", ({jobs}) => jobs.pop()],
  ["missing plan entry", ({seal}) => seal.plan.pop()],
  ["duplicate plan code", ({seal}) => seal.plan[1].code = seal.plan[0].code],
  ["duplicate method in one repeat", ({seal}) => seal.plan[1].method = seal.plan[0].method],
  ["unexpected method", ({seal}) => seal.plan[1].method = "lookup"],
  ["unexpected repeat", ({seal}) => seal.plan[0].repeat = "0"],
  ["wrong task for code", ({transfer}) => transfer[0].id = transfer[2].id],
  ["duplicate ballot", ({transfer}) => transfer[0] = transfer[1]],
  ["missing ballot", ({transfer}) => transfer.pop()],
  ["extra ballot metadata", ({transfer}) => transfer[0].method = "self"],
  ["non-text answer", ({transfer}) => transfer[0].answer = null]
]) test("reject " + description + " before writing any deck", t => {
  const f = fixture(t)
  change(f)
  f.run(false)
  assert.ok(!f.paths.some(existsSync))
})

test("a collision on the last deck preserves the old file and rolls back only new files", t => {
  const {paths, run} = fixture(t)
  writeFileSync(paths[3], "existing")
  assert.match(run(false), /未覆盖/)
  assert.ok(!paths.slice(0,3).some(existsSync))
  assert.equal(readFileSync(paths[3], "utf8"), "existing")
})
