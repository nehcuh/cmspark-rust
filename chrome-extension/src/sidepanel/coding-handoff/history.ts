import type { CodingSessionEvent } from "../store/agentStore"
import { receiptOutcome } from "./drafts"

/** #732 display-only metadata; never hydrate rich ACP records or action IDs. */
export type CodingHistoryRow = {
  session_id: string; thread_id: string; agent_id: string; mode: "review_readonly" | "propose_diff"
  created_at: string; updated_at: string; observed_state: string; terminal_kind?: "closed" | "cancelled" | "failed"
  source: "live" | "history"; history_status: string
  turn_outcome?: "completed" | "failed" | "rejected" | "stopped" | "unknown"
}
export type CodingHistory = { threadId: string; requestId: string; selectionRevision: number;
  codingRevision?: number; connectionRevision?: number; workspaceRevision?: number
  pending: boolean; status: string; rows: CodingHistoryRow[];
  /** UI-only reference fence; never sent or persisted as historical metadata. */
  runtimeAtRequest?: { sessionId: string; threadId: string } | null
  /** Same UI-only fence for every selectable member; cleared with the matching reply. */
  runtimesAtRequest?: { sessionId: string; threadId: string }[] }
const STATUS = new Set(["ok", "disabled", "unavailable", "invalid", "private_refused", "commit_unknown", "capacity"])
const STATES = new Set(["offered", "confirmed", "running", "handback", "closed"])
const KEYS = new Set(["session_id", "thread_id", "agent_id", "mode", "created_at", "updated_at", "observed_state", "terminal_kind", "source", "history_status", "submission_id", "turn_outcome"])
const bytes = (v: string) => new TextEncoder().encode(v).length
export function nativeWorkspace(value: unknown): string | null {
  return typeof value === "string" && bytes(value) <= 32768 && !/[\x00-\x1f\x7f]/.test(value) &&
    /^(?:\/(?!\/)|[A-Za-z]:[\\/])/.test(value) ? value : null
}
const id = (v: unknown): v is string => typeof v === "string" && !!v && bytes(v) <= 256 && !/[\x00-\x1f\x7f]/.test(v)
const iso = (v: unknown) => typeof v === "string" && /^\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d\.\d{3}Z$/.test(v) && Number.isFinite(Date.parse(v)) && new Date(v).toISOString() === v
// Rows are display-only. An independently authenticated current_turn can
// restore just this peer's live controls, never an old history-only row.
export type CurrentTurn = CodingSessionEvent & {session_id:string; thread_id:string; submission_id:string}
function parseCurrentTurn(message:any): CurrentTurn | undefined {
  const event = message.current_turn
  if (message.status !== "ok" || event?.type !== "acp.session.event" || event.state !== "running" ||
      event.transport !== "acp" || event.thread_id !== message.thread_id ||
      !id(event.submission_id) || !["starting","working","permission","stopping","completed"].includes(event.acp_phase)) return
  const row = message.rows.find((item:CodingHistoryRow) => item.session_id === event.session_id)
  if (!row || row.source !== "live" || row.observed_state !== "running" || row.terminal_kind ||
      row.agent_id !== event.agent_id || row.mode !== event.mode || row.submission_id !== event.submission_id) return
  const retained = event.acp_phase === "completed"
  const outcome = retained ? "completed" : undefined
  const recorded = receiptOutcome(event.submission_id, message.submission_receipts)
  if (event.turn_outcome !== outcome || row.turn_outcome !== outcome || (recorded && recorded !== outcome) ||
      (event.process_retained === true) !== retained || (event.can_follow_up === true) !== retained) return
  return {type:"acp.session.event", state:"running", transport:"acp", session_id:event.session_id,
    thread_id:event.thread_id, submission_id:event.submission_id, agent_id:event.agent_id, mode:event.mode,
    acp_phase:event.acp_phase, turn_outcome:outcome, process_retained:retained, can_follow_up:retained,
    progress_tail:typeof event.progress_tail === "string" ? event.progress_tail.slice(0,1500) : undefined}
}
export function parseCodingHistory(message: any): { threadId: string; requestId: string; status: string; rows: CodingHistoryRow[]; submissionReceipts?: unknown; currentTurn?:CurrentTurn } | null {
  if (!message || message.type !== "acp.sessions.list_result" || !id(message.thread_id) ||
      typeof message.request_id !== "string" || !/^[A-Za-z0-9:_-]{1,100}$/.test(message.request_id) ||
      !STATUS.has(message.status) || !Array.isArray(message.rows) || message.rows.length > 32 ||
      bytes(JSON.stringify(message.rows)) > 64 * 1024) return null
  const seen = new Set<string>()
  for (const r of message.rows) {
    if (!r || typeof r !== "object" || Array.isArray(r) || Object.keys(r).some(k => !KEYS.has(k)) ||
        r.submission_id !== undefined && !id(r.submission_id) ||
        r.turn_outcome !== undefined && !["completed","failed","stopped","rejected","unknown"].includes(r.turn_outcome) ||
        !id(r.session_id) || !id(r.agent_id) || r.thread_id !== message.thread_id || seen.has(r.session_id) ||
        !["review_readonly", "propose_diff"].includes(r.mode) || !iso(r.created_at) || !iso(r.updated_at) ||
        !STATES.has(r.observed_state) || !["live", "history"].includes(r.source) ||
        !(r.history_status === r.observed_state || r.source === "history" && r.history_status === "interrupted" && !["closed", "handback"].includes(r.observed_state)) ||
        r.terminal_kind !== undefined && !["closed", "cancelled", "failed"].includes(r.terminal_kind)) return null
    if (r.source === "history" && !["closed", "handback"].includes(r.observed_state) && !r.terminal_kind && r.history_status !== "interrupted") return null
    seen.add(r.session_id)
  }
  if (message.status === "disabled" && message.rows.length) return null
  const currentTurn = parseCurrentTurn(message)
  return { threadId: message.thread_id, requestId: message.request_id, status: message.status,
    ...(currentTurn ? {currentTurn} : {}),
    rows: message.rows.map(({submission_id,...row}:any)=>row),
    ...(message.submission_receipts ? {submissionReceipts:message.submission_receipts} : {}) }
}
export function codingHistoryLabel(row: CodingHistoryRow): string {
  if (row.turn_outcome === "completed") return "本轮已完成（会话记录）"
  if (row.turn_outcome === "failed") return "执行失败（会话记录）"
  if (row.turn_outcome === "rejected") return "本次未获批准（会话记录）"
  if (row.turn_outcome === "stopped") return "本轮已停止（会话记录）"
  if (row.turn_outcome === "unknown") return "本轮结果待核对"
  if (row.history_status === "interrupted") return "已中断；无法恢复原进程关联"
  if (row.terminal_kind === "cancelled") return "已取消（会话记录）"
  if (row.terminal_kind === "failed") return "失败（会话记录）"
  const labels: Record<string, string> = { offered: "待启动", confirmed: "已确认", running: "运行记录（非健康证明）", handback: "已回传", closed: "会话已关闭" }
  return labels[row.history_status] || "状态未知"
}
