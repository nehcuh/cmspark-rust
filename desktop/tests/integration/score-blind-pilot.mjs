// Reveal only after the reviewers have returned all anonymous ballots.
// Usage: node score-blind-pilot.mjs <run folder> <new output folder> <score1.json> ...
import { createHash } from "node:crypto"
import { mkdirSync, readFileSync, writeFileSync } from "node:fs"
import { join } from "node:path"
import assert from "node:assert/strict"
import * as pilot from "./installed-blind-pilot.mjs"

const [root,out,...files]=process.argv.slice(2)
const read=f=>JSON.parse(readFileSync(f,"utf8").replace(/^\uFEFF/,""))
const hash=v=>createHash("sha256").update(v).digest("hex")
const {plan,srcHash,scopeHash,recheckHash,claimsHash,jobsHash,model,caps,recoverNotes=false,checkAttribution=false}=read(join(root,"sealed","plan.json"))
const withClaims=claimsHash!=null
if(withClaims) {
  assert(recheckHash,"missing review guidance")
  assert.equal(claimsHash,hash(pilot.claimsGuide),"changed claims guidance")
}
const {study="",answerHash}=read(join(root,"sealed","plan.json"))
if(study)assert.equal(answerHash,hash(pilot.answerGuide),"changed question guidance")
const jobs=pilot.cases(!!recheckHash,withClaims,recoverNotes,checkAttribution,study)
assert.equal(model,pilot.model)
assert.deepEqual(caps,[320,320,460])
if(recheckHash) {
  assert.equal(recheckHash,hash(pilot.recheck),"changed review guidance")
  assert(scopeHash)
}
if(scopeHash)assert.equal(hash(pilot.scope),scopeHash,"changed source instructions")
assert.equal(jobsHash,hash(JSON.stringify(jobs)),"changed materials")
assert.equal(srcHash,hash(readFileSync(new URL("./installed-blind-pilot.mjs",import.meta.url))),"changed prompts")
const rows=readFileSync(join(root,"sealed","attempts.jsonl"),"utf8").trim().split("\n").map(s=>JSON.parse(s))
const cards=["synthetic","transfer"].flatMap(name=>{
  const batch=read(join(root,name+".json"))
  assert(batch.every(c=>c.id.startsWith("S")===(name==="synthetic")),"wrong ballot file")
  return batch
})
const votes=files.flatMap(read)
const indexes=xs=>xs.map(v=>v.code).sort()
assert.equal(new Set(indexes(plan)).size,plan.length)
for(const {id} of jobs){
  const first=[]
  for(const repeat of [0,1]){
    const arms=plan.filter(p=>p.id===id && p.repeat===repeat).map(p=>p.method)
    assert.deepEqual([...arms].sort(),id==="S1"?["lookup"]:["self","split"])
    first.push(arms[0])
  }
  if(id!=="S1")assert.notEqual(first[0],first[1],"missing order reversal")
}
assert.equal(plan.length,jobs.length*4-(recoverNotes?0:2))
for(const xs of [rows,cards,votes]) assert.deepEqual(indexes(xs),indexes(plan),"missing or repeated attempts")
const nonneg=n=>Number.isSafeInteger(n)&&n>=0
const total=(rows,name)=>rows.some(r=>!nonneg(r[name])) ? null : rows.reduce((v,r)=>v+r[name],0)
const results=rows.map(({id,repeat,method,code,calls,wallMs,failure,confirmations,userWaitMs},i)=>{
  assert.deepEqual({id,repeat,method,code},plan[i])
  const card=cards.find(v=>v.code===code)
  assert.equal(id,card.id)
  assert.equal(hash(card.answer),rows[i].answerHash)
  const {claims,traced,missing,wrong,critical,note}=votes.find(v=>v.code===code)
  assert([claims,traced,missing,wrong,wallMs,confirmations,userWaitMs].every(nonneg))
  assert(traced<=claims && typeof critical==="boolean" && typeof note==="string" && note.trim().length>0)
  assert(failure ? !card.answer && claims+traced+missing+wrong===0 : claims>0 && !!card.answer)
  const stages = id==="S1"?[2]:id==="S7"?
    method==="split"?[0,1,2,0,2]:[0,1,2,0,1,2]:
    id==="S6"&&method==="split"?[0,2]:[0,1,2]
  if(!failure)assert.deepEqual(calls.map(c=>c.stage),stages)
  for(const c of calls){
    if(c.discarded) assert(recoverNotes && c.finish==="length" && (c.stage===0||c.stage===1))
    if(recoverNotes && !failure)assert(c.discarded || c.finish==="stop")
  }
  assert(calls.every(c=>c.cap===caps[c.stage] && c.seed===22700+repeat*10+c.stage))
  const within=calls.length<=(id==="S7"?6:method==="lookup"?1:3) && wallMs<=(id==="S7"?240000:120000)
    && calls.every(c=>c.input+c.output<=8192 && c.output<=caps[c.stage])
  const correct=Number(within && !failure && !!card.answer && claims===traced && !missing && !wrong && !critical)
  return {id,repeat:repeat+1,method,code,correct,critical,claims,traced,missing,wrong,within,wallMs,
    calls:calls.length,input:total(calls,"input"),output:total(calls,"output"),confirmations,userWaitMs,
    textOnlyChoices:calls.filter(c=>c.textOnly===true).length,
    unmetered:calls.filter(c=>!nonneg(c.input)||!nonneg(c.output)).length,
    finish:calls.map(c=>c.finish??null),
    discardedNotes:calls.filter(c=>c.discarded).length,
    price:null,humanReviewMs:null,humanReworkMs:null,failure:failure??null,note}
})
const summary=[]
const groups=study?[study]:checkAttribution?["G"]:recoverNotes?["F"]:withClaims?["S1","S","N","V"]:recheckHash?["S1","S","N"]:["S1","S","R","T"]
for(const group of groups)for(const method of group==="S1"?["lookup"]:["self","split"]){
  const subset=results.filter(r=>r.method===method && r.id.startsWith(group))
  const counts=Object.fromEntries(["correct","claims","traced","missing","wrong","wallMs","calls","input","output"]
    .map(k=>[k,total(subset,k)]))
  summary.push({group,method,n:subset.length,...counts,critical:subset.filter(r=>r.critical).length,
    failed:subset.filter(r=>r.failure).length,over:subset.filter(r=>!r.within).length})
}
mkdirSync(out,{recursive:true})
const write=(name,text)=>writeFileSync(join(out,name),text,{flag:"wx"})
write("results.json",JSON.stringify({srcHash,scopeHash,recheckHash,claimsHash,jobsHash,model,caps,recoverNotes,
  ...(checkAttribution?{checkAttribution:true}:{}),...(study?{study,answerHash}:{}),summary,results},null,2)+"\n")
const lines=["# 同预算逐次判分","",
  "每行是一次完整尝试。单为同一助手草拟、自查、修订，组为分区摘录后汇总。S1 仅作直接摘录检查。耗时为可见侧栏的墙钟时间，包含切换对话、重新核对和调用。输入、输出按本机模型回报计算。费用和人工查证返工时间未测。","",
  "请求尝试包括在侧栏等待选择、尚未到达模型的请求。仅对话列为驱动选择仅发送文字的次数，未使用网页工具。未回报用量时标为未知。","",
  "| 题目 | 轮 | 方法 | 盲号 | 正确 | 严重 | 出处 | 漏项 | 错判 | 秒 | 请求尝试 | 仅对话 | 输入 | 输出 | 复核意见 |",
  "|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|"]
for(const r of [...results].sort((a,b)=>a.id.localeCompare(b.id)||a.repeat-b.repeat||a.method.localeCompare(b.method))){
  const m=({lookup:"摘",self:"单",split:"组"})[r.method]
  lines.push("| "+[r.id,r.repeat,m,r.code,r.correct?"是":"否",r.critical?"是":"否",r.traced+"/"+r.claims,r.missing,r.wrong,
    (r.wallMs/1000).toFixed(2),r.calls,r.textOnlyChoices,r.input??"未知",r.output??"未知",
    [r.failure,r.discardedNotes?"中间稿丢弃 "+r.discardedNotes+" 次":null,r.note].filter(Boolean).join("，").replace(/[|\r\n]/g," ")].join(" | ")+" |")
}
write("attempts.md",lines.join("\n")+"\n")
console.table(summary)
