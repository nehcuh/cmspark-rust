import { takeCodingOperationReply, clearCodingOperationFeedback } from "../utils/coding-operation-send"
import { shouldApplyStreamEvent, type ThreadStreamEvent } from "../store/conversation-stream"
export { shouldApplyStreamEvent, shouldApplyStreamEvent as shouldUpdateInspectBuffer, inspectTailSlice, shouldApplyStreamEvent as fileUploadedApplyToPanel } from "../store/conversation-stream"
import { WorkspaceHints } from "../coding-handoff/workspace-hints"
import { isBoardHintReply } from "../utils/board-hint-request"
import { codingManualEntryAction } from "../utils/coding-manual-entry-message"
// WebSocket hook for Side Panel — communicates with background service worker

import { isSecondaryChatError } from "../utils/draft-provenance"
import { useEffect, useRef } from "react"
import { normalizeChatDictationLanguage } from "../voice/detect"
import { isDesktopBroadcast } from "../../shared/desktop-broadcast"
import { observeCockpit } from "../../cockpit/hydration"
import { readNativeCruise, refreshCruise } from "../utils/native-cruise"
import { readNativeChat, isNativeChatTestId } from "../utils/native-chat"
import {
  boundedVoiceLabel,
  parseMetalCandidate,
  parseVoiceBinaryBackend,
  parseVoiceBinaryProgress,
  parseWhisperAcceleration,
  parseWhisperExecution,
} from "../voice/whisper-acceleration-state"
import { confirmationPreviewFromMessage } from "../utils/confirmation-preview"
import { overlayStandbyFromError, useAgentStore, type AgentAction } from "../store/agentStore"
import { fleetSelectionRevision } from "../utils/fleet-progress"
import { normalizeDocumentWarning, parseDocumentNotices } from "../utils/document-warning"
import { codingControlAction } from "../utils/coding-control-message"
import { creatingCodingThread } from "../utils/project-request"
import type { ComputerTaskEventView, LLMConfig, Message, MessageAttachment, VoiceExternalState } from "../types"
import { downloadMarkdown } from "../utils/obsidian-export"
import { appEntriesForPanel, isAppsErrorMessage } from "../utils/apps-utils"
import { isComputerModelErrorMessage } from "../components/model-switch-logic"
import { deliverHistoryExport, deliverHistoryRangeExport } from "../components/history-export-channel"
import { readStateFromMessage } from "../components/history-panel-model"
import { isBrowserTool } from "../mode/mode-controller"
import { isUserEnvErrorMessage, mapUserEnvError, normalizeUserEnvPublic } from "../utils/user-env-utils"
import { rememberNativeVisionProbe } from "../components/vision-reuse-logic"
import { normalizeInboundLogEvent } from "../log-event-normalize"
import { gateErrorChatMessage } from "../utils/shell-enable-navigation"
import { newTempUserMessageId } from "../../utils/temp-message-id"
import { isManagedThreadMutationReply } from "../utils/thread-mutations"
import { knowledgePreviewErrorText, sanitizeKnowledgeSuggestion } from "../utils/knowledge-preview"
import {
  KNOWLEDGE_DUPLICATE_CONFIRM_PREFIX,
  KNOWLEDGE_DUPLICATE_CONFIRM_SUFFIX,
  KNOWLEDGE_IMPORT_REJECTED_TAIL,
} from "../utils/knowledge-distribution"

import { normalizeConfig } from "../utils/normalize-config"
import { conversationFontSizeFromConfig, projectSummonerConversationSettings } from "../../shared/conversation-font"
import {
  isOutcomeUnknownNotice,
  parseGenerationLimit,
  sanitizeInterruptionError,
  sanitizeOutcomeUnknownNavigationKey,
  sanitizeOutcomeUnknownUrl,
} from "../chat-shell-copy"
import { isSettingsSaveError } from "../utils/settings-draft"
import { historySelectThreadId, threadHistoryFailure, threadHistoryRequestId } from "../../utils/thread-history"
export { normalizeConfig }

/** Session feedback must carry its stored owner; missing owner never means the active thread. */
export function codingMessageTargetsThread(msg: { thread_id?: unknown }, threadId: string | null): boolean {
  return !!threadId && typeof msg.thread_id === "string" && msg.thread_id === threadId
}

/** A reply for an older selected offer cannot retarget current-operation feedback. */
export function codingMessageTargetsSelection(msg: { thread_id?: unknown; session_id?: unknown }, threadId: string | null, selection: Record<string, string>): boolean {
  return codingMessageTargetsThread(msg, threadId) && (msg.session_id === undefined ||
    typeof msg.session_id === "string" && !!threadId && selection[threadId] === msg.session_id)
}

export function requestInitialSidePanelData(
  sendMessage: (message: object) => void,
  initializedRef: { current: boolean },
): boolean {
  if (initializedRef.current) return false
  initializedRef.current = true
  sendMessage({ type: "thread.list" })
  sendMessage({ type: "skill.list" })
  sendMessage({ type: "knowledge.list" })
  sendMessage({ type: "config.get" })
  sendMessage({ type: "mcp.list" })
  // ADR-019: redacted secrets snapshot (auth required; no plaintext).
  sendMessage({ type: "user_env.list" })
  // ADR-021: hydrate unattended grant for StatusRail chip
  sendMessage({ type: "security.unattended.status" })
  return true
}

/** Module-level timer so multiple status messages replace (not stack) TTL clears. */
let unattendedExpireTimer: ReturnType<typeof setTimeout> | null = null

/**
 * Schedule local UI clear when process grant hard TTL elapses (Correctness F7).
 * Companion is still SoT — we re-fetch status at expiry; do not invent armed:true.
 */
export function scheduleUnattendedExpireClear(
  expiresAt: number | null | undefined,
  armed: boolean,
  dispatch: (action: { type: "SET_UNATTENDED_STATUS"; unattended: {
    armed: boolean
    armedAt: number | null
    expiresAt: number | null
    includeProtocol: boolean
  } }) => void,
  sendMessage: (message: object) => void,
  now: number = Date.now(),
): void {
  if (unattendedExpireTimer != null) {
    clearTimeout(unattendedExpireTimer)
    unattendedExpireTimer = null
  }
  if (!armed || expiresAt == null || !(expiresAt > now)) {
    if (armed && expiresAt != null && expiresAt <= now) {
      dispatch({
        type: "SET_UNATTENDED_STATUS",
        unattended: { armed: false, armedAt: null, expiresAt: null, includeProtocol: false },
      })
      sendMessage({ type: "security.unattended.status" })
    }
    return
  }
  const delay = Math.min(expiresAt - now, 2_147_000_000) // clamp setTimeout 32-bit
  unattendedExpireTimer = setTimeout(() => {
    unattendedExpireTimer = null
    dispatch({
      type: "SET_UNATTENDED_STATUS",
      unattended: { armed: false, armedAt: null, expiresAt: null, includeProtocol: false },
    })
    sendMessage({ type: "security.unattended.status" })
  }, delay)
}

/**
 * #295: mid-turn assistant rows committed from live frames must carry the
 * tool_calls the companion already persisted (function-shaped, same as the
 * hydrated row — Message.tool_calls tolerates both shapes at runtime), so
 * truncationHonestyChip can tell a normal thinking-then-tool round from a
 * true empty reply. Pass the wire array through only when non-empty.
 * Pure helper for unit tests (chat-assistant-tool-calls).
 */
export function midTurnToolCalls(raw: unknown): Message["tool_calls"] | undefined {
  return Array.isArray(raw) && raw.length > 0 ? (raw as Message["tool_calls"]) : undefined
}

/**
 * #291: chat.aborted copy must reflect the companion's honest ACK.
 *  - stopped === false → no controller matched (wrong/idle thread): say so,
 *    never claim a stop that did not happen.
 *  - cancelled > 0 → the stop also cleared queued nextRun messages; disclose N.
 *  - Field-less pushes (run-driven abort echoes) keep the legacy copy.
 * Pure helper for unit tests (chat-abort-ack).
 */
export function chatAbortedAckText(msg: { stopped?: unknown; cancelled?: unknown }): string {
  if (msg.stopped === false) {
    // Rust host returns `{ stopped: false, cancelled: true }` when aborting pending
    // upload parsing, staging, queued messages, or sub-workers (`R34-P2-03`).
    if (msg.cancelled === true) return "⏹ 已取消等待中的任务"
    if (typeof msg.cancelled === "number" && msg.cancelled > 0) {
      return `⏹ 已取消 ${msg.cancelled} 条排队消息`
    }
    return "⚠️ 未找到运行中的任务（可能已停止或线程不匹配）"
  }
  const cancelled = typeof msg.cancelled === "number" && msg.cancelled > 0 ? msg.cancelled : 0
  return cancelled > 0 ? `⏹ 已停止生成，已取消 ${cancelled} 条排队消息` : "⏹ 已停止生成"
}

/**
 * Build the assistant transcript row for live `chat.aborted` events, preserving
 * structured `outcome_unknown` / `interrupted` / `warning` semantics (`R17-P2-02`).
 */
function positiveOutcomeTabId(raw: unknown): number | undefined {
  return typeof raw === "number" && Number.isSafeInteger(raw) && raw > 0 ? raw : undefined
}

export function buildChatAbortedMessage(
  msg: {
    message_id?: unknown
    stopped?: unknown
    cancelled?: unknown
    outcome_unknown?: unknown
    outcome_unknown_tab_id?: unknown
    outcome_unknown_url?: unknown
    outcome_unknown_navigation_key?: unknown
    interrupted?: unknown
    warning?: unknown
    error?: unknown
  },
  threadId: string,
  id: string = `${threadId}_abort_${Date.now()}`,
): Message {
  const hasDurableId = typeof msg.message_id === "string" && msg.message_id.trim().length > 0
  const resolvedId = hasDurableId ? (msg.message_id as string).trim() : id
  const safeDetail = sanitizeInterruptionError(msg.warning ?? msg.error)
  const outcomeUnknown = msg.outcome_unknown === true || isOutcomeUnknownNotice(safeDetail)
  const interrupted = msg.interrupted === true || outcomeUnknown || !!safeDetail
  const outcomeTabId = positiveOutcomeTabId(msg.outcome_unknown_tab_id)
  const outcomeUrl = sanitizeOutcomeUnknownUrl(msg.outcome_unknown_url)
  const outcomeNavKey = sanitizeOutcomeUnknownNavigationKey(msg.outcome_unknown_navigation_key)
  return {
    id: resolvedId,
    thread_id: threadId,
    role: "assistant",
    content: chatAbortedAckText(msg),
    created_at: new Date().toISOString(),
    // Message-ID-less cancellation acknowledgements (e.g. aborting upload parsing)
    // have no durable backend transcript row and MUST be marked `local_only: true`
    // so history hydration preserves valid tool rows and subsequent notices (`R33-P2-04`).
    ...(!hasDurableId ? { local_only: true } : {}),
    ...(interrupted ? { interrupted: true } : {}),
    ...(outcomeUnknown ? { outcome_unknown: true } : {}),
    ...(outcomeTabId !== undefined ? { outcome_unknown_tab_id: outcomeTabId } : {}),
    ...(outcomeUrl ? { outcome_unknown_url: outcomeUrl } : {}),
    ...(outcomeNavKey ? { outcome_unknown_navigation_key: outcomeNavKey } : {}),
    ...(safeDetail ? { error: safeDetail } : {}),
  }
}

/**
 * Build the assistant transcript row for live `chat.error` events, preserving
 * durable host `message_id` (so immediate Regenerate works before history reload, `R19-P1-08`)
 * and structured `outcome_unknown` / `interrupted` semantics (`R17-P2-02`).
 */
/**
 * Returns true when an `error` frame's `request_type` identifies a non-conversation
 * management / sidebar / resource verb whose failure must NEVER terminate active
 * conversation or upload busy state (`R35-P1-05`, `R36-P1-07`, `R37-P1-05`).
 *
 * Defaults to routing identifiable non-chat verbs away from conversation termination
 * after specialized panel handlers have had first chance to consume them.
 */
export function isNonChatManagementErrorVerb(requestType: unknown): boolean {
  if (typeof requestType !== "string") return false
  const req = requestType.trim()
  if (!req) return false
  if (
    req.startsWith("chat.") ||
    req === "file.upload" ||
    req === "file.upload.part" ||
    req === "thread.select" ||
    req === "thread.fork"
  ) {
    return false
  }
  return true
}

export function buildChatErrorMessage(
  msg: {
    message_id?: unknown
    request_type?: unknown
    error?: unknown
    warning?: unknown
    outcome_unknown?: unknown
    outcome_unknown_tab_id?: unknown
    outcome_unknown_url?: unknown
    outcome_unknown_navigation_key?: unknown
    interrupted?: unknown
  },
  threadId: string,
  id: string = `${threadId}_error_${Date.now()}`,
  localOnly = false,
): Message {
  const hasDurableId = typeof msg.message_id === "string" && msg.message_id.trim().length > 0
  const resolvedId = hasDurableId ? (msg.message_id as string).trim() : id
  const raw = typeof msg.error === "string" ? msg.error : "出错了"
  const base = gateErrorChatMessage(raw, threadId, resolvedId)
  const safeDetail = sanitizeInterruptionError(msg.warning ?? msg.error)
  const outcomeUnknown = msg.outcome_unknown === true || isOutcomeUnknownNotice(safeDetail)
  const interrupted = msg.interrupted === true || outcomeUnknown
  const outcomeTabId = positiveOutcomeTabId(msg.outcome_unknown_tab_id)
  const outcomeUrl = sanitizeOutcomeUnknownUrl(msg.outcome_unknown_url)
  const outcomeNavKey = sanitizeOutcomeUnknownNavigationKey(msg.outcome_unknown_navigation_key)
  // Any `message_id`-less synthetic notice (rejected secondary request, rejected
  // `chat.regenerate`, or any non-interrupted pre-execution rejection) has no durable
  // backend transcript row and MUST be marked `local_only` so history reload preserves
  // valid primary tool rows (`R29-P2-03`, `R30-P2-03`).
  const syntheticLocalOnly =
    !hasDurableId &&
    (localOnly || msg.request_type === "chat.regenerate" || (!interrupted && !outcomeUnknown))
  if (
    !interrupted &&
    !outcomeUnknown &&
    !syntheticLocalOnly &&
    outcomeTabId === undefined &&
    !outcomeUrl &&
    !outcomeNavKey
  ) {
    return base
  }
  return {
    ...base,
    ...(syntheticLocalOnly ? { local_only: true } : {}),
    ...(interrupted ? { interrupted: true } : {}),
    ...(outcomeUnknown ? { outcome_unknown: true } : {}),
    ...(outcomeTabId !== undefined ? { outcome_unknown_tab_id: outcomeTabId } : {}),
    ...(outcomeUrl ? { outcome_unknown_url: outcomeUrl } : {}),
    ...(outcomeNavKey ? { outcome_unknown_navigation_key: outcomeNavKey } : {}),
    ...(safeDetail ? { error: safeDetail } : {}),
  }
}

/**
 * #308: whether `chat.aborted` should clear threadBusy (and thus hide Stop).
 *  - ACK `stopped === false` → no controller matched; keep busy so the user
 *    can press Stop again if the run is still going (wrong/idle threadId).
 *  - ACK `stopped === true` or a field-less run-driven push → real stop echo;
 *    clear busy. Distinguishes user-click ACK from companion's stop echo.
 * Pure helper for unit tests (chat-abort-ack).
 */
export function shouldClearBusyOnChatAborted(msg: { stopped?: unknown; cancelled?: unknown }): boolean {
  return (
    msg.stopped !== false ||
    msg.cancelled === true ||
    (typeof msg.cancelled === "number" && msg.cancelled > 0)
  )
}

/** Cap on preview thumbnail base64 (≈300KB binary); same value as companion. */
const MAX_PREVIEW_B64_CHARS = 400_000

/** Sanitize chat.user / history attachment metadata (image thumbs only). */
export function parseChatUserAttachments(raw: unknown): MessageAttachment[] | undefined {
  if (!Array.isArray(raw) || raw.length === 0) return undefined
  const out: MessageAttachment[] = []
  for (const a of raw) {
    if (!a || typeof a !== "object") continue
    const rec = a as Record<string, unknown>
    if (rec.kind !== "image") continue
    if (typeof rec.name !== "string" || typeof rec.mime !== "string") continue
    const name = rec.name.trim().slice(0, 200)
    const mime = rec.mime.trim().slice(0, 64)
    if (!name || !mime) continue
    const att: MessageAttachment = { kind: "image", name, mime }
    if (typeof rec.sha256 === "string" && rec.sha256) att.sha256 = rec.sha256.slice(0, 128)
    if (typeof rec.bytes === "number" && Number.isFinite(rec.bytes) && rec.bytes >= 0) {
      att.bytes = rec.bytes
    }
    if (typeof rec.preview_jpeg_b64 === "string" && rec.preview_jpeg_b64) {
      att.preview_jpeg_b64 = rec.preview_jpeg_b64.slice(0, MAX_PREVIEW_B64_CHARS)
    }
    if (typeof rec.dest_host === "string" && rec.dest_host.trim()) {
      att.dest_host = rec.dest_host.replace(/[\n\r]/g, "").trim().slice(0, 200)
    }
    out.push(att)
  }
  return out.length ? out : undefined
}

/**
 * Hydrate path (thread.messages / thread.forked): history arrives wholesale from
 * companion, so run each message's attachments through the same sanitizer as the
 * live chat.user echo (F4). Messages without attachments pass through untouched.
 */
export function sanitizeHydratedMessages(raw: unknown): Message[] {
  if (!Array.isArray(raw)) return []
  return raw.map((m) => {
    if (!m || typeof m !== "object") return m as Message
    let msg = m as Message
    const generationLimit = parseGenerationLimit(msg.generation_limit)
    if ("generation_limit" in msg && !generationLimit) {
      const { generation_limit: _invalid, ...safe } = msg
      msg = safe
    }
    const truncated = (m as { truncated?: unknown }).truncated === true
    const incompleteTools = (m as { incomplete_tools?: unknown }).incomplete_tools === true
    const rawFinish = (m as { finish_reason?: unknown }).finish_reason
    const finishReason: string | null | undefined =
      typeof rawFinish === "string" ? rawFinish : rawFinish === null ? null : undefined
    const interrupted = (m as { interrupted?: unknown }).interrupted === true
    const safeError = sanitizeInterruptionError((m as { error?: unknown }).error)
    const outcomeUnknown =
      (m as { outcome_unknown?: unknown }).outcome_unknown === true ||
      isOutcomeUnknownNotice(safeError)
    const outcomeTabId = positiveOutcomeTabId(
      (m as { outcome_unknown_tab_id?: unknown }).outcome_unknown_tab_id,
    )
    const outcomeUrl = sanitizeOutcomeUnknownUrl(
      (m as { outcome_unknown_url?: unknown }).outcome_unknown_url,
    )
    const outcomeNavKey = sanitizeOutcomeUnknownNavigationKey(
      (m as { outcome_unknown_navigation_key?: unknown }).outcome_unknown_navigation_key,
    )
    const rawPrivateMaterial = (m as { private_material?: unknown }).private_material
    const privateMaterial: boolean | undefined =
      typeof rawPrivateMaterial === "boolean" ? rawPrivateMaterial : undefined
    const rawSourceTaints = (m as { source_taints?: unknown }).source_taints
    const sourceTaints: number | undefined =
      typeof rawSourceTaints === "number" &&
      Number.isSafeInteger(rawSourceTaints) &&
      rawSourceTaints >= 0
        ? rawSourceTaints
        : undefined
    if (
      "interrupted" in msg ||
      "error" in msg ||
      "outcome_unknown" in msg ||
      "outcome_unknown_tab_id" in msg ||
      "outcome_unknown_url" in msg ||
      "outcome_unknown_navigation_key" in msg ||
      "private_material" in msg ||
      "source_taints" in msg
    ) {
      const {
        interrupted: _dropInt,
        error: _dropErr,
        outcome_unknown: _dropUnk,
        outcome_unknown_tab_id: _dropTab,
        outcome_unknown_url: _dropUrl,
        outcome_unknown_navigation_key: _dropNavKey,
        private_material: _dropPriv,
        source_taints: _dropTaints,
        ...rest
      } = msg
      msg = rest
    }
    const honesty: Partial<
      Pick<
        Message,
        | "truncated"
        | "incomplete_tools"
        | "finish_reason"
        | "generation_limit"
        | "interrupted"
        | "error"
        | "outcome_unknown"
        | "outcome_unknown_tab_id"
        | "outcome_unknown_url"
        | "outcome_unknown_navigation_key"
        | "private_material"
        | "source_taints"
      >
    > = {
      ...(generationLimit ? { generation_limit: generationLimit } : {}),
      ...(truncated ? { truncated: true } : {}),
      ...(incompleteTools ? { incomplete_tools: true } : {}),
      ...(finishReason !== undefined ? { finish_reason: finishReason } : {}),
      ...(interrupted || outcomeUnknown ? { interrupted: true } : {}),
      ...(safeError ? { error: safeError } : {}),
      ...(outcomeUnknown ? { outcome_unknown: true } : {}),
      ...(outcomeTabId !== undefined ? { outcome_unknown_tab_id: outcomeTabId } : {}),
      ...(outcomeUrl ? { outcome_unknown_url: outcomeUrl } : {}),
      ...(outcomeNavKey ? { outcome_unknown_navigation_key: outcomeNavKey } : {}),
      ...(privateMaterial !== undefined ? { private_material: privateMaterial } : {}),
      ...(sourceTaints !== undefined ? { source_taints: sourceTaints } : {}),
    }
    if (msg.attachments == null && msg.files == null) {
      return Object.keys(honesty).length ? { ...msg, ...honesty } : msg
    }
    return {
      ...msg,
      attachments: parseChatUserAttachments(msg.attachments),
      files: parseDocumentNotices(msg.files),
      ...honesty,
    }
  })
}

/** Same whitelist for live preview responses and recorded producer contracts. */
export function knowledgePreviewFromMessage(msg: any): Extract<AgentAction, { type: "SET_KNOWLEDGE_PREVIEW" }>["preview"] {
  return {
    title: String(msg.title || ""),
    description: String(msg.description || ""),
    preview: String(msg.preview || ""),
    char_count: typeof msg.char_count === "number" ? msg.char_count : 0,
    warning: normalizeDocumentWarning(msg.warning),
    tags: Array.isArray(msg.tags) ? msg.tags.filter((t: unknown): t is string => typeof t === "string" && !!t.trim()) : undefined,
    extract_pending: msg.extract_pending === true,
    duplicate_of: msg.duplicate_of && typeof msg.duplicate_of === "object" && typeof msg.duplicate_of.id === "string" && typeof msg.duplicate_of.title === "string"
      ? { id: msg.duplicate_of.id, title: msg.duplicate_of.title } : undefined,
    ...(typeof msg.import_content === "string" ? { payload: { content: msg.import_content } } : {}),
  }
}

export function useWebSocket() {
  const { state, dispatch } = useAgentStore()
  const initializedRef = useRef(false)
  const activeThreadRef = useRef<string | null>(null)
  const workspaceHintsRef = useRef(new WorkspaceHints())
  const workspaceHintSelectionRef = useRef(state.activeThreadSelectionRevision)
  const fleetRevisionRef = useRef(0)
  fleetRevisionRef.current = fleetSelectionRevision(state)
  workspaceHintSelectionRef.current = state.activeThreadSelectionRevision
  workspaceHintsRef.current.select(state.activeThreadId, state.activeThreadSelectionRevision)

  // The deadline is a display fence. Only an authenticated update can
  // restore a grant. A suspended panel must refresh on return as well.
  const cruise = state.nativeCruise
  // A config snapshot advertises support. Subscribe once per connection,
  // including a panel opened after a grant was made in another window.
  const supportsCruise = !!cruise
  useEffect(() => { if (supportsCruise) refreshCruise() }, [supportsCruise])
  useEffect(() => {
    if (!cruise) return
    const refresh = () => { if (!document.hidden) refreshCruise() }
    const due = cruise.tier !== "off" ? cruise.expires_at - Date.now() : null
    const timer = due == null ? undefined : setTimeout(() => {
      dispatch({ type: "EXPIRE_NATIVE_CRUISE", revision: cruise.revision })
      refreshCruise()
    }, Math.max(0, due) + 20)
    document.addEventListener("visibilitychange", refresh)
    return () => { clearTimeout(timer); document.removeEventListener("visibilitychange", refresh) }
  }, [cruise?.revision, cruise?.expires_at, cruise?.tier, dispatch])

  // Keep refs in sync (listener is mount-once — never close over render state)
  activeThreadRef.current = state.activeThreadId
  const codingSelectionRef = useRef(state.codingSessionIdByThread)
  codingSelectionRef.current = state.codingSessionIdByThread
  useEffect(() => {
    const threadId = state.activeThreadId
    if (!threadId) return
    if (state.historyLoadStatus === "refresh" && state.historyRequestId) {
      chrome.runtime.sendMessage({ type: "thread.select", threadId, id: state.historyRequestId })
      return
    }
    if (state.historyLoadStatus === "retry") {
      const id = threadHistoryRequestId(threadId)
      dispatch({ type: "SET_HISTORY_REQUEST", requestId: id })
      chrome.runtime.sendMessage({ type: "thread.select", threadId, id })
    }
  }, [state.historyLoadStatus, state.activeThreadId])

  useEffect(() => {
    if (state.connectionState === "connected" && state.activeThreadId) {
      chrome.runtime.sendMessage({ type: "composer.lease.get", thread_id: state.activeThreadId })
    }
  }, [state.connectionState, state.activeThreadId])

  useEffect(() => {
    const requestInitialData = () => requestInitialSidePanelData((message) => {
      chrome.runtime.sendMessage(message)
    }, initializedRef)
    // Restore send shortcut preference
    let languageChanged = false
    const syncLanguage = (changes: Record<string, chrome.storage.StorageChange>, area: string) => {
      if (area !== "local" || !changes.chatDictationLanguage) return
      languageChanged = true
      dispatch({ type: "SET_CHAT_DICTATION_LANGUAGE", language: normalizeChatDictationLanguage(changes.chatDictationLanguage.newValue), persist: false })
    }
    chrome.storage.onChanged?.addListener(syncLanguage)
    chrome.storage.local.get(
      [
        "sendShortcut",
        "voiceInputEnabled",
        "voice_privacy_ack_v1",
        "voice_privacy_ack_v2",
        "voice_privacy_ack_v3",
        "voiceDictationMode",
        "chatDictationLanguage",
        "asrRefinerEnabled",
        "dictationHotkeyEnabled",
        "dictationHotkeyChord",
        "voice_sound_effects",
        "voiceRealtimeStreaming",
        "cmspark.ui.show_reasoning",
        "cmspark.ui.export_include_reasoning",
      ],
      (result) => {
        if (result.sendShortcut) {
          dispatch({ type: "SET_SEND_SHORTCUT", shortcut: result.sendShortcut, persist: false, fromStorage: true })
        }
        if (typeof result.voiceInputEnabled === "boolean") {
          dispatch({ type: "SET_VOICE_INPUT_ENABLED", enabled: result.voiceInputEnabled, persist: false })
        }
        const srm = result["cmspark.ui.show_reasoning"]
        if (srm === "always_collapsed" || srm === "auto_live" || srm === "always_open") {
          dispatch({ type: "SET_SHOW_REASONING_MODE", mode: srm, persist: false })
        }
        if (typeof result["cmspark.ui.export_include_reasoning"] === "boolean") {
          dispatch({
            type: "SET_EXPORT_INCLUDE_REASONING",
            enabled: result["cmspark.ui.export_include_reasoning"], persist: false,
          })
        }
        if (result.voice_privacy_ack_v1 === true) {
          dispatch({ type: "SET_VOICE_PRIVACY_ACK_V1", ack: true })
        }
        if (result.voice_privacy_ack_v2 === true) {
          dispatch({ type: "SET_VOICE_PRIVACY_ACK_V2", ack: true })
        }
        if (result.voice_privacy_ack_v3 === true) {
          dispatch({ type: "SET_VOICE_PRIVACY_ACK_V3", ack: true })
        }
        if (result.voiceDictationMode === "continuous" || result.voiceDictationMode === "classic") {
          dispatch({ type: "SET_VOICE_DICTATION_MODE", mode: result.voiceDictationMode, persist: false })
        }
        if (!languageChanged && result.chatDictationLanguage !== undefined) {
          dispatch({ type: "SET_CHAT_DICTATION_LANGUAGE", language: normalizeChatDictationLanguage(result.chatDictationLanguage), persist: false })
        }
        if (typeof result.asrRefinerEnabled === "boolean") {
          dispatch({ type: "SET_ASR_REFINER_ENABLED", enabled: result.asrRefinerEnabled, persist: false })
        }
        if (typeof result.dictationHotkeyEnabled === "boolean") {
          dispatch({ type: "SET_DICTATION_HOTKEY_ENABLED", enabled: result.dictationHotkeyEnabled, persist: false })
        }
        if (typeof result.dictationHotkeyChord === "string" && result.dictationHotkeyChord.trim()) {
          dispatch({ type: "SET_DICTATION_HOTKEY_CHORD", chord: result.dictationHotkeyChord.trim(), persist: false })
        }
        if (result.voice_sound_effects === false) {
          dispatch({ type: "SET_VOICE_SOUND_EFFECTS", enabled: false, persist: false })
        }
        if (typeof result.voiceRealtimeStreaming === "boolean") {
          dispatch({
            type: "SET_VOICE_REALTIME_STREAMING",
            enabled: result.voiceRealtimeStreaming, persist: false,
          })
        }
      },
    )
    let settingsKey = ""
    let panelMounted = true
    const consumeSettings = (key: string) => {
      if (!panelMounted) return
      void chrome.storage.local.remove(key)
      dispatch({ type: "SET_SETTINGS_OPEN", open: true })
    }
    const onPopupSettings = (changes: Record<string, chrome.storage.StorageChange>, area: string) => {
      if (area === "local" && settingsKey && changes[settingsKey]?.newValue === true) consumeSettings(settingsKey)
    }
    if (window.location?.pathname === "/sidepanel.html" && chrome.windows?.getCurrent) {
      chrome.storage.onChanged?.addListener(onPopupSettings)
      chrome.windows.getCurrent(current => {
        if (!panelMounted || chrome.runtime.lastError || current?.id === undefined) return
        settingsKey = `openSettingsOnSpawn:${current.id}`
        chrome.storage.local.get([settingsKey, "openSettingsOnSpawn"], result => {
          if (result[settingsKey]) consumeSettings(settingsKey)
          if (result.openSettingsOnSpawn) consumeSettings("openSettingsOnSpawn")
        })
      })
    }

    // Listen for messages from background (broadcast via chrome.runtime.sendMessage).
    // Note: when another extension page (e.g. Cockpit) is open, chrome.runtime.sendMessage
    // from Side Panel also delivers to that page. Only handle inbound companion/SW
    // broadcasts here — never claim the response channel (do not return true).
    const messageListener = (msg: any, sender?: chrome.runtime.MessageSender) => {
      if (!msg || typeof msg.type !== "string") return false
      // UI-originated echoes and content scripts are never authoritative.
      if (msg.type.startsWith("native.cruise.")) {
        if (msg.type === "native.cruise.status" && isDesktopBroadcast(sender)) {
          const status = readNativeCruise(msg)
          if (status) dispatch({ type: "SET_NATIVE_CRUISE", status })
        }
        return false
      }
      if ((msg.type === "thread.mutation.connection" || msg.type === "connected" || msg.type.startsWith("security.confirmation.")) &&
          sender && !isDesktopBroadcast(sender)) return false
      if (msg.type === "thread.mutation.connection") {
        if (msg.state !== "connected" && msg.state !== "connecting" && msg.state !== "disconnected") return false
        dispatch({ type: "OBSERVE_CODING_HISTORY_CONNECTION", state: msg.state })
        workspaceHintsRef.current.select(activeThreadRef.current, workspaceHintSelectionRef.current)
        workspaceHintsRef.current.observe(msg)
        dispatch({ type: "SET_WORKSPACE_HINTS", view: workspaceHintsRef.current.view() })
        if (msg.state !== "connected") {
          // A reconnect can finish between getStatus polls. Require a fresh
          // config snapshot before resuming the new socket's permission UI.
          initializedRef.current = false
          clearCodingOperationFeedback()
        }
        return false
      }
      if ((msg.type.startsWith("acp.") || msg.type === "error" && msg.family === "acp") &&
          sender && !isDesktopBroadcast(sender)) return false
      const codingFeedback = takeCodingOperationReply(msg,dispatch)
      if (codingFeedback) { dispatch(codingFeedback); return false }
      // Outbound UI→SW commands (armed via Settings etc.) must not be processed here.
      // Background is the sole handler; a throw in this listener can break the response path.
      if (
        msg.type === "security.unattended.arm" ||
        msg.type === "security.unattended.disarm" ||
        // Status queries echo back without a payload; only companion replies
        // carrying the authoritative boolean may hydrate the reducer.
        msg.type === "security.unattended.status" && typeof msg.armed !== "boolean" ||
        msg.type === "config.set" ||
        msg.type === "config.get" ||
        // #239: companion no-id broadcast of overlay.shell.open echoes back to
        // the originating Side Panel. Ignore — only accepted / OVERLAY_SHELL_* error.
        // #241: same for ui.open_sidepanel (SW opens the panel; this surface must not toast).
        msg.type === "overlay.shell.open" ||
        msg.type === "ui.open_sidepanel" ||
        msg.type === "ui.command"
      ) {
        return false
      }
      try {
      // Live frames only: history/hydration branches never call the tool observer.
      workspaceHintsRef.current.select(activeThreadRef.current, workspaceHintSelectionRef.current)
      if (workspaceHintsRef.current.observe(msg)) dispatch({ type: "SET_WORKSPACE_HINTS", view: workspaceHintsRef.current.view() })
      const threadId = typeof msg.thread_id === "string" ? msg.thread_id : ""
      const stream = (event: ThreadStreamEvent) => dispatch({ type: "RECEIVE_THREAD_STREAM", threadId, event })
      switch (msg.type) {
        case "chat.token":
          stream({ type: "chat.token", content: msg.content })
          break

        case "chat.reasoning":
          stream({ type: "chat.reasoning",
            content: typeof msg.content === "string" ? msg.content : typeof msg.text === "string" ? msg.text : "",
            retrying: msg.retrying === true })
          break

        case "chat.user": {
          // SW rebroadcast + companion persist echo (message_id + attachments).
          // Optimistic panel bubble uses a temp id; ADD_MESSAGE adopts the
          // persisted id and merges attachments (DoD #13).
          if (typeof msg.thread_id !== "string" || !msg.thread_id) break
          const content = typeof msg.content === "string" ? msg.content : ""
          const attachments = parseChatUserAttachments(msg.attachments)
          const files = parseDocumentNotices(msg.files)
          if (!content.trim() && !attachments?.length) break
          const threadId = msg.thread_id
          const id =
            (typeof msg.message_id === "string" && msg.message_id) ||
            newTempUserMessageId(threadId)
          // F1: persist echo correlates the optimistic bubble (temp id from the
          // chat.create/file.upload clientMessageId) so the store adopts by
          // exact id instead of last-temp positional guessing.
          const clientMessageId =
            (typeof msg.client_message_id === "string" && msg.client_message_id) || undefined
          const privateMaterial =
            typeof msg.private_material === "boolean" ? msg.private_material : undefined
          const sourceTaints =
            typeof msg.source_taints === "number" &&
            Number.isSafeInteger(msg.source_taints) &&
            msg.source_taints >= 0
              ? msg.source_taints
              : undefined
          dispatch({
            type: "ADD_MESSAGE",
            source: "chat.user",
            message: {
              id,
              thread_id: threadId,
              role: "user",
              content,
              created_at:
                (typeof msg.created_at === "string" && msg.created_at) ||
                new Date().toISOString(),
              ...(attachments ? { attachments } : {}),
              ...(files ? { files } : {}),
              ...(clientMessageId ? { client_message_id: clientMessageId } : {}),
              ...(privateMaterial !== undefined ? { private_material: privateMaterial } : {}),
              ...(sourceTaints !== undefined ? { source_taints: sourceTaints } : {}),
            },
          })
          break
        }

        case "chat.done": {
          const generationLimit = parseGenerationLimit(msg.generation_limit)
          stream({ type: "chat.done", roundLimit: msg.terminal === "round_limit", message: {
            id: msg.message_id || `${threadId}_assistant_${Date.now()}`,
            thread_id: threadId, role: "assistant", created_at: new Date().toISOString(),
            ...(typeof msg.content === "string" ? { content: msg.content } : {}),
            ...(typeof msg.reasoning_content === "string" && msg.reasoning_content ? { reasoning_content: msg.reasoning_content } : {}),
            ...(Array.isArray(msg.retrieved_sources) ? { retrieved_sources: msg.retrieved_sources } : {}),
            ...(msg.knowledge_routing && typeof msg.knowledge_routing === "object" ? { knowledge_routing: msg.knowledge_routing } : {}),
            ...(generationLimit ? { generation_limit: generationLimit } : {}),
            ...(msg.truncated === true ? { truncated: true } : {}),
            ...(msg.incomplete_tools === true ? { incomplete_tools: true } : {}),
            ...(typeof msg.finish_reason === "string" || msg.finish_reason === null ? { finish_reason: msg.finish_reason } : {}),
          } })
          break
        }

        case "chat.aborted": {
          const clearBusy = shouldClearBusyOnChatAborted(msg)
          const cancelledUploadId =
            typeof msg.upload_id === "string" && msg.upload_id ? msg.upload_id : undefined
          const cancelledUploadRequestId =
            typeof msg.upload_request_id === "string" && msg.upload_request_id
              ? msg.upload_request_id
              : undefined
          if (threadId && (cancelledUploadId || cancelledUploadRequestId)) {
            // Correlated upload cancellation: abort ONLY the exact cancelled upload
            // so a delayed `chat.aborted` for A never stops replacement upload B (`R38-P1-07`).
            window.dispatchEvent(
              new CustomEvent("cmspark:abort-thread-upload", {
                detail: {
                  threadId,
                  ...(cancelledUploadId ? { uploadId: cancelledUploadId } : {}),
                  ...(cancelledUploadRequestId ? { requestId: cancelledUploadRequestId } : {}),
                },
              }),
            )
          } else if (clearBusy && threadId && msg.cancelled_upload !== false) {
            // Legacy fallback when companion does not report upload cancellation identity (`R36-P2-01`).
            window.dispatchEvent(
              new CustomEvent("cmspark:abort-thread-upload", { detail: { threadId } }),
            )
          }
          stream({
            type: "chat.aborted",
            clearBusy,
            ...(typeof msg.cancelled_upload === "boolean"
              ? { cancelledUpload: msg.cancelled_upload }
              : {}),
            ...(cancelledUploadId ? { uploadId: cancelledUploadId } : {}),
            ...(cancelledUploadRequestId ? { uploadRequestId: cancelledUploadRequestId } : {}),
            message: buildChatAbortedMessage(msg, threadId),
          })
          break
        }

        case "log.event": {
          // Wire shape is top-level { source, level, event, data } (see
          // buildLogEventPayload). Old code wrongly read msg.data.level → live
          // log showed "unknown" (dual-review log-event-echo-loop-impl nit).
          const entry = normalizeInboundLogEvent(msg)
          if (entry) {
            dispatch({ type: "ADD_LOG", entry })
          }
          break
        }

        case "chat.enqueued":
        case "chat.steered": {
          const reqId =
            (typeof msg.id === "string" && msg.id) ||
            (typeof msg.client_message_id === "string" && msg.client_message_id) ||
            ""
          if (reqId) {
            // Keep pendingChatSends entry alive until durable `chat.user` / `SET_MESSAGES`
            // acceptance so `queued_predecessor_failed` can restore the queued draft (`R17-P1-12`).
            dispatch({ type: "MARK_PENDING_CHAT_SEND_QUEUED", id: reqId })
          }
          break
        }

        case "chat.error": {
          const parsed = overlayStandbyFromError(msg)
          const busyReason =
            msg.busy_reason === "upload" || msg.busy_reason === "foreign_upload"
              ? msg.busy_reason
              : undefined
          const preserveBusy = busyReason === "foreign_upload" ? false : isSecondaryChatError(msg)
          const idleHint =
            msg.error === "idle_enqueue" || msg.data?.error_code === "idle_enqueue"
          const requestId =
            (msg.request_type === "chat.create" && typeof msg.request_id === "string" && msg.request_id) ||
            (typeof msg.id === "string" && msg.id) ||
            (typeof msg.request_id === "string" && msg.request_id) ||
            undefined
          const uploadId = typeof msg.upload_id === "string" && msg.upload_id ? msg.upload_id : undefined
          const uploadRequestId =
            typeof msg.upload_request_id === "string" && msg.upload_request_id
              ? msg.upload_request_id
              : undefined
          stream({
            type: "chat.error",
            standby: parsed.standby ? parsed.label : null,
            preserveBusy,
            ...(idleHint ? { idleHint: true } : {}),
            ...(requestId ? { requestId } : {}),
            ...(busyReason ? { busyReason } : {}),
            ...(uploadId ? { uploadId } : {}),
            ...(uploadRequestId ? { uploadRequestId } : {}),
            message: parsed.standby
              ? null
              : buildChatErrorMessage(msg, threadId, undefined, preserveBusy),
          })
          break
        }

        case "composer.lease": {
          const holder = msg.holder === "overlay" || msg.holder === "panel" ? msg.holder : null
          if (!holder) break
          const leaseTid = typeof msg.thread_id === "string" ? msg.thread_id : ""
          if (leaseTid && !shouldApplyStreamEvent(leaseTid, activeThreadRef.current)) break
          dispatch({ type: "APPLY_COMPOSER_LEASE", holder, threadId: leaseTid })
          break
        }

        case "composer.lease.released": {
          dispatch({ type: "APPLY_COMPOSER_LEASE", holder: "panel", threadId: activeThreadRef.current ?? "" })
          break
        }

        case "chat.assistant": {
          const toolCalls = midTurnToolCalls(msg.tool_calls)
          stream({ type: "chat.assistant", message: {
            id: (typeof msg.message_id === "string" && msg.message_id) || `${threadId}_assistant_mid_${Date.now()}`,
            thread_id: threadId, role: "assistant", created_at: new Date().toISOString(),
            content: typeof msg.content === "string" ? msg.content : "",
            ...(typeof msg.reasoning_content === "string" && msg.reasoning_content ? { reasoning_content: msg.reasoning_content } : {}),
            ...(toolCalls ? { tool_calls: toolCalls } : {}),
          } })
          break
        }

        case "tool.start": {
          if (!threadId) break
          const createdAt = new Date().toISOString()
          stream({ type: "tool.start", browser: typeof msg.tool_name === "string" && isBrowserTool(msg.tool_name),
            fallback: {
              id: `${threadId}_assistant_mid_${Date.now()}_${Math.random().toString(36).slice(2, 6)}`,
              thread_id: threadId, role: "assistant", content: "", created_at: createdAt,
              tool_calls: midTurnToolCalls([{ id: typeof msg.tool_call_id === "string" ? msg.tool_call_id : "",
                type: "function", function: { name: typeof msg.tool_name === "string" ? msg.tool_name : "", arguments: "{}" } }]),
            },
            tool: {
              id: msg.tool_call_id, thread_id: threadId, role: "tool", content: "", created_at: createdAt,
              tool_calls: [{ id: msg.tool_call_id, tool_name: msg.tool_name, params: msg.params || {}, result: null, status: "running" }],
            },
          })
          break
        }

        case "tool.result": {
          dispatch({
            type: "UPDATE_TOOL_CALL", threadId,
            messageId: msg.tool_call_id,
            toolCallId: msg.tool_call_id,
            ...(typeof msg.tool_name === "string" && isBrowserTool(msg.tool_name) ? { browserAt: Date.now() } : {}),
            updates: {
              result: msg.result,
              status: msg.result?.success ? "success" : "error",
            },
          })
          break
        }

        case "tool.progress": {
          // #au4dch ST-2: optional live tails; ignore if not for active thread
          if (!threadId) break
          const id = typeof msg.tool_call_id === "string" ? msg.tool_call_id : ""
          if (!id) break
          dispatch({
            type: "UPDATE_TOOL_CALL", threadId,
            messageId: id,
            toolCallId: id,
            updates: {
              progress_elapsed_ms:
                typeof msg.elapsed_ms === "number" ? msg.elapsed_ms : undefined,
              progress_stdout_tail:
                typeof msg.stdout_tail === "string" ? msg.stdout_tail : undefined,
              progress_stderr_tail:
                typeof msg.stderr_tail === "string" ? msg.stderr_tail : undefined,
            },
          })
          // Keep busy only while a matching tool is still running (N1 race after chat.done)
          break
        }

        case "tool.vision_start": {
          dispatch({
            type: "UPDATE_TOOL_CALL", threadId,
            messageId: msg.tool_call_id,
            toolCallId: msg.tool_call_id,
            updates: { vision_status: "analyzing" },
          })
          break
        }

        case "tool.vision_done": {
          dispatch({
            type: "UPDATE_TOOL_CALL", threadId,
            messageId: msg.tool_call_id,
            toolCallId: msg.tool_call_id,
            updates: {
              vision_status: msg.error ? "error" : (msg.cached ? "cached" : "done"),
              vision_latency_ms: msg.latency_ms,
              vision_model: msg.model,
              vision_error: msg.error,
            },
          })
          break
        }

        case "config.testVisionResult":
          dispatch({
            type: "SET_TEST_VISION_RESULT",
            result: msg.ok
              ? `视觉模型连接成功 ✓ (${msg.model || ""})`
              : `视觉模型连接失败: ${msg.error || "未知错误"}`,
          })
          break

        case "config.testResult": {
          // The native connection panel owns these correlated results. Never cache
          // the remote model's probe against the local config.llm endpoint.
          if (isNativeChatTestId(msg.id)) break
          const vision = msg.vision_fallback
          dispatch({
            type: "SET_TEST_VISION_RESULT",
            result: vision ? vision.ok
              ? `视觉模型连接成功 ✓ (${vision.model || ""})`
              : `视觉模型连接失败：${vision.error || "未知错误"}`
              : null,
          })
          dispatch({
            type: "SET_TEST_RESULT",
            result: msg.ok
              ? `连接成功 ✓${
                  msg.native_vision === true
                    // Probe only proves the endpoint accepted an image part
                    // (HTTP 200) — not true multimodal quality (M3-copy).
                    ? " · 主模型端点接受图片输入"
                    : msg.native_vision === false
                      ? " · 主模型未通过图片输入测试"
                      : " · 图片输入测试未能确认，请稍后重试"
                }`
              : `连接失败: ${msg.error || "未知错误"}`,
          })
          if (typeof msg.native_vision === "boolean") {
            dispatch({ type: "SET_CONFIG", config: { native_vision_detected: msg.native_vision } })
            // Keyed probe cache (M1): only accept the bit when companion echoes
            // the tested {base_url, model_name}; the unkeyed session flag above
            // stays display-only and never feeds resolveNativeVision.
            if (typeof msg.base_url === "string" && typeof msg.model_name === "string") {
              rememberNativeVisionProbe(msg.base_url, msg.model_name, msg.native_vision)
            }
          }
          break
        }

        case "openSettings":
          // Popup "设置" button opened the side panel — land on the settings view.
          dispatch({ type: "SET_SETTINGS_OPEN", open: true })
          break

        case "config.updated":
        case "config.conflict":
          if (sender && !isDesktopBroadcast(sender)) return false
          if (msg.config?.acp?.enabled === false) dispatch({ type: "ACP_HISTORY_INVALIDATE" })
          dispatch({ type: "SET_CONFIG_SNAPSHOT", config: normalizeConfig(msg.config),
            nativeChat: readNativeChat(msg.config?.native_chat),
            nativeCruise: sender ? readNativeCruise(msg.config?.native_cruise) : undefined,
            conversationFontSize: conversationFontSizeFromConfig(msg.config),
            ...(msg.config?.native_approval_policy && msg.config?.summoner && msg.config_revision
              ? { sendShortcut: projectSummonerConversationSettings(msg.config).send_shortcut } : {}),
            revision: typeof msg.config_revision === "string" && msg.config_revision.length > 0 && msg.config_revision.length <= 128 ? msg.config_revision : null,
            ...(typeof msg.id === "string" ? { id: msg.id } : {}), conflict: msg.type === "config.conflict",
            ...(typeof msg.config_applied_revision === "string" && msg.config_applied_revision.length <= 128 ? { appliedRevision: msg.config_applied_revision } : {}),
            confirmedSecrets: Array.isArray(msg.config_applied_secret_fields)
              ? msg.config_applied_secret_fields.filter((key: unknown): key is "api_key" | "vision_api_key" => key === "api_key" || key === "vision_api_key") : [] })
          dispatch({ type: "SET_CONFIG_HYDRATED", hydrated: true })
          if (msg.source === "companion" && msg.config?.llm) {
            dispatch({ type: "SET_COMPANION_CONFIG", config: normalizeConfig(msg.config) as any })
          }
          break

        case "security.confirmation.request":
          // The Cockpit retrieves the complete challenge via its private
          // hydration response. Never turn a redacted notice into an approval.
          if (msg.cockpit_only === true && window.location?.pathname === "/tabs/cockpit.html") break
          dispatch({
            type: "ADD_SECURITY_CONFIRMATION",
            request: {
              confirmation_id: msg.confirmation_id,
              cockpit_only: msg.cockpit_only === true,
              browser_inline_review: msg.browser_inline_review === true,
              browser_task_window: msg.browser_task_window === true,
              atomic_stop: msg.atomic_stop === true,
              tool_name: msg.tool_name,
              dangerous_apis: Array.isArray(msg.dangerous_apis) ? msg.dangerous_apis : [],
              code_preview: msg.code_preview || "",
              timeout_ms: msg.timeout_ms,
              requested_at: msg.requested_at,
              risk_score: msg.risk_score ?? 0,
              risk_category: msg.risk_category ?? "unknown",
              risk_level: msg.risk_level ?? "high",
              auto_confirm_eligible: msg.auto_confirm_eligible ?? false,
              defense_layer: msg.defense_layer,
              relevant_domains: Array.isArray(msg.relevant_domains) ? msg.relevant_domains : [],
              relevant_apps: Array.isArray(msg.relevant_apps) ? msg.relevant_apps : [],
              nonce_challenge: typeof msg.nonce_challenge === "string" ? msg.nonce_challenge : undefined,
              // 坐标 computer-use(WP4):L2 标注截图 + 三段式 caption + P1 完整预览
              // 文本(绕过 code_preview 的 1200 截断)——全部可选,旧 companion 不下发。
              ...confirmationPreviewFromMessage(msg),
              // ADR-015 multi-agent Confirm Center + #507 thread owner
              thread_id: typeof msg.thread_id === "string" ? msg.thread_id : undefined,
              worker_id: typeof msg.worker_id === "string" ? msg.worker_id : undefined,
              parent_thread_id: typeof msg.parent_thread_id === "string" ? msg.parent_thread_id : undefined,
              orchestrator_run_id: typeof msg.orchestrator_run_id === "string" ? msg.orchestrator_run_id : undefined,
              worker_role_label: typeof msg.worker_role_label === "string" ? msg.worker_role_label : undefined,
              tab_id: typeof msg.tab_id === "number" ? msg.tab_id : undefined,
              offer_enterprise_session_trust: msg.offer_enterprise_session_trust === true,
              expert_team: msg.expert_team && typeof msg.expert_team === "object" ? msg.expert_team : undefined,
            },
          })
          // Refresh fleet strip when confirms arrive (pending badge + worker map)
          chrome.runtime.sendMessage({ type: "fleet.status" })
          break

        case "computer.maximum.status": {
          dispatch({ type: "SET_DESKTOP_MAXIMUM", launchOnly: msg.scope === "launch_only", expiresAt: typeof msg.expiresAt === "number" ? msg.expiresAt : null })
          break
        }
        case "security.unattended.status": {
          const armed = msg.armed === true
          const expiresAt =
            typeof msg.expiresAt === "number"
              ? msg.expiresAt
              : typeof msg.expires_at === "number"
                ? msg.expires_at
                : null
          const unattended = {
            armed,
            armedAt: typeof msg.armedAt === "number" ? msg.armedAt : typeof msg.armed_at === "number" ? msg.armed_at : null,
            expiresAt,
            includeProtocol:
              msg.includeProtocol === true || msg.include_protocol === true,
          }
          dispatch({
            type: "SET_UNATTENDED_STATUS",
            unattended,
          })
          scheduleUnattendedExpireClear(expiresAt, armed, dispatch, (message) => {
            chrome.runtime.sendMessage(message)
          })
          break
        }

        case "fleet.status":
        case "fleet.stop_all_result":
        case "tab.force_release_result": {
          if (sender && !isDesktopBroadcast(sender)) break
          const snap = msg.type === "fleet.status" ? msg : msg.fleet
          if (snap?.native_followup && (snap.native_followup.thread_id !== activeThreadRef.current ||
            snap.native_followup.selection_revision !== fleetRevisionRef.current)) break
          if (snap?.followup_error?.thread_id === activeThreadRef.current && typeof snap?.followup_error?.message === "string") {
            window.dispatchEvent(new CustomEvent("cmspark:toast", { detail: snap.followup_error.message }))
          }
          if (snap && Array.isArray(snap.workers)) {
            dispatch({
              type: "SET_FLEET",
              fleet: {
                at: typeof snap.at === "string" ? snap.at : new Date().toISOString(),
                workers: snap.workers,
                ...(snap.native_followup?.thread_id === activeThreadRef.current
                  ? { native_followup: snap.native_followup } : {}),
                locks: Array.isArray(snap.locks) ? snap.locks : [],
                worker_count: typeof snap.worker_count === "number" ? snap.worker_count : snap.workers.length,
                lock_count: typeof snap.lock_count === "number" ? snap.lock_count : (snap.locks?.length || 0),
                open_intent_count:
                  typeof snap.open_intent_count === "number" ? snap.open_intent_count : 0,
                open_intents_by_run:
                  snap.open_intents_by_run &&
                  typeof snap.open_intents_by_run === "object" &&
                  !Array.isArray(snap.open_intents_by_run)
                    ? Object.fromEntries(
                        Object.entries(snap.open_intents_by_run as Record<string, unknown>).filter(
                          ([k, v]) => typeof k === "string" && typeof v === "number",
                        ) as Array<[string, number]>,
                      )
                    : undefined,
                worst_status: snap.worst_status || "none",
                orchestrator_runs: Array.isArray(snap.orchestrator_runs) ? snap.orchestrator_runs : [],
                llm_active_thread_ids: Array.isArray(snap.llm_active_thread_ids)
                  ? snap.llm_active_thread_ids.filter((x: unknown) => typeof x === "string")
                  : [],
              },
            })
          }
          break
        }
        case "fleet.followup.invalidated":
        case "board.started":
        case "board.stopped":
        case "board.released":
          dispatch({ type: "INVALIDATE_FLEET_REPORT", threadId: msg.thread_id })
          if (msg.type === "board.started") chrome.runtime.sendMessage({ type: "fleet.status" })
          break
        case "board.get":
        case "board.add_hint_result":
          // BoardPanel listens via sendMessage callback; no store field required
          break
        case "worker.updated":
          chrome.runtime.sendMessage({ type: "fleet.status" })
          break

        case "security.confirmation.resolved":
        case "security.confirmation.expired":
          dispatch({ type: "REMOVE_SECURITY_CONFIRMATION", confirmationId: msg.confirmation_id })
          break

        case "thread.created": {
          if (sender && !isDesktopBroadcast(sender)) return false
          // Upsert: don't duplicate if already added locally
          dispatch({ type: "UPSERT_THREAD", thread: msg.thread })
          if (!activeThreadRef.current && creatingCodingThread()) break
          // Auto-select when:
          //  - quick action explicitly requests it, OR
          //  - no thread is currently active (fresh load: our new blank thread)
          if ((msg.auto_select || !activeThreadRef.current) && activeThreadRef.current !== msg.thread.id) {
            dispatch({ type: "SET_ACTIVE_THREAD", threadId: msg.thread.id })
            dispatch({ type: "SET_MESSAGES", messages: [] })
          }
          break
        }

        case "thread.updated": {
          dispatch({ type: "UPSERT_THREAD", thread: msg.thread })
          break
        }
        case "thread.context_compacted": {
          // Dual-truth: model context was compressed; UI history stays full (F-UX4/F-S6).
          const tid =
            typeof msg.thread_id === "string" && msg.thread_id
              ? msg.thread_id
              : activeThreadRef.current
          if (tid) {
            dispatch({
              type: "SET_CONTEXT_COMPACTED",
              threadId: tid,
              droppedCount: Number(msg.dropped_count) || 0,
              tokensBefore: Number(msg.tokens_before) || 0,
              tokensAfter: Number(msg.tokens_after) || 0,
              // Tri-state: companion ≥0.5.8 sends true/false; older companions
              // omit the field — preserve absence so ChatView shows honest copy.
              shrunk: msg.shrunk === true ? true : msg.shrunk === false ? false : undefined,
              mode:
                msg.mode === "h1" ? "h1" : msg.mode === "m2" ? "m2" : "m1",
              rollingSummary:
                typeof msg.rolling_summary === "string" ? msg.rolling_summary : undefined,
              handoff:
                msg.handoff && typeof msg.handoff === "object" ? msg.handoff : undefined,
            })
          }
          break
        }
        case "thread.context_compact_prompt": {
          // prompt mode: over budget but did not drop — surface warning + deep-link affordance
          const tid =
            typeof msg.thread_id === "string" && msg.thread_id
              ? msg.thread_id
              : activeThreadRef.current
          if (tid) {
            dispatch({
              type: "SET_CONTEXT_COMPACTED",
              threadId: tid,
              droppedCount: 0,
              tokensBefore: Number(msg.tokens_before) || 0,
              tokensAfter: Number(msg.tokens_after) || 0,
              // prompt mode never shrinks; pin false so the banner keeps the
              // 「仅提示」 copy now that absent shrunk means "old companion".
              shrunk: false,
            })
          }
          break
        }
        case "thread.deleted": {
          // Positively require confirmed permanent deletion (`"hard"` / `"released"`) before
          // pruning provenance and pending draft/upload records; recoverable `"archive"`,
          // `"trash"`, and omitted/ambiguous modes MUST preserve provenance (`R56-P0-01`).
          const permanent = msg.mode === "hard" || msg.mode === "released"
          dispatch({
            type: "REMOVE_THREAD",
            threadId: msg.thread_id,
            permanent,
          })
          break
        }
        case "task_loop.status": {
          // L-4 (#390): loop status line — companion is the derivation SoT;
          // extension renders the frame verbatim (sanitized numbers only).
          const tid = typeof msg.thread_id === "string" ? msg.thread_id : ""
          if (
            tid &&
            typeof msg.label === "string" &&
            msg.label &&
            typeof msg.phase === "string" &&
            msg.phase
          ) {
            dispatch({
              type: "SET_LOOP_STATUS",
              threadId: tid,
              view: {
                phase: msg.phase as any,
                label: msg.label,
                detail: typeof msg.detail === "string" ? msg.detail : "",
                done: Number.isFinite(Number(msg.done)) ? Math.max(0, Number(msg.done)) : 0,
                total: Number.isFinite(Number(msg.total)) ? Math.max(0, Number(msg.total)) : 0,
                tier: typeof msg.tier === "string" ? msg.tier : "",
                status: typeof msg.status === "string" ? msg.status : "",
              },
            })
          }
          break
        }
        case "task_loop.suggest": {
          // L-4 (#390): non-blocking suggestion card「要继续做完吗？」— click
          // (not this frame) is the arm gesture.
          const tid = typeof msg.thread_id === "string" ? msg.thread_id : ""
          const untickedRaw = Array.isArray(msg.unticked) ? msg.unticked : []
          const unticked = untickedRaw
            .filter(
              (it: any): it is { id: string; text: string } =>
                it && typeof it.id === "string" && typeof it.text === "string",
            )
            .slice(0, 8)
          if (tid && unticked.length > 0) {
            dispatch({
              type: "SET_LOOP_SUGGEST",
              threadId: tid,
              unticked,
              budgetStopped: msg.budget_stopped === true,
            })
          }
          break
        }
        case "task_loop.armed": {
          // Armed ⇒ the suggestion card has served its purpose; drop it.
          dispatch({ type: "CLEAR_LOOP_SUGGEST" })
          break
        }
        case "thread.trashed": {
          // Soft-delete: remove from active list (server no longer returns it),
          // preserving LRU-independent provenance for trash restore (`R55-P0-01`).
          dispatch({ type: "REMOVE_THREAD", threadId: msg.thread_id, permanent: false })
          break
        }
        case "thread.restored": {
          // Managed mutations refresh their own view (including remaining trash).
          if (!isManagedThreadMutationReply(msg)) chrome.runtime.sendMessage({ type: "thread.list" })
          break
        }
        case "thread.cleanup_suggestions": {
          // ThreadList listens via custom event for in-panel cleanup UI
          try {
            window.dispatchEvent(
              new CustomEvent("cmspark:cleanup_suggestions", {
                detail: {
                  suggestions: msg.suggestions || [],
                  count: msg.count || 0,
                },
              }),
            )
          } catch {
            /* ignore */
          }
          break
        }
        case "thread.batch_deleted": {
          if (isManagedThreadMutationReply(msg)) break
          const okIds: string[] = Array.isArray(msg.ok)
            ? msg.ok
            : Array.isArray(msg.deleted_ids)
              ? msg.deleted_ids
              : []
          if (okIds.length > 0) {
            // Broadcasts already fire thread.deleted per id; this is a
            // belt-and-suspenders state sync + user log. Only prune provenance
            // when the server confirms permanent deletion (`mode === "hard"`).
            dispatch({
              type: "REMOVE_THREADS",
              threadIds: okIds,
              permanent: msg.mode === "hard",
            })
          }
          const failed = Array.isArray(msg.failed) ? msg.failed : []
          dispatch({
            type: "ADD_LOG",
            entry: {
              ts: new Date().toISOString(),
              level: failed.length ? "warn" : "info",
              source: "extension",
              event: "batch_delete_threads",
              data: {
                deleted_count: okIds.length,
                failed_count: failed.length,
                failed,
              },
            },
          })
          break
        }
        case "thread.batch_auto_title.completed": {
          dispatch({
            type: "ADD_LOG",
            entry: {
              ts: new Date().toISOString(),
              level: "info",
              source: "extension",
              event: "batch_auto_title",
              data: {
                updated_count: msg.updated_count || 0,
                updated: msg.updated || [],
                skipped: msg.skipped || [],
              },
            },
          })
          // Titles also arrive via thread.updated broadcasts; refresh list for previews.
          chrome.runtime.sendMessage({ type: "thread.list" })
          break
        }
        case "thread.digest_updated": {
          // Progress N/M advances via UPSERT_THREAD → ThreadList threads effect (no window event).
          if (msg.thread) {
            dispatch({ type: "UPSERT_THREAD", thread: msg.thread })
          } else if (msg.thread_id) {
            // Fallback: full list refresh if companion omitted thread payload
            chrome.runtime.sendMessage({ type: "thread.list" })
          }
          break
        }
        case "knowledge.related":
          try {
            window.dispatchEvent(
              new CustomEvent("cmspark:knowledge_related", {
                detail: {
                  id: msg.id,
                  related: Array.isArray(msg.related) ? msg.related : [],
                },
              }),
            )
          } catch {
            /* ignore */
          }
          break

        case "thread.distill_preview": {
          const md = typeof msg.markdown === "string" ? msg.markdown : ""
          const title = typeof msg.title === "string" ? msg.title : "对话提炼"
          const hits = typeof msg.redacted_hits === "number" ? msg.redacted_hits : 0
          const sourceTaints =
            typeof msg.source_taints === "number" && Number.isSafeInteger(msg.source_taints)
              ? msg.source_taints
              : undefined
          const sourceThreadId =
            typeof msg.thread_id === "string" && msg.thread_id ? msg.thread_id : undefined
          if (md) {
            dispatch({
              type: "SET_KNOWLEDGE_PREVIEW",
              preview: {
                title,
                description: "",
                preview:
                  (hits > 0 ? `⚠ 已脱敏 ${hits} 处密钥形态。核对后再确认导入。\n\n` : "") +
                  md.slice(0, 4000),
                char_count: md.length,
                payload: {
                  content: md,
                  ...(sourceTaints !== undefined ? { source_taints: sourceTaints } : {}),
                  ...(sourceThreadId !== undefined ? { source_thread_id: sourceThreadId } : {}),
                },
              },
            })
          }
          break
        }

        case "thread.related": {
          // Wave C: optional companion related ranking (UI also has local mirror for instant paint)
          try {
            window.dispatchEvent(
              new CustomEvent("cmspark:thread_related", {
                detail: {
                  thread_id: msg.thread_id,
                  related: Array.isArray(msg.related) ? msg.related : [],
                },
              }),
            )
          } catch {
            /* ignore */
          }
          break
        }
        case "thread.extract_digest.completed": {
          dispatch({
            type: "ADD_LOG",
            entry: {
              ts: new Date().toISOString(),
              level: Array.isArray(msg.failed) && msg.failed.length ? "warn" : "info",
              source: "extension",
              event: "extract_digest",
              data: {
                extracted_count: msg.extracted_count || 0,
                ok: msg.ok || [],
                failed: msg.failed || [],
              },
            },
          })
          // Wave A-7: clear batch spinners for ok+failed (S5 — not fixed 60s)
          try {
            window.dispatchEvent(
              new CustomEvent("cmspark:extract_digest_completed", {
                detail: {
                  ok: msg.ok || [],
                  failed: msg.failed || [],
                  extracted_count: msg.extracted_count || 0,
                  batch_id: typeof msg.batch_id === "string" ? msg.batch_id : undefined,
                },
              }),
            )
          } catch {
            /* ignore */
          }
          // Belt: re-pull list so tags survive if a digest_updated was missed
          // (multi-peer / race). Disk is source of truth after extract.
          chrome.runtime.sendMessage({ type: "thread.list" })
          break
        }
        case "thread.cleanup_empty.completed": {
          const count = msg.deleted_count || 0
          dispatch({
            type: "ADD_LOG",
            entry: {
              ts: new Date().toISOString(),
              level: "info",
              source: "extension",
              event: "cleanup_empty_threads",
              data: { deleted_count: count, deleted_ids: msg.deleted_ids || [] },
            },
          })
          // Refresh thread list to stay in sync after bulk deletion.
          chrome.runtime.sendMessage({ type: "thread.list" })
          break
        }
        case "thread.title_generated": {
          if (msg.thread) {
            dispatch({ type: "UPSERT_THREAD", thread: msg.thread })
          }
          dispatch({
            type: "ADD_LOG",
            entry: {
              ts: new Date().toISOString(),
              level: "info",
              source: "extension",
              event: "thread_title_generated",
              data: { thread_id: msg.thread_id, alias: msg.thread?.alias },
            },
          })
          break
        }
        case "thread.forked": {
          dispatch({
            type: "COMPLETE_THREAD_FORK",
            operationId: msg.operation_id,
            thread: msg.thread,
            messages: sanitizeHydratedMessages(msg.messages),
          })
          break
        }

        case "thread.list": {
          // Cockpit + Panel both call useWebSocket. chrome.runtime.sendMessage
          // delivers the *request* `{type:"thread.list"}` to the other page.
          // That payload has no `threads` array — treating it as [] used to
          // auto-create a blank thread (and steal the active conversation)
          // whenever 确认台 opened.
          if (!Array.isArray(msg.threads)) break
          // Dual-review B2: trash-scoped lists must not auto-create blank
          // threads or force-select a different active chat.
          const listScope =
            msg.list_scope ||
            (msg.only_trashed ? "trash" : msg.include_trashed ? "all" : "active")
          // ThreadList requests all rows for the trash view. Ignore trash-only responses.
          if (listScope === "trash") break
          dispatch({ type: "SET_THREADS", threads: msg.threads, listScope })
          break
        }

        case "quickAction.start": {
          const { thread_id, prompt, alias } = msg
          if (!thread_id) break
          // Create thread in UI
          dispatch({
            type: "UPSERT_THREAD",
            thread: {
              id: thread_id,
              alias: alias || "",
              created_at: new Date().toISOString(),
              updated_at: new Date().toISOString(),
              config_override: {} as any,
              tool_whitelist: null,
              pinned_tabs: [],
              active_skill_ids: [],
            },
          })
          dispatch({ type: "SET_ACTIVE_THREAD", threadId: thread_id })
          dispatch({ type: "SET_MESSAGES", messages: [] })
          // Only auto-send message if prompt is non-empty
          if (prompt) {
            dispatch({ type: "SET_PROCESSING", isProcessing: true })
            dispatch({
              type: "ADD_MESSAGE",
              message: {
                id: `${thread_id}_qa_${Date.now()}`,
                thread_id,
                role: "user",
                content: prompt,
                created_at: new Date().toISOString(),
              },
            })
            // Send chat message through background to companion
            chrome.runtime.sendMessage({
              type: "chat.send",
              threadId: thread_id,
              message: prompt,
              ...(msg.private_material === true ? { private_material: true } : {}),
              ...(msg.derived_suggestion === true ? { derived_suggestion: true } : {}),
              ...(typeof msg.source_taints === "number" && Number.isSafeInteger(msg.source_taints)
                ? { source_taints: msg.source_taints }
                : {}),
            })
          }
          break
        }

        case "thread.messages": {
          // P1 CORR-03: never apply history for another thread (stale select race)
          const histTid =
            typeof msg.thread_id === "string" && msg.thread_id
              ? msg.thread_id
              : typeof msg.threadId === "string" && msg.threadId
                ? msg.threadId
                : ""
          // Selection and a fast history reply can be queued before React renders.
          // The reducer checks the thread against the state preceding this action.
          if (!histTid || !Array.isArray(msg.messages)) break
          const requestId = typeof msg.id === "string" && historySelectThreadId(msg.id) === histTid ? msg.id : undefined
          const runStatus = msg.run_status === "llm" || msg.run_status === "idle" ? msg.run_status : undefined
          const uploadStatus =
            msg.upload_status === "parsing" || msg.upload_status === "staging" || msg.upload_status === "idle"
              ? msg.upload_status
              : undefined
          const uploadId = typeof msg.upload_id === "string" && msg.upload_id ? msg.upload_id : undefined
          const uploadRequestId =
            typeof msg.upload_request_id === "string" && msg.upload_request_id
              ? msg.upload_request_id
              : undefined
          const retiredClientMessageIds = Array.isArray(msg.retired_client_message_ids)
            ? msg.retired_client_message_ids.filter(
                (v: unknown): v is string => typeof v === "string" && v.length > 0,
              )
            : undefined
          // Body, run snapshot, and upload snapshot share one reducer check, so a stale select id drops all.
          dispatch({
            type: "SET_MESSAGES",
            threadId: histTid,
            messages: sanitizeHydratedMessages(msg.messages),
            ...(requestId ? { requestId } : {}),
            ...(runStatus ? { runStatus } : {}),
            ...(uploadStatus ? { uploadStatus } : {}),
            ...(uploadId ? { uploadId } : {}),
            ...(uploadRequestId ? { uploadRequestId } : {}),
            ...(retiredClientMessageIds?.length ? { retiredClientMessageIds } : {}),
          })
          break
        }

        case "skill.auto_matched":
          const autoSkills = (msg.skills || []).map((s: any) => s.name).join(", ")
          if (autoSkills) {
            dispatch({
              type: "SET_AUTO_SKILLS",
              names: autoSkills,
            })
          }
          break

        case "skill.list":
          // Same request-echo trap as thread.list — missing array is a command, not a hydrate.
          if (!Array.isArray(msg.skills)) break
          dispatch({
            type: "SET_SKILLS",
            nativeDocuments: msg.native_documents === true,
            skills: msg.skills,
          })
          break

        case "pack.deleted_user":
        case "pack.uninstalled":
          if (Array.isArray(msg.restored_threads) && msg.restored_threads.length > 0) {
            chrome.runtime.sendMessage({ type: "thread.list" })
          }
          break
        case "pack.saved_user":
          if (msg.applied && msg.thread?.id) dispatch({ type: "UPSERT_THREAD", thread: msg.thread })
          break
        case "pack.applied":
        case "pack.unapplied":
        case "workspace.clear_result":
        case "workspace.set_result":
        case "workspace.pick_result":
          // Correlated hints may truthfully bind original A after a UI switch.
          // Update its record, but let the requesting panel own late/ABA feedback.
          if (msg.type === "workspace.pick_result" && (msg.request_id || (typeof msg.id === "string" && msg.id.startsWith("packs-picker:")))) {
            if (msg.thread?.id) dispatch({ type: "UPSERT_THREAD", thread: msg.thread })
            break
          }
          // Thread fields updated by companion (mission_pack_id, workspace_root, …)
          // pick_result must be global so /code modal can bind without PacksPanel mounted
          if (msg.thread?.id) {
            dispatch({ type: "UPSERT_THREAD", thread: msg.thread })
            if (msg.type === "workspace.pick_result" && msg.thread.workspace_root) {
              const base = String(msg.thread.workspace_root).split(/[/\\]/).filter(Boolean).pop()
              dispatch({
                type: "SET_PROCESSING_STATUS",
                status: base ? `已绑定工作区 ${base}` : "已绑定工作区",
              })
            } else if (msg.type === "workspace.pick_result" && msg.error) {
              dispatch({
                type: "SET_PROCESSING_STATUS",
                status: `工作区选择失败: ${msg.error}`,
              })
            } else if (msg.type === "workspace.pick_result" && msg.cancelled) {
              dispatch({
                type: "SET_PROCESSING_STATUS",
                status: "未选择工作区",
              })
            }
          } else if (msg.type === "workspace.pick_result") {
            if (msg.error) {
              dispatch({
                type: "SET_PROCESSING_STATUS",
                status: `工作区选择失败: ${msg.error}`,
              })
            } else if (msg.cancelled) {
              dispatch({ type: "SET_PROCESSING_STATUS", status: "未选择工作区" })
            } else {
              chrome.runtime.sendMessage({ type: "thread.list" })
            }
          } else if (msg.type !== "workspace.set_result" && msg.type !== "workspace.clear_result") {
            chrome.runtime.sendMessage({ type: "thread.list" })
          }
          break

        case "modules.updated":
          // PacksPanel listens via chrome.runtime.onMessage; no store field required
          break

        case "netsec.authorized":
          // Per-thread task auth — keep store in sync for PacksPanel badges
          if (msg.thread?.id) {
            dispatch({ type: "UPSERT_THREAD", thread: msg.thread })
          }
          break

        case "mcp.list":
        case "mcp.servers.updated":
          if (Array.isArray(msg.servers)) {
            dispatch({ type: "SET_MCP_SERVERS", servers: msg.servers })
          }
          break

        // ADR-019 user-env: list response + set/delete reply + multi-client broadcast
        // all use the same redacted shape. set/delete success is deliberately
        // `user_env.updated` (not a distinct ack) — companion message-router PR-1.
        case "user_env.list":
        case "user_env.updated": {
          if (msg.type === "user_env.list" && !Array.isArray(msg.keys)) break
          const pub = normalizeUserEnvPublic(msg)
          dispatch({ type: "SET_USER_ENV", userEnv: pub })
          break
        }

        // App tab (WP4) — apps.list response and apps.updated broadcasts
        // (mutations broadcast to all clients; the requester's response also
        // carries warnings/added — update state from both, keep warnings).
        case "apps.list":
          // Same request-echo trap as thread.list — missing array is a command,
          // not a hydrate (echo must not clear entries / flip enabled).
          if (!Array.isArray(msg.entries)) break
          dispatch({
            type: "SET_APPS_STATE",
            enabled: msg.enabled !== false,
            entries: appEntriesForPanel(msg.entries, msg.coordinate_modes),
            native: msg.scope === "launch_only" || msg.scope === "identity_only",
            presets: Array.isArray(msg.presets) ? msg.presets : [],
            // WP6a (Finding 2): companion's process.platform — gates the
            // add/enumerate UI off win32.
            platform: typeof msg.platform === "string" ? msg.platform : undefined,
          })
          break

        case "apps.updated":
          dispatch({
            type: "SET_APPS_STATE",
            enabled: msg.enabled !== false,
            entries: appEntriesForPanel(Array.isArray(msg.entries) ? msg.entries : [], msg.coordinate_modes),
            platform: typeof msg.platform === "string" ? msg.platform : undefined,
            native: msg.scope === "launch_only" || msg.scope === "identity_only",
          })
          // Only the apps.add response carries warnings — the broadcast copy
          // doesn't, and must NOT clear the follow-up render area (D8).
          if (Array.isArray(msg.warnings)) {
            dispatch({ type: "SET_APPS_WARNINGS", warnings: msg.warnings })
          }
          break

        case "apps.enumerate.result":
          dispatch({
            type: "SET_APPS_CANDIDATES",
            candidates: Array.isArray(msg.candidates) ? msg.candidates : [],
            registrySummary: msg.registry_summary,
          })
          break

        // 坐标 computer-use(WP4)— 任务事件折叠(状态机/P4 懒创建在
        // reduceComputerTaskEvent 纯函数里)、急停 ack、全局坐标开关只读镜像。
        case "computer.task.event":
          if (typeof msg.taskId === "string" && typeof msg.event === "string") {
            dispatch({ type: "COMPUTER_TASK_EVENT", event: msg as ComputerTaskEventView })
          }
          break

        case "acp.session.event":
          if (typeof msg.session_id === "string") {
            dispatch({ type: "ACP_SESSION_EVENT", event: msg })
          }
          break

        case "acp.sessions.list_result":
          dispatch({ type: "ACP_HISTORY_RESULT", message: msg })
          break

        case "acp.session.manual_entry": {
          const action = codingManualEntryAction(msg)
          if (action) dispatch(action)
          break
        }
        case "acp.session.cancel.ack":
          { const action = codingControlAction(msg); if (action) dispatch(action) }
          break

        case "acp.list":
          // Same request-echo trap as thread.list — missing array is a command,
          // not a hydrate (echo must not clear agents / force acpEnabled=false).
          if (!Array.isArray(msg.agents)) break
          dispatch({
            type: "SET_ACP_LIST",
            enabled: msg.enabled === true,
            nativeReview: msg.native_review === true,
            agents: Array.isArray(msg.agents) ? msg.agents : [],
          })
          break

        // B-lite S1: git one-line for CodingAgentPanel context bar (local listener)
        case "coding.git_status":
        case "acp.workspace_status":
          try {
            window.dispatchEvent(
              new CustomEvent("cmspark:coding.git_status", { detail: msg }),
            )
          } catch {
            /* ignore */
          }
          break

        case "code_review.handback.message":
          if (msg.message && msg.thread_id === activeThreadRef.current) dispatch({ type: "ADD_MESSAGE", message: msg.message as any })
          break

        case "acp.handback.message":
          if (
            msg.message &&
            typeof msg.message === "object" &&
            typeof msg.thread_id === "string" &&
            msg.thread_id === activeThreadRef.current
          ) {
            dispatch({ type: "ADD_MESSAGE", message: msg.message as any })
          }
          if (typeof msg.session_id === "string") {
            dispatch({
              type: "ACP_SESSION_EVENT",
              event: {
                session_id: msg.session_id,
                thread_id: msg.thread_id,
                state: "closed",
                execution_phase: msg.execution_phase,
                mode: msg.mode,
                pending_diffs: msg.pending_diffs,
                handback: msg.message?.content,
                output_truncated: msg.output_truncated === true,
              },
            })
          }
          break

        case "acp.apply_diff.result":
        case "acp.apply_diff.denied":
        case "acp.session.prompt.accepted":
        case "acp.session.prompt.denied":
        case "acp.ui_start.accepted":
        case "acp.ui_start.denied":
          // Unassociated legacy response is not today's selected operation.
          // Lifecycle/diff records still arrive through their authenticated session events.
          break

        case "computer.task.abort.ack":
          dispatch({
            type: "COMPUTER_TASK_ABORT_ACK",
            taskId: typeof msg.task_id === "string" ? msg.task_id : "",
            matched: typeof msg.matched === "number" ? msg.matched : 0,
          })
          break

        case "computer.state":
          dispatch({ type: "SET_COMPUTER_COORDINATE_STATE", enabled: msg.coordinateEnabled === true })
          break

        // WP5-I4 实验层:state/progress/license_required → model 切片(无乐观更新,
        // 字段逐个形状校验;license_required 载荷原文进 store,组件渲染不复制)。
        case "computer.model.state":
          dispatch({
            type: "SET_COMPUTER_MODEL_STATE",
            modelState: {
              modelEnabled: msg.modelEnabled === true,
              licenseAccepted: msg.licenseAccepted === true,
              ...(typeof msg.licenseAcceptedAt === "string" ? { licenseAcceptedAt: msg.licenseAcceptedAt } : {}),
              modelLicenseDeclined: msg.modelLicenseDeclined === true,
              modelStatus: typeof msg.modelStatus === "string" ? msg.modelStatus : "error",
              variant: typeof msg.variant === "string" ? msg.variant : "2b",
              ...(typeof msg.modelFamily === "string" ? { modelFamily: msg.modelFamily } : {}),
              ...(typeof msg.resourceTip === "string" ? { resourceTip: msg.resourceTip } : {}),
              ...(typeof msg.downloadGb === "number" ? { downloadGb: msg.downloadGb } : {}),
              ...(typeof msg.minRamGb === "number" ? { minRamGb: msg.minRamGb } : {}),
              ...(typeof msg.minVramGb === "number" ? { minVramGb: msg.minVramGb } : {}),
              ...(Array.isArray(msg.availableVariants) ? { availableVariants: msg.availableVariants.filter((v: unknown) => typeof v === "string") } : {}),
              ...(typeof msg.downloadSource === "string" ? { downloadSource: msg.downloadSource } : {}),
              ...(typeof msg.downloadSourceResolved === "string" ? { downloadSourceResolved: msg.downloadSourceResolved } : {}),
              ...(typeof msg.downloadSourceReason === "string" ? { downloadSourceReason: msg.downloadSourceReason } : {}),
              ...(typeof msg.recommendedVariant === "string" ? { recommendedVariant: msg.recommendedVariant } : {}),
              ...(typeof msg.readinessSummary === "string" ? { readinessSummary: msg.readinessSummary } : {}),
              ...(Array.isArray(msg.nextSteps) ? { nextSteps: msg.nextSteps.filter((s: unknown) => typeof s === "string") } : {}),
              ...(typeof msg.canDownload === "boolean" ? { canDownload: msg.canDownload } : {}),
              ...(typeof msg.canEnable === "boolean" ? { canEnable: msg.canEnable } : {}),
              ...(typeof msg.downloadBlockReason === "string"
                ? { downloadBlockReason: msg.downloadBlockReason }
                : {}),
              ...(typeof msg.enableBlockReason === "string"
                ? { enableBlockReason: msg.enableBlockReason }
                : {}),
              ...(typeof msg.modelRootDir === "string" ? { modelRootDir: msg.modelRootDir } : {}),
              ...(msg.pythonMode === "isolated" || msg.pythonMode === "system"
                ? { pythonMode: msg.pythonMode }
                : {}),
              ...(typeof msg.pythonPath === "string" ? { pythonPath: msg.pythonPath } : {}),
              ...(typeof msg.uvAvailable === "boolean" ? { uvAvailable: msg.uvAvailable } : {}),
              ...(typeof msg.uvPath === "string" ? { uvPath: msg.uvPath } : {}),
              ...(typeof msg.uvInstallHint === "string"
                ? { uvInstallHint: msg.uvInstallHint }
                : {}),
              ...(typeof msg.pythonInstallHint === "string"
                ? { pythonInstallHint: msg.pythonInstallHint }
                : {}),
              ...(typeof msg.basePythonAvailable === "boolean"
                ? { basePythonAvailable: msg.basePythonAvailable }
                : {}),
              ...(typeof msg.pythonResolution === "string"
                ? { pythonResolution: msg.pythonResolution }
                : {}),
              ...(typeof msg.isolatedEnvExists === "boolean"
                ? { isolatedEnvExists: msg.isolatedEnvExists }
                : {}),
              ...(msg.preflight && typeof msg.preflight === "object" ? { preflight: msg.preflight } : {}),
              ...(typeof msg.sizeBytes === "number" ? { sizeBytes: msg.sizeBytes } : {}),
              ...(typeof msg.error === "string" ? { error: msg.error } : {}),
              faults: typeof msg.faults === "number" ? msg.faults : 0,
            },
          })
          break

        case "computer.model.progress":
          dispatch({
            type: "SET_COMPUTER_MODEL_PROGRESS",
            progress: {
              variant: typeof msg.variant === "string" ? msg.variant : "",
              file: typeof msg.file === "string" ? msg.file : "",
              receivedBytes: typeof msg.receivedBytes === "number" ? msg.receivedBytes : 0,
              totalBytes: typeof msg.totalBytes === "number" ? msg.totalBytes : 0,
            },
          })
          break

        case "computer.model.license_required":
          dispatch({
            type: "SET_COMPUTER_MODEL_LICENSE_DOOR",
            door: {
              licenseText: typeof msg.licenseText === "string" ? msg.licenseText : "",
              notice: typeof msg.notice === "string" ? msg.notice : "",
            },
          })
          break

        // Path B M0: voice.model.state/progress → store mirror (no optimistic UI).
        // Persist lastKnown* for disconnect fail-closed (SoT §7 / ADR-023 L13).
        case "voice.model.error": {
          dispatch({ type: "SET_VOICE_MODEL_ERROR", error: boundedVoiceLabel(msg.message, 480) ?? "请核对桌面会议页中的语音模型。" })
          break
        }
        case "voice.model.state": {
          const VOICE_STATUSES = new Set(["ready", "absent", "incomplete", "downloading"])
          const rawModels = msg.models && typeof msg.models === "object" ? msg.models : {}
          const models: Record<
            string,
            { status: "ready" | "absent" | "incomplete" | "downloading"; bytesOnDisk?: number; error?: string }
          > = {}
          for (const [id, entry] of Object.entries(rawModels as Record<string, unknown>)) {
            if (!entry || typeof entry !== "object") continue
            const e = entry as { status?: unknown; bytesOnDisk?: unknown; error?: unknown }
            const status =
              typeof e.status === "string" && VOICE_STATUSES.has(e.status)
                ? (e.status as "ready" | "absent" | "incomplete" | "downloading")
                : "absent"
            models[id] = {
              status,
              ...(typeof e.bytesOnDisk === "number" ? { bytesOnDisk: e.bytesOnDisk } : {}),
              ...(typeof e.error === "string" ? { error: e.error } : {}),
            }
          }
          const binaryRaw = msg.binary && typeof msg.binary === "object" ? msg.binary : {}
          const binaryObj = binaryRaw as { status?: unknown; path?: unknown; message?: unknown }
          const sttEngine =
            msg.sttEngine === "local"
              ? "local"
              : msg.sttEngine === "system"
                ? "system"
                : msg.sttEngine === "external"
                  ? "external"
                  : "browser"
          const externalRaw = msg.external && typeof msg.external === "object" ? msg.external as Record<string, unknown> : null
          const externalLimitNote: VoiceExternalState["limitNote"] =
            externalRaw?.limitNote === "openai-file-cap" || externalRaw?.limitNote === "unprobed-local-default"
              ? externalRaw.limitNote
              : "deepseek-docs"
          const external: VoiceExternalState | undefined = externalRaw
            ? {
                ...(externalRaw.targetIdentity !== undefined ? {
                  targetIdentity: typeof externalRaw.targetIdentity === "string" && /^[0-9a-f]{64}$/.test(externalRaw.targetIdentity)
                    ? externalRaw.targetIdentity : null,
                } : {}),
                style: externalRaw.style === "openai" ? "openai" : "deepseek",
                baseUrl: typeof externalRaw.baseUrl === "string" ? externalRaw.baseUrl : "",
                normalizedUrl: typeof externalRaw.normalizedUrl === "string" ? externalRaw.normalizedUrl : "",
                model: typeof externalRaw.model === "string" ? externalRaw.model : "",
                keyConfigured: externalRaw.keyConfigured === true,
                maxDurationMs: typeof externalRaw.maxDurationMs === "number" ? externalRaw.maxDurationMs : null,
                maxBytes: typeof externalRaw.maxBytes === "number" ? externalRaw.maxBytes : 0,
                requestTimeoutMs: typeof externalRaw.requestTimeoutMs === "number" ? externalRaw.requestTimeoutMs : 180000,
                limitNote: externalLimitNote,
              }
            : undefined
          const localModelId = typeof msg.localModelId === "string" ? msg.localModelId : "medium"
          const hw = msg.hardware as { cpu?: unknown; logicalCores?: unknown; memoryGB?: unknown } | undefined
          const acceleration = parseWhisperAcceleration(msg.acceleration)
          const metalCandidate = parseMetalCandidate(msg.metalCandidate)
          const local = msg.desktopVoice
          const allowed = (name: unknown): name is string => typeof name === "string" && ["small", "medium", "large-v3-turbo"].includes(name)
          const desktopVoice = local && typeof local === "object" ? {
            active: allowed(local.active) ? local.active : null,
            registered: Array.isArray(local.registered) ? local.registered.filter(allowed).slice(0, 3) : [],
            dictation: local.dictation === true,
            refine: local.refine === true,
            preload: ["loading", "ready", "failed"].includes(local.preload) ? local.preload : "idle",
            operation: allowed(local.operation?.modelId) && ["install", "remove", "downloading"].includes(local.operation?.status)
              ? { modelId: local.operation.modelId, status: local.operation.status,
                percent: Number.isInteger(local.operation.percent) ? Math.max(0, Math.min(100, local.operation.percent)) : 0 }
              : undefined,
            session: typeof local.session === "string" && /^v-[a-f0-9]{32}-[a-f0-9]{32}$/.test(local.session) ? local.session : undefined,
          } : undefined
          const modelState = {
            ...(desktopVoice ? { desktopVoice } : {}),
            postprocessFillers: msg.postprocessFillers === true,
            postprocessLowercase: msg.postprocessLowercase === true,
            postprocessStripPunct: msg.postprocessStripPunct === true,
            modelPrewarm: msg.modelPrewarm === true,
            ...(msg.meetingOnDevice === true ? { meetingOnDevice: true } : {}),
            sttEngine: sttEngine as "browser" | "local" | "system" | "external",
            localModelId,
            recommendedModelId:
              typeof msg.recommendedModelId === "string" ? msg.recommendedModelId : "medium",
            ...(hw && typeof hw.cpu === "string" && typeof hw.logicalCores === "number" && typeof hw.memoryGB === "number"
              ? { hardware: { cpu: hw.cpu, logicalCores: hw.logicalCores, memoryGB: hw.memoryGB } } : {}),
            ...(acceleration ? { acceleration } : {}),
            ...(metalCandidate ? { metalCandidate } : {}),
            models,
            binary: {
              status: typeof binaryObj.status === "string" ? binaryObj.status : "not_found",
              ...(typeof binaryObj.path === "string" ? { path: binaryObj.path } : {}),
              ...(typeof binaryObj.message === "string" ? { message: binaryObj.message } : {}),
            },
            diskBudgetMB: typeof msg.diskBudgetMB === "number" ? msg.diskBudgetMB : 4096,
            diskUsedMB: typeof msg.diskUsedMB === "number" ? msg.diskUsedMB : 0,
            ...(typeof msg.whisperRoot === "string" ? { whisperRoot: msg.whisperRoot } : {}),
            ...(typeof msg.autoFallbackToBrowser === "boolean"
              ? { autoFallbackToBrowser: msg.autoFallbackToBrowser }
              : {}),
            ...(typeof msg.modelDownloadEndpoint === "string"
              ? { modelDownloadEndpoint: msg.modelDownloadEndpoint }
              : {}),
            ...(external ? { external } : {}),
          }
          dispatch({ type: "SET_VOICE_MODEL_STATE", modelState })
          if ("lastDownloadError" in msg) {
            const err =
              typeof msg.lastDownloadError === "string" && msg.lastDownloadError.trim()
                ? msg.lastDownloadError.trim()
                : null
            dispatch({ type: "SET_VOICE_MODEL_ERROR", error: err })
          }
          try {
            chrome.storage.local.set({
              lastKnownVoiceEngine: sttEngine,
              lastKnownVoiceModelId: localModelId,
            })
          } catch {
            /* best-effort mirror */
          }
          break
        }

        case "voice.acceleration.execution": {
          const execution = parseWhisperExecution(msg.execution)
          if (execution) dispatch({ type: "SET_VOICE_ACCELERATION_EXECUTION", execution })
          break
        }

        // #259: voice.system.state → store mirror (Windows SAPI probe; read-only).
        case "voice.system.state": {
          const platform = msg.platform === "win32" ? "win32" : "other"
          const helperRaw =
            msg.helper && typeof msg.helper === "object" ? (msg.helper as Record<string, unknown>) : {}
          const helper =
            helperRaw.ok === true
              ? { ok: true as const, pinned: helperRaw.pinned === true }
              : {
                  ok: false as const,
                  reason: typeof helperRaw.reason === "string" ? helperRaw.reason : "unknown",
                  ...(typeof helperRaw.message === "string"
                    ? { message: helperRaw.message }
                    : {}),
                }
          const speechRaw =
            msg.systemSpeech && typeof msg.systemSpeech === "object"
              ? (msg.systemSpeech as Record<string, unknown>)
              : {}
          dispatch({
            type: "SET_VOICE_SYSTEM_STATE",
            systemState: {
              platform,
              helper,
              systemSpeech: {
                available: speechRaw.available === true,
                ...(typeof speechRaw.reason === "string" ? { reason: speechRaw.reason } : {}),
              },
            },
          })
          break
        }

        case "voice.model.progress":
          dispatch({
            type: "SET_VOICE_MODEL_PROGRESS",
            progress: {
              modelId: typeof msg.modelId === "string" ? msg.modelId : "",
              file: typeof msg.file === "string" ? msg.file : "",
              receivedBytes: typeof msg.receivedBytes === "number" ? msg.receivedBytes : 0,
              totalBytes: typeof msg.totalBytes === "number" ? msg.totalBytes : 0,
            },
          })
          break

        case "voice.binary.progress": {
          const progress = parseVoiceBinaryProgress(msg)
          if (progress) dispatch({ type: "SET_VOICE_BINARY_PROGRESS", progress })
          break
        }

        case "voice.binary.download.result": {
          const backend = parseVoiceBinaryBackend(msg.backend)
          if (msg.ok === true && backend && (msg.status === "started" || msg.status === "already-running")) {
            if (msg.status === "started") dispatch({ type: "SET_VOICE_BINARY_ERROR", error: null })
            dispatch({ type: "SET_VOICE_BINARY_PROGRESS", progress: { backend } })
          }
          break
        }

        case "voice.binary.cancel.result": {
          const backend = parseVoiceBinaryBackend(msg.backend)
          if (msg.ok !== true || !backend) break
          if (msg.status === "cancelling") {
            dispatch({ type: "SET_VOICE_BINARY_PROGRESS", progress: { backend, phase: "cancelling" } })
          } else if (msg.status === "not-running") {
            dispatch({ type: "CLEAR_VOICE_BINARY_PROGRESS", backend })
            chrome.runtime.sendMessage({ type: "voice.model.get_state", source: "settings" })
          }
          break
        }

        case "mcp.server.status_changed": {
          const server = msg.server
          if (server && server.name) {
            dispatch({ type: "UPDATE_MCP_SERVER_STATUS", server })
          }
          break
        }

        case "mcp.tool_call_started":
        case "mcp.tool_call_finished":
          // Best-effort UI hint — no store change required; could log to console.
          // Future enhancement: surface as a transient toast.
          break

        case "knowledge.list":
          if (!Array.isArray(msg.docs)) break
          // #274: folders ride the knowledge.list frame (absent on summoner /
          // older companions — the store keeps the previous value then).
          // #273 Wave B: distribution 同帧（panel-only；summoner/overlay 剥）。
          dispatch({
            type: "SET_KNOWLEDGE_DOCS",
            docs: msg.docs,
            folders: Array.isArray(msg.folders) ? msg.folders : undefined,
            distribution:
              msg.distribution && typeof msg.distribution === "object" && Array.isArray(msg.distribution.groups)
                ? msg.distribution
                : undefined,
          })
          break

        case "knowledge.doc":
          if (msg.doc && typeof msg.doc === "object") {
            dispatch({ type: "SET_KNOWLEDGE_VIEWER", doc: msg.doc })
          }
          break

        case "knowledge.updated":
          chrome.runtime.sendMessage({ type: "knowledge.list" })
          dispatch({
            type: "SET_KNOWLEDGE_IMPORT_STATUS",
            status: { ok: true, message: "已保存" },
          })
          break

        case "knowledge.exported": {
          const { content, filename } = msg
          if (typeof content === "string") {
            const blob = new Blob([new TextEncoder().encode(content)], { type: "text/markdown" })
            const url = URL.createObjectURL(blob)
            const a = document.createElement("a")
            a.href = url
            a.download = typeof filename === "string" && filename ? filename : "knowledge.md"
            a.click()
            URL.revokeObjectURL(url)
          }
          break
        }

        case "knowledge.preview":
          dispatch({
            type: "SET_KNOWLEDGE_PREVIEW",
            // #270: companion echoes the request id; the store applies this only
            // while the id is still pending (#271 late-reply guard).
            replyId: typeof msg.id === "string" && msg.id ? msg.id : undefined,
            preview: knowledgePreviewFromMessage(msg),
          })
          break

        case "knowledge.preview_suggested":
          // #272 Phase 2: async LLM draft (or its failure) for the preview modal.
          // The store correlates msg.id against the pending extract id.
          dispatch({
            type: "SET_KNOWLEDGE_PREVIEW_SUGGESTED",
            replyId: typeof msg.id === "string" && msg.id ? msg.id : undefined,
            suggested: sanitizeKnowledgeSuggestion(msg.suggested) || undefined,
            extractError: typeof msg.extract_error === "string" && msg.extract_error ? msg.extract_error : undefined,
          })
          break

        case "knowledge.suggest":
          // #272 reader-side 建议说明/标签 reply (draft only; saving goes
          // through the existing knowledge.update path in the reader sheet).
          dispatch({
            type: "SET_KNOWLEDGE_SUGGEST",
            docId: typeof msg.id === "string" ? msg.id : "",
            status: sanitizeKnowledgeSuggestion(msg.suggested) ? "ok" : "error",
            suggested: sanitizeKnowledgeSuggestion(msg.suggested) || undefined,
            error:
              typeof msg.extract_error === "string" && msg.extract_error
                ? msg.extract_error
                : sanitizeKnowledgeSuggestion(msg.suggested)
                  ? undefined
                  : "解读不可用",
          })
          break

        case "knowledge.folder_suggest":
          // #274: 文件夹「建议说明」草稿 reply — 不落盘，保存走 folder_update。
          dispatch({
            type: "SET_KNOWLEDGE_FOLDER_SUGGEST",
            path: typeof msg.path === "string" ? msg.path : "",
            bucket: msg.bucket === "sites" ? "sites" : "global",
            status: msg.suggested && typeof msg.suggested.description === "string" ? "ok" : "error",
            description:
              msg.suggested && typeof msg.suggested.description === "string"
                ? msg.suggested.description
                : undefined,
            error:
              typeof msg.extract_error === "string" && msg.extract_error
                ? msg.extract_error
                : msg.suggested
                  ? undefined
                  : "解读不可用",
          })
          break

        case "knowledge.import_local_file_result": {
          if (msg.error === "cancelled") {
            dispatch({ type: "CLEAR_KNOWLEDGE_PREVIEW", replyId: msg.id })
            dispatch({ type: "SET_KNOWLEDGE_IMPORT_STATUS", status: { ok: false, message: "已取消选择文件" } })
            break
          }
          dispatch({
            type: "SET_KNOWLEDGE_IMPORT_STATUS",
            status: { ok: false, message: `导入失败：${msg.error || "未知错误"}` },
          })
          break
        }

        case "knowledge.import_directory_result": {
          if (msg.error) {
            const message = msg.error === "cancelled" ? "已取消选择文件夹" : `导入失败：${msg.error}`
            dispatch({ type: "SET_KNOWLEDGE_IMPORT_STATUS", status: { ok: false, message } })
            break
          }
          // Update the docs list regardless — even on partial failure, any
          // successfully imported notes should appear in the UI immediately.
          // #273 Wave B（Gate9 r2 grok N1）: distribution 同帧透传——批量导入后
          // chips 不停在旧快照（frame 缺席 = 保留现值，与 knowledge.list 同策略）。
          dispatch({
            type: "SET_KNOWLEDGE_DOCS",
            docs: msg.docs || [],
            folders: Array.isArray(msg.folders) ? msg.folders : undefined,
            distribution:
              msg.distribution && typeof msg.distribution === "object" && Array.isArray(msg.distribution.groups)
                ? msg.distribution
                : undefined,
          })

          const pieces: string[] = [`✓ 导入 ${msg.imported} 篇`]
          if (msg.skippedOversize > 0) pieces.push(`跳过 ${msg.skippedOversize} 个 >10MB`)
          if (msg.skippedUnsupported > 0) pieces.push(`跳过 ${msg.skippedUnsupported} 个不支持格式`)
          if (msg.skippedDuplicate > 0) pieces.push(`跳过重复 ${msg.skippedDuplicate} 篇`)
          if (msg.failed > 0) pieces.push(`失败 ${msg.failed}`)
          // #274: 第 4 级被拍扁到第 3 级时如实告知（不丢文件）。
          if (msg.flattenedDepth > 0) pieces.push(`${msg.flattenedDepth} 篇原目录超过 3 层，已并入第 3 层`)
          // #274 MAJOR-5: 单层 50 满了的文件夹，文档上拍一层并计数告知。
          if (msg.layerOverflow > 0) pieces.push(`${msg.layerOverflow} 篇因目标文件夹已满（单层 50）上提到上一层`)
          if (msg.truncated) pieces.push(msg.native_limit ? "达到本机扫描容量上限，部分文档未读取" : `(已达 ${msg.maxFiles} 上限)`)
          if (msg.folderMetaDropped > 0) pieces.push(`跳过 ${msg.folderMetaDropped} 项无效目录信息`)
          // #272 §3.3: directory import runs 0 LLM extractions — say so and
          // point at the manual per-doc escape hatch.
          if (msg.imported > 0) pieces.push("未自动解读。打开文档可点『建议说明/标签』。")

          dispatch({
            type: "SET_KNOWLEDGE_IMPORT_STATUS",
            status: { ok: msg.imported > 0, message: pieces.join(" · ") },
          })
          break
        }

        case "knowledge.import_rejected": {
          // #293: the server-side exact-dup gate refused the import (no force).
          // Nothing landed on disk — surface which existing doc blocks it.
          const dupTitle =
            msg.duplicate_of && typeof msg.duplicate_of === "object" && typeof msg.duplicate_of.title === "string"
              ? msg.duplicate_of.title
              : ""
          dispatch({
            type: "SET_KNOWLEDGE_IMPORT_STATUS",
            status: {
              ok: false,
              message: dupTitle
                ? `${KNOWLEDGE_DUPLICATE_CONFIRM_PREFIX}${dupTitle}${KNOWLEDGE_DUPLICATE_CONFIRM_SUFFIX}${KNOWLEDGE_IMPORT_REJECTED_TAIL}`
                : `${KNOWLEDGE_DUPLICATE_CONFIRM_PREFIX}？${KNOWLEDGE_DUPLICATE_CONFIRM_SUFFIX}${KNOWLEDGE_IMPORT_REJECTED_TAIL}`,
            },
          })
          break
        }

        case "skill.exported": {
          const { content, format, skill_name } = msg
          if (content) {
            const mimeType = format === "zip" ? "application/zip" : "text/markdown"
            const ext = format === "zip" ? ".zip" : ".md"
            // Decode: zip is base64, markdown is plain text
            const isBase64 = format === "zip"
            const bytes = isBase64
              ? Uint8Array.from(atob(content), c => c.charCodeAt(0))
              : new TextEncoder().encode(content)
            const blob = new Blob([bytes], { type: mimeType })
            const url = URL.createObjectURL(blob)
            const a = document.createElement("a")
            a.href = url
            a.download = `${skill_name}${ext}`
            a.click()
            URL.revokeObjectURL(url)
          }
          break
        }

        case "thread.exported_obsidian": {
          if (msg.native === true) break // The requesting document already owns its response.
          downloadMarkdown(msg)
          // P3: a pending summary export just resolved (download or not) — clear its spinner.
          dispatch({ type: "SET_SUMMARIZING_THREAD", threadId: null })
          break
        }

        case "obsidian.vault_folder_picked": {
          // Native folder-picker result from the companion. Adopt the path (config binds to
          // the input); clear the spinner. A cancel is silent; a real error is surfaced.
          if (msg.path) {
            dispatch({ type: "EDIT_SETTINGS_DRAFT", config: { obsidian_vault_path: msg.path } })
            dispatch({ type: "SET_VAULT_PICKER", picking: false, error: null })
          } else if (msg.error === "cancelled") {
            dispatch({ type: "SET_VAULT_PICKER", picking: false, error: null })
          } else {
            dispatch({ type: "SET_VAULT_PICKER", picking: false, error: msg.error || "选择失败" })
          }
          break
        }

        case "obsidian.profile_ready": {
          const profile = msg.profile
          if (profile) {
            // Summarize what was learned: notes sampled + (P2) vault index size + template count.
            const parts = [`分析了 ${msg.files_sampled ?? profile.files_sampled ?? "?"} 篇笔记`]
            if (msg.index_count != null) parts.push(`索引 ${msg.index_count} 篇`)
            if (msg.template_count != null && msg.template_count > 0) parts.push(`模板 ${msg.template_count} 个`)
            dispatch({
              type: "SET_OBSIDIAN_PROFILE_STATUS",
              status: { ok: true, message: `✓ 笔记库档案已更新（${parts.join(" · ")}）` },
            })
          } else {
            dispatch({
              type: "SET_OBSIDIAN_PROFILE_STATUS",
              status: { ok: false, message: msg.reason || "未识别到笔记库结构化约定" },
            })
          }
          break
        }

        case "skill.imported":
        case "skill.deleted":
          chrome.runtime.sendMessage({ type: "skill.list" })
          break

        case "knowledge.imported":
        case "knowledge.deleted":
          chrome.runtime.sendMessage({ type: "knowledge.list" })
          break

        case "file.upload_status": {
          const label = typeof msg.message === "string" && msg.message ? msg.message
            : msg.phase === "vision" ? "正在分析文档内嵌图片…"
            : msg.phase === "chat" ? "文档已解析，模型思考中…" : "正在解析文档…"
          const requestId =
            (typeof msg.id === "string" && msg.id) ||
            (typeof msg.client_message_id === "string" && msg.client_message_id) ||
            undefined
          const uploadId = typeof msg.upload_id === "string" && msg.upload_id ? msg.upload_id : undefined
          stream({
            type: "file.upload_status",
            label,
            ...(requestId ? { requestId } : {}),
            ...(uploadId ? { uploadId } : {}),
          })
          break
        }

        case "file.upload_error": {
          const raw = typeof msg.error === "string" ? msg.error : "文件上传失败"
          const requestId =
            (typeof msg.id === "string" && msg.id) ||
            (typeof msg.client_message_id === "string" && msg.client_message_id) ||
            undefined
          const uploadId = typeof msg.upload_id === "string" && msg.upload_id ? msg.upload_id : undefined
          // Immediately cancel a matching in-flight multipart upload loop in this view
          // so rejected parts stop transmitting and never trigger repeated errors (`R37-P2-02`).
          if (threadId && (uploadId || requestId)) {
            window.dispatchEvent(
              new CustomEvent("cmspark:abort-thread-upload", {
                detail: {
                  threadId,
                  ...(uploadId ? { uploadId } : {}),
                  ...(requestId ? { requestId } : {}),
                },
              }),
            )
          }
          // Deterministic correlated message ID so repeated refusals for the same
          // upload deduplicate to a single transcript row (`R37-P2-02`).
          const corrKey = uploadId || requestId
          const errId = corrKey
            ? `${threadId || "file"}_upload_err_${corrKey}`
            : `${threadId || "file"}_upload_err_${Date.now()}`
          stream({
            type: "file.upload_error",
            ...(requestId ? { requestId } : {}),
            ...(uploadId ? { uploadId } : {}),
            message: {
              id: errId, thread_id: threadId, role: "assistant",
              content: `❌ ${raw}`, local_only: true, created_at: new Date().toISOString(),
            },
          })
          break
        }

        case "file.uploaded": {
          const requestId =
            (typeof msg.id === "string" && msg.id) ||
            (typeof msg.client_message_id === "string" && msg.client_message_id) ||
            undefined
          const uploadId = typeof msg.upload_id === "string" && msg.upload_id ? msg.upload_id : undefined
          stream({
            type: "file.uploaded",
            ...(requestId ? { requestId } : {}),
            ...(uploadId ? { uploadId } : {}),
          })
          break
        }

        case "overlay.shell.accepted":
          // Silent ack — request accepted, not opened. Spawn failure toasts via error.
          break

        case "error": {
          if (msg.family === "native.chat" || msg.family === "native.cruise" || isNativeChatTestId(msg.id)) break
          if (msg.request_type === "thread.fork") {
            if (typeof msg.operation_id === "string" && msg.operation_id) {
              dispatch({ type: "FAIL_THREAD_FORK", operationId: msg.operation_id, message: {
                id: `error_${msg.operation_id}`, thread_id: "", role: "assistant",
                content: msg.error || "无法创建分支", local_only: true, created_at: new Date().toISOString(),
              } })
            } else {
              // ID-less `thread.fork` rejections (e.g. OVERLAY_STANDBY / legacy v1)
              // MUST NOT fall through to generic `stream({ type: "error" })` and clear
              // live conversation streaming or busy ownership (`R39-P1-06`).
              const standby = overlayStandbyFromError(msg)
              if (standby.standby && threadId) {
                dispatch({
                  type: "APPLY_COMPOSER_LEASE",
                  threadId,
                  holder: msg.data?.holder === "panel" ? "panel" : "overlay",
                })
              }
              window.dispatchEvent(new CustomEvent("cmspark:toast", {
                detail: standby.standby
                  ? standby.label
                  : typeof msg.error === "string" && msg.error
                    ? msg.error
                    : "无法创建分支",
              }))
            }
            break
          }
          // The handler may throw before or after persistence: the receipt is
          // UNKNOWN, and it must not be appended to an unrelated chat.
          if (isSettingsSaveError(msg)) {
            const saveError = (msg as unknown as { error?: unknown }).error
            dispatch({ type: "SETTINGS_SAVE_UNKNOWN", id: msg.id, error: typeof saveError === "string" ? saveError : undefined })
            break
          }
          if (msg.family === "acp" && msg.request_type === "acp.sessions.list") {
            dispatch({ type: "ACP_HISTORY_RESULT", message: { type: "acp.sessions.list_result",
              thread_id: msg.thread_id, request_id: msg.request_id, status: "unavailable", rows: [] } })
            break
          }
          // BoardPanel consumes correlated Hint results (also legacy typed errors).
          if (msg.family === "pack" && typeof msg.request_type === "string" && msg.request_type.startsWith("pack.")) break
          // Board and proposal errors are handled by their own correlated views.
          // Falling through here would end a different, still-streaming chat.
          if (isBoardHintReply(msg) || ["board.get", "board.stop", "board.next", "board.release",
            "fleet.suggest.decide", "fleet.suggest.status"].includes(msg.request_type) ||
            typeof msg.id === "string" && /^(fleet-read|fleet-decide):/.test(msg.id)) break
          // Non-conversation management / sidebar / resource verbs MUST NEVER
          // terminate active conversation or upload busy state (`R35-P1-05`, `R36-P1-07`, `R37-P1-05`).
          if (isManagedThreadMutationReply(msg)) break
          const overlayCode = typeof msg.error_code === "string" ? msg.error_code : ""
          const overlayErr = typeof msg.error === "string" ? msg.error : ""
          if (
            overlayCode.startsWith("OVERLAY_SHELL_") ||
            overlayCode === "OVERLAY_SHELL_ACL" ||
            /OVERLAY_SHELL_ORIGIN|OVERLAY_SHELL_UNAVAILABLE|OVERLAY_SHELL_ACL/.test(overlayErr)
          ) {
            window.dispatchEvent(new CustomEvent("cmspark:toast", { detail: "无法弹出对话框" }))
            break
          }
          // #274 Gate8 M-6: folder verb rejections (family:"knowledge_folder")
          // land in the knowledge status line — never silently swallowed.
          if (msg.family === "knowledge_folder") {
            dispatch({
              type: "SET_KNOWLEDGE_IMPORT_STATUS",
              status: { ok: false, message: typeof msg.error === "string" && msg.error ? msg.error : "文件夹操作失败" },
            })
            break
          }
          // #270: route companion preview failures into the import modal. Id-ful
          // frames are correlated against the pending request by the store;
          // id-less frames (older companion) fall back to text matching, now
          // including companion's Chinese parse errors (文件解析失败, Office 文件,
          // 不支持的文件类型).
          const knowledgePreviewErr = knowledgePreviewErrorText(msg)
          if (knowledgePreviewErr) {
            dispatch({
              type: "SET_KNOWLEDGE_PREVIEW",
              replyId: typeof msg.id === "string" && msg.id ? msg.id : undefined,
              preview: { preview: `预览失败：${knowledgePreviewErr}` },
            })
          }
          // WP5-I4: computer.model.* 错误(family:"computer.model")→ 设置页实验区
          // 错误位;判定先于 apps(family 无歧义,code 回退集含共享 BIOMETRIC_DENIED)。
          if (isComputerModelErrorMessage(msg)) {
            dispatch({ type: "SET_COMPUTER_MODEL_ERROR", error: msg.error || "Unknown computer.model error" })
            break
          }
          // Path B M0: voice.model.* 错误(family:"voice.model")→ 设置页语音区错误位。
          if (msg && typeof msg === "object" && msg.family === "voice.model") {
            if (msg.code === "BINARY_DOWNLOAD_FAILED" || msg.error_code === "BINARY_DOWNLOAD_FAILED") {
              const backend = parseVoiceBinaryBackend(msg.backend)
              if (backend) dispatch({
                type: "SET_VOICE_BINARY_ERROR",
                error: { backend, message: boundedVoiceLabel(msg.error, 720) ?? "本机组件下载失败。" },
              })
              break
            }
            dispatch({
              type: "SET_VOICE_MODEL_ERROR",
              error: typeof msg.error === "string" && msg.error ? msg.error : "Unknown voice.model error",
              owner: typeof msg.id === "string" && msg.id ? msg.id : null,
            })
            break
          }
          // ACP / coding agent panel — surface in processingStatus (panel rollback/start UX).
          // Must break before generic path that nulls processingStatus (Pi dual R1).
          if (
            msg.family === "acp" ||
            (typeof msg.error === "string" &&
              (/^acp[:.]|acp:\s|编程助手|cloud_disclosure|feature disabled/i.test(msg.error) ||
                /\bacp\b/i.test(msg.error) && /disabled|未启用|disclosure/i.test(msg.error)))
          ) {
            const manualEntryAction = codingManualEntryAction(msg)
            if (manualEntryAction) { dispatch(manualEntryAction); break }
            const controlAction = codingControlAction(msg)
            if (controlAction) { dispatch(controlAction); break }
            // A legacy ACP error without private request correlation must not
            // overwrite a new view/global status after same-thread selection ABA.
            break
          }
          // App tab (WP4, routing hardened in WP6a): apps.* failures
          // (biometric cancel, policy cap, add-flow validation, …) render in
          // the panel's error area instead of the chat stream — the user is
          // acting in the panel, not chatting. Routed by family:"apps" with
          // the legacy code set as fallback (isAppsErrorMessage).
          if (isAppsErrorMessage(msg)) {
            dispatch({ type: "SET_APPS_ERROR", error: msg.error || "Unknown apps error" })
            break
          }
          // ADR-019: user_env.* failures stay in Settings Secrets section (not chat).
          if (isUserEnvErrorMessage(msg)) {
            const code = typeof msg.error_code === "string" ? msg.error_code
              : typeof msg.code === "string" ? msg.code
              : undefined
            dispatch({
              type: "SET_USER_ENV_ERROR",
              error: mapUserEnvError(code, typeof msg.error === "string" ? msg.error : null),
            })
            break
          }
          const historyFailure = threadHistoryFailure(msg)
          if (historyFailure) {
            const requestId = typeof msg.id === "string" && historySelectThreadId(msg.id) === historyFailure.threadId ? msg.id : undefined
            dispatch({ type: "HYDRATE_FAILED", ...historyFailure, ...(requestId ? { requestId } : {}) })
            if (historyFailure.uncorrelated) {
              window.dispatchEvent(new CustomEvent("cmspark:toast", { detail: `找不到对话 ${historyFailure.threadId}` }))
            }
            break
          }
          // After every specialized panel handler has consumed its own error, route ALL
          // remaining identifiable non-conversation verbs (e.g. `knowledge.get`,
          // `thread.generate_title`, `mcp.*`, `skill.*`, `project.*`, `obsidian.*`,
          // `task_loop.*`) away from conversation termination by default (`R37-P1-05`).
          if (isNonChatManagementErrorVerb(msg.request_type)) {
            if (msg.request_type === "thread.export_obsidian") {
              dispatch({ type: "SET_SUMMARIZING_THREAD", threadId: null })
            }
            const detail =
              msg.error === "thread_busy"
                ? "当前会话正在处理中，请稍后再操作"
                : typeof msg.error === "string" && msg.error
                  ? msg.error
                  : "操作暂时无法完成"
            window.dispatchEvent(new CustomEvent("cmspark:toast", { detail }))
            break
          }
          const genericReqId =
            (typeof msg.id === "string" && msg.id) ||
            (typeof msg.request_id === "string" && msg.request_id) ||
            undefined
          stream({ type: "error", message: {
            id: `error_${Date.now()}`, thread_id: threadId, role: "assistant",
            content: msg.error === "no_active_run"
              ? "上一轮已结束，这条消息未发送。请切换到其他对话，再切回来重新发送。"
              : `❌ ${msg.error || "Unknown error"}`,
            local_only: true,
            created_at: new Date().toISOString(),
          }, ...(genericReqId ? { requestId: genericReqId } : {}) })
          break
        }

        case "history.result":
          dispatch({
            type: "SET_OPERATIONS",
            operations: Array.isArray(msg.operations) ? msg.operations : [],
            read: readStateFromMessage(msg),
          })
          break

        case "history.exported":
          // #944: 时间范围导出回执只交给等待中的导出；没有等待者时不做任何状态变更。
          deliverHistoryRangeExport(msg)
          break

        case "history.failure_events":
          // #944: 单事件导出与列表刷新共用同一个回执；先交给等待中的导出，其余当列表。
          if (deliverHistoryExport(msg)) break
          dispatch({
            type: "SET_FAILURE_EVENTS",
            events: Array.isArray(msg.events) ? msg.events : [],
            read: readStateFromMessage(msg),
          })
          break

        case "connected": {
          dispatch({ type: "SET_CONNECTION", state: "connected" })
          requestInitialData()
          break
        }
      }
      } catch {
        /* never break SW/UI response path for concurrent pages */
      }
      return false
    }
    chrome.runtime.onMessage.addListener(messageListener)
    // The broadcast contains no challenge or destination. Only an owned
    // workspace may fetch the current browser reviews, including on reopen.
    const stopReviews = ["/sidepanel.html", "/tabs/workspace.html"].includes(window.location?.pathname)
      ? observeCockpit(dispatch, "workspace") : undefined

    // Poll connection status from background
    const pollStatus = () => {
      chrome.runtime.sendMessage({ type: "getStatus" }, (response) => {
        if (chrome.runtime.lastError) return
        if (response) {
          if (response.connectionState !== "connected") clearCodingOperationFeedback()
          dispatch({ type: "SET_CONNECTION", state: response.connectionState })
          if (response.connectionState !== "connected" || !workspaceHintsRef.current.view()) {
            workspaceHintsRef.current.observe({ type: "thread.mutation.connection", state: response.connectionState })
            dispatch({ type: "SET_WORKSPACE_HINTS", view: workspaceHintsRef.current.view() })
          }
          if (response.connectionState === "connected") {
            requestInitialData()
          } else {
            initializedRef.current = false
          }
        }
      })
    }

    pollStatus()
    const interval = setInterval(pollStatus, 3000)

    // Refresh thread list when sidepanel becomes visible again
    const handleVisibilityChange = () => {
      if (document.visibilityState === "visible") {
        chrome.runtime.sendMessage({ type: "thread.list" })
      }
    }
    document.addEventListener("visibilitychange", handleVisibilityChange)

    // Long-lived port connection to keep the service worker alive while sidepanel is open
    const port = chrome.runtime.connect({ name: "cmspark-sidepanel" })

    return () => {
      chrome.storage.onChanged?.removeListener(syncLanguage)
      panelMounted = false
      chrome.storage.onChanged?.removeListener(onPopupSettings)
      clearCodingOperationFeedback()
      clearInterval(interval)
      chrome.runtime.onMessage.removeListener(messageListener)
      stopReviews?.()
      document.removeEventListener("visibilitychange", handleVisibilityChange)
      port.disconnect()
    }
  }, [dispatch])

  const send = (msg: object) => {
    chrome.runtime.sendMessage(msg)
  }

  return {
    connectionState: state.connectionState,
    send,
  }
}
