// node score-contrast-pilot.mjs <trial> <isolated QA conversations.sqlite3> <grades-1.json> <grades-2.json>
// Fail closed on incomplete records. Never print the QA conversations.
import assert from "node:assert/strict"
import { readFileSync } from "node:fs"
import { join, resolve } from "node:path"
import { fileURLToPath } from "node:url"
import { DatabaseSync } from "node:sqlite"
import { ballot, conditions, hasBrief, inputs, loadJobs, sealed, sha, trial } from "./pilot-contrast.mjs"

export function loadTrial(dir,qa) {
  const read=name=>readFileSync(join(dir,name),"utf8").trimEnd()
  const log=name=>read("sealed/"+name+".jsonl").split(/\r?\n/).map(x=>JSON.parse(x))
  const db=new DatabaseSync(qa,{readOnly:true})
  try {
    return {
      plan:JSON.parse(read("sealed/plan.json")),masked:JSON.parse(read("ballot.json")),
      calls:log("calls"), rows:log("rows"),
      lines:db.prepare("SELECT thread,user,state,body FROM lines ORDER BY id LIMIT 135").all(),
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
    const short=hasBrief(s.id[0])
    const blocks=short?"ASBC":"ABC"
    const order=(blocks+blocks).slice(offset,offset+blocks.length).split("")
    assert.deepEqual(s.order,s.round?order.reverse():order)
    assert.deepEqual(Object.keys(s.codes).sort(),short?["A","B","C","S","X"]:["A","B","C","X"])
    for(const code of Object.values(s.codes)){
      assert.match(code,/^[0-9a-f]{8}-[0-9a-f]{3}$/)
      assert(!codes.has(code))
      codes.add(code)
    }
  }
  assert.equal(new Set(schedule.slice(0,3).map(s=>s.id)).size,3)
}

export async function replay({plan,masked,calls,rows,lines}) {
  const series=plan.schedule[0].id[0]
  const jobs=loadJobs(series)
  const expected=conditions(series)
  // M used the pre-fix locator in b0cacd2. Replay still reconstructs and checks
  // every prompt against both the saved transcript and the metered request.
  const mHash="45274ff9239cc1c4c8d324ac2f37decb657dd44028e1a07f2ebe9cf4da7191e1"
  if(series==="M" && plan.conditions.files["./pilot-contrast.mjs"]===mHash) {
    expected.files["./pilot-contrast.mjs"]=mHash
    expected.files["./installed-contrast.mjs"]="88ba0f7bc39cec2fd61e8c38171c9825584c89a868870a86db1d869dd2e5bb1c"
  }
  const frozen={
    N:"ace6c848bf741a764e045ad2471f27b584533d2ade5c808e0ffd6254e4acfad3",
    P:"08e246db976df6b1cd778f5802b0c0b78724871280b348017b50fe9213e6a33c",
    Q:"7d56fb07594ef722e18e43ce3d3c4d9ba1170b79f9b9c33826ef8ae40e89720e",
    R:"2347aa5ce900afa219ac1a1460f568c083b2e0e0e8757b5db67d993b1bec57a2",
    S:"014285e8cb7d1812b007925dc8ee1456847a5f9d336f32a3579f7412e1198f7d",
  }[series]
  if(frozen && plan.conditions.files["./pilot-contrast.mjs"]===frozen)
    expected.files["./pilot-contrast.mjs"]=frozen
  assert.deepEqual(plan.conditions,expected)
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
      turn(index,r.hash,r.finish==="length"?"本步输出达到长度上限，中间稿可能不完整。":
        r.text.trim()?r.text:"本步已结束，模型没有返回文字。")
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

export function gradeMap(grades,masked) {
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
// Charge the two actual reads once. No attribution can be made when the
// paired final prompts were identical, even if the answers happened to differ.
function handoff(rows,calls,results){
  const jobs=loadJobs(rows[0].id[0])
  const readings=[], pairs=[]
  for(const c of rows.filter(r=>r.arm==="C")){
    const job=jobs.find(j=>j.id===c.id)
    const x=rows.find(r=>r.arm==="X" && r.id===c.id && r.round===c.round)
    const text=inputs(job)
    for(const i of [0,1]){
      const hash=sha(text.locate(i))
      const hits=calls.filter(t=>t.hash===hash && t.seed===33100+10*c.round+i)
      assert(hits.length<=1)
      if(!hits.length)continue
      const t=hits[0]
      const status=t.finish==="length"?"truncated":!t.text.trim()?"empty":
        !c.notes?"noFinal":c.notes[i].length?"received":"filtered"
      readings.push({status,tokens:t.input+t.output,wallMs:t.wallMs})
    }
    const routes=c.notes?.filter(ids=>ids.length).length??0
    const pass=arm=>results.find(r=>r.arm===arm && r.id===c.id && r.round===c.round+1).pass
    pairs.push({routes,changed:c.answer!==x.answer,gain:Number(pass("C"))-Number(pass("X"))})
  }
  const valid=pairs.filter(p=>p.routes>0)
  const cost=rs=>({count:rs.length,tokens:sum(rs,r=>r.tokens),wallMs:sum(rs,r=>r.wallMs)})
  return {both:valid.filter(p=>p.routes===2).length,one:valid.filter(p=>p.routes===1).length,
    none:pairs.length-valid.length,comparable:valid.length,changed:valid.filter(p=>p.changed).length,
    improved:valid.filter(p=>p.gain===1).length,regressed:valid.filter(p=>p.gain===-1).length,
    changedWithoutPointers:pairs.filter(p=>!p.routes && p.changed).length,
    all:cost(readings),unused:cost(readings.filter(r=>r.status!=="received")),
    byStatus:Object.fromEntries(["received","empty","filtered","truncated","noFinal"].map(k=>
      [k,cost(readings.filter(r=>r.status===k))]))}
}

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
  const hasShort=rows.some(r=>r.arm==="S")
  for(const arm of hasShort?"SABCX":"ABCX"){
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
  for(const key of ["BA","CX","CB","CA",...(hasShort?["CS","AS","BS","XS"]:[])]){
    const diff=results.filter(r=>r.arm===key[0]).map(r=>{
      const other=results.find(x=>x.arm===key[1]&&x.round===r.round&&x.id===r.id)
      return Number(r.pass)-Number(other.pass)
    })
    pairs[key]={better:diff.filter(d=>d>0).length,worse:diff.filter(d=>d<0).length,same:diff.filter(d=>!d).length}
  }
  return {unique:masked.length,handoff:handoff(rows,calls,results),
    physical:{calls:calls.length,tokens:sum(calls,c=>c.input+c.output),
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
