// Only an exact prefix of the original randomized plan can be continued.
// The caller supplies a new folder. A failed or timed-out attempt stays failed.
import assert from "node:assert/strict"
import { createHash } from "node:crypto"
import { readFileSync } from "node:fs"
import { join } from "node:path"

const hash = value => createHash("sha256").update(value).digest("hex")
const generation = source => source.toString("utf8").split("export function pilotSteps(")[0]

export function resumeTrial(folder, generator, conditions, jobs) {
  const load = name => readFileSync(join(folder,"sealed",name))
  const original = load("generator.mjs")
  const source = load("plan.json")
  const prior = JSON.parse(source)
  assert.equal(hash(original),prior.srcHash,"original driver changed")
  assert.equal(hash(generation(original)),hash(generation(generator)),"generation changed")
  for(const key of ["model","caps","scopeHash","recheckHash","claimsHash","jobsHash"]) {
    assert.deepEqual(prior[key],conditions[key],"changed "+key)
  }
  const {plan} = prior
  assert.equal(plan.length,jobs.length*4-2)
  assert.equal(new Set(plan.map(p=>p.code)).size,plan.length)
  for (const {id} of jobs) {
    const first=[]
    for(const repeat of [0,1]){
      const arms=plan.filter(p=>p.id===id && p.repeat===repeat).map(p=>p.method)
      assert.deepEqual([...arms].sort(),id==="S1"?["lookup"]:["self","split"])
      first.push(arms[0])
    }
    if(id!=="S1")assert.notEqual(first[0],first[1])
  }
  const raw = load("attempts.jsonl")
  const parse = bytes => bytes.toString("utf8").trim().split(/\r?\n/).map(line=>JSON.parse(line))
  const attempts=parse(raw)
  const cards=parse(load("checkpoint.jsonl"))
  assert.equal(attempts.length,cards.length)
  assert(attempts.length < plan.length && attempts.length > 0)
  assert(!plan.slice(attempts.length).some(p=>p.id.startsWith("S")),"finish synthetic before transfer")
  for(const [i,row] of attempts.entries()){
    const {id,code,method,repeat}=row
    assert.deepEqual({id,code,method,repeat},plan[i],"incomplete or reordered prefix")
    const card=cards[i]
    assert.deepEqual(card,{id,code,answer:card.answer})
    assert.equal(hash(card.answer),row.answerHash,"recovered answer changed")
    assert.equal(!!row.failure,!card.answer)
  }
  const synthetic = readFileSync(join(folder,"synthetic.json"))
  assert.deepEqual(JSON.parse(synthetic),cards.filter(c=>c.id.startsWith("S")).sort((a,b)=>a.code.localeCompare(b.code)))
  return {plan,cards,raw,synthetic,link:{prefix:attempts.length,plan:hash(source),attempts:hash(raw),srcHash:prior.srcHash}}
}
