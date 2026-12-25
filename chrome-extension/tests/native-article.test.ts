import test from "node:test"
import assert from "node:assert/strict"
import { articleOrigin } from "../src/background/native-article"
import { withToolConnection } from "../src/background/native-browser-guard"
import { browserSiteTarget } from "../src/background/browser-site-target"
import { BrowserBridge } from "../src/background/browser-bridge"
import { TaskTabs } from "../src/background/task-tabs"
import { forgetBrowserDocument } from "../src/background/browser-site-target"

const source = "https://developer.mozilla.org/en-US/docs/Web/API/Window"
const url = "https://doc.rust-lang.org/book/ch01-01-installation.html"

test("the real creation callback keeps its claim through review and only rolls back the unchanged untouched background tab", async () => {
  const previous = (globalThis as any).chrome
  try {
    for (const scenario of ["verified","clean","edited","redirect","adopted","loading","lost","moved","reloaded","capturing","pinned","late-active","late-pinned","late-url"]) {
      const tab:any={id:17,windowId:1,url,active:false,status:"complete",pinned:scenario==="pinned"}
      const owner={thread_id:"one",execution_id:"a".repeat(36)}
      let reads=0, active=true, inspected=0, closed=0, reviewed=0, token=""
      const claims=new TaskTabs({
        tab:async()=>{
          if (++reads===3) {
            if (scenario==="late-active") tab.active=true
            if (scenario==="late-pinned") tab.pinned=true
            if (scenario==="late-url") tab.url+="#changed"
          }
          return {...tab}
        },remove:async()=>{closed++},busy:()=>false,
        edited:async()=>{inspected++;if(scenario==="reloaded") forgetBrowserDocument(tab.id);return scenario==="edited"},
        captureGuard:async()=>scenario==="capturing"?{active:true,surface:"browser",tabId:tab.id}:undefined,
      })
      const record=claims.created.bind(claims)
      claims.created=(id,task)=>token=record(id,task)
      const noop=()=>{}
      ;(globalThis as any).chrome={debugger:{onDetach:{addListener:noop}},
        tabs:{onActivated:{addListener:noop,removeListener:noop},get:async()=>({...tab}),create:async()=>({...tab})},
        storage:{local:{get:async()=>({})}}}
      const bridge=new BrowserBridge() as any
      bridge.taskTabs=claims
      bridge.waitForTabLoad=async()=>{if(scenario==="redirect")tab.url+="?private"}
      const result=await bridge.createTab({url,active:false,wait_for_load:true},owner,{native:true,current:()=>active},
        {windowId:1,review:async(id:number)=>{
          reviewed++
          assert.equal(id,17)
          assert.ok(claims.owns(id,token,owner))
          if(scenario==="adopted") claims.adopt(id)
          if(scenario==="loading") tab.status="loading"
          if(scenario==="lost") active=false
          if(scenario==="moved") tab.windowId=99
          return scenario==="verified" || scenario==="adopted"
        }})
      assert.equal(result.success,scenario==="verified",scenario)
      assert.equal(reviewed,scenario==="redirect"?0:1,scenario)
      assert.equal(closed,scenario==="clean"?1:0,scenario)
      assert.equal(inspected,["clean","edited","capturing","reloaded","late-active","late-pinned","late-url"].includes(scenario)?1:0,scenario)
      if (!result.success) {
        assert.equal(result.error, scenario==="clean"?"TASK_TAB_ROLLED_BACK":"TASK_TAB_RETAINED")
        assert.equal(result.tab_id, 17, `R24-P1-02 / R24-P2-02: ${scenario} must carry physical tab_id`)
      }
      assert.ok(!JSON.stringify(result).includes("private"))
      assert.equal(claims.owns(tab.id,token,owner),false)
      // A retained article remains tracked as user-owned until onRemoved.
      const late=await claims.close(tab.id,{token,navigation_key:"0".repeat(64),automatic:true},owner)
      assert.equal(late.success,false)
      if (!late.success) assert.equal(late.data.reason,scenario==="clean"?"NOT_OWNED":"USER_OR_OTHER_TASK_ADOPTED")
    }
  } finally { (globalThis as any).chrome=previous }
})

test("public article URLs match exact HTTPS documentation routes without credentials, ports or alternate spellings", () => {
  for (const valid of [source, url, "https://docs.python.org/3/library/asyncio.html",
    "https://developer.mozilla.org/zh-CN/docs/Web/JavaScript/Reference/Global_Objects/Promise"]) {
    assert.equal(articleOrigin(valid), new URL(valid).origin)
  }
  for (const value of [null, url + "#", url + "?", url + "\n", url + "/..", url + "%00", url.replace("https", "http"),
    url.replace("book", "redirect"), url.replace("book", "book/.."), url.replace("book", "%62ook"),
    ...["u@doc.rust-lang.org", "doc.rust-lang.org:443", "doc.rust-lang.org:8443", "127.0.0.1","[::1]",
      "doc.rust-lang.org.", "doc.rust-lang.org.private", "internal", "localhost"].map(host=>url.replace("doc.rust-lang.org",host))]) {
    assert.equal(articleOrigin(value), undefined)
  }
})

test("a background article needs a live active source and a fresh isolated anchor, and never returns a task grant", async () => {
  const previous = (globalThis as any).chrome
  try {
    for (const scenario of ["pass","missing","same","extra","inactive","changed","restored","rejected","offline",
      "wrong-window","redirect","loading","adopted","lost","rollback"]) {
      let current = true, creations = 0
      const tab = {id:3, windowId:1, url:source, active:scenario !== "inactive", status:"complete"}
      const destination = {id:7, windowId:scenario==="wrong-window"?2:1, url:scenario==="redirect"?url+"?private":url,
        status:scenario==="loading"?"loading":"complete", active:scenario==="adopted"}
      ;(globalThis as any).chrome = {tabs:{get:async (id:number)=> id===3?tab:destination},
        windows:{getLastFocused:async()=>({type:"normal",id:1,state:"normal"})}}
      const connection = {current:()=>current,native:true,navigationKey:(await browserSiteTarget(3, source))!.navigation_key}
      const params = {tabId:3,snapshot_id:"private",element_id:1,open_article:true,
        target_url:scenario==="same"?source:url,...(scenario==="extra"?{url}: {})}
      const result = await withToolConnection(connection,"navigate",params,async()=>{
        if (scenario==="changed") tab.url += "?new"
        if (scenario==="restored") tab.active=false
        if (scenario==="offline") current=false
        return {success:scenario!=="rejected", data:{locator_kind:"snapshot",reviewed_article:scenario==="missing"?undefined:url}}
      }, undefined, async (address, windowId,review)=>{
        assert.equal(address,url)
        assert.equal(windowId,1)
        creations++
        if (scenario==="rollback") return {success:false,error:"TASK_TAB_ROLLED_BACK",tab_id:7}
        if (scenario==="lost") current=false
        if (!await review(7)) return {success:false,error:"TASK_TAB_RETAINED",tab_id:7}
        return {success:true,data:{id:7,url,task_tab:"private",title:"private"}}
      })
      assert.equal(result.success,scenario==="pass",scenario)
      assert.ok(!JSON.stringify(result).includes("private"))
      if (scenario==="rollback") {
        assert.equal(result.error,"TASK_TAB_ROLLED_BACK")
        assert.equal(result.tab_id, 7)
      }
      if (["wrong-window","redirect","loading","adopted","lost"].includes(scenario)) {
        assert.equal(result.error,"TASK_TAB_RETAINED")
        assert.equal(result.tab_id, 7)
      }
      if (scenario==="rejected") assert.equal(result.error,"TASK_TAB_NOT_STARTED")
      assert.equal(creations, ["pass","wrong-window","redirect","loading","adopted","lost","rollback"].includes(scenario)?1:0,scenario)
    }
  } finally { (globalThis as any).chrome=previous }
})
