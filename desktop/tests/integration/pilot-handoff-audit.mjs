// Post-reveal only. node pilot-handoff-audit.mjs <assessment-L> <isolated QA conversations.sqlite3>
// The archived generator is data. Only the repository driver's execute() is run.
import assert from "node:assert/strict"
import { createHash } from "node:crypto"
import { readFileSync } from "node:fs"
import { join, resolve } from "node:path"
import { DatabaseSync } from "node:sqlite"
import { fileURLToPath } from "node:url"
import * as pilot from "./installed-blind-pilot.mjs"

const hash = bytes => createHash("sha256").update(bytes).digest("hex")
const sum = (rows,key) => rows.reduce((n,r)=>n+r[key],0)
const driver = readFileSync(new URL("./installed-blind-pilot.mjs",import.meta.url),"utf8")
const locate = text => text.match(/^  const locate="([^"]+)"$/mu)[1]
const separator = "\n原话定位，须回查全文：\n"

// Taken during this retrospective audit, not before the trial. Pin the ordered
// replies too: a filtered-out line leaves no trace in the final prompt hash.
const snapshots = {
  H:"8de82f37bd99924d76b7b42af6c5d32c1fac9bceeeb4d24ea14095a707eb7126",
  J:"5ebe89ba22f295ff104df0aa5a450b007519eaefdd0d71eb4f7d430f1e560627",
  K:"be4b54734507e71368634a09e4695b357104ea17e7ddb21836bd4d09a59af12c",
  L:"efd4d468cbfcc43079db618ada734874c7aee654fdcab8c415786c0d30a1830d"
}

export function loadAudit(folder,path) {
  const read = name => readFileSync(join(folder,name),"utf8")
  const files = ["generator.mjs","plan.json","attempts.jsonl","results.json"].map(read)
  const [generator,plan,attempts,results] = files
  const {study,...conditions} = JSON.parse(plan)
  assert(Object.hasOwn(snapshots,study))
  const db = new DatabaseSync(path,{readOnly:true})
  let lines
  try {
    lines = db.prepare("SELECT thread,user,state,body FROM lines ORDER BY id LIMIT 99").all()
  } finally { db.close() }
  const fingerprint = hash([...files,JSON.stringify(lines.map(r=>r.body))].map(hash).join(""))
  assert(fingerprint===snapshots[study],"changed assessment or QA records")
  assert(hash(driver)==="7254967e71aab6ab3f787b04ca0a9681243b1db9f240c84627bd76211146d3ef")
  const guide = read("answers.txt").trim()
  const jobs = pilot.cases(true,true,true,true,study)
  assert(hash(generator)===conditions.srcHash && hash(guide)===conditions.answerHash)
  assert(hash(JSON.stringify(jobs))===conditions.jobsHash && hash(pilot.scope)===conditions.scopeHash)
  return {study,jobs,guide,instruction:locate(generator),lines,plan:conditions.plan,
    rows:attempts.trim().split(/\r?\n/).map(s=>JSON.parse(s)),results:JSON.parse(results).results}
}

function checkOrder(jobs,plan,rows,results,lines) {
  assert([plan,rows,results].every(xs=>xs.length===jobs.length*4))
  assert(new Set(plan.map(p=>p.code)).size===plan.length)
  for(const {id} of jobs){
    const order = plan.filter(p=>p.id===id)
    assert.deepEqual(order.map(p=>p.repeat),[0,0,1,1])
    const [a,b,c,d] = order.map(p=>p.method)
    assert.deepEqual([a,b].sort(),["self","split"])
    assert(a===d && b===c)
  }
  // Identical prompts recur in round two. Consume each isolated chat once,
  // in line order, including the unscored warm-up and any failed final call.
  assert(lines.length===2+6*rows.length)
  assert(lines[0].body==="仅回复中文三个字：已就绪" && lines[1].body.includes("已就绪"))
  assert(new Set(lines.map(l=>l.thread)).size===lines.length/2)
  for(const [i,line] of lines.entries()){
    assert(line.thread===lines[i-i%2].thread && line.user===1-i%2 && line.state==="")
  }
}

function usage(calls) {
  const input=sum(calls,"input"), output=sum(calls,"output")
  return {calls:calls.length,input,output,tokens:input+output,wallMs:sum(calls,"wallMs"),modelMs:sum(calls,"modelMs")}
}

// Only the verified suffix counts. All four originals and the driver's
// independent indexes were present even when neither partition contributed.
function handoff(job,calls,prompt,answer) {
  const [,suffix,...extra]=prompt.split(separator)
  assert(!extra.length)
  const quotes = suffix ? suffix.split("\n").map(line=>{
    const [,n,text]=/^【原件([1-4])】(.+)$/u.exec(line)
    return {source:Number(n),text}
  }) : []
  const notes = calls.slice(0,2).map((call,i)=>{
    const selected=quotes.filter(q=>job.partitions[i].includes(q.source-1))
    assert(!call.discarded || !selected.length)
    return {status:call.discarded?"truncated":selected.length?"received":"filtered",
      extracts:selected.length,sources:new Set(selected.map(q=>q.source)).size}
  })
  // A verbatim substring can also come directly from an original. The logs
  // cannot show model attention, usefulness or causal effects on the score.
  return {notes,routes:notes.filter(n=>n.extracts).length,sources:sum(notes,"sources"),
    extracts:quotes.length,verbatimInAnswer:answer?quotes.filter(q=>answer.includes(q.text)).length:null}
}

export async function audit({study,jobs,guide=pilot.answerGuide,instruction=locate(driver),lines,plan,rows,results}) {
  checkOrder(jobs,plan,rows,results,lines)
  const pairs = new Map(), branches=[[],[]]
  for(const [i,row] of rows.entries()){
    const {id,repeat,method,code,calls,wallMs,failure}=row
    assert.deepEqual({id,repeat,method,code},plan[i])
    const result=results[i], job=jobs.find(j=>j.id===id)
    assert(result.id===id && result.method===method && result.repeat===repeat+1 && result.code===code)
    assert(result.failure===(failure??null) && result.wallMs===wallMs && result.calls===3)
    assert(result.input===sum(calls,"input") && result.output===sum(calls,"output"))
    assert.deepEqual(calls.map(c=>c.stage),[0,1,2])
    assert.deepEqual(calls.map(c=>c.finish),result.finish)
    assert(result.correct===Number(!failure && result.within && !result.wrong && !result.missing &&
      !result.critical && result.claims===result.traced))
    let finalPrompt
    const answer=await pilot.execute(job,method,(stage,prompt)=>{
      const call=calls[stage], index=2+6*i+2*stage
      // H/J/K used earlier instructions. All other text, including any
      // changed record index, must reproduce the entire captured request.
      if(stage===2) prompt=prompt.replace(pilot.answerGuide,()=>guide)
      else if(method==="split") prompt=prompt.replace(locate(driver),()=>instruction)
      assert(hash(prompt)===call.hash && lines[index].body===prompt,"prompt mismatch")
      const reply=lines[index+1].body
      assert(call.seed===22700+10*repeat+stage && call.cap===(stage===2?460:320))
      assert(!!call.discarded===(stage<2 && call.finish==="length"))
      if(stage===2){
        finalPrompt=prompt
        assert(!!failure===(call.finish==="length"))
      }
      if(call.finish==="length"){
        assert(reply===(stage===2?"本次试验未生成完整结果。":"中间稿超出本步长度，内容已舍弃。仍将按本轮授权核对原件。"))
        return ""
      }
      assert(call.finish==="stop" && reply.trim())
      return reply
    },true,true)
    assert(hash(answer)===row.answerHash,"answer mismatch")
    const key=id+"-"+repeat
    if(!pairs.has(key)) pairs.set(key,{id,round:repeat+1})
    const pair=pairs.get(key)
    pair[method]={correct:result.correct,delivered:!!answer,tokens:result.input+result.output,
      wallMs,truncatedNotes:calls.filter(c=>c.discarded).length}
    if(method==="split"){
      Object.assign(pair.split,handoff(job,calls,finalPrompt,answer))
      pair.split.notes.forEach((note,j)=>branches[j].push({...calls[j],...note}))
    }
  }
  const paired=[...pairs.values()].sort((a,b)=>a.id.localeCompare(b.id)||a.round-b.round)
  const byRoutes=[2,1,0].map(routes=>{
    const subset=paired.filter(p=>p.split.routes===routes)
    return {routes,n:subset.length,delivered:subset.filter(p=>p.split.delivered).length,
      splitCorrect:sum(subset.map(p=>p.split),"correct"),selfCorrect:sum(subset.map(p=>p.self),"correct")}
  })
  const costs = notes=>Object.fromEntries(["truncated","filtered","received"].map(status=>
    [status,usage(notes.filter(n=>n.status===status))]))
  const methods=["self","split"].map(method=>{
    const runs=paired.map(p=>p[method])
    const calls=rows.filter(row=>row.method===method).flatMap(row=>row.calls)
    return {method,correct:sum(runs,"correct"),delivered:runs.filter(r=>r.delivered).length,
      tokens:sum(runs,"tokens"),wallMs:sum(runs,"wallMs"),truncated:usage(calls.filter(c=>c.discarded))}
  })
  const split=paired.map(p=>p.split)
  return {study,methods,byRoutes,branches:branches.map(costs),total:costs(branches.flat()),
    extracts:sum(split,"extracts"),sources:sum(split,"sources"),
    verbatimInAnswers:sum(split.filter(s=>s.delivered),"verbatimInAnswer"),paired}
}

if(process.argv[1] && resolve(process.argv[1])===fileURLToPath(import.meta.url)){
  try {
    assert(process.argv.length===4)
    console.log(JSON.stringify(await audit(loadAudit(...process.argv.slice(2))),null,2))
  } catch {
    // Never echo assertions, SQLite errors, prompts, replies or local paths.
    console.error("Handoff audit failed. Check the frozen assessment, QA database and repository driver.")
    process.exitCode=1
  }
}
