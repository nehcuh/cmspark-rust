import { draftSources, useChatContext } from "./utils/chat-context"
import { matchComposerContext, sendComposerMessage } from "../utils/context-review-channel"
import { openWorkbench } from "./navigation/open-workbench"
// #469: responsive conversation workspace; root DESIGN.md.
// CMspark Browser Agent — Root App Component

import { Component, useState, useRef, useCallback, useEffect, useContext, useLayoutEffect } from "react"
import { ReviewComposer, TurnReferences, ReferenceDrafts, referenceKey, type ReferenceDraft, type CurrentComposer, type Matches, type Review } from "./components/TurnReferences"
import { WebTarget } from "./components/WebTarget"
import { canRequestWindow, refersToCurrentPage, taskWindowIssue } from "../utils/web-request"
import {
  adoptDraftStore,
  applyQueuedRestores,
  createDraftStore,
  deriveThreadTitleProvenance,
  fillDraftFromEvent,
  forceRestoreDraftStore,
  getDraftThreadRefs,
  reconcileDraftPurges,
  setDraftText,
  setDraftThreadRefs,
  shouldAcceptMatchContextReply,
  shouldBumpForegroundRevisionForRestores,
  type DraftStore,
  type RestorableThreadRef,
} from "./utils/draft-provenance"
import { useWebSocket } from "./hooks/useWebSocket"
import { useCapabilityMode } from "./hooks/useCapabilityMode"
import { ToastHost, useToastQueue } from "./components/ToastHost"
import { ChatView } from "./components/ChatView"
import {
  ContextPanelHostProvider,
  useContextPanelHost,
} from "./components/ContextPanelHost"
import { ContextPanelBody } from "./components/ContextPanelBody"
import { FocusBand } from "./components/FocusBand"
import { CodingAgentPanel } from "./components/CodingAgentPanel"
import { SettingsSlideout } from "./components/SettingsSlideout"
import { McpServerForm } from "./components/McpServerForm"
import { SlashCommandPopover } from "./components/SlashCommandPopover"
import { AtThreadPopover } from "./components/AtThreadPopover"
import { SkillCraftPanel } from "./components/SkillCraftPanel"
import { NotebooklmImporterPanel } from "./components/NotebooklmImporterPanel"
import { PairingCode, ExtensionManager, usePairingRecovery } from "./components/PairingCode"
import { ConnectionDiagnostics } from "./components/ConnectionDiagnostics"
import { LogBar } from "./components/LogBar"
import { SelectedTabDialog } from "./components/SelectedTabDialog"
import { StatusRail } from "./components/StatusRail"
import { ComposerChips } from "./components/ComposerChips"
import { ComposerCruisePicker } from "./components/ComposerCruisePicker"
import { activeCruiseHint, CurrentPagePermission, CurrentPageRecovery } from "./components/NativeCruiseControls"
import { currentPagePermission } from "./utils/native-cruise"
import { WorkspaceFrame } from "./components/WorkspaceFrame"
import { workspaceCSS } from "./ui/workspace-styles"
import { ComposerDock } from "./components/ComposerDock"
import { ComposeDrawer } from "./components/ComposeDrawer"
import { ThreadRefChips } from "./components/ThreadRefChips"
import { UploadChips } from "./components/UploadChips"
import { VoiceBanner } from "./components/VoiceBanner"
import { AgentStoreProvider, useAgentStore, selectCodingSession } from "./store/agentStore"
import { useCodingDraftMemory } from "./hooks/useCodingDraftMemory"
import type { CapabilityLevel, FileAttachment } from "./types"
import {
  composerPlaceholder,
  type ComposerChipAction,
} from "./composer/meta-slash"
import { tokens } from "./ui/tokens"
import { chatSurface } from "./utils/chat-surface"
import { PanelBanner, panelBannerBtnStyles } from "./ui/PanelBanner"
import {
  IconBrain,
  IconChevronDown,
  IconSend,
  IconStop,
  IconAttach,
} from "./ui/icons"
import { VoiceMicButton } from "./components/VoiceMicButton"
import { VoiceStatusCapsule } from "./components/VoiceStatusCapsule"
import { VoicePrivacySheet } from "./components/VoicePrivacySheet"
import { POSTPROCESS_BADGE_LABEL } from "./voice/postprocess-badge"
import { capsuleView } from "./voice/capsule-view"
import { collectRunningTools } from "./utils/running-tools"
import {
  composerBusyPlaceholder,
  resolveComposerMode,
} from "./utils/thread-busy"
import {
  IMAGE_ACCEPT,
  checkComposerImageCaps,
  defaultCaption,
  isAllowlistedImageMime,
  visionRailOpen,
} from "./utils/image-compose"
import { planStandaloneImageAnalysis } from "./utils/composer-image-policy"
import { useComposerVoice } from "./hooks/useComposerVoice"
import { useComposerIngest } from "./hooks/useComposerIngest"
import { useComposerMentions } from "./hooks/useComposerMentions"
import { extractHostname, resolveNativeVision } from "./components/vision-reuse-logic"
import { requestProjectThread, ThreadCreateNotSentError } from "./utils/project-request"
import { buildOptimisticUploadBubble, sendComposerUpload, uploadSendFailureOps, uploadSendOutcome } from "./utils/upload-send"
import { newTempUserMessageId } from "../utils/temp-message-id"
import { shouldApplyStreamEvent } from "./hooks/useWebSocket"
import { useScopedRunBusy } from "./hooks/use-scoped-run-busy"
import { FleetWorkerListPortal } from "./components/FleetWorkerList"
import { conversationFontStyle } from "./utils/conversation-font"

// Error Boundary — catches rendering errors to prevent white screen
class ErrorBoundary extends Component<{ children: React.ReactNode }, { error: Error | null }> {
  constructor(props: any) {
    super(props)
    this.state = { error: null }
  }

  static getDerivedStateFromError(error: Error) {
    return { error }
  }

  render() {
    if (this.state.error) {
      return (
        <div style={{
          padding: 20,
          fontFamily: tokens.font,
          fontSize: 13,
          color: tokens.text,
        }}>
          <h3 style={{ color: tokens.danger, marginBottom: 12 }}>界面渲染错误</h3>
          <pre style={{
            background: tokens.bgMuted,
            padding: 12,
            borderRadius: 6,
            fontSize: 11,
            overflow: "auto",
            whiteSpace: "pre-wrap",
            wordBreak: "break-word",
            maxHeight: 300,
          }}>
            {this.state.error.message}
            {"\n\n"}
            {this.state.error.stack}
          </pre>
          <button
            style={{
              marginTop: 12,
              padding: "6px 16px",
              border: `1px solid ${tokens.accent}`,
              borderRadius: 6,
              background: tokens.bgElevated,
              color: tokens.accent,
              cursor: "pointer",
              fontSize: 12,
            }}
            onClick={() => this.setState({ error: null })}
          >
            重试
          </button>
        </div>
      )
    }
    return this.props.children
  }
}

export function App() {
  return (
    <ErrorBoundary>
      <AgentStoreProvider>
        <AppContent />
      </AgentStoreProvider>
    </ErrorBoundary>
  )
}

function AppContent() {
  const { connectionState } = useWebSocket()
  const [tabOpen, setTabOpen] = useState(false)
  const openTab = typeof location !== "undefined" && location.pathname === "/sidepanel.html" ? () => setTabOpen(true) : undefined
  const [craftOpen, setCraftOpen] = useState(false)
  const [nbImporterOpen, setNbImporterOpen] = useState(false)
  const [showLogs, setShowLogs] = useState(false)
  const { state: appState, dispatch } = useAgentStore()
  const reviewer = useRef<CurrentComposer | null>(null)
  const [references, setReferences] = useState(()=>new Map<string,ReferenceDraft>())
  const currentReferences = useRef(references)
  const putReference = useCallback((key:string, value?:ReferenceDraft) => {
    const previous = currentReferences.current
    if (previous.get(key) === value) return
    const next = new Map(previous)
    if (value) next.set(key,value)
    else next.delete(key)
    currentReferences.current = next
    setReferences(next)
  },[])
  const { toasts, showToast, closeToast } = useToastQueue()
  // Full-height Coding Agent Panel (Zed-like shell) — primary /code surface
  const [codingPanelOpen, setCodingPanelOpen] = useState(false)
  const [codingPanelSeed, setCodingPanelSeed] = useState<string | undefined>()
  const closeCodingOnPairingChange = useCallback(() => {
    setCodingPanelOpen(false)
    setCodingPanelSeed(undefined)
  },[])
  useCodingDraftMemory(appState.codingDrafts, dispatch, closeCodingOnPairingChange)

  useEffect(() => {
    const onOpen = (ev: Event) => {
      const detail = (ev as CustomEvent).detail as { seedGoal?: string } | undefined
      setCodingPanelSeed(detail?.seedGoal)
      setCodingPanelOpen(true)
    }
    window.addEventListener("cmspark:open-coding-handoff", onOpen as EventListener)
    return () => window.removeEventListener("cmspark:open-coding-handoff", onOpen as EventListener)
  }, [])

  const activeCodingSession = selectCodingSession(appState)
  const codingPanelThreadRef = useRef(appState.activeThreadId)
  const continuingCoding = !!appState.activeThreadId && appState.codingCreatedThreadId === appState.activeThreadId
  // Background progress never opens the foreground conversation's panel.
  useEffect(() => {
    if (codingPanelThreadRef.current !== appState.activeThreadId) {
      codingPanelThreadRef.current = appState.activeThreadId
      if (!continuingCoding) setCodingPanelOpen(false)
      setCodingPanelSeed(undefined)
      return
    }
    if (activeCodingSession) setCodingPanelOpen(true)
  }, [appState.activeThreadId, activeCodingSession?.sessionId, continuingCoding])

  // Show auto-matched skill toast (#321 PR-3: single queue, no bare setToast)
  useEffect(() => {
    if (appState.autoSkillNames) {
      showToast(`🤖 自动匹配: ${appState.autoSkillNames}`)
      dispatch({ type: "SET_AUTO_SKILLS", names: "" })
    }
  }, [appState.autoSkillNames, showToast, dispatch])

  // Capability level (chat / browser / computer) — StatusRail badge, chips / FocusBand
  const onEscalate = useCallback((msg: string) => {
    showToast(msg)
  }, [showToast])
  // #321 PR-2: pop the active thread into a dialog window (moved from ChatView bar → rail)
  const handlePopout = useCallback(() => {
    const threadId = appState.activeThreadId
    if (!threadId) return
    chrome.runtime.sendMessage({ type: "overlay.shell.open", thread_id: threadId }, (response) => {
      if (chrome.runtime.lastError || response?.ok === false) {
        showToast("无法弹出对话框")
      }
    })
  }, [appState.activeThreadId, showToast])
  useEffect(() => {
    const onToast = (e: Event) => {
      const detail = (e as CustomEvent<string>).detail
      if (typeof detail !== "string" || !detail) return
      showToast(detail)
    }
    window.addEventListener("cmspark:toast", onToast as EventListener)
    return () => window.removeEventListener("cmspark:toast", onToast as EventListener)
  }, [showToast])
  const { level, badgeLabel } = useCapabilityMode(onEscalate)
  const isComputer = level === "computer"

  // P1: auto-open Cockpit when entering L2 (openOrFocus is idempotent)
  useEffect(() => {
    if (!isComputer) return
    chrome.runtime.sendMessage({ type: "cockpit.open" }, () => {
      void chrome.runtime.lastError
    })
  }, [isComputer])

  return (
    <ContextPanelHostProvider capabilityLevel={level} openMeetingWorkspace={openWorkbench}>
    <ReviewComposer.Provider value={reviewer}>
    <ReferenceDrafts.Provider value={{items:references,latest:currentReferences,put:putReference}}>
    <WorkspaceFrame
      level={level}
      top={({ compact, inConversation, onNewThread, onSelectHistory }) => <>
        <style>{globalCSS + workspaceCSS}</style>
        <StatusRail
          compact={compact}
          inConversation={inConversation}
          onNewThread={onNewThread}
          onSelectHistory={onSelectHistory}
          connectionState={connectionState}
          capabilityLevel={level}
          badgeLabel={badgeLabel}
          onOpenTab={openTab}
          onCraft={() => setCraftOpen(true)}
          onToggleLogs={() => setShowLogs(!showLogs)}
          onOpenNotebooklmImporter={() => setNbImporterOpen(true)}
          onToast={showToast}
          onPopout={handlePopout}
          canPopout={!!appState.activeThreadId}
        />
        <FocusBand capabilityLevel={level} />
        <div style={{ position: "relative", height: 0, flexShrink: 0 }}>
          <ToastHost toasts={toasts} onClose={closeToast} />
        </div>
      </>}
      bottom={<>
        <ContextPanelBody />
        <InputArea capabilityLevel={level} />
      </>}
      overlays={<>
        {showLogs && <LogBar onClose={() => setShowLogs(false)} />}
        <SettingsSlideout />
        <ErrorBoundary>
        <CodingAgentPanel
          key={appState.activeThreadId || "no-thread"}
          open={codingPanelOpen && (continuingCoding || codingPanelThreadRef.current === appState.activeThreadId)}
          onClose={() => setCodingPanelOpen(false)}
          workspaceRoot={
            (
              appState.threads.find((t) => t.id === appState.activeThreadId &&
                (t as { workspace_scope?: string }).workspace_scope !== "documents") as
                | { workspace_root?: string | null }
                | undefined
            )?.workspace_root ?? null
          }
          messages={(appState.messages || []) as Array<{ role?: string; content?: string }>}
          pageUrl={(appState as { lastTabUrl?: string }).lastTabUrl || null}
          pageTitle={(appState as { lastTabTitle?: string }).lastTabTitle || null}
          seedGoal={codingPanelSeed}
          threadId={appState.activeThreadId}
          acpEnabled={appState.acpEnabled}
          acpAgents={appState.acpAgents}
          openLocalTerminal={
            (
              appState.config as
                | { coding_handoff?: { open_local_terminal?: boolean } }
                | undefined
            )?.coding_handoff?.open_local_terminal === true
          }
        />
        </ErrorBoundary>
        <McpServerForm />
        {craftOpen && <SkillCraftPanel onClose={() => setCraftOpen(false)} />}
        {nbImporterOpen && <NotebooklmImporterPanel onClose={() => setNbImporterOpen(false)} />}
        {tabOpen && <SelectedTabDialog onClose={() => setTabOpen(false)} />}
        <DisconnectedBanner
          onOpenTab={openTab}
          visible={connectionState === "disconnected"}
          onRetry={() => {
            chrome.runtime.sendMessage({ type: "ws.forceReconnect" }, (reply) => {
              if (chrome.runtime.lastError) {
                showToast("无法联系扩展后台，请重新打开侧栏后重试", "error")
                return
              }
              if (reply?.result === "busy") showToast("正在处理配对或重连，请稍候。", "info")
              else if (reply?.result === "unpaired") showToast("尚未配对，请在桌面端点「配对」。", "warning")
              else if (!reply?.ok) showToast("无法重新连接，请重新打开侧栏后重试。", "error")
              else showToast(reply.connectionState === "connected" ? "已连接桌面端" : "正在重新连接桌面端…", "info")
            })
          }}
        />
      </>}
    >
      <div style={styles.container}>
        <ChatView />
        <FleetWorkerListPortal />
      </div>
    </WorkspaceFrame>
    </ReferenceDrafts.Provider>
    </ReviewComposer.Provider>
    </ContextPanelHostProvider>
  )
}


function InputArea({ capabilityLevel = "chat" }: { capabilityLevel?: CapabilityLevel }) {
  const { state, dispatch } = useAgentStore()
  const reviewer = useContext(ReviewComposer)
  const activeThread = state.threads.find(t => t.id === state.activeThreadId)
  const afterRun = activeThread?.fleet_after_run_id ?? null
  const chatContext = useChatContext(state.activeThreadId, afterRun)
  const [sources] = useState(draftSources)
  const [, refreshSources] = useState(0)
  const { openPanelForce, closePanel, activePanel } = useContextPanelHost()
  const [draftStore, setDraftStore] = useState<DraftStore>(createDraftStore)
  const draftStoreRef = useRef(draftStore)
  /** Fresh active thread for SW upload & synchronous draft callbacks (closure state is stale after switch). */
  const activeThreadIdRef = useRef(state.activeThreadId)
  activeThreadIdRef.current = state.activeThreadId
  const [firstThreadId, setFirstThreadId] = useState<string | null>(null)
  const draftOwner = state.activeThreadId
  const text = draftStore.drafts.get(draftOwner) || ""
  const textRef = useRef(text)
  const draftRevisionRef = useRef(0)
  /** Monotonic user-only draft revision (excludes voice-owned writes & render commits, `R35-P1-02`). */
  const userDraftRevisionRef = useRef(0)
  const lastDraftOwnerRef = useRef<string | null>(draftOwner)
  const lastDraftRun = useRef(afterRun)
  if (lastDraftOwnerRef.current !== draftOwner || lastDraftRun.current !== afterRun) {
    lastDraftRun.current = afterRun
    lastDraftOwnerRef.current = draftOwner
    textRef.current = draftStoreRef.current.drafts.get(draftOwner) || ""
    draftRevisionRef.current += 1
    userDraftRevisionRef.current += 1
  }
  const commitDraftStore = useCallback(
    (
      updater: (previous: DraftStore) => DraftStore,
      options?: { bumpDraftRevision?: boolean; bumpUserRevision?: boolean },
    ) => {
      const next = updater(draftStoreRef.current)
      draftStoreRef.current = next
      textRef.current = next.drafts.get(activeThreadIdRef.current) || ""
      if (options?.bumpDraftRevision !== false) {
        draftRevisionRef.current += 1
      }
      if (options?.bumpUserRevision !== false) {
        userDraftRevisionRef.current += 1
      }
      setDraftStore(next)
      return next
    },
    [],
  )
  const ownerThreadRefs = getDraftThreadRefs(draftStore, draftOwner)
  const setOwnerThreadRefs = useCallback(
    (change: RestorableThreadRef[] | ((previous: RestorableThreadRef[]) => RestorableThreadRef[])) => {
      commitDraftStore(previous => setDraftThreadRefs(previous, draftOwner, change))
    },
    [draftOwner, commitDraftStore],
  )
  // The destination belongs to this draft, even while its address is being edited.
  // Materialising the first conversation moves it along with the draft.
  const [windowDrafts,setWindowDrafts] = useState(()=>new Map<string|null,string|null>())
  const windowSelected = windowDrafts.get(draftOwner) === afterRun
  const pendingWindows = useRef(new Map<string,{thread:string;run:string|null}>())
  function selectWindow(on:boolean) {
    draftRevisionRef.current += 1
    setSuggestion(undefined)
    setWindowDrafts(previous=>{
      const next = new Map(previous)
      if (on) next.set(draftOwner,afterRun)
      else next.delete(draftOwner)
      return next
    })
  }
  const [supportsWindow,setSupportsWindow] = useState(false)
  const [workerSupportsEach,setWorkerSupportsEach] = useState<boolean>()
  useEffect(()=>{
    let live = true
    if (state.connectionState!=="connected") setSupportsWindow(false)
    setWorkerSupportsEach(undefined)
    if (state.connectionState==="connected") void chrome.runtime.sendMessage({ type:"chat.context.support" })
      .then(reply=>{
        if (!live) return
        setSupportsWindow(reply?.taskWindows===true)
        setWorkerSupportsEach(reply?.confirmEach===true)
      }).catch(()=>{ if (live) setWorkerSupportsEach(false) })
    return ()=>{ live=false }
  },[state.connectionState,state.nativeCruise?.confirm_each_v1])
  const [lastSuggestion,setSuggestion] = useState<{thread:string;input:string;revision:number;result:Matches;requestedSite:boolean}>()
  const suggestion = lastSuggestion && lastSuggestion.thread===draftOwner &&
    lastSuggestion.input===text.trim() && lastSuggestion.revision===draftRevisionRef.current
      ? lastSuggestion : undefined
  const referenceDrafts = useContext(ReferenceDrafts)
  const referenceOwner = referenceKey(draftOwner,afterRun)
  const references = referenceDrafts?.items.get(referenceOwner)
  const pendingReferences = useRef(new Map<string,{key:string; draft:ReferenceDraft}>())
  function restoreDraftChoices(id:string) {
    const window = pendingWindows.current.get(id)
    if (window) {
      pendingWindows.current.delete(id)
      setWindowDrafts(previous=>new Map(previous).set(window.thread,window.run))
    }
    const held = pendingReferences.current.get(id)
    if (!held) return
    pendingReferences.current.delete(id)
    // Only the composer's accepted restore may recover these choices. A
    // previous receipt must never authorise a retry or a different delivery.
    referenceDrafts?.put(held.key,{...held.draft,revision:-1})
  }
  useEffect(()=>{
    for (const id of [...pendingReferences.current.keys(),...pendingWindows.current.keys()]) {
      if (!state.pendingChatSends[id] && !state.composerRestores.some(item=>item.id===id)) {
        pendingReferences.current.delete(id)
        pendingWindows.current.delete(id)
      }
    }
  },[state.pendingChatSends,state.composerRestores])
  const [reviewOpen,setReviewOpen] = useState(false)
  useEffect(()=>{setReviewOpen(false)},[referenceOwner])
  useEffect(()=>{
    if (!referenceDrafts) return
    for (const key of referenceDrafts.items.keys()) {
      const [owner] = JSON.parse(key)
      if (!draftStore.drafts.get(owner)?.trim() || (owner===draftOwner && key!==referenceOwner)) {
        referenceDrafts.put(key)
      }
    }
  }, [referenceDrafts,referenceOwner,draftOwner,draftStore])
  const [matchPending,setMatchPending] = useState(false)
  const candidate = supportsWindow && !!state.config.native_approval_policy && canRequestWindow(text)
  const current = refersToCurrentPage(text)
  useEffect(()=>{ setSuggestion(undefined) },[draftOwner,text,afterRun])
  const setText = useCallback((change: string | ((previous: string) => string)) => {
    commitDraftStore(previous => setDraftText(previous, draftOwner, change))
  }, [draftOwner, commitDraftStore])
  const firstThreadRequest = useRef<AbortController | null>(null)
  const [firstThreadError, setFirstThreadError] = useState("")
  useEffect(() => () => firstThreadRequest.current?.abort(), [])
  const firstThreadSaved = firstThreadId !== null && (firstThreadId===draftOwner ||
    state.threads.some(thread => thread.id === firstThreadId && !thread.trashed_at))
  useLayoutEffect(() => {
    if (!firstThreadSaved || firstThreadId === null) return
    const hasExistingDraft = draftStoreRef.current.drafts.has(firstThreadId)
    setWindowDrafts(previous=>{
      if (!previous.has(null)) return previous
      const next = new Map(previous)
      next.delete(null)
      if (!hasExistingDraft) next.set(firstThreadId,null)
      return next
    })
    commitDraftStore(previous => adoptDraftStore(previous, firstThreadId), {
      bumpDraftRevision: false,
      bumpUserRevision: false,
    })
    setFirstThreadId(null)
    setFirstThreadError("")
  }, [firstThreadId, firstThreadSaved, commitDraftStore])

  useEffect(() => {
    const restores = state.composerRestores
    if (!restores.length) return
    const preview = applyQueuedRestores(draftStoreRef.current, restores, activeThreadIdRef.current)
    if (!preview.appliedIds.length && !preview.conflictedIds.length) return
    if (preview.appliedIds.length) {
      // Advance the foreground draft revision ONLY when the active thread's own
      // draft was restored; background thread restores must not invalidate an
      // unchanged foreground draft's pending auto-send (`R27-P2-06`).
      const bumpForeground = shouldBumpForegroundRevisionForRestores(preview.appliedOwners, activeThreadIdRef.current)
      if (bumpForeground) {
        setSuggestion(undefined)
      }
      commitDraftStore(
        previous => applyQueuedRestores(previous, restores, activeThreadIdRef.current).store,
        { bumpDraftRevision: bumpForeground, bumpUserRevision: bumpForeground },
      )
      preview.appliedIds.forEach(restoreDraftChoices)
    }
    dispatch({
      type: "SETTLE_COMPOSER_RESTORES",
      appliedIds: preview.appliedIds,
      conflictedIds: preview.conflictedIds,
    })
  }, [state.composerRestores, commitDraftStore])
  const [composeOpen, setComposeOpen] = useState(false)
  const textareaRef = useRef<HTMLTextAreaElement>(null)
  const sendingRef = useRef(false)
  /** Active per-thread multipart upload abort controllers (`R35-P2-01`, `R36-P2-01`, `R37-P2-02`). */
  const uploadAbortControllersRef = useRef<
    Map<string, { controller: AbortController; uploadId: string; clientMessageId: string }>
  >(new Map())
  const draftPurgeSeenRef = useRef<Record<string, number>>({
    ...(state.composerDraftPurgeByThread ?? {}),
  })
  useEffect(() => {
    const res = reconcileDraftPurges(
      draftStoreRef.current,
      draftPurgeSeenRef.current,
      state.composerDraftPurgeByThread,
    )
    draftPurgeSeenRef.current = res.seenPurgeSeq
    if (res.purgedIds.length === 0) return
    setWindowDrafts(previous=>{
      const next = new Map(previous)
      for (const id of res.purgedIds) next.delete(id)
      return next
    })
    const bumpForeground =
      activeThreadIdRef.current != null && res.purgedIds.includes(activeThreadIdRef.current)
    if (bumpForeground) {
      setSuggestion(undefined)
    }
    commitDraftStore(() => res.store, {
      bumpDraftRevision: bumpForeground,
      bumpUserRevision: bumpForeground,
    })
    for (const tid of res.purgedIds) {
      const activeUpload = uploadAbortControllersRef.current.get(tid)
      if (activeUpload) {
        uploadAbortControllersRef.current.delete(tid)
        activeUpload.controller.abort()
      }
    }
  }, [state.composerDraftPurgeByThread, commitDraftStore])
  useEffect(() => {
    const onAbortThreadUpload = (e: Event) => {
      const detail = (
        e as CustomEvent<{ threadId?: string; uploadId?: string; requestId?: string }>
      ).detail
      const tid = detail?.threadId
      if (!tid) return
      const active = uploadAbortControllersRef.current.get(tid)
      if (!active) return
      // Targeted rejection (`file.upload_error`) aborts ONLY the matching upload;
      // untargeted `chat.aborted` aborts the thread's active upload (`R37-P2-02`).
      const targeted = Boolean(detail?.uploadId || detail?.requestId)
      if (targeted) {
        const matches =
          (detail?.uploadId && active.uploadId === detail.uploadId) ||
          (detail?.requestId && active.clientMessageId === detail.requestId)
        if (!matches) return
      }
      active.controller.abort()
      uploadAbortControllersRef.current.delete(tid)
    }
    window.addEventListener("cmspark:abort-thread-upload", onAbortThreadUpload as EventListener)
    return () => {
      window.removeEventListener("cmspark:abort-thread-upload", onAbortThreadUpload as EventListener)
      for (const active of uploadAbortControllersRef.current.values()) {
        active.controller.abort()
      }
      uploadAbortControllersRef.current.clear()
    }
  }, [])
  const isComputer = capabilityLevel === "computer"

  const openCompose = useCallback(() => {
    // Landfill: only one secondary surface (drawer | Host | settings)
    closePanel()
    dispatch({ type: "SET_SETTINGS_OPEN", open: false })
    setComposeOpen(true)
  }, [closePanel, dispatch])

  const closeCompose = useCallback(() => {
    setComposeOpen(false)
  }, [])

  const handleChipAction = useCallback(
    (action: ComposerChipAction) => {
      if (action.kind === "compose") {
        openCompose()
        return
      }
      if (action.kind === "cockpit") {
        setComposeOpen(false)
        chrome.runtime.sendMessage({ type: "cockpit.open" }, () => {
          void chrome.runtime.lastError
        })
        return
      }
      // panel
      setComposeOpen(false)
      dispatch({ type: "SET_SETTINGS_OPEN", open: false })
      openPanelForce(action.panelId)
    },
    [openCompose, openPanelForce, dispatch],
  )

  // Host open → dismiss 装配 (landfill)
  useEffect(() => {
    if (activePanel) setComposeOpen(false)
  }, [activePanel])
  // R4: empty-state suggestion chips & private handoffs (e.g. meeting minutes) fill the composer
  useEffect(() => {
    const onFill = (e: Event) => {
      const detail = (
        e as CustomEvent<{ text?: string; privateMaterial?: boolean; sourceTaints?: number }>
      ).detail
      if (!detail?.text) return
      const owner = activeThreadIdRef.current
      commitDraftStore(previous => fillDraftFromEvent(previous, owner, detail))
      requestAnimationFrame(() => {
        const el = textareaRef.current
        if (!el) return
        el.focus()
        const len = detail.text!.length
        el.setSelectionRange(len, len)
      })
    }
    window.addEventListener("cmspark:fill-composer", onFill as EventListener)
    return () => window.removeEventListener("cmspark:fill-composer", onFill as EventListener)
  }, [])

  // Empty state / external: open 装配 drawer
  useEffect(() => {
    const onOpen = () => openCompose()
    window.addEventListener("cmspark:open-compose", onOpen)
    return () => window.removeEventListener("cmspark:open-compose", onOpen)
  }, [openCompose])

  // Optional Cmd/Ctrl+K → 装配 (§6.2)
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (!(e.metaKey || e.ctrlKey) || (e.key !== "k" && e.key !== "K")) return
      const tag = (e.target as HTMLElement | null)?.tagName
      // Allow even from textarea — primary IA entry
      if (tag === "INPUT" && (e.target as HTMLInputElement).type === "password") return
      e.preventDefault()
      openCompose()
    }
    window.addEventListener("keydown", onKey)
    return () => window.removeEventListener("keydown", onKey)
  }, [openCompose])
  const isStreaming = !!state.streamingContent
  // D12′ must-fix: hard-gate Panel send while computer task is active (running/paused)
  const taskActive =
    isComputer &&
    !!state.computerTask &&
    (state.computerTask.status === "running" || state.computerTask.status === "paused")
  const runningTools = collectRunningTools(state.messages)
  // #321 PR-2: single scoped run-busy derivation (shared with FocusBand).
  const scopedRunBusy = useScopedRunBusy()
  const threadBusy = scopedRunBusy.threadBusy
  const lockCount = scopedRunBusy.lockCount
  const runBusy = scopedRunBusy.runBusy
  const composerMode = resolveComposerMode({ taskActive, threadBusy, runBusy })
  const isWorker = activeThread?.agent_role === "worker"
  const needsThread = !state.activeThreadId
  const needsConnection = state.connectionState !== "connected"
  const showStop = threadBusy || isStreaming

  const {
    slashVisible, setSlashVisible, slashQuery,
    atVisible, setAtVisible, atQuery,
    threadRefs, setThreadRefs, slashSkills,
    handleChange, handleAtSelect, handleSlashSelect, dismissThreadRef,
  } = useComposerMentions({
    text,
    setText,
    textareaRef,
    openCompose,
    setComposeOpen,
    threadRefs: ownerThreadRefs,
    setThreadRefs: setOwnerThreadRefs,
    onInsertThreadRef: (newText, choice) => {
      sources.select([choice], afterRun)
      const prov = deriveThreadTitleProvenance(choice)
      commitDraftStore(previous =>
        setDraftText(previous, draftOwner, newText, {
          privateMaterial: prov.privateMaterial,
          sourceTaints: prov.sourceTaints,
        }),
      )
    },
  })

  const getDraftProvenance = useCallback(() => {
    const owner = activeThreadIdRef.current
    const store = draftStoreRef.current
    const refs = getDraftThreadRefs(store, owner)
    return {
      owner,
      provenance: {
        ...(store.privateDrafts.has(owner) ? { privateMaterial: true } : {}),
        ...(store.draftTaints.get(owner) !== undefined ? { sourceTaints: store.draftTaints.get(owner) } : {}),
        ...(refs.length > 0 ? { threadRefs: [...refs] } : {}),
      },
    }
  }, [])

  const getDraftRevision = useCallback(() => userDraftRevisionRef.current, [])

  const applyDraftWithProvenance = useCallback(
    (
      nextText: string,
      provenance: { privateMaterial?: boolean; sourceTaints?: number; threadRefs?: RestorableThreadRef[] },
      expectedOwner?: string | null,
    ) => {
      const owner = activeThreadIdRef.current
      if (expectedOwner !== undefined && owner !== expectedOwner) return
      // Voice-owned draft write: synchronize `draftStoreRef` + `textRef` atomically
      // and bump `draftRevisionRef` (invalidating stale auto-send/match_context),
      // while leaving `userDraftRevisionRef` untouched so batched voice writes never
      // false-trigger user-edit / dirty-refine checks (`R35-P1-02`).
      commitDraftStore(
        previous =>
          setDraftText(previous, owner, nextText, {
            privateMaterial: provenance.privateMaterial === true,
            sourceTaints: provenance.sourceTaints,
            // Never resurrect dismissed `threadRefs` during dictation/refine/restore (`R34-P1-03`).
          }),
        { bumpDraftRevision: true, bumpUserRevision: false },
      )
    },
    [commitDraftStore],
  )

  const retractOwnerDraft = useCallback(
    (
      owner: string | null,
      baseText: string,
      expectedCurrent: string,
      provenance: { privateMaterial?: boolean; sourceTaints?: number } | null,
    ) => {
      // Retract unfinalized speculative voice text from the original thread's DraftStore
      // bucket ONLY when that bucket still holds our exact written text (`R37-P1-03`).
      const isForeground = owner === activeThreadIdRef.current
      commitDraftStore(
        (previous) => {
          const cur = previous.drafts.get(owner) ?? ""
          if (cur !== expectedCurrent) return previous
          return setDraftText(previous, owner, baseText, {
            privateMaterial: provenance?.privateMaterial === true,
            sourceTaints: provenance?.sourceTaints,
          })
        },
        { bumpDraftRevision: isForeground, bumpUserRevision: false },
      )
    },
    [commitDraftStore],
  )

  const {
    voice, voiceLevel, pttLocked, voiceCapsuleHint, postprocessedBadge,
    voicePrivacyOpen, setVoicePrivacyOpen, voicePrivacyKind,
    engineSwitchNote, setEngineSwitchNote, sttEngine, showVoiceMic,
    voiceMicDisabled, voiceMicTitle, voiceMicTimerLabel, voiceMicLiveStatus,
    voiceMicAriaLabel, externalRecording, cancelVoiceRecording,
    voiceBannerCta, handleSwitchBrowserEngine, handleOpenVoiceSettings,
  } = useComposerVoice({
    textRef, setText, getDraftProvenance, applyDraftWithProvenance, retractOwnerDraft, getDraftRevision,
    textareaRef, threadBusy, needsThread, isWorker,
    closePanel, setComposeOpen,
  })

  const overlayStandby = state.overlayStandby

  const ingestBlocked =
    needsThread ||
    needsConnection ||
    threadBusy ||
    composerMode === "l2_task" ||
    voice.liveOverlay !== null ||
    voice.listening ||
    !!overlayStandby

  const {
    selectedFiles, selectedFilesRef, fileError, setFileError,
    destAck, setDestAck, destAckRef, dragOver, fileInputRef,
    handleFileSelect, handleComposerPaste, handleComposerDragOver,
    handleComposerDragEnter, handleComposerDragLeave, handleComposerDrop,
    removeFile, markUploadDispatched, gestureSendRef,
  } = useComposerIngest({ ingestBlocked, textRef, draftRevisionRef, onRead: files => sources.select(files, afterRun) })
  const reviewSources = sources.needsReview([...selectedFiles, ...threadRefs], afterRun)

  // Text chat and the local model used for image preflight can be different.
  const surface = chatSurface(state, activeThread?.config_override)
  const canUseTaskWindow = surface.mode === "local" ||
    (surface.mode === "remote" && state.nativeChat?.browser_interaction === true)
  const windowMode = {
    supported:supportsWindow && !!state.config.native_approval_policy && !needsConnection,
    canUseTaskWindow, regular:!isWorker && activeThread?.execution_policy!=="plan_readonly",
    busy:threadBusy || taskActive || runBusy, files:selectedFiles.length>0,
  }
  const offerWindow = windowMode.supported && canUseTaskWindow && windowMode.regular && !windowMode.busy && !windowMode.files
  const windowIssue = windowSelected ? taskWindowIssue(windowMode,text) : undefined
  const hasContent = text.trim().length > 0 || selectedFiles.length > 0
  // Disable send while dictating — mid-listen send would ship base snapshot only
  const canSend =
    composerMode !== "l2_task" &&
    hasContent && !reviewSources && !windowIssue &&
    state.connectionState === "connected" &&
    !voice.listening &&
    !overlayStandby

  const effectiveModel =
    (activeThread?.config_override?.model_name || "").trim() ||
    state.config.model_name
  const permissionHint = useRef<HTMLDivElement>(null)
  const pageGate = !windowSelected && state.config.native_approval_policy && !needsConnection && state.activeThreadId &&
    !isWorker && !taskActive && !threadBusy && !selectedFiles.length && !matchPending
    ? currentPagePermission(state.nativeCruise,surface.mode,text,workerSupportsEach) : undefined
  const pagePermission = typeof pageGate === "object" ? pageGate : undefined
  const modelLabel = surface.mode === "legacy" ? effectiveModel || "选择模型" : surface.label
  const modelDetail = "detail" in surface ? surface.detail : modelLabel
  const effectiveLlmBase =
    (typeof activeThread?.config_override?.base_url === "string" &&
      activeThread.config_override.base_url.trim()) ||
    state.config.base_url
  const useNativeVision = resolveNativeVision({
    modelName: effectiveModel,
    baseUrl: effectiveLlmBase,
    mode: state.config.native_vision,
    // Probe bit is keyed {url,model} (companion config.test echo), so preflight,
    // destHost and the dest-ack route exactly like the companion probe cache.
    // Never pass the unkeyed session flag — it would treat any later model as
    // native after one test.
  })
  const destHost = extractHostname(
    useNativeVision ? effectiveLlmBase : state.config.vision_base_url,
  )
  const getPlaceholder = () => {
    if (overlayStandby) return overlayStandby.label
    if (needsConnection) return "等待连接桌面端…"
    if (needsThread) return "输入第一条消息…"
    if (voice.processing) {
      if (sttEngine === "local") return "正在本机识别…"
      return sttEngine === "external" ? "正在等待外部转写…" : "正在识别…"
    }
    if (voice.listening) {
      const localNearRt =
        sttEngine === "local" &&
        state.voiceDictationMode === "continuous" &&
        state.voiceRealtimeStreaming !== false
      if (sttEngine === "local") {
        return localNearRt ? "正在听…约 8 秒出第一段字" : "正在听…结束后出字"
      }
      return "正在听…"
    }
    if (voice.refining) return "正在纠错…"
    if (composerMode === "run_busy" && scopedRunBusy.intentOnly) return "请说明要执行的步骤，或继续提问…"
    const busyPh = composerBusyPlaceholder(composerMode, {
      lockCount,
      isWorker,
      roleLabel: activeThread?.worker_role_label || activeThread?.alias || undefined,
    })
    if (busyPh) return busyPh
    return composerPlaceholder(capabilityLevel)
  }
  const handleKeyDown = (e: React.KeyboardEvent<HTMLTextAreaElement>) => {
    if (e.nativeEvent.isComposing || e.nativeEvent.keyCode === 229) return
    // If popover is open and navigating/selecting, let the popover handle it
    // Dual-review B3: gate @ popover the same way as / (parity)
    if (
      (slashVisible || atVisible) &&
      ["ArrowDown", "ArrowUp", "Escape", "Enter"].includes(e.key)
    ) {
      return
    }

    const shortcut = state.sendShortcut || "Enter"
    let shouldSend = false

    if (shortcut === "Enter") {
      shouldSend = e.key === "Enter" && !e.shiftKey && !e.metaKey && !e.ctrlKey
    } else if (shortcut === "Cmd+Enter") {
      // Strict: Cmd (metaKey) only — Ctrl+Enter must NOT trigger when user chose Cmd+Enter.
      // Cross-platform: on Windows/Linux keyboards without a meta key this shortcut is a no-op;
      // users on those platforms should pick Ctrl+Enter instead.
      shouldSend = e.key === "Enter" && e.metaKey && !e.ctrlKey
    } else if (shortcut === "Ctrl+Enter") {
      shouldSend = e.key === "Enter" && e.ctrlKey && !e.metaKey
    }

    if (threadBusy && e.key === "Enter" && e.shiftKey && !e.metaKey && !e.ctrlKey && canSend) {
      e.preventDefault()
      handleSend(undefined, { enqueue: true })
      return
    }

    if (shouldSend && canSend) {
      e.preventDefault()
      handleSend()
    }
  }

  async function startFirstThread() {
    if (firstThreadRequest.current || state.activeThreadId || needsConnection || overlayStandby) return
    if (firstThreadId) {
      if (firstThreadError) chrome.runtime.sendMessage({ type: "thread.list" })
      return
    }
    const request = new AbortController()
    const id = crypto.randomUUID()
    firstThreadRequest.current = request
    setFirstThreadId(id)
    setFirstThreadError("")
    try {
      await requestProjectThread(request.signal, undefined, { alias: "", id })
    } catch (error) {
      if (request.signal.aborted) return
      if (error instanceof ThreadCreateNotSentError) {
        setFirstThreadId(null)
        setFirstThreadError("创建请求未发送，输入已保留，可以重试。")
      } else {
        setFirstThreadError("新对话尚未确认创建，输入已保留。")
      }
    } finally {
      if (firstThreadRequest.current === request) firstThreadRequest.current = null
    }
  }

  const handleSend = (overrideFiles?: FileAttachment[], opts?: { enqueue?: boolean;review?: Review; siteReview?:string; textOnly?:boolean }) => {
    const files = Array.isArray(overrideFiles) ? overrideFiles : selectedFilesRef.current
    const trimmed = textRef.current.trim()
    // File gestures, secondary sends and deferred reviews also enter here.
    // Never downgrade an explicit window choice to a normal chat or a current-tab action.
    if (windowSelected && (windowIssue || !canRequestWindow(trimmed) || files.length ||
        opts?.enqueue || opts?.textOnly || activeThreadIdRef.current!==draftOwner)) return
    const sendAllowed =
      composerMode !== "l2_task" &&
      state.connectionState === "connected" &&
      !voice.listening &&
      !state.overlayStandby
    if (!sendAllowed || sendingRef.current || sources.needsReview([...files, ...threadRefs], afterRun)) return
    if (!trimmed && files.length === 0) return
    if (!state.activeThreadId) { void startFirstThread(); return }
    if (references && !opts?.review && !opts?.siteReview) {
      setReviewOpen(true)
      if (files.length || threadRefs.length) setFileError("仅本次引用需单独发送。请移除附件和会话引用，或清除本次选择。")
      return
    }
    if (opts?.textOnly && (!pagePermission || files.length || activeThreadIdRef.current !== state.activeThreadId || text.trim() !== trimmed)) return
    if (pageGate && !files.length && !opts?.textOnly) {
      permissionHint.current?.focus()
      return
    }
    if (!opts?.textOnly && state.config.native_approval_policy && supportsWindow && (current || candidate) && chatContext?.include_page!==false &&
        chatContext?.automatic_knowledge!==false && !chatContext?.knowledge_ids && !chatContext?.skill_ids &&
        !opts?.review && !opts?.siteReview && !opts?.enqueue && !threadBusy && !files.length &&
        !threadRefs.length && !isWorker && !taskActive && reviewer?.current &&
        reviewer.current.thread===state.activeThreadId && reviewer.current.text===trimmed) {
      const matchRevision = draftRevisionRef.current
      if (suggestion?.thread===state.activeThreadId && suggestion.input===trimmed && suggestion.revision===matchRevision) return
      const thread = state.activeThreadId
      setMatchPending(true)
      sendingRef.current = true
      void matchComposerContext({type:"knowledge.match_context",thread_id:thread,message:trimmed,
        ...(afterRun && { fleet_after_run_id: afterRun }),
        include_page:current,requested_site:!current && candidate,user_gesture:true}).catch(()=>undefined).then(reply=>{
          setMatchPending(false)
          sendingRef.current = false
          if (!shouldAcceptMatchContextReply({
            matchRevision,
            currentRevision: draftRevisionRef.current,
            expectedThread: thread,
            reviewerThread: reviewer.current?.thread,
            expectedText: trimmed,
            reviewerText: reviewer.current?.text,
          })) return
          if (!reply?.native || !Array.isArray(reply.choices) || !reply.token) {
            const reasons: Record<string,string> = {
              panel:"未能确认当前侧栏，请重新打开侧栏。",
              busy:"请等当前任务完成，或切回主对话后重试。",
              storage:"桌面暂时无法读取本机资料，请稍后重试。",
              timeout:"桌面没有及时响应，请检查连接后重试。",
              declined:"桌面无法匹配资料，请核对当前模型与对话。",
              mismatch:"对话或连接已变化，请回到原对话重试。",
            }
            const reason = reply && Object.hasOwn(reasons,reply.reason) ? reasons[reply.reason]
              : reply?.ok===false ? "连接或选择已变化，请重试。" : "未收到插件后台的回复，请重新打开侧栏。"
            setFileError("输入已保留。" + reason)
            return
          }
          if (reply.choices.length) setSuggestion({thread,input:trimmed,revision:matchRevision,result:reply,requestedSite:!current && candidate})
          else reviewer.current.submit(undefined,reply.token)
        })
      return
    }
    if (threadBusy) {
      if (files.length > 0) return
      sendingRef.current = true
      try {
        voice.clearRawSnapshot()
        const sentThread = state.activeThreadId
        const restoreId = newTempUserMessageId(sentThread)
        const privateMaterial = draftStoreRef.current.privateDrafts.has(sentThread)
        const sourceTaints = draftStoreRef.current.draftTaints.get(sentThread)
        const sentThreadRefs = threadRefs.length ? [...threadRefs] : undefined
        const sentContextRefs = sentThreadRefs?.map((r) => ({
          type: "thread" as const,
          id: r.id,
          mode: "summary_card" as const,
          title: r.title,
        }))
        const effectivePrivate = privateMaterial || !!sentThreadRefs?.length
        dispatch({
          type: "SET_PENDING_CHAT_SEND",
          send: {
            id: restoreId,
            threadId: sentThread || "",
            text: trimmed,
            ...(privateMaterial ? { privateMaterial: true } : {}),
            ...(sourceTaints !== undefined ? { sourceTaints } : {}),
            ...(sentThreadRefs ? { threadRefs: sentThreadRefs } : {}),
          },
        })
        const pending = chrome.runtime.sendMessage({
          type: "chat.send",
          threadId: sentThread,
          ...(afterRun && { fleet_after_run_id: afterRun }),
          clientMessageId: restoreId,
          message: trimmed,
          ...(effectivePrivate ? { private_material: true } : {}),
          ...(sourceTaints !== undefined ? { source_taints: sourceTaints } : {}),
          ...(sentContextRefs?.length ? { context_refs: sentContextRefs } : {}),
          ...(opts?.enqueue ? { enqueue: true, chat_context: chatContext } : { steer: true }),
        })
        // Fence pending async attachment reads across steer/enqueue text submissions (`R25-P1-02`).
        markUploadDispatched(sentThread)
        commitDraftStore(previous => setDraftText(previous, sentThread, "", { clearPrivate: true }))
        void pending.catch(() => undefined).then((reply) => {
          if (reply?.ok) return
          if (reply?.ok === false) {
            // Queue restore BEFORE clearing the pending record, gated on `requirePending`,
            // so a late rejection after permanent thread deletion cannot resurrect purged
            // private captions (`R57-P1-11`).
            dispatch({
              type: "QUEUE_COMPOSER_RESTORE",
              requirePending: true,
              restore: {
                id: restoreId,
                threadId: sentThread || "",
                text: trimmed,
                ...(privateMaterial ? { privateMaterial: true } : {}),
                ...(sourceTaints !== undefined ? { sourceTaints } : {}),
                ...(sentThreadRefs ? { threadRefs: sentThreadRefs } : {}),
              },
            })
            dispatch({ type: "CLEAR_PENDING_CHAT_SEND", id: restoreId })
          } else {
            // Indeterminate steer/enqueue delivery (`sendMessage` rejected without WS disconnect):
            // mark reconcilable on next authoritative idle history without auto-resending (`R41-P1-06`).
            dispatch({ type: "MARK_PENDING_CHAT_SEND_INDETERMINATE", id: restoreId })
          }
          if (activeThreadIdRef.current !== sentThread) return
          if (reply?.aborted !== true) {
            setFileError(
              reply?.ok === false
                ? reply.error || "未发送，已恢复草稿，请确认桌面连接。"
                : "发送结果未知，请先核对对话记录。",
            )
          }
        })
        // New user turn: the previous compaction notice is no longer latest.
        if (state.activeThreadId) {
          dispatch({ type: "CLEAR_CONTEXT_COMPACTED", threadId: state.activeThreadId })
        }
      } finally {
        sendingRef.current = false
      }
      return
    }
    // Defense in depth: never dual-conduct while L2 task is active
    if (
      isComputer &&
      state.computerTask &&
      (state.computerTask.status === "running" || state.computerTask.status === "paused")
    ) {
      return
    }

    const imageFiles = files.filter((f) => isAllowlistedImageMime(f.type))
    const docFiles = files.filter((f) => !isAllowlistedImageMime(f.type))
    if (imageFiles.length > 0) {
      const capErr = checkComposerImageCaps(imageFiles)
      if (capErr) {
        setFileError(capErr)
        return
      }
      const useNative = resolveNativeVision({
        modelName: effectiveModel,
        baseUrl: effectiveLlmBase,
        mode: state.config.native_vision,
      })
      const plan = planStandaloneImageAnalysis({
        imageCount: imageFiles.length, useNative, visionRailOn: visionRailOpen(state.config),
      })
      if (plan.error) {
        setFileError(plan.error)
        return
      }
      if (useNative) {
        const host = extractHostname(effectiveLlmBase)
        const ackKey = `cmspark.imageDestAck.${host}`
        if (!destAckRef.current[ackKey]) {
          setDestAck(`图片将发送至 ${host}`)
          const iso = new Date().toISOString()
          destAckRef.current[ackKey] = iso
          try {
            chrome.storage.local.set({ [ackKey]: iso })
          } catch {
            /* ignore */
          }
        }
      }
    }

    sendingRef.current = true
    // New user turn: the previous compaction notice is no longer latest.
    // (after all preflight early-returns, so a blocked send keeps the banner)
    if (state.activeThreadId) {
      dispatch({ type: "CLEAR_CONTEXT_COMPACTED", threadId: state.activeThreadId })
    }
    try {
      // Parse slash command to auto-activate skill
      const slashMatch = trimmed.match(/^\/(\S+)/)
      let skillIds = state.activeSkillIds
      if (slashMatch) {
        const cmdName = slashMatch[1]
        const matchedSkill = state.skills.find(
          s => s.name.toLowerCase() === cmdName.toLowerCase()
        )
        if (matchedSkill && !skillIds.includes(matchedSkill.name)) {
          skillIds = [...skillIds, matchedSkill.name]
        }
      }

      // File upload path
      if (files.length > 0) {
        const userMessage = defaultCaption({
          images: imageFiles.length,
          docs: docFiles.length,
          userText: trimmed,
        })
        const uploadThreadId = state.activeThreadId
        const uploadPrivateMaterial = draftStoreRef.current.privateDrafts.has(uploadThreadId)
        const uploadSourceTaints = draftStoreRef.current.draftTaints.get(uploadThreadId)
        commitDraftStore(previous => setDraftText(previous, uploadThreadId, "", { clearPrivate: true }))
        const panelDiag = {
          thread_id: uploadThreadId,
          connection: state.connectionState,
          isProcessing: state.isProcessing,
          mapBusy: !!(uploadThreadId && state.threadBusyById[uploadThreadId]),
          file_count: files.length,
          files: files.map((f) => ({
            name: f.name,
            type: f.type,
            size: f.size,
            content_b64_len: f.content?.length ?? 0,
          })),
        }
        // Local + companion-forwarded via SW (background listens and logToCompanion).
        console.info("[cmspark] file.upload panel_dispatch", panelDiag)
        try {
          chrome.runtime.sendMessage({
            type: "diag.file_upload",
            phase: "panel_dispatch",
            ...panelDiag,
          })
        } catch {
          /* ignore */
        }

        const uploadThreadRefs = threadRefs.length ? [...threadRefs] : undefined
        const effectiveUploadPrivate = uploadPrivateMaterial || !!uploadThreadRefs?.length
        // Optimistic bubble (F2): a new companion's chat.user echo adopts it via
        // client_message_id; an old companion (no echo) simply keeps it — the
        // upload turn never vanishes from the transcript. Copy exact draft provenance
        // so editing/regenerating NEVER downgrades source_taints (e.g. 17 -> 4, `R52-P0-04`).
        const { clientMessageId, message: uploadBubble } = buildOptimisticUploadBubble({
          threadId: uploadThreadId!,
          userMessage,
          fileNames: files.map((f) => f.name),
          privateMaterial: effectiveUploadPrivate,
          sourceTaints: uploadSourceTaints,
        })
        dispatch({ type: "ADD_MESSAGE", message: uploadBubble })
        dispatch({ type: "SET_PROCESSING", isProcessing: true })
        if (uploadThreadId) {
          dispatch({ type: "SET_THREAD_BUSY", threadId: uploadThreadId, busy: true })
        }
        voice.clearRawSnapshot()
        const uploadId = crypto.randomUUID()
        const uploadContextRefs = uploadThreadRefs?.map((r) => ({
          type: "thread" as const,
          id: r.id,
          mode: "summary_card" as const,
          title: r.title,
        }))
        // Fence any concurrent async FileReader started before this send so a late
        // file cannot land in this bucket and then be wiped by this upload's ack (`R19-P2-02`).
        markUploadDispatched(uploadThreadId)
        dispatch({
          type: "SET_PENDING_UPLOAD",
          threadId: uploadThreadId!,
          messageId: clientMessageId,
          uploadId,
          composerText: userMessage,
          ...(uploadPrivateMaterial ? { privateMaterial: true } : {}),
          ...(uploadSourceTaints !== undefined ? { sourceTaints: uploadSourceTaints } : {}),
          ...(uploadThreadRefs ? { threadRefs: uploadThreadRefs } : {}),
        })

        const onUploadResponse = (response: unknown, swErr?: string) => {
            // Companion down / SW failed — free the busy UI (file.upload_error path
            // only covers companion-side parse failures after WS delivers).
            console.info("[cmspark] file.upload panel_response", {
              thread_id: uploadThreadId,
              swErr: swErr || null,
              response,
            })
            try {
              chrome.runtime.sendMessage({
                type: "diag.file_upload",
                phase: "panel_response",
                thread_id: uploadThreadId,
                sw_error: swErr || null,
                ok: !!(response as { ok?: boolean } | undefined)?.ok,
                diag: (response as { diag?: unknown } | undefined)?.diag || null,
              })
            } catch {
              /* ignore */
            }
            if ((response as { aborted?: boolean } | undefined)?.aborted === true) {
              // User or cross-view `chat.aborted` cancelled unsent multipart transmission
              // (`R35-P2-01`, `R36-P1-06`, `R36-P2-01`): settle atomically so independent
              // busy owners (e.g. an active model run or tracked upload A) are NEVER cleared.
              dispatch({
                type: "SETTLE_UPLOAD_TRANSPORT",
                threadId: uploadThreadId || "",
                messageId: clientMessageId,
                uploadId,
                retractMessage: true,
                ...(userMessage
                  ? {
                      restore: {
                        id: clientMessageId,
                        threadId: uploadThreadId || "",
                        text: userMessage,
                        ...(uploadPrivateMaterial ? { privateMaterial: true } : {}),
                        ...(uploadSourceTaints !== undefined ? { sourceTaints: uploadSourceTaints } : {}),
                        ...(uploadThreadRefs ? { threadRefs: uploadThreadRefs } : {}),
                      },
                    }
                  : {}),
              })
              return
            }
            const sendOutcome = uploadSendOutcome(swErr, response)
            if (sendOutcome !== "ok") {
              // F2 failure retract + atomic busy derivation (`R36-P1-06`, `R36-P2-02`):
              // never override independent active model or tracked upload busy owners,
              // and remember refused upload IDs if callback races ahead of `file.upload_error`.
              const ops = uploadSendFailureOps({
                clientMessageId,
                uploadThreadId: uploadThreadId || "",
                sendOutcome,
                swErr,
                applyToActivePanel: shouldApplyStreamEvent(uploadThreadId, activeThreadIdRef.current),
                composerText: userMessage,
              })
              const restoreOp = ops.find((o): o is Extract<typeof o, { op: "restore_composer" }> => o.op === "restore_composer")
              const errOp = ops.find((o): o is Extract<typeof o, { op: "error_bubble" }> => o.op === "error_bubble")
              const bgOp = ops.find((o): o is Extract<typeof o, { op: "background_error_notice" }> => o.op === "background_error_notice")
              dispatch({
                type: "SETTLE_UPLOAD_TRANSPORT",
                threadId: uploadThreadId || "",
                messageId: clientMessageId,
                uploadId,
                retractMessage: ops.some(o => o.op === "retract"),
                rememberRefused: sendOutcome === "refused",
                ...(restoreOp
                  ? {
                      restore: {
                        id: clientMessageId,
                        threadId: uploadThreadId || "",
                        text: restoreOp.text,
                        ...(uploadPrivateMaterial ? { privateMaterial: true } : {}),
                        ...(uploadSourceTaints !== undefined ? { sourceTaints: uploadSourceTaints } : {}),
                        ...(uploadThreadRefs ? { threadRefs: uploadThreadRefs } : {}),
                      },
                    }
                  : {}),
                ...(errOp
                  ? {
                      errorNotice: {
                        id: `${uploadThreadId || "file"}_send_err_${Date.now()}`,
                        thread_id: uploadThreadId || "",
                        role: "assistant",
                        content: errOp.content,
                        local_only: true,
                        created_at: new Date().toISOString(),
                      },
                    }
                  : {}),
                ...(bgOp
                  ? {
                      backgroundNotice: {
                        id: `${bgOp.threadId}_send_err_${Date.now()}`,
                        thread_id: bgOp.threadId,
                        role: "assistant",
                        content: bgOp.content,
                        local_only: true,
                        created_at: new Date().toISOString(),
                      },
                    }
                  : {}),
              })
            }
        }
        const uploadController = new AbortController()
        const uploadEntry = { controller: uploadController, uploadId, clientMessageId }
        if (uploadThreadId) {
          uploadAbortControllersRef.current.get(uploadThreadId)?.controller.abort()
          uploadAbortControllersRef.current.set(uploadThreadId, uploadEntry)
        }
        void sendComposerUpload(
          {
            type: "file.upload",
            threadId: uploadThreadId!,
            ...(afterRun && { fleet_after_run_id: afterRun }),
            message: userMessage,
            files,
            skillIds,
            clientMessageId,
            uploadId,
            chat_context: chatContext,
            ...(effectiveUploadPrivate ? { private_material: true } : {}),
            ...(uploadSourceTaints !== undefined ? { source_taints: uploadSourceTaints } : {}),
            ...(uploadContextRefs?.length ? { context_refs: uploadContextRefs } : {}),
          },
          (message) => chrome.runtime.sendMessage(message),
          { signal: uploadController.signal },
        )
          .then(
            response => onUploadResponse(response),
            error => onUploadResponse(undefined, (error as Error).message),
          )
          .finally(() => {
            if (uploadThreadId && uploadAbortControllersRef.current.get(uploadThreadId) === uploadEntry) {
              uploadAbortControllersRef.current.delete(uploadThreadId)
            }
          })
      } else {
        // Same clientMessageId as SW `chat.user` echo so ADD_MESSAGE dedupes
        // when both optimistic local append and multi-surface broadcast land.
        const clientMessageId = newTempUserMessageId(state.activeThreadId)
        const context_refs = threadRefs.map((r) => ({
          type: "thread" as const,
          id: r.id,
          mode: "summary_card" as const,
          title: r.title,
        }))
        const displayContent =
          context_refs.length > 0
            ? `${trimmed}\n\n📎 引用 ${context_refs.length} 个会话`
            : trimmed
        // Paint the user bubble before busy chrome so the transcript never
        // shows 「思考中」 without the query that started it.
        const sentThread = state.activeThreadId
        const privateMaterial = draftStoreRef.current.privateDrafts.has(sentThread)
        const sourceTaints = draftStoreRef.current.draftTaints.get(sentThread)
        const sentThreadRefs = threadRefs.length ? [...threadRefs] : undefined
        dispatch({
          type: "ADD_MESSAGE",
          message: {
            id: clientMessageId,
            thread_id: state.activeThreadId!,
            role: "user",
            content: displayContent,
            created_at: new Date().toISOString(),
            private_material: privateMaterial,
            source_taints: sourceTaints ?? (privateMaterial ? 1 : 0),
          },
        })
        voice.clearRawSnapshot()
        dispatch({
          type: "SET_PENDING_CHAT_SEND",
          send: {
            id: clientMessageId,
            threadId: sentThread || "",
            text: trimmed,
            primary: true,
            ...(privateMaterial ? { privateMaterial: true } : {}),
            ...(sourceTaints !== undefined ? { sourceTaints } : {}),
            ...(sentThreadRefs ? { threadRefs: sentThreadRefs } : {}),
          },
        })
        // Fence any pending async attachment reads across text-only submissions so
        // a delayed read from before Send can never attach to or auto-submit a later draft (`R25-P1-02`).
        markUploadDispatched(sentThread)
        commitDraftStore(previous => setDraftText(previous, sentThread, "", { clearPrivate: true }))
        const effectiveSourceTaints = sourceTaints ?? (privateMaterial ? 1 : 0)
        const pending = sendComposerMessage({
          type: "chat.send",
          threadId: state.activeThreadId,
          ...(afterRun && { fleet_after_run_id: afterRun }),
          message: trimmed,
          private_material: privateMaterial,
          source_taints: effectiveSourceTaints,
          ...(opts?.review ? {context_review:opts.review} : {skillIds,chat_context:chatContext}),
          ...(opts?.siteReview ? {siteReview:opts.siteReview} : {}),
          ...(opts?.textOnly ? {native_text_only:true} : {}),
          ...(windowSelected ? {taskWindow:true} : {}),
          clientMessageId,
          context_refs: context_refs.length ? context_refs : undefined,
        })
        if (windowSelected) {
          pendingWindows.current.set(clientMessageId,{thread:sentThread,run:afterRun})
          selectWindow(false)
        }
        if (opts?.review && references) pendingReferences.current.set(clientMessageId,{key:referenceOwner,draft:references})
        if (opts?.review || opts?.siteReview) referenceDrafts?.put(referenceOwner)
        dispatch({ type: "SET_PROCESSING", isProcessing: true })
        if (state.activeThreadId) {
          dispatch({ type: "SET_THREAD_BUSY", threadId: state.activeThreadId, busy: true })
        }
        void pending.catch(()=>undefined).then(reply=>{
          if (reply?.ok) return
          dispatch({type:"SET_THREAD_BUSY",threadId:sentThread,busy:false})
          if (reply?.ok===false) {
            // Queue restore BEFORE clearing the pending record, gated on `requirePending`,
            // so a late rejection after permanent thread deletion cannot resurrect purged
            // private captions (`R57-P1-11`).
            dispatch({
              type: "QUEUE_COMPOSER_RESTORE",
              requirePending: true,
              restore: {
                id: clientMessageId,
                threadId: sentThread || "",
                text: trimmed,
                ...(privateMaterial ? { privateMaterial: true } : {}),
                ...(sourceTaints !== undefined ? { sourceTaints } : {}),
                ...(sentThreadRefs ? { threadRefs: sentThreadRefs } : {}),
              },
            })
            dispatch({ type: "CLEAR_PENDING_CHAT_SEND", id: clientMessageId })
            dispatch({type:"REMOVE_MESSAGE",id:clientMessageId,threadId:sentThread||undefined})
          } else {
            // Indeterminate delivery (`sendMessage` rejected/no reply without WS disconnect):
            // release busy ownership and mark reconcilable on next authoritative idle history (`R40-P1-09`).
            dispatch({ type: "MARK_PENDING_CHAT_SEND_INDETERMINATE", id: clientMessageId })
          }
          if (activeThreadIdRef.current!==sentThread) return
          dispatch({type:"SET_PROCESSING",isProcessing:false})
          if (reply?.aborted !== true) {
            setFileError(reply?.ok===false ? reply.error || "未发送，请确认桌面连接。" : "发送结果未知，请先核对对话记录。")
          }
        })
      }

      setText("")
      setSlashVisible(false)
      setAtVisible(false)
      setThreadRefs([])
      // Keep selected files until the companion acknowledges the upload.
    } finally {
      sendingRef.current = false
    }
  }

  useLayoutEffect(() => {
    if (!reviewer) return
    const thread=state.activeThreadId
    const input=text.trim()
    const capturedRevision = draftRevisionRef.current
    reviewer.current=canSend && thread && input && !threadBusy && !isWorker && !taskActive &&
        !threadRefs.length && !selectedFiles.length && voice.liveOverlay===null
      ? {thread,afterRun,text:input,revision:capturedRevision,submit(review,siteReview) {
          if(sendingRef.current || selectedFilesRef.current.length || input!==textRef.current.trim() ||
             activeThreadIdRef.current!==thread || draftRevisionRef.current!==capturedRevision) return false
          if (pageGate) { permissionHint.current?.focus(); return false }
          handleSend(undefined,{review,siteReview})
          return true
        }}
      : null
    return ()=>{reviewer.current=null}
  })

  const handleStop = () => {
    // SoT §6.4: abort recognition & active multipart upload transmission first, then chat.abort (`R35-P2-01`)
    voice.abortForChatStop()
    if (state.activeThreadId) {
      const active = uploadAbortControllersRef.current.get(state.activeThreadId)
      if (active) {
        active.controller.abort()
        uploadAbortControllersRef.current.delete(state.activeThreadId)
      }
    }
    chrome.runtime.sendMessage({
      type: "chat.abort",
      threadId: state.activeThreadId,
    })
    dispatch({ type: "SET_PROCESSING_STATUS", status: null })
    dispatch({ type: "SET_PROCESSING", isProcessing: false })
  }

  gestureSendRef.current = (files) => handleSend(files)

  return (
    <div
      style={{ flexShrink: 0, position: "relative" as const, background: tokens.bg }}
      onPaste={handleComposerPaste}
      onDragEnter={handleComposerDragEnter}
      onDragOver={handleComposerDragOver}
      onDragLeave={handleComposerDragLeave}
      onDrop={handleComposerDrop}
    >
      <input
        ref={fileInputRef}
        type="file"
        hidden
        multiple
        accept={IMAGE_ACCEPT}
        onChange={handleFileSelect}
      />
      {(() => {
        const pendingRestore = state.composerRestores.find(
          item => (item.threadId || state.activeThreadId) === state.activeThreadId && item.text,
        )
        if (!pendingRestore) return null
        const owner = pendingRestore.threadId || state.activeThreadId
        return (
          <div
            data-testid="composer-restore-conflict"
            style={{
              display: "flex",
              alignItems: "center",
              justifyContent: "space-between",
              gap: 8,
              padding: "6px 10px",
              marginBottom: 6,
              borderRadius: tokens.radiusMd,
              border: `1px solid ${tokens.dangerBorder}`,
              background: tokens.bgElevated,
              color: tokens.text,
              fontSize: 12,
            }}
          >
            <span style={{ overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "nowrap" }}>
              上次发送失败的草稿已保留（当前输入框已有新内容）
            </span>
            <span style={{ display: "flex", gap: 6, flexShrink: 0 }}>
              <button
                type="button"
                style={{
                  border: `1px solid ${tokens.borderStrong}`,
                  background: tokens.actionPrimary,
                  color: tokens.actionInk,
                  borderRadius: tokens.radiusMd,
                  padding: "2px 8px",
                  fontSize: 12,
                  cursor: "pointer",
                }}
                onClick={() => {
                  // Advance draft revision synchronously on explicit failed-draft restoration
                  // so even an identical-text replacement changes provenance revision and
                  // prevents stale gesture/match_context auto-submit (`R25-P1-02`, `R27-P2-05`).
                  const isForeground = owner === activeThreadIdRef.current
                  if (isForeground) {
                    setSuggestion(undefined)
                  }
                  commitDraftStore(
                    previous =>
                      forceRestoreDraftStore(
                        previous,
                        owner,
                        pendingRestore.text,
                        pendingRestore.privateMaterial === true,
                        pendingRestore.sourceTaints,
                        pendingRestore.threadRefs,
                      ),
                    { bumpDraftRevision: isForeground, bumpUserRevision: isForeground },
                  )
                  referenceDrafts?.put(referenceOwner)
                  restoreDraftChoices(pendingRestore.id)
                  dispatch({ type: "ACK_COMPOSER_RESTORES", ids: [pendingRestore.id] })
                }}
              >
                恢复失败草稿
              </button>
              <button
                type="button"
                style={{
                  border: `1px solid ${tokens.border}`,
                  background: "transparent",
                  color: tokens.textSecondary,
                  borderRadius: tokens.radiusMd,
                  padding: "2px 8px",
                  fontSize: 12,
                  cursor: "pointer",
                }}
                onClick={() =>
                  dispatch({ type: "ACK_COMPOSER_RESTORES", ids: [pendingRestore.id] })
                }
              >
                忽略
              </button>
            </span>
          </div>
        )
      })()}
      <UploadChips
        fileError={fileError}
        onDismissError={() => setFileError("")}
        destAck={destAck}
        onDismissAck={() => setDestAck("")}
        selectedFiles={selectedFiles}
        destHost={destHost}
        onRemove={removeFile}
      />
      <ThreadRefChips threadRefs={threadRefs} onDismiss={dismissThreadRef} />
      {reviewSources && <div role="status" style={{ padding: "6px 10px", fontSize: 12 }}>
        这里有上一项任务未发送的资料。请先移除不需要的附件或会话引用。
        <button type="button" onClick={() => {
          sources.select([...selectedFiles, ...threadRefs], afterRun)
          refreshSources(n => n + 1)
        }}>本次继续使用所列资料</button>
      </div>}
      {(windowSelected || offerWindow || (state.config.native_approval_policy && state.activeThreadId && !isWorker && !needsConnection)) &&
        <WebTarget key={state.activeThreadId} thread={state.activeThreadId} busy={threadBusy}
          canResume={canUseTaskWindow && windowMode.supported && windowMode.regular && !windowMode.busy}
          afterRun={afterRun}
          opening={offerWindow && (!text.trim() || candidate)} issue={windowIssue}
          current={current && !selectedFiles.length && !pageGate} matching={matchPending}
          selected={windowSelected} select={selectWindow} />}
      {pageGate && <div ref={permissionHint} tabIndex={-1} role="group" aria-label="当前页问题尚未发送">
        {typeof pageGate === "string" ? <CurrentPageRecovery state={pageGate} reason={state.nativeCruise?.reason}/> :
          <CurrentPagePermission key={pageGate.revision} status={pageGate} canSend={canSend}
            onTextOnly={()=>handleSend(undefined,{textOnly:true})}/>}
      </div>}
      {references && !suggestion && !reviewOpen && <div style={{fontSize:12,padding:"4px 10px",overflowWrap:"anywhere"}}>
        <button type="button" data-testid="context-resume" onClick={()=>setReviewOpen(true)}>
          仅本次引用（{references.selected.length}） · {references.selected.map(i=>references.result.choices[i].title).join("、")} · 核对
        </button>
        <button type="button" onClick={()=>referenceDrafts?.put(referenceOwner)}>清除</button>
      </div>}
      {reviewOpen && !suggestion && draftOwner && <TurnReferences key={referenceOwner} thread={draftOwner} afterRun={afterRun}
        includePage={chatContext?.include_page!==false} inline docs={state.knowledgeDocs} close={()=>setReviewOpen(false)} />}
      {suggestion &&
        <TurnReferences key={suggestion.result.token} thread={suggestion.thread} afterRun={afterRun} includePage
          docs={state.knowledgeDocs} close={()=>setSuggestion(undefined)} suggestion={suggestion} />}
      <AtThreadPopover
        threads={state.threads}
        excludeId={state.activeThreadId}
        searchText={atQuery}
        visible={atVisible}
        anchorEl={textareaRef.current}
        onSelect={handleAtSelect}
        onDismiss={() => setAtVisible(false)}
      />
      <VoiceStatusCapsule
        view={capsuleView({
          phase: voice.phase,
          engine: sttEngine,
          locked: pttLocked,
          level: voiceLevel,
        })}
        level={voiceLevel}
        extraHint={voiceCapsuleHint}
        badge={postprocessedBadge ? POSTPROCESS_BADGE_LABEL : null}
      />
      <ComposerDock
        chips={<div className="cm-chat-toolbar" data-idle-offline={state.connectionState === "disconnected" && needsThread && !hasContent && !voice.listening && !firstThreadError}>
          <button type="button" className="cm-chat-model"
            title={modelDetail}
            aria-label={needsConnection ? modelLabel : `设置对话模型，${modelDetail}`}
            onClick={() => dispatch({ type: "OPEN_SETTINGS_SECTION", section: needsConnection ? "connection-pairing" : surface.mode === "profile" ? "model-profiles" : "model-chat" })}>
            <IconBrain size={16} />
            <span>{modelLabel}</span>
            {"attention" in surface && surface.attention && <small>{surface.attention}</small>}
            <IconChevronDown size={14} />
          </button>
          <ComposerChips capabilityLevel={capabilityLevel} onAction={handleChipAction} />
        </div>}
      >
        {needsThread && !needsConnection && !overlayStandby && <button type="button" className="cm-icon-button cm-first-conversation" onClick={() => void startFirstThread()}>{firstThreadId && firstThreadError ? "查询创建结果" : "开始第一则对话"}</button>}
        {needsThread && firstThreadError && <div role="alert">{firstThreadError}</div>}
        {overlayStandby && !needsConnection && (
          <div
            role="status"
            style={{
              display: "flex",
              alignItems: "center",
              justifyContent: "space-between",
              gap: 8,
              padding: "6px 10px",
              marginBottom: 6,
              borderRadius: 8,
              background: tokens.bgMuted,
              border: `1px solid ${tokens.border}`,
              fontSize: 12,
              color: tokens.textSecondary,
            }}
          >
            <span>{overlayStandby.label}</span>
            <button
              type="button"
              onClick={() => {
                chrome.runtime.sendMessage({ type: "composer.lease.release_overlay" })
                if (state.activeThreadId) {
                  chrome.runtime.sendMessage({ type: "composer.lease.get", thread_id: state.activeThreadId })
                }
              }}
              style={{
                padding: "2px 8px",
                borderRadius: 6,
                border: `1px solid ${tokens.borderStrong}`,
                background: tokens.bgElevated,
                color: tokens.text,
                fontSize: 11,
                cursor: "pointer",
                flexShrink: 0,
              }}
            >
              在此继续输入
            </button>
          </div>
        )}
        <div
          className="cm-composer-capsule"
          style={{
            ...styles.composerCapsule,
            opacity: needsThread || needsConnection ? 0.85 : 1,
            background: needsConnection ? tokens.bgMuted : tokens.bgElevated,
            borderColor: dragOver ? tokens.accent : tokens.borderStrong,
            boxShadow: dragOver ? `0 0 0 1px ${tokens.accent}` : tokens.shadowSm,
          }}
        >
          <textarea
            aria-label="消息内容"
            ref={textareaRef}
            data-conversation-font-size={state.conversationFontSize}
            style={{ ...styles.textarea, ...conversationFontStyle(state.conversationFontSize) } as React.CSSProperties}
            placeholder={getPlaceholder()}
            rows={1}
            value={voice.liveOverlay !== null ? voice.liveOverlay : text}
            // Disable whenever live overlay owns the value (listening + processing gaps).
            // Otherwise keystrokes are invisible and next final flush overwrites them.
            disabled={
              needsConnection ||
              voice.liveOverlay !== null ||
              !!overlayStandby
            }
            onChange={handleChange}
            onKeyDown={handleKeyDown}
            onPaste={handleComposerPaste}
          />
          <div className="cm-composer-actions">
          {/* Attach stays visible in the empty composer — first-run affordance. */}
          {!showStop && !(voice.listening && showVoiceMic) && (
            <button
              type="button"
              style={styles.attachBtn}
              onClick={() => fileInputRef.current?.click()}
              // l2_task: ingest is blocked for an active computer task — don't
              // present a clickable affordance whose selection is silently dropped.
              disabled={needsThread || needsConnection || threadBusy || composerMode === "l2_task" || !!overlayStandby}
              title="添加文件或图片"
              aria-label="添加文件或图片"
            >
              <IconAttach size={16} />
            </button>
          )}
          {!showStop && <span className="cm-key-hint" aria-hidden="true">{state.sendShortcut || "Enter"} 发送</span>}
          <span style={{ flex: 1 }} />
          {/* #860: only the external engine sends the recording away, so only it
              can discard a recording before anything is uploaded. */}
          {showVoiceMic && externalRecording && (
            <button
              type="button"
              className="cm-voice-cancel"
              data-testid="voice-cancel-btn"
              title="取消录音，不发送音频"
              aria-label="取消录音，不发送音频"
              onClick={cancelVoiceRecording}
            >
              取消
            </button>
          )}
          {showVoiceMic && (
            <VoiceMicButton
              listening={voice.listening && !voice.processing}
              processing={voice.processing}
              disabled={voiceMicDisabled && !voice.listening}
              title={voiceMicTitle}
              ariaLabel={voiceMicAriaLabel}
              timerLabel={voiceMicTimerLabel}
              liveStatus={voiceMicLiveStatus}
              onClick={() => voice.toggle()}
            />
          )}
          {showStop && threadBusy && !taskActive && (
            <button
              type="button"
              style={styles.sendBtn}
              onClick={() => handleSend()}
              disabled={!canSend}
              title="纠偏当前这一轮"
            >
              纠偏
            </button>
          )}
          {showStop && threadBusy && !taskActive && (
            <button
              type="button"
              style={styles.attachBtn}
              onClick={() => handleSend(undefined, { enqueue: true })}
              disabled={!canSend}
              title="排队到本轮结束后"
            >
              排队
            </button>
          )}
          <ComposerCruisePicker />
          {showStop ? (
            <button
              type="button"
              style={styles.stopBtn}
              onClick={handleStop}
              title={
                voice.listening
                  ? "停止听写并停止本轮"
                  : isWorker
                    ? "停止该子任务（本轮）"
                    : "停止本轮"
              }
            >
              <IconStop size={14} />
            </button>
          ) : (
            <button
              type="button"
              style={{
                ...styles.sendBtn,
                background: canSend ? tokens.actionPrimary : tokens.sendDisabledBg,
                color: canSend ? tokens.actionInk : tokens.textMuted,
                cursor: canSend ? "pointer" : "not-allowed",
              }}
              onClick={() => handleSend()}
              disabled={!canSend}
              title={
                overlayStandby
                  ? overlayStandby.label
                  : needsConnection
                      ? "桌面端未连接"
                      : taskActive
                        ? "任务进行中，请在确认台发送"
                        : threadBusy
                          ? "本对话处理中"
                          : "发送"
              }
            >
              <IconSend size={15} />
            </button>
          )}

          </div>
        </div>
        <VoiceBanner
          banner={voice.banner}
          engineSwitchNote={engineSwitchNote}
          rawSnapshot={voice.rawSnapshot}
          refining={voice.refining}
          voiceBannerCta={voiceBannerCta}
          onRestoreRaw={() => voice.restoreRaw()}
          onSwitchBrowser={handleSwitchBrowserEngine}
          onOpenSettings={handleOpenVoiceSettings}
          onDismiss={() => {
            voice.dismissBanner()
            setEngineSwitchNote(null)
          }}
        />
        <VoicePrivacySheet
          open={voicePrivacyOpen}
          kind={voicePrivacyKind}
          onCancel={() => setVoicePrivacyOpen(false)}
          onAgree={() => {
            if (voicePrivacyKind === "v3") {
              dispatch({ type: "SET_VOICE_PRIVACY_ACK_V3", ack: true })
              setVoicePrivacyOpen(false)
              voice.toggle({ privacyAck: true, privacyAckV3: true })
            } else if (voicePrivacyKind === "v2") {
              dispatch({ type: "SET_VOICE_PRIVACY_ACK_V2", ack: true })
              setVoicePrivacyOpen(false)
              voice.toggle({ privacyAckV2: true })
            } else {
              dispatch({ type: "SET_VOICE_PRIVACY_ACK_V1", ack: true })
              setVoicePrivacyOpen(false)
              // Pass ack override — React state may not have re-rendered yet
              voice.toggle({ privacyAck: true })
            }
          }}
        />
        <SlashCommandPopover
          skills={slashSkills}
          searchText={slashQuery}
          visible={slashVisible}
          anchorEl={textareaRef.current}
          onSelect={handleSlashSelect}
          onDismiss={() => setSlashVisible(false)}
        />
        {state.messages.length === 0 && !isStreaming && !needsConnection && (
          <div style={styles.legal}>{surface.mode === "remote" ? "对话、附件和所选资料将发送给远程模型"
            : surface.mode === "grant" || surface.mode === "setup" ? "点击模型名称，在桌面端完成配置与授权"
            : state.nativeCruise && state.nativeCruise.tier !== "off" && surface.mode === "local"
              ? activeCruiseHint(state.nativeCruise)
            : state.nativeCruise?.confirm_each_v1 && !state.nativeCruise.tools_enabled && surface.mode === "local"
              ? "浏览器工具未开启，可以直接发送文字问题"
            : state.config.native_approval_policy ? "网页操作会先征求你的确认" : "请在发送前核对模型与操作权限"}</div>
        )}
      </ComposerDock>
      <ComposeDrawer
        open={composeOpen}
        onClose={closeCompose}
        capabilityLevel={capabilityLevel}
        onOpenSection={(panelId) => {
          setComposeOpen(false)
          dispatch({ type: "SET_SETTINGS_OPEN", open: false })
          openPanelForce(panelId)
        }}
      />
    </div>
  )
}

function DisconnectedBanner({ visible, onRetry, onOpenTab }: { visible: boolean; onRetry: () => void; onOpenTab?: () => void }) {
  const [pairing, setPairing] = useState(false)
  const { status, recheck, needsReload } = usePairingRecovery(visible, pairing)

  if (!visible) return null
  if (needsReload) return (
    <PanelBanner tone="neutral" role="status" title="完成扩展更新" actions={<ExtensionManager />}>
      {status?.hint}
    </PanelBanner>
  )

  return (
    <PanelBanner
      tone="neutral"
      title="连接 CMspark 桌面端"
      role="status"
      actions={
        <>
          {status?.paired && <button type="button" disabled={pairing} style={panelBannerBtnStyles.primary} onClick={onRetry}>
            重新连接
          </button>}
          {onOpenTab && <button type="button" disabled={pairing} style={panelBannerBtnStyles.secondary} onClick={onOpenTab}>仅连接当前页</button>}
          {status?.paired === null && <button type="button" style={panelBannerBtnStyles.secondary} onClick={recheck}>重新检查</button>}
          <ConnectionDiagnostics connection="disconnected" paired={status?.paired} />
        </>
      }
    >
      <p style={{ margin: 0 }}>{status?.hint ?? "正在检查本机配对…"}</p>
      {status?.paired === true ? <details>
        <summary style={{ cursor: "pointer" }}>更换配对</summary>
        <PairingCode place="banner" paired onBusy={setPairing} />
      </details> : status?.paired === false && <PairingCode place="banner" onBusy={setPairing} />}
    </PanelBanner>
  )
}

// --- Styles ---

const globalCSS = `
  @keyframes cmspark-spin {
    from { transform: rotate(0deg); }
    to { transform: rotate(360deg); }
  }
  @keyframes cmspark-blink {
    0%, 100% { opacity: 1; }
    50% { opacity: 0.35; }
  }
  @keyframes blink {
    0%, 100% { opacity: 1; }
    50% { opacity: 0; }
  }
  @keyframes cmspark-dots {
    0% { width: 0; }
    100% { width: 20px; }
  }
  @keyframes cmspark-mic-pulse {
    0%, 100% { box-shadow: 0 0 0 0 ${tokens.dangerPulse}; }
    50% { box-shadow: 0 0 0 6px ${tokens.dangerPulseFade}; }
  }
  html, body, #root, #__plasmo {
    margin: 0;
    height: 100%;
    font-family: ${tokens.font};
    color: ${tokens.text};
    background: ${tokens.bg};
  }
  ::selection {
    background: ${tokens.accentSoft};
    color: ${tokens.accentText};
  }
  /* Thin, quiet scrollbar */
  * {
    scrollbar-width: thin;
    scrollbar-color: ${tokens.scrollbar} transparent;
  }
  *::-webkit-scrollbar { width: 6px; height: 6px; }
  *::-webkit-scrollbar-thumb {
    background: ${tokens.scrollbarThumb};
    border-radius: 999px;
  }
  *::-webkit-scrollbar-track { background: transparent; }
  button, a, [role="button"] {
    transition: background ${tokens.transitionFast} ease, color ${tokens.transitionFast} ease,
      border-color ${tokens.transitionFast} ease, opacity ${tokens.transitionFast} ease,
      box-shadow ${tokens.transitionFast} ease, transform ${tokens.transitionFast} ease;
  }
  button:active:not(:disabled) {
    transform: scale(0.98);
  }
  @media (prefers-reduced-motion: reduce) {
    *, *::before, *::after {
      animation-duration: 0.01ms !important;
      animation-iteration-count: 1 !important;
      transition-duration: 0.01ms !important;
    }
    button:active:not(:disabled) { transform: none; }
  }
`

const styles: Record<string, React.CSSProperties> = {
  // Precision Instrument Desk — solid canvas, flat composer (Phase 1)
  container: {
    display: "flex",
    flexDirection: "column",
    height: "100%",
    minHeight: 0,
    fontFamily: tokens.font,
    fontSize: 13,
    color: tokens.text,
    background: tokens.bg,
    WebkitFontSmoothing: "antialiased",
    position: "relative" as const,
  },
  composerCapsule: {
    display: "flex",
    flexDirection: "column",
    alignItems: "stretch",
    gap: 8,
    border: `1px solid ${tokens.border}`,
    borderRadius: 16,
    padding: "10px 12px 10px 14px",
    background: tokens.bgElevated,
    minHeight: 52,
    transition: `border-color ${tokens.transitionFast} ease, box-shadow ${tokens.transitionFast} ease`,
  },
  textarea: {
    flex: 1,
    // Replaced element: without minWidth 0 the cols=20 min-content overflows
    // the 4-element capsule row (attach/textarea/mic/send) in narrow panels.
    minWidth: 0,
    border: "none",
    borderRadius: tokens.radiusMd,
    padding: "4px 0",
    fontSize: "var(--cm-conversation-font-size, 15px)",
    fontFamily: "inherit",
    resize: "none" as const,
    outline: "none",
    minHeight: 32,
    maxHeight: 120,
    background: "transparent",
    color: tokens.text,
    lineHeight: 1.45,
  },
  attachBtn: {
    width: 32,
    height: 32,
    borderRadius: tokens.radiusMd,
    border: "none",
    background: "transparent",
    color: tokens.textSecondary,
    cursor: "pointer",
    flexShrink: 0,
    display: "flex",
    alignItems: "center",
    justifyContent: "center",
    padding: 0,
  },
  sendBtn: {
    width: 32,
    height: 32,
    borderRadius: "50%",
    border: "none",
    background: tokens.sendDisabledBg,
    color: tokens.userBubbleText,
    cursor: "pointer",
    flexShrink: 0,
    display: "flex",
    alignItems: "center",
    justifyContent: "center",
    padding: 0,
  },
  stopBtn: {
    width: 32,
    height: 32,
    borderRadius: tokens.radiusMd,
    border: "none",
    background: tokens.danger,
    color: tokens.userBubbleText,
    cursor: "pointer",
    flexShrink: 0,
    display: "flex",
    alignItems: "center",
    justifyContent: "center",
    padding: 0,
  },
  legal: {
    textAlign: "center" as const,
    fontSize: 11,
    color: tokens.textMuted,
    padding: "9px 4px 0",
    lineHeight: 1.4,
  },
}

export default App
