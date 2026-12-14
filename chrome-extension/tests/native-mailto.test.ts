import test from "node:test"
import assert from "node:assert/strict"
import vm from "node:vm"
import { BrowserBridge } from "../src/background/browser-bridge"
import { plainMailto, mailtoPattern } from "../src/background/native-mailto"
import { interactiveSnapshotInWorld, snapshotMetadata, snapshotOutput } from "../src/background/interactive-snapshot"
import { nativeNavigationSignal } from "../src/background/native-browser-guard"

const page = "https://fixture.test/contacts"
const address = "mailto:Help+web@example.test"

// Execute the exact serialized isolated-world producer, with no browser or
// external handler. location.assign can only append to this test-local array.
function fixture() {
  const assigned:string[] = []
  class Anchor {
    attrs:Record<string,string> = { href:address, "aria-label":"Contact" }
    get href() { return this.attrs.href }
    get protocol() { return new URL(this.href).protocol }
    get origin() { return new URL(this.href).origin }
    x = 0
    localName = "a"
    isConnected = true
    get ownerDocument():any { return doc }
    hasAttribute(name:string){ return Object.hasOwn(this.attrs,name) }
    getAttribute(name:string){ return this.attrs[name] }
    getAttributeNames(){ return Object.keys(this.attrs) }
    matches(){ return false }
    closest(){ return null }
    getBoundingClientRect(){ return {x:this.x,y:0,left:this.x,top:0,right:this.x+100,bottom:25,width:100,height:25} }
  }
  const a = new Anchor(), links = [a]
  const doc = {visibilityState:"visible", contentType:"text/html", documentElement:a,
    elementFromPoint:(x:number)=>links.find(link=>link.x <= x && link.x+100 >= x), createTreeWalker:()=>{
      let i = 0
      return { currentNode:a, nextNode:()=>links[++i] }
    }}
  const location = {href:page, assign:(url:string)=>assigned.push(url)}
  const other = class {}
  const win = {}
  const context = { URL, TextEncoder, performance, document:doc, location, window:win, top:win,
    innerWidth:800, innerHeight:600, getComputedStyle:()=>({}), Element:Anchor, HTMLAnchorElement:Anchor,
    HTMLInputElement:other, HTMLTextAreaElement:other, HTMLButtonElement:other, HTMLSelectElement:other,
    Node:{prototype:{contains:()=>false}}, NodeFilter:{SHOW_ELEMENT:1} }
  const fn = vm.runInNewContext("(" + interactiveSnapshotInWorld.toString() + ")",context)
  const collect = (args:object={})=>fn({mode:"collect", mailtoPattern, expectedSource:location.href, ...args})
  return {assigned,a,links,doc,location,fn,collect,Anchor}
}

test("only a plain visible exact unambiguous HTTPS anchor can yield a recipient, opt-in and complete only",()=>{
  assert.ok(plainMailto(address))
  for (const invalid of ["mailto:a@b","MAILTO:a@b.c","mailto:user@local","mailto:a@b..c","mailto:a@@b.c",
    "mailto:a@b.c,d@e.f","mailto:javascript:foo","mailto:a%0A@b.test",address+"#f",address+"?body=x",
    address+"?cc=x",address+"\n",address+"\r",address+" ",address+"."+("a".repeat(63)+".").repeat(3)+"x"]) {
    assert.equal(plainMailto(invalid),false,invalid)
  }
  const f = fixture()
  const raw = f.collect()
  const row = raw.rows[0]
  assert.equal(row.mailto_url, address)
  assert.ok(row.exact_label && row.can_click && !row.ambiguous)
  for (const projection of [snapshotMetadata(raw),snapshotMetadata(raw,true),snapshotMetadata({...raw,complete:false},true,true)]) {
    assert.equal(projection.rows[0].mailto_url, undefined)
    assert.equal(projection.rows[0].can_click, false)
  }
  assert.equal(snapshotMetadata(raw,true,true).rows[0].mailto_url,address)
  const output = snapshotOutput("id",30000,[row],false)
  assert.ok(!JSON.stringify(output).includes(address))
  for (const change of [{onclick:"run()"},{download:""},{ping:"x"},{onmouseover:"x"},{attributionsrc:""},
    {target:"_blank"},{"aria-label":"X".repeat(80)},{"aria-disabled":"true"},{href:address+"?subject=x"}]) {
    const candidate = fixture()
    Object.assign(candidate.a.attrs,change)
    assert.equal(candidate.collect().rows[0].mailto_url,undefined)
  }
  f.links.push(new f.Anchor())
  assert.equal(f.collect().rows[0].mailto_url,undefined)
  f.links.pop()
  f.doc.visibilityState="hidden"
  assert.equal(f.collect().rows[0].mailto_url,undefined)
  f.doc.visibilityState="visible"
  f.location.href="http://example.test/"
  assert.equal(f.collect().rows[0].mailto_url,undefined)
  assert.equal(f.assigned.length,0)
})

test("native navigate consumes an authenticated one-use snapshot, never a click, legacy call or script handler", async()=>{
  const previous = (globalThis as any).chrome
  try {
    for (const scenario of ["ok","article","info","inactive","disabled","legacy","replaced","stale","disconnected","wrong","changed","click","extra","occluded","http"]) {
      const f = fixture()
      if (scenario==="http") f.location.href="http://fixture.test/contacts"
      const mixed = scenario==="article" || scenario==="info"
      const article = "https://doc.rust-lang.org/book/ch01-01-installation.html"
      if (mixed) {
        f.location.href="https://developer.mozilla.org/en-US/docs/Web/API/Window"
        const link = new f.Anchor()
        link.attrs={"aria-label":"Guide",href:article}
        link.x=120
        f.links.push(link)
      }
      const tab = {id:7, windowId:1, active:true, url:f.location.href}
      const newTab = {id:8,windowId:1,active:false,url:article,status:"complete"}
      let docId = 1, current=true, raw:any, disconnected=false
      const command = async (_id:unknown,method:string,p:any) => {
        switch (method) {
          case "Page.getFrameTree": return {frameTree:{frame:{id:"main",loaderId:"page",url:tab.url}}}
          case "DOM.getDocument": return {root:{backendNodeId:docId}}
          case "Page.createIsolatedWorld": return {executionContextId:1}
          case "Runtime.callFunctionOn":
            if (p.executionContextId) {
              raw = f.fn(p.arguments[0].value)
              return {result:{objectId:"snapshot"}}
            }
            if (p.objectId==="snapshot") return {result:p.returnByValue ? {value:raw} : {objectId:"nodes"}}
            assert.equal(p.objectId,mixed?"1":"0")
            assert.equal(p.arguments[0].value.action,scenario==="article"?"review_article":scenario==="info"?"get_element_info":"navigate")
            return {result:{value:f.fn.call(f.links[Number(p.objectId)],p.arguments[0].value,scenario==="replaced"?{}:f.doc)}}
          case "Runtime.getProperties": return {result:f.links.map((_,i)=>({name:String(i),value:{objectId:String(i)}}))}
          case "DOM.describeNode": return {node:{backendNodeId:2+Number(p.objectId)}}
          case "DOM.resolveNode":
            if (disconnected) current=false
            return {object:{objectId:p.backendNodeId>=2?String(p.backendNodeId-2):"doc"}}
          default: return {}
        }
      }
      const noop={addListener(){}}
      ;(globalThis as any).chrome={tabs:{query:async()=>[tab], get:async(id:number)=>id===7?tab:newTab, onRemoved:noop},
        windows:{getLastFocused:async()=>({id:1,type:"normal",state:"normal"})},
        debugger:{onDetach:noop,onEvent:noop,sendCommand:command},
        storage:{local:{get:async()=>({})},session:{get:async()=>({}),set:async()=>{}}}}
      const bridge = new BrowserBridge()
      ;(bridge as any).ensureAttached = async()=>{}
      ;(bridge as any).createTab = async(params:any,_task:unknown,_connection:unknown,review:any)=>{
        assert.equal(scenario,"article")
        assert.equal(params.url,article)
        assert.equal(await review.review(8),true)
        return {success:true,data:{id:8,url:article}}
      }
      const owner = {scope_id:"a".repeat(64),thread_id:"test"}
      const guard = {native:true,current:()=>current}
      const listing = await bridge.execute("list_tabs",{},undefined,undefined,guard)
      const scope = {...guard,navigationKey:listing.data[0].navigation_key}
      assert.equal(!!listing.data[0].mailto_links,scenario!=="http")
      const enabled=scenario!=="disabled" && scenario!=="http"
      const snapshot = await bridge.execute("get_interactive_snapshot",{tabId:7,...(enabled?{mailto_links:true}:{}),...(mixed?{article_links:true}:{})},owner,undefined,scope)
      assert.equal(snapshot.success,true,scenario)
      assert.equal(snapshot.data.rows[0].mailto_url,enabled?address:undefined)
      if (mixed) {
        assert.equal(snapshot.data.rows[1].article_url,article)
        const reviewing=scenario==="article"
        const result=await bridge.execute(reviewing?"navigate":"get_element_info",
          {tabId:7,snapshot_id:snapshot.data.snapshot_id,element_id:2,...(reviewing?{target_url:article,open_article:true}:{})},
          owner,undefined,scope)
        assert.equal(result.success,true,scenario)
        assert.equal(result.data.locator_kind,"snapshot")
        assert.equal(reviewing?result.data.opened_background:result.data.visible,true)
        assert.ok(!JSON.stringify(result).includes(address))
        assert.deepEqual(f.assigned,[])
        continue
      }
      const params = {tabId:7,snapshot_id:snapshot.data.snapshot_id,element_id:1,
        ...(scenario==="click"?{}:{target_url:scenario==="wrong"?"mailto:b@example.test":address}),
        ...(scenario==="extra"?{url:address}:{})}
      if (scenario==="stale") docId++
      if (scenario==="inactive") tab.active=false
      if (scenario==="changed") f.a.attrs.href="mailto:b@example.test"
      if (scenario==="occluded") f.doc.elementFromPoint=()=>new f.Anchor()
      disconnected=scenario==="disconnected"
      const go = ()=>bridge.execute(scenario==="click"?"click":"navigate",params,owner,undefined,
        {...scope,native:scenario!=="legacy"})
      const result=await go()
      assert.equal(result.success,scenario==="ok",scenario)
      if (result.success) {
        assert.deepEqual(result.data,{locator_kind:"snapshot",dispatched:"navigate",effect_verified:false,target_url:address})
        assert.equal((await go()).success,false)
      }
      assert.deepEqual(f.assigned,scenario==="ok"?[address]:[],scenario)
      assert.deepEqual(nativeNavigationSignal(7,address),{type:"tab.navigated",tabId:7})
      bridge.clearInteractiveSnapshots()
    }
  } finally { (globalThis as any).chrome=previous }
})
