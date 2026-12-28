import assert from "node:assert/strict"
import {spawnSync} from "node:child_process"
import {mkdtempSync,readFileSync,rmSync,writeFileSync} from "node:fs"
import {tmpdir} from "node:os"
import {join} from "node:path"
import {test} from "node:test"
import {fileURLToPath} from "node:url"

test("paired review hides hints on controls and reuses only identical answers to the same task", t=>{
  const dir=mkdtempSync(join(tmpdir(),"review-pairs-"))
  t.after(()=>rmSync(dir,{recursive:true,force:true}))
  const run=mode=>{
    const r=spawnSync(process.execPath,[fileURLToPath(new URL("./pilot-effort-compare.mjs",import.meta.url)),dir,mode],{encoding:"utf8"})
    assert.equal(r.status,0,r.stderr)
  }
  const save=(name,o)=>writeFileSync(join(dir,name+".json"),JSON.stringify(o))
  const get=name=>JSON.parse(readFileSync(join(dir,name+".json")))
  const answers=[]
  for(const k of "abcd"){
    const deck=Array.from({length:4},(_,i)=>({id:"G"+i,code:k+i,goal:"甲",docs:["原文"],answer:"同句",focus:"不得在对照出现"}))
    save("deck-"+k,deck)
    answers.push(...deck.map(({code,id,answer})=>({code,id,answer})))
  }
  save("transfer",answers)
  run("plain")
  assert(!("focus" in get("plain/deck-d")[0]))
  save("post",answers)
  save("plain/post",answers.map((r,i)=>({...r,code:"new"+i,answer:i===0?"同句。":r.answer})))
  run("mask")
  const tasks=get("union")
  assert.equal(tasks.length,5)
  assert(tasks.every(r=>Object.keys(r).sort().join() === "answer,code,id"))
  save("scores-union",tasks.reverse().map(r=>({code:r.code,note:r.id+r.answer})))
  run("score")
  const result=get("scores-post"),control=get("plain/scores-post")
  assert.equal(result[0].note,result[4].note)
  assert.notEqual(result[0].note,control[0].note)
  assert.notEqual(result[0].note,result[1].note)
  assert.equal(control[0].code,"new0")
})
