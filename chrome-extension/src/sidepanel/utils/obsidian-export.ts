import type { AgentAction } from "../store/agentStore"

type Request = {
  type: "thread.export_obsidian"
  scope: "single" | "qa_pair" | "thread" | "summary"
  thread_id: string
  anchor_message_id?: string
  include_reasoning: boolean
}

export function downloadMarkdown(reply:{filename?:string;content?:string}):boolean {
  if(typeof reply.content!=="string"||!reply.content)return false
  const filename=reply.filename ?? ""
  const safe=typeof filename==="string" && filename.length<=225 && !filename.startsWith(".") &&
    !/[\x00-\x1f\x7f<>:"/\\|?*\u202a-\u202e\u2066-\u2069]/.test(filename) && /\.md$/i.test(filename)
  const link=document.createElement("a")
  const url=URL.createObjectURL(new Blob([new TextEncoder().encode(reply.content)],{type:"text/markdown"}))
  try{
    link.href=url
    link.download=safe?filename:"export.md"
    link.click()
  }finally{
    URL.revokeObjectURL(url)
  }
  return true
}

export function exportObsidian(dispatch:(action:AgentAction)=>void,request:Request) {
  const finish=()=>{
    if(request.scope==="summary")dispatch({type:"SET_SUMMARIZING_THREAD",threadId:null})
  }
  function failed(reason?:string) {
    finish()
    dispatch({type:"SET_PROCESSING_STATUS",status:reason||"笔记导出未完成，请检查桌面连接。"})
  }
  void chrome.runtime.sendMessage({...request,user_gesture:true}).then(reply=>{
    if(!reply?.ok){failed(reply?.error);return}
    if(reply.native!==true)return // Companion sends a separate legacy download frame.
    if(reply.type!=="thread.exported_obsidian" || reply.thread_id!==request.thread_id ||
       reply.format!=="markdown" || !downloadMarkdown(reply)){failed();return}
    finish()
  }).catch(()=>failed())
}
