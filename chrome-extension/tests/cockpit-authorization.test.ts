import assert from "node:assert/strict"
import { readFileSync } from "node:fs"
import test from "node:test"
import ts from "typescript"
import * as mirror from "../src/background/computer-task-mirror"
import { isCockpitSender } from "../src/background/cockpit-window"
import { workspaceSenderAllowed } from "../src/background/workspace-sender"
import { buildSecurityConfirmationWsPayload } from "../src/background/security-confirmation-payload"
import { consentPicture } from "../src/background/native-picture"
import { observeCockpit } from "../src/cockpit/hydration"
import { browserReviewLabel, canOfferTaskPageReads } from "../src/shared/browser-inline-review"

const id = "owned"
const getURL = (path:string) => "chrome-extension://"+id+"/"+path
const cockpit = {id, frameId:0, documentId:"primary", url:getURL("tabs/cockpit.html")}
const panel = {...cockpit,url:getURL("sidepanel.html")}
// Chrome 143, chrome.sidePanel.open(): no tab/frame/document metadata.
const nativePanel = {id, url:getURL("sidepanel.html"), origin:"chrome-extension://"+id}
const pending = {type:"security.confirmation.request",tool_name:"list_tabs",confirmation_id:"a",
  nonce_challenge:"TEST01", full_preview:"private destination",code_preview:"private destination",
  risky_extra:"private",dangerous_apis:["list_tabs"],thread_id:"owner"}
const light = {type:pending.type,confirmation_id:"history",tool_name:"history.export",code_preview:"range",dangerous_apis:[]}
const approval = {type:"security.confirmation.response",approved:true,confirmation_id:"a",nonce_response:"TEST01"}
const review = {...pending, confirmation_id:"inline", nonce_challenge:"A340FE", browser_inline_review:true,
  worker_id:pending.thread_id, atomic_stop:true, risk_level:"medium" as const, risk_score:35,
  risk_category:"browser", auto_confirm_eligible:false, action_class:"ScrollAndRead", browser_receiver:"远程模型 · Test"}

test("only complete host-marked observations and explicit task-window launches can be reviewed in place", () => {
  for (const name of ["list_tabs","get_page_text","get_visible_page_structure","get_interactive_snapshot",
    "get_element_info","wait_for","scroll","scroll_to"]) assert.ok(browserReviewLabel({...review,tool_name:name,dangerous_apis:[name]}))
  for (const name of ["press_key","screenshot","click","click_element","fill_form","create_tab","toString"]) {
    assert.equal(browserReviewLabel({...review, tool_name:name, dangerous_apis:[name]}), undefined)
  }
  for (const incomplete of [{atomic_stop:false},{browser_inline_review:undefined},{auto_confirm_eligible:true},
    {risk_level:"high" as const},{risk_score:90},{nonce_challenge:""},{native_preview:"ticket"},{require_image_review:true},
    {requires_takeover:true},
    {action_class:"NavigationNewUrl"},{browser_receiver:" "},{worker_id:"other"},{risk_category:"local_write"},
    {full_preview:""},{code_preview:"stale"},{dangerous_apis:["list_tabs","screenshot"]},{relevant_domains:["example.org"]}]) {
    assert.equal(browserReviewLabel({...review,...incomplete}), undefined)
  }
  const launch = {...review, tool_name:"create_tab",dangerous_apis:["create_tab"], browser_task_window:true,
    browser_requested_url:true, display_url:"https://example.org/",action_class:"NavigationNewUrl"}
  assert.ok(browserReviewLabel(launch))
  for(const override of [{display_url:""},{browser_requested_url:undefined},{action_class:"ScrollAndRead"},
    {browser_task_window:undefined},{tool_name:"navigate",dangerous_apis:["navigate"]}]) {
    assert.equal(browserReviewLabel({...launch,...override}),undefined)
  }
})

const pageOffer = {...review, browser_page_read_offer:true, browser_page_tab_id:41, tab_id:41,
  tool_name:"get_page_text", dangerous_apis:["get_page_text"]}

test("only explicit single-document observations offer task reads, excluding scroll and tab discovery", () => {
  for (const name of ["get_page_text","get_interactive_snapshot","get_visible_page_structure","get_element_info","wait_for"]) {
    assert.equal(canOfferTaskPageReads({...pageOffer,tool_name:name,dangerous_apis:[name]}),true)
  }
  for (const name of ["list_tabs","scroll","scroll_to","create_tab","screenshot","click","type","fill_form"]) {
    assert.equal(canOfferTaskPageReads({...pageOffer,tool_name:name,dangerous_apis:[name]}),false)
  }
  for (const invalid of [{browser_inline_review:false},{browser_page_read_offer:undefined},{browser_page_tab_id:undefined},
    {browser_page_tab_id:0},{browser_page_tab_id:41.1},{tab_id:42},{auto_confirm_eligible:true},{require_image_review:true}]) {
    assert.equal(canOfferTaskPageReads({...pageOffer,...invalid}),false)
  }
})

test("desktop image navigation selects the exact private review in both open and newly hydrated Cockpits", async () => {
  const file = "src/background/index.ts"
  const source = ts.createSourceFile(file, readFileSync(file, "utf8"), ts.ScriptTarget.Latest, true)
  const handler = source.statements.find(n => ts.isFunctionDeclaration(n) && n.name?.text === "handleCompanionMessage")
  if (!handler || !ts.isFunctionDeclaration(handler) || !handler.body) throw new Error("worker handler missing")
  const command = handler.body.statements.find(s => ts.isIfStatement(s) && s.expression.getText(source) === 'msg.type === "ui.command"')
  if (!command) throw new Error("worker ui.command missing")
  const js = ts.transpileModule("return async (msg:any)=>{" + command.getText(source) + "}", {
    compilerOptions: { target:ts.ScriptTarget.ES2022, module:ts.ModuleKind.CommonJS }
  }).outputText
  const original = (globalThis as any).chrome
  const listeners = new Set<(message:any,sender:any)=>void>()
  const receipts:any[] = [], broadcasts:any[] = [], displays:any[] = []
  const runtime = {id, getURL, onMessage:{addListener:listeners.add.bind(listeners), removeListener:listeners.delete.bind(listeners)},
    sendMessage:async (event:any, callback?:(snapshot:any)=>void) => {
      if (event.type === "cockpit.hydrate") return callback!({ok:true,...mirror.getHydrateSnapshot()})
      broadcasts.push(event)
      listeners.forEach(fn => fn(event, { id }))
    }}
  let openings = 0, native = true, expire = false
  const scope = { chrome:{runtime}, ...mirror,
    wsClient:{ isNativeDesktop:()=>native, desktopBrowserConnectionCurrent:()=>()=>true, send:(frame:any)=>receipts.push(frame) },
    openOrFocusCockpit:async (current:()=>boolean) => {
      if (expire) mirror.noteSecurityConfirmationGone("picture")
      if (!current()) return null
      openings++
      return 7
    },
  }
  const send = new Function(...Object.keys(scope), js)(...Object.values(scope))
  const open = (confirmation_id:string) => send({
    type:"ui.command", action:"open_image_review", native_handoff:true, id:"handoff", confirmation_id,
  })
  const picture = {...pending, confirmation_id:"picture", tool_name:"screenshot",
    thread_id:"other", require_image_review:true, native_preview:"private-preview"}
  ;(globalThis as any).chrome = {runtime}
  mirror._resetMirrorForTests()
  mirror.noteSecurityConfirmationRequest(pending)
  mirror.noteSecurityConfirmationRequest(picture)
  const watch = () => observeCockpit(action => {
    if (action.type === "HYDRATE_SECURITY_CONFIRMATIONS") displays.push(action.requests)
  })
  let stop = watch()
  try {
    assert.deepEqual(displays.at(-1), [pending, picture])
    native = false
    await open("picture")
    native = true
    await open("stale")
    await open("a")
    assert.equal(openings, 0)
    assert.deepEqual(receipts.map(r=>r.ok), [false, false])
    assert.equal(broadcasts.length, 0)
    await open("picture")
    assert.equal(openings, 1)
    assert.deepEqual(broadcasts, [{type:"cockpit.review.changed"}])
    assert.deepEqual(displays.at(-1), [picture, pending])
    stop()
    stop = watch()
    assert.deepEqual(displays.at(-1), [picture, pending])
    assert.deepEqual(receipts.at(-1), {type:"ui.command.result",action:"open_image_review",id:"handoff",ok:true})
    expire = true
    await open("picture")
    assert.equal(openings, 1)
    assert.equal(receipts.at(-1).ok, false)
    assert.deepEqual(mirror.getHydrateSnapshot().pendingConfirmations,[pending])
    assert.ok(receipts.every(r=>r.type==="ui.command.result"))
    mirror.clearMirrorOnDisconnect()
    await open("picture")
    assert.equal(receipts.at(-1).ok, false)
  } finally {
    stop()
    mirror._resetMirrorForTests()
    ;(globalThis as any).chrome = original
  }
})

test("actual worker never exposes a challenge in broadcasts, and binds hydrate and decisions to the current Cockpit",()=>{
  const file="src/background/index.ts"
  const source=ts.createSourceFile(file,readFileSync(file,"utf8"),ts.ScriptTarget.Latest,true)
  const handler=source.statements.find(n=>ts.isFunctionDeclaration(n)&&n.name?.text==="handleRuntimeMessage")
  if(!handler)throw new Error("worker handler missing")
  const js=ts.transpileModule(handler.getText(source)+"\nreturn handleRuntimeMessage",{
    compilerOptions:{target:ts.ScriptTarget.ES2022,module:ts.ModuleKind.CommonJS},
  }).outputText
  const original=(globalThis as any).chrome
  const sent:any[]=[]
  let online=true, delivery=true, native=true
  const wsClient={desktopBrowserConnectionCurrent:()=>()=>online,isNativeDesktop:()=>native,invalidateCockpitIdle(){},
    send(frame:unknown){if(delivery)sent.push(frame);return delivery}}
  const runtime={id,getURL}
  ;(globalThis as any).chrome={runtime}
  const scope={chrome:{runtime},...mirror,wsClient,browserReviewLabel,canOfferTaskPageReads,workspaceSenderAllowed,isCockpitSender,buildSecurityConfirmationWsPayload,consentPicture}
  const router=new Function(...Object.keys(scope),js)(...Object.values(scope))
  const ask=(message:any,sender:any)=>{
    let answer:any
    router(message,(response:unknown)=>{answer=response},sender)
    return answer
  }
  const hydrate={type:"cockpit.hydrate"}
  try {
    mirror._resetMirrorForTests()
    mirror.noteSecurityConfirmationRequest(pending)
    const notice=mirror.confirmationNotice(pending)
    assert.equal((notice as any).cockpit_only,true)
    assert.doesNotMatch(JSON.stringify(notice),/private|TEST01|preview|nonce_challenge/)
    for (const sender of [undefined,{...cockpit,id:"foreign"},{...cockpit,frameId:1},{...cockpit,documentId:""},
      {...cockpit,url:"https://fixture.invalid"}, {...cockpit,url:cockpit.url+"?x=1"},
      {...cockpit,documentLifecycle:"cached"},{...cockpit,url:getURL("popup.html")},panel,
      {...panel,url:getURL("tabs/workspace.html")}]) {
      assert.deepEqual(ask(hydrate,sender),{ok:false})
      for (const approved of [true,false]) {
        const rejected=ask({...approval,approved},sender)
        assert.equal(rejected.ok,false)
        assert.doesNotMatch(JSON.stringify(rejected),/private|TEST01|preview|nonce_challenge/)
      }
    }
    assert.deepEqual(ask(hydrate,cockpit).pendingConfirmations,[pending])
    assert.deepEqual(ask({...approval,nonce_response:"wrong"},cockpit),{ok:false})
    assert.deepEqual(ask({...approval,confirmation_id:"old"},cockpit),{ok:false})
    online=false
    assert.deepEqual(ask(approval,cockpit),{ok:false})
    online=true
    delivery=false
    assert.deepEqual(ask(approval,cockpit),{ok:false})
    assert.deepEqual(ask(hydrate,cockpit).pendingConfirmations,[pending])
    delivery=true
    assert.deepEqual(ask(approval,cockpit),{ok:true})
    assert.deepEqual(ask(approval,cockpit),{ok:false})
    assert.deepEqual(ask(hydrate,cockpit).pendingConfirmations,[])
    assert.deepEqual(sent,[{...approval,add_to_whitelist:[]}])
    mirror.noteSecurityConfirmationRequest({...pending,require_image_review:true,native_preview:"ticket"})
    assert.equal(ask(approval,cockpit).ok,false,"image review is still required")
    assert.equal(ask({...approval,approved:false},cockpit).ok,true)
    assert.equal(mirror.confirmationNotice(light),light)
    const allowHistory={type:approval.type,confirmation_id:light.confirmation_id,approved:true}
    for(const url of [panel.url,getURL("tabs/workspace.html?view=history")]) {
      mirror.noteSecurityConfirmationRequest(light)
      assert.equal(ask(allowHistory,{...panel,frameId:3}).ok,false)
      assert.equal(ask(allowHistory,{...panel,url}).ok,true)
    }
    mirror.noteSecurityConfirmationRequest(review)
    mirror.noteSecurityConfirmationRequest(pending)
    const inlineHydrate={type:"browser.reviews.hydrate"}
    const click={...approval, user_gesture:true, confirmation_id:review.confirmation_id, nonce_response:review.nonce_challenge}
    assert.doesNotMatch(JSON.stringify(mirror.confirmationNotice(review)),/private|A340FE|preview|nonce_challenge|远程模型/)
    for (const sender of [undefined, {...panel,frameId:1}, {...panel,documentLifecycle:"cached"},
      {...nativePanel,origin:undefined}, {...nativePanel,origin:"https://example.org"}, {...nativePanel,id:"foreign"},
      {...nativePanel,tab:{id:123}}, {...nativePanel,frameId:0}, {...nativePanel,documentLifecycle:"cached"},
      {...nativePanel,url:getURL("sidepanel.html?popup")}, {...nativePanel,url:getURL("tabs/workspace.html")},
      {...panel,documentId:""}, {...panel,url:"https://example.org/"}, {...panel,url:getURL("popup.html")}]) {
      assert.deepEqual(ask(inlineHydrate,sender),{ok:false})
      assert.equal(ask(click,sender).ok,false)
    }
    native=false
    assert.deepEqual(ask(inlineHydrate,panel),{ok:false})
    assert.deepEqual(ask(click,panel),{ok:false})
    native=true
    online=false
    assert.deepEqual(ask(inlineHydrate,panel),{ok:false})
    assert.deepEqual(ask(click,panel),{ok:false})
    online=true
    assert.deepEqual(ask(inlineHydrate,panel).pendingConfirmations,[review,mirror.confirmationNotice(pending)])
    assert.deepEqual(ask(inlineHydrate,nativePanel).pendingConfirmations,[review,mirror.confirmationNotice(pending)])
    assert.deepEqual(ask(hydrate,nativePanel),{ok:false})
    assert.deepEqual(ask(approval,nativePanel),{ok:false})
    assert.deepEqual(ask({...click,user_gesture:false},panel),{ok:false})
    assert.deepEqual(ask({...click,nonce_response:"ABCD12"},panel),{ok:false})
    assert.deepEqual(ask({...click,approved:false,stop_thread:true,stop_thread_id:"other"},panel),{ok:false})
    assert.deepEqual(ask({...click,add_to_whitelist:["example.org"],add_to_session_trust:true},panel),{ok:true})
    assert.deepEqual(sent.at(-1),{...approval,confirmation_id:"inline",nonce_response:"A340FE",add_to_whitelist:[]})
    assert.deepEqual(ask(click,cockpit),{ok:false},"cannot approve twice across windows")
    mirror.noteSecurityConfirmationRequest({...review,nonce_challenge:"FFFFFF"})
    assert.deepEqual(ask({...click,approved:false},panel),{ok:false},"a stale denial cannot replace a fresh decision")
    assert.deepEqual(ask({...click,nonce_response:"FFFFFF",approved:false,stop_thread:true,stop_thread_id:"owner"},cockpit),{ok:true})
    assert.equal(sent.at(-1).stop_thread_id,"owner")
    mirror.noteSecurityConfirmationRequest({...review,nonce_challenge:"01FEDC"})
    assert.deepEqual(ask(click,nativePanel),{ok:false})
    assert.deepEqual(ask({...click,nonce_response:"01FEDC"},nativePanel),{ok:true})
    assert.deepEqual(sent.at(-1),{...approval,confirmation_id:"inline",nonce_response:"01FEDC",add_to_whitelist:[]})
    const pageClick={...click, allow_task_page_reads:true}
    mirror.noteSecurityConfirmationRequest({...pageOffer,browser_page_read_offer:false})
    assert.deepEqual(ask({...pageClick,browser_page_read_offer:true},nativePanel),{ok:false})
    mirror.noteSecurityConfirmationRequest(pageOffer)
    assert.deepEqual(ask({...pageClick,approved:false},nativePanel),{ok:false})
    assert.deepEqual(ask({...pageClick,stop_thread:true,stop_thread_id:"owner"},nativePanel),{ok:false})
    assert.deepEqual(ask({...pageClick,nonce_response:"01FEDC"},nativePanel),{ok:false})
    assert.deepEqual(ask({...pageClick,add_to_thread_whitelist:true,tab_id:999},nativePanel),{ok:true})
    assert.deepEqual(sent.at(-1),{...approval,confirmation_id:"inline",nonce_response:"A340FE",add_to_whitelist:[],allow_task_page_reads:true})
    assert.deepEqual(ask(pageClick,cockpit),{ok:false})
    mirror.noteSecurityConfirmationRequest({...pageOffer,nonce_challenge:"A300BD"})
    assert.deepEqual(ask({...click,nonce_response:"A300BD"},cockpit),{ok:true})
    assert.equal(Object.hasOwn(sent.at(-1),"allow_task_page_reads"),false,"allow once must never inherit a previous choice")
    assert.deepEqual(mirror.getHydrateSnapshot().pendingConfirmations,[pending])
  }finally{
    mirror._resetMirrorForTests()
    ;(globalThis as any).chrome=original
  }
})

for (const surface of ["cockpit", "workspace"] as const)
test(surface + " hydration ignores stale startup, late resolution, disconnect and obsolete document responses",()=>{
  const original=(globalThis as any).chrome
  const requests:((reply:any)=>void)[]=[]
  const listeners=new Set<(message:any,sender:any)=>void>()
  const dispatch:any[]=[]
  ;(globalThis as any).chrome={runtime:{id,getURL,
    sendMessage(frame:any,reply:(data:any)=>void){
      assert.equal(frame.type,surface === "cockpit" ? "cockpit.hydrate" : "browser.reviews.hydrate")
      assert.equal(listeners.size,1,"subscribe before boot snapshot")
      requests.push(reply)
    },
    onMessage:{addListener:listeners.add.bind(listeners),removeListener:listeners.delete.bind(listeners)}
  }}
  const emit=(message:any,sender:any={id})=>listeners.forEach(listener=>listener(message,sender))
  try{
    const stop=observeCockpit(action=>dispatch.push(action),surface)
    const prompt={ok:true,pendingConfirmations:[pending]}
    const empty={ok:true,pendingConfirmations:[]}
    emit(pending,panel)
    assert.equal(requests.length,1)
    emit(mirror.confirmationNotice(pending))
    requests[1](prompt)
    requests[0](empty)
    assert.deepEqual(dispatch.map(a=>a.requests),[[pending]])
    emit(mirror.confirmationNotice(pending))
    emit({type:"security.confirmation.resolved"})
    requests[3](empty)
    requests[2](prompt)
    assert.deepEqual(dispatch.map(a=>a.requests),[[pending],[]])
    emit(mirror.confirmationNotice(pending))
    emit({type:"thread.mutation.connection",state:"disconnected"})
    requests[4](prompt)
    assert.deepEqual(dispatch.at(-1).requests,[])
    emit({type:"connected"})
    stop()
    requests[5](prompt)
    assert.deepEqual(dispatch.at(-1).requests,[])
    assert.equal(listeners.size,0)
  }finally{;(globalThis as any).chrome=original}
})
