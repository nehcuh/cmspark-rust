// node score-brief-effort.mjs <trial> <isolated QA conversations.sqlite3>
// Check the originals, timing logs, re-masked union and both reviews before unblinding.
import assert from "node:assert/strict"
import { readFileSync } from "node:fs"
import { join, resolve } from "node:path"
import { fileURLToPath } from "node:url"
import { replayEffort } from "./brief-effort.mjs"
import { ballot } from "./pilot-contrast.mjs"
import { loadTrial, gradeMap, replay, score } from "./score-contrast-pilot.mjs"

function supported(c,b){
  return c.passed>=b.passed && c.reviewers.every(({claims,traced,pass},i)=>{
    const ref=b.reviewers[i]
    return pass>=ref.pass && claims>0 && ref.claims>0 && traced*ref.claims>=ref.traced*claims
  })
}

export function compare(c,b,postC,postB,cTime,bTime){
  const saved=k=>bTime[k]>0 && cTime[k]*5<=bTime[k]*4
  const withinBudget=c.tokens*5<=b.tokens*6
  const quality=(c.passed-b.passed)*100>=15*6 && withinBudget && c.medianMs*5<=b.medianMs*6
  const efficiency=supported(c,b) && withinBudget && (saved("waitMs") || saved("reworkMs"))
  const postStable=supported(postC,postB)
  return {quality,efficiency,withinBudget,postStable,effort:saved("effortMs") && postStable,
    withWait:saved("totalMs") && postStable}
}

export function evaluate(rows,calls,{mapping,union,result:effort},reviews){
  assert.equal(reviews.length,2)
  const grades=reviews.map(gs=>gradeMap(gs,union))
  const papers=new Map(union.map(p=>[p.code,p]))
  const slots=new Map(mapping.map(m=>[m.code,m]))
  const byText=new Map(union.map(p=>[p.id+":"+p.answer,p.code]))
  assert.equal(slots.size,rows.length)
  const revised=rows.map(row=>{
    const m=slots.get(row.code)
    const original=papers.get(m.pre), revision=papers.get(m.post)
    assert(row.id===m.id && row.arm===m.arm && row.round===m.round && row.wallMs===m.waitMs)
    assert(original.id===row.id && original.answer===row.answer && revision.id===row.id)
    assert.equal(m.changed,revision.answer!==row.answer)
    return {...row,answer:revision.answer,failure:m.changed?null:row.failure}
  })
  function assess(batch){
    const masked=ballot(batch)
    return score(batch,calls,grades.map(g=>masked.map(({id,answer,code})=>
      ({...g.get(byText.get(id+":"+answer)),code}))))
  }
  const pre=assess(rows),post=assess(revised)
  // Edits cannot establish causation for the original handoff.
  delete post.handoff
  const decisions={}
  for(const [arm,batch] of Object.entries(effort)){
    const indices=rows.map((_,i)=>i).filter(i=>rows[i].arm===arm)
    assert.equal(indices.length,6)
    assert.equal(batch.medians.waitMs,pre.totals[arm].medianMs)
    batch.rescued=indices.filter(i=>!pre.results[i].pass && post.results[i].pass).length
    batch.spoiled=indices.filter(i=>pre.results[i].pass && !post.results[i].pass).length
    if(arm!=="C")decisions["C"+arm]=compare(pre.totals.C,pre.totals[arm],post.totals.C,
      post.totals[arm],effort.C.medians,batch.medians)
  }
  return {simulated:true,unique:union.length,pre,post,effort,decisions}
}

if(process.argv[1] && resolve(process.argv[1])===fileURLToPath(import.meta.url)){
  const [dir,qa]=process.argv.slice(2)
  try{
    const data=loadTrial(dir,qa)
    const rows=await replay(data)
    const reviews=[1,2].map(i=>JSON.parse(readFileSync(join(dir,"union-score-"+i+".json"),"utf8")))
    console.log(JSON.stringify(evaluate(rows,data.calls,replayEffort(dir),reviews),null,2))
  }catch{
    console.error("Scoring stopped. Check the plan, installed turns, logs, masked revisions and reviews.")
    process.exitCode=1
  }
}
