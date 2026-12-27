import { getActiveTabContext, withHostnameBudget } from "./active-tab-hostname"
import { workspaceSenderAllowed } from "./workspace-sender"

type Client = {
  isNativeDesktop(): boolean
  desktopBrowserConnectionCurrent(): () => boolean
  send(data: object): boolean
}
type Reply = (response: any) => void

// Keep the current question, matches and receipt within the requesting
// extension document and the paired workspace. Never broadcast them.
type Hint = Awaited<ReturnType<typeof getActiveTabContext>> & { pin?:string }
export function createContextMatchRelay(read:()=>Promise<Hint|undefined> = getActiveTabContext) {
  type Owner = {thread:string; afterRun?:string; document:string; current:()=>boolean; pin?:string; destination?:boolean}
  let pending: (Owner & {id:string, finish:Reply}) | undefined
  let reviewed: (Owner & {token:string}) | undefined
  const changed = {ok:false, error:"连接或选择已变化，请重新查找。"}
  function disconnect() { reviewed=undefined;pending?.finish(changed) }
  function claim(message:any, sender:chrome.runtime.MessageSender, receipt?:{pin?:string}) {
    if (!reviewed || reviewed.document!==sender.documentId || !workspaceSenderAllowed(sender,chrome.runtime.id) ||
        reviewed.thread!==message.threadId || reviewed.afterRun!==message.fleet_after_run_id || (message.context_review?.token ?? message.siteReview)!==reviewed.token) return false
    if (receipt) receipt.pin = reviewed.pin
    const current=reviewed.current
    reviewed=undefined
    return current()
  }
  function forward(message:any, sender:chrome.runtime.MessageSender, client:Client, respond:Reply) {
    if (!workspaceSenderAllowed(sender,chrome.runtime.id) || !sender.documentId) {
      respond({ok:false,reason:"panel"})
      return false
    }
    if (!client.isNativeDesktop() ||
        message.user_gesture !== true || typeof message.thread_id !== "string" || !message.thread_id ||
        typeof message.message !== "string" || !message.message.trim() || message.message.length>131072) {
      respond(changed)
      return false
    }
    disconnect()
    const id="context-match:"+crypto.randomUUID()
    const thread=message.thread_id
    const current=client.desktopBrowserConnectionCurrent()
    const timer=setTimeout(()=>finish({...changed, reason:"timeout"}),8000)
    function finish(reply:any) {
      if (pending?.id!==id) return
      pending=undefined
      clearTimeout(timer)
      try { respond(reply) } catch { /* Panel closed */ }
    }
    const destination = message.requested_site === true
    const afterRun = message.fleet_after_run_id
    pending={id,thread,afterRun,current,document:sender.documentId,finish,destination}
    void (async()=>{
      const hint=!destination && message.include_page===true ? await withHostnameBudget(read, 1200) : undefined
      if (!destination && pending?.id===id && message.include_page===true) pending.pin = hint?.pin ?? ""
      if (pending?.id!==id || !current() || !client.send({type:"knowledge.match_context",id,
          thread_id:thread,message:message.message,user_gesture:true,
          ...(typeof message.previous_token==="string" && message.previous_token.length<=64 && { previous_token:message.previous_token }),
          ...(afterRun && { fleet_after_run_id: afterRun }),
          ...(destination ? {requested_site:true} : {}),
          ...(hint?.hostname ? {hostname:hint.hostname} : {})})) finish(changed)
    })().catch(()=>finish(changed))
    return true
  }
  function receive(reply:any) {
    if (typeof reply?.id!=="string" || !reply.id.startsWith("context-match:")) return false
    if (pending && pending.id===reply.id) {
      const ok=pending.current() && reply.type==="knowledge.context_matches" && reply.native===true
        && reply.thread_id===pending.thread && typeof reply.token==="string" && Array.isArray(reply.choices)
      if (ok && (reply.choices.length || pending.pin !== undefined || pending.destination)) reviewed={thread:pending.thread,afterRun:pending.afterRun,current:pending.current,
        document:pending.document,token:reply.token,pin:pending.pin}
      pending.finish(ok?reply:{ok:false,reason:reply?.error==="请在空闲的主对话中查找资料。"?"busy":
        reply?.error==="storage_error"?"storage":reply?.type==="error"?"declined":"mismatch",
        error:"请选用已启用的模型，在空闲主对话中重试。"})
    }
    return true
  }
  function release(document:string) {
    if (reviewed?.document === document) reviewed = undefined
    if (pending?.document === document) pending.finish(changed)
  }
  return {forward,receive,disconnect,claim,release}
}

export function bindContextReviewPort(port:chrome.runtime.Port,
    dispatch:(message:any,respond:Reply,sender:chrome.runtime.MessageSender)=>boolean,
    release:(owner:string)=>void) {
  if (!workspaceSenderAllowed(port.sender,chrome.runtime.id)) { port.disconnect(); return }
  const owner = "review-port:" + crypto.randomUUID()
  const sender = {...port.sender, documentId:owner}
  let phase: "match" | "waiting" | "send" | "done" = "match"
  port.onDisconnect.addListener(()=>{ phase="done"; release(owner) })
  port.onMessage.addListener(message=>{
    const matching = phase==="match" && message?.type==="knowledge.match_context"
    const sending = phase==="send" && message?.type==="chat.send" &&
      (message.siteReview!==undefined || message.context_review!==undefined)
    if (!matching && !sending) { phase="done"; release(owner); port.disconnect(); return }
    phase="waiting"
    try {
      dispatch(message, reply=>{
        if (phase!=="waiting") return
        phase = matching && reply?.native && reply.token ? "send" : "done"
        try { port.postMessage(reply) } catch { release(owner) }
      }, sender)
    } catch { release(owner); port.disconnect() }
  })
}
