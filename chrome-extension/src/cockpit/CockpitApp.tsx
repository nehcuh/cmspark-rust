// CMspark Cockpit — L2 Computer Use surface (UI Mode P1)
// Spec dual-track + confirm elevation. Shares agentStore via useWebSocket broadcast.
// UIUX v2 PR7: StatusRail grammar aligned with Panel (mode · connection tokens · type scale).

import { useEffect, useRef, useState, type CSSProperties } from "react"
import { AgentStoreProvider, useAgentStore } from "../sidepanel/store/agentStore"
import {
  adoptDraftStore,
  applyQueuedRestores,
  createDraftStore,
  forceRestoreDraftStore,
  reconcileDraftPurges,
  setDraftText,
  type DraftStore,
} from "../sidepanel/utils/draft-provenance"
import { useWebSocket } from "../sidepanel/hooks/useWebSocket"
import { browserReviewLabel } from "../shared/browser-inline-review"
import { BrowserInlineReview } from "../sidepanel/components/BrowserInlineReview"
import { previewImageSafe, computerObservationLabel } from "../sidepanel/utils/computer-utils"
import {
  canOfferComputerSessionTrust,
  canOfferThreadTrust,
  computerSessionTrustHint,
  threadTrustHint,
} from "../sidepanel/utils/apps-utils"
import type {
  ComputerStepView,
  ConnectionState,
  SecurityConfirmationRequest,
} from "../sidepanel/types"
import {
  tokens,
  connectionColorDark,
  connectionLabel,
  connectionDotShadowDark,
} from "../sidepanel/ui/tokens"
import { cockpitModeBadgeLabel } from "./cockpit-status"
import { ConfirmationPreview } from "./ConfirmationPreview"
import { resolveStopTargetId } from "../sidepanel/utils/thread-busy"
import { attachCockpitNativeBridge } from "./native-bridge"
import { observeCockpit } from "./hydration"
import { COCKPIT_NATIVE_PORT } from "../shared/cockpit-native-bridge"
import { disarmAllFlags } from "../sidepanel/components/autopilot-tier"
import { newTempUserMessageId } from "../utils/temp-message-id"
import { historySelectThreadId, threadHistoryRequestId } from "../utils/thread-history"

export function CockpitRoot() {
  return (
    <AgentStoreProvider>
      <CockpitBoot />
    </AgentStoreProvider>
  )
}

function CockpitBoot() {
  const { dispatch } = useAgentStore()
  useWebSocket()
  useEffect(() => {
    const port = chrome.runtime.connect({ name: "cmspark-cockpit" })
    let nativeRuntimePort: chrome.runtime.Port | null = null
    let stopNativeBridge = () => {}
    try {
      nativeRuntimePort = chrome.runtime.connect({ name: COCKPIT_NATIVE_PORT })
      stopNativeBridge = attachCockpitNativeBridge(nativeRuntimePort)
    } catch {
      // Optional identity observation must not interrupt original hydration.
      try { nativeRuntimePort?.disconnect() } catch { /* unavailable */ }
      nativeRuntimePort = null
    }
    const stopHydration = observeCockpit(dispatch)
    return () => {
      stopHydration()
      try { stopNativeBridge() } catch { /* optional bridge is unavailable */ }
      try { nativeRuntimePort?.disconnect() } catch { /* already retired */ }
      try {
        port.disconnect()
      } catch {
        /* ignore */
      }
    }
  }, [dispatch])
  return <CockpitApp />
}

function CockpitApp() {
  // useWebSocket is mounted once in CockpitBoot — only read store here.
  // Confirm focus is background-driven (openOrFocus on host_* confirm) — do not self-focus.
  const { state, dispatch } = useAgentStore()
  const task = state.computerTask
  const confirm = state.pendingSecurityConfirmations[0] as SecurityConfirmationRequest | undefined
  // Thread-keyed draft store reconciled with permanent deletion purges AND shared
  // `agentStore` pending-send / `composerRestores` recovery so both immediate transport
  // failures AND asynchronous host rejections (`chat.error` / `thread_busy`) restore
  // unsent drafts unless permanently purged (`R58-P2-02`, `R59-P2-01`, `R60-F09`).
  const [draftStore, setDraftStore] = useState<DraftStore>(() => createDraftStore())
  const draftStoreRef = useRef<DraftStore>(draftStore)
  draftStoreRef.current = draftStore
  const activeThreadIdRef = useRef<string | null>(state.activeThreadId ?? null)
  activeThreadIdRef.current = state.activeThreadId ?? null
  const historyRequestIdRef = useRef<string | null>(state.historyRequestId ?? null)
  historyRequestIdRef.current = state.historyRequestId ?? null
  const draftPurgeSeenRef = useRef<Record<string, number>>({
    ...(state.composerDraftPurgeByThread ?? {}),
  })
  useEffect(() => {
    setDraftStore((prev) => {
      const res = reconcileDraftPurges(
        prev,
        draftPurgeSeenRef.current,
        state.composerDraftPurgeByThread,
      )
      draftPurgeSeenRef.current = res.seenPurgeSeq
      draftStoreRef.current = res.store
      return res.store
    })
  }, [state.composerDraftPurgeByThread])
  useEffect(() => {
    if (!state.activeThreadId) return
    setDraftStore((prev) => {
      const next = adoptDraftStore(prev, state.activeThreadId!)
      draftStoreRef.current = next
      return next
    })
  }, [state.activeThreadId])
  useEffect(() => {
    const restores = state.composerRestores
    if (!restores.length) return
    const preview = applyQueuedRestores(
      draftStoreRef.current,
      restores,
      activeThreadIdRef.current,
    )
    if (!preview.appliedIds.length && !preview.conflictedIds.length) return
    if (preview.appliedIds.length) {
      setDraftStore((previous) => {
        const next = applyQueuedRestores(previous, restores, activeThreadIdRef.current).store
        draftStoreRef.current = next
        return next
      })
    }
    dispatch({
      type: "SETTLE_COMPOSER_RESTORES",
      appliedIds: preview.appliedIds,
      conflictedIds: preview.conflictedIds,
    })
  }, [state.composerRestores, dispatch])
  const draftOwner = state.activeThreadId ?? null
  const text = draftStore.drafts.get(draftOwner) || ""
  const setText = (next: string) => {
    setDraftStore((prev) => {
      const updated = setDraftText(prev, draftOwner, next)
      draftStoreRef.current = updated
      return updated
    })
  }
  const reconcileThreadHistory = (threadId: string) => {
    // Pass the exact correlated `historyRequestId` (matching `agentStore.tsx` `SET_MESSAGES`
    // guard so authoritative reconciliation replies are never discarded as stale, `R63-P2-01`).
    const activeReqId = historyRequestIdRef.current
    const correlatedId =
      activeThreadIdRef.current === threadId &&
      activeReqId &&
      historySelectThreadId(activeReqId) === threadId
        ? activeReqId
        : threadHistoryRequestId(threadId)
    try {
      const maybePromise = chrome.runtime.sendMessage({
        type: "thread.select",
        threadId,
        id: correlatedId,
      }) as unknown as Promise<unknown> | undefined
      if (maybePromise && typeof maybePromise.catch === "function") {
        maybePromise.catch(() => {})
      }
    } catch {
      /* background may be temporarily unavailable */
    }
  }
  const unconfirmedSends = Object.values(state.pendingChatSends ?? {}).filter(
    (entry) =>
      (entry.indeterminate === true || entry.disconnected === true) &&
      entry.threadId === state.activeThreadId,
  )
  const pendingRestore = state.composerRestores.find(
    (item) => (item.threadId || state.activeThreadId) === state.activeThreadId && item.text,
  )
  useEffect(() => {
    if (
      state.connectionState === "connected" &&
      state.activeThreadId &&
      unconfirmedSends.length > 0
    ) {
      reconcileThreadHistory(state.activeThreadId)
    }
  }, [state.connectionState, state.activeThreadId, unconfirmedSends.length])
  const [abortSentAt, setAbortSentAt] = useState<number | null>(null)

  const sendAbort = () => {
    if (!task || task.abortAcked) return
    chrome.runtime.sendMessage({ type: "computer.task.abort", task_id: task.taskId })
    setAbortSentAt(Date.now())
  }

  const sendFollowUp = () => {
    const msg = text.trim()
    if (!msg || !state.activeThreadId) return
    // clientMessageId + SW `chat.user` broadcast → Side Panel history + local
    // Cockpit compact track (separate React trees; companion does not echo user).
    const sentThread = state.activeThreadId
    const clientMessageId = newTempUserMessageId(sentThread)
    dispatch({
      type: "ADD_MESSAGE",
      message: {
        id: clientMessageId,
        thread_id: sentThread,
        role: "user",
        content: msg,
        created_at: new Date().toISOString(),
        private_material: false,
        source_taints: 0,
      },
    })
    // Register recovery ownership in `agentStore.pendingChatSends` BEFORE sending so
    // asynchronous host rejections (`chat.error` / `thread_busy`) restore the draft
    // until durable acceptance (`chat.user` / `SET_MESSAGES`) retires it (`R60-F09`).
    dispatch({
      type: "SET_PENDING_CHAT_SEND",
      send: {
        id: clientMessageId,
        threadId: sentThread,
        text: msg,
        primary: true,
        privateMaterial: false,
        sourceTaints: 0,
      },
    })
    dispatch({ type: "SET_PROCESSING", isProcessing: true })
    dispatch({ type: "SET_THREAD_BUSY", threadId: sentThread, busy: true })
    setDraftStore((prev) => {
      const next = setDraftText(prev, sentThread, "", { clearPrivate: true })
      draftStoreRef.current = next
      return next
    })
    let settled = false
    const handleSendReply = (resp?: { ok?: boolean }) => {
      if (settled) return
      settled = true
      const hasLastError = Boolean(chrome.runtime?.lastError)
      if (!hasLastError && resp?.ok === true) return
      dispatch({ type: "SET_THREAD_BUSY", threadId: sentThread, busy: false })
      if (!hasLastError && resp?.ok === false) {
        // Explicit transport failure: queue restore gated on `requirePending` (preventing
        // resurrection if the thread was permanently purged in flight) and remove the
        // rejected optimistic bubble cleanly.
        dispatch({
          type: "QUEUE_COMPOSER_RESTORE",
          requirePending: true,
          restore: {
            id: clientMessageId,
            threadId: sentThread,
            text: msg,
            privateMaterial: false,
            sourceTaints: 0,
          },
        })
        dispatch({ type: "CLEAR_PENDING_CHAT_SEND", id: clientMessageId })
        dispatch({ type: "REMOVE_MESSAGE", id: clientMessageId, threadId: sentThread })
      } else {
        // Indeterminate transport delivery: retain pending send and actively request
        // authoritative history reconciliation without automatically resending (`R60-F09`, `R62-P2-02`).
        dispatch({ type: "MARK_PENDING_CHAT_SEND_INDETERMINATE", id: clientMessageId })
        reconcileThreadHistory(sentThread)
      }
      if (activeThreadIdRef.current === sentThread) {
        dispatch({ type: "SET_PROCESSING", isProcessing: false })
      }
    }
    try {
      const maybePromise = chrome.runtime.sendMessage(
        {
          type: "chat.send",
          threadId: sentThread,
          fleet_after_run_id: state.threads.find(t => t.id === sentThread)?.fleet_after_run_id || undefined,
          message: msg,
          private_material: false,
          source_taints: 0,
          skillIds: state.activeSkillIds,
          clientMessageId,
        },
        handleSendReply,
      ) as unknown as Promise<{ ok?: boolean }> | undefined
      if (maybePromise && typeof maybePromise.then === "function") {
        maybePromise.then(handleSendReply, () => handleSendReply({ ok: false }))
      }
    } catch {
      handleSendReply({ ok: false })
    }
  }

  const finished = task?.status === "finished"
  const progressText =
    task && typeof task.total === "number"
      ? `${task.steps.length}/${task.total} 步`
      : task
        ? `${task.steps.length} 步`
        : "—"

  const compactMessages = state.messages
    .filter((m) => m.role === "user" || m.role === "assistant")
    .slice(-8)

  // ADR-015: fleet strip in Cockpit Confirm Center shell
  useEffect(() => {
    const tick = () => chrome.runtime.sendMessage({ type: "fleet.status" })
    tick()
    const id = setInterval(tick, 5000)
    return () => clearInterval(id)
  }, [])
  const fleet = state.fleet
  const pendingN = state.pendingSecurityConfirmations.length
  const connState = (state.connectionState || "disconnected") as ConnectionState
  const connLabel = connectionLabel(connState)
  const live = !!(task && !finished)
  const modeBadgeLabel = cockpitModeBadgeLabel({ live, hasTask: !!task, hasConfirm: !!confirm })
  const unattendedArmed = state.unattended?.armed === true
  // C2: 急停 ack while 值守 still on
  const abortWhileArmed = !!(task?.abortAcked && !finished && unattendedArmed)

  const disarmUnattended = () => {
    chrome.runtime.sendMessage({ type: "security.unattended.disarm", clear_cruise: true })
    chrome.runtime.sendMessage({ type: "config.set", config: disarmAllFlags() })
  }

  return (
    <div style={s.root}>
      <style>{cockpitGlobalCSS}</style>
      {/* PR7 StatusRail: mode badge + connection (dark status tokens) + thread — matches Panel grammar */}
      <header style={s.titleBar} role="banner" aria-label="确认台状态栏">
        <div style={s.railLeft}>
          <strong style={s.railTitle}>CMspark 确认台</strong>
          <span
            role="status"
            aria-live="polite"
            title={`能力层级：${modeBadgeLabel}`}
            style={{
              ...s.liveBadge,
              ...(live ? s.liveBadgePulse : {}),
            }}
          >
            {modeBadgeLabel}
          </span>
          <div
            role="status"
            aria-label={connLabel}
            title={connLabel}
            style={s.connCluster}
          >
            <span
              style={{
                ...s.statusDot,
                background: connectionColorDark(connState),
                boxShadow: connectionDotShadowDark(connState),
              }}
            />
            <span style={s.connLabel}>{connLabel}</span>
          </div>
          <span style={s.muted} title="当前线程">
            {state.activeThreadId || "—"}
          </span>
          {fleet && (
            <span style={s.muted} title="Fleet">
              舰队 {fleet.worker_count}w · {fleet.lock_count}锁
              {pendingN > 0 ? ` · 确认 ${pendingN}` : ""}
            </span>
          )}
        </div>
        <div style={{ display: "flex", gap: 8, flexShrink: 0 }}>
          {task && !finished && !task.abortAcked && (
            <button type="button" style={s.abortBtn} onClick={sendAbort}>
              急停
            </button>
          )}
          <button
            type="button"
            style={s.ghostBtn}
            onClick={() => {
              // P2 close warning: closing does not stop the task — make it explicit when LIVE
              if (task && !finished) {
                const ok = window.confirm(
                  "收起确认台不会停止任务。\n任务将继续在后台运行；可从侧栏 Chip 重新打开。\n\n确定收起？",
                )
                if (!ok) return
              }
              chrome.runtime.sendMessage({ type: "cockpit.close" })
            }}
            title="关闭窗口不会停止任务"
          >
            收起
          </button>
        </div>
      </header>

      {/* C3: permanent danger strip when 值守 armed and desk has no pending confirms */}
      {unattendedArmed && !confirm && (
        <div style={s.unattendedStrip} role="status">
          值守中：桌面确认已静默 · 8h/重启/解除
          <button type="button" style={s.unattendedDisarmBtn} onClick={disarmUnattended}>
            解除
          </button>
        </div>
      )}

      {/* C2: abort acked while 值守 still armed */}
      {abortWhileArmed && (
        <div style={s.estopArmedBanner} role="alert">
          <span>任务已停 · 值守仍开 · 点解除</span>
          <button type="button" style={s.unattendedDisarmBtn} onClick={disarmUnattended}>
            解除
          </button>
        </div>
      )}

      {confirm && (browserReviewLabel(confirm) ? (
        <BrowserInlineReview key={confirm.confirmation_id + confirm.nonce_challenge} request={confirm} />
      ) : (
        <ConfirmElevated
          key={confirm.confirmation_id}
          request={confirm}
          threadId={state.activeThreadId}
          onResolved={(id) =>
            dispatch({ type: "REMOVE_SECURITY_CONFIRMATION", confirmationId: id })
          }
        />
      ))}

      {/* Empty confirm desk: explain purpose so opening 「确认台」 is not confusing */}
      {!confirm && (!task || finished) && (
        <section style={s.emptyGuide} role="status">
          <div style={s.emptyGuideTitle}>
            {unattendedArmed ? "值守中 · 桌面确认已静默" : "当前无待确认操作"}
          </div>
          {unattendedArmed ? (
            <p style={{ ...s.emptyGuideBody, color: tokens.darkDanger, fontWeight: 600 }}>
              无人值守已武装：桌面任务级 L2 与 re-L2 在确认台<strong>不会弹出</strong>
              （静默通过）。空桌面 ≠ 安全空闲。授权最长 8 小时，重启桌面端或点「解除」后恢复确认。
            </p>
          ) : null}
          <p style={s.emptyGuideBody}>
            这里是<strong>确认台</strong>（高危工具审批 + Computer Use 操控），不是日常聊天或配置页。
            出现 <code style={s.code}>evaluate</code> / <code style={s.code}>shell_exec</code> /{" "}
            <code style={s.code}>netsec_port_scan</code> / 桌面操控 / <code style={s.code}>spawn_worker</code>{" "}
            等请求时，会在此展示完整预览；侧栏红条也可快速允许或拒绝。
          </p>
          <p style={s.emptyGuideBody}>
            NetSec IP 与任务授权请到 Side Panel → <strong>设置 → 网络扫描</strong>。
            关掉本窗<strong>不会</strong>停止已在跑的任务（请用急停）。
          </p>
          <p style={s.emptyGuideHint}>
            说明文档（仓库）：docs/confirm-center-user-guide.md
          </p>
        </section>
      )}

      <section style={s.taskDock}>
        <div style={{ fontSize: 13, marginBottom: 6 }}>
          {task?.task ||
            (confirm
              ? "等待确认…"
              : finished
                ? "上一任务已结束"
                : "等待 Computer Use 任务…")}
          {task?.app ? ` — ${task.app}` : ""}
        </div>
        {task && (
          <>
            <div style={s.progressTrack}>
              <div
                style={{
                  ...s.progressFill,
                  width: `${Math.min(
                    100,
                    task.total ? (task.steps.length / task.total) * 100 : 10,
                  )}%`,
                }}
              />
            </div>
            <div style={{ display: "flex", gap: 12, fontSize: 11, color: tokens.darkMuted }}>
              <span>{progressText}</span>
              {typeof task.budget === "number" && <span>预算 {task.budget}</span>}
              <span>{task.status}</span>
              {abortSentAt && !task.abortAcked && (
                <span style={{ color: tokens.darkWarning }}>急停已发送…</span>
              )}
              {abortWhileArmed && (
                <span style={{ color: tokens.darkDanger, fontWeight: 700 }}>
                  任务已停 · 值守仍开
                </span>
              )}
            </div>
          </>
        )}
      </section>

      <div style={s.dual}>
        <div style={s.track}>
          <div style={s.trackTitle}>步骤轨</div>
          {!task || task.steps.length === 0 ? (
            <div style={s.muted}>暂无步骤</div>
          ) : (
            task.steps.map((step, i) => <StepLine key={`${step.seq}-${i}`} step={step} />)
          )}
        </div>
        <div style={s.track}>
          <div style={s.trackTitle}>对话（精简）</div>
          {compactMessages.length === 0 ? (
            <div style={s.muted}>无消息</div>
          ) : (
            compactMessages.map((m) => (
              <div key={m.id} style={{ marginBottom: 6, fontSize: 11, lineHeight: 1.45 }}>
                <span
                  style={{
                    color: m.role === "user" ? tokens.darkAccent : "#a78bfa",
                  }}
                >
                  {m.role === "user" ? "U" : "A"}
                </span>{" "}
                <span style={{ color: tokens.darkText }}>
                  {(m.content || "").slice(0, 280)}
                  {(m.content || "").length > 280 ? "…" : ""}
                </span>
                {(state.pendingChatSends?.[m.id]?.indeterminate === true ||
                  state.pendingChatSends?.[m.id]?.disconnected === true) && (
                  <span style={s.indeterminateTag}> · 待核对</span>
                )}
              </div>
            ))
          )}
        </div>
      </div>

      {unconfirmedSends.length > 0 && state.activeThreadId && (
        <div data-testid="cockpit-delivery-unknown" role="status" style={s.recoveryBanner}>
          <span style={s.recoveryText}>
            发送结果未知，正在核对对话记录（不会自动重发）
          </span>
          <span style={s.recoveryActions}>
            <button
              type="button"
              data-testid="cockpit-delivery-reconcile"
              style={s.recoverySecondaryBtn}
              onClick={() => reconcileThreadHistory(state.activeThreadId!)}
            >
              重新核对
            </button>
          </span>
        </div>
      )}

      {pendingRestore && (
        <div data-testid="cockpit-restore-conflict" role="status" style={s.recoveryBanner}>
          <span style={s.recoveryText}>
            上次发送失败的草稿已保留（不会覆盖当前输入）
          </span>
          <span style={s.recoveryActions}>
            <button
              type="button"
              data-testid="cockpit-restore-conflict-apply"
              style={s.recoveryPrimaryBtn}
              onClick={() => {
                const owner = pendingRestore.threadId || state.activeThreadId
                setDraftStore((previous) => {
                  const next = forceRestoreDraftStore(
                    previous,
                    owner,
                    pendingRestore.text,
                    pendingRestore.privateMaterial === true,
                    pendingRestore.sourceTaints,
                    pendingRestore.threadRefs,
                  )
                  draftStoreRef.current = next
                  return next
                })
                dispatch({ type: "ACK_COMPOSER_RESTORES", ids: [pendingRestore.id] })
              }}
            >
              恢复失败草稿
            </button>
            <button
              type="button"
              data-testid="cockpit-restore-conflict-dismiss"
              style={s.recoverySecondaryBtn}
              onClick={() =>
                dispatch({ type: "ACK_COMPOSER_RESTORES", ids: [pendingRestore.id] })
              }
            >
              忽略
            </button>
          </span>
        </div>
      )}

      <footer style={s.footer}>
        <input
          style={s.input}
          value={text}
          onChange={(e) => setText(e.target.value)}
          placeholder={
            state.activeThreadId
              ? "任务指令（Cockpit 主指挥）…"
              : "等待线程同步…"
          }
          onKeyDown={(e) => {
            if (e.key === "Enter" && !e.shiftKey) {
              e.preventDefault()
              sendFollowUp()
            }
          }}
        />
        <button
          type="button"
          style={s.sendBtn}
          onClick={sendFollowUp}
          disabled={!text.trim() || !state.activeThreadId}
        >
          发送
        </button>
      </footer>
    </div>
  )
}

function StepLine({ step }: { step: ComputerStepView }) {
  const show = previewImageSafe(step.previewImage)
  return (
    <div
      style={{
        marginBottom: 8,
        fontFamily: tokens.fontMono,
        fontSize: 11,
        color: tokens.darkMuted,
      }}
    >
      <div>
        <span style={{ color: tokens.darkLive }}>#{step.seq}</span>{" "}
        {step.caption || step.action || "—"}
        {step.layer && (
          <span style={{ marginLeft: 6, color: tokens.darkAccent }}>{step.layer}</span>
        )}
      </div>
      {(step.previewImage || step.action === "describe" || step.action === "screenshot" || step.observation_quality) && (
        <div role="note">{computerObservationLabel(step)}</div>
      )}
      {show && (
        <img
          src={`data:image/jpeg;base64,${step.previewImage}`}
          alt={`step ${step.seq}`}
          style={{
            maxWidth: "100%",
            maxHeight: 80,
            marginTop: 4,
            borderRadius: tokens.radiusSm,
            border: `1px solid ${tokens.darkBorder}`,
          }}
        />
      )}
    </div>
  )
}

function ExpertTeamConfirm({
  digest,
  sliceEdits,
  onBriefChange,
}: {
  digest: NonNullable<SecurityConfirmationRequest["expert_team"]>
  sliceEdits: Record<string, string>
  onBriefChange: (packId: string, brief: string) => void
}) {
  return (
    <div style={{ fontSize: 11, color: tokens.darkText, lineHeight: 1.45 }}>
      <div style={{ fontWeight: 700, marginBottom: 6 }}>专家组队（一张确认卡）</div>
      <div style={{ color: tokens.darkWarning, marginBottom: 8 }}>
        {digest.will_promote_orchestrator ? "将把本对话提升为 orchestrator。" : "本对话已是 orchestrator。"}{" "}
        {digest.will_open_board ? "将打开 Mission Board（worker 无板权，只回 handback）。" : ""}
      </div>
      <div style={{ color: tokens.darkMuted, marginBottom: 8 }}>{digest.cap_note}</div>
      {digest.members.map((m) => (
        <div
          key={m.pack_id}
          style={{
            marginBottom: 10,
            padding: 8,
            border: `1px solid ${tokens.darkBorder}`,
            borderRadius: tokens.radiusSm,
          }}
        >
          <div style={{ fontWeight: 600 }}>
            {m.name}{" "}
            <span style={{ fontFamily: tokens.fontMono, color: tokens.darkMuted }}>({m.pack_id})</span>
          </div>
          <div style={{ fontSize: 10, color: tokens.darkMuted, margin: "4px 0" }}>
            有效工具面（HARD_DENY 后）：{m.effective_tools.join(", ") || "（空）"}
          </div>
          <label style={{ display: "block", fontSize: 10, color: tokens.darkMuted, marginBottom: 4 }}>
            任务切片（可编辑）
            <textarea
              value={sliceEdits[m.pack_id] ?? m.brief}
              onChange={(e) => onBriefChange(m.pack_id, e.target.value)}
              rows={6}
              style={{
                display: "block",
                width: "100%",
                marginTop: 4,
                fontFamily: tokens.fontMono,
                fontSize: 11,
                lineHeight: 1.4,
                background: tokens.darkBg,
                color: tokens.darkText,
                border: `1px solid ${tokens.darkBorder}`,
                borderRadius: tokens.radiusSm,
                padding: 6,
                resize: "vertical",
              }}
            />
          </label>
        </div>
      ))}
    </div>
  )
}

export function ConfirmElevated({
  request,
  threadId,
  onResolved,
}: {
  request: SecurityConfirmationRequest
  threadId: string | null
  onResolved: (id: string) => void
}) {
  const [whitelistMode, setWhitelistMode] = useState<"none" | "exact" | "wildcard">("none")
  const [nonceInput, setNonceInput] = useState("")
  const [pasteBlocked, setPasteBlocked] = useState(false)
  const [failedImageId, setFailedImageId] = useState<string | null>(null)
  const [loadedImageId, setLoadedImageId] = useState<string | null>(null)
  const [privateFrame, setPrivateFrame] = useState<{ id:string; image:string } | undefined>()
  useEffect(() => {
    const id = request.confirmation_id
    setPrivateFrame(undefined)
    if (!request.native_preview || request.require_image_review !== true) return
    let disposed = false
    chrome.runtime.sendMessage({ type:"cockpit.picture", confirmation_id:id }).then(result => {
      if (disposed) return
      if (previewImageSafe(result?.png)) setPrivateFrame({ id, image:result.png })
      else setFailedImageId(id)
    }).catch(() => { if (!disposed) setFailedImageId(id) })
    return () => { disposed = true }
  }, [request.confirmation_id, request.native_preview, request.require_image_review])
  const reviewImage = request.native_preview
    ? privateFrame?.id === request.confirmation_id ? privateFrame.image : undefined
    : request.preview_image
  const imageReviewed = request.require_image_review === true && loadedImageId === request.confirmation_id &&
    failedImageId !== request.confirmation_id && !request.preview_unavailable_reason && previewImageSafe(reviewImage)
  const imagePending = request.require_image_review === true && !imageReviewed
  const domain = request.relevant_domains?.[0]
  const relevantApp = request.relevant_apps?.[0]
  const canThreadTrust = canOfferThreadTrust(request.tool_name, relevantApp)
  const canSessionTrust = canOfferComputerSessionTrust(request.tool_name, relevantApp)
  const canEnterpriseTrust = request.offer_enterprise_session_trust === true
  const [threadTrust, setThreadTrust] = useState(false)
  const [sessionTrust, setSessionTrust] = useState(
    canOfferComputerSessionTrust(request.tool_name, relevantApp),
  )
  const [enterpriseTrust, setEnterpriseTrust] = useState(false)
  const [sliceEdits, setSliceEdits] = useState<Record<string, string>>({})
  const nonceChallenge = request.nonce_challenge
  const nonceMatches =
    !nonceChallenge || nonceInput.toUpperCase() === nonceChallenge.toUpperCase()

  useEffect(() => {
    setWhitelistMode("none")
    setThreadTrust(false)
    setSessionTrust(canOfferComputerSessionTrust(request.tool_name, request.relevant_apps?.[0]))
    setEnterpriseTrust(false)
    setNonceInput("")
    setPasteBlocked(false)
    const next: Record<string, string> = {}
    for (const m of request.expert_team?.members || []) {
      next[m.pack_id] = m.brief
    }
    setSliceEdits(next)
  }, [request.confirmation_id, request.tool_name, request.relevant_apps, request.offer_enterprise_session_trust, request.expert_team])

  // 60s auto-deny (D14)
  useEffect(() => {
    const ms =
      request.timeout_ms && request.timeout_ms > 0
        ? Math.min(request.timeout_ms, 60_000)
        : 60_000
    const t = setTimeout(() => {
      respond(false)
    }, ms)
    return () => clearTimeout(t)
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [request.confirmation_id])

  // F-S1: multi-agent without worker stamp must not abort the wrong (active) thread
  const multiAgentContext = !!(
    request.worker_id ||
    request.worker_role_label ||
    (request as any).orchestrator_run_id
  )
  const stopTargetId = resolveStopTargetId({
    workerId: request.worker_id,
    activeThreadId: threadId,
    multiAgentContext,
  })
  const workerLabel =
    request.worker_role_label ||
    (request.worker_id ? `worker ${request.worker_id.slice(0, 8)}` : null)

  const respond = (approved: boolean, stopThread = false) => {
    if (request.cockpit_only || (approved && (imagePending || (nonceChallenge && !nonceMatches)))) return
    const addToWhitelist: string[] = []
    if (approved && domain && whitelistMode !== "none") {
      addToWhitelist.push(whitelistMode === "wildcard" ? `*.${domain}` : domain)
    }
    const canStop = stopThread && !!stopTargetId
    chrome.runtime.sendMessage({
      type: "security.confirmation.response",
      confirmation_id: request.confirmation_id,
      approved,
      ...(approved && imageReviewed ? { image_reviewed: true } : {}),
      stop_thread: canStop,
      stop_thread_id: canStop ? stopTargetId! : undefined,
      add_to_whitelist: addToWhitelist,
      add_to_thread_whitelist: approved && canThreadTrust && threadTrust,
      add_to_session_trust: approved && canSessionTrust && sessionTrust,
      add_to_enterprise_session_trust:
        approved && !stopThread && canEnterpriseTrust && enterpriseTrust ? true : undefined,
      nonce_response: approved && nonceChallenge ? nonceInput.toUpperCase() : undefined,
      expert_team_slices:
        approved && request.expert_team?.members
          ? request.expert_team.members.map((m) => ({
              pack_id: m.pack_id,
              brief: sliceEdits[m.pack_id] ?? m.brief,
            }))
          : undefined,
    })
    onResolved(request.confirmation_id)
    if (canStop && !request.atomic_stop) {
      chrome.runtime.sendMessage({ type: "chat.abort", threadId: stopTargetId! })
    }
  }

  return (
    <section style={s.confirmElevated}>
      <div style={{ display: "flex", justifyContent: "space-between", marginBottom: 8 }}>
        <span style={{ color: tokens.darkDanger, fontWeight: 700 }}>
          确认抬升 · {request.tool_name}
          {workerLabel ? ` · ${workerLabel}` : ""}
        </span>
        <span style={{ fontSize: 11, color: tokens.darkMuted }}>
          {request.risk_level || "high"} · 超时自动拒绝
          {typeof request.tab_id === "number" ? ` · tab ${request.tab_id}` : ""}
        </span>
      </div>
      <div style={{ display: "flex", gap: 12 }}>
        <ConfirmationPreview key={request.confirmation_id} image={reviewImage} required={request.require_image_review}
          onImageLoad={() => setLoadedImageId(request.confirmation_id)} reason={request.preview_unavailable_reason}
          imageFailed={failedImageId === request.confirmation_id}
          onImageError={() => setFailedImageId(request.confirmation_id)} />
        <div style={{ flex: 1, fontSize: 11, color: tokens.darkText }}>
          {request.preview_caption && <div style={{ marginBottom: 6 }}>{request.preview_caption}</div>}
          {request.expert_team ? (
            <ExpertTeamConfirm
              digest={request.expert_team}
              sliceEdits={sliceEdits}
              onBriefChange={(packId, brief) =>
                setSliceEdits((prev) => ({ ...prev, [packId]: brief }))
              }
            />
          ) : (
            <pre style={s.codePreview}>
              {request.full_preview || (request.code_preview || "").slice(0, 1200)}
            </pre>
          )}
          {domain && (
            <div style={{ marginTop: 8, fontSize: 10 }}>
              <label style={{ marginRight: 8 }}>
                <input
                  type="radio"
                  checked={whitelistMode === "none"}
                  onChange={() => setWhitelistMode("none")}
                />{" "}
                不添加白名单
              </label>
              <label style={{ marginRight: 8 }}>
                <input
                  type="radio"
                  checked={whitelistMode === "exact"}
                  onChange={() => setWhitelistMode("exact")}
                />{" "}
                {domain}
              </label>
              <label>
                <input
                  type="radio"
                  checked={whitelistMode === "wildcard"}
                  onChange={() => setWhitelistMode("wildcard")}
                />{" "}
                *.{domain}
              </label>
            </div>
          )}
          {canThreadTrust && relevantApp && (
            <label style={{ display: "block", marginTop: 8, fontSize: 10 }}>
              <input
                type="checkbox"
                checked={threadTrust}
                onChange={(e) => setThreadTrust(e.target.checked)}
              />{" "}
              本线程信任 {relevantApp} {threadTrustHint(request.tool_name)}
            </label>
          )}
          {canSessionTrust && relevantApp && (
            <label style={{ display: "block", marginTop: 6, fontSize: 10 }}>
              <input
                type="checkbox"
                checked={sessionTrust}
                onChange={(e) => setSessionTrust(e.target.checked)}
              />{" "}
              本会话自动同意「{relevantApp}」同类操作 {computerSessionTrustHint()}
            </label>
          )}
          {canEnterpriseTrust && (
            <label style={{ display: "block", marginTop: 6, fontSize: 10 }}>
              <input
                type="checkbox"
                checked={enterpriseTrust}
                onChange={(e) => setEnterpriseTrust(e.target.checked)}
              />{" "}
              本线程内自动批准同类（
              {request.tool_name === "netsec_port_scan"
                ? "netsec"
                : request.tool_name === "shell_exec"
                  ? "shell"
                  : "企业工具"}
              ）— 仍受白名单/任务授权；30 分钟无人工批准或最长 8 小时失效
            </label>
          )}
          {nonceChallenge && (
            <div style={{ marginTop: 8 }}>
              <div style={{ fontSize: 10, marginBottom: 4 }}>
                输入确认码（手动输入，不可粘贴）：{nonceChallenge}
              </div>
              <input
                value={nonceInput}
                maxLength={6}
                autoComplete="off"
                spellCheck={false}
                onChange={(e) => {
                  setNonceInput(e.target.value.toUpperCase().replace(/[^A-Z0-9]/g, ""))
                  setPasteBlocked(false)
                }}
                onPaste={(e) => {
                  e.preventDefault()
                  setPasteBlocked(true)
                }}
                onContextMenu={(e) => e.preventDefault()}
                onKeyDown={(e) => {
                  if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === "v") {
                    e.preventDefault()
                    setPasteBlocked(true)
                  }
                  if (e.shiftKey && e.key === "Insert") {
                    e.preventDefault()
                    setPasteBlocked(true)
                  }
                }}
                onDrop={(e) => e.preventDefault()}
                style={{
                  ...s.input,
                  height: 28,
                  fontSize: 14,
                  letterSpacing: 4,
                  borderColor: nonceMatches
                    ? tokens.darkLive
                    : pasteBlocked
                      ? tokens.darkDanger
                      : tokens.darkBorder,
                }}
              />
              {pasteBlocked && (
                <div style={{ color: tokens.darkDanger, fontSize: 11, marginTop: 4 }}>
                  粘贴被禁止 — 请手动输入确认码
                </div>
              )}
            </div>
          )}
          <div style={{ display: "flex", gap: 8, marginTop: 10 }}>
            <button
              type="button"
              style={{
                ...s.abortBtn,
                background: nonceChallenge && !nonceMatches ? "#374151" : tokens.success,
                color: nonceChallenge && !nonceMatches ? tokens.darkMuted : tokens.modeComputerBg,
                border: "none",
                cursor: nonceChallenge && !nonceMatches ? "not-allowed" : "pointer",
              }}
              disabled={imagePending || (!!nonceChallenge && !nonceMatches)}
              onClick={() => respond(true)}
            >
              允许
            </button>
            <button type="button" style={s.ghostBtn} onClick={() => respond(false)}>
              拒绝
            </button>
            <button
              type="button"
              style={{
                ...s.ghostBtn,
                color: tokens.darkDanger,
                borderColor: tokens.darkDangerBg,
              }}
              onClick={() => respond(false, true)}
            >
              拒绝并停止
            </button>
          </div>
        </div>
      </div>
    </section>
  )
}

/** Motion + reduced-motion — honors prefers-reduced-motion (v2-P2). */
const cockpitGlobalCSS = `
  @keyframes cmspark-cockpit-live-pulse {
    0%, 100% { opacity: 1; }
    50% { opacity: 0.72; }
  }
  button, a, [role="button"] {
    transition: background ${tokens.transitionFast} ease, color ${tokens.transitionFast} ease,
      border-color ${tokens.transitionFast} ease, opacity ${tokens.transitionFast} ease;
  }
  @media (prefers-reduced-motion: reduce) {
    *, *::before, *::after {
      animation-duration: 0.01ms !important;
      animation-iteration-count: 1 !important;
      transition-duration: 0.01ms !important;
    }
  }
`

const s: Record<string, CSSProperties> = {
  root: {
    display: "flex",
    flexDirection: "column",
    height: "100vh",
    background: tokens.darkBg,
    color: tokens.darkText,
    fontFamily: tokens.font,
    fontSize: 12,
  },
  titleBar: {
    display: "flex",
    justifyContent: "space-between",
    alignItems: "center",
    gap: 12,
    padding: "10px 14px",
    minHeight: 44,
    borderBottom: `1px solid ${tokens.darkBorder}`,
    background: tokens.darkElevated,
    flexShrink: 0,
  },
  railLeft: {
    display: "flex",
    gap: 10,
    alignItems: "center",
    minWidth: 0,
    flexWrap: "wrap" as const,
  },
  railTitle: {
    fontSize: 13,
    fontWeight: 650,
    letterSpacing: "-0.01em",
    color: tokens.darkText,
  },
  liveBadge: {
    fontSize: 11,
    padding: "3px 8px",
    background: tokens.modeComputerBg,
    color: tokens.modeComputerText,
    borderRadius: tokens.radiusPill,
    fontWeight: 600,
    border: "1px solid #14532d",
    letterSpacing: "0.02em",
    lineHeight: 1,
    flexShrink: 0,
  },
  liveBadgePulse: {
    animation: "cmspark-cockpit-live-pulse 1.6s ease-in-out infinite",
  },
  connCluster: {
    display: "inline-flex",
    alignItems: "center",
    gap: 6,
    flexShrink: 0,
  },
  statusDot: {
    width: 8,
    height: 8,
    borderRadius: "50%",
    flexShrink: 0,
  },
  connLabel: {
    fontSize: 11,
    color: tokens.darkMuted,
    fontWeight: 500,
  },
  muted: { color: tokens.darkMuted, fontSize: 11 },
  abortBtn: {
    background: tokens.darkDangerBg,
    color: tokens.darkDanger,
    border: "1px solid #7f1d1d",
    borderRadius: tokens.radiusSm,
    padding: "5px 10px",
    cursor: "pointer",
    fontWeight: 600,
    fontSize: 12,
    fontFamily: tokens.font,
  },
  ghostBtn: {
    background: "transparent",
    color: tokens.darkMuted,
    border: `1px solid ${tokens.darkBorder}`,
    borderRadius: tokens.radiusSm,
    padding: "5px 10px",
    cursor: "pointer",
    fontSize: 12,
    fontFamily: tokens.font,
  },
  confirmElevated: {
    margin: "12px 14px",
    padding: 14,
    background: tokens.darkDangerBg,
    border: "1px solid #7f1d1d",
    borderRadius: tokens.radiusLg,
    boxShadow: "0 8px 24px rgba(0,0,0,0.28)",
  },
  unattendedStrip: {
    margin: "10px 14px 0",
    padding: "8px 12px",
    display: "flex",
    alignItems: "center",
    justifyContent: "space-between",
    gap: 10,
    background: tokens.darkDangerBg,
    border: "1px solid #7f1d1d",
    borderRadius: tokens.radiusMd,
    color: tokens.darkDanger,
    fontSize: 12,
    fontWeight: 700,
  },
  estopArmedBanner: {
    margin: "8px 14px 0",
    padding: "8px 12px",
    display: "flex",
    alignItems: "center",
    justifyContent: "space-between",
    gap: 10,
    background: tokens.darkDangerBg,
    border: "1px solid #7f1d1d",
    borderRadius: tokens.radiusMd,
    color: tokens.darkDanger,
    fontSize: 12,
    fontWeight: 700,
  },
  unattendedDisarmBtn: {
    border: "1px solid #7f1d1d",
    background: "transparent",
    color: tokens.darkDanger,
    borderRadius: tokens.radiusSm,
    padding: "3px 10px",
    fontSize: 11,
    fontWeight: 700,
    cursor: "pointer",
    fontFamily: tokens.font,
    flexShrink: 0,
  },
  emptyGuide: {
    margin: "12px 14px 0",
    padding: "12px 14px",
    background: tokens.darkElevated,
    border: `1px solid ${tokens.darkBorder}`,
    borderRadius: tokens.radiusLg,
    borderLeft: `3px solid ${tokens.darkAccent}`,
  },
  emptyGuideTitle: {
    fontWeight: 700,
    fontSize: 13,
    color: tokens.darkText,
    marginBottom: 8,
  },
  emptyGuideBody: {
    margin: "0 0 8px",
    fontSize: 12,
    lineHeight: 1.55,
    color: tokens.darkMuted,
  },
  emptyGuideHint: {
    margin: 0,
    fontSize: 11,
    color: tokens.darkMuted,
    fontFamily: tokens.fontMono,
  },
  code: {
    fontSize: 11,
    padding: "1px 4px",
    borderRadius: tokens.radiusSm,
    background: tokens.darkElevated,
    color: tokens.darkAccent,
    fontFamily: tokens.fontMono,
  },
  taskDock: {
    margin: "0 14px 12px",
    padding: 14,
    background: tokens.darkElevated,
    border: `1px solid ${tokens.darkBorder}`,
    borderRadius: tokens.radiusLg,
  },
  progressTrack: {
    height: 5,
    background: tokens.darkBorder,
    borderRadius: tokens.radiusPill,
    marginBottom: 8,
    overflow: "hidden",
  },
  progressFill: {
    height: "100%",
    background: tokens.darkAccent,
    borderRadius: tokens.radiusPill,
  },
  dual: {
    flex: 1,
    display: "flex",
    gap: 12,
    margin: "0 14px 12px",
    minHeight: 0,
    overflow: "hidden",
  },
  track: {
    flex: 1,
    background: tokens.darkElevated,
    border: `1px solid ${tokens.darkBorder}`,
    borderRadius: tokens.radiusLg,
    padding: 12,
    overflow: "auto",
  },
  trackTitle: {
    fontSize: 11,
    color: tokens.darkMuted,
    marginBottom: 10,
    fontWeight: 600,
    letterSpacing: "0.04em",
    textTransform: "uppercase" as const,
  },
  footer: {
    display: "flex",
    gap: 8,
    padding: "12px 14px",
    borderTop: `1px solid ${tokens.darkBorder}`,
    background: tokens.darkBg,
  },
  recoveryBanner: {
    margin: "0 14px 8px",
    padding: "8px 12px",
    display: "flex",
    alignItems: "center",
    justifyContent: "space-between",
    gap: 10,
    background: tokens.darkElevated,
    border: `1px solid ${tokens.darkBorder}`,
    borderLeft: `3px solid ${tokens.darkAccent}`,
    borderRadius: tokens.radiusMd,
    color: tokens.darkText,
    fontSize: 12,
  },
  recoveryText: {
    overflow: "hidden",
    textOverflow: "ellipsis",
    whiteSpace: "nowrap" as const,
  },
  recoveryActions: {
    display: "flex",
    gap: 6,
    flexShrink: 0,
  },
  recoveryPrimaryBtn: {
    border: "none",
    background: tokens.accent,
    color: tokens.actionInk,
    borderRadius: tokens.radiusSm,
    padding: "3px 10px",
    fontSize: 12,
    fontWeight: 600,
    cursor: "pointer",
    fontFamily: tokens.font,
  },
  recoverySecondaryBtn: {
    border: `1px solid ${tokens.darkBorder}`,
    background: "transparent",
    color: tokens.darkMuted,
    borderRadius: tokens.radiusSm,
    padding: "3px 10px",
    fontSize: 12,
    cursor: "pointer",
    fontFamily: tokens.font,
  },
  indeterminateTag: {
    color: tokens.darkAccent,
    fontSize: 11,
    fontWeight: 600,
  },
  input: {
    flex: 1,
    height: 36,
    borderRadius: tokens.radiusMd,
    border: `1px solid ${tokens.darkBorder}`,
    background: tokens.darkBg,
    color: tokens.darkText,
    padding: "0 12px",
    fontSize: 12,
    fontFamily: tokens.font,
  },
  sendBtn: {
    background: tokens.accent,
    color: "#fff",
    border: "none",
    borderRadius: tokens.radiusMd,
    padding: "0 16px",
    cursor: "pointer",
    fontWeight: 600,
    fontFamily: tokens.font,
  },
  codePreview: {
    maxHeight: 100,
    overflow: "auto",
    background: tokens.darkBg,
    padding: 10,
    borderRadius: tokens.radiusSm,
    fontSize: 11,
    whiteSpace: "pre-wrap",
    wordBreak: "break-word",
    margin: 0,
    border: `1px solid ${tokens.darkBorder}`,
  },
}
