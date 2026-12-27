import { readBoardView } from "./board-view"

export interface PastTask {
  runId: string
  goal: string
  status: "completed" | "abandoned"
  endedAt?: string
}

type Fields = Record<string, unknown>
const object = (v: unknown): v is Fields => v !== null && typeof v === "object" && !Array.isArray(v)
const identifier = (v: unknown) => typeof v === "string" && /^[a-zA-Z0-9_-]{1,64}$/.test(v) ? v : undefined
const revision = (v: unknown) => typeof v === "string" && /^[a-f0-9]{64}$/.test(v) ? v : undefined

function readHistory(history: unknown, currentRun?: string): PastTask[] {
  if (history == null) return []
  const error = "任务历史不完整，请刷新后重试。"
  if (!Array.isArray(history)) throw Error(error)
  const seen = new Set([currentRun])
  return history.map(entry => {
    const runId = identifier(entry?.run_id)
    if (!runId || seen.has(runId) || !["completed", "abandoned"].includes(entry?.status)) throw Error(error)
    seen.add(runId)
    return {
      runId, goal: typeof entry.goal === "string" ? entry.goal.trim() : "", status: entry.status,
      endedAt: typeof entry.completed_at === "string" ? entry.completed_at : undefined,
    }
  })
}

// A history read must match the exact requested run, even if the host echoes
// the right request ID. Neither its permission bits nor its actions are live.
export function readBoardSnapshot(msg: Fields, threadId: string, historyRun?: string) {
  const data = object(msg.data) ? msg.data : msg
  const raw = "raw_board" in msg ? msg.raw_board : "raw_board" in data ? data.raw_board : msg.board ?? data.board
  const board = readBoardView(raw)
  const runId = identifier(msg.run_id)
  const afterRun = identifier(msg.fleet_after_run_id)
  const child = typeof msg.host_thread_id === "string" && msg.host_thread_id !== threadId
  if (msg.thread_id !== threadId || (msg.run_id != null && !runId) || (msg.fleet_after_run_id != null && !afterRun)) {
    throw Error("任务信息不完整，请刷新后重试。")
  }
  if (historyRun && (!msg.id || !board || runId !== historyRun || board.status === "open" || child)) {
    throw Error("无法核对这项历史任务，请返回当前任务后重试。")
  }
  if (object(raw) && raw.run_id != null && raw.run_id !== runId) throw Error("任务已变化，请刷新后重试。")
  const reports = historyRun && object(raw) && Array.isArray(raw.workers)
    ? raw.workers.filter(object).map(worker => ({
      id: identifier(worker.worker_id),
      label: typeof worker.label === "string" ? worker.label : "子任务",
      outcome: worker.status !== "completed" ? "已中断" : worker.collected === true ? "已收取" : "已生成，未收取",
    })) : []
  const readOnly = child || !!historyRun || msg.writable === false
  const controls = !!msg.id && !readOnly
  return {
    board, runId, afterRun, child, readOnly, reports,
    history: historyRun || child ? [] : readHistory(msg.history, runId),
    stopRevision: controls && board?.status === "open" ? revision(msg.stop_revision) : undefined,
    releaseKey: controls && typeof msg.release_key === "string" && /^[0-9a-f-]{36}$/.test(msg.release_key)
      ? msg.release_key : undefined,
    nextRevision: controls && msg.writable === true && runId && board && board.status !== "open"
      ? revision(msg.next_revision) : undefined,
  }
}

export type BoardSnapshot = ReturnType<typeof readBoardSnapshot>
export type BoardAction = "release" | "stop" | "next"

export function boardCommand(action: BoardAction, current: BoardSnapshot, threadId: string) {
  if (current.readOnly || !threadId) return
  if (action === "next" && current.nextRevision && current.runId) return {
    type: "board.next", thread_id: threadId, user_gesture: true,
    run_id: current.runId, expected_revision: current.nextRevision,
  }
  if (action === "release" && current.releaseKey) return {
    type: "board.release", thread_id: threadId, user_gesture: true, release_key: current.releaseKey,
  }
  if (action === "stop" && current.stopRevision) return {
    type: "board.stop", thread_id: threadId, user_gesture: true, expected_revision: current.stopRevision,
  }
}
