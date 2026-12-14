import { useEffect, useRef, useState } from "react"
import { useAgentStore } from "../store/agentStore"
import { tokens } from "../ui/tokens"

type State = {
  status: "loading" | "none" | "granted" | "revoking" | "unknown"
  label?: string
}
type Send = (request: object) => Promise<any>

// One request owner per selection. A slower poll cannot supersede a revoke
// receipt. Losing a reply never means a grant was removed.
export function enterpriseSession(thread: string, send: Send, publish: (value: State) => void) {
  let revision = 0
  let closed = false
  let revoking = false
  let label = ""
  async function request(revoke: boolean) {
    if (closed || revoking || (revoke && !label)) return
    const seq = ++revision
    if (revoke) {
      revoking = true
      publish({status: "revoking", label})
    }
    const type = revoke ? "enterprise.session_trust.revoke" : "enterprise.session_trust.status"
    let result
    try { result = await send({ type, thread_id: thread }) } catch { /* disconnected */ }
    if (closed || revision !== seq) return
    revoking = false
    const valid = result?.ok === true && result.trust_key === "thread:" + thread
    if (!valid || (revoke
      ? result.type !== "enterprise.session_trust.revoked" || result.family !== "all" || result.revoked !== true
      : result.type !== type || result.grant === undefined)) {
      publish({ status: "unknown", label })
      return
    }
    label = ""
    if (!revoke && result.grant) {
      const grant = result.grant
      label = (["shell", "netsec"] as const)
        .filter(name => grant.families.includes(name) && grant["remaining_" + name + "_ms"] > 0)
        .map(name => name + " 约 " + Math.ceil(grant["remaining_" + name + "_ms"] / 60_000) + " 分钟")
        .join(" · ")
    }
    publish({ status: label ? "granted" : "none", label })
  }
  return { refresh: () => request(false), revoke: () => request(true), close: () => { closed = true } }
}

export function useEnterpriseSession(enabled = true) {
  const { state } = useAgentStore()
  const thread = state.activeThreadId
  const scope = enabled && thread && state.connectionState === "connected" && !state.config.native_approval_policy
    ? JSON.stringify([thread, state.activeThreadSelectionRevision, state.codingHistoryConnectionRevision])
    : null
  const [view, setView] = useState<{scope: string, value: State} | null>(null)
  const session = useRef<ReturnType<typeof enterpriseSession> | null>(null)
  useEffect(() => {
    setView(null)
    if (!scope || !thread) return
    const owner = enterpriseSession(thread, msg => chrome.runtime.sendMessage(msg), value => setView({scope, value}))
    session.current = owner
    const timer = setInterval(owner.refresh, 15_000)
    return () => {
      session.current = null
      owner.close()
      clearInterval(timer)
    }
  }, [scope, thread])
  const confirm = state.pendingSecurityConfirmations.length > 0
  useEffect(() => { void session.current?.refresh() }, [scope, confirm])
  const value: State = scope && view?.scope === scope ? view.value : {status:"loading"}
  return { scope, value, revoke: () => session.current?.revoke(), refresh: () => session.current?.refresh() }
}

export function EnterpriseSessionInfo({session}: {session: ReturnType<typeof useEnterpriseSession>}) {
  const { status, label } = session.value
  if (!session.scope) return null
  return <div style={{ display: "flex", flexWrap: "wrap", gap: 6, alignItems: "center", fontSize: 12 }}>
    <span role="status">{status === "granted" ? "企业信任中 · " + label
      : status === "revoking" ? "正在核实撤销结果…"
      : status === "unknown" ? "企业信任状态未确认，请重试"
      : status === "loading" ? "正在核对企业信任…" : "当前对话没有企业会话授权"}</span>
    {label && <button type="button" disabled={status === "revoking"} onClick={session.revoke}
      style={{color:tokens.danger, background:tokens.dangerSoft, border:"none", borderRadius:6, padding:"3px 8px"}}>
      撤销</button>}
    {status === "unknown" && <button type="button" onClick={session.refresh}>刷新</button>}
  </div>
}

export function EnterpriseSessionSettings({ active }: { active: boolean }) {
  const session = useEnterpriseSession(active)
  return <EnterpriseSessionInfo session={session} />
}
