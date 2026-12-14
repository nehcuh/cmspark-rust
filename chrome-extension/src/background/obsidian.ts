import { workspaceSenderAllowed } from "./workspace-sender"

type Client = {
  send(data: object): boolean
  getState(): string
  desktopBrowserConnectionCurrent(): () => boolean
}
type Respond = (reply: any) => void

/** The originating runtime request owns its download. Do not broadcast vault
 * paths, profile decisions, or generated notes to other extension documents. */
export function createObsidianRelay(){
  const pending = new Map<string,{expected:string; thread?:string; current:()=>boolean; finish:Respond}>()
  function forward(message:any,sender:chrome.runtime.MessageSender|undefined,extensionId:string,client:Client,respond:Respond){
    const expected=message.type==="thread.export_obsidian" ? "thread.exported_obsidian"
      : message.type==="obsidian.pick_vault_folder" ? "obsidian.vault_folder_picked"
      : message.type==="obsidian.refresh_profile" ? "obsidian.profile_ready"
      : ["obsidian.status","obsidian.forget"].includes(message.type) ? "obsidian.status" : ""
    if(!expected || (message.type!=="obsidian.status" && message.user_gesture!==true) || !workspaceSenderAllowed(sender,extensionId) || client.getState()!=="connected" || pending.size>=8){
      respond({ok:false,error:"请从已连接的面板操作，或稍后重试。"})
      return false
    }
    const id="notes:"+crypto.randomUUID()
    const current=client.desktopBrowserConnectionCurrent()
    const timer=setTimeout(()=>finish({ok:false,error:"笔记操作已超时，请刷新后重新核对。"}),125000)
    function finish(reply:any){
      if(!pending.delete(id))return
      clearTimeout(timer)
      try{respond(reply)}catch{/* The originating panel was closed. */}
    }
    pending.set(id,{expected,thread:message.thread_id,current,finish})
    try{
      if(!current() || !client.send({...message,id})){
        finish({ok:false,error:"连接已变化，未确认导出。"})
        return false
      }
      return true
    }catch{
      finish({ok:false,error:"请重新连接桌面版。"})
      return false
    }
  }
  function receive(reply:any){
    const id=reply?.id
    if(typeof id!=="string"||!id.startsWith("notes:"))return false
    const owner=pending.get(id)
    if(!owner)return reply.native===true || (reply.type==="error" && /^notes:[a-f0-9-]{36}$/.test(id))
    if(!owner.current() || reply.type!==owner.expected || reply.native!==true ||
        (reply.ok===true && owner.thread!==undefined && reply.thread_id!==owner.thread)){
      owner.finish({ok:false,error:"操作未确认，请返回桌面核对。"})
    }else owner.finish(reply)
    return true
  }
  function disconnect(){
    for(const owner of pending.values())owner.finish({ok:false,error:"已断开连接，未确认笔记操作。"})
  }
  return {forward,receive,disconnect}
}
