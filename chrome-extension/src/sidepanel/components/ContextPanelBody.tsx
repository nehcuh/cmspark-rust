import { useEffect, useRef, useState } from "react"
import { useSiteGroups } from "../hooks/useSiteGroups"
import { taskSelection } from "../utils/task-scope"
import { useAgentStore } from "../store/agentStore"
import { contextPanelLabel, useContextPanelHost } from "./ContextPanelHost"
import { KnowledgeSubPanel } from "./KnowledgeSubPanel"
import { McpPanel } from "./McpPanel"
import { AppsPanel } from "./AppsPanel"
import { PacksPanel } from "./PacksPanel"
import { BoardPanel } from "./BoardPanel"
import { MeetingPanel } from "./MeetingPanel"
import { tokens } from "../ui/tokens"
import { HistoryPanel } from "./HistoryPanel"

/**
 * Renders the open context panel body (header + body). Place above ComposerDock
 * (Host is SoT for panels).
 */
export function ContextPanelBody() {
  const { activePanel, closePanel, registerBeforeClose } = useContextPanelHost()
  const meetingCaptureActive = useAgentStore().state.meetingCaptureActive
  const panelRef = useRef<HTMLDivElement>(null)
  // A mounted context panel can be hidden behind conversation management.
  useEffect(() => {
    if (!activePanel) return
    const onKey = (e: KeyboardEvent) => {
      if (e.key !== "Escape" || e.defaultPrevented || !panelRef.current?.getClientRects().length) return
      const tag = (e.target as HTMLElement | null)?.tagName
      if (tag === "INPUT" || tag === "TEXTAREA" || tag === "SELECT") return
      e.preventDefault()
      closePanel()
    }
    window.addEventListener("keydown", onKey)
    return () => window.removeEventListener("keydown", onKey)
  }, [activePanel, closePanel])

  if (!activePanel) return null

  const label = contextPanelLabel(activePanel)
  const closeEndsMeeting = activePanel === "meeting" && meetingCaptureActive

  return (
    <div ref={panelRef} className="cm-context-panel" data-panel={activePanel} style={styles.panel} data-testid="context-panel-host">
      <div style={styles.panelHeader}>
        <span style={styles.panelTitle}>{label}</span>
        {closeEndsMeeting ? (
          <button
            type="button"
            style={styles.panelCloseBtn}
            title="结束并收起"
            aria-label="结束并收起"
            onClick={closePanel}
          >
            结束并收起
          </button>
        ) : (
          <button
            type="button"
            style={styles.panelCloseBtn}
            title="收起面板 (Esc)"
            aria-label="收起面板"
            onClick={closePanel}
          >
            收起
          </button>
        )}
      </div>
      {activePanel === "tabs" && <TabsPanel />}
      {activePanel === "history" && <HistoryPanel />}
      {activePanel === "skills" && <SkillsPanel />}
      {activePanel === "knowledge" && <KnowledgeSubPanel />}
      {activePanel === "packs" && <PacksPanel />}
      {activePanel === "meeting" && (
        <MeetingPanel
          onClose={closePanel}
          registerBeforeClose={registerBeforeClose}
          onSendToDraft={(text, sourceTaints) => {
            window.dispatchEvent(
              new CustomEvent("cmspark:fill-composer", {
                detail: { text, privateMaterial: true, sourceTaints },
              }),
            )
            closePanel()
          }}
        />
      )}
      {activePanel === "board" && <BoardPanel />}
      {activePanel === "mcp" && <McpPanel />}
      {activePanel === "apps" && <AppsPanel />}
    </div>
  )
}

// ── Built-in panel bodies (moved from BottomBar) ───────────────────────────

const SINGLE_TAB_AUTH_TTL_MS = 5 * 60 * 1000

/**
 * Mirrors worker document invalidation (`background/index.ts`) so same-URL reloads
 * and tab discards immediately clear the single-tab authorization badge (`P2-11-01`).
 */
export function shouldInvalidateAuthorizedTab(
  updatedTabId: number,
  targetTabId: number,
  changeInfo: chrome.tabs.TabChangeInfo,
): boolean {
  return (
    updatedTabId === targetTabId &&
    (typeof changeInfo.url === "string" ||
      changeInfo.status === "loading" ||
      changeInfo.discarded === true)
  )
}

/**
 * Guards async `browser.tab.authorize` callbacks against unmount, thread change,
 * disconnect, closed/detached tab, or superseding authorization requests (`P2-12-01`).
 */
export function shouldApplySingleTabAuthCallback(args: {
  mounted: boolean
  requestGen: number
  currentGen: number
  connectionState: string
  requestThreadId: string
  activeThreadId: string | null | undefined
  grantedTabId?: number
  openTabIds?: readonly (number | undefined)[]
}): boolean {
  if (!args.mounted) return false
  if (args.requestGen !== args.currentGen) return false
  if (args.connectionState !== "connected") return false
  if (args.activeThreadId !== args.requestThreadId) return false
  if (
    typeof args.grantedTabId === "number" &&
    args.openTabIds &&
    !args.openTabIds.includes(args.grantedTabId)
  ) {
    return false
  }
  return true
}

/**
 * Subscribes `onRemoved`, `onDetached`, and `onUpdated` for a single watched tab ID
 * (used for BOTH in-flight `pendingAuthTabId` and settled `authorizedGrant` — `P2-10`).
 */
export function subscribeTabLifecycleInvalidation(
  tabsApi:
    | {
        onRemoved?: { addListener: (fn: (tabId: number) => void) => void; removeListener: (fn: (tabId: number) => void) => void }
        onDetached?: { addListener: (fn: (tabId: number) => void) => void; removeListener: (fn: (tabId: number) => void) => void }
        onUpdated?: {
          addListener: (fn: (tabId: number, changeInfo: chrome.tabs.TabChangeInfo) => void) => void
          removeListener: (fn: (tabId: number, changeInfo: chrome.tabs.TabChangeInfo) => void) => void
        }
      }
    | undefined,
  targetTabId: number,
  onInvalidate: () => void,
): () => void {
  const onRemoved = (removedTabId: number) => {
    if (removedTabId === targetTabId) onInvalidate()
  }
  const onDetached = (detachedTabId: number) => {
    if (detachedTabId === targetTabId) onInvalidate()
  }
  const onUpdated = (updatedTabId: number, changeInfo: chrome.tabs.TabChangeInfo) => {
    if (shouldInvalidateAuthorizedTab(updatedTabId, targetTabId, changeInfo)) {
      onInvalidate()
    }
  }
  tabsApi?.onRemoved?.addListener(onRemoved)
  tabsApi?.onDetached?.addListener(onDetached)
  tabsApi?.onUpdated?.addListener(onUpdated)
  return () => {
    tabsApi?.onRemoved?.removeListener(onRemoved)
    tabsApi?.onDetached?.removeListener(onDetached)
    tabsApi?.onUpdated?.removeListener(onUpdated)
  }
}

/**
 * Reconciles pending and settled single-tab authorization state when `isProcessing`
 * transitions from `true` to `false` (`P2-E`): invalidates BOTH an active grant AND
 * any in-flight pending request so a delayed success cannot install a stale badge.
 */
export function shouldInvalidateOnTaskCompletion(
  wasProcessing: boolean,
  isProcessing: boolean,
): boolean {
  return wasProcessing && !isProcessing
}

function TabsPanel() {
  const { state, dispatch } = useAgentStore()
  const afterRun = state.threads.find(t => t.id === state.activeThreadId)?.fleet_after_run_id
  const [authorizedGrant, setAuthorizedGrant] = useState<{
    tabId: number
    threadId: string
    expiresAt: number
  } | null>(null)
  const [pendingAuthTabId, setPendingAuthTabId] = useState<number | null>(null)
  const [authNotice, setAuthNotice] = useState<string | null>(null)
  const wasProcessingRef = useRef(state.isProcessing)
  const mountedRef = useRef(true)
  const authReqGenRef = useRef(0)
  const activeThreadIdRef = useRef(state.activeThreadId)
  const connectionStateRef = useRef(state.connectionState)
  const tabListRef = useRef(state.tabList)

  activeThreadIdRef.current = state.activeThreadId
  connectionStateRef.current = state.connectionState
  tabListRef.current = state.tabList

  useEffect(() => {
    mountedRef.current = true
    return () => {
      mountedRef.current = false
      authReqGenRef.current += 1
    }
  }, [])

  // Invalidate any in-flight `browser.tab.authorize` callback AND clear stale pending
  // notice when thread or connection changes (`P2-12-01`, `P2-10`).
  useEffect(() => {
    authReqGenRef.current += 1
    setPendingAuthTabId(null)
    setAuthorizedGrant(null)
    setAuthNotice(null)
  }, [state.activeThreadId, state.connectionState, afterRun])

  // Independent tab lifecycle watchers for BOTH in-flight (`pendingAuthTabId`) AND settled
  // (`authorizedGrant?.tabId`) authorizations (`P2-10`, `P2-E`, `P2-01`) so starting a
  // replacement authorization for tab B while tab A already holds a grant ALWAYS watches B
  // immediately without losing coverage on A!
  useEffect(() => {
    if (pendingAuthTabId == null) return
    const tabsApi = typeof chrome !== "undefined" ? chrome.tabs : undefined
    return subscribeTabLifecycleInvalidation(tabsApi, pendingAuthTabId, () => {
      authReqGenRef.current += 1
      setPendingAuthTabId(null)
      setAuthNotice("正在授权的标签页已关闭、分离、刷新、丢弃或跳转，已取消本次授权。")
    })
  }, [pendingAuthTabId])

  useEffect(() => {
    const grantedTabId = authorizedGrant?.tabId
    if (grantedTabId == null) return
    const tabsApi = typeof chrome !== "undefined" ? chrome.tabs : undefined
    return subscribeTabLifecycleInvalidation(tabsApi, grantedTabId, () => {
      setAuthorizedGrant(null)
      setAuthNotice("已授权的标签页已关闭、分离、刷新、丢弃或跳转，授权已失效。")
    })
  }, [authorizedGrant?.tabId])

  // Reconcile BOTH pending and settled single-tab authorization state against task completion,
  // TTL expiry, thread change, disconnect, and tab list updates (`P2-09-02`, `P2-11-01`, `P2-12-02`, `P2-E`).
  useEffect(() => {
    const justCompleted = shouldInvalidateOnTaskCompletion(
      wasProcessingRef.current,
      state.isProcessing,
    )
    wasProcessingRef.current = state.isProcessing
    if (justCompleted) {
      authReqGenRef.current += 1
      setPendingAuthTabId(null)
      setAuthorizedGrant(null)
      setAuthNotice(null)
      return
    }
    if (!authorizedGrant) return
    const tabStillOpen = state.tabList.some((t) => t.id === authorizedGrant.tabId)
    const expired = Date.now() >= authorizedGrant.expiresAt
    if (
      state.connectionState !== "connected" ||
      state.activeThreadId !== authorizedGrant.threadId ||
      !tabStillOpen ||
      expired
    ) {
      setAuthorizedGrant(null)
      setAuthNotice(expired ? "单标签授权已过期，请按需重新授权。" : null)
      return
    }
    const remainingMs = Math.max(0, authorizedGrant.expiresAt - Date.now())
    const timer = setTimeout(() => {
      setAuthorizedGrant(null)
      setAuthNotice("单标签授权已过期，请按需重新授权。")
    }, remainingMs)
    return () => {
      clearTimeout(timer)
    }
  }, [authorizedGrant, state.connectionState, state.activeThreadId, state.tabList, state.isProcessing])

  const authorizedTabId =
    authorizedGrant &&
    state.connectionState === "connected" &&
    state.activeThreadId === authorizedGrant.threadId &&
    Date.now() < authorizedGrant.expiresAt
      ? authorizedGrant.tabId
      : null

  const handleTogglePin = (tabId: number) => {
    const pinnedTabIds = state.pinnedTabIds.includes(tabId)
      ? state.pinnedTabIds.filter((id) => id !== tabId)
      : [...state.pinnedTabIds, tabId]

    dispatch({ type: "SET_PINNED_TABS", tabIds: pinnedTabIds })

    if (state.activeThreadId) {
      chrome.runtime.sendMessage({
        ...taskSelection(state),
        updates: { pinned_tabs: pinnedTabIds },
      })
    }
  }

  const handleAuthorizeSingleTab = (tabId: number) => {
    const threadId = state.activeThreadId
    if (!threadId) {
      setAuthNotice("请先选择或创建对话后再授权单标签页。")
      return
    }
    if (state.connectionState !== "connected") {
      setAuthNotice("当前未连接桌面端，请连接后再授权单标签页。")
      return
    }
    const reqGen = ++authReqGenRef.current
    setPendingAuthTabId(tabId)
    setAuthNotice("正在授权单标签页…")
    chrome.runtime.sendMessage(
      {
        type: "browser.tab.authorize",
        thread_id: threadId,
        tab_id: tabId,
      },
      (resp?: { ok?: boolean; tab_id?: number; display_url?: string; error?: string }) => {
        const grantedId = resp?.ok ? (resp.tab_id ?? tabId) : undefined
        if (
          !shouldApplySingleTabAuthCallback({
            mounted: mountedRef.current,
            requestGen: reqGen,
            currentGen: authReqGenRef.current,
            connectionState: connectionStateRef.current,
            requestThreadId: threadId,
            activeThreadId: activeThreadIdRef.current,
            grantedTabId: grantedId,
            openTabIds: tabListRef.current.map((t) => t.id),
          })
        ) {
          return
        }
        setPendingAuthTabId(null)
        if (resp?.ok && typeof grantedId === "number") {
          setAuthorizedGrant({
            tabId: grantedId,
            threadId,
            expiresAt: Date.now() + SINGLE_TAB_AUTH_TTL_MS,
          })
          setAuthNotice(`已单标签授权 #${grantedId}${resp.display_url ? ` · ${resp.display_url}` : ""}`)
        } else {
          setAuthorizedGrant(null)
          setAuthNotice(resp?.error || "单标签授权未成功，请确认已连接最新版桌面端。")
        }
      },
    )
  }

  return (
    <div style={styles.panelContent}>
      {authNotice && (
        <div
          data-testid="single-tab-auth-notice"
          style={{
            fontSize: 12,
            color: tokens.textSecondary,
            padding: "4px 8px",
            marginBottom: 6,
            borderRadius: 6,
            background: tokens.bgMuted,
          }}
        >
          {authNotice}
        </div>
      )}
      {state.tabList.length === 0 && (
        <div style={styles.emptyText}>暂无标签页数据</div>
      )}
      {state.tabList.map((tab) => (
        <div key={tab.id} style={styles.tabRow}>
          <label style={{ display: "flex", alignItems: "center", flex: 1, minWidth: 0, cursor: "pointer" }}>
            <input
              type="checkbox"
              checked={state.pinnedTabIds.includes(tab.id!)}
              onChange={() => handleTogglePin(tab.id!)}
              style={{ marginRight: 8 }}
            />
            <span style={styles.tabTitle}>{tab.title || tab.url}</span>
          </label>
          <span style={styles.tabUrl}>{tab.id}</span>
          {typeof tab.id === "number" && (
            <button
              type="button"
              data-testid={`authorize-single-tab-${tab.id}`}
              onClick={() => handleAuthorizeSingleTab(tab.id!)}
              style={{
                marginLeft: 8,
                padding: "4px 10px",
                minHeight: 32,
                fontSize: 12,
                borderRadius: 8,
                border: `1px solid ${authorizedTabId === tab.id ? tokens.actionPrimary : tokens.borderStrong}`,
                background: authorizedTabId === tab.id ? tokens.actionPrimary : "transparent",
                color: authorizedTabId === tab.id ? tokens.actionInk : tokens.text,
                cursor: "pointer",
                flexShrink: 0,
              }}
              title="显式授权当前标签页给本对话，无需枚举全部标签"
            >
              {authorizedTabId === tab.id ? "已授权" : "授权此页"}
            </button>
          )}
        </div>
      ))}
    </div>
  )
}

function SkillsPanel() {
  const { state, dispatch } = useAgentStore()
  const [importUrl, setImportUrl] = useState("")
  const [showUrlImport, setShowUrlImport] = useState(false)
  const [showPathImport, setShowPathImport] = useState(false)
  const [pathInput, setPathInput] = useState("")
  const [menuOpen, setMenuOpen] = useState<string | null>(null)
  const menuRef = useRef<HTMLDivElement>(null)
  const fileInputRef = useRef<HTMLInputElement>(null)
  const zipInputRef = useRef<HTMLInputElement>(null)

  const handleModeChange = (mode: "auto" | "all" | "manual") => {
    dispatch({ type: "SET_SKILL_SELECTION_MODE", mode })
    if (state.activeThreadId) {
      chrome.runtime.sendMessage({
        ...taskSelection(state),
        updates: { skill_selection_mode: mode },
      })
    }
  }

  useEffect(() => {
    if (!menuOpen) return
    const handler = (e: MouseEvent) => {
      if (menuRef.current && !menuRef.current.contains(e.target as Node)) {
        setMenuOpen(null)
      }
    }
    document.addEventListener("mousedown", handler)
    return () => document.removeEventListener("mousedown", handler)
  }, [menuOpen])

  const handleFolderFiles = async (files: FileList | File[]) => {
    const fileArr = Array.from(files)
    if (fileArr.length === 0) return

    const hasSkillMd = fileArr.some(
      (f) => f.name === "SKILL.md" || f.webkitRelativePath.endsWith("/SKILL.md"),
    )
    if (!hasSkillMd) {
      alert("文件夹中未找到 SKILL.md 文件")
      return
    }

    const payload: { path: string; content: string }[] = []
    for (const file of fileArr) {
      const content = await file.text()
      const filePath = file.webkitRelativePath || file.name
      const parts = filePath.split("/")
      const relPath = parts.length > 1 ? parts.slice(1).join("/") : parts[0]
      payload.push({ path: relPath, content })
    }

    chrome.runtime.sendMessage({ type: "skill.import-files", files: payload })
  }

  const pickDesktopSkill = (type: "skill.import-folder" | "skill.import-path") => {
    void chrome.runtime.sendMessage({ type, user_gesture: true }).then(reply => {
      if (reply?.ok === false) alert(reply.error || "请先连接桌面版。")
    }).catch(() => alert("未能联系桌面版，请重试。"))
  }

  const handlePathImport = () => {
    if (pathInput.trim()) {
      chrome.runtime.sendMessage({ type: "skill.import-path", dir_path: pathInput.trim() })
      setPathInput("")
      setShowPathImport(false)
    }
  }

  const handleExport = (skillName: string) => {
    chrome.runtime.sendMessage({ type: "skill.export", skill_name: skillName })
    setMenuOpen(null)
  }

  const handleDelete = (skillName: string) => {
    if (confirm(`确定删除技能 "${skillName}"？`)) {
      chrome.runtime.sendMessage({ type: "skill.delete", skill_name: skillName })
    }
    setMenuOpen(null)
  }

  const handleImportFile = (file: File) => {
    const reader = new FileReader()
    reader.onload = () => {
      const content = reader.result as string
      chrome.runtime.sendMessage({ type: "skill.import", content })
    }
    reader.readAsText(file)
  }

  const handleImportZip = (file: File) => {
    const reader = new FileReader()
    reader.onload = () => {
      const dataUrl = reader.result as string
      const base64 = dataUrl.split(",")[1]
      if (base64) {
        chrome.runtime.sendMessage({ type: "skill.import-folder", zip_data: base64,
          ...(state.nativeDocuments ? { user_gesture: true } : {}) })
      }
    }
    reader.readAsDataURL(file)
  }

  const handleDrop = async (e: React.DragEvent) => {
    e.preventDefault()

    const items = e.dataTransfer.items
    if (items && items.length > 0) {
      const entry = items[0].webkitGetAsEntry()
      if (entry && entry.isDirectory) {
        if (state.nativeDocuments) {
          pickDesktopSkill("skill.import-path")
          return
        }
        const files = await readDirectoryEntry(entry as FileSystemDirectoryEntry)
        if (files.length > 0) {
          handleFolderFiles(files)
        }
        return
      }
    }

    const file = e.dataTransfer.files[0]
    if (!file) return
    if (file.name.endsWith(".zip")) {
      if (state.nativeDocuments) pickDesktopSkill("skill.import-folder")
      else handleImportZip(file)
    } else if (file.name.endsWith(".md") || file.name.endsWith(".markdown")) {
      handleImportFile(file)
    }
  }

  const handleUrlImport = () => {
    if (importUrl.trim()) {
      chrome.runtime.sendMessage({ type: "skill.import", url: importUrl.trim() })
      setImportUrl("")
      setShowUrlImport(false)
    }
  }

  const skillList = Array.isArray(state.skills) ? state.skills : []
  const groupedSkills = useSiteGroups(skillList)

  const modeLabels: Record<string, string> = { auto: "自动", all: "全选", manual: "按需" }
  const skillMode = state.skillSelectionMode || "auto"
  const skillManual = skillMode === "manual"
  const skillModeHint =
    skillMode === "auto"
      ? "自动：按站点/消息匹配技能，列表勾选不生效（未勾选 ≠ 不会调用）。"
      : skillMode === "all"
        ? "全选：全部技能参与索引，无需单独勾选。"
        : "按需：仅勾选的技能会参与本对话。"

  return (
    <div style={styles.panelContent}>
      <div style={styles.modeSwitcher}>
        {(["auto", "all", "manual"] as const).map((mode) => (
          <button
            key={mode}
            style={{
              ...styles.modeBtn,
              background: skillMode === mode ? tokens.accent : tokens.bgElevated,
              color: skillMode === mode ? tokens.userBubbleText : tokens.textSecondary,
              borderColor: skillMode === mode ? tokens.accent : tokens.border,
            }}
            onClick={() => handleModeChange(mode)}
            title={
              mode === "auto"
                ? "自动匹配当前站点和消息"
                : mode === "all"
                  ? "注入所有技能索引"
                  : "仅使用勾选技能"
            }
          >
            {modeLabels[mode]}
          </button>
        ))}
      </div>
      <div
        style={{
          fontSize: 10,
          color: tokens.textMuted,
          lineHeight: 1.4,
          marginBottom: 8,
        }}
      >
        {skillModeHint}
      </div>

      <div
        style={{
          fontSize: 10,
          color: tokens.textSecondary,
          lineHeight: 1.4,
          marginBottom: 8,
          padding: "6px 8px",
          background: tokens.accentSoft,
          borderRadius: tokens.radiusSm,
          border: `1px solid ${tokens.border}`,
        }}
      >
        <strong style={{ color: tokens.accentText }}>安装技能（推荐）</strong>
        <div style={{ marginTop: 3 }}>
          GitHub 仓库：下载 ZIP → <strong>导入 ZIP</strong>；或解压后用{" "}
          <strong>导入文件夹</strong>。单文件 skill 用「导入」.md。
        </div>
        <div style={{ marginTop: 3, color: tokens.textMuted }}>
          {state.nativeDocuments ? "桌面只导入 SKILL.md 文本。文件夹和 ZIP 需在桌面选择并确认，不安装脚本或附件。" : "勿用「场景」里的「应用安全审查」装技能 — 那会限制本对话工具。"}
        </div>
      </div>

      <div style={styles.skillToolbar}>
        <button
          style={styles.skillToolbarBtn}
          onClick={() => chrome.runtime.sendMessage({ type: "skill.refresh" })}
          title={state.nativeDocuments ? "刷新已保存的本机技能" : "重新扫描本机技能目录"}
        >
          ↻ 刷新
        </button>
        <button
          style={styles.skillToolbarBtn}
          onClick={() => fileInputRef.current?.click()}
          title="从文件导入 .md"
        >
          📁 导入
        </button>
        <button
          style={styles.skillToolbarBtn}
          onClick={() => state.nativeDocuments ? pickDesktopSkill("skill.import-folder") : zipInputRef.current?.click()}
          title="从 ZIP 导入文件夹技能"
        >
          📦 导入 ZIP
        </button>
        <button
          style={styles.skillToolbarBtn}
          onClick={() => state.nativeDocuments ? pickDesktopSkill("skill.import-path") : setShowPathImport(!showPathImport)}
          title="从文件夹导入"
        >
          📂 导入文件夹
        </button>
        {!state.nativeDocuments && <button
          style={styles.skillToolbarBtn}
          onClick={() => setShowUrlImport(!showUrlImport)}
          title="从 URL 导入"
        >
          🔗 URL
        </button>}
        <input
          ref={fileInputRef}
          type="file"
          accept=".md,.markdown"
          style={{ display: "none" }}
          onChange={(e) => {
            const file = e.target.files?.[0]
            if (file) handleImportFile(file)
          }}
        />
        <input
          ref={zipInputRef}
          type="file"
          accept=".zip"
          style={{ display: "none" }}
          onChange={(e) => {
            const file = e.target.files?.[0]
            if (file) handleImportZip(file)
          }}
        />
      </div>

      {!state.nativeDocuments && showUrlImport && (
        <div style={styles.urlImportRow}>
          <input
            style={styles.urlImportInput}
            type="url"
            placeholder="https://...skill.md"
            value={importUrl}
            onChange={(e) => setImportUrl(e.target.value)}
            onKeyDown={(e) => e.key === "Enter" && handleUrlImport()}
          />
          <button style={styles.skillToolbarBtn} onClick={handleUrlImport}>
            安装
          </button>
        </div>
      )}

      {!state.nativeDocuments && showPathImport && (
        <div style={styles.urlImportRow}>
          <input
            style={styles.urlImportInput}
            type="text"
            placeholder="~/.claude/skills/datayes-api-search 或绝对路径"
            value={pathInput}
            onChange={(e) => setPathInput(e.target.value)}
            onKeyDown={(e) => e.key === "Enter" && handlePathImport()}
          />
          <button style={styles.skillToolbarBtn} onClick={handlePathImport}>
            导入
          </button>
        </div>
      )}

      <div
        style={styles.dropZone}
        onDragOver={(e) => e.preventDefault()}
        onDrop={handleDrop}
      >
        {skillList.length === 0 && (
          <div style={styles.emptyText}>暂无技能，拖拽 .md 文件或点击导入</div>
        )}
      </div>

      {groupedSkills.map(([groupName, skills]) => (
        <div key={groupName}>
          <div style={styles.groupHeader}>{groupName}</div>
          {skills.map((skill) => {
            const active = state.activeSkillIds.includes(skill.name)
            return (
              <div
                key={skill.name}
                style={{
                  ...styles.skillRow,
                  background: skillManual && active ? tokens.bgActive : "transparent",
                }}
              >
                {skillManual ? (
                  <input
                    type="checkbox"
                    checked={active}
                    onChange={() => {
                      const activeSkillIds = active
                        ? state.activeSkillIds.filter((id) => id !== skill.name)
                        : [...state.activeSkillIds, skill.name]
                      dispatch({ type: "TOGGLE_SKILL", skillId: skill.name })
                      if (state.activeThreadId) {
                        chrome.runtime.sendMessage({
                          ...taskSelection(state),
                          updates: { active_skill_ids: activeSkillIds },
                        })
                      }
                    }}
                    style={{ marginRight: 8, flexShrink: 0 }}
                    title="勾选后参与本对话"
                  />
                ) : (
                  <span
                    style={{
                      width: 16,
                      textAlign: "center",
                      color: tokens.textMuted,
                      fontSize: 11,
                      flexShrink: 0,
                      marginRight: 4,
                    }}
                    title={
                      skillMode === "all"
                        ? "全选模式：全部参与索引"
                        : "自动模式：由匹配决定，与勾选无关"
                    }
                    aria-hidden
                  >
                    {skillMode === "all" ? "◎" : "◇"}
                  </span>
                )}
                <div style={{ flex: 1, minWidth: 0 }}>
                  <div
                    style={{
                      fontSize: 12,
                      fontWeight: 500,
                      display: "flex",
                      alignItems: "center",
                      gap: 4,
                    }}
                  >
                    {skill.name}
                    {skill.site && <span style={styles.siteBadge}>{skill.site}</span>}
                  </div>
                  <div
                    style={{
                      fontSize: 11,
                      color: tokens.textSecondary,
                      overflow: "hidden",
                      textOverflow: "ellipsis",
                      whiteSpace: "nowrap",
                    }}
                  >
                    {skill.description}
                  </div>
                </div>
                {skill.builtin && <span style={styles.badge}>内置</span>}
                {!skill.builtin && (
                  <div
                    style={{ position: "relative" }}
                    ref={menuOpen === skill.name ? menuRef : undefined}
                  >
                    <button
                      style={styles.menuBtn}
                      onClick={() => setMenuOpen(menuOpen === skill.name ? null : skill.name)}
                      title="更多操作"
                    >
                      ···
                    </button>
                    {menuOpen === skill.name && (
                      <div style={styles.menuDropdown}>
                        <button style={styles.menuItem} onClick={() => handleExport(skill.name)}>
                          📤 导出
                        </button>
                        <button
                          style={{ ...styles.menuItem, color: tokens.danger }}
                          onClick={() => handleDelete(skill.name)}
                        >
                          删除
                        </button>
                      </div>
                    )}
                  </div>
                )}
              </div>
            )
          })}
        </div>
      ))}
    </div>
  )
}

// ── Helpers ────────────────────────────────────────────────────────────────

async function readDirectoryEntry(dirEntry: FileSystemDirectoryEntry): Promise<File[]> {
  const files: File[] = []
  const folderName = dirEntry.name

  async function readDir(entry: FileSystemDirectoryEntry, prefix: string): Promise<void> {
    const reader = entry.createReader()
    const readBatch = (): Promise<FileSystemEntry[]> => {
      return new Promise((resolve) => {
        reader.readEntries((entries) => resolve(entries))
      })
    }

    let batch = await readBatch()
    while (batch.length > 0) {
      for (const e of batch) {
        if (e.isFile) {
          const file = await new Promise<File>((resolve) => {
            ;(e as FileSystemFileEntry).file(resolve)
          })
          ;(file as File & { webkitRelativePath: string }).webkitRelativePath = prefix + e.name
          files.push(file)
        } else if (e.isDirectory) {
          await readDir(e as FileSystemDirectoryEntry, prefix + e.name + "/")
        }
      }
      batch = await readBatch()
    }
  }

  await readDir(dirEntry, folderName + "/")
  return files
}

function groupBy<T>(arr: T[], key: keyof T): Record<string, T[]> {
  return arr.reduce(
    (acc, item) => {
      const k = String(item[key] ?? "unknown")
      if (!acc[k]) acc[k] = []
      acc[k].push(item)
      return acc
    },
    {} as Record<string, T[]>,
  )
}

// ── Styles (panel body only) ───────────────────────────────────────────────

const styles: Record<string, React.CSSProperties> = {
  panel: {
    borderTop: `1px solid ${tokens.border}`,
    background: tokens.bgMuted,
    // Apps「添加应用」needs room for search + policy + short list
    maxHeight: 320,
    overflowY: "auto",
    flexShrink: 0,
  },
  panelHeader: {
    position: "sticky",
    top: 0,
    zIndex: 2,
    display: "flex",
    alignItems: "center",
    justifyContent: "space-between",
    gap: 8,
    padding: "6px 12px",
    background: tokens.bgElevated,
    borderBottom: `1px solid ${tokens.border}`,
  },
  panelTitle: {
    fontSize: 15,
    fontWeight: 600,
    color: tokens.text,
    fontFamily: tokens.font,
  },
  panelCloseBtn: {
    border: `1px solid ${tokens.border}`,
    borderRadius: tokens.radiusPill,
    background: tokens.bgMuted,
    color: tokens.textSecondary,
    fontSize: 11,
    fontWeight: 500,
    padding: "3px 10px",
    cursor: "pointer",
    fontFamily: tokens.font,
    flexShrink: 0,
  },
  panelContent: {
    padding: "10px 12px",
  },
  emptyText: {
    color: tokens.textSecondary,
    fontSize: 12,
    textAlign: "center",
    padding: 12,
  },
  tabRow: {
    display: "flex",
    alignItems: "center",
    padding: "3px 0",
    cursor: "pointer",
    fontSize: 12,
  },
  tabTitle: {
    flex: 1,
    overflow: "hidden",
    textOverflow: "ellipsis",
    whiteSpace: "nowrap",
  },
  tabUrl: {
    color: tokens.textMuted,
    fontSize: 10,
    fontFamily: tokens.fontMono,
  },
  groupHeader: {
    fontSize: 11,
    fontWeight: 600,
    fontFamily: tokens.fontMono,
    color: tokens.accent,
    marginBottom: 2,
  },
  historyRow: {
    display: "flex",
    alignItems: "center",
    padding: "2px 0",
  },
  skillRow: {
    display: "flex",
    alignItems: "center",
    padding: "6px 0",
    borderBottom: `1px solid ${tokens.bgMuted}`,
  },
  badge: {
    fontSize: 10,
    background: tokens.bgMuted,
    color: tokens.textSecondary,
    padding: "1px 6px",
    borderRadius: tokens.radiusSm,
  },
  skillToolbar: {
    display: "flex",
    flexWrap: "wrap",
    gap: 6,
    marginBottom: 8,
  },
  skillToolbarBtn: {
    whiteSpace: "nowrap",
    minHeight: 32,
    border: `1px solid ${tokens.border}`,
    borderRadius: tokens.radiusSm,
    background: tokens.bgElevated,
    padding: "3px 10px",
    fontSize: 11,
    cursor: "pointer",
  },
  urlImportRow: {
    display: "flex",
    gap: 4,
    marginBottom: 8,
  },
  urlImportInput: {
    flex: 1,
    border: `1px solid ${tokens.border}`,
    borderRadius: tokens.radiusSm,
    padding: "4px 8px",
    fontSize: 11,
    fontFamily: tokens.fontMono,
    outline: "none",
  },
  dropZone: {
    minHeight: 24,
  },
  menuBtn: {
    background: "none",
    border: "none",
    fontSize: 14,
    cursor: "pointer",
    padding: "0 4px",
    color: tokens.textMuted,
  },
  menuDropdown: {
    position: "absolute",
    right: 0,
    top: "100%",
    background: tokens.bgElevated,
    border: `1px solid ${tokens.borderStrong}`,
    borderRadius: tokens.radiusMenu,
    boxShadow: tokens.shadowLg,
    zIndex: 10,
    overflow: "hidden",
    padding: 4,
    minWidth: 120,
  },
  menuItem: {
    display: "block",
    width: "100%",
    border: "none",
    background: "transparent",
    borderRadius: tokens.radiusMd,
    padding: "8px 12px",
    fontSize: 12,
    cursor: "pointer",
    textAlign: "left" as const,
    whiteSpace: "nowrap" as const,
    color: tokens.text,
    fontFamily: tokens.font,
  },
  modeSwitcher: {
    display: "flex",
    gap: 0,
    marginBottom: 8,
    borderRadius: tokens.radiusSm,
    overflow: "hidden",
    border: `1px solid ${tokens.border}`,
  },
  modeBtn: {
    flex: 1,
    border: "none",
    borderRight: `1px solid ${tokens.border}`,
    padding: "4px 0",
    fontSize: 11,
    cursor: "pointer",
    background: tokens.bgElevated,
  },
  siteBadge: {
    fontSize: 10,
    background: tokens.accentSoft,
    color: tokens.accentText,
    padding: "0px 4px",
    borderRadius: tokens.radiusSm,
    fontWeight: 400,
  },
}
