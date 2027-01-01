import assert from "node:assert/strict"
import test from "node:test"
import { factsBrief, inspectCall } from "./installed-audit.mjs"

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

test("mixed retry sends only the missing first draft and audits the second against its saved evidence",()=>{
  const mixed={mixed:{retry:true}}
  const first={source:1,title:"申请",question:"多久？",passages:[["@1.1","申请保留三天。"]]}
  const second={...base,question:"何时？"}
  const answer=(...documents)=>({goal:spec.goal,documents})
  assert.equal(check(answer(first),mixed).phase,"answer")
  assert.throws(()=>check(answer(first)))
  assert.throws(()=>check(answer(second),mixed))
  assert.throws(()=>check(answer(first,second),mixed))
  assert.equal(check(answer(first,second)).phase,"answer")
  const proof=judge({evidence:[["@2.1"]]})
  assert.equal(check(proof,mixed).phase,"audit")
  assert.throws(()=>check(proof,{...mixed,splitIds:[1]}))
  assert.throws(()=>check(judge({evidence:[["@1.1"]]}),mixed))
  assert.throws(()=>check(judge({evidence:[["@2.1"]],passages:[]}),mixed))
})

test("three guide excerpts may be batched once, then only #3 and the sealed audit of #2 may be retried",()=>{
  const spec=factsBrief(), {goal,docs}=spec
  const [one,two,three]=docs.map(({title,text,question},i)=>({
    source:i+1,title,question,passages:[["@"+(i+1)+".1",text]]
  }))
  const initial={spec,mixed:{facts:true},answers:{},seals:{}}
  const both={...initial,splitIds:[1,2]}
  const partial={spec,answers:{1:spec.controls[0].test,2:spec.controls[1].test},
    seals:{1:[docs[0].text],2:[docs[1].text]},mixed:{facts:true,retry:true}}
  const answer=(...documents)=>({goal,documents})
  const audit=doc=>({phase:"audit",documents:[{...doc,evidence:[["@"+doc.source+".1"]],
    claims:partial.answers[doc.source].match(/[^。]+。/g).map((claim,i)=>({id:i+1,claim,focus:[]}))}]})
  assert.equal(check(answer(one,two,three),initial).phase,"answer")
  assert.throws(()=>check(answer(one,two),initial))
  assert.throws(()=>check(answer(one,two,two),initial))
  assert.equal(check(answer(two),both).phase,"answer")
  assert.throws(()=>check(answer(three),both))
  assert.equal(check(answer(three),partial).phase,"answer")
  assert.equal(check(audit(two),partial).phase,"audit")
  assert.throws(()=>check(audit(two),{...partial,splitIds:[3]}))
  assert.throws(()=>check(audit(one),partial))
  assert.throws(()=>check({...answer(two),phase:"evidence"},partial))
  assert.throws(()=>check(answer(two),partial))
  assert.throws(()=>check(answer(three,two),partial))
  assert.throws(()=>inspectCall(request(answer(three),docs[0].text),partial))
  assert.throws(()=>inspectCall(request(audit(two),partial.answers[1]),partial))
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
