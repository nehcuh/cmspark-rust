import assert from "node:assert/strict"
import { createHash } from "node:crypto"
import test from "node:test"
import { execute } from "./installed-blind-pilot.mjs"
import { audit } from "./pilot-handoff-audit.mjs"

const hash = value=>createHash("sha256").update(value).digest("hex")

async function trial(secondNotes=[null,"【原件1】甲方签收"]) {
  const docs=["甲方签收","乙方确认","丙方复核","丁方归档"]
  const job={id:"L1",goal:"谁签收？",docs,originals:docs,partitions:[[0,2],[1,3],[]],
    sourceLabel:"原件",perQuestion:true}
  const lines=[],plan=[],rows=[],results=[]
  function record(prompt,reply) {
    const thread=lines.length/2+1
    lines.push({thread,user:1,body:prompt,state:""},{thread,user:0,body:reply,state:""})
  }
  record("仅回复中文三个字：已就绪","已就绪")
  for(const [i,method] of ["split","self","self","split"].entries()){
    const repeat=Math.floor(i/2), spec={id:job.id,repeat,method,code:String(i)}
    plan.push(spec)
    const calls=[],failure=i===3?"model error or truncation":null
    const notes=method==="self"?["初稿","自查"]:repeat?secondNotes:
      ["【原件1】甲方签收\n【原件1】甲方签收","【原件2】乙方确认"]
    const answer=await execute(job,method,(stage,prompt)=>{
      const body=stage===2?(failure?null:"甲方签收"):notes[stage]
      const discarded=stage<2 && !body
      const cap=stage===2?460:320
      calls.push({stage,cap,seed:22700+10*repeat+stage,hash:hash(prompt),discarded,
        finish:body?"stop":"length",input:10,output:body?5:cap,modelMs:8,wallMs:10})
      record(prompt,body??(discarded?"中间稿超出本步长度，内容已舍弃。仍将按本轮授权核对原件。":"本次试验未生成完整结果。"))
      return body??""
    },true,true)
    rows.push({...spec,calls,wallMs:30,answerHash:hash(answer),failure})
    results.push({...spec,repeat:repeat+1,calls:3,wallMs:30,input:30,output:calls.reduce((n,c)=>n+c.output,0),
      within:true,finish:calls.map(c=>c.finish),failure,correct:Number(!failure),critical:false,
      claims:1,traced:1,missing:0,wrong:0})
  }
  return {study:"L",jobs:[job],lines,plan,rows,results}
}

test("same prompt in two rounds consumes separate replies; originals and wrong-partition quotes do not count",async()=>{
  const data=await trial()
  assert.equal(data.lines[2].body,data.lines[20].body)
  const report=await audit(data)
  assert.deepEqual(report.byRoutes.map(g=>g.n),[1,0,1])
  assert.deepEqual(report.paired.map(p=>[p.split.routes,p.split.sources,p.split.extracts,p.split.verbatimInAnswer]),
    [[2,2,2,1],[0,0,0,null]])
  assert.equal(report.total.truncated.tokens,330)
  assert.equal(report.total.filtered.tokens,15)
  assert.equal(report.total.received.tokens,30)
  assert.doesNotMatch(JSON.stringify(report),/甲方|签收|乙方/)
})

test("a metered merge received a note even when no answer was delivered",async()=>{
  const report=await audit(await trial([null,"【原件2】乙方确认"]))
  assert.deepEqual(report.byRoutes[1],{routes:1,n:1,delivered:0,splitCorrect:0,selfCorrect:1})
  assert.equal(report.paired[1].split.verbatimInAnswer,null)
})

test("reject altered order, duplicate attempts, changed notes, forged prompts, answers and scores",async()=>{
  const original=await trial()
  for(const mutate of [
    x=>x.rows.reverse(),
    x=>x.plan[3].code=x.plan[0].code,
    x=>x.lines[3].body="【原件3】丙方复核",
    x=>{x.lines[6].body+="伪造"; x.rows[0].calls[2].hash=hash(x.lines[6].body)},
    x=>x.lines[7].body="篡改",
    x=>x.results[3].correct=1,
    x=>x.lines.pop()
  ]){
    const copy=structuredClone(original)
    mutate(copy)
    await assert.rejects(audit(copy))
  }
})
