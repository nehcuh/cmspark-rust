import test from "node:test"
import assert from "node:assert/strict"
import React from "react"
import * as store from "../src/sidepanel/store/agentStore"
import { KnowledgeImportModal } from "../src/sidepanel/components/KnowledgeImportModal"
import { filePreview } from "../src/sidepanel/components/knowledge-file-batch"
import { knowledgeImportSelectionCopy } from "../src/sidepanel/utils/knowledge-import-copy"

// Exercise the modal's real confirm/skip/cancel callbacks and preview reducer.
test("four selected knowledge files are parsed one by one without authorizing model calls", async () => {
  const files = ["change", "rule", "test", "conflict"].map(name => new File([name], name + ".txt"))
  assert.doesNotMatch(knowledgeImportSelectionCopy(files.length,[]),/第一篇|再次导入/)
  const sent:any[] = []
  let accepted = true
  const runtime = { sendMessage:async (frame:any) => { sent.push(frame); return {ok:accepted} } }
  const original = {chrome:(globalThis as any).chrome,FileReader:(globalThis as any).FileReader}
  const readers:Reader[] = []
  class Reader {
    static LOADING = 1
    readyState = 1
    result = ""
    onload!: () => void
    readAsDataURL(file:File) {
      readers.push(this)
      this.result = "data:text/plain;base64," + btoa(file.name)
    }
    abort() { this.readyState = 2 }
    finish() { this.readyState = 2; this.onload() }
  }
  const hooks = {useState:React.useState,useRef:React.useRef,useLayoutEffect:React.useLayoutEffect,useEffect:React.useEffect}
  const originalStore = store.useAgentStore
  let state = store.agentReducer({...store.initialState,connectionState:"connected",activeThreadId:"one"},filePreview(files))
  const dispatch = (action:store.AgentAction) => { state = store.agentReducer(state,action) }
  const slots:any[] = []
  let at = 0
  const effect = (run:()=>any,deps:any[]) => {
    const i = at++, old = slots[i]
    if (old && deps.every((d,k)=>d===old.deps[k])) return
    old?.cleanup?.()
    slots[i] = {deps,cleanup:run()}
  }
  const render = () => { at=0; return KnowledgeImportModal() }
  function children(node:any):any[] {
    if (Array.isArray(node)) return node.flatMap(children)
    return node?.props ? [node,...children(node.props.children)] : []
  }
  function action(name:string) {
    const button = children(render()).find(n=>n.type==="button" && n.props.children===name)
    assert.ok(button && !button.props.disabled,name)
    return button.props.onClick()
  }
  const reply = (id:string,title:string,duplicate=false) => dispatch({
    type:"SET_KNOWLEDGE_PREVIEW",replyId:id,
    preview:{title,preview:title,duplicate_of:duplicate ? {id:"copy",title:"copy"} : undefined},
  })
  const preview = (n:number) => {
    render()
    assert.equal(readers.length,n+1)
    readers[n]!.finish()
    const frame = sent.at(-1)
    assert.equal(frame.type,"knowledge.preview")
    assert.equal("user_gesture" in frame,false)
    assert.equal(frame.file.name,files[n]!.name)
    assert.equal(atob(frame.file.content),files[n]!.name)
    return frame.id
  }
  try {
    Object.assign(globalThis,{chrome:{runtime},FileReader:Reader})
    Object.assign(store,{useAgentStore:()=>({state,dispatch})})
    Object.assign(React,{
      useEffect:effect,useLayoutEffect:effect,
      useRef(value:any) {return slots[at++] ??= {current:value}},
      useState(value:any) {
        const i=at++
        if (!(i in slots)) slots[i]=value
        return [slots[i],(v:any)=>{slots[i]=typeof v==="function"?v(slots[i]):v}]
      },
    })
    const first = preview(0)
    assert.equal(sent.length,1)
    reply(first,"first",true)
    render()
    const inputs = children(render()).filter(n=>n.type==="input")
    inputs[0].props.onChange({target:{value:"edited"}})
    inputs[3].props.onChange({target:{checked:true}})
    await action("仍导入")
    assert.equal(sent[1].file.name,files[0]!.name)
    assert.equal(sent[1].force,true)
    assert.equal(sent[1].pin_thread_id,"one")
    assert.equal(sent[1].title,"edited")
    const second = preview(1)
    reply(second,"second")
    render()
    action("跳过此篇")
    const third = preview(2)
    reply(second,"late",true)
    assert.equal(state.knowledgePreviewPendingId,third)
    reply(third,"third")
    render()
    accepted=false
    await action("确认导入")
    assert.equal(state.knowledgePreview?.title,"third")
    assert.equal(readers.length,3)
    accepted=true
    await action("确认导入")
    const request = sent.at(-1)
    assert.equal(request.type,"knowledge.import")
    assert.equal(request.user_gesture,true)
    assert.equal(request.file.name,files[2]!.name)
    assert.equal(request.title,"third")
    assert.equal(request.force,undefined)
    assert.equal(request.pin_thread_id,undefined)
    render()
    action("取消剩余")
    render()
    readers[3]!.finish()
    assert.equal(state.knowledgePreview,null)
    assert.equal(sent.filter(frame=>frame.type==="knowledge.preview").length,3)
  } finally {
    Object.assign(React,hooks)
    Object.assign(store,{useAgentStore:originalStore})
    Object.assign(globalThis,original)
  }
})
