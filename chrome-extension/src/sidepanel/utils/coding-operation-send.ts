import type { AgentAction, AgentState, CodingSessionState } from "../store/agentStore"
import { pendingDraft, type DraftOutcome } from "../coding-handoff/drafts"

export type CodingSelectionCapture = { threadRevision: number; selectionRevision: number }
export function captureCodingSelection(state: Pick<AgentState, "activeThreadSelectionRevision" | "activeCodingSelectionRevision">): CodingSelectionCapture {
  return { threadRevision: state.activeThreadSelectionRevision, selectionRevision: state.activeCodingSelectionRevision }
}
type Request = { type: "acp.session.prompt" | "acp.session.followup" | "acp.apply_diff" | "acp.ui_start"; text?: string; goal?: string; mode?: string; cloud_disclosure_accepted?: boolean; agent_id?: string; workspace_root?: string; page_context?: string; page_url?: string; page_title?: string; repo_hint?: string }
type Pending = CodingSelectionCapture & { sessionId: string; threadId: string; requestType: Request["type"]; submissionId?: string; native?: boolean; timer?: number }
const pending = new Map<string, Pending>()
const key = (row: Pick<Pending, "sessionId" | "threadId" | "requestType">) => JSON.stringify([row.threadId, row.sessionId, row.requestType])

/** Disconnect/unmount retires only local feedback correlation, never execution authority. */
function retire(row: Pending) {
  if (row.timer !== undefined) window.clearTimeout(row.timer)
  pending.delete(key(row))
}
export function clearCodingOperationFeedback(): void { for (const row of pending.values()) retire(row) }

/** Consume a single actual reply only when its original local request can be identified. */
export function takeCodingOperationReply(message: Record<string, unknown>, dispatch?: (action: AgentAction) => void): AgentAction | null {
  if (message.type === "error" && (message.family !== "acp" || message.request_type === "acp.session.cancel")) return null
  if (typeof message.thread_id !== "string") return null
  const nativeId = typeof message.submission_id === "string" ? message.submission_id : undefined
  const ownerRows = [...pending.values()].filter(row => row.threadId === message.thread_id &&
    (row.native ? row.submissionId === nativeId : !nativeId))
  const report = (submissionId: string, outcome: DraftOutcome) =>
    dispatch?.({type:"ACP_DRAFT_RECEIPT", threadId:message.thread_id as string, submissionId, outcome})
  if (message.type === "acp.session.event") {
    if (nativeId && ["completed","failed","stopped","rejected","unknown"].includes(String(message.turn_outcome))) {
      report(nativeId, message.turn_outcome as DraftOutcome)
      for (const entry of ownerRows) retire(entry)
    }
    return null
  }
  const requestType = message.type === "error" ? message.request_type
    : message.type === "acp.ui_start.accepted" || message.type === "acp.ui_start.denied" ? "acp.ui_start"
    : message.type === "acp.apply_diff.result" || message.type === "acp.apply_diff.denied" ? "acp.apply_diff"
    : message.type === "acp.session.prompt.accepted" || message.type === "acp.session.prompt.denied" ? "acp.session.prompt" : undefined
  if (typeof message.session_id !== "string" && !(nativeId && message.type === "error")) return null
  let matches = ownerRows.filter(row => row.sessionId === message.session_id && row.requestType === requestType)
  if (nativeId && message.type === "error") matches = ownerRows
  if (!matches.length && typeof message.parent_session_id === "string") {
    matches = ownerRows.filter(row => row.sessionId === message.parent_session_id &&
      (row.requestType === "acp.session.followup" && (requestType === "acp.ui_start" || requestType === "acp.session.followup") || row.requestType === "acp.session.prompt" && requestType === "acp.session.prompt"))
  }
  if (!matches.length && message.parent_session_id === undefined && requestType === "acp.ui_start") {
    matches = ownerRows.filter(row => row.sessionId === "" && row.requestType === "acp.ui_start")
  }
  if (matches.length !== 1) return null // missing/ambiguous old wire cannot borrow today's view
  const row = matches[0]!
  retire(row)
  const error = message.error === "user_denied" ? "已拒绝本次请求。"
    : typeof message.error === "string" && message.error ? message.error
    : message.type === "error" || message.type === "acp.ui_start.denied" || message.type === "acp.session.prompt.denied" || message.type === "acp.apply_diff.denied" ? "编程请求已取消。" : ""
  if (row.submissionId) report(row.submissionId, message.turn_outcome === "unknown" ? "unknown"
    : error ? "rejected" : row.native ? "accepted" : "completed")
  return error ? { type: "ACP_OPERATION_ERROR", ...row, error } : { type: "ACP_OPERATION_SETTLED", ...row,
    ...(typeof message.session_id === "string" && message.session_id !== row.sessionId ? { resultSessionId: message.session_id } : {}) }
}

/** Forwarding is not execution success. Captures stay local, never on wire or in persistence. */
export function sendCodingOperation(
  session: Pick<CodingSessionState, "sessionId" | "threadId">,
  dispatch: (action: AgentAction) => void,
  request: Request,
  capture: CodingSelectionCapture,
  current: () => boolean = () => true,
  onForwardResult?: (error: string | null) => void,
  draft?: { state: Pick<AgentState,"acpNative" | "codingDrafts" | "connectionState">; text:string },
): boolean {
  if (!current()) return false
  const identity = { sessionId: session.sessionId, threadId: session.threadId, ...capture }
  const row: Pending = { ...identity, requestType: request.type,
    ...(draft ? { submissionId:crypto.randomUUID(), native:draft.state.acpNative === true } : {}) }, id = key(row)
  if (draft && draft.state.connectionState !== "connected") {
    dispatch({type:"ACP_OPERATION_ERROR",...identity,error:"尚未连接桌面端。草稿已保留，没有发送。"})
    return false
  }
  if (pending.has(id) || pending.size >= 64 ||
      (draft && (pendingDraft(draft.state.codingDrafts,session.threadId) ||
        [...pending.values()].some(p => p.threadId === session.threadId && p.submissionId)))) {
    dispatch({ type: "ACP_OPERATION_ERROR", ...identity, error: "该编程操作仍在等待本机回执，请勿重复发送；连接中断后请重新核对。" })
    return false
  }
  pending.set(id, row)
  if (draft && row.submissionId) {
    const submissionId = row.submissionId
    dispatch({type:"ACP_DRAFT_SUBMIT", ...identity, text:draft.text, submissionId})
    // Losing the approval reply on an otherwise open connection is possible.
    // Trigger read-only reconciliation, never a new operation.
    row.timer = window.setTimeout(() => {
      if (pending.get(id) !== row) return
      retire(row)
      dispatch({type:"ACP_DRAFT_RECEIPT",threadId:identity.threadId,submissionId,outcome:"unknown"})
    }, 95_000)
  }
  dispatch({ type: "ACP_OPERATION_REQUEST", ...identity })
  const observe = (response: { ok?: boolean; error?: unknown } | undefined, thrown?: string) => {
    if (pending.get(id) !== row) return
    const error = thrown || chrome.runtime.lastError?.message ||
      (response?.ok === true ? "" : typeof response?.error === "string" && response.error
        ? response.error : "编程请求尚未确认转发，请检查连接后再决定是否重试。")
    if (error) {
      retire(row)
      if (row.submissionId) dispatch({type:"ACP_DRAFT_RECEIPT", threadId:session.threadId, submissionId:row.submissionId,
        outcome:response?.ok === false || thrown ? "rejected" : "unknown"})
      dispatch({ type: "ACP_OPERATION_ERROR", ...identity, error })
      if (current()) onForwardResult?.(error)
    } else if (current()) onForwardResult?.(null)
  }
  try {
    chrome.runtime.sendMessage({ ...request, ...(row.native ? {submission_id:row.submissionId} : {}),
      ...(identity.sessionId ? { session_id: identity.sessionId } : {}), thread_id: identity.threadId }, observe)
  } catch (error) { observe(undefined, error instanceof Error ? error.message : "编程请求转发失败，请检查连接。") }
  return true
}
