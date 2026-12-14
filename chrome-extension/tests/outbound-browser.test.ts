import test from "node:test"
import assert from "node:assert/strict"
import { readFileSync } from "node:fs"
import { nativeNavigationSignal, outboundSelectionChanged, runConnectedTool, withToolConnection } from "../src/background/native-browser-guard"

test("the independent browser no longer registers or implements the legacy cookie tools", () => {
  const manifest=JSON.parse(readFileSync("package.json","utf8")).manifest
  assert.doesNotMatch(readFileSync("src/background/browser-bridge.ts","utf8"), /chrome\.cookies\b|case "(?:get_cookies|set_cookie|delete_cookie|list_all_cookies)"/)
  assert.doesNotMatch(readFileSync("src/sidepanel/mode/surface-by-tool.ts","utf8"), /(?:get_cookies|set_cookie|delete_cookie|list_all_cookies):/)
  assert.ok(!manifest.permissions.includes("cookies"))
  assert.ok(!(manifest.optional_permissions || []).includes("cookies"))
})

test("outbound target is limited to active documents and invalidated on a switch without changing panel grants", async () => {
  const original=(globalThis as any).chrome
  let alive=true
  const connection={native:true, current:()=>alive,outbound:true}
  const tab={id:10,windowId:71,url:"https://app.example/path?private",title:"Example",active:true,incognito:false}
  let current=tab
  ;(globalThis as any).chrome={tabs:{query:async()=>[current,{...tab,id:11,active:false},{...tab,id:12,incognito:true},
    {...tab,id:13,discarded:true}],get:async()=>current}}
  try {
    let calls=0
    const run=async()=>{calls++;return {success:true,data:{text:"approved response"}}}
    const list=async()=>withToolConnection(connection,"list_tabs",{},run)
    const initial=await list()
    assert.equal(initial.data.length,1)
    assert.equal(initial.data[0].id,10)
    assert.equal(initial.data[0].outbound_ready,true)
    assert.ok(!JSON.stringify(initial).includes("private"))
    const ctx={...connection,navigationKey:initial.data[0].navigation_key}
    const read=()=>withToolConnection(ctx,"get_page_text",{tabId:10},run)
    assert.ok((await read()).success)
    for(const [name,extra] of [
      ["get_page_text",{review_comparison:true}],["get_interactive_snapshot",{mailto_links:true}],
      ["navigate",{snapshot_id:"x",open_article:true}],["navigate",{snapshot_id:"x",target_url:"mailto:x@example.org"}],
      ["get_cookies",{}],["screenshot",{}],["scroll",{deltaX:42}],["create_tab",{}],
    ] as const) assert.equal((await withToolConnection(ctx,name,{tabId:10,...extra},run)).success,false)
    assert.deepEqual(outboundSelectionChanged({tabId:10,windowId:71}),[])
    assert.deepEqual(outboundSelectionChanged({tabId:99,windowId:72}),[])
    current={...tab,active:false}
    assert.ok(!(await read()).success)
    current=tab
    assert.deepEqual(outboundSelectionChanged({tabId:11,windowId:71}),[10])
    assert.deepEqual(outboundSelectionChanged({tabId:10,windowId:71}),[])
    assert.ok(!(await read()).success)
    assert.equal(calls,1)
    assert.ok((await withToolConnection({...ctx,outbound:false},"get_page_text",{tabId:10},run)).success)
    assert.equal(calls,2)
    assert.ok((await list()).success)
    const stale=await withToolConnection(ctx,"get_page_text",{tabId:10},async()=>{
      outboundSelectionChanged({tabId:11,windowId:71})
      return run()
    })
    assert.ok(!stale.success)
    assert.ok(!JSON.stringify(stale).includes("approved response"))
    assert.ok((await list()).success)
    nativeNavigationSignal(10)
    assert.ok(!(await read()).success)
    assert.ok((await list()).success)
    alive=false
    assert.ok(!(await withToolConnection({...ctx,current:()=>true},"get_page_text",{tabId:10},run)).success)
    assert.equal(calls,3)
  } finally { (globalThis as any).chrome=original }
})

test("only the desktop execution envelope can select the external task guard",async()=>{
  let mode=true
  const received: boolean[]=[]
  const client={desktopBrowserConnectionCurrent:()=>()=>true,isNativeDesktop:()=>mode,send:()=>true}
  const bridge={execute:async (...args:any[])=>{
    received.push(args[4].outbound===true)
    return {success:true}
  }}
  const frame={tool_name:"list_tabs",tool_call_id:"1",params:{outbound:true}}
  await runConnectedTool(client,bridge,frame,()=>{})
  await runConnectedTool(client,bridge,{...frame,outbound:true},()=>{})
  mode=false
  await runConnectedTool(client,bridge,{...frame,outbound:true},()=>{})
  assert.deepEqual(received,[false,true,false])
})
