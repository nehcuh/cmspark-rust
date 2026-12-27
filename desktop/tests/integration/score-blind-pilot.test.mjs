import assert from "node:assert/strict"
import { spawnSync } from "node:child_process"
import { createHash } from "node:crypto"
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { join } from "node:path"
import test from "node:test"
import { fileURLToPath } from "node:url"
import { cases, design, execute, model, scope } from "./installed-blind-pilot.mjs"

const digest = bytes => createHash("sha256").update(bytes).digest("hex")
const driver = new URL("./installed-blind-pilot.mjs", import.meta.url)
const scorer = fileURLToPath(new URL("./score-blind-pilot.mjs", import.meta.url))

test("scoring checks the sealed schedule, rejects replacement votes and counts unfinished attempts", async t => {
  const root = mkdtempSync(join(tmpdir(), "cmspark-test-ballots-"))
  t.after(() => rmSync(root, { recursive: true, force: true }))
  mkdirSync(join(root, "sealed"))
  const write = (name, value) => writeFileSync(join(root,name), JSON.stringify(value))
  const jobs = cases()
  const plan = design(jobs)
  const caps = [320,320,460]
  const rows = [], cards = [], votes = []
  for (const spec of plan) {
    const {id, code, repeat, method} = spec
    const calls = []
    await execute(jobs.find(j=>j.id===id), method, async stage => {
      calls.push({stage, seed:22700+repeat*10+stage, cap:caps[stage], input:50, output:10})
      return "temporary"
    }, true)
    const incomplete = id==="R1" && method==="self" && repeat===0
    const answer = incomplete ? "" : "result-"+code
    if(incomplete) calls.splice(1)
    cards.push({id,code,answer})
    rows.push({...spec, calls,wallMs:420,confirmations:0,userWaitMs:0,answerHash:digest(answer),
      ...(incomplete ? {failure:"model error or truncation"} : {})})
    votes.push({code,claims:incomplete?0:1,traced:incomplete?0:1,missing:0,wrong:0,critical:false,note:"test"})
  }
  write("sealed/plan.json",{model,plan,caps,scopeHash:digest(scope),jobsHash:digest(JSON.stringify(jobs)),
    srcHash:digest(readFileSync(driver))})
  writeFileSync(join(root,"sealed/attempts.jsonl"),rows.map(r=>JSON.stringify(r)).join("\n"))
  write("transfer.json",cards.filter(c=>!c.id.startsWith("S")))
  const synthetic = cards.filter(c=>c.id.startsWith("S"))
  write("synthetic.json",synthetic)
  const run = name => spawnSync(process.execPath,[scorer,root,join(root,name),join(root,"votes.json")],
    {encoding:"utf8",windowsHide:true})
  write("votes.json",[...votes].reverse())
  const valid=run("valid")
  assert.equal(valid.status,0,valid.stderr)
  const {summary,results}=JSON.parse(readFileSync(join(root,"valid","results.json"),"utf8"))
  const actual=summary.find(r=>r.method==="self"&&r.group==="R")
  assert.deepEqual([actual.n,actual.failed,actual.correct,actual.calls],[8,1,7,22])
  assert.equal(results.length,46)
  assert(results.every(r=>r.price===null && r.humanReviewMs===null && r.humanReworkMs===null))
  write("votes.json",[...votes.slice(1),votes[1]])
  assert.match(run("replaced").stderr,/missing or repeated attempts/)
  write("votes.json",votes)
  synthetic[0].answer+="changed"
  write("synthetic.json",synthetic)
  assert.notEqual(run("tampered").status,0)
})
