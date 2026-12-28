import assert from "node:assert/strict"
import { spawnSync } from "node:child_process"
import { createHash } from "node:crypto"
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { join } from "node:path"
import test from "node:test"
import { fileURLToPath } from "node:url"
import { collect, prepare, replayEffort } from "./brief-effort.mjs"
import { compare } from "./score-brief-effort.mjs"

const hash=data=>createHash("sha256").update(data).digest("hex")
const arms=[..."SABCX"]
const ops=[..."abc"]
const read=p=>JSON.parse(readFileSync(p))
const write=(p,o)=>writeFileSync(p,JSON.stringify(o))

function fixture(t,series="P") {
  const root=mkdtempSync(join(tmpdir(),"brief effort-"))
  t.after(()=>rmSync(root,{recursive:true,force:true}))
  const path=p=>join(root,p)
  const name="multi-agent-contrast-"+series.toLowerCase()+".json"
  const tasks=series==="P"?path("synthetic.json"):undefined
  if(tasks)write(tasks,{jobs:["P1","P2","P3"].map(id=>({id,goal:id+"如何核验？",docs:[id+"甲",id+"乙"]}))})
  const source=tasks??new URL("../../../docs/design/"+name,import.meta.url)
  const {jobs}=read(source)
  const files={["../"+name]:hash(readFileSync(source))}
  const rows=[],schedule=[],ballot=[]
  for(const {id} of jobs)for(const round of [0,1]){
    const codes={}
    for(const arm of arms){
      const code=arm+id+round
      const answer=arm==="X"?"":"同稿"
      codes[arm]=code
      rows.push({id,round,arm,code,wallMs:10+round,cost:5,answerHash:hash(answer)})
      if(!ballot.some(b=>b.id===id && b.answer===answer))ballot.push({id,code,answer})
    }
    schedule.push({id,round,codes})
  }
  mkdirSync(path("sealed"))
  write(path("sealed/plan.json"),{schedule,conditions:{files}})
  writeFileSync(path("sealed/rows.jsonl"),rows.map(r=>JSON.stringify(r)).join("\n"))
  write(path("ballot.json"),ballot)
  const deal=()=>prepare(root,tasks)
  const finish=()=>collect(root,tasks)
  const deck=op=>read(path("ops/deck-"+op+".json"))
  const log=op=>path("ops/"+op+"/effort.json")
  function simulate(op) {
    const dir=path("ops/"+op)
    mkdirSync(dir)
    const data=readFileSync(path("ops/deck-"+op+".json"))
    writeFileSync(join(dir,"deck.json"),data)
    const results=deck(op).map(({id,code,answer:original},i)=>{
      const startedAt=1000*i+1,verifiedAt=startedAt+80,finishedAt=verifiedAt+20
      const edited=i===0
      return {id,code,original,answer:edited?"改🌟":original,startedAt,verifiedAt,finishedAt,
        reads:[1,2,1],openings:[{numbers:[1,2,1],at:startedAt+1}],readCount:3,uniqueReads:2,repeatReads:1,
        changed:edited,verifyMs:80,reworkMs:20,editChars:edited?original.length+2:0,
        edits:edited?[{before:original,after:"改🌟",chars:original.length+2,at:verifiedAt+10}]:[]}
    })
    write(log(op),{version:1,simulated:true,total:10,deckHash:hash(data),current:null,results,updatedAt:results.at(-1).finishedAt})
  }
  return {path,deck,deal,finish,simulate,log}
}

for(const series of ["Q","R"])test(series+" loads the designated jobs from the plan and rejects mixed schedules",t=>{
  const {path,deck,deal,finish,simulate}=fixture(t,series)
  const file=path("sealed/plan.json"), plan=read(file)
  plan.schedule[0].id="P1"
  write(file,plan)
  assert.throws(deal)
  plan.schedule[0].id=series+"1"
  write(file,plan)
  deal()
  for(const op of ops){
    assert(deck(op).every(({id})=>[1,2,3].some(n=>id===series+n)))
    simulate(op)
  }
  const result=finish()
  assert.deepEqual(replayEffort(path(".")).result,result)
})

test("30 separately timed submissions, balanced order and no method in the anonymous union",t=>{
  const {path,deck,deal,finish,simulate}=fixture(t)
  deal()
  assert.throws(deal)
  for(const op of ops){
    assert.equal(deck(op).length,10)
    for(const c of deck(op))assert.deepEqual(Object.keys(c).sort(),["answer","code","docs","goal","id"])
    simulate(op)
  }
  const result=finish()
  const mapping=read(path("sealed/effort-map.json"))
  const union=read(path("union.json"))
  assert.equal(mapping.length,30)
  assert.equal(union.length,6+new Set(mapping.filter(r=>r.changed).map(r=>r.id)).size)
  assert.equal(new Set(union.map(r=>r.code)).size,union.length)
  assert.equal(new Set(union.map(r=>r.id+":"+r.answer)).size,union.length)
  for(const paper of union)assert.deepEqual(Object.keys(paper).sort(),["answer","code","id"])
  for(const x of mapping){
    const card=deck(x.operator)[x.slot-1]
    assert.equal(union.find(b=>b.code===x.pre).answer,card.answer)
    assert.equal(union.find(b=>b.code===x.post).answer,x.changed?"改🌟":card.answer)
    assert.equal(x.pre===x.post,!x.changed)
    assert.equal(x.code,x.arm+x.id+x.round)
    assert.equal(x.totalMs,110+x.round)
  }
  for(const arm of arms){
    assert.equal(result[arm].attempts,6)
    assert.equal(result[arm].medians.totalMs,110.5)
    assert.equal(result[arm].totals.readCount,18)
    assert.equal(result[arm].totals.effortMs,600)
    const group=mapping.filter(r=>r.arm===arm)
    assert.equal(group.reduce((n,r)=>n+r.slot,0),33)
    for(const id of ["P1","P2","P3"])assert.equal(new Set(group.filter(r=>r.id===id).map(r=>r.operator)).size,2)
  }
  for(const op of ops){
    const rows=mapping.filter(r=>r.operator===op)
    for(const start of [0,5])assert.deepEqual(rows.slice(start,start+5).map(r=>r.arm).sort(),[...arms].sort())
    for(const row of rows.slice(1)){
      const prior=rows[row.slot-2]
      assert(row.id!==prior.id && row.arm!==prior.arm)
    }
    assert.equal(rows.filter(r=>r.round===1).length,5)
  }
  assert.throws(finish)
  assert.deepEqual(read(path("union.json")),union)
  const replay=()=>replayEffort(path("."),path("synthetic.json"))
  assert.deepEqual(replay().result,result)
  write(path("sealed/effort-map.json"),mapping.toReversed())
  assert.throws(replay)
  write(path("sealed/effort-map.json"),mapping)
  union[0].answer+="伪造"
  write(path("union.json"),union)
  assert.throws(replay)
})

test("a faster rewrite or lower wait alone cannot establish lower checking effort",()=>{
  const quality={passed:3,tokens:100,medianMs:100,reviewers:[{claims:6,traced:5,pass:3},{claims:3,traced:3,pass:3}]}
  const fast={waitMs:80,reworkMs:0,effortMs:80,totalMs:160}
  const slow={waitMs:100,reworkMs:0,effortMs:100,totalMs:200}
  const result=(c={},post={},time={})=>compare({...quality,...c},quality,{...quality,...post},quality,{...fast,...time},slow)
  assert.equal(result({passed:4,tokens:120,medianMs:120}).quality,true)
  assert.equal(result({passed:4,tokens:121}).quality,false)
  assert.equal(result({},{},{waitMs:81}).efficiency,false)
  assert.equal(result({},{},{effortMs:81}).effort,false)
  assert.equal(result({},{passed:2}).effort,false)
  assert.equal(result({}, {reviewers:[quality.reviewers[0],{claims:3,traced:2,pass:3}]}).effort,false)
  assert.equal(result().effort,true)
})

test("reject missing attempts, changed jobs or papers, mismatched clocks, sources or edits",t=>{
  const {path,deal,finish,simulate,log}=fixture(t)
  const ballots=read(path("ballot.json"))
  write(path("ballot.json"),ballots.slice(1))
  assert.throws(deal)
  write(path("ballot.json"),ballots)
  deal()
  ops.forEach(simulate)
  const original=read(log("a"))
  original.updatedAt+=2
  for(const change of [
    x=>x.results.pop(), x=>x.results.reverse(),x=>x.results[1].startedAt-=999,x=>x.updatedAt=1,
    x=>x.current={}, x=>x.results[0].original+="extra",x=>x.results[1].verifyMs++,
    x=>x.results[0].edits[0].before+="extra",x=>x.results[0].edits[0].chars++,
    x=>x.results[0].edits[0].at=1,x=>x.results[0].openings[0].at=82,
    x=>x.results[0].openings[0].numbers[0]=3,x=>x.results[0].readCount++,
    x=>x.results[0].changed=false,x=>x.results[0].answer+="extra",x=>x.deckHash="bad",
  ]){
    const bad=structuredClone(original)
    change(bad)
    write(log("a"),bad)
    assert.throws(finish)
    assert(!existsSync(path("union.json")) && !existsSync(path("sealed/effort-map.json")))
  }
  write(log("a"),original)
  write(path("synthetic.json"),{jobs:[]})
  assert.throws(finish)
})

test("dealt cards and measured changes round-trip through the real operator CLI",t=>{
  const {path,deal,deck,simulate,finish}=fixture(t)
  deal()
  simulate("b")
  simulate("c")
  const script=fileURLToPath(new URL("./pilot-effort.mjs",import.meta.url))
  const run=(args,input)=>{
    const r=spawnSync(process.execPath,[script,path("ops/a"),...args],{input,encoding:"utf8"})
    assert.equal(r.status,0,r.stderr)
    return r.stdout
  }
  for(const [i,card] of deck("a").entries()){
    const shown=run(i?["begin"]:["begin",path("ops/deck-a.json")])
    assert(shown.includes(card.code) && !shown.includes(card.docs[0]))
    if(i>0)run(["verify",card.code,"keep"])
    else{
      run(["read",card.code,"1"])
      run(["verify",card.code])
      run(["fix",card.code,"--rewrite"],"人工复核🌟\r\n")
      run(["done",card.code])
    }
  }
  finish()
  const rows=read(path("sealed/effort-map.json")).filter(r=>r.operator==="a")
  assert.equal(rows[0].readCount,1)
  assert.equal(rows.filter(r=>r.changed).length,1)
  assert.equal(rows[1].reworkMs,0)
})
