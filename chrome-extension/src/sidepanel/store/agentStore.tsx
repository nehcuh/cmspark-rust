import { isTempUserMessageId } from "../../utils/temp-message-id"
import { ackComposerRestores, enqueueComposerRestore, enqueuePendingThreadNotice, hasAnyRemainingBusy, reduceThreadStream, removeMessageFromStore, retireRunningTools, setThreadBusy, settleComposerRestores, updateToolCallInStore, withoutRunTerminal, type ThreadStreamEvent } from "./conversation-stream"
import { addTranscriptMessage, mergeHydratedMessages, mergeMessageProvenance } from "./transcript"
export { isTempUserMessageId, mergeHydratedMessages }

import { historySelectThreadId } from "../../utils/thread-history"
import { cacheThreadMessages, removeThreads, selectThread, updateThreadList, upsertThread } from "./thread-selection"
export { MESSAGES_BY_THREAD_LRU } from "./thread-selection"
import type { WorkspaceHintView } from "../coding-handoff/workspace-hints"
import { VOICE_DEFAULT_LANG, type ChatDictationLanguage } from "../voice/detect"
import { registrySummaryFromMessage, type RegistryDiscoverySummary } from "../utils/apps-discovery"
// Global state store for the agent

import { createContext, useContext, useReducer, type ReactNode, type Dispatch } from "react"
import type { ConnectionState, Thread, Message, SkillMeta, OperationRecord, FailureEvent, HistoryReadState, LLMConfig, SendShortcut, SecurityConfirmationRequest, LogEntry, KnowledgeMeta, KnowledgeDocView, KnowledgeFolderMeta, KnowledgeDistribution, SkillSelectionMode, SecurityAuditEntry, McpServerMeta, McpSelectionMode, AppEntry, AppPresetStatus, AppEnumerateCandidate, AppAddWarning, ComputerTaskEventView, ComputerTaskState, ComputerModelState, ComputerModelProgress, ComputerModelLicenseDoor, VoiceBinaryError, VoiceBinaryProgress, VoiceModelState, VoiceModelProgress, VoiceSystemState, VoiceWhisperExecution, CapabilityLevel, FleetSnapshot, UserEnvPublic, LoopStatusView } from "../types"
import { reduceComputerTaskEvent } from "../utils/computer-utils"
import { fleetSelectionRevision, offlineFleetProgress, type OfflineFleet } from "../utils/fleet-progress"
import type { KnowledgeDraftSuggestion } from "../utils/knowledge-preview"
import { normalizeDocumentWarning } from "../utils/document-warning"
import { acknowledgeSettingsSubmission, compareSettingsRevisions, createSettingsDraft, editSettingsDraft, receiveSettingsSnapshot, resolveSettingsConflict, type SettingsDraft, type SettingsSubmission } from "../utils/settings-draft"
import { isImmediateSaveInFlight } from "../utils/settings-save-guard"
import { pruneCodingSessionCache, codingSessionMembership } from "../utils/coding-session-cache"
import { nativeWorkspace, parseCodingHistory, type CodingHistory } from "../coding-handoff/history"
import { disconnectTurns, readNativeTurn, reconcileTurns, type NativeTurn } from "../coding-handoff/native-turn"
import { attachNewTask, editCodingDrafts, disconnectDrafts, pendingDraft, reattachDraft, reconcileDrafts, restoreCodingDrafts, type CodingDrafts, type DraftAction } from "../coding-handoff/drafts"
import type { ConversationFontSize } from "../utils/conversation-font"
import type { NativeCruise } from "../utils/native-cruise"
import type { NativeChatState } from "../utils/native-chat"
import type { RestorableThreadRef } from "../utils/draft-provenance"

/** S20: Side Panel composer is read-only while overlay holds the lease. */
export type OverlayStandbyFromError = { standby: boolean; label: string }

export function overlayStandbyLabel(holder?: unknown): string {
  return holder === "panel"
    ? "这边暂时打不了字，正在侧栏里说"
    : "这边暂时打不了字，正在召唤器里说"
}

/** Parse chat.error payload for overlay composer standby (P0 dual-open). */
export function overlayStandbyFromError(msg: {
  error?: unknown
  data?: { error_code?: unknown; holder?: unknown } | null
} | null | undefined): OverlayStandbyFromError {
  if (!msg || typeof msg !== "object") return { standby: false, label: "" }
  const code = typeof msg.data?.error_code === "string" ? msg.data.error_code : ""
  const error = typeof msg.error === "string" ? msg.error : ""
  if (code !== "OVERLAY_STANDBY" && !error.startsWith("OVERLAY_STANDBY")) {
    return { standby: false, label: "" }
  }
  return { standby: true, label: overlayStandbyLabel(msg.data?.holder) }
}

/** Live ACP coding handoff session (Composition). */
export type CodingSessionState = {
  nativeTurn?: NativeTurn
  stopAccepted?: boolean
  sessionId: string
  threadId: string
  agentId: string
  displayName?: string
  state: string
  executionPhase?: "preparing" | "running" | "closing" | "released"
  operationError?: string
  progressTail?: string
  handback?: string
  error?: string
  goal?: string
  workspaceRoot?: string
  partial?: boolean
  updatedAt: number
  mode?: string
  hasPendingDiff?: boolean
  transport?: "acp" | "cli" | string
  manualEntrySupported?: boolean
  timeline?: Array<{
    id?: string
    kind?: string
    label?: string
    detail?: string
    path?: string
    status?: string
    at?: string
  }>
  /** Mode C propose-time snapshot from companion (authoritative) */
  openLocalTerminal?: boolean
  /** Mode C host terminal outcome (`embed_intent` = intent recorded, nothing spawned yet). */
  localTerminal?: "pending" | "opened" | "opened_l0" | "failed" | "skipped" | "embed_intent" | string
  terminalCommandLine?: string
  terminalCommandExpiresAt?: number
  /** Client terminal marker: late events cannot recreate discarded rich data. */
  cacheCompacted?: boolean
  cancelConfirmed?: boolean
  controlError?: string
  stopPending?: boolean
  outputTruncated?: boolean
  cancelled?: boolean
}

export type CodingSessionEvent = {
  type?: string
  acp_phase?: string
  process_retained?: boolean
  can_follow_up?: boolean
  submission_id?: string
  retained_submission_id?: string
  turn_outcome?: "completed" | "failed" | "stopped" | "rejected" | "unknown"
  session_id?: string
  thread_id?: string
  agent_id?: string
  state?: string
  execution_phase?: CodingSessionState["executionPhase"]
  progress_tail?: string
  handback?: string
  error?: string
  goal?: string
  workspace_root?: string
  display_name?: string
  partial?: boolean
  mode?: string
  pending_diffs?: unknown[]
  manual_entry_supported?: boolean
  transport?: string
  timeline?: CodingSessionState["timeline"]
  open_local_terminal?: boolean
  local_terminal?: string
  terminal_command_line?: string
  terminal_command_expires_at?: number
  output_truncated?: boolean
}

/** Current conversation only; background sessions remain cached for return navigation. */
export function selectCodingSession(
  state: Pick<AgentState, "activeThreadId" | "codingSessionsById" | "codingSessionIdByThread">,
  threadId: string | null = state.activeThreadId,
): CodingSessionState | null {
  if (!threadId) return null
  const id = state.codingSessionIdByThread[threadId]
  const session = id ? state.codingSessionsById[id] : undefined
  return session?.threadId === threadId ? session : null
}

/** One bounded notice for the currently selected owner's operation, including retired rows. */
export function selectCodingOperationError(
  state: Pick<AgentState, "activeThreadId" | "codingSessionIdByThread" | "codingOperationError">,
  session: CodingSessionState | null,
): string | undefined {
  const notice = state.codingOperationError
  if (!session || session.threadId !== state.activeThreadId || state.codingSessionIdByThread[session.threadId] !== session.sessionId) return undefined
  return notice && session.threadId === state.activeThreadId &&
    state.codingSessionIdByThread[session.threadId] === session.sessionId &&
    notice.threadId === session.threadId && notice.sessionId === session.sessionId ? notice.error
    : session.operationError ? `回执关联未知：${session.operationError}` : undefined
}

export function selectCodingManualEntry(
  state: Pick<AgentState, "activeThreadId" | "codingSessionIdByThread" | "codingManualEntry">,
  session: CodingSessionState | null,
): AgentState["codingManualEntry"] {
  const entry = state.codingManualEntry
  return session && entry && session.threadId === state.activeThreadId &&
    state.codingSessionIdByThread[session.threadId] === session.sessionId &&
    entry.threadId === session.threadId && entry.sessionId === session.sessionId ? entry : null
}

/** A delayed click must never act on a session that belongs to another conversation. */
export function codingSessionBelongsToThread(session: CodingSessionState | null, threadId: string | null): boolean {
  return !!session && !!threadId && session.threadId === threadId
}

export type AcpAgentInfo = {
  id: string
  display_name: string
  enabled: boolean
  profile: string
  command: string
  source?: "config" | "discovered"
}

/** One immediate settings write. A second click waits until this one leaves sending/accepted. */
export type ImmediateSave = {
  id: string
  baseRevision: string
  patch: Partial<LLMConfig>
  status: "sending" | "accepted" | "unknown" | "confirmed"
  matchedRevision: string | null
  conflict: boolean
  error: string | null
  audit: SecurityAuditEntry | null
}

export interface AgentState {
  workspaceHints: WorkspaceHintView | null
  /** Only this document's selected thread. Never part of thread or draft storage. */
  codingWorkspace?: { root: string | null; revision: number; pickId?: string; codingRevision?: number; error?: string }
  desktopLaunchOnly?: boolean
  desktopMaximumExpiresAt: number | null
  connectionState: ConnectionState
  /** UI history observation only; survives batched disconnect/reconnect, never wire authority. */
  codingHistoryConnectionRevision: number
  threads: Thread[]
  activeThreadId: string | null
  /** Local ownership of one in-flight fork; never serialized into the companion protocol. */
  pendingThreadFork: { operationId: string; sourceThread: string; selectionRevision: number } | null
  /** Bumps only when the thread id sequence changes. Startup reads this, not the array. */
  threadListEpoch: number
  threadListSignature: string
  threadListArrived: boolean
  navigationLayer: "projects" | "project" | "session" | "recent" | "tools"
  navigationProjectId: string | null
  navigationHomeCopy: string | null
  navigationRemembered: string | null
  /** UI selection identity: advances on distinct explicit navigation, including batched return. */
  activeThreadSelectionRevision: number
  activeCodingSelectionRevision: number
  messages: Message[]
  /**
   * LRU transcript cache (last 2 threads). Cross-id switch restores if present;
   * miss is hydrating, never EmptyState as settled truth, never foreign rows.
   */
  messagesByThreadId: Record<string, Message[]>
  /** Most-recent-last ids for messagesByThreadId eviction. */
  messagesCacheOrder: string[]
  /**
   * Locally established user-message provenance retained independently of the 2-entry
   * transcript LRU cache so subsequent legacy-history hydrations after thread-switch
   * eviction NEVER downgrade `VisualFrames` (mask 17) to `UnknownLegacy` (mask 4) (`R54-P0-02`).
   * Keyed by threadId -> durable/client message id; pruned on permanent message or thread retirement.
   */
  provenanceByThreadId?: Record<
    string,
    Record<string, { private_material?: boolean; source_taints?: number }>
  >
  /** True while waiting for thread.messages after a cache-miss switch. */
  hydrating: boolean
  historyLoadStatus: "ready" | "refresh" | "retry" | "failed"
  /** Receipt id of the history fetch the open selection is waiting on. */
  historyRequestId: string | null
  /**
   * processingStatus text this history load displayed. A later transcript may
   * clear only that chip, never a workspace or run prompt that replaced it.
   */
  historyStatusOwner: string | null
  skills: SkillMeta[]
  nativeDocuments?: boolean
  activeSkillIds: string[]
  operations: OperationRecord[]
  /** #944: 聚合后的连续失败事件。已脱敏，不含 params / result / 错误原文。 */
  failureEvents: FailureEvent[]
  /** #944: 读取状态——「没有记录」与「读不出来」必须可分辨。 */
  historyRead: { operations: HistoryReadState; events: HistoryReadState }
  config: LLMConfig
  configRevision: string | null
  /** Ephemeral desktop route. Authorization may change without a config revision bump. */
  nativeChat?: NativeChatState
  nativeCruise?: NativeCruise
  configEpochInvalid: boolean
  settingsDraft: SettingsDraft<LLMConfig> | null
  settingsSave: { status: "idle" | "pending" | "unknown" | "conflict" | "review" | "saved"; pending: SettingsSubmission<LLMConfig> | null }
  /** In-flight immediate config.set. Never shares the main-save pending slot. */
  immediateSave: ImmediateSave | null
  settingsOpen: boolean
  /** Deep-link target for settings accordion (F-UX7). Cleared after Settings applies. */
  settingsFocusSection: string | null
  tabList: chrome.tabs.Tab[]
  pinnedTabIds: number[]
  streamingContent: string
  /** Live model thinking / DeepSeek reasoning stream (cleared on chat.done). */
  streamingReasoning: string
  /**
   * Phase label while busy without tokens yet — e.g. file parse status
   * 「正在解析文档…」. Cleared when reasoning/tokens arrive or turn ends.
   */
  processingStatus: string | null
  testResult: string | null
  testVisionResult: string | null
  sendShortcut: SendShortcut
  /** Read-only mirror of Companion summoner.conversation_font_size (never chrome.storage). */
  conversationFontSize: ConversationFontSize
  /** M1 voice input prefs (chrome.storage.local only). */
  voiceInputEnabled: boolean
  voicePrivacyAckV1: boolean
  /**
   * Path B local STT privacy ack (chrome.storage.local `voice_privacy_ack_v2`).
   * v1 does not satisfy local engine; required before voice.stt.start.
   */
  voicePrivacyAckV2: boolean
  /**
   * Dictation+ continuous / ASR Refiner ack (chrome.storage.local `voice_privacy_ack_v3`).
   */
  voicePrivacyAckV3: boolean
  /** classic = M1 45s; continuous = opt-in long browser listen (SoT Dictation+). */
  voiceDictationMode: "classic" | "continuous"
  chatDictationLanguage: ChatDictationLanguage
  /** ASR Refiner after stop (default false). Requires privacy ack v3 + Companion LLM. */
  asrRefinerEnabled: boolean
  /**
   * Dictation+ D2: hold-to-talk hotkey (default off). Chord never bare fn / Win+V.
   * chrome.storage.local `dictationHotkeyEnabled` / `dictationHotkeyChord`.
   */
  dictationHotkeyEnabled: boolean
  /** e.g. Control+Shift+Space */
  dictationHotkeyChord: string
  /** #258 WebAudio status tones (chrome.storage.local voice_sound_effects, default on). */
  voiceSoundEffects: boolean
  /**
   * Prefer live word/char interim in composer (browser Web Speech).
   * When on + browser engine: continuous recommended; interim → live overlay.
   * When on + local: shorter (~8s) segments for near-real-time finals (no fake interim).
   * chrome.storage.local `voiceRealtimeStreaming`.
   */
  voiceRealtimeStreaming: boolean
  /**
   * Mtg1: meeting workbench is live-capturing (local segmented STT).
   * Mutual exclusion with composer dictation (global max-1 STT).
   */
  meetingCaptureActive: boolean
  /**
   * Composer dictation is listening / processing / refining.
   * Meeting panel refuses Start while true.
   */
  dictationCaptureActive: boolean
  /**
   * Wave D: how to show model thinking blocks.
   * auto_live = expand while streaming, collapse when done (default).
   */
  showReasoningMode: "always_collapsed" | "auto_live" | "always_open"
  /** Wave D: include reasoning in Markdown export when true. */
  exportIncludeReasoning: boolean
  pendingSecurityConfirmations: SecurityConfirmationRequest[]
  logs: LogEntry[]
  autoSkillNames: string
  knowledgeDocs: KnowledgeMeta[]
  /** #274: 桶内文件夹行（磁盘目录 SoT；空文件夹也在）。summoner 表面无此字段。 */
  knowledgeFolders: KnowledgeFolderMeta[]
  /** #273 Wave B: 派生分布 chips（knowledge.list 顶层；frame 缺席 = 保留现值）。 */
  knowledgeDistribution: KnowledgeDistribution | null
  /** #274: 文件夹「建议说明」草稿请求状态（不落盘，保存走 folder_update）。 */
  knowledgeFolderSuggest: {
    path: string
    bucket: "global" | "sites"
    status: "pending" | "ok" | "error"
    description?: string
    error?: string
  } | null
  skillSelectionMode: SkillSelectionMode
  knowledgeSelectionMode: "auto" | "all" | "manual"
  /** #273 Wave A: 知识「智能匹配」开关（thread.knowledge_smart_match，默认开）。 */
  knowledgeSmartMatch: boolean
  /** #273 Wave B: 知识「按堆选文」开关（thread.knowledge_route_by_group，默认关）。 */
  knowledgeRouteByGroup: boolean
  activeKnowledgeIds: string[]
  securityAuditLog: SecurityAuditEntry[]
  companionConfig: LLMConfig | null
  /** True after the first companion `config.updated`. Blocks Save of initialState defaults. */
  configHydratedFromCompanion: boolean
  isProcessing: boolean
  /** Bumped on file.uploaded so InputArea can drop chips after companion admit. */
  composerUploadClearSeq: number
  /** Per-thread file.uploaded clear sequence so background/other-view uploads never wipe unrelated selected files (`R17-P2-08`). */
  composerUploadClearByThread?: Record<string, number>
  /** Per-thread permanent deletion purge sequence so mounted views clear component-owned drafts and provenance (`R57-P2-01`). */
  composerDraftPurgeByThread?: Record<string, number>
  /** In-flight file.upload optimistic bubbles, keyed by threadId. */
  pendingUploads: Record<
    string,
    {
      messageId: string
      uploadId?: string
      composerText: string
      privateMaterial?: boolean
      sourceTaints?: number
      threadRefs?: RestorableThreadRef[]
      disconnected?: boolean
    }
  >
  /**
   * In-flight chat.send submissions awaiting durable host acceptance (`chat.user` /
   * `SET_MESSAGES`), keyed by wire request `id` (`R14-P1-04`, `R17-P1-12`).
   * Retained through `chat.enqueued` / `chat.steered` and across disconnects so
   * `queued_predecessor_failed` or reconnect hydration restores unpersisted drafts.
   */
  pendingChatSends: Record<
    string,
    {
      id: string
      threadId: string
      text: string
      privateMaterial?: boolean
      sourceTaints?: number
      threadRefs?: Array<{ id: string; title: string }>
      primary?: boolean
      queued?: boolean
      disconnected?: boolean
      /** True only after authoritative `SET_MESSAGES` confirmed this queued send is still unpersisted while predecessor runs (`R46-P1-07`). */
      hydratedAfterDisconnect?: boolean
      indeterminate?: boolean
      regen?: boolean
      regenTargetMessageId?: string
      regenPriorText?: string
    }
  >
  /** Queued one-shot restorations: App restores composer text (and provenance) per thread after failed uploads, then acks by id. */
  composerRestores: Array<{
    id: string
    threadId?: string
    text: string
    privateMaterial?: boolean
    sourceTaints?: number
    threadRefs?: Array<{ id: string; title: string }>
    conflicted?: boolean
  }>
  /**
   * S20: overlay holds composer.lease — Side Panel textarea is read-only.
   * Cleared on thread switch, non-standby chat.error, panel-origin send, or lease → panel.
   */
  overlayStandby: { label: string } | null
  obsidianProfileStatus: { ok: boolean; message: string } | null
  /** Status of the last companion-side folder import (null = idle). */
  knowledgeImportStatus: { ok: boolean; message: string } | null
  knowledgePreview: {
    title: string
    description: string
    preview: string
    char_count: number
    warning?: string
    payload: { file?: { name: string; content: string }; content?: string; url?: string }
    /** #272 Phase 1: tags carried by the source file's own frontmatter. */
    tags?: string[]
    /** #272: companion signaled an async LLM draft extraction is in flight. */
    extractPending?: boolean
    /** #272 Phase 2: LLM draft (source "llm") — prefill non-dirty fields only. */
    suggested?: KnowledgeDraftSuggestion
    /** #272: extraction failed/timed out — heuristic draft stays, no hanging. */
    extractError?: string
    /** #281: exact-duplicate of an existing doc (id = id || name). */
    duplicate_of?: { id: string; title: string }
  } | null
  /**
   * #271: id of the in-flight knowledge.preview request. Replies carrying an id
   * are applied only while it matches this; skip/cancel/confirm clears it so a
   * late reply can neither revive the modal nor overwrite user edits.
   */
  knowledgePreviewPendingId: string | null
  /**
   * #272: id of the in-flight async extraction (set when the Phase-1 reply
   * carries extract_pending). knowledge.preview_suggested frames apply only
   * while their id matches this; skip/cancel/confirm clears it.
   */
  knowledgePreviewExtractId: string | null
  /** #272: reader-side 建议说明/标签 request state (single doc, manual). */
  knowledgeSuggest: {
    docId: string
    status: "pending" | "ok" | "error"
    suggested?: KnowledgeDraftSuggestion
    error?: string
  } | null
  knowledgeViewer: KnowledgeDocView | null
  /** P3: thread currently being summarized (null when idle). Drives the 🧠 button spinner. */
  summarizingThreadId: string | null
  /** Vault folder-picker state (P3.5): picking + last error. */
  vaultPicker: { picking: boolean; error: string | null }
  mcpServers: McpServerMeta[]
  mcpSelectionMode: McpSelectionMode
  activeMcpServerIds: string[]
  mcpServerFormOpen: boolean
  mcpServerFormEditing: string | null
  // App tab (WP4) — view state fed by apps.list / apps.updated broadcasts.
  /** Global apps kill-switch state (read-only view — set in config.json). */
  appsEnabled: boolean
  appEntries: AppEntry[]
  appPresets: AppPresetStatus[]
  /** Latest apps.enumerate.result (null = no enumeration run this session). */
  appCandidates: AppEnumerateCandidate[] | null
  appRegistrySummary: RegistryDiscoverySummary | null
  /** Warnings from the last successful apps.add (D8 prominent render area). */
  appsWarnings: AppAddWarning[]
  /** Last apps.* error (BIOMETRIC_DENIED / POLICY_CAP_EXCEEDED / ...). */
  appsError: string | null
  /** WP6a (Finding 2): companion platform from apps.list (null = unknown /
   *  pre-WP6a companion → panel keeps the add UI enabled). */
  appsPlatform: string | null
  nativeApps?: boolean
  // 坐标 computer-use(WP4)— computer.task.event 折叠视图 + 全局坐标开关只读镜像。
  /** 当前/最近一个坐标任务的折叠状态(null = 无任务;驱动任务条 + 急停按钮)。 */
  computerTask: ComputerTaskState | null
  /**
   * 编程接力 ACP live session (acp.session.event). null = none.
   * Not L2 computer-use — separate Composition handoff surface.
   */
  codingSessionsById: Record<string, CodingSessionState>
  codingDrafts: CodingDrafts
  codingCreatedThreadId?: string
  codingSessionIdByThread: Record<string, string>
  codingSessionIdsByThread: Record<string, string[]>
  codingHistory?: CodingHistory | null
  codingOperationError?: { sessionId: string; threadId: string; error: string } | null
  codingManualEntry?: { sessionId: string; threadId: string; requestId: string; pending: boolean;
    threadRevision: number; selectionRevision: number; commandLine?: string; shell?: "cmd.exe" | "POSIX sh"; error?: string } | null
  /** Last acp.list payload (agents + enabled flag). */
  acpAgents: AcpAgentInfo[]
  acpEnabled: boolean
  acpNative?: boolean
  /** computer.state 只读镜像(null = 尚未查询;WP4 不做面板内全局开关切换)。 */
  computerCoordinateEnabled: boolean | null
  // WP5-I4 实验层模型切片——全部只读镜像,无乐观更新(设置页实验区消费):
  // 每次操作只发 WS 消息,UI 态由 companion state 广播/应答驱动刷新。
  /** computer.model.state 最新镜像(null = 尚未查询;设置页打开时拉一次)。 */
  computerModel: ComputerModelState | null
  /** 最后一条 computer.model.progress(非下载中 state 到达时由 reducer 清除)。 */
  computerModelProgress: ComputerModelProgress | null
  /** license_required 载荷(非 null = 许可证门应弹出;渲染载荷原文)。 */
  computerModelLicenseDoor: ComputerModelLicenseDoor | null
  /** 最后一条 computer.model.* 错误(family:"computer.model" 路由;LICENSE_DECLINED 等)。 */
  computerModelError: string | null
  // Path B M0 voice.model 切片——全部只读镜像,无乐观更新(设置页语音区消费;UI 见 Task 7):
  /** voice.model.state 最新镜像(null = 尚未查询;设置页打开时拉一次)。 */
  voiceModel: VoiceModelState | null
  /** #259 voice.system.state 镜像(Windows SAPI 探针;设置页/引擎链消费)。 */
  voiceSystemState: VoiceSystemState | null
  /** 最后一条 voice.model.progress(无 model 仍 downloading 时由 reducer 清除)。 */
  voiceModelProgress: VoiceModelProgress | null
  /** voice.binary.progress — cmspark-whisper runtime download. */
  voiceBinaryProgress: VoiceBinaryProgress | null
  voiceBinaryError: VoiceBinaryError | null
  /** 最后一条 voice.model.* 错误(family:"voice.model" 路由)。 */
  voiceModelError: string | null
  /** 可选的写请求归属 ID（例如本次听写引擎切换 id），供设置页绑定与淘汰已放弃/超时的请求回执。 */
  voiceModelErrorOwner: string | null
  /** 已超时、断连、已结清或用户放弃的语音写请求归属 ID（有界队列），拦截其迟到 family:"voice.model" 错误覆盖共享错位。 */
  retiredVoiceModelErrorOwners: string[]
  /** UI Mode P0: last browser CDP tool activity timestamp (ms) for L1 quiescence. */
  lastBrowserToolAt: number | null
  /** UI Mode P0: user pin; blocks auto-down only (never blocks up). */
  modePin: CapabilityLevel | null
  /** ADR-015 FleetStrip — null until first fleet.status */
  fleet: FleetSnapshot | null
  /** Display only, cleared on any new connection or conversation. */
  offlineFleet?: OfflineFleet
  /**
   * Run-state W2-min: per-thread LLM/tool busy map (survives SET_ACTIVE_THREAD).
   * Keys are thread ids; true while turn/tools in flight for that thread.
   */
  threadBusyById: Record<string, boolean>
  /** Open fleet worker list popover (portal). */
  fleetListOpen: boolean
  /**
   * #502 E Inspect: worker being inspected inline (null = none). Inspect never
   * switches activeThreadId — the main transcript stays untouched.
   */
  inspectedWorkerId: string | null
  /** #502 E Inspect: last ~800 chars of the inspected worker's answer stream. */
  inspectTokenTail: string
  /** #502 E Inspect: live latest tool name for the inspected worker (tool.start). */
  inspectLatestTool: string
  /** ADR-019 user-env public snapshot (keys + mask only; null until first list/updated). */
  userEnv: UserEnvPublic | null
  /** ADR-019 last user_env.* error (Chinese-mapped), shown in Settings Secrets section. */
  userEnvError: string | null
  /** ADR-019 last success status line for Secrets section (e.g. 已保存). */
  userEnvStatus: string | null
  /** ADR-021 process-memory unattended desktop grant (null = unknown / not fetched). */
  unattended: {
    armed: boolean
    armedAt: number | null
    expiresAt: number | null
    includeProtocol: boolean
  } | null
  /**
   * Runtime context budget dual-truth indicator (per thread, session-scoped).
   * Set when companion drops history for the LLM; UI history remains full.
   */
  contextCompactedByThreadId: Record<
    string,
    {
      droppedCount: number
      tokensBefore: number
      tokensAfter: number
      at: number
      shrunk?: boolean
      mode?: "m1" | "m2" | "h1"
      rollingSummary?: string
      handoff?: {
        updated_at?: string
        goals?: string[]
        decisions?: string[]
        constraints?: string[]
        open_todos?: Array<string | { text: string; tool?: string }>
        artifacts?: string[]
      }
    }
  >
  /**
   * L-4 (#390) loop status line views (per thread) — companion task_loop.status
   * frames, rendered verbatim. LoopStatusRow backfills from thread.loop_state
   * when no frame has arrived yet (panel reopen).
   */
  loopStatusByThreadId: Record<string, LoopStatusView>
  /**
   * #505: unarmed 100-round cap. Companion chat.done.terminal === "round_limit"
   * (not finish_reason — that would spawn an empty ghost bubble). Cleared when
   * the thread starts a new run (SET_THREAD_BUSY busy:true or ADD_MESSAGE user).
   */
  runTerminalByThreadId: Record<string, "round_limit">
  /**
   * L-4 (#390) suggestion card「要继续做完吗？」— non-blocking; click sends
   * task_loop.arm (source=suggestion_card == explicit gesture).
   */
  loopSuggest: {
    threadId: string
    unticked: Array<{ id: string; text: string }>
    budgetStopped: boolean
    at: number
  } | null
  /** Active LLM model runs per thread, separated from upload parsing/staging (`R34-P1-07`). */
  modelBusyByThreadId?: Record<string, boolean>
  /** Active upload parsing/staging per thread (including shared-peer views), separated from model runs (`R34-P1-07`). */
  uploadBusyByThreadId?: Record<string, { uploadId?: string; requestId?: string }>
  /** Local-only notices for background threads stored outside the 2-entry transcript LRU (`R34-P2-04`). */
  pendingThreadNoticesById?: Record<string, Message[]>
  /** Recently SW-refused local upload IDs so a later correlated `file.upload_error` broadcast is never dropped (`R36-P2-02`). */
  recentlyRefusedUploadIdsByThread?: Record<string, string[]>
  /** Bounded set of already-applied/acknowledged composer restore IDs so late callbacks never duplicate a restore (`R37-P2-01`). */
  settledComposerRestoreIds?: string[]
}

export type AgentAction =
  | DraftAction
  | {type:"ACP_DRAFT_RESTORE"; snapshot: unknown}
  | {type:"ACP_PAIRING_CHANGED"}
  | {type:"ACP_THREAD_CREATED"; thread:Thread; requestId:string; threadRevision:number; selectionRevision:number}
  | { type: "SET_WORKSPACE_HINTS"; view: WorkspaceHintView | null }
  | { type: "SET_DESKTOP_MAXIMUM"; expiresAt: number | null; launchOnly?: boolean }
  | { type: "SET_CONNECTION"; state: ConnectionState }
  | { type: "OBSERVE_CODING_HISTORY_CONNECTION"; state: ConnectionState }
  | { type: "SET_THREADS"; threads: Thread[]; listScope?: "active" | "trash" | "all" }
  | { type: "REMEMBER_THREAD"; threadId: string }
  | { type: "COMMIT_NAVIGATION"; decision: { ignored: false; layer: "session" | "projects"; activeThreadId: string | null; selectThread: false | string; homeCopy: string | null; remembered: string | null }; historyRequestId?: string }
  | { type: "NAVIGATE"; layer: "projects" | "project" | "session" | "recent" | "tools"; projectId: string | null }
  | { type: "SET_ACTIVE_THREAD"; threadId: string | null; historyRequestId?: string }
  | { type: "BEGIN_THREAD_FORK"; operationId: string; sourceThread: string }
  | { type: "FAIL_THREAD_FORK"; operationId: string; message: Message }
  | { type: "COMPLETE_THREAD_FORK"; operationId?: string; thread: Thread; messages: Message[] }
  | { type: "RECEIVE_THREAD_STREAM"; threadId: string; event: ThreadStreamEvent }
  | { type: "ADD_MESSAGE"; message: Message; source?: "chat.user" }
  | { type: "ENQUEUE_THREAD_NOTICE"; threadId: string; message: Message }
  | {
      type: "SETTLE_UPLOAD_TRANSPORT"
      threadId: string
      messageId: string
      uploadId?: string
      retractMessage?: boolean
      rememberRefused?: boolean
      restore?: {
        id: string
        threadId: string
        text: string
        privateMaterial?: boolean
        sourceTaints?: number
        threadRefs?: RestorableThreadRef[]
      }
      errorNotice?: Message
      backgroundNotice?: Message
    }
  | { type: "REMOVE_MESSAGE"; id: string; threadId?: string }
  | { type: "UPDATE_MESSAGE"; id: string; content: string }
  | {
      type: "SET_MESSAGES"
      messages: Message[]
      threadId?: string
      requestId?: string
      runStatus?: "llm" | "idle"
      uploadStatus?: "parsing" | "staging" | "idle"
      uploadId?: string
      uploadRequestId?: string
      /** Durably retired submission IDs from SQLite `retired_submissions` (`R45-P1-04`). */
      retiredClientMessageIds?: string[]
    }
  | { type: "SET_HISTORY_REQUEST"; requestId: string }
  | { type: "HYDRATE_FAILED"; threadId: string; retryable: boolean; uncorrelated?: true; recovery?: string; requestId?: string }
  | { type: "ADD_TOOL_CALL"; messageId: string; toolCall: any }
  | { type: "UPDATE_TOOL_CALL"; threadId: string; browserAt?: number; messageId: string; toolCallId: string; updates: any }
  | { type: "SET_SKILLS"; skills: SkillMeta[]; nativeDocuments?: boolean }
  | { type: "TOGGLE_SKILL"; skillId: string }
  | { type: "SET_OPERATIONS"; operations: OperationRecord[]; read?: HistoryReadState }
  | { type: "SET_FAILURE_EVENTS"; events: FailureEvent[]; read?: HistoryReadState }
  | { type: "SET_HISTORY_READ"; section: "operations" | "events"; read: HistoryReadState }
  | { type: "SET_CONFIG"; config: Partial<LLMConfig> }
  | { type: "SET_NATIVE_CRUISE"; status: NativeCruise }
  | { type: "EXPIRE_NATIVE_CRUISE"; revision: string }
  | { type: "SET_CONFIG_SNAPSHOT"; config: Partial<LLMConfig>; revision: string | null; nativeChat?: NativeChatState; nativeCruise?: NativeCruise; id?: string; conflict?: boolean; appliedRevision?: string; confirmedSecrets?: Array<"api_key" | "vision_api_key">; conversationFontSize?: ConversationFontSize; sendShortcut?: SendShortcut }
  | { type: "BEGIN_SETTINGS_SAVE"; submission: SettingsSubmission<LLMConfig> }
  | { type: "SETTINGS_SAVE_UNKNOWN"; id: string; error?: string }
  | { type: "BEGIN_IMMEDIATE_SAVE"; id: string; revision: string; patch: Partial<LLMConfig>; audit?: SecurityAuditEntry | null }
  | { type: "IMMEDIATE_SAVE_ACCEPTED"; id: string }
  | { type: "IMMEDIATE_SAVE_CONFIRMED"; id: string }
  | { type: "RESOLVE_SETTINGS_CONFLICT"; key: keyof LLMConfig; choice: "mine" | "remote" }
  | { type: "BEGIN_SETTINGS_DRAFT" }
  | { type: "END_SETTINGS_DRAFT" }
  | { type: "SETTINGS_SAVE_RETRY" }
  | { type: "EDIT_SETTINGS_DRAFT"; config: Partial<LLMConfig> }
  | { type: "TOGGLE_SETTINGS" }
  | { type: "SET_SETTINGS_OPEN"; open: boolean }
  | { type: "OPEN_SETTINGS_SECTION"; section: string }
  | { type: "CLEAR_SETTINGS_FOCUS" }
  | { type: "SET_TAB_LIST"; tabs: chrome.tabs.Tab[] }
  | { type: "TOGGLE_PIN_TAB"; tabId: number }
  | { type: "SET_PINNED_TABS"; tabIds: number[] }
  | { type: "ADD_THREAD"; thread: Thread }
  | { type: "UPSERT_THREAD"; thread: Thread }
  | { type: "REMOVE_THREAD"; threadId: string; permanent?: boolean }
  | { type: "REMOVE_THREADS"; threadIds: string[]; permanent?: boolean }
  | { type: "SET_PROCESSING_STATUS"; status: string | null }
  | { type: "SET_TEST_RESULT"; result: string | null }
  | { type: "SET_TEST_VISION_RESULT"; result: string | null }
  | { type: "SET_SEND_SHORTCUT"; shortcut: SendShortcut; persist?: boolean; fromStorage?: boolean }
  | { type: "SET_CONVERSATION_FONT_SIZE"; size: ConversationFontSize }
  | {
      type: "SET_SHOW_REASONING_MODE"
      mode: "always_collapsed" | "auto_live" | "always_open"
      persist?: boolean
    }
  | { type: "SET_EXPORT_INCLUDE_REASONING"; enabled: boolean; persist?: boolean }
  | { type: "SET_VOICE_INPUT_ENABLED"; enabled: boolean; persist?: boolean }
  | { type: "SET_VOICE_PRIVACY_ACK_V1"; ack: boolean }
  | { type: "SET_VOICE_PRIVACY_ACK_V2"; ack: boolean }
  | { type: "SET_VOICE_PRIVACY_ACK_V3"; ack: boolean }
  | { type: "SET_VOICE_DICTATION_MODE"; mode: "classic" | "continuous"; persist?: boolean }
  | { type: "SET_CHAT_DICTATION_LANGUAGE"; language: ChatDictationLanguage; persist?: boolean }
  | { type: "SET_ASR_REFINER_ENABLED"; enabled: boolean; persist?: boolean }
  | { type: "SET_DICTATION_HOTKEY_ENABLED"; enabled: boolean; persist?: boolean }
  | { type: "SET_DICTATION_HOTKEY_CHORD"; chord: string; persist?: boolean }
  | { type: "SET_VOICE_SOUND_EFFECTS"; enabled: boolean; persist?: boolean }
  | {
      type: "SET_VOICE_REALTIME_STREAMING"
      enabled: boolean
      /** When true and enabling, also switch dictation mode to continuous (user toggle only). */
      preferContinuous?: boolean
      persist?: boolean
    }
  | { type: "SET_MEETING_CAPTURE_ACTIVE"; active: boolean }
  | { type: "SET_DICTATION_CAPTURE_ACTIVE"; active: boolean }
  | { type: "ADD_SECURITY_CONFIRMATION"; request: SecurityConfirmationRequest }
  | { type: "REMOVE_SECURITY_CONFIRMATION"; confirmationId: string }
  | { type: "ADD_LOG"; entry: LogEntry }
  | { type: "SET_AUTO_SKILLS"; names: string }
  | { type: "SET_KNOWLEDGE_DOCS"; docs: KnowledgeMeta[]; folders?: KnowledgeFolderMeta[]; distribution?: KnowledgeDistribution | null }
  | {
      type: "SET_KNOWLEDGE_FOLDER_SUGGEST"
      path: string
      bucket?: "global" | "sites"
      status: "pending" | "ok" | "error"
      description?: string
      error?: string
    }
  | { type: "SET_SKILL_SELECTION_MODE"; mode: SkillSelectionMode }
  | { type: "SET_KNOWLEDGE_SELECTION_MODE"; mode: "auto" | "all" | "manual" }
  | { type: "SET_KNOWLEDGE_SMART_MATCH"; enabled: boolean }
  | { type: "SET_KNOWLEDGE_ROUTE_BY_GROUP"; enabled: boolean }
  | { type: "TOGGLE_KNOWLEDGE"; knowledgeId: string }
  | { type: "ADD_SECURITY_AUDIT"; entry: SecurityAuditEntry }
  | { type: "SET_COMPANION_CONFIG"; config: LLMConfig }
  | { type: "SET_CONFIG_HYDRATED"; hydrated: boolean }
  | { type: "SET_PROCESSING"; isProcessing: boolean }
  | {
      type: "SET_PENDING_UPLOAD"
      threadId: string
      messageId: string
      uploadId?: string
      composerText: string
      privateMaterial?: boolean
      sourceTaints?: number
      threadRefs?: RestorableThreadRef[]
    }
  | { type: "CLEAR_PENDING_UPLOAD"; threadId: string; messageId?: string }
  | {
      type: "SET_PENDING_CHAT_SEND"
      send: {
        id: string
        threadId: string
        text: string
        privateMaterial?: boolean
        sourceTaints?: number
        threadRefs?: Array<{ id: string; title: string }>
        primary?: boolean
        regen?: boolean
        regenTargetMessageId?: string
        regenPriorText?: string
      }
    }
  | { type: "MARK_PENDING_CHAT_SEND_QUEUED"; id: string }
  | { type: "MARK_PENDING_CHAT_SEND_INDETERMINATE"; id: string }
  | { type: "CLEAR_PENDING_CHAT_SEND"; id: string }
  | {
      type: "QUEUE_COMPOSER_RESTORE"
      requirePending?: boolean
      restore: {
        id: string
        threadId?: string
        text: string
        privateMaterial?: boolean
        sourceTaints?: number
        threadRefs?: Array<{ id: string; title: string }>
      }
    }
  | { type: "SETTLE_COMPOSER_RESTORES"; appliedIds: string[]; conflictedIds: string[] }
  | { type: "ACK_COMPOSER_RESTORES"; ids: string[] }
  | { type: "APPLY_COMPOSER_LEASE"; holder: "overlay" | "panel"; threadId?: string }
  | { type: "SET_OBSIDIAN_PROFILE_STATUS"; status: { ok: boolean; message: string } | null }
  | { type: "SET_KNOWLEDGE_IMPORT_STATUS"; status: { ok: boolean; message: string } | null }
  | {
      type: "SET_KNOWLEDGE_PREVIEW"
      preview: {
        title?: string
        description?: string
        preview?: string
        char_count?: number
        warning?: string
        payload?: { file?: { name: string; content: string }; content?: string; url?: string }
        /** #272 Phase 1: source-file frontmatter tags. */
        tags?: string[]
        /** #272: companion started the async LLM draft extraction. */
        extract_pending?: boolean
        /** #281: exact-duplicate of an existing doc. */
        duplicate_of?: { id: string; title: string }
      }
      /** Companion reply correlation: applied only while it matches the pending request id. */
      replyId?: string
      /** Marks a new outgoing preview request; becomes the pending request id. */
      pendingId?: string
    }
  | { type: "CLEAR_KNOWLEDGE_PREVIEW"; replyId?: string }
  | { type: "SKIP_KNOWLEDGE_PREVIEW_PARSE" }
  /** #272: 跳过解读 — abort waiting for the LLM draft; heuristic draft stays. */
  | { type: "SKIP_KNOWLEDGE_PREVIEW_EXTRACT" }
  | {
      type: "SET_KNOWLEDGE_PREVIEW_SUGGESTED"
      /** Correlates against knowledgePreviewExtractId; mismatches are ignored. */
      replyId?: string
      suggested?: KnowledgeDraftSuggestion
      extractError?: string
    }
  | {
      type: "SET_KNOWLEDGE_SUGGEST"
      docId: string
      status: "pending" | "ok" | "error"
      suggested?: KnowledgeDraftSuggestion
      error?: string
    }
  | { type: "SET_KNOWLEDGE_VIEWER"; doc: KnowledgeDocView | null }
  | { type: "SET_SUMMARIZING_THREAD"; threadId: string | null }
  | { type: "SET_VAULT_PICKER"; picking: boolean; error: string | null }
  | { type: "SET_MCP_SERVERS"; servers: McpServerMeta[] }
  | { type: "UPDATE_MCP_SERVER_STATUS"; server: McpServerMeta }
  | { type: "TOGGLE_MCP_SERVER"; serverName: string }
  | { type: "SET_MCP_SELECTION_MODE"; mode: McpSelectionMode }
  | { type: "OPEN_MCP_SERVER_FORM"; editing: string | null }
  | { type: "CLOSE_MCP_SERVER_FORM" }
  | { type: "SET_APPS_STATE"; enabled: boolean; entries: AppEntry[]; presets?: AppPresetStatus[]; platform?: string; native?: boolean }
  | { type: "SET_APPS_CANDIDATES"; candidates: AppEnumerateCandidate[] | null; registrySummary?: unknown }
  | { type: "SET_APPS_WARNINGS"; warnings: AppAddWarning[] }
  | { type: "SET_APPS_ERROR"; error: string | null }
  | { type: "COMPUTER_TASK_EVENT"; event: ComputerTaskEventView }
  | { type: "COMPUTER_TASK_ABORT_ACK"; taskId: string; matched: number }
  | { type: "ACP_SESSION_EVENT"; event: CodingSessionEvent }
  | { type: "ACP_SELECT_SESSION"; sessionId: string; threadId: string; threadRevision: number }
  | { type: "ACP_WORKSPACE_PICK"; threadId: string; requestId: string }
  | { type: "ACP_WORKSPACE_RESULT"; threadId: string; requestId: string; root: unknown; error?: string }
  | { type: "ACP_HISTORY_REQUEST"; threadId: string; requestId: string; selectionRevision: number; includeWorkspace?: boolean }
  | { type: "ACP_HISTORY_RESULT"; message: unknown; workspaceReply?: boolean }
  | { type: "ACP_HISTORY_INVALIDATE" }
  | { type: "SET_ACP_LIST"; enabled: boolean; agents: AcpAgentInfo[]; nativeReview?: boolean }
  | { type: "CLEAR_CODING_SESSION"; sessionId: string; threadRevision?: number; selectionRevision?: number }
  | { type: "ACP_CANCEL_RECEIPT"; sessionId: string; threadId: string; submissionId?: string }
  | { type: "ACP_CONTROL_ERROR"; sessionId: string; threadId: string; error: string; submissionId?:string }
  | { type: "ACP_CONTROL_REQUEST"; sessionId: string; threadId: string }
  | { type: "ACP_OPERATION_ERROR"; sessionId: string; threadId: string; error: string; threadRevision?: number; selectionRevision?: number }
  | { type: "ACP_OPERATION_SETTLED"; sessionId: string; threadId: string; threadRevision: number; selectionRevision: number; resultSessionId?: string }
  | { type: "ACP_OPERATION_REQUEST"; sessionId: string; threadId: string; threadRevision: number; selectionRevision: number }
  | { type: "ACP_MANUAL_ENTRY_REQUEST"; sessionId: string; threadId: string; requestId: string; threadRevision: number; selectionRevision: number }
  | { type: "ACP_MANUAL_ENTRY_RESULT"; sessionId: string; threadId: string; requestId: string;
      threadRevision?: number; selectionRevision?: number; commandLine?: string; shell?: "cmd.exe" | "POSIX sh"; error?: string }
  /** Cockpit/panel hydrate from SW mirror — full snapshot, not incremental event. */
  | { type: "HYDRATE_COMPUTER_TASK"; task: ComputerTaskState | null }
  | { type: "HYDRATE_SECURITY_CONFIRMATIONS"; requests: SecurityConfirmationRequest[] }
  | { type: "SET_COMPUTER_COORDINATE_STATE"; enabled: boolean }
  | { type: "SET_COMPUTER_MODEL_STATE"; modelState: ComputerModelState }
  | { type: "SET_COMPUTER_MODEL_PROGRESS"; progress: ComputerModelProgress }
  | { type: "SET_COMPUTER_MODEL_LICENSE_DOOR"; door: ComputerModelLicenseDoor | null }
  | { type: "SET_COMPUTER_MODEL_ERROR"; error: string | null }
  | { type: "SET_VOICE_MODEL_STATE"; modelState: VoiceModelState }
  | { type: "SET_VOICE_ACCELERATION_EXECUTION"; execution: VoiceWhisperExecution }
  | { type: "SET_VOICE_SYSTEM_STATE"; systemState: VoiceSystemState | null }
  | { type: "SET_VOICE_MODEL_PROGRESS"; progress: VoiceModelProgress | null }
  | { type: "SET_VOICE_BINARY_PROGRESS"; progress: VoiceBinaryProgress }
  | { type: "CLEAR_VOICE_BINARY_PROGRESS"; backend: VoiceBinaryProgress["backend"] }
  | { type: "SET_VOICE_BINARY_ERROR"; error: VoiceBinaryError | null }
  | { type: "SET_VOICE_MODEL_ERROR"; error: string | null; owner?: string | null }
  | { type: "RETIRE_VOICE_MODEL_ERROR_OWNER"; owner: string }
  | { type: "SET_MODE_PIN"; pin: CapabilityLevel | null }
  | { type: "INVALIDATE_FLEET_REPORT"; threadId: string }
  | { type: "SET_FLEET"; fleet: FleetSnapshot | null }
  | { type: "SET_THREAD_BUSY"; threadId: string; busy: boolean }
  | { type: "SET_FLEET_LIST_OPEN"; open: boolean }
  | { type: "SET_INSPECT_WORKER"; workerId: string }
  | { type: "CLEAR_INSPECT" }
  | { type: "SET_USER_ENV"; userEnv: UserEnvPublic }
  | { type: "SET_USER_ENV_ERROR"; error: string | null }
  | { type: "SET_USER_ENV_STATUS"; status: string | null }
  | {
      type: "SET_UNATTENDED_STATUS"
      unattended: {
        armed: boolean
        armedAt: number | null
        expiresAt: number | null
        includeProtocol: boolean
      } | null
    }
  | {
      type: "SET_CONTEXT_COMPACTED"
      threadId: string
      droppedCount: number
      tokensBefore: number
      tokensAfter: number
      shrunk?: boolean
      mode?: "m1" | "m2" | "h1"
      rollingSummary?: string
      handoff?: {
        updated_at?: string
        goals?: string[]
        decisions?: string[]
        constraints?: string[]
        open_todos?: Array<string | { text: string; tool?: string }>
        artifacts?: string[]
      }
    }
  | { type: "CLEAR_CONTEXT_COMPACTED"; threadId: string }
  /** L-4 (#390): companion task_loop.status frame (sanitized view; verbatim render). */
  | { type: "SET_LOOP_STATUS"; threadId: string; view: LoopStatusView }
  /** L-4 (#390): companion task_loop.suggest (non-blocking suggestion card). */
  | {
      type: "SET_LOOP_SUGGEST"
      threadId: string
      unticked: Array<{ id: string; text: string }>
      budgetStopped: boolean
    }
  /** L-4 (#390): armed / thread switch / user dismiss — drop the suggestion card. */
  | { type: "CLEAR_LOOP_SUGGEST" }

export const initialState: AgentState = {
  workspaceHints: null,
  desktopMaximumExpiresAt: null,
  connectionState: "disconnected",
  codingHistoryConnectionRevision: 0,
  threads: [],
  activeThreadId: null,
  pendingThreadFork: null,
  threadListEpoch: 0,
  threadListSignature: "",
  threadListArrived: false,
  navigationLayer: "projects",
  navigationProjectId: null,
  navigationHomeCopy: null,
  navigationRemembered: null,
  activeThreadSelectionRevision: 0,
  activeCodingSelectionRevision: 0,
  messages: [],
  messagesByThreadId: {},
  messagesCacheOrder: [],
  hydrating: false,
  historyLoadStatus: "ready",
  historyRequestId: null,
  historyStatusOwner: null,
  skills: [],
  activeSkillIds: [],
  operations: [],
  failureEvents: [],
  historyRead: { operations: { status: "idle" }, events: { status: "idle" } },
  config: {
    base_url: "https://api.deepseek.com/v1",
    api_key: "",
    model_name: "deepseek-v4-flash",
    temperature: 0.7,
    context_window: 512000,
    reasoning_effort: "medium",
    context_compaction: "auto",
    context_compaction_m2: true,
    protocol: "openai",
    client_header_profile: "none",
    trusted_domains: [],
    safety_skills_enabled: [],
    auto_approved_domains: [],
    auto_approve_dangerous: false,
    allow_all_schemes: false,
    vision_enabled: false,
    vision_api_key: "",
    vision_base_url: "http://localhost:11434/v1",
    vision_model_name: "llava:7b",
    vision_timeout_ms: 30000,
    vision_fallback: "metadata",
    file_upload_max_size: 10485760,
    file_upload_max_tokens: 50000,
    file_upload_vision: true,
  },
  configRevision: null,
  configEpochInvalid: false,
  settingsDraft: null,
  settingsSave: { status: "idle", pending: null },
  immediateSave: null,
  settingsOpen: false,
  settingsFocusSection: null,
  tabList: [],
  pinnedTabIds: [],
  streamingContent: "",
  streamingReasoning: "",
  processingStatus: null,
  testResult: null,
  testVisionResult: null,
  sendShortcut: "Enter",
  conversationFontSize: "standard",
  voiceInputEnabled: true,
  showReasoningMode: "auto_live",
  exportIncludeReasoning: false,
  voicePrivacyAckV1: false,
  voicePrivacyAckV2: false,
  voicePrivacyAckV3: false,
  voiceDictationMode: "classic",
  chatDictationLanguage: VOICE_DEFAULT_LANG,
  asrRefinerEnabled: false,
  dictationHotkeyEnabled: false,
  dictationHotkeyChord: "Control+Shift+Space",
  voiceSoundEffects: true,
  voiceRealtimeStreaming: true,
  meetingCaptureActive: false,
  dictationCaptureActive: false,
  pendingSecurityConfirmations: [],
  logs: [],
  autoSkillNames: "",
  knowledgeDocs: [],
  knowledgeFolders: [],
  knowledgeDistribution: null,
  knowledgeFolderSuggest: null,
  skillSelectionMode: "auto",
  knowledgeSelectionMode: "auto",
  knowledgeSmartMatch: true,
  knowledgeRouteByGroup: false,
  activeKnowledgeIds: [],
  securityAuditLog: [],
  companionConfig: null,
  configHydratedFromCompanion: false,
  isProcessing: false,
  composerUploadClearSeq: 0,
  composerUploadClearByThread: {},
  composerDraftPurgeByThread: {},
  pendingUploads: {},
  pendingChatSends: {},
  composerRestores: [],
  overlayStandby: null,
  obsidianProfileStatus: null,
  knowledgeImportStatus: null,
  knowledgePreview: null,
  knowledgePreviewPendingId: null,
  knowledgePreviewExtractId: null,
  knowledgeSuggest: null,
  knowledgeViewer: null,
  summarizingThreadId: null,
  vaultPicker: { picking: false, error: null },
  mcpServers: [],
  mcpSelectionMode: "auto",
  activeMcpServerIds: [],
  mcpServerFormOpen: false,
  mcpServerFormEditing: null,
  appsEnabled: true,
  appEntries: [],
  appPresets: [],
  appCandidates: null,
  appRegistrySummary: null,
  appsWarnings: [],
  appsError: null,
  appsPlatform: null,
  computerTask: null,
  codingSessionsById: {},
  codingDrafts: {},
  codingSessionIdByThread: {},
  codingSessionIdsByThread: {},
  acpAgents: [],
  acpEnabled: false,
  computerCoordinateEnabled: null,
  computerModel: null,
  computerModelProgress: null,
  computerModelLicenseDoor: null,
  computerModelError: null,
  voiceModel: null,
  voiceSystemState: null,
  voiceModelProgress: null,
  voiceBinaryProgress: null,
  voiceBinaryError: null,
  voiceModelError: null,
  voiceModelErrorOwner: null,
  retiredVoiceModelErrorOwners: [],
  lastBrowserToolAt: null,
  modePin: null,
  fleet: null,
  threadBusyById: {},
  modelBusyByThreadId: {},
  uploadBusyByThreadId: {},
  pendingThreadNoticesById: {},
  fleetListOpen: false,
  inspectedWorkerId: null,
  inspectTokenTail: "",
  inspectLatestTool: "",
  userEnv: null,
  userEnvError: null,
  userEnvStatus: null,
  unattended: null,
  contextCompactedByThreadId: {},
  loopStatusByThreadId: {},
  runTerminalByThreadId: {},
  loopSuggest: null,
}

/** Panel-origin chat.user: optimistic temp id (or persist echo of that id). */
export function isPanelOriginUserMessage(message: {
  id: string
  thread_id: string
  role: string
  client_message_id?: string
}): boolean {
  if (message.role !== "user") return false
  const tid = message.thread_id || ""
  if (isTempUserMessageId(message.id, tid)) return true
  const clientId = message.client_message_id
  return !!clientId && isTempUserMessageId(clientId, tid)
}

/** A dropped connection fails each in-flight save on its own. Matching an error id never does this. */
function savesAfterConnectionDrop(state: AgentState): Pick<AgentState, "settingsSave" | "immediateSave"> {
  return {
    settingsSave: state.settingsSave.pending ? { status: "unknown", pending: null } : state.settingsSave,
    immediateSave: isImmediateSaveInFlight(state.immediateSave)
      ? { ...state.immediateSave!, status: "unknown", error: "连接已断开，这次设置还没有被确认", matchedRevision: null, conflict: false }
      : state.immediateSave,
  }
}

/** Preserve unaccepted pending chat sends across disconnects so reconnect hydration reconciles them (`R17-P1-12`). */
function markPendingChatSendsDisconnected(
  pending: AgentState["pendingChatSends"],
): AgentState["pendingChatSends"] {
  if (!pending) return {}
  const entries = Object.entries(pending)
  if (entries.length === 0) return pending
  let changed = false
  const next: AgentState["pendingChatSends"] = {}
  for (const [k, v] of entries) {
    if (v.disconnected && v.hydratedAfterDisconnect !== true) {
      next[k] = v
    } else {
      changed = true
      next[k] = { ...v, disconnected: true, hydratedAfterDisconnect: false }
    }
  }
  return changed ? next : pending
}

/** Preserve unaccepted pending uploads across disconnects so reconnect hydration reconciles caption & provenance (`R18-P1-09`). */
function markPendingUploadsDisconnected(
  pending: AgentState["pendingUploads"],
): AgentState["pendingUploads"] {
  if (!pending) return {}
  const entries = Object.entries(pending)
  if (entries.length === 0) return pending
  let changed = false
  const next: AgentState["pendingUploads"] = {}
  for (const [k, v] of entries) {
    if (v.disconnected) {
      next[k] = v
    } else {
      changed = true
      next[k] = { ...v, disconnected: true }
    }
  }
  return changed ? next : pending
}

export function agentReducer(state: AgentState, action: AgentAction): AgentState {
  // Existing singleton seed migrates only its owner-matching selected record.
  if (!state.codingSessionIdsByThread || state.activeCodingSelectionRevision === undefined) state = { ...state,
    codingSessionIdsByThread: codingSessionMembership(state.codingSessionsById, undefined, state.codingSessionIdByThread),
    activeCodingSelectionRevision: 0,
  }
  switch (action.type) {
    case "ACP_THREAD_CREATED": {
      const {thread,requestId} = action
      if (state.connectionState !== "connected" || state.activeThreadId || !requestId || requestId !== thread.id ||
          action.threadRevision !== state.activeThreadSelectionRevision ||
          action.selectionRevision !== state.activeCodingSelectionRevision ||
          thread.project_id || thread.workspace_root || thread.trashed_at) return state
      const selected = selectThread(upsertThread(state,thread), thread.id, "created")
      return {...selected, navigationLayer:"session", navigationProjectId:null,
        codingCreatedThreadId:thread.id, codingDrafts:attachNewTask(state.codingDrafts,thread.id)}
    }
    case "ACP_PAIRING_CHANGED":
      return {...state, codingDrafts:{}, codingCreatedThreadId:undefined, codingSessionsById:{}, codingSessionIdByThread:{}, codingSessionIdsByThread:{},
        codingHistory:null, codingWorkspace:undefined, codingOperationError:null, codingManualEntry:null, workspaceHints:null,
        activeCodingSelectionRevision:state.activeCodingSelectionRevision+1,
        codingHistoryConnectionRevision:(state.codingHistoryConnectionRevision ?? 0)+1}
    case "ACP_DRAFT_RESTORE":
      return {...state,codingDrafts:restoreCodingDrafts(state.codingDrafts,action.snapshot)}
    case "ACP_DRAFT_FORGET":
    case "ACP_DRAFT_SUBMIT":
    case "ACP_DRAFT_EDIT":
    case "ACP_DRAFT_RELEASE":
    case "ACP_DRAFT_RECEIPT": {
      if (action.type !== "ACP_DRAFT_RECEIPT" && action.threadId !== (state.activeThreadId ?? "")) return state
      const drafts = editCodingDrafts(state.codingDrafts, action)
      return drafts === state.codingDrafts ? state : {...state, codingDrafts:drafts}
    }
    case "SET_WORKSPACE_HINTS": {
      const v = action.view
      if (v && (state.connectionState !== "connected" || state.activeThreadId !== v.threadId || state.activeThreadSelectionRevision !== v.revision)) return state
      return { ...state, workspaceHints: v }
    }
    case "OBSERVE_CODING_HISTORY_CONNECTION":
    case "SET_CONNECTION": {
      if (!["connected", "connecting", "disconnected"].includes(action.state)) return state
      const historyRevision = state.codingHistoryConnectionRevision ?? 0
      if (action.state !== "connected") state = { ...state, codingWorkspace:undefined, codingDrafts:disconnectDrafts(state.codingDrafts),
        codingSessionsById:disconnectTurns(state.codingSessionsById) }
      const codingHistoryConnectionRevision = action.state !== "connected" && state.connectionState === "connected"
        ? historyRevision + 1 : historyRevision
      // A short outage may be visible only to the connection broadcast, not
      // getStatus. Retire live controls and private challenge data on either.
      const fleetState = action.state === "connected" ? { offlineFleet: undefined } : {
        offlineFleet: state.offlineFleet ?? offlineFleetProgress(
          state.fleet, state.activeThreadId, state.threads.find(t => t.id === state.activeThreadId),
        ),
        fleet: null,
        fleetListOpen: false,
        inspectedWorkerId: null,
        inspectTokenTail: "",
        inspectLatestTool: "",
        pendingSecurityConfirmations: [],
      }
      // P1 C-RACE-02: drop sticky busy when companion disconnects — in-flight
      // map never gets chat.done/aborted over a dead socket.
      // Only the status action owns chat busy/stream cleanup.
      if (action.type === "SET_CONNECTION" && action.state === "disconnected") {
        return {
          ...state,
          workspaceHints: null,
          ...fleetState,
          connectionState: action.state,
          desktopMaximumExpiresAt: null,
          desktopLaunchOnly: false,
          computerCoordinateEnabled: null,
          appsPlatform: null,
          nativeApps: false,
          appEntries: [],
          appPresets: [],
          appCandidates: null,
          appRegistrySummary: null,
          configRevision: null,
          nativeChat: undefined,
          nativeCruise: undefined,
          configEpochInvalid: false,
          ...savesAfterConnectionDrop(state),
          codingHistoryConnectionRevision,
          codingHistory: null,
          isProcessing: false,
          processingStatus: null,
          threadBusyById: {},
          modelBusyByThreadId: {},
          uploadBusyByThreadId: {},
          pendingChatSends: markPendingChatSendsDisconnected(state.pendingChatSends),
          pendingUploads: markPendingUploadsDisconnected(state.pendingUploads),
          loopStatusByThreadId: {},
          loopSuggest: null,
          streamingContent: "",
          streamingReasoning: "",
          overlayStandby: null,
          computerTask: null,
          pendingThreadFork: null,
        }
      }
      // A short reconnect can land between two status polls, so the broadcast
      // (`OBSERVE_CODING_HISTORY_CONNECTION`) is the only trace of it: drop
      // revision baseline and mark pending sends/uploads disconnected (while
      // preserving #732 chat-observation isolation until authoritative idle
      // `SET_MESSAGES` or `SET_CONNECTION("disconnected")` settles busy/stream state — `R18-P1-07`, `R18-P1-09`).
      const leavingConnected =
        action.state === "disconnected" ||
        (action.state !== "connected" && state.connectionState === "connected")
      return { ...state, ...fleetState, connectionState: action.state, codingHistoryConnectionRevision,
        ...(action.state !== "connected" ? {
          configRevision: null, configEpochInvalid: false, nativeChat: undefined, nativeCruise: undefined,
          loopStatusByThreadId: {}, loopSuggest: null,
          ...(leavingConnected
            ? {
                pendingChatSends: markPendingChatSendsDisconnected(state.pendingChatSends),
                pendingUploads: markPendingUploadsDisconnected(state.pendingUploads),
              }
            : {}),
          ...savesAfterConnectionDrop(state),
        } : {}),
        codingHistory: action.state === "connected" ? state.codingHistory : null,
        workspaceHints: action.state === "connected" ? state.workspaceHints : null }
    }
    case "SET_DESKTOP_MAXIMUM": return { ...state, desktopMaximumExpiresAt: action.expiresAt, desktopLaunchOnly: action.launchOnly === true }
    case "SET_THREADS":
      return updateThreadList(state, Array.isArray(action.threads) ? action.threads : [], action.listScope)
    case "COMMIT_NAVIGATION": {
      const id = action.decision.activeThreadId
      const historyRequestId = action.historyRequestId && id && historySelectThreadId(action.historyRequestId) === id
        ? action.historyRequestId
        : undefined
      const selected = agentReducer(state, { type: "SET_ACTIVE_THREAD", threadId: id, ...(historyRequestId ? { historyRequestId } : {}) })
      return {
        ...selected,
        navigationLayer: action.decision.layer,
        navigationProjectId: null,
        navigationHomeCopy: action.decision.homeCopy,
        navigationRemembered: action.decision.remembered,
        messages: id ? selected.messages : [],
      }
    }
    case "NAVIGATE":
      return { ...state, navigationLayer: action.layer, navigationProjectId: action.projectId }
    case "REMEMBER_THREAD":
      if (state.navigationRemembered === action.threadId) return state
      return { ...state, navigationRemembered: action.threadId }
    case "SET_ACTIVE_THREAD": {
      const selected = selectThread(state, action.threadId, "select", action.historyRequestId)
      if (selected === state) return state
      if (selected.activeThreadId === state.activeThreadId &&
          selected.activeThreadSelectionRevision === state.activeThreadSelectionRevision) return selected
      return { ...selected, pendingThreadFork: null }
    }
    case "BEGIN_THREAD_FORK":
      if (!action.operationId || !action.sourceThread || action.sourceThread !== state.activeThreadId) return state
      return {
        ...state,
        pendingThreadFork: {
          operationId: action.operationId,
          sourceThread: action.sourceThread,
          selectionRevision: state.activeThreadSelectionRevision,
        },
      }
    case "FAIL_THREAD_FORK": {
      const pending = state.pendingThreadFork
      if (!pending || pending.operationId !== action.operationId || pending.sourceThread !== state.activeThreadId ||
          pending.selectionRevision !== state.activeThreadSelectionRevision) return state
      const message = { ...action.message, thread_id: pending.sourceThread, local_only: true }
      return agentReducer({ ...state, pendingThreadFork: null }, { type: "ADD_MESSAGE", message })
    }
    case "COMPLETE_THREAD_FORK": {
      const pending = state.pendingThreadFork
      const upserted = upsertThread(state, action.thread)
      if (action.operationId && action.operationId !== pending?.operationId) return upserted
      if (!pending || pending.sourceThread !== state.activeThreadId ||
          pending.selectionRevision !== state.activeThreadSelectionRevision) {
        return { ...upserted, pendingThreadFork: null }
      }
      const selected = selectThread(upserted, action.thread.id)
      return agentReducer({ ...selected, pendingThreadFork: null }, { type: "SET_MESSAGES", messages: action.messages })
    }
    case "APPLY_COMPOSER_LEASE": {
      if (action.threadId && state.activeThreadId && action.threadId !== state.activeThreadId) {
        return state
      }
      if (action.holder === "panel") {
        return state.overlayStandby ? { ...state, overlayStandby: null } : state
      }
      const label = overlayStandbyLabel("overlay")
      if (state.overlayStandby?.label === label) return state
      return { ...state, overlayStandby: { label } }
    }
    case "RECEIVE_THREAD_STREAM":
      return reduceThreadStream(state, action.threadId, action.event)
    case "ADD_MESSAGE": {
      const tid = action.message.thread_id
      const isDurableUser =
        action.message.role === "user" && !!tid && !isTempUserMessageId(action.message.id, tid)
      const recordThreadProvenance = (
        base: AgentState["provenanceByThreadId"],
        threadId: string | undefined,
        ids: Array<string | undefined>,
        prov: { private_material?: boolean; source_taints?: number },
      ): AgentState["provenanceByThreadId"] => {
        if (
          !threadId ||
          (prov.private_material === undefined && typeof prov.source_taints !== "number")
        ) {
          return base
        }
        const prevThreadMap = base?.[threadId] ?? {}
        let updatedThreadMap: Record<
          string,
          { private_material?: boolean; source_taints?: number }
        > | null = null
        for (const key of ids) {
          if (!key) continue
          const prevEntry = prevThreadMap[key]
          const mergedEntry = mergeMessageProvenance(prevEntry, prov)
          if (
            !prevEntry ||
            prevEntry.private_material !== mergedEntry.private_material ||
            prevEntry.source_taints !== mergedEntry.source_taints
          ) {
            if (!updatedThreadMap) updatedThreadMap = { ...prevThreadMap }
            updatedThreadMap[key] = mergedEntry
          }
        }
        if (!updatedThreadMap) return base
        return {
          ...(base ?? {}),
          [threadId]: updatedThreadMap,
        }
      }
      const lookupPendingProvenance = (
        clientIds: Array<string | undefined>,
      ): { private_material?: boolean; source_taints?: number } | undefined => {
        let acc: { private_material?: boolean; source_taints?: number } | undefined
        for (const cid of clientIds) {
          if (!cid) continue
          const pendingSend = state.pendingChatSends?.[cid]
          if (
            pendingSend &&
            (pendingSend.privateMaterial || typeof pendingSend.sourceTaints === "number")
          ) {
            acc = mergeMessageProvenance(acc, {
              ...(pendingSend.privateMaterial === true ? { private_material: true } : {}),
              ...(typeof pendingSend.sourceTaints === "number"
                ? { source_taints: pendingSend.sourceTaints }
                : {}),
            })
          }
          const pendingUpload = tid ? state.pendingUploads?.[tid] : undefined
          if (
            pendingUpload &&
            pendingUpload.messageId === cid &&
            (pendingUpload.privateMaterial || typeof pendingUpload.sourceTaints === "number")
          ) {
            acc = mergeMessageProvenance(acc, {
              ...(pendingUpload.privateMaterial === true ? { private_material: true } : {}),
              ...(typeof pendingUpload.sourceTaints === "number"
                ? { source_taints: pendingUpload.sourceTaints }
                : {}),
            })
          }
        }
        return acc
      }
      // Enrich durable `chat.user` with local pending-send / pending-upload / stored
      // provenance if the server echo omitted `private_material` / `source_taints`
      // (`R42-P1-07`, `R55-P0-01`).
      const storedThreadProv = tid ? state.provenanceByThreadId?.[tid] : undefined
      const priorStoredProv =
        action.message.role === "user" && storedThreadProv
          ? mergeMessageProvenance(
              storedThreadProv[action.message.id],
              action.message.client_message_id
                ? storedThreadProv[action.message.client_message_id]
                : undefined,
            )
          : undefined
      const pendingProvForMessage = isDurableUser
        ? lookupPendingProvenance([action.message.client_message_id, action.message.id])
        : undefined
      const mergedIncomingProv =
        action.message.role === "user"
          ? mergeMessageProvenance(
              mergeMessageProvenance(priorStoredProv, pendingProvForMessage),
              action.message,
            )
          : {}
      const incomingProvChanged =
        mergedIncomingProv.private_material !== action.message.private_material ||
        mergedIncomingProv.source_taints !== action.message.source_taints
      const incomingMessage: Message = incomingProvChanged
        ? { ...action.message, ...mergedIncomingProv }
        : action.message
      let nextProvenanceByThreadId =
        action.message.role === "user"
          ? recordThreadProvenance(
              state.provenanceByThreadId,
              tid,
              [incomingMessage.id, incomingMessage.client_message_id],
              mergeMessageProvenance(undefined, incomingMessage),
            )
          : state.provenanceByThreadId
      const retireAcceptedPending = (
        pending: AgentState["pendingChatSends"],
        ids: Array<string | undefined>,
      ): AgentState["pendingChatSends"] => {
        if (!pending) return pending
        let next = pending
        for (const id of ids) {
          if (id && id in next) {
            if (next === pending) next = { ...pending }
            delete next[id]
          }
        }
        return next
      }
      const retireAcceptedRestores = (
        restores: AgentState["composerRestores"],
        ids: Array<string | undefined>,
      ): AgentState["composerRestores"] => {
        if (!Array.isArray(restores) || restores.length === 0) return restores
        const accepted = new Set(ids.filter((id): id is string => Boolean(id)))
        if (accepted.size === 0) return restores
        const filtered = restores.filter(item => !accepted.has(item.id))
        return filtered.length === restores.length ? restores : filtered
      }
      const enrichAdoptedRow = (
        rows: Message[],
        adoptedId: string | undefined,
      ): { rows: Message[]; provByThread: AgentState["provenanceByThreadId"] } => {
        if (!isDurableUser || !adoptedId) {
          return { rows, provByThread: nextProvenanceByThreadId }
        }
        const adoptedProv = mergeMessageProvenance(
          storedThreadProv?.[adoptedId],
          lookupPendingProvenance([adoptedId]),
        )
        const target = rows.find(row => row.id === incomingMessage.id)
        const combinedProv = mergeMessageProvenance(target ?? incomingMessage, adoptedProv)
        const provByThread = recordThreadProvenance(
          nextProvenanceByThreadId,
          tid,
          [incomingMessage.id, incomingMessage.client_message_id, adoptedId],
          combinedProv,
        )
        if (
          target &&
          (combinedProv.private_material !== target.private_material ||
            combinedProv.source_taints !== target.source_taints)
        ) {
          return {
            rows: rows.map(row =>
              row.id === incomingMessage.id ? { ...row, ...combinedProv } : row,
            ),
            provByThread,
          }
        }
        return { rows, provByThread }
      }
      if (action.source === "chat.user" && tid !== state.activeThreadId) {
        const cached = state.messagesByThreadId[tid]
        const clientId = incomingMessage.client_message_id
        const hasCachedMatch =
          !!clientId &&
          !!cached?.some(row => row.role === "user" &&
            (row.id === clientId || row.client_message_id === clientId))
        // Allow durable host-persisted user turns started from another view into an
        // already-cached background thread so subsequent `tool.start` rows anchor to
        // the new user turn rather than the previous turn (`R16-P2-01`).
        const nextPending = isDurableUser
          ? retireAcceptedPending(state.pendingChatSends, [clientId])
          : state.pendingChatSends
        const nextRestores = isDurableUser
          ? retireAcceptedRestores(state.composerRestores, [clientId])
          : state.composerRestores
        if (!cached || (!hasCachedMatch && !isDurableUser)) {
          const nextModelBusy =
            isDurableUser && !state.modelBusyByThreadId?.[tid]
              ? { ...(state.modelBusyByThreadId ?? {}), [tid]: true }
              : state.modelBusyByThreadId
          const nextBusy =
            isDurableUser && !state.threadBusyById[tid]
              ? { ...state.threadBusyById, [tid]: true }
              : state.threadBusyById
          if (
            nextPending === state.pendingChatSends &&
            nextRestores === state.composerRestores &&
            nextModelBusy === state.modelBusyByThreadId &&
            nextBusy === state.threadBusyById &&
            nextProvenanceByThreadId === state.provenanceByThreadId
          ) {
            return state
          }
          return {
            ...state,
            ...(nextPending !== state.pendingChatSends ? { pendingChatSends: nextPending } : {}),
            ...(nextRestores !== state.composerRestores ? { composerRestores: nextRestores } : {}),
            ...(nextModelBusy !== state.modelBusyByThreadId ? { modelBusyByThreadId: nextModelBusy } : {}),
            ...(nextBusy !== state.threadBusyById ? { threadBusyById: nextBusy } : {}),
            ...(nextProvenanceByThreadId !== state.provenanceByThreadId
              ? { provenanceByThreadId: nextProvenanceByThreadId }
              : {}),
          }
        }
        const rawMessages = addTranscriptMessage(cached, incomingMessage, action.source)
        const adopted = isDurableUser
          ? rawMessages.find(row => row.id === incomingMessage.id)?.client_message_id
          : undefined
        const enrichedBg = enrichAdoptedRow(rawMessages, adopted)
        const messages = enrichedBg.rows
        nextProvenanceByThreadId = enrichedBg.provByThread
        const settledPending = isDurableUser
          ? retireAcceptedPending(nextPending, [adopted])
          : nextPending
        const settledRestores = isDurableUser
          ? retireAcceptedRestores(nextRestores, [adopted])
          : nextRestores
        const busyChanged = isDurableUser && !state.threadBusyById[tid]
        const modelBusyChanged = isDurableUser && !state.modelBusyByThreadId?.[tid]
        if (
          messages === cached &&
          settledPending === state.pendingChatSends &&
          settledRestores === state.composerRestores &&
          !busyChanged &&
          !modelBusyChanged &&
          nextProvenanceByThreadId === state.provenanceByThreadId
        ) return state
        return {
          ...state,
          ...(messages !== cached ? { messagesByThreadId: { ...state.messagesByThreadId, [tid]: messages } } : {}),
          ...(settledPending !== state.pendingChatSends ? { pendingChatSends: settledPending } : {}),
          ...(settledRestores !== state.composerRestores ? { composerRestores: settledRestores } : {}),
          ...(busyChanged ? { threadBusyById: { ...state.threadBusyById, [tid]: true } } : {}),
          ...(modelBusyChanged ? { modelBusyByThreadId: { ...(state.modelBusyByThreadId ?? {}), [tid]: true } } : {}),
          ...(nextProvenanceByThreadId !== state.provenanceByThreadId
            ? { provenanceByThreadId: nextProvenanceByThreadId }
            : {}),
        }
      }
      const rawMessages = addTranscriptMessage(state.messages, incomingMessage, action.source)
      const adoptedClientId = isDurableUser
        ? rawMessages.find(row => row.id === incomingMessage.id)?.client_message_id
        : undefined
      const enrichedActive = enrichAdoptedRow(rawMessages, adoptedClientId)
      const messages = enrichedActive.rows
      nextProvenanceByThreadId = enrichedActive.provByThread
      const nextPending = isDurableUser
        ? retireAcceptedPending(state.pendingChatSends, [incomingMessage.client_message_id, adoptedClientId])
        : state.pendingChatSends
      const nextRestores = isDurableUser
        ? retireAcceptedRestores(state.composerRestores, [incomingMessage.client_message_id, adoptedClientId])
        : state.composerRestores
      const next =
        messages === state.messages &&
        nextPending === state.pendingChatSends &&
        nextRestores === state.composerRestores &&
        nextProvenanceByThreadId === state.provenanceByThreadId
          ? state
          : {
              ...state,
              ...(messages !== state.messages ? { messages } : {}),
              ...(nextPending !== state.pendingChatSends ? { pendingChatSends: nextPending } : {}),
              ...(nextRestores !== state.composerRestores ? { composerRestores: nextRestores } : {}),
              ...(nextProvenanceByThreadId !== state.provenanceByThreadId
                ? { provenanceByThreadId: nextProvenanceByThreadId }
                : {}),
            }
      let cleared = action.message.role === "user" && tid ? withoutRunTerminal(next, tid) : next
      if (cleared.overlayStandby && isPanelOriginUserMessage(action.message)) cleared = { ...cleared, overlayStandby: null }
      if (action.source === "chat.user") {
        // Establish authoritative model-run busy ownership on durable `chat.user` acceptance
        // BEFORE the first token arrives so an unrelated local upload failure cannot retire
        // the active model run's Stop button (`R35-P1-05`).
        const modelBusyByThreadId =
          isDurableUser && !cleared.modelBusyByThreadId?.[tid]
            ? { ...(cleared.modelBusyByThreadId ?? {}), [tid]: true }
            : cleared.modelBusyByThreadId
        return {
          ...cleared,
          isProcessing: true,
          threadBusyById: cleared.threadBusyById[tid] ? cleared.threadBusyById : { ...cleared.threadBusyById, [tid]: true },
          ...(modelBusyByThreadId !== cleared.modelBusyByThreadId ? { modelBusyByThreadId } : {}),
        }
      }
      return cleared
    }
    case "ENQUEUE_THREAD_NOTICE": {
      const tid = action.threadId
      if (!tid) return state
      const noticeRow: Message = { ...action.message, thread_id: tid, local_only: true }
      if (tid === state.activeThreadId) {
        const messages = addTranscriptMessage(state.messages, noticeRow)
        return messages === state.messages ? state : { ...state, messages }
      }
      // Retain background transport notices outside the 2-entry transcript LRU so
      // eviction never drops them and we never insert an untracked cache key (`R35-P2-02`).
      let next = enqueuePendingThreadNotice(state, tid, noticeRow)
      if (!Object.hasOwn(next.messagesByThreadId, tid)) return next
      const cached = next.messagesByThreadId[tid]!
      const updated = addTranscriptMessage(cached, noticeRow)
      if (updated === cached) return next
      return {
        ...next,
        messagesByThreadId: { ...next.messagesByThreadId, [tid]: updated },
      }
    }
    case "REMOVE_MESSAGE": {
      const cleaned = removeMessageFromStore(state.messages, state.messagesByThreadId, action.id, action.threadId)
      let nextProvByThread = state.provenanceByThreadId
      const provTid = action.threadId || state.activeThreadId
      if (provTid && nextProvByThread?.[provTid]) {
        const removedRow =
          state.messages.find(m => m.id === action.id) ??
          state.messagesByThreadId[provTid]?.find(m => m.id === action.id)
        const threadMap = nextProvByThread[provTid]!
        if (
          action.id in threadMap ||
          (removedRow?.client_message_id && removedRow.client_message_id in threadMap)
        ) {
          const updatedMap = { ...threadMap }
          delete updatedMap[action.id]
          if (removedRow?.client_message_id) delete updatedMap[removedRow.client_message_id]
          nextProvByThread = { ...nextProvByThread }
          if (Object.keys(updatedMap).length > 0) nextProvByThread[provTid] = updatedMap
          else delete nextProvByThread[provTid]
        }
      }
      return {
        ...state,
        messages: cleaned.messages,
        messagesByThreadId: cleaned.messagesByThreadId,
        ...(nextProvByThread !== state.provenanceByThreadId
          ? { provenanceByThreadId: nextProvByThread }
          : {}),
      }
    }
    case "UPDATE_MESSAGE":
      return {
        ...state,
        messages: state.messages.map(m =>
          m.id === action.id ? { ...m, content: action.content } : m
        ),
      }
    case "UPDATE_TOOL_CALL": {
      const updated = updateToolCallInStore(
        state.messages,
        state.messagesByThreadId,
        state.activeThreadId,
        action.threadId,
        action.messageId,
        action.toolCallId,
        action.updates,
      )
      const activeBrowser =
        action.browserAt !== undefined && (!action.threadId || action.threadId === state.activeThreadId)
      if (!updated.changed && !activeBrowser) return state
      return {
        ...state,
        ...(activeBrowser ? { lastBrowserToolAt: action.browserAt } : {}),
        ...(updated.messagesChanged ? { messages: updated.messages } : {}),
        ...(updated.cacheChanged ? { messagesByThreadId: updated.messagesByThreadId } : {}),
      }
    }
    case "SET_MESSAGES": {
      if (action.threadId !== undefined && action.threadId !== state.activeThreadId) return state
      if (action.requestId && state.historyRequestId && action.requestId !== state.historyRequestId) return state
      // Only the chip this history load displayed. A workspace or run prompt that
      // replaced it must stay when the transcript arrives.
      const clearHistoryStatus = !state.isProcessing &&
        state.historyStatusOwner != null &&
        state.processingStatus === state.historyStatusOwner
      let merged = mergeHydratedMessages(state.messages, action.messages)
      // Collect confirmed durable user client_message_ids (both active rows and durably
      // retired submissions from consecutive accepted edits/regens, `R45-P1-04`).
      const durableClientIds = new Set<string>()
      for (const m of merged) {
        if (m.role === "user" && m.client_message_id && !isTempUserMessageId(m.id, m.thread_id)) {
          durableClientIds.add(m.client_message_id)
        }
      }
      if (Array.isArray(action.retiredClientMessageIds)) {
        for (const cid of action.retiredClientMessageIds) {
          if (typeof cid === "string" && cid) durableClientIds.add(cid)
        }
      }
      // 1. Retire pending sends whose durable `client_message_id` is now confirmed in history (`R16-P1-09`),
      //    plus accepted edited-regeneration sends correlated to the EXACT `regenTargetMessageId` (`R41-P1-07`, `R42-P1-06`).
      let nextPending = state.pendingChatSends
      if (nextPending) {
        const durableUserById = new Map<string, Message>()
        for (const m of merged) {
          if (m.role === "user" && !isTempUserMessageId(m.id, m.thread_id)) {
            durableUserById.set(m.id, m)
          }
        }
        for (const cid of durableClientIds) {
          if (cid in nextPending) {
            if (nextPending === state.pendingChatSends) nextPending = { ...nextPending }
            delete nextPending[cid]
          }
        }
        for (const [reqId, entry] of Object.entries(nextPending)) {
          if (
            entry.regen === true &&
            entry.threadId === (action.threadId || state.activeThreadId) &&
            entry.regenTargetMessageId
          ) {
            const targetRow = durableUserById.get(entry.regenTargetMessageId)
            const contentChanged =
              entry.regenPriorText === undefined || entry.regenPriorText !== entry.text
            if (
              targetRow &&
              targetRow.content === entry.text &&
              (contentChanged || action.runStatus === "llm")
            ) {
              if (nextPending === state.pendingChatSends) nextPending = { ...nextPending }
              delete nextPending[reqId]
            }
          }
        }
      }
      // 2. Reconcile disconnected pending sends AND disconnected pending uploads for the hydrated
      //    thread (`R17-P1-12`, `R18-P1-09`): restore missing captions/drafts with provenance and
      //    retire unpersisted ghost temp bubbles without auto-resending.
      const hydrateOwner = action.threadId || state.activeThreadId
      // Before retiring pending uploads or pending sends confirmed by hydrated history,
      // union their recorded provenance AND any LRU-independent `provenanceByThreadId`
      // records onto matching durable user rows so legacy history (across 1st, 2nd, or
      // post-eviction hydrations) can NEVER drop `VisualFrames` / private provenance
      // (`R53-P0-03`, `R54-P0-02`).
      const storedProvMap = hydrateOwner ? state.provenanceByThreadId?.[hydrateOwner] : undefined
      const pendingProvByClientId = new Map<
        string,
        { private_material?: boolean; source_taints?: number }
      >()
      if (hydrateOwner && state.pendingUploads && hydrateOwner in state.pendingUploads) {
        const up = state.pendingUploads[hydrateOwner]!
        if (up.messageId && (up.privateMaterial || typeof up.sourceTaints === "number")) {
          pendingProvByClientId.set(up.messageId, {
            ...(up.privateMaterial ? { private_material: true } : {}),
            ...(typeof up.sourceTaints === "number" ? { source_taints: up.sourceTaints } : {}),
          })
        }
      }
      if (hydrateOwner && state.pendingChatSends) {
        for (const [reqId, entry] of Object.entries(state.pendingChatSends)) {
          if (
            entry.threadId === hydrateOwner &&
            (entry.privateMaterial || typeof entry.sourceTaints === "number")
          ) {
            const entryProv = {
              ...(entry.privateMaterial ? { private_material: true } : {}),
              ...(typeof entry.sourceTaints === "number"
                ? { source_taints: entry.sourceTaints }
                : {}),
            }
            pendingProvByClientId.set(
              reqId,
              mergeMessageProvenance(pendingProvByClientId.get(reqId), entryProv),
            )
            if (entry.regen === true && entry.regenTargetMessageId) {
              pendingProvByClientId.set(
                entry.regenTargetMessageId,
                mergeMessageProvenance(
                  pendingProvByClientId.get(entry.regenTargetMessageId),
                  entryProv,
                ),
              )
            }
          }
        }
      }
      if (pendingProvByClientId.size > 0 || storedProvMap) {
        merged = merged.map(row => {
          if (row.role !== "user") return row
          const fromStoredById = storedProvMap?.[row.id]
          const fromStoredByClient = row.client_message_id
            ? storedProvMap?.[row.client_message_id]
            : undefined
          const fromPending = mergeMessageProvenance(
            pendingProvByClientId.get(row.id),
            row.client_message_id ? pendingProvByClientId.get(row.client_message_id) : undefined,
          )
          const hasPending =
            fromPending.private_material !== undefined ||
            typeof fromPending.source_taints === "number"
          if (!fromStoredById && !fromStoredByClient && !hasPending) return row
          const combined = mergeMessageProvenance(
            mergeMessageProvenance(fromStoredById, fromStoredByClient),
            hasPending ? fromPending : undefined,
          )
          const prov = mergeMessageProvenance(row, combined)
          if (
            prov.private_material === row.private_material &&
            prov.source_taints === row.source_taints
          ) {
            return row
          }
          return { ...row, ...prov }
        })
      }
      let nextRestores = state.composerRestores
      // Authoritative history confirmation (`durableClientIds`) always supersedes any
      // speculative composer restore for that exact submission ID (`R44-P1-04`).
      if (durableClientIds.size > 0 && Array.isArray(nextRestores) && nextRestores.length > 0) {
        const filtered = nextRestores.filter((r) => !durableClientIds.has(r.id))
        if (filtered.length !== nextRestores.length) {
          nextRestores = filtered
        }
      }
      let nextPendingUploads = state.pendingUploads
      let nextUploadClearSeq = state.composerUploadClearSeq
      let nextUploadClearByThread = state.composerUploadClearByThread
      const lostTempIds = new Set<string>()
      if (hydrateOwner && nextPending) {
        for (const [reqId, entry] of Object.entries(nextPending)) {
          if (
            (entry.disconnected === true || entry.indeterminate === true) &&
            entry.threadId === hydrateOwner
          ) {
            if (entry.queued === true && action.runStatus === "llm") {
              // Authoritative history confirmed this queued send is NOT yet persisted
              // while its predecessor still runs; mark it eligible for predecessor-terminal
              // reconciliation on this connection (`R18-P1-07`, `R46-P1-07`).
              if (entry.disconnected === true && entry.hydratedAfterDisconnect !== true) {
                if (nextPending === state.pendingChatSends) nextPending = { ...nextPending }
                nextPending[reqId] = { ...entry, hydratedAfterDisconnect: true }
              }
              continue
            }
            if (entry.indeterminate === true && action.runStatus === "llm") {
              continue
            }
            if (nextPending === state.pendingChatSends) nextPending = { ...nextPending }
            delete nextPending[reqId]
            lostTempIds.add(reqId)
            const existingRestores = Array.isArray(nextRestores) ? nextRestores : []
            nextRestores = enqueueComposerRestore(existingRestores, {
              id: entry.id,
              threadId: entry.threadId,
              text: entry.text,
              ...(entry.privateMaterial ? { privateMaterial: true } : {}),
              ...(typeof entry.sourceTaints === "number" ? { sourceTaints: entry.sourceTaints } : {}),
              ...(entry.threadRefs?.length ? { threadRefs: entry.threadRefs } : {}),
            })
          }
        }
      }
      if (hydrateOwner && nextPendingUploads && hydrateOwner in nextPendingUploads) {
        const up = nextPendingUploads[hydrateOwner]!
        if (durableClientIds.has(up.messageId)) {
          const { [hydrateOwner]: _accepted, ...restUploads } = nextPendingUploads
          nextPendingUploads = restUploads
          const byThread = nextUploadClearByThread ?? {}
          nextUploadClearSeq = nextUploadClearSeq + 1
          nextUploadClearByThread = {
            ...byThread,
            [hydrateOwner]: (byThread[hydrateOwner] ?? 0) + 1,
          }
        } else if (up.disconnected === true) {
          const { [hydrateOwner]: _lost, ...restUploads } = nextPendingUploads
          nextPendingUploads = restUploads
          lostTempIds.add(up.messageId)
          if (up.composerText) {
            const existingRestores = Array.isArray(nextRestores) ? nextRestores : []
            nextRestores = enqueueComposerRestore(existingRestores, {
              id: up.messageId,
              threadId: hydrateOwner,
              text: up.composerText,
              ...(up.privateMaterial ? { privateMaterial: true } : {}),
              ...(typeof up.sourceTaints === "number" ? { sourceTaints: up.sourceTaints } : {}),
              ...(up.threadRefs?.length ? { threadRefs: up.threadRefs } : {}),
            })
          }
        }
      }
      if (lostTempIds.size > 0) {
        merged = merged.filter(
          row => !(lostTempIds.has(row.id) && isTempUserMessageId(row.id, row.thread_id)),
        )
      }
      // Drain any background-thread local failure notices saved outside the 2-entry
      // transcript LRU so LRU eviction never loses an upload error notice (`R34-P2-04`).
      let nextPendingNotices = state.pendingThreadNoticesById
      if (hydrateOwner && nextPendingNotices && nextPendingNotices[hydrateOwner]?.length) {
        for (const notice of nextPendingNotices[hydrateOwner]!) {
          merged = addTranscriptMessage(merged, notice)
        }
        const { [hydrateOwner]: _drained, ...restNotices } = nextPendingNotices
        nextPendingNotices = restNotices
      }
      let cache = state.messagesByThreadId
      let order = state.messagesCacheOrder
      if (state.activeThreadId) {
        const stashed = cacheThreadMessages(cache, order, state.activeThreadId, merged)
        cache = stashed.cache
        order = stashed.order
      }
      // Persist merged user-message provenance outside the 2-entry LRU and prune entries
      // for permanently retired messages no longer present in authoritative history or
      // active pending sends/uploads (`R54-P0-02`).
      let nextProvenanceByThreadId = state.provenanceByThreadId
      if (hydrateOwner) {
        const nextThreadProv: Record<
          string,
          { private_material?: boolean; source_taints?: number }
        > = {}
        for (const row of merged) {
          if (
            row.role === "user" &&
            (row.private_material !== undefined || typeof row.source_taints === "number")
          ) {
            const entry = mergeMessageProvenance(undefined, row)
            nextThreadProv[row.id] = mergeMessageProvenance(nextThreadProv[row.id], entry)
            if (row.client_message_id) {
              nextThreadProv[row.client_message_id] = mergeMessageProvenance(
                nextThreadProv[row.client_message_id],
                entry,
              )
            }
          }
        }
        if (nextPendingUploads && hydrateOwner in nextPendingUploads) {
          const up = nextPendingUploads[hydrateOwner]!
          if (up.messageId && (up.privateMaterial || typeof up.sourceTaints === "number")) {
            nextThreadProv[up.messageId] = mergeMessageProvenance(nextThreadProv[up.messageId], {
              ...(up.privateMaterial ? { private_material: true } : {}),
              ...(typeof up.sourceTaints === "number" ? { source_taints: up.sourceTaints } : {}),
            })
          }
        }
        if (nextPending) {
          for (const [reqId, entry] of Object.entries(nextPending)) {
            if (
              entry.threadId === hydrateOwner &&
              (entry.privateMaterial || typeof entry.sourceTaints === "number")
            ) {
              nextThreadProv[reqId] = mergeMessageProvenance(nextThreadProv[reqId], {
                ...(entry.privateMaterial ? { private_material: true } : {}),
                ...(typeof entry.sourceTaints === "number"
                  ? { source_taints: entry.sourceTaints }
                  : {}),
              })
            }
          }
        }
        if (Object.keys(nextThreadProv).length > 0) {
          nextProvenanceByThreadId = {
            ...(state.provenanceByThreadId ?? {}),
            [hydrateOwner]: nextThreadProv,
          }
        } else if (state.provenanceByThreadId && hydrateOwner in state.provenanceByThreadId) {
          const { [hydrateOwner]: _empty, ...restProv } = state.provenanceByThreadId
          nextProvenanceByThreadId = restProv
        }
      }
      const hydrated = {
        ...state,
        messages: merged,
        ...(nextPending !== state.pendingChatSends ? { pendingChatSends: nextPending } : {}),
        ...(nextPendingUploads !== state.pendingUploads ? { pendingUploads: nextPendingUploads } : {}),
        ...(nextUploadClearSeq !== state.composerUploadClearSeq ? { composerUploadClearSeq: nextUploadClearSeq } : {}),
        ...(nextUploadClearByThread !== state.composerUploadClearByThread
          ? { composerUploadClearByThread: nextUploadClearByThread }
          : {}),
        ...(nextRestores !== state.composerRestores ? { composerRestores: nextRestores } : {}),
        ...(nextPendingNotices !== state.pendingThreadNoticesById
          ? { pendingThreadNoticesById: nextPendingNotices }
          : {}),
        ...(nextProvenanceByThreadId !== state.provenanceByThreadId
          ? { provenanceByThreadId: nextProvenanceByThreadId }
          : {}),
        messagesByThreadId: cache,
        messagesCacheOrder: order,
        hydrating: false,
        historyLoadStatus: "ready" as const,
        historyStatusOwner: null,
        processingStatus: clearHistoryStatus ? null : state.processingStatus,
      }
      // The run & upload snapshots travel with this receipt. A rejected request id never reaches here.
      const hasRunStatus = action.runStatus === "llm" || action.runStatus === "idle"
      const hasUploadStatus =
        action.uploadStatus === "parsing" ||
        action.uploadStatus === "staging" ||
        action.uploadStatus === "idle"
      if (!hasRunStatus && !hasUploadStatus) return hydrated
      const owner = action.threadId || state.activeThreadId
      if (!owner) return hydrated
      // Represent model-run busy and upload/parse activity separately (`R19-P2-01`, `R34-P1-07`).
      const hasLiveConnectedUpload = Boolean(
        hydrated.pendingUploads[owner] && hydrated.pendingUploads[owner]!.disconnected !== true,
      )
      const prevModelBusy = hydrated.modelBusyByThreadId ?? {}
      const nextModelBusy = { ...prevModelBusy }
      if (action.runStatus === "llm") nextModelBusy[owner] = true
      else if (action.runStatus === "idle") delete nextModelBusy[owner]

      const prevUploadBusy = hydrated.uploadBusyByThreadId ?? {}
      const nextUploadBusy = { ...prevUploadBusy }
      if (action.uploadStatus === "parsing" || action.uploadStatus === "staging") {
        nextUploadBusy[owner] = {
          ...(action.uploadId ? { uploadId: action.uploadId } : {}),
          ...(action.uploadRequestId ? { requestId: action.uploadRequestId } : {}),
        }
      } else if (action.uploadStatus === "idle" || (action.runStatus === "idle" && !hasLiveConnectedUpload)) {
        delete nextUploadBusy[owner]
      } else if (hasLiveConnectedUpload && hydrated.pendingUploads[owner]) {
        nextUploadBusy[owner] = {
          ...(hydrated.pendingUploads[owner]!.uploadId
            ? { uploadId: hydrated.pendingUploads[owner]!.uploadId }
            : {}),
          requestId: hydrated.pendingUploads[owner]!.messageId,
        }
      }

      const effectiveBusy = Boolean(
        nextModelBusy[owner] || nextUploadBusy[owner] || hasLiveConnectedUpload,
      )
      const withTracked: AgentState = {
        ...hydrated,
        modelBusyByThreadId: nextModelBusy,
        uploadBusyByThreadId: nextUploadBusy,
      }
      const busySynced = setThreadBusy(withTracked, owner, effectiveBusy)
      if (!effectiveBusy) {
        // Authoritative idle hydration clears sticky local processing/streaming state
        // for the active thread so fast reconnects never get stuck busy (`R18-P1-07`).
        const clearedIdle =
          owner === busySynced.activeThreadId
            ? {
                ...busySynced,
                isProcessing: false,
                processingStatus: null,
                streamingContent: "",
                streamingReasoning: "",
              }
            : busySynced
        return retireRunningTools(clearedIdle, owner, "run_completed")
      }
      return busySynced
    }
    case "SET_HISTORY_REQUEST":
      if (!state.activeThreadId || historySelectThreadId(action.requestId) !== state.activeThreadId) return state
      if (action.requestId === state.historyRequestId) return state
      return { ...state, historyRequestId: action.requestId }
    case "HYDRATE_FAILED": {
      if (action.threadId !== state.activeThreadId) return state
      if (action.requestId && state.historyRequestId && action.requestId !== state.historyRequestId) return state
      if (action.uncorrelated && !state.hydrating &&
          state.historyLoadStatus !== "refresh" && state.historyLoadStatus !== "retry") return state
      if (action.retryable && state.historyLoadStatus !== "retry" && state.historyLoadStatus !== "failed") {
        return { ...state, historyLoadStatus: "retry" }
      }
      const historyStatus = action.recovery || "加载失败"
      return {
        ...state,
        hydrating: false,
        historyLoadStatus: "failed",
        historyStatusOwner: state.isProcessing ? state.historyStatusOwner : historyStatus,
        processingStatus: state.isProcessing ? state.processingStatus : historyStatus,
      }
    }
    case "SET_SKILLS":
      // Guard: skill.list / error payloads may omit skills → never leave non-iterable state
      // (App.tsx spreads state.skills into slashSkills; undefined throws "is not iterable").
      return { ...state, skills: Array.isArray(action.skills) ? action.skills : [],
        nativeDocuments: action.nativeDocuments ?? state.nativeDocuments }
    case "TOGGLE_SKILL":
      return {
        ...state,
        activeSkillIds: state.activeSkillIds.includes(action.skillId)
          ? state.activeSkillIds.filter(id => id !== action.skillId)
          : [...state.activeSkillIds, action.skillId],
      }
    case "SET_OPERATIONS":
      return { ...state, operations: action.operations,
        historyRead: { ...state.historyRead, operations: action.read ?? { status: "ready" } } }
    case "SET_FAILURE_EVENTS":
      return { ...state, failureEvents: action.events,
        historyRead: { ...state.historyRead, events: action.read ?? { status: "ready" } } }
    case "SET_HISTORY_READ":
      return { ...state, historyRead: { ...state.historyRead, [action.section]: action.read } }
    case "SET_CONFIG":
      return { ...state, config: { ...state.config, ...action.config } }
    case "SET_NATIVE_CRUISE":
      if (state.connectionState !== "connected" || !state.configRevision || state.configEpochInvalid ||
          !state.config.native_approval_policy) return state
      return { ...state, nativeCruise: action.status }
    case "EXPIRE_NATIVE_CRUISE":
      return state.nativeCruise?.revision === action.revision ? { ...state, nativeCruise: undefined } : state
    case "SET_CONFIG_SNAPSHOT": {
      const pending = state.settingsSave.pending
      const matched = !!pending && !!action.id && action.id === pending.id
      if (state.configEpochInvalid) return state
      if (state.configRevision) {
        const order = action.revision ? compareSettingsRevisions(state.configRevision, action.revision) : "unordered"
        if (order === "older" || order === "unordered") {
          return { ...state,
            // An unorderable epoch needs a fresh connection/snapshot before saving.
            configRevision: order === "unordered" ? null : state.configRevision,
            nativeChat: order === "unordered" ? undefined : state.nativeChat,
            nativeCruise: order === "unordered" ? undefined : state.nativeCruise,
            configEpochInvalid: order === "unordered",
            settingsSave: matched || (order === "unordered" && pending)
              ? { status: "unknown", pending: null } : state.settingsSave,
          }
        }
      }
      const config = { ...state.config, ...action.config }
      // Missing revision cannot provide any cross-writer guarantee. Do not let
      // a legacy snapshot erase an in-memory draft or make it saveable.
      const draft = state.settingsDraft
      const revision = action.revision
      const opaque = new Set<keyof LLMConfig>(["api_key", "vision_api_key"])
      const settingsDraft = draft && revision
        ? matched && !action.conflict
          ? acknowledgeSettingsSubmission(draft, pending!, action.id!, config, revision, opaque, new Set(action.confirmedSecrets ?? []), action.appliedRevision)
          : receiveSettingsSnapshot(draft, config, revision, opaque)
        : draft
      let settingsSave = state.settingsSave
      if (matched) {
        const status = !revision || !settingsDraft ? "unknown" : action.conflict ? "conflict"
          : Object.keys(settingsDraft.dirty).length || Object.keys(settingsDraft.conflicts).length ? "review" : "saved"
        settingsSave = { status, pending: null }
      }
      let immediateSave = state.immediateSave
      if (immediateSave && action.id && action.id === immediateSave.id && isImmediateSaveInFlight(immediateSave)) {
        immediateSave = action.conflict
          ? { ...immediateSave, conflict: true }
          : { ...immediateSave, matchedRevision: revision ?? immediateSave.matchedRevision }
      }
      return { ...state, config, configRevision: revision, settingsDraft, settingsSave, immediateSave,
        nativeChat: revision && action.config.native_approval_policy ? action.nativeChat : undefined,
        nativeCruise: revision && action.config.native_approval_policy && state.connectionState === "connected"
          ? action.nativeCruise : undefined,
        sendShortcut: action.sendShortcut ?? state.sendShortcut,
        conversationFontSize: action.conversationFontSize ?? state.conversationFontSize }
    }
    case "BEGIN_SETTINGS_DRAFT":
      return state.settingsDraft || !state.configHydratedFromCompanion ? state : {
        ...state, settingsDraft: createSettingsDraft(state.config, state.configRevision ?? ""),
      }
    case "END_SETTINGS_DRAFT":
      return { ...state, settingsDraft: null, settingsSave: { status: "idle", pending: null } }
    case "SETTINGS_SAVE_RETRY":
      return state.settingsSave.pending ? state : { ...state, settingsSave: { status: "idle", pending: null } }
    case "EDIT_SETTINGS_DRAFT": {
      if (!state.configHydratedFromCompanion) return state
      const draft = state.settingsDraft ?? createSettingsDraft(state.config, state.configRevision ?? "")
      return { ...state, settingsDraft: editSettingsDraft(draft, action.config),
        settingsSave: state.settingsSave.status === "saved" ? { status: "idle", pending: null } : state.settingsSave }
    }
    case "BEGIN_SETTINGS_SAVE":
      return !state.settingsDraft || state.settingsSave.pending || state.connectionState !== "connected" ||
        !state.configRevision || state.configRevision !== action.submission.revision ||
        Object.keys(state.settingsDraft.conflicts).length ? state : {
          ...state, settingsSave: { status: "pending", pending: action.submission },
        }
    case "BEGIN_IMMEDIATE_SAVE":
      if (isImmediateSaveInFlight(state.immediateSave) || state.connectionState !== "connected" ||
        !state.configRevision || state.configRevision !== action.revision) return state
      return { ...state, immediateSave: {
        id: action.id, baseRevision: action.revision, patch: action.patch, status: "sending",
        matchedRevision: null, conflict: false, error: null, audit: action.audit ?? null,
      } }
    case "IMMEDIATE_SAVE_ACCEPTED":
      return !state.immediateSave || state.immediateSave.id !== action.id || state.immediateSave.status !== "sending" ? state : {
        ...state, immediateSave: { ...state.immediateSave, status: "accepted" },
      }
    case "IMMEDIATE_SAVE_CONFIRMED":
      return !state.immediateSave || state.immediateSave.id !== action.id || state.immediateSave.status !== "accepted" ? state : {
        ...state, immediateSave: { ...state.immediateSave, status: "confirmed", error: null },
      }
    case "SETTINGS_SAVE_UNKNOWN": {
      const error = action.error || "这次设置没有被确认"
      const immediateSave = state.immediateSave && state.immediateSave.id === action.id && isImmediateSaveInFlight(state.immediateSave)
        ? { ...state.immediateSave, status: "unknown" as const, error, matchedRevision: null, conflict: false }
        : state.immediateSave
      if (state.settingsSave.pending?.id !== action.id) return { ...state, immediateSave }
      return { ...state, immediateSave, settingsSave: { status: "unknown", pending: null } }
    }
    case "RESOLVE_SETTINGS_CONFLICT":
      return state.settingsDraft ? {
        ...state, settingsDraft: resolveSettingsConflict(state.settingsDraft, action.key, action.choice),
      } : state
    case "SET_UNATTENDED_STATUS":
      return { ...state, unattended: action.unattended }
    case "SET_CONTEXT_COMPACTED":
      return {
        ...state,
        contextCompactedByThreadId: {
          ...state.contextCompactedByThreadId,
          [action.threadId]: {
            droppedCount: action.droppedCount,
            tokensBefore: action.tokensBefore,
            tokensAfter: action.tokensAfter,
            at: Date.now(),
            shrunk: action.shrunk,
            mode: action.mode,
            rollingSummary: action.rollingSummary,
            handoff: action.handoff,
          },
        },
      }
    case "CLEAR_CONTEXT_COMPACTED": {
      if (!state.contextCompactedByThreadId[action.threadId]) return state
      const next = { ...state.contextCompactedByThreadId }
      delete next[action.threadId]
      return { ...state, contextCompactedByThreadId: next }
    }
    case "SET_LOOP_STATUS": {
      if (!action.threadId) return state
      return {
        ...state,
        loopStatusByThreadId: {
          ...state.loopStatusByThreadId,
          [action.threadId]: action.view,
        },
      }
    }
    case "SET_LOOP_SUGGEST": {
      if (!action.threadId) return state
      // Only the ACTIVE thread's card renders; a stale frame for a background
      // thread is dropped rather than resurrected on switch.
      if (action.threadId !== state.activeThreadId) return state
      return {
        ...state,
        loopSuggest: {
          threadId: action.threadId,
          unticked: action.unticked,
          budgetStopped: action.budgetStopped === true,
          at: Date.now(),
        },
      }
    }
    case "CLEAR_LOOP_SUGGEST":
      return state.loopSuggest ? { ...state, loopSuggest: null } : state
    case "SET_OBSIDIAN_PROFILE_STATUS":
      return { ...state, obsidianProfileStatus: action.status }
    case "SET_KNOWLEDGE_IMPORT_STATUS":
      return { ...state, knowledgeImportStatus: action.status }
    case "SET_KNOWLEDGE_PREVIEW": {
      // #271 late-reply guard: a companion reply carries the request id; apply
      // it only while that request is still pending. Id-less dispatches (local
      // sentinels, id-less fallback errors from older companions) always apply.
      if (action.replyId && action.replyId !== state.knowledgePreviewPendingId) {
        return state
      }
      const isNewRequest = typeof action.pendingId === "string"
      const prev = state.knowledgePreview || {
        title: "",
        description: "",
        preview: "",
        char_count: 0,
        payload: {},
      }
      // #272: a Phase-1 reply carrying extract_pending arms the extract-id
      // guard so the Phase-2 knowledge.preview_suggested push (same kp- id)
      // still applies after the pending id was consumed.
      const { extract_pending, ...previewRest } = action.preview
      const extractArmed = !!(action.replyId && extract_pending)
      const next = {
        ...prev,
        ...previewRest,
        // A warning belongs to this parse response, never an earlier request.
        warning: action.replyId ? normalizeDocumentWarning(action.preview.warning) : undefined,
        payload: Object.prototype.hasOwnProperty.call(action.preview, "payload")
          ? action.preview.payload || {}
          : prev.payload,
      }
      // A fresh request must not inherit the previous attempt's suggestion state.
      if (isNewRequest) {
        delete next.tags
        delete next.suggested
        delete next.extractError
        delete next.extractPending
        delete next.duplicate_of
        delete next.warning
      } else if (extractArmed) {
        next.extractPending = true
      }
      return {
        ...state,
        knowledgePreviewPendingId:
          typeof action.pendingId === "string"
            ? action.pendingId
            : action.replyId
              ? null // matched reply consumed the pending id; a duplicate frame is ignored
              : state.knowledgePreviewPendingId,
        knowledgePreviewExtractId: isNewRequest
          ? null
          : extractArmed
            ? (action.replyId as string)
            : state.knowledgePreviewExtractId,
        knowledgePreview: next,
      }
    }
    case "SET_KNOWLEDGE_PREVIEW_SUGGESTED": {
      // #272 Phase-2 late-frame guard: apply only while the extract id matches.
      if (!action.replyId || action.replyId !== state.knowledgePreviewExtractId) return state
      const prev = state.knowledgePreview
      if (!prev) return state
      return {
        ...state,
        knowledgePreviewExtractId: null,
        knowledgePreview: {
          ...prev,
          extractPending: false,
          ...(action.suggested ? { suggested: action.suggested } : {}),
          ...(action.extractError ? { extractError: action.extractError } : {}),
        },
      }
    }
    case "SKIP_KNOWLEDGE_PREVIEW_EXTRACT": {
      // #272 跳过解读: stop waiting for the LLM draft; keep the heuristic
      // draft and drop the extract id so a late suggested frame is ignored.
      // (The companion-side abort goes out as knowledge.preview_cancel.)
      if (!state.knowledgePreview) return state
      return {
        ...state,
        knowledgePreviewExtractId: null,
        knowledgePreview: { ...state.knowledgePreview, extractPending: false },
      }
    }
    case "SET_KNOWLEDGE_SUGGEST": {
      // #272 reader-side suggest: terminal states apply only to the doc that
      // has a pending request (late-frame guard).
      if (action.status === "pending") {
        return { ...state, knowledgeSuggest: { docId: action.docId, status: "pending" } }
      }
      if (state.knowledgeSuggest?.docId !== action.docId || state.knowledgeSuggest.status !== "pending") {
        return state
      }
      return {
        ...state,
        knowledgeSuggest: {
          docId: action.docId,
          status: action.status,
          suggested: action.suggested,
          error: action.error,
        },
      }
    }
    case "CLEAR_KNOWLEDGE_PREVIEW":
      if (action.replyId && action.replyId !== state.knowledgePreviewPendingId) return state
      return {
        ...state,
        knowledgePreview: null,
        knowledgePreviewPendingId: null,
        knowledgePreviewExtractId: null,
      }
    case "SKIP_KNOWLEDGE_PREVIEW_PARSE": {
      // #271 escape hatch: keep title/payload, blank the loading sentinel so the
      // form becomes editable, and drop the pending id so the late parse reply
      // is ignored by the guard above.
      if (!state.knowledgePreview) return state
      return {
        ...state,
        knowledgePreviewPendingId: null,
        knowledgePreviewExtractId: null,
        knowledgePreview: { ...state.knowledgePreview, preview: "", extractPending: false },
      }
    }
    case "SET_KNOWLEDGE_VIEWER":
      // #272: switching/closing the reader drops any suggest state tied to it.
      return { ...state, knowledgeViewer: action.doc, knowledgeSuggest: null }
    case "SET_SUMMARIZING_THREAD":
      return { ...state, summarizingThreadId: action.threadId }
    case "SET_VAULT_PICKER":
      return { ...state, vaultPicker: { picking: action.picking, error: action.error } }
    case "TOGGLE_SETTINGS":
      return {
        ...state,
        settingsOpen: !state.settingsOpen,
        settingsFocusSection: state.settingsOpen ? null : state.settingsFocusSection,
      }
    case "SET_SETTINGS_OPEN":
      return {
        ...state,
        settingsOpen: action.open,
        settingsFocusSection: action.open ? state.settingsFocusSection : null,
      }
    case "OPEN_SETTINGS_SECTION":
      return {
        ...state,
        settingsOpen: true,
        settingsFocusSection: action.section,
      }
    case "CLEAR_SETTINGS_FOCUS":
      return { ...state, settingsFocusSection: null }
    case "SET_TAB_LIST":
      return { ...state, tabList: action.tabs }
    case "TOGGLE_PIN_TAB":
      return {
        ...state,
        pinnedTabIds: state.pinnedTabIds.includes(action.tabId)
          ? state.pinnedTabIds.filter(id => id !== action.tabId)
          : [...state.pinnedTabIds, action.tabId],
      }
    case "SET_PINNED_TABS":
      return {
        ...state,
        pinnedTabIds: action.tabIds,
        threads: state.threads.map(t =>
          t.id === state.activeThreadId ? { ...t, pinned_tabs: action.tabIds } : t
        ),
      }
    case "ADD_THREAD":
      return selectThread({ ...state, threads: [action.thread, ...state.threads] }, action.thread.id, "created")
    case "REMOVE_THREAD":
      return removeThreads(state, [action.threadId], { permanent: action.permanent === true })
    case "REMOVE_THREADS":
      return removeThreads(state, action.threadIds, { permanent: action.permanent === true })
    case "UPSERT_THREAD":
      return upsertThread(state, action.thread)
    case "SET_PROCESSING_STATUS":
      return { ...state, processingStatus: action.status }
    case "SET_TEST_RESULT":
      return { ...state, testResult: action.result }
    case "SET_TEST_VISION_RESULT":
      return { ...state, testVisionResult: action.result }
    case "SET_SEND_SHORTCUT":
      if (action.fromStorage && state.config.native_approval_policy && state.configRevision) return state
      if (action.persist !== false) chrome.storage.local.set({ sendShortcut: action.shortcut })
      if (action.persist !== false) {
        try {
          chrome.runtime.sendMessage({ type: "config.set", config: { summoner: { send_shortcut: action.shortcut } } })
        } catch { /* older callers retain best-effort synchronization */ }
      }
      return { ...state, sendShortcut: action.shortcut }
    case "SET_CONVERSATION_FONT_SIZE":
      return { ...state, conversationFontSize: action.size }
    case "SET_SHOW_REASONING_MODE": {
      const mode = action.mode
      if (action.persist !== false) chrome.storage.local.set({ "cmspark.ui.show_reasoning": mode })
      return { ...state, showReasoningMode: mode }
    }
    case "SET_EXPORT_INCLUDE_REASONING":
      if (action.persist !== false) chrome.storage.local.set({ "cmspark.ui.export_include_reasoning": action.enabled })
      return { ...state, exportIncludeReasoning: action.enabled }
    case "SET_VOICE_INPUT_ENABLED":
      if (action.persist !== false) chrome.storage.local.set({ voiceInputEnabled: action.enabled })
      return { ...state, voiceInputEnabled: action.enabled }
    case "SET_VOICE_PRIVACY_ACK_V1":
      chrome.storage.local.set({ voice_privacy_ack_v1: action.ack })
      return { ...state, voicePrivacyAckV1: action.ack }
    case "SET_VOICE_PRIVACY_ACK_V2":
      chrome.storage.local.set({ voice_privacy_ack_v2: action.ack })
      return { ...state, voicePrivacyAckV2: action.ack }
    case "SET_VOICE_PRIVACY_ACK_V3":
      chrome.storage.local.set({ voice_privacy_ack_v3: action.ack })
      return { ...state, voicePrivacyAckV3: action.ack }
    case "SET_MEETING_CAPTURE_ACTIVE":
      return { ...state, meetingCaptureActive: action.active === true }
    case "SET_DICTATION_CAPTURE_ACTIVE":
      return { ...state, dictationCaptureActive: action.active === true }
    case "SET_VOICE_DICTATION_MODE": {
      const mode = action.mode === "continuous" ? "continuous" : "classic"
      if (action.persist !== false) chrome.storage.local.set({ voiceDictationMode: mode })
      return { ...state, voiceDictationMode: mode }
    }
    case "SET_ASR_REFINER_ENABLED":
      if (action.persist !== false) chrome.storage.local.set({ asrRefinerEnabled: action.enabled })
      return { ...state, asrRefinerEnabled: action.enabled }
    case "SET_DICTATION_HOTKEY_ENABLED":
      if (action.persist !== false) chrome.storage.local.set({ dictationHotkeyEnabled: action.enabled === true })
      return { ...state, dictationHotkeyEnabled: action.enabled === true }
    case "SET_VOICE_SOUND_EFFECTS":
      if (action.persist !== false) chrome.storage.local.set({ voice_sound_effects: action.enabled !== false })
      return { ...state, voiceSoundEffects: action.enabled !== false }
    case "SET_DICTATION_HOTKEY_CHORD": {
      const chord =
        typeof action.chord === "string" && action.chord.trim()
          ? action.chord.trim()
          : "Control+Shift+Space"
      if (action.persist !== false) chrome.storage.local.set({ dictationHotkeyChord: chord })
      return { ...state, dictationHotkeyChord: chord }
    }
    case "SET_CHAT_DICTATION_LANGUAGE":
      if (action.persist !== false) chrome.storage.local.set({ chatDictationLanguage: action.language })
      return { ...state, chatDictationLanguage: action.language }
    case "SET_VOICE_REALTIME_STREAMING": {
      const enabled = action.enabled === true
      if (action.persist !== false) chrome.storage.local.set({ voiceRealtimeStreaming: enabled })
      // User toggle only: pair with continuous (do not force on storage hydrate).
      if (enabled && action.preferContinuous === true) {
        if (action.persist !== false) chrome.storage.local.set({ voiceDictationMode: "continuous" })
        return {
          ...state,
          voiceRealtimeStreaming: true,
          voiceDictationMode: "continuous",
        }
      }
      return { ...state, voiceRealtimeStreaming: enabled }
    }
    case "ADD_SECURITY_CONFIRMATION":
      if (state.connectionState !== "connected") return state
      return {
        ...state,
        pendingSecurityConfirmations: [
          ...state.pendingSecurityConfirmations.filter(r => r.confirmation_id !== action.request.confirmation_id),
          action.request,
        ],
      }
    case "REMOVE_SECURITY_CONFIRMATION":
      return {
        ...state,
        pendingSecurityConfirmations: state.pendingSecurityConfirmations.filter(r => r.confirmation_id !== action.confirmationId),
      }
    case "ADD_LOG":
      return { ...state, logs: [...state.logs.slice(-99), action.entry] }
    case "SET_AUTO_SKILLS":
      return { ...state, autoSkillNames: action.names }
    case "SET_KNOWLEDGE_DOCS":
      return {
        ...state,
        knowledgeDocs: action.docs,
        // #274: folders ride the same frame; absent (older companion) = keep current.
        knowledgeFolders: action.folders ?? state.knowledgeFolders,
        // #273 Wave B: distribution 同帧；frame 缺席（非 panel 面/旧 companion）= 保留现值。
        knowledgeDistribution:
          action.distribution !== undefined ? action.distribution : state.knowledgeDistribution,
      }
    case "SET_KNOWLEDGE_FOLDER_SUGGEST":
      return {
        ...state,
        knowledgeFolderSuggest:
          action.status === "pending" && state.knowledgeFolderSuggest?.path !== action.path
            ? { path: action.path, bucket: action.bucket || "global", status: "pending" }
            : {
                path: action.path,
                bucket: action.bucket || state.knowledgeFolderSuggest?.bucket || "global",
                status: action.status,
                description: action.description,
                error: action.error,
              },
      }
    case "SET_SKILL_SELECTION_MODE":
      return { ...state, skillSelectionMode: action.mode }
    case "SET_KNOWLEDGE_SELECTION_MODE":
      return { ...state, knowledgeSelectionMode: action.mode }
    case "SET_KNOWLEDGE_SMART_MATCH":
      return { ...state, knowledgeSmartMatch: action.enabled }
    case "SET_KNOWLEDGE_ROUTE_BY_GROUP":
      return { ...state, knowledgeRouteByGroup: action.enabled }
    case "TOGGLE_KNOWLEDGE":
      return {
        ...state,
        activeKnowledgeIds: state.activeKnowledgeIds.includes(action.knowledgeId)
          ? state.activeKnowledgeIds.filter(id => id !== action.knowledgeId)
          : [...state.activeKnowledgeIds, action.knowledgeId],
      }
    case "ADD_SECURITY_AUDIT":
      return { ...state, securityAuditLog: [...state.securityAuditLog.slice(-199), action.entry] }
    case "SET_COMPANION_CONFIG":
      return { ...state, companionConfig: action.config }
    case "SET_CONFIG_HYDRATED":
      return { ...state, configHydratedFromCompanion: action.hydrated }
    case "SET_PROCESSING":
      return { ...state, isProcessing: action.isProcessing }
    case "SET_PENDING_UPLOAD": {
      if (!action.threadId) return state
      const prior = state.pendingUploads[action.threadId]
      // Never silently lose an unacknowledged upload's caption (connected OR disconnected)
      // or leave its unpersisted temp bubble behind when another upload starts (`R18-P1-09`, `R19-P2-01`, `R20-P2-03`).
      let nextRestores = state.composerRestores
      let nextMessages = state.messages
      let nextMessagesByThreadId = state.messagesByThreadId
      if (prior && prior.messageId !== action.messageId) {
        if (prior.composerText) {
          const existing = Array.isArray(nextRestores) ? nextRestores : []
          nextRestores = enqueueComposerRestore(existing, {
            id: prior.messageId,
            threadId: action.threadId,
            text: prior.composerText,
            ...(prior.privateMaterial ? { privateMaterial: true } : {}),
            ...(typeof prior.sourceTaints === "number" ? { sourceTaints: prior.sourceTaints } : {}),
            ...(prior.threadRefs?.length ? { threadRefs: prior.threadRefs } : {}),
          })
        }
        if (isTempUserMessageId(prior.messageId, action.threadId)) {
          const cleaned = removeMessageFromStore(
            nextMessages,
            nextMessagesByThreadId,
            prior.messageId,
            action.threadId,
          )
          nextMessages = cleaned.messages
          nextMessagesByThreadId = cleaned.messagesByThreadId
        }
      }
      return {
        ...state,
        ...(nextMessages !== state.messages ? { messages: nextMessages } : {}),
        ...(nextMessagesByThreadId !== state.messagesByThreadId
          ? { messagesByThreadId: nextMessagesByThreadId }
          : {}),
        ...(nextRestores !== state.composerRestores ? { composerRestores: nextRestores } : {}),
        pendingUploads: {
          ...state.pendingUploads,
          [action.threadId]: {
            messageId: action.messageId,
            ...(action.uploadId ? { uploadId: action.uploadId } : {}),
            composerText: action.composerText,
            ...(action.privateMaterial ? { privateMaterial: true } : {}),
            ...(typeof action.sourceTaints === "number" ? { sourceTaints: action.sourceTaints } : {}),
            ...(action.threadRefs?.length ? { threadRefs: action.threadRefs } : {}),
          },
        },
      }
    }
    case "SETTLE_UPLOAD_TRANSPORT": {
      const tid = action.threadId
      let next = state
      // 1. Retract optimistic bubble if requested.
      if (action.retractMessage && action.messageId) {
        const cleaned = removeMessageFromStore(
          next.messages,
          next.messagesByThreadId,
          action.messageId,
          tid || undefined,
        )
        next = {
          ...next,
          messages: cleaned.messages,
          messagesByThreadId: cleaned.messagesByThreadId,
        }
      }
      // 2. Retire ONLY this upload's matching pending entry and matching tracked entry (`R36-P1-06`, `R37-P1-06`).
      let hadMatchingPending = false
      let hadMatchingTracked = false
      if (tid && next.pendingUploads[tid]?.messageId === action.messageId) {
        hadMatchingPending = true
        const { [tid]: _dropped, ...restPending } = next.pendingUploads
        next = { ...next, pendingUploads: restPending }
      }
      const tracked = tid ? next.uploadBusyByThreadId?.[tid] : undefined
      if (
        tid &&
        tracked &&
        ((action.uploadId && tracked.uploadId === action.uploadId) ||
          (action.messageId && tracked.requestId === action.messageId))
      ) {
        hadMatchingTracked = true
        const { [tid]: _droppedTrack, ...restTracked } = next.uploadBusyByThreadId ?? {}
        next = { ...next, uploadBusyByThreadId: restTracked }
      }
      const ownedThisUpload = hadMatchingPending || hadMatchingTracked
      // 3. Remember SW-refused correlation IDs when callback ran BEFORE the broadcast
      //    so the later `file.upload_error` still posts a durable notice (`R36-P2-02`).
      if (action.rememberRefused && hadMatchingPending && tid) {
        const prevMap = next.recentlyRefusedUploadIdsByThread ?? {}
        const prevList = prevMap[tid] ?? []
        const addIds = [action.messageId, action.uploadId].filter(
          (v): v is string => typeof v === "string" && v.length > 0 && !prevList.includes(v),
        )
        if (addIds.length > 0) {
          next = {
            ...next,
            recentlyRefusedUploadIdsByThread: {
              ...prevMap,
              [tid]: [...prevList, ...addIds].slice(-8),
            },
          }
        }
      }
      // 4. Derive aggregate busy & processing state ATOMICALLY from remaining owners
      //    ONLY when this upload actually still owned a live pending/tracked slot —
      //    making late callbacks after earlier settlement strictly idempotent (`R36-P1-06`, `R37-P1-06`).
      if (tid && ownedThisUpload) {
        const isActive = tid === next.activeThreadId
        const stillBusy = hasAnyRemainingBusy(next, tid, isActive)
        next = setThreadBusy(next, tid, stillBusy)
        if (isActive && !stillBusy) {
          next = { ...next, isProcessing: false, processingStatus: null }
        }
      }
      // 5. Enqueue caption restore and active/background notices ONLY while this
      //    upload was not already settled by an earlier broadcast (`R37-P2-01`).
      if (
        action.restore?.text &&
        ownedThisUpload &&
        !next.settledComposerRestoreIds?.includes(action.restore.id)
      ) {
        const existing = Array.isArray(next.composerRestores) ? next.composerRestores : []
        const nextRestores = enqueueComposerRestore(existing, action.restore)
        if (nextRestores !== existing) {
          next = { ...next, composerRestores: nextRestores }
        }
      }
      if (action.errorNotice && ownedThisUpload && (!tid || tid === next.activeThreadId)) {
        const row: Message = { ...action.errorNotice, thread_id: tid || action.errorNotice.thread_id, local_only: true }
        const messages = addTranscriptMessage(next.messages, row)
        if (messages !== next.messages) next = { ...next, messages }
      }
      if (action.backgroundNotice && ownedThisUpload && tid && tid !== next.activeThreadId) {
        const row: Message = { ...action.backgroundNotice, thread_id: tid, local_only: true }
        next = enqueuePendingThreadNotice(next, tid, row)
        if (Object.hasOwn(next.messagesByThreadId, tid)) {
          const cached = next.messagesByThreadId[tid]!
          const updated = addTranscriptMessage(cached, row)
          if (updated !== cached) {
            next = {
              ...next,
              messagesByThreadId: { ...next.messagesByThreadId, [tid]: updated },
            }
          }
        }
      }
      return next
    }
    case "CLEAR_PENDING_UPLOAD": {
      if (!action.threadId || !(action.threadId in state.pendingUploads)) return state
      if (action.messageId && state.pendingUploads[action.threadId]?.messageId !== action.messageId) {
        return state
      }
      const { [action.threadId]: _dropped, ...rest } = state.pendingUploads
      return { ...state, pendingUploads: rest }
    }
    case "SET_PENDING_CHAT_SEND": {
      if (!action.send.id || !action.send.text) return state
      return {
        ...state,
        pendingChatSends: {
          ...(state.pendingChatSends ?? {}),
          [action.send.id]: action.send,
        },
      }
    }
    case "MARK_PENDING_CHAT_SEND_QUEUED": {
      if (!action.id || !state.pendingChatSends || !(action.id in state.pendingChatSends)) return state
      const cur = state.pendingChatSends[action.id]!
      if (cur.queued && !cur.indeterminate && !cur.disconnected) return state
      return {
        ...state,
        pendingChatSends: {
          ...state.pendingChatSends,
          // Server-confirmed queueing supersedes an uncertain sendMessage ack (`R42-P1-05`).
          [action.id]: { ...cur, queued: true, indeterminate: false, disconnected: false },
        },
      }
    }
    case "MARK_PENDING_CHAT_SEND_INDETERMINATE": {
      if (!action.id || !state.pendingChatSends || !(action.id in state.pendingChatSends)) return state
      const cur = state.pendingChatSends[action.id]!
      // Once the host already acknowledged `chat.enqueued` / `chat.steered`, a late
      // missing `sendMessage` reply MUST NOT demote it back to indeterminate (`R42-P1-05`).
      if (cur.queued || cur.indeterminate) return state
      return {
        ...state,
        pendingChatSends: {
          ...state.pendingChatSends,
          [action.id]: { ...cur, indeterminate: true },
        },
      }
    }
    case "CLEAR_PENDING_CHAT_SEND": {
      if (!action.id || !state.pendingChatSends || !(action.id in state.pendingChatSends)) return state
      const { [action.id]: _dropped, ...rest } = state.pendingChatSends
      return { ...state, pendingChatSends: rest }
    }
    case "QUEUE_COMPOSER_RESTORE":
      if (state.settledComposerRestoreIds?.includes(action.restore.id)) return state
      if (
        action.requirePending &&
        !(state.pendingChatSends && action.restore.id in state.pendingChatSends)
      ) {
        return state
      }
      return {
        ...state,
        composerRestores: enqueueComposerRestore(state.composerRestores, action.restore),
      }
    case "SETTLE_COMPOSER_RESTORES": {
      const prevSettled = state.settledComposerRestoreIds ?? []
      const added = action.appliedIds.filter(id => id && !prevSettled.includes(id))
      return {
        ...state,
        composerRestores: settleComposerRestores(
          state.composerRestores,
          action.appliedIds,
          action.conflictedIds,
        ),
        ...(added.length > 0 ? { settledComposerRestoreIds: [...prevSettled, ...added].slice(-64) } : {}),
      }
    }
    case "ACK_COMPOSER_RESTORES": {
      const prevSettled = state.settledComposerRestoreIds ?? []
      const added = action.ids.filter(id => id && !prevSettled.includes(id))
      return {
        ...state,
        composerRestores: ackComposerRestores(state.composerRestores, action.ids),
        ...(added.length > 0 ? { settledComposerRestoreIds: [...prevSettled, ...added].slice(-64) } : {}),
      }
    }
    case "SET_THREAD_BUSY":
      return setThreadBusy(state, action.threadId, action.busy)
    case "SET_FLEET_LIST_OPEN":
      // #502 E MAJOR-M1: every portal close path (Escape / backdrop / onClose /
      // enterWorker) funnels through here — drop the inspect buffer so worker
      // Stop collecting worker output once the drawer closes.
      if (!action.open && state.inspectedWorkerId !== null) {
        return {
          ...state,
          fleetListOpen: false,
          inspectedWorkerId: null,
          inspectTokenTail: "",
          inspectLatestTool: "",
        }
      }
      return { ...state, fleetListOpen: action.open }
    case "SET_INSPECT_WORKER":
      if (state.inspectedWorkerId === action.workerId) return state
      return {
        ...state,
        inspectedWorkerId: action.workerId,
        inspectTokenTail: "",
        inspectLatestTool: "",
      }
    case "CLEAR_INSPECT":
      if (state.inspectedWorkerId === null) return state
      return { ...state, inspectedWorkerId: null, inspectTokenTail: "", inspectLatestTool: "" }
    case "SET_MCP_SERVERS":
      return { ...state, mcpServers: Array.isArray(action.servers) ? action.servers : [] }
    case "UPDATE_MCP_SERVER_STATUS": {
      const prev = Array.isArray(state.mcpServers) ? state.mcpServers : []
      const exists = prev.some(s => s.name === action.server.name)
      const servers = exists
        ? prev.map(s => s.name === action.server.name ? action.server : s)
        : [...prev, action.server]
      return { ...state, mcpServers: servers }
    }
    case "TOGGLE_MCP_SERVER": {
      const ids = Array.isArray(state.activeMcpServerIds) ? state.activeMcpServerIds : []
      return {
        ...state,
        activeMcpServerIds: ids.includes(action.serverName)
          ? ids.filter(id => id !== action.serverName)
          : [...ids, action.serverName],
      }
    }
    case "SET_MCP_SELECTION_MODE":
      return { ...state, mcpSelectionMode: action.mode }
    case "OPEN_MCP_SERVER_FORM":
      return { ...state, mcpServerFormOpen: true, mcpServerFormEditing: action.editing }
    case "CLOSE_MCP_SERVER_FORM":
      return { ...state, mcpServerFormOpen: false, mcpServerFormEditing: null }
    case "SET_APPS_STATE":
      // apps.updated carries no presets array (and no platform) — keep the
      // last known values for both.
      return {
        ...state,
        appsEnabled: action.enabled,
        appEntries: action.entries,
        appPresets: action.presets ?? state.appPresets,
        appsPlatform: action.platform ?? state.appsPlatform,
        nativeApps: action.native ?? state.nativeApps,
      }
    case "SET_APPS_CANDIDATES":
      return { ...state, appCandidates: action.candidates, appRegistrySummary: action.candidates === null ? null : registrySummaryFromMessage(action.registrySummary, action.candidates.filter(c => c?.source === "registry").length) }
    case "SET_APPS_WARNINGS":
      return { ...state, appsWarnings: action.warnings }
    case "SET_APPS_ERROR":
      return { ...state, appsError: action.error }
    case "COMPUTER_TASK_EVENT":
      // 状态机(含 P4 懒创建/完结后丢弃)全部在纯函数 reduceComputerTaskEvent 里。
      return { ...state, computerTask: reduceComputerTaskEvent(state.computerTask, action.event) }
    case "ACP_HISTORY_INVALIDATE":
      return { ...state, codingHistory: null, codingWorkspace:undefined }
    case "ACP_WORKSPACE_PICK":
      if (!state.acpNative || !state.acpEnabled || state.connectionState !== "connected" ||
          state.activeThreadId !== action.threadId || !action.requestId) return state
      return {...state,codingWorkspace:{root:null,pickId:action.requestId,
        revision:(state.codingWorkspace?.revision ?? 0)+1,codingRevision:state.activeCodingSelectionRevision}}
    case "ACP_WORKSPACE_RESULT": {
      const pending = state.codingWorkspace
      if (!pending?.pickId || pending.pickId !== action.requestId || state.activeThreadId !== action.threadId) return state
      if (pending.codingRevision !== state.activeCodingSelectionRevision)
        return {...state,codingWorkspace:{root:null,revision:pending.revision}}
      const root = action.error ? null : nativeWorkspace(action.root)
      return {...state,codingWorkspace:{root,revision:pending.revision,
        error:root ? undefined : action.error || "未确认工作目录，请重新选择。"}}
    }
    case "ACP_HISTORY_REQUEST": {
      if (state.connectionState !== "connected" || action.threadId !== state.activeThreadId ||
          action.selectionRevision !== state.activeThreadSelectionRevision) return state
      return { ...state, codingHistory: { threadId: action.threadId, requestId: action.requestId,
        codingRevision:state.activeCodingSelectionRevision, connectionRevision:state.codingHistoryConnectionRevision ?? 0,
        workspaceRevision:action.includeWorkspace && state.acpNative && !state.codingWorkspace?.pickId
          ? state.codingWorkspace?.revision ?? 0 : undefined,
        selectionRevision: action.selectionRevision, pending: true, status: "unavailable", rows: [],
        runtimeAtRequest: selectCodingSession(state, action.threadId),
        runtimesAtRequest: (state.codingSessionIdsByThread[action.threadId] || [])
          .map(id => state.codingSessionsById[id]).filter(runtime => runtime?.threadId === action.threadId) } }
    }
    case "ACP_HISTORY_RESULT": {
      const result = parseCodingHistory(action.message), pending = state.codingHistory
      if (!result || !pending?.pending || state.connectionState !== "connected" ||
          result.threadId !== state.activeThreadId || result.threadId !== pending.threadId ||
          result.requestId !== pending.requestId || pending.selectionRevision !== state.activeThreadSelectionRevision) return state
      // A history-only row cannot retain live controls from a previous daemon.
      // A session event received after this request owns a different object and wins,
      // even if it happens within the same millisecond or keeps the same session ID.
      const captured = pending.runtimesAtRequest ?? (pending.runtimeAtRequest ? [pending.runtimeAtRequest] : [])
      const retired = new Set(result.status === "ok" ? result.rows.filter(row => row.source === "history" &&
        captured.some(runtime => runtime.sessionId === row.session_id && runtime.threadId === result.threadId &&
          state.codingSessionsById[runtime.sessionId] === runtime)).map(row => row.session_id) : [])
      // Retiring an old member must not clear a different current selection.
      const selection = retired.has(state.codingSessionIdByThread[result.threadId])
        ? { ...state.codingSessionIdByThread } : state.codingSessionIdByThread
      if (selection !== state.codingSessionIdByThread) delete selection[result.threadId]
      // Keep cached transcripts; only unchanged request-time members lose live routes.
      const membership = retired.size ? { ...state.codingSessionIdsByThread,
        [result.threadId]: (state.codingSessionIdsByThread[result.threadId] || []).filter(id => !retired.has(id)) }
        : state.codingSessionIdsByThread
      const next:AgentState = { ...state, codingSessionIdByThread: selection, codingSessionIdsByThread: membership,
        codingSessionsById:result.status === "ok"
          ? reconcileTurns(state.codingSessionsById,result.threadId,result.submissionReceipts)
          : state.codingSessionsById,
        codingDrafts:result.status === "ok"
          ? reconcileDrafts(state.codingDrafts,result.threadId,result.submissionReceipts)
          : state.codingDrafts,
        codingHistory: { ...pending, runtimeAtRequest: undefined, runtimesAtRequest: undefined,
          pending: false, status: result.status, rows: result.rows } }
      // An event arriving while this list request was in flight always wins.
      // Restoring is limited to a new document or this same detached turn.
      if (!state.acpNative ||
          pending.codingRevision !== state.activeCodingSelectionRevision ||
          pending.connectionRevision !== (state.codingHistoryConnectionRevision ?? 0)) return next
      if (action.workspaceReply) {
        if (pending.workspaceRevision !== (state.codingWorkspace?.revision ?? 0) || state.codingWorkspace?.pickId) return next
        const path = result.status === "ok" ? (action.message as {current_workspace?:unknown}).current_workspace : null
        // Older hosts do not implement workspace lookup. A missing field is
        // not a revocation, but an explicit null always retires the old path.
        if (path !== undefined) {
          next.codingWorkspace = {revision:pending.workspaceRevision,root:nativeWorkspace(path)}
          if (!next.codingWorkspace.root) return next
        }
      }
      const event = result.currentTurn
      if (!event) return next
      const selected = selectCodingSession(state)
      const existing = state.codingSessionsById[event.session_id]
      const waiting = pendingDraft(state.codingDrafts,event.thread_id)?.submission
      if ((waiting && waiting.id !== event.submission_id) ||
          (selected && selected !== existing) ||
          (existing && (!existing.nativeTurn?.detached || existing !== pending.runtimeAtRequest ||
            ![existing.nativeTurn.submissionId,existing.nativeTurn.stopSubmissionId].includes(event.submission_id)))) return next
      const restored = agentReducer(next,{type:"ACP_SESSION_EVENT",event})
      if (restored === next || selectCodingSession(restored)?.nativeTurn?.submissionId !== event.submission_id) return next
      return {...restored,codingDrafts:reattachDraft(restored.codingDrafts,event.thread_id,event.submission_id,event.turn_outcome === "completed")}
    }
    case "ACP_SESSION_EVENT": {
      const e = action.event
      if (!e?.session_id) return state
      const previous = state.codingSessionsById[e.session_id]
      const owner = typeof e.thread_id === "string" && e.thread_id ? e.thread_id : previous?.threadId
      // An unknown event cannot borrow the current conversation as its owner.
      if (!owner || (previous && previous.threadId !== owner)) return state
      if (previous?.cacheCompacted) return state
      if ((previous?.cancelConfirmed || previous?.state === "closed") && e.state && e.state !== "closed") return state
      const pending = e.pending_diffs
      const prior = previous?.nativeTurn
      const submitted = e.submission_id ? Object.values(state.codingDrafts).find(d =>
        d.threadId === owner && (!d.sessionId || d.sessionId === e.session_id) &&
        d.submission?.id === e.submission_id)?.submission : undefined
      const nativeTurn = state.acpNative || prior || e.acp_phase || e.submission_id
        ? readNativeTurn(e,prior,submitted?.text) : undefined
      const changedTurn = !!(prior?.submissionId && e.submission_id && prior.submissionId !== e.submission_id)
      const retainedAfterRejection = prior?.phase === "rejected" && prior.stopSubmissionId === e.submission_id &&
        (e.acp_phase === "ended" || prior.detached && e.turn_outcome === "completed")
      if (changedTurn && e.state !== "offered" && !retainedAfterRejection && !submitted) return state
      const settled = e.state === "closed" || !!e.turn_outcome || nativeTurn?.phase === "ended"
      const activeStop = !settled && !changedTurn && (previous?.stopPending || nativeTurn?.phase === "stopping")
      // A retained ACP session can run a new turn after a rejection. Its old
      // error is not an attribute of the process, but partial updates to this
      // same turn must retain the error until the next run actually starts.
      const freshTurn = !!e.submission_id && (e.turn_outcome === "completed" ||
        (e.state === "running" && e.turn_outcome === undefined))
      const next: CodingSessionState = {
        nativeTurn,
        sessionId: e.session_id,
        threadId: owner,
        agentId: e.agent_id ?? previous?.agentId ?? "",
        displayName: e.display_name ?? previous?.displayName,
        state: e.state ?? previous?.state ?? "running",
        executionPhase: ["preparing", "running", "closing", "released"].includes(e.execution_phase || "")
          ? e.execution_phase : previous?.executionPhase,
        progressTail: nativeTurn ? (typeof e.progress_tail === "string" ? e.progress_tail.slice(0,1500)
          : changedTurn || settled || prior?.phase !== nativeTurn.phase ? undefined : previous?.progressTail) : e.progress_tail ?? previous?.progressTail,
        handback: nativeTurn ? undefined : e.handback ?? previous?.handback,
        error: e.error === "user_denied" ? "已拒绝本次请求。" : e.error ?? (freshTurn || changedTurn || e.acp_phase === "ended" ? undefined : previous?.error),
        goal: e.goal ?? previous?.goal,
        workspaceRoot: e.workspace_root ?? previous?.workspaceRoot,
        partial: e.partial ?? previous?.partial,
        updatedAt: Date.now(),
        mode: e.mode ?? previous?.mode,
        hasPendingDiff: Array.isArray(pending)
          ? pending.some((d: any) => d && d.applyable === true)
          : previous?.hasPendingDiff,
        transport: e.transport ?? previous?.transport,
        manualEntrySupported: (e.transport ?? previous?.transport) === "acp" &&
          (e.state ?? previous?.state) === "closed" &&
          (e.manual_entry_supported === true ||
            (e.manual_entry_supported === undefined && previous?.manualEntrySupported === true)),
        timeline: nativeTurn ? undefined : Array.isArray(e.timeline) ? e.timeline : previous?.timeline,
        openLocalTerminal: e.open_local_terminal ?? previous?.openLocalTerminal,
        localTerminal: e.local_terminal ?? previous?.localTerminal,
        terminalCommandLine: e.terminal_command_line ?? previous?.terminalCommandLine,
        terminalCommandExpiresAt: e.terminal_command_expires_at ?? previous?.terminalCommandExpiresAt,
        cancelConfirmed: previous?.cancelConfirmed,
        controlError: settled || changedTurn ? undefined : previous?.controlError,
        stopPending: !!activeStop,
        stopAccepted: !!activeStop && (previous?.stopAccepted || nativeTurn?.phase === "stopping"),
        outputTruncated: e.output_truncated ?? previous?.outputTruncated,
        cancelled: ((e.state ?? previous?.state) === "closed" && e.error === "cancelled") || previous?.cancelled,
      }
      // A new pending proposal must not silently replace the user's selected target.
      const selectedRow = state.codingSessionsById[state.codingSessionIdByThread[owner]]
      const selection = previous || selectedRow ? state.codingSessionIdByThread : {
        ...state.codingSessionIdByThread, [owner]: next.sessionId,
      }
      const records = pruneCodingSessionCache({ ...state.codingSessionsById, [next.sessionId]: next }, state.activeThreadId, selection)
      return {
        ...state,
        codingSessionsById: records,
        codingSessionIdsByThread: codingSessionMembership(records, state.codingSessionIdsByThread, selection, next.sessionId),
        // Receiving the first offered row is not a new user selection. It must
        // not invalidate the primary Start request that created that row.
        // Explicit selection/dismissal and thread changes keep their ABA fences.
        // A late event for an older session updates its own record, without
        // replacing a newer session in the same conversation.
        codingSessionIdByThread: selection,
        codingOperationError: state.codingOperationError &&
          selection[state.codingOperationError.threadId] === state.codingOperationError.sessionId
          ? state.codingOperationError : null,
        codingManualEntry: state.codingManualEntry && selection[state.codingManualEntry.threadId] === state.codingManualEntry.sessionId
          ? state.codingManualEntry : null,
      }
    }
    case "ACP_SELECT_SESSION": {
      const row = state.codingSessionsById[action.sessionId]
      if (state.activeThreadId !== action.threadId || state.activeThreadSelectionRevision !== action.threadRevision ||
          !row || row.threadId !== action.threadId || row.cacheCompacted ||
          !(state.codingSessionIdsByThread[action.threadId] || []).includes(action.sessionId)) return state
      if (state.codingSessionIdByThread[action.threadId] === row.sessionId) return state
      return { ...state, codingSessionIdByThread: { ...state.codingSessionIdByThread, [action.threadId]: row.sessionId },
        activeCodingSelectionRevision: state.activeCodingSelectionRevision + 1,
        codingOperationError: null, codingManualEntry: null }
    }
    case "ACP_CANCEL_RECEIPT": {
      const row = state.codingSessionsById[action.sessionId]
      if (row?.nativeTurn) {
        if (row.threadId !== action.threadId || !row.stopPending || row.state === "closed" ||
            !action.submissionId || action.submissionId !== row.nativeTurn.stopSubmissionId) return state
        return {...state,codingSessionsById:{...state.codingSessionsById,
          [row.sessionId]:{ ...row, stopAccepted:true, controlError:undefined }}}
      }
      if (!row || row.threadId !== action.threadId || row.cacheCompacted || row.cancelConfirmed) return state
      const next = { ...row, state: "closed", cancelConfirmed: true, controlError: undefined, stopPending: false,
        timeline: [...(row.timeline || []), { id: `cancel-receipt:${row.sessionId}`, kind: "status", label: "已收到停止确认", status: "done" }].slice(-60),
      }
      const records = pruneCodingSessionCache({ ...state.codingSessionsById, [row.sessionId]: next }, state.activeThreadId, state.codingSessionIdByThread)
      return { ...state, codingSessionsById: records,
        codingSessionIdsByThread: codingSessionMembership(records, state.codingSessionIdsByThread, state.codingSessionIdByThread) }
    }
    case "ACP_CONTROL_REQUEST":
    case "ACP_CONTROL_ERROR": {
      const row = state.codingSessionsById[action.sessionId]
      if (row?.stopAccepted || (row?.nativeTurn && action.type === "ACP_CONTROL_ERROR" && !row.stopPending)) return state
      if (row?.nativeTurn && action.type === "ACP_CONTROL_ERROR" && action.submissionId &&
          action.submissionId !== row.nativeTurn.stopSubmissionId) return state
      if (!row || row.threadId !== action.threadId || row.cacheCompacted || row.cancelConfirmed || row.state === "closed") return state
      return { ...state, codingSessionsById: { ...state.codingSessionsById,
        [row.sessionId]: { ...row, controlError: action.type === "ACP_CONTROL_ERROR" ? action.error.slice(0, 1000) : undefined,
          stopPending: action.type === "ACP_CONTROL_REQUEST" },
      } }
    }
    case "ACP_OPERATION_REQUEST":
    case "ACP_OPERATION_SETTLED":
    case "ACP_OPERATION_ERROR": {
      if (!action.sessionId && state.activeThreadId === action.threadId &&
          action.threadRevision === state.activeThreadSelectionRevision && action.selectionRevision === state.activeCodingSelectionRevision) {
        if (action.type === "ACP_OPERATION_ERROR") return { ...state, codingOperationError:{
          threadId:action.threadId, sessionId:"", error:action.error.slice(0,1000) } }
        if (state.codingOperationError?.sessionId === "") state = {...state,codingOperationError:null}
        if (action.type === "ACP_OPERATION_SETTLED" && action.resultSessionId) {
          const result = state.codingSessionsById[action.resultSessionId]
          if (result?.threadId === action.threadId && !result.cacheCompacted) return { ...state,
            codingSessionIdByThread: { ...state.codingSessionIdByThread, [action.threadId]: result.sessionId },
            activeCodingSelectionRevision: state.activeCodingSelectionRevision + (state.codingSessionIdByThread[action.threadId] === result.sessionId ? 0 : 1),
            codingOperationError: null, codingManualEntry: null }
        }
        return state
      }
      const row = state.codingSessionsById[action.sessionId]
      if (!row || row.threadId !== action.threadId) return state
      // Uncorrelated legacy replies may describe their row, never current-view feedback.
      if (action.threadRevision === undefined || action.selectionRevision === undefined) {
        if (row.cacheCompacted) return state
        return action.type === "ACP_OPERATION_ERROR" ? { ...state, codingSessionsById: {
          ...state.codingSessionsById, [row.sessionId]: { ...row, operationError: action.error.slice(0, 1000) },
        } } : state
      }
      if (state.activeThreadId !== row.threadId || state.codingSessionIdByThread[row.threadId] !== row.sessionId ||
          state.activeThreadSelectionRevision !== action.threadRevision || state.activeCodingSelectionRevision !== action.selectionRevision) return state
      return { ...state, codingSessionsById: row.operationError ? { ...state.codingSessionsById, [row.sessionId]: { ...row, operationError: undefined } } : state.codingSessionsById,
        codingOperationError: action.type === "ACP_OPERATION_ERROR"
        ? { sessionId: row.sessionId, threadId: row.threadId, error: action.error.slice(0, 1000) } : null }
    }
    case "ACP_MANUAL_ENTRY_REQUEST":
    case "ACP_MANUAL_ENTRY_RESULT": {
      const row = state.codingSessionsById[action.sessionId]
      if (!row || row.threadId !== action.threadId || state.activeThreadId !== row.threadId ||
          state.codingSessionIdByThread[row.threadId] !== row.sessionId) return state
      if (action.type === "ACP_MANUAL_ENTRY_REQUEST") {
        if (action.threadRevision !== state.activeThreadSelectionRevision || action.selectionRevision !== state.activeCodingSelectionRevision) return state
        return { ...state, codingManualEntry: { sessionId: row.sessionId, threadId: row.threadId, requestId: action.requestId,
          threadRevision: action.threadRevision, selectionRevision: action.selectionRevision, pending: true } }
      }
      const pending = state.codingManualEntry
      if (pending?.threadRevision !== state.activeThreadSelectionRevision || pending?.selectionRevision !== state.activeCodingSelectionRevision) return state
      if (!pending?.pending || pending.requestId !== action.requestId || pending.sessionId !== row.sessionId || pending.threadId !== row.threadId) return state
      return { ...state, codingManualEntry: { ...pending, pending: false,
        ...(action.error ? { error: action.error.slice(0, 1000) } : { commandLine: action.commandLine, shell: action.shell }) } }
    }
    case "SET_ACP_LIST":
      return {
        ...state,
        acpEnabled: action.enabled === true,
        acpNative: action.nativeReview ?? state.acpNative,
        ...(action.enabled === true && action.nativeReview !== false ? {} : { codingWorkspace:undefined }),
        ...(action.enabled === true ? {} : { codingHistory: null }),
        acpAgents: Array.isArray(action.agents) ? action.agents : [],
      }
    case "CLEAR_CODING_SESSION": {
      if (action.threadRevision !== undefined && (action.threadRevision !== state.activeThreadSelectionRevision || action.selectionRevision !== state.activeCodingSelectionRevision)) return state
      const session = state.codingSessionsById[action.sessionId]
      if (!session || state.codingSessionIdByThread[session.threadId] !== action.sessionId ||
          session.executionPhase === "preparing" || session.executionPhase === "running" || session.executionPhase === "closing") return state
      const selection = { ...state.codingSessionIdByThread }
      delete selection[session.threadId]
      // Retain the record so delayed progress cannot resurrect a dismissed chip.
      const records = pruneCodingSessionCache(state.codingSessionsById, state.activeThreadId, selection, action.sessionId)
      return { ...state, codingSessionIdByThread: selection,
        activeCodingSelectionRevision: state.activeCodingSelectionRevision + 1,
        codingSessionIdsByThread: codingSessionMembership(records, state.codingSessionIdsByThread, selection),
        codingOperationError: state.codingOperationError?.sessionId === action.sessionId ? null : state.codingOperationError,
        codingManualEntry: state.codingManualEntry?.sessionId === action.sessionId ? null : state.codingManualEntry,
        codingSessionsById: records,
      }
    }
    case "COMPUTER_TASK_ABORT_ACK": {
      // matched>0 才置位;task_id="*"(急停全部)对当前任务同样生效。
      const t = state.computerTask
      if (!t || action.matched <= 0) return state
      if (t.taskId !== action.taskId && action.taskId !== "*") return state
      return { ...state, computerTask: { ...t, abortAcked: true } }
    }
    case "HYDRATE_COMPUTER_TASK":
      return { ...state, computerTask: action.task }
    case "HYDRATE_SECURITY_CONFIRMATIONS":
      return {
        ...state,
        pendingSecurityConfirmations: Array.isArray(action.requests) ? action.requests : [],
      }
    case "SET_COMPUTER_COORDINATE_STATE":
      return { ...state, computerCoordinateEnabled: action.enabled }
    case "SET_COMPUTER_MODEL_STATE":
      // 非下载中的 state 到达 = 下载已完结/失败/无下载——清掉陈旧进度镜像。
      return {
        ...state,
        computerModel: action.modelState,
        computerModelProgress:
          action.modelState.modelStatus === "downloading" ? state.computerModelProgress : null,
      }
    case "SET_COMPUTER_MODEL_PROGRESS":
      return { ...state, computerModelProgress: action.progress }
    case "SET_COMPUTER_MODEL_LICENSE_DOOR":
      return { ...state, computerModelLicenseDoor: action.door }
    case "SET_COMPUTER_MODEL_ERROR":
      return { ...state, computerModelError: action.error }
    case "SET_VOICE_MODEL_STATE": {
      // Any model still downloading (whisper or #260 diarize) → keep progress.
      const anyDownloading =
        Object.values(action.modelState.models).some((m) => m.status === "downloading") ||
        action.modelState.diarizeModel?.status === "downloading"
      const binaryReady = action.modelState.binary?.status === "ready"
      const binaryProgress = state.voiceBinaryProgress
      const acceleration = action.modelState.acceleration
      const keepBinaryProgress = binaryProgress && (acceleration
        ? acceleration.downloadingBackend === binaryProgress.backend
        : binaryProgress.backend === "cpu" && binaryProgress.phase !== "cancelling" && !binaryReady)
      const external = action.modelState.external
        ? (({ apiKey: _apiKey, ...view }) => view)(action.modelState.external as VoiceModelState["external"] & { apiKey?: string })
        : undefined
      const voiceModel = external ? { ...action.modelState, external } : action.modelState
      const latest = state.voiceModel?.acceleration?.latest
      return {
        ...state,
        voiceModel: latest && acceleration?.supported && acceleration.latest && latest.at > acceleration.latest.at
          ? { ...voiceModel, acceleration: { ...acceleration, latest } }
          : voiceModel,
        voiceModelProgress: anyDownloading ? state.voiceModelProgress : null,
        voiceBinaryProgress: keepBinaryProgress ? binaryProgress : null,
      }
    }
    case "SET_VOICE_ACCELERATION_EXECUTION": {
      const voiceModel = state.voiceModel
      const acceleration = voiceModel?.acceleration
      if (!voiceModel || !acceleration?.supported) return state
      const { execution } = action
      if (acceleration.latest && execution.at < acceleration.latest.at) return state
      return { ...state, voiceModel: { ...voiceModel, acceleration: { ...acceleration, latest: execution } } }
    }
    case "SET_VOICE_SYSTEM_STATE":
      return { ...state, voiceSystemState: action.systemState }
    case "SET_VOICE_MODEL_PROGRESS":
      return { ...state, voiceModelProgress: action.progress }
    case "SET_VOICE_BINARY_PROGRESS": {
      const current = state.voiceBinaryProgress
      if (current && current.backend === action.progress.backend &&
          (current.phase === "cancelling" || action.progress.phase === undefined)) return state
      return { ...state, voiceBinaryProgress: action.progress }
    }
    case "CLEAR_VOICE_BINARY_PROGRESS":
      return state.voiceBinaryProgress?.backend === action.backend
        ? { ...state, voiceBinaryProgress: null }
        : state
    case "SET_VOICE_BINARY_ERROR":
      return {
        ...state,
        voiceBinaryError: action.error,
        voiceBinaryProgress: action.error?.backend === state.voiceBinaryProgress?.backend ? null : state.voiceBinaryProgress,
      }
    case "SET_VOICE_MODEL_ERROR":
      if (action.error && action.owner && state.retiredVoiceModelErrorOwners.includes(action.owner)) {
        return state
      }
      return {
        ...state,
        voiceModelError: action.error,
        voiceModelErrorOwner: action.error ? (action.owner ?? null) : null,
      }
    case "RETIRE_VOICE_MODEL_ERROR_OWNER": {
      if (!action.owner || state.retiredVoiceModelErrorOwners.includes(action.owner)) return state
      return {
        ...state,
        retiredVoiceModelErrorOwners: [...state.retiredVoiceModelErrorOwners, action.owner].slice(-64),
      }
    }
    case "SET_MODE_PIN":
      return { ...state, modePin: action.pin }
    case "INVALIDATE_FLEET_REPORT": {
      if (!action.threadId || action.threadId !== state.activeThreadId || !state.fleet?.native_followup) return state
      return { ...state, fleet: { ...state.fleet, native_followup: undefined },
        activeThreadSelectionRevision: state.activeThreadSelectionRevision + 1 }
    }
    case "SET_FLEET": {
      if (state.connectionState !== "connected") return state
      const revision = fleetSelectionRevision(state)
      const followup = action.fleet?.native_followup
      if (followup && (followup.thread_id !== state.activeThreadId || followup.selection_revision !== revision)) return state
      const prior = state.fleet?.native_followup
      const fleet = action.fleet && !action.fleet.native_followup && prior && prior.thread_id === state.activeThreadId && prior.selection_revision === revision
        ? { ...action.fleet, native_followup: prior } : action.fleet
      return { ...state, fleet }
    }
    case "SET_USER_ENV":
      return {
        ...state,
        userEnv: action.userEnv,
        userEnvError: null,
      }
    case "SET_USER_ENV_ERROR":
      return { ...state, userEnvError: action.error, userEnvStatus: action.error ? null : state.userEnvStatus }
    case "SET_USER_ENV_STATUS":
      return { ...state, userEnvStatus: action.status, userEnvError: action.status ? null : state.userEnvError }
    default:
      return state
  }
}

const AgentContext = createContext<{ state: AgentState; dispatch: Dispatch<AgentAction> } | null>(null)

export function AgentStoreProvider({
  children,
  initialState: seedState,
}: {
  children: ReactNode
  /** #321 PR-2: scenario seeding for the screenshot harness (tests only). */
  initialState?: AgentState
}) {
  const [state, dispatch] = useReducer(agentReducer, seedState ?? initialState)
  return (
    <AgentContext.Provider value={{ state, dispatch }}>
      {children}
    </AgentContext.Provider>
  )
}

export function useAgentStore() {
  const ctx = useContext(AgentContext)
  if (!ctx) throw new Error("useAgentStore must be used within AgentStoreProvider")
  return ctx
}
