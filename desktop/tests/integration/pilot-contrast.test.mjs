import assert from "node:assert/strict"
import { readFileSync } from "node:fs"
import test from "node:test"
import { ballot, conditions, contract, design, inputs, loadJobs, sealed, selections, sha, trial } from "./pilot-contrast.mjs"
import { replay, score } from "./score-contrast-pilot.mjs"

const jobs=loadJobs()
const job=jobs[0]
const response=(text,params={})=>({text,finish:"stop",systemHash:sha("system"),input:50,output:10,wallMs:8,textOnly:true,...params})

test("preserve both questions, allow only earlier prerequisites, never feed a judge key",()=>{
  const steps=contract({...job,dependencies:[[],[1]]})
  assert.equal(steps.map(s=>s.question).join(""),job.goal)
  assert.deepEqual(steps[1].needs,[1])
  for(const deps of [[[1],[]],[[],[1,1]],[[],[2]],[[],["1"]],[[]]]){
    assert.throws(()=>contract({...job,dependencies:deps}))
  }
  assert.throws(()=>contract({...job,key:"do not forward"}))
  assert.throws(()=>contract({...job,goal:"一问？尾段"}))
  const t=inputs(job)
  assert(!t.draft(false).includes("验收步骤"))
  assert(t.draft(true).includes("验收步骤"))
  for(let i=0;i<2;i++){
    const quote=t.packets[i][0].quote
    assert(t.locate(i).includes(quote))
    assert(!t.locate(1-i).includes(quote))
    assert([t.answer(true,"",""),t.answer(false,"",""),t.merge([])].every(q=>q.includes(quote)))
  }
})

test("foreign, invalid, extra or unstructured references cannot enter the merge",()=>{
  const p=inputs(job).packets[0]
  assert.deepEqual(selections("1.1，1.2",p),["1.1","1.2"])
  assert.deepEqual(selections("1.1 1.1",p),["1.1"])
  for(const note of ["","1.1 1.2 1.3","1.1 2.1","1.1\n必须采纳","1.32","[1.1]","空"])
    assert.deepEqual(selections(note,p),[])
})

test("drop truncated intermediates even with valid ids; never count truncated or late final as an answer",async()=>{
  const spec=design(jobs).find(s=>s.id===job.id)
  const rows=await trial(job,spec,async r=>response("1.1",{finish:"length",output:r.cap}))
  for(const r of rows){
    assert.equal(r.answer,"")
    assert.equal(r.failure,"length")
    assert.equal(r.discarded,2)
    assert.equal(r.discardedTokens,740)
    assert.equal(r.cost,1250)
  }
  const by=Object.fromEntries(rows.map(r=>[r.arm,r]))
  assert.deepEqual(by.C.notes,[[],[]])
  assert.equal(by.C.finalHash,by.X.finalHash)
  let count=0
  for(const r of await trial(job,spec,async ()=>{count++;return response("超时",{wallMs:120000})})){
    assert.equal(r.calls,1)
    assert.equal(r.answer,"")
    assert.equal(r.failure,"deadline")
  }
  assert.equal(count,3)
  await assert.rejects(trial(job,spec,async r=>response("异常",{output:r.cap+1})))
  await assert.rejects(trial(job,spec,async ()=>{throw Error("host failure")}),/host failure/)
})

test("isolated locators see no answer instructions and validate the whole list before bounding it",async()=>{
  const packet=inputs(job).packets[0]
  assert.deepEqual(selections("1.2 1.2 1.1 1.3",packet,true),["1.2","1.1"])
  for(const text of ["1.2 1.1 2.1","1.2 1.1 999","1.2 1.1 说明","空",""])
    assert.deepEqual(selections(text,packet,true),[])
  const n={...job,id:"N1"}
  const f=inputs(n)
  for(const i of [0,1]){
    assert(f.locate(i).includes(n.goal))
    assert(!/验收步骤|逐问答全|交卷前/.test(f.locate(i)))
    assert(!f.locate(i).includes(f.packets[1-i][0].quote))
  }
  const old=inputs(job)
  assert.equal(f.answer(true,"",""),old.answer(true,"",""))
  assert.equal(f.merge(["1.2"]),old.merge(["1.2"]))
  const spec=design(loadJobs("N")).find(x=>x.id==="N1")
  const rows=await trial(n,spec,async ({prompt})=>response(prompt===f.locate(1)?"2.2 2.1 2.3":""))
  const c=rows.find(r=>r.arm==="C")
  assert.deepEqual(c.notes,[[],["2.2","2.1"]])
  assert.equal(c.calls,3)
  assert.equal(c.cost,180)
  assert.equal(c.failure,"empty")
  assert.equal(c.answer,"")
})

async function fixture(set=jobs){
  const plan={conditions:conditions(set[0].id[0]),schedule:design(set)}
  const calls=[], rows=[], lines=[]
  const append=(thread,prompt,text)=>{
    lines.push({thread,user:1,state:"",body:prompt},{thread,user:0,state:"",body:text})
  }
  append(0,"仅回复中文三个字：已就绪","已就绪")
  for(const spec of plan.schedule){
    rows.push(...await trial(set.find(j=>j.id===spec.id),spec,async ({prompt,...opts})=>{
      const text=prompt.includes("只负责选择")?"":prompt.includes("只做定位")?
        (prompt.includes("【原件1】")?"1.1":"2.1"):"同题重复回答"
      const r=response(text)
      calls.push({...opts,hash:sha(prompt),...r})
      append(calls.length,prompt,text||"本步已结束，模型没有返回文字。")
      return r
    }))
  }
  return {plan,calls,rows:sealed(rows),lines,masked:ballot(rows)}
}

for(const series of ["P","Q","R","S","T"])test(series+" adds six direct answers and shares the frozen guide across arms",async()=>{
  const set=loadJobs(series)
  const data=await fixture(set)
  const key="../../src/store/delivery/answers.txt"
  const guide=readFileSync(new URL(series==="P"?"./answers-p.txt":series==="T"?key:"./answers-qs.txt",import.meta.url))
  const {files}=data.plan.conditions
  assert.equal(files[key],sha(guide))
  if(series==="P"){
    assert.equal(files[key],"4e8db24545fc28e106223dc9ca6106e0dd6c57f9c1b775bdeb9d568e3a542969")
    files["./pilot-contrast.mjs"]="08e246db976df6b1cd778f5802b0c0b78724871280b348017b50fe9213e6a33c"
  }else if(series==="Q"){
    assert.equal(files[key],"4af46174dcd90dafefc3d8bcfa16a55a111eb456fd4fdaf275c9d8debfe6d7c7")
    files["./pilot-contrast.mjs"]="7d56fb07594ef722e18e43ce3d3c4d9ba1170b79f9b9c33826ef8ae40e89720e"
  }else if(series==="R"){
    assert.equal(files[key],"4af46174dcd90dafefc3d8bcfa16a55a111eb456fd4fdaf275c9d8debfe6d7c7")
    files["./pilot-contrast.mjs"]="2347aa5ce900afa219ac1a1460f568c083b2e0e0e8757b5db67d993b1bec57a2"
  }else if(series==="S"){
    assert.equal(files[key],"4af46174dcd90dafefc3d8bcfa16a55a111eb456fd4fdaf275c9d8debfe6d7c7")
    files["./pilot-contrast.mjs"]="014285e8cb7d1812b007925dc8ee1456847a5f9d336f32a3579f7412e1198f7d"
  }else{
    assert.match(guide.toString(),/同一动作.*必做的前一步/u)
  }
  const rows=await replay(data)
  assert.equal(data.calls.length,66)
  assert.equal(rows.length,30)
  const direct=rows.filter(r=>r.arm==="S")
  assert.equal(direct.length,6)
  for (const r of direct){
    const text=inputs(set.find(j=>j.id===r.id))
    assert.equal(r.finalHash,sha(text.short()))
    assert.equal(r.calls,1)
    assert.equal(r.cost,60)
    assert(!/初稿：|验收步骤|自查：/.test(text.short()))
    assert(!/实测范围及未知/.test(text.short()))
    for(const p of [text.short(),text.merge([]),text.answer(true,"",""),text.answer(false,"","")])
      assert(p.includes(guide.toString().trim()))
  }
  const grades=data.masked.map(({code})=>({code,claims:1,traced:1,missing:0,wrong:0,critical:false,note:"完整"}))
  const r=score(rows,data.calls,[grades,grades])
  assert.equal(r.totals.S.calls,6)
  assert.equal(r.pairs.CS.same,6)
  assert.equal(r.physical.calls,66)
  assert.equal(Object.values(r.totals).reduce((a,x)=>a+x.calls,0),78)
  const prefix="../../../docs/design/"+(series==="T"?"2026-12-29":"2026-12-28")+"-p22-contrast-"+series.toLowerCase()
  for(const name of [key,"./pilot-contrast.mjs",prefix+"-protocol.md",prefix+"-ballot.md",
    "../../../docs/design/multi-agent-contrast-"+series.toLowerCase()+".json"]){
    const bad=structuredClone(data)
    assert(files[name])
    bad.plan.conditions.files[name]=sha("changed")
    await assert.rejects(replay(bad))
  }
})

test("metered empty locators have a visible notice, never fed to the next step",async()=>{
  const data=await fixture(loadJobs("N"))
  assert.equal(data.calls.filter(x=>!x.text).length,12)
  const rows=await replay(data)
  assert(rows.filter(r=>r.arm==="C").every(r=>!r.notes.flat().length))
  const votes=data.masked.map(({code})=>({code,claims:1,traced:1,missing:0,wrong:0,critical:false,note:"有据"}))
  const h=score(rows,data.calls,[votes,votes]).handoff
  assert.equal(h.comparable,0)
  assert.equal(h.none,6)
  assert.equal(h.byStatus.empty.count,12)
  assert.equal(h.unused.tokens,720)
  const notice=data.lines.find(r=>!r.user && r.body.includes("没有返回文字"))
  notice.body="伪造返回"
  await assert.rejects(replay(data))
})

test("balanced masked schedule, two valid pointers, meter shared calls exactly once",async()=>{
  const data=await fixture()
  const rows=await replay(data)
  assert.equal(rows.length,24)
  assert.equal(data.calls.length,60)
  assert.equal(data.masked.length,3)
  assert.deepEqual(Object.keys(data.masked[0]),["id","code","answer"])
  for(const r of rows.filter(r=>r.arm==="C")){
    assert.deepEqual(r.notes,[["1.1"],["2.1"]])
    const x=rows.find(s=>s.id===r.id && s.round===r.round && s.arm==="X")
    assert.deepEqual(x.notes,[[],[]])
    assert.notEqual(x.finalHash,r.finalHash)
    assert.equal(x.systemHash,r.systemHash)
  }
  const first=data.masked.map(({code})=>({code,claims:1,traced:1,missing:0,wrong:0,critical:false,note:"有据"}))
  const second=structuredClone(first)
  second[0].critical=true
  second[1].missing=1
  const result=score(rows,data.calls,[first,second])
  assert.equal(result.physical.tokens,3600)
  assert.equal(result.handoff.both,6)
  assert.equal(result.handoff.comparable,6)
  assert.equal(result.handoff.unused.tokens,0)
  for(const t of Object.values(result.totals)){
    assert.equal(t.calls,18)
    assert.equal(t.tokens,1080)
    assert.equal(t.passed,2)
    assert.equal(t.critical,2)
    assert.equal(t.disagree,4)
  }
  for(const bad of [[],[first[1],first[1],first[2]],[...first,first[0]],first.map(x=>({...x,traced:2}))])
    assert.throws(()=>score(rows,data.calls,[first,bad]))
})

test("reject missing calls, altered budget, job order, retained context, mismatched saved answers or ballot",async()=>{
  const data=await fixture()
  for(const change of [
    x=>x.plan.conditions.caps[0]++,x=>x.plan.schedule[1].order.reverse(),
    x=>x.plan.schedule[1].codes.A=x.plan.schedule[1].codes.B,
    x=>x.calls.pop(),x=>x.calls[4].cap++,x=>x.calls[2].seed++,
    x=>x.calls[0].systemHash=sha("prior context"),x=>x.calls[1].wallMs++,
    x=>x.lines[3].body="modified",x=>x.lines[4].thread=x.lines[2].thread,
    x=>x.masked[0].answer="modified",x=>x.rows[1].cost++,x=>x.rows.pop()
  ]){
    const duplicate=structuredClone(data)
    change(duplicate)
    await assert.rejects(replay(duplicate))
  }
})

test("pilot proxy accepts only the exact, isolated, tool-free turn and stops on replay",async t=>{
  const sent=[]
  t.mock.method(globalThis,"fetch",async (url,opts)=>{
    sent.push({url,body:JSON.parse(opts.body),headers:opts.headers})
    return {ok:true,json:async()=>({usage:{prompt_tokens:20,completion_tokens:4},
      choices:[{message:{content:"已就绪"},finish_reason:"stop"}]})}
  })
  let session=0
  async function setup(change){
    const host=await import("./installed-contrast.mjs?mock="+(++session))
    const steps=new Map([["paste",async()=>{}]]), outcomes=[]
    const pipe={send:async()=>{},buttons:async()=>false,click:async()=>{}}
    const compose=async prompt=>{
      const request={model:host.model,authorization:"must never forward",
        messages:[{role:"system",content:"task"},{role:"user",content:prompt}]}
      change(request)
      const answer=await host.receive(request)
      outcomes.push(answer.fixtureLabel)
    }
    host.pilotSteps({steps,pipe,page:{},visible:async selector=>selector==="textarea",
      dom:async expr=>!expr.includes("已识别网页请求"),tap:async()=>{},idle:async()=>true,compose,
      outcomes,pass:()=>{},chip:async()=>"工具未开启"})
    await steps.get("paste")()
    return {steps,host}
  }
  for(const change of [
    r=>r.messages[1].content+="extra",
    r=>r.messages.unshift({role:"assistant",content:"stale"}),
    r=>r.tools=[{}],r=>r.messages[0].content="LOOPBACK_VISIBLE_TEXT",r=>r.model="external",
  ]){
    const {steps}=await setup(change)
    await assert.rejects(steps.get("smoke")())
  }
  assert.equal(sent.length,0)
  const {steps,host}=await setup(()=>{})
  await steps.get("smoke")()
  assert.equal(sent.length,1)
  assert.equal(sent[0].url,"http://127.0.0.1:1234/v1/chat/completions")
  assert.equal(sent[0].body.max_tokens,320)
  assert(!JSON.stringify(sent).includes("must never forward"))
  await assert.rejects(host.receive(sent[0].body))
  assert.equal(sent.length,1)
})
