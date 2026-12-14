import { workspaceSenderAllowed } from "./workspace-sender"

type Client = {
  send(data: object): boolean
  getState(): string
  isNativeDesktop(): boolean
  desktopBrowserConnectionCurrent(): () => boolean
}
type Respond = (reply: any) => void
type Pending = {
  key: string
  native: boolean
  family?: string
  current: () => boolean
  finish: Respond
}
const status = "enterprise.session_trust.status"
const revoked = "enterprise.session_trust.revoked"
const refused = { ok: false, error: "桌面端尚未确认，请刷新后重试。" }
const validFamily = (v: unknown) => v === "netsec" || v === "shell"
const validTime = (v: number) => Number.isSafeInteger(v) && v >= 0 && v <= 30 * 60_000

// Never pass a grant from a different socket, thread or tool family to the UI.
// The native host has no policy source for the legacy session-trust tools.
function project(reply: any, owner: Pending) {
  const type = owner.family ? revoked : status
  if (!owner.current() || reply.type !== type || reply.trust_key !== owner.key ||
      reply.ok === false || reply.error || (owner.family && reply.family !== owner.family)) return refused
  const receipt = { ok: true, type, trust_key: owner.key, ...(owner.family ? {family: owner.family} : {}) }
  if (owner.native) {
    if (reply.available !== false || reply.mode !== "manual" || reply.grant !== null ||
        (owner.family && reply.revoked !== false)) return refused
    return { ...receipt, available: false, grant: null, ...(owner.family ? { revoked: false } : {}) }
  }
  if (owner.family) return { ...receipt, revoked: true }
  if (reply.grant === null) return { ...receipt, grant: null }
  const { families, remaining_shell_ms, remaining_netsec_ms } = reply.grant || {}
  if (!Array.isArray(families) || !families.length || families.length > 2 ||
      !families.every(validFamily) || new Set(families).size !== families.length ||
      !validTime(remaining_shell_ms) || !validTime(remaining_netsec_ms) ||
      (remaining_shell_ms && !families.includes("shell")) ||
      (remaining_netsec_ms && !families.includes("netsec"))) return refused
  return { ...receipt, grant: { families, remaining_shell_ms, remaining_netsec_ms } }
}

/** Reply to the requesting extension document only, after the desktop receipt.
 * This channel cannot create grants, approve tools or change security settings. */
export function createEnterpriseTrustRelay() {
  const pending = new Map<string, Pending>()

  function forward(message: any, sender: chrome.runtime.MessageSender | undefined, extensionId: string,
                   client: Client, respond: Respond) {
    const thread = message.thread_id
    const revoke = message.type === "enterprise.session_trust.revoke"
    const family = revoke && message.family === undefined ? "all" : message.family
    if ((!revoke && message.type !== status) ||
        Object.keys(message).some(k => k !== "type" && k !== "thread_id" && !(revoke && k === "family")) ||
        (revoke && family !== "all" && !validFamily(family)) ||
        typeof thread !== "string" || !/^[A-Za-z0-9:_-]{1,128}$/.test(thread) ||
        !workspaceSenderAllowed(sender, extensionId) || client.getState() !== "connected" || pending.size >= 8) {
      respond(refused)
      return false
    }
    const id = "enterprise:" + crypto.randomUUID()
    const current = client.desktopBrowserConnectionCurrent()
    const timer = setTimeout(() => finish(refused), 5_000)
    function finish(receipt: any) {
      if (!pending.delete(id)) return
      clearTimeout(timer)
      try { respond(receipt) } catch { /* the originating tab closed */ }
    }
    pending.set(id, { key: "thread:" + thread, native: client.isNativeDesktop(), family, current, finish })
    try {
      if (current() && client.send({ type: message.type, thread_id: thread, ...(revoke ? {family} : {}), id })) return true
    } catch { /* an unsent frame has no receipt */ }
    finish(refused)
    return false
  }

  function receive(reply: any) {
    if (typeof reply?.id !== "string" || !reply.id.startsWith("enterprise:")) return false
    const owner = pending.get(reply.id)
    if (owner) owner.finish(project(reply, owner))
    return true
  }

  function disconnect() {
    for (const owner of pending.values()) owner.finish(refused)
  }
  return { forward, receive, disconnect }
}
