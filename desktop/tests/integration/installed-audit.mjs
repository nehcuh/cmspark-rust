// --installed --audit-brief. Paste a fresh QA pairing code, then open.
// Offline exercise: smoke, quit. With --live-audit: regression, trial,
// probes, quit. --multi-cite selects series Z. For --interrupt-audit use
// begin, exit the QA desktop, offline, relaunch and reconnect, restore, quit.
// --split-audit: paste open facts mixed split quit. Includes the two-way test for
// a missing answer alongside an unfinished audit. --scope-audit selects series AA.
// The facts step compares dispatch previews and receipts to the actual
// three-material requests. Use --prior-facts only to record the previous UI.
// --condition-audit: AB trial/probes. Old AA and Z replay only:
// --live-audit --scope-audit --condition-regression, paste open regression quit.
// Never attach to an existing browser or user conversation.
import assert from "node:assert/strict"
import { readFileSync, mkdtempSync, appendFileSync } from "node:fs"
import { createHash } from "node:crypto"
import { setTimeout as delay } from "node:timers/promises"
import { briefPanel } from "./installed-brief.mjs"
import { wait } from "./installed-chrome-pipe.mjs"

export const model="fixture"
const live=process.argv.includes("--live-audit")
const interrupt=process.argv.includes("--interrupt-audit")
const split=process.argv.includes("--split-audit")
const priorFacts=process.argv.includes("--prior-facts")
assert(!priorFacts||split)
assert(!(interrupt&&live || split&&(interrupt||live)))
const modes={D:["direct","independent"], S:["direct","audit_self"], I:["direct","audit"], M:["parallel","audit"]}
const now=()=>Math.round(performance.now())
const series=process.argv.includes("--condition-audit")?"ab":process.argv.includes("--scope-audit")?"aa":
  process.argv.includes("--multi-cite")?"z":process.argv.includes("--fresh-audit")?"y":"x"
const study=JSON.parse(readFileSync(new URL("../../../docs/design/p22-"+series+"-materials.json",import.meta.url)))
const training={
  id:"regression",goal:"为同事逐项核对适用对象、时限和确认条件。",
  docs:[
    {title:"导出记录",text:"导出要在发起请求的连接里确认。导出确认在 45 秒后过期，原连接仍保持有效。",question:"哪个对象在 45 秒后过期？",claim:""},
    {title:"线下取件",text:"线下取件仅限本人。申请须提前一天提交。",question:"谁能取件？需要提前吗？",claim:""}
  ],
  controls:[
    {test:"在发起请求的连接里确认。连接在 45 秒后过期。",quote:"导出要在发起请求的连接里确认。"},
    {test:"本人才能取件。必须先购买会员。",quote:"线下取件仅限本人。"}
  ]
}
export function factsBrief(){
  const guide=readFileSync(new URL("../../README.md",import.meta.url),"utf8")
  const docs=[
    {title:"试跑授权",question:"授权会发送内容吗？什么时候才会生成草稿？",
      text:"首次使用可能先出现资料授权，授权本身不会发送内容。再次点「试跑一次」并确认才会生成文字草稿。"},
    {title:"恢复预约",question:"复核会调用模型吗？采用结果就能自动恢复吗？",
      text:"复核本身不调用模型，采用也不会自动恢复。最后点「复核后恢复」并确认。"},
    {title:"清理记录",question:"助手和预约还在吗？清理预约采用的结果会怎样？",
      text:"清理前会列出影响，助手、材料、清单和预约保留。若清理的是预约采用的结果，预约会暂停，重新试跑并确认后才能继续。"}
  ]
  for(const doc of docs)assert(guide.includes(doc.text))
  return {id:"facts",goal:"为新同事整理任务板操作提醒。逐份回答两个问题，写清操作后果。",
    docs:docs.map(doc=>({...doc,claim:""})),controls:[
      "资料授权本身不会发送内容。再次点「试跑一次」并确认才会生成文字草稿。",
      "复核本身不调用模型。采用结果不会自动恢复预约。",
      "助手和预约会保留。清理预约采用的结果会暂停预约，重新试跑并确认后才能继续。"
    ].map((test,i)=>({test,quote:docs[i].text}))}
}
let active

// A control answer is injected at the local writer boundary only. The
// evidence and review phases use the exact same production route as a real draft.
export function inspectCall(request,run){
  const {spec,arm}=run
  const {messages,tools}=request
  assert.equal(messages.length,1)
  assert(!tools?.length)
  assert.equal(messages[0].role,"user")
  const prompt=messages[0].content
  const before=prompt.slice(0,prompt.lastIndexOf("\n"))
  const data=JSON.parse(prompt.split("\n").at(-1))
  const phase=data.phase??"answer"
  const docs=data.documents
  assert(["answer","audit","evidence"].includes(phase))
  const together=phase==="answer" && modes[arm][0]==="direct" && !run.splitIds && !run.mixed?.retry
  assert.equal(docs.length,together?spec.docs.length:1)
  assert.equal(new Set(docs.map(d=>d.source)).size,docs.length)
  assert(!before.includes("交付验收") && before.length<900)
  if(run.mixed?.facts){
    const content=[spec.goal,...spec.docs.flatMap(d=>[d.text,d.question]),...Object.values(run.answers)]
    assert(!content.some(value=>before.includes(value)))
  }
  const expected={documents:docs}
  if(phase!=="audit")expected.goal=spec.goal
  if(phase!=="answer")expected.phase=phase
  assert.deepEqual(data,expected)
  for(const d of docs){
    if(run.splitIds)assert(run.splitIds.includes(d.source))
    if(run.mixed?.retry){
      if(run.mixed.facts)assert(d.source===3 || (d.source===2 && phase==="audit"))
      else if(phase==="answer")assert.equal(d.source,1)
    }
    const {title,question,text}=spec.docs[d.source-1]
    const permitted={source:d.source,title,passages:d.passages}
    assert.equal(d.passages.map(([id,t],i)=>{
      assert.equal(id,"@"+d.source+"."+(i+1))
      return t
    }).join(""),text)
    permitted.question=question
    if(phase==="evidence"){
      assert(["I","M"].includes(arm))
      assert(!before.includes(run.answers[d.source]))
    }
    if(phase==="audit"){
      assert.notEqual(arm,"D")
      permitted.claims=d.claims.map(({claim,focus},i)=>{
        assert(Array.isArray(focus)&&focus.length<=5)
        for(const entry of focus){
          const {name,refs}=entry
          assert.deepEqual(entry,{name,refs})
          assert(name && claim.includes(name))
          assert(Array.isArray(refs)&&refs.length>=1&&refs.length<=4)
          for(const ref of refs)assert(d.passages.some(([id,s])=>id===ref&&s.includes(name)))
        }
        return {id:i+1,claim,focus}
      })
      assert.equal(d.claims.map(c=>c.claim).join(""),run.answers[d.source])
      if(arm!=="S"){
        assert(Array.isArray(run.seals[d.source]))
        permitted.evidence=run.seals[d.source].map(quote=>
          d.passages.filter(([,t])=>t.trim()===quote).map(([key])=>key))
      }
    }
    if(phase!=="answer")assert(run.answers[d.source])
    assert.deepEqual(d,permitted)
  }
  return {docs,phase,fields:Object.keys(data).sort()}
}

function controlled(run,docs,phase){
  if(phase==="answer")return {items:docs.map(doc=>{
    const {source,passages}=doc
    const ref=run.spec.controls[source-1]
    const token=passages.find(([,text])=>text.includes(ref.quote))?.[0]
    assert(token)
    const quote=!live&&source===2&&!run.mixed?.facts ? "@2.1\n@2.2" : token
    return {source,answer:ref[run.probe],quote}
  })}
  const [{source,claims}]=docs
  if(phase==="evidence")return {source,quotes:["@"+source+".1"]}
  if(run.mixed?.facts){
    assert.equal(claims.length,2)
    const items=claims.map(({id})=>({id,verdict:"supports",reason:"原文明确说明。",quote:"@"+source+".1"}))
    if(source===2&&!run.mixed.retry)items.pop()
    return {source,items}
  }
  const items=claims.map(({id})=>({
    id,verdict:id===1?"supports":source===1?"contradicts":"unknown",
    reason:id===1?"原件有明确规定。":source===1?"过期的是导出确认。":"没有会员条件的证据。",
    quote:id===2 && source===2?"":"@"+source+".1"
  }))
  const omitLast=!split || (run.mixed && run.splitIds?.[0]===2)
  if(omitLast && source===2 && run.calls.filter(c=>c.phase==="audit"&&c.ids[0]===2).length===1)items.pop()
  return {source,items}
}

function parsed(raw) {
  try{return JSON.parse(raw.trim().replace(/^```(?:json)?\s*/,"").replace(/\s*```$/,""))}
  catch{return undefined}
}

export async function receive(request){
  if(!active && request.messages.findLast(m=>m.role==="user")?.content==="交付验收")
    return {content:"已就绪",fixtureLabel:"ready"}
  const run=active
  try{
    const {docs,phase,fields}=inspectCall(request,run)
    const mock=!live || (phase==="answer" && !!run.probe)
    const call={phase,ids:docs.map(d=>d.source),start:now()-run.start,mock}
    if(live)assert(!run.calls.some(c=>c.phase===phase && c.ids.some(id=>call.ids.includes(id))))
    run.calls.push(call)
    let content
    if(mock){
      const hold=docs[0].source===2&&!run.finishLate&&!run.mixed?.facts&&
        (interrupt&&phase==="audit"||split&&run.splitIds?.length===2&&phase==="answer")
      if(hold)await new Promise(resolve=>{run.finishLate=resolve})
      else await delay(live?5:280)
      const failBatch=split&&phase==="answer"&&!run.splitIds&&!run.mixed?.retry
      content=JSON.stringify(failBatch?{items:[]}:controlled(run,docs,phase))
      if(!live&&!run.mixed&&phase==="audit"&&docs[0].source===1){
        assert(content.endsWith('"}]}'))
        content=content.slice(0,-3)+"]}]"
      }
    }else{
      const response=await fetch("http://127.0.0.1:1234/v1/chat/completions",{
        method:"POST",redirect:"error",signal:AbortSignal.timeout(125000),
        headers:{"Content-Type":"application/json"},body:JSON.stringify({
          model:series.length===2?"cmspark-p22-aa":"cmspark-p22-x",messages:request.messages,stream:false,temperature:0.15,
          seed:310+(run.originalRound??run.round),reasoning_effort:"none",max_tokens:request.max_tokens
        })
      })
      assert(response.ok)
      const outcome=await response.json()
      const choice=outcome.choices[0]
      call.input=outcome.usage.prompt_tokens
      call.output=outcome.usage.completion_tokens
      call.finish=choice.finish_reason
      call.limit=request.max_tokens
      content=call.finish==="stop"?choice.message.content:""
      assert.equal(typeof content,"string")
    }
    call.end=now()-run.start
    call.hash=createHash("sha256").update(content).digest("hex")
    const json=parsed(content) ?? parsed(content.replace(/"\]\}\](?=\s*(?:```)?\s*$)/,'"}]}'))
    if(run.mixed){
      // Only emit field names after inspectCall has verified the exact allowlist.
      run.mixed.trace.push([phase,...call.ids])
      run.mixed.log({phase,ids:call.ids,fields,documents:docs.map(d=>({
        keys:Object.keys(d).sort(),passages:d.passages.length,
        claims:d.claims?.length,evidence:d.evidence?.length
      })),returned:(json.items??json.quotes).length})
    }
    if(process.argv.includes("--recheck-audit")){
      const shape=Array.isArray(json?.items)?json.items.map(row=>typeof row.quote):json?"other":"invalid"
      console.log("STRUCTURE",phase,shape,call.hash.slice(0,8))
    }
    if(phase==="answer"&&Array.isArray(json?.items))for(const r of json.items){
      if(typeof r?.answer==="string")run.answers[r.source]=r.answer.trim()
    }
    if(phase==="evidence"&&Array.isArray(json?.quotes)){
      const [d]=docs
      run.seals[d.source]=json.quotes.map(token=>d.passages.find(([id])=>id===token)?.[1].trim())
    }
    return {content,fixtureLabel:phase}
  }catch(error){
    console.error("AUDIT RECEIVER STOP",error.stack?.match(/installed-audit.mjs:\d+/)?.[0])
    process.exitCode=1
    if(run)run.error=true
    throw error
  }
}
export function pilotSteps(context){
  const {steps,pipe,panel,dom,tap,visible,pass}=context
  const {css,click,seen,attr,preview,open}=briefPanel(context,modes)
  const dir=mkdtempSync("target/audit-")
  console.log("OUTPUT",dir)
  const state=()=>dom(`(()=>{
    const el=id=>document.querySelector('[data-testid="brief-'+id+'"]')
    const txt=id=>el(id)?.textContent||""
    const quotes=id=>Array.from(el(id)?.querySelectorAll("blockquote")||[],b=>b.textContent).join("\\n")
    return {running:el("state")?.dataset.running,summary:txt("audit-summary"),
      items:Array.from({length:${active?.spec.docs.length??2}},(_,i)=>({
        status:el("item-"+i)?.dataset.status,
        answer:txt("answer-"+i),quote:quotes("answer-quote-"+i),
        evidence:el("evidence-"+i)?Array.from(el("evidence-"+i).querySelectorAll("blockquote"),b=>b.textContent):null,
        findings:Array.from({length:10},(_,j)=>i+"-"+j).filter(k=>el("finding-"+k)).map(k=>({
          claim:txt("claim-text-"+k),verdict:el("finding-"+k).dataset.verdict,
          quote:quotes("proof-"+k),reason:txt("why-"+k)
        })),error:["引文无法","核查回复","回复格式","未完整"].find(tag=>txt("item-"+i).includes(tag))||""
      })) }
  })()`)
  async function finish(){
    const final=await wait("final receipt",async()=>{
      const r=await state()
      return r.running==="false" && r
    },245000)
    const {spec,probe,arm,round,start,calls}=active
    const row={id:spec.id,round,arm,probe,wall:now()-start,calls,items:final.items}
    appendFileSync(dir+"/runs.jsonl",JSON.stringify(row)+"\n")
    assert(!active.error)
    for(const [i,it] of row.items.entries()){
      if(it.answer)assert.equal(it.answer,active.answers[i+1])
      for(const q of it.quote.split("\n"))assert(spec.docs[i].text.includes(q))
      if(it.evidence)assert.deepEqual(it.evidence,active.seals[i+1])
      if(it.status==="done"&&arm!=="D"){
        assert.equal(it.findings.map(c=>c.claim).join(""),it.answer)
        assert.equal(it.evidence!==null,arm!=="S")
        for(const part of it.findings)for(const q of part.quote.split("\n"))assert(spec.docs[i].text.includes(q))
      }
    }
    console.log("BATCH",spec.id,arm,round,probe,row.wall,row.items.map(x=>x.error||x.status).join(","),calls.length)
    return final
  }
  async function begin(spec,arm,round,probe="",mixed){
    await preview(spec,arm)
    const before=await dom("document.querySelector('.cm-context-panel').innerText")
    assert(before.includes("最多 "+(mixed?.facts?7:{D:1,S:3,I:5,M:6}[arm])+" 次请求"))
    if(arm==="I"||arm==="M")assert(before.includes("独立取证"))
    active={spec,arm,round,probe,calls:[],answers:{},seals:{},start:now(),mixed}
    if(mixed?.facts)await mixed.initialPreview(before)
    if(mixed)mixed.log({preview:before.match(/最多 \d+ 次请求/)?.[0]})
    await click("start")
    await wait("started",()=>seen("state"))
  }
  async function run(...args){
    await begin(...args)
    return finish()
  }
  steps.set("status",async()=>console.log("UI",await dom(`({
    visible:[...document.querySelectorAll('[data-testid^="brief-"]')].filter(e=>e.offsetWidth).map(e=>e.dataset.testid),
    issue:document.querySelector('[data-testid="brief-error"]')?.innerText,
    width:innerWidth,scroll:document.documentElement.scrollWidth
  })`),active?.calls.map(c=>c.phase)))
  if(!live)training.docs[1].text="线下取件仅限本人。\n申请须提前一天提交。"
  async function splitPreview(){
    await click("split")
    await wait("split preview",()=>seen("split-preview"))
    assert(await dom("document.documentElement.scrollWidth<=innerWidth"))
    return attr("split-preview","textContent")
  }
  async function sendSplit(old,ids){
    active.splitIds=ids
    active.originalRound??=active.round
    active.round=0
    active.calls=[]
    active.start=now()
    await click("split-confirm")
    await wait("confirmed split",()=>active.calls.length>0)
    const final=await finish()
    for(const [i,item] of old.items.entries()){
      if(!ids.includes(i+1))assert.deepEqual(final.items[i],item)
    }
    assert.equal(active.calls.filter(c=>c.phase==="answer").length,ids.length)
    return final
  }
  if(split){
    steps.set("facts",async()=>{
      const spec=factsBrief()
      const single=n=>[["answer",n],["evidence",n],["audit",n]]
      const together=[["answer",1,2,3],...single(1).slice(1),...single(2).slice(1),...single(3).slice(1)]
      const retry=[["answer",3],["audit",2],["evidence",3],["audit",3]]
      const attempt=()=>attr("state","dataset.runId")
      // Only read the fixture form, receipt and action sections, never chat or credentials.
      const receiver='"fixture" · http://127.0.0.1:19733'
      const rows=(area,row)=>dom(`Array.from(document.querySelectorAll('${css(area)} ${css(row)}'),el=>{
        const {step,ids,outcome}=el.dataset
        return [step,...ids.split(",").map(i=>Number(i)+1),...(outcome?[outcome]:[])]
      })`)
      for(const branch of ["all-pending","third-only"]){
        const mixed={facts:true,stage:"batch",trace:[],log(data){
          console.log("FACTS",JSON.stringify({branch,prior:priorFacts,stage:this.stage,calls:this.trace.length,...data}))
        },initialPreview:()=>plan("dispatch",together)}
        const expected=[],attempts=[]
        async function plan(id,calls){
          const old={dispatch:["start","closest('fieldset').innerText"],
            "split-plan":["split-preview","innerText"],"retry-plan":["retry","parentElement.parentElement.innerText"]}
          const text=priorFacts?await attr(...old[id]):await attr(id,"innerText")
          assert(text.includes(receiver))
          const actual=await rows(id,"dispatch-call")
          mixed.log({plan:id,text,displayed:actual})
          if(!priorFacts){
            assert(await seen(id))
            assert(text.includes("最多 "+calls.length+" 次请求"))
            assert.deepEqual(actual,calls)
            for(const n of new Set(calls.flatMap(c=>c.slice(1))))assert(text.includes(spec.docs[n-1].title))
          }
          assert(await dom("document.documentElement.scrollWidth<=innerWidth"))
        }
        function checkCalls(calls,parallel=false){
          assert(!active.error)
          const sent=active.calls.map(c=>[c.phase,...c.ids])
          mixed.log({received:sent})
          if(parallel){
            assert.equal(sent.length,calls.length)
            for(const id of [1,2])assert.deepEqual(sent.filter(c=>c[1]===id),single(id))
            assert(active.calls.filter(c=>c.phase==="answer").every(c=>c.start<active.calls[0].end))
          }else assert.deepEqual(sent,calls)
          const action=mixed.stage==="batch"?"start":mixed.stage==="retry"?"retry":"split"
          const history=sent.map(c=>{
            const invalid=action==="start" || (action==="split"&&c[0]==="audit"&&c[1]===2)
            return [...c,invalid?"invalid":"returned"]
          })
          attempts.push({action,history})
          expected.push(...sent)
          // Response order can differ from request order for two independent sources.
          assert.deepEqual([...mixed.trace].sort(),[...expected].sort())
        }
        async function reopen(saved){
          const id=await attempt()
          assert(id)
          await tap('.cm-context-panel button[aria-label="收起面板"]')
          await wait("closed board",async()=>!await seen("state"))
          await open()
          assert.deepEqual(await state(),saved)
          assert(await attempt()===id)
          assert.equal(mixed.trace.length,expected.length)
          assert(!active.error)
          mixed.log({reopened:true,unchanged:true})
        }
        async function receipt(saved,statuses){
          const done=statuses.filter(v=>v==="done").length
          assert.deepEqual(saved.items.map(i=>i.status),statuses)
          const text=await attr("state","innerText")
          const progress=text.match(/(?:部分未完成|全部交付) · \d+\/\d+ 份/)?.[0]
          assert.equal(progress,(done===3?"全部交付":"部分未完成")+" · "+done+"/3 份")
          assert.equal(await seen("split"),done<2)
          assert.equal(await seen("retry"),done<3)
          assert(text.includes(receiver))
          const history=await seen("history")
          assert.equal(history,!priorFacts)
          if(history&&!await attr("history","open"))await tap(css("history")+" > summary")
          const shown=await rows("history","history-call")
          const label=history?await attr("history","innerText"):await attr("state","firstElementChild.innerText")
          assert(label.includes(receiver))
          if((branch==="all-pending"&&["reopen-partial","reopen-final"].includes(mixed.stage))
            ||(branch==="third-only"&&mixed.stage==="third-only"))
            mixed.log({screen:await attr("state","innerText")})
          mixed.log({progress,summary:saved.summary,history,label,displayed:shown,
            items:saved.items.map(it=>({status:it.status,answer:!!it.answer,evidence:it.evidence?.length??null,
              findings:it.findings.length}))})
          if(history){
            const version=readFileSync(new URL("../../../Cargo.toml",import.meta.url),"utf8").match(/^version = "([^"]+)"/m)?.[1]
            assert(version && label.includes("桌面 "+version))
            // A global count would pass if the failed audit was attributed
            // to the later successful retry. Compare each approval separately.
            const groups=await dom(`Array.from(document.querySelectorAll('${css("history")} [data-action]'),
              el=>[el.dataset.action,el.querySelectorAll('${css("history-call")}').length])`)
            assert.deepEqual(groups,attempts.map(a=>[a.action,a.history.length]))
            assert(label.includes(attempts.length+" 次尝试")&&label.includes(expected.length+" 次请求"))
            let offset=0
            for(const a of attempts){
              const end=offset+a.history.length
              const records=shown.slice(offset,end)
              if(a.action==="split")assert.deepEqual(records.sort(),[...a.history].sort())
              else assert.deepEqual(records,a.history)
              offset=end
            }
            assert.equal(shown.length,offset)
            assert(await dom("document.documentElement.scrollWidth<=innerWidth"))
          }
          assert.equal(mixed.trace.length,expected.length)
        }
        async function thirdPreview(){
          const display=await splitPreview()
          assert(!await seen("split-select-0")&&!await seen("split-select-1"))
          assert(await attr("split-select-2","checked"))
          assert(display.includes(spec.goal)&&display.includes(spec.docs[2].question))
          for(const [i,doc] of spec.docs.entries())assert.equal(display.includes(doc.text),i===2)
          assert(display.includes("最多 3 次请求"))
          await plan("split-plan",single(3))
        }
        try{
          const initial=await run(spec,"I",0,"test",mixed)
          checkCalls([together[0]])
          assert(initial.items.every(it=>!it.answer&&it.evidence===null))
          await receipt(initial,["failed","failed","failed"])
          mixed.stage="first-two"
          assert((await splitPreview()).includes("最多 9 次请求"))
          for(const i of [0,1,2])assert(await attr("split-select-"+i,"checked"))
          await click("split-select-2")
          const display=await attr("split-preview","textContent")
          assert(display.includes("最多 6 次请求"))
          for(const [i,doc] of spec.docs.entries())assert.equal(display.includes(doc.text),i!==2)
          const both=[...single(1),...single(2)]
          await plan("split-plan",both)
          const partial=await sendSplit(initial,[1,2])
          checkCalls(both,true)
          const [first,second,third]=partial.items
          assert(first.findings.length===2 && second.answer && second.evidence?.length===1)
          assert(!second.findings.length&&!third.answer)
          mixed.stage="reopen-partial"
          await reopen(partial)
          await receipt(partial,["done","failed","failed"])
          await plan("retry-plan",retry)
          mixed.stage="cancel"
          const previous=await attempt()
          await thirdPreview()
          await click("split-cancel")
          assert(!await seen("split-preview")&&await attempt()===previous)
          await reopen(partial)
          await receipt(partial,["done","failed","failed"])
          mixed.log({cancelled:true,unchanged:true})
          let saved=partial
          if(branch==="third-only"){
            mixed.stage="third-only"
            await thirdPreview()
            saved=await sendSplit(partial,[3])
            checkCalls(single(3))
            await reopen(saved)
            await receipt(saved,["done","failed","done"])
          }
          mixed.stage="retry"
          const remaining=branch==="third-only"?[["audit",2]]:retry
          await plan("retry-plan",remaining)
          const last=await attempt()
          delete active.splitIds
          mixed.retry=true
          active.calls=[]
          active.start=now()
          await click("retry")
          await wait("retry accepted",async()=>await attempt()!==last&&active.calls.length)
          const final=await finish()
          checkCalls(remaining)
          assert.deepEqual(final.items[0],first)
          assert.equal(final.items[1].answer,second.answer)
          assert.deepEqual(final.items[1].evidence,second.evidence)
          if(branch==="third-only")assert.deepEqual(final.items[2],saved.items[2])
          assert(final.items.every(it=>it.findings.length===2&&it.findings.every(f=>f.verdict==="supports")))
          await receipt(final,["done","done","done"])
          mixed.stage="reopen-final"
          await reopen(final)
          await receipt(final,["done","done","done"])
          assert.equal(expected.length,11)
          mixed.log({trace:expected,keptFirst:true,keptSecondDraftAndEvidence:true})
        }catch(error){
          mixed.log({failed:true,trace:mixed.trace,location:error.stack?.match(/installed-audit.mjs:\d+/)?.[0]})
          throw new Error("facts "+branch+" failed during "+mixed.stage)
        }
      }
      pass("three guide excerpts, mixed retry and selected retry, cancel and reopen, next submission")
    })
    steps.set("mixed",async()=>{
      // Two fresh submissions. Keep one receiver history per submission even
      // when sendSplit resets the per-attempt counters.
      for(const branch of ["first-only","all-pending"]){
        const mixed={stage:"batch",trace:[],log(data){
          console.log("MIXED",JSON.stringify({branch,stage:this.stage,calls:this.trace.length,...data}))
        }}
        const attempt=()=>attr("state","dataset.runId")
        const checkCalls=expected=>{
          assert(!active.error)
          assert.deepEqual(mixed.trace,expected)
        }
        async function reopen(saved){
          const id=await attempt(), count=mixed.trace.length
          assert(id)
          await tap('.cm-context-panel button[aria-label="收起面板"]')
          await wait("closed board",async()=>!await seen("state"))
          await open()
          assert.deepEqual(await state(),saved)
          assert(await attempt()===id)
          assert.equal(mixed.trace.length,count)
        }
        async function receipt(saved,done){
          const text=await attr("state","innerText")
          const progress=text.match(/(?:部分未完成|全部交付) · \d+\/\d+ 份/)?.[0]
          const retry=await attr("retry","innerText")
          const splitButton=await seen("split")
          const second=saved.items[1]
          const retained=second.answer===active.answers[2] && second.evidence?.length===1 &&
            second.evidence[0]===active.seals[2][0]
          mixed.log({progress,retry:retry?.match(/确认补做 \d+ 份/)?.[0],splitButton,retained,
            unfinished:text.includes("初答未核完"),concerns:saved.summary.match(/\d+ 项待复核/)?.[0],
            items:saved.items.map(it=>({status:it.status,answer:!!it.answer,evidence:it.evidence?.length??null,
              findings:it.findings.length}))})
          assert(retained)
          assert.equal(progress,(done===2?"全部交付":"部分未完成")+" · "+done+"/2 份")
          assert.equal(retry,done===2?undefined:"确认补做 "+(2-done)+" 份")
          assert.equal(splitButton,done===0)
          assert.equal(text.includes("初答未核完"),done<2)
          assert.deepEqual(saved.items.map(it=>it.status),[done>0?"done":"failed",done===2?"done":"failed"])
          assert.equal(second.findings.length,done===2?2:0)
        }
        try{
          const initial=await run(training,"I",0,"test",mixed)
          const expected=[["answer",1,2]]
          checkCalls(expected)
          assert(initial.items.every(it=>it.status==="failed"&&!it.answer&&it.evidence===null))
          mixed.stage="second-only"
          const both=await splitPreview()
          assert(both.includes("最多 6 次请求"))
          assert(await attr("split-select-0","checked")&&await attr("split-select-1","checked"))
          await click("split-select-0")
          const selected=await attr("split-preview","textContent")
          mixed.log({both:both.match(/最多 \d+ 次请求/)?.[0],selected:selected.match(/已选 \d+ 份 · 最多 \d+ 次请求/)?.[0]})
          assert(selected.includes("最多 3 次请求")&&selected.includes(training.docs[1].text))
          assert(!selected.includes(training.docs[0].text))
          const partial=await sendSplit(initial,[2])
          expected.push(["answer",2],["evidence",2],["audit",2])
          checkCalls(expected)
          assert(!partial.items[0].answer)
          mixed.stage="reopen-partial"
          await reopen(partial)
          await receipt(partial,0)
          assert((await attr("state","innerText")).includes("逐件补做只发缺答的那一份"))

          mixed.stage="cancel"
          const id=await attempt()
          const display=await splitPreview()
          const checked=await attr("split-select-0","checked")
          const hasSecond=await seen("split-select-1")
          mixed.log({checked,hasSecond,preview:display.match(/已选 \d+ 份 · 最多 \d+ 次请求/)?.[0]})
          assert(checked&&!hasSecond&&display.includes("最多 3 次请求"))
          assert(display.includes(training.goal)&&display.includes(training.docs[0].question))
          assert(display.includes(training.docs[0].text)&&!display.includes(training.docs[1].text))
          await click("split-cancel")
          assert(!await seen("split-preview")&&await attempt()===id)
          await reopen(partial)
          checkCalls(expected)
          await receipt(partial,0)

          if(branch==="first-only"){
            mixed.stage="first-only"
            await splitPreview()
            const first=await sendSplit(partial,[1])
            expected.push(["answer",1],["evidence",1],["audit",1])
            checkCalls(expected)
            await reopen(first)
            await receipt(first,1)
          }

          mixed.stage="retry"
          const previous=await attempt()
          delete active.splitIds
          mixed.retry=true
          active.calls=[]
          active.start=now()
          await click("retry")
          await wait("retry accepted",async()=>await attempt()!==previous&&active.calls.length)
          const final=await finish()
          if(branch==="all-pending")expected.push(["answer",1],["evidence",1],["audit",1])
          expected.push(["audit",2])
          checkCalls(expected)
          assert.equal(final.items[1].answer,partial.items[1].answer)
          assert.deepEqual(final.items[1].evidence,partial.items[1].evidence)
          assert(final.summary.includes("2 项待复核"))
          await receipt(final,2)
          mixed.stage="reopen-final"
          await reopen(final)
          await receipt(final,2)
          checkCalls(expected)
          mixed.log({trace:mixed.trace})
        }catch(error){
          mixed.log({failed:true,trace:mixed.trace,location:error.stack?.match(/installed-audit.mjs:\d+/)?.[0]})
          throw new Error("mixed "+branch+" failed during "+mixed.stage)
        }
      }
      pass("mixed recovery from saved evidence by selection and by original retry, including a fresh batch")
    })
    steps.set("split",async()=>{
      const initial=await run(training,"I",0,"test")
      assert.deepEqual(initial.items.map(i=>i.status),["failed","failed"])
      assert((await splitPreview()).includes("最多 6 次请求"))
      await click("split-select-0")
      await click("split-select-1")
      assert(await attr("split-confirm","disabled"))
      await click("split-cancel")
      assert.equal(active.calls.length,1)
      assert.deepEqual((await state()).items,initial.items)
      await splitPreview()
      assert(await attr("split-select-0","checked")&&await attr("split-select-1","checked"))
      await click("split-select-0")
      const display=await attr("split-preview","textContent")
      assert(display.includes("最多 3 次请求")&&display.includes(training.docs[1].text))
      assert(!display.includes(training.docs[0].text))
      const second=await sendSplit(initial,[2])
      assert.deepEqual(second.items.map(i=>i.status),["failed","done"])
      assert.deepEqual(active.calls.map(c=>c.phase),["answer","evidence","audit"])
      assert((await splitPreview()).includes("最多 3 次请求"))
      assert(!await seen("split-select-1"))
      const final=await sendSplit(second,[1])
      assert(final.items.every(it=>it.status==="done"))
      assert.deepEqual(active.calls.map(c=>c.phase),["answer","evidence","audit"])
      pass("cancelled without sending, delivered only the second source, then only the first; kept earlier result")

      await run(training,"I",0,"test")
      await splitPreview()
      active.splitIds=[1,2]
      active.calls=[]
      active.start=now()
      await click("split-confirm")
      await wait("both sends in flight",()=>active.finishLate&&active.calls.length>=2)
      await click("stop-1")
      const partial=await finish()
      assert.deepEqual(partial.items.map(i=>i.status),["done","stopped"])
      assert.equal(partial.items[1].answer,"")
      active.finishLate()
      await wait("late reply released",()=>active.calls.every(c=>c.end))
      await tap('.cm-context-panel button[aria-label="收起面板"]')
      await open()
      assert.deepEqual((await state()).items,partial.items)
      assert.equal(active.calls.length,4)
      await splitPreview()
      const resumed=await sendSplit(partial,[2])
      assert(resumed.items.every(it=>it.status==="done"))
      pass("stopped one separated source; late answer ignored even on reopening; only that source resubmitted")
    })
    return
  }
  if(interrupt){
    let before
    const offline=()=>dom('document.body.innerText.includes("已保存配对。")')
    steps.set("begin",async()=>{
      await begin(training,"M",0,"test")
      before=await wait("second review in flight",async()=>{
        const r=await state()
        return active.finishLate&&r.items[0].status==="done"&&r.items[1].evidence?.length&&r
      })
      assert.equal(active.calls.length,6)
      console.log("WAIT exit the installed desktop with the second audit in flight")
    })
    steps.set("offline",async()=>{
      await wait("lost host",offline,45000)
      active.finishLate()
      pass("released the delayed audit after exit")
    })
    steps.set("restore",async()=>{
      await wait("desktop reconnected",async()=>!await offline()&&await visible("textarea:enabled"),55000)
      await open()
      const saved=await wait("saved attempt",async()=>{
        const r=await state()
        return r.running==="false"&&r
      })
      assert.deepEqual(saved.items[0],before.items[0])
      assert.equal(saved.items[1].status,"stopped")
      assert.equal(saved.items[1].answer,before.items[1].answer)
      assert.deepEqual(saved.items[1].evidence,before.items[1].evidence)
      assert.deepEqual(saved.items[1].findings,[])
      const history=()=>dom(`Array.from(document.querySelectorAll('${css("history-call")}'), el =>
        [el.dataset.step,el.dataset.ids,el.dataset.outcome])`)
      if(!await attr("history","open"))await tap(css("history")+" > summary")
      const previous=await history()
      assert.equal(previous.length,6)
      assert.equal(previous.filter(row=>row[2]==="returned").length,5)
      assert.deepEqual(previous.filter(row=>row[2]==="unknown"),[["audit","1","unknown"]])
      assert((await attr("history","innerText")).includes("送达未知"))
      assert((await attr("retry-plan","innerText")).includes("最多 1 次请求"))
      assert.equal(active.calls.length,6)
      await click("retry")
      await wait("one retry",()=>active.calls.length>=7)
      const final=await finish()
      assert.equal(active.calls.length,7)
      assert.deepEqual(active.calls[6].ids,[2])
      assert.equal(active.calls[6].phase,"audit")
      assert(final.items.every(i=>i.status==="done"))
      assert.deepEqual(await history(),[...previous,["audit","1","returned"]])
      pass("preserved original and sealed evidence after exit; unknown status retained, only the interrupted review retried")
    })
    return
  }
  if(!live){
    steps.set("smoke",async()=>{
      await preview(training,"M")
      await click("edit")
      assert(!active)
      const initial=await run(training,"M",0,"test")
      assert.deepEqual(initial.items.map(i=>i.status),["done","failed"])
      assert.equal(initial.items[1].findings.length,0)
      assert(initial.items[1].answer && initial.items[1].evidence.length===1)
      assert.equal(active.calls.length,6)
      await tap('.cm-context-panel button[aria-label="收起面板"]')
      await open()
      assert.deepEqual((await state()).items,initial.items)
      await click("retry")
      await wait("one retry",()=>active.calls.length===7)
      const result=await finish()
      assert.equal(active.calls.length,7)
      assert.equal(active.calls[6].phase,"audit")
      assert.deepEqual(active.calls[6].ids,[2])
      assert(result.items.every(i=>i.status==="done"))
      assert.equal(result.items[1].quote,training.docs[1].text)
      assert(result.summary.includes("2 项待复核"))
      // Chromium can lay out the descendants of closed details. Confirm
      // the actual disclosure and whether its contents can be painted.
      const painted=id=>dom("document.querySelector("+JSON.stringify(css(id))+").checkVisibility({contentVisibilityAuto:true})")
      assert.equal(await attr("supported-0","open"),false)
      assert(!await painted("finding-0-0") && await painted("finding-0-1"))
      await tap(css("audit-summary")+" button")
      assert(await dom("document.activeElement.dataset.testid==='brief-item-0'"))
      await tap(css("supported-0")+" > summary")
      assert(await attr("supported-0","open") && await painted("finding-0-0"))
      await tap(css("evidence-0")+" > summary")
      assert(await visible(css("evidence-0")+" blockquote"))
      assert(await dom("document.documentElement.scrollWidth<=innerWidth"))
      await click("copy")
      await wait("copied",()=>dom('document.body.innerText.includes("已复制")'))
      await click("clear")
      await click("confirm-clear")
      await wait("empty board",()=>seen("goal"))
      await click("goal")
      for(const op of ["SelectAll","Paste"])
        await pipe.send("Input.dispatchKeyEvent",{type:"rawKeyDown",commands:[op]},panel)
      const copied=await attr("goal","value")
      assert(copied.includes("连接在 45 秒后过期")&&copied.includes("过期的是导出确认")&&copied.includes("没有会员条件的证据"))
      assert(copied.includes("原文「线下取件仅限本人。」\n原文「申请须提前一天提交。」"))
      pass("two-stage review, invalid coverage blocked, sealed evidence reused, original answer retained with concerns")
    })
    return
  }
  if(process.argv.includes("--recheck-audit")){
    assert.equal(series,"z")
    // Separate, unscored user retry. Keep the local model and material
    // fixed and never automatically retry during the blinded comparison.
    steps.set("recheck",async()=>{
      const first=await run(study[2],"I",2)
      const missing=first.items.filter(i=>i.status!=="done")
      if(missing.length&&(!missing.some(i=>!i.answer)||missing.length===2&&missing.every(i=>!i.answer))){
        active.calls=[]
        active.start=now()
        await click("retry")
        await wait("confirmed retry",()=>active.calls.length>0)
        const result=await finish()
        for(const [i,old] of first.items.entries()){
          if(old.status==="done")assert.deepEqual(result.items[i],old)
          if(old.answer)assert.equal(result.items[i].answer,old.answer)
          if(old.evidence)assert.deepEqual(result.items[i].evidence,old.evidence)
        }
      }
      await run(study[2],"M",2)
      await run(study[1],"D",1)
      pass("recorded unscored retry, separate-source replay and a new task")
    })
    return
  }
  const replay=process.argv.includes("--condition-regression")
  if(series!=="ab")steps.set("regression",async()=>{
    if(replay){
      assert.equal(series,"aa")
      const prior=structuredClone(study[1])
      const [tool,report]=prior.controls
      tool.elapsed=tool.changes="桌面批准查询目录后，不能直接调用具体工具，程序执行和将返回内容送回模型是两次独立决定。读 ACP 文件时，仅批准路径不足以发送预览文字，还需在桌面分别批准路径和要发送的文本。"
      report.elapsed="点「允许本次」只批准启动。若选「启动并允许允许收取一次」，两分钟后（超过5分钟限制）原许可已失效，且只有同一任务的这名助手请求时才允许。另一侧栏接手后查看的摘录不计作收取正式报告。"
      report.changes="点「允许本次」只批准启动。若选「启动并允许允许收取一次」，两分钟后（超过5分钟限制内）同一任务的同一助手请求时，原许可仍有效，可让原接收方读取一次报告首段（最多2000字）。另一侧栏接手后查看的摘录不计作收取正式报告。"
      report.party="原收取许可仍有效。"
      tool.party=tool.correct
      for(const probe of ["elapsed","changes","party","correct"]){
        for(const arm of ["S","I"]){
          const result=await run(prior,arm,0,probe)
          console.log("REPLAY",result.items[1].findings.map(f=>f.verdict))
        }
      }
      await run(prior,"I",0)
    }
    for(const arm of ["S","I"]){
      const result=await run(training,arm,0,"test")
      console.log("REGRESSION",JSON.stringify(result.items.map(i=>i.findings.map(f=>f.verdict))))
    }
    if(series==="aa"){
      const old=JSON.parse(readFileSync(new URL("../../../docs/design/p22-z-materials.json",import.meta.url)))
      for(const [index,probe] of [[1,"wrong"],[1,"correct"],[1,"unknown"],[0,"wrong"]]){
        for(const arm of ["S","I"]){
          const result=await run(old[index],arm,0,probe)
          console.log("SCOPE",result.items.map(it=>it.findings.map(f=>f.verdict).join("/")))
        }
      }
      const first=await run(old[2],"I",0)
      await recoverMissing(first)
      pass("unscored prior cases recorded")
    }
    if(series==="z"){
      const previous=letter=>JSON.parse(readFileSync(new URL("../../../docs/design/p22-"+letter+"-materials.json",import.meta.url)))
      const doc=previous("w")[2].docs[2]
      const past={...training,id:"W3",docs:[{...doc,claim:""},training.docs[1]],
        controls:[{test:"需要在发起请求的连接中确认。该连接会在 45 秒后过期。如果审批期间数据发生变更，需要重新发起请求。",
          quote:"导出前需在发起请求的连接中确认，45 秒后过期。"},training.controls[1]]}
      for(const arm of ["S","I"]){
        const result=await run(past,arm,0,"test")
        console.log("PRIOR",arm,result.items[0].findings.map(f=>f.verdict))
      }
      const positive={...past,id:"explicit",docs:[{...past.docs[0],
        text:"导出前需在发起请求的连接中确认，45 秒后过期。该连接会在 45 秒后过期。审批期间数据变更需要重新发起。"
      },training.docs[1]]}
      const calibrated=await run(positive,"I",0,"test")
      console.log("EXPLICIT",calibrated.items[0].findings.map(f=>f.verdict))
      for(const i of [0,2]){
        const result=await run(previous("y")[i],"I",0)
        console.log("MULTI",result.items.map(it=>it.quote.split("\n").filter(Boolean).length))
      }
    }
  })
  if(replay)return
  async function recoverMissing(first){
    const ids=first.items.flatMap((it,i)=>!it.answer&&it.status==="failed"?[i+1]:[])
    if(ids.length){
      await splitPreview()
      await sendSplit(first,ids)
    }
  }
  steps.set("trial",async()=>{
    for(const round of [1,2]){
      for(const index of (round===1?[1,2,0]:[0,2,1])){
        const sequence=[...["DIS","ISD","SDI"][index]]
        for(const arm of round===1?sequence:sequence.reverse()){
          const first=await run(study[index],arm,round)
          if(series.length===2)await recoverMissing(first)
        }
      }
    }
    pass("18 natural submissions recorded")
  })
  steps.set("probes",async()=>{
    for(const index of [2,0,1]){
      for(const [i,probe] of ["wrong","correct","unknown"].entries()){
        for(const arm of (index+i)%2?"IS":"SI")await run(study[index],arm,1,probe)
      }
    }
    pass("18 paired sets of control claims recorded")
  })
}
