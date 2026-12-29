// Run once in the workspace root after collection. Give each reviewer only
// blind.json and the frozen material + rubric. Keep key.json separate.
// node desktop/tests/integration/brief-ballot.mjs target/brief-XXXXXX
import assert from "node:assert/strict"
import { randomBytes, randomInt } from "node:crypto"
import { existsSync, readFileSync, writeFileSync } from "node:fs"
import { join } from "node:path"

const signature = row=>[row.id,row.round,row.arm].join(".")
export function bundle(runs,rechecks) {
  const data=structuredClone(runs.filter(r=>r.round))
  const keys=new Set(data.map(signature))
  assert(keys.size===22 && data.length===22)
  const corpus=data[0].id[0]
  assert(["W","U"].includes(corpus))
  const blind=[], labels=new Map()
  for(const [i,arms] of ["DSP","DSPV","DSPV"].entries())
    for(const round of [1,2]) for(const arm of arms)assert(keys.has(signature({id:corpus+(i+1),round,arm})))
  if(corpus==="W"){
    assert.equal(rechecks?.length,22)
    for(const row of data) {
      const found=rechecks.filter(r=>signature(r)===signature(row))
      assert.equal(found.length,1)
      row.recheck=structuredClone(found[0])
    }
  }
  for(const row of data) for(const form of [row,row.recheck].filter(Boolean)){
    assert.equal(form.items.length,3)
    form.codes=form.items.map((item,i)=>{
      const entry={task:row.id,number:i+1}
      for(const key of ["answer","quote","verdict","reason","check_quote"]){
        assert.equal(typeof item[key],"string")
        entry[key]=item[key]
      }
      const identity=JSON.stringify(entry)
      if(!labels.has(identity)){
        let code
        do {code=randomBytes(3).toString("hex")}while(blind.some(x=>x.code===code))
        labels.set(identity,code)
        blind.push({code,...entry})
      }
      return labels.get(identity)
    })
  }
  for(let i=blind.length-1;i>0;i--){
    const j=randomInt(i+1)
    ;[blind[i],blind[j]]=[blind[j],blind[i]]
  }
  return {blind,key:data}
}
if(import.meta.main){
  const dir=process.argv[2]
  assert(/^target\/brief-[a-zA-Z0-9_-]+$/.test(dir))
  const read=file=>readFileSync(join(dir,file+".jsonl"),"utf8").trim().split("\n").map(s=>JSON.parse(s))
  const result=bundle(read("runs"),existsSync(join(dir,"rechecks.jsonl"))?read("rechecks"):undefined)
  for(const [name,data] of Object.entries(result))
    writeFileSync(join(dir,name+".json"),JSON.stringify(data,null,2),{flag:"wx"})
  console.log("distinct anonymous submissions",result.blind.length)
}
