import assert from "node:assert/strict"
import test from "node:test"
import { createElement } from "react"
import { renderToStaticMarkup } from "react-dom/server"
import { TaskWindows } from "../src/background/task-windows"
import { browserSiteTarget } from "../src/background/browser-site-target"
import { adoptDraft, canRequestWindow, refersToCurrentPage, restoreDraft, taskWindowIssue } from "../src/utils/web-request"
import { WebTarget } from "../src/sidepanel/components/WebTarget"
import { buildChatWireFrame } from "../src/sidepanel/utils/draft-provenance"
import { confirmationNotice } from "../src/background/computer-task-mirror"
import type { SecurityConfirmationRequest } from "../src/sidepanel/types"

test("only explicit destinations can be sent to a task window, current pages do not include comparisons",()=>{
  assert.ok(canRequestWindow("帮我打开 https://example.com/doc，读取正文"))
  assert.ok(canRequestWindow("打开 GitHub"))
  assert.ok(!canRequestWindow("怎么打开 GitHub"))
  assert.ok(!canRequestWindow("总结当前网页"))
  assert.ok(refersToCurrentPage("点击当前网页的按钮"))
  assert.ok(!refersToCurrentPage("比较当前网页和其他网页"))
  assert.ok(!refersToCurrentPage("写个摘要"))
  for (const message of ["列出当前网页所有链接","点击当前网页的其他选项","对比当前网页每个商品的价格",
      "查看当前网页全部 GitHub 链接","总结当前网页各个分类","compare this_page with its previous status"]) {
    assert.ok(refersToCurrentPage(message),message)
    assert.ok(!canRequestWindow(message),message)
  }
})

test("the panel offers a background window before input and keeps the opt-out after incompatible edits",()=>{
  const panel = (selected:boolean,opening:boolean,issue?:string) => renderToStaticMarkup(createElement(WebTarget,{
    thread:null,busy:false,opening,current:false,matching:false,selected,select:()=>{},issue,
  }))
  const empty = panel(false,true)
  assert.match(empty,/data-testid="browser-window"/)
  assert.match(empty,/后台窗口/)
  assert.doesNotMatch(empty,/checked/)
  const selected = panel(true,false,"请给出打开地址")
  assert.match(selected,/checked/)
  assert.match(selected,/共享登录/)
  assert.match(selected,/停止后续操作/)
  assert.match(selected,/请给出打开地址/)
  assert.equal(panel(false,false),"")
})

test("background mode requires a supported open command and never rewrites it",()=>{
  const command = "帮我打开 https://example.com/doc，点击 Apply，然后读取结果"
  const ready = {supported:true,canUseTaskWindow:true,busy:false,files:false,regular:true}
  for (const text of [command,"打开 GitHub","打开 example.com","打开这个网址：https://example.com","visit https://example.org/"]) {
    assert.equal(taskWindowIssue(ready,text),undefined,text)
  }
  for (const text of ["","点击当前网页","打开网页，说明 GitHub","打开 report.pdf","打开 http://example.com",
    "打开 https://example.com/?token=123","打开 https://a.local/","打开 https://example.com/，再打开 https://example.org/",
    "打开 https://example.com/\n然后读取结果","打开 https://example.com/，总结当前网页"]) {
    assert.match(taskWindowIssue(ready,text) ?? "",/打开 https:/,text)
  }
  for (const changes of [{supported:false},{canUseTaskWindow:false},{busy:true},{files:true},{regular:false}]) {
    assert.match(taskWindowIssue({...ready,...changes},command) ?? "",/取消后台窗口/)
  }
  const frame = buildChatWireFrame({threadId:"A",message:command,taskWindow:true},"m1")
  assert.equal(frame.message,command)
  assert.ok("browser_task_window" in frame && frame.browser_task_window)
  assert.ok(!("browser_source" in frame))
  assert.ok(!("browser_task_window" in buildChatWireFrame({threadId:"B",message:command},"m2")))
})

test("a first-thread draft survives activation, failed send and a thread switch without clobbering new edits",()=>{
  const text="打开 GitHub"
  const owned=adoptDraft(new Map([[null,text]]),"first")
  assert.equal(owned.get("first"),text)
  assert.equal(owned.has(null),false)
  assert.ok(canRequestWindow(owned.get("first")!))
  const afterSend = new Map(owned)
  afterSend.delete("first")
  afterSend.set("other","unrelated")
  const restored=restoreDraft(afterSend,"first",text)
  assert.equal(restored.get("first"),text)
  assert.equal(restored.get("other"),"unrelated")
  assert.equal(restoreDraft(restored,"first","stale").get("first"),text)
})

test("task-window notice is passive and carries no preview or approval code",()=>{
  const notice=confirmationNotice({browser_task_window:true,confirmation_id:"c1",
    nonce_challenge:"ABCDEF",tool_name:"click",thread_id:"thread",full_preview:"synthetic private"} as SecurityConfirmationRequest)
  assert.ok(notice.browser_task_window && notice.cockpit_only)
  assert.doesNotMatch(JSON.stringify(notice), /synthetic|ABCDEF/)
})

function event<T extends unknown[]>() {
  const listeners = new Set<(...args:T)=>void>()
  return {
    addListener(fn:(...args:T)=>void){ listeners.add(fn) },
    removeListener(fn:(...args:T)=>void){ listeners.delete(fn) },
    emit(...args:T){ for(const fn of listeners) fn(...args) },
  }
}

test("task page is active only inside its own unfocused window and has no silent fallback or auto close",async()=>{
  const before = (globalThis as any).chrome
  const url="https://example.com/guide", owner={thread_id:"A",execution_id:crypto.randomUUID()}
  try {
    for (const scenario of ["adopt","manual","close","focus-during-open","redirect","transfer","offline","complete","reload"]) {
      const onFocusChanged = event<[number]>()
      const onActivated = event<[{tabId:number;windowId:number}]>()
      const onRemoved = event<[number]>()
      const onUpdated = event<[number,{status:string}]>()
      const expected = {id:123,url,active:true,windowId:88,status:"complete"}
      let focused=false, active=true, aborts=0
      const tab={...expected}
      ;(globalThis as any).chrome={
        tabs:{get:async()=>tab,onActivated,onRemoved,onUpdated,onDetached:event()},
        scripting:{executeScript:async()=>[{frameId:0,documentId:"doc",result:true}]},
        windows:{onFocusChanged,
          async create(options:object){
            assert.deepEqual(options,{url,focused:false,type:"normal"})
            if (scenario==="focus-during-open") onFocusChanged.emit(88)
            return {id:88,focused:false,type:"normal",tabs:[tab]}
          },
          async get(){return {id:88,focused}},
          async update(id:number,change:object){
            assert.equal(id,88)
            assert.deepEqual(change,{focused:true})
            assert.equal(aborts,1)
            focused=true
          },
        },
      }
      const windows=new TaskWindows()
      windows.listen((_,abort)=>{if(abort) aborts++})
      const result=await windows.open(url,owner,()=>active,async()=>{
        if(scenario==="redirect") tab.url=url+"?private"
      })
      if(scenario==="focus-during-open"||scenario==="redirect"){
        assert.ok(!result.success)
        assert.ok(!JSON.stringify(result).includes("private"))
        assert.equal(windows.state("A"),scenario==="redirect"?"retained":"idle")
        continue
      }
      assert.ok(result.success)
      assert.equal(windows.state("A"),"running")
      const key=(await browserSiteTarget(123,url))!.navigation_key
      const scope={current:()=>active,native:true,navigationKey:key,boundWindow:true}
      assert.ok(!await windows.bind(123,"click",{...owner,thread_id:"B"},scope))
      assert.ok(!await windows.bind(123,"click",{...owner,execution_id:crypto.randomUUID()},scope))
      assert.ok(!await windows.bind(123,"get_page_text",owner,{...scope,outbound:true}))
      assert.ok(!await windows.bind(123,"close_tab",owner,scope))
      assert.ok(!await windows.bind(123,"screenshot",owner,scope))
      const granted=await windows.bind(123,"click",owner,scope)
      assert.ok(granted?.current() && granted.background)
      switch(scenario) {
        case "adopt": onFocusChanged.emit(88);break
        case "manual": assert.ok(await windows.takeover("A"));assert.ok(focused);break
        case "close": onRemoved.emit(123);break
        case "reload": onUpdated.emit(123,{status:"loading"});break
        case "transfer": onActivated.emit({tabId:456,windowId:88});break
        case "offline": active=false;windows.disconnect();break
        case "complete": windows.finish("A");break
      }
      assert.ok(!granted?.current())
      assert.equal(aborts,scenario==="offline"||scenario==="complete"?0:1)
      assert.notStrictEqual((await browserSiteTarget(123,url))!.navigation_key,key)
      assert.equal(windows.state("A"),scenario==="complete"||scenario==="reload"?"retained":
        scenario==="adopt"||scenario==="manual"?"handoff":"idle")
      if (scenario==="reload") {
        assert.ok(await windows.takeover("A"))
        assert.equal(aborts,1)
      }
    }
  } finally { (globalThis as any).chrome=before }
})

test("only explicit handoff of the exact active task document permits one fresh read after authentication",async()=>{
  const before = (globalThis as any).chrome
  const url = "https://example.com/start", owner={thread_id:"A",execution_id:crypto.randomUUID()}
  const tab = {id:52,url,windowId:8,active:true,status:"complete"}
  const onFocusChanged = event<[number]>()
  const onUpdated = event<[number,{status:string}]>()
  const onRemoved = event<[number]>()
  let focused=false, connected=true, ready=true
  const windows = new TaskWindows()
  const sent:Record<string,unknown>[] = []
  const send = (frame:Record<string,unknown>) => !!sent.push(frame)
  const hint = async()=>({context_tab_id:52,pin:(await browserSiteTarget(52,tab.url))!.navigation_key})
  try {
    ;(globalThis as any).chrome = {
      tabs:{get:async()=>({...tab}),onActivated:event(),onRemoved,onUpdated,onDetached:event()},
      windows:{onFocusChanged,create:async()=>({id:8,focused:false,type:"normal",tabs:[tab]}),
        get:async()=>({id:8,focused,type:"normal"}),update:async()=>{focused=true}},
      scripting:{executeScript:async()=>[{frameId:0,documentId:"doc",result:ready}]},
    }
    windows.listen(()=>{})
    const open = async()=>{
      tab.url=url
      focused=false
      await windows.open(url,owner,()=>connected,async()=>{ tab.url="https://login.example.org/auth" })
      assert.equal(windows.state("A"),"retained")
      assert.ok(await windows.takeover("A"))
      assert.equal(windows.state("A"),"handoff")
      return windows.handoff("A")!.id
    }
    const id=await open()
    const read=()=>windows.verifyHandoff("A",id,null,hint,send)
    assert.ok(!(await read()).ok,"redirect still on login domain")
    tab.url="https://example.com/result?session=private#secret"
    ready=false
    assert.ok(!(await read()).ok,"authentication still required")
    ready=true
    assert.ok(!(await windows.verifyHandoff("B",id,null,hint,send)).ok)
    assert.ok(!(await windows.verifyHandoff("A",id,null,async()=>({...await hint(),context_tab_id:999}),send)).ok)
    assert.ok(!(await windows.verifyHandoff("A",id,null,async()=>({...await hint(),pin:""}),send)).ok)
    assert.ok(!(await windows.verifyHandoff("A",id,null,async()=>{
      const prior=await hint()
      onUpdated.emit(52,{status:"loading"})
      return prior
    },send)).ok)
    let probes=0
    assert.ok(!(await windows.verifyHandoff("A",id,null,async()=>{
      const prior=await hint()
      if (++probes===2) onUpdated.emit(52,{status:"loading"})
      return prior
    },send)).ok,"reload after checking authentication invalidates even the same address")
    assert.equal(probes,2)
    assert.equal(sent.length,0)
    assert.equal((await Promise.all([read(),read()])).filter(x=>x.ok).length,1)
    assert.equal(sent.length,1)
    assert.equal(sent[0].browser_source,(await hint()).pin)
    assert.equal(sent[0].browser_handoff,true)
    assert.equal(sent[0].type,"chat.create")
    assert.equal(sent[0].thread_id,"A")
    assert.match(String(sent[0].message),/^读取当前网页/)
    assert.doesNotMatch(JSON.stringify(sent),/example|private|secret|点击|填写|提交|task_window/)
    assert.equal(windows.state("A"),"idle")
    const newer=await open()
    assert.ok(!(await read()).ok,"old handoff cannot claim another task")
    onRemoved.emit(52)
    assert.ok(!(await windows.verifyHandoff("A",newer,null,hint,send)).ok)
    const finished=await open()
    windows.finish("A",true)
    assert.ok(!(await windows.verifyHandoff("A",finished,null,hint,send)).ok)
    const interrupted=await open()
    connected=false
    assert.ok(!(await windows.verifyHandoff("A",interrupted,null,hint,send)).ok)
    assert.equal(sent.length,1)
  } finally { (globalThis as any).chrome=before }
})
