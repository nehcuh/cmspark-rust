import assert from "node:assert/strict"
import test from "node:test"
import { inspectCall } from "./installed-audit.mjs"

const spec={goal:"比对期限",docs:[
  {title:"申请",question:"多久？",text:"申请保留三天。"},
  {title:"确认",question:"何时？",text:"只保留一天。"}
]}
const run={spec,arm:"I",answers:{2:"两天。必须收费。"},seals:{2:["只保留一天。"]}}
const base={source:2,title:"确认",passages:[["@2.1","只保留一天。"]]}
const claims=[{id:1,claim:"两天。",focus:[]},{id:2,claim:"必须收费。",focus:[]}]
const request=(data,prefix="查证")=>({messages:[{role:"user",content:prefix+"\n"+JSON.stringify(data)}]})
const select=(more={})=>({phase:"evidence",goal:spec.goal,documents:[{...base,question:"何时？",...more}]})
const judge=(more={})=>({phase:"audit",documents:[{...base,question:"何时？",claims,...more}]})
const check=(data,overrides={})=>inspectCall(request(data),{...run,...overrides})

test("evidence capture cannot see history, another source, the draft or any hint from the writer",()=>{
  assert.equal(check(select()).phase,"evidence")
  for(const field of [{claims},{draft:run.answers[2]},{quote:"@2.1"},{source:1},
    {passages:[["@1.1","只保留一天。"]]},{passages:[["@2.1","申请保留三天。"]]}]){
    assert.throws(()=>check(select(field)))
  }
  const r=request(select())
  assert.throws(()=>inspectCall(request(select(),run.answers[2]),run))
  assert.throws(()=>inspectCall({...r,tools:[{}]},run))
  assert.throws(()=>inspectCall({messages:r.messages.concat(r.messages)},run))
  assert.throws(()=>check(select(),{arm:"S"}))
  assert.throws(()=>check(select(),{answers:{}}))
})

test("audit requires the original full text in order and a prior exact receipt only for independent review",()=>{
  const evidence=[["@2.1"]]
  for(const focus of [[{name:"两天",refs:["@2.1"]}],[{name:"天",refs:["@1.1"]}],[{name:"一天",refs:["@2.1"]}]]){
    assert.throws(()=>check(judge({evidence,claims:[{...claims[0],focus},claims[1]]})))
  }
  assert.throws(()=>check(judge({evidence}),{splitIds:[1]}))
  assert.throws(()=>check(judge({evidence:run.seals[2]})))
  assert.equal(check(judge({evidence})).phase,"audit")
  assert.equal(check(judge(),{arm:"S"}).phase,"audit")
  assert.throws(()=>check(judge({evidence}),{arm:"S"}))
  assert.throws(()=>check(judge({evidence}),{seals:{}}))
  assert.throws(()=>check(judge()))
  for(const more of [{evidence:[]},{claims:claims.slice(0,1)},{claims:[...claims].reverse()},
    {claims:[claims[0],{...claims[1],id:1}]},{draft:"别的答案"},{question:"别的问题"}]){
    assert.throws(()=>check(judge({evidence,...more})))
  }
})
