// With --installed --brief-delivery. Manually copy a QA pairing code, then
// paste open smoke quit. --real-brief replaces smoke with warmup and trial.
// --delivery-03 selects the independent replies study or its stop/resume smoke.
// --interrupt-brief: paste open begin, exit installed app, offline, restart
// app and reconnect, restore quit. --test-copy opts in to writing QA text.
// Only the production client sends prompts. No application storage access.
import assert from "node:assert/strict"
import { createHash } from "node:crypto"
import { readFileSync, mkdtempSync, appendFileSync, mkdirSync } from "node:fs"
import { setTimeout as delay } from "node:timers/promises"
import { wait } from "./installed-chrome-pipe.mjs"

export const model = "fixture"
const real = process.argv.includes("--real-brief")
const study = process.argv.includes("--delivery-03") && await import("./delivery-03.mjs")
if(study) assert(process.argv.includes("--brief-delivery") &&
  !["--audit-brief","--repeat-failure","--interrupt-brief"].some(f=>process.argv.includes(f)))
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
  A:["direct","independent"], B:["direct","independent"],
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
    if(study) call.promptSha256=createHash("sha256").update(JSON.stringify(request.messages)).digest("hex")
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
      if(late && (study || process.argv.includes("--interrupt-brief")))
        await new Promise(resolve=>{ job.finishLate=resolve })
      else await delay(late ? 5500 : 500)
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
export function briefPanel({steps,pipe,panel,dom,tap,visible,idle,compose,outcomes,pass}, options=arms) {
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
    const index=(id==="review"?["independent","self","audit","audit_self"]:["direct","serial","parallel"]).indexOf(value)
    assert(index>=0)
    for(let i=0;i<index;i++)await key("ArrowDown",40)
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
    // Clearing the delivery retains the previous draft, including extra rows.
    for(let i=3;i>=spec.docs.length;i--)if(await seen("remove-"+i))await click("remove-"+i)
    await fill("goal",spec.goal)
    for(const [i,doc] of spec.docs.entries()){
      if(!await seen("title-"+i))await click("add")
      for(const field of ["title","text","question","claim"])await fill(field+"-"+i,doc[field])
    }
    await select("mode",options[arm][0])
    await select("review",options[arm][1])
    await click("preview")
    await wait("preview",async()=>await seen("start")||await seen("error"))
    if(await seen("error"))console.log("NOTICE",await attr("error","innerText"))
    assert(await seen("start"))
    assert(await dom("document.documentElement.scrollWidth<=innerWidth"))
  }
  return {css,click,seen,attr,key,fill,select,open,preview}
}

export function pilotSteps(context) {
  const {steps,pipe,panel,dom,tap,visible,pass,outcomes}=context
  const {css,click,seen,attr,open,preview}=briefPanel(context)
  const rows = (id,row) => dom(`Array.from(document.querySelectorAll(
    ${JSON.stringify(css(id)+" "+css(row))})).filter(e=>e.offsetWidth).map(e=>({
      step:e.dataset.step,ids:e.dataset.ids.split(",").map(i=>Number(i)+1),outcome:e.dataset.outcome
    }))`)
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
    const visibleMs=active.spec.docs.map(()=>null)
    const items=await wait("final answers",async()=>{
      const {items,running}=await state()
      const elapsed=now()-active.start
      if(items.some(i=>i.status==="done"))firstMs??=elapsed
      if(study)items.forEach((item,i)=>{
        if(item.status==="done" && item.answer && item.quote)visibleMs[i]??=elapsed
      })
      return running==="false" && items.slice(0,active.spec.docs.length)
    },250000)
    assert(!active.error)
    return {id:active.spec.id,arm:active.arm,round:active.round,firstMs,wallMs:now()-active.start,
      items,calls:active.calls,...(study?{visibleMs}:{})}
  }
  const status=async()=>console.log("BRIEF",await dom(`({
    fields:[...document.querySelectorAll('[data-testid^="brief-"]')].filter(b=>b.offsetWidth).map(b=>b.dataset.testid),
    error:document.querySelector('[data-testid="brief-error"]')?.innerText,
    focus:document.activeElement?.dataset.testid,width:innerWidth,
    scroll:document.documentElement.scrollWidth
  })`),active?.calls.length)
  steps.set("status",status)
  if(!real && process.argv.includes("--interrupt-brief")){
    const offline=()=>dom('document.body.innerText.includes("已保存配对。")')
    steps.set("begin",async()=>{
      await preview(sample,"P")
      await start(sample,"P",0)
      await wait("two visible deliveries",async()=>(await state()).items.filter(i=>i.status==="done").length===2)
      assert.equal(active.calls.length,5)
      console.log("WAIT exit the installed application with item 2 still in flight")
    })
    steps.set("offline",async()=>{
      await wait("saved binding without host",offline,45000)
      active.finishLate()
      pass("late request released while host disconnected")
    })
    steps.set("restore",async()=>{
      await wait("desktop reconnected",async()=>!await offline()&&await visible("textarea:enabled"),55000)
      await open()
      const {items}=await wait("saved attempt",async()=>{const s=await state();return s.running==="false"&&s})
      assert.deepEqual(items.map(i=>i.status),["done","stopped","done"])
      assert.equal(active.calls.length,5)
      await click("retry")
      await wait("one replacement",()=>active.calls.length>=6)
      const after=await finished()
      assert.equal(after.calls.length,6)
      assert.deepEqual(after.calls[5].ids,[2])
      assert(after.items.every(i=>i.status==="done"))
      assert.equal(after.items[1].answer,sample.docs[1].text)
      pass("two saved answers, no automatic replay, only unfinished source retried after restart")
    })
    return
  }
  if(!real){
    steps.set("smoke",async()=>{
      const count=outcomes.length
      await preview(sample,"P")
      await click("edit")
      assert.equal(outcomes.length,count)
      await preview(sample,"P")
      await start(sample,"P",0)
      await wait("three concurrent requests",()=>active.calls.length>=3)
      if(study){
        await wait("read first while second still pending",async()=>{
          const {running,items}=await state()
          return running==="true" && items[0].status==="done" && items[0].answer===sample.docs[0].text &&
            items[0].quote===sample.docs[0].text && await seen("stop-1")
        })
        await tap(css("item-0")+" summary")
        assert(await dom("document.querySelector("+JSON.stringify(css("item-0"))+").querySelector('details[open]')?.innerText.includes("+JSON.stringify(sample.docs[0].question)+")"))
      }
      await click("stop-1")
      const first=await finished()
      assert.deepEqual(first.items.map(i=>i.status),["done","stopped","done"])
      assert.deepEqual(first.items.map(i=>i.verdict),["supports","","contradicts"])
      assert.equal(first.calls.length,5)
      if(study)assert.deepEqual(await rows("retry-plan","dispatch-call"),[{step:"answer",ids:[2]}])
      const initial=first.calls.slice(0,3)
      assert(initial.every(c=>!c.checking))
      // The cancelled source can be the first request to reach the server.
      // Its delayed reply may still be in flight here.
      assert(Math.max(...initial.map(c=>c.start)) < Math.min(...initial.map(c=>c.end??Infinity)))
      await click("retry")
      await wait("one additional call",()=>active.calls.length>=6)
      const after=await finished()
      assert(after.items.every(i=>i.status==="done"))
      assert.equal(after.items[1].answer,sample.docs[1].text)
      assert.deepEqual(after.calls[5].ids,[2])
      if(study){
        for(const i of [0,2])assert.deepEqual(after.items[i],first.items[i])
        active.finishLate()
      }
      await wait("late result",()=>after.calls.every(c=>c.end))
      await tap('.cm-context-panel button[aria-label="收起面板"]')
      await open()
      assert.deepEqual((await state()).items,after.items)
      assert.equal(active.calls.length,6)
      assert(await seen("copy"))
      if(process.argv.includes("--test-copy")){
        const more=css("item-1")+" summary"
        await tap(more)
        assert(await dom("document.querySelector("+JSON.stringify(more)+").parentElement.open"))
        await click("copy")
        await wait("native copy acknowledgement",()=>dom('document.querySelector(\'[data-testid="brief-state"]\').innerText.includes("已复制")'))
        await click("clear")
        await click("confirm-clear")
        await wait("form retained",()=>seen("goal"))
        await click("goal")
        await pipe.send("Input.dispatchKeyEvent",{type:"rawKeyDown",commands:["SelectAll"]},panel)
        await pipe.send("Input.dispatchKeyEvent",{type:"rawKeyDown",commands:["Paste"]},panel)
        const merged=await attr("goal","value")
        assert(sample.docs.every(d=>merged.includes(d.text)))
        assert(!merged.includes("旧请求") && merged.indexOf("北区门诊") < merged.indexOf("中庭展厅") &&
          merged.indexOf("中庭展厅") < merged.indexOf("西区书房"))
        assert.equal(active.calls.length,6)
        pass("inspect source, copy merged result and paste to unsent draft in input order")
      }
      pass("preview/edit no calls, three concurrent, single stop, single retry, late answer ignored, persisted on reopen")
      if(study){
        const next={id:"next",goal:"答复开放时间。",docs:[
          {title:"次日",text:"周四九点开门。",question:"周四几点开门？",claim:""}
        ]}
        await preview(next,"A")
        await start(next,"A",0)
        const fresh=await finished()
        assert.equal(fresh.calls.length,1)
        assert.equal(fresh.items[0].status,"done")
        assert.equal(fresh.items[0].answer,next.docs[0].text)
        assert(!await seen("item-1"))
        pass("first answer and source usable while another pending, both siblings retained, next batch isolated")
      }
    })
    return
  }
  mkdirSync("target",{recursive:true})
  const dir=mkdtempSync("target/brief-")
  console.log("OUTPUT",dir)
  async function run(spec,arm,round) {
    await preview(spec,arm)
    const dispatch=study && await rows("dispatch","dispatch-call")
    await start(spec,arm,round)
    const result=await finished().catch(error=>{
      if(study)appendFileSync(dir+"/aborted.jsonl",JSON.stringify({
        id:spec.id,arm,round,calls:active.calls,wallMs:now()-active.start
      })+"\n")
      throw error
    })
    if(study){
      result.dispatch=dispatch
      if(await seen("history") && !await attr("history","open"))await tap(css("history")+" > summary")
      result.history=await rows("history","history-call")
    }
    appendFileSync(dir+"/runs.jsonl",JSON.stringify(result)+"\n")
    console.log("RUN",spec.id,arm,round,result.wallMs,result.items.map(i=>i.status).join(","),result.calls.length)
    return result
  }
  if(study){
    let ready=false
    steps.set("warmup",async()=>{
      const warm={...sample,docs:sample.docs.map(d=>({...d,claim:""}))}
      const r=await run(warm,"P",0)
      assert(r.items.every(i=>i.status==="done"))
      ready=true
    })
    steps.set("trial",async()=>{
      assert(ready)
      ready=false
      for(const {spec,arm,round} of study.schedule)await run(spec,arm,round)
      pass("03 independent replies and whole-article control complete")
    })
    return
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
