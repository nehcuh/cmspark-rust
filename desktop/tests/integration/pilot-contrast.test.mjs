import assert from "node:assert/strict"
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

async function fixture(){
  const plan={conditions:conditions(),schedule:design(jobs)}
  const calls=[], rows=[], lines=[]
  const append=(thread,prompt,text)=>{
    lines.push({thread,user:1,state:"",body:prompt},{thread,user:0,state:"",body:text})
  }
  append(0,"仅回复中文三个字：已就绪","已就绪")
  for(const spec of plan.schedule){
    rows.push(...await trial(jobs.find(j=>j.id===spec.id),spec,async ({prompt,...opts})=>{
      const text=prompt.includes("只做定位")?(prompt.includes("【原件1】")?"1.1":"2.1"):"同题重复回答"
      const r=response(text)
      calls.push({...opts,hash:sha(prompt),...r})
      append(calls.length,prompt,text)
      return r
    }))
  }
  return {plan,calls,rows:sealed(rows),lines,masked:ballot(rows)}
}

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
