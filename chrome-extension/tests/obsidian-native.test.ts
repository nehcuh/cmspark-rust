import test from "node:test"
import assert from "node:assert/strict"
import {readFileSync} from "node:fs"
import ts from "typescript"
import React from "react"
import {renderToStaticMarkup} from "react-dom/server"
import {createObsidianRelay} from "../src/background/obsidian"
import {createBriefRelay} from "../src/background/brief-relay"
import {workspaceSenderAllowed} from "../src/background/workspace-sender"
import {projectMetadataSenderAllowed} from "../src/background/project-metadata"
import {NativeObsidianSettings} from "../src/sidepanel/components/NativeObsidianSettings"
import {exportObsidian} from "../src/sidepanel/utils/obsidian-export"

function producer() {
  const file = "src/background/index.ts"
  const tree = ts.createSourceFile(file,readFileSync(file,"utf8"),ts.ScriptTarget.Latest,true)
  function handler(name:string) {
    const node = tree.statements.find(n => ts.isFunctionDeclaration(n) && n.name?.text===name)
    if(!node)throw Error("missing service worker handler " + name)
    return node.getText(tree)
  }
  const source = ts.transpileModule([handler("handleRuntimeMessage"),handler("handleCompanionMessage"),
    "return {request:handleRuntimeMessage,receive:handleCompanionMessage}"].join("\n"),{
    compilerOptions:{target:ts.ScriptTarget.ES2022,module:ts.ModuleKind.CommonJS},
  }).outputText
  const relay = createObsidianRelay()
  const client = {
    connected:true,native:true,current:1,wire:[] as any[],
    getState(){return this.connected?"connected":"connecting"},
    isNativeDesktop(){return this.native},
    desktopBrowserConnectionCurrent(){ const at=this.current; return ()=>at===this.current },
    send(frame:any){this.wire.push(frame);return true},
  }
  const id="fixture"
  const {request,receive}=new Function("wsClient","chrome","workspaceSenderAllowed","projectMetadataSenderAllowed","notesRelay","briefRelay",source)(
    client,{runtime:{id}},workspaceSenderAllowed,projectMetadataSenderAllowed,relay,createBriefRelay())
  const replies:any[]=[]
  const route=(message:unknown,url="chrome-extension://fixture/sidepanel.html",frameId=0)=>
    request(message,(reply:unknown)=>replies.push(reply),{id,url,frameId})
  return {client,relay,replies,route,receive}
}
const requested = {type:"thread.export_obsidian",thread_id:"owner",scope:"summary",include_reasoning:false,user_gesture:true} as const
const approved = {type:"thread.exported_obsidian",ok:true,native:true,format:"markdown",filename:"note.md",thread_id:"owner",content:"fixture"}

test("actual SW routes a material delivery only to its requesting document", async()=>{
  const {client,route,receive,replies}=producer()
  assert.equal(route({type:"brief.status",user_gesture:true,thread_id:"owner"}),true)
  const id=client.wire[0].id
  assert.match(id,/^brief:[a-f0-9-]{36}$/)
  const result={type:"brief.state",thread_id:"owner",id,run:null}
  await receive(result)
  await receive(result)
  assert.deepEqual(replies,[result])
})

test("actual SW delivers a private note exclusively to its originating panel and connection",async()=>{
  const {client,relay,replies,route,receive}=producer()
  try {
    assert.equal(route({...requested,id:"untrusted"}),true)
    const id=client.wire[0].id
    assert.match(id,/^notes:[a-f0-9-]{36}$/)
    assert.deepEqual(replies,[])
    await receive({...approved,id})
    assert.deepEqual(replies,[{...approved,id}])
    await receive({...approved,id})
    assert.equal(replies.length,1)
    for(const patch of [{thread_id:"other"},{native:false},{type:"obsidian.status"},{}]){
      assert.equal(route(requested),true)
      if(!Object.keys(patch).length)client.current++
      await receive({...approved,...patch,id:client.wire.at(-1).id})
      const reply=replies.at(-1)
      assert.equal(reply.ok,false)
      assert.equal(reply.content,undefined)
    }
    assert.equal(relay.receive({type:"thread.created",id:"notes:personal"}),false)
    assert.equal(route({type:"obsidian.status"},"chrome-extension://fixture/tabs/workspace.html"),true)
    await receive({type:"obsidian.status",native:true,ok:true,id:client.wire.at(-1).id})
    assert.equal(replies.at(-1).ok,true)
  } finally {relay.disconnect()}
})

test("actual SW rejects page senders and missing gestures while preserving the legacy export ack",()=>{
  const {client,relay,replies,route}=producer()
  try {
    for(const type of ["obsidian.pick_vault_folder","obsidian.refresh_profile","obsidian.forget","thread.export_obsidian"]){
      route({type})
      route({type,user_gesture:true},"https://example.invalid/")
      route({type,user_gesture:true},undefined,1)
      route({type,user_gesture:true},"chrome-extension://fixture/tabs/embedded-terminal.html")
      client.connected=false
      route({type,user_gesture:true})
      client.connected=true
    }
    assert.equal(replies.length,20)
    assert.ok(replies.every(r=>r.ok===false))
    assert.equal(client.wire.length,0)
    client.native=false
    route(requested)
    assert.equal(replies.at(-1).ok,true)
    assert.deepEqual(client.wire,[requested])
  }finally{relay.disconnect()}
})

test("browser download needs native approval for the same thread and cannot use paths as file names",async()=>{
  const global = globalThis as any
  const previous={chrome:global.chrome,document:global.document}
  const clicks:string[]=[],actions:any[]=[],wire:any[]=[]
  let response:any
  global.chrome={runtime:{async sendMessage(req:unknown){wire.push(req);return response}}}
  global.document={createElement(){return {download:"",click(){clicks.push(this.download)}}}}
  try {
    for(const patch of [{ok:false},{native:false},{thread_id:"other"},{format:"exe"},{content:""},{filename:"../bad.md"},{}]){
      response={...approved,...patch}
      exportObsidian(action=>actions.push(action),requested)
      await new Promise<void>(resolve=>setTimeout(resolve,0))
    }
    assert.ok(wire.every(m=>m.user_gesture===true))
    assert.deepEqual(clicks,["export.md","note.md"])
    const finishes=actions.filter(a=>a.type==="SET_SUMMARIZING_THREAD"&&a.threadId===null)
    assert.equal(finishes.length,6) // The legacy client awaits its broadcast.
  }finally{Object.assign(global,previous)}
})

test("native settings explain local-only analysis and separate consent before enabling a picker",()=>{
  const page = renderToStaticMarkup(React.createElement(NativeObsidianSettings,{active:true,connected:false}))
  assert.match(page,/不会写入笔记库/)
  assert.match(page,/无需选择笔记库也能导出/)
  assert.match(page,/请先连接桌面版/)
  assert.equal(page.match(/disabled=""/g)?.length,4)
})
