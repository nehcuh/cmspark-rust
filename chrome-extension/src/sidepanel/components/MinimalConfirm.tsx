// Panel content-split confirm (UI Mode P1/P2/R2) — tool + risk + allow/deny/stop + queue chrome.
// Heavy preview / nonce / whitelist live in Cockpit ConfirmElevated.
// Plan A: enterprise session-trust checkbox for shell/netsec when offered.

import { useCallback, useEffect, useRef, useState, type CSSProperties } from "react"
import { useAgentStore } from "../store/agentStore"
import type { SecurityConfirmationRequest } from "../types"
import { composerFocusTarget, isVisibleFocusTarget } from "../navigation/focus-return"
import { tokens, riskColorDark, riskLabel } from "../ui/tokens"
import { canOfferThreadTrust, canOfferComputerSessionTrust } from "../utils/apps-utils"
import { resolveStopTargetId } from "../utils/thread-busy"
import { browserReviewLabel } from "../../shared/browser-inline-review"
import { BrowserInlineReview } from "./BrowserInlineReview"

/** Darker red ink for compact confirm on soft dangerSurface (~WCAG AA at 11px). */
const COMPACT_DANGER_INK = "#b91c1c"
const COMPACT_DANGER_BORDER = "#991b1b"

/**
 * Queue-head hint line (pure — node:test without a React mount).
 * L5: relevant_apps confirms DO offer trust in Cockpit, so they must not
 * claim「仅这一次，不加白名单」— but only when the tool actually offers
 * trust there (host_read/host_app thread-trust, host_computer session-trust).
 * host_write NEVER offers trust (apps-utils.ts) → falls to the default hint.
 */
export function guiTemplateNeedsFullPreview(request: SecurityConfirmationRequest): boolean {
  return request.tool_name === "host_app" && typeof request.full_preview === "string" && request.full_preview.length > 0
}

export function minimalConfirmHint(request: SecurityConfirmationRequest): string {
  if (request.require_image_review) return "请在确认台查看完整窗口图与接收方或点击位置，再决定是否允许。"
  if (guiTemplateNeedsFullPreview(request)) return "文件模板的完整目标与参数在确认台展示；请查看后逐次批准。"
  if (request.nonce_challenge) return "此确认需要输入确认码 — 请在确认台完成。"
  if (request.expert_team) return "组队任务切片在确认台完整可见可编辑 — 请在确认台查看后批准。"
  if (request.relevant_domains?.[0]) return "详细预览与白名单在确认台；此处可快速允许或拒绝。"
  const relevantApp = request.relevant_apps?.[0]
  if (
    relevantApp &&
    (canOfferThreadTrust(request.tool_name, relevantApp) ||
      canOfferComputerSessionTrust(request.tool_name, relevantApp))
  ) {
    return "详细预览与信任选项在确认台；此处可快速允许或拒绝。"
  }
  return "详细预览在确认台；此处可快速允许或拒绝（仅这一次，不加白名单）。"
}

export function MinimalConfirm({ compact = false }: { compact?: boolean } = {}) {
  const { state, dispatch } = useAgentStore()
  const queue = state.pendingSecurityConfirmations
  const request = queue[0] as SecurityConfirmationRequest | undefined
  const denyBtnRef = useRef<HTMLButtonElement>(null)
  const returnFocus = useRef<HTMLElement | null>(null)
  const focusGeneration = useRef(0)
  const activeThreadId = state.activeThreadId
  const [enterpriseTrust, setEnterpriseTrust] = useState(false)
  /** P1 CORR-04: block double-submit while waiting for companion resolved */
  const [respondingIds, setRespondingIds] = useState<Set<string>>(() => new Set())

  // Reset checkbox when queue head changes
  useEffect(() => {
    setEnterpriseTrust(false)
  }, [request?.confirmation_id])

  // Drop responding stamp when companion removes confirm
  useEffect(() => {
    const ids = new Set(queue.map((q) => q.confirmation_id))
    setRespondingIds((prev) => {
      let changed = false
      const next = new Set<string>()
      for (const id of prev) {
        if (ids.has(id)) next.add(id)
        else changed = true
      }
      return changed ? next : prev
    })
  }, [queue])

  const respond = useCallback(
    (approved: boolean, stopThread = false) => {
      if (!request || request.cockpit_only) return
      if (respondingIds.has(request.confirmation_id)) return
      const needsNonce = !!request.nonce_challenge
      if (approved && (needsNonce || request.require_image_review || request.expert_team || guiTemplateNeedsFullPreview(request))) return
      // F-S1: stamp-first; multi-agent without worker_id → deny-safe (no wrong abort)
      const multiAgentContext = !!(
        request.worker_id ||
        request.orchestrator_run_id ||
        request.parent_thread_id
      )
      const stopTargetId = resolveStopTargetId({
        workerId: request.worker_id,
        activeThreadId,
        multiAgentContext,
      })
      // P1 CORR-04: do not optimistically REMOVE — wait for companion
      // security.confirmation.resolved. Local responding set blocks double-click;
      // Cockpit still races but companion origin/id single-flight no-ops second respond.
      setRespondingIds((prev) => new Set(prev).add(request.confirmation_id))
      chrome.runtime.sendMessage({
        type: "security.confirmation.response",
        confirmation_id: request.confirmation_id,
        approved,
        stop_thread: stopThread,
        add_to_whitelist: [],
        stop_thread_id: stopThread && stopTargetId ? stopTargetId : undefined,
        add_to_enterprise_session_trust:
          approved && !stopThread && enterpriseTrust && request.offer_enterprise_session_trust === true
            ? true
            : undefined,
      }, () => {
        if (chrome.runtime.lastError) {
          setRespondingIds((prev) => {
            const next = new Set(prev)
            next.delete(request.confirmation_id)
            return next
          })
        }
      })
      if (stopThread && stopTargetId && !request.atomic_stop) {
        chrome.runtime.sendMessage({
          type: "chat.abort",
          threadId: stopTargetId,
          thread_id: stopTargetId,
        })
        if (stopTargetId === activeThreadId) {
          dispatch({ type: "SET_PROCESSING", isProcessing: false })
        }
      }
    },
    [request, activeThreadId, dispatch, enterpriseTrust, respondingIds],
  )

  // Focus deny while a request is up. The parent unmounts this bar with the
  // queue, so the empty render never runs: restore from this effect's cleanup.
  // A newer head increments the generation and the stale cleanup does not steal
  // focus back. Mounting with an empty queue must not focus the composer.
  useEffect(() => {
    if (!request || request.browser_task_window || request.browser_inline_review) return
    const generation = ++focusGeneration.current
    const previous = document.activeElement
    if (
      previous instanceof HTMLElement &&
      isVisibleFocusTarget(previous) &&
      !previous.closest("[data-minimal-confirm]")
    ) {
      returnFocus.current = previous
    }
    const frame = requestAnimationFrame(() => denyBtnRef.current?.focus())
    return () => {
      cancelAnimationFrame(frame)
      const saved = returnFocus.current
      requestAnimationFrame(() => {
        if (focusGeneration.current !== generation) return
        const target = isVisibleFocusTarget(saved) ? saved : composerFocusTarget()
        target?.focus()
      })
    }
  }, [request?.confirmation_id])

  // R2: Escape → deny current head
  useEffect(() => {
    if (!request || request.cockpit_only || request.browser_inline_review) return
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        e.preventDefault()
        respond(false)
      }
    }
    window.addEventListener("keydown", onKey)
    return () => window.removeEventListener("keydown", onKey)
  }, [request?.confirmation_id, respond])

  if (!request) return null
  if (browserReviewLabel(request)) return (
    <BrowserInlineReview key={request.confirmation_id + request.nonce_challenge} request={request} />
  )
  if (request.cockpit_only) return (
    <div role="status" data-minimal-confirm="" style={{display:"flex", gap:8, alignItems:"center", padding:"6px 10px"}}>
      <span style={{flex:1, minWidth:0, fontSize:12, color:tokens.text, overflowWrap:"anywhere"}}>{request.browser_task_window ? "任务窗口等你核对" : request.tool_name+" 等待核对"}</span>
      <button type="button" ref={denyBtnRef} style={{...btnCompact, color:tokens.actionInk, background:tokens.actionPrimary}}
        onClick={() => chrome.runtime.sendMessage({ type:"cockpit.open" })}>前往确认台</button>
    </div>
  )

  const color = riskColorDark(request.risk_level)
  const label = riskLabel(request.risk_level)
  const needsNonce = !!request.nonce_challenge
  const needsCockpit = needsNonce || !!request.require_image_review || !!request.expert_team || guiTemplateNeedsFullPreview(request)
  const workerLabel =
    request.worker_role_label ||
    (request.worker_id ? `worker ${request.worker_id.slice(0, 8)}` : null)
  const multiAgentContext = !!(
    request.worker_id ||
    request.orchestrator_run_id ||
    request.parent_thread_id
  )
  const stopTargetId = resolveStopTargetId({
    workerId: request.worker_id,
    activeThreadId,
    multiAgentContext,
  })
  const queueLen = queue.length
  const queueTail = queue.slice(1, 4)
  const offerEnterprise = request.offer_enterprise_session_trust === true && !needsCockpit
  const familyLabel =
    request.tool_name === "netsec_port_scan"
      ? "netsec 扫描"
      : request.tool_name === "shell_exec"
        ? "shell 命令"
        : "同类企业工具"

  // FocusBand compact (G3): soft danger surface — high-contrast actions, not solid red bar.
  // Dual-review nits: darker risk text (≥AA on tint), solid 停止 outline.
  if (compact) {
    return (
      <div
        style={{
          display: "flex",
          alignItems: "center",
          gap: 6,
          flexWrap: "nowrap",
          padding: "6px 10px",
          background: "transparent",
          color: COMPACT_DANGER_INK,
          fontSize: 11,
          fontFamily: tokens.font,
          minHeight: 40,
          maxHeight: 56,
          overflow: "hidden",
        }}
        data-minimal-confirm=""
        role="alertdialog"
        aria-label={`${label}确认 ${queueLen > 1 ? `1/${queueLen}` : ""}`}
        aria-modal="true"
      >
        <div
          style={{
            fontWeight: 700,
            letterSpacing: "0.01em",
            color: COMPACT_DANGER_INK,
            flex: 1,
            minWidth: 0,
            overflow: "hidden",
            textOverflow: "ellipsis",
            whiteSpace: "nowrap",
            fontSize: 11,
          }}
          title={
            workerLabel
              ? `${label} · ${request.tool_name} · ${workerLabel}`
              : `${label} · ${request.tool_name}`
          }
        >
          {label} ·{" "}
          <span style={{ fontFamily: tokens.fontMono, color: tokens.text }}>
            {request.tool_name}
          </span>
          {queueLen > 1 && (
            <span
              style={{
                marginLeft: 6,
                fontSize: 10,
                fontWeight: 700,
                color: tokens.warning,
              }}
              title="确认队列（先处理队首）"
            >
              1/{queueLen}
            </span>
          )}
        </div>
        <button
          type="button"
          style={{
            ...btnCompact,
            background: needsCockpit ? tokens.bgMuted : tokens.success,
            color: needsCockpit ? tokens.textMuted : "#fff",
            cursor: needsCockpit ? "not-allowed" : "pointer",
          }}
          disabled={needsCockpit}
          title={
            needsNonce
              ? "请在确认台输入确认码后允许"
              : request.expert_team
                ? "组队切片请在确认台查看并编辑后批准"
                : request.require_image_review ? "请在确认台核对窗口预览后批准"
                : guiTemplateNeedsFullPreview(request)
                  ? "请在确认台查看完整文件参数后批准"
                  : "允许"
          }
          onClick={() => respond(true)}
        >
          允许
        </button>
        <button
          ref={denyBtnRef}
          type="button"
          style={{
            ...btnCompact,
            background: tokens.bgElevated,
            color: tokens.text,
            border: `1px solid ${tokens.borderStrong}`,
          }}
          onClick={() => respond(false)}
        >
          拒绝
        </button>
        <button
          type="button"
          style={{
            ...btnCompact,
            background: tokens.dangerSoft,
            color: COMPACT_DANGER_INK,
            border: `1px solid ${COMPACT_DANGER_BORDER}`,
          }}
          onClick={() => respond(false, true)}
          title={stopTargetId ? `停止 ${stopTargetId.slice(0, 8)}…` : "停止当前线程"}
        >
          停止
        </button>
        <button
          type="button"
          style={{
            ...btnCompact,
            background: "transparent",
            color: tokens.accentText,
            border: `1px solid ${tokens.borderStrong}`,
            fontWeight: 500,
          }}
          onClick={() => chrome.runtime.sendMessage({ type: "cockpit.open" })}
          title="打开确认台查看完整预览"
        >
          确认台
        </button>
      </div>
    )
  }

  return (
    <div
      style={{
        marginTop: 8,
        padding: 10,
        borderRadius: tokens.radiusMd,
        background: `linear-gradient(180deg, ${tokens.darkDangerBg} 0%, #2a1515 100%)`,
        border: "1px solid #7f1d1d",
        color: tokens.darkDanger,
        fontSize: 11,
        fontFamily: tokens.font,
      }}
      data-minimal-confirm=""
      role="alertdialog"
      aria-label={`${label}确认 ${queueLen > 1 ? `1/${queueLen}` : ""}`}
      aria-modal="true"
    >
      <div style={{ display: "flex", alignItems: "center", gap: 8, marginBottom: 4, flexWrap: "wrap" }}>
        <div style={{ fontWeight: 700, letterSpacing: "0.01em", color: color, flex: 1, minWidth: 0 }}>
          {label} ·{" "}
          <span style={{ fontFamily: tokens.fontMono, color: tokens.darkText }}>{request.tool_name}</span>
        </div>
        {queueLen > 1 && (
          <span
            style={{
              fontSize: 10,
              fontWeight: 700,
              color: tokens.darkWarning,
              background: tokens.darkWarningBg,
              padding: "2px 7px",
              borderRadius: tokens.radiusPill,
              flexShrink: 0,
            }}
            title="确认队列（先处理队首）"
          >
            1 / {queueLen}
          </span>
        )}
      </div>
      {workerLabel && (
        <div style={{ fontSize: 10, color: tokens.darkWarning, marginBottom: 4 }}>
          来自 <strong>{workerLabel}</strong>
          {typeof request.tab_id === "number" ? ` · tab ${request.tab_id}` : ""}
          {request.orchestrator_run_id
            ? ` · run ${request.orchestrator_run_id.slice(0, 8)}…`
            : ""}
        </div>
      )}
      <div style={{ color: tokens.darkMuted, marginBottom: 8, fontSize: 10, lineHeight: 1.45 }}>
        {minimalConfirmHint(request)}
      </div>
      {offerEnterprise && (
        <label
          style={{
            display: "flex",
            alignItems: "flex-start",
            gap: 6,
            marginBottom: 8,
            fontSize: 10,
            color: tokens.darkText,
            cursor: "pointer",
            lineHeight: 1.4,
          }}
        >
          <input
            type="checkbox"
            checked={enterpriseTrust}
            onChange={(e) => setEnterpriseTrust(e.target.checked)}
            style={{ marginTop: 2 }}
          />
          <span>
            <strong>本线程内自动批准同类（{familyLabel}）</strong>
            <span style={{ color: tokens.darkMuted, display: "block" }}>
              仍受白名单/任务授权约束；30 分钟无人工批准或最长 8 小时或桌面端重启后失效。默认不勾选。
            </span>
          </span>
        </label>
      )}
      <div style={{ display: "flex", gap: 6, flexWrap: "wrap", alignItems: "center" }}>
        <button
          type="button"
          style={{
            ...btn,
            background: needsCockpit ? "#374151" : tokens.success,
            color: needsCockpit ? tokens.darkMuted : "#fff",
            cursor: needsCockpit ? "not-allowed" : "pointer",
          }}
          disabled={needsCockpit}
          title={
            needsNonce
              ? "请在确认台输入确认码后允许"
              : request.expert_team
                ? "组队切片请在确认台查看并编辑后批准"
                : request.require_image_review ? "请在确认台核对窗口预览后批准"
                : guiTemplateNeedsFullPreview(request)
                  ? "请在确认台查看完整文件参数后批准"
                  : "允许"
          }
          onClick={() => respond(true)}
        >
          允许
        </button>
        <button
          ref={denyBtnRef}
          type="button"
          style={{ ...btn, background: "#374151", color: tokens.darkText }}
          onClick={() => respond(false)}
        >
          拒绝
        </button>
        <button
          type="button"
          style={{
            ...btn,
            background: "transparent",
            color: tokens.darkDanger,
            border: "1px solid #7f1d1d",
          }}
          onClick={() => respond(false, true)}
          title={stopTargetId ? `停止 ${stopTargetId.slice(0, 8)}…` : "停止当前线程"}
        >
          拒绝并停止
        </button>
        <button
          type="button"
          style={{
            ...btn,
            background: "transparent",
            color: tokens.darkAccent,
            border: `1px solid ${tokens.darkBorder}`,
            fontWeight: 500,
          }}
          onClick={() => chrome.runtime.sendMessage({ type: "cockpit.open" })}
          title="打开确认台查看完整预览"
        >
          确认台
        </button>
      </div>
      {queueLen > 1 && (
        <div style={{ marginTop: 8, fontSize: 10, color: tokens.darkWarning, lineHeight: 1.4 }}>
          队列后续：
          {queueTail.map((q, i) => (
            <span key={q.confirmation_id}>
              {i > 0 ? " · " : " "}
              <span style={{ fontFamily: tokens.fontMono, color: tokens.darkMuted }}>{q.tool_name}</span>
            </span>
          ))}
          {queueLen > 4 ? ` · +${queueLen - 4}` : ""}
          <div style={{ marginTop: 2, color: tokens.darkMuted }}>Esc 拒绝当前 · 确认台可看完整预览</div>
        </div>
      )}
    </div>
  )
}

const btn: CSSProperties = {
  padding: "5px 10px",
  borderRadius: tokens.radiusSm,
  border: "none",
  cursor: "pointer",
  fontSize: 11,
  fontWeight: 600,
  fontFamily: tokens.font,
  transition: `opacity ${tokens.transitionFast} ease`,
}

/** FocusBand single-row hit targets (min ~28px height for thumb-ish denser chrome). */
const btnCompact: CSSProperties = {
  padding: "4px 8px",
  borderRadius: tokens.radiusSm,
  border: "none",
  cursor: "pointer",
  fontSize: 11,
  fontWeight: 600,
  fontFamily: tokens.font,
  flexShrink: 0,
  transition: `opacity ${tokens.transitionFast} ease`,
}
