import test from "node:test"
import assert from "node:assert/strict"
import { readFileSync } from "node:fs"
import ts from "typescript"
import React from "react"
import { renderToStaticMarkup } from "react-dom/server"
import * as storeModule from "../src/sidepanel/store/agentStore"
import { KnowledgeSubPanel } from "../src/sidepanel/components/KnowledgeSubPanel"
import { workspaceSenderAllowed } from "../src/background/workspace-sender"
import { projectMetadataSenderAllowed } from "../src/background/project-metadata"

test("actual directory router requires a paired panel and never upgrades document references to program grants",()=>{
  const file="src/background/index.ts"
  const tree=ts.createSourceFile(file,readFileSync(file,"utf8"),ts.ScriptTarget.Latest,true)
  const handler=tree.statements.find(n=>ts.isFunctionDeclaration(n)&&n.name?.text==="handleRuntimeMessage")
  if(!handler) throw Error("missing service worker router")
  const source=ts.transpileModule(handler.getText(tree)+"\nreturn handleRuntimeMessage",{compilerOptions:{target:ts.ScriptTarget.ES2022,module:ts.ModuleKind.CommonJS}}).outputText
  const id="fixture", origin="chrome-extension://"+id
  let connected=true,native=true
  const sent:unknown[]=[]
  const forward=new Function("wsClient","chrome","workspaceSenderAllowed","projectMetadataSenderAllowed",source)(
    {getState:()=>connected?"connected":"connecting",isNativeDesktop:()=>native,send:(m:unknown)=>{sent.push(m);return true}},
    {runtime:{id}},workspaceSenderAllowed,projectMetadataSenderAllowed)
  function route(message:unknown,url=origin+"/sidepanel.html",frameId=0){
    let accepted=false
    forward(message,(reply:{ok:boolean})=>{accepted=reply.ok},{id,url,frameId})
    return accepted
  }
  const docs={type:"workspace.pick",id:"packs-picker:fixture",thread_id:"first"}
  const code={type:"workspace.pick",request_id:"workspace-pick:fixture",thread_id:"first"}
  assert.equal(route(docs),true)
  assert.equal(route(code),true)
  native=false
  assert.equal(route(docs),true)
  assert.deepEqual(sent,[{...docs,purpose:"documents"},code,docs])
  native=true
  const imports=["knowledge.import_directory","knowledge.import_local_file","skill.import-folder","skill.import-path"]
  for(const type of imports) assert.equal(route({type,user_gesture:true}),true)
  for(const type of [...imports,"workspace.pick","workspace.clear","workspace.set","project_directory.get","project_directory.pick","project_directory.migration.confirm"]){
    assert.equal(!route({type},"https://example.invalid/"),true)
    assert.equal(!route({type},origin+"/sidepanel.html",1),true)
    assert.equal(!route({type},origin+"/tabs/embedded-terminal.html"),true)
    connected=false
    assert.equal(!route({type}),true)
    connected=true
  }
  assert.equal(sent.length,3+imports.length)
})

test("desktop data capability changes picker labels and a stale cancel cannot dismiss a newer preview",()=>{
  const store=storeModule as any
  const previous=store.useAgentStore
  try{
    const active=store.agentReducer({...store.initialState,connectionState:"connected"},{
      type:"SET_SKILLS",skills:[],nativeDocuments:true,
    })
    store.useAgentStore=()=>({state:active,dispatch(){throw Error("render cannot begin an import")}})
    const native=renderToStaticMarkup(React.createElement(KnowledgeSubPanel))
    assert.match(native,/PDF \/ Office/)
    assert.match(native,/512 KiB/)
    assert.doesNotMatch(native,/导入 URL/)
    const legacy=store.agentReducer(active,{type:"SET_SKILLS",skills:[],nativeDocuments:false})
    store.useAgentStore=()=>({state:legacy,dispatch(){}})
    assert.match(renderToStaticMarkup(React.createElement(KnowledgeSubPanel)),/导入 URL/)
    const pending=store.agentReducer(active,{type:"SET_KNOWLEDGE_PREVIEW",pendingId:"current",preview:{preview:"waiting",payload:{}}})
    assert.equal(store.agentReducer(pending,{type:"CLEAR_KNOWLEDGE_PREVIEW",replyId:"late"}),pending)
    assert.equal(store.agentReducer(pending,{type:"CLEAR_KNOWLEDGE_PREVIEW",replyId:"current"}).knowledgePreview,null)
  }finally{
    store.useAgentStore=previous
  }
})
