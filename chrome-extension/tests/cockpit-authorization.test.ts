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

const id = "owned"
const getURL = (path:string) => "chrome-extension://"+id+"/"+path
const cockpit = {id, frameId:0, documentId:"primary", url:getURL("tabs/cockpit.html")}
const panel = {...cockpit,url:getURL("sidepanel.html")}
const pending = {type:"security.confirmation.request",tool_name:"list_tabs",confirmation_id:"a",
  nonce_challenge:"TEST01", full_preview:"private destination",code_preview:"private destination",
  risky_extra:"private",dangerous_apis:["list_tabs"],thread_id:"owner"}
const light = {type:pending.type,confirmation_id:"history",tool_name:"history.export",code_preview:"range",dangerous_apis:[]}
const approval = {type:"security.confirmation.response",approved:true,confirmation_id:"a",nonce_response:"TEST01"}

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
  let online=true, delivery=true
  const wsClient={desktopBrowserConnectionCurrent:()=>()=>online,invalidateCockpitIdle(){},
    send(frame:unknown){if(delivery)sent.push(frame);return delivery}}
  const runtime={id,getURL}
  ;(globalThis as any).chrome={runtime}
  const scope={chrome:{runtime},...mirror,wsClient,workspaceSenderAllowed,isCockpitSender,buildSecurityConfirmationWsPayload,consentPicture}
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
  }finally{
    mirror._resetMirrorForTests()
    ;(globalThis as any).chrome=original
  }
})

test("Cockpit hydration ignores stale startup, late resolution, disconnect and obsolete document responses",()=>{
  const original=(globalThis as any).chrome
  const requests:((reply:any)=>void)[]=[]
  const listeners=new Set<(message:any,sender:any)=>void>()
  const dispatch:any[]=[]
  ;(globalThis as any).chrome={runtime:{id,getURL,
    sendMessage(frame:any,reply:(data:any)=>void){
      assert.equal(frame.type,"cockpit.hydrate")
      assert.equal(listeners.size,1,"subscribe before boot snapshot")
      requests.push(reply)
    },
    onMessage:{addListener:listeners.add.bind(listeners),removeListener:listeners.delete.bind(listeners)}
  }}
  const emit=(message:any,sender:any={id})=>listeners.forEach(listener=>listener(message,sender))
  try{
    const stop=observeCockpit(action=>dispatch.push(action))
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
