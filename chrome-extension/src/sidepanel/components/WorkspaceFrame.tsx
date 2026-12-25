import { useEffect, useId, useMemo, useRef, useState, type ReactNode } from "react"
import { useAgentStore } from "../store/agentStore"
import { threadHistoryRequestId } from "../../utils/thread-history"
import {
  filterConversationEnum,
  filterThreadsByQuery,
  threadListQuery,
  threadRecency,
  workerBelongTitle,
} from "../utils/thread-timeline"
import { Mascot } from "../ui/Mascot"
import { IconApps, IconChat, IconChevronDown, IconHistory, IconKnowledge, IconList, IconMic, IconNewChat, IconSearch, IconSettings } from "../ui/icons"
import { CONTEXT_PANEL_TABS, useContextPanelHost } from "./ContextPanelHost"
import { ThreadIdButton } from "./ThreadIdButton"
import { createBlankThread } from "./ThreadList"
import { ProjectPanel } from "./ProjectPanel"
import { ProjectNavigationRoot } from "./ProjectNavigationRoot"
import { useNavigationStartup } from "../navigation/useNavigationStartup"
import { residentMinWidth, type NavigationSurface } from "../navigation/navigation-mode"
import { projectCopy } from "../navigation/project-copy"
import { PROJECT_FILTER_ALL, PROJECT_FILTER_OUTSIDE, threadMatchesProjectFilter } from "../navigation/project-list-model"
import { rememberFocusReturn } from "../navigation/focus-return"
import { toolGroups } from "../navigation/tool-groups"
import type { CapabilityLevel } from "../types"
import { PersonalWorkspace, WORKSPACE_DESTINATIONS, type WorkspaceDestination } from "./personal-workspace/PersonalWorkspace"
import { RecentWorkbenchMeetings } from "./RecentWorkbenchMeetings"
import { MeetingPanel } from "./MeetingPanel"
import { WorkbenchRecording } from "./WorkbenchRecording"
import { WorkbenchTranslation } from "./WorkbenchTranslation"
import { useActivity } from "./personal-workspace/useActivity"
import { dueToday } from "./personal-workspace/activity-request"
import { personalWorkspaceCSS } from "./personal-workspace/styles"

const destinationIcons = { today: IconApps, todos: IconList, chat: IconChat, meeting: IconMic, materials: IconKnowledge, activity: IconHistory } as const

const workbenchActions = [["meeting", "开始会议"], ["recording", "仅画面录屏"], ["transcribe", "实时转写"], ["translation", "翻译"]] as const
function isWorkbenchPage(page: unknown): page is "today" | typeof workbenchActions[number][0] {
  return page === "today" || workbenchActions.some(([key]) => key === page)
}

/** Workspace destinations project one Companion state; chat stays mounted during navigation. */
export function WorkspaceFrame({ children, level = "chat", top, bottom, overlays }: {
  children: ReactNode
  level?: CapabilityLevel
  top?: (actions: { compact: boolean; inConversation: boolean; onNewThread: () => void; onSelectHistory: () => void }) => ReactNode
  bottom?: ReactNode
  overlays?: ReactNode
}) {
  useNavigationStartup()
  const { state, dispatch } = useAgentStore()
  const { openPanelForce } = useContextPanelHost()
  const full = window.location.pathname === "/tabs/workspace.html"
  const surface: NavigationSurface = full ? "workspace" : new URLSearchParams(window.location.search).get("surface") === "popout" ? "popout" : "sidepanel"
  const [view, setView] = useState<WorkspaceDestination>(() => {
    if (!full) return "chat"
    const initial = window.location.hash?.slice(1).split("/")[0]
    if (isWorkbenchPage(initial)) return initial
    const requested = new URLSearchParams(window.location.search).get("view")
    if (WORKSPACE_DESTINATIONS.some(item => item.id === requested)) return requested as WorkspaceDestination
    try { const saved = localStorage.getItem("cmspark.workspace.destination"); if (WORKSPACE_DESTINATIONS.some(item => item.id === saved)) return saved as WorkspaceDestination } catch { /* View persistence is optional. */ }
    return "today"
  })
  const [screenCaptureActive, setScreenCaptureActive] = useState(false)
  const [hasSelectedMeeting, setHasSelectedMeeting] = useState(false)
  const [recent, setRecent] = useState<{ id?: string; revision: number }>(() => ({
    id: full && view === "meeting" ? new URLSearchParams(window.location.search).get("meeting") || undefined : undefined, revision: 0,
  }))
  const [opened, setOpened] = useState(() => new Set([view]))
  useEffect(() => {
    setOpened(previous => previous.has(view) ? previous : new Set([...previous, view]))
  }, [view])
  const minWidth = residentMinWidth(surface)
  const [wide, setWide] = useState(() => window.matchMedia(`(min-width: ${minWidth}px)`).matches)
  const [open, setOpen] = useState(false)
  const [residentCollapsed, setResidentCollapsed] = useState(false)
  const navVisible = wide ? !residentCollapsed : open
  const [openingError, setOpeningError] = useState("")
  const controller = useActivity(state.connectionState === "connected", state.codingHistoryConnectionRevision)
  const navRef = useRef<HTMLDivElement>(null)
  const triggerRef = useRef<HTMLElement | null>(null)
  const destinationBlocked = state.pendingSecurityConfirmations.length > 0 || !!state.computerTask && ["running", "paused"].includes(state.computerTask.status)
  const destinationOwnerRef = useRef({ threadId: state.activeThreadId, selectionRevision: state.activeThreadSelectionRevision, settingsOpen: state.settingsOpen, blocked: destinationBlocked })
  const previousDestinationOwner = destinationOwnerRef.current
  if (previousDestinationOwner.threadId !== state.activeThreadId || previousDestinationOwner.selectionRevision !== state.activeThreadSelectionRevision || previousDestinationOwner.settingsOpen !== state.settingsOpen || previousDestinationOwner.blocked !== destinationBlocked) {
    destinationOwnerRef.current = { threadId: state.activeThreadId, selectionRevision: state.activeThreadSelectionRevision, settingsOpen: state.settingsOpen, blocked: destinationBlocked }
  }
  const destinationOwner = destinationOwnerRef.current
  const forceChat = state.settingsOpen || state.pendingSecurityConfirmations.length > 0 || !!state.computerTask && ["running", "paused"].includes(state.computerTask.status)
  const visibleView = forceChat ? "chat" : view
  const navigate = (destination: WorkspaceDestination) => {
    if (forceChat && destination !== "chat") {
      window.dispatchEvent(new CustomEvent("cmspark:toast", { detail: "先处理待确认操作或结束电脑执行，再切换工作区。" }))
      return
    }
    setView(destination)
    if (!full && destination === "chat" && state.navigationLayer === "project") {
      dispatch({ type: "NAVIGATE", layer: "session", projectId: null })
    }
    if (full) try { localStorage.setItem("cmspark.workspace.destination", destination) } catch { /* Navigation still works without storage. */ }
  }
  useEffect(() => {
    if (!full) return
    const select = (page: unknown): boolean => {
      if (!isWorkbenchPage(page) && !(page === "todos" && window.location.hash.startsWith("#todos/capture/"))) return false
      if (destinationOwnerRef.current.blocked) {
        window.dispatchEvent(new CustomEvent("cmspark:toast", { detail: "请先处理待确认操作或结束电脑执行。" }))
        return false
      }
      if (destinationOwnerRef.current.settingsOpen) dispatch({ type: "SET_SETTINGS_OPEN", open: false })
      setView(page)
      return true
    }
    const onPage = (event: Event) => { if (select((event as CustomEvent).detail)) event.preventDefault() }
    const onHash = () => select(window.location.hash.slice(1).split("/")[0])
    window.addEventListener("cmspark:workbench-page", onPage)
    window.addEventListener("hashchange", onHash)
    return () => {
      window.removeEventListener("cmspark:workbench-page", onPage)
      window.removeEventListener("hashchange", onHash)
    }
  }, [full, dispatch])
  useEffect(() => { if (destinationBlocked) setView("chat") }, [destinationBlocked])
  useEffect(() => {
    const showChat = (event: Event) => {
      if (event.type === "cmspark:open-context-panel" && (event as CustomEvent).detail?.panel === "meeting") return
      setView("chat")
    }
    const events = ["cmspark:open-context-panel", "cmspark:open-coding-handoff", "cmspark:open-thread-manager", "cmspark:open-knowledge"]
    events.forEach(event => window.addEventListener(event, showChat))
    return () => events.forEach(event => window.removeEventListener(event, showChat))
  }, [])
  useEffect(() => {
    const trigger = document.querySelector<HTMLButtonElement>(".cm-navigation-toggle")
    trigger?.setAttribute("aria-expanded", String(navVisible))
    trigger?.setAttribute("aria-controls", "cm-sidebar-navigation")
    if (!wide && open) {
      triggerRef.current = trigger
      navRef.current?.querySelector<HTMLButtonElement>("button")?.focus({ focusVisible: true } as FocusOptions)
    }
  }, [wide, open, navVisible])
  useEffect(() => {
    const query = window.matchMedia(`(min-width: ${minWidth}px)`)
    const resize = () => { setWide(query.matches); setOpen(false) }
    const toggle = () => {
      if (query.matches) setResidentCollapsed(value => !value)
      else setOpen(value => !value)
    }
    query.addEventListener("change", resize)
    window.addEventListener("cmspark:toggle-navigation", toggle)
    return () => {
      query.removeEventListener("change", resize)
      window.removeEventListener("cmspark:toggle-navigation", toggle)
    }
  }, [minWidth])
  function closeNavigation() {
    setOpen(false)
    triggerRef.current?.focus({ focusVisible: true } as FocusOptions)
  }
  function afterNavigation() {
    if (!wide) setOpen(false)
  }
  function focusComposer() {
    requestAnimationFrame(() => document.querySelector<HTMLTextAreaElement>(".cm-composer-dock textarea")?.focus())
  }
  function newThread() {
    navigate("chat")
    createBlankThread(dispatch)
    afterNavigation()
    focusComposer()
  }
  useEffect(() => {
    let current = true, opening = false
    const isCurrent = () => current && destinationOwnerRef.current === destinationOwner
    const notify = (message: string) => window.dispatchEvent(new CustomEvent("cmspark:toast", { detail: message }))
    const openDestination = (event: Event) => {
      const detail = (event as CustomEvent<unknown>).detail
      const destination = typeof detail === "string" ? detail : detail && typeof detail === "object" && "view" in detail ? detail.view : undefined
      if (destination !== "activity" && destination !== "todos" && destination !== "chat") return
      if (!isCurrent()) {
        notify(destinationOwnerRef.current.blocked ? "先处理待确认操作或结束电脑执行，再切换工作区。" : "页面已变化，请重试。")
        return
      }
      if (state.pendingSecurityConfirmations.length || state.computerTask && ["running", "paused"].includes(state.computerTask.status)) {
        notify("先处理待确认操作或结束电脑执行，再切换工作区。")
        return
      }
      if (destination === "chat") {
        event.preventDefault()
        setView("chat")
        if (!full && state.navigationLayer === "project") dispatch({ type: "NAVIGATE", layer: "session", projectId: null })
        dispatch({ type: "SET_SETTINGS_OPEN", open: false })
        return
      }
      if (full) { setView(destination); dispatch({ type: "SET_SETTINGS_OPEN", open: false }) }
      else {
        if (opening) { notify("工作中心正在打开，请稍候。"); return }
        opening = true
        setOpeningError("")
        void chrome.tabs.create({ url: chrome.runtime.getURL(`tabs/workspace.html?view=${destination}`) }).then(() => {
          if (isCurrent()) dispatch({ type: "SET_SETTINGS_OPEN", open: false })
        }).catch(() => {
          if (!isCurrent()) return
          setOpeningError("无法打开工作中心，请重试。")
          notify("无法打开工作中心，请重试。")
        }).finally(() => { opening = false })
      }
    }
    window.addEventListener("cmspark:open-workspace-destination", openDestination)
    return () => { current = false; window.removeEventListener("cmspark:open-workspace-destination", openDestination) }
  }, [dispatch, full, destinationOwner, state.settingsOpen, state.activeThreadId, state.activeThreadSelectionRevision, state.pendingSecurityConfirmations.length, state.computerTask, state.navigationLayer])
  const openResource = (panel: Parameters<typeof openPanelForce>[0]) => {
    if (destinationOwnerRef.current.blocked) return
    if (panel === "meeting" && full) { navigate("meeting"); return }
    navigate("chat")
    void openPanelForce(panel)
  }
  const navProps = { full, destination: visibleView, onView: navigate, level, onNavigate: afterNavigation, focusComposer, onNewThread: newThread }
  const navigation = (projectProps?: Pick<Parameters<typeof WorkspaceNavigation>[0], "onSnapshot" | "onOpenProject" | "sessionDetails">) => (
    <div ref={navRef} className="cm-sidebar-navigation" id="cm-sidebar-navigation" role={wide ? undefined : "dialog"} aria-label={wide ? undefined : "工作区导航"} hidden={!navVisible}
      onKeyDown={event => {
        if (!wide && event.key === "Escape" && !event.defaultPrevented) {
          event.preventDefault()
          closeNavigation()
        }
      }}>
      <WorkspaceNavigation {...navProps} {...projectProps} onClose={wide ? undefined : closeNavigation} />
    </div>
  )
  const mode = wide ? "resident" : "layered"
  const shellClass = `cm-workspace cm-workspace-r3${full ? " cm-workspace-full" : ""}${wide ? "" : " cm-workspace-layered"}`
  const header = top?.({ compact: !wide, inConversation: !full || visibleView === "chat", onNewThread: newThread, onSelectHistory: () => {
    navigate("chat")
    afterNavigation()
    focusComposer()
  } })
  const moreTools = (current: string) => <details className="cm-workbench-more" key={current}
    onKeyDown={event => {
      if (event.key === "Escape" && event.currentTarget.open) {
        event.currentTarget.open = false
        event.currentTarget.querySelector("summary")?.focus()
        event.stopPropagation()
      }
    }}
    onBlur={event => {
      if (!event.currentTarget.contains(event.relatedTarget)) event.currentTarget.open = false
    }}>
    <summary>更多工具 <IconChevronDown size={14} /></summary>
    <div>{workbenchActions.filter(([page]) => page !== current && (current !== "today" || page !== "meeting")).map(([page, label]) =>
      <button type="button" key={page} onClick={event => {
        event.currentTarget.closest("details")?.removeAttribute("open")
        navigate(page)
      }}>{label}</button>)}</div>
  </details>
  if (!full) return <>
    <style>{personalWorkspaceCSS}</style>
    <ProjectNavigationRoot mode={mode} surface={surface} shellClass={shellClass} top={header}
      bottom={bottom} overlays={overlays} renderNavigation={navigation}
      onSelectThread={() => { afterNavigation(); focusComposer() }}>{children}</ProjectNavigationRoot>
  </>
  return <div className={shellClass} data-navigation-mode={mode} data-navigation-surface={surface}>
    <style>{personalWorkspaceCSS}</style>
    {wide && navigation()}
    <main className="cm-workspace-main cm-shell-column" aria-label="个人工作台">
      {header}
      {!wide && navigation()}
      {openingError && <p role="alert" className="cm-personal-fieldnote">{openingError}</p>}
      {!header && <nav className="cm-personal-mobile-nav" aria-label="工作中心页面">
        {WORKSPACE_DESTINATIONS.map(item => <button type="button" key={item.id} aria-current={visibleView === item.id ? "page" : undefined} onClick={() => navigate(item.id)}>{item.label}</button>)}
        <button type="button" disabled={state.pendingSecurityConfirmations.length > 0 || !!state.computerTask && ["running", "paused"].includes(state.computerTask.status)} onClick={event => { rememberFocusReturn(event.currentTarget, null); dispatch({ type: "SET_SETTINGS_OPEN", open: true }) }}>设置</button>
      </nav>}
      {screenCaptureActive && visibleView !== "recording" && <div className="cm-personal-banner" role="status"><span>正在仅画面录屏</span><button className="cm-p-link" type="button" onClick={() => navigate("recording")}>返回仅画面录屏</button></div>}
      {full && !["chat", "meeting", "transcribe"].includes(visibleView) && state.meetingCaptureActive && <div className="cm-personal-banner" role="status"><span>会议录制中</span><button className="cm-p-link" type="button" onClick={() => navigate("meeting")}>返回会议</button></div>}
      {visibleView === "meeting" || visibleView === "transcribe" || visibleView === "recording" || visibleView === "translation" ? <nav className="cm-workbench-actions" aria-label="会议工具">
        <button type="button" className="cm-p-link" onClick={() => navigate("today")}>返回个人工作台</button>
        {moreTools(visibleView)}
      </nav> : null}
      <div className="cm-shell-layers">
        {(opened.has("meeting") || opened.has("transcribe")) && <div className="cm-workbench-tool" hidden={visibleView !== "meeting" && visibleView !== "transcribe"}>
          <MeetingPanel active={visibleView === "meeting" || visibleView === "transcribe"} meetingId={recent.id} meetingSelectionRevision={recent.revision} onMeetingSelected={setHasSelectedMeeting} purpose={visibleView === "transcribe" ? "transcribe" : "meeting"} onClose={() => navigate("today")} onSendToDraft={(text, sourceTaints) => {
            navigate("chat")
            window.dispatchEvent(new CustomEvent("cmspark:fill-composer", { detail: { text, privateMaterial: true, sourceTaints } }))
          }} />
        </div>}
        {opened.has("recording") && <div className="cm-workbench-tool" hidden={visibleView !== "recording"}><WorkbenchRecording onActiveChange={setScreenCaptureActive} pendingContext={destinationOwner} visible={visibleView === "recording"} /></div>}
        {opened.has("translation") && <div className="cm-workbench-tool" hidden={visibleView !== "translation"}><WorkbenchTranslation /></div>}
        <div className="cm-chat-mount" hidden={visibleView !== "chat"}>{children}</div>
        {(["today", "todos", "materials", "activity"] as const).map(destination => <div className="cm-personal-mount" key={destination} hidden={visibleView !== destination}><PersonalWorkspace destination={destination} controller={controller} connected={state.connectionState === "connected"} active={visibleView === destination && !forceChat} navigationOwner={destinationOwner} navigate={navigate} openResource={openResource}
          actions={destination === "today" ? <nav className="cm-today-actions" aria-label="常用操作">
            <button type="button" className="cm-p-button cm-p-primary" onClick={() => navigate("meeting")}><IconMic size={17} />{hasSelectedMeeting || state.meetingCaptureActive ? "返回会议" : "开始会议"}</button>
            {moreTools("today")}
          </nav> : undefined}
          recent={destination === "today" && visibleView === "today" ? <RecentWorkbenchMeetings connected={state.connectionState === "connected"} recording={state.meetingCaptureActive} onShowAll={() => {
          setRecent(old => ({ revision: old.revision + 1 }))
          navigate("meeting")
        }} onSelect={id => {
          setRecent(old => ({ id, revision: old.revision + 1 }))
          navigate("meeting")
        }} /> : undefined}
        /></div>)}

      </div>
      <div className="cm-thread-manager-mount" />
      <div className="cm-shell-bottom" hidden={visibleView !== "chat"}>{bottom}</div>
      {overlays}
    </main>
  </div>
}

function WorkspaceNavigation({ onNavigate, onClose, full, destination, onView, onNewThread, level, onSnapshot, onOpenProject, focusComposer, sessionDetails }: {
  sessionDetails?: ReactNode; onNavigate: () => void; focusComposer: () => void; onClose?: () => void; full: boolean; destination: WorkspaceDestination; onView: (view: WorkspaceDestination) => void; level: CapabilityLevel
  onNewThread: () => void
} & Pick<Parameters<typeof ProjectPanel>[0], "onSnapshot" | "onOpenProject">) {
  const { state, dispatch } = useAgentStore()
  const { activePanel, openPanelForce, closePanel } = useContextPanelHost()
  const [query, setQuery] = useState("")
  const searchTerm = threadListQuery(query)
  const [projectFilter, setProjectFilter] = useState(PROJECT_FILTER_ALL)
  const [conversationsOpen, setConversationsOpen] = useState(true)
  const compact = !!onClose
  const conversationsId = useId()
  const threadsById = useMemo(() => new Map(state.threads.map(thread => [thread.id, thread])), [state.threads])
  const recent = useMemo(() => {
    const scoped = filterConversationEnum(
      state.threads.filter(t => !t.trashed_at),
      { activeThreadId: state.activeThreadId, query: searchTerm },
    ).filter(t => threadMatchesProjectFilter(t.project_id, projectFilter))
      .sort((a, b) => threadRecency(b).localeCompare(threadRecency(a)))
    return filterThreadsByQuery(scoped, searchTerm, threadsById).slice(0, 30)
  }, [state.threads, state.activeThreadId, searchTerm, projectFilter, threadsById])
  const expandTools = !compact && (!full || destination === "chat")
  const resources = <details key={expandTools ? "expanded-tools" : "compact-tools"} open={expandTools} className="cm-nav-tools"><summary>{full ? "快捷工具" : "资料与工具"}</summary><div className="cm-tool-groups cm-nav-resources">{toolGroups(level).map(group => <div role="group" aria-label={group.title} key={group.title}><div className="cm-resource-group">{group.ids.map(id => {
    const tab = CONTEXT_PANEL_TABS.find(item => item.id === id)
    if (!tab) return null
    const { label, Icon, hint } = tab
    return <button type="button" key={id} className={`cm-nav-item${id === "tabs" ? " cm-nav-browser" : ""}`} title={hint} aria-current={activePanel === id && destination === "chat" ? "true" : undefined} onClick={() => {
      if (full && id === "meeting") { onView("meeting"); onNavigate(); return }
      onView("chat"); dispatch({ type: "SET_SETTINGS_OPEN", open: false }); openPanelForce(id); onNavigate()
    }}><Icon size={16} /><span>{label}</span></button>
  })}</div></div>)}</div></details>
  const search = (
    <input className="cm-nav-search" aria-label="筛选最近对话" placeholder="查找对话或 #ID"
      value={query} onChange={event => { setQuery(event.target.value); setConversationsOpen(true) }} />
  )
  return <nav className="cm-navigation" aria-label="工作区" data-destination={full ? destination : undefined}>
    <div className="cm-nav-brand"><Mascot size={26} /><strong>CMspark</strong>
      {onClose && <button type="button" className="cm-icon-button" aria-label="关闭导航" onClick={onClose}>×</button>}
    </div>
    {full && <nav className="cm-workspace-destinations" aria-label="主要功能">{WORKSPACE_DESTINATIONS.map(item => {
      const Icon = destinationIcons[item.id]
      return <button type="button" className="cm-nav-item" key={item.id} aria-current={destination === item.id ? "page" : undefined} onClick={() => { onView(item.id); onNavigate() }}><Icon size={19} />{item.label}</button>
    })}</nav>}
    <button type="button" className="cm-nav-new" onClick={onNewThread}><IconNewChat size={17} />新对话</button>
    <ProjectPanel filter={projectFilter} onFilter={setProjectFilter} onSnapshot={onSnapshot}
      onOpenProject={id => { setProjectFilter(id); onOpenProject?.(id); setConversationsOpen(true) }} />
    {!compact && <>
      {resources}
      <label className="cm-nav-search-label"><IconSearch size={16} />{search}</label>
    </>}
    <section className="cm-nav-conversations" data-collapsed={!conversationsOpen} aria-label="最近对话">
    <div className="cm-nav-section"><button type="button" className="cm-nav-collapse" aria-expanded={conversationsOpen} aria-controls={conversationsId} onClick={() => setConversationsOpen(value => !value)}><IconChevronDown size={14} /><span>最近对话</span></button><button type="button" className="cm-nav-manage" data-open-thread-manager disabled={state.pendingSecurityConfirmations.length > 0} onClick={event => {
      onView("chat")
      window.dispatchEvent(new CustomEvent("cmspark:open-thread-manager", { detail: event.currentTarget }))
      onNavigate()
    }}>管理对话</button></div>
    <div id={conversationsId} className="cm-nav-conversation-body" hidden={!conversationsOpen}>
    {compact && search}
    <div className="cm-nav-project-filter" role="group" aria-label="最近对话的项目筛选">
      <button type="button" aria-pressed={projectFilter === PROJECT_FILTER_ALL} onClick={() => setProjectFilter(PROJECT_FILTER_ALL)}>{projectCopy.filterAll}</button>
      <button type="button" aria-pressed={projectFilter === PROJECT_FILTER_OUTSIDE} onClick={() => { setProjectFilter(PROJECT_FILTER_OUTSIDE); setConversationsOpen(true) }}>{projectCopy.outside}</button>
    </div>
    {projectFilter !== PROJECT_FILTER_ALL && projectFilter !== PROJECT_FILTER_OUTSIDE && <button type="button" className="cm-nav-manage" onClick={() => setProjectFilter(PROJECT_FILTER_ALL)}>显示全部项目的对话</button>}
    {projectFilter === PROJECT_FILTER_OUTSIDE && <p className="cm-nav-empty" role="status">{projectCopy.outsideOnly}</p>}
    <div className="cm-nav-threads">
      {recent.map(thread => {
        const title = workerBelongTitle(thread, threadsById.get(thread.parent_thread_id || ""))
        return <div key={thread.id} className="cm-nav-thread-row">
          <button type="button" className="cm-nav-thread" title={title}
            aria-current={thread.id === state.activeThreadId ? "page" : undefined}
            onClick={() => {
              onView("chat")
              const id = threadHistoryRequestId(thread.id)
              dispatch({ type: "SET_ACTIVE_THREAD", threadId: thread.id, historyRequestId: id })
              chrome.runtime.sendMessage({ type: "thread.select", threadId: thread.id, id })
              onNavigate()
              focusComposer()
            }}>
            <span>{title}</span>
            {state.threadBusyById[thread.id] && <span className="cm-nav-running" aria-label="运行中">·</span>}
          </button>
          <ThreadIdButton id={thread.id} />
        </div>
      })}
      {!recent.length && <p className="cm-nav-empty">{searchTerm ? "没有匹配的对话" : "新对话会保存在这里"}</p>}
    </div>
    </div>
    </section>
    {compact && resources}
    {sessionDetails}
    <button type="button" className="cm-nav-item cm-nav-settings" onClick={event => { rememberFocusReturn(event.currentTarget, document.querySelector<HTMLElement>(".cm-navigation-toggle")); closePanel(); dispatch({ type: "SET_SETTINGS_OPEN", open: true }); onNavigate() }}><IconSettings size={16} />设置</button>
  </nav>
}
