import assert from "node:assert/strict"
import test from "node:test"
import { TaskWindows } from "../src/background/task-windows"
import { browserSiteTarget } from "../src/background/browser-site-target"
import { adoptDraft, canRequestWindow, refersToCurrentPage, restoreDraft } from "../src/utils/web-request"
import { confirmationNotice } from "../src/background/computer-task-mirror"
import type { SecurityConfirmationRequest } from "../src/sidepanel/types"

test("only explicit destinations offer a task window, current pages do not include comparisons",()=>{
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
      assert.equal(windows.state("A"),scenario==="complete"||scenario==="reload"?"retained":"idle")
      if (scenario==="reload") {
        assert.ok(await windows.takeover("A"))
        assert.equal(aborts,1)
      }
    }
  } finally { (globalThis as any).chrome=before }
})
