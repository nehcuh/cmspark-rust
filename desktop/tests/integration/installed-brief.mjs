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
const light = process.argv.includes("--light-04")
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
    if(!checking) {
      if (Array.isArray(doc.question)) {
        assert(doc.question.length>=1 && doc.question.length<=6)
        const parts = doc.question.map((q,i)=>{
          const copy={id:doc.source+"."+(i+1),text:q.text}
          if(q.已办){
            assert(q.已办.length<=2 && q.已办.every(s=>q.text.includes(s)))
            copy.已办=q.已办
          }
          if(q.条件对应原句){
            assert(q.条件对应原句.length<=3)
            copy.条件对应原句=q.条件对应原句.map(([id,span])=>{
              assert(doc.passages.some(([k,p])=>k===id && p.includes(span)))
              return [id,span]
            })
          }
          assert.deepEqual(q,copy)
          assert.equal(typeof q.text,"string")
          return q.text
        })
        assert.equal(parts.join(""),question)
        allowed.question=doc.question
      } else allowed.question=question
    }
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
      const reduced = light && job.spec.id==="I03" && call.ids[0]===1
      assert.equal(request.model,reduced ? "fixture-light" : model)
      call.model = reduced ? "cmspark-p22-light" : "cmspark-p22-e"
      // Measure the largest identical prefix in this approved batch only.
      // The service may miss all of it. Never infer cache reads from overlap.
      const prefix=request.messages[0].content
      const previous=(job.byModel??=new Map()).get(call.model)
      if(previous){
        let i=0
        while(i<prefix.length && previous[i]===prefix[i])i++
        call.prefixBytes=Buffer.byteLength(prefix.slice(0,i))
      }
      job.byModel.set(call.model,prefix)
      const response=await fetch("http://127.0.0.1:1234/v1/chat/completions",{
        method:"POST",redirect:"error",signal:AbortSignal.timeout(140000),
        headers:{"Content-Type":"application/json"},body:JSON.stringify({
          model:call.model,messages:request.messages,stream:false,seed:110+job.round,
          temperature:0.2,reasoning_effort:"none",max_tokens:request.max_tokens || 640*docs.length
        })
      })
      if(!response.ok){
        if(process.argv.includes("--window-04") && response.status===400){
          const message=await response.text()
          if(/context|truncat|n_ctx|too long|token limit/i.test(message)){
            call.finish="context-rejected"
            call.limit=request.max_tokens
            call.end=now()-job.start
            console.log("MODEL rejected prompt at the loaded context limit")
            throw Error("context-rejected")
          }
        }
        throw Error("loopback "+response.status)
      }
      const result=await response.json()
      const choice=result.choices[0]
      call.finish=choice.finish_reason
      call.input=result.usage.prompt_tokens
      call.output=result.usage.completion_tokens
      const cached=result.usage.prompt_tokens_details?.cached_tokens
      call.cached=Number.isInteger(cached)&&cached>=0&&cached<=call.input ? cached : null
      call.limit=request.max_tokens || 640*docs.length
      content=choice.finish_reason==="stop" ? choice.message.content : ""
      assert.equal(typeof content,"string")
    } else if(job.spec.id==="revisions"){
      await delay(370)
      const doc=docs[0], source=doc.source
      const [quote,first]=doc.passages[0], answer=first.trim()
      if(process.argv.includes("--interrupt-04") && checking && source===3 && job.calls.length===8)
        await new Promise(resolve=>{job.finishLate=resolve})
      if (Array.isArray(doc.question)){
        const a={id:"1.1",quote,answer}, b={id:"1.2",quote:"@1.2",answer:doc.passages[1][1].trim()}
        // A divergent duplicate must be isolated. Exact repeats can be collapsed locally.
        content=JSON.stringify({items:[b,a,job.calls.filter(c=>c.ids[0]===1).length===1 ? {...a,answer:"与前文相反。"} : a]})
      } else {
        const verdict=doc.claim===answer?"supports":"contradicts"
        content=JSON.stringify({items:[checking ? {source,verdict,reason:answer,quote} : {source,answer,quote}]})
      }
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
    if(error.message==="context-rejected" && process.argv.includes("--window-04"))throw error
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
  async function profile(remove=false){
    await tap(".cm-chat-model")
    const center='[data-model-center="profiles"]'
    await wait("settings",()=>visible(".cm-settings-back"))
    if(!await visible(center)){
      await tap(".cm-settings-back")
      if(await visible('[data-settings-open-category="models"]'))await tap('[data-settings-open-category="models"]')
      if(await visible('[data-settings-open-destination="model-profiles"]'))
        await tap('[data-settings-open-destination="model-profiles"]')
      else await pipe.click(panel,"文本模型配置")
    }
    const field=s=>center+" form input"+s
    await wait("saved profiles",()=>visible(field('[maxlength="80"]')))
    const stored=()=>dom(`[...document.querySelectorAll('[data-model-center="profiles"] select option')].some(o=>o.innerText.includes("fixture-light"))`)
    if(remove){
      assert(await stored())
      const only=await dom(`Array.from(document.querySelectorAll('[data-model-center="profiles"] li'),e=>e.innerText)`)
      assert.equal(only.length,1)
      assert(only[0].includes("分件测试") && only[0].includes("fixture-light") && only[0].includes("http://127.0.0.1:19733/v1"))
      await pipe.click(panel,"移除")
      await pipe.click(panel,"确认移除")
      await wait("secondary removed",async()=>await visible(field('[maxlength="80"]')) && !await stored())
    }else if(!await stored()){
      for(const [selector,text] of [['[maxlength="80"]',"分件测试"],['[maxlength="160"]',"fixture-light"],['[type="url"]',"http://127.0.0.1:19733/v1"]]){
        await tap(field(selector))
        await pipe.send("Input.dispatchKeyEvent",{type:"rawKeyDown",commands:["SelectAll"]},panel)
        await pipe.send("Input.insertText",{text},panel)
      }
      await tap(center+' form button[type="submit"]:enabled')
      await wait("saved lightweight profile",stored)
    }
    await tap('button[aria-label="关闭设置"]')
  }
  if(process.argv.includes("--add-light"))steps.set("configure",async()=>{
    await profile()
    pass("secondary local profile present, default not switched")
  })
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
    if((light && spec.id==="I03") || spec.id==="remove-profile"){
      assert(await seen("model-0"))
      assert.equal(await attr("model-0","value"),"")
      await click("model-0")
      await key("Escape",27)
      await key("Home",36)
      await key("ArrowDown",40)
      await key("Enter",13)
      assert.equal(await attr("model-0","value"),"fixture-light")
    }
    await select("review",options[arm][1])
    await click("preview")
    await wait("preview",async()=>await seen("start")||await seen("error"))
    if(await seen("error"))console.log("NOTICE",await attr("error","innerText"))
    assert(await seen("start"))
    assert(await dom("document.documentElement.scrollWidth<=innerWidth"))
  }
  return {css,click,seen,attr,key,fill,select,open,preview,profile}
}

export function pilotSteps(context) {
  const {steps,pipe,panel,dom,tap,visible,pass,outcomes}=context
  const {css,click,seen,attr,open,preview,fill}=briefPanel(context)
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
      timeNotice:get("time-"+i+"-0"),
      ${process.argv.includes("--retrieval-04") ? `questionQuotes:[0,1].map(j=>[...(el("source-"+i+"-"+j)?.querySelectorAll("blockquote")??[])].map(b=>b.firstChild.textContent.trim())),` : ""}
      problem:["引文无法","回复格式","模型未完整","漏答或重复答复"].find(tag=>get("item-"+i).includes(tag))||""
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
    if(process.argv.includes("--remove-light")) return steps.set("revoke",async()=>{
      const { revokeProfile }=await import("./installed-brief-windows.mjs")
      await revokeProfile(context,{briefPanel,start,finished})
    })
    if(process.argv.includes("--windows-04")) return steps.set("windows",async()=>{
      const { runBriefWindows }=await import("./installed-brief-windows.mjs")
      await runBriefWindows(context,{briefPanel,start,finished,state,job:()=>active})
    })
    const interruptRevision=process.argv.includes("--interrupt-04")
    let resumeRevision
    if(interruptRevision){
      steps.set("offline",async()=>{
        await wait("saved pairing offline",()=>dom('document.body.innerText.includes("已保存配对。")'),45000)
        active.finishLate()
        pass("released the old reply after desktop exit")
      })
      steps.set("restore",async()=>{
        await wait("desktop reconnected",()=>visible("textarea:enabled"),55000)
        await open()
        await resumeRevision()
      })
    }
    if(process.argv.includes("--revise-04"))steps.set("revise",async()=>{
      const claim="唯一期限 | 项目A | 2026-12-31"
      const next="唯一期限 | 项目A | 2027-01-02"
      const spec={id:"revisions",goal:"按获准原文答复，并分别核实期限。",docs:[
        {title:"会议的提交流程",text:"请勿自动发布。\n由值班人提交。",question:"能自动发布吗？谁提交？",claim:""},
        {title:"网页一",text:claim+"\n唯一期限 | 项目B | 2027-01-11",question:"何时截止？",claim},
        {title:"网页二",text:claim+"\n",question:"期限是哪天？",claim}
      ]}
      await preview(spec,"P")
      assert(await seen("capacity"))
      await start(spec,"P",0)
      const first=await finished()
      assert.deepEqual(first.items.map(i=>i.status),["failed","done","done"])
      assert.equal(first.calls.length,5)
      assert.equal(await attr("comparison-0","dataset.kind"),"compared")
      await click("retry")
      await wait("one authorized replacement",()=>active.calls.length===6)
      const recovered=await finished()
      assert.deepEqual(recovered.calls[5].ids,[1])
      assert.deepEqual(recovered.items.slice(1),first.items.slice(1))
      assert.equal(recovered.items[0].answer,spec.docs[0].text)
      await tap(css("sources-0")+" summary")
      assert((await attr("source-0-0","innerText")).includes("请勿自动发布"))
      assert(!(await attr("source-0-0","innerText")).includes("值班人"))
      assert((await attr("source-0-1","innerText")).includes("值班人"))
      pass("conflicting duplicate isolated, exact repeat collapsed, evidence displayed under the correct question")
      const version=async v=>wait("updated source v"+v,async()=>await attr("item-2","dataset.version")===String(v))
      async function plan(kind,text,collapse=false){
        if(kind==="withdraw")await click("withdraw-2")
        else {
          await click("replace-2")
          await fill("revision-text",text)
          if(collapse){
            await click("open")
            await click("open")
            await wait("saved edit",()=>seen("revision-text"))
            assert.equal(await attr("revision-text","value"),text)
          }
          await click("revision-preview")
        }
        await wait("revision scope",async()=>await seen("revision-plan")||await seen("error"))
        if(await seen("error"))console.log("NOTICE",await attr("error","innerText"))
        assert.equal(await attr("revision-plan","dataset.action"),kind)
        assert(await dom("document.documentElement.scrollWidth<=innerWidth"))
        const dispatch=await rows("replace-plan","dispatch-call")
        assert.deepEqual(dispatch,kind==="replace" ? [{step:"answer",ids:[3]},{step:"check",ids:[3]}] : [])
      }
      await plan("replace",next,true)
      assert.equal(active.calls.length,6)
      await click("revision-cancel")
      await wait("cancelled",()=>seen("replace-2"))
      await version(1)
      assert.equal(active.calls.length,6)
      await plan("relink",claim)
      await click("revision-confirm")
      await version(2)
      assert.deepEqual((await state()).items,recovered.items)
      assert.equal(active.calls.length,6)
      pass("unsent edit survived collapse, cancelled change and citation-only update both sent zero requests")
      await plan("replace",next)
      spec.docs[2].text=next
      await click("revision-confirm")
      await version(3)
      if(interruptRevision){
        await wait("held check",()=>!!active.finishLate)
        await wait("new draft visible before exit",async()=>(await state()).items[2].answer===next)
        console.log("WAIT exit installed application with changed page check in flight")
        resumeRevision=async()=>{
          await version(3)
          const saved=await state()
          assert.equal(saved.items[2].status,"stopped")
          assert.equal(saved.items[2].answer,next)
          assert.deepEqual(saved.items.slice(0,2),recovered.items.slice(0,2))
          assert.equal(active.calls.length,8)
          assert.equal(await attr("comparison-0","dataset.kind"),"incomplete")
          assert.deepEqual(await rows("retry-plan","dispatch-call"),[{step:"check",ids:[3]}])
          await click("retry")
          await wait("recheck after restart",()=>active.calls.length===9)
          await verifyRevised()
        }
        return
      }
      await verifyRevised()
      async function verifyRevised(){
        const revised=await finished()
        assert.deepEqual(revised.items.slice(0,2),recovered.items.slice(0,2))
        assert.deepEqual(revised.calls.slice(6).map(c=>[c.ids,c.checking]),[[[3],false],[[3],true],...(interruptRevision?[[[3],true]]:[])])
        assert.equal(revised.items[2].answer,next)
        assert.equal(await attr("comparison-0","dataset.kind"),"conflict")
        assert((await attr("comparison-0","innerText")).includes(next))
        await tap('.cm-context-panel button[aria-label="收起面板"]')
        await open()
        await version(3)
        assert.equal(await attr("comparison-0","dataset.kind"),"conflict")
        pass("only revised page answered and checked, two different current deadlines still visible on reopen")
        await plan("withdraw")
        await click("revision-confirm")
        await version(4)
        await click("open")
        await click("open")
        await version(4)
        assert.equal(await attr("item-2","dataset.status"),"withdrawn")
        assert.deepEqual((await state()).items.slice(0,2),recovered.items.slice(0,2))
        assert(!await seen("comparison")&&!await seen("retry")&&!await seen("replace-2"))
        assert(!(await attr("state","innerText")).includes(next))
        assert.equal(active.calls.length,interruptRevision?9:8)
        pass("withdrawal purged page and recalculated comparison, zero replay, two unaffected results preserved")
      }
    })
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
    const reduced=light && spec.id==="I03"
    const verifyModel=async(scope,id)=>{
      const matches=await dom(`Array.from(document.querySelectorAll(${JSON.stringify(css(scope)+" "+css(id))}))
        .filter(e=>e.offsetWidth && e.innerText.includes("fixture-light")).map(e=>e.dataset.ids)`)
      assert.deepEqual(matches,reduced ? ["0"] : [])
    }
    if(light)await verifyModel("dispatch","dispatch-call")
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
      if(light)await verifyModel("history","history-call")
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
      if(process.argv.includes("--retrieval-04")){
        const { retrieval04 }=await import("./installed-brief-retrieval.mjs")
        return retrieval04({run,pass,dir})
      }
      if(process.argv.includes("--window-04")){
        // Length calibration only, independent from the scored trials. A and
        // S read the same sources, including the first veto and final change.
        for(const count of [3,65,126]){
          const spec={id:"window-"+count,goal:"仅按各自资料简短分项答复，核对否定条件和最新修改。",docs:
            ["甲","乙","丙"].map((title,i)=>({
              title,claim:"",question:"可以自动发布吗？最后约定何时提交？",
              text:[title+"组即便验收通过也不得自动发布。原定周一提交。",
                ...Array.from({length:count},(_,j)=>title+"组记录"+(j+1)+"，会议资料和操作指引已整理归档，交接过程没有新增事项。"),
                "修订通知，提交时间改到周"+["三","四","五"][i]+"，发布限制维持原约定。"].join("\n")
            }))}
          for(const arm of ["A","S"]){
            const result=await run(spec,arm,1)
            assert.equal(result.calls.length,arm==="A"?1:3)
            console.log("WINDOW",count,arm,result.calls.map(c=>c.input??c.finish),result.items.map(i=>i.status))
            for(const [i,item] of result.items.entries()){
              if(item.status!=="done")continue
              const time="周"+"三四五"[i]
              if(item.answer.includes(time)&&!item.quote.includes(time)){
                assert(item.timeNotice.includes(time) && item.timeNotice.includes("原文第 "+(count+2)+" 行"))
                console.log("PASS located time missing from cited passages",i+1)
              }
            }
          }
        }
        pass("three window sizes, all approved input preserved at receiver, no recovery without confirmation")
        return
      }
      if(process.argv.includes("--regression-04")){
        for(const set of ["03e","03f"]){
          const [material]=JSON.parse(readFileSync(new URL("../../../docs/design/p22-"+set+"-materials.json",import.meta.url)))
          for(const arm of ["A","B","S","P"]){
            const spec={...material,id:set,goal:material.goal+(arm==="A"?"":material.steps)}
            await run(spec,arm,1)
          }
        }
        pass("03e and 03f action regressions, first seed across all four modes")
        return
      }
      if(process.argv.includes("--prior-questions")){
        for(const set of ["03b","03c"]){
          const [material]=JSON.parse(readFileSync(new URL("../../../docs/design/p22-"+set+"-materials.json",import.meta.url)))
          const spec={...material,id:set,goal:material.goal+material.steps}
          for(const round of [1,2])for(const arm of round===1?["B","S","P"]:["P","S","B"])await run(spec,arm,round)
        }
        pass("earlier tickets with multiple explicit questions complete")
        return
      }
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
