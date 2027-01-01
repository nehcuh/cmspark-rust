import { workspaceSenderAllowed } from "./workspace-sender"

type Client = {
  getState(): string
  isNativeDesktop(): boolean
  desktopBrowserConnectionCurrent(): () => boolean
  send(frame: object): boolean
}
const unavailable = {error:"未确认此窗口的工作目录，请重新打开编程接力核对。"}
const prefix = "acp-private:"

// Side panels share one socket. Chrome can report -1 for a real side
// panel's runtime context. Its own windows.getCurrent() remains available.
async function ownerWindow(sender:chrome.runtime.MessageSender) {
  if (sender.tab && sender.tab.windowId > 0) return sender.tab.windowId
  if (!sender.documentId || !chrome.runtime.getContexts) return
  const contexts = await chrome.runtime.getContexts({documentIds:[sender.documentId]}).catch(()=>[])
  const context = contexts.length === 1 ? contexts[0] : undefined
  if (context && context.documentId === sender.documentId) return context.windowId
}

export function createAcpWorkspaceRelay(resolveWindow = ownerWindow) {
  const pending = new Map<string, (message?:any)=>void>()
  function forward(message:any, sender:chrome.runtime.MessageSender | undefined, extensionId:string,
                   client:Client | undefined, reply:(message:any)=>void) {
    const {thread_id, request_id, type} = message
    const list = type === "acp.sessions.list"
    if (!sender || !workspaceSenderAllowed(sender,extensionId) || !client?.isNativeDesktop() ||
        client.getState() !== "connected" || pending.size >= 24 ||
        !(list ? message.include_current_workspace === true : type === "workspace.pick" && !message.purpose) ||
        typeof request_id !== "string" || !/^[A-Za-z0-9:_-]{1,100}$/.test(request_id) ||
        typeof thread_id !== "string" || !thread_id || thread_id.length > 256) {
      reply(unavailable)
      return false
    }
    const current = client.desktopBrowserConnectionCurrent()
    const id = prefix + crypto.randomUUID()
    const expected = list ? "acp.sessions.list_result" : "workspace.pick_result"
    const timer = setTimeout(() => finish(),list ? 12000 : 120000)
    function finish(msg?:any) {
      if (!pending.delete(id)) return
      clearTimeout(timer)
      try {
        if (!current() || msg?.thread_id !== thread_id || msg.type !== expected) return reply(unavailable)
        if (list) return reply({...msg,request_id})
        // The native picker includes a thread object for old clients. Never
        // upsert it or expose its private fields to another window.
        reply({type:expected,thread_id,request_id,error:msg.error,cancelled:msg.cancelled,
          path:msg.bound === true ? msg.path ?? msg.thread?.workspace_root : undefined})
      } catch { /* panel closed */ }
    }
    pending.set(id,finish)
    const panelWindow = sender.url === "chrome-extension://" + extensionId + "/sidepanel.html"
      ? message.acp_window_id : undefined
    void resolveWindow(sender).then(nativeId => {
      const windowId = nativeId && nativeId > 0 ? nativeId : panelWindow
      if (!pending.has(id) || !current() || (panelWindow != null && panelWindow !== windowId) ||
          !windowId || !Number.isInteger(windowId) || windowId < 1 ||
          windowId > 2147483647 || !client.send({type,thread_id,request_id:id,acp_window_id:windowId,
            ...(list ? {include_current_workspace:true} : {})})) finish()
    }).catch(() => finish())
    return true
  }
  function receive(msg:any) {
    if (typeof msg?.request_id === "string" && msg.request_id.startsWith(prefix)) {
      pending.get(msg.request_id)?.(msg)
      return true
    }
    return msg?.type === "acp.sessions.list_result" && "current_workspace" in msg
  }
  function disconnect() { for (const finish of pending.values()) finish() }
  return {forward,receive,disconnect}
}
