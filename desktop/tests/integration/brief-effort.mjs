// Organizer only. prepare <trial> deals three ten-card decks to pilot-effort.mjs.
// collect <trial> replays those logs and remasks the originals and all revisions.
// Only union.json goes to the graders. Timings are simulated, not human timings.
import assert from "node:assert/strict"
import { createHash, randomInt, randomUUID } from "node:crypto"
import { mkdirSync, readFileSync, writeFileSync } from "node:fs"
import { basename, join, resolve } from "node:path"
import { fileURLToPath } from "node:url"
import { hasBrief, jobsFile } from "./pilot-contrast.mjs"

const arms = [..."SABCX"], operators = [..."abc"]
function taskIds(series) {
  assert(hasBrief(series))
  return [1,2,3].map(n=>series+n)
}
const hash = data => createHash("sha256").update(data).digest("hex")
const bytes = obj => JSON.stringify(obj,null,2)+"\n"
const read = path => readFileSync(path,"utf8")
const get = path => JSON.parse(read(path))
const put = (path,obj) => writeFileSync(path,bytes(obj),{flag:"wx", mode:0o600})
const count = n => Number.isSafeInteger(n) && n>=0
function shuffle(xs) {
  xs=[...xs]
  for(let i=xs.length-1;i>0;i--){
    const j=randomInt(i+1)
    ;[xs[i],xs[j]]=[xs[j],xs[i]]
  }
  return xs
}

// Scores can reuse duplicate answers, but timing must include every attempt.
function original(folder,tasks) {
  const planFile=read(join(folder,"sealed/plan.json"))
  const log=read(join(folder,"sealed/rows.jsonl"))
  const ballot=read(join(folder,"ballot.json"))
  const plan=JSON.parse(planFile)
  const series=plan.schedule[0].id[0], ids=taskIds(series)
  const source=jobsFile(series)
  const material=read(tasks??new URL(source,import.meta.url))
  const {jobs}=JSON.parse(material)
  const expected=Object.entries(plan.conditions.files).filter(([path])=>/^multi-agent-contrast(-[a-z])?\.json$/.test(basename(path)))
  assert(expected.length===1 && basename(expected[0][0])===basename(source) && expected[0][1]===hash(material))
  assert.deepEqual(jobs.map(j=>j.id),ids)
  assert(jobs.every(j=>j.goal.trim() && j.docs.length===2 && j.docs.every(d=>d.trim())))
  const scheduled=new Map()
  for(const {id,round,codes} of plan.schedule) {
    assert(ids.includes(id) && [0,1].includes(round))
    assert.deepEqual(Object.keys(codes).sort(),[...arms].sort())
    for(const [arm,code] of Object.entries(codes)){
      assert(typeof code==="string" && code.trim() && !scheduled.has(code))
      scheduled.set(code,{id,round,arm})
    }
  }
  assert.equal(scheduled.size,30)
  const rows=log.trim().split(/\r?\n/).map(s=>JSON.parse(s))
  const byCode=new Map(rows.map(r=>[r.code,r]))
  const papers=new Map()
  for(const {code,id,answer} of JSON.parse(ballot)){
    const row=byCode.get(code)
    assert(row && row.id===id && typeof answer==="string" && row.answerHash===hash(answer))
    const key=id+":"+row.answerHash
    assert(!papers.has(key))
    papers.set(key,answer)
  }
  const bySlot=new Map()
  for(const r of rows) {
    const {id,round,arm,code,wallMs,cost}=r
    assert.deepEqual(scheduled.get(code),{id,round,arm})
    scheduled.delete(code)
    const answer=papers.get(id+":"+r.answerHash)
    assert(answer!==undefined && count(wallMs) && count(cost))
    const {docs,goal}=jobs.find(j=>j.id===id)
    bySlot.set([id,round,arm].join(),{id,round,arm,code,wallMs,answer,docs,goal})
  }
  assert(!scheduled.size && bySlot.size===30)
  const stamp=hash([planFile,log,ballot,material,read(new URL("./pilot-effort.mjs",import.meta.url))].map(hash).join())
  return {bySlot,stamp,ids}
}

// Mirror each operator's arm order onto the next operator. Every arm has
// average slot 5.5, appears once per half per operator and never repeats
// adjacently. Rotate tasks again in half two to separate the two replicates.
export function deal(bySlot,layout) {
  const {methods,tasks,coins,codes}=layout
  assert.deepEqual([...methods].sort(),[...arms].sort())
  assert.deepEqual([...tasks].sort(),taskIds(tasks[0][0]))
  assert(coins.length===5 && coins.every(c=>[0,1].includes(c)))
  assert(codes.length===30 && new Set(codes).size===30)
  return operators.map((operator,i)=>Array.from({length:10},(_,pos)=>{
    const half=Number(pos>=5)
    const j=((half?9-pos:pos)+1+(i+half)%3)%5
    const id=tasks[(i+j+half)%3]
    const row=bySlot.get([id,coins[j]^half,methods[j]].join())
    const {goal,docs,answer}=row
    const code=codes[i*10+pos]
    assert(/^[0-9a-f]{10}$/.test(code))
    return {row,operator,slot:pos+1,card:{id,code,answer,goal,docs}}
  }))
}

export function prepare(folder,tasks) {
  const {bySlot,stamp,ids}=original(folder,tasks)
  const layout={stamp,methods:shuffle(arms),tasks:shuffle(ids),coins:arms.map(()=>randomInt(2)),
    codes:Array.from({length:30},()=>randomUUID().replaceAll("-","").slice(0,10))}
  const decks=deal(bySlot,layout)
  mkdirSync(join(folder,"ops"),{mode:0o700})
  put(join(folder,"sealed/assignment.json"),layout)
  for(const deck of decks)put(join(folder,"ops","deck-"+deck[0].operator+".json"),deck.map(x=>x.card))
}

// Rebuild charges and text from the same operations as pilot-effort.mjs.
function verify(card,r,previous) {
  assert(r.id===card.id && r.code===card.code && r.original===card.answer)
  const times=[r.startedAt,...r.openings.map(o=>o.at),r.verifiedAt,...r.edits.map(e=>e.at),r.finishedAt]
  for(const time of times){
    assert(count(time) && time>=previous && time<=Date.now())
    previous=time
  }
  assert(r.verifyMs===r.verifiedAt-r.startedAt && r.reworkMs===r.finishedAt-r.verifiedAt)
  const reads=r.openings.flatMap(({numbers})=>{
    assert(Array.isArray(numbers) && numbers.length && numbers.every(n=>count(n)&&n>0&&n<=card.docs.length))
    return numbers
  })
  assert.deepEqual(r.reads,reads)
  assert(r.readCount===reads.length && r.uniqueReads===new Set(reads).size && r.repeatReads===r.readCount-r.uniqueReads)
  let answer=card.answer, volume=0
  for(const {before,after,chars} of r.edits) {
    assert(typeof before==="string" && typeof after==="string" && before!==after)
    const start=answer.indexOf(before)
    assert(start>=0 && start===answer.lastIndexOf(before))
    const a=[...before],b=[...after],limit=Math.min(a.length,b.length)
    let left=0, right=0
    while(left<limit && a[left]===b[left])left++
    while(left+right<limit && a.at(-1-right)===b.at(-1-right))right++
    assert.equal(chars,a.length+b.length-2*(left+right))
    volume+=chars
    answer=answer.slice(0,start)+after+answer.slice(start+before.length)
  }
  assert((!r.edits.length || answer.trim()) && r.answer===answer && r.editChars===volume && r.changed===(r.original!==answer))
}

function summary(rows) {
  const totals={},medians={}
  for(const metric of ["waitMs","verifyMs","reworkMs","effortMs","totalMs","readCount","uniqueReads","repeatReads","editChars"]){
    const values=rows.map(r=>r[metric]).sort((x,y)=>x-y)
    assert.equal(values.length,6)
    totals[metric]=values.reduce((a,b)=>a+b,0)
    medians[metric]=(values[2]+values[3])/2
  }
  return {attempts:rows.length,changed:rows.filter(r=>r.changed).length,totals,medians}
}

function rebuild(folder,tasks,saved) {
  const masks=new Map(saved?.map(({id,answer,code})=>[id+":"+hash(answer),code]))
  if(saved)assert.equal(masks.size,saved.length)
  const {bySlot,stamp}=original(folder,tasks)
  const layout=get(join(folder,"sealed/assignment.json"))
  assert.equal(stamp,layout.stamp)
  const pool=new Map(), mapping=[]
  const mask=(id,answer)=>{
    const key=id+":"+hash(answer)
    if(!pool.has(key)){
      const code=saved?masks.get(key):randomUUID().slice(0,12)
      assert(typeof code==="string" && code.trim())
      pool.set(key,{id,code,answer})
    }
    return pool.get(key).code
  }
  for(const deck of deal(bySlot,layout)) {
    const op=deck[0].operator
    const dir=join(folder,"ops",op)
    const input=bytes(deck.map(x=>x.card))
    assert(read(join(folder,"ops","deck-"+op+".json"))===input && read(join(dir,"deck.json"))===input)
    const state=get(join(dir,"effort.json"))
    assert(state.version===1 && state.simulated===true && state.current===null && state.deckHash===hash(input))
    assert(state.total===deck.length && state.results.length===deck.length)
    let previous=0
    for(const [i,{row,card,operator,slot}] of deck.entries()){
      const r=state.results[i]
      verify(card,r,previous)
      previous=r.finishedAt
      const {id,round,arm,code,wallMs:waitMs}=row
      const {verifyMs,reworkMs,readCount,uniqueReads,repeatReads,changed,editChars}=r
      const effortMs=verifyMs+reworkMs
      mapping.push({id,round,arm,code,pre:mask(id,r.original),post:mask(id,r.answer),operator,slot,
        waitMs,verifyMs,reworkMs,effortMs,totalMs:effortMs+waitMs,readCount,uniqueReads,repeatReads,changed,editChars})
    }
    // The CLI timestamps its save after recording the last delivery.
    assert(count(state.updatedAt) && previous<=state.updatedAt && state.updatedAt<=Date.now())
  }
  assert.equal(new Set(mapping.map(r=>r.code)).size,30)
  const union=saved??shuffle(pool.values())
  assert.equal(pool.size,union.length)
  assert.equal(new Set(union.map(r=>r.code)).size,union.length)
  const result=Object.fromEntries(arms.map(arm=>[arm,summary(mapping.filter(r=>r.arm===arm))]))
  return {mapping,union,result}
}

export function replayEffort(folder,tasks) {
  const union=get(join(folder,"union.json"))
  const data=rebuild(folder,tasks,union)
  assert.deepEqual(data.mapping,get(join(folder,"sealed/effort-map.json")))
  assert.deepEqual(data.result,get(join(folder,"effort-summary.json")))
  return data
}

export function collect(folder,tasks) {
  const {mapping,union,result}=rebuild(folder,tasks)
  put(join(folder,"sealed/effort-map.json"),mapping)
  put(join(folder,"effort-summary.json"),result)
  put(join(folder,"union.json"),union)
  return result
}

if(process.argv[1] && resolve(process.argv[1])===fileURLToPath(import.meta.url)){
  const [cmd,folder]=process.argv.slice(2)
  try {
    assert(folder && process.argv.length===4)
    if(cmd==="prepare"){
      prepare(folder)
      console.log("已生成三套匿名卷，每人十份。")
    }else if(cmd==="collect")console.log(JSON.stringify(collect(folder),null,2))
    else throw Error()
  } catch(error){
    console.error(error.code==="EEXIST"?"试验文件已存在，未覆盖。":"核验中止，请检查计划、原卷、分配、三份计时记录及输出目录。")
    process.exitCode=1
  }
}
