// --installed --brief-delivery --delivery-03 --test-copy --windows-04
// paste, open, windows, quit. Uses the same temporary Chrome profile, desktop
// conversation and local receiver in two real windows. No direct extension RPC.
import assert from "node:assert/strict"
import {wait} from "./installed-chrome-pipe.mjs"

async function secondWindow({pipe,page,dom,pass}) {
  const {send,attach,read,click,targets}=pipe
  const base=await dom("location.origin")+"/"
  const existing=(await targets()).filter(t=>t.url===base+"sidepanel.html")
  assert.equal(existing.length,1)
  const win=async targetId=>(await send("Browser.getWindowForTarget",{targetId})).windowId
  const second=await send("Target.createTarget",{url:page.url,newWindow:true})
  const id=await win(second.targetId)
  assert.notEqual(id,await win(page.targetId))
  await send("Target.activateTarget",second)
  const popup=await send("Target.createTarget",{url:base+"popup.html"})
  assert.equal(await win(popup.targetId),id)
  await click(await attach(popup.targetId),"打开侧边栏")
  const other=await wait("second Chrome side panel",async()=>(await targets()).find(t=>
    t.url===base+"sidepanel.html" && t.targetId!==existing[0].targetId))
  const panel=await attach(other.targetId)
  const view=expr=>read(panel,expr)
  const tap=selector=>click(panel,selector,true)
  const visible=selector=>view("!!document.querySelector("+JSON.stringify(selector)+")?.offsetWidth")
  await send("Target.activateTarget",second)
  await wait("connected second side panel",()=>visible("textarea:enabled"),15000)
  const chat=()=>view('document.querySelector(".cm-chat-content")?.innerText.includes("交付验收")')
  if(!await chat()){
    if(!await visible(".cm-history-panel")){
      if(await visible(".cm-thread-manager-trigger"))await tap(".cm-thread-manager-trigger")
      else {
        if(!await visible("[data-open-thread-manager]"))await tap(".cm-navigation-toggle")
        await tap("[data-open-thread-manager]")
      }
    }
    const search='.cm-history-panel input[aria-label="搜索线程"]'
    await tap(search)
    await send("Input.insertText",{text:"交付验收"},panel)
    const row=".cm-history-panel .cm-thread-open"
    const exact=row+'[title*="交付验收"]'
    await tap(await wait("QA delivery thread",async()=>await visible(exact)?exact:
      await view('document.querySelectorAll(".cm-history-panel .cm-thread-open").length===1') && row,12000))
    await wait("same chat in second side panel",chat,12000)
  }
  assert(await dom("!document.hidden") && await view("!document.hidden"))
  pass("two visible production side panels in different Chrome windows, one pairing")
  return {pipe,page:second,panel,dom:view,tap,visible}
}

export async function revokeProfile(context,{briefPanel,start,finished}) {
  const a=controls(context,briefPanel)
  const test={id:"remove-profile",goal:"逐份写出时间。",docs:[
    {title:"工作日",text:"周二上午开放。",question:"何时开放？",claim:""},
    {title:"周末",text:"周日全天开放。",question:"何时开放？",claim:""}
  ]}
  await a.preview(test,"S")
  assert((await a.attr("dispatch","innerText")).includes("fixture-light"))
  const b=controls(await secondWindow(context),briefPanel)
  await b.profile(true)
  await a.focus()
  // Authorization is no longer valid. No receiver request is expected.
  await a.click("start")
  await wait("approval invalidated",()=>a.seen("error"))
  assert(!await a.seen("state") && !await a.seen("start"))
  await context.pipe.click(context.panel,"刷新交付状态")
  await wait("model unavailable",async()=> (await a.attr("model-0","innerText"))?.includes("已不可用"))
  assert.equal(await a.attr("text-0","value"),test.docs[0].text)
  assert.deepEqual(context.outcomes,["ready"])
  context.pass("removing the only QA secondary profile in B invalidates A before send, preserves the input and never falls back")
  const next={...test,id:"new-profile",docs:test.docs.slice(0,1)}
  await a.preview(next,"A")
  await start(next,"A",0)
  const result=await finished()
  assert.equal(result.calls.length,1)
  assert.equal(result.items[0].answer,next.docs[0].text)
  context.pass("newly authorized default delivery after profile removal")
}

function controls(ctx,briefPanel) {
  const panel=briefPanel({...ctx,steps:new Map()})
  const {click,fill,attr,seen}=panel
  const focus=()=>ctx.pipe.send("Target.activateTarget",{targetId:ctx.page.targetId})
  const current=()=>attr("state","dataset.runId")
  async function plan(index,text){
    await focus()
    if(text===null)await click("withdraw-"+index)
    else {
      await click("replace-"+index)
      await fill("revision-text",text)
      await click("revision-preview")
    }
    await wait("revision preview",async()=>await seen("revision-plan")||await seen("error"))
    assert.equal(await attr("revision-plan","dataset.action"),text===null?"withdraw":"replace")
    assert(await seen("revision-confirm"))
  }
  async function saved(version,status){
    await wait("source 2 version "+version+" "+status,async()=>
      await attr("item-1","dataset.version")===String(version) &&
      await attr("item-1","dataset.status")===status && await attr("state","dataset.running")==="false",15000)
  }
  async function copy(){
    await focus()
    await click("copy")
    await wait("native copy",async()=>(await attr("state","innerText"))?.includes("已复制"))
  }
  return {...panel,focus,current,plan,saved,copy}
}

export async function runBriefWindows(context,{briefPanel,start,finished,state,job}) {
  assert(process.argv.includes("--test-copy") && process.argv.includes("--delivery-03") &&
    !process.argv.includes("--real-brief"))
  const {pipe,panel,pass}=context
  const a=controls(context,briefPanel)
  const spec={id:"two-windows",goal:"逐份列出需要执行的动作。",docs:[
    {title:"会议",text:"由值班人登记。",question:"谁登记？",claim:""},
    {title:"网页二签收单",text:"先由专员签收蓝联。",question:"如何处理蓝联？",claim:"专员须签收。"},
    {title:"网页一",text:"原件交档案室。",question:"原件交到哪里？",claim:""}
  ]}
  const first=spec.docs[1].text, replacement="由专员签收黄联。", stale="改由现场人员签收红联。"
  await a.preview(spec,"P")
  await start(spec,"P",0)
  const initial=job()
  await wait("controlled delayed source",async()=>initial.finishLate && (await state()).items.filter(i=>i.status==="done").length===2)
  try {
    await a.click("stop-1")
    await a.saved(1,"stopped")
    assert.equal(initial.calls.length,3)
    await a.click("retry")
    await a.saved(1,"done")
    const before=await finished()
    assert.equal(before.items[1].answer,first)
    assert.deepEqual(initial.calls.slice(3).map(c=>[c.ids,c.checking]),[[[2],false],[[2],true]])
    const b=controls(await secondWindow(context),briefPanel)
    await b.open()
    await b.saved(1,"done")
    const original=await a.current()
    assert(original && await b.current()===original)
    await a.plan(1,stale)
    await b.plan(1,replacement)
    await a.focus()
    await a.click("revision-cancel")
    await wait("cancel only A",()=>a.seen("replace-1"))
    assert(await b.seen("revision-confirm") && (await b.attr("revision-plan","textContent")).includes(replacement))
    assert.equal(initial.calls.length,5)
    pass("two concurrent previews on the same source, cancellation in A leaves B ready, no dispatch")

    const draft="由夜班登记。"
    await a.plan(0,draft)
    await b.focus()
    spec.docs[1].text=replacement
    await b.click("revision-confirm")
    await b.saved(2,"done")
    await a.saved(2,"done")
    assert.notEqual(await a.current(),original)
    assert.equal(await a.current(),await b.current())
    assert.equal(await a.attr("revision-text","value"),draft)
    assert(!await a.seen("revision-confirm"))
    const changed=await finished()
    for(const i of [0,2])assert.deepEqual(changed.items[i],before.items[i])
    assert.equal(changed.items[1].answer,replacement)
    assert.deepEqual(initial.calls.slice(5).map(c=>[c.ids,c.checking]),[[[2],false],[[2],true]])
    pass("B replaced only source 2, A automatically refreshed and kept a sibling draft without its old approval")

    await a.focus()
    await a.click("revision-cancel")
    await a.copy()
    await a.plan(1,stale)
    await b.plan(1,null)
    assert(await a.seen("revision-confirm") && !await b.seen("replace-plan"))
    await b.click("revision-confirm")
    const excluded=[first,replacement,stale,spec.docs[1].title,spec.docs[1].question,spec.docs[1].claim,"旧请求"]
    async function withdrawn(view){
      await view.saved(3,"withdrawn")
      assert(!await view.seen("revision-confirm") && !await view.seen("revision-text") &&
        !await view.seen("replace-1") && !await view.seen("retry"))
      const content=await view.attr("state","textContent")
      assert(!excluded.some(s=>content.includes(s)))
      assert((await view.attr("history","textContent")).includes("已撤回"))
      for(const i of [0,2])assert.equal(await view.attr("answer-"+i,"innerText"),spec.docs[i].text)
      assert(await view.seen("copy"))
    }
    await withdrawn(a)
    await withdrawn(b)
    assert.equal(await a.current(),await b.current())
    pass("B withdrew source 2, A lost its preview, both histories lost the source text and title")
    initial.finishLate()
    await wait("old receipt released",()=>initial.calls.every(c=>c.end))
    await a.focus()
    await context.tap('.cm-context-panel button[aria-label="收起面板"]')
    await a.open()
    await withdrawn(a)
    assert.equal(initial.calls.length,7)
    assert(!initial.error)
    await a.copy()
    await b.focus()
    await b.click("clear")
    await b.click("confirm-clear")
    await wait("both panels left the old delivery",async()=>await b.seen("goal") && await a.seen("goal"))
    assert.equal(await b.attr("text-0","value"),spec.docs[0].text)
    assert.equal(await b.attr("text-1","value"),spec.docs[2].text)
    assert(!await b.seen("text-2"))
    await a.focus()
    assert.equal(await a.attr("goal","value"),"")
    await a.click("goal")
    await pipe.send("Input.dispatchKeyEvent",{type:"rawKeyDown",commands:["Paste"]},panel)
    const copied=await a.attr("goal","value")
    assert(!excluded.some(s=>copied.includes(s)) && copied.includes("2. 已撤回"))
    for(const i of [0,2])assert(copied.includes(spec.docs[i].text))
    pass("late reply did not restore withdrawn content on reopen, fresh clipboard paste and retained form contain only surviving materials")
  } finally {
    initial.finishLate()
  }
  const next={id:"next-window",goal:"核对开门时间。",docs:[
    {title:"次日",text:"明天九点开放。",question:"几点开放？",claim:""}
  ]}
  await a.preview(next,"A")
  assert.equal(initial.calls.length,7)
  await start(next,"A",0)
  const fresh=await finished()
  assert.equal(fresh.calls.length,1)
  assert.equal(fresh.items[0].status,"done")
  assert.equal(fresh.items[0].answer,next.docs[0].text)
  assert(!await a.seen("item-1"))
  pass("one new delivery in the same conversation, one request without old material")
}
