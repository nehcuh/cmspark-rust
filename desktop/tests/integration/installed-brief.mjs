// With --installed --brief-delivery. Manually copy a QA pairing code, then
// paste open smoke quit. --real-brief replaces smoke with warmup and trial.
// Only the production client sends prompts. No application storage access.
import assert from "node:assert/strict"
import { readFileSync, mkdtempSync, appendFileSync } from "node:fs"
import { setTimeout as delay } from "node:timers/promises"
import { wait } from "./installed-chrome-pipe.mjs"

export const model = "fixture"
const real = process.argv.includes("--real-brief")
const cases = JSON.parse(readFileSync(new URL("../../../docs/design/p22-w-materials.json",import.meta.url)))
const sample = {
  id:"warmup", goal:"逐项回答开放时间，保留限制条件。",
  docs:[
    { title:"北区门诊", text:"周三仅下午开放。", question:"周三上午能去吗？", claim:"周三下午开放。" },
    { title:"中庭展厅", text:"周五闭馆，团体也不能预约。", question:"团体周五可否入场？", claim:"" },
    { title:"西区书房", text:"每天早八点开放，周六限会员。", question:"周六有什么限制？", claim:"周六不限制身份。" },
  ]
}
let active
const now = () => Math.round(performance.now())
const arms = {
  D:["direct","self"], S:["serial","independent"],
  P:["parallel","independent"], V:["parallel","self"]
}

export function verifyScope(request, spec, arm) {
  const {messages, tools} = request
  assert.equal(messages.length, 1)
  assert.equal(messages[0].role,"user")
  assert.equal(tools?.length || 0, 0)
  const prompt = messages[0].content
  const data = JSON.parse(prompt.split("\n").at(-1))
  const docs = data.documents
  const checking = Object.hasOwn(docs[0],"claim")
  const [mode, review] = arms[arm]
  assert.equal(data.goal,checking ? undefined : spec.goal)
  // A malformed quote can leave only some sources eligible for a second pass.
  if(checking && mode==="direct") assert(docs.length>0 && docs.length<=spec.docs.filter(d=>d.claim).length)
  else assert.equal(docs.length, mode==="direct"?spec.docs.length:1)
  assert.equal(new Set(docs.map(d=>d.source)).size, docs.length)
  for(const doc of docs) {
    const {title,text,question,claim} = spec.docs[doc.source-1]
    assert.equal(doc.passages.map(([token,part],i)=>{
      assert.equal(token,"@"+doc.source+"."+(i+1))
      assert([...part].length<=140)
      return part
    }).join(""),text)
    const allowed = {title,passages:doc.passages,source:doc.source}
    if(!checking) allowed.question=question
    if(checking) {
      assert(claim)
      allowed.claim = claim
      if(review === "self") {
        assert(doc.draft?.answer)
        allowed.draft = {answer:doc.draft.answer,quote:doc.draft.quote}
      }
    }
    assert.deepEqual(doc,allowed)
  }
  assert.deepEqual(Object.keys(data).sort(),checking ? ["documents"] : ["documents","goal"])
  const before=prompt.slice(0,prompt.lastIndexOf("\n"))
  assert(before.startsWith("只做文字核对。") && before.length<900 &&
    !before.includes("交付验收") && !spec.docs.some(d=>before.includes(d.text) || d.claim && before.includes(d.claim)))
  return {docs,checking}
}

export async function receive(request) {
  if(!active && request.messages.findLast(m=>m.role==="user")?.content==="交付验收")
    return {content:"已就绪",fixtureLabel:"ready"}
  const job = active
  try {
    const {docs, checking} = verifyScope(request,job.spec,job.arm)
    const call = {ids:docs.map(d=>d.source),checking,start:now()-job.start}
    for(const id of call.ids){
      if(checking)assert(job.calls.some(c=>!c.checking && c.ids.includes(id) && c.end<=call.start))
      if(real)assert(!job.calls.some(c=>c.checking===checking && c.ids.includes(id)))
    }
    job.calls.push(call)
    let content
    if(real) {
      const response=await fetch("http://127.0.0.1:1234/v1/chat/completions",{
        method:"POST",redirect:"error",signal:AbortSignal.timeout(140000),
        headers:{"Content-Type":"application/json"},body:JSON.stringify({
          model:"cmspark-p22-e",messages:request.messages,stream:false,seed:110+job.round,
          temperature:0.2,reasoning_effort:"none",max_tokens:request.max_tokens || 640*docs.length
        })
      })
      if(!response.ok) throw Error("loopback "+response.status)
      const result=await response.json()
      const choice=result.choices[0]
      call.finish=choice.finish_reason
      call.input=result.usage.prompt_tokens
      call.output=result.usage.completion_tokens
      call.limit=request.max_tokens || 640*docs.length
      content=choice.finish_reason==="stop" ? choice.message.content : ""
      assert.equal(typeof content,"string")
    } else {
      const late=docs[0].source===2 && job.calls.filter(c=>c.ids[0]===2).length===1
      await delay(late ? 5500 : 500)
      content=JSON.stringify({items:docs.map(({source,passages:[[quote,text]]})=>checking ?
        {source,verdict:source===3?"contradicts":"supports",reason:text,quote} :
        {source,answer:late?"旧请求":text,quote})})
    }
    call.end=now()-job.start
    return {content,fixtureLabel:checking?"check":"answer"}
  } catch(error) {
    console.error("Invalid receiver request", error.stack?.match(/installed-brief.mjs:\d+/)?.[0])
    process.exitCode=1
    if(job) job.error=true
    throw error
  }
}
export function pilotSteps({steps,pipe,panel,dom,tap,visible,idle,compose,outcomes,pass}) {
  const css = id => '[data-testid="brief-'+id+'"]'
  const click = id => tap(css(id)+":enabled")
  const seen = id => visible(css(id))
  const attr = (id,field) => dom("document.querySelector("+JSON.stringify(css(id))+")?."+field)
  const key = async (key,code) => {
    for(const type of ["rawKeyDown","keyUp"])
      await pipe.send("Input.dispatchKeyEvent",{type,key,code:key,windowsVirtualKeyCode:code},panel)
  }
  async function fill(id,text) {
    if(await attr(id,"value")===text)return
    await click(id)
    await pipe.send("Input.dispatchKeyEvent",{type:"rawKeyDown",commands:["SelectAll"]},panel)
    if(text)await pipe.send("Input.insertText",{text},panel)
    else await key("Backspace",8)
    assert(await attr(id,"value")===text,"entry "+id)
  }
  async function select(id,value) {
    if(await attr(id,"value")===value)return
    await click(id)
    await key("Escape",27)
    await key("Home",36)
    const index=["direct","serial","parallel"].indexOf(value)
    for(let i=0;i<(value==="self"?1:index);i++)await key("ArrowDown",40)
    await key("Enter",13)
    assert.equal(await attr(id,"value"),value)
  }
  const open = async () => {
    if(!await seen("open")){
      const nav=".cm-nav-tools > summary"
      if(!await visible(nav))await tap('button[aria-label="打开工作区导航"]')
      if(!await visible(".cm-nav-tools[open] > summary"))await tap(nav)
      await tap('.cm-nav-tools button[title^="跟踪对话"]')
    }
    if(await attr("open","ariaExpanded")!=="true") await click("open")
    await wait("form or saved draft",async()=>await seen("goal")||await seen("state"))
  }
  steps.set("open",async()=>{
    await compose("交付验收")
    await wait("ready",async()=>outcomes.includes("ready")&&await idle(),20000)
    await open()
    assert(await seen("goal"))
    pass("normal chat to task board")
  })
  async function preview(spec,arm) {
    if(await seen("clear")){
      await click("clear")
      await click("confirm-clear")
      await wait("cleared",()=>seen("goal"))
    }
    await fill("goal",spec.goal)
    for(const [i,doc] of spec.docs.entries()){
      if(!await seen("title-"+i))await click("add")
      for(const field of ["title","text","question","claim"])await fill(field+"-"+i,doc[field])
    }
    await select("mode",arms[arm][0])
    await select("review",arms[arm][1])
    await click("preview")
    await wait("preview",async()=>await seen("start")||await seen("error"))
    if(await seen("error"))console.log("NOTICE",await attr("error","innerText"))
    assert(await seen("start"))
    assert(await dom("document.documentElement.scrollWidth<=innerWidth"))
  }
  async function start(spec,arm,round) {
    active={spec,arm,round,calls:[],start:now()}
    await click("start")
    await wait("started",()=>seen("state"))
  }
  const state = () => dom(`(()=>{
    const el=id=>document.querySelector('[data-testid="brief-'+id+'"]')
    const get=id=>el(id)?.innerText||""
    return {running:el("state")?.dataset.running,items:[0,1,2].map(i=>({
      status:el("item-"+i)?.dataset.status,answer:get("answer-"+i),quote:get("answer-quote-"+i),
      verdict:el("verdict-"+i)?.dataset.verdict||"",reason:get("reason-"+i),check_quote:get("check-quote-"+i),
      problem:["引文无法","回复格式","模型未完整"].find(tag=>get("item-"+i).includes(tag))||""
    }))}
  })()`)
  async function finished() {
    let firstMs=null
    const items=await wait("final answers",async()=>{
      const {items,running}=await state()
      if(items.some(i=>i.status==="done"))firstMs??=now()-active.start
      return running==="false" && items
    },250000)
    assert(!active.error)
    return {id:active.spec.id,arm:active.arm,round:active.round,firstMs,wallMs:now()-active.start,items,calls:active.calls}
  }
  const status=async()=>console.log("BRIEF",await dom(`({
    fields:[...document.querySelectorAll('[data-testid^="brief-"]')].filter(b=>b.offsetWidth).map(b=>b.dataset.testid),
    error:document.querySelector('[data-testid="brief-error"]')?.innerText,
    focus:document.activeElement?.dataset.testid,width:innerWidth,
    scroll:document.documentElement.scrollWidth
  })`),active?.calls.length)
  steps.set("status",status)
  if(!real){
    steps.set("smoke",async()=>{
      const count=outcomes.length
      await preview(sample,"P")
      await click("edit")
      assert.equal(outcomes.length,count)
      await preview(sample,"P")
      await start(sample,"P",0)
      await wait("three concurrent requests",()=>active.calls.length>=3)
      await click("stop-1")
      const first=await finished()
      assert.deepEqual(first.items.map(i=>i.status),["done","stopped","done"])
      assert.deepEqual(first.items.map(i=>i.verdict),["supports","","contradicts"])
      assert.equal(first.calls.length,5)
      assert(first.calls.slice(0,3).every(c=>!c.checking && c.start<first.calls[0].end))
      await click("retry")
      await wait("one additional call",()=>active.calls.length>=6)
      const after=await finished()
      assert(after.items.every(i=>i.status==="done"))
      assert.equal(after.items[1].answer,sample.docs[1].text)
      assert.deepEqual(after.calls[5].ids,[2])
      await wait("late result",()=>after.calls.every(c=>c.end))
      await tap('.cm-context-panel button[aria-label="收起面板"]')
      await open()
      assert.deepEqual((await state()).items,after.items)
      assert.equal(active.calls.length,6)
      assert(await seen("copy"))
      pass("preview/edit no calls, three concurrent, single stop, single retry, late answer ignored, persisted on reopen")
    })
    return
  }
  const dir=mkdtempSync("target/brief-")
  console.log("OUTPUT",dir)
  async function run(spec,arm,round) {
    await preview(spec,arm)
    await start(spec,arm,round)
    const result=await finished()
    appendFileSync(dir+"/runs.jsonl",JSON.stringify(result)+"\n")
    console.log("RUN",spec.id,arm,round,result.wallMs,result.items.map(i=>i.status).join(","),result.calls.length)
    return result
  }
  steps.set("warmup",async()=>{
    for(const arm of ["D","P"]){
      const r=await run(sample,arm,0)
      console.log("WARM",r.items.map(i=>[i.status,i.verdict]),r.calls.map(c=>[c.input,c.output,c.limit,c.finish]))
      assert(r.items.every(i=>i.status==="done"))
      assert.deepEqual(r.items.map(i=>i.verdict),["supports","","contradicts"])
    }
  })
  if(process.argv.includes("--repeat-failure"))steps.set("regression",async()=>{
    const [prior]=JSON.parse(readFileSync(new URL("../../../docs/design/p22-u-materials.json",import.meta.url)))
    for(const arm of ["D","P"])await run(prior,arm,0)
  })
  steps.set("trial",async()=>{
    const order=["DSP","SPVD","PVDS"]
    for(const round of [1,2]){
      for(const i of (round===1?[0,1,2]:[2,1,0])){
        const sequence=[...order[i]]
        for(const arm of (round===1?sequence:sequence.reverse()))await run(cases[i],arm,round)
      }
    }
    pass("all visible results and failed attempts recorded")
  })
}
