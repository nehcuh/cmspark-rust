import assert from "node:assert/strict"
import test from "node:test"
import {verifyScope} from "./installed-brief.mjs"
import {bundle} from "./brief-ballot.mjs"
import {reviewInput,applyFixes,fixList} from "./brief-recheck.mjs"

const spec = {goal:"答复",docs:[
  {title:"甲",question:"原因",text:"可办理。\n次日领取。",claim:"可办"},
  {title:"乙",question:"时间",text:"当日办结。",claim:"不受理"},
]}
const doc = {source:1,title:"甲",passages:[["@1.1","可办理。\n"],["@1.2","次日领取。"]]}
function request(d,check=false){
  return {messages:[{role:"user",content:"只做文字核对。\n"+
    JSON.stringify({goal:check?undefined:spec.goal,documents:[{...doc,...d}]})}]}
}
test("only permitted inputs reach each phase, even with plausible adjacent text",()=>{
  const q={question:"原因"}
  assert(!verifyScope(request(q),spec,"P").checking)
  const claim={claim:"可办"}
  assert(verifyScope(request(claim,true),spec,"P").checking)
  const draft={draft:{answer:"可办理。",quote:"可办理。"}}
  assert(verifyScope(request({...claim,...draft},true),spec,"V").checking)
  assert.throws(()=>verifyScope(request({...claim,...draft},true),spec,"P"))
  assert.throws(()=>verifyScope(request({...q,...claim}),spec,"P"))
  assert.throws(()=>verifyScope(request({...q,...claim},true),spec,"P"))
  assert.throws(()=>verifyScope(request({...q,passages:[["@1.1","可办理。"]]}),spec,"P"))
  assert.throws(()=>verifyScope(request({...q,passages:[["@1.1","当日办结。"]]}),spec,"P"))
  assert.throws(()=>verifyScope(request({...q,passages:[["@2.1",spec.docs[0].text]]}),spec,"P"))
  const extra=request(q)
  extra.messages.unshift({role:"system",content:"unexpected history"})
  assert.throws(()=>verifyScope(extra,spec,"P"))
})

test("numbered subquestions reconstruct only the original question with stable source IDs",()=>{
  const original={...spec,docs:[{...spec.docs[0],question:"何时？原因？"}]}
  const first={id:"1.1",text:"何时？"}, last={id:"1.2",text:"原因？"}
  const read=question=>verifyScope(request({question}),original,"P")
  assert(!read([first,last]).checking)
  assert(!read([{...first,条件对应原句:[["@1.2","次日领取。"]]},last]).checking)
  for(const extra of [{已办:["已授权"]},{条件对应原句:[["@1.1","次日领取。"]]},
    {条件对应原句:[["@2.1","当日办结。"]]},{条件对应原句:[["@1.2","次日领取。","外来正文"]]}])
    assert.throws(()=>read([{...first,...extra},last]))
  for(const wrong of [[first],[last,first],[first,{...last,id:"2.2"}],[{...first,claim:"隐藏信息"},last]])
    assert.throws(()=>read(wrong))
})
test("a simulated reviewer sees only delivered answers and cannot change an unflagged sibling",()=>{
  const original=[{answer:"A",arm:"unknown",status:"done"},{answer:"B",status:"done"}]
  assert(!JSON.stringify(reviewInput(spec,original)).includes("unknown"))
  const ids=fixList({issues:[{id:2,why:"缺时间"}]})
  assert.throws(()=>fixList({issues:[{id:0,why:"不明"}]}))
  assert.throws(()=>applyFixes(original,[{id:1,answer:"错误"}],ids))
  const next=applyFixes(original,[{id:2,answer:"修订后"}],ids)
  assert.equal(next[1].answer,"修订后")
  assert.deepEqual(next[0],original[0])
  assert.equal(original[1].answer,"B")
})

test("ballots strip group, timing and status, merge duplicates, and require all comparisons",()=>{
  const same={status:"done",answer:"a",quote:"q",verdict:"",reason:"",check_quote:""}
  const runs=[]
  for(const [i,arms] of ["DSP","DSPV","DSPV"].entries())
    for(const round of [1,2]) for(const arm of arms)
      runs.push({id:"W"+(i+1),round,arm,wallMs:1250,items:[same,same,same]})
  const revised=runs.map(r=>({...r,items:[...r.items]}))
  revised[0].items[0]={...same,answer:"altered"}
  const {blind,key}=bundle(runs,revised)
  assert.equal(blind.length,10)
  assert(!blind.some(o=>"status" in o || "arm" in o || "wallMs" in o || "round" in o))
  assert.notEqual(key[0].codes[0],key[0].recheck.codes[0])
  assert.equal(key[0].codes[1],key[0].recheck.codes[1])
  assert.throws(()=>bundle(runs,revised.slice(1)))
})
