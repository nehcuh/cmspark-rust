import test from "node:test"
import assert from "node:assert/strict"
import { createHash } from "node:crypto"
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { resumeTrial } from "./pilot-resume.mjs"

const hash = value => createHash("sha256").update(value).digest("hex")

test("recovery continues exactly after the failed attempt and refuses to change answers or generation",t=>{
  const dir = mkdtempSync(join(tmpdir(),"cmspark-pilot-resume-"))
  t.after(()=>rmSync(dir,{recursive:true,force:true}))
  const root=join(dir,"sealed")
  mkdirSync(root)
  const write=(name,s)=>writeFileSync(join(root,name),s)
  const lines=rows=>rows.map(row=>JSON.stringify(row)+"\n").join("")
  const jobs=[{id:"S1"},{id:"V1"}]
  const plan=[
    {id:"S1",repeat:0,method:"lookup",code:"a"},{id:"S1",repeat:1,method:"lookup",code:"b"},
    {id:"V1",repeat:0,method:"self",code:"c"},{id:"V1",repeat:0,method:"split",code:"d"},
    {id:"V1",repeat:1,method:"split",code:"e"},{id:"V1",repeat:1,method:"self",code:"f"},
  ]
  const conditions={model:"local",caps:[1,2,3],scopeHash:"s",claimsHash:"c",recheckHash:"r",jobsHash:"m"}
  const source="same prompts\nexport function pilotSteps(old){}"
  const revised=Buffer.from(source.replace("old","new"))
  const previous=plan.slice(0,3).map((p,i)=>({...p,answerHash:hash(i===2?"":"ok"),...(i===2?{failure:"timeout"}:{})}))
  const cards=previous.map(({id,code,failure})=>({id,code,answer:failure?"":"ok"}))
  write("generator.mjs",source)
  write("plan.json",JSON.stringify({...conditions,srcHash:hash(source),plan}))
  write("attempts.jsonl",lines(previous))
  write("checkpoint.jsonl",lines(cards))
  writeFileSync(join(dir,"synthetic.json"),JSON.stringify(cards.slice(0,2)))
  const resume=()=>resumeTrial(dir,revised,conditions,jobs)
  const actual=resume()
  assert.deepEqual(actual.plan.slice(actual.link.prefix),plan.slice(3))
  assert.equal(actual.raw.toString(),lines(previous))
  assert.equal(actual.cards[2].answer,"")
  assert.throws(()=>resumeTrial(dir,Buffer.from("changed"),conditions,jobs),/generation changed/)
  assert.throws(()=>resumeTrial(dir,revised,{...conditions,caps:[20,20,20]},jobs),/changed caps/)
  write("checkpoint.jsonl",lines([...cards.slice(0,2),{...cards[2],answer:"replacement"}]))
  assert.throws(resume,/answer changed/)
  write("checkpoint.jsonl",lines(cards))
  write("attempts.jsonl",lines([previous[0],previous[2],previous[1]]))
  assert.throws(resume,/reordered prefix/)
  write("attempts.jsonl",lines(previous.slice(0,2)))
  assert.throws(resume)
})
