import { exportObsidian } from "../utils/obsidian-export"
import { useChatContext } from "../utils/chat-context"
// Chat message list with streaming support

import { memo, useCallback, useEffect, useMemo, useRef, useState } from "react"
import type { CSSProperties } from "react"
import { useAgentStore } from "../store/agentStore"
import { fleetSelectionRevision } from "../utils/fleet-progress"
import { codingHandoffCopy } from "../coding-handoff/copy"
import { useCapabilityMode } from "../hooks/useCapabilityMode"
import { marked } from "marked"
import markedKatex from "marked-katex-extension"
import DOMPurify from "dompurify"
import { renderMermaidBlocks, prefetchMermaid } from "./mermaid"
import { extractComputerCardData } from "../utils/computer-utils"
import { DocumentWarning } from "./DocumentWarning"
import { MaterialCheckCard, openMaterialPanel } from "./MaterialCheckCard"
import { toolMaterialCheck, type MaterialCheck } from "../utils/material-check"
import { ShellEnableActions, ShellFailureNavigation } from "./ShellEnableActions"
import {
  SETTINGS_POINTER_CTA,
  extractSettingsPointer,
  settingsPointerLine,
} from "../utils/settings-pointer"
import {
  extractShellCardData,
  formatShellMetaLine,
  SHELL_BODY_PREVIEW_CHARS,
} from "../utils/shell-card-utils"
import {
  extractRedactedStub,
  extractTruncatedPrefix,
  formatRedactedStubHint,
  isRedactedStubContent,
} from "../utils/redacted-stub-utils"
import { RetrievedSourcesChips } from "./RetrievedSourcesChips"
import { KnowledgeImportModal } from "./KnowledgeImportModal"
import { SummarySheet } from "./SummarySheet"
import { NoticeCard } from "./ui/NoticeCard"
import { isCoarsePointer, messageActionMode } from "./message-actions"
import {
  doneChipLabel,
  donePagerChipLabel,
  groupToolTurnRows,
  consolidateRunToolTurns,
  liveChipLabel,
  liveToolsFrontierIndex,
  countFailedTools,
  pendingConfirmIdsFromTools,
  pendingConfirmToolNamesForThread,
  shouldRenderInlineToolCards,
  viewToolHistory,
  type ToolHistoryRound,
} from "./tool-history-view"
import { fleetProcessingLabel } from "./focus-band-priority"
import { collectRunningTools, formatRunningToolsLabel } from "../utils/running-tools"
import { deriveThreadBusy } from "../utils/thread-busy"
import { useScopedRunBusy } from "../hooks/use-scoped-run-busy"
import { tokens, statusColor } from "../ui/tokens"
import { captionOnlyForEdit, previewDataUrl } from "../utils/image-compose"
import { previewImageSafe } from "../utils/computer-utils"
import type { MessageAttachment } from "../types"
import { FleetFollowupChoice } from "./FleetFollowupChoice"
import {
  IconChevronRight,
  IconNotebook,
  IconApps,
  IconBranch,
  IconChat,
  IconChevronDown,
  IconCopy,
  IconDownload,
  IconEdit,
  IconGlobe,
  IconList,
  IconMonitor,
  IconRefresh,
  type IconProps,
} from "../ui/icons"
import { chatSurface, type ChatSurfaceMode } from "../utils/chat-surface"
import { deriveEditedRegenProvenance } from "../utils/draft-provenance"
import { Mascot } from "../ui/Mascot"
import { emptyStateCopy, type EmptyInvite } from "../empty-state-copy"
import { compactBannerKind } from "../utils/context-window-copy"
import {
  areMessageRowPropsEqual,
  extractOutcomeUnknownTarget,
  interruptionNotice,
  truncationHonestyChip,
} from "../chat-shell-copy"
import { RunProgress } from "./RunProgress"
import {
  LoopStatusRow,
  LoopAction,
  loopAction,
  contractSummary,
  LoopSuggestCard,
  FleetSuggestCard,
  RoundLimitHint,
  backfillLoopView,
  shouldShowRoundLimitHint,
} from "./LoopStatusRow"
import { listSig } from "./run-progress-view"
import { CHAT_MARKED_OPTIONS } from "../utils/markdown-gfm"
import { conversationFontStyle } from "../utils/conversation-font"
// KaTeX stylesheet — bundled by Plasmo; needed for math glyph fonts/layout.
import "katex/dist/katex.min.css"

// LaTeX math rendering via KaTeX: $...$ inline, $$...$$ block.
// Registered once at module load so every marked.parse (history + streaming)
// shares the extension.
//   - output:"html"  → emits only <span>/<svg>/<path> (no MathML), keeping the
//                      DOMPurify tag whitelist minimal.
//   - nonStandard    → parses math adjacent to CJK text (no inter-word spaces).
//                      Code spans/blocks are still protected: marked tokenizes
//                      them before the katex inline tokenizer runs.
//   - throwOnError   → invalid LaTeX degrades to inline text instead of throwing.
marked.use(markedKatex({ throwOnError: false, output: "html", nonStandard: true }))
marked.use(CHAT_MARKED_OPTIONS)

// Harden markdown links: open in a new tab with noopener, and intercept clicks
// inside the extension side panel so external origins cannot navigate the panel.
DOMPurify.addHook("afterSanitizeAttributes", (node) => {
  if (node.tagName === "A" && node instanceof HTMLAnchorElement) {
    node.setAttribute("target", "_blank")
    node.setAttribute("rel", "noopener noreferrer")
  }
})

const LONG_CONTENT_THRESHOLD = 3000
const LONG_CONTENT_PREVIEW = 500
const TOOL_RESULT_PREVIEW = 200
/** Stable empty set so non-frontier ToolHistoryBlocks don't churn on every confirm. */
const EMPTY_CONFIRM_NAMES: ReadonlySet<string> = new Set()

export function ChatView() {
  const { state, dispatch } = useAgentStore()
  const {
    messages,
    streamingContent,
    streamingReasoning,
    processingStatus,
    activeThreadId,
    isProcessing,
    sendShortcut,
    showReasoningMode,
    exportIncludeReasoning,
    fleet,
    threadBusyById,
    threads,
    contextCompactedByThreadId,
    hydrating,
    loopStatusByThreadId,
    runTerminalByThreadId,
    loopSuggest,
    pendingSecurityConfirmations,
  } = state
  const contextCompacted =
    activeThreadId && contextCompactedByThreadId[activeThreadId]
      ? contextCompactedByThreadId[activeThreadId]
      : null
  const runItems = threads.find((t) => t.id === activeThreadId)?.run_progress?.items
  const selectionRevision = fleetSelectionRevision(state)
  const native = fleet?.native_followup?.thread_id === activeThreadId &&
    fleet?.native_followup?.selection_revision === selectionRevision ? fleet.native_followup : undefined
  const fleetFollowup = native ? native.view
    : fleet?.workers.find(worker => worker.id === activeThreadId)?.followup
  const isFleetParent = threads.some(thread => thread.id === activeThreadId && thread.agent_role === "orchestrator")
  const nativeParent = isFleetParent && !!state.config.native_approval_policy
  const polling = !native || !!native.view && native.view.phase !== "stopped" && (!!native.view.readonly || native.view.pending > 0)
  const memberCount = fleet?.worker_count
  useEffect(() => {
    if (nativeParent && state.connectionState === "connected") {
      const refreshReports = () => {
        if (!document.hidden) void chrome.runtime.sendMessage({ type: "fleet.status", followup_for: activeThreadId, selection_revision: selectionRevision }).catch(() => {})
      }
      refreshReports()
      const timer = polling ? setInterval(refreshReports, 5000) : undefined
      document.addEventListener("visibilitychange", refreshReports)
      return () => {
        clearInterval(timer)
        document.removeEventListener("visibilitychange", refreshReports)
      }
    }
  }, [activeThreadId, selectionRevision, nativeParent, polling, memberCount, state.connectionState, isProcessing])
  // #502 A / #507: consecutive role=tool rows render as one per-turn block.
  // Correlate L2 confirms by tool_name, but only those owned by this thread
  // (worker_id / thread_id on the frame). Cross-thread pending click must
  // not flip this thread's history. Name→id lives in pendingConfirmIdsFromTools.
  const pendingConfirmToolNames = useMemo(
    () => pendingConfirmToolNamesForThread(pendingSecurityConfirmations, activeThreadId),
    [pendingSecurityConfirmations, activeThreadId],
  )
  const transcriptItems = useMemo(
    () => consolidateRunToolTurns(groupToolTurnRows(messages)),
    [messages],
  )
  const liveFrontierIdx = useMemo(
    () => liveToolsFrontierIndex(transcriptItems),
    [transcriptItems],
  )
  const [summaryOpen, setSummaryOpen] = useState(false)
  const containerRef = useRef<HTMLDivElement>(null)
  /** Inner content grows with messages; ResizeObserver watches this for stick-to-bottom. */
  const contentRef = useRef<HTMLDivElement>(null)
  const lastMessageCountRef = useRef(messages.length)
  const lastStickKeyRef = useRef("")
  /** When true, keep the viewport glued to the latest message. */
  const pinnedRef = useRef(true)
  /** Ignore scroll events caused by our own scrollToBottom (avoid false unpin). */
  const ignoreScrollRef = useRef(false)

  const { level } = useCapabilityMode()

  const scrollToBottom = useCallback(() => {
    const container = containerRef.current
    if (!container || !pinnedRef.current) return
    ignoreScrollRef.current = true
    const apply = () => {
      const el = containerRef.current
      if (!el || !pinnedRef.current) return
      el.scrollTop = el.scrollHeight
    }
    apply()
    // Second frame: markdown / tool cards often expand after first paint.
    requestAnimationFrame(() => {
      apply()
      requestAnimationFrame(() => {
        apply()
        // Allow user scroll detection again after programmatic settles.
        ignoreScrollRef.current = false
      })
    })
  }, [])

  // Show processing label when request active OR any tool still running
  // (#au4dch ST-1/ST-4: shared collectRunningTools with FocusBand).
  const runningTools = collectRunningTools(messages)
  const mapBusy = !!(activeThreadId && threadBusyById[activeThreadId])
  const threadBusy = deriveThreadBusy({
    streaming: !!(streamingContent || streamingReasoning),
    isProcessing,
    runningToolCount: runningTools.length,
    mapBusy,
  })
  const activeThread = threads.find((t) => t.id === activeThreadId)
  // Prefer live event summary; fall back to thread meta after reload/list.
  const rollingSummary =
    contextCompacted?.rollingSummary ||
    activeThread?.runtime_context_budget?.rolling_summary ||
    ""
  const handoff =
    contextCompacted?.handoff ||
    activeThread?.runtime_context_budget?.handoff ||
    null
  const compactMode =
    contextCompacted?.mode ||
    activeThread?.runtime_context_budget?.mode ||
    "m1"
  const showCompactBanner =
    !!contextCompacted ||
    !!(
      activeThread?.runtime_context_budget &&
      (activeThread.runtime_context_budget.dropped_count ?? 0) > 0
    )
  // "none" falls through to the dropped-history copy, which already reads the
  // runtime_context_budget fallback when no live event is stored.
  const compactBanner = compactBannerKind(contextCompacted)
  // #321 PR-2: single scoped run-busy derivation (shared with FocusBand / App / FleetStrip).
  const scopedRunBusy = useScopedRunBusy()
  const lockCount = scopedRunBusy.lockCount
  const runBusy = scopedRunBusy.runBusy
  const intentOnly = scopedRunBusy.intentOnly

  const processingLabel = (() => {
    // Scope fleet processing hint to active thread — never foreign residual workers.
    const fleetLabel = fleetProcessingLabel({
      workerCount: scopedRunBusy.workerCount,
      lockCount,
      openIntents: scopedRunBusy.openIntents,
      worstStatus: scopedRunBusy.worstStatus,
      llmActive: scopedRunBusy.llmActive,
    })
    // Active fleet only (not paused-only zombies) — suffix while tools/thinking.
    const fleetBit = fleetLabel ? ` · ${fleetLabel.replace(/^舰队/, "").trim()}` : ""
    // #au4dch M1: do NOT hide label when streamingContent is set — tools often
    // run after assistant text; streaming gate previously made UI look idle.
    if (runningTools.length > 0) {
      const base = formatRunningToolsLabel(runningTools) || "执行中"
      return `${base}${fleetBit}`
    }
    // Live answer/reasoning stream owns the bubble — hide status chip
    if (streamingContent || streamingReasoning) return null
    if (processingStatus) return `${processingStatus}${fleetBit}`
    if (threadBusy || isProcessing) {
      return `思考中${fleetBit}`
    }
    return null
  })()

  // Fingerprint of transcript tail — length alone misses SET_MESSAGES full replace
  // (same count, new ids) and tool_call result expansion (same count, taller cards).
  const lastMsg = messages.length > 0 ? messages[messages.length - 1] : null
  const stickKey = [
    messages.length,
    lastMsg?.id ?? "",
    typeof lastMsg?.content === "string" ? lastMsg.content.length : 0,
    Array.isArray(lastMsg?.tool_calls)
      ? lastMsg!.tool_calls!
          .map((tc: any) => `${tc?.id ?? ""}:${tc?.status ?? ""}:${String(tc?.result ?? "").length}`)
          .join("|")
      : "",
    streamingContent ? streamingContent.length : 0,
    streamingReasoning ? streamingReasoning.length : 0,
    processingLabel ? "1" : "0",
  ].join(":")

  // SoT §6: false-end banner when local turn idle but run still live
  const fakeEndLabel =
    !threadBusy && runBusy
      ? intentOnly
        ? "任务板还有待处理的步骤"
        : "编排本轮已结束 · 子任务还在跑"
      : null

  // L-4 (#390): loop status line — live frame verbatim; loop_state backfill
  // only when no frame has arrived for this thread (panel reopen).
  const loopView = activeThreadId
    ? loopStatusByThreadId[activeThreadId] ?? backfillLoopView(activeThread)
    : null
  const runTerminal = activeThreadId ? runTerminalByThreadId[activeThreadId] ?? null : null
  const loopSuggestVisible = Boolean(loopSuggest && loopSuggest.threadId === activeThreadId)
  const action = loopAction(activeThread, loopView, chatSurface(state, activeThread?.config_override).mode,
    state.nativeCruise?.tools_enabled === true && !state.overlayStandby && !hydrating &&
    !threadBusy && !runBusy && !loopSuggestVisible && pendingConfirmToolNames.size === 0)
  const showRoundLimitHint = shouldShowRoundLimitHint(loopView, runTerminal, loopSuggestVisible)
  // Auto-scroll to bottom when transcript / stream grows.
  // Respects user scroll: if the user scrolled up to read history, stop forcing
  // the view back to the bottom (audit L5). Long threads previously only watched
  // messages.length — full reloads (same count) and late layout growth (tool cards,
  // markdown) left the viewport at the top or mid-history.
  // Stickiness is delivered by scrollTop + ResizeObserver on contentRef (not CSS
  // overflow-anchor — container disables anchoring to avoid yank-to-top).
  useEffect(() => {
    const unchanged =
      stickKey === lastStickKeyRef.current &&
      messages.length === lastMessageCountRef.current &&
      !streamingContent &&
      !streamingReasoning
    if (unchanged) return
    lastStickKeyRef.current = stickKey
    lastMessageCountRef.current = messages.length
    if (!pinnedRef.current) return
    requestAnimationFrame(() => scrollToBottom())
  }, [stickKey, messages.length, streamingContent, streamingReasoning, scrollToBottom])

  // Content-height growth (mermaid, tool results, KaTeX) does not change React
  // deps — keep glued when still pinned.
  useEffect(() => {
    const content = contentRef.current
    if (!content || typeof ResizeObserver === "undefined") return
    const ro = new ResizeObserver(() => {
      if (pinnedRef.current) scrollToBottom()
    })
    ro.observe(content)
    return () => ro.disconnect()
  }, [scrollToBottom])

  const [readingEarlier, setReadingEarlier] = useState(false)
  const handleScroll = useCallback(() => {
    if (ignoreScrollRef.current) return
    const container = containerRef.current
    if (!container) return
    const distanceFromBottom =
      container.scrollHeight - container.scrollTop - container.clientHeight
    // Slightly looser threshold: subpixel + large side-panel fonts on long threads.
    pinnedRef.current = distanceFromBottom < 120
    setReadingEarlier(!pinnedRef.current)
  }, [])

  // On thread switch, re-pin to the bottom so the new thread auto-scrolls
  // instead of inheriting a stale "user scrolled up" pin from the previous
  // thread (audit L5).
  useEffect(() => {
    pinnedRef.current = true
    setReadingEarlier(false)
    lastStickKeyRef.current = ""
    lastMessageCountRef.current = -1
    requestAnimationFrame(() => scrollToBottom())
  }, [activeThreadId, scrollToBottom])

  // Prefetch mermaid in the background once the panel is idle so the first
  // committed diagram doesn't stall on the chunk load (decision G3).
  useEffect(() => {
    const ric = (window as any).requestIdleCallback as
      | ((cb: () => void, opts?: { timeout: number }) => number)
      | undefined
    if (ric) {
      const h = ric(() => prefetchMermaid(), { timeout: 3000 })
      return () => (window as any).cancelIdleCallback?.(h)
    }
    const t = setTimeout(prefetchMermaid, 1500)
    return () => clearTimeout(t)
  }, [])

  // Stable callbacks so MessageRow memoization is effective (audit item 11).
  // Without useCallback, every ChatView render creates new function identities,
  // busting React.memo on every row.
  const chatContext = useChatContext(activeThreadId, activeThread?.fleet_after_run_id)
  const afterRunRef = useRef(activeThread?.fleet_after_run_id)
  afterRunRef.current = activeThread?.fleet_after_run_id
  // Keep latest context/thread/export refs so memoized MessageRow callbacks never capture stale settings (`R18-P2-04`).
  const chatContextRef = useRef(chatContext)
  chatContextRef.current = chatContext
  const activeThreadIdRef = useRef(activeThreadId)
  activeThreadIdRef.current = activeThreadId
  const messagesRef = useRef(messages)
  messagesRef.current = messages
  const pendingUploadsRef = useRef(state.pendingUploads)
  pendingUploadsRef.current = state.pendingUploads
  const exportIncludeReasoningRef = useRef(exportIncludeReasoning)
  exportIncludeReasoningRef.current = exportIncludeReasoning

  const handleRegenerate = useCallback((messageId: string, editedMessage?: string) => {
    const tid = activeThreadIdRef.current
    if (!tid) return
    // Refuse regenerating an in-flight optimistic upload bubble until the authoritative
    // upload message arrives so edits cannot race with pending upload recovery or lose
    // visual/meeting taint bits (`R52-P0-04`).
    const pendingUpload = pendingUploadsRef.current?.[tid]
    if (pendingUpload && pendingUpload.messageId === messageId) {
      return
    }
    const trimmedEdit = typeof editedMessage === "string" ? editedMessage.trim() : ""
    const regenId = trimmedEdit ? crypto.randomUUID() : undefined
    const targetMsg = messagesRef.current.find((m) => m.id === messageId)
    const regenProv = regenId ? deriveEditedRegenProvenance(targetMsg) : undefined
    if (regenId) {
      // Track edited regeneration text, target turn identity, and monotonic provenance
      // so any host rejection (e.g. stored attachment or `thread_open_in_desktop`) or
      // disconnect restores the caption + provenance without false retirement (`R41-P1-07`, `R42-P1-06`, `R42-P1-07`).
      dispatch({
        type: "SET_PENDING_CHAT_SEND",
        send: {
          id: regenId,
          threadId: tid,
          text: editedMessage!,
          regen: true,
          regenTargetMessageId: messageId,
          ...(targetMsg ? { regenPriorText: targetMsg.content } : {}),
          ...(regenProv?.privateMaterial ? { privateMaterial: true } : {}),
          ...(regenProv?.sourceTaints !== undefined ? { sourceTaints: regenProv.sourceTaints } : {}),
        },
      })
    }
    const pending = chrome.runtime.sendMessage({
      type: "chat.regenerate",
      ...(regenId ? { id: regenId } : {}),
      thread_id: tid,
      message_id: messageId,
      ...(afterRunRef.current && { fleet_after_run_id: afterRunRef.current }),
      message: editedMessage,
      private_material: regenProv?.privateMaterial === true,
      source_taints: regenProv?.sourceTaints ?? (regenProv?.privateMaterial ? 1 : 0),
      chat_context: chatContextRef.current,
    })
    dispatch({ type: "SET_PROCESSING", isProcessing: true })
    if (regenId && pending && typeof (pending as Promise<unknown>).then === "function") {
      void (pending as Promise<{ ok?: boolean; aborted?: boolean } | undefined>)
        .catch(() => undefined)
        .then((reply) => {
          if (reply?.ok) return
          if (reply?.ok === false) {
            // Queue restore BEFORE clearing the pending record, gated on `requirePending`,
            // so a late rejection after permanent deletion or reconciliation cannot restore
            // deleted text even if `settledComposerRestoreIds` rotated (`R58-P2-03`).
            dispatch({
              type: "QUEUE_COMPOSER_RESTORE",
              requirePending: true,
              restore: {
                id: regenId,
                threadId: tid,
                text: editedMessage!,
                ...(regenProv?.privateMaterial ? { privateMaterial: true } : {}),
                ...(regenProv?.sourceTaints !== undefined
                  ? { sourceTaints: regenProv.sourceTaints }
                  : {}),
              },
            })
            dispatch({ type: "CLEAR_PENDING_CHAT_SEND", id: regenId })
          } else {
            dispatch({ type: "MARK_PENDING_CHAT_SEND_INDETERMINATE", id: regenId })
          }
          if (activeThreadIdRef.current === tid) {
            dispatch({ type: "SET_PROCESSING", isProcessing: false })
          }
        })
    }
  }, [dispatch])

  const handleFork = useCallback((messageId: string) => {
    const tid = activeThreadIdRef.current
    if (!tid) return
    const operationId = crypto.randomUUID()
    dispatch({ type: "BEGIN_THREAD_FORK", operationId, sourceThread: tid })
    chrome.runtime.sendMessage({
      type: "thread.fork",
      operation_id: operationId,
      thread_id: tid,
      message_id: messageId,
    })
  }, [dispatch])

  // Export the Q&A pair containing this message as Markdown (UI-side download).
  const handleExport = useCallback((messageId: string) => {
    const tid = activeThreadIdRef.current
    if (!tid) return
    exportObsidian(dispatch, {
      type: "thread.export_obsidian",
      thread_id: tid,
      // "single" = export just the clicked message (e.g. one response), not the whole
      // Q&A turn. (qa_pair would include the preceding question too.)
      scope: "single",
      anchor_message_id: messageId,
      include_reasoning: exportIncludeReasoningRef.current === true,
    })
  }, [dispatch])

  return (
    <div
      className="cm-conversation-surface"
      data-conversation-font-size={state.conversationFontSize}
      style={{ ...styles.shell, ...conversationFontStyle(state.conversationFontSize) } as CSSProperties}
    >
      <style>{quietActionsCSS}</style>
      {/* #321 PR-2: popout bar removed — the 弹出对话框 affordance lives on StatusRail now. */}
      <div className="cm-chat-scroll" tabIndex={-1} role="region" aria-label="对话记录" style={styles.container} ref={containerRef} onScroll={handleScroll}>
      <div className="cm-chat-content" ref={contentRef} style={styles.contentInner}>
        {showCompactBanner && (
          <NoticeCard tone="warning" role="status" testId="context-notice-card">
            {compactBanner === "shrink" ? (
              <>
                <strong>工具结果已截断</strong>
                （自动压缩未丢掉更早轮次，但最长工具正文改成了占位，避免半截 JSON）。
                下方消息列表仍为完整原文。
              </>
            ) : compactBanner === "unknown" ? (
              <>
                <strong>上下文可能已被压缩</strong>
                （本次没有收到压缩详情）。
                下方仍可查看完整的原始对话。
              </>
            ) : compactBanner === "prompt" ? (
              <>
                <strong>上下文可能超预算</strong>
                （当前为「仅提示」模式，未压缩）。
                {state.config.native_approval_policy ? "可减少本次输入，或新建对话继续。" : <>
                可在「对话模型」中改为「自动压缩」。
                <button
                  type="button"
                  style={{
                    marginLeft: 8,
                    border: "none",
                    background: "transparent",
                    color: tokens.accent,
                    cursor: "pointer",
                    fontSize: 11,
                    textDecoration: "underline",
                    padding: 0,
                  }}
                  onClick={() =>
                    dispatch({ type: "OPEN_SETTINGS_SECTION", section: "model-chat" })
                  }
                >
                  打开对话模型设置
                </button>
                </>}
              </>
            ) : (
              <>
                <strong>模型上下文已压缩</strong>
                （约去掉{" "}
                {contextCompacted?.droppedCount ??
                  activeThread?.runtime_context_budget?.dropped_count ??
                  "?"}{" "}
                条请求侧消息
                {compactMode === "h1"
                  ? "，含结构化工作记忆"
                  : compactMode === "m2"
                    ? "，含滚动摘要"
                    : ""}
                ）。
                下方消息列表仍为完整原文；模型可能看不到较早轮次。
                {rollingSummary || handoff ? (
                  <button
                    type="button"
                    style={{
                      marginLeft: 8,
                      border: "none",
                      background: "transparent",
                      color: tokens.accent,
                      cursor: "pointer",
                      fontSize: 11,
                      textDecoration: "underline",
                      padding: 0,
                    }}
                    onClick={() => setSummaryOpen(true)}
                  >
                    查看摘要
                  </button>
                ) : null}
              </>
            )}
        </NoticeCard>
        )}
        <SummarySheet
          open={summaryOpen && !!(rollingSummary || handoff)}
          onClose={() => setSummaryOpen(false)}
          rollingSummary={rollingSummary}
          handoff={handoff}
        />
        {runItems && runItems.length > 0 && activeThreadId ? (
          // key by thread+listSig: thread switch or list identity remounts to defaultExpanded(n).
          // Sticky/collapse styling lives in RunProgress.
          <RunProgress
            key={`${activeThreadId}:${listSig(runItems)}`}
            threadId={activeThreadId}
            items={runItems}
          />
        ) : null}
        {messages.length === 0 &&
          !hydrating &&
          !streamingContent &&
          !streamingReasoning &&
          !processingLabel && <EmptyState level={level} mode={chatSurface(state, activeThread?.config_override).mode} includePage={chatContext?.include_page !== false} />}
        {transcriptItems.map((item, i) => {
          const itemIsLast = i === transcriptItems.length - 1
          const liveFrontier = i === liveFrontierIdx
          if (item.kind === "tools") {
            return (
              <ToolHistoryBlock
                key={`tools-${item.msgs[0]!.id}`}
                msgs={item.msgs}
                rounds={item.rounds}
                threadBusy={Boolean(liveFrontier && threadBusy)}
                pendingConfirmToolNames={liveFrontier ? pendingConfirmToolNames : EMPTY_CONFIRM_NAMES}
              />
            )
          }
          const msg = item.msg
          const outcomeTarget =
            msg.role !== "user" && interruptionNotice(msg)?.kind === "outcome_unknown"
              ? extractOutcomeUnknownTarget(messages, msg.id)
              : null
          return (
            <MessageRow
              key={msg.client_message_id || msg.id}
              msg={msg}
              reasoningFolded={item.reasoningFolded === true}
              activeThreadId={activeThreadId}
              sendShortcut={sendShortcut}
              onRegenerate={handleRegenerate}
              onFork={handleFork}
              onExport={handleExport}
              showReasoningMode={showReasoningMode}
              exportIncludeReasoning={exportIncludeReasoning === true}
              isLast={itemIsLast}
              isPendingUpload={!!(activeThreadId && state.pendingUploads[activeThreadId]?.messageId === msg.id)}
              outcomeUnknownTabId={outcomeTarget?.tabId}
              outcomeUnknownUrl={outcomeTarget?.url}
              outcomeUnknownNavigationKey={outcomeTarget?.navigationKey}
              dispatch={dispatch}
            />
          )
        })}
        {(streamingReasoning || streamingContent) && (
          <div style={styles.agentMsg}>
            <div style={styles.messageCol}>
              <ReplyAuthor />
              {streamingReasoning ? (
                <ReasoningBlock
                  content={streamingReasoning}
                  live={!streamingContent}
                  mode={showReasoningMode}
                />
              ) : null}
              {streamingContent ? (
                <div style={styles.agentBubble}>
                  <StreamingMarkdown content={streamingContent} />
                  <Cursor />
                </div>
              ) : streamingReasoning ? (
                <div style={styles.statusBubble}>
                  思考中
                  <span style={styles.statusDots}>...</span>
                </div>
              ) : null}
            </div>
          </div>
        )}
        {processingLabel && (
          <div style={styles.agentMsg}>
            <div style={styles.statusBubble}>
              {processingLabel}
              <span style={styles.statusDots}>...</span>
            </div>
          </div>
        )}
        {fakeEndLabel && !processingLabel && (
          <div style={styles.agentMsg}>
            <button
              type="button"
              style={styles.fakeEnd}
              onClick={() => intentOnly ? openMaterialPanel("board") : dispatch({ type: "SET_FLEET_LIST_OPEN", open: true })}
            >
              {fakeEndLabel}
              <span style={{ color: tokens.accent, marginLeft: 6 }}>{intentOnly ? "查看任务板" : "查看子任务"}</span>
            </button>
          </div>
        )}
        {activeThreadId && fleetFollowup && (
          <div style={styles.agentMsg}>
            <FleetFollowupChoice threadId={activeThreadId} followup={fleetFollowup} selectionRevision={native?.selection_revision} />
          </div>
        )}
        {loopView && activeThreadId ? (
          <div style={styles.agentMsg}>
            <LoopStatusRow
              view={loopView}
              contract={contractSummary(activeThread)}
              threadId={activeThreadId}
              pendingConfirms={pendingConfirmToolNames.size}
            />
          </div>
        ) : showRoundLimitHint ? (
          <div style={styles.agentMsg}>
            <RoundLimitHint />
          </div>
        ) : null}
        {action && activeThreadId ? (
          <div style={styles.agentMsg}>
            <LoopAction key={JSON.stringify([activeThreadId, activeThread?.fleet_after_run_id])} threadId={activeThreadId} action={action} thread={activeThread} />
          </div>
        ) : null}
        {loopSuggest && loopSuggest.threadId === activeThreadId && activeThreadId ? (
          <div style={styles.agentMsg}>
            <LoopSuggestCard
              threadId={activeThreadId}
              afterRun={activeThread?.fleet_after_run_id}
              unticked={loopSuggest.unticked}
              budgetStopped={loopSuggest.budgetStopped}
              onDismiss={() => dispatch({ type: "CLEAR_LOOP_SUGGEST" })}
            />
          </div>
        ) : null}
        {activeThreadId && activeThread?.agent_role !== "worker" && (
          <FleetSuggestCard key={activeThreadId + ":" + state.activeThreadSelectionRevision}
            threadId={activeThreadId} connected={state.connectionState === "connected"}
            connectionRevision={state.codingHistoryConnectionRevision}
            readOnly={!!state.overlayStandby || !!hydrating} busy={threadBusy}
            style={styles.agentMsg}
          />
        )}
      </div>
      <KnowledgeImportModal />
      </div>
      {readingEarlier && <button type="button" className="cm-latest" onClick={() => {
        pinnedRef.current = true
        setReadingEarlier(false)
        scrollToBottom()
        containerRef.current?.focus({ preventScroll: true })
      }}><IconChevronDown size={14} />回到最新</button>}
    </div>
  )
}

function ReplyAuthor() {
  return <span className="cm-speaker"><Mascot size={20} />CMspark</span>
}

/** 48px transcript thumb — preview JPEG or empty tile + name. No lightbox. */
function UserImageThumb({ att }: { att: MessageAttachment }) {
  const preview = typeof att.preview_jpeg_b64 === "string" ? att.preview_jpeg_b64 : ""
  const [broken, setBroken] = useState(false)
  const src = !broken && previewImageSafe(preview) ? previewDataUrl(preview) : ""
  if (src) {
    return (
      <img
        src={src}
        alt={att.name || "image"}
        width={48}
        height={48}
        style={styles.thumbImg}
        onError={() => setBroken(true)}
      />
    )
  }
  return (
    <div style={styles.thumbEmpty} title={att.name || "image"}>
      {att.name || "image"}
    </div>
  )
}

/**
 * Memoized historical message row. Subscribes only to its own msg prop;
 * token-stream updates to `streamingContent` in the parent do NOT re-render this.
 * Edit state is local per-row (only one row can be interacted with at a time anyway).
 */
const MessageRow = memo(function MessageRow({
  msg,
  activeThreadId,
  sendShortcut,
  showReasoningMode,
  exportIncludeReasoning: _exportIncludeReasoning,
  reasoningFolded = false,
  isLast = false,
  isPendingUpload = false,
  outcomeUnknownTabId,
  outcomeUnknownUrl,
  outcomeUnknownNavigationKey,
  onRegenerate,
  onFork,
  onExport,
  dispatch,
}: {
  msg: any
  activeThreadId: string | null
  sendShortcut: string
  showReasoningMode: "always_collapsed" | "auto_live" | "always_open"
  /** Primitive so custom memo re-renders when Settings export opt-in flips (P0-1). */
  exportIncludeReasoning: boolean
  /** #502 A: the covered round's thinking folded into the following audit
   *  block — no standalone ReasoningBlock header (live stream + final answer
   *  rows are never folded). */
  reasoningFolded?: boolean
  /** #321 PR-6: last message keeps its action bar visible (常驻). */
  isLast?: boolean
  /** True while this optimistic upload bubble has not yet received authoritative persistence (`R52-P0-04`). */
  isPendingUpload?: boolean
  /** Originating tab/URL/navigationKey bound to an OutcomeUnknown turn (`R44-P1-06`, `R48-P1-10`). */
  outcomeUnknownTabId?: number
  outcomeUnknownUrl?: string
  outcomeUnknownNavigationKey?: string
  onRegenerate: (messageId: string, editedMessage?: string) => void
  onFork: (messageId: string) => void
  onExport: (messageId: string) => void
  dispatch: any
}) {
  const isUser = msg.role === "user"
  const hasLongContent = (msg.content?.length || 0) > LONG_CONTENT_THRESHOLD
  // SEC-C: a reloaded tool row's content IS the redacted-stub JSON
  // (companion llm/tool-batch-heal.ts persists JSON.stringify(safeResult)).
  // The ToolCallCard hint already carries the info — skip stub bubble text.
  // Non-sensitive tool rows are unaffected: their content keeps rendering.
  const isToolStubContent = !isUser && isRedactedStubContent(msg.content)
  const honestyChip = !isUser ? truncationHonestyChip(msg) : null
  const interruptBanner = !isUser ? interruptionNotice(msg) : null
  const [isEditing, setIsEditing] = useState(false)
  const [editingText, setEditingText] = useState("")
  const [outcomeActionState, setOutcomeActionState] = useState<{
    status: "idle" | "loading" | "done" | "error"
    title?: string
    url?: string
    snippet?: string
    message?: string
  }>({ status: "idle" })
  // #321 PR-6: coarse-pointer ⋯ expansion (touch has no hover to reveal the bar)
  const [moreOpen, setMoreOpen] = useState(false)
  const moreBtnRef = useRef<HTMLButtonElement | null>(null)
  // useRef so the keydown handler always sees the latest shortcut without
  // busting MessageRow's memo when the user changes the setting.
  const sendShortcutRef = useRef(sendShortcut)
  sendShortcutRef.current = sendShortcut

  const handleCopy = async (text: string) => {
    try {
      await navigator.clipboard.writeText(text)
    } catch {
      const textarea = document.createElement("textarea")
      textarea.value = text
      textarea.style.position = "fixed"
      textarea.style.opacity = "0"
      document.body.appendChild(textarea)
      textarea.select()
      document.execCommand("copy")
      document.body.removeChild(textarea)
    }
  }

  // #321 PR-6: which presentation the action bar uses (gated / persistent /
  // coarse). Computed per render from the pure policy helper.
  const actionMode = messageActionMode({ coarse: isCoarsePointer(), isLast })

  // The full action set (4 + role-specific 1), shared verbatim by the gated
  // hover bar and the coarse-pointer ⋯ expansion.
  const renderActionButtons = () => (
    <>
      <button type="button" style={styles.actionBtn} onClick={() => handleCopy(msg.content || "")} title="复制" aria-label="复制">
        <IconCopy size={13} />
      </button>
      {isUser && !isPendingUpload && (
        <button
          type="button"
          style={styles.actionBtn}
          onClick={() => { setIsEditing(true); setEditingText(captionOnlyForEdit(msg.content || "")) }}
          title="编辑并重新生成"
          aria-label="编辑并重新生成"
        >
          <IconEdit size={13} />
        </button>
      )}
      {isUser && /<document filename=/.test(msg.content || "") && (
        <button
          type="button"
          style={styles.actionBtn}
          title="收入知识库"
          aria-label="收入知识库"
          onClick={() => {
            const m = /<document filename="([^"]+)">\n?([\s\S]*?)\n?<\/document>/.exec(msg.content || "")
            if (!m) return
            const filename = m[1]
            const body = m[2] || ""
            dispatch({
              type: "SET_KNOWLEDGE_PREVIEW",
              preview: {
                title: filename.replace(/\.[^.]+$/, ""),
                description: "",
                preview: body.slice(0, 4000),
                char_count: body.length,
                payload: { content: body },
              },
            })
          }}
        >
          入知识
        </button>
      )}
      {!isUser && msg.local_only !== true && !interruptBanner?.suppressRetry && (
        <button type="button" style={styles.actionBtn} onClick={() => onRegenerate(msg.id)} title="重新生成" aria-label="重新生成">
          <IconRefresh size={13} />
        </button>
      )}
      {msg.local_only !== true && (
        <button type="button" style={styles.actionBtn} onClick={() => onFork(msg.id)} title="创建分支" aria-label="创建分支">
          <IconBranch size={13} />
        </button>
      )}
      {msg.local_only !== true && (
        <button type="button" style={styles.actionBtn} onClick={() => onExport(msg.id)} title="导出此条为 Markdown" aria-label="导出此条为 Markdown">
          <IconDownload size={13} />
        </button>
      )}
      <button
        type="button"
        style={styles.actionBtn}
        title="派给终端助手（编程接力）"
        aria-label="派给终端助手"
        onClick={() => {
          window.dispatchEvent(
            new CustomEvent("cmspark:open-coding-handoff", {
              detail: {
                seedGoal: String(msg.content || "").slice(0, 800),
              },
            }),
          )
        }}
      >
        <span style={{ fontSize: 11, fontWeight: 600 }}>{"</>"}</span>
      </button>
    </>
  )

  return (
    <div className="cmspark-msg-row" data-role={msg.role} style={isUser ? styles.userMsg : styles.agentMsg}>
      <div style={styles.messageCol}>
        {msg.role === "assistant" && !isToolStubContent && (msg.content || msg.reasoning_content || interruptBanner) ? <ReplyAuthor /> : null}
        {isEditing ? (
          <div style={styles.editWrap}>
            <textarea
              value={editingText}
              onChange={(e) => setEditingText(e.target.value)}
              onKeyDown={(e) => {
                if (e.nativeEvent.isComposing || e.nativeEvent.keyCode === 229) return
                // Mirror InputArea's strict modifier check so editor submit matches the
                // configured send shortcut (Cmd-only / Ctrl-only / Enter-only).
                const shortcut = sendShortcutRef.current
                let submit = false
                if (shortcut === "Enter") {
                  submit = e.key === "Enter" && !e.shiftKey && !e.metaKey && !e.ctrlKey
                } else if (shortcut === "Cmd+Enter") {
                  submit = e.key === "Enter" && e.metaKey && !e.ctrlKey
                } else if (shortcut === "Ctrl+Enter") {
                  submit = e.key === "Enter" && e.ctrlKey && !e.metaKey
                }
                if (submit) {
                  e.preventDefault()
                  onRegenerate(msg.id, editingText)
                  setIsEditing(false)
                  setEditingText("")
                } else if (e.key === "Escape") {
                  e.preventDefault()
                  setIsEditing(false)
                  setEditingText("")
                }
              }}
              style={styles.editTextarea}
              rows={3}
              autoFocus
            />
            <div style={styles.editActions}>
              <button
                style={{ ...styles.editBtn, background: tokens.bgElevated, color: tokens.textSecondary, border: `1px solid ${tokens.border}` }}
                onClick={() => { setIsEditing(false); setEditingText("") }}
              >
                取消
              </button>
              <button
                style={{ ...styles.editBtn, background: tokens.accent, color: tokens.userBubbleText, border: "none" }}
                onClick={() => { onRegenerate(msg.id, editingText); setIsEditing(false); setEditingText("") }}
              >
                重新生成
              </button>
            </div>
          </div>
        ) : (
          <>
            {!isUser && msg.reasoning_content && !reasoningFolded ? (
              <ReasoningBlock content={msg.reasoning_content} mode={showReasoningMode} />
            ) : null}
            <div style={isUser ? styles.userBubble : styles.agentBubble}>
              {!isToolStubContent &&
                (hasLongContent ? (
                  <CollapsibleMarkdown content={msg.content} maxPreview={LONG_CONTENT_PREVIEW} renderMermaid />
                ) : (
                  <MarkdownRenderer content={msg.content} renderMermaid />
                ))}
              {/* #502 A (Kimi MAJOR-1): role=tool rows are consumed by the
                  per-turn block; hydrated assistant rows carry function-shape
                  tool_calls whose cards are the block's job too. Only flat
                  live-shape tool_calls that no block swallowed render inline. */}
              {shouldRenderInlineToolCards(msg) &&
                msg.tool_calls?.map((tc: any) => (
                  <ToolCallCard key={tc.id} tc={tc} />
                ))}
              {msg.shellEnableNavigation ? <ShellEnableActions navigation={msg.shellEnableNavigation} /> : null}
            </div>
            {interruptBanner ? (
              <NoticeCard
                tone="warning"
                role="alert"
                testId={interruptBanner.kind === "outcome_unknown" ? "outcome-unknown-notice" : "interrupted-reply-notice"}
                style={{ margin: "6px 0 2px", fontSize: 12 }}
              >
                <div style={{ fontWeight: 600, marginBottom: 2 }}>{interruptBanner.title}</div>
                <div>{interruptBanner.detail}</div>
                {interruptBanner.kind === "outcome_unknown" ? (
                  <>
                    <div style={{ display: "flex", gap: 8, marginTop: 8, flexWrap: "wrap" }}>
                      <button
                        type="button"
                        data-testid="outcome-unknown-reobserve"
                        disabled={outcomeActionState.status === "loading"}
                        onClick={() => {
                          // Strictly read-only direct re-observation of the originating tab:
                          // NEVER overwrites the unsent composer draft or submits an LLM turn (`R44-P1-06`).
                          setOutcomeActionState({ status: "loading", message: "正在只读检查原页面…" })
                          try {
                            chrome.runtime.sendMessage(
                              {
                                type: "browser.reobserve_readonly",
                                ...(outcomeUnknownTabId !== undefined ? { tabId: outcomeUnknownTabId } : {}),
                                ...(outcomeUnknownUrl ? { url: outcomeUnknownUrl } : {}),
                                ...(outcomeUnknownNavigationKey
                                  ? { navigationKey: outcomeUnknownNavigationKey }
                                  : {}),
                              },
                              (res: any) => {
                                if (res?.ok && res.readonly === true) {
                                  setOutcomeActionState({
                                    status: "done",
                                    title: res.title,
                                    url: res.url,
                                    snippet: res.snippet,
                                  })
                                } else {
                                  setOutcomeActionState({
                                    status: "error",
                                    message: res?.message || "无法只读检查原页面，请手动切换到目标页面核对。",
                                  })
                                }
                              },
                            )
                          } catch {
                            setOutcomeActionState({
                              status: "error",
                              message: "无法只读检查原页面，请手动切换到目标页面核对。",
                            })
                          }
                        }}
                        style={{
                          minHeight: 28,
                          padding: "4px 10px",
                          borderRadius: tokens.radiusSm,
                          border: `1px solid ${tokens.warning}`,
                          background: tokens.bgElevated,
                          color: tokens.warningText,
                          fontSize: 11,
                          fontWeight: 600,
                          cursor: outcomeActionState.status === "loading" ? "wait" : "pointer",
                        }}
                      >
                        {outcomeActionState.status === "loading" ? "只读复查中…" : "只读复查页面"}
                      </button>
                      <button
                        type="button"
                        data-testid="outcome-unknown-open-page"
                        onClick={() => {
                          try {
                            chrome.runtime.sendMessage(
                              {
                                type: "browser.focus_origin_tab",
                                ...(outcomeUnknownTabId !== undefined ? { tabId: outcomeUnknownTabId } : {}),
                                ...(outcomeUnknownUrl ? { url: outcomeUnknownUrl } : {}),
                                ...(outcomeUnknownNavigationKey
                                  ? { navigationKey: outcomeUnknownNavigationKey }
                                  : {}),
                              },
                              (res: any) => {
                                if (res && !res.ok && res.message) {
                                  setOutcomeActionState({ status: "error", message: res.message })
                                }
                              },
                            )
                          } catch {
                            setOutcomeActionState({
                              status: "error",
                              message: "切换原操作标签页失败，请手动切回原页面核对。",
                            })
                          }
                        }}
                        style={{
                          minHeight: 28,
                          padding: "4px 10px",
                          borderRadius: tokens.radiusSm,
                          border: `1px solid ${tokens.borderStrong}`,
                          background: tokens.bgElevated,
                          color: tokens.text,
                          fontSize: 11,
                          fontWeight: 500,
                          cursor: "pointer",
                        }}
                      >
                        打开并核对页面
                      </button>
                    </div>
                    {outcomeActionState.status !== "idle" ? (
                      <div
                        data-testid="outcome-unknown-reobserve-result"
                        style={{
                          marginTop: 8,
                          padding: "6px 8px",
                          borderRadius: tokens.radiusSm,
                          background: tokens.bgElevated,
                          border: `1px solid ${tokens.border}`,
                          color: tokens.textSecondary,
                          fontSize: 11,
                          lineHeight: 1.45,
                        }}
                      >
                        {outcomeActionState.status === "done" ? (
                          <>
                            <div style={{ fontWeight: 600, color: tokens.text }}>
                              只读快照{outcomeActionState.title ? ` · ${outcomeActionState.title}` : ""}
                            </div>
                            {outcomeActionState.url ? (
                              <div style={{ wordBreak: "break-all", color: tokens.textMuted }}>
                                {outcomeActionState.url}
                              </div>
                            ) : null}
                            {outcomeActionState.snippet ? (
                              <div style={{ marginTop: 4 }}>{outcomeActionState.snippet}</div>
                            ) : null}
                          </>
                        ) : (
                          <div>{outcomeActionState.message}</div>
                        )}
                      </div>
                    ) : null}
                  </>
                ) : null}
              </NoticeCard>
            ) : null}
            {honestyChip ? (
              <div style={styles.truncChip} role="status">
                {honestyChip}
              </div>
            ) : null}
            {!isUser && Array.isArray(msg.retrieved_sources) ? (
              <RetrievedSourcesChips sources={msg.retrieved_sources} routing={msg.knowledge_routing} showEmpty />
            ) : null}
            {isUser && msg.files?.map((file, index) => (
              <DocumentWarning key={`${file.filename}-${index}`} filename={file.filename} warning={file.warning} />
            ))}
            {isUser && Array.isArray(msg.attachments) && msg.attachments.length > 0 ? (
              <>
              <div style={styles.thumbRow} aria-label="附图">
                {msg.attachments.map((att: MessageAttachment, i: number) => (
                  <UserImageThumb key={`${att.sha256 || att.name}-${i}`} att={att} />
                ))}
              </div>
              <div style={styles.attachMeta}>
                {`📎 ${msg.attachments.map((a: MessageAttachment) => a.name).join(", ")}`}
                {msg.attachments.find((a: MessageAttachment) => a.dest_host)?.dest_host
                  ? ` · → ${msg.attachments.find((a: MessageAttachment) => a.dest_host)!.dest_host}`
                  : ""}
              </div>
              </>
            ) : null}
            {actionMode === "coarse" ? (
              <>
                {/* Touch fallback (hard acceptance): one always-visible ⋯ per
                    message expands the full action set inline — no hover needed. */}
                <div style={{
                  ...styles.actionBar,
                  alignSelf: isUser ? "flex-end" : "flex-start",
                }}>
                  <button
                    type="button"
                    style={{ ...styles.actionBtn, fontSize: 14 }}
                    title="更多操作"
                    aria-label="更多操作"
                    aria-expanded={moreOpen}
                    aria-controls={`msg-more-${msg.id}`}
                    ref={moreBtnRef}
                    onClick={() => setMoreOpen(v => !v)}
                  >
                    ⋯
                  </button>
                </div>
                {moreOpen && (
                  <div
                    id={`msg-more-${msg.id}`}
                    style={{
                      ...styles.actionBar,
                      alignSelf: isUser ? "flex-end" : "flex-start",
                      flexWrap: "wrap",
                    }}
                    role="group"
                    aria-label="消息操作"
                    // NIT-1 close semantics: any executed action (or tap on the
                    // group's padding) dismisses the menu. Capture phase closes
                    // the state while the button's own onClick still runs with
                    // its intact closure — the action fires AND the menu folds.
                    onClickCapture={() => setMoreOpen(false)}
                    onKeyDown={(e) => {
                      if (e.key === "Escape") {
                        e.preventDefault()
                        setMoreOpen(false)
                        moreBtnRef.current?.focus()
                      }
                    }}
                  >
                    {renderActionButtons()}
                  </div>
                )}
              </>
            ) : (
              <div
                className={actionMode === "persistent" ? "cmspark-msg-actions is-last" : "cmspark-msg-actions"}
                style={{
                  ...styles.actionBar,
                  alignSelf: isUser ? "flex-end" : "flex-start",
                }}
              >
                {renderActionButtons()}
              </div>
            )}
          </>
        )}
      </div>
    </div>
  )
}, areMessageRowPropsEqual)

/** Collapsible model thinking / DeepSeek reasoning block. Wave D: mode from settings. */
function ReasoningBlock({
  content,
  live = false,
  mode = "auto_live",
}: {
  content: string
  live?: boolean
  mode?: "always_collapsed" | "auto_live" | "always_open"
}) {
  const initialOpen =
    mode === "always_open" ? true : mode === "always_collapsed" ? false : live
  const [open, setOpen] = useState(initialOpen)
  // Auto-open while live and no answer yet; leave user control once they toggle.
  // Settings mode change (P0-1 dual-truth) resets user toggle so global setting wins.
  const userToggled = useRef(false)
  const prevModeRef = useRef(mode)
  useEffect(() => {
    if (prevModeRef.current !== mode) {
      userToggled.current = false
      prevModeRef.current = mode
    }
    if (userToggled.current) return
    if (mode === "always_open") setOpen(true)
    else if (mode === "always_collapsed") setOpen(false)
    else {
      // auto_live
      if (live) setOpen(true)
      else setOpen(false)
    }
  }, [live, mode])
  if (!content) return null

  const handleCopy = async (e: React.MouseEvent) => {
    e.stopPropagation()
    try {
      await navigator.clipboard.writeText(content)
    } catch {
      /* ignore */
    }
  }

  return (
    <div style={styles.reasoningWrap}>
      <div style={{ display: "flex", alignItems: "center", gap: 4 }}>
        <button
          type="button"
          style={{ ...styles.reasoningToggle, flex: 1 }}
          onClick={() => {
            userToggled.current = true
            setOpen((v) => !v)
          }}
          aria-expanded={open}
        >
          <span style={styles.reasoningLabel}>
            {live ? "模型思考中" : "思考过程"}
            {live ? <span style={styles.statusDots}>...</span> : null}
            {!open && !live ? (
              <span style={styles.reasoningMeta}>（{content.length} 字）</span>
            ) : null}
          </span>
          <span style={styles.reasoningChevron}>{open ? "▾" : "▸"}</span>
        </button>
        <button
          type="button"
          style={styles.actionBtn}
          onClick={handleCopy}
          title="复制思考过程"
          aria-label="复制思考过程"
        >
          复制
        </button>
      </div>
      {open ? (
        <div style={styles.reasoningBody}>
          <pre style={styles.reasoningPre}>{content}</pre>
        </div>
      ) : null}
    </div>
  )
}

function CollapsibleMarkdown({ content, maxPreview, renderMermaid = false }: { content: string; maxPreview: number; renderMermaid?: boolean }) {
  const [expanded, setExpanded] = useState(false)
  const preview = content.substring(0, maxPreview)
  const needsCollapse = content.length > maxPreview

  return (
    <div>
      <MarkdownRenderer content={expanded ? content : preview + (needsCollapse ? "\n\n..." : "")} renderMermaid={renderMermaid} />
      {needsCollapse && (
        <button
          onClick={() => setExpanded(!expanded)}
          style={styles.expandBtn}
          title={expanded ? "收起内容" : "展开完整内容"}
        >
          {expanded ? "收起 ▲" : "展开完整内容 ▼"}
        </button>
      )}
    </div>
  )
}

function toolResultUserHint(result: any): string | null {
  if (!result || result.success !== false) return null
  const err = typeof result.error === "string" ? result.error : ""
  const dataHint =
    typeof result.data?.user_hint_zh === "string" ? result.data.user_hint_zh : ""
  // Prefer structured companion hints (e.g. COOKIE_TRUST_DENIED) when present.
  if (dataHint) return dataHint
  const code = typeof result.error_code === "string" ? result.error_code : ""
  if (code === "WORKER_STILL_RUNNING") {
    return "子任务还在跑，还没有最终 handback。等 Glance 空闲或 wait_workers 后再收；这不会停其他 worker。"
  }
  if (code === "HANDBACK_MISSING_STRUCTURE") {
    return "该 worker 写完的是研究报告正文，不是结构化 JSON handback。其他子任务不受影响，可继续等。"
  }
  if (/default_sandbox_unavailable|cannot create default sandbox|默认工作区沙箱不可用/i.test(err)) {
    return "默认沙箱 ~/CMspark-project 不可用：检查本机权限，或侧栏「场景」→「选择工作区」绑定目录。协议解锁不会跳过。"
  }
  if (
    /workspace_root not set|需要先绑定工作区|pick a folder first|默认使用沙箱|本机读写可用默认沙箱/i.test(
      err,
    )
  ) {
    return "本机读写可用默认沙箱 ~/CMspark-project；真实项目请侧栏「场景」→「选择工作区」。协议解锁 / 运行自主度与场地绑定无关。"
  }
  if (/tool_not_allowed|当前场景不允许|可退出场景|工具白名单|工具面已收窄/i.test(err)) {
    return "本对话工具面已收窄：顶栏点「恢复全工具」或「退出模板」（立即生效）。勿新建对话。三旗巡航会放开普通对话工具面。"
  }
  if (/image_fetch_file_requires_cruise|不能拉取 file:|file_requires_cruise/i.test(err)) {
    return "本地 file: 图需三旗巡航（风险自担），不是确认弹窗。或改用 screenshot；云元数据 SSRF 仍硬拦。"
  }
  if (
    /COOKIE_TRUST|Cookie 信任域|not in the trusted_domains|Access to cookie for domain/i.test(err) ||
    result.data?.error_code === "COOKIE_TRUST_DENIED"
  ) {
    return "本扩展不提供 Cookie 读写工具。请在 Chrome 完成登录后，直接使用对应标签页。"
  }
  // First line of multi-line Chinese errors (skip English "Security Block:" title line)
  const first = err
    .split("\n")
    .find((l: string) => l.trim() && !l.trim().startsWith("[") && /[\u4e00-\u9fff]/.test(l) && l.length < 160)
  if (first) return first.trim().replace(/^Security Block:\s*/i, "")
  return null
}

/**
 * #502 slice A — one chip per assistant turn's tool history.
 *
 * Consecutive role=tool rows (one per tool — live tool.start and hydrated
 * persistence shapes) group into this block: while the turn is live only the
 * current step (running / L2-confirming) stays expanded plus a
 * `已完成 N 步` chip; after the turn ends everything folds behind one
 * `N 步浏览器操作 · 展开审计` chip and the answer owns the viewport.
 * Expanded rows reuse ToolCallCard verbatim — no new card. Folding is plain
 * component state: switching threads / remounting returns to the default
 * collapsed presentation, nothing is written back onto the thread.
 */
const ToolHistoryBlock = memo(function ToolHistoryBlock({
  msgs,
  rounds,
  threadBusy,
  pendingConfirmToolNames,
}: {
  msgs: any[]
  /** #514: per-round split for the pager; falls back to a single round from msgs. */
  rounds?: ToolHistoryRound<any>[]
  threadBusy: boolean
  pendingConfirmToolNames: ReadonlySet<string>
}) {
  const splitRounds: ToolHistoryRound<any>[] =
    rounds ?? [{ msgs }]
  const [auditOpen, setAuditOpen] = useState(false)
  // #514 done-mode pager over rounds. Follow the LATEST round until the user
  // pages — the block does not remount while a run streams (stable key), so an
  // initial page=0 would otherwise strand the chip at ‹ 1/N › when the run
  // ends (grok 514 review).
  const [page, setPage] = useState(splitRounds.length - 1)
  const userPaged = useRef(false)
  useEffect(() => {
    if (!userPaged.current) setPage(splitRounds.length - 1)
  }, [splitRounds.length])
  useEffect(() => {
    if (page > splitRounds.length - 1) setPage(splitRounds.length - 1)
  }, [splitRounds.length, page])

  const toolsOf = (r: ToolHistoryRound<any>) =>
    r.msgs.flatMap((m) => (Array.isArray(m?.tool_calls) ? m.tool_calls : []))
  const toolsAll = useMemo(() => splitRounds.flatMap(toolsOf), [splitRounds])
  const lastRound = splitRounds[splitRounds.length - 1]
  const lastTools = useMemo(() => (lastRound ? toolsOf(lastRound) : []), [lastRound])
  // SecurityConfirmationRequest carries no tool_call id on the wire — correlate
  // by tool_name so an L2-confirming step always stays the expanded current
  // card. Derived from the LIVE round's tools only (#507 + grok 514 review:
  // same-name tools in earlier rounds of this run must never flip, and this
  // set must not be reusable against earlier rounds later).
  const pendingConfirmIds = useMemo(
    () => pendingConfirmIdsFromTools(lastTools, pendingConfirmToolNames),
    [lastTools, pendingConfirmToolNames],
  )
  const lastView = viewToolHistory(lastTools, { threadBusy, pendingConfirmIds })
  const live = threadBusy === true && lastView.kind === "live"
  const totalFailed = useMemo(() => countFailedTools(toolsAll), [toolsAll])

  if (toolsAll.length === 0) return null

  // Failure never hides behind a neutral chip: warning tone when failed > 0.
  const chipTone =
    totalFailed > 0
      ? { ...styles.toolHistoryChip, color: tokens.warning, background: tokens.warningSoft }
      : styles.toolHistoryChip
  const renderCard = (tc: any, i: number) => <ToolCallCard key={tc.id ?? `tc-${i}`} tc={tc} />

  const renderRound = (r: ToolHistoryRound<any>, i: number) => (
    <div key={`round-${i}`}>
      {(r.reasonings ?? []).map((txt, j) => (
        <AuditReasoningSection key={`ar-${i}-${j}`} content={txt} index={j + 1} />
      ))}
      {toolsOf(r).map(renderCard)}
    </div>
  )

  // ---- live: wireframe 原语不变 — 当前步展开，已完成折成一条（跨轮合并） ----
  if (live && lastView.kind === "live") {
    const prevTools = splitRounds.slice(0, -1).flatMap(toolsOf)
    const completedTools = [...prevTools, ...lastView.completed]
    const completedFailed =
      countFailedTools(prevTools) + countFailedTools(lastView.completed)
    return (
      <div className="cmspark-msg-row" style={styles.agentMsg}>
        <div style={styles.messageCol}>
          <div style={styles.agentBubble}>
            {completedTools.length > 0 ? (
              <button
                type="button"
                style={chipTone}
                aria-expanded={auditOpen}
                aria-label={liveChipLabel(completedTools.length, completedFailed)}
                onClick={() => setAuditOpen((v) => !v)}
              >
                {liveChipLabel(completedTools.length, completedFailed)}
              </button>
            ) : null}
            {auditOpen ? (
              <div>
                {splitRounds.slice(0, -1).map(renderRound)}
                {(lastRound.reasonings ?? []).map((txt, j) => (
                  <AuditReasoningSection key={`ar-last-${j}`} content={txt} index={j + 1} />
                ))}
                {lastView.completed.map(renderCard)}
              </div>
            ) : null}
            <ToolCallCard tc={lastView.current} />
          </div>
        </div>
      </div>
    )
  }

  // ---- done: 单块固定空间 + 轮次翻页 + 展开审计（#514 用户形态） ----
  const totalPages = splitRounds.length
  const reviews = toolsAll.filter(tc => tc?.result?.data?.native_review === true && tc.result.success === true)
  let material: MaterialCheck | undefined
  for (let i = toolsAll.length - 1; i >= 0 && !material; i--) material = toolMaterialCheck(toolsAll[i])
  const chipLabel = material && totalPages === 1 && toolsAll.length === 1
    ? (auditOpen ? "收起核对过程" : "查看核对过程")
    : reviews.length === toolsAll.length && totalPages === 1
    ? (auditOpen ? "收起评审详情" : "查看评审详情")
    : donePagerChipLabel(page, totalPages, toolsAll.length, totalFailed)
  return (
    <div className="cmspark-msg-row" style={styles.agentMsg}>
      <div style={styles.messageCol}>
        <div style={styles.agentBubble}>
          {/* #514: wrap — the pager chip line must never blow out 320px */}
          <div style={{ display: "flex", flexWrap: "wrap", alignItems: "center", gap: 4 }}>
            <button
              type="button"
              style={chipTone}
              aria-expanded={auditOpen}
              aria-label={chipLabel}
              onClick={() => setAuditOpen((v) => !v)}
            >
              {chipLabel}
            </button>
            {totalPages > 1 ? (
              <>
                <button
                  type="button"
                  aria-label="上一段"
                  style={{
                    ...styles.toolHistoryPagerBtn,
                    ...(page <= 0 ? styles.toolHistoryPagerBtnDisabled : {}),
                  }}
                  disabled={page <= 0}
                  onClick={() => {
                    userPaged.current = true
                    setPage((p) => Math.max(0, p - 1))
                  }}
                >
                  ‹
                </button>
                <button
                  type="button"
                  aria-label="下一段"
                  style={{
                    ...styles.toolHistoryPagerBtn,
                    ...(page >= totalPages - 1 ? styles.toolHistoryPagerBtnDisabled : {}),
                  }}
                  disabled={page >= totalPages - 1}
                  onClick={() => {
                    userPaged.current = true
                    setPage((p) => Math.min(totalPages - 1, p + 1))
                  }}
                >
                  ›
                </button>
              </>
            ) : null}
          </div>
          {!auditOpen && material && <MaterialReceipt check={material} />}
          {auditOpen ? renderRound(splitRounds[page], page) :
            reviews.length > 0 ? <ReviewHandoff tc={reviews[reviews.length - 1]} /> : null}
        </div>
      </div>
    </div>
  )
})

/**
 * #502 A: a covered round's thinking inside the expanded audit view. Collapsed
 * by default — the audit surface stays quiet until asked (执行过的过程不占位).
 */
function AuditReasoningSection({ content, index }: { content: string; index: number }) {
  const [open, setOpen] = useState(false)
  return (
    <div style={styles.reasoningWrap}>
      <div style={{ display: "flex", alignItems: "center", gap: 4 }}>
        <button
          type="button"
          style={{ ...styles.reasoningToggle, flex: 1 }}
          aria-expanded={open}
          onClick={() => setOpen((v) => !v)}
        >
          <span style={styles.reasoningLabel}>
            第 {index} 段思考
            {!open ? <span style={styles.reasoningMeta}>（{content.length} 字）</span> : null}
          </span>
          <span style={styles.reasoningChevron}>{open ? "▾" : "▸"}</span>
        </button>
      </div>
      {open ? (
        <div style={styles.reasoningBody}>
          <pre style={styles.reasoningPre}>{content}</pre>
        </div>
      ) : null}
    </div>
  )
}

function MaterialReceipt({ check }: { check: MaterialCheck }) {
  const { state } = useAgentStore()
  return <MaterialCheckCard check={check} history docs={state.knowledgeDocs} />
}

function ReviewHandoff({ tc }: { tc: any }) {
  const { state: agentState } = useAgentStore()
  const [reviewOpenError, setReviewOpenError] = useState("")
  const reviewId = ["code_review_create", "code_review_read"].includes(tc.tool_name)
    ? tc.result?.data?.review_id ?? tc.result?.review_id : null
  const nativeReview = !!agentState.config?.native_approval_policy || tc.result?.data?.native_review === true
  const reviewReadonly = agentState.threads.find(thread => thread.id === agentState.activeThreadId)?.execution_policy === "plan_readonly"
  if (!agentState.activeThreadId || typeof reviewId !== "string" || !reviewId || tc.result?.success === false) return null
  return (
    <div style={{ marginTop: 6, lineHeight: 1.55, fontSize: 12, color: tokens.textSecondary }}>
      <button type="button" disabled={reviewReadonly}
        style={{ ...styles.toolHistoryChip, marginTop: 0, minHeight: 32, padding: "4px 10px", fontSize: 12,
          color: reviewReadonly ? tokens.textMuted : tokens.accent, cursor: reviewReadonly ? "default" : "pointer" }}
        title={reviewReadonly ? "计划只读模式不能打开终端或导入报告" : undefined} onClick={(event) => {
          event.stopPropagation()
          chrome.runtime.sendMessage({ type: "terminal.open_tab", thread_id: agentState.activeThreadId, review_id: reviewId, ...(nativeReview ? { read_only: true } : {}) }, response => {
            setReviewOpenError(chrome.runtime.lastError?.message || (response?.ok ? "" : response?.error || "未能打开评审页面"))
          })
        }}>{nativeReview ? "核对并回传外部评审" : "在终端审阅并回传"}</button>
      {nativeReview && <div style={{ marginTop: 4 }}>仓库与提交身份未核验。只读回传，不启动终端。</div>}
      {reviewOpenError && <div role="alert" style={{ color: tokens.danger }}>{reviewOpenError}</div>}
    </div>
  )
}

function ToolCallCard({ tc }: { tc: any }) {
  const { state: agentState, dispatch } = useAgentStore()
  const [expanded, setExpanded] = useState(false)
  const [visionExpanded, setVisionExpanded] = useState(false)
  const [shellExpanded, setShellExpanded] = useState(false)
  const [showRawJson, setShowRawJson] = useState(false)
  const hasResult = tc.result && !tc.error
  const userHint = hasResult ? toolResultUserHint(tc.result) : null
  // SEC-C redacted stub: a reloaded thread reads the collapsed placeholder from
  // threads/*.json (companion security/tool-persistence-redact.ts). Render a
  // friendly hint instead of the raw stub JSON — live turns are unaffected.
  const redactedStub = hasResult ? extractRedactedStub(tc.result) : null
  // #255 三态: read-tier tools (get_page_text / get_page_html / evaluate) may
  // persist a truncated-prefix envelope — render the prefix with the explicit
  // "已保留前 N/共 M 字符" copy (never implying the full content persisted).
  const truncatedPrefix = hasResult && !redactedStub ? extractTruncatedPrefix(tc.result) : null
  const material = hasResult && !redactedStub && !truncatedPrefix && toolMaterialCheck(tc)
  if (material) return <div data-testid="tool-call-card" data-tool={tc.tool_name}>
    <MaterialCheckCard check={material} history docs={agentState.knowledgeDocs} />
  </div>
  // collapseResult (shape B) swallows `error` on failure rows — success===false
  // is the only surviving signal, so surface it in the hint line.
  const stubFailed = redactedStub !== null && tc.result?.success === false
  // Avoid stringifying huge objects on every render; cap preview stringification.
  // Truncated-prefix envelopes render the persisted prefix, not the envelope JSON.
  const resultStr = hasResult
    ? truncatedPrefix
      ? truncatedPrefix.prefix
      : JSON.stringify(tc.result, null, 2)
    : ""
  const isLongResult = resultStr.length > TOOL_RESULT_PREVIEW

  const isVisionTool = tc.tool_name === "screenshot" || tc.tool_name === "analyze_image"
  const visionDescription = tc.result?.data?.vision_description
  const hasVisionDescription = isVisionTool && visionDescription

  // WP4 (WI-5/X2): host_computer 紧凑任务卡——completed/total、error_code
  // (失败红色)、「📂 打开证据目录」。字段提取走纯函数 extractComputerCardData
  // (真实网线 snake_case 优先、camel 回退;无 evidenceDir 的旧 companion
  // 结果只读展示),fixture 测试在 computer-task-state 套件。
  const isComputerTask = tc.tool_name === "host_computer"
  const computerCard = isComputerTask ? extractComputerCardData(tc.result) : null
  const computerFailed = computerCard !== null && (computerCard.failed || tc.status === "error")

  // #322: SETTINGS_REQUIRED pointer — restricted capability not configured.
  // Fixed template + deep-link into the settings accordion; nothing pre-filled.
  const settingsPointer = hasResult ? extractSettingsPointer(tc.result) : null

  // shell_exec: command + stdout/stderr plain text (not buried JSON headers).
  // History reload often omits status — derive from result.success / exit_code.
  const isShellExec = tc.tool_name === "shell_exec"
  const shellCard = isShellExec ? extractShellCardData(tc.params, tc.result) : null
  const shellBodyLong =
    !!shellCard && shellCard.body.length > SHELL_BODY_PREVIEW_CHARS
  const shellFailed = !!shellCard && (shellCard.failed || tc.status === "error")

  // Live tool.start sets status; history reload often omits it — derive from result.
  // S41 multi-adv: shell_exec returns success:true with exit_code≠0 so the agent
  // can read stdout — prefer shellFailed over tc.status for glyph/tone (avoid ✓+red).
  const derivedStatus: string =
    tc.status === "running"
      ? "running"
      : shellCard && shellFailed
        ? "error"
        : tc.status === "success" || tc.status === "error"
          ? tc.status
          : shellCard
            ? hasResult
              ? shellFailed
                ? "error"
                : "success"
              : "unknown"
            : hasResult
              ? tc.result?.success
                ? "success"
                : "error"
              : "unknown"
  const statusTone = statusColor(derivedStatus)
  const statusGlyph =
    derivedStatus === "running" ? "…" : derivedStatus === "success" ? "✓" : derivedStatus === "error" ? "!" : "–"

  // #au4dch ST-3: live progress from tool.progress
  const progressElapsed =
    typeof tc.progress_elapsed_ms === "number" ? tc.progress_elapsed_ms : null
  const progressOut =
    typeof tc.progress_stdout_tail === "string" ? tc.progress_stdout_tail : ""
  const progressErr =
    typeof tc.progress_stderr_tail === "string" ? tc.progress_stderr_tail : ""
  const showLiveProgress =
    derivedStatus === "running" && (progressElapsed != null || progressOut || progressErr)

  // Generic tools use the named disclosure button. Shell owns its own control.
  // Redacted stubs never expand — there is no content to reveal.
  const canExpandGeneric = hasResult && isLongResult && !isShellExec && !redactedStub

  return (
    <div
      style={{
        ...styles.toolCard,
        // G3: status via left hairline only — not a full-border cage
        borderLeftColor: shellFailed ? tokens.danger : statusTone,
        cursor: "default",
      }}
      data-testid="tool-call-card"
      data-tool={tc.tool_name || ""}
    >
      <div style={styles.toolHeader}>
        <span
          style={{
            ...styles.toolStatusGlyph,
            color: shellFailed ? tokens.danger : statusTone,
          }}
          aria-label={derivedStatus || "unknown"}
        >
          {statusGlyph}
        </span>
        <span style={styles.toolName}>
          {isShellExec ? "shell_exec · 本机命令" : tc.tool_name}
        </span>
        {isVisionTool && tc.vision_status === "analyzing" && (
          <span style={styles.toolMeta}>Analyzing…</span>
        )}
        {isVisionTool && tc.vision_status === "done" && (
          <span style={styles.toolMeta}>
            Vision {tc.vision_latency_ms ? `${(tc.vision_latency_ms / 1000).toFixed(1)}s` : ""}
          </span>
        )}
        {isVisionTool && tc.vision_status === "cached" && (
          <span style={{ ...styles.toolMeta, color: tokens.textMuted }}>Vision cached</span>
        )}
        {isVisionTool && tc.vision_status === "error" && (
          <span style={{ ...styles.toolMeta, color: tokens.warning }} title={tc.vision_error}>
            {tc.vision_model ? `${tc.vision_model} · ` : ""}识别失败{tc.vision_error ? ` · ${tc.vision_error}` : ""}
          </span>
        )}
        {canExpandGeneric && (
          <button type="button" aria-label={`${expanded ? "收起" : "展开"} ${tc.tool_name} 详情`} aria-expanded={expanded} style={{ ...styles.toolExpandHint, border: "none", background: "transparent", cursor: "pointer", minHeight: 32 }} onClick={e => { e.stopPropagation(); setExpanded(!expanded) }}>{expanded ? "收起" : "详情"}</button>
        )}
        {showLiveProgress && progressElapsed != null && (
          <span style={styles.toolMeta} data-testid="tool-progress-elapsed">
            {Math.floor(progressElapsed / 1000)}s
          </span>
        )}
        {isShellExec && derivedStatus === "running" && typeof tc.id === "string" && tc.id && (
          <button
            type="button"
            data-testid="shell-stop-btn"
            title="停止此 shell 命令（不中断整轮对话）"
            onClick={(e) => {
              e.stopPropagation()
              chrome.runtime.sendMessage({
                type: "shell.exec.abort",
                tool_call_id: tc.id,
                thread_id: agentState.activeThreadId || undefined,
              })
            }}
            style={{
              ...styles.toolLinkBtn,
              marginLeft: "auto",
              color: tokens.danger,
              border: `1px solid ${tokens.danger}`,
              borderRadius: tokens.radiusSm,
              padding: "1px 6px",
              fontSize: 10,
              cursor: "pointer",
              background: "transparent",
            }}
          >
            停止
          </button>
        )}
      </div>
      {shellCard && !redactedStub && shellCard.commandPreview && (
        <div
          style={{
            ...styles.toolInset,
            marginTop: 6,
            fontFamily: tokens.fontMono,
            fontSize: 10,
            lineHeight: 1.4,
            color: tokens.textSecondary,
            wordBreak: "break-all",
          }}
          data-testid="shell-command-preview"
          title={shellCard.command || undefined}
        >
          <span style={{ color: tokens.textMuted, marginRight: 4 }}>$</span>
          {shellCard.commandPreview}
        </div>
      )}
      {shellCard && !redactedStub && (hasResult || shellCard.body) && (
        <div data-testid="shell-result-card">
          {formatShellMetaLine(shellCard) && (
            <div
              style={{
                marginTop: 4,
                fontSize: 10,
                color: shellFailed ? tokens.danger : tokens.textMuted,
              }}
              data-testid="shell-meta-line"
            >
              {formatShellMetaLine(shellCard)}
            </div>
          )}
          {shellCard.body ? (
            <>
              <pre
                style={{
                  margin: "6px 0 0",
                  padding: "6px 8px",
                  fontSize: 10,
                  lineHeight: 1.4,
                  maxHeight: shellExpanded ? 320 : 140,
                  overflow: "auto",
                  whiteSpace: "pre-wrap",
                  wordBreak: "break-word",
                  background: tokens.shellOutputBg,
                  borderRadius: tokens.radiusSm,
                  color: tokens.text,
                }}
                data-testid="shell-stdout-body"
              >
                {shellExpanded || !shellBodyLong
                  ? shellCard.body
                  : shellCard.body.slice(0, SHELL_BODY_PREVIEW_CHARS) + "\n…"}
              </pre>
              <ShellFailureNavigation text={shellCard.stderr} />
              {(shellBodyLong || hasResult) && (
                <div style={{ display: "flex", gap: 8, marginTop: 4, flexWrap: "wrap" }}>
                  {shellBodyLong && (
                    <button
                      type="button"
                      data-testid="shell-body-expand"
                      onClick={(e) => {
                        e.stopPropagation()
                        setShellExpanded(!shellExpanded)
                      }}
                      style={styles.toolLinkBtn}
                    >
                      {shellExpanded ? "收起输出" : "展开全部输出"}
                    </button>
                  )}
                  {hasResult && (
                    <button
                      type="button"
                      data-testid="shell-raw-json-toggle"
                      onClick={(e) => {
                        e.stopPropagation()
                        setShowRawJson(!showRawJson)
                      }}
                      style={styles.toolLinkBtn}
                    >
                      {showRawJson ? "隐藏 JSON" : "原始 JSON"}
                    </button>
                  )}
                </div>
              )}
            </>
          ) : (
            hasResult && (
              <div style={{ marginTop: 4, fontSize: 10, color: tokens.textMuted }}>
                （无 stdout/stderr）
                <button
                  type="button"
                  onClick={(e) => {
                    e.stopPropagation()
                    setShowRawJson(!showRawJson)
                  }}
                  style={{ ...styles.toolLinkBtn, marginLeft: 6 }}
                >
                  {showRawJson ? "隐藏 JSON" : "原始 JSON"}
                </button>
              </div>
            )
          )}
          {showRawJson && hasResult && (
            <pre
              style={{
                ...styles.toolResult,
                maxHeight: 200,
                marginTop: 6,
              }}
            >
              <code>{resultStr}</code>
            </pre>
          )}
        </div>
      )}
      {showLiveProgress && (progressOut || progressErr) && (
        <pre
          style={{
            margin: "6px 0 0",
            padding: "6px 8px",
            fontSize: 10,
            lineHeight: 1.35,
            maxHeight: 96,
            overflow: "auto",
            whiteSpace: "pre-wrap",
            wordBreak: "break-word",
            background: tokens.toolTailBg,
            borderRadius: tokens.radiusSm,
            color: tokens.textMuted,
          }}
          data-testid="tool-progress-tail"
        >
          {progressErr ? `[stderr]\n${progressErr}\n` : ""}
          {progressOut || ""}
        </pre>
      )}
      {hasVisionDescription && (
        <div style={styles.toolInset}>
          <div
            style={{
              fontSize: 11,
              color: tokens.text,
              lineHeight: 1.35,
              maxHeight: visionExpanded ? "none" : "2.7em",
              overflow: "hidden",
              whiteSpace: "pre-wrap",
            }}
          >
            {visionDescription}
          </div>
          {visionDescription.length > 100 && (
            <button
              type="button"
              onClick={(e) => {
                e.stopPropagation()
                setVisionExpanded(!visionExpanded)
              }}
              style={styles.toolLinkBtn}
            >
              {visionExpanded ? "收起" : "展开全部"}
            </button>
          )}
        </div>
      )}
      {computerCard && !redactedStub && (
        <div
          style={{
            ...styles.toolInset,
            background: computerFailed ? tokens.dangerSoft : tokens.accentSoft,
            borderLeftColor: computerFailed ? tokens.danger : tokens.accent,
            display: "flex",
            alignItems: "center",
            gap: 6,
            flexWrap: "wrap",
          }}
        >
          <span>
            坐标任务：完成 {computerCard.completed ?? "?"}/{computerCard.total ?? "?"} 步
          </span>
          {computerFailed && computerCard.errorCode && (
            <span style={{ color: tokens.danger, fontWeight: 700 }}>{computerCard.errorCode}</span>
          )}
          {computerCard.canOpenEvidence && (
            <button
              type="button"
              title="在桌面端打开该任务的证据目录"
              onClick={(e) => {
                e.stopPropagation()
                chrome.runtime.sendMessage({ type: "computer.evidence.open", task_id: computerCard.taskId })
              }}
              style={{
                ...styles.toolLinkBtn,
                marginLeft: "auto",
                padding: "1px 6px",
                borderRadius: tokens.radiusSm,
                background: tokens.bgElevated,
              }}
            >
              打开证据目录
            </button>
          )}
        </div>
      )}
      {settingsPointer && (
        <NoticeCard
          tone="info"
          testId="settings-pointer-card"
          style={{
            margin: "5px 0 0",
            padding: "5px 8px",
            borderRadius: tokens.radiusSm,
            display: "flex",
            alignItems: "center",
            gap: 6,
            flexWrap: "wrap",
          }}
        >
          <span>{settingsPointerLine(settingsPointer)}</span>
          <button
            type="button"
            data-testid="settings-pointer-open-btn"
            onClick={(e) => {
              e.stopPropagation()
              dispatch({
                type: "OPEN_SETTINGS_SECTION",
                section: settingsPointer.settings_section,
              })
            }}
            style={{
              ...styles.toolLinkBtn,
              marginLeft: "auto",
              padding: "1px 6px",
              borderRadius: tokens.radiusSm,
              background: tokens.bgElevated,
            }}
          >
            {SETTINGS_POINTER_CTA}
          </button>
        </NoticeCard>
      )}
      {userHint && (
        <NoticeCard
          tone="warning"
          testId="tool-user-hint"
          style={{
            margin: "5px 0 0",
            padding: "5px 8px",
            borderRadius: tokens.radiusSm,
          }}
        >
          {userHint}
        </NoticeCard>
      )}
      {/* SEC-C redacted stub: persisted placeholder — show hint, not raw JSON. */}
      {redactedStub && (
        <div
          style={{
            ...styles.toolResult,
            fontFamily: "inherit",
            color: tokens.textMuted,
          }}
          data-testid="redacted-stub-hint"
        >
          {formatRedactedStubHint(redactedStub, stubFailed)}
        </div>
      )}
      {/* #255 三态之截断态：读类工具结果过闸后按 8000 字符截断落盘——明示
          保留比例，不得暗示完整内容均已持久化。 */}
      {truncatedPrefix && (
        <div
          style={{
            ...styles.toolResult,
            fontFamily: "inherit",
            color: tokens.textMuted,
          }}
          data-testid="truncated-prefix-hint"
        >
          {`已保留前 ${truncatedPrefix.kept.toLocaleString()}/共 ${truncatedPrefix.total.toLocaleString()} 字符（安全截断，超出部分未落盘）。`}
        </div>
      )}
      {/* Generic tools keep JSON preview; shell_exec uses plain-text card above. */}
      {["code_review_create", "code_review_read"].includes(tc.tool_name) && <ReviewHandoff tc={tc} />}
      {hasResult && !isShellExec && !redactedStub && (
        <pre
          style={{
            ...styles.toolResult,
            maxHeight: expanded ? 240 : 64,
          }}
        >
          <code>
            {expanded
              ? resultStr
              : resultStr.substring(0, TOOL_RESULT_PREVIEW) + (isLongResult ? " ..." : "")}
          </code>
        </pre>
      )}
    </div>
  )
}

function Cursor() {
  return <span style={{
    display: "inline-block",
    width: 1,
    height: 14,
    background: tokens.text,
    marginLeft: 2,
    animation: "blink 1s infinite",
  }} />
}

/**
 * Throttled markdown rendering for the live streaming bubble.
 *
 * chat.token dispatches the FULL accumulated content on every token (not a
 * delta). Running marked.parse + DOMPurify on every token is wasteful and can
 * jank on long replies, so this snapshots content at most once per
 * STREAMING_RENDER_MS via a leading+trailing throttle. Code formatting / LaTeX
 * still appears incrementally as the reply streams in — just not re-parsed on
 * every single token.
 *
 * The trailing-edge timer always fires with the freshest content, so the view
 * is never stale relative to the message committed on chat.done.
 */
const STREAMING_RENDER_MS = 60

function StreamingMarkdown({ content }: { content: string }) {
  const [rendered, setRendered] = useState(content)
  const latestRef = useRef(content)
  const timerRef = useRef<ReturnType<typeof setTimeout> | null>(null)
  const lastFlushRef = useRef(0)
  // Kick off mermaid prefetch on the first streamed token (decision G3) so it's
  // warm by the time the message commits and MarkdownRenderer's effect runs.
  const prefetchedRef = useRef(false)
  useEffect(() => {
    if (!prefetchedRef.current && content) {
      prefetchedRef.current = true
      prefetchMermaid()
    }
  }, [content])

  useEffect(() => {
    latestRef.current = content
    // A trailing flush is already scheduled — it will pick up this newer value.
    if (timerRef.current != null) return
    const delay = Math.max(0, STREAMING_RENDER_MS - (Date.now() - lastFlushRef.current))
    timerRef.current = setTimeout(() => {
      timerRef.current = null
      lastFlushRef.current = Date.now()
      setRendered(latestRef.current)
    }, delay)
  }, [content])

  // Cancel any pending flush when the bubble unmounts (streamingContent clears
  // on chat.done). The committed message carries the full content, so dropping
  // a pending trailing update here loses nothing.
  useEffect(() => {
    return () => {
      if (timerRef.current != null) {
        clearTimeout(timerRef.current)
        timerRef.current = null
      }
    }
  }, [])

  return <MarkdownRenderer content={rendered} />
}

// Markdown renderer — uses marked + DOMPurify to sanitize LLM output before rendering.
// react-markdown/remark-gfm ecosystem is ESM-only with Node.js deps that crash in Chrome extension context.
// DOMPurify strips dangerous HTML (scripts, event handlers, etc.) to prevent XSS (P0).
//
// useMemo: parse + sanitize only when content actually changes (audit item 11).
// The previous class-based getDerivedStateFromProps ran the full marked.parse +
// DOMPurify.sanitize unconditionally on every render — including when a parent
// re-rendered due to unrelated state (e.g. streaming token arriving) — costing
// O(N messages × tokens/sec) of parse work per token.
function MarkdownRenderer({ content, renderMermaid = false }: { content: string; renderMermaid?: boolean }) {
  const bodyRef = useRef<HTMLDivElement>(null)
  const { html, error } = useMemo(() => {
    if (!content) return { html: "", error: false }
    try {
      const rawHtml = marked.parse(content, { async: false, ...CHAT_MARKED_OPTIONS }) as string
      const sanitized = DOMPurify.sanitize(rawHtml, {
        ALLOWED_TAGS: [
          "p", "br", "strong", "em", "u", "s", "del", "ins",
          "h1", "h2", "h3", "h4", "h5", "h6",
          "ul", "ol", "li", "blockquote", "hr",
          "a", "code", "pre", "table", "thead", "tbody", "tr", "th", "td",
          "span", "div", "sup", "sub",
          // KaTeX (output:"html") emits only <span> + inline <svg>/<path> for
          // stretchy glyphs (√, large delimiters). DOMPurify still strips
          // <script>/event handlers from these, so adding them stays XSS-safe.
          "svg", "path",
        ],
        ALLOWED_ATTR: [
          "href", "title", "class", "style", "target", "rel",
          // KaTeX span/svg attributes. viewBox/preserveAspectRatio are matched
          // case-insensitively; list both parser-lowercased and camelCase forms.
          "aria-hidden", "d", "fill", "xmlns", "height", "width",
          "viewbox", "preserveaspectratio",
          "viewBox", "preserveAspectRatio",
        ],
        ALLOW_DATA_ATTR: false,
      })
      return { html: sanitized, error: false }
    } catch (e: any) {
      console.error("[MarkdownRenderer] marked.parse error:", e)
      return { html: "", error: true }
    }
  }, [content])

  // Render mermaid blocks (committed messages only — plan A). Runs after React
  // injects the sanitized HTML; re-runs whenever content changes. The async
  // work is resilient to React re-injection (stale-node guard inside).
  useEffect(() => {
    if (!renderMermaid || !html || !bodyRef.current) return
    void renderMermaidBlocks(bodyRef.current)
  }, [html, renderMermaid])

  const handleMarkdownClick = useCallback((e: React.MouseEvent<HTMLDivElement>) => {
    const target = e.target as HTMLElement
    const anchor = target.closest("a") as HTMLAnchorElement | null
    if (!anchor || !anchor.href) return
    // Always stop the link from navigating the side panel (audit L3).
    e.preventDefault()
    // Open only external http(s) links in a background tab. Fragment / relative /
    // mailto: links are swallowed — opening them would resolve against the
    // extension origin and open a side-panel copy in a new tab, which is worse.
    if (anchor.protocol === "http:" || anchor.protocol === "https:") {
      chrome.tabs.create({ url: anchor.href, active: false })
    }
  }, [])

  if (error) {
    console.warn("[MarkdownRenderer] falling back to raw text")
    return <div style={{ whiteSpace: "pre-wrap", lineHeight: 1.5 }}>{content}</div>
  }
  if (!html) return null

  return (
    <>
      <style>{markdownCSS}</style>
      <div
        className="markdown-body"
        ref={bodyRef}
        onClick={handleMarkdownClick}
        dangerouslySetInnerHTML={{ __html: html }}
      />
    </>
  )
}

function fillComposer(text: string) {
  window.dispatchEvent(new CustomEvent("cmspark:fill-composer", { detail: { text } }))
}

type SuggestItem =
  | { label: string; fill: string; Icon: (p: IconProps) => JSX.Element }
  | { label: string; action: "compose" | "packs" | "cockpit"; Icon: (p: IconProps) => JSX.Element }

const inviteRowCSS = `
  .invite-row { color: ${tokens.text}; background: ${tokens.bgElevated}; }
  .invite-row:hover, .invite-row:focus-visible { background: ${tokens.accentSoft}; border-color: ${tokens.userBubbleBorder}; }
  .cm-invite-icon { color: ${tokens.accent}; display: inline-flex; }
  [data-coding-entry-hints] summary { list-style: none; padding: 6px; }
  [data-coding-entry-hints] summary::before { content: "›"; display: inline-block; margin-right: 6px; }
  [data-coding-entry-hints][open] summary::before { transform: rotate(90deg); }
  .invite-row:hover,
  .invite-row:focus-visible { color: ${tokens.accentText}; }
  .invite-row:focus-visible {
    outline: none;
    box-shadow: ${tokens.shadowFocus};
    border-radius: ${tokens.radiusSm}px;
  }
`

// #321 PR-6 — quiet message actions. Hidden bars keep layout and stay in the
// tab order (opacity, NOT display:none / visibility:hidden), so :focus-within
// genuinely reveals the bar: Tab into the first action button and the whole
// bar appears. pointer-events:none while hidden prevents ghost clicks on
// invisible buttons. The last message (`.is-last`) is always visible, and
// coarse-pointer rows use the ⋯ fallback instead of this bar entirely.
const quietActionsCSS = `
  .cmspark-msg-actions {
    opacity: 0;
    pointer-events: none;
    transition: opacity 120ms ease;
  }
  .cmspark-msg-row:hover .cmspark-msg-actions,
  .cmspark-msg-actions:focus-within,
  .cmspark-msg-actions.is-last {
    opacity: 1;
    pointer-events: auto;
  }
  @media (prefers-reduced-motion: reduce) {
    .cmspark-msg-actions { transition: none; }
  }
`

function InvitationRows({ items }: { items: SuggestItem[] }) {
  return (
    <div style={styles.inviteCol}>
      <style>{inviteRowCSS}</style>
      {items.map((it) => {
        const Icon = it.Icon
        return (
          <button
            key={it.label}
            type="button"
            className="invite-row"
            style={styles.inviteRow}
            onClick={() => {
              if ("action" in it) {
                if (it.action === "compose") {
                  window.dispatchEvent(new CustomEvent("cmspark:open-compose"))
                  return
                }
                if (it.action === "packs") {
                  window.dispatchEvent(
                    new CustomEvent("cmspark:open-context-panel", { detail: { panel: "packs" } }),
                  )
                  return
                }
                if (it.action === "cockpit") {
                  chrome.runtime.sendMessage({ type: "cockpit.open" }, () => {
                    void chrome.runtime.lastError
                  })
                }
                return
              }
              fillComposer(it.fill)
            }}
          >
            <span className="cm-invite-icon"><Icon size={17} /></span>
            <span style={{ flex: 1 }}>{it.label}</span>
            <IconChevronRight size={15} style={{ color: tokens.textMuted }} />
          </button>
        )
      })}
    </div>
  )
}

function inviteIcon(it: EmptyInvite): (p: IconProps) => JSX.Element {
  if (it.kind === "action" && it.action === "cockpit") return IconMonitor
  if (it.kind === "action") return IconList
  if (it.label.includes("总结")) return IconNotebook
  if (it.label.includes("操作") || it.label.includes("待办")) return IconApps
  return IconChat
}

export function EmptyState({ level, mode = "legacy", includePage = true }: {
  mode?: ChatSurfaceMode
  level: "chat" | "browser" | "computer"
  includePage?: boolean
}) {
  const [pageTitle, setPageTitle] = useState<string | null>(null)
  const [omitPage, setOmitPage] = useState(false)
  const promptForPage = includePage && (mode === "local" || mode === "profile" || mode === "legacy")

  useEffect(() => {
    if (!promptForPage) return
    const refresh = () => {
      chrome.tabs.query({ active: true, lastFocusedWindow: true }, (tabs) => {
        if (chrome.runtime.lastError) {
          setPageTitle(null)
          return
        }
        setPageTitle(tabs[0]?.title ?? null)
      })
    }
    refresh()
    const onActivated = () => refresh()
    const onUpdated = (_tabId: number, changeInfo: chrome.tabs.TabChangeInfo) => {
      if (changeInfo.status === "complete" || changeInfo.title || changeInfo.url) {
        refresh()
      }
    }
    chrome.tabs.onActivated.addListener(onActivated)
    chrome.tabs.onUpdated.addListener(onUpdated)
    return () => {
      chrome.tabs.onActivated.removeListener(onActivated)
      chrome.tabs.onUpdated.removeListener(onUpdated)
    }
  }, [promptForPage])

  const { title, hint, items, pageChip } = emptyStateCopy(level, !promptForPage || omitPage ? null : pageTitle, mode)
  const rows: SuggestItem[] = items.map((it) =>
    it.kind === "fill"
      ? { label: it.label, fill: it.fill, Icon: inviteIcon(it) }
      : { label: it.label, action: it.action, Icon: inviteIcon(it) },
  )
  const testId =
    level === "browser" ? "empty-state-browser" : level === "computer" ? "empty-state-computer" : "empty-state-chat"

  return (
    <div style={styles.empty} data-testid={testId}>
      <Mascot size={62} />
      <h2 style={styles.emptyTitle}>{title}</h2>
      {hint ? <div style={styles.emptyHint}>{hint}</div> : null}
      {pageChip ? (
        <div style={styles.pageChip} data-testid="empty-page-chip">
          <IconGlobe size={14} />
          <span style={styles.pageChipText} title={pageChip}>{pageChip}</span>
          <button type="button" style={styles.pageChipHide} aria-label="隐藏当前页"
            title="隐藏当前页提示" onClick={() => setOmitPage(true)}>×</button>
        </div>
      ) : null}
      {rows.length > 0 ? <InvitationRows items={rows} /> : null}
      {promptForPage && <details style={styles.codingEntryHints} data-coding-entry-hints>
        <summary style={{ cursor: "pointer" }}>编程快捷指令</summary>
        <div>{codingHandoffCopy.emptyCodeHint}</div>
        <div>{codingHandoffCopy.emptyMessageCodeHint}</div>
      </details>}
    </div>
  )
}

const markdownCSS = `
  .markdown-body h1, .markdown-body h2, .markdown-body h3 {
    margin: 10px 0 4px 0;
    font-weight: 600;
    line-height: 1.3;
  }
  .markdown-body { font-size: var(--cm-conversation-font-size, 15px); }
  .markdown-body h1 { font-size: calc(var(--cm-conversation-font-size, 15px) + 1px); border-bottom: 1px solid ${tokens.border}; padding-bottom: 4px; }
  .markdown-body h2 { font-size: var(--cm-conversation-font-size, 15px); }
  .markdown-body h3 { font-size: var(--cm-conversation-font-size, 15px); }
  /* Ignore whitespace between generated HTML blocks while preserving the
     user's spacing inside paragraphs and the renderer's code-block rules. */
  .cmspark-msg-row[data-role="user"] .markdown-body { white-space: normal; }
  .cmspark-msg-row[data-role="user"] .markdown-body :is(p, li) { white-space: pre-wrap; }
  .markdown-body p { margin: 0 0 .65em; line-height: 1.75; }
  .markdown-body > :last-child { margin-bottom: 0; }
  .cmspark-msg-row[data-role="user"] > div { max-width: 86% !important; }
  .markdown-body ul, .markdown-body ol { margin: 4px 0; padding-left: 18px; }
  .markdown-body li { margin: 2px 0; }
  .markdown-body a { color: ${tokens.accent}; text-decoration: none; }
  .markdown-body strong { font-weight: 600; }
  .markdown-body blockquote {
    margin: 6px 0;
    padding: 4px 10px;
    border-left: 3px solid ${tokens.accent};
    background: ${tokens.bgMuted};
    color: ${tokens.textSecondary};
  }
  .markdown-body table {
    border-collapse: collapse;
    width: 100%;
    margin: 6px 0;
    font-size: var(--cm-conversation-font-size, 15px);
  }
  .markdown-body th, .markdown-body td {
    border: 1px solid ${tokens.border};
    padding: 4px 8px;
    text-align: left;
  }
  .markdown-body th { background: ${tokens.bgMuted}; font-weight: 600; }
  .markdown-body hr { border: none; border-top: 1px solid ${tokens.border}; margin: 10px 0; }
  .markdown-body code {
    background: ${tokens.bgMuted};
    padding: 1px 4px;
    border-radius: 3px;
    font-size: var(--cm-conversation-code-font-size, 13px);
    font-family: ${tokens.fontMono};
  }
  .markdown-body pre {
    background: ${tokens.bgMuted};
    padding: 8px 10px;
    border-radius: 6px;
    overflow-x: auto;
    margin: 6px 0;
    font-size: var(--cm-conversation-code-font-size, 13px);
  }
  .markdown-body pre code {
    background: none;
    padding: 0;
    font-size: inherit;
  }
  /* Mermaid diagrams (decisions F3 + default theme).
     - .mermaid-wrap: centers the svg, caps height so tall diagrams scroll
       vertically instead of blowing out the bubble.
     - .mermaid-svg: responsive — scales to bubble width via the svg's viewBox;
       zoom-in cursor signals click-to-expand (opens full-size in a new tab). */
  .markdown-body .mermaid-wrap {
    margin: 6px 0;
    text-align: center;
    max-height: 60vh;
    overflow-y: auto;
  }
  .markdown-body .mermaid-svg {
    max-width: 100%;
    height: auto;
    cursor: zoom-in;
  }
  .markdown-body .mermaid-error {
    color: ${tokens.danger};
    font-size: 11px;
    margin-bottom: 4px;
  }
`


const styles: Record<string, React.CSSProperties> = {
  shell: {
    position: "relative",
    flex: 1,
    minHeight: 0,
    display: "flex",
    flexDirection: "column",
    overflow: "hidden",
    background: "transparent",
  },
  container: {
    flex: 1,
    overflowY: "auto",
    padding: "14px 14px 16px",
    background: "transparent",
    display: "flex",
    flexDirection: "column",
    // Collapsed RunProgress header ~44–52px; keep anchors out from under the card.
    scrollPaddingTop: 52,
    // Disable scroll-anchoring so late inserts (tools/markdown) cannot yank
    // long threads toward the top; stick-to-bottom is handled in JS.
    overflowAnchor: "none" as any,
  },
  contentInner: {
    minHeight: "100%",
    flex: 1,
    display: "flex",
    flexDirection: "column",
  },
  empty: {
    width: "100%", maxWidth: 376, marginInline: "auto", boxSizing: "border-box",
    flex: 1, display: "flex", flexDirection: "column", alignItems: "center",
    justifyContent: "safe center", textAlign: "center", color: tokens.text,
    padding: "16px 8px", fontFamily: tokens.font,
  },
  emptyTitle: {
    fontSize: "clamp(20px, 4vw, 26px)", fontWeight: 600, color: tokens.text,
    margin: "10px 0 6px", letterSpacing: "-0.025em", lineHeight: 1.4,
  },
  emptyHint: {
    fontSize: 13, color: tokens.textSecondary, lineHeight: 1.5, maxWidth: 260, margin: "0 0 16px",
  },
  codingEntryHints: {
    fontSize: 12, color: tokens.textMuted, lineHeight: 1.6, maxWidth: 300, marginTop: 10,
  },
  pageChip: {
    display: "flex", alignItems: "center", gap: 6, maxWidth: "100%", color: tokens.textMuted, fontSize: 12,
  },
  pageChipText: {
    overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "nowrap", minWidth: 0,
  },
  pageChipHide: {
    flexShrink: 0, border: "none", background: "transparent", cursor: "pointer",
    color: tokens.textMuted, fontSize: 15, width: 24, height: 24, padding: 0,
  },
  inviteCol: {
    display: "grid", gap: 8, width: "100%", maxWidth: 320, marginTop: 22,
  },
  inviteRow: {
    display: "flex", alignItems: "center", gap: 12, width: "100%", padding: "13px 15px",
    border: `1px solid ${tokens.border}`, fontSize: 14, fontWeight: 500, borderRadius: 12,
    lineHeight: 1.4, cursor: "pointer", fontFamily: tokens.font, textAlign: "left",
  },
  userMsg: {
    display: "flex",
    justifyContent: "flex-end",
    marginBottom: 22,
  },
  agentMsg: {
    display: "flex",
    justifyContent: "flex-start",
    marginBottom: 24,
  },
  messageCol: {
    display: "flex",
    flexDirection: "column",
    minWidth: 0,
    maxWidth: "100%",
    width: "fit-content" as const,
  },
  thumbRow: {
    display: "flex",
    flexWrap: "wrap" as const,
    gap: 6,
    marginTop: 6,
    alignSelf: "flex-end" as const,
    maxWidth: "100%",
  },
  thumbImg: {
    width: 48,
    height: 48,
    objectFit: "cover" as const,
    borderRadius: tokens.radiusSm,
    border: `1px solid ${tokens.border}`,
    background: tokens.bgMuted,
    display: "block",
  },
  thumbEmpty: {
    width: 48,
    height: 48,
    borderRadius: tokens.radiusSm,
    border: `1px solid ${tokens.border}`,
    background: tokens.bgMuted,
    color: tokens.textMuted,
    fontSize: 11,
    lineHeight: 1.2,
    display: "flex",
    alignItems: "center",
    justifyContent: "center",
    textAlign: "center" as const,
    padding: 3,
    boxSizing: "border-box" as const,
    overflow: "hidden",
    wordBreak: "break-all" as const,
  },
  attachMeta: {
    alignSelf: "flex-end" as const,
    marginTop: 4,
    fontSize: 11,
    color: tokens.textSecondary,
    maxWidth: "100%",
    overflow: "hidden",
    textOverflow: "ellipsis",
    whiteSpace: "nowrap" as const,
  },
  userBubble: {
    background: tokens.userBubbleBg,
    color: tokens.userBubbleInk,
    border: `1px solid ${tokens.userBubbleBorder}`,
    borderRadius: `${tokens.radiusBubble}px ${tokens.radiusBubble}px 4px ${tokens.radiusBubble}px`,
    padding: "9px 14px",
    fontSize: "var(--cm-conversation-font-size, 15px)",
    lineHeight: 1.5,
    wordBreak: "break-word" as const,
    whiteSpace: "pre-wrap",
    boxShadow: "none",
  },
  agentBubble: {
    background: tokens.assistantBubbleBg,
    color: tokens.assistantBubbleText,
    borderRadius: `${tokens.radiusBubble}px ${tokens.radiusBubble}px ${tokens.radiusBubble}px 4px`,
    padding: "2px 0",
    fontSize: "var(--cm-conversation-font-size, 15px)",
    lineHeight: 1.75,
    wordBreak: "break-word" as const,
    border: "none",
    boxShadow: "none",
  },
  truncChip: {
    marginTop: 6,
    alignSelf: "flex-start" as const,
    fontSize: 11,
    lineHeight: 1.4,
    color: tokens.warning,
    background: tokens.warningSoft,
    border: `1px solid ${tokens.border}`,
    borderRadius: 10,
    padding: "2px 8px",
  },
  // #502 A: per-turn audit chip — neutral by default, warning tone is applied
  // inline when the turn has failures (fold must never hide a failure).
  toolHistoryChip: {
    display: "inline-flex" as const,
    alignItems: "center" as const,
    gap: 4,
    marginTop: 4,
    alignSelf: "flex-start" as const,
    fontSize: 11,
    lineHeight: 1.4,
    color: tokens.textSecondary,
    background: tokens.bgElevated,
    border: `1px solid ${tokens.border}`,
    borderRadius: 10,
    padding: "2px 8px",
    cursor: "pointer",
  },
  /** #514: round pager buttons beside the done chip (‹ › between rounds). */
  toolHistoryPagerBtn: {
    border: `1px solid ${tokens.border}`,
    background: tokens.bgElevated,
    color: tokens.textSecondary,
    borderRadius: 8,
    fontSize: 12,
    lineHeight: 1,
    padding: "2px 8px",
    cursor: "pointer",
  },
  /** #514: edge-of-list pager state — visibly inert, not a fake affordance. */
  toolHistoryPagerBtnDisabled: {
    opacity: 0.45,
    cursor: "default",
  },
  statusBubble: {
    background: tokens.accentSoft,
    borderRadius: `${tokens.radiusBubble}px ${tokens.radiusBubble}px ${tokens.radiusBubble}px 4px`,
    padding: "8px 12px",
    maxWidth: "88%",
    fontSize: 12,
    color: tokens.accentText,
    fontStyle: "italic" as const,
    display: "flex",
    alignItems: "center",
    gap: 4,
    border: `1px solid ${tokens.accentBorderSoft}`,
  },
  reasoningWrap: {
    marginBottom: 6,
    maxWidth: "100%",
    borderRadius: tokens.radiusBubble,
    border: `1px solid ${tokens.border}`,
    background: tokens.bgSubtle,
    overflow: "hidden" as const,
  },
  reasoningToggle: {
    display: "flex",
    alignItems: "center",
    justifyContent: "space-between",
    width: "100%",
    gap: 8,
    padding: "6px 10px",
    border: "none",
    background: "transparent",
    cursor: "pointer",
    fontFamily: tokens.font,
    color: tokens.textSecondary,
    fontSize: 11,
    fontWeight: 600,
  },
  reasoningLabel: {
    display: "inline-flex",
    alignItems: "center",
    gap: 2,
  },
  reasoningChevron: {
    color: tokens.textMuted,
    fontSize: 11,
  },
  reasoningMeta: {
    fontWeight: 500,
    color: tokens.textMuted,
  },
  reasoningBody: {
    padding: "0 10px 8px",
    maxHeight: 220,
    overflowY: "auto" as const,
  },
  reasoningPre: {
    margin: 0,
    whiteSpace: "pre-wrap" as const,
    wordBreak: "break-word" as const,
    fontSize: "var(--cm-conversation-code-font-size, 13px)",
    lineHeight: 1.45,
    color: tokens.textSecondary,
    fontFamily: tokens.fontMono,
  },
  fakeEnd: {
    display: "block",
    width: "100%",
    textAlign: "left",
    border: `1px solid ${tokens.warningBorder}`,
    background: tokens.warningSoft,
    color: tokens.warningText,
    borderRadius: 8,
    padding: "8px 10px",
    fontSize: 12,
    cursor: "pointer",
    fontFamily: "inherit",
  },
  statusDots: {
    display: "inline-block",
    width: 20,
    overflow: "hidden",
    animation: "cmspark-dots 1.5s steps(4, end) infinite",
  },
  actionBar: {
    display: "flex",
    gap: 2,
    marginTop: 3,
    padding: "2px 4px",
    background: tokens.bgMuted,
    borderRadius: tokens.radiusSm,
  },
  editWrap: {
    display: "flex",
    flexDirection: "column" as const,
    gap: 8,
    width: "100%",
  },
  editTextarea: {
    width: "100%",
    border: `1px solid ${tokens.accent}`,
    borderRadius: tokens.radiusLg,
    padding: "8px 12px",
    fontSize: "var(--cm-conversation-font-size, 15px)",
    fontFamily: "inherit",
    resize: "none" as const,
    outline: "none",
    minHeight: 60,
    boxSizing: "border-box" as const,
  },
  editActions: {
    display: "flex",
    justifyContent: "flex-end",
    gap: 8,
  },
  editBtn: {
    padding: "6px 12px",
    borderRadius: tokens.radiusSm,
    fontSize: 12,
    cursor: "pointer",
  },
  actionBtn: {
    background: "none",
    border: "none",
    fontSize: 12,
    color: tokens.textSecondary,
    cursor: "pointer",
    padding: "3px 5px",
    borderRadius: tokens.radiusSm,
    lineHeight: 1,
    display: "inline-flex",
    alignItems: "center",
    justifyContent: "center",
    transition: `background ${tokens.transitionFast} ease, color ${tokens.transitionFast} ease`,
  },
  expandBtn: {
    background: "none",
    border: "none",
    color: tokens.accent,
    cursor: "pointer",
    fontSize: 12,
    padding: "4px 0",
    marginTop: 4,
    fontWeight: 500,
  },
  // G3: elevated card + 2px left accent hairline (status overrides color)
  toolCard: {
    marginTop: 8,
    border: `1px solid ${tokens.border}`,
    borderLeft: `2px solid ${tokens.accent}`,
    borderRadius: tokens.radiusMd,
    padding: "8px 10px",
    background: tokens.bgElevated,
    fontSize: 12,
    boxShadow: "none",
  },
  toolHeader: {
    display: "flex",
    alignItems: "center",
    gap: 5,
    marginBottom: 0,
    minHeight: 28,
  },
  toolStatusGlyph: {
    fontSize: 10,
    fontWeight: 700,
    width: 12,
    textAlign: "center" as const,
    flexShrink: 0,
  },
  toolName: {
    fontWeight: 600,
    fontFamily: tokens.fontMono,
    fontSize: 11,
    color: tokens.text,
  },
  toolMeta: {
    fontSize: 10,
    color: tokens.accent,
    marginLeft: 4,
  },
  toolExpandHint: {
    marginLeft: "auto",
    fontSize: 10,
    color: tokens.textMuted,
    flexShrink: 0,
  },
  toolInset: {
    marginTop: 5,
    padding: "5px 8px",
    background: tokens.accentSoft,
    borderRadius: tokens.radiusSm,
    borderLeft: `2px solid ${tokens.accent}`,
    fontSize: 11,
    color: tokens.text,
  },
  toolLinkBtn: {
    fontSize: 10,
    color: tokens.accent,
    background: "none",
    border: "none",
    cursor: "pointer",
    padding: "2px 0",
    marginTop: 1,
    fontFamily: tokens.font,
  },
  toolResult: {
    margin: "5px 0 0",
    fontSize: 10,
    lineHeight: 1.35,
    overflowY: "auto",
    background: tokens.bgMuted,
    padding: "5px 8px",
    borderRadius: tokens.radiusSm,
    fontFamily: tokens.fontMono,
  },
}
