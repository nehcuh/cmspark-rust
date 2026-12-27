import type { PackSegment } from "../packs-panel-logic"
import { PANEL_INFO } from "../navigation/tool-groups"
import type { openWorkbench } from "../navigation/open-workbench"
// Owns panel navigation, loading, close guards and the cmspark event listeners.
// ContextPanelBody mounts the selected view.
// #321 PR-1: legacy permanent BottomBar tab strip deleted (was PR5-gated off).

import {
  createContext,
  useCallback,
  useContext,
  useEffect,
  useMemo,
  useRef,
  useState,
  type ComponentType,
  type ReactNode,
} from "react"
import { useAgentStore } from "../store/agentStore"
import { issueModulesListId } from "../utils/modules-list-epoch"
import {
  contextBarTabsForLevel,
  contextBarOverflowTabsForLevel,
} from "../mode/mode-controller"
import type { CapabilityLevel } from "../types"
import {
  IconTabs,
  IconHistory,
  IconSkills,
  IconKnowledge,
  IconMcp,
  IconApps,
  IconPacks,
  IconMic,
  IconList,
} from "../ui/icons"

// ── Registry ───────────────────────────────────────────────────────────────

export type ContextPanelId =
  | "tabs"
  | "history"
  | "skills"
  | "knowledge"
  | "packs"
  | "board"
  | "mcp"
  | "apps"
  | "meeting"

export type ContextPanelTabDef = {
  id: ContextPanelId
  label: string
  hint: string
  Icon: ComponentType<{ size?: number }>
}

/** Canonical panel registry (labels + icons). Strip and Host share this. */
// #321 PR-5: packs/meeting/board each get their own icon (were all IconSkills
// collisions); icons come from the existing ui/icons set — nothing new drawn.
export const CONTEXT_PANEL_TABS: ContextPanelTabDef[] = [
  { id: "tabs", ...PANEL_INFO.tabs, Icon: IconTabs },
  { id: "history", ...PANEL_INFO.history, Icon: IconHistory },
  { id: "skills", ...PANEL_INFO.skills, Icon: IconSkills },
  { id: "knowledge", ...PANEL_INFO.knowledge, Icon: IconKnowledge },
  { id: "packs", ...PANEL_INFO.packs, Icon: IconPacks },
  { id: "meeting", ...PANEL_INFO.meeting, Icon: IconMic },
  { id: "board", ...PANEL_INFO.board, Icon: IconList },
  { id: "mcp", ...PANEL_INFO.mcp, Icon: IconMcp },
  { id: "apps", ...PANEL_INFO.apps, Icon: IconApps },
]

const KNOWN_IDS = new Set(CONTEXT_PANEL_TABS.map((t) => t.id))

export function isContextPanelId(id: string): id is ContextPanelId {
  return KNOWN_IDS.has(id as ContextPanelId)
}

export function contextPanelLabel(id: ContextPanelId): string {
  return CONTEXT_PANEL_TABS.find((t) => t.id === id)?.label ?? id
}

// ── Loaders ────────────────────────────────────────────────────────────────

export function loadPanelData(
  id: ContextPanelId,
  dispatch: ReturnType<typeof useAgentStore>["dispatch"],
) {
  if (id === "tabs") {
    chrome.tabs.query({}, (tabs) => {
      dispatch({ type: "SET_TAB_LIST", tabs })
    })
  }
  // #944: 历史面板自己发带筛选的查询（operations + failure events）；
  // 宿主不再代发，避免两条请求的回执互相覆盖。
  if (id === "skills") {
    // Force rescan when opening Skills — picks up Finder drops / external edits
    // even if mtime fingerprint was edge-case stale; cheap after ensureFresh path.
    chrome.runtime.sendMessage({ type: "skill.refresh" })
  }
  if (id === "knowledge") {
    chrome.runtime.sendMessage({ type: "knowledge.list" })
  }
  if (id === "packs") {
    chrome.runtime.sendMessage({ type: "pack.list" })
    chrome.runtime.sendMessage({ type: "modules.list", id: issueModulesListId() })
  }
  if (id === "mcp") {
    chrome.runtime.sendMessage({ type: "mcp.list" })
  }
  if (id === "apps") {
    chrome.runtime.sendMessage({ type: "apps.list" })
  }
}

// ── Host API context ───────────────────────────────────────────────────────

export type ContextPanelHostApi = {
  activePanel: ContextPanelId | null
  /** Toggle: same id closes; different id opens + loads. */
  openPanel: (id: ContextPanelId) => void
  /** Force-open; true only for this current request, thread and active panel. */
  openPanelForce: (id: ContextPanelId, segment?: PackSegment) => Promise<boolean>
  packSegment?: PackSegment
  closePanel: () => void
  /** A recording panel can finish its last segment before navigation unmounts it. */
  registerBeforeClose: (guard: () => Promise<boolean>) => () => void
}

const ContextPanelHostContext = createContext<ContextPanelHostApi | null>(null)

export function useContextPanelHost(): ContextPanelHostApi {
  const ctx = useContext(ContextPanelHostContext)
  if (!ctx) {
    throw new Error("useContextPanelHost must be used within ContextPanelHostProvider")
  }
  return ctx
}

/** Soft read for optional chrome that may render outside provider in tests. */
export function useContextPanelHostOptional(): ContextPanelHostApi | null {
  return useContext(ContextPanelHostContext)
}

// ── Provider ───────────────────────────────────────────────────────────────

export function ContextPanelHostProvider({
  capabilityLevel,
  openMeetingWorkspace,
  children,
}: {
  capabilityLevel: CapabilityLevel
  openMeetingWorkspace?: typeof openWorkbench
  children: ReactNode
}) {
  const [packSegment, setPackSegment] = useState<PackSegment | undefined>(undefined)
  const [activePanel, setActivePanel] = useState<ContextPanelId | null>(null)
  const activePanelRef = useRef(activePanel)
  activePanelRef.current = activePanel
  const beforeCloseRef = useRef<(() => Promise<boolean>) | null>(null)
  const transitionRef = useRef<Promise<boolean> | null>(null)
  const targetRef = useRef<ContextPanelId | null>(null)
  const transitionVersion = useRef(0)
  const pendingKnowledgeFocus = useRef<{ id: string; evidence?: import("../utils/material-check").Source } | null>(null)
  const { state, dispatch } = useAgentStore()
  const activeThreadId = state.activeThreadId
  const activeThreadRef = useRef(activeThreadId)
  activeThreadRef.current = activeThreadId
  const activeThreadSelectionRef = useRef(state.activeThreadSelectionRevision)
  activeThreadSelectionRef.current = state.activeThreadSelectionRevision
  const navigationBlocked = useRef(false)
  navigationBlocked.current = state.pendingSecurityConfirmations.length > 0 || !!state.computerTask && ["running", "paused"].includes(state.computerTask.status)

  const allowedIds = useMemo(
    () => new Set(contextBarTabsForLevel(capabilityLevel)),
    [capabilityLevel],
  )
  const overflowIds = useMemo(
    () => contextBarOverflowTabsForLevel(capabilityLevel),
    [capabilityLevel],
  )

  const registerBeforeClose = useCallback((guard: () => Promise<boolean>) => {
    beforeCloseRef.current = guard
    return () => { if (beforeCloseRef.current === guard) beforeCloseRef.current = null }
  }, [])

  const requestPanelChange = useCallback((id: ContextPanelId | null): Promise<boolean> => {
    targetRef.current = id
    transitionVersion.current += 1
    if (transitionRef.current) return transitionRef.current
    if (activePanelRef.current === id) {
      if (id) loadPanelData(id, dispatch)
      return Promise.resolve(true)
    }
    const apply = () => {
      const target = targetRef.current
      if (target !== "packs") setPackSegment(undefined)
      activePanelRef.current = target
      setActivePanel(target)
      if (target) loadPanelData(target, dispatch)
    }
    const guard = beforeCloseRef.current
    if (!guard) { apply(); return Promise.resolve(true) }
    const pending = Promise.resolve().then(guard).then(allowed => {
      if (allowed) apply()
      return allowed
    }, () => false).finally(() => { transitionRef.current = null })
    transitionRef.current = pending
    return pending
  }, [dispatch])

  const closePanel = useCallback(() => { void requestPanelChange(null) }, [requestPanelChange])

  useEffect(() => {
    if (!state.settingsOpen) return
    if (!beforeCloseRef.current) { closePanel(); return }
    // Keep the finishing/error state visible; open settings after a successful close.
    dispatch({ type: "SET_SETTINGS_OPEN", open: false })
    const pending = requestPanelChange(null)
    const version = transitionVersion.current
    void pending.then(allowed => {
      if (allowed && version === transitionVersion.current) dispatch({ type: "SET_SETTINGS_OPEN", open: true })
    })
  }, [state.settingsOpen, closePanel, dispatch, requestPanelChange])

  const openPanelForce = useCallback(
    (id: ContextPanelId, segment?: PackSegment): Promise<boolean> => {
      const thread = activeThreadRef.current, selectionRevision = activeThreadSelectionRef.current
      const workbench = id === "meeting" && openMeetingWorkspace
      if (workbench && navigationBlocked.current) return Promise.resolve(false)
      const pending = requestPanelChange(workbench ? null : id)
      const version = transitionVersion.current
      return pending.then(allowed => {
        if (!allowed || version !== transitionVersion.current || activeThreadRef.current !== thread || activeThreadSelectionRef.current !== selectionRevision) return false
        if (workbench) return !navigationBlocked.current && workbench("meeting")
        if (id === "packs" && activePanelRef.current === id) setPackSegment(segment)
        return activePanelRef.current === id
      })
    },
    [requestPanelChange, openMeetingWorkspace],
  )

  const openPanel = useCallback(
    (id: ContextPanelId) => {
      if (id === "meeting" && openMeetingWorkspace) { void openPanelForce(id); return }
      void requestPanelChange(activePanelRef.current === id ? null : id)
    },
    [requestPanelChange, openMeetingWorkspace, openPanelForce],
  )

  // Close open panel if it is no longer primary or overflow for this level
  useEffect(() => {
    if (activePanel == null) return
    if (!allowedIds.has(activePanel) && !overflowIds.includes(activePanel)) {
      closePanel()
    }
  }, [activePanel, allowedIds, overflowIds, closePanel])

  // S1: slash meta commands (/packs /board /mcp) open panels via soft event
  useEffect(() => {
    const onOpen = (e: Event) => {
      const raw = (e as CustomEvent<{ panel?: string }>).detail?.panel
      if (!raw || !isContextPanelId(raw)) return
      openPanelForce(raw)
    }
    window.addEventListener("cmspark:open-context-panel", onOpen as EventListener)
    const onKnowledge = (e: Event) => {
      const detail = (e as CustomEvent<typeof pendingKnowledgeFocus.current>).detail
      if (!detail?.id) return
      pendingKnowledgeFocus.current = detail
      void openPanelForce("knowledge").then(ok => {
        if (!ok && pendingKnowledgeFocus.current === detail) pendingKnowledgeFocus.current = null
      })
    }
    window.addEventListener("cmspark:open-knowledge", onKnowledge as EventListener)
    const onGraphDoc = (msg: { type?: string; id?: string }) => {
      if (msg?.type !== "knowledge_graph.doc_selected" || !msg.id) return
      pendingKnowledgeFocus.current = { id: msg.id }
      openPanelForce("knowledge")
    }
    chrome.runtime.onMessage.addListener(onGraphDoc)
    return () => {
      window.removeEventListener("cmspark:open-context-panel", onOpen as EventListener)
      window.removeEventListener("cmspark:open-knowledge", onKnowledge as EventListener)
      chrome.runtime.onMessage.removeListener(onGraphDoc)
    }
  }, [openPanelForce])

  useEffect(() => {
    if (activePanel !== "knowledge") return
    const detail = pendingKnowledgeFocus.current
    if (!detail) return
    pendingKnowledgeFocus.current = null
    window.dispatchEvent(new CustomEvent("cmspark:focus-knowledge", { detail }))
  }, [activePanel])

  const api = useMemo<ContextPanelHostApi>(
    () => ({ activePanel, packSegment, openPanel, openPanelForce, closePanel, registerBeforeClose }),
    [activePanel, packSegment, openPanel, openPanelForce, closePanel, registerBeforeClose],
  )

  return (
    <ContextPanelHostContext.Provider value={api}>
      {children}
    </ContextPanelHostContext.Provider>
  )
}
