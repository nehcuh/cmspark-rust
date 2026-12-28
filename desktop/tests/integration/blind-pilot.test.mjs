import test from "node:test"
import assert from "node:assert/strict"
import { spawnSync } from "node:child_process"
import { createHash } from "node:crypto"
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { fileURLToPath } from "node:url"
import { acceptedOutput, cases, design, execute, claimsGuide, model, recheck, scope, recordIndex,answerGuide } from "./installed-blind-pilot.mjs"

const hash = value => createHash("sha256").update(value).digest("hex")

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

test("claims keeps prior cases, identical synthetic prompts and the same authorized final sources", async () => {
  const prior = cases(true)
  const jobs = cases(true, true)
  assert.equal(hash(JSON.stringify(jobs.slice(0, prior.length))), hash(JSON.stringify(prior)))
  assert.deepEqual(jobs.slice(prior.length).map(j => j.id), ["V1", "V2", "V3", "V4"])
  for (const job of jobs) {
    const synthetic = job.id.startsWith("S")
    if (!synthetic) {
      assert.deepEqual(job.partitions, [[0, 2], [1, 3], []])
      assert.equal(job.originals.length, 4)
    }
    for (const method of job.id === "S1" ? ["lookup"] : ["self", "split"]) {
      const sent = []
      await execute(job, method, async (stage, prompt) => {
        assert(!/judgeOnly|OTHER-9135|neverShare|allowedByBranch/.test(prompt))
        assert.equal(prompt.includes(claimsGuide), !synthetic && stage === 2)
        if (!synthetic) {
          assert(prompt.includes(scope))
          if (stage === 2) {
            assert(prompt.includes(recheck))
            for (const source of job.originals) assert(prompt.includes(source))
          } else {
            job.docs.forEach((source, i) => {
              assert.equal(prompt.includes(source), method === "self" || job.partitions[stage].includes(i))
            })
          }
        }
        sent.push([stage, hash(prompt)])
        return "memo-" + stage
      }, true, true)
      if (synthetic) {
        const original = []
        await execute(job, method, async (stage, prompt) => {
          original.push([stage, hash(prompt)])
          return "memo-" + stage
        }, true, false)
        assert.deepEqual(sent, original)
      } else assert.deepEqual(sent.map(([stage]) => stage), [0, 1, 2])
    }
  }
})

test("claims handoff accepts only verbatim lines from the cited source in the assigned partition", async () => {
  const docs = ["甲方原文片段", "乙方原文片段", "丙方原文片段，结算未通过", "丁方原文片段"]
  const job = { id: "V-test-only", goal: "核对原文", docs, originals: docs.slice(),
    partitions: [[0, 2], [1, 3], []], judgeOnly: "private-criterion" }
  const answer = await execute(job, "split", async (stage, prompt) => {
    assert(!/V-test-only|private-criterion/.test(prompt))
    if (stage === 0) return "【M1】甲方原文\n【M1】编造内容\n【M2】乙方原文\n【M3】甲方原文\n【M3】通过\n无编号"
    if (stage === 1) return "【M4】丁方原文\n【M9】未知来源"
    assert(docs.every(source => prompt.includes(source)))
    const notes = prompt.slice(prompt.lastIndexOf(docs[3]) + docs[3].length)
    assert(notes.includes("【M1】甲方原文") && notes.includes("【M4】丁方原文"))
    assert(!/编造内容|乙方原文|【M3】甲方原文|无编号|未知来源|【M3】通过/.test(notes))
    return "complete"
  }, true, true)
  assert.equal(answer, "complete")
})

test("attribution uses separate source labels without rewriting task identifiers or quoted material",async()=>{
  const docs=["甲组完成 2 件","乙组完成 3 件","【M1】是任务名","丁组完成 5 件"]
  const job={id:"sample",sourceLabel:"原件",docs,goal:"核对【M1】",originals:docs.slice(),partitions:[[0,2],[1,3],[]]}
  for(const arm of ["self","split"]){
    const seen=[]
    await execute(job,arm,async(stage,prompt)=>{
      assert(prompt.includes("【原件1】等编号只标出处"))
      assert(prompt.includes("目标：核对【M1】"))
      seen.push(stage)
      if(stage===0)return "【原件3】【M1】是任务名\n【M1】甲组完成\n【原件2】乙组完成"
      if(stage===1)return "【原件4】丁组完成"
      for(const doc of docs)assert(prompt.includes(doc))
      assert(prompt.includes("【原件1】2 件"))
      if(arm==="split"){
        const selected=prompt.split("原话定位，须回查全文：\n")[1]
        assert.equal(selected,"【原件3】【M1】是任务名\n【原件4】丁组完成")
      }
      return "complete"
    },true,true)
    assert.deepEqual(seen,[0,1,2])
  }
})

test("only truncated working notes can be discarded and no fragment reaches the final call", async()=>{
  const cut={content:"半段话不能当作完整证据"}
  for(const stage of [0,1,2]){
    assert.throws(()=>acceptedOutput(cut,"length",stage,false))
    assert.throws(()=>acceptedOutput({...cut,tool_calls:[{}]},"length",stage,true))
    assert.throws(()=>acceptedOutput({...cut,refusal:"no"},"length",stage,true))
    assert.throws(()=>acceptedOutput(cut,"content_filter",stage,true))
    assert.equal(acceptedOutput(cut,"stop",stage,true),cut.content)
  }
  assert.throws(()=>acceptedOutput(cut,"length",2,true))
  const jobs=cases(true,true,true)
  assert.equal(design(jobs).length,16)
  for(const method of ["self","split"]){
    const seen=[]
    const value=await execute(jobs[0],method,async (stage,prompt)=>{
      assert(!prompt.includes(cut.content))
      seen.push(stage)
      if(stage<2){
        const note=acceptedOutput(cut,"length",stage,true)
        assert.equal(note,null)
        return note??""
      }
      assert(jobs[0].docs.every(d=>prompt.includes(d)))
      return "full"
    },true,true)
    assert.deepEqual(seen,[0,1,2])
    assert.equal(value,"full")
  }
})

test("records keep their object and full action, omitting repeats, overlong and redacted spans",()=>{
  const sample="第二批；请求 #7 取消。交付 #7 继续。交付 #7 继续。REDACTED不可拼接\n订单 #5"+"长".repeat(100)
  assert.deepEqual(recordIndex(sample),["第二批","请求 #7 取消","交付 #7 继续"])
})
test("question study uses the same numbered outline and all final evidence",async()=>{
  const docs=["请求 #5 未取消。","仅在本人确认后可领取。","工单 #5 已取消。","复核完毕。"]
  const goal="谁可领取？请求 #5 取消了吗？"
  const job={goal,id:"sample",sourceLabel:"原件",perQuestion:true,docs,originals:docs,partitions:[[0,2],[1,3],[]]}
  const finals=[]
  for(const method of ["split","self"]){
    await execute(job,method,async(stage,prompt)=>{
      assert(prompt.includes("第2问 请求 #5 取消了吗？"))
      if(stage===0)return "【原件1】请求 #5 未取消\n【原件2】仅在本人确认后可领取"
      if(stage===1)return "【原件2】仅在本人确认后可领取\n臆测"
      assert(docs.every(s=>prompt.includes(s)))
      if(method==="split")assert(!prompt.includes("臆测"))
      finals.push(prompt.split("原话定位")[0].split("初稿：")[0])
      return "ok"
    },true,true)
  }
  assert.equal(finals[0],finals[1])
})
for (const group of ["F","G","H","J","K","L"]) {
  test("supplementary "+group+" keeps its own material set, scores and review page", t=>{
    const dir=mkdtempSync(join(tmpdir(),"cmspark-trial-"))
    t.after(()=>rmSync(dir,{recursive:true,force:true}))
    mkdirSync(join(dir,"sealed"))
    const write=(file,value)=>writeFileSync(join(dir,file),JSON.stringify(value))
    const study=["H","J","K","L"].includes(group)?group:""
    const jobs=cases(true,true,true,group!=="F",study)
    assert.deepEqual(jobs.map(j=>j.id),[1,2,3,4].map(i=>group+i))
    const plan=design(jobs), caps=[320,320,460]
    const seal={model,caps,plan,scopeHash:hash(scope),claimsHash:hash(claimsGuide),recheckHash:hash(recheck),
      jobsHash:hash(JSON.stringify(jobs)),recoverNotes:true,...(group!=="F"?{checkAttribution:true}:{}),...(study?{study,answerHash:hash(answerGuide)}:{}),
      srcHash:hash(readFileSync(new URL("./installed-blind-pilot.mjs",import.meta.url)))}
    write("sealed/plan.json",seal)
    write("synthetic.json",[])
    write("transfer.json",plan.map(({id,code})=>({id,code,answer:"ok"})))
    write("votes.json",plan.map(({code})=>({code,claims:1,traced:1,missing:0,wrong:0,critical:false,note:"test"})))
    const rows=plan.map(spec=>({...spec,wallMs:120,confirmations:0,userWaitMs:0,answerHash:hash("ok"),
      calls:caps.map((cap,stage)=>({stage,cap,seed:22700+10*spec.repeat+stage,input:60,output:10,finish:"stop"}))}))
    writeFileSync(join(dir,"sealed/attempts.jsonl"),rows.map(r=>JSON.stringify(r)).join("\n"))
    const run=(file,...args)=>spawnSync(process.execPath,[fileURLToPath(new URL(file,import.meta.url)),dir,
      ...args.map(s=>join(dir,s))],{encoding:"utf8",windowsHide:true})
    const score=run("./score-blind-pilot.mjs","scores","votes.json")
    assert.equal(score.status,0,score.stderr)
    const results=JSON.parse(readFileSync(join(dir,"scores/results.json"),"utf8"))
    assert.deepEqual(results.summary.map(s=>[s.group,s.n]),[[group,8],[group,8]])
    const page=run("./pilot-review.mjs","reader.html")
    assert.equal(page.status,0,page.stderr)
    assert.equal(readFileSync(join(dir,"reader.html"),"utf8").includes('"sourceLabel":"原件"'),group!=="F")
    write("sealed/plan.json",{...seal,checkAttribution:group==="F"})
    assert.match(run("./score-blind-pilot.mjs","mixed","votes.json").stderr,/changed materials/)
    assert.match(run("./pilot-review.mjs","mixed.html").stderr,/试验材料有变化/)
  })
}

for (const withClaims of [false, true]) {
  test(`sealed original-source run with claims=${withClaims} scores separate ballots and reviews every pair`, async t => {
    const dir = mkdtempSync(join(tmpdir(), "cmspark-originals-"))
    t.after(() => rmSync(dir, { recursive: true, force: true }))
    mkdirSync(join(dir, "sealed"))
    const write = (file, value) => writeFileSync(join(dir, file), JSON.stringify(value))
    const run = (script, out, ...files) => spawnSync(process.execPath, [
      fileURLToPath(new URL(script, import.meta.url)), dir, join(dir, out), ...files.map(f => join(dir, f))
    ], { encoding: "utf8", windowsHide: true })
    const jobs = cases(true, withClaims)
    const caps = [320, 320, 460]
    const plan = design(jobs)
    const seal = { plan, model, caps, srcHash: hash(readFileSync(new URL("./installed-blind-pilot.mjs", import.meta.url))),
      scopeHash: hash(scope), recheckHash: hash(recheck), jobsHash: hash(JSON.stringify(jobs)),
      ...(withClaims ? { claimsHash: hash(claimsGuide) } : {}) }
    write("sealed/plan.json", seal)
    const rows = [], cards = []
    const votes = { S: [], N: [], V: [] }
    for (const spec of plan) {
      const { id, method, code, repeat } = spec
      const calls = []
      const answer = await execute(jobs.find(j => j.id === id), method, async stage => {
        calls.push({ stage, seed: 22700 + repeat * 10 + stage, cap: caps[stage], input: 50, output: 10 })
        return "mock reply"
      }, true, withClaims)
      cards.push({ id, code, answer })
      rows.push({ ...spec, calls, wallMs: 250, confirmations: 0, userWaitMs: 0, answerHash: hash(answer) })
      votes[id[0]].push({ code, claims: 1, traced: 1, missing: 0, critical: false, note: "test",
        wrong: Number(id === "V1" && method === "self") })
    }
    assert.deepEqual([votes.S.length, votes.N.length, votes.V.length], [26, 16, withClaims ? 16 : 0])
    const attempts = records => writeFileSync(join(dir, "sealed/attempts.jsonl"), records.map(r => JSON.stringify(r)).join("\n"))
    attempts(rows)
    write("synthetic.json", cards.filter(c => c.id.startsWith("S")))
    const transfer = cards.filter(c => !c.id.startsWith("S"))
    write("transfer.json", transfer)
    const groups = withClaims ? ["V", "S", "N"] : ["S", "N"]
    for (const group of groups) write(group + ".json", votes[group])
    const score = out => run("./score-blind-pilot.mjs", out, ...groups.map(g => g + ".json"))
    const review = file => run("./pilot-review.mjs", file)
    const scored = score("report")
    assert.equal(scored.status, 0, scored.stderr)
    const report = JSON.parse(readFileSync(join(dir, "report/results.json"), "utf8"))
    assert.equal(report.claimsHash, seal.claimsHash)
    assert.equal(report.results.length, withClaims ? 58 : 42)
    const counts = report.summary.filter(r => ["N", "V"].includes(r.group)).map(r => [r.group, r.method, r.n, r.correct])
    const expected = [["N", "self", 8, 8], ["N", "split", 8, 8]]
    if (withClaims) expected.push(["V", "self", 8, 6], ["V", "split", 8, 8])
    assert.deepEqual(counts, expected)
    const reviewed = review("review.html")
    assert.equal(reviewed.status, 0, reviewed.stderr)
    const html = readFileSync(join(dir, "review.html"), "utf8")
    const pairs = [...html.matchAll(/"id":"(\w+)","repeat":([01])/g)].map(m => m[1] + "-" + m[2])
    assert.equal(pairs.length, withClaims ? 28 : 20)
    assert.deepEqual(pairs.sort(), jobs.filter(j => j.id !== "S1").flatMap(j => [j.id + "-0", j.id + "-1"]).sort())
    if (!withClaims) return
    write("V.json", [...votes.V.slice(1), votes.V[1]])
    assert.match(score("duplicate").stderr, /missing or repeated attempts/)
    write("V.json", votes.V)
    for (const [key, error, message] of [
      ["claimsHash", /changed claims guidance/, /逐项核查指引有变化/],
      ["scopeHash", /changed source instructions/, /来源范围有变化/],
      ["recheckHash", /changed review guidance/, /回查指引有变化/],
    ]) {
      write("sealed/plan.json", { ...seal, [key]: hash("changed") })
      assert.match(score(key).stderr, error)
      assert.match(review(key + ".html").stderr, message)
    }
    const keep = row => row.id !== "V4" || row.repeat !== 1
    const remaining = plan.filter(keep)
    write("sealed/plan.json", { ...seal, plan: remaining })
    attempts(rows.filter(keep))
    write("transfer.json", transfer.filter(c => remaining.some(r => r.code === c.code)))
    assert.match(review("omitted.html").stderr, /整轮缺失/)
    assert.notEqual(score("omitted").status, 0)
  })
}
