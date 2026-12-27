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

test("scope guidance is shared without disclosing the other branch or changing source numbers", async()=>{
  const job=cases().find(j=>j.id==="S7")
  for (const arm of ["self","split"]) {
    const sent=[]
    await execute(job,arm,async(stage,prompt)=>{
      assert(prompt.includes("局部未提及不能写成整体缺失"))
      assert.equal(prompt.includes("【M1】变更清单"),arm==="self"||stage===0)
      assert.equal(prompt.includes("【M2】验收规则"),arm==="self"||stage===2)
      assert.equal(prompt.includes("【M3】测试记录"),arm==="self"||stage===1)
      if(prompt.includes("【M1】变更清单"))assert(prompt.includes(sent.length>=3 ? job.update.text : job.docs[0]))
      sent.push(stage)
      return "memo-"+stage
    },true)
    assert.equal(sent.length,arm==="self"?6:5)
  }
})

test("new trial reads the authorized revision for each item without leaking the rest of a report",async()=>{
  const jobs=cases(true)
  assert.equal(design(jobs).length,42)
  assert.deepEqual(jobs.filter(j=>!j.id.startsWith("S")).map(j=>j.id),["N1","N2","N3","N4"])
  for(const job of jobs.filter(j=>j.id!=="S1")){
    const final=[]
    for(const arm of ["split","self"]){
      let revision=0
      await execute(job,arm,async(stage,prompt)=>{
        assert(!/judgeOnly|OTHER-9135|neverShare|allowedByBranch/.test(prompt))
        if(stage===2) {
          assert(prompt.includes("逐项回查原件"))
          const used=job.originals.slice()
          if(revision) used[job.update.index]=job.update.original
          for(const record of used)assert(prompt.includes(record))
          if(revision) assert(!prompt.includes(job.originals[job.update.index]))
          if(job.id.startsWith("S"))assert(!prompt.includes(job.docs[0]))
          if(arm==="split")final.push(prompt.split("\n工作稿一")[0])
          else assert.equal(prompt.split("\n初稿")[0],final[revision])
          revision++
        } else if(arm==="split"){
          const other=job.partitions[1-stage]
          for(const i of other)assert(!prompt.includes(job.docs[i]))
        }
        return "memo-"+stage
      },true)
    }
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
