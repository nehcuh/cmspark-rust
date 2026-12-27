import type { FleetSnapshot, FleetWorkerView, Thread } from "../types"
import { awaitingCollectionLabel } from "./board-view"

// Both counters only increase. A delayed reply must match the same selection
// and the same connection, including a disconnect/reconnect in a single render.
export function fleetSelectionRevision(state: { activeThreadSelectionRevision: number; codingHistoryConnectionRevision: number }) {
  return state.activeThreadSelectionRevision + state.codingHistoryConnectionRevision
}

const TASK_STATUS_LABELS: Record<string, string> = {
  queued: "排队中", running: "运行中", not_started: "尚未启动", needs_collection: awaitingCollectionLabel,
  collection_unavailable: "报告暂不可读，等待重收", collection_review: "报告待核对，可手动重新收取",
  completed: "已生成", partial: "部分结果", round_limit: "轮数已达上限", interrupted: "已中断",
  external_effect_unconfirmed: "外部效果待核对",
  external_effect_reviewed: "已核对外部效果",
  aborted: "已取消", error: "出错", failed: "未完成", security_halt: "安全阻断", circuit_breaker: "重复失败后停止", timeout: "已超时", closed: "已回收",
}

export function workerStatusLabel(worker: FleetWorkerView, mapBusy?: boolean): string {
  const { status, llm_active: llmActive, task_status: taskStatus } = worker
  if (taskStatus === "external_effect_unconfirmed" || taskStatus === "external_effect_reviewed") return TASK_STATUS_LABELS[taskStatus]
  if (taskStatus === "closed") return TASK_STATUS_LABELS.closed
  if (taskStatus === "completed") {
    if (worker.pending_handback === true) return awaitingCollectionLabel
    if (worker.pending_handback === false) return "已收齐"
    return TASK_STATUS_LABELS.completed
  }
  if (taskStatus === "interrupted" && worker.single_shot) return TASK_STATUS_LABELS.interrupted
  if (status === "holding_tabs") return "持锁中"
  if (status === "paused") return "已暂停"
  if (taskStatus && Object.hasOwn(TASK_STATUS_LABELS, taskStatus)) return TASK_STATUS_LABELS[taskStatus]
  if (llmActive || mapBusy) return "处理中"
  if (status === "idle") return "空闲"
  return "状态待核对"
}

export function summarizeWorkers(workers: FleetWorkerView[], openIntents: number, lockCount: number) {
  const counts = new Map<string, number>()
  for (const worker of workers) {
    if (worker.agent_role !== "worker") continue
    const label = workerStatusLabel(worker)
    counts.set(label, (counts.get(label) ?? 0) + 1)
  }
  // Narrow windows may truncate the second label, so put interruptions and missing receipts first.
  const rank = (label: string) => {
    if (label === "已中断" || label === "外部效果待核对") return 0
    if (label === "已生成" || label === "已收齐" || label === "空闲") return 2
    return 1
  }
  const parts = [...counts].sort(([a], [b]) => rank(a) - rank(b)).map(([label, count]) => `${count} 项${label}`)
  if (openIntents) parts.push(`还有 ${openIntents} 步待处理`)
  if (lockCount) parts.push(`占用 ${lockCount} 个标签页`)
  return parts.join(" · ")
}

// Keep counts and a timestamp only. Never retain a report, task title,
// confirmation, worker ID or control token in the offline presentation.
export type OfflineFleet = Readonly<{ at: number; summary: string }>

export function offlineFleetProgress(
  fleet: FleetSnapshot | null,
  threadId: string | null,
  thread: Thread | undefined,
): OfflineFleet | undefined {
  if (!threadId || !fleet?.at || !Array.isArray(fleet.workers)) return
  const at = Date.parse(fleet.at)
  if (!Number.isFinite(at)) return
  const rows = fleet.workers.filter(worker =>
    worker?.agent_role === "worker" &&
    (worker.id === threadId || worker.parent_thread_id === threadId) &&
    (!thread?.orchestrator_run_id || worker.orchestrator_run_id === thread.orchestrator_run_id),
  )
  if (!rows.length) return
  return { at, summary: summarizeWorkers(rows, 0, 0) }
}
