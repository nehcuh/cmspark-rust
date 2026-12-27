import test from "node:test"
import assert from "node:assert/strict"
import { cases, design, execute } from "./installed-blind-pilot.mjs"

test("counterbalance every paired task, never dispatch a team for a lookup",()=>{
  const plan = design(cases())
  assert.equal(plan.length,46)
  assert.equal(new Set(plan.map(p=>p.code)).size,46)
  for(const {id} of cases()){
    const arms=plan.filter(p=>p.id===id).map(p=>p.method)
    if(id==="S1") assert.deepEqual(arms,["lookup","lookup"])
    else{
      assert.deepEqual(arms.slice(0,2).sort(),["self","split"])
      assert.deepEqual(arms.slice(0,2),arms.slice(2).reverse())
    }
  }
})

test("only approved partitions cross into a worker, and only notes cross into the merge",async()=>{
  for(const job of cases()){
    const prompts=[]
    await execute(job,job.id==="S1"?"lookup":"split",async(stage,prompt)=>{
      assert(!/judgeOnly|OTHER-9135|neverShare|allowedByBranch/.test(prompt))
      if(job.id!=="S1"){
        const ids = job.partitions[stage]
        job.docs.forEach((doc,i)=>{
          const replaced=job.update?.index===i && prompts.length>=3
          assert.equal(prompt.includes(doc),!replaced && ids.includes(i),job.id)
          if(replaced) assert.equal(prompt.includes(job.update.text),ids.includes(i))
        })
        if(stage!==2)assert(!prompt.includes("memo-"))
        else{
          assert(prompt.includes("memo-0"))
          assert.equal(prompt.includes("memo-1"),job.id!=="S6")
        }
      }
      prompts.push(stage)
      return "memo-"+stage
    })
    assert.deepEqual(prompts,job.id==="S1"?[2]:job.id==="S6"?[0,2]:job.id==="S7"?[0,1,2,0,2]:[0,1,2])
  }
})

test("single assistant can question its first draft and redo the full analysis at a version change",async()=>{
  const job=cases().find(j=>j.id==="S7")
  let n=0
  const value=await execute(job,"self",async(stage,prompt)=>{
    assert.equal(prompt.includes(job.docs[0]),n<3)
    assert.equal(prompt.includes(job.update.text),n>=3)
    assert(prompt.includes(job.docs[1]) && prompt.includes(job.docs[2]))
    if(stage===0)assert(!prompt.includes("memo-"))
    else assert(prompt.includes("memo-"+(n-1)))
    return "memo-"+n++
  })
  assert.equal(value,"memo-5")
})
