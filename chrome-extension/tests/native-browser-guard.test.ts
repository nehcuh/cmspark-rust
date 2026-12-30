import test from "node:test"
import assert from "node:assert/strict"
import {browserSiteTarget, forgetBrowserDocument} from "../src/background/browser-site-target"
import {nativeNavigationSignal, runConnectedTool, withToolConnection} from "../src/background/native-browser-guard"
import {BrowserBridge} from "../src/background/browser-bridge"

const original = {id:41,url:"https://fixture.test/page?secret=1#private",title:"Fixture",active:true}
const connection = {current:()=>true,native:true}

test("native listing protects URLs and read evidence checks the same Chrome target before and after", async () => {
  const previous = (globalThis as any).chrome
  let tab: any = original
  ;(globalThis as any).chrome = {tabs:{get:async()=>tab, query:async()=>[
    original, {...original,id:42,url:"https://user:pw@fixture.test/"}, {...original,id:43,incognito:true},
    {...original,id:44,url:"chrome://settings"}, {...original,id:45,pendingUrl:"https://changed.test"},
  ]}}
  try {
    let count = 0
    const run = async () => {count++; return {success:true,data:"secret readout"}}
    const read = async (key:unknown) => withToolConnection({...connection,navigationKey:key},"get_page_text",{tabId:41},run)
    const listing = await withToolConnection(connection,"list_tabs",{},run)
    assert.equal(listing.data.length,1)
    assert.ok(!JSON.stringify(listing).includes("secret") && !JSON.stringify(listing).includes("private"))
    const key = listing.data[0].navigation_key
    assert.match(key,/^[a-f0-9]{64}$/)
    for(const invalid of [undefined,42,"","0".repeat(64),key+"a"]) assert.equal((await read(invalid)).success,false)
    for(tab of [{...original,url:"https://fixture.test/page?secret=1#new"}, {...original,url:"https://fixture.test/page?secret=2#private"},
      {...original,url:"https://other.test/page"}, {...original,id:42}, {...original,incognito:true}, {...original,pendingUrl:"https://other.test/"}]) {
      assert.equal((await read(key)).success,false)
    }
    assert.equal(count,0)
    tab = original
    assert.equal((await read(key)).success,true)
    assert.equal(count,1)
    const stale = await withToolConnection({...connection,navigationKey:key},"get_page_text",{tabId:41},async () => {
      tab = {...original,url:"https://other.test/page"}
      return run()
    })
    assert.equal(stale.success,false)
    assert.ok(!JSON.stringify(stale).includes("secret"))
    assert.equal(count,2)
  } finally { (globalThis as any).chrome = previous }
})

test("same-URL reload during the final tab lookup blocks both reading and delivering a stale result", async () => {
  const previous = (globalThis as any).chrome
  try {
    for (const reloadAt of [2,4]) {
      const site = await browserSiteTarget(original.id,original.url)
      if (!site) throw new Error("test page target unavailable")
      let calls = 0, reads = 0
      ;(globalThis as any).chrome = {tabs:{get:async () => {
        if (++calls === reloadAt) forgetBrowserDocument(original.id)
        return original
      }}}
      const result = await withToolConnection({...connection,navigationKey:site.navigation_key},
        "get_page_text",{tabId:original.id},async () => {
          reads++
          return {success:true,data:{text:"private result"}}
        })
      assert.equal(result.success,false)
      assert.equal(reads,reloadAt === 2 ? 0 : 1)
      assert.equal(result.data,undefined)
    }
  } finally { (globalThis as any).chrome = previous }
})

test("checking the foreground tab cannot revive a replaced document at the same address", async () => {
  const previous = (globalThis as any).chrome
  const tab = {...original,windowId:7}
  try {
    for (const reloadAt of [1,2]) {
      const site = await browserSiteTarget(tab.id,tab.url)
      if (!site) throw new Error("test page target unavailable")
      let checks = 0, reads = 0
      ;(globalThis as any).chrome = {
        windows:{getLastFocused:async()=>({id:7,type:"normal",state:"normal"})},
        tabs:{get:async()=>tab,query:async()=>{
          if (++checks === reloadAt) forgetBrowserDocument(tab.id)
          return [tab]
        }},
      }
      const result = await withToolConnection({...connection,navigationKey:site.navigation_key},
        "get_page_text",{tabId:tab.id,current_only:true},async () => {
          reads++
          return {success:true,data:{text:"private result"}}
        })
      assert.equal(result.success,false)
      assert.equal(reads,reloadAt === 1 ? 0 : 1)
      assert.equal(result.data,undefined)
    }
  } finally { (globalThis as any).chrome = previous }
})

test("queued browser work checks target after waiting, before browser events", async () => {
  const previous = (globalThis as any).chrome
  let tab = original, events = 0
  ;(globalThis as any).chrome = {debugger:{onDetach:{addListener(){}},attach:async()=>{events++}},
    tabs:{query:async()=>[tab],get:async()=>tab},storage:{local:{get:async()=>({})}}}
  let release!:()=>void
  try {
    const bridge = new BrowserBridge()
    const listing = await bridge.execute("list_tabs",{},undefined,undefined,connection)
    const queue = (bridge as any).tabQueue
    const gate = new Promise<void>(resolve => { release = resolve })
    const held = queue.run(41, () => gate)
    let queued!: () => void
    const enqueued = new Promise<void>(resolve => { queued = resolve })
    const run = queue.run.bind(queue)
    queue.run = (id:number, fn:any) => { const task=run(id,fn); queued(); return task }
    const pending = bridge.execute("press_key",{tabId:41,key:"PageDown"},undefined,undefined,
      {...connection,navigationKey:listing.data[0].navigation_key})
    await enqueued
    tab = {...original,url:"https://other.test/"}
    release()
    await held
    const result = await pending
    assert.equal(result.success,false)
    assert.equal(result.error,"SITE_TARGET_UNAVAILABLE")
    assert.equal(events,0)
  } finally { release?.(); (globalThis as any).chrome = previous }
})

test("a dropped authenticated socket cannot pass a pending page response, exception or log detail to its successor",async()=>{
  for (const fail of [false,true]) {
    let active = true
    const wire:object[] = [], log:unknown[] = []
    const client = {desktopBrowserConnectionCurrent:()=>()=>active, isNativeDesktop:()=>true,
      send(value:object){wire.push(value);return true}}
    const bridge = {execute:async()=>{
      active=false
      if(fail) throw Error("private")
      return {success:true,data:"private"}
    }}
    await runConnectedTool(client,bridge,{tool_name:"get_page_text",tool_call_id:"s"},(...args)=>log.push(args))
    assert.equal(wire.length,0)
    assert.ok(!JSON.stringify(log).includes("private"))
  }
})

test("native scope refuses legacy selectors, URL overrides, key modifiers and mixed axis scrolling", async () => {
  const previous = (globalThis as any).chrome
  ;(globalThis as any).chrome = {tabs:{get:async()=>original,query:async()=>[original]}}
  try {
    let calls=0
    const run=async()=>{calls++; return {success:true}}
    const listing=await withToolConnection(connection,"list_tabs",{},run)
    const scope={...connection,navigationKey:listing.data[0].navigation_key}
    assert.equal(listing.data[0].horizontal_scroll,false)
    for (const [name, args] of [
      ["click",{text:"Save"}], ["type",{selector:"input",value:"value"}],
      ["navigate",{url:"https://other.test/"}], ["press_key",{key:"PageDown",shiftKey:true}],
      ["press_key",{key:"PageUp",code:"Enter"}], ["scroll",{deltaX:15,deltaY:0}],
      ["scroll",{deltaX:0}], ["scroll_to",{deltaX:1.2}], ["scroll",{deltaY:-1201}],
      ["get_page_text",{__enterprise_guard:{}}]
    ] as const) {
      const argsWithId={tabId:41,...args}
      assert.equal((await withToolConnection(scope,name,argsWithId,run)).success,false)
      assert.equal((await withToolConnection({...scope,native:false},name,argsWithId,run)).success,true)
    }
    assert.equal(calls,10)
  } finally { (globalThis as any).chrome=previous }
})

test("native horizontal scroll pins the document, refuses replacement and has no key fallback",async()=>{
  const previous=(globalThis as any).chrome
  let mode="ok",reads=0,actions=0,attached=0,active=true
  ;(globalThis as any).chrome={
    debugger:{onDetach:{addListener(){}},attach:async()=>{attached++}},
    tabs:{query:async()=>[original],get:async()=>original},storage:{local:{get:async()=>({})}},
    scripting:{executeScript:async ({target,world,args}:any)=>{
      assert.equal(world,"ISOLATED")
      if (target.frameIds) {
        reads++
        assert.deepEqual(target,{tabId:41,frameIds:[0]})
        if (mode==="disconnected") active=false
        return [{frameId:0,documentId:mode==="unbound"?undefined:"D",
          result:mode==="stale"?original.url+"x":original.url}]
      }
      assert.deepEqual(target,{tabId:41,documentIds:["D"]})
      assert.deepEqual(args,[original.url,250])
      actions++
      return [{frameId:0,documentId:mode==="replaced"?"E":"D",result:false}]
    }},
  }
  try {
    const bridge=new BrowserBridge()
    const listing=await bridge.execute("list_tabs",{},undefined,undefined,connection)
    assert.equal(listing.data[0].horizontal_scroll,true)
    const scope={native:true,current:()=>active,navigationKey:listing.data[0].navigation_key}
    for (mode of ["ok","unbound","stale","replaced","disconnected"]) {
      const result=await bridge.execute("scroll",{tabId:41,deltaX:250},undefined,undefined,scope)
      assert.equal(result.success,mode==="ok",mode)
      assert.ok(!JSON.stringify(result).includes("secret"))
      if (result.success) assert.deepEqual(result.data,{axis:"x",deltaRequested:250,moved:false})
    }
    assert.equal(reads,5)
    assert.equal(actions,2)
    assert.equal(attached,0)
  } finally { (globalThis as any).chrome=previous }
})

test("only a current source opens a native background homepage and its claim protects early adoption and redirects",async()=>{
  const previous=(globalThis as any).chrome
  let bridge!: BrowserBridge
  const activated=new Set<(v:{tabId:number})=>void>()
  const signal=()=>activated.forEach(cb=>cb({tabId:77}))
  const homepage={id:77,url:"https://fixture.test/",active:false,title:"secret title"}
  const owner={thread_id:"reviewed",execution_id:"11111111-1111-4111-8111-111111111111"}
  let mode="ok",created=0,removed=0
  ;(globalThis as any).chrome={
    debugger:{onDetach:{addListener(){}}},storage:{local:{get:async()=>({})}},
    scripting:{executeScript:async()=>[{frameId:0,result:{edited:false,child_frames:0}}]},
    tabs:{
      query:async()=>[original],
      get:async(id:number)=>id===41 ? (mode==="stale"?{...original,url:original.url+"x"}:original) :
        (mode==="redirect"?{...homepage,url:homepage.url+"?secret=1"}:homepage),
      onActivated:{addListener:(fn:any)=>activated.add(fn),removeListener:(fn:any)=>activated.delete(fn)},
      create:async()=>{created++; if(mode==="early") signal(); return homepage},
      remove:async(id:number)=>{assert.equal(id,77);assert.ok(bridge.removingTaskTab(id));removed++},
    },
  }
  try {
    bridge = new BrowserBridge()
    ;(bridge as any).waitForTabLoad=async()=>{if(mode==="loading") signal()}
    const listing=await bridge.execute("list_tabs",{},undefined,undefined,connection)
    const source={...connection,navigationKey:listing.data[0].navigation_key}
    const params={url:homepage.url,active:false,wait_for_load:true}
    const open=(p:object,o:unknown,scope=source)=>bridge.execute("create_tab",p,undefined,o,scope)
    for(const changed of [{active:true},{url:"https://other.test/"},{url:homepage.url+"?secret=1"},{keep_open:true}]) {
      assert.equal((await open({...params,...changed},owner)).success,false)
    }
    assert.equal((await open(params,undefined)).success,false)
    assert.equal((await open(params,owner,{...source,navigationKey:undefined})).success,false)
    mode="stale"
    assert.equal((await open(params,owner)).success,false)
    assert.equal(created,0)
    mode="redirect"
    const redirect=await open(params,owner)
    assert.equal(redirect.success,false)
    assert.ok(!JSON.stringify(redirect).includes("secret"))
    for (mode of ["early","loading","ok"]) {
      const result=await open(params,owner)
      assert.equal(result.success,true)
      assert.ok(!JSON.stringify(result).includes("secret"))
      assert.equal(activated.size,1)
      const {target,token}=result.data.task_tab
      const scope={...connection,navigationKey:target.navigation_key}
      const close=(extra:object)=>bridge.execute("close_tab",{tabId:77,...extra},undefined,owner,scope)
      assert.equal((await close({})).success,false)
      const guard={token,automatic:true,navigation_key:target.navigation_key}
      assert.equal((await close({__task_tab_cleanup:{...guard,automatic:false}})).success,false)
      assert.equal((await close({__task_tab_cleanup:guard})).success,mode==="ok")
      assert.equal(removed,mode==="ok"?1:0)
    }
    assert.equal(created,4)
  } finally { (globalThis as any).chrome=previous }
})

test("same-address reload and another tab never share an observation; user navigation broadcasts no URL", async () => {
  const previous = (globalThis as any).chrome
  ;(globalThis as any).chrome = {tabs:{get:async()=>original,query:async()=>[original]}}
  try {
    const old = (await browserSiteTarget(41,original.url))!.navigation_key
    assert.ok(old!==(await browserSiteTarget(42,original.url))!.navigation_key)
    assert.equal(old,(await browserSiteTarget(41,original.url))!.navigation_key)
    forgetBrowserDocument(41)
    const fresh = (await browserSiteTarget(41,original.url))!.navigation_key
    assert.ok(old!==fresh)
    let calls=0
    const run=async()=>{calls++;return {success:true}}
    const outdated={...connection,navigationKey:old}
    assert.equal((await withToolConnection(outdated,"get_page_text",{tabId:41},run)).success,false)
    assert.equal(calls,0)
    const revoked={type:"tab.navigated",tabId:41}
    for (const url of [original.url,"file:///private","chrome://settings","https://user:secret@site.test/"])
      assert.deepEqual(nativeNavigationSignal(41,url),revoked)
    let active=true
    const scope={native:true,current:()=>active,navigationKey:fresh}
    const dest="https://fixture.test/reviewed"
    const move=(url:string)=>withToolConnection(scope,"navigate",{tabId:41,snapshot_id:"test",target_url:url},async()=>{
      assert.deepEqual(nativeNavigationSignal(41,dest),{...revoked,url:dest})
      assert.deepEqual(nativeNavigationSignal(42,dest),{...revoked,tabId:42})
      assert.deepEqual(nativeNavigationSignal(41,dest+"?hidden=1"),revoked)
      active=false
      assert.deepEqual(nativeNavigationSignal(41,dest),revoked)
      return run()
    })
    assert.equal((await move(dest+"#secret")).success,false)
    assert.equal(calls,0)
    await move(dest)
    assert.equal(calls,1)
    active=true
    assert.deepEqual(nativeNavigationSignal(41,dest),revoked)
  } finally { (globalThis as any).chrome=previous }
})
test("a native comparison requires separate approval on the active exact two-dot page, within the same text limit",async()=>{
  const previous=(globalThis as any).chrome
  const url="https://github.com/example/fixture/compare/"+"a".repeat(40)+".."+"b".repeat(40)
  let tab={...original,windowId:5,url}
  const win={id:5,type:"normal",state:"normal"}
  ;(globalThis as any).chrome={tabs:{get:async()=>tab},windows:{getLastFocused:async()=>win}}
  try {
    const codeComparison={diff_text:"synthetic"}
    const data={text:"example",threats_removed:[],provenance:{truncated:false,channel:"isolated"},codeComparison}
    const read=async(review:boolean,action=async()=>({success:true,data}))=>{
      const navigationKey=(await browserSiteTarget(41,tab.url))?.navigation_key
      return withToolConnection({...connection,navigationKey},"get_page_text",
        {tabId:41,...(review?{review_comparison:true}:{})},action)
    }
    assert.equal((await read(false)).data.codeComparison,undefined)
    const explicit=await read(true)
    assert.deepEqual(explicit.data.codeComparison,codeComparison)
    assert.equal(explicit.data.review_comparison,true)
    assert.equal((await read(true,async()=>({success:true,data:{...data,text:"x".repeat(24*1024)}}))).success,false)
    assert.equal((await read(true,async()=>({success:true,data:{...data,provenance:{truncated:false,channel:"main"}}}))).success,false)
    assert.equal((await read(true,async()=>{tab.active=false;return{success:true,data}})).success,false)
    let reads=0
    for(const invalid of [{...tab,active:false},{...tab,active:true,url:url+"?secret=1"},{...tab,active:true,url:url.replace("..","...")},
      {...tab,active:true,windowId:8},{...tab,active:true,url:url.replace("github.com","github.com.example.invalid")}]) {
      tab=invalid
      assert.equal((await read(true,async()=>{reads++;return{success:true,data}})).success,false)
    }
    assert.equal(reads,0)
  } finally {(globalThis as any).chrome=previous}
})

test("native user destination is a separate, strict background request and cannot reuse a tab or outbound grant", async () => {
  const previous = (globalThis as any).chrome
  const url = "https://example.com/Guide"
  const owner = {thread_id:"reviewed",execution_id:"11111111-1111-4111-8111-111111111111"}
  const params = {url,active:false,wait_for_load:true,requested_url:true}
  const page = {id:79,url,active:false,title:"private title",status:"complete"}
  let created = 0, redirected = false
  ;(globalThis as any).chrome = {
    debugger:{onDetach:{addListener(){}}}, storage:{local:{get:async()=>({})}},
    tabs:{
      onActivated:{addListener(){}, removeListener(){}},
      create:async (args:unknown) => {
        assert.deepEqual(args,{url,active:false})
        created++
        assert.deepEqual(nativeNavigationSignal(79,url),{type:"tab.navigated",tabId:79,url})
        return page
      },
      get:async()=>redirected ? {...page,url:url+"?secret"} : page,
    },
  }
  try {
    const bridge = new BrowserBridge()
    ;(bridge as any).waitForTabLoad=async()=>{}
    const open=(changes:object={},scope:object={},user:unknown=owner)=>bridge.execute("create_tab",{...params,...changes},
      undefined,user,{...connection,...scope})
    for (const destination of ["file:///tmp/a","chrome://extensions","http://example.com/","https://example.local/",
      "https://user:pass@example.com/","https://localhost/","https://127.0.0.1/","https://example.com:443/",
      "https://xn--p1ai.com/","https://example.com/path%20part",url+"?secret",url+"#secret",url+"/../x"]) {
      assert.equal((await open({url:destination})).success,false,destination)
    }
    for(const changes of [{active:true},{wait_for_load:false},{requested_url:false},{extra:1}]) {
      assert.equal((await open(changes)).success,false)
    }
    for(const scope of [{outbound:true},{current:()=>false},{navigationKey:"a".repeat(64)}]){
      assert.equal((await open({},scope)).success,false)
    }
    assert.equal((await open({},{},null)).success,false)
    assert.equal(created,0)
    const reply = await open()
    assert.equal(reply.success,true)
    assert.equal(reply.data.task_tab.target.path,"/Guide")
    assert.ok(!JSON.stringify(reply).includes("private title"))
    redirected=true
    const denied=await open()
    assert.equal(denied.success,false)
    assert.ok(!JSON.stringify(denied).includes("secret"))
    assert.equal(created,2)
  } finally { (globalThis as any).chrome=previous }
})

test("current page route ignores popups, shares no title and checks the active normal tab before and after reading", async()=>{
  const previous=(globalThis as any).chrome
  const front={...original,windowId:7}
  let selected=front, reads=0
  ;(globalThis as any).chrome={
    windows:{getLastFocused:async(args:object)=>{
      assert.deepEqual(args,{windowTypes:["normal"]})
      return {id:7,type:"normal",state:"normal"}
    }},
    tabs:{get:async()=>front,query:async(args:object)=>{
      assert.deepEqual(args,{active:true,windowId:7})
      return [selected]
    }},
  }
  try {
    const fail=async()=>{throw Error("must not use generic list")}
    const params={current_only:true}
    const listing=await withToolConnection(connection,"list_tabs",params,fail)
    assert.equal(listing.data.length,1)
    assert.equal(listing.data[0].title,"")
    assert.equal((await withToolConnection({...connection,outbound:true},"list_tabs",params,fail)).success,false)
    const scope={...connection,navigationKey:listing.data[0].navigation_key}
    const read=async(switchTab=false)=>withToolConnection(scope,"get_page_text",{...params,tabId:original.id},async()=>{
      reads++
      if(switchTab) selected={...front,id:80}
      return {success:true,data:{text:"sensitive"}}
    })
    assert.equal((await read()).success,true)
    const stale=await read(true)
    assert.equal(stale.success,false)
    assert.ok(!JSON.stringify(stale).includes("sensitive"))
    assert.equal((await read()).success,false)
    assert.equal(reads,2)
  }finally{ (globalThis as any).chrome=previous }
})
