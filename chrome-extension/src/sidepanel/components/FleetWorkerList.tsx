// Shared worker list + portal shell (SoT W1 — outside FocusBand overflow).

import { useEffect, useMemo, useRef, useState } from "react"
import { createPortal } from "react-dom"
import { useAgentStore } from "../store/agentStore"
import { threadHistoryRequestId } from "../../utils/thread-history"
import type { FleetWorkerView } from "../types"
import { tokens } from "../ui/tokens"
import { sendFleetChoice } from "./FleetFollowupChoice"
import {
  buildFleetStopAllMessage,
  resolveFleetScope,
  workersInFleetScope,
} from "../utils/thread-busy"

const TASK_STATUS_LABELS: Record<string, string> = {
  queued: "排队中", running: "运行中", not_started: "尚未启动", needs_collection: "待回收结果",
  collection_unavailable: "报告暂不可读，等待重收", collection_review: "报告待核对，可手动重新收取",
  completed: "已交还结果", partial: "部分结果", round_limit: "轮数已达上限", interrupted: "已中断",
  external_effect_unconfirmed: "外部效果待核对",
  external_effect_reviewed: "已核对外部效果",
  aborted: "已取消", error: "出错", failed: "未完成", security_halt: "安全阻断", circuit_breaker: "重复失败后停止", timeout: "已超时", closed: "已回收",
}

function statusLabel(status: string | undefined, llmActive?: boolean, mapBusy?: boolean, taskStatus?: string): string {
  if (taskStatus === "external_effect_unconfirmed" || taskStatus === "external_effect_reviewed") return TASK_STATUS_LABELS[taskStatus]
  if (taskStatus === "closed") return TASK_STATUS_LABELS.closed
  if (status === "holding_tabs") return "持锁中"
  if (status === "paused") return "已暂停"
  if (taskStatus && Object.hasOwn(TASK_STATUS_LABELS, taskStatus)) return TASK_STATUS_LABELS[taskStatus]
  if (llmActive || mapBusy) return "处理中"
  if (status === "idle") return "空闲"
  return status || "—"
}

function statusColor(status: string | undefined, busy?: boolean): string {
  if (status === "holding_tabs") return "#f59e0b"
  if (status === "paused") return "#60a5fa"
  if (busy) return "#f59e0b"
  if (status === "idle") return "#34d399"
  return tokens.textMuted || "#9ca3af"
}

export function FleetWorkerList({
  onClose,
}: {
  onClose?: () => void
}) {
  const { state, dispatch } = useAgentStore()
  const fleet = state.fleet
  const allWorkers = fleet?.workers || []
  const activeId = state.activeThreadId
  const activeThread = state.threads.find((t) => t.id === activeId)

  const { scope, workers, scopedLocks } = useMemo(() => {
    const scope = resolveFleetScope(
      activeThread
        ? {
            id: activeThread.id,
            agent_role: activeThread.agent_role,
            parent_thread_id: activeThread.parent_thread_id,
            orchestrator_run_id: activeThread.orchestrator_run_id,
          }
        : activeId
          ? { id: activeId }
          : null,
      allWorkers,
    )
    const workers = workersInFleetScope(allWorkers, scope) as FleetWorkerView[]
    const allowed = new Set(workers.map((w) => w.id))
    if (activeId) allowed.add(activeId)
    const scopedLocks = (fleet?.locks || []).filter((l) =>
      allowed.has(l.holder_thread_id),
    )
    return { scope, workers, scopedLocks }
  }, [activeThread, activeId, allWorkers, fleet?.locks])

  const enterWorker = (w: FleetWorkerView) => {
    const id = threadHistoryRequestId(w.id)
    dispatch({ type: "SET_ACTIVE_THREAD", threadId: w.id, historyRequestId: id })
    chrome.runtime.sendMessage({ type: "thread.select", threadId: w.id, id })
    dispatch({ type: "SET_FLEET_LIST_OPEN", open: false })
    onClose?.()
  }

  // #502 E Inspect: inline drawer. Never switches the active thread — 查看 only
  // buffers this worker's stream (useWebSocket SET_INSPECT_*); 进入子任务 above
  // stays the explicit thread switch.
  const inspectWorker = (w: FleetWorkerView) => {
    if (state.inspectedWorkerId === w.id) {
      dispatch({ type: "CLEAR_INSPECT" })
      return
    }
    dispatch({ type: "SET_INSPECT_WORKER", workerId: w.id })
  }

  const stopBuilt = useMemo(() => buildFleetStopAllMessage(scope), [scope])

  const stopAll = () => {
    if (!window.confirm(stopBuilt.confirmText)) {
      return
    }
    const payload: {
      type: "fleet.stop_all"
      orchestrator_run_id?: string
      parent_thread_id?: string
    } = { type: "fleet.stop_all" }
    if (stopBuilt.orchestrator_run_id) {
      payload.orchestrator_run_id = stopBuilt.orchestrator_run_id
    }
    if (stopBuilt.parent_thread_id) {
      payload.parent_thread_id = stopBuilt.parent_thread_id
    }
    chrome.runtime.sendMessage(payload)
  }

  const emptyHint =
    scope.kind === "none"
      ? "当前会话没有子任务。其它会话残留的 worker 不会显示在此。"
      : "暂无 worker。spawn_worker 批准后会出现在此。"

  return (
    <div style={styles.panel} data-fleet-worker-list>
      <div style={styles.panelHead}>
        <span>子任务 / Workers</span>
        <div style={{ display: "flex", gap: 6 }}>
          <button
            type="button"
            style={styles.link}
            onClick={() => chrome.runtime.sendMessage({ type: "fleet.status" })}
          >
            刷新
          </button>
          <button type="button" style={styles.link} onClick={() => onClose?.()}>
            关闭
          </button>
        </div>
      </div>
      {workers.length === 0 && <div style={styles.empty}>{emptyHint}</div>}
      <ul style={styles.list}>
        {workers.map((w) => {
          const busy = !!state.threadBusyById[w.id] || !!w.llm_active
          const parentId = w.parent_thread_id
          const reviewId = w.external_effect_review_id
          return (
            <li key={w.id} style={styles.item}>
              <div style={styles.row}>
                <span style={{ fontWeight: 600, fontSize: 11 }}>
                  {w.agent_role === "orchestrator" ? "🎯 " : "⚙️ "}
                  {w.alias || w.id.slice(0, 8)}
                  {w.worker_role_label ? ` · ${w.worker_role_label}` : ""}
                </span>
                <span style={{ fontSize: 10, color: w.task_status === "external_effect_unconfirmed" ? tokens.warningText : statusColor(w.status, busy) }}>
                  {statusLabel(w.status, w.llm_active, state.threadBusyById[w.id], w.task_status)}
                  {w.parent_wait_timed_out && w.task_status === "running" ? " · 主对话已先汇总" : ""}
                </span>
              </div>
              <div style={styles.sub}>
                {w.id.slice(0, 12)}…
                {w.tab_locks?.length
                  ? ` · tabs: ${w.tab_locks.map((t) => t.tab_id).join(",")}`
                  : ""}
              </div>
              {w.task_status === "external_effect_unconfirmed" && (
                <div style={{ ...styles.sub, color: tokens.warningText }}>
                  {w.external_effect_tools?.join("、") || "外部工具"} 在中断前未收到回执，操作可能已经生效。请先核实外部状态，再决定是否新开尝试。
                </div>
              )}
              {w.task_status === "external_effect_reviewed" && (
                <div style={styles.sub}>若仍需执行，请在主对话发起新尝试。</div>
              )}
              <div style={styles.actions}>
                {w.task_status === "external_effect_unconfirmed" && reviewId && parentId && (
                  <button type="button" style={styles.smallBtn} onClick={() => void sendFleetChoice({
                    thread_id: parentId, worker_id: w.id, offer_id: reviewId, action: "verify_external_effect",
                  })}>
                    已核对，允许新开尝试
                  </button>
                )}
                <button
                  type="button"
                  style={styles.smallBtn}
                  aria-expanded={state.inspectedWorkerId === w.id}
                  onClick={() => inspectWorker(w)}
                >
                  查看
                </button>
                <button type="button" style={styles.smallBtn} onClick={() => enterWorker(w)}>
                  {w.task_status === "closed" ? "查看历史" : "进入子任务"}
                </button>
                {(!w.single_shot || w.llm_active || w.paused) && w.agent_role === "worker" && w.task_status !== "closed" &&
                  w.task_status !== "external_effect_unconfirmed" && w.task_status !== "external_effect_reviewed" &&
                  (w.paused ? (
                    <button
                      type="button"
                      style={styles.smallBtn}
                      title="允许再次派发。已中止的步骤不会自动重跑。"
                      onClick={() =>
                        chrome.runtime.sendMessage({ type: "worker.resume", worker_id: w.id })
                      }
                    >
                      {w.single_shot ? "解除暂停" : "恢复"}
                    </button>
                  ) : (
                    <button
                      type="button"
                      style={styles.smallBtn}
                      onClick={() =>
                        chrome.runtime.sendMessage({ type: "worker.pause", worker_id: w.id })
                      }
                    >
                      {w.single_shot ? "停止并暂停" : "暂停"}
                    </button>
                  ))}
                {(!w.single_shot || w.llm_active) && w.task_status !== "closed" && <button
                  type="button"
                  style={{ ...styles.smallBtn, color: "#b91c1c" }}
                  onClick={() => {
                    chrome.runtime.sendMessage({
                      type: "chat.abort",
                      threadId: w.id,
                      thread_id: w.id,
                    })
                    chrome.runtime.sendMessage({ type: "fleet.status" })
                  }}
                >
                  停止该子任务
                </button>}
              </div>
              {state.inspectedWorkerId === w.id && (
                <WorkerInspectPanel
                  w={w}
                  latestTool={state.inspectLatestTool}
                  tokenTail={state.inspectTokenTail}
                />
              )}
            </li>
          )
        })}
      </ul>
      {scopedLocks.length > 0 && (
        <div style={{ marginTop: 8 }}>
          <div style={styles.panelHead}>
            <span>Tab 锁（高级）</span>
          </div>
          <ul style={styles.list}>
            {scopedLocks.map((l) => (
              <li key={l.tab_id} style={styles.item}>
                <div style={styles.row}>
                  <code style={{ fontSize: 10 }}>tab {l.tab_id}</code>
                  <span style={{ fontSize: 10 }}>{l.state}</span>
                </div>
                <div style={styles.sub}>holder {l.holder_thread_id?.slice(0, 10)}…</div>
                <button
                  type="button"
                  style={{ ...styles.smallBtn, marginTop: 4 }}
                  title="强制释放锁（其它 agent 可占用该 tab）"
                  onClick={() =>
                    chrome.runtime.sendMessage({
                      type: "tab.force_release",
                      tab_id: l.tab_id,
                      by: "user",
                    })
                  }
                >
                  强制释放锁
                </button>
              </li>
            ))}
          </ul>
        </div>
      )}
      <div style={styles.footer}>
        <button
          type="button"
          style={styles.dangerBtn}
          onClick={stopAll}
          disabled={workers.filter((w) => w.agent_role === "worker").length === 0}
          title={
            workers.filter((w) => w.agent_role === "worker").length === 0
              ? "当前会话无子任务可停"
              : stopBuilt.stopTitle
          }
        >
          全停
        </button>
        <button
          type="button"
          style={styles.link}
          onClick={() => chrome.runtime.sendMessage({ type: "cockpit.open" })}
        >
          确认台
        </button>
      </div>
    </div>
  )
}

/**
 * #502 E Inspect drawer — inline, view-only. Brief (first user ask, ≤160 chars,
 * from the fleet snapshot) + live latest tool + lock count; the 本轮输出 tail
 * (last ~800 answer chars, mono 11px) stays collapsed until asked. No system
 * prompt, no tool.progress tails, never switches the active thread.
 */
function WorkerInspectPanel({
  w,
  latestTool,
  tokenTail,
}: {
  w: FleetWorkerView
  latestTool: string
  tokenTail: string
}) {
  const [tailOpen, setTailOpen] = useState(false)
  const brief = (typeof w.brief === "string" && w.brief) || w.worker_role_label || ""
  return (
    <div style={styles.inspectPanel} data-testid="worker-inspect-panel">
      {brief ? <div style={styles.inspectBrief}>{brief}</div> : null}
      <div style={styles.inspectMeta}>
        {`最近工具 ${latestTool || w.latest_tool || "—"}`}
        {w.tab_locks?.length ? ` · 锁 ${w.tab_locks.length}` : ""}
      </div>
      {tokenTail ? (
        <div style={{ marginTop: 4 }}>
          <button
            type="button"
            style={styles.link}
            aria-expanded={tailOpen}
            onClick={() => setTailOpen((v) => !v)}
          >
            本轮输出
          </button>
          {tailOpen ? <pre style={styles.inspectTail}>{tokenTail}</pre> : null}
        </div>
      ) : (
        <div style={styles.inspectMeta}>本轮输出 · 暂无</div>
      )}
    </div>
  )
}

/** Portal overlay when state.fleetListOpen — not nested under FocusBand overflow. */
export function FleetWorkerListPortal() {
  const { state, dispatch } = useAgentStore()
  const open = state.fleetListOpen
  const rootRef = useRef<HTMLDivElement | null>(null)

  useEffect(() => {
    if (!open) return
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") dispatch({ type: "SET_FLEET_LIST_OPEN", open: false })
    }
    window.addEventListener("keydown", onKey)
    return () => window.removeEventListener("keydown", onKey)
  }, [open, dispatch])

  if (!open || typeof document === "undefined") return null

  return createPortal(
    <div
      ref={rootRef}
      style={styles.overlay}
      role="dialog"
      aria-label="子任务列表"
      onClick={(e) => {
        if (e.target === e.currentTarget) {
          dispatch({ type: "SET_FLEET_LIST_OPEN", open: false })
        }
      }}
    >
      <div style={styles.portalCard}>
        <FleetWorkerList
          onClose={() => dispatch({ type: "SET_FLEET_LIST_OPEN", open: false })}
        />
      </div>
    </div>,
    document.body,
  )
}

const styles: Record<string, React.CSSProperties> = {
  overlay: {
    position: "fixed",
    inset: 0,
    zIndex: 10050,
    background: "rgba(0,0,0,0.25)",
    display: "flex",
    alignItems: "flex-start",
    justifyContent: "center",
    paddingTop: 72,
  },
  portalCard: {
    width: "min(320px, 94vw)",
    maxHeight: "70vh",
    overflow: "auto",
    borderRadius: 10,
    boxShadow: "0 8px 28px rgba(0,0,0,0.18)",
    background: tokens.bgElevated || "#fff",
  },
  panel: {
    padding: "8px 10px 10px",
    fontFamily: tokens.font,
  },
  panelHead: {
    display: "flex",
    justifyContent: "space-between",
    alignItems: "center",
    fontSize: 10,
    color: tokens.textMuted,
    margin: "4px 0 6px",
  },
  empty: { fontSize: 10, color: tokens.textSecondary, padding: "6px 0" },
  list: {
    listStyle: "none",
    margin: 0,
    padding: 0,
    display: "flex",
    flexDirection: "column",
    gap: 6,
  },
  item: {
    border: `1px solid ${tokens.border || "#e5e7eb"}`,
    borderRadius: 6,
    padding: 6,
    background: "#fff",
  },
  row: { display: "flex", justifyContent: "space-between", gap: 6 },
  sub: { fontSize: 9, color: tokens.textMuted, marginTop: 2 },
  actions: { display: "flex", gap: 4, marginTop: 4, flexWrap: "wrap" },
  inspectPanel: {
    marginTop: 6,
    padding: "6px 8px",
    borderRadius: tokens.radiusSm,
    border: `1px solid ${tokens.border}`,
    background: tokens.bgMuted,
  },
  inspectBrief: { fontSize: 11, color: tokens.text, lineHeight: 1.45 },
  inspectMeta: { fontSize: 10, color: tokens.textMuted, marginTop: 2 },
  inspectTail: {
    margin: "4px 0 0",
    padding: "6px 8px",
    fontFamily: tokens.fontMono,
    fontSize: 11,
    lineHeight: 1.4,
    whiteSpace: "pre-wrap",
    wordBreak: "break-all",
    maxHeight: 120,
    overflowY: "auto",
    background: tokens.bgElevated,
    borderRadius: tokens.radiusSm,
    color: tokens.text,
  },
  smallBtn: {
    fontSize: 10,
    padding: "2px 6px",
    borderRadius: 4,
    border: `1px solid ${tokens.border || "#e5e7eb"}`,
    background: "#f9fafb",
    cursor: "pointer",
    color: tokens.text,
  },
  link: {
    border: "none",
    background: "transparent",
    color: tokens.accent,
    cursor: "pointer",
    fontSize: 10,
    padding: "2px 4px",
  },
  footer: {
    display: "flex",
    gap: 8,
    marginTop: 10,
    alignItems: "center",
  },
  dangerBtn: {
    fontSize: 10,
    padding: "4px 10px",
    borderRadius: 6,
    border: "1px solid #fecaca",
    background: "#fef2f2",
    color: "#b91c1c",
    cursor: "pointer",
  },
}
