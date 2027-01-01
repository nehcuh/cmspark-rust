import type { WorkspaceHint } from "../coding-handoff/workspace-hints"
// Full-height Coding Agent Panel — browser-side shell for local coding agents
// (Zed Agent Panel analogue for 320px). Primary UX for /code; not a task-package modal.

import {
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
  type CSSProperties,
} from "react"
import { tokens } from "../ui/tokens"
import { useCodingStop } from "../hooks/useCodingStop"
import { sendCodingOperation, captureCodingSelection } from "../utils/coding-operation-send"
import { codingDraft, pendingDraft } from "../coding-handoff/drafts"
import { turnView } from "../coding-handoff/native-turn"
import { requestCodingThread } from "../utils/project-request"
import { codingHandoffCopy } from "../coding-handoff/copy"
import {
  isEmbeddedTerminalSupported,
  isDarwin,
  isModeCInvolved,
  modeCBannerText,
  modeCStopLabel,
  modeCStopTitle,
  shouldShowEmbeddedTerminalEntry,
} from "../coding-handoff/embed-entry"
import {
  buildCodingTaskPackage,
  copyTextToClipboard,
  summarizeDialogMessages,
} from "../coding-handoff/task-package"
import {
  parseRepoFromUrl,
  formatPageContext,
  cloneCommand,
} from "../coding-handoff/repo-context"
import { useAgentStore, selectCodingSession, codingSessionBelongsToThread, selectCodingOperationError, selectCodingManualEntry } from "../store/agentStore"
import type { LLMConfig } from "../types"
import { MinimalConfirm } from "./MinimalConfirm"
import { codingHistoryLabel } from "../coding-handoff/history"
import { submitImmediateConfigSave } from "../utils/settings-save-guard"

/**
 * Progress tail display caps — mirror companion/src/acp/progress-caps.ts.
 * Companion emits PROGRESS_TAIL_CLI_CHARS (12k) for CLI / 2k for ACP;
 * UI shows last PROGRESS_TAIL_DISPLAY_LINES of that tail (dual-synthesis ~200 lines / 64KB intent).
 */
const PROGRESS_TAIL_CLI_CHARS = 12_000
const PROGRESS_TAIL_DISPLAY_LINES = 200

/** Last N lines (and at most maxChars) of a progress_tail for the live log pre. */
function displayProgressTail(
  text: string,
  maxLines: number = PROGRESS_TAIL_DISPLAY_LINES,
  maxChars: number = PROGRESS_TAIL_CLI_CHARS,
): string {
  const raw = String(text || "")
  const charCapped = raw.length > maxChars ? raw.slice(-maxChars) : raw
  const lines = charCapped.split("\n")
  if (lines.length <= maxLines) return charCapped
  return lines.slice(-maxLines).join("\n")
}

function terminalReceiptError(save: { status: string; error: string | null; patch: object } | null): string {
  const handoff = (save?.patch as { coding_handoff?: { open_local_terminal?: boolean } } | undefined)?.coding_handoff
  if (!handoff || !Object.prototype.hasOwnProperty.call(handoff, "open_local_terminal")) return ""
  return save?.status === "unknown" && save.error ? save.error : ""
}

/** Companion / SW errors that mean master switch still off (retry must re-enable). */
function isAcpDisabledError(s: string): boolean {
  // Prefer exact companion copy; avoid matching "agent disabled" per-server strings.
  return (
    /acp:\s*feature disabled/i.test(s) ||
    /feature disabled.*编程助手|feature disabled.*acp/i.test(s) ||
    /ACP 会话未启用|本机 Agent 会话未启用|未启用.*ACP/i.test(s)
  )
}

/** Queue head is the ACP session-start confirm (not apply_diff / unrelated tools). */
function isAcpStartConfirmTool(toolName: string | undefined): boolean {
  const t = (toolName || "").toLowerCase()
  return (
    t === "acp_start_session" ||
    t === "acp.ui_start" ||
    t === "acp_ui_start" ||
    t.includes("acp_start_session")
  )
}

/** Confirm-host label: ACP tools get specific hints; never claim Agent-start for evaluate/shell. */
function confirmHostHint(toolName: string | undefined, riskLevel?: string): string {
  const name = (toolName || "").trim()
  if (isAcpStartConfirmTool(name)) {
    return "启动本机 Agent 需要确认"
  }
  if (name === "acp_apply_diff" || name === "acp.apply_diff") {
    return "应用 diff 需要确认"
  }
  if (name === "acp_permission" || name === "acp.permission") {
    return "本机 Agent 权限请求"
  }
  if (name.startsWith("acp_") || name.startsWith("acp.")) {
    return `安全确认 · ${name}`
  }
  if (name) {
    return riskLevel ? `安全确认 · ${name}（${riskLevel}）` : `安全确认 · ${name}`
  }
  return "安全确认"
}

type AcpAgent = {
  id: string
  display_name: string
  enabled: boolean
  command: string
  source?: "config" | "discovered"
}

type TimelineRow = {
  id?: string
  kind?: string
  label?: string
  detail?: string
  path?: string
  status?: string
}

type Props = {
  open: boolean
  onClose: () => void
  workspaceRoot?: string | null
  messages: Array<{ role?: string; content?: string }>
  pageUrl?: string | null
  pageTitle?: string | null
  seedGoal?: string
  threadId?: string | null
  acpEnabled?: boolean
  acpAgents?: AcpAgent[]
  /** Mode C: config.coding_handoff.open_local_terminal (from store if available). */
  openLocalTerminal?: boolean
}

function sendPrivateWorkspaceRequest(request:object,reply:(message:any)=>void) {
  // A Chrome side panel can have a valid current window while its background
  // RuntimeContext has no window id. Never guess from the focused window.
  if (!chrome.windows?.getCurrent) return chrome.runtime.sendMessage(request,reply)
  void chrome.windows.getCurrent().then(win => {
    chrome.runtime.sendMessage({...request,acp_window_id:win.id},reply)
  }).catch(() => reply(undefined))
}

export function CodingAgentPanel({
  open,
  onClose,
  workspaceRoot,
  messages,
  pageUrl,
  pageTitle,
  seedGoal,
  threadId,
  acpEnabled = false,
  acpAgents = [],
  openLocalTerminal = false,
}: Props) {
  const { state, dispatch } = useAgentStore()
  const session = threadId === state.activeThreadId ? selectCodingSession(state, threadId) : null
  const actionError = selectCodingOperationError(state, session)
  const manualEntry = selectCodingManualEntry(state, session)
  const confirmQueue = state.pendingSecurityConfirmations
  const pendingConfirm = confirmQueue.length > 0
  const headConfirm = confirmQueue[0]
  // Only the legacy Companion routes start errors via global chat status.
  const externalStatus = state.codingOperationError?.sessionId === "" && state.codingOperationError.threadId === threadId
    ? state.codingOperationError.error : state.acpNative ? null : state.processingStatus
  /** Store-level enabled flag (updated by acp.list / SET_ACP_LIST). */
  const storeAcpEnabled = state.acpEnabled === true
  const history = state.codingHistory?.threadId === threadId ? state.codingHistory : null
  const waiting = pendingDraft(state.codingDrafts, threadId)
  const uncertainId = waiting?.submission?.phase === "unknown" ? waiting.submission.id : undefined
  useEffect(() => {
    if (!open || !threadId || threadId !== state.activeThreadId || !storeAcpEnabled || state.connectionState !== "connected") return
    if (typeof crypto?.randomUUID !== "function") return
    const requestId = `history:${crypto.randomUUID()}`
    const includeWorkspace = state.acpNative === true
    dispatch({ type: "ACP_HISTORY_REQUEST", threadId, requestId, selectionRevision: state.activeThreadSelectionRevision, includeWorkspace })
    const request = { type: "acp.sessions.list", thread_id: threadId, request_id: requestId }
    if (!includeWorkspace) {
      chrome.runtime.sendMessage(request, () => { void chrome.runtime.lastError })
      return
    }
    sendPrivateWorkspaceRequest({...request,include_current_workspace:true}, reply => {
      const failed = chrome.runtime.lastError || reply?.type !== "acp.sessions.list_result" ||
        reply.thread_id !== threadId || reply.request_id !== requestId
      dispatch({type:"ACP_HISTORY_RESULT",workspaceReply:true,message:failed
        ? {...request,type:"acp.sessions.list_result",status:"unavailable",rows:[]} : reply})
    })
  }, [open, threadId, state.activeThreadId, state.activeThreadSelectionRevision, state.activeCodingSelectionRevision,
    state.connectionState, state.codingHistoryConnectionRevision, state.acpNative, storeAcpEnabled, session?.sessionId, session?.state, uncertainId, dispatch])
  /** Prefer prop; fall back to config store (settings optimistically sets coding_handoff). */
  const configOpenLocalTerminal =
    openLocalTerminal ||
    (state.config as { coding_handoff?: { open_local_terminal?: boolean } } | undefined)
      ?.coding_handoff?.open_local_terminal === true

  const dialogDefault = useMemo(
    () => summarizeDialogMessages(messages, 6),
    [messages],
  )
  const goalDraft = codingDraft(state.codingDrafts, threadId)
  const promptDraft = session ? codingDraft(state.codingDrafts, threadId, session.sessionId) : undefined
  const delivery = waiting ?? (promptDraft?.submission ? promptDraft : goalDraft)
  // A workspace toast can outlive the host's immediate refusal. Show the
  // actual reason beside the preserved initial draft in the very same frame.
  const refusal = state.acpNative && delivery?.sessionId === "" &&
    delivery.submission?.phase === "rejected" ? externalStatus : null
  const [explicitGoal,setExplicitGoal] = useState("")
  const goal = goalDraft?.text ?? explicitGoal
  const lastMessage = useMemo(() => {
    if (!threadId || threadId !== state.activeThreadId) return ""
    for (let i = messages.length - 1; i >= 0; i--) {
      const message = messages[i]
      if (message.role === "user" && message.content?.trim()) return message.content
    }
    return ""
  }, [messages,threadId,state.activeThreadId])
  const input = promptDraft?.text ?? ""
  const setGoal = (text:string) => dispatch({type:"ACP_DRAFT_EDIT",threadId:threadId ?? "",sessionId:"",text})
  const creation = useRef<AbortController|null>(null)
  const [creating, setCreating] = useState(false)
  const [createError, setCreateError] = useState("")
  useEffect(() => {
    setCreating(false)
    setCreateError("")
    return () => { creation.current?.abort(); creation.current = null }
  }, [open,threadId,state.connectionState,state.codingHistoryConnectionRevision])
  const createThread = () => {
    if (threadId || state.activeThreadId || state.connectionState !== "connected" || creation.current || !open) return
    const controller = new AbortController(), requestId = crypto.randomUUID()
    creation.current = controller
    setCreating(true)
    setCreateError("")
    if (!goalDraft) setGoal(goal)
    void requestCodingThread(requestId,controller.signal,thread => {
      if (controller.signal.aborted) return
      if (thread.project_id || thread.workspace_root || thread.trashed_at) {
        setCreateError("新对话的目录或项目不为空。草稿仍保留在这里，请先核对对话。")
        return
      }
      dispatch({type:"ACP_THREAD_CREATED",thread,requestId,...captureCodingSelection(state)})
    }).catch(error => {
      if (!controller.signal.aborted) setCreateError(error.message || "未确认新对话，草稿已保留。")
    }).finally(() => {
      if (creation.current === controller) { creation.current = null; setCreating(false) }
    })
  }
  const setInput = (text:string) => threadId && session && dispatch({type:"ACP_DRAFT_EDIT",threadId,sessionId:session.sessionId,text})
  const [selectedAgent, setAgentId] = useState("")
  const [mode, setMode] = useState<"review_readonly" | "propose_diff">("review_readonly")
  const [status, setStatus] = useState("")
  const [showCopyOnly, setShowCopyOnly] = useState(false)
  const [starting, setStarting] = useState(false)
  useEffect(() => {
    if (goalDraft?.submission && goalDraft.submission.phase !== "waiting") setStarting(false)
  }, [goalDraft?.submission])
  /** B-lite S1: one-line git status under 工作区 (branch · dirty N / 非 git / —) */
  const [gitStatusLine, setGitStatusLine] = useState<string | null>(null)
  const [embedOpenError, setEmbedOpenError] = useState("")
  /** #543: workspace-pick failures stay visible (with retry hint) instead of a 6s flash. */
  const [legacyPickError, setPickError] = useState("")
  const pickError = state.acpNative ? state.codingWorkspace?.error : legacyPickError
  const [terminalNotice, setTerminalNotice] = useState("")
  const [controlError, setControlError] = useState("")
  const [commandClock, setCommandClock] = useState(Date.now())
  useEffect(() => {
    setCommandClock(Date.now())
    const deadline = session?.terminalCommandExpiresAt
    if (!deadline || deadline <= Date.now()) return
    const timer = window.setTimeout(() => { setCommandClock(Date.now()); setStatus("") }, deadline - Date.now() + 1)
    return () => window.clearTimeout(timer)
  }, [session?.sessionId, session?.terminalCommandExpiresAt])
  const commandAvailable = !!session?.terminalCommandLine && typeof session.terminalCommandExpiresAt === "number" && session.terminalCommandExpiresAt > commandClock
  const stopControl = useCodingStop(session)
  const currentSelectionRef = useRef({ threadId: state.activeThreadId, revision: state.activeThreadSelectionRevision, selectionRevision: state.activeCodingSelectionRevision })
  currentSelectionRef.current = { threadId: state.activeThreadId, revision: state.activeThreadSelectionRevision, selectionRevision: state.activeCodingSelectionRevision }
  const hintViewRef = useRef(state.workspaceHints)
  hintViewRef.current = state.workspaceHints
  const hintPickRef = useRef<{ requestId: string; threadId: string; revision: number; connection: object } | null>(null)
  const currentSessionRef = useRef(session)
  currentSessionRef.current = session
  const currentManualEntryRef = useRef(manualEntry)
  currentManualEntryRef.current = manualEntry
  useEffect(() => {
    if (!manualEntry?.pending) return
    const captured = manualEntry
    const timer = window.setTimeout(() => dispatch({ type: "ACP_MANUAL_ENTRY_RESULT",
      sessionId: captured.sessionId, threadId: captured.threadId, requestId: captured.requestId,
      threadRevision: captured.threadRevision, selectionRevision: captured.selectionRevision,
      error: "未收到交互入口准备回执，请重试。" }), session?.manualEntrySupported ? 95_000 : 10_000)
    return () => window.clearTimeout(timer)
  }, [manualEntry, session?.manualEntrySupported, dispatch])
  useEffect(() => {
    setControlError("")
    setStatus("")
  }, [session?.sessionId, threadId, open])
  // kimi P2-1: closing the panel must clear the stale pick error (thread switch is
  // already covered by the App.tsx `key` remount, but open→false is not).
  useEffect(() => {
    if (!open) setPickError("")
  }, [open])

  const wasOpenRef = useRef(false)
  const acpEnabledRef = useRef(storeAcpEnabled || acpEnabled)
  const startingRef = useRef(false)
  /** Enable-poll chain timers — clear on unmount / panel close (Claude dual nit). */
  const enablePollTimersRef = useRef<number[]>([])
  const mountedRef = useRef(true)
  /**
   * After 启动 with no workspace: open folder picker once, then auto-continue start
   * when bind lands (avoid forcing a second manual pick / second 启动 click).
   */
  const pendingStartAfterPickRef = useRef(false)
  /** Optimistic workspace from pick_result before thread.list/UPSERT re-renders prop. */
  const [localWorkspace, setLocalWorkspace] = useState<string | null>(null)
  acpEnabledRef.current = storeAcpEnabled || acpEnabled
  startingRef.current = starting

  const effectiveWorkspace = !threadId ? null : state.acpNative ? state.codingWorkspace?.root ?? null :
    (workspaceRoot && String(workspaceRoot).trim()) ||
    (localWorkspace && String(localWorkspace).trim()) ||
    null
  const needsNativeWorkspace = state.acpNative === true && !!threadId && !effectiveWorkspace

  const clearEnablePollTimers = useCallback(() => {
    for (const id of enablePollTimersRef.current) {
      window.clearTimeout(id)
    }
    enablePollTimersRef.current = []
  }, [])

  useEffect(() => {
    mountedRef.current = true
    return () => {
      mountedRef.current = false
      clearEnablePollTimers()
    }
  }, [clearEnablePollTimers])

  const readyAgents = useMemo(
    () => acpAgents.filter((a) => a.enabled !== false &&
      (state.acpNative ? a.source === "config" && !!a.id : !!a.command)),
    [acpAgents, state.acpNative],
  )

  const agent = readyAgents.find(a => a.id === selectedAgent) ?? readyAgents[0]
  const agentId = agent?.id ?? ""
  // A late workspace picker, config ACK or enable poll cannot authorize
  // a different target or a revision the person never reviewed.
  const scope = useMemo(() => ({}), [open, threadId, agentId, agent?.command, mode, goal, effectiveWorkspace,
    state.activeThreadSelectionRevision, state.activeCodingSelectionRevision, session?.sessionId,
    state.connectionState, state.codingHistoryConnectionRevision, state.acpNative,
    state.acpNative ? null : pageUrl, state.acpNative ? null : pageTitle])
  const [approvedScope,setApprovedScope] = useState<object | null>(null)
  const cloudDisclosure = scope === approvedScope
  const setCloudDisclosure = (allowed:boolean) => setApprovedScope(allowed ? scope : null)
  const currentGrant = useRef<object|null>(null)
  currentGrant.current = cloudDisclosure ? scope : null
  useEffect(() => {
    clearEnablePollTimers()
    setStarting(false)
  }, [scope, clearEnablePollTimers])
  const repoHint = useMemo(() => parseRepoFromUrl(pageUrl), [pageUrl])
  const selectableSessions = (threadId ? state.codingSessionIdsByThread[threadId] || [] : [])
    .map(id => state.codingSessionsById[id]).filter(row => row && row.threadId === threadId && !row.cacheCompacted)
  const inactiveDrafts = Object.values(state.codingDrafts).filter(row => row.threadId === threadId &&
    row.sessionId && row.sessionId !== session?.sessionId && (row.text || row.submission))
  const live = !session?.nativeTurn?.detached && (session?.state === "running" || session?.state === "offered" || session?.state === "confirmed")
  const timeline = (session?.timeline || []) as TimelineRow[]

  // P0-3: seed form only on open rising edge (optional seedGoal when open transitions).
  // Do NOT list `messages` as a dep — chat traffic must not uncheck cloudDisclosure / wipe goal.
  useEffect(() => {
    const rising = open && !wasOpenRef.current
    const falling = !open && wasOpenRef.current
    wasOpenRef.current = open
    if (falling) {
      pendingStartAfterPickRef.current = false
      // Panel hides via open=false but stays mounted — stop enable-poll / start fallbacks
      clearEnablePollTimers()
      setStarting(false)
      return
    }
    if (!open) return
    if (!rising) return
    // Only “派给终端助手” transfers a specific message on open. An empty
    // goal after a reload or a finished turn must stay empty.
    setExplicitGoal(seedGoal?.trim() || "")
    setStatus("")
    setCloudDisclosure(false)
    setStarting(false)
    clearEnablePollTimers()
    chrome.runtime.sendMessage({ type: "acp.list" }, () => {
      void chrome.runtime.lastError
    })
  }, [open, seedGoal, clearEnablePollTimers])

  const flash = (msg: string, ms = 3500) => {
    setStatus(msg)
    window.setTimeout(() => setStatus(""), ms)
  }

  /**
   * UI-store only: flip acpEnabled false so retry re-sends config.set.
   * Does not disable companion (next acp.list self-corrects if companion is on).
   */
  const setStoreAcpEnabledFalse = useCallback(() => {
    dispatch({
      type: "SET_ACP_LIST",
      enabled: false,
      agents: state.acpAgents.length ? state.acpAgents : (acpAgents as any),
    })
  }, [dispatch, state.acpAgents, acpAgents])

  // Clear `starting` only on: ACP start confirm, *live* session, or ACP error status.
  // Never treat closed/stale session.sessionId as start-complete (Pi dual R2).
  useEffect(() => {
    if (!starting) return
    const head = confirmQueue[0]
    const headTool =
      head?.tool_name ||
      (Array.isArray(head?.dangerous_apis) ? head?.dangerous_apis[0] : undefined)
    if (head && isAcpStartConfirmTool(String(headTool || ""))) {
      // Confirm bar is up — leave "启动中" so CTA stays disabled until user acts
      // (ctaDisabled includes pendingConfirm). Do not clear starting yet if we want
      // disabled CTA via pendingConfirm alone; clear so label returns after allow.
      setStarting(false)
      return
    }
    const liveSession =
      session?.state === "running" || session?.state === "offered"
    if (liveSession) {
      setStarting(false)
      clearEnablePollTimers()
      return
    }
    if (typeof externalStatus === "string" && externalStatus.trim()) {
      if (isAcpDisabledError(externalStatus)) {
        setStoreAcpEnabledFalse()
        setStarting(false)
        clearEnablePollTimers()
        flash(externalStatus, 6000)
        return
      }
      // Other ACP-routed errors (cloud_disclosure, spawn, …) also end starting
      if (/^acp:|acp\.|编程助手|cloud_disclosure/i.test(externalStatus)) {
        setStarting(false)
        clearEnablePollTimers()
        flash(externalStatus, 6000)
      }
    }
  }, [
    starting,
    confirmQueue,
    session?.state,
    externalStatus,
    setStoreAcpEnabledFalse,
    clearEnablePollTimers,
  ])

  const pickWorkspace = useCallback((hint?: WorkspaceHint) => {
    if (!threadId) {
      flash("请先选择对话")
      return
    }
    if (state.acpNative) {
      if (state.connectionState !== "connected" || !storeAcpEnabled || state.codingWorkspace?.pickId ||
          threadId !== currentSelectionRef.current.threadId) return
      const requestId = "acp-pick:" + crypto.randomUUID()
      dispatch({type:"ACP_WORKSPACE_PICK",threadId,requestId})
      sendPrivateWorkspaceRequest({type:"workspace.pick",native_acp:true,thread_id:threadId,request_id:requestId}, reply => {
        const failed = chrome.runtime.lastError || reply?.type !== "workspace.pick_result" ||
          reply.thread_id !== threadId || reply.request_id !== requestId
        dispatch({type:"ACP_WORKSPACE_RESULT",threadId,requestId,root:failed ? null : reply.path,
          error:failed ? "未确认工作目录，请重新选择。" : reply.cancelled ? "已取消选择工作目录。" : reply.error})
      })
      return
    }
    let extra = {}
    if (hint) {
      const view = hintViewRef.current
      if (!view || view.threadId !== threadId || view.revision !== currentSelectionRef.current.revision ||
          currentSelectionRef.current.threadId !== threadId || !view.rows.includes(hint) || effectiveWorkspace || state.connectionState !== "connected") return
      const requestId = `workspace-pick:${crypto.randomUUID()}`
      hintPickRef.current = { requestId, threadId, revision: view.revision, connection: view.connection }
      pendingStartAfterPickRef.current = false
      extra = { initial_path: hint.path, request_id: requestId }
    }
    flash("正在打开文件夹…")
    chrome.runtime.sendMessage({ type: "workspace.pick", thread_id: threadId, ...extra }, () => {
      void chrome.runtime.lastError
    })
  }, [threadId, effectiveWorkspace, state.connectionState,state.acpNative,state.codingWorkspace?.pickId,storeAcpEnabled,dispatch])

  // Prop is SoT when companion has bound the thread; keep local mirror in sync.
  useEffect(() => {
    if (!threadId) setLocalWorkspace("")
    else if (workspaceRoot && String(workspaceRoot).trim()) setLocalWorkspace(String(workspaceRoot).trim())
  }, [threadId,workspaceRoot])

  // Clear optimistic path when switching threads.
  useEffect(() => {
    setLocalWorkspace(null)
    pendingStartAfterPickRef.current = false
    hintPickRef.current = null
  }, [threadId, state.activeThreadSelectionRevision, state.connectionState])

  // On open: refresh thread list so 场景-bound workspace_root is not stale in the panel.
  useEffect(() => {
    if (!open) return
    chrome.runtime.sendMessage({ type: "thread.list" }, () => {
      void chrome.runtime.lastError
    })
  }, [open])

  // pick_result may arrive via SW before store prop updates — bind optimistically.
  useEffect(() => {
    if (!open || state.acpNative) return
    const onMsg = (msg: {
      type?: string
      thread_id?: string
      thread?: { id?: string; workspace_root?: string | null }
      path?: string
      bound?: boolean
      error?: string
      cancelled?: boolean
      request_id?: string
      id?: string
    }) => {
      if (msg?.type !== "workspace.pick_result" || (typeof msg.id === "string" && msg.id.startsWith("packs-picker:"))) return
      if (msg.request_id) {
        const pending = hintPickRef.current, selection = currentSelectionRef.current, view = hintViewRef.current
        if (!pending || pending.requestId !== msg.request_id || pending.threadId !== selection.threadId ||
            pending.revision !== selection.revision || !view || view.connection !== pending.connection) return
        hintPickRef.current = null
      }
      if (!msg.request_id && hintPickRef.current) return
      const owner = msg.thread_id || msg.thread?.id
      if (!owner || owner !== threadId) return
      if (msg.error || msg.cancelled) {
        pendingStartAfterPickRef.current = false
        if (startingRef.current) setStarting(false)
        setPickError(
          msg.cancelled
            ? "未选择工作区。再次点击「在本面板启动」重试，或先在「对话工具 → 场景与专家」绑定工作区。"
            : `工作区选择失败：${msg.error}。再次点击「在本面板启动」重试。`,
        )
        return
      }
      setPickError("")
      const path =
        (typeof msg.thread?.workspace_root === "string" && msg.thread.workspace_root) ||
        (typeof msg.path === "string" && msg.path) ||
        ""
      if (path.trim()) setLocalWorkspace(path.trim())
    }
    chrome.runtime.onMessage.addListener(onMsg)
    return () => chrome.runtime.onMessage.removeListener(onMsg)
  }, [open, threadId,state.acpNative])

  /**
   * B-lite S1: fetch git status when workspace is bound.
   * Fail soft — never blocks start. Companion asserts spawn cwd == workspace_root
   * (true today), so we label under 工作区 as agent workspace status.
   */
  useEffect(() => {
    if (!open || !effectiveWorkspace || state.acpNative) {
      setGitStatusLine(null)
      return
    }
    // Soft placeholder until response; omit spinner that would feel blocking
    setGitStatusLine("—")
    const view = hintViewRef.current, selection = currentSelectionRef.current
    const id = `workspace-git:${crypto.randomUUID()}`
    const finish = view?.threadId === threadId && selection.threadId === threadId && view.revision === selection.revision && state.connectionState === "connected"
      ? view.registerGitRequest?.(id, effectiveWorkspace) : null
    try {
      chrome.runtime.sendMessage(
        { type: "coding.git_status", thread_id: threadId, workspace_root: effectiveWorkspace, ...(finish ? { id } : {}) },
        (response) => {
          const next = finish?.(!chrome.runtime.lastError && response?.ok === true)
          if (next) dispatch({ type: "SET_WORKSPACE_HINTS", view: next })
        },
      )
    } catch { finish?.(false) }
    return () => { finish?.(false) }
  }, [open, effectiveWorkspace, threadId, state.acpNative])

  useEffect(() => {
    if (!open) return
    const onGitStatus = (ev: Event) => {
      const d = (ev as CustomEvent).detail as {
        workspace_root?: string | null
        thread_id?: string
        branch?: string | null
        dirty_count?: number
        is_repo?: boolean
        error?: string
        agent_cwd_is_workspace?: boolean
      } | null
      if (!d || !effectiveWorkspace || d.thread_id !== threadId) return
      // Exact canonical workspace match; same basename is not repository identity.
      const returned = typeof d.workspace_root === "string" ? d.workspace_root : ""
      const req = effectiveWorkspace
      const pathMatch = !!returned && returned === req
      if (!pathMatch) return

      // Only show as agent workspace status when spawn cwd == workspace (true today)
      if (d.agent_cwd_is_workspace === false) {
        setGitStatusLine("工作区状态，非 Agent 目录")
        return
      }
      if (d.error && !d.is_repo) {
        // soft omit / dash — never fake clean
        setGitStatusLine("—")
        return
      }
      if (!d.is_repo) {
        setGitStatusLine("非 git")
        return
      }
      const branch = (d.branch || "HEAD").trim() || "HEAD"
      if (typeof d.dirty_count !== "number" || d.dirty_count < 0) {
        setGitStatusLine(`${branch} · 暂未核对改动`)
        return
      }
      const dirty = d.dirty_count
      setGitStatusLine(`${branch} · dirty ${dirty}`)
    }
    window.addEventListener("cmspark:coding.git_status", onGitStatus)
    return () => window.removeEventListener("cmspark:coding.git_status", onGitStatus)
  }, [open, effectiveWorkspace, threadId])

  /** Fire acp.ui_start (Companion still L2-confirms — confirm UI is in this panel). */
  const sendUiStart = useCallback(() => {
    const ws = effectiveWorkspace
    if (!mountedRef.current || threadId !== state.activeThreadId || !threadId || !agentId || !ws ||
        currentGrant.current !== scope || !cloudDisclosure || waiting || state.connectionState !== "connected") {
      setStarting(false)
      return
    }
    flash(state.acpNative ? "请在桌面点击「待审批」，核对本次启动。" : "正在启动…请在下方确认条点「允许」")
    const page_context = formatPageContext({
      pageUrl,
      pageTitle,
      repo: repoHint,
    })
    const capture = captureCodingSelection(state)
    const current = () => mountedRef.current && currentSelectionRef.current.threadId === threadId &&
      currentSelectionRef.current.revision === capture.threadRevision && currentSelectionRef.current.selectionRevision === capture.selectionRevision
    const sent = sendCodingOperation({ sessionId: "", threadId }, dispatch, {
      type: "acp.ui_start", agent_id: agentId, goal: goal.trim(), workspace_root: ws, mode,
      cloud_disclosure_accepted: true,
      ...(state.acpNative ? {} : { page_context, page_url: pageUrl || undefined,
        page_title: pageTitle || undefined, repo_hint: repoHint ? `${repoHint.owner}/${repoHint.name}` : undefined }),
    }, capture, current, error => {
      if (error) {
        flash(error, 6000)
        if (isAcpDisabledError(error)) setStoreAcpEnabledFalse()
        setStarting(false)
        return
      }
      // Preserve the existing local CTA fallback, without retiring the unique
      // outstanding request or treating forwarding as lifecycle completion.
      const tid = window.setTimeout(() => {
        if (current() && startingRef.current) setStarting(false)
      }, 12000)
      enablePollTimersRef.current.push(tid)
    }, {state,text:goal})
    if (!sent) setStarting(false)
    else setCloudDisclosure(false)
  }, [
    state.acpNative,
    threadId,
    state.activeThreadId,
    state.activeThreadSelectionRevision,
    state.activeCodingSelectionRevision,
    session,
    dispatch,
    agentId,
    effectiveWorkspace,
    goal,
    mode,
    pageUrl,
    pageTitle,
    repoHint,
    setStoreAcpEnabledFalse,
    scope, cloudDisclosure, waiting,
  ])

  /**
   * After config.set acp.enabled=true is *sent*, wait until store reflects enabled
   * (via acp.list / SET_ACP_LIST) before ui_start — do not treat 120ms as proof.
   */
  const waitUntilAcpEnabledThenStart = useCallback(() => {
    clearEnablePollTimers()
    const deadline = Date.now() + 4000
    let listTicks = 0
    const tick = () => {
      if (!mountedRef.current) return
      if (acpEnabledRef.current) {
        sendUiStart()
        return
      }
      if (Date.now() >= deadline) {
        if (!mountedRef.current) return
        flash("启用超时：本机 Agent 仍未开启，请检查桌面端连接后重试", 6000)
        setStoreAcpEnabledFalse()
        setStarting(false)
        return
      }
      // Refresh list every ~400ms so SET_ACP_LIST can flip storeAcpEnabled
      if (listTicks % 2 === 0) {
        chrome.runtime.sendMessage({ type: "acp.list" }, () => {
          void chrome.runtime.lastError
        })
      }
      listTicks += 1
      const tid = window.setTimeout(tick, 200)
      enablePollTimersRef.current.push(tid)
    }
    const first = window.setTimeout(tick, 150)
    enablePollTimersRef.current.push(first)
  }, [sendUiStart, setStoreAcpEnabledFalse, clearEnablePollTimers])

  /**
   * Primary path: run local agent inside this panel (Zed-like shell).
   * If master switch still off, enable it inline then start — no detour to Settings.
   */
  const doStart = useCallback(() => {
    if (starting || waiting) return
    if (!threadId) {
      flash("请先选择对话")
      return
    }
    if (!effectiveWorkspace) {
      // The native picker never queues a start. Consent belongs to the
      // specific directory and task the user sees after selecting it.
      if (state.acpNative) return
      // One folder picker; when bind lands we auto-continue (no second 启动 / re-pick).
      flash(codingHandoffCopy.workspaceMissingBody)
      pendingStartAfterPickRef.current = true
      setStarting(true)
      pickWorkspace()
      return
    }
    if (!agentId) {
      flash(codingHandoffCopy.agentNotFoundBody)
      return
    }
    if (!cloudDisclosure) {
      flash(codingHandoffCopy.disclosureBlocked)
      return
    }
    if (!goal.trim()) {
      flash("请填写任务目标")
      return
    }

    pendingStartAfterPickRef.current = false
    setStarting(true)

    // Prefer live store flag (prop may lag; ref tracks SET_ACP_LIST from companion)
    if (acpEnabledRef.current) {
      sendUiStart()
      return
    }

    // Inline first-run enable — must reach companion config.set (acp allow-listed).
    // Do NOT optimistically SET_ACP_LIST enabled:true (would make the poll a no-op);
    // keep list honest until companion acp.list reports enabled.
    // Do NOT SET_CONFIG acp (typed LLMConfig; settings SoT is acp.list / config.updated).
    flash("正在启用本机 Agent 会话…")
    chrome.runtime.sendMessage(
      { type: "config.set", config: { acp: { enabled: true } } },
      (resp?: { ok?: boolean; error?: string }) => {
        const err = chrome.runtime.lastError?.message
        if (err) {
          flash(`启用失败: ${err}`, 6000)
          setStarting(false)
          return
        }
        if (resp && resp.ok === false) {
          flash(resp.error || "启用失败：桌面端未连接", 6000)
          setStarting(false)
          return
        }
        // Sent only — poll store via acp.list before ui_start (P0-4)
        waitUntilAcpEnabledThenStart()
      },
    )
  }, [
    starting, waiting,
    threadId,
    state.acpNative,
    effectiveWorkspace,
    agentId,
    cloudDisclosure,
    goal,
    pickWorkspace,
    sendUiStart,
    waitUntilAcpEnabledThenStart,
    dispatch,
  ])

  // Opt in to each extra material separately. The preview and the clipboard
  // share one snapshot, even when the active tab or the conversation changes.
  const [copyExtras, setCopyExtras] = useState<{ dir?: string; page?: string; dialog?: string }>({})
  const pageKey = JSON.stringify([threadId, pageTitle, pageUrl])
  const dirKey = JSON.stringify([threadId, effectiveWorkspace])
  const dialogKey = JSON.stringify([threadId, dialogDefault])
  useEffect(() => {
    setCopyExtras({})
    setShowCopyOnly(false)
  }, [open, threadId, mode, agentId, effectiveWorkspace])
  const copyPreview = useMemo(() => showCopyOnly ? buildCodingTaskPackage({
    goal: goal.trim(),
    mode,
    workspaceRoot: copyExtras.dir === dirKey ? effectiveWorkspace : undefined,
    pageUrl, pageTitle, dialogSummary: dialogDefault,
    includeDialog: copyExtras.dialog === dialogKey,
    includeUrl: copyExtras.page === pageKey,
  }).markdown : "", [showCopyOnly, goal, mode, copyExtras, dirKey, effectiveWorkspace, pageUrl, pageTitle,
    dialogDefault, dialogKey, pageKey])
  const doCopyPackage = async () => {
    if (!copyPreview || !goal.trim()) return
    const ok = await copyTextToClipboard(copyPreview)
    flash(ok ? "已复制预览中的文字，未发送给助手。" : codingHandoffCopy.clipboardFailed)
  }

  /**
   * Only the legacy companion combines workspace selection and startup.
   */
  useEffect(() => {
    if (state.acpNative) {
      pendingStartAfterPickRef.current = false
      return
    }
    if (!open || !pendingStartAfterPickRef.current) return
    if (!effectiveWorkspace) return
    if (!threadId || !agentId || !cloudDisclosure || !goal.trim()) {
      // Still missing other preconditions — clear sticky start, keep workspace.
      pendingStartAfterPickRef.current = false
      setStarting(false)
      return
    }
    pendingStartAfterPickRef.current = false
    flash("工作区已绑定，正在启动…")
    setStarting(true)
    if (acpEnabledRef.current) {
      sendUiStart()
      return
    }
    flash("正在启用本机 Agent 会话…")
    chrome.runtime.sendMessage(
      { type: "config.set", config: { acp: { enabled: true } } },
      (resp?: { ok?: boolean; error?: string }) => {
        const err = chrome.runtime.lastError?.message
        if (err || (resp && resp.ok === false)) {
          flash(err || resp?.error || "启用失败", 6000)
          setStarting(false)
          return
        }
        waitUntilAcpEnabledThenStart()
      },
    )
  }, [
    open,
    state.acpNative,
    effectiveWorkspace,
    threadId,
    agentId,
    cloudDisclosure,
    goal,
    sendUiStart,
    waitUntilAcpEnabledThenStart,
  ])

  /** CLI transport is one-shot; only ACP keeps multi-turn send. */
  const isCliTransport = session?.transport === "cli"
  const composerDisabled = isCliTransport
  const turn = turnView(session,state.connectionState === "connected")
  const cannotSend = composerDisabled || !!waiting || state.connectionState !== "connected" || turn?.canSend === false

  const onSend = () => {
    if (cannotSend) return
    const t = input.trim()
    if (!t || !session?.sessionId || !codingSessionBelongsToThread(session, state.activeThreadId)) return
    sendCodingOperation(session, dispatch, { type: "acp.session.prompt", text: t }, captureCodingSelection(state), () => currentSessionRef.current === session &&
      currentSelectionRef.current.revision === state.activeThreadSelectionRevision &&
      currentSelectionRef.current.selectionRevision === state.activeCodingSelectionRevision, undefined, {state,text:input})
  }

  const toggleOpenLocalTerminal = useCallback((v: boolean) => {
    submitImmediateConfigSave({
      connectionState: state.connectionState,
      configRevision: state.configRevision,
      settingsSavePendingPatch: state.settingsSave.pending?.patch as Record<string, unknown> | undefined,
      immediateSave: state.immediateSave,
      patch: { coding_handoff: { open_local_terminal: v } } as Partial<LLMConfig>,
      audit: null,
      dispatch,
      onNotice: (message) => setTerminalNotice(message ?? ""),
    })
  }, [dispatch, state.connectionState, state.configRevision, state.immediateSave, state.settingsSave])

  const onApply = () => {
    if (!session?.sessionId || !codingSessionBelongsToThread(session, state.activeThreadId)) return
    sendCodingOperation(session, dispatch, { type: "acp.apply_diff" }, captureCodingSelection(state), () => currentSessionRef.current === session &&
      currentSelectionRef.current.revision === state.activeThreadSelectionRevision &&
      currentSelectionRef.current.selectionRevision === state.activeCodingSelectionRevision)
  }

  // Must stay above `if (!open) return null` — a hook after that return fires only
  // when /code opens the panel and trips React #310 (more hooks than last render).
  const embedThreadId = session?.threadId || ""
  /**
   * R1/R3/R7(a): explicit-click opener. Click-only by construction — this identifier is referenced
   * from exactly one onClick and from nothing else, and no effect may send a terminal.* frame
   * (locked by tests/coding-panel-embed-entry.test.ts). The thread id is the key the companion
   * recorded the embed intent under; sending it without one would land the user on a login shell.
   */
  const openEmbeddedTerminalTab = useCallback(() => {
    setEmbedOpenError("")
    chrome.runtime.sendMessage(
      { type: "terminal.open_tab", thread_id: embedThreadId },
      (response: { ok?: boolean; error?: string } | undefined) => {
        const err = chrome.runtime.lastError?.message || (response?.ok ? "" : response?.error || "")
        if (err) setEmbedOpenError(err)
      },
    )
  }, [embedThreadId])

  const prepareManualEntry = () => {
    const target = currentSessionRef.current
    if (currentSelectionRef.current.revision !== state.activeThreadSelectionRevision ||
        currentSelectionRef.current.selectionRevision !== state.activeCodingSelectionRevision) return
    setControlError(""); setStatus("")
    if (!target || !codingSessionBelongsToThread(target, state.activeThreadId) ||
        state.codingSessionIdByThread[target.threadId] !== target.sessionId) {
      setControlError("当前会话已变化，请返回所属对话后重试。"); return
    }
    if (!storeAcpEnabled && !acpEnabled) { setControlError("编程助手已关闭，请先在设置中启用。"); return }
    const requestId = `coding-entry-${Date.now()}-${Math.random().toString(36).slice(2)}`
    const identity = { sessionId: target.sessionId, threadId: target.threadId, requestId, ...captureCodingSelection(state) }
    dispatch({ type: "ACP_MANUAL_ENTRY_REQUEST", ...identity })
    try {
      chrome.runtime.sendMessage({ type: "acp.session.prepare_manual_entry", session_id: target.sessionId,
        thread_id: target.threadId, request_id: requestId, user_gesture: true }, (response: { ok?: boolean; error?: string } | undefined) => {
        const error = chrome.runtime.lastError?.message || (response?.ok === true ? "" : response?.error || "入口请求未能发送，请重试。")
        if (error) dispatch({ type: "ACP_MANUAL_ENTRY_RESULT", ...identity, error })
      })
    } catch (error) { dispatch({ type: "ACP_MANUAL_ENTRY_RESULT", ...identity, error: error instanceof Error ? error.message : "入口请求未能发送，请重试。" }) }
  }

  const conversation = useRef<HTMLDivElement>(null)
  useEffect(() => {
    // Show a newly submitted question, but don't move the user when tool
    // progress arrives while they're reading an earlier exchange.
    const el = conversation.current
    if (open && el) el.scrollTop = el.scrollHeight
  }, [open,session?.sessionId,session?.nativeTurn?.submissionId])
  if (!open) return null

  const wsBase = effectiveWorkspace
    ? effectiveWorkspace.split(/[/\\]/).filter(Boolean).pop()
    : null

  const agentLabel =
    session?.displayName || session?.agentId || agentId || ""
  const panelTitle =
    live && agentLabel
      ? `${codingHandoffCopy.productName} · ${agentLabel}`
      : codingHandoffCopy.productName

  /**
   * Mode C honesty: prefer companion session fields (snapshot + outcome).
   * Do NOT use live settings toggle or failure timeline regex (dual-review B1/B2).
   */
  // Exclude failed/skipped: no host agent to leave running after Stop.
  // Ladders live in coding-handoff/embed-entry so the panel banner and the chip hint cannot drift
  // (and so `embed_intent` — intent recorded, nothing spawned — is unit-tested).
  const modeCLikely = isModeCInvolved(session?.localTerminal, session?.openLocalTerminal)

  /**
   * #502 C entry gate. `embedded_terminal` is the NESTED config key (SettingsSlideout precedent);
   * there is no flattened `embedded_terminal_enabled`. Product requirement: supported platform
   * AND enabled — `isEmbeddedTerminalSupported()` (#584: macOS / Windows) reads
   * `navigator.userAgentData.platform` (fail-closed to false), so we never promise an embed the
   * companion refuses with `unsupported` (UI-hiding gate, not a boundary).
   */
  const embeddedTerminalConfig = state.config as { embedded_terminal?: { enabled?: boolean } }
  const showEmbedEntry =
    shouldShowEmbeddedTerminalEntry(embeddedTerminalConfig) &&
    isEmbeddedTerminalSupported() &&
    session?.localTerminal === "embed_intent" &&
    !!embedThreadId
  // #586: 常驻入口——不要求 embed_intent / 会话；平台与开关口径与会话级按钮一致，
  // 行为是独立终端页（terminal.open_tab，同设置区按钮），不认领任何 embed 意图。
  const nativeTerminal = state.acpNative && storeAcpEnabled && isDarwin() && !!effectiveWorkspace &&
    !!threadId && threadId === state.activeThreadId && state.connectionState === "connected"
  const showPersistentTerminalEntry =
    shouldShowEmbeddedTerminalEntry(embeddedTerminalConfig) && isEmbeddedTerminalSupported() && !state.acpNative || nativeTerminal
  const inlineFollowUp = !!turn && (live || !!session?.nativeTurn?.detached)
  const followUpComposer = (
    <div style={styles.composerCol}>
      {turn && !turn.canSend ? <div style={styles.footnote}>
        {inlineFollowUp ? "可先写好追问，等桌面确认可以继续后再发送。" : "此会话已结束。如需再问，请在上方新建任务。"}
      </div> : null}
      {composerDisabled ? (
        <div style={styles.composerDisabledNote} role="status">
          {codingHandoffCopy.cliComposerDisabled}
        </div>
      ) : null}
      <div style={styles.composer}>
        <input
          style={{
            ...styles.input,
            ...(composerDisabled ? styles.inputDisabled : null),
          }}
          value={input}
          placeholder={
            composerDisabled
              ? codingHandoffCopy.cliComposerPlaceholder
              : codingHandoffCopy.acpComposerPlaceholder
          }
          disabled={composerDisabled}
          onChange={(e) => setInput(e.target.value)}
          onKeyDown={(e) => {
            if (composerDisabled || e.nativeEvent?.isComposing || e.keyCode === 229) return
            if (e.key === "Enter" && !e.shiftKey) {
              e.preventDefault()
              onSend()
            }
          }}
        />
        <button
          type="button"
          style={{
            ...styles.primary,
            ...(cannotSend || !input.trim() ? styles.primaryDisabled : null),
          }}
          onClick={onSend}
          disabled={cannotSend || !input.trim()}
          title={
            composerDisabled ? codingHandoffCopy.cliComposerDisabled : undefined
          }
        >
          发送
        </button>
      </div>
    </div>
  )
  const errors = <>
    {actionError ? <p role="alert" style={styles.err}>{actionError}</p> : null}
    {controlError ? <p role="alert" style={styles.err}>{controlError}</p> : null}
    {stopControl.error ? <p role="alert" style={styles.err}>{stopControl.error}</p> : null}
  </>

  return (
    <div
      style={styles.overlay}
      role="dialog"
      aria-label={`${codingHandoffCopy.productName} 面板`}
    >
      <div style={state.acpNative ? {...styles.panel,overflowY:"auto"} : styles.panel}>
        {/* Header */}
        <div style={styles.header}>
          <div>
            <div style={styles.title}>{panelTitle}</div>
            <div style={styles.sub}>{state.acpNative ? "在侧栏查看进度，授权和结果请到桌面核对。" : codingHandoffCopy.productBlurb}</div>
          </div>
          <button type="button" style={styles.iconBtn} onClick={onClose} aria-label="关闭">
            ×
          </button>
        </div>

        {turn?.rounds?.length ? (
          <div ref={conversation} data-acp-conversation role="log" aria-label="当前编程会话" aria-live="off"
            style={{display:"grid",gap:10,overflowY:"auto",maxHeight:"min(34vh,360px)",flexShrink:0,fontSize:13,lineHeight:1.55}}>
            <span style={styles.footnote}>仅本侧栏可回看最近 24 轮问题和操作状态。答复正文留在桌面。</span>
            {turn.rounds.map(row => <div key={row.id} data-acp-round style={{display:"grid",gap:5,minWidth:0}}>
              <div style={{justifySelf:"end",maxWidth:"92%",borderRadius:12,padding:"7px 10px",
                whiteSpace:"pre-wrap",overflowWrap:"anywhere",background:tokens.bgElevated,color:tokens.text}}>
                {row.question}
              </div>
              {(!row.current || row.actions.length > 0) && <div style={{fontSize:12,color:tokens.textMuted}}>
                {!row.current && <strong>{agentLabel} · {row.outcome}</strong>}
                {row.actions.map(line => <div key={line}>{line}</div>)}
              </div>}
            </div>)}
          </div>
        ) : null}
        {turn && session ? (
          <section data-acp-phase={turn.phase} data-acp-follow-up={turn.followUp} style={styles.turn}>
            <div style={styles.sessionHead}>
              <strong role="status">{turn.title}</strong>
              {turn.canStop ? <button type="button" style={styles.dangerBtn} onClick={stopControl.stop}
                disabled={turn.stopping || stopControl.pending}>{turn.stopLabel}</button> : null}
            </div>
            {turn.hint ? <div>{turn.hint}</div> : null}
            {turn.progress ? <div data-acp-progress style={{whiteSpace:"pre-wrap",overflowWrap:"anywhere",maxHeight:120,overflowY:"auto"}}>
              {turn.progress}
            </div> : null}
          </section>
        ) : null}
        {/* L2 confirm must live inside this overlay — FocusBand is covered by the panel */}
        {pendingConfirm ? (
          <div style={styles.confirmHost} data-acp-confirm>
            <div style={styles.confirmHint}>
              {confirmHostHint(
                headConfirm?.tool_name ||
                  (Array.isArray(headConfirm?.dangerous_apis)
                    ? headConfirm?.dangerous_apis[0]
                    : undefined),
                headConfirm?.risk_level || headConfirm?.risk_category,
              )}
            </div>
            <MinimalConfirm />
          </div>
        ) : null}

        {delivery?.submission ? (
          <div role="status" style={{padding:"6px 12px",fontSize:12}} data-acp-delivery={delivery.submission.phase}>
            {({
              waiting:"正在等桌面确认，草稿已保留。",
              accepted:turn?.stopping ? "等待停止结果，原文已保留。" : "桌面已接收，正在等待本轮结果。",
              unknown:"还不能确认本轮结果。请先到桌面核对原任务，侧栏不会自动重发。",
              rejected:refusal ? `${refusal} 已保留原文。` : "本轮未获受理，已保留原文。",
              failed:"本轮失败，已保留原文。请先核对已执行的操作。",
              stopped:"本轮已停止，已保留原文。请先核对已执行的操作。",
            })[delivery.submission.phase]}
            {delivery.submission.phase !== "waiting" && delivery.submission.phase !== "accepted" ? <>
              <details>
                <summary>{delivery.sessionId ? "查看原追问" : "查看原任务"}</summary>
                <div style={{whiteSpace:"pre-wrap",overflowWrap:"anywhere",maxHeight:100,overflowY:"auto"}}>{delivery.submission.text}</div>
              </details>
              <button type="button" style={styles.linkBtn} onClick={() => dispatch({
                type:"ACP_DRAFT_RELEASE",threadId:delivery.threadId,submissionId:delivery.submission!.id
              })}>{delivery.submission.phase === "unknown" ? "已核对原任务，继续编辑" : "关闭提示"}</button>
            </> : null}
          </div>
        ) : null}
        {inlineFollowUp ? <>{errors}{followUpComposer}</> : null}
        {inactiveDrafts.map(draft => <details key={draft.sessionId} style={{padding:"6px 12px",fontSize:12}} data-acp-inactive-draft>
          <summary>其他会话的追问草稿 · {state.codingSessionsById[draft.sessionId]?.agentId || draft.sessionId.slice(-6)}</summary>
          <div style={{whiteSpace:"pre-wrap",overflowWrap:"anywhere",maxHeight:100,overflowY:"auto"}}>
            {draft.text}
            {draft.submission && draft.submission.text !== draft.text ? <p>上次发送的原文 · {draft.submission.text}</p> : null}
          </div>
          {draft !== waiting ? <button type="button" style={styles.linkBtn} onClick={() => dispatch({
            type:"ACP_DRAFT_FORGET",threadId:draft.threadId,sessionId:draft.sessionId
          })}>丢弃这条追问草稿</button> : null}
        </details>)}
        <details style={{ padding: "6px 12px", fontSize: 11 }} data-acp-history>
          <summary>会话清单（只读，不恢复进程）</summary>
          <div style={{ maxHeight: 140, overflowY: "auto" }}>
            <p>目标、路径和输出未保存。</p>
            {!history || history.pending ? <p>历史尚不可用{history?.pending ? "，正在请求服务" : ""}；不代表没有会话。</p>
              : history.status !== "ok" ? <p>历史记录不可用；持久性未获确认。当前会话控制不受影响。</p>
              : history.rows.length === 0 ? <p>当前服务未返回本对话的历史记录。</p>
              : history.rows.map(row => <div key={row.session_id} style={{ padding: "4px 0" }}>
                <span>{row.agent_id} · {codingHistoryLabel(row)}</span>
                <small style={{ display: "block" }}>{row.created_at} · {row.session_id}</small>
              </div>)}
          </div>
        </details>

        {/* Context strip — C1 basename + C1b B-lite git one-line (S1) */}
        {threadId ? <div style={styles.contextBar}>
          <div style={styles.ctxItem}>
            <span style={styles.ctxLabel}>工作区</span>
            {wsBase ? (
              <span style={styles.ctxVal} title={effectiveWorkspace || ""}>
                📁 {wsBase}
              </span>
            ) : (
              <span style={styles.ctxWarn}>未绑定</span>
            )}
            <button type="button" style={styles.linkBtn} onClick={() => pickWorkspace()}
              disabled={state.acpNative && (!!state.codingWorkspace?.pickId || !storeAcpEnabled || state.connectionState !== "connected")}>
              {state.codingWorkspace?.pickId ? "正在选择…" : wsBase ? "更换" : "选择…"}
            </button>
          </div>
          {state.acpNative && !live && <p style={styles.footnote}>选择桌面端已共享的编程目录后，可在当前对话请本机模型列出文件或预览文本。每次都需在桌面核对路径，再确认发送内容。</p>}
          {!effectiveWorkspace && state.workspaceHints && state.workspaceHints.threadId === threadId && state.workspaceHints.revision === state.activeThreadSelectionRevision && state.connectionState === "connected" && state.workspaceHints.rows.length > 0 ? (
            <div data-workspace-hints style={styles.ctxItem}>
              <span>本对话完成操作中提到的目录（未绑定，仍需原生选择确认）</span>
              {state.workspaceHints.rows.map(hint => (
                <button key={hint.key} type="button" style={styles.linkBtn} onClick={() => pickWorkspace(hint)}>
                  {hint.path} · {{ "acp-offer": "提案目录", "shell-cwd": "进程启动目录", "literal-cd": "字面 cd 参数", "git-cwd": "Git 实际目录", "mcp-directory": "MCP 访问目录候选" }[hint.source]} · 最近 {hint.recent} / {hint.count} 次
                </button>
              ))}
            </div>
          ) : null}
          {showPersistentTerminalEntry ? (
            <div style={styles.ctxItem}>
              <button
                type="button"
                style={styles.linkBtn}
                title={nativeTerminal ? "桌面确认后在此只读查看。键盘输入只在桌面生效。" : codingHandoffCopy.panelIndependentTerminalHint}
                onClick={() => {
                  chrome.runtime.sendMessage({ type: "terminal.open_tab", ...(nativeTerminal && { thread_id: threadId, read_only: true }) }, response => {
                    const error = chrome.runtime.lastError?.message || response?.error
                    if (error) setStatus(error)
                  })
                }}
              >
                {nativeTerminal ? "查看桌面终端" : codingHandoffCopy.panelOpenEmbeddedTerminalTab}
              </button>
            </div>
          ) : null}
          {wsBase && gitStatusLine ? (
            <div style={styles.ctxItem} data-git-status aria-label="工作区 git 状态">
              <span
                style={
                  gitStatusLine === "非 git" ||
                  gitStatusLine === "—" ||
                  gitStatusLine.startsWith("工作区状态")
                    ? styles.ctxMuted
                    : styles.ctxVal
                }
                title={
                  gitStatusLine === "—"
                    ? "git 状态加载中或不可用"
                    : gitStatusLine === "非 git"
                      ? "目录不是 git 仓库"
                      : "Agent 工作目录 git 状态（spawn cwd = workspace）"
                }
              >
                {gitStatusLine}
              </span>
            </div>
          ) : null}
          {repoHint ? (
            <div style={styles.ctxItem}>
              <span style={styles.ctxLabel}>页面</span>
              <span style={styles.ctxVal}>
                {repoHint.owner}/{repoHint.name}
                {repoHint.isPr ? ` #${repoHint.prNumber}` : ""}
              </span>
              <button
                type="button"
                style={styles.linkBtn}
                onClick={async () => {
                  const ok = await copyTextToClipboard(cloneCommand(repoHint))
                  flash(ok ? "已复制 git clone" : codingHandoffCopy.clipboardFailed)
                }}
              >
                复制 clone
              </button>
            </div>
          ) : pageUrl ? (
            <div style={styles.ctxItem}>
              <span style={styles.ctxLabel}>页面</span>
              <span style={styles.ctxMuted} title={pageUrl}>
                {(pageTitle || pageUrl).slice(0, 40)}
              </span>
            </div>
          ) : null}
        </div> : null}

        {/* Setup (when no live session) — primary path is in-panel start */}
        {!live ? (
          <div style={styles.setup}>
            {readyAgents.length > 0 ? (
              <p style={styles.footnote}>{state.acpNative
                ? needsNativeWorkspace ? "先在桌面选择工作区。选好后，核对任务再发送。" : "任务会交给你核对的本机程序。"
                : codingHandoffCopy.firstRunNote}</p>
            ) : (
              <div style={styles.banner}>{state.acpNative ? "请在桌面「设置 → ACP 智能体」选择「允许扩展查看名称」，再保存连接。" : codingHandoffCopy.agentNotFoundBody}</div>
            )}

            <div style={styles.field}>
              <div style={{display:"flex",alignItems:"center",justifyContent:"space-between"}}>
                <label htmlFor="acp-task-goal" style={styles.fieldLabel}>任务</label>
                {!goal && !waiting && !goalDraft?.submission && lastMessage ? (
                  <button type="button" style={styles.linkBtn} title="填入你在此对话中的上一条消息，不会自动发送"
                    onClick={() => setGoal(lastMessage)}>使用上一条消息</button>
                ) : null}
              </div>
              <textarea
                id="acp-task-goal"
                style={styles.textarea}
                rows={3}
                value={goal}
                onChange={(e) => setGoal(e.target.value)}
                placeholder="描述要审查或修改的问题…"
              />
            </div>

            {!threadId ? <>
              <p style={styles.footnote}>先为任务新建独立对话，再选择工作目录和助手。现在只会保存草稿，不会发送任务。</p>
              <button type="button" style={styles.primary} onClick={createThread}
                disabled={creating || state.connectionState !== "connected" || pendingConfirm}>
                {creating ? "正在新建对话…" : "新建对话并继续"}
              </button>
              {createError ? <p role="alert" style={styles.err}>{createError}</p> : null}
            </> : readyAgents.length > 0 ? (
              <>
                <label style={styles.field}>
                  <span style={styles.fieldLabel}>本机 Agent</span>
                  <select
                    style={styles.select}
                    value={agentId}
                    onChange={(e) => setAgentId(e.target.value)}
                  >
                    {readyAgents.map((a) => (
                      <option key={a.id} value={a.id}>
                        {a.display_name}
                        {a.source === "discovered" ? "（已检测）" : "（已配置）"}
                      </option>
                    ))}
                  </select>
                </label>
                <label style={styles.field}>
                  <span style={styles.fieldLabel}>模式</span>
                  <select
                    style={styles.select}
                    value={mode}
                    onChange={(e) =>
                      setMode(
                        e.target.value === "propose_diff" ? "propose_diff" : "review_readonly",
                      )
                    }
                  >
                    <option value="review_readonly">{codingHandoffCopy.modeReviewOption}</option>
                    <option value="propose_diff">{codingHandoffCopy.modeDraftOption}</option>
                  </select>
                </label>
                <p style={styles.footnote}>{state.acpNative ? (
                  mode === "propose_diff" ? "请助手只起草差异。应用差异需要另行确认。" :
                    "请助手只审查并给出依据和建议。"
                ) : codingHandoffCopy.modeFootnote}</p>
                <label style={styles.check}>
                  <input
                    type="checkbox"
                    disabled={needsNativeWorkspace || (state.acpNative === true && !goal.trim())}
                    checked={cloudDisclosure}
                    onChange={(e) => setCloudDisclosure(e.target.checked)}
                  />
                  {codingHandoffCopy.disclosureCheckbox}
                </label>
                {state.acpNative ? (
                  <p style={styles.footnote}>
                    {needsNativeWorkspace ? "选择工作区只会向当前对话分享目录路径。" : "本次发送任务文字和所选操作要求，使用已确认的工作目录。"}不附网页或历史对话。
                    外部程序以当前账户权限运行，无法强制只读。请在桌面核对实际请求并查看结果。
                  </p>
                ) : <label style={styles.check} title={codingHandoffCopy.settingsOpenLocalTerminalHint}>
                  <input
                    type="checkbox"
                    checked={configOpenLocalTerminal}
                    onChange={(e) => toggleOpenLocalTerminal(e.target.checked)}
                  />
                  {codingHandoffCopy.panelOpenLocalTerminal}
                </label>}
                {terminalNotice ? <p role="status" style={styles.footnote}>{terminalNotice}</p> : null}
                {terminalReceiptError(state.immediateSave) ? <p role="status" style={styles.footnote}>{terminalReceiptError(state.immediateSave)}</p> : null}
                {(() => {
                  const missingPre =
                    pendingConfirm
                      ? "请先处理上方安全确认"
                      : !agentId
                        ? codingHandoffCopy.agentNotFoundBody
                        : needsNativeWorkspace
                          ? null
                          : !goal.trim()
                            ? "请填写任务目标"
                            : !cloudDisclosure
                              ? codingHandoffCopy.disclosureBlocked
                              : null
                  const ctaDisabled =
                    starting || !!waiting || state.connectionState !== "connected" ||
                    (state.acpNative === true && (!storeAcpEnabled || !!state.codingWorkspace?.pickId)) ||
                    pendingConfirm || !agentId || (!needsNativeWorkspace && (!goal.trim() || !cloudDisclosure))
                  return (
                    <>
                      <button
                        type="button"
                        style={{
                          ...styles.primary,
                          ...(ctaDisabled ? styles.primaryDisabled : null),
                        }}
                        onClick={needsNativeWorkspace ? () => pickWorkspace() : doStart}
                        disabled={ctaDisabled}
                      >
                        {starting
                          ? "启动中…"
                          : state.acpNative && !storeAcpEnabled
                            ? "请先在设置中开启编程接力"
                          : needsNativeWorkspace
                            ? state.codingWorkspace?.pickId ? "正在选择工作区…" : "选择工作区…"
                          : !(storeAcpEnabled || acpEnabled)
                            ? codingHandoffCopy.ctaEnableAndStart
                            : mode === "propose_diff"
                              ? codingHandoffCopy.ctaStartDraft
                              : codingHandoffCopy.ctaStartReview}
                      </button>
                      {pickError ? (
                        <p role="alert" style={styles.pickError}>{pickError}</p>
                      ) : null}
                      {ctaDisabled && missingPre && !starting ? (
                        <p style={styles.precondition}>{missingPre}</p>
                      ) : null}
                    </>
                  )
                })()}
                {!state.acpNative && !(storeAcpEnabled || acpEnabled) ? (
                  <p style={styles.footnote}>{codingHandoffCopy.discoveredNeedEnable}</p>
                ) : null}
              </>
            ) : null}

            <button
              type="button"
              style={styles.linkBtn}
              onClick={() => { setCopyExtras({}); setShowCopyOnly((v) => !v) }}
            >
              {showCopyOnly ? "收起备选" : codingHandoffCopy.ctaCopy}
            </button>
            {showCopyOnly ? (
              <>
                <p style={styles.footnote}>只复制下方文字。需要哪些额外材料，由你选择。</p>
                {([
                  ["dir", "工作目录路径", dirKey, effectiveWorkspace],
                  ["page", "网页标题和网址", pageKey, pageUrl || pageTitle],
                  ["dialog", "最近对话（最多 6 条）", dialogKey, dialogDefault],
                ] as const).map(([field, label, key, value]) => value ? (
                  <label key={field} style={styles.check}>
                    <input type="checkbox" checked={copyExtras[field] === key} onChange={e => {
                      const checked = e.target.checked
                      setCopyExtras(old => ({...old, [field]: checked ? key : undefined}))
                    }} />{label}
                  </label>
                ) : null)}
                <pre aria-label="任务包预览" style={{whiteSpace:"pre-wrap",overflowWrap:"anywhere",maxHeight:190,
                  overflow:"auto",fontSize:12,margin:"6px 0"}}>{copyPreview}</pre>
                <button type="button" disabled={!goal.trim()} style={styles.secondary} onClick={() => void doCopyPackage()}>
                  复制任务包 Markdown
                </button>
              </>
            ) : null}
          </div>
        ) : null}

        {threadId && selectableSessions.length > 0 ? (
          <label style={styles.field}>
            <span style={styles.fieldLabel}>本对话提案与会话（每次启动分别确认）</span>
            <select style={styles.select} aria-label="选择本对话编程提案" value={session?.sessionId || ""}
              onChange={e => dispatch({ type: "ACP_SELECT_SESSION", threadId, sessionId: e.target.value,
                threadRevision: state.activeThreadSelectionRevision })}>
              {!session ? <option value="">请选择提案</option> : null}
              {selectableSessions.map(row => <option key={row.sessionId} value={row.sessionId}>
                {row.displayName || row.agentId} · {row.state === "closed" && row.nativeTurn?.phase === "rejected" ? "未启动" : turnView(row,state.connectionState === "connected")?.title ??
                  (row.state === "offered" ? "待启动" : row.state === "running" ? "运行中" : row.state === "confirmed" ? "已确认待准入" : row.error === "expired" ? "已过期" : "已结束")} · {row.sessionId.slice(-6)}
              </option>)}
            </select>
          </label>
        ) : null}
        {session && !state.acpNative ? <p style={styles.footnote}>受管 bridge：{session.executionPhase === "preparing" ? "准备中（已占位）" : session.executionPhase === "running" ? "已启动（不证明 CLI 登录或模型可用）" : session.executionPhase === "closing" ? "关闭中（仍占位）" : session.executionPhase === "released" ? "占位已释放" : "执行状态未确认（旧回执未提供）"}</p> : null}
        {/* Live session shell (main surface) */}
        {session ? (
          <div style={turn ? {...styles.session,flex:"0 0 auto"} : styles.session}>
            {session.cacheCompacted ? <p role="status" style={styles.footnote}>此会话输出已收起。可返回所属主对话查看回传内容（如有）。</p> : null}
            {session.outputTruncated && !session.cacheCompacted ? <p role="status" style={styles.footnote}>此处仅显示部分输出。可返回所属主对话查看回传内容（如有）。</p> : null}
            {!inlineFollowUp ? errors : null}
            {stopControl.pending && !turn ? <p role="status" style={styles.footnote}>停止请求已发送，等待本机会话确认。</p> : null}
            {modeCLikely ? (
              <div style={styles.modeCBanner} role="status">
                {modeCBannerText(session?.localTerminal, { hasEntryButton: showEmbedEntry })}
              </div>
            ) : null}
            {/* #502 C: the whole feature is unclaimable without this click. */}
            {showEmbedEntry ? (
              <div style={styles.embedEntry} data-embed-terminal-entry>
                <button
                  type="button"
                  style={styles.secondary}
                  onClick={openEmbeddedTerminalTab}
                >
                  {codingHandoffCopy.panelOpenEmbeddedTerminal}
                </button>
                {embedOpenError ? (
                  <p role="alert" style={styles.footnote}>{embedOpenError}</p>
                ) : null}
                <p style={styles.footnote}>{codingHandoffCopy.panelEmbeddedTerminalHint}</p>
              </div>
            ) : null}
            {/* #540: an explicit way back to the main conversation during a live session.
                Closing the panel keeps the monitor bridge alive (per the mode C copy). */}
            <button
              type="button"
              style={styles.backToChat}
              onClick={onClose}
            >
              {turn ? "← 返回主对话" : session.state === "running" ? "← 返回主对话（本会话继续运行）" : live ? "← 返回主对话（会话尚未开始运行）" : "← 返回主对话"}
            </button>
            <div style={styles.sessionHead}>
              <span>
                {session.displayName || session.agentId} ·{" "}
                {session.mode === "propose_diff"
                  ? codingHandoffCopy.modeBadgeDraft
                  : codingHandoffCopy.modeBadgeReview}
                {session.transport ? ` · ${session.transport}` : ""}
                {turn ? null : session.error === "expired" ? " · 已过期" : session.cancelConfirmed || session.cancelled ? " · 已停止" : live ? session.state === "running" ? ` · ${codingHandoffCopy.statusRunning}` : " · 待启动" : ` · ${codingHandoffCopy.statusDone}`}
              </span>
              <div style={styles.sessionBtns}>
                {live && !turn ? (
                  <button
                    type="button"
                    style={styles.dangerBtn}
                    onClick={stopControl.stop}
                    disabled={stopControl.pending}
                    title={modeCStopTitle(session?.localTerminal, session?.openLocalTerminal)}
                  >
                    {modeCStopLabel(session?.localTerminal, session?.openLocalTerminal)}
                  </button>
                ) : null}
                {!live && session.hasPendingDiff ? (
                  <button type="button" style={styles.secondary} onClick={onApply}>
                    {codingHandoffCopy.ctaApplyDiff}
                  </button>
                ) : null}
                {!live ? (
                  <button
                    type="button"
                    style={styles.linkBtn}
                    onClick={() => dispatch({ type: "CLEAR_CODING_SESSION", sessionId: session.sessionId,
                      threadRevision: state.activeThreadSelectionRevision, selectionRevision: state.activeCodingSelectionRevision })}
                  >
                    清除会话
                  </button>
                ) : null}
              </div>
            </div>

            {session.state === "offered" && !state.acpNative ? <div style={styles.composerCol}>
              <label style={styles.footnote}><input type="checkbox" checked={cloudDisclosure}
                onChange={e => setCloudDisclosure(e.target.checked)} />{codingHandoffCopy.disclosureCheckbox}</label>
              <button type="button" style={styles.secondary} disabled={!cloudDisclosure || pendingConfirm || starting}
                onClick={() => {
                  const target = currentSessionRef.current
                  if (!mountedRef.current || !target || target !== session || target.state !== "offered" ||
                      currentSelectionRef.current.threadId !== threadId ||
                      currentSelectionRef.current.revision !== state.activeThreadSelectionRevision ||
                      currentSelectionRef.current.selectionRevision !== state.activeCodingSelectionRevision || !cloudDisclosure) return
                  setStarting(true)
                  sendCodingOperation(target, dispatch, { type: "acp.ui_start", cloud_disclosure_accepted: true }, captureCodingSelection(state),
                    () => currentSelectionRef.current.revision === state.activeThreadSelectionRevision &&
                      currentSelectionRef.current.selectionRevision === state.activeCodingSelectionRevision && currentSessionRef.current === target)
                }}>启动选中提案（需确认）</button>
              <p style={styles.footnote}>提案不会自动启动或排队；每次启动都需确认，上限以设置和实际占位为准，同一 Agent 最多一份。</p>
            </div> : null}
            {session.error && !(session.state === "closed" && session.error === "cancelled") ? <div style={styles.err}>{session.error}</div> : null}
            {session.transport === "cli" && !session.cacheCompacted ? (
              <div style={styles.transportNote}>
                {commandAvailable ? <>
                  <button type="button" style={styles.secondary} onClick={async () => {
                    const target = session
                    setControlError("")
                    setStatus("")
                    if (!target.terminalCommandExpiresAt || target.terminalCommandExpiresAt <= Date.now()) {
                      setCommandClock(Date.now())
                      setControlError("临时启动命令已过期，请自行切换到已有外部终端。")
                      return
                    }
                    const ok = await copyTextToClipboard(target.terminalCommandLine!)
                    if (mountedRef.current && currentSessionRef.current?.sessionId === target.sessionId && currentSessionRef.current.threadId === target.threadId) {
                      setControlError(ok ? "" : "复制启动命令失败，请检查剪贴板权限后重试。")
                      if (ok) setStatus(target.terminalCommandExpiresAt > Date.now()
                        ? "已复制本次临时命令，请在有效期内执行；不会切换到已运行的终端。"
                        : "临时启动命令已过期，请自行切换到已有外部终端。")
                    }
                  }}>复制本次启动命令</button>
                  <p style={styles.footnote}>临时命令只在生成后 60 秒内可复制，请及时执行。手动执行会启动 Agent；已有外部终端请自行切换。</p>
                </> : <p style={styles.footnote}>{session.terminalCommandLine ? "临时启动命令已过期；请自行切换到已有外部终端。" : "本次启动命令不可用；请自行切换到已有外部终端。"}</p>}
              </div>
            ) : null}

            {session.transport === "cli" || session.manualEntrySupported ? (
              <div style={styles.transportNote}>
                <button type="button" style={styles.secondary} onClick={prepareManualEntry} disabled={manualEntry?.pending === true}>
                  {manualEntry?.pending ? "正在准备交互启动命令…" : "准备交互启动命令"}
                </button>
                <p style={styles.footnote}>这是新开交互 Agent 的手动入口，不会恢复或切换到监视中的会话，也不会自动执行。</p>
                {session.manualEntrySupported && <p style={styles.footnote}>申请后，在桌面点击「待审批」，核对启动路径并决定是否分享。</p>}
                {manualEntry?.error ? <p role="alert" style={styles.err}>{manualEntry.error}</p> : null}
                {manualEntry?.commandLine && manualEntry.shell ? <>
                  <p style={styles.footnote}>请在 {manualEntry.shell} 中手动执行。任务内容可另用「复制任务包」粘贴。</p>
                  <button type="button" style={styles.secondary} onClick={async () => {
                    const target = currentSessionRef.current, entry = currentManualEntryRef.current
                    if (!target || !entry?.commandLine || entry.pending || entry.sessionId !== target.sessionId ||
                        entry.threadId !== target.threadId || !codingSessionBelongsToThread(target, state.activeThreadId)) {
                      setControlError("入口对应的会话已变化，请重新准备。"); return
                    }
                    setControlError(""); setStatus("")
                    const ok = await copyTextToClipboard(entry.commandLine)
                    if (mountedRef.current && currentManualEntryRef.current?.requestId === entry.requestId &&
                        currentSessionRef.current?.sessionId === target.sessionId && currentSessionRef.current?.threadId === target.threadId) {
                      setControlError(ok ? "" : "复制交互启动命令失败，请检查剪贴板权限后重试。")
                      if (ok) setStatus(`已复制新开交互 Agent 的命令，请在 ${entry.shell} 中手动执行；原会话保持独立。`)
                    }
                  }}>复制交互启动命令</button>
                </> : null}
              </div>
            ) : null}

            {/* Transport honesty: CLI bridge ≠ embedded Claude TUI */}
            {session.transport === "cli" ? (
              <div style={styles.transportNote}>
                当前为 <strong>CLI 桥接</strong>
                （本机 Claude 未走 ACP JSON-RPC）。下方是 stdout
                文本流，不是终端里的完整 TUI；工具确认若在本机弹窗，请到 Claude
                进程/终端处理。
              </div>
            ) : session.transport === "acp" && !turn ? (
              <div style={styles.transportNoteOk}>ACP 协议会话 · 时间线为 session/update</div>
            ) : null}

            {!turn ? <>
            {/* Legacy Companion only. Native ACP shows the bounded summary above. */}
            <div style={styles.liveLog} data-agent-live-log>
              <div style={styles.liveLogHead}>Agent 输出</div>
              {session.progressTail || session.handback ? (
                <pre style={styles.liveLogBody}>
                  {displayProgressTail(
                    (session.progressTail || session.handback || "").trim(),
                  ) || (live ? "等待 stdout…" : "（无输出）")}
                </pre>
              ) : (
                <div style={styles.empty}>
                  {session.state === "offered" || session.state === "confirmed"
                    ? codingHandoffCopy.sessionAwaitingStart
                    : live
                    ? "已启动，等待 Agent 写出内容…（无换行时可能整段结束后才出现）"
                    : "暂无输出"}
                </div>
              )}
            </div>

            {/* Secondary: status / tool steps (chronological, not reverse-only status noise) */}
            <div style={styles.timeline}>
              <div style={styles.liveLogHead}>步骤</div>
              {timeline.length === 0 ? (
                <div style={styles.empty}>{live ? "…" : "暂无步骤"}</div>
              ) : (
                timeline.map((row, idx) => (
                  <div
                    key={row.id || `${row.kind}-${idx}-${row.label}`}
                    style={{
                      ...styles.tlRow,
                      ...(row.kind === "agent_message" ? styles.tlRowMsg : null),
                    }}
                  >
                    <span style={styles.tlKind}>{kindIcon(row.kind)}</span>
                    <div style={styles.tlBody}>
                      <div style={styles.tlLabel}>
                        {row.kind === "agent_message"
                          ? row.detail || row.label
                          : row.label}
                      </div>
                      {row.path ? <div style={styles.tlPath}>{row.path}</div> : null}
                      {row.kind !== "agent_message" &&
                      row.detail &&
                      row.detail !== row.label ? (
                        <div style={styles.tlDetail}>{row.detail}</div>
                      ) : null}
                    </div>
                    {row.status ? <span style={styles.tlSt}>{row.status}</span> : null}
                  </div>
                ))
              )}
            </div>

            </> : null}
            {!inlineFollowUp ? followUpComposer : null}
          </div>
        ) : state.acpNative ? null : (
          <div style={styles.placeholder}>
            <div style={styles.placeholderTitle}>会话区</div>
            <div style={styles.placeholderBody}>
              启动本机 Agent 后，这里会显示流式输出、工具步骤与 diff，并可继续对话。需要完整
              TUI/权限时，可在设置开启模式 C 本机终端（与侧栏监视为双进程）。
            </div>
          </div>
        )}

        {!refusal && status ? <div style={styles.status}>{status}</div> : null}
        {!refusal && !status && externalStatus ? (
          <div style={styles.status}>{externalStatus}</div>
        ) : null}
      </div>
    </div>
  )
}

function kindIcon(kind?: string): string {
  switch (kind) {
    case "tool":
      return "🔧"
    case "plan":
      return "📋"
    case "diff":
      return "📝"
    case "user_message":
      return "→"
    case "permission":
      return "🔐"
    case "error":
      return "!"
    case "agent_message":
      return "◆"
    default:
      return "·"
  }
}

const styles: Record<string, CSSProperties> = {
  overlay: {
    position: "absolute",
    // Match the measured rail at all widths; standalone mounts have no rail.
    top: "var(--cm-status-height, 0px)",
    left: 0,
    right: 0,
    bottom: 0,
    zIndex: 40,
    display: "flex",
    flexDirection: "column",
    background: tokens.bg,
  },
  panel: {
    flex: 1,
    display: "flex",
    flexDirection: "column",
    minHeight: 0,
    padding: 16,
    gap: 12,
  },
  turn: {
    display:"grid", gap:6, flexShrink:0, padding:"10px 12px",
    fontSize:12, lineHeight:1.5, color:tokens.text,
    border:`1px solid ${tokens.border}`, borderRadius:8, background:tokens.bgElevated,
  },
  confirmHost: {
    border: `1px solid ${tokens.border || "#fecaca"}`,
    borderRadius: 8,
    padding: 8,
    background: tokens.dangerSurface || "#fef2f2",
    flexShrink: 0,
  },
  confirmHint: {
    fontSize: 11,
    fontWeight: 600,
    color: tokens.text || "#7f1d1d",
    marginBottom: 6,
  },
  header: {
    display: "flex",
    justifyContent: "space-between",
    alignItems: "flex-start",
    gap: 8,
  },
  title: {
    fontSize: 16,
    fontWeight: 700,
    color: tokens.text || "#0f172a",
  },
  sub: {
    fontSize: 11,
    color: tokens.textSecondary || "#64748b",
    marginTop: 2,
    lineHeight: 1.35,
  },
  iconBtn: {
    border: "none",
    background: "transparent",
    fontSize: 22,
    lineHeight: 1,
    cursor: "pointer",
    color: tokens.textSecondary || "#64748b",
    padding: "0 4px",
  },
  contextBar: {
    display: "flex",
    flexDirection: "column",
    gap: 4,
    padding: 8,
    borderRadius: 8,
    border: `1px solid ${tokens.border || "#e2e8f0"}`,
    background: tokens.bgElevated || "#fff",
  },
  ctxItem: {
    display: "flex",
    alignItems: "center",
    gap: 6,
    fontSize: 12,
    flexWrap: "wrap",
  },
  ctxLabel: {
    fontSize: 10,
    color: tokens.textMuted || "#94a3b8",
    textTransform: "uppercase" as const,
    letterSpacing: 0.4,
  },
  ctxVal: {
    fontWeight: 600,
    color: tokens.text || "#0f172a",
    fontFamily: tokens.fontMono || "ui-monospace, monospace",
    fontSize: 11,
  },
  ctxWarn: { color: tokens.danger || "#b91c1c", fontWeight: 600, fontSize: 12 },
  ctxMuted: {
    color: tokens.textSecondary || "#64748b",
    fontSize: 11,
    overflow: "hidden",
    textOverflow: "ellipsis",
    maxWidth: 180,
    whiteSpace: "nowrap",
  },
  linkBtn: {
    border: "none",
    background: "transparent",
    color: tokens.accent || "#4f46e5",
    fontSize: 11,
    cursor: "pointer",
    padding: 0,
  },
  setup: {
    display: "flex",
    flexDirection: "column",
    gap: 8,
    flexShrink: 0,
  },
  banner: {
    fontSize: 12,
    padding: 8,
    borderRadius: 8,
    background: tokens.accentSoft || "#eef2ff",
    color: tokens.accentText || "#3730a3",
    lineHeight: 1.4,
  },
  modeCBanner: {
    fontSize: 11,
    padding: "8px 10px",
    borderRadius: 8,
    border: `1px solid ${tokens.border || "#fcd34d"}`,
    background: "#fffbeb",
    color: "#92400e",
    lineHeight: 1.4,
    flexShrink: 0,
    position: "sticky" as const,
    top: 0,
    zIndex: 1,
  },
  /** #502 C entry row: one button + the honest hint, never inside the sticky banner. */
  embedEntry: {
    display: "flex",
    flexDirection: "column" as const,
    gap: 4,
    padding: "8px 10px",
    borderRadius: 8,
    border: `1px solid ${tokens.border || "#e2e8f0"}`,
    background: tokens.bgElevated || "#fff",
    flexShrink: 0,
    alignItems: "flex-start" as const,
  },
  bannerHint: { fontSize: 11, marginTop: 4, opacity: 0.9 },
  field: { display: "flex", flexDirection: "column", gap: 4 },
  fieldLabel: { fontSize: 11, fontWeight: 600, color: tokens.textSecondary || "#64748b" },
  textarea: {
    fontSize: 13,
    padding: 8,
    borderRadius: 8,
    border: `1px solid ${tokens.border || "#e2e8f0"}`,
    resize: "vertical" as const,
    fontFamily: "inherit",
  },
  select: {
    fontSize: 13,
    padding: "6px 8px",
    borderRadius: 8,
    border: `1px solid ${tokens.border || "#e2e8f0"}`,
  },
  footnote: {
    fontSize: 11,
    color: tokens.textSecondary || "#64748b",
    margin: 0,
    lineHeight: 1.4,
  },
  footnoteInline: {
    fontSize: 11,
    color: tokens.textSecondary || "#64748b",
    fontWeight: 400,
  },
  check: {
    display: "flex",
    gap: 8,
    alignItems: "flex-start",
    fontSize: 12,
    color: tokens.text || "#0f172a",
  },
  composerCol: {
    display: "flex",
    flexDirection: "column",
    gap: 6,
    padding: "0 0 0 0",
    borderTop: `1px solid ${tokens.border || "#e2e8f0"}`,
    flexShrink: 0,
  },
  composerDisabledNote: {
    fontSize: 11,
    lineHeight: 1.35,
    color: "#9a3412",
    background: "#fff7ed",
    borderRadius: 6,
    padding: "6px 8px",
    margin: "8px 8px 0",
  },
  inputDisabled: {
    opacity: 0.55,
    cursor: "not-allowed",
    background: tokens.bg || "#f1f5f9",
  },
  primary: {
    fontSize: 13,
    fontWeight: 600,
    padding: "8px 12px",
    borderRadius: 8,
    border: "none",
    background: tokens.accent || "#4f46e5",
    color: "#fff",
    cursor: "pointer",
  },
  primaryDisabled: {
    opacity: 0.45,
    cursor: "not-allowed",
  },
  precondition: {
    fontSize: 11,
    color: tokens.danger || "#b91c1c",
    margin: 0,
    lineHeight: 1.35,
  },
  secondary: {
    fontSize: 12,
    padding: "6px 10px",
    borderRadius: 8,
    border: `1px solid ${tokens.border || "#e2e8f0"}`,
    background: tokens.bgElevated || "#fff",
    cursor: "pointer",
  },
  dangerBtn: {
    fontSize: 11,
    padding: "4px 8px",
    borderRadius: 6,
    border: `1px solid ${tokens.danger || "#b91c1c"}`,
    background: "#fef2f2",
    color: tokens.danger || "#b91c1c",
    cursor: "pointer",
  },
  session: {
    flex: 1,
    display: "flex",
    flexDirection: "column",
    minHeight: 0,
    border: `1px solid ${tokens.border || "#e2e8f0"}`,
    borderRadius: 10,
    background: tokens.bgElevated || "#fff",
    overflow: "hidden",
  },
  pickError: {
    margin: "6px 0 0",
    fontSize: 12,
    lineHeight: 1.5,
    color: tokens.danger,
  },
  backToChat: {
    alignSelf: "flex-start",
    border: "none",
    background: "none",
    padding: "4px 0",
    marginBottom: 8,
    fontSize: 12,
    color: tokens.textSecondary,
    cursor: "pointer",
    textDecoration: "underline",
  },
  sessionHead: {
    display: "flex",
    justifyContent: "space-between",
    alignItems: "center",
    gap: 6,
    padding: "8px 10px",
    borderBottom: `1px solid ${tokens.border || "#e2e8f0"}`,
    fontSize: 12,
    fontWeight: 600,
  },
  sessionBtns: { display: "flex", gap: 4, flexWrap: "wrap" },
  transportNote: {
    fontSize: 11,
    lineHeight: 1.4,
    padding: "6px 10px",
    background: "#fff7ed",
    color: "#9a3412",
    borderBottom: `1px solid ${tokens.border || "#fed7aa"}`,
  },
  transportNoteOk: {
    fontSize: 11,
    lineHeight: 1.4,
    padding: "6px 10px",
    background: "#f0fdf4",
    color: "#166534",
    borderBottom: `1px solid ${tokens.border || "#bbf7d0"}`,
  },
  liveLog: {
    flex: 2,
    minHeight: 100,
    maxHeight: "45%",
    display: "flex",
    flexDirection: "column",
    borderBottom: `1px solid ${tokens.border || "#e2e8f0"}`,
    background: "#0f172a",
    color: "#e2e8f0",
  },
  liveLogHead: {
    fontSize: 10,
    fontWeight: 600,
    letterSpacing: 0.3,
    padding: "4px 8px",
    color: tokens.textMuted || "#94a3b8",
    textTransform: "uppercase" as const,
  },
  liveLogBody: {
    flex: 1,
    margin: 0,
    padding: "6px 8px 10px",
    overflow: "auto",
    fontSize: 11,
    lineHeight: 1.45,
    fontFamily: tokens.fontMono || "ui-monospace, Menlo, monospace",
    whiteSpace: "pre-wrap",
    wordBreak: "break-word",
  },
  timeline: {
    flex: 1,
    overflow: "auto",
    padding: 8,
    display: "flex",
    flexDirection: "column",
    gap: 6,
    minHeight: 72,
  },
  empty: { fontSize: 12, color: tokens.textSecondary || "#64748b", padding: 8 },
  tail: {
    marginTop: 6,
    fontSize: 10,
    fontFamily: tokens.fontMono || "ui-monospace, monospace",
    whiteSpace: "pre-wrap",
    wordBreak: "break-word",
  },
  tlRow: { display: "flex", gap: 6, alignItems: "flex-start", fontSize: 12 },
  tlRowMsg: {
    background: tokens.bg,
    borderRadius: 6,
    padding: "4px 6px",
  },
  tlKind: { width: 16, flexShrink: 0, textAlign: "center" },
  tlBody: { flex: 1, minWidth: 0 },
  tlLabel: {
    color: tokens.text || "#0f172a",
    lineHeight: 1.35,
    wordBreak: "break-word",
  },
  tlDetail: {
    fontSize: 11,
    color: tokens.textSecondary || "#64748b",
    marginTop: 2,
    whiteSpace: "pre-wrap",
    wordBreak: "break-word",
  },
  tlPath: {
    fontSize: 10,
    color: tokens.textSecondary || "#64748b",
    fontFamily: tokens.fontMono || "ui-monospace, monospace",
  },
  tlSt: { fontSize: 10, color: tokens.textMuted || "#94a3b8", flexShrink: 0 },
  composer: {
    display: "flex",
    gap: 6,
    padding: 8,
  },
  input: {
    flex: 1,
    fontSize: 13,
    padding: "8px 10px",
    borderRadius: 8,
    border: `1px solid ${tokens.border || "#e2e8f0"}`,
    minWidth: 0,
  },
  placeholder: {
    flex: 1,
    display: "flex",
    flexDirection: "column",
    justifyContent: "center",
    alignItems: "center",
    padding: 16,
    border: `1px dashed ${tokens.border || "#e2e8f0"}`,
    borderRadius: 10,
    minHeight: 140,
    textAlign: "center",
  },
  placeholderTitle: {
    fontSize: 13,
    fontWeight: 600,
    color: tokens.textSecondary || "#64748b",
    marginBottom: 6,
  },
  placeholderBody: {
    fontSize: 12,
    color: tokens.textMuted || "#94a3b8",
    lineHeight: 1.45,
    maxWidth: 280,
  },
  status: {
    fontSize: 11,
    color: tokens.accentText || "#3730a3",
    padding: "4px 0",
  },
  err: {
    fontSize: 11,
    color: tokens.danger || "#b91c1c",
    padding: "4px 10px",
  },
}
