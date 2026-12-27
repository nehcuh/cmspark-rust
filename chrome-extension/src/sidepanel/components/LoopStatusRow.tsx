// L-4 (#390) loop status line + suggestion card — in-transcript form (no new
// panel, no new confirm dialect). Renders companion task_loop.status frames
// VERBATIM: derivation (phase/label/detail/tier) is companion SoT; the only
// local composition is the awaiting_confirm elevation from
// pendingSecurityConfirmations and the loop_state backfill on panel reopen.
//
// #397 MAJOR-2: `done` shows companion copy「计划完成，待你确认」— never
// 「任务已完成」(machine-tier completion needs the user's eye, not a trophy).

import { useLayoutEffect, useRef, useState, type CSSProperties } from "react"
import { isDesktopBroadcast } from "../../shared/desktop-broadcast"
import { observeSuggestion, type SuggestionView } from "../utils/fleet-suggestion"
import { openMaterialPanel } from "./MaterialCheckCard"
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
export function loopArmMessage(threadId: string, resume: boolean, shadow = false, afterRun?: string | null) {
  return {
    type: "task_loop.arm" as const,
    ...(afterRun && { fleet_after_run_id: afterRun }),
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
          chrome.runtime.sendMessage(loopArmMessage(threadId, resume, allowed && shadow, thread?.fleet_after_run_id))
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

/** The card is a view of a durable desktop proposal, never a chat composer. */
export function FleetSuggestCard({ threadId, connected, connectionRevision, readOnly, busy, style }: {
  threadId: string
  connected: boolean
  connectionRevision: number
  readOnly: boolean
  busy: boolean
  style: CSSProperties
}) {
  const [view, setView] = useState<SuggestionView>({ phase: "none" })
  const session = useRef<ReturnType<typeof observeSuggestion>>()
  useLayoutEffect(() => {
    if (!connected) {
      // Private steps and old controls must not outlive their connection.
      setView(previous => previous.phase === "none" ? previous : { phase: "checking" })
      return
    }
    const observer = observeSuggestion(threadId, (frame, failed) => {
      chrome.runtime.sendMessage(frame, ack => {
        // A service-worker ACK confirms forwarding, never desktop acceptance.
        if (chrome.runtime.lastError || ack?.ok !== true) failed()
      })
    }, setView, () => {
      void chrome.runtime.sendMessage({ type: "fleet.status" }).catch(() => {})
    })
    session.current = observer
    const onFrame = (msg: Record<string, unknown>, sender: chrome.runtime.MessageSender) => {
      if (msg && isDesktopBroadcast(sender)) observer.receive(msg)
    }
    const onVisibility = () => {
      if (!document.hidden) observer.refresh()
    }
    chrome.runtime.onMessage.addListener(onFrame)
    document.addEventListener("visibilitychange", onVisibility)
    observer.refresh()
    return () => {
      session.current = undefined
      observer.dispose()
      chrome.runtime.onMessage.removeListener(onFrame)
      document.removeEventListener("visibilitychange", onVisibility)
    }
  }, [threadId, connected, connectionRevision])

  const { phase, proposal } = view
  if (phase === "none") return null
  if (!connected || phase === "checking" && !proposal) return (
    <div style={style} role="status">{connected ? "正在核对分工…" : "连接已断开，重连后将核对分工。"}</div>
  )
  if (phase === "accepted") return (
    <div style={style} data-testid="fleet-suggest-receipt">
      <div style={{ ...styles.row, ...phaseTone("advancing") }} role="status">
        <span style={styles.rowMain}>分工已接收。请在对话中说明要执行的步骤，每次分派都要单独确认。</span>
        <button type="button" style={styles.stopBtn} onClick={() => openMaterialPanel("board")}>查看任务板</button>
      </div>
    </div>
  )
  if (phase === "incompatible") return (
    <div style={style} role="status">无法核对这份分工。请更新桌面版和扩展，或继续用单助手。</div>
  )
  const disabled = phase !== "ready" || readOnly
  return (
    <div style={style}>
      <div data-testid="fleet-suggest-card" style={styles.card}>
        <div style={styles.cardTitle}>要分开处理这些步骤吗？</div>
        {proposal && <>
          <div style={styles.fleetCardItem}>{proposal.reason}</div>
          <ol style={{ ...styles.cardList, paddingInlineStart: 18 }}>
            {proposal.subtasks.map((step, i) => <li key={i} style={styles.fleetCardItem}>{step}</li>)}
          </ol>
        </>}
        <div style={styles.cardFoot}>
          <span style={styles.cardHint} role="status">
            {phase === "checking" ? "正在核对分工…" : phase === "deciding" ? "等待桌面确认接收…"
              : phase === "unknown" ? "尚未收到回执，请先核对接收状态。"
              : readOnly ? "请先回到当前对话。" : busy ? "回复结束后可接受分工，每次分派都要单独确认。"
              : view.note || "接受后保存到任务板。每次分派都要单独确认。"}
          </span>
          {phase === "unknown" ?
            <button type="button" style={styles.stopBtn} onClick={() => session.current?.refresh()}>核对状态</button>
            : proposal && <div style={{ display: "flex", flexWrap: "wrap", gap: 6 }}>
              <button type="button" style={styles.dismissTextBtn} disabled={disabled}
                onClick={() => session.current?.choose(proposal, "dismiss")}>继续用单助手</button>
              <button type="button" style={styles.armBtn} disabled={disabled || busy}
                onClick={() => session.current?.choose(proposal, "accept")}>接受分工</button>
            </div>}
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
  afterRun,
  unticked,
  budgetStopped,
  onDismiss,
}: {
  threadId: string
  afterRun?: string | null
  unticked: Array<{ id: string; text: string }>
  budgetStopped: boolean
  onDismiss: () => void
}) {
  const onArm = () => {
    chrome.runtime.sendMessage(loopArmMessage(threadId, budgetStopped, false, afterRun))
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
