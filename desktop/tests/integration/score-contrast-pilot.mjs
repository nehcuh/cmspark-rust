// node score-contrast-pilot.mjs <trial> <isolated QA conversations.sqlite3> <grades-1.json> <grades-2.json>
// Fail closed on incomplete records. Never print the QA conversations.
import assert from "node:assert/strict"
import { readFileSync } from "node:fs"
import { join, resolve } from "node:path"
import { fileURLToPath } from "node:url"
import { DatabaseSync } from "node:sqlite"
import { ballot, conditions, loadJobs, sealed, sha, trial } from "./pilot-contrast.mjs"

export function loadTrial(dir,qa) {
  const read=name=>readFileSync(join(dir,name),"utf8").trimEnd()
  const log=name=>read("sealed/"+name+".jsonl").split(/\r?\n/).map(x=>JSON.parse(x))
  const db=new DatabaseSync(qa,{readOnly:true})
  try {
    return {
      plan:JSON.parse(read("sealed/plan.json")),masked:JSON.parse(read("ballot.json")),
      calls:log("calls"), rows:log("rows"),
      lines:db.prepare("SELECT thread,user,state,body FROM lines ORDER BY id LIMIT 123").all(),
    }
  } finally {db.close()}
}

function checkSchedule(schedule,jobs) {
  assert.equal(schedule.length,6)
  const codes=new Set()
  for(const [index,s] of schedule.entries()){
    const first=schedule[5-index]
    assert.equal(s.round,Number(index>=3))
    assert.equal(s.id,first.id)
    assert.equal(typeof s.removeFirst,"boolean")
    assert.equal(s.removeFirst,!first.removeFirst)
    assert.deepEqual(s.order,[...first.order].reverse())
    const offset=jobs.findIndex(j=>j.id===s.id)
    assert(offset>=0)
    const order="ABCAB".slice(offset,offset+3).split("")
    assert.deepEqual(s.order,s.round?order.reverse():order)
    assert.deepEqual(Object.keys(s.codes).sort(),["A","B","C","X"])
    for(const code of Object.values(s.codes)){
      assert.match(code,/^[0-9a-f]{8}-[0-9a-f]{3}$/)
      assert(!codes.has(code))
      codes.add(code)
    }
  }
  assert.equal(new Set(schedule.slice(0,3).map(s=>s.id)).size,3)
}

export async function replay({plan,masked,calls,rows,lines}) {
  const jobs=loadJobs()
  assert.deepEqual(plan.conditions,conditions())
  checkSchedule(plan.schedule,jobs)
  assert.equal(lines.length,(calls.length+1)*2)
  const threads=new Set()
  function turn(i,hash,answer){
    const [q,a]=lines.slice(2*i,2*i+2)
    assert(q.user===1 && a.user===0 && q.thread===a.thread && !threads.has(q.thread))
    assert(!q.state && !a.state && sha(q.body)===hash && a.body.trim()===answer.trim(),"unexpected saved turn "+i)
    threads.add(q.thread)
  }
  assert(lines[1].body.includes("已就绪"))
  turn(0,sha("仅回复中文三个字：已就绪"),lines[1].body)
  assert.equal(new Set(calls.map(c=>c.systemHash)).size,1)
  let index=0
  const derived=[]
  for(const spec of plan.schedule){
    const job=jobs.find(j=>j.id===spec.id)
    const group=await trial(job,spec,async ({prompt,cap,seed,timeoutMs})=>{
      const r=calls[index++]
      assert(r && sha(prompt)===r.hash && cap===r.cap && seed===r.seed && timeoutMs===r.timeoutMs)
      assert(typeof r.textOnly==="boolean")
      turn(index,r.hash,r.finish==="length"?"本步输出达到长度上限，中间稿可能不完整。":r.text)
      return r
    })
    const c=group.find(r=>r.arm==="C"), x=group.find(r=>r.arm==="X")
    assert.equal(c.systemHash,x.systemHash)
    assert.equal(c.finalHash===x.finalHash,!c.notes?.flat().length)
    derived.push(...group)
  }
  assert.equal(index,calls.length)
  assert(sha(JSON.stringify(sealed(derived)))===sha(JSON.stringify(rows)),"result mismatch")
  assert(sha(JSON.stringify(ballot(derived)))===sha(JSON.stringify(masked)),"ballot mismatch")
  return derived
}

function gradeMap(grades,masked) {
  assert(Array.isArray(grades) && grades.length===masked.length)
  const map=new Map()
  for(const g of grades){
    const paper=masked.find(x=>x.code===g.code)
    assert(paper && !map.has(g.code))
    assert([g.claims,g.traced,g.missing,g.wrong].every(n=>Number.isSafeInteger(n)&&n>=0))
    assert(g.traced<=g.claims && typeof g.critical==="boolean" && typeof g.note==="string" && g.note.trim())
    assert(paper.answer || (!g.claims && !g.traced))
    map.set(g.code,{...g,pass:g.claims>0 && g.traced===g.claims && !g.wrong && !g.missing && !g.critical})
  }
  return map
}

const sum=(rows,f)=>rows.reduce((n,r)=>n+f(r),0)
export function score(rows,calls,reviews) {
  const masked=ballot(rows)
  assert.equal(reviews.length,2)
  const maps=reviews.map(gs=>gradeMap(gs,masked))
  const results=rows.map(r=>{
    const code=masked.find(p=>p.id===r.id && p.answer===r.answer).code
    const grades=maps.map(m=>m.get(code))
    return {id:r.id, round:r.round+1, arm:r.arm, code, failure:r.failure,
      received:r.notes?.filter(ids=>ids.length).length??null,
      cost:r.cost,wallMs:r.wallMs,discarded:r.discarded,
      pass:!r.failure && grades.every(g=>g.pass),critical:grades.some(g=>g.critical),
      disagree:grades[0].pass!==grades[1].pass}
  })
  const totals={}
  for(const arm of "ABCX"){
    const rs=results.filter(r=>r.arm===arm)
    const raw=rows.filter(r=>r.arm===arm)
    totals[arm]={passed:rs.filter(r=>r.pass).length,critical:rs.filter(r=>r.critical).length,
      disagree:rs.filter(r=>r.disagree).length,failures:rs.filter(r=>r.failure).length,
      calls:sum(raw,r=>r.calls),discarded:sum(raw,r=>r.discarded),discardedTokens:sum(raw,r=>r.discardedTokens),
      tokens:sum(rs,r=>r.cost),wallMs:sum(rs,r=>r.wallMs),
      medianMs:rs.map(r=>r.wallMs).sort((x,y)=>x-y).slice(2,4).reduce((n,t)=>n+t,0)/2,
      reviewers:maps.map(m=>Object.fromEntries(["pass","claims","traced","missing","wrong"].map(k=>
        [k,sum(rs,r=>Number(m.get(r.code)[k]))])))}
  }
  const pairs={}
  for(const key of ["BA","CX","CB","CA"]){
    const diff=results.filter(r=>r.arm===key[0]).map(r=>{
      const other=results.find(x=>x.arm===key[1]&&x.round===r.round&&x.id===r.id)
      return Number(r.pass)-Number(other.pass)
    })
    pairs[key]={better:diff.filter(d=>d>0).length,worse:diff.filter(d=>d<0).length,same:diff.filter(d=>!d).length}
  }
  return {unique:masked.length,physical:{calls:calls.length,tokens:sum(calls,c=>c.input+c.output),
    wallMs:sum(calls,c=>c.wallMs),truncated:calls.filter(c=>c.finish==="length").length},
    totals,pairs,results}
}

if(process.argv[1] && resolve(process.argv[1])===fileURLToPath(import.meta.url)){
  const [dir,qa,...files]=process.argv.slice(2)
  assert(files.length===2 && resolve(files[0])!==resolve(files[1]))
  try {
    const data=loadTrial(dir,qa)
    const rows=await replay(data)
    const grades=files.map(f=>JSON.parse(readFileSync(f,"utf8")))
    console.log(JSON.stringify(score(rows,data.calls,grades),null,2))
  } catch {
    console.error("Scoring stopped. Check the frozen plan, saved turns, ballot and both grade files.")
    process.exitCode=1
  }
}
