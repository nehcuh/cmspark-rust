// L-4 (#390) loop status line + suggestion card — in-transcript form (no new
// panel, no new confirm dialect). Renders companion task_loop.status frames
// VERBATIM: derivation (phase/label/detail/tier) is companion SoT; the only
// local composition is the awaiting_confirm elevation from
// pendingSecurityConfirmations and the loop_state backfill on panel reopen.
//
// #397 MAJOR-2: `done` shows companion copy「计划完成，待你确认」— never
// 「任务已完成」(machine-tier completion needs the user's eye, not a trophy).

import { useState, type CSSProperties } from "react"
import type { LoopStatusView, Thread } from "../types"
import { tokens } from "../ui/tokens"
import { countNM } from "./run-progress-view"

/**
 * Panel-reopen backfill: use the persisted checklist and pause reason.
 * Mirrors companion loop-status.ts STOP_LABEL — status frames are the live SoT.
 */
const BACKFILL_LABEL: Record<string, string> = {
  completed: "计划完成，待你确认",
  paused: "续跑已暂停",
  stopped_budget: "续跑预算已尽",
  stopped_user: "已停止续跑",
  halt_security: "安全熔断，未自动续跑",
  stopped_no_checklist: "受阻：无机器可核验清单",
}

const PAUSE_LABEL = {
  grant_ttl: "授权已到期，续跑已暂停",
  deny_storm: "多次确认未通过，续跑已暂停",
  closing_tool_calls: "已暂停，待你复核",
  declared_blocked: "有步骤受阻，已暂停",
  no_progress: "没有新的步骤回执，已暂停",
}

/** Unarmed 100-round cap — honest, non-tombstone (#505). Armed threads use the loop status row instead. */
export const ROUND_LIMIT_UNARMED_COPY =
  "这一段跑满了 100 步工具调用，任务尚未收尾。回复“继续”可接着执行。"

/**
 * Render gate: only when this thread has no loop-status view (live frame or
 * loop_state backfill) AND the run ended on the 100-round cap. Armed threads
 * have a loopStatusByThreadId / backfill entry, so they never double-prompt.
 */
export function shouldShowRoundLimitHint(
  loopView: LoopStatusView | null | undefined,
  runTerminal: string | null | undefined,
  loopSuggestVisible?: boolean,
): boolean {
  // #505 vs kernel suggest: unarmed round_limit with unticked items also
  // emits task_loop.suggest (arm CTA). Showing both is two "continue"s.
  if (loopSuggestVisible) return false
  return !loopView && runTerminal === "round_limit"
}

export function backfillLoopView(thread: Thread | undefined): LoopStatusView | null {
  const ls = thread?.loop_state
  if (!ls || typeof ls.status !== "string" || !ls.status) return null
  if (ls.status === "active") {
    return {
      phase: "advancing",
      label: "续跑推进中",
      detail: "",
      done: 0,
      total: 0,
      tier: "",
      status: "active",
    }
  }
  const { n: done, m: total } = countNM(thread?.run_progress?.items ?? [])
  if (ls.status === "paused" && ls.pause_reason === "declared_blocked") {
    const pendingIndex = thread?.run_progress?.items
      .filter(item => item.source !== "model_draft")
      .findIndex(item => !item.done && item.id === ls.blocked?.item_id) ?? -1
    const reason = ls.blocked?.reason
    if (pendingIndex >= 0 && typeof reason === "string" && reason.trim()) {
      return {
        phase: "blocked", status: ls.status, done, total, tier: "",
        label: `第 ${pendingIndex + 1} 步受阻，已暂停`,
        detail: `模型说明：${reason.slice(0, 120)}`,
      }
    }
  }
  if (ls.status === "completed" && (total === 0 || done < total)) {
    return {
      phase: "stopped",
      label: "本轮结束，待你复核",
      detail: total === 0
        ? "当前没有可核验的清单，请检查实际结果。"
        : `清单已勾选 ${done}/${total} 项。请检查未勾选的步骤。`,
      done,
      total,
      tier: "",
      status: ls.status,
    }
  }
  const reason = ls.status === "paused" ? ls.pause_reason : undefined
  const phase =
    ls.status === "completed"
      ? "done"
      : ls.status === "halt_security"
        ? "halt"
        : ls.status === "stopped_no_checklist"
          ? "blocked"
          : "stopped"
  return {
    phase,
    label: (reason && PAUSE_LABEL[reason]) ?? BACKFILL_LABEL[ls.status] ?? "循环已结束",
    detail: reason === "closing_tool_calls"
      ? "最后一轮仍调用了工具，已停止自动续跑。请先核对操作结果，避免重复执行。"
      : "",
    done,
    total,
    tier: "",
    status: ls.status,
  }
}

type Tone = {
  background: string
  border: string
  color: string
}

/** Per-phase tone — same soft-surface ladder as fakeEnd / compact banners. */
function phaseTone(phase: LoopStatusView["phase"]): Tone {
  if (phase === "awaiting_confirm" || phase === "blocked") {
    return {
      background: tokens.warningSoft,
      border: tokens.warningBorder,
      color: tokens.warningText,
    }
  }
  if (phase === "impossible" || phase === "halt") {
    return {
      background: tokens.dangerSoft,
      border: tokens.dangerBorder,
      color: tokens.danger,
    }
  }
  if (phase === "stopped") {
    return {
      background: tokens.bgMuted,
      border: tokens.border,
      color: tokens.textSecondary,
    }
  }
  // advancing / rerouting / done — accent family
  return {
    background: tokens.accentSoft,
    border: tokens.accentBorderSoft,
    color: tokens.accentText,
  }
}

const ELEVATED_AWAITING: LoopStatusView = {
  phase: "awaiting_confirm",
  label: "等待确认",
  detail: "工具调用待你确认，续跑暂停中",
  done: 0,
  total: 0,
  tier: "",
  status: "active",
}

/**
 * 停止续跑 payload — ≠ 急停桌面（computer.task.abort 走另一条总线）。
 * Falls stopped_user (paused semantics); re-arm is an explicit gesture only.
 */
export function loopStopMessage(threadId: string) {
  return {
    type: "task_loop.stop" as const,
    thread_id: threadId,
    user_gesture: true,
  }
}

/** Suggestion-card arm payload — the click IS the explicit activation gesture. */
export function loopArmMessage(threadId: string, resume: boolean, shadow = false) {
  return {
    type: "task_loop.arm" as const,
    thread_id: threadId,
    source: "suggestion_card" as const,
    user_gesture: true,
    ...(resume ? { resume: true } : {}),
    ...(shadow ? { execution_contract_shadow: true } : {}),
  }
}

// No countdown or implicit consent. A fresh arm waits for the user's next
// message. Resuming a checklist starts immediately, under the current policy.
export function loopAction(
  thread: Thread | undefined,
  view: LoopStatusView | null,
  mode: string,
  enabled: boolean,
): "start" | "resume" | null {
  if (!thread || !enabled || !["local", "profile"].includes(mode)
      || thread.agent_role === "worker" || thread.execution_policy === "plan_readonly"
      || [view?.status, thread.loop_state?.status].some(status => status === "active" || status === "halt_security")
      || (thread.tool_whitelist && !thread.tool_whitelist.includes("run_progress_propose"))
      || thread.pack_denied_tools?.includes("run_progress_propose")) return null
  return thread.run_progress?.items.some(it => !it.done && it.source !== "model_draft") ? "resume" : "start"
}

export function LoopAction({ threadId, action, thread }: { threadId: string; action: "start" | "resume"; thread?: Thread }) {
  const resume = action === "resume"
  const [shadow, setShadow] = useState(false)
  const allowed = !!thread && (!thread.tool_whitelist || thread.tool_whitelist.includes("execution_contract_propose"))
    && !thread.pack_denied_tools?.includes("execution_contract_propose")
  return (
    <div style={{ ...styles.cardFoot, marginTop: 6 }}>
      <span style={styles.cardHint}>{resume ? "核对后从未完成步骤继续" : "下一条任务按清单推进"} · 沿用当前权限</span>
      <button
        type="button"
        style={styles.stopBtn}
        onClick={() => {
          chrome.runtime.sendMessage(loopArmMessage(threadId, resume, allowed && shadow))
          setShadow(false)
        }}
      >
        {resume ? "恢复续跑" : "持续做完"}
      </button>
      {allowed && <details style={{ ...styles.cardHint, width: "100%" }}>
        <summary style={{ cursor: "pointer" }}>{shadow ? "本轮已选执行契约建议" : "续跑选项"}</summary>
        <label>
          <input type="checkbox" checked={shadow} onChange={e => setShadow(e.currentTarget.checked)} />
          执行契约建议（实验）
        </label>
        <div>仅在本轮记录模型对命令结果的预期。不会运行命令、授予权限或勾选步骤。</div>
      </details>}
    </div>
  )
}

export function contractSummary(thread: Thread | undefined): string {
  const c = thread?.loop_state?.contract
  if (!c) return ""
  const fields = [
    typeof c.exit === "number" && `退出码 ${c.exit}`,
    typeof c.net === "boolean" && (c.net ? "需要联网" : "不联网"),
    typeof c.hwnd_stable === "boolean" && (c.hwnd_stable ? "窗口保持稳定" : "窗口可能变化"),
    typeof c.writes_prefix_count === "number" && `${c.writes_prefix_count} 个写入路径前缀`,
  ].filter(Boolean)
  return fields.length ? `执行契约建议 · ${fields.join("、")}。仅为预期，未执行或验证命令。` : ""
}

// --- #513 fleet suggestion card builders (pure, test-first) ---

/** Dismiss payload — records the companion-side silence window. */
export function buildFleetDismissMessage(threadId: string) {
  return {
    type: "fleet.suggest.dismiss" as const,
    thread_id: threadId,
    user_gesture: true,
  }
}

/**
 * Sanitize one model-produced subtask for the user-role message: collapse
 * newlines/tabs (a subtask must never inject fake list items or line breaks),
 * strip control chars, cap length. The schema already bounds it at 160 — this
 * is the UI-side second gate (model output → user-role text).
 */
function sanitizeFleetSubtask(s: string): string {
  return s.replace(/[\x00-\x1F\x7F]+/g, " ").replace(/\s+/g, " ").trim().slice(0, 160)
}

/**
 * Accept = ONE user message carrying the full dispatch instruction (subtasks +
 * spawn_worker mention). Deliberately NOT task_loop.arm: arm injects 续跑
 * autonomy (kickoff / PROPOSE_REQUEST_STEER / status row) which is a different
 * axis from parallel dispatch and would race the queue steer (spec §3.3).
 */
export function buildFleetAcceptText(subtasks: string[]): string {
  const list = subtasks.map((s) => sanitizeFleetSubtask(s)).filter(Boolean)
    .map((s, i) => `${i + 1}) ${s}`).join("\n")
  return [
    "同意多路并行。请将以下子任务分派给 worker 执行（用 spawn_worker，每次仍需我在确认中心批准）：",
    list,
    "全部完成后把各 worker 的结果汇总给我。",
  ].join("\n")
}

/**
 * The runtime message the card sends on accept. Rides the existing chat.send
 * pipeline; `steer: true` when the thread is mid-run — a plain chat.create
 * would bounce off `run_active` and silently lose the dispatch instruction
 * (same reason the composer steers while busy).
 */
export function buildFleetAcceptMessage(
  threadId: string,
  subtasks: string[],
  opts?: { steer?: boolean },
) {
  return {
    type: "chat.send" as const,
    threadId,
    message: buildFleetAcceptText(subtasks),
    ...(opts?.steer ? { steer: true } : {}),
  }
}

/**
 * #513 fleet suggestion card. Non-blocking, no preselection, no countdown —
 * same surface language as LoopSuggestCard. Accept sends the dispatch message
 * (chat.send, steered while the thread is busy) AND the dismiss frame
 * (companion silences re-propose); the store entry is cleared synchronously by
 * the caller — never by passive signals.
 */
export function FleetSuggestCard({
  threadId,
  reason,
  subtasks,
  busy = false,
  onCleared,
}: {
  threadId: string
  reason: string
  subtasks: string[]
  /** Thread mid-run → accept steers instead of a chat.create that run_active would reject. */
  busy?: boolean
  onCleared: () => void
}) {
  const onAccept = () => {
    chrome.runtime.sendMessage(buildFleetAcceptMessage(threadId, subtasks, { steer: busy }))
    chrome.runtime.sendMessage(buildFleetDismissMessage(threadId))
    onCleared()
  }
  const onDismiss = () => {
    chrome.runtime.sendMessage(buildFleetDismissMessage(threadId))
    onCleared()
  }
  return (
    <div data-testid="fleet-suggest-card" style={styles.card}>
      <div style={styles.cardHead}>
        <span style={styles.cardTitle}>此任务适合多路并行</span>
      </div>
      {reason ? <div style={styles.fleetCardItem}>{reason}</div> : null}
      <div style={styles.cardList}>
        {subtasks.map((s, i) => (
          <div key={`${i}-${s}`} style={styles.fleetCardItem}>
            · {s}
          </div>
        ))}
      </div>
      <div style={styles.cardFoot}>
        <span style={styles.cardHint}>
          {busy ? "当前回合结束后送达分派指令" : "点按即发送分派指令"} · 每个 worker 仍需在确认中心批准
        </span>
        <div style={{ display: "flex", gap: 6 }}>
          <button type="button" style={styles.dismissTextBtn} onClick={onDismiss}>
            不用，单线程继续
          </button>
          <button type="button" style={styles.armBtn} onClick={onAccept}>
            派 worker 并行做
          </button>
        </div>
      </div>
    </div>
  )
}

/**
 * Unarmed 100-round cap row. Same surface language as LoopStatusRow (soft
 * banner, not a red tombstone). No stop/arm controls — the user replies 继续.
 */
export function RoundLimitHint() {
  const tone = phaseTone("stopped")
  return (
    <div
      data-testid="round-limit-hint"
      style={{ ...styles.row, background: tone.background, borderColor: tone.border, color: tone.color }}
    >
      <div style={styles.rowMain}>
        <span style={styles.label}>{ROUND_LIMIT_UNARMED_COPY}</span>
      </div>
    </div>
  )
}

/**
 * Loop status line. `pendingConfirms > 0` locally elevates an in-flight
 * advancing/rerouting phase to awaiting_confirm (display-level only — the
 * companion's confirm algebra is untouched).
 */
export function LoopStatusRow({
  view,
  threadId,
  pendingConfirms,
  contract,
}: {
  view: LoopStatusView
  threadId: string
  pendingConfirms: number
  contract?: string
}) {
  const elevated =
    pendingConfirms > 0 && (view.phase === "advancing" || view.phase === "rerouting")
  const shown = elevated
    ? { ...ELEVATED_AWAITING, tier: view.tier, done: view.done, total: view.total }
    : view
  const tone = phaseTone(shown.phase)
  const showStop = shown.status === "active"

  const onStop = () => {
    // 停止续跑 ≠ 急停桌面（computer.task.abort）：落 stopped_user（paused 语义），
    // re-arm 只能显式手势。用户手动停，companion 不再自动续。
    chrome.runtime.sendMessage(loopStopMessage(threadId))
  }

  return (
    <div
      data-testid="loop-status-row"
      data-loop-phase={shown.phase}
      style={{ ...styles.row, background: tone.background, borderColor: tone.border, color: tone.color }}
    >
      <div style={styles.rowMain}>
        <span style={styles.label}>{shown.label}</span>
        {shown.tier && shown.tier !== "default" ? <span style={styles.tierChip}>{shown.tier}</span> : null}
      </div>
      {shown.detail ? <div style={styles.detail}>{shown.detail}</div> : null}
      {contract && <div style={styles.detail}>{contract}</div>}
      {showStop ? (
        <button type="button" style={styles.stopBtn} onClick={onStop}>
          停止续跑
        </button>
      ) : null}
    </div>
  )
}

/**
 * Non-blocking suggestion card「要继续做完吗？」(companion task_loop.suggest).
 * The card itself does nothing — the CLICK is the explicit arm gesture
 * (task_loop.arm, source=suggestion_card), so activation is always user-sent.
 */
export function LoopSuggestCard({
  threadId,
  unticked,
  budgetStopped,
  onDismiss,
}: {
  threadId: string
  unticked: Array<{ id: string; text: string }>
  budgetStopped: boolean
  onDismiss: () => void
}) {
  const onArm = () => {
    chrome.runtime.sendMessage(loopArmMessage(threadId, budgetStopped))
  }

  return (
    <div data-testid="loop-suggest-card" style={styles.card}>
      <div style={styles.cardHead}>
        <span style={styles.cardTitle}>
          {budgetStopped ? "续跑预算已尽——要继续做完吗？" : "要继续做完吗？"}
        </span>
        <button
          type="button"
          aria-label="不再提示"
          style={styles.dismissBtn}
          onClick={onDismiss}
        >
          ✕
        </button>
      </div>
      <div style={styles.cardList}>
        {unticked.map((it) => (
          <div key={it.id} style={styles.cardItem}>
            · {it.text}
          </div>
        ))}
      </div>
      <div style={styles.cardFoot}>
        <span style={styles.cardHint}>点按即激活续跑 · 沿用当前巡航档与确认规则</span>
        <button type="button" style={styles.armBtn} onClick={onArm}>
          继续做完
        </button>
      </div>
    </div>
  )
}

const styles: Record<string, CSSProperties> = {
  row: {
    display: "flex",
    flexWrap: "wrap",
    alignItems: "center",
    gap: 6,
    width: "100%",
    border: `1px solid`,
    borderRadius: tokens.radiusMd,
    padding: "8px 10px",
    fontSize: 12,
    lineHeight: 1.45,
    boxSizing: "border-box",
  },
  rowMain: {
    display: "flex",
    alignItems: "center",
    gap: 6,
    flex: "1 1 auto",
    minWidth: 0,
  },
  label: { fontWeight: 600 },
  tierChip: {
    fontSize: 10,
    opacity: 0.85,
    border: "1px solid currentColor",
    borderRadius: tokens.radiusPill,
    padding: "0 6px",
    whiteSpace: "nowrap",
  },
  detail: { width: "100%", fontSize: 11, opacity: 0.85, wordBreak: "break-word" },
  stopBtn: {
    flex: "0 0 auto",
    border: `1px solid ${tokens.border}`,
    background: tokens.bg,
    color: tokens.textSecondary,
    borderRadius: tokens.radiusSm,
    padding: "2px 8px",
    fontSize: 11,
    cursor: "pointer",
    fontFamily: "inherit",
  },
  card: {
    width: "100%",
    border: `1px solid ${tokens.warningBorder}`,
    background: tokens.warningSoft,
    borderRadius: tokens.radiusMd,
    padding: "8px 10px",
    fontSize: 12,
    boxSizing: "border-box",
  },
  cardHead: {
    display: "flex",
    alignItems: "center",
    justifyContent: "space-between",
    gap: 6,
  },
  cardTitle: { fontWeight: 600, color: tokens.warningText },
  dismissBtn: {
    border: "none",
    background: "transparent",
    color: tokens.textMuted,
    fontSize: 11,
    cursor: "pointer",
    padding: "0 2px",
    fontFamily: "inherit",
    lineHeight: 1,
  },
  cardList: { margin: "6px 0", display: "flex", flexDirection: "column", gap: 2 },
  cardItem: {
    fontSize: 11,
    color: tokens.warningText,
    opacity: 0.9,
    overflow: "hidden",
    textOverflow: "ellipsis",
    whiteSpace: "nowrap",
  },
  cardFoot: {
    display: "flex",
    flexWrap: "wrap",
    alignItems: "center",
    justifyContent: "space-between",
    gap: 6,
  },
  cardHint: { fontSize: 10, color: tokens.textSecondary },
  /** #513: fleet card items WRAP — a subtask is model-produced and the user
   *  must read ALL of it before approving (nowrap+ellipsis could hide the tail). */
  fleetCardItem: {
    fontSize: 11,
    color: tokens.warningText,
    opacity: 0.9,
    whiteSpace: "pre-wrap",
    wordBreak: "break-word",
    overflowWrap: "anywhere",
  },
  /** #513: text dismiss (spec: 「不用，单线程继续」) — the ✕-only variant hid the choice. */
  dismissTextBtn: {
    flex: "0 0 auto",
    border: `1px solid ${tokens.border}`,
    background: "transparent",
    color: tokens.textSecondary,
    borderRadius: tokens.radiusSm,
    fontSize: 11,
    padding: "3px 8px",
    cursor: "pointer",
  },
  armBtn: {
    flex: "0 0 auto",
    border: "none",
    background: tokens.accent,
    color: tokens.userBubbleText,
    borderRadius: tokens.radiusSm,
    padding: "4px 10px",
    fontSize: 11,
    cursor: "pointer",
    fontFamily: "inherit",
  },
}
