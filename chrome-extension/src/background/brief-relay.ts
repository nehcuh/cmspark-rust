import { workspaceSenderAllowed } from "./workspace-sender"

type Client = {
  getState(): string
  isNativeDesktop(): boolean
  desktopBrowserConnectionCurrent(): () => boolean
  send(frame: object): boolean
}
type Reply = (message: unknown) => void
const unavailable = { error: "尚未收到桌面回执，请刷新核对。未自动重发。" }
const actions = ["brief.status", "brief.preview", "brief.start", "brief.stop", "brief.retry", "brief.split", "brief.clear", "brief.cancel"]

// A panel can close before the desktop commits. Invalidate its old run in
// other panels from the relay, without broadcasting the private reply.
function invalidate(thread: string, previous: string, current: string | null) {
  const channel = new BroadcastChannel("brief-status-" + thread)
  try {
    channel.postMessage({ thread_id: thread, run_id: previous, next_id: current })
  } finally {
    channel.close()
  }
}

// Material, review token and responses belong only to this requesting document.
// Don't publish them on the runtime event bus or queue commands across sockets.
export function createBriefRelay() {
  const pending = new Map<string, Reply>()
  function forward(message: any, sender: chrome.runtime.MessageSender | undefined, extensionId: string, client: Client | undefined, reply: Reply) {
    const { thread_id: thread, type } = message
    if (!workspaceSenderAllowed(sender, extensionId) || !client?.isNativeDesktop() || client.getState() !== "connected" ||
        pending.size >= 12 || !actions.includes(type) || "id" in message || message.user_gesture !== true ||
        typeof thread !== "string" || !/^[A-Za-z0-9:_-]{1,128}$/.test(thread)) {
      reply({ error: "请在已连接桌面版的对话侧栏中操作。" })
      return false
    }
    const current = client.desktopBrowserConnectionCurrent()
    const id = "brief:" + crypto.randomUUID()
    const expected = type === "brief.preview" ? "brief.previewed" : "brief.state"
    const timer = setTimeout(() => finish(unavailable), 12000)
    function finish(response: unknown) {
      if (!pending.delete(id)) return
      clearTimeout(timer)
      try { reply(response) } catch { /* requesting document closed */ }
    }
    pending.set(id, (msg: any) => {
      if (!current() || msg?.thread_id !== thread) return finish(unavailable)
      if (msg.type === "error" && (!msg.request_type || msg.request_type === type) && typeof msg.error === "string") {
        return finish({ error: msg.error })
      }
      if (msg.type !== expected) return finish(unavailable)
      finish(msg)
      const previous = message.run_id
      if (typeof previous !== "string" || !previous || msg.error !== undefined) return
      if (type === "brief.clear" && msg.run === null) invalidate(thread, previous, null)
      if (["brief.start", "brief.retry", "brief.split"].includes(type) && typeof msg.run?.run_id === "string" &&
          msg.run.run_id && msg.run.run_id !== previous) invalidate(thread, previous, msg.run.run_id)
    })
    try {
      if (current() && client.send({ ...message, id })) return true
    } catch { /* no verified receipt */ }
    finish(unavailable)
    return false
  }
  function receive(msg: any) {
    if (typeof msg?.id === "string" && msg.id.startsWith("brief:")) {
      pending.get(msg.id)?.(msg)
      return true
    }
    return msg?.type === "brief.state" || msg?.type === "brief.previewed"
  }
  function disconnect() {
    for (const receive of pending.values()) receive(undefined)
  }
  return { forward, receive, disconnect }
}
