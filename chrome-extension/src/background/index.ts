import { removeMeetingRecordings } from "../sidepanel/voice/workbench-recording-store"
import { threadHistoryRequest, threadHistoryRequestId } from "../utils/thread-history"
import { isReasoningEffort, type ReasoningEffort } from "../sidepanel/utils/reasoning-effort"
import { buildChatSendErrorFrame, buildChatWireFrame, buildUploadWireFrame, isSecondaryChatError } from "../sidepanel/utils/draft-provenance"
// CMspark Browser Agent — Background Service Worker
// WebSocket client, CDP manager, tab manager, cookie ops

import { forwardSiteCounterSettings, noteSiteCounterUiSelection } from "./site-counter-settings"
import { WSClient, pairingFailureMessage } from "./ws-client"
import { discardDownloads } from "./native-download"
import { consentPicture, readPicture, discardPictures } from "./native-picture"
import {
  focusOutcomeUnknownTab,
  nativeNavigationSignal,
  nativeSiteHint,
  outboundSelectionChanged,
  pinCurrentPage,
  reobserveOutcomeUnknownTab,
  runConnectedTool,
} from "./native-browser-guard"
import { taskWindows } from "./task-windows"
import { TaskHandoffReceipts } from "./task-handoff-receipts"
import { refersToCurrentPage } from "../utils/web-request"
import {
  browserSiteTarget,
  clearConsumedApprovalHandles,
  forgetBrowserDocument,
} from "./browser-site-target"
import { forwardConfigGet } from "./config-get-forward"
import { forwardNativeCruise } from "./native-cruise"
import { forwardNativeChat } from "./native-chat"
import { normalizeSavedChatOutputLimit } from "../sidepanel/utils/chat-output-policy"
import { createCockpitNativeRelay, COCKPIT_NATIVE_PORT } from "./cockpit-native-bridge"
import { projectMetadataSenderAllowed } from "./project-metadata"
import { forwardWorkspaceRequest, workspaceSenderAllowed } from "./workspace-sender"
import { createBriefRelay } from "./brief-relay"
import { createAcpWorkspaceRelay } from "./acp-workspace-relay"
import { createObsidianRelay } from "./obsidian"
import { bindContextReviewPort, createContextMatchRelay } from "./context-match"
import { REVIEW_PORT } from "../utils/context-review-channel"
import { createEnterpriseTrustRelay } from "./enterprise-trust"
import { createMeetingVisualRelay, MEETING_VISUAL_PORT } from "./meeting-visual-relay"
import {
  attachTerminalPort,
  buildTerminalOpenBinding,
  openOrFocusEmbeddedTerminal,
  TERMINAL_PORT_NAME,
  type TerminalRelay,
} from "./terminal"
import { BrowserBridge } from "./browser-bridge"
import { createDesktopBrowserPeerHandler } from "./desktop-browser-peer"
import { KeepAlive } from "./keep-alive"
import { PageSanitizer, pageSanitizer } from "./page-sanitizer"
import { buildSecurityConfirmationWsPayload } from "./security-confirmation-payload"
import { browserReviewLabel, canOfferTaskPageReads } from "../shared/browser-inline-review"
import { handleNotebooklmExport } from "./notebooklm-handler"
import { cancelBatch, getActiveBatch, resumeIfPending, startBatch } from "./notebooklm-import-orchestrator"
import { listNotebooks } from "../notebooklm/notebook-api"
import { createNotebookViaRpc } from "../notebooklm/rpc-client"
import { suggestNotebookName } from "../notebooklm/notebook-name-suggester"
import { extractAiChatRunner } from "../notebooklm/ai-chat-extractor"
import { extractPageLinksRunner } from "../notebooklm/page-link-extractor"
import { discoverFeed, fetchFeed, fetchMultipleFeeds, parseOpml } from "../notebooklm/rss-parser"
import { fetchPlaylist, getYouTubeApiKey, parsePlaylistId, setYouTubeApiKey } from "../notebooklm/youtube-api"
import {
  closeCockpit,
  collapseCockpitIfIdle,
  cockpitStatus,
  isCockpitSender,
  focusCockpit,
  openOrFocusCockpit,
} from "./cockpit-window"
import {
  openOrFocusThreadGraph,
  prepareThreadGraphSnapshot,
  readThreadGraphSnapshot,
  type ThreadGraphSlim,
} from "./thread-graph"
import {
  clearGraphRequests,
  knowledgeGraphErrorById,
  knowledgeGraphErrorPayload,
  openOrFocusKnowledgeGraph,
  trackGraphRequest,
  untrackGraphRequest,
  writeKnowledgeGraphSnapshot,
} from "./knowledge-graph"
import { parseKnowledgeGraphPayload, buildKnowledgeGraphRequest } from "../knowledge-graph/wire"
import { parseLlmLabelsPref, KNOWLEDGE_GRAPH_LLM_LABELS_KEY } from "../knowledge-graph/llm-pref"
import {
  clearMirrorOnDisconnect,
  confirmationNotice,
  cockpitOnly,
  getHydrateSnapshot,
  isReviewWorkspace,
  workspaceReviews,
  noteComputerTaskEvent,
  noteSecurityConfirmationGone,
  noteSecurityConfirmationRequest,
  selectCockpitImage,
} from "./computer-task-mirror"
import { getActiveTabContext, withHostnameBudget, type ActiveTabContext } from "./active-tab-hostname"
import { pickSidePanelWindow } from "./pick-sidepanel-window"
import { runUiCommand } from "./ui-command"
import {
  buildLogEventPayload,
  forwardFailureConsoleLevel,
  shouldReportForwardFailureToCompanion,
} from "./log-forward-policy"
import { shouldRefuseWsFrame } from "./ws-frame-budget"
import { newTempUserMessageId } from "../utils/temp-message-id"
import {
  cockpitFocusEventFromMessage,
  decideCockpitFocus,
  foldConfigUpdated,
  unattendedArmedFromStatus,
  DEFAULT_ARM_STATE,
  type ArmState,
} from "./cockpit-focus-policy"

import { createMiniRelay, miniPagePath } from "./mini-actions"
import { createRecordingReader, registerMeetingPlayback } from "./meeting-recording-playback"
import { MINI_PRIVATE_PORT } from "../utils/mini-request"

const miniRelay = createMiniRelay()

type BoundPagePttTarget = {
  tabId: number
  url: string
  docId: string
  gestureId?: string
  issuedAt: number
  downAt?: number
  lastUpAt?: number
}
const pagePttTargets = new Map<string, BoundPagePttTarget>()
const activePagePttByTab = new Map<number, { docId: string; targetToken: string }>()
const claimedPagePttGestures = new Map<string, string>()
const usedPagePttSessions = new Set<string>()
/**
 * Live in-flight deferred operation abort registry keyed by thread ID (`R40-P1-10`,
 * `R57-P1-11`, `R58-P1-09`). Holds ONLY currently in-flight `chat.create` / `file.upload`
 * operations until settlement, so unrelated thread deletions can NEVER evict a live
 * cancellation token or revive a deleted thread's deferred send!
 */
const activeDeferredOpsByThread = new Map<string, Set<{ aborted: boolean }>>()
function registerDeferredThreadOp(threadId: unknown): { aborted: boolean; release: () => void } {
  const token = { aborted: false }
  if (typeof threadId !== "string" || !threadId) {
    return {
      get aborted() {
        return token.aborted
      },
      release: () => {},
    }
  }
  let set = activeDeferredOpsByThread.get(threadId)
  if (!set) {
    set = new Set()
    activeDeferredOpsByThread.set(threadId, set)
  }
  set.add(token)
  let released = false
  return {
    get aborted() {
      return token.aborted
    },
    release: () => {
      if (released) return
      released = true
      const cur = activeDeferredOpsByThread.get(threadId)
      if (!cur) return
      cur.delete(token)
      if (cur.size === 0) activeDeferredOpsByThread.delete(threadId)
    },
  }
}
function abortDeferredThreadOps(threadId: unknown): void {
  if (typeof threadId !== "string" || !threadId) return
  const cur = activeDeferredOpsByThread.get(threadId)
  if (!cur) return
  for (const op of cur) {
    op.aborted = true
  }
}
function stripUrlFragment(raw: unknown): string {
  if (typeof raw !== "string") return ""
  const idx = raw.indexOf("#")
  return idx >= 0 ? raw.slice(0, idx) : raw
}
const desktopBrowserPeer = createDesktopBrowserPeerHandler()
let wsClient: WSClient
const recordingReader = createRecordingReader(frame => wsClient?.getState() === "connected" && wsClient.send(frame))
registerMeetingPlayback(recordingReader.open)
const meetingVisualRelay = createMeetingVisualRelay()
const notesRelay = createObsidianRelay()
const handoffReceipts = new TaskHandoffReceipts()
const contextMatches = createContextMatchRelay(nativeSiteHint)
const enterpriseTrust = createEnterpriseTrustRelay()
const briefRelay = createBriefRelay()
const acpWorkspaceRelay = createAcpWorkspaceRelay()
const cockpitNativeRelay = createCockpitNativeRelay(() => {
  const current = wsClient?.desktopBrowserConnectionCurrent() ?? (() => false)
  return { current, send: frame => current() && wsClient.send(frame) }
})
// #432: 单会话终端中继（同时最多 1 个 PTY，spec §5）
let terminalRelay: TerminalRelay | null = null
let browserBridge: BrowserBridge
let keepAlive: KeepAlive
/** #374: knowledge.graph 请求 id 序号（请求侧自增，随请求发出并登记）。 */
let graphReqSeq = 0
type LogLevel = "debug" | "info" | "warn" | "error"

// Extension's cached copy of the companion global config.
// Kept in sync via config.set (extension-initiated) and config.updated (companion broadcast).
/**
 * Non-secret LLM/UI prefs mirrored for SW restarts.
 * P2 residual ARCH-02: NEVER store api_key / vision_api_key here — Companion
 * config.json is the sole secret SoT (A1 topology).
 */
interface ExtensionConfig {
  base_url: string
  model_name: string
  reasoning_effort?: ReasoningEffort
  max_tokens?: number
  temperature?: number
  context_window?: number
  vision_enabled?: boolean
  vision_base_url?: string
  vision_model_name?: string
  vision_timeout_ms?: number
  vision_fallback?: string
}
let extensionConfig: ExtensionConfig | null = null

// #326 Cockpit 抢焦点收敛：武装态镜像（巡航三旗 + 值守 grant），由既有
// config.updated / security.unattended.status 广播 hydrate——无新协议。
// 状态未知（SW 重启后尚未 hydrate）时保持未武装 → 维持旧开窗行为（fail-safe
// 方向偏向「维持现状」，不会把该弹的确认藏起来）。
let cockpitArmState: ArmState = DEFAULT_ARM_STATE

/** Strip secrets from a stored blob (migration for pre-ARCH-02 installs). */
function stripSecretsFromExtensionConfig(raw: Record<string, unknown> | null | undefined): ExtensionConfig {
  const src = raw || {}
  return {
    base_url: typeof src.base_url === "string" ? src.base_url : "",
    model_name: typeof src.model_name === "string" ? src.model_name : "",
    reasoning_effort: isReasoningEffort(src.reasoning_effort) ? src.reasoning_effort : undefined,
    max_tokens: normalizeSavedChatOutputLimit(src.max_tokens),
    temperature: typeof src.temperature === "number" ? src.temperature : undefined,
    context_window: typeof src.context_window === "number" ? src.context_window : undefined,
    vision_enabled: typeof src.vision_enabled === "boolean" ? src.vision_enabled : undefined,
    vision_base_url: typeof src.vision_base_url === "string" ? src.vision_base_url : undefined,
    vision_model_name: typeof src.vision_model_name === "string" ? src.vision_model_name : undefined,
    vision_timeout_ms: typeof src.vision_timeout_ms === "number" ? src.vision_timeout_ms : undefined,
    vision_fallback: typeof src.vision_fallback === "string" ? src.vision_fallback : undefined,
  }
}

function loadExtensionConfig() {
  chrome.storage.local.get(["extensionConfig", "extensionLLMConfig"], (result) => {
    if (result.extensionConfig) {
      const stripped = stripSecretsFromExtensionConfig(result.extensionConfig as Record<string, unknown>)
      extensionConfig = stripped
      // Rewrite storage without secrets if old blob still had keys
      const hadSecrets =
        !!(result.extensionConfig as any)?.api_key || !!(result.extensionConfig as any)?.vision_api_key
      if (hadSecrets) {
        chrome.storage.local.set({ extensionConfig: stripped })
      }
    } else if (result.extensionLLMConfig) {
      // Migrate legacy extensionLLMConfig — drop api_key deliberately
      const legacy = result.extensionLLMConfig as any
      extensionConfig = stripSecretsFromExtensionConfig({
        base_url: legacy.base_url || "",
        model_name: legacy.model_name || "",
        temperature: legacy.temperature,
        context_window: legacy.context_window,
      })
      chrome.storage.local.set({ extensionConfig })
      chrome.storage.local.remove("extensionLLMConfig")
    }
  })
}

/**
 * Persist non-secret prefs only. Companion remains sole holder of api keys
 * (config.set / config.updated never write secrets into chrome.storage).
 */
function saveExtensionConfig(cfg: Record<string, unknown>) {
  // Support both flat (legacy settings.set) and nested (config.set) formats
  const llm = (cfg.llm as Record<string, unknown> | undefined) ?? cfg
  const vision = cfg.vision as Record<string, unknown> | undefined

  const next: ExtensionConfig = {
    base_url: String(llm.base_url ?? extensionConfig?.base_url ?? ""),
    model_name: String(llm.model_name ?? extensionConfig?.model_name ?? ""),
    reasoning_effort: isReasoningEffort(llm.reasoning_effort) ? llm.reasoning_effort : extensionConfig?.reasoning_effort,
    max_tokens: normalizeSavedChatOutputLimit(llm.max_tokens) ?? extensionConfig?.max_tokens,
    temperature: llm.temperature !== undefined ? Number(llm.temperature) : extensionConfig?.temperature,
    context_window: llm.context_window !== undefined ? Number(llm.context_window) : extensionConfig?.context_window,
  }

  // Vision non-secret fields only
  if (cfg.vision_enabled !== undefined) {
    next.vision_enabled = !!cfg.vision_enabled
  } else if (vision?.enabled !== undefined) {
    next.vision_enabled = !!vision.enabled
  } else if (extensionConfig?.vision_enabled !== undefined) {
    next.vision_enabled = extensionConfig.vision_enabled
  }

  if (cfg.vision_base_url !== undefined) {
    next.vision_base_url = cfg.vision_base_url as string
  } else if (vision?.base_url !== undefined) {
    next.vision_base_url = vision.base_url as string
  } else if (extensionConfig?.vision_base_url !== undefined) {
    next.vision_base_url = extensionConfig.vision_base_url
  }

  if (cfg.vision_model_name !== undefined) {
    next.vision_model_name = cfg.vision_model_name as string
  } else if (vision?.model_name !== undefined) {
    next.vision_model_name = vision.model_name as string
  } else if (extensionConfig?.vision_model_name !== undefined) {
    next.vision_model_name = extensionConfig.vision_model_name
  }

  if (cfg.vision_timeout_ms !== undefined) {
    next.vision_timeout_ms = Number(cfg.vision_timeout_ms)
  } else if (vision?.timeout_ms !== undefined) {
    next.vision_timeout_ms = Number(vision.timeout_ms)
  } else if (extensionConfig?.vision_timeout_ms !== undefined) {
    next.vision_timeout_ms = extensionConfig.vision_timeout_ms
  }

  if (cfg.vision_fallback !== undefined) {
    next.vision_fallback = cfg.vision_fallback as string
  } else if (vision?.fallback !== undefined) {
    next.vision_fallback = vision.fallback as string
  } else if (extensionConfig?.vision_fallback !== undefined) {
    next.vision_fallback = extensionConfig.vision_fallback
  }

  // Explicit: never persist api_key / vision_api_key even if present on wire
  extensionConfig = next
  chrome.storage.local.set({ extensionConfig: next })
}

const NOTIFICATION_ID = "cmspark-companion-disconnected"
const DISCONNECT_DEBOUNCE_MS = 3000
let disconnectNotificationTimer: ReturnType<typeof setTimeout> | null = null
let lastNotifiedState: "connected" | "disconnected" | null = null
/** Once-per-session warn for sidepanel_forward_failed (then console.debug). */
let sidepanelForwardFailedWarned = false

function logToCompanion(level: LogLevel, event: string, data: Record<string, unknown> = {}) {
  try {
    const payload = buildLogEventPayload(level, event, data)
    // Local fan-out so Side Panel / Cockpit live log works WITHOUT companion
    // echo-to-sender (echo was half of the log.event tight loop — dual-review
    // log-event-echo-loop-rca). Best-effort; no receivers is fine.
    try {
      chrome.runtime.sendMessage(payload).catch(() => {})
    } catch {
      /* no UI listeners */
    }
    if (wsClient?.getState() === "connected") {
      wsClient.send(payload)
    }
  } catch {
    // Logging must never affect extension behavior.
  }
}

function showDisconnectedNotification() {
  if (lastNotifiedState === "disconnected") return

  try {
    // Plasmo fingerprints the packaged PNG names. Follow the installed manifest.
    const icons = chrome.runtime.getManifest().icons
    const icon = icons?.[128] ?? Object.values(icons ?? {}).at(-1)
    if (!icon) return
    chrome.notifications.create(NOTIFICATION_ID, {
      type: "basic",
      iconUrl: chrome.runtime.getURL(icon),
      title: "CMspark 桌面端未连接",
      message: "请打开 CMspark，在「设置 → 浏览器扩展」中检查连接。",
      priority: 1,
    })
    lastNotifiedState = "disconnected"
  } catch {
    // Notifications may fail in some contexts; ignore gracefully.
  }
}

function clearDisconnectedNotification() {
  if (lastNotifiedState === "connected") return
  lastNotifiedState = "connected"

  try {
    chrome.notifications.clear(NOTIFICATION_ID)
  } catch {
    // Ignore clear failures.
  }
}

function scheduleDisconnectNotification() {
  if (disconnectNotificationTimer) return
  disconnectNotificationTimer = setTimeout(() => {
    disconnectNotificationTimer = null
    if (wsClient?.getState() === "disconnected") {
      showDisconnectedNotification()
    }
  }, DISCONNECT_DEBOUNCE_MS)
}

function cancelDisconnectNotification() {
  if (disconnectNotificationTimer) {
    clearTimeout(disconnectNotificationTimer)
    disconnectNotificationTimer = null
  }
}

function init() {
  loadExtensionConfig()
  browserBridge = new BrowserBridge(pageSanitizer)
  taskWindows.listen((task, abort) => {
    browserBridge.invalidateInteractiveSnapshots(task.tab)
    if (abort) {
      wsClient.send(nativeNavigationSignal(task.tab))
      wsClient.send({ type:"chat.abort", thread_id:task.owner.thread_id })
    }
  })
  keepAlive = new KeepAlive()

  wsClient = new WSClient({
    url: "ws://127.0.0.1:23401",
    onMessage: handleCompanionMessage,
    onStateChange: handleStateChange,
    onConnectionLost: () => {
      enterpriseTrust.disconnect()
      briefRelay.disconnect()
      acpWorkspaceRelay.disconnect()
      discardPictures()
      discardDownloads()
      notesRelay.disconnect()
      contextMatches.disconnect()
      handoffReceipts.cancel()
      taskWindows.disconnect()
      recordingReader.disconnect()
      clearMirrorOnDisconnect()
      clearConsumedApprovalHandles()
      rejectPendingTabAuthorizations("桌面端连接已断开，单标签授权未确认")
      desktopBrowserPeer.reset()
      browserBridge?.clearInteractiveSnapshots()
      terminalRelay?.handleConnectionLost()
      chrome.runtime.sendMessage({ type: "thread.mutation.connection", state: "disconnected" }).catch(() => {})
    },
  })

  void wsClient.connectStored()
  keepAlive.start(() => wsClient.checkAndReconnect())
  setupMessageHandlers()

  // Long-lived ports keep the service worker alive while UI surfaces are open
  chrome.runtime.onConnect.addListener((port) => {
    if (port.name === REVIEW_PORT) {
      bindContextReviewPort(port,handleRuntimeMessage,contextMatches.release)
      return
    }
    if (port.name === MINI_PRIVATE_PORT) {
      miniRelay.attach(port, frame => wsClient?.getState() === "connected" && wsClient.send(frame))
      return
    }
    if (port.name === MEETING_VISUAL_PORT) { meetingVisualRelay.attach(port, chrome.runtime.id, wsClient); return }
    if (port.name === COCKPIT_NATIVE_PORT) {
      // Only Companion owns the optional Windows native window-tag helper.
      // The Rust host reviews each operation through the ordinary Cockpit.
      if (wsClient?.isNativeDesktop()) { port.disconnect(); return }
      void cockpitNativeRelay.attach(port)
      return
    }
    if (port.name === "cmspark-sidepanel") {
      logToCompanion("info", "extension.sidepanel_port_connected", {})
      port.onDisconnect.addListener(() => {
        logToCompanion("info", "extension.sidepanel_port_disconnected", {})
      })
      return
    }
    if (port.name === TERMINAL_PORT_NAME) {
      if (terminalRelay) {
        // 已有终端会话：拒第二个 tab（companion 同样只认 1 个 PTY）
        try {
          port.postMessage({ type: "terminal.error", code: "busy", error: "已有终端会话在运行（同时只允许一个内嵌终端）" })
          port.disconnect()
        } catch {}
        return
      }
      const relay = attachTerminalPort(
        port,
        (frame) => wsClient?.send(frame as any) === true,
        logToCompanion,
        { native: wsClient?.isNativeDesktop() === true, current: wsClient?.desktopBrowserConnectionCurrent() ?? (() => false) },
      )
      if (!relay) return
      terminalRelay = relay
      port.onDisconnect.addListener(() => {
        if (terminalRelay === relay) terminalRelay = null
      })
      logToCompanion("info", "extension.terminal_port_connected", {})
      return
    }
    if (port.name === "cmspark-cockpit") {
      logToCompanion("info", "extension.cockpit_port_connected", {})
      port.onDisconnect.addListener(() => {
        logToCompanion("info", "extension.cockpit_port_disconnected", {})
      })
    }
  })
}

function handleStateChange(state: "connected" | "connecting" | "disconnected") {
  updateBadge(state)
  // Mutation waiters must stop on connection loss; never retry destructive work.
  chrome.runtime.sendMessage({ type: "thread.mutation.connection", state }).catch(() => {})

  if (state === "disconnected") {
    enterpriseTrust.disconnect()
    briefRelay.disconnect()
    acpWorkspaceRelay.disconnect()
    discardPictures()
    discardDownloads()
    notesRelay.disconnect()
    contextMatches.disconnect()
    miniRelay.disconnect()
    meetingVisualRelay.disconnect()
    cockpitNativeRelay.disconnect()
    scheduleDisconnectNotification()
    // #374: 断线后旧 socket 的在途 graph 请求不会有响应——清空注册表防悬挂
    clearGraphRequests()
    if (typeof rejectPendingTabAuthorizations === "function") {
      rejectPendingTabAuthorizations("桌面端连接已断开，单标签授权未确认")
    }
  } else if (state === "connected") {
    cancelDisconnectNotification()
    clearDisconnectedNotification()
    // Fetch global config from companion on connect
    wsClient.send({ type: "config.get" })
    // #326: hydrate unattended-grant mirror (cruise flags arrive via config.get reply).
    wsClient.send({ type: "security.unattended.status" })
  }
}

// --- Badge ---

function updateBadge(state: "connected" | "connecting" | "disconnected") {
  const config = {
    connected: { text: "ON", color: "#4CAF50" },
    connecting: { text: "...", color: "#FFC107" },
    disconnected: { text: "OFF", color: "#F44336" },
  }
  const c = config[state]
  chrome.action.setBadgeText({ text: c.text })
  chrome.action.setBadgeBackgroundColor({ color: c.color })
  logToCompanion(state === "disconnected" ? "warn" : "info", "extension.ws_state_changed", { state })
}

// --- Companion message routing ---

/** P2: pending companion llm.oneshot RPC (id → resolve) */
const pendingLlmOneshot = new Map<
  string,
  (r: { ok: boolean; text?: string; error?: string }) => void
>()

/** Phase 1B: correlated waiters for `browser.tab.authorize` -> `browser.tab.authorized` / `error`. */
const pendingTabAuthorize = new Map<
  string,
  {
    current: () => boolean
    resolve: (r: { ok: boolean; id?: string; tab_id?: number; display_url?: string; error?: string }) => void
    timer: ReturnType<typeof setTimeout>
  }
>()

function rejectPendingTabAuthorizations(reason: string) {
  for (const [id, waiter] of pendingTabAuthorize) {
    clearTimeout(waiter.timer)
    pendingTabAuthorize.delete(id)
    waiter.resolve({ ok: false, error: reason })
  }
}

async function handleCompanionMessage(msg: any) {
  if (typeof pendingTabAuthorize !== "undefined" && typeof msg?.id === "string" && pendingTabAuthorize.has(msg.id)) {
    const waiter = pendingTabAuthorize.get(msg.id)!
    if (!waiter.current()) {
      clearTimeout(waiter.timer)
      pendingTabAuthorize.delete(msg.id)
      waiter.resolve({ ok: false, error: "桌面端连接已切换，单标签授权未确认" })
      return
    }
    if (msg.type === "browser.tab.authorized") {
      clearTimeout(waiter.timer)
      pendingTabAuthorize.delete(msg.id)
      waiter.resolve({
        ok: true,
        id: msg.id,
        tab_id: typeof msg.tab_id === "number" ? msg.tab_id : undefined,
        display_url: typeof msg.display_url === "string" ? msg.display_url : undefined,
      })
      return
    }
    if (msg.type === "error") {
      clearTimeout(waiter.timer)
      pendingTabAuthorize.delete(msg.id)
      waiter.resolve({
        ok: false,
        error: typeof msg.error === "string" && msg.error ? msg.error : (msg.data?.error_code || "单标签授权被桌面端拒绝"),
      })
      return
    }
  }
  // User delete and the 100-meeting cap both arrive as meeting.deleted.
  // Clear this meeting's IndexedDB recordings while the extension is online.
  if (msg?.type === "meeting.deleted" && typeof msg.id === "string" && msg.id && msg.id.length <= 128) {
    void removeMeetingRecordings(msg.id).catch(() => {})
  }
  if (briefRelay.receive(msg)) return
  if ((msg?.request_id?.startsWith?.("acp-private:") || msg?.type === "acp.sessions.list_result") &&
      acpWorkspaceRelay.receive(msg)) return
  if (typeof msg?.id === "string" && msg.id.startsWith("enterprise:") && enterpriseTrust.receive(msg)) return
  if (typeof msg?.id === "string" && msg.id.startsWith("notes:") && notesRelay.receive(msg)) return
  if (contextMatches.receive(msg) || msg?.type==="knowledge.context_matches") return
  if (msg?.native === true && (msg?.type === "thread.exported_obsidian" || msg?.type?.startsWith?.("obsidian."))) return
  if (miniRelay.receive(msg)) return
  if (recordingReader.receive(msg)) return
  if (meetingVisualRelay.receive(msg)) return
  if (cockpitNativeRelay.receive(msg)) return
  if (msg.type === "desktop.browser.peer.cancel") {desktopBrowserPeer.cancel(msg);return}
  if (msg.type === "desktop.browser.peer.request") {
    const current = wsClient.desktopBrowserConnectionCurrent()
    const result = await desktopBrowserPeer.request(msg, current)
    if (current()) wsClient.send(result)
    return
  }
  if (msg.type === "ui.command") {
    // #433 P2: companion → ext whitelist. Overlay never L2.
    const native = wsClient?.isNativeDesktop() === true
    const current = wsClient?.desktopBrowserConnectionCurrent() ?? (() => false)
    const receipt = (ok: boolean) => {
      if (native && current() && msg.native_handoff === true && typeof msg.id === "string") {
        wsClient?.send({ type: "ui.command.result", id: msg.id, action: msg.action, ok })
      }
    }
    // Older workers reject this distinct action rather than opening an
    // unrelated first request in the generic confirmation queue.
    if (msg.action === "open_image_review") {
      if (!native || msg.native_handoff !== true || typeof msg.id !== "string" || !current()) {
        receipt(false)
        return
      }
      const selected = selectCockpitImage(msg.confirmation_id)
      if (!selected) { receipt(false); return }
      const live = () => current() && selected()
      // Refresh an existing Cockpit. A new one hydrates the same selection
      // on mount. No review material is sent via the shared event.
      chrome.runtime.sendMessage({ type: "cockpit.review.changed" }).catch(() => {})
      try {
        const windowId = await openOrFocusCockpit(live)
        receipt(windowId != null && live())
      } catch { receipt(false) }
      return
    }
    if (native && (msg.native_handoff !== true || !["open_browser", "open_confirm_center"].includes(msg.action))) {
      receipt(false)
      return
    }
    try {
      const result = await runUiCommand(msg.action, {
        focus_panel: async () => {
          const wins = await chrome.windows.getAll({ windowTypes: ["normal"], populate: true })
          let windowId = pickSidePanelWindow(wins)
          if (windowId == null) {
            const created = await chrome.windows.create({ focused: true, type: "normal" })
            windowId = created?.id
          }
          if (windowId != null && chrome.sidePanel?.open) {
            await chrome.sidePanel.open({ windowId })
          }
        },
        open_confirm_center: async () => {
          if (await openOrFocusCockpit(native ? current : undefined) == null) throw new Error("未能打开确认中心")
        },
        open_browser: async () => {
          const wins = await chrome.windows.getAll({ windowTypes: ["normal"] })
          const id = wins.find((w) => w.id != null)?.id
          if (id != null) {
            await chrome.windows.update(id, { focused: true })
            return
          }
          await chrome.windows.create({ focused: true, type: "normal" })
        },
        "thread.new_in_panel": async () => {
          const wins = await chrome.windows.getAll({ windowTypes: ["normal"], populate: true })
          let windowId = pickSidePanelWindow(wins)
          if (windowId == null) {
            const created = await chrome.windows.create({ focused: true, type: "normal" })
            windowId = created?.id
          }
          if (windowId != null && chrome.sidePanel?.open) {
            await chrome.sidePanel.open({ windowId })
          }
          wsClient?.send({ type: "thread.create", alias: "", id: crypto.randomUUID() })
        },
        open_terminal_tab: async () => {
          await openOrFocusEmbeddedTerminal()
        },
      })
      receipt(result.ok)
    } catch {
      receipt(false)
    }
    return
  }
  if (msg.type === "ui.open_sidepanel") {
    // True result round-trip: companion awaits ui.open_sidepanel.result by id
    // (short timeout → honest failure in the overlay), so never swallow errors.
    const native = wsClient?.isNativeDesktop() === true
    const current = wsClient?.desktopBrowserConnectionCurrent() ?? (() => false)
    const reply = (ok: boolean, error?: string, meetingOpened = false) => {
      if (native && !current()) return
      if (typeof msg.id !== "string" || !msg.id) return
      try {
        wsClient?.send({
          type: "ui.open_sidepanel.result",
          id: msg.id,
          ok,
          ...(error ? { error } : {}),
          ...(meetingOpened ? { meeting_opened: true } : {}),
          ...(native && msg.window_picker === true ? { window_picker: true } : {}),
          ...(meetingOpened && msg.meeting_id ? { meeting_id: msg.meeting_id } : {}),
          ...(typeof msg.destination === "string" && (native || msg.destination.startsWith("mini_")) ? { destination: msg.destination } : {}),
        })
      } catch {
        /* ws gone — companion side times out and reports failure honestly */
      }
    }
    try {
      if (native && (!current() || msg.native_handoff !== true || typeof msg.id !== "string" ||
          !["panel", "screenshot_todo", "mini_todo", "mini_meeting", "mini_search", "mini_translate", "mini_capture", "mini_ocr", "mini_ask", "mini_translate_image"].includes(msg.destination))) {
        reply(false)
        return
      }
      if (!native && msg.window_picker !== undefined) {
        reply(false)
        return
      }
      const mini = miniPagePath(msg.destination, msg.ticket, msg.meeting_id, msg.window_picker)
      if (mini) {
        const url = chrome.runtime.getURL(mini)
        if (msg.destination === "mini_todo" || msg.destination === "mini_meeting") {
          const tab = await chrome.tabs.create({ url, active: true })
          await chrome.windows.update(tab.windowId, { focused: true })
        } else {
          await chrome.windows.create({ url, type: "popup", focused: true, width: 510, height: 680 })
        }
        reply(true, undefined, msg.destination === "mini_meeting")
        return
      }
      if (typeof msg.destination === "string" && msg.destination.startsWith("mini_")) {
        reply(false, "当前 Chrome 扩展不支持此 Mini 操作")
        return
      }
      if (msg.destination === "screenshot_todo") {
        const url = chrome.runtime.getURL("tabs/workspace.html?view=todos&capture=todo")
        const [existing] = await chrome.tabs.query({ url })
        if (existing?.id != null) {
          await chrome.tabs.update(existing.id, { active: true, url: url + "#todos/capture/" + crypto.randomUUID() })
          await chrome.windows.update(existing.windowId, { focused: true })
        } else {
          const tab = await chrome.tabs.create({ url, active: true })
          await chrome.windows.update(tab.windowId, { focused: true })
        }
        reply(true)
        return
      }
      const wins = await chrome.windows.getAll({ windowTypes: ["normal"], populate: true })
      let windowId = pickSidePanelWindow(wins)
      if (windowId == null) {
        const created = await chrome.windows.create({ focused: true, type: "normal" })
        windowId = created?.id
      }
      if (windowId != null && chrome.sidePanel?.open) {
        await chrome.sidePanel.open({ windowId })
        reply(true)
      } else {
        reply(false, "no normal window or sidePanel API unavailable")
      }
    } catch (err: any) {
      reply(false, err?.message || String(err))
    }
    return
  }

  // P2 ARCH-01: oneshot LLM results for NotebookLM name suggest
  if (msg.type === "llm.oneshot_result" && typeof msg.id === "string") {
    const resolve = pendingLlmOneshot.get(msg.id)
    if (resolve) {
      pendingLlmOneshot.delete(msg.id)
      resolve({
        ok: msg.ok === true,
        text: typeof msg.text === "string" ? msg.text : undefined,
        error: typeof msg.error === "string" ? msg.error : undefined,
      })
    }
    return
  }

  // Forward quick action trigger to side panel
  if (msg.type === "quickAction.start") {
    chrome.runtime.sendMessage(msg).then(() => {
      // Sidepanel received the message — it will handle chat creation
    }).catch(() => {
      // Sidepanel not open — start chat directly from background so the
      // quick action still works even when the sidepanel is closed.
      const { thread_id, prompt } = msg
      if (thread_id && prompt) {
        const provenance = {
          ...(msg.private_material === true ? { private_material: true } : {}),
          ...(msg.derived_suggestion === true ? { derived_suggestion: true } : {}),
          ...(typeof msg.source_taints === "number" && Number.isSafeInteger(msg.source_taints)
            ? { source_taints: msg.source_taints }
            : {}),
        }
        // Quick action with sidepanel closed: still pass active-tab hostname for site knowledge.
        getActiveTabContext().then((context) => {
          wsClient.send({
            type: "chat.create",
            thread_id,
            message: prompt,
            ...provenance,
            ...(context || {}),
          })
        }).catch(() => {
          wsClient.send({
            type: "chat.create",
            thread_id,
            message: prompt,
            ...provenance,
          })
        })
      }
      logToCompanion("debug", "extension.quickaction_fallback_to_background", { actionId: msg.actionId })
    })
    return
  }

  // Keep our local cache in sync with the companion's global config.
  // The companion is the single source of truth; both tray settings and
  // extension settings feed into the same config.json.
  if (msg.type === "config.updated") {
    saveExtensionConfig(msg.config || {})
  }

  if (msg.type === "security.config") {
    // No-op: extension no longer performs HMAC token validation.
    // Companion-side confirmation is the sole authority; extension does not gate evaluate.
    return
  }

  if ((msg.type === "chat.aborted" || msg.type === "thread.deleted") && typeof msg.thread_id === "string") {
    browserBridge?.invalidateInteractiveSnapshotThread(msg.thread_id)
    // Abort any deferred `chat.create` / `file.upload` awaiting `pinCurrentPage` or
    // `getActiveTabContext` when the thread is deleted from another surface (`R57-P1-11`).
    if (msg.type === "thread.deleted") {
      abortDeferredThreadOps(msg.thread_id)
      handoffReceipts.cancel(msg.thread_id)
    }
  }
  if (msg.type === "chat.user" || msg.type === "chat.error") handoffReceipts.receive(msg)
  if (
    typeof msg.thread_id === "string" &&
    (["chat.done", "chat.aborted", "thread.deleted"].includes(msg.type) ||
      (msg.type === "chat.error" && !isSecondaryChatError(msg)))
  ) {
    taskWindows.finish(msg.thread_id,msg.type==="chat.done")
  }
  if ((msg.type==="thread.deleted" || msg.type==="chat.user") && typeof msg.thread_id==="string") {
    taskWindows.discard(msg.thread_id)
  }

  if (msg.type === "tool.execute") {
    await runConnectedTool(wsClient, browserBridge, msg, logToCompanion)
    return
  }

  // Mirror for Cockpit hydrate (separate React tree)
  if (msg.type === "computer.task.event") {
    noteComputerTaskEvent(msg)
  }
  if (msg.type === "security.confirmation.request") {
    // A local window hint cannot opt a legacy or incomplete request into
    // one-click review. Validate the host's original frame first.
    if (msg.browser_inline_review && (!wsClient?.isNativeDesktop() || !browserReviewLabel(msg))) {
      delete msg.browser_inline_review
    }
    if (msg.risk_category === "browser" && wsClient?.isNativeDesktop() &&
        typeof msg.thread_id === "string" && taskWindows.state(msg.thread_id) === "running") msg.browser_task_window = true
    noteSecurityConfirmationRequest(msg)
  }
  if (
    msg.type === "security.confirmation.resolved" ||
    msg.type === "security.confirmation.expired"
  ) {
    noteSecurityConfirmationGone(msg.confirmation_id)
  }

  // #326 arm-state mirror (existing broadcasts only — no new protocol):
  // cruise three-bool SoT arrives via config.updated (config.get on connect +
  // companion change broadcast); unattended grant via security.unattended.status.
  if (msg.type === "config.updated") {
    cockpitArmState = foldConfigUpdated(cockpitArmState, msg.config)
  }
  const unattendedArmed = unattendedArmedFromStatus(msg)
  if (unattendedArmed !== null) {
    cockpitArmState = { ...cockpitArmState, unattendedArmed }
  }

  // P1 content-split (D10′) + #326 抢焦点收敛：开窗策略表驱动
  // (background/cockpit-focus-policy.ts)。nonce/重预览级确认与 CU paused 仍
  // open/focus；轻量确认（侧栏 MinimalConfirm + macOS 托盘可批）与武装态下的
  // CU started 不再抢桌面焦点。确认代数本身不变——永不豁免清单仍逐项出
  // security.confirmation.request，只是不再一律抢焦点。
  // Focus is background-driven — Cockpit must not self-focus on every confirm.
  const focusEvent = cockpitFocusEventFromMessage(msg)
  const manualOpen = msg.type === "security.confirmation.request" &&
    (msg.browser_task_window === true || msg.browser_inline_review === true) &&
    wsClient?.isNativeDesktop() && msg.risk_category === "browser"
  if (!manualOpen && focusEvent && decideCockpitFocus(focusEvent, cockpitArmState) === "open_focus") {
    const stillCurrent = () => {
      if (decideCockpitFocus(focusEvent, cockpitArmState) !== "open_focus") return false
      const snapshot = getHydrateSnapshot()
      if (msg.type === "security.confirmation.request") return snapshot.pendingConfirmations.some(p => p === msg)
      const task = snapshot.computerTask
      return !!task && task.taskId === msg.taskId && task.status !== "finished" && (focusEvent.kind !== "computer_task" || focusEvent.event !== "paused" || task.status === "paused")
    }
    openOrFocusCockpit(stillCurrent).catch(() => {})
  }

  if (msg.type === "security.confirmation.resolved" || msg.type === "security.confirmation.expired" ||
      msg.type === "computer.task.event" && msg.event === "finished") {
    const localIdle = () => {
      const snapshot = getHydrateSnapshot()
      return wsClient.getState() === "connected" && snapshot.pendingConfirmations.length === 0 &&
        (snapshot.computerTask === null || snapshot.computerTask.status === "finished")
    }
    collapseCockpitIfIdle(localIdle, () => wsClient.requestCockpitIdle()).catch(() => {})
  }

  // #432: terminal.* 帧定向进终端 tab 中继（不广播侧栏，不解析 ANSI）；
  // pi NIT-1：relay 缺席/parse 失败也吞掉——terminal 帧族永不落普通广播
  if (typeof msg?.type === "string" && msg.type.startsWith("terminal.")) {
    terminalRelay?.handleWsFrame(msg)
    return
  }

  if (msg.type === "knowledge.graph") {
    untrackGraphRequest(msg?.id)
    const parsed = parseKnowledgeGraphPayload(msg)
    if (parsed) {
      writeKnowledgeGraphSnapshot(parsed).catch(() => {})
    }
  }
  // #374: error 帧按请求 id 精确关联（门拒/handler-throw 均回带 id）；文本 seam 仅兜底
  const graphError = knowledgeGraphErrorById(msg) ?? knowledgeGraphErrorPayload(msg)
  if (graphError) {
    writeKnowledgeGraphSnapshot(graphError).catch(() => {})
  }

  // Forward streaming tokens and other messages to side panel + cockpit.
  // CRITICAL: on failure do NOT logToCompanion — that + companion log.event
  // echo-to-sender formed a tight localhost WS loop when no UI listeners
  // (Side Panel/Cockpit closed). See dual-review log-event-echo-loop-rca.
  const notice = msg.type === "security.confirmation.request" ? confirmationNotice(msg) : msg
  chrome.runtime.sendMessage(notice).catch((e: any) => {
    const type = typeof msg?.type === "string" ? msg.type : "unknown"
    if (shouldReportForwardFailureToCompanion(type)) {
      // Intentionally unreachable today (policy always false). Kept so a
      // future opt-in cannot forget the loop hazard without touching policy.
      logToCompanion("debug", "extension.sidepanel_forward_failed", {
        message_type: type,
        error: e?.message || String(e),
      })
      return
    }
    const { level, nextWarned } = forwardFailureConsoleLevel(sidepanelForwardFailedWarned)
    sidepanelForwardFailedWarned = nextWarned
    const err = e?.message || String(e)
    if (level === "warn") {
      console.warn("[cmspark] sidepanel_forward_failed (once/session)", type, err)
    } else {
      console.debug("[cmspark] sidepanel_forward_failed", type, err)
    }
  })
}

// --- Message handlers for popup/side panel ---

function setupMessageHandlers() {
  chrome.runtime.onMessage.addListener((message, sender, sendResponse) => {
    // Outer guard: any uncaught throw in a case would otherwise leave the
    // sender with lastError "The message port closed before a response was received."
    try {
      return handleRuntimeMessage(message, sendResponse, sender)
    } catch (e: any) {
      try {
        sendResponse({ ok: false, error: e?.message || String(e) })
      } catch {
        /* channel already closed */
      }
      return true
    }
  })
}

/** Sync dispatch for extension UI → SW messages. Returns whether the channel is kept open. */
function handleRuntimeMessage(message: any, sendResponse: (r?: any) => void, sender?: chrome.runtime.MessageSender): boolean {
    if (message?.type === "acp.sessions.list" && (message.include_current_workspace || message.acp_window_id != null) ||
        message?.type === "workspace.pick" && (message.native_acp || message.acp_window_id != null)) {
      return acpWorkspaceRelay.forward(message,sender,chrome.runtime.id,wsClient,sendResponse)
    }
    if (typeof message?.type === "string" && message.type.startsWith("brief.")) {
      return briefRelay.forward(message, sender, chrome.runtime.id, wsClient, sendResponse)
    }
    if (typeof message?.type === "string" &&
        (/^(apps|computer|pack|history|fleet|worker|board)\./.test(message.type) ||
         ["config.test", "config.testVision", "notebooklm.suggest_notebook_name", "skill.craft",
          "knowledge.suggest", "knowledge.folder_suggest", "knowledge_graph.refresh", "knowledge_graph.open"].includes(message.type) ||
         (message.type === "knowledge.preview" && message.user_gesture === true) ||
         (message.type === "skill.import" && typeof message.id === "string" && message.id.startsWith("skill-save:"))) &&
        (sender?.id !== chrome.runtime.id || (sender.frameId != null && sender.frameId !== 0) ||
         !sender.url?.startsWith("chrome-extension://" + chrome.runtime.id + "/") ||
         (!(message.type === "board.add_hint" && !("id" in message) && !("require_connected" in message)) &&
          !["apps.list", "computer.get_state", "pack.list", "pack.expert_panel", "pack.distill_status", "fleet.status"].includes(message.type) && wsClient?.getState() !== "connected"))) {
      sendResponse({ ok: false, error: "请从已配对的扩展页面操作" })
      return true
    }
    // Legacy Companion executes skill.craft immediately. Never let a native
    // preview, reviewed selection or cancellation fall back to that service.
    if ((message?.type === "pack.distill_cancel" || message?.type === "pack.distill_page" ||
         (message?.type === "skill.craft" && (message.count_only || message.count_id)) ||
         (message?.type === "pack.distill_all_scan" && message.count_id)) &&
         !wsClient?.isNativeDesktop()) {
      sendResponse({ok: false, error: "本机工作区已断开，请重新核对选择。"})
      return true
    }
    if (typeof message?.type === "string" && (/^(project_directory\.|workspace\.(pick|clear|set)$)/.test(message.type) ||
        ["knowledge.import_directory", "knowledge.import_local_file", "skill.import-path", "skill.import-folder"].includes(message.type))) {
      if (!workspaceSenderAllowed(sender, chrome.runtime.id) || wsClient?.getState() !== "connected") {
        sendResponse({ ok: false, error: "请从已配对的对话面板或工作中心选择目录。" })
        return true
      }
      // Only the scenario picker selects a persistent documents reference.
      // The coding picker still requires a live share of an enrolled ACP profile.
      if (message.type === "workspace.pick" && typeof message.id === "string" &&
          message.id.startsWith("packs-picker:") && wsClient.isNativeDesktop()) {
        message = { ...message, purpose: "documents" }
      }
    }
    if (message?.type === "thread.export_obsidian" || (typeof message?.type === "string" && message.type.startsWith("obsidian."))) {
      if (!workspaceSenderAllowed(sender, chrome.runtime.id) || wsClient?.getState() !== "connected") {
        sendResponse({ ok: false, error: "请从已连接的对话面板发起笔记导出。" })
        return false
      }
      if (wsClient.isNativeDesktop()) {
        return notesRelay.forward(message, sender, chrome.runtime.id, wsClient, sendResponse)
      }
    }
    // Only a dedicated full-page Port may carry terminal frames. The panel
    // may navigate to that page but cannot request, read or operate a PTY.
    if (typeof message?.type === "string" && message.type.startsWith("terminal.") &&
        (message.type !== "terminal.open_tab" || sender?.id !== chrome.runtime.id ||
         (sender.frameId != null && sender.frameId !== 0) ||
         !sender.url?.startsWith("chrome-extension://" + chrome.runtime.id + "/"))) {
      sendResponse({ ok: false, error: "请在终端标签页操作" })
      return true
    }
    // Only owned UI documents may use the paired desktop as a deputy. Page
    // content scripts have the same sender.id but their sender.url is a web URL.
    if (typeof message?.type === "string" &&
        /^(skill|knowledge|chat|thread|file\.upload|activity|todo|mcp|acp|config|settings|model\.center|security\.confirmation|user_env|overlay\.shell|task_loop|meeting|voice\.stt|composer\.lease|workspace)(\.|$)/.test(message.type) &&
        sender && (sender.id !== chrome.runtime.id || (sender.frameId != null && sender.frameId !== 0) ||
        !sender.url?.startsWith("chrome-extension://" + chrome.runtime.id + "/"))) {
      sendResponse({ ok: false, error: "请从已配对的扩展页面操作" })
      return true
    }
    if (["chat.send", "chat.regenerate", "file.upload"].includes(message?.type) &&
        message.chat_context !== undefined && !wsClient.supportsChatContext()) {
      const error = "当前桌面端不支持对话上下文控制，请更新桌面端后重试。"
      if (message.type === "file.upload") {
        // Broadcast correlated `file.upload_error` so background/foreground views
        // consistently surface the refusal notice (`R36-P2-02`).
        const tid =
          typeof message.threadId === "string" && message.threadId
            ? message.threadId
            : typeof message.thread_id === "string"
              ? message.thread_id
              : null
        const clientId =
          typeof message.clientMessageId === "string" && message.clientMessageId
            ? message.clientMessageId
            : undefined
        const uploadId =
          typeof message.uploadId === "string" && message.uploadId
            ? message.uploadId
            : undefined
        void chrome.runtime
          .sendMessage({
            type: tid ? "file.upload_error" : "error",
            error,
            ...(tid ? { thread_id: tid } : {}),
            ...(clientId ? { id: clientId, client_message_id: clientId } : {}),
            ...(uploadId ? { upload_id: uploadId } : {}),
          })
          .catch(() => {})
      } else {
        void chrome.runtime
          .sendMessage(buildChatSendErrorFrame(message, error))
          .catch(() => {})
      }
      sendResponse({ ok: false, error })
      return true
    }
    switch (message?.type) {
      case "chat.context.support":
        sendResponse({ supported: wsClient.supportsChatContext(), native:wsClient.isNativeDesktop(),
          taskWindows:wsClient.supportsTaskWindows(), confirmEach:wsClient.supportsConfirmEach() })
        return true
      case "knowledge.match_context":
        return contextMatches.forward(message,sender,wsClient,sendResponse)
      case "activity.preview":
      case "activity.preview_ocr":
      case "activity.import":
      case "activity.source":
        sendResponse({ ok: false, error: "截图和原文仅通过当前页面的专用连接提供。" })
        return true
      case "activity.state":
      case "activity.apps":
      case "activity.bind_window":
      case "activity.unbind_window":
      case "activity.pause_window":
      case "activity.configure":
      case "activity.scan":
      case "activity.analyze":
      case "activity.delete":
      case "todo.confirm":
      case "todo.create":
      case "todo.update":
      case "todo.dismiss":
      case "settings.assistant.propose":
      case "settings.assistant.apply":
      case "model.center.get":
      case "model.center.save":
      case "model.translation.models":
      case "meeting.save_minutes":
      case "meeting.recordings.list":
      case "meeting.prepare_assist":
      case "meeting.assist":
      case "meeting.live":
      case "meeting.material":
      case "meeting.translation.list":
      case "meeting.translation.prepare":
      case "meeting.translation.run":
      case "meeting.translation.cancel":
        sendResponse(forwardWorkspaceRequest(message, sender, chrome.runtime.id, wsClient))
        return false
      case "meeting.visual.list":
      case "meeting.visual.prepare":
      case "meeting.visual.execute":
      case "meeting.visual.cancel":
      case "meeting.visual.remove":
      case "meeting.visual.recover":
        sendResponse(meetingVisualRelay.forward(message, sender, chrome.runtime.id, wsClient))
        return false
      case "getStatus":
        sendResponse({
          connectionState: wsClient?.getState?.() ?? "disconnected",
        })
        return true

      // P1 C-RACE-07: DisconnectedBanner force reconnect (reset backoff)
      case "ws.forceReconnect":
        try {
          const result = wsClient?.forceReconnect?.()
          sendResponse({ ok: result === "connecting", result, connectionState: wsClient?.getState?.() ?? "disconnected" })
        } catch (e: any) {
          sendResponse({ ok: false, error: e?.message || String(e) })
        }
        return true

      // Side Panel → SW diagnostic breadcrumbs (no file bytes).
      case "diag.file_upload": {
        const phase = typeof message.phase === "string" ? message.phase : "unknown"
        logToCompanion("info", `extension.file_upload.${phase}`, {
          thread_id: message.thread_id ?? message.threadId ?? null,
          connection: message.connection ?? null,
          isProcessing: message.isProcessing ?? null,
          mapBusy: message.mapBusy ?? null,
          file_count: message.file_count ?? null,
          files: Array.isArray(message.files) ? message.files : undefined,
          sw_error: message.sw_error ?? null,
          ok: message.ok ?? null,
          diag: message.diag ?? null,
          ws: wsClient?.getDiag?.() ?? null,
        })
        sendResponse({ ok: true })
        return true
      }

      case "browser.window.status":
      case "browser.window.handoff":
      case "browser.window.takeover": {
        if (!workspaceSenderAllowed(sender,chrome.runtime.id) || !wsClient?.isNativeDesktop() ||
            typeof message.threadId !== "string" || !message.threadId || message.threadId.length>128) {
          sendResponse({ok:false})
          return false
        }
        if (message.type === "browser.window.takeover") {
          if (message.user_gesture !== true || typeof message.token !== "string" || !message.token ||
              taskWindows.token(message.threadId) !== message.token) {
            sendResponse({ok:false})
            return false
          }
          taskWindows.takeover(message.threadId).then(ok=>sendResponse({ok})).catch(()=>sendResponse({ok:false}))
          return true
        }
        if (message.type==="browser.window.handoff") {
          if (message.user_gesture!==true || !wsClient.supportsTaskHandoff() ||
              typeof message.id!=="string" || (message.afterRun!=null && typeof message.afterRun!=="string")) {
            sendResponse({ok:false,error:"请重新连接支持核对接手页的桌面端。"})
            return false
          }
          const current=wsClient.desktopBrowserConnectionCurrent()
          const op=registerDeferredThreadOp(message.threadId)
          const active=()=>!op.aborted && current() && wsClient.supportsTaskHandoff()
          void taskWindows.verifyHandoff(message.threadId,message.id,message.afterRun,nativeSiteHint,
            frame=>handoffReceipts.send(frame,active,wire=>wsClient.send(wire)))
            .then(sendResponse).finally(()=>op.release())
          return true
        }
        const state = taskWindows.state(message.threadId)
        const handoff = wsClient.supportsTaskHandoff() ? taskWindows.handoff(message.threadId) : undefined
        sendResponse({ok:true,state:state==="handoff" && !handoff ? "idle" : state,handoff,
          token:taskWindows.token(message.threadId)})
        return false
      }

      case "chat.send": {
        if (message.native_text_only !== undefined && (message.native_text_only !== true ||
            !wsClient.supportsConfirmEach() || !workspaceSenderAllowed(sender,chrome.runtime.id) ||
            message.steer || message.enqueue || message.taskWindow || message.context_review || message.siteReview)) {
          sendResponse({ok:false,error:"当前连接不支持仅对话，输入已保留。"})
          return false
        }
        if (message.taskWindow !== undefined && (message.taskWindow !== true || !wsClient.supportsTaskWindows() ||
            !workspaceSenderAllowed(sender,chrome.runtime.id) || message.enqueue || message.steer)) {
          sendResponse({ok:false,error:"请从已连接的普通对话中发送任务窗口请求。"})
          return false
        }
        const source: {pin?:string} = {}
        if ((message.context_review !== undefined || message.siteReview !== undefined) &&
            (!wsClient.isNativeDesktop() || message.enqueue || message.steer ||
            !contextMatches.claim(message,sender,source))) {
          const error="本次资料选择已失效，请在原对话重新核对。"
          if(workspaceSenderAllowed(sender,chrome.runtime.id))
            void chrome.runtime
              .sendMessage(buildChatSendErrorFrame(message, error))
              .catch(()=>{})
          sendResponse({ok:false,error})
          return false
        }
        // Config is kept in sync with companion via config.set / config.updated.
        // The companion uses its global config; no per-request override is needed.
        // hostname: site_knowledge auto-load only (not a trust/cookie gate). Dual-review 2026-07-28.
        //
        // Echo user turn to all UI surfaces (Side Panel + Cockpit). Companion does
        // not rebroadcast the user message; each React tree has its own store, so
        // Cockpit-only optimistic ADD would never appear in the panel history.
        const threadId = message.threadId as string | undefined
        const userText = typeof message.message === "string" ? message.message : ""
        const clientMessageId =
          (typeof message.clientMessageId === "string" && message.clientMessageId) ||
          newTempUserMessageId(threadId)
        const echoUser = (sent: boolean) => {
          if (!sent || !threadId || !userText.trim()) return
          // Forward complete provenance (`private_material`, `source_taints`) on every
          // optimistic cross-view `chat.user` echo so sibling views NEVER downgrade
          // `VisualFrames` to `UnknownLegacy` on disconnect/edit/resubmit (`R57-P0-01`).
          const privateMaterial =
            message.private_material === true || message.derived_suggestion === true
              ? true
              : message.private_material === false
                ? false
                : undefined
          const sourceTaints =
            typeof message.source_taints === "number" &&
            Number.isSafeInteger(message.source_taints) &&
            message.source_taints >= 0
              ? message.source_taints
              : undefined
          chrome.runtime
            .sendMessage({
              type: "chat.user",
              thread_id: threadId,
              message_id: clientMessageId,
              content: userText,
              created_at: new Date().toISOString(),
              ...(privateMaterial !== undefined ? { private_material: privateMaterial } : {}),
              ...(sourceTaints !== undefined ? { source_taints: sourceTaints } : {}),
            })
            .catch(() => {
              /* panel/cockpit may be closed */
            })
        }
        const sendCreate = (context?: ActiveTabContext, pin?: string) => {
          const frame = buildChatWireFrame(message, clientMessageId, context, pin)
          const sent = wsClient.send(frame)
          const secondary = message.enqueue === true || message.steer === true
          if (!sent) {
            chrome.runtime.sendMessage(
              buildChatSendErrorFrame(
                message,
                "桌面端未连接，请打开 CMspark 后重试",
                true,
              ),
            )
          } else if (!secondary && !wsClient.isNativeDesktop()) {
            // The native host broadcasts chat.user after acceptance. A local
            // socket write can still be rejected before the turn is created.
            // Only older Companion peers need this optimistic cross-view echo.
            echoUser(true)
          }
          sendResponse({ ok: sent })
        }
        if (wsClient.isNativeDesktop() && !message.native_text_only && !message.steer && !message.enqueue && !message.taskWindow &&
            refersToCurrentPage(userText)) {
          if (source.pin !== undefined) {
            sendCreate(undefined, source.pin)
            return true
          }
          const current = wsClient.desktopBrowserConnectionCurrent()
          const deferredOp = registerDeferredThreadOp(threadId)
          void withHostnameBudget(pinCurrentPage, 1200)
            .then((pin) => {
              if (deferredOp.aborted) {
                sendResponse({ ok: false, aborted: true, error: "已停止发送。" })
                return
              }
              if (current()) sendCreate(undefined, pin ?? "")
              else sendResponse({ ok: false, error: "连接已变化，请重新发送。" })
            })
            .finally(() => deferredOp.release())
          return true
        }
        if (wsClient.isNativeDesktop() || message.steer === true || message.chat_context?.include_page === false) {
          sendCreate()
          return true
        }
        // Site-knowledge hostname is best-effort; never stall chat.create on tabs.query.
        const deferredOp = registerDeferredThreadOp(threadId)
        withHostnameBudget(() => getActiveTabContext())
          .then((hostname) => {
            if (deferredOp.aborted) {
              sendResponse({ ok: false, aborted: true, error: "已停止发送。" })
              return
            }
            sendCreate(hostname)
          })
          .catch(() => {
            if (deferredOp.aborted) {
              sendResponse({ ok: false, aborted: true, error: "已停止发送。" })
              return
            }
            sendCreate()
          })
          .finally(() => deferredOp.release())
        return true
      }

      case "computer.maximum.arm":
      case "computer.maximum.get":
      case "computer.maximum.review":
      case "computer.maximum.revoke": {
        const url = sender?.url?.split(/[?#]/)[0]
        const panel = sender?.id === chrome.runtime.id && (url === chrome.runtime.getURL("sidepanel.html") ||
          url === chrome.runtime.getURL("tabs/workspace.html"))
        sendResponse({ ok: panel && wsClient?.getState() === "connected" && wsClient.send(message) })
        return false
      }
      case "file.upload.part": {
        const extensionPage = sender?.id === chrome.runtime.id && sender.url?.startsWith(chrome.runtime.getURL(""))
        if (!extensionPage || wsClient?.getState() !== "connected") sendResponse({ ok: false })
        else if (!wsClient.supportsFileUploadParts()) sendResponse({ ok: false, unsupported: true })
        else sendResponse({ ok: wsClient.send(message) })
        return false
      }
      case "file.upload": {
        // Diagnostics: locate where uploads die (panel → SW → WS → companion).
        // Never log base64 content — only names/sizes/types/payload estimate.
        const filesArr = Array.isArray(message.files) ? message.files : []
        const fileMeta = filesArr.map((f: any) => ({
          name: typeof f?.name === "string" ? f.name : "?",
          type: typeof f?.type === "string" ? f.type : "",
          size: typeof f?.size === "number" ? f.size : undefined,
          content_b64_len: typeof f?.content === "string" ? f.content.length : 0,
        }))
        const contentB64Total = fileMeta.reduce(
          (n: number, f: { content_b64_len: number }) => n + (f.content_b64_len || 0),
          0,
        )
        // Rough JSON envelope size excluding double-counting: names + b64 body.
        const approxPayloadBytes = contentB64Total + 512 + fileMeta.length * 128
        const diagBase = {
          thread_id: message.threadId || null,
          message_len:
            typeof message.message === "string" ? message.message.length : 0,
          file_count: filesArr.length,
          files: fileMeta,
          approx_payload_bytes: approxPayloadBytes,
          approx_payload_mb: Math.round((approxPayloadBytes / (1024 * 1024)) * 1000) / 1000,
          ws: wsClient?.getDiag?.() ?? { state: "unknown" },
        }
        logToCompanion("info", "extension.file_upload.sw_received", diagBase)

        const doSend = (context?: ActiveTabContext) => {
          const payload = buildUploadWireFrame(message, context)
          let jsonBytes = 0
          try {
            jsonBytes = new TextEncoder().encode(JSON.stringify(payload)).length
          } catch {
            jsonBytes = -1
          }
          if (shouldRefuseWsFrame(jsonBytes)) {
            const clientId =
              typeof message.clientMessageId === "string" && message.clientMessageId
                ? message.clientMessageId
                : undefined
            chrome.runtime.sendMessage({
              type: "file.upload_error",
              thread_id: message.threadId,
              ...(clientId ? { id: clientId, client_message_id: clientId } : {}),
              error: "附件总体积过大，请少选几个文件",
            })
            sendResponse({ ok: false, diag: { sent: false, json_bytes: jsonBytes, over_companion_10mb: true } })
            return true
          }
          const before = wsClient?.getDiag?.() ?? null
          const sent = wsClient.send(payload)
          const after = wsClient?.getDiag?.() ?? null
          logToCompanion(sent ? "info" : "warn", "extension.file_upload.ws_send", {
            ...diagBase,
            sent,
            hostname: context?.hostname || null,
            json_bytes: jsonBytes,
            json_mb: jsonBytes > 0 ? Math.round((jsonBytes / (1024 * 1024)) * 1000) / 1000 : null,
            ws_before: before,
            ws_after: after,
            // 10MB companion MAX_WS_MESSAGE_SIZE — flag client-side estimate
            over_companion_10mb: jsonBytes > 10 * 1024 * 1024,
          })
          if (!sent) {
            // S45 dual-review nit: stamp upload_error so Side Panel clears the
            // correct mapBusy after mid-upload thread switch (not bare `error`).
            const tid =
              typeof message.threadId === "string" && message.threadId
                ? message.threadId
                : typeof message.thread_id === "string"
                  ? message.thread_id
                  : null
            const clientId =
              typeof message.clientMessageId === "string" && message.clientMessageId
                ? message.clientMessageId
                : undefined
            chrome.runtime.sendMessage({
              type: tid ? "file.upload_error" : "error",
              error: "桌面端未连接，请打开 CMspark 后重试",
              ...(tid ? { thread_id: tid } : {}),
              ...(clientId ? { id: clientId, client_message_id: clientId } : {}),
            })
          }
          sendResponse({
            ok: sent,
            diag: {
              sent,
              json_bytes: jsonBytes,
              ws: after,
              file_count: filesArr.length,
            },
          })
        }

        if (wsClient.isNativeDesktop() || message.chat_context?.include_page === false) {
          doSend()
          return true
        }
        const uploadAbortTid =
          typeof message.threadId === "string" && message.threadId
            ? message.threadId
            : typeof message.thread_id === "string"
              ? message.thread_id
              : ""
        const deferredUpload = registerDeferredThreadOp(uploadAbortTid)
        withHostnameBudget(() => getActiveTabContext())
          .then((hostname) => {
            if (deferredUpload.aborted) {
              sendResponse({ ok: false, aborted: true })
              return
            }
            doSend(hostname || undefined)
          })
          .catch((e: any) => {
            if (deferredUpload.aborted) {
              sendResponse({ ok: false, aborted: true })
              return
            }
            logToCompanion("warn", "extension.file_upload.hostname_failed", {
              ...diagBase,
              error: e?.message || String(e),
            })
            doSend(undefined)
          })
          .finally(() => deferredUpload.release())
        return true
      }

      case "chat.abort": {
        const abortTid = message.threadId || message.thread_id
        // Invalidate any deferred `chat.create` / `file.upload` awaiting `pinCurrentPage`
        // or `getActiveTabContext` BEFORE forwarding `chat.abort` (`R40-P1-10`, `R58-P1-09`).
        abortDeferredThreadOps(abortTid)
        if (workspaceSenderAllowed(sender,chrome.runtime.id)) taskWindows.finish(abortTid)
        wsClient.send({
          type: "chat.abort",
          thread_id: abortTid,
        })
        sendResponse({ ok: true })
        return true
      }

      case "composer.lease.release_overlay": {
        const extensionPage = sender?.id === chrome.runtime.id && sender.url?.startsWith(chrome.runtime.getURL(""))
        const sent = !!extensionPage && wsClient?.getState() === "connected" && wsClient.send({ type: "composer.lease.release_overlay" })
        sendResponse({ ok: sent })
        return false
      }

      case "composer.lease.get": {
        const extensionPage = sender?.id === chrome.runtime.id && sender.url?.startsWith(chrome.runtime.getURL(""))
        const tid = typeof message.thread_id === "string" ? message.thread_id : ""
        const sent = !!extensionPage && !!tid && wsClient?.getState() === "connected" && wsClient.send({ type: "composer.lease.get", thread_id: tid })
        sendResponse({ ok: sent })
        return false
      }

      // Stop one in-flight shell_exec process tree without aborting the whole chat.
      case "shell.exec.abort": {
        const sent = wsClient.send({
          type: "shell.exec.abort",
          tool_call_id: message.tool_call_id || message.toolCallId || null,
          thread_id: message.thread_id || message.threadId || null,
        })
        sendResponse({ ok: sent })
        return true
      }

      case "chat.regenerate": {
        const regenTid = typeof message.thread_id === "string" ? message.thread_id : ""
        const regenId = typeof message.id === "string" && message.id ? message.id : undefined
        const deferredRegen = registerDeferredThreadOp(regenTid)
        const sendRegen = (context?: ActiveTabContext) => {
          if (deferredRegen.aborted) {
            sendResponse({ ok: false, aborted: true, error: "已停止发送。" })
            return
          }
          const sent = wsClient.send({
            type: "chat.regenerate",
            ...(regenId ? { id: regenId } : {}),
            thread_id: message.thread_id,
            ...(message.fleet_after_run_id && { fleet_after_run_id: message.fleet_after_run_id }),
            message_id: message.message_id,
            message: message.message,
            ...(message.private_material === true ? { private_material: true } : {}),
            ...(typeof message.source_taints === "number"
              ? { source_taints: message.source_taints }
              : {}),
            chat_context: message.chat_context,
            ...(context || {}),
          })
          if (!sent) {
            chrome.runtime.sendMessage({
              type: "error",
              ...(regenId ? { id: regenId } : {}),
              ...(regenTid ? { thread_id: regenTid } : {}),
              request_type: "chat.regenerate",
              error: "桌面端未连接，无法重新生成",
            })
          }
          sendResponse({ ok: sent })
        }
        if (wsClient.isNativeDesktop() || message.chat_context?.include_page === false) {
          deferredRegen.release()
          sendRegen()
          return true
        }
        withHostnameBudget(() => getActiveTabContext())
          .then((hostname) => sendRegen(hostname))
          .catch(() => sendRegen())
          .finally(() => deferredRegen.release())
        return true
      }

      case "config.set": {
        // Companion remains the source of truth. Only its config.updated frames
        // update the extension cache; sending or queueing is not persistence.
        // P1-1: pass through non-empty confirmation_phrase for security flag arm step-up.
        // Empty string is omitted (companion rejects empty as missing_phrase anyway).
        // P0-4: report actual ws send result (same as acp.* forward) — do not claim ok
        // when Companion is disconnected.
        const armPhrase =
          typeof message.confirmation_phrase === "string"
            ? message.confirmation_phrase.trim()
            : ""
        if (message.id !== undefined &&
            (typeof message.id !== "string" || !/^[A-Za-z0-9:_-]{1,100}$/.test(message.id))) {
          sendResponse({ ok: false, error: "INVALID_CONFIG_REQUEST_ID" })
          return true
        }
        if (message.config_revision !== undefined &&
            (typeof message.config_revision !== "string" || message.config_revision.length === 0 || message.config_revision.length > 128)) {
          sendResponse({ ok: false, error: "INVALID_CONFIG_REVISION" })
          return true
        }
        if (!wsClient) {
          sendResponse({ ok: false, error: "Service worker 未初始化，请重载扩展" })
          return true
        }
        // Correlated draft writes must never be queued across authentication or
        // reconnect: a later replay can overwrite a newer session's choice.
        if (message.id !== undefined && message.config_revision !== undefined &&
            !wsClient.desktopBrowserConnectionCurrent()()) {
          sendResponse({ ok: false, error: "CONFIG_CONNECTION_NOT_READY" })
          return true
        }
        const sent = wsClient.send({
          type: "config.set",
          config: message.config,
          ...(message.id !== undefined ? { id: message.id } : {}),
          ...(message.config_revision !== undefined ? { config_revision: message.config_revision } : {}),
          ...(armPhrase ? { confirmation_phrase: armPhrase } : {}),
        })
        if (!sent) {
          sendResponse({
            ok: false,
            error: "桌面端未连接，请打开 CMspark，在侧栏重新连接",
          })
          return true
        }
        sendResponse({ ok: true })
        return true
      }

      case "browser.tab.authorize": {
        const current = wsClient?.desktopBrowserConnectionCurrent()
        if (
          sender.id !== chrome.runtime.id ||
          !current ||
          !current() ||
          !wsClient?.isNativeDesktop() ||
          !wsClient.supportsV2Capability("single_tab_auth_v2")
        ) {
          sendResponse({ ok: false, error: "当前未连接支持单标签授权的桌面端" })
          return false
        }
        const threadId = typeof message.thread_id === "string" ? message.thread_id.trim() : ""
        if (!threadId) {
          sendResponse({ ok: false, error: "缺少 thread_id" })
          return false
        }
        ;(async () => {
          try {
            const tabId = typeof message.tab_id === "number" && Number.isSafeInteger(message.tab_id) && message.tab_id > 0
              ? message.tab_id
              : (await chrome.tabs.query({ active: true, lastFocusedWindow: true }))[0]?.id
            if (!current() || !wsClient?.isNativeDesktop() || !wsClient.supportsV2Capability("single_tab_auth_v2")) {
              sendResponse({ ok: false, error: "桌面端连接已切换，请重试单标签授权" })
              return
            }
            if (!tabId) {
              sendResponse({ ok: false, error: "未找到可授权的活动网页标签" })
              return
            }
            const tab = await chrome.tabs.get(tabId)
            const site = await browserSiteTarget(tabId, tab.url)
            if (!current() || !wsClient?.isNativeDesktop() || !wsClient.supportsV2Capability("single_tab_auth_v2")) {
              sendResponse({ ok: false, error: "桌面端连接已切换，请重试单标签授权" })
              return
            }
            if (!site) {
              sendResponse({ ok: false, error: "当前页面不支持单标签授权（仅支持普通 HTTP/HTTPS 网页）" })
              return
            }
            const reqId = typeof message.id === "string" && message.id ? message.id : `sta-${Date.now()}-${Math.random().toString(36).slice(2, 8)}`
            const result = await new Promise<{ ok: boolean; id?: string; tab_id?: number; display_url?: string; error?: string }>((resolve) => {
              const timer = setTimeout(() => {
                if (pendingTabAuthorize.delete(reqId)) {
                  resolve({ ok: false, error: "等待桌面端确认单标签授权超时" })
                }
              }, 5000)
              pendingTabAuthorize.set(reqId, { current, resolve, timer })
              const sent = current() && wsClient.send({
                type: "browser.tab.authorize",
                id: reqId,
                thread_id: threadId,
                tab_id: site.tab_id,
                path: site.path,
                display_url: site.display_url,
                navigation_key: site.navigation_key,
                isolated_controls: typeof chrome.scripting?.executeScript === "function",
                horizontal_scroll: typeof chrome.scripting?.executeScript === "function",
              })
              if (!sent) {
                clearTimeout(timer)
                pendingTabAuthorize.delete(reqId)
                resolve({ ok: false, error: "发送授权请求失败" })
              }
            })
            sendResponse(result)
          } catch (e: any) {
            sendResponse({ ok: false, error: e?.message || "单标签授权失败" })
          }
        })()
        return true
      }

      case "native.cruise.get":
      case "native.cruise.ask_each":
      case "native.cruise.set":
        sendResponse(forwardNativeCruise(message, sender, chrome.runtime.id, wsClient))
        return false
      case "native.chat.configure":
        sendResponse(forwardNativeChat(message, sender, chrome.runtime.id, wsClient))
        return false
      case "config.test": {
        if (message.id !== undefined || message.user_gesture !== undefined) {
          sendResponse(forwardNativeChat(message, sender, chrome.runtime.id, wsClient))
          return false
        }
        // message.llmOverride: unsaved UI fields (protocol/profile/url/key) for the probe.
        // Always forward object when present so protocol is tested before Save;
        // companion merges api_key only when non-masked.
        const raw = message.llmOverride
        const llmOverride =
          raw && typeof raw === "object"
            ? raw
            : null
        const sent = wsClient?.send({
          type: "config.test",
          llm_override: llmOverride,
          ...(message.testVisionFallback === true ? { test_vision_fallback: true } : {}),
        })
        sendResponse(sent ? { ok: true } : { ok: false, error: "桌面端未连接" })
        return true
      }

      case "config.testVision":
        // Forward to companion; result comes back as config.testVisionResult via WebSocket
        sendResponse({ ok: wsClient.send({ type: "config.testVision" }) === true })
        return true

      case "config.get":
        // The authoritative response arrives asynchronously and must retain the caller's ID.
        sendResponse(forwardConfigGet(message, wsClient))
        return true

      // Only the extension settings UI can replace the remembered endpoint.
      case "ws.getPairingStatus":
      case "ws.setSecret": {
        const url = sender?.url?.split(/[?#]/)[0]
        if (sender?.id !== chrome.runtime.id || (sender.frameId != null && sender.frameId !== 0) ||
            (url !== chrome.runtime.getURL("sidepanel.html") && url !== chrome.runtime.getURL("tabs/workspace.html"))) {
          sendResponse({ ok: false, error: "请从扩展设置配对" })
          return false
        }
        if (message.type === "ws.getPairingStatus") {
          wsClient.pairingStatus().then(sendResponse)
          return true
        }
        const secret = typeof message.secret === "string" ? message.secret.trim() : ""
        if (!secret) {
          sendResponse({ ok: false, error: "密钥不能为空" })
          return true
        }
        wsClient.setSecret(secret, (ok, reason) => {
          if (ok) {
            sendResponse({ ok: true })
            return
          }
          sendResponse({ ok: false, reason, error: pairingFailureMessage(reason) })
        })
        return true
      }

      case "cockpit.picture": {
        const request = getHydrateSnapshot().pendingConfirmations.find(p => p.confirmation_id===message.confirmation_id)
        readPicture(request, sender).then(value=>sendResponse(value || {ok:false})).catch(()=>sendResponse({ok:false}))
        return true
      }
      case "security.confirmation.response": {
        const pending = getHydrateSnapshot().pendingConfirmations.find(p => p.confirmation_id === message.confirmation_id)
        const trusted = isCockpitSender(sender)
        const inline = pending?.browser_inline_review === true && !!browserReviewLabel(pending)
        // Even deny/stop binds to the challenge currently shown. The worker
        // never grants trust or accepts an arbitrary stop target from this UI.
        if (!pending || typeof message.approved !== "boolean" || !wsClient?.desktopBrowserConnectionCurrent()() ||
            (message.allow_task_page_reads === true &&
              (!inline || !message.approved || message.stop_thread === true || !canOfferTaskPageReads(pending))) ||
            (inline && (!wsClient.isNativeDesktop() || (!trusted && !isReviewWorkspace(sender)) ||
              message.user_gesture !== true || message.nonce_response !== pending.nonce_challenge ||
              (message.stop_thread === true && (message.approved || message.stop_thread_id !== pending.thread_id)))) ||
            (!inline && !trusted && (cockpitOnly(pending) || !workspaceSenderAllowed(sender, chrome.runtime.id))) ||
            (message.approved && pending.nonce_challenge && message.nonce_response !== pending.nonce_challenge.toUpperCase()) ||
            (pending.native_preview && !consentPicture(pending, message, sender))) {
          sendResponse({ok:false})
          return false
        }
        wsClient.invalidateCockpitIdle()
        // Forward full Side Panel fields: add_to_whitelist, nonce_response,
        // add_to_thread_whitelist, stop_thread. Companion handleSecurityConfirmationResponse
        // already consumes these (server.ts ~1481-1515). Dropping them silently
        // breaks whitelist persistence, nonce challenge, and thread trust.
        const ok = wsClient.send(buildSecurityConfirmationWsPayload(inline ? {
          confirmation_id: pending.confirmation_id, approved: message.approved,
          allow_task_page_reads: message.allow_task_page_reads === true,
          nonce_response: message.nonce_response, stop_thread: message.stop_thread,
          stop_thread_id: pending.thread_id,
        } : message))
        if (ok) noteSecurityConfirmationGone(message.confirmation_id)
        sendResponse({ ok })
        return false
      }

      case "mcp.toggle_enabled":
      case "mcp.add":
      case "mcp.update":
      case "mcp.delete":
      case "mcp.toggle_server":
      case "mcp.set_selection":
      case "mcp.confirm.revoke":
        // Never queue changes across pairings, or send a legacy form
        // (possibly containing env/headers) to the native desktop.
        if (!wsClient?.desktopBrowserConnectionCurrent()() ||
            (message.require_connected === true) !== wsClient.isNativeDesktop()) {
          sendResponse({ok:false,error:"桌面连接已变化，请重新打开 MCP 面板。"})
          return true
        }
        sendResponse(forwardWorkspaceRequest(message, sender, chrome.runtime.id, wsClient))
        return true

      case "modules.list":
      case "modules.set_enabled":
      case "modules.update":
      case "modules.set_profile":
        if (!wsClient?.desktopBrowserConnectionCurrent()()) {
          sendResponse({ok:false,error:"请从已连接的工作中心或侧栏操作。"})
          return true
        }
        sendResponse(forwardWorkspaceRequest(message, sender, chrome.runtime.id, wsClient))
        return true

      case "enterprise.session_trust.status":
      case "enterprise.session_trust.revoke":
        return enterpriseTrust.forward(message, sender, chrome.runtime.id, wsClient, sendResponse)

      case "site.counter.status":
      case "site.counter.reset":
        forwardSiteCounterSettings(message, sender, wsClient).then(sendResponse, () => sendResponse({ ok:false }))
        return true

      case "thread.select":
        if (wsClient.send(threadHistoryRequest(message.threadId, typeof message.id === "string" ? message.id : undefined))) noteSiteCounterUiSelection(message.threadId)
        sendResponse({ ok: true })
        return true

      case "thread.update":
        if ((message.expected_knowledge_scope !== undefined || message.fleet_after_run_id !== undefined) && !workspaceSenderAllowed(sender, chrome.runtime.id)) {
          sendResponse({ ok: false, error: "仅工作中心和对话面板可修改知识范围" })
          return false
        }
        if ((message.require_connected || message.fleet_after_run_id !== undefined) && wsClient.getState() !== "connected") {
          sendResponse({ ok: false, error: "桌面端未连接，尚未保存" })
          return false
        }
        const metadataSent = wsClient.send({ type: "thread.update", id: message.id, thread_id: message.threadId || message.thread_id, updates: message.updates,
          ...(message.fleet_after_run_id ? { fleet_after_run_id: message.fleet_after_run_id } : {}),
          ...(message.expected_knowledge_scope !== undefined ? { expected_knowledge_scope: message.expected_knowledge_scope } : {}) })
        sendResponse({ ok: metadataSent })
        return true

      case "project.list":
      case "project.create":
      case "project.rename":
      case "project.archive":
      case "project.restore":
      case "thread.project.set": {
        if (!projectMetadataSenderAllowed(sender, chrome.runtime.id)) { sendResponse({ ok: false, error: "仅插件对话面板可整理项目" }); return false }
        if (wsClient.getState() !== "connected") { sendResponse({ ok: false, error: "桌面端未连接，尚未保存" }); return false }
        const { require_connected: _connection, ...frame } = message
        sendResponse({ ok: wsClient.send(frame) })
        return true
      }

      case "thread.run_progress.toggle":
        sendResponse(forwardWorkspaceRequest({
          type: "thread.run_progress.toggle",
          thread_id: message.thread_id || message.threadId,
          item_id: message.item_id,
          user_gesture: message.user_gesture === true,
        }, sender, chrome.runtime.id, wsClient))
        return false

      case "task_loop.arm":
      case "task_loop.stop":
        sendResponse(forwardWorkspaceRequest(message, sender, chrome.runtime.id, wsClient))
        return false

      case "thread.delete": {
        if (wsClient.getState() !== "connected") {
          sendResponse({ id: message.id, ok: false, error: "桌面端未连接，未发送操作" })
          return false
        }
        // Ordinary deletion is recoverable from either desktop or extension.
        const sent = wsClient.send({
          type: "thread.delete",
          id: message.id,
          thread_id: message.thread_id || message.threadId,
          mode: message.mode === "hard" ? "hard" : "trash",
          ...(message.mode === "hard" ? { only_trashed: true } : {}),
        })
        sendResponse({ id: message.id, ok: sent })
        return true
      }

      case "thread.batch_delete": {
        if (wsClient.getState() !== "connected") {
          sendResponse({ id: message.id, ok: false, error: "桌面端未连接，未发送操作" })
          return false
        }
        const ids = Array.isArray(message.thread_ids) ? message.thread_ids : []
        // Multi-select product default is recycle bin; permanent only with mode hard.
        const sent = wsClient.send({
          type: "thread.batch_delete",
          id: message.id,
          thread_ids: ids,
          mode: message.mode === "hard" ? "hard" : "trash",
          ...(message.mode === "hard" && message.only_empty !== true ? { only_trashed: true } : {}),
          ...(message.only_empty === true ? { only_empty: true } : {}),
          ...(message.probe !== undefined ? { probe: message.probe } : {}),
        })
        sendResponse({ id: message.id, ok: sent })
        return true
      }

      case "thread.restore": {
        if (wsClient.getState() !== "connected") {
          sendResponse({ id: message.id, ok: false, error: "桌面端未连接，未发送操作" })
          return false
        }
        const sent = wsClient.send({
          type: "thread.restore",
          id: message.id,
          thread_id: message.thread_id,
          thread_ids: message.thread_ids,
        })
        sendResponse({ id: message.id, ok: sent })
        return true
      }

      case "thread.suggest_cleanup": {
        wsClient.send({
          type: "thread.suggest_cleanup",
          from: message.from,
          to: message.to,
          include_workers: message.include_workers === true,
          except_thread_id: message.except_thread_id || undefined,
        })
        sendResponse({ ok: true })
        return true
      }

      case "apps.window":
      case "apps.drift_status":
      case "apps.check_drift":
      case "apps.reapprove": {
        // Explicit owner actions never enter the legacy pre-auth replay queue.
        if (!projectMetadataSenderAllowed(sender, chrome.runtime.id) || !wsClient || wsClient.getState() !== "connected") {
          sendResponse({ ok: false, error: "连接不可用，未发送；请刷新当前应用状态后核对。" })
          return true
        }
        try { sendResponse({ ok: wsClient.send(message) }) }
        catch { sendResponse({ ok: false, error: "发送结果未知，请刷新当前应用状态后核对。" }) }
        return true
      }

      case "thread.list": {
        wsClient.send({
          type: "thread.list",
          include_trashed: message.include_trashed === true,
          only_trashed: message.only_trashed === true,
        })
        sendResponse({ ok: true })
        return true
      }

      case "thread.batch_auto_title": {
        wsClient.send({
          type: "thread.batch_auto_title",
          thread_ids: Array.isArray(message.thread_ids) ? message.thread_ids : undefined,
          only_empty: message.only_empty !== false,
        })
        sendResponse({ ok: true })
        return true
      }

      case "thread.extract_digest": {
        const payload: Record<string, unknown> = { type: "thread.extract_digest" }
        if (Array.isArray(message.thread_ids)) payload.thread_ids = message.thread_ids
        if (message.thread_id) payload.thread_id = message.thread_id
        if (message.force) payload.force = true
        wsClient.send(payload)
        sendResponse({ ok: true })
        return true
      }

      case "thread.related": {
        wsClient.send({
          type: "thread.related",
          thread_id: message.thread_id,
          limit: typeof message.limit === "number" ? message.limit : 5,
        })
        sendResponse({ ok: true })
        return true
      }

      case "knowledge.related": {
        wsClient.send({
          type: "knowledge.related",
          id: message.id,
          limit: 3,
        })
        sendResponse({ ok: true })
        return true
      }

      case "knowledge.get": {
        wsClient.send({ type: "knowledge.get", id: message.id })
        sendResponse({ ok: true })
        return true
      }

      case "knowledge.update": {
        wsClient.send({
          type: "knowledge.update",
          id: message.id,
          user_gesture: message.user_gesture === true,
          title: message.title,
          description: message.description,
          tags: message.tags,
          body: message.body,
        })
        sendResponse({ ok: true })
        return true
      }

      case "knowledge.export": {
        wsClient.send({
          type: "knowledge.export",
          id: message.id,
          user_gesture: message.user_gesture === true,
        })
        sendResponse({ ok: true })
        return true
      }

      case "knowledge.delete": {
        wsClient.send({
          type: "knowledge.delete",
          id: message.id,
          user_gesture: message.user_gesture === true,
        })
        sendResponse({ ok: true })
        return true
      }

      case "knowledge.suggest": {
        // #272: reader-side 建议说明/标签 — draft only, no write verb.
        wsClient.send({
          type: "knowledge.suggest",
          id: message.id,
          user_gesture: message.user_gesture === true,
        })
        sendResponse({ ok: true })
        return true
      }

      case "knowledge.preview_cancel": {
        // #272: 跳过解读 — abort the in-flight companion extraction.
        wsClient.send({ type: "knowledge.preview_cancel", id: message.id })
        sendResponse({ ok: true })
        return true
      }

      case "thread.distill_preview": {
        wsClient.send({
          type: "thread.distill_preview",
          thread_id: message.thread_id,
        })
        sendResponse({ ok: true })
        return true
      }

      case "thread.cleanup_empty":
        wsClient.send({
          type: "thread.cleanup_empty",
          except_thread_id: message.except_thread_id || undefined,
        })
        sendResponse({ ok: true })
        return true

      case "thread.generate_title":
        wsClient.send({ type: "thread.generate_title", thread_id: message.thread_id })
        sendResponse({ ok: true })
        return true

      case "thread.fork": {
        const sent = wsClient.send({ type: "thread.fork", thread_id: message.thread_id, message_id: message.message_id, operation_id: message.operation_id })
        if (!sent) {
          chrome.runtime.sendMessage({ type: "error", error: "桌面端未连接，无法创建分支", request_type: "thread.fork", operation_id: message.operation_id })
        }
        sendResponse({ ok: sent })
        return true
      }

      case "thread.create": {
        // P1: SW single-flight for blank auto-create (Panel + Cockpit each run useWebSocket).
        // Empty alias + client id = auto blank; drop concurrent creates within 2s window.
        const alias = message.alias || ""
        // Explicit UI intent bypasses only auto-create deduplication. This hint
        // proves no human gesture, grants no authority, and is not sent over WS.
        const isBlankAuto = message.user_gesture !== true && !alias && typeof message.id === "string" && message.id
        if (isBlankAuto) {
          const now = Date.now()
          const g = globalThis as any
          if (g.__cmsparkBlankCreateUntil && now < g.__cmsparkBlankCreateUntil) {
            sendResponse({ ok: true, deduped: true })
            return true
          }
          g.__cmsparkBlankCreateUntil = now + 2000
        }
        const sent = wsClient.send({ type: "thread.create", alias, id: message.id })
        sendResponse({ ok: sent, sent })
        return true
      }

      case "page.import_notebooklm": {
        // v1: extension-only. Extracts current tab content via chrome.scripting,
        // formats as frontmatter Markdown, returns to caller for Blob download.
        // No companion round-trip (Round 2 architecture decision: Z over X).
        //
        // `.catch` is mandatory: any future regression that throws synchronously inside
        // handleNotebooklmExport (instead of being caught and returned as {ok:false})
        // would otherwise leave the message channel hanging — caller's `await
        // sendMessage` never resolves. (Phase 4 review catch.)
        handleNotebooklmExport()
          .then(sendResponse)
          .catch(e => sendResponse({ ok: false, error: `Background handler crashed: ${e?.message || String(e)}` }))
        return true
      }

      // ---------- v1.1: NotebookLM online importer ----------
      case "notebooklm.list_notebooks": {
        listNotebooks()
          .then(result => sendResponse(result))
          .catch(e => sendResponse({ ok: false, error: e?.message || String(e), notebooks: [] }))
        return true
      }
      case "notebooklm.start_batch": {
        const items = Array.isArray(message.items) ? message.items : []
        const notebookId = typeof message.notebook_id === "string" ? message.notebook_id : undefined
        startBatch(items, notebookId)
          .then(state => sendResponse({ ok: true, state }))
          .catch(e => sendResponse({ ok: false, error: e?.message || String(e) }))
        return true
      }
      case "notebooklm.cancel_batch": {
        cancelBatch()
          .then(() => sendResponse({ ok: true }))
          .catch(e => sendResponse({ ok: false, error: e?.message || String(e) }))
        return true
      }
      case "notebooklm.get_batch_state": {
        sendResponse({ ok: true, state: getActiveBatch() })
        return false
      }

      // ---------- v1.2: pathways + notebook create ----------
      case "notebooklm.create_notebook": {
        const name = typeof message.name === "string" ? message.name : ""
        if (!name.trim()) {
          sendResponse({ ok: false, error: "Notebook name required" })
          return false
        }
        createNotebookViaRpc(name)
          .then(sendResponse)
          .catch(e => sendResponse({ ok: false, error: e?.message || String(e) }))
        return true
      }

      case "notebooklm.suggest_notebook_name": {
        // P2: Companion one-shot LLM (no extension storage api_key / direct fetch)
        const companionOneshot = (req: {
          systemPrompt: string
          userContent: string
        }) =>
          new Promise<{ ok: boolean; text?: string; error?: string }>((resolve) => {
            const id = crypto.randomUUID()
            const timer = setTimeout(() => {
              pendingLlmOneshot.delete(id)
              resolve({ ok: false, error: "timeout" })
            }, 12_000)
            pendingLlmOneshot.set(id, (r) => {
              clearTimeout(timer)
              resolve(r)
            })
            const sent = wsClient.send({
              type: "llm.oneshot",
              id,
              system_prompt: req.systemPrompt,
              user_content: req.userContent,
            })
            if (!sent) {
              clearTimeout(timer)
              pendingLlmOneshot.delete(id)
              resolve({ ok: false, error: "companion_disconnected" })
            }
          })
        suggestNotebookName(companionOneshot)
          .then(sendResponse)
          .catch((e) =>
            sendResponse({ ok: false, source: "none", error: e?.message || String(e) }),
          )
        return true
      }

      case "notebooklm.extract_page_links": {
        ;(async () => {
          try {
            const [tab] = await chrome.tabs.query({ active: true, currentWindow: true })
            if (!tab?.id) {
              sendResponse({ ok: false, error: "No active tab" })
              return
            }
            const results = await chrome.scripting.executeScript({
              target: { tabId: tab.id },
              func: extractPageLinksRunner,
            })
            const frame = results?.[0] as any
            if (frame?.error) {
              sendResponse({ ok: false, error: `Injection error: ${frame.error}` })
              return
            }
            sendResponse(frame?.result || { ok: false, error: "No result" })
          } catch (e: any) {
            sendResponse({ ok: false, error: e?.message || String(e) })
          }
        })()
        return true
      }

      case "notebooklm.extract_ai_chat": {
        ;(async () => {
          try {
            const [tab] = await chrome.tabs.query({ active: true, currentWindow: true })
            if (!tab?.id) {
              sendResponse({ ok: false, error: "No active tab" })
              return
            }
            const results = await chrome.scripting.executeScript({
              target: { tabId: tab.id },
              func: extractAiChatRunner,
            })
            const frame = results?.[0] as any
            if (frame?.error) {
              sendResponse({ ok: false, error: `Injection error: ${frame.error}` })
              return
            }
            sendResponse(frame?.result || { ok: false, error: "No result" })
          } catch (e: any) {
            sendResponse({ ok: false, error: e?.message || String(e) })
          }
        })()
        return true
      }

      case "notebooklm.fetch_feed": {
        const url = typeof message.url === "string" ? message.url : ""
        if (!url) {
          sendResponse({ ok: false, error: "URL required" })
          return false
        }
        ;(async () => {
          try {
            const feed = await fetchFeed(url)
            if (feed) {
              sendResponse({ ok: true, feed })
              return
            }
            const discovered = await discoverFeed(url)
            if (discovered) {
              const feed2 = await fetchFeed(discovered)
              if (feed2) {
                sendResponse({ ok: true, feed: feed2, discoveredFrom: discovered })
                return
              }
            }
            sendResponse({ ok: false, error: "无法解析为 RSS / Atom feed（也尝试了自动发现）" })
          } catch (e: any) {
            sendResponse({ ok: false, error: e?.message || String(e) })
          }
        })()
        return true
      }

      case "notebooklm.parse_opml": {
        const text = typeof message.text === "string" ? message.text : ""
        try {
          const feeds = parseOpml(text)
          sendResponse({ ok: true, feeds })
        } catch (e: any) {
          sendResponse({ ok: false, error: e?.message || String(e) })
        }
        return false
      }

      case "notebooklm.fetch_multiple_feeds": {
        const urls: string[] = Array.isArray(message.urls) ? message.urls : []
        ;(async () => {
          try {
            const feeds = await fetchMultipleFeeds(urls)
            sendResponse({ ok: true, feeds })
          } catch (e: any) {
            sendResponse({ ok: false, error: e?.message || String(e) })
          }
        })()
        return true
      }

      case "notebooklm.fetch_youtube_playlist": {
        const url = typeof message.url === "string" ? message.url : ""
        const playlistId = parsePlaylistId(url)
        if (!playlistId) {
          sendResponse({ ok: false, error: "无法解析 playlist ID（确认是 YouTube playlist URL）" })
          return false
        }
        fetchPlaylist(playlistId)
          .then(sendResponse)
          .catch(e => sendResponse({ ok: false, error: e?.message || String(e) }))
        return true
      }

      case "notebooklm.set_youtube_api_key": {
        const key = typeof message.key === "string" ? message.key : ""
        setYouTubeApiKey(key)
          .then(() => sendResponse({ ok: true }))
          .catch(e => sendResponse({ ok: false, error: e?.message || String(e) }))
        return true
      }

      case "notebooklm.get_youtube_api_key": {
        getYouTubeApiKey()
          .then(key => sendResponse({ ok: true, key }))
          .catch(e => sendResponse({ ok: false, error: e?.message || String(e) }))
        return true
      }

      case "thread.list":
      case "thread.export_obsidian":
      case "obsidian.pick_vault_folder":
      case "obsidian.refresh_profile":
      case "skill.list":
      case "skill.refresh":
      case "skill.craft":
      case "skill.activate":
      case "skill.deactivate":
      case "skill.export":
      case "skill.import":
      case "skill.import-folder":
      case "skill.import-files":
      case "skill.import-path":
      case "skill.delete":
      case "knowledge.list":
      // 注意：knowledge.graph 不在此列——无页面发该 runtime 消息（复审 NIT-4
      // 死分支已移除）；图谱 tab 走 knowledge_graph.open/refresh 独立 case。
      case "knowledge.import":
      case "knowledge.preview":
      case "knowledge.import_directory":
      case "knowledge.import_local_file":
      // #274: knowledge folders (six user_gesture verbs; forwarded verbatim —
      // companion validate + router enforce gesture/bucket/path shape).
      case "knowledge.folder_create":
      case "knowledge.folder_rename":
      case "knowledge.folder_update":
      case "knowledge.folder_suggest":
      case "knowledge.folder_delete":
      case "knowledge.move":
      case "pack.list":
      case "pack.install":
      case "pack.apply":
      case "pack.unapply":
      case "pack.uninstall":
      case "pack.get":
      // #369: expert segment — HARD_DENY 后有效工具面 + spawn 用量（read-only）
      case "pack.expert_panel":
      case "pack.save_user":
      case "pack.delete_user":
      case "pack.suggest_config":
      // #370: expert distill — 手点归纳 / armed 队列（默认 off）/ 状态只读
      case "pack.distill_expert":
      case "pack.distill_arm":
      case "pack.distill_disarm":
      case "pack.distill_drain":
      case "pack.distill_status":
      // #411: one-shot whole-history distill（count_only 预点数 + 全量扫描）
      case "pack.distill_all_scan":
      case "pack.distill_page":
      case "pack.distill_cancel":
      // Outbound MCP L4+ grants (Settings)
      case "outbound_mcp.grants.list":
      case "outbound_mcp.grants.issue":
      case "outbound_mcp.grants.revoke":
      case "outbound_mcp.grants.revoke_all":
      case "outbound_mcp.set_require_grant":
      case "fleet.status":
      case "fleet.followup.choose":
      case "fleet.stop_all":
      case "worker.pause":
      case "worker.resume":
      case "tab.force_release":
      case "board.get":
      case "board.stop":
      case "board.next":
      case "board.release":
      case "board.add_hint":
      case "workspace.pick":
      case "workspace.set":
      case "workspace.clear":
      // 默认工作目录 (Settings → 数据): 侧栏「选择目录 / 恢复内置目录 / 三步迁移确认 / 取消预检」。
      // 选择目录只经 companion 原生 picker 写入 project_directory.default_root，
      // 不扩大 ACP / 命令 / MCP / 下载范围；companion validate + handler 双层围栏。
      case "project_directory.get":
      case "project_directory.pick":
      case "project_directory.use_builtin":
      case "project_directory.migration.status":
      case "project_directory.migration.confirm":
      case "project_directory.migration.cancel":
      case "netsec.authorize_task":
      // ADR-021 unattended desktop (process-memory grant; phrase on arm)
      case "security.unattended.arm":
      case "security.unattended.disarm":
      case "security.unattended.status":
      case "history.query":
      case "history.export":
      case "history.failure_events":
      case "mcp.list":
      // ADR-019 user-env / Secrets (auth-gated companion handlers; never store values here)
      case "user_env.list":
      case "user_env.set":
      case "user_env.delete":
      case "apps.list":
      case "apps.enumerate":
      case "apps.add":
      case "apps.remove":
      case "apps.set_policy":
      case "apps.set_enabled":
      // 编程接力 ACP (Composition live session)
      case "acp.list":
      case "acp.sessions.list":
      case "acp.rediscover":
      case "acp.adopt_discovered":
      case "acp.toggle_enabled":
      case "acp.session.prepare_manual_entry":
      case "acp.session.cancel":
      case "acp.session.followup":
      case "acp.session.prompt":
      case "acp.ui_start":
      case "acp.apply_diff":
      // B-lite S1: one-line git status for Coding Agent Panel context bar
      case "coding.git_status":
      case "acp.workspace_status":
      // 坐标 computer-use(WP4):每应用坐标开关(AppsPanel 卡片菜单;开启由
      // companion 生物识别门承担)、急停按钮(任务条)、全局态只读行、证据目录打开。
      case "apps.set_coordinate_allowed":
      case "computer.task.abort":
      case "computer.get_state":
      case "computer.set_enabled":
      case "computer.evidence.open":
      // WP5-I4 实验层开关族:设置页六路由透传。开启由 companion 生物识别门
      // 承担(D2,同 :727-728 坐标开关先例);license/download/delete/reset 由
      // companion validateWsMessage + handler belt 双层围栏(source:"settings"
      // 在面板侧固定注入,扩展不做信任判定)。
      case "computer.model.get_state":
      case "computer.model.get_license":
      case "computer.model.set_enabled":
      case "computer.model.license_response":
      case "computer.model.download":
      case "computer.model.delete":
      case "computer.model.reset_circuit_breaker":
      case "computer.model.set_variant":
      case "computer.model.set_download_source":
      case "computer.model.set_model_root":
      case "computer.model.pick_model_root":
      case "computer.model.set_python_mode":
      case "computer.model.pick_python_path":
      case "computer.model.ensure_python_env":
      case "computer.model.install_deps":
      // Path B M0 voice.model.* (settings dual fence; companion validate + handler belt).
      case "voice.model.get_state":
      case "voice.model.download":
      case "voice.model.cancel":
      case "voice.model.delete":
      case "voice.model.set_active":
      case "voice.model.set_engine":
      case "voice.external.set":
      case "voice.model.set_prefs":
      // #260 diarize speaker-embedding model (settings fence on companion side).
      case "voice.model.diarize_download":
      case "voice.model.diarize_cancel":
      case "voice.model.diarize_delete":
      // Path B: download cmspark-whisper runtime (settings). Missing cases were
      // reported as「扩展版本过旧」via Unknown message type map — not a version skew.
      case "voice.binary.download":
      case "voice.binary.cancel":
      // #259: Windows SAPI probe mirror (settings 引擎链路状态 / browser→system escalation).
      case "voice.system.state":
      // Path B M1/M2 voice.stt.* (runtime Side Panel; companion origin fence + session service).
      // M2 near-rt: partial_request must be forwarded or SW returns "Unknown message type"
      // (settings maps that to「扩展版本过旧或不匹配」— false alarm).
      case "voice.stt.start":
      case "voice.stt.chunk":
      case "voice.stt.end":
      case "voice.stt.abort":
      case "voice.stt.partial_request":
      // Dictation+ D1b ASR Refiner (text-only)
      case "voice.refine.request":
      case "voice.refine.abort":
      // Dictation+ D2 hold state → companion tray indicator (control plane, no audio)
      case "voice.dictation.hold_state":
      // Meeting minutes scene (Mtg0 paste + Mtg1 live capture)
      case "meeting.create":
      case "meeting.preparation.open":
      case "meeting.asr.get":
      case "meeting.asr.set":
      case "meeting.asr.authorize":
      case "meeting.asr.segment":
      case "meeting.asr.cancel":
      case "system.ping":
      case "meeting.start":
      case "meeting.end":
      case "meeting.list":
      case "meeting.delete":
      case "meeting.get":
      case "meeting.set_transcript":
      case "meeting.append_transcript":
      case "meeting.apply_silence_cut":
      case "meeting.set_speakers":
      case "meeting.bulk_speaker":
      case "meeting.import_text":
      case "meeting.import_reference":
      case "meeting.set_reference":
      case "meeting.auto_diarize":
      // #260 PCM upload pipeline for embedding diarize (in-memory only, local).
      case "meeting.diarize.upload_start":
      case "meeting.diarize.upload_chunk":
      case "meeting.diarize.upload_end":
      case "meeting.video.open":
      case "meeting.video.append":
      case "meeting.video.finish":
      case "meeting.video.discard":
      case "meeting.prepare_minutes":
      case "meeting.generate_minutes":
      case "meeting.prepare_knowledge_export":
      case "meeting.export_knowledge":
      case "meeting.set_status":
      case "overlay.shell.open":
      case "fleet.suggest.status":
      case "fleet.suggest.decide":
      case "ui.open_sidepanel": {
        // Forward to companion. Always call sendResponse so Side Panel callbacks
        // never see "The message port closed before a response was received"
        // (that lastError fires when no listener answers — default used to return
        // false without sendResponse, and any throw before sendResponse did the same).
        try {
          if (!wsClient) {
            sendResponse({ ok: false, error: "Service worker 未初始化，请重载扩展" })
            return true
          }
          if ((message.type === "fleet.suggest.status" || message.type === "fleet.suggest.decide" || message.type === "board.next" ||
              message.type === "meeting.preparation.open") &&
              (!workspaceSenderAllowed(sender, chrome.runtime.id) || !wsClient.isNativeDesktop())) {
            sendResponse({ ok: false, error: "请在已连接桌面版的对话侧栏中操作。" })
            return true
          }
          if (message.type === "fleet.followup.choose" && message.action === "verify_external_effect" &&
              !workspaceSenderAllowed(sender, chrome.runtime.id)) {
            sendResponse({ ok: false, error: "请在子任务面板中确认核对结果。" })
            return true
          }
          if (message.type === "fleet.followup.choose" && wsClient.getState() !== "connected") {
            sendResponse({ ok: false, error: "桌面端未连接，请连接后重试。" })
            return true
          }
          if (message.type === "board.add_hint" && message.require_connected && wsClient.getState() !== "connected") {
            sendResponse({ ok: false, error: "尚未验证桌面端连接，提示未发送" })
            return true
          }
          // New Hint UI requests must not survive in the pre-auth send queue.
          // Legacy requests retain their existing forwarding contract.
          const { require_connected: _connection, ...hintFrame } = message
          const frame = message.type === "board.add_hint" && message.require_connected ? hintFrame : message
          const sent = message.type === "system.ping" ? wsClient.observeMeetingPcm(message.id) : wsClient.send(frame)
          if (!sent) {
            sendResponse({
              ok: false,
              error: "桌面端未连接，请打开 CMspark，在侧栏重新连接",
            })
            return true
          }
          sendResponse({ ok: true })
        } catch (e: any) {
          sendResponse({ ok: false, error: e?.message || String(e) })
        }
        return true
      }

      case "voice.ptt.page_chord": {
        // Bind page PTT exclusively to the originating top-level tab + complete document identity (`R34-P0-03`, `R35-P0-03`, `R40-P1-12`).
        const senderTabId = sender.tab?.id
        if (typeof senderTabId !== "number" || (sender.frameId !== undefined && sender.frameId !== 0)) {
          sendResponse({ ok: false, error: "invalid_page_sender" })
          return true
        }
        let kind: "down" | "up" | "blur" | "tick" | "stop_locked" =
          message.kind === "up"
            ? "up"
            : message.kind === "blur"
              ? "blur"
              : message.kind === "tick"
                ? "tick"
                : message.kind === "stop_locked"
                  ? "stop_locked"
                  : "down"
        const pageAuthoritative = message.pageAuthoritative === true
        const docId =
          typeof message.pageDocId === "string" && message.pageDocId.trim()
            ? message.pageDocId.trim()
            : ""
        const gestureId =
          typeof message.pageGestureId === "string" && message.pageGestureId.trim()
            ? message.pageGestureId.trim()
            : undefined
        const eventAt =
          typeof message.eventAt === "number" && Number.isFinite(message.eventAt)
            ? message.eventAt
            : undefined
        // If the page sent `stop_locked` on an editable field only because an earlier
        // busy-rejected double-tap's `voice.ptt.reset` never reached the tab (so NO view
        // ever accepted or claimed that locked gesture, `R46-P1-05`), promote to a fresh
        // `"down"`. Whenever ANY view accepted or claimed the locked gesture (`R55-P1-07`),
        // keep `"stop_locked"` strictly terminal and NEVER mint a new `"down"` token!
        let convertedToDown = false
        let convertedFreshStart = false
        let convertedPriorTapUpAt: number | undefined
        let effectiveGestureId = gestureId
        if (kind === "stop_locked" && message.editable === true) {
          let exactTok: string | undefined
          let latestTok: string | undefined
          for (const [tok, entry] of pagePttTargets.entries()) {
            if (entry.tabId === senderTabId && (!docId || entry.docId === docId)) {
              latestTok = tok
              if (gestureId && entry.gestureId === gestureId) {
                exactTok = tok
              }
            }
          }
          const matchedTok = exactTok ?? latestTok
          const matchedRec = matchedTok
            ? (pagePttTargets.get(matchedTok) as
                | (BoundPagePttTarget & { accepted?: boolean; lockedAccepted?: boolean })
                | undefined)
            : undefined
          // Distinguish genuine locked-recording ownership (`claimedPagePttGestures` or
          // `lockedAccepted === true`) from ordinary non-locked tap acceptance (`accepted`)
          // so a desynced tap that never locked can still promote cleanly (`R57-P2-02`).
          const lockedOwnedByAnyView =
            Boolean(matchedTok && claimedPagePttGestures.has(matchedTok)) ||
            matchedRec?.lockedAccepted === true
          if (!lockedOwnedByAnyView) {
            kind = "down"
            convertedToDown = true
            // Preserve the exact prior short-tap release timestamp so ONLY an unexpired
            // double-tap window (`eventAt - lastUpAt <= 300ms` after a `<300ms` accepted
            // tap) mirrors `await_double` -> `locked`, while an expired promotion starts
            // cleanly in `holding` on BOTH page and view (`R58-P1-10`, `R59-P1-07`)!
            const priorDownAt = matchedRec?.downAt
            const priorUpAt = matchedRec?.lastUpAt
            const wasShortTap =
              typeof priorDownAt === "number" &&
              typeof priorUpAt === "number" &&
              priorUpAt - priorDownAt < 300
            const withinDoubleWindow =
              matchedRec?.accepted === true &&
              wasShortTap &&
              eventAt !== undefined &&
              eventAt >= priorUpAt &&
              eventAt - priorUpAt <= 300
            convertedFreshStart = !withinDoubleWindow
            if (withinDoubleWindow) {
              convertedPriorTapUpAt = priorUpAt
            }
            if (typeof message.promoteGestureId === "string" && message.promoteGestureId.trim()) {
              effectiveGestureId = message.promoteGestureId.trim()
            }
          }
        }
        let pageTarget: { tabId: number; url: string; docId: string; targetToken: string; gestureId?: string } | undefined
        let forwardedTargetToken: string | undefined
        if (kind === "down") {
          const url = stripUrlFragment(sender.tab?.url || sender.url || message.pageUrl || "")
          // Require complete document identity (`url` + `pageDocId`) at admission —
          // never mint a token that could fall through to tab-only insertion (`R35-P0-03`).
          if (!url || !docId) {
            sendResponse({ ok: false, error: "missing_document_identity" })
            return true
          }
          const targetToken = `ptt-${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 10)}`
          // Permanently supersede every older gesture token registered on this tab BEFORE
          // inserting the new gesture so even after this newer gesture is later consumed
          // and deleted by `voice.ptt.insert_text`, an older delayed `page_accept(g1)` or
          // `claim_gesture(g1)` can NEVER revive (`R54-P1-07`)!
          for (const entry of pagePttTargets.values()) {
            const rec = entry as BoundPagePttTarget & { superseded?: boolean }
            if (rec.tabId === senderTabId) {
              rec.superseded = true
            }
          }
          if (pagePttTargets.size >= 32) {
            const oldest = pagePttTargets.keys().next().value
            if (oldest) {
              pagePttTargets.delete(oldest)
              claimedPagePttGestures.delete(oldest)
            }
          }
          pagePttTargets.set(targetToken, {
            tabId: senderTabId,
            url,
            docId,
            ...(effectiveGestureId ? { gestureId: effectiveGestureId } : {}),
            issuedAt: Date.now(),
            downAt: eventAt ?? Date.now(),
          })
          activePagePttByTab.set(senderTabId, { docId, targetToken })
          pageTarget = {
            tabId: senderTabId,
            url,
            docId,
            targetToken,
            ...(effectiveGestureId ? { gestureId: effectiveGestureId } : {}),
          }
        } else {
          const isDeparting = kind === "blur" && message.departing === true
          if (kind === "blur" || kind === "stop_locked") {
            // Focus loss, Escape, document departure (`pagehide`/`beforeunload`), or explicit
            // locked-session termination (`stop_locked`, `R55-P1-07`):
            // invalidate/cancel EVERY target token bound to this `(tabId, docId)` — without
            // minting a new start token — and bind the forwarded terminal event to the exact
            // originating `pageGestureId` (or latest gesture token on that tab) so stale
            // acceptances/claims can NEVER resurrect recording (`R52-P1-07`, `R53-P1-05`)
            // and non-owner sibling views NEVER treat locked stop as tap 1!
            let exactGestureToken: string | undefined
            let latestMatchingToken: string | undefined
            for (const [tok, entry] of pagePttTargets.entries()) {
              const rec = entry as BoundPagePttTarget & {
                invalidated?: boolean
                blurred?: boolean
              }
              if (rec.tabId === senderTabId && (!docId || rec.docId === docId)) {
                rec.blurred = true
                if (isDeparting) rec.invalidated = true
                latestMatchingToken = tok
                if (gestureId && rec.gestureId === gestureId) {
                  exactGestureToken = tok
                }
              }
            }
            const active = activePagePttByTab.get(senderTabId)
            if (active && (!docId || active.docId === docId)) {
              activePagePttByTab.delete(senderTabId)
            }
            if (exactGestureToken) {
              forwardedTargetToken = exactGestureToken
            } else if (latestMatchingToken) {
              forwardedTargetToken = latestMatchingToken
            } else if (active && (!docId || active.docId === docId)) {
              forwardedTargetToken = active.targetToken
            }
          } else {
            const active = activePagePttByTab.get(senderTabId)
            let resolvedToken: string | undefined
            if (active) {
              if (docId && active.docId !== docId) {
                sendResponse({ ok: false, error: "stale_page_gesture" })
                return true
              }
              resolvedToken = active.targetToken
            } else if (kind === "up" || kind === "tick") {
              // If a busy sibling temporarily cleared `activePagePttByTab` via
              // `voice.ptt.page_reset` before an idle view's `voice.ptt.page_accept`
              // restored routing, correlate this physical release/tick back to the exact
              // non-superseded, non-blurred gesture so we STILL bind `forwardedTargetToken`
              // and latch the FIRST physical release timestamp (`R62-P1-04`).
              let exactTok: string | undefined
              let latestTok: string | undefined
              for (const [tok, entry] of pagePttTargets.entries()) {
                const rec = entry as BoundPagePttTarget & {
                  invalidated?: boolean
                  blurred?: boolean
                  superseded?: boolean
                }
                if (
                  rec.tabId === senderTabId &&
                  (!docId || rec.docId === docId) &&
                  rec.invalidated !== true &&
                  rec.blurred !== true &&
                  rec.superseded !== true &&
                  (!gestureId || !rec.gestureId || rec.gestureId === gestureId)
                ) {
                  latestTok = tok
                  if (gestureId && rec.gestureId === gestureId) {
                    exactTok = tok
                  }
                }
              }
              resolvedToken = exactTok ?? latestTok
            }
            if (resolvedToken) {
              forwardedTargetToken = resolvedToken
              if (kind === "up") {
                // Latch ONLY the first physical key release for each gesture so subsequent
                // modifier keyups (Shift/Control releasing after Space) NEVER extend an
                // expired double-tap window (`R60-F07`, `R62-P1-04`).
                const rec = pagePttTargets.get(resolvedToken)
                if (rec && rec.lastUpAt === undefined) {
                  rec.lastUpAt = eventAt ?? Date.now()
                }
              }
            }
          }
        }
        try {
          chrome.runtime.sendMessage({
            type: "voice.ptt.from_page",
            kind,
            tabId: senderTabId,
            ...(eventAt !== undefined ? { eventAt } : {}),
            ...(pageAuthoritative ? { pageAuthoritative: true } : {}),
            ...(convertedFreshStart ? { freshStart: true } : {}),
            ...(forwardedTargetToken ? { targetToken: forwardedTargetToken } : {}),
            ...(pageTarget ? { pageTarget } : {}),
          })
        } catch {
          /* side panel may be closed */
        }
        sendResponse({
          ok: true,
          ...(pageTarget ? { pageTarget } : {}),
          ...(convertedToDown
            ? {
                convertedToDown: true,
                freshStart: convertedFreshStart,
                ...(convertedPriorTapUpAt !== undefined
                  ? { priorTapUpAt: convertedPriorTapUpAt }
                  : {}),
              }
            : {}),
        })
        return true
      }
      case "voice.ptt.page_accept": {
        const isExtensionAcceptSender =
          !sender?.tab ||
          (sender.id === chrome.runtime.id &&
            typeof sender.url === "string" &&
            sender.url.startsWith(`chrome-extension://${chrome.runtime.id}/`))
        if (!isExtensionAcceptSender) {
          sendResponse({ ok: false, error: "forbidden_sender" })
          return true
        }
        const acceptToken =
          typeof message.targetToken === "string" ? message.targetToken.trim() : ""
        if (acceptToken) {
          const bound = pagePttTargets.get(acceptToken) as
            | (BoundPagePttTarget & {
                accepted?: boolean
                lockedAccepted?: boolean
                resetSent?: boolean
                invalidated?: boolean
                blurred?: boolean
                superseded?: boolean
              })
            | undefined
          if (bound?.invalidated === true || bound?.blurred === true) {
            try {
              chrome.runtime.sendMessage({
                type: "voice.ptt.from_page",
                kind: "blur",
                tabId: bound.tabId,
                targetToken: acceptToken,
                eventAt: Date.now(),
                pageAuthoritative: true,
              })
            } catch {
              /* */
            }
            sendResponse({
              ok: false,
              error: bound.invalidated === true ? "target_document_departed" : "gesture_cancelled",
            })
            return true
          }
          if (bound) {
            // Preserve per-tab monotonic latest-gesture ordering independently of both
            // `activePagePttByTab` AND token consumption (`insert_text` deletion): an older
            // `page_accept(g1)` marked `superseded` MUST NEVER revive (`R53-P1-05`, `R54-P1-07`)!
            let latestTokenForTab: string | undefined
            for (const [tok, entry] of pagePttTargets.entries()) {
              if (entry.tabId === bound.tabId) latestTokenForTab = tok
            }
            if (bound.superseded === true || (latestTokenForTab && latestTokenForTab !== acceptToken)) {
              sendResponse({ ok: false, error: "stale_page_gesture" })
              return true
            }
            bound.accepted = true
            if (message.locked === true) {
              bound.lockedAccepted = true
            }
            // If an earlier busy sibling view ran `voice.ptt.page_reset` in a separate
            // extension message task BEFORE this idle view accepted, atomically restore
            // `activePagePttByTab` and re-arm the content script's blur delivery (`R49-P1-08`)!
            activePagePttByTab.set(bound.tabId, { docId: bound.docId, targetToken: acceptToken })
            if (bound.resetSent) {
              bound.resetSent = false
              try {
                const p = chrome.tabs?.sendMessage?.(
                  bound.tabId,
                  {
                    type: "voice.ptt.restore",
                    docId: bound.docId,
                    ...(bound.gestureId ? { gestureId: bound.gestureId } : {}),
                  },
                  { frameId: 0 },
                ) as unknown as Promise<unknown> | undefined
                if (p && typeof p.catch === "function") p.catch(() => {})
              } catch {
                /* tab may be closed or unreachable */
              }
            }
          }
        }
        sendResponse({ ok: true })
        return true
      }
      case "voice.ptt.page_reset": {
        const isExtensionResetSender =
          !sender?.tab ||
          (sender.id === chrome.runtime.id &&
            typeof sender.url === "string" &&
            sender.url.startsWith(`chrome-extension://${chrome.runtime.id}/`))
        if (!isExtensionResetSender) {
          sendResponse({ ok: false, error: "forbidden_sender" })
          return true
        }
        const resetTabId = typeof message.tabId === "number" ? message.tabId : undefined
        const resetDocId = typeof message.docId === "string" ? message.docId : undefined
        const resetGestureId = typeof message.gestureId === "string" ? message.gestureId : undefined
        const resetTargetToken =
          typeof message.targetToken === "string" ? message.targetToken : undefined
        const gestureOwnedByAnyView = (): boolean => {
          if (!resetTargetToken) return false
          if (claimedPagePttGestures.has(resetTargetToken)) return true
          const bound = pagePttTargets.get(resetTargetToken) as
            | (BoundPagePttTarget & { accepted?: boolean; resetSent?: boolean })
            | undefined
          return bound?.accepted === true
        }
        if (gestureOwnedByAnyView()) {
          sendResponse({ ok: true, ignored: true })
          return true
        }
        if (resetTabId !== undefined) {
          // Defer reset by one microtask for same-turn siblings AND record `bound.resetSent`
          // so even if a busy view resets in an earlier macrotask before an idle view accepts
          // or claims in a later extension message task, acceptance/claim restores active
          // routing and re-arms blur delivery on the content script (`R48-P1-05`, `R49-P1-08`).
          Promise.resolve().then(() => {
            if (gestureOwnedByAnyView()) return
            const boundReset = resetTargetToken
              ? (pagePttTargets.get(resetTargetToken) as
                  | (BoundPagePttTarget & { accepted?: boolean; resetSent?: boolean })
                  | undefined)
              : undefined
            if (boundReset) boundReset.resetSent = true
            const active = activePagePttByTab.get(resetTabId)
            // Correlate reset strictly to the exact rejected targetToken/gesture so delayed
            // reset delivery can NEVER clear a newer active page gesture (`R47-P1-05`).
            if (
              active &&
              (!resetDocId || active.docId === resetDocId) &&
              (!resetTargetToken || active.targetToken === resetTargetToken)
            ) {
              activePagePttByTab.delete(resetTabId)
            }
            try {
              const p = chrome.tabs?.sendMessage?.(
                resetTabId,
                {
                  type: "voice.ptt.reset",
                  ...(resetDocId ? { docId: resetDocId } : {}),
                  ...(resetGestureId ? { gestureId: resetGestureId } : {}),
                },
                { frameId: 0 },
              ) as unknown as Promise<unknown> | undefined
              if (p && typeof p.catch === "function") p.catch(() => {})
            } catch {
              /* tab may be closed or unreachable */
            }
          })
        }
        sendResponse({ ok: true })
        return true
      }
      case "voice.ptt.claim_gesture": {
        // Single-owner capture election across sidepanel + workspace views (`R36-P1-04`).
        // Only extension UI documents (sidepanel or workspace tab) may claim a page gesture.
        const isExtensionSender =
          !sender?.tab ||
          (sender.id === chrome.runtime.id &&
            typeof sender.url === "string" &&
            sender.url.startsWith(`chrome-extension://${chrome.runtime.id}/`))
        if (!isExtensionSender) {
          sendResponse({ ok: false, claimed: false, error: "forbidden_sender" })
          return true
        }
        const targetToken =
          typeof message.targetToken === "string" ? message.targetToken.trim() : ""
        const viewId =
          typeof message.viewId === "string" ? message.viewId.trim() : ""
        if (!targetToken || !viewId || !pagePttTargets.has(targetToken)) {
          sendResponse({ ok: false, claimed: false, error: "target_unbound" })
          return true
        }
        const boundClaimTarget = pagePttTargets.get(targetToken) as
          | (BoundPagePttTarget & {
              accepted?: boolean
              resetSent?: boolean
              invalidated?: boolean
              blurred?: boolean
              superseded?: boolean
            })
          | undefined
        if (boundClaimTarget?.invalidated === true || boundClaimTarget?.blurred === true) {
          try {
            chrome.runtime.sendMessage({
              type: "voice.ptt.from_page",
              kind: "blur",
              tabId: boundClaimTarget.tabId,
              targetToken,
              eventAt: Date.now(),
              pageAuthoritative: true,
            })
          } catch {
            /* */
          }
          sendResponse({
            ok: false,
            claimed: false,
            error:
              boundClaimTarget.invalidated === true
                ? "target_document_departed"
                : "gesture_cancelled",
          })
          return true
        }
        if (boundClaimTarget) {
          let latestTokenForTab: string | undefined
          for (const [tok, entry] of pagePttTargets.entries()) {
            if (entry.tabId === boundClaimTarget.tabId) latestTokenForTab = tok
          }
          if (
            boundClaimTarget.superseded === true ||
            (latestTokenForTab && latestTokenForTab !== targetToken)
          ) {
            sendResponse({ ok: false, claimed: false, error: "stale_page_gesture" })
            return true
          }
        }
        const existingOwner = claimedPagePttGestures.get(targetToken)
        if (existingOwner && existingOwner !== viewId) {
          sendResponse({ ok: true, claimed: false })
          return true
        }
        if (!existingOwner) {
          if (claimedPagePttGestures.size >= 64) {
            const oldest = claimedPagePttGestures.keys().next().value
            if (oldest) claimedPagePttGestures.delete(oldest)
          }
          claimedPagePttGestures.set(targetToken, viewId)
        }
        if (boundClaimTarget) {
          boundClaimTarget.accepted = true
          activePagePttByTab.set(boundClaimTarget.tabId, {
            docId: boundClaimTarget.docId,
            targetToken,
          })
          if (boundClaimTarget.resetSent) {
            boundClaimTarget.resetSent = false
            try {
              const p = chrome.tabs?.sendMessage?.(
                boundClaimTarget.tabId,
                {
                  type: "voice.ptt.restore",
                  docId: boundClaimTarget.docId,
                  ...(boundClaimTarget.gestureId ? { gestureId: boundClaimTarget.gestureId } : {}),
                },
                { frameId: 0 },
              ) as unknown as Promise<unknown> | undefined
              if (p && typeof p.catch === "function") p.catch(() => {})
            } catch {
              /* tab may be closed or unreachable */
            }
          }
        }
        sendResponse({ ok: true, claimed: true })
        return true
      }
      case "voice.ptt.insert_text": {
        const isExtensionInsertSender =
          !sender?.tab ||
          (sender.id === chrome.runtime.id &&
            typeof sender.url === "string" &&
            sender.url.startsWith(`chrome-extension://${chrome.runtime.id}/`))
        if (!isExtensionInsertSender) {
          sendResponse({ ok: false, error: "forbidden_sender", targetChanged: true })
          return true
        }
        const text = typeof message.text === "string" ? message.text : ""
        if (!text) {
          sendResponse({ ok: false, error: "empty" })
          return true
        }
        const sessionId = typeof message.sessionId === "string" ? message.sessionId.trim() : ""
        const rawTarget =
          message.pageTarget && typeof message.pageTarget === "object"
            ? (message.pageTarget as { tabId?: unknown; url?: unknown; docId?: unknown; targetToken?: unknown })
            : null
        const targetToken =
          typeof rawTarget?.targetToken === "string" ? rawTarget.targetToken.trim() : ""
        const bound = targetToken ? pagePttTargets.get(targetToken) : undefined
        if (
          !sessionId ||
          usedPagePttSessions.has(sessionId) ||
          !bound ||
          !bound.docId ||
          !bound.url ||
          rawTarget?.tabId !== bound.tabId ||
          rawTarget?.docId !== bound.docId
        ) {
          sendResponse({ ok: false, error: "target_unbound", targetChanged: true })
          return true
        }
        pagePttTargets.delete(targetToken)
        claimedPagePttGestures.delete(targetToken)
        if (activePagePttByTab.get(bound.tabId)?.targetToken === targetToken) {
          activePagePttByTab.delete(bound.tabId)
        }
        if (usedPagePttSessions.size >= 64) {
          const oldestSession = usedPagePttSessions.values().next().value
          if (oldestSession) usedPagePttSessions.delete(oldestSession)
        }
        usedPagePttSessions.add(sessionId)
        if (!browserBridge) {
          sendResponse({ ok: false, error: "no_bridge" })
          return true
        }
        // Perform document verification + mutation ATOMICALLY inside `browserBridge.tabQueue`
        // so queued tab operations can never race a document replacement (`R35-P0-03`).
        browserBridge
          .insertBoundPageText({
            tabId: bound.tabId,
            expectedUrl: bound.url,
            expectedDocId: bound.docId,
            ...(bound.gestureId ? { gestureId: bound.gestureId } : {}),
            text,
          })
          .then((res) => sendResponse(res))
          .catch((e: any) =>
            sendResponse({ ok: false, outcome_unknown: true, error: e?.message || String(e) }),
          )
        return true
      }

      // Read-only originating-tab focus & direct read-only re-observation for OutcomeUnknown
      // recovery (`DESIGN.md:134-136`, `R43-P1-07`, `R44-P1-06`). Never hijacks an unrelated active tab.
      case "browser.focus_origin_tab":
      case "browser.focus_active_tab": {
        focusOutcomeUnknownTab({
          tabId: message.tabId,
          url: message.url,
          navigationKey: message.navigationKey,
        })
          .then((res) => sendResponse(res))
          .catch(() => sendResponse({ ok: false, error: "focus_failed" }))
        return true
      }

      case "browser.reobserve_readonly": {
        reobserveOutcomeUnknownTab(browserBridge, {
          tabId: message.tabId,
          url: message.url,
          navigationKey: message.navigationKey,
        })
          .then((res) => sendResponse(res))
          .catch(() => sendResponse({ ok: false, error: "reobserve_failed" }))
        return true
      }

      // Thread graph (Obsidian-style full-page tab) — design TG-1…TG-5
      case "thread_graph.prepare": {
        const threads = (Array.isArray(message.threads) ? message.threads : []) as ThreadGraphSlim[]
        const focusId = message.focus_id || message.focusId || null
        prepareThreadGraphSnapshot(threads, focusId)
          .then((snap) => sendResponse({ ok: true, count: snap.threads.length, ts: snap.ts }))
          .catch((e: any) => sendResponse({ ok: false, error: e?.message || String(e) }))
        return true
      }
      case "thread_graph.open": {
        const threads = (Array.isArray(message.threads) ? message.threads : null) as ThreadGraphSlim[] | null
        const focusId = message.focus_id || message.focusId || null
        const run = async () => {
          if (threads) await prepareThreadGraphSnapshot(threads, focusId)
          const tabId = await openOrFocusThreadGraph(focusId)
          return { ok: tabId != null, tabId }
        }
        run()
          .then((r) => sendResponse(r))
          .catch((e: any) => sendResponse({ ok: false, error: e?.message || String(e) }))
        return true
      }
      case "thread_graph.bootstrap": {
        // Dual-review nit: single contract — read session snapshot only
        readThreadGraphSnapshot()
          .then((snap) => sendResponse({ ok: true, snapshot: snap }))
          .catch((e: any) => sendResponse({ ok: false, error: e?.message || String(e) }))
        return true
      }
      case "terminal.open_tab": {
        if (message.read_only === true && "review_id" in message &&
            (typeof message.review_id !== "string" || !message.review_id || !workspaceSenderAllowed(sender,chrome.runtime.id))) {
          sendResponse({ok:false, error:"请从对话面板打开外部评审。"})
          return true
        }
        if ((message.read_only === true) !== (wsClient?.isNativeDesktop() === true)) {
          sendResponse({ok:false, error:"桌面连接已变化，请重新打开编程面板。"})
          return true
        }
        // #502 C: a thread-only binding is legitimate — the embed intent is keyed by thread id and
        // the companion accepts `terminal.open` without a review_id. The construction lives in
        // buildTerminalOpenBinding so the "dropped thread_id" regression stays unit-tested.
        openOrFocusEmbeddedTerminal(buildTerminalOpenBinding(message), wsClient?.isNativeDesktop() === true)
          .then(() => sendResponse({ ok: true }))
          .catch((e: any) => sendResponse({ ok: false, error: e?.message || String(e) }))
        return true
      }
      case "knowledge_graph.open":
      case "knowledge_graph.refresh": {
        const llmFromMsg = message.llm_labels === true
        const regenerate = message.regenerate === true
        const organize = message.organize === true
        const lockGroup = typeof message.lock_group === "string" ? message.lock_group : undefined
        const unlockGroup = typeof message.unlock_group === "string" ? message.unlock_group : undefined
        const ackTfSwitch = message.ack_tf_switch === true
        const focusId = message.focus_id || message.focusId || null
        const run = async () => {
          let llm = llmFromMsg
          if (message.type === "knowledge_graph.open" && message.llm_labels == null) {
            try {
              const pref = await chrome.storage.local.get(KNOWLEDGE_GRAPH_LLM_LABELS_KEY)
              llm = parseLlmLabelsPref(pref[KNOWLEDGE_GRAPH_LLM_LABELS_KEY])
            } catch {
              llm = false
            }
          }
          if (message.type === "knowledge_graph.open") {
            await writeKnowledgeGraphSnapshot(
              { status: "rebuilding", truncated: false, nodes: [], edges: [], labels: {} },
              { focus_id: focusId, llm_labels: llm },
            )
            await openOrFocusKnowledgeGraph(focusId)
          }
          // Wire 契约权威在服务端：强制重生成字段是 regen_labels（#316 复审 MAJOR-1）
          // #374: 请求带 id → companion 回带 → error 帧按 id 精确关联（替代文本 seam 为主）
          const reqId = `kg.${Date.now().toString(36)}.${(graphReqSeq += 1)}`
          const frame = buildKnowledgeGraphRequest({
            llmLabels: llm,
            regenerate,
            id: reqId,
            organize,
            lockGroup,
            unlockGroup,
            ackTfSwitch,
          })
          if (regenerate || (message.user_gesture === true && llmFromMsg)) frame.user_gesture = true
          trackGraphRequest(reqId)
          const sent = wsClient?.send(frame) === true
          if (!sent) {
            // 未发出（未连/握手前）不会有响应——立即注销，避免悬挂在注册表里
            untrackGraphRequest(reqId)
          }
          if (!sent && message.type === "knowledge_graph.open") {
            // Companion 未连或尚未识别动词：保持 rebuilding，tab 会 refresh。
          }
          return { ok: true, sent }
        }
        run()
          .then((r) => sendResponse(r))
          .catch((e: any) => sendResponse({ ok: false, error: e?.message || String(e) }))
        return true
      }
      case "knowledge_graph.open_doc": {
        const id = message.id || message.doc_id || message.docId
        if (!id || typeof id !== "string") {
          sendResponse({ ok: false, error: "id required" })
          return true
        }
        try {
          chrome.runtime.sendMessage({ type: "knowledge_graph.doc_selected", id })
        } catch {
          /* no listeners */
        }
        if (wsClient) wsClient.send({ type: "knowledge.get", id })
        chrome.tabs.query({ active: true, currentWindow: true }, (tabs) => {
          const winId = tabs[0]?.windowId
          if (winId != null && chrome.sidePanel?.open) {
            chrome.sidePanel.open({ windowId: winId }).catch(() => {})
          }
        })
        sendResponse({ ok: true })
        return true
      }

      case "thread_graph.open_thread": {
        const threadId = message.thread_id || message.threadId
        if (!threadId || typeof threadId !== "string") {
          sendResponse({ ok: false, error: "thread_id required" })
          return true
        }
        // Companion + side panel store. The panel adopts this attempt id before the reply.
        const historyRequestId = threadHistoryRequestId(threadId)
        wsClient.send(threadHistoryRequest(threadId, historyRequestId))
        // Notify side panel pages (graph stays open — TG-3)
        try {
          chrome.runtime.sendMessage({ type: "thread_graph.thread_selected", thread_id: threadId, history_request_id: historyRequestId })
        } catch {
          /* no listeners */
        }
        // Focus side panel if possible
        chrome.tabs.query({ active: true, currentWindow: true }, (tabs) => {
          const winId = tabs[0]?.windowId
          if (winId != null && chrome.sidePanel?.open) {
            chrome.sidePanel.open({ windowId: winId }).catch(() => {})
          }
        })
        sendResponse({ ok: true })
        return true
      }

      // UI Mode P1 — L2 Cockpit window lifecycle (does not stop computer tasks)
      case "cockpit.open": {
        wsClient.invalidateCockpitIdle()
        openOrFocusCockpit()
          .then((windowId) => sendResponse({ ok: windowId != null, windowId }))
          .catch((e: any) => sendResponse({ ok: false, error: e?.message || String(e) }))
        return true
      }
      case "cockpit.focus": {
        wsClient.invalidateCockpitIdle()
        focusCockpit()
          .then((ok) => sendResponse({ ok }))
          .catch(() => sendResponse({ ok: false }))
        return true
      }
      case "cockpit.close": {
        wsClient.invalidateCockpitIdle()
        closeCockpit()
          .then(() => sendResponse({ ok: true }))
          .catch(() => sendResponse({ ok: false }))
        return true
      }
      case "cockpit.status":
        sendResponse(cockpitStatus())
        return true

      case "browser.reviews.hydrate":
        sendResponse(isReviewWorkspace(sender) && wsClient?.isNativeDesktop() && wsClient.desktopBrowserConnectionCurrent()()
          ? { ok:true, pendingConfirmations:workspaceReviews() } : { ok:false })
        return false
      case "cockpit.hydrate":
        // Cockpit boot: return mirrored computer task + pending confirms
        sendResponse(isCockpitSender(sender) ? { ok: true, ...getHydrateSnapshot() } : { ok:false })
        return false

      default:
        // Always answer when the sender used a callback; silent return false
        // surfaces as chrome.runtime.lastError "message port closed…".
        try {
          sendResponse({
            ok: false,
            error: `Unknown message type: ${typeof message?.type === "string" ? message.type : "?"}`,
          })
        } catch {
          /* channel already closed */
        }
        return true
    }
}

// M1 (audit P2-1): keep the companion's tabUrlCache (the evaluate auto-approve
// trust anchor) current by pushing every tab URL change. Without this, a tab can
// navigate from a trusted domain to an untrusted one and the companion keeps
// auto-approving evaluate against the STALE trusted hostname (cross-domain bypass).
//
// Registered at TOP-LEVEL module scope (not inside init()) so Chrome wakes the
// service worker when a navigation fires even while it was suspended (MV3). The
// callback guards on wsClient state — if the WS is down, the push is dropped
// (the cache is refreshed by the next list_tabs; tools can't run over a down WS
// anyway). Every scheme is pushed (including chrome://) so a trusted→non-web
// navigation also invalidates the trust anchor — filtering to http(s) would
// re-introduce the very staleness this fixes.
chrome.tabs.onUpdated.addListener((tabId, changeInfo, tab) => {
  const changed = typeof changeInfo.url === "string" && !!changeInfo.url
  const discarded = changeInfo.discarded === true
  if (!changed && changeInfo.status !== "loading" && !discarded) return
  // Reloading OR discarding the same URL invalidates the reviewed document (`R55-P1-09`).
  forgetBrowserDocument(tabId)
  browserBridge?.invalidateInteractiveSnapshots(tabId)
  try {
    if (!wsClient?.desktopBrowserConnectionCurrent()()) return
    if (wsClient.isNativeDesktop()) {
      wsClient.send(nativeNavigationSignal(tabId, changeInfo.url || tab.pendingUrl || tab.url))
    } else if (changed) {
      wsClient.send({ type: "tab.navigated", tabId, url: changeInfo.url })
    }
  } catch {
    // Cache-sync must never affect extension behavior.
  }
})
// A staged preview or file belongs to this foreground selection. Returning
// to the original tab must not revive a decision after switching tabs.
chrome.tabs.onActivated?.addListener(info => {
  discardPictures(undefined,info.windowId)
  discardDownloads(undefined,info.windowId)
  for (const tabId of outboundSelectionChanged(info)) {
    if (wsClient?.isNativeDesktop() && wsClient.desktopBrowserConnectionCurrent()()) {
      wsClient.send({type:"tab.navigated",tabId,outbound_only:true})
    }
  }
})
chrome.tabs.onDetached?.addListener(tabId => {
  forgetBrowserDocument(tabId)
  browserBridge?.invalidateInteractiveSnapshots(tabId)
  if (wsClient?.isNativeDesktop() && wsClient.desktopBrowserConnectionCurrent()()) {
    wsClient.send(nativeNavigationSignal(tabId))
  }
})
chrome.tabs.onRemoved?.addListener(tabId => {
  forgetBrowserDocument(tabId)
  // Invalidate any suspended or active page-PTT gestures bound to the removed tab
  // and immediately settle any sidepanel owner (`R52-P1-07`).
  let removedToken: string | undefined
  for (const [tok, entry] of pagePttTargets.entries()) {
    const rec = entry as BoundPagePttTarget & { invalidated?: boolean }
    if (rec.tabId === tabId) {
      rec.invalidated = true
      removedToken = tok
    }
  }
  const activePtt = activePagePttByTab.get(tabId)
  if (activePtt) {
    removedToken = activePtt.targetToken
    activePagePttByTab.delete(tabId)
  }
  if (removedToken) {
    try {
      chrome.runtime.sendMessage({
        type: "voice.ptt.from_page",
        kind: "blur",
        tabId,
        targetToken: removedToken,
        eventAt: Date.now(),
        pageAuthoritative: true,
      })
    } catch {
      /* */
    }
  }
  if (!browserBridge?.removingTaskTab(tabId) && wsClient?.isNativeDesktop() && wsClient.desktopBrowserConnectionCurrent()()) {
    wsClient.send(nativeNavigationSignal(tabId, undefined, true))
  }
})

init()

// v1.1: resume any in-flight NotebookLM batch import that was interrupted by SW
// restart (MV3 idle timeout / memory pressure). The persisted state in
// chrome.storage.local is the source of truth — closure state is lost on SW death.
resumeIfPending().catch(e => console.error("[notebooklm] resume failed:", e))
