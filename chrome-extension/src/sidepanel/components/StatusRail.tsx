import { exportObsidian } from "../utils/obsidian-export"
import { openWorkbench } from "../navigation/open-workbench"
import { rememberFocusReturn } from "../navigation/focus-return"
// StatusRail — Zone A (UIUX v2 PR1)
// Compact new conversation · connection · thread switcher · ⋯ menu

import { useState, useRef, useEffect, type CSSProperties } from "react"
import { ThreadList } from "./ThreadList"
import { ChatContextControls } from "./ChatContextControls"
import { useAgentStore } from "../store/agentStore"
import { threadHistoryRequestId } from "../../utils/thread-history"
import type { ConnectionState, CapabilityLevel } from "../types"
import {
  tokens,
  connectionColor,
  connectionLabel,
  connectionDotShadow,
} from "../ui/tokens"
import { resolveTaskRelationship } from "../utils/task-relationship"
import { TaskRelationshipNav } from "./TaskRelationshipNav"
import { popupMenuStyles } from "../ui/popupMenuStyles"
import { ModeBadge } from "../ui/ModeBadge"
import { codingHandoffCopy } from "../coding-handoff/copy"

import {
  IconList,
  IconApps,
  IconCraft,
  IconDownload,
  IconNotebook,
  IconSave,
  IconBrain,
  IconLogs,
  IconSettings,
  IconAlert,
  IconSpinner,
  IconMore,
  IconNewChat,
  IconPin,
  IconExternal,
  CompanionMark,
} from "../ui/icons"
import { disarmAllFlags, trustStatusChip, trustStatusChipShort } from "./autopilot-tier"

export function StatusRail({
  compact,
  inConversation = true,
  onNewThread,
  onSelectHistory,
  connectionState,
  capabilityLevel,
  badgeLabel,
  onCraft,
  onOpenTab,
  onToggleLogs,
  onOpenNotebooklmImporter,
  onToast,
  onPopout,
  canPopout,
}: {
  compact: boolean
  inConversation?: boolean
  onNewThread: () => void
  onSelectHistory: () => void
  connectionState: ConnectionState
  capabilityLevel: CapabilityLevel
  badgeLabel: string
  onCraft: () => void
  onOpenTab?: () => void
  onToggleLogs: () => void
  onOpenNotebooklmImporter: () => void
  onToast?: (msg: string) => void
  /** #321 PR-2: pop the active thread into a dialog window (former ChatView bar). */
  onPopout: () => void
  canPopout: boolean
}) {
  const { state, dispatch } = useAgentStore()
  const railRef = useRef<HTMLDivElement>(null)
  useEffect(() => {
    const rail = railRef.current
    const workspace = rail?.closest<HTMLElement>(".cm-workspace-main")
    if (!rail || !workspace) return
    const measure = () => workspace.style.setProperty("--cm-status-height", `${rail.getBoundingClientRect().height}px`)
    measure()
    const observer = new ResizeObserver(measure)
    observer.observe(rail)
    return () => { observer.disconnect(); workspace.style.removeProperty("--cm-status-height") }
  }, [])

  const pinned = state.modePin === capabilityLevel
  const togglePin = () => {
    if (pinned) {
      dispatch({ type: "SET_MODE_PIN", pin: null })
      onToast?.("已取消钉住 — 层级可自动降级")
    } else {
      dispatch({ type: "SET_MODE_PIN", pin: capabilityLevel })
      onToast?.(`已钉住「${badgeLabel}」— 阻止自动降级`)
    }
  }
  const hasMessages = state.messages.length > 0 && !!state.activeThreadId
  const relationship = resolveTaskRelationship(state.activeThreadId, state.threads, state.fleet?.workers)
  const [nbState, setNbState] = useState<"idle" | "working" | "warning">("idle")
  const [nbTooltip, setNbTooltip] = useState<string>(
    "离线导出当前页为 Markdown（拖入 NotebookLM 作为来源）",
  )
  const [menuOpen, setMenuOpen] = useState(false)
  const menuRef = useRef<HTMLDivElement>(null)
  // useRef lock is mandatory: React state updates are async, so a rapid second click
  // within the same tick can pass the `nbState === "working"` guard before the first
  // setNbState commits — both fire sendMessage → double download. The ref is synchronous.
  const nbInflightRef = useRef(false)

  useEffect(() => {
    if (!menuOpen) return
    menuRef.current?.querySelector<HTMLButtonElement>('[role^="menuitem"]:not(:disabled)')?.focus()
    const onDoc = (e: MouseEvent) => {
      if (menuRef.current && !menuRef.current.contains(e.target as Node)) {
        setMenuOpen(false)
      }
    }
    document.addEventListener("mousedown", onDoc)
    return () => document.removeEventListener("mousedown", onDoc)
  }, [menuOpen])

  const resetNbIdle = (delay: number, immediate?: boolean) => {
    if (immediate) {
      setNbState("idle")
      setNbTooltip("离线导出当前页为 Markdown（拖入 NotebookLM 作为来源）")
      nbInflightRef.current = false
      return
    }
    setTimeout(() => {
      setNbState("idle")
      setNbTooltip("离线导出当前页为 Markdown（拖入 NotebookLM 作为来源）")
      nbInflightRef.current = false
    }, delay)
  }

  const runNotebooklmExport = async () => {
    if (nbInflightRef.current) return
    nbInflightRef.current = true
    setNbState("working")
    setNbTooltip("正在抽取页面内容…")

    // Race against a 30s timeout: if the service worker is killed mid-extraction
    // (MV3 lifecycle), the sendMessage promise may never resolve. Without this,
    // the button stays disabled forever. (Phase 4 review catch.)
    const timeout = new Promise<{ _timeout: true }>((resolve) =>
      setTimeout(() => resolve({ _timeout: true }), 30_000),
    )

    type ExportResponse = {
      ok?: boolean
      content?: string
      filename?: string
      truncated?: boolean
      error?: string
    }
    type RaceResult = ExportResponse | { _timeout: true } | undefined

    try {
      const res = (await Promise.race<RaceResult>([
        chrome.runtime.sendMessage({ type: "page.import_notebooklm" }) as Promise<ExportResponse>,
        timeout,
      ])) as RaceResult

      if (res && typeof res === "object" && "_timeout" in res) {
        setNbState("warning")
        setNbTooltip("导出超时（30s）— service worker 可能被挂起，请重试")
        resetNbIdle(6000)
        return
      }

      const r = res as ExportResponse | undefined
      if (r && r.ok && r.content) {
        const blob = new Blob([new TextEncoder().encode(r.content)], {
          type: "text/markdown",
        })
        const url = URL.createObjectURL(blob)
        const a = document.createElement("a")
        a.href = url
        a.download = r.filename || "notebooklm-export.md"
        document.body.appendChild(a)
        a.click()
        a.remove()
        setTimeout(() => URL.revokeObjectURL(url), 1000)
        if (r.truncated) {
          setNbState("warning")
          setNbTooltip("已导出（内容超过 200k 字符，已截断）")
          resetNbIdle(6000)
        } else {
          setNbTooltip("已导出 ✓")
          resetNbIdle(2500)
        }
      } else {
        const err = (r && r.error) || "导出失败"
        setNbState("warning")
        setNbTooltip(err)
        resetNbIdle(6000)
      }
    } catch (e: any) {
      setNbState("warning")
      setNbTooltip(`导出失败: ${e?.message || String(e)}`)
      resetNbIdle(6000)
    }
  }

  const closeMenu = () => setMenuOpen(false)
  const connLabel = connectionLabel(connectionState)
  const native = !!state.config.native_approval_policy || state.desktopLaunchOnly === true
  const unattendedArmed = !native && state.unattended?.armed === true
  const armFlags = {
    auto_approve_dangerous: state.config.auto_approve_dangerous === true,
    auto_approve_enterprise_tools: state.config.auto_approve_enterprise_tools === true,
    allow_all_schemes: state.config.allow_all_schemes === true,
  }
  const cruiseDetail = native ? null : trustStatusChip(armFlags, unattendedArmed)
  const cruiseLabel = native ? null : trustStatusChipShort(armFlags, unattendedArmed)
  const disarmCruise = () => {
    // Full disarm: unattended grant + cruise flags (clear_cruise on companion)
    chrome.runtime.sendMessage({ type: "security.unattended.disarm", clear_cruise: true })
    chrome.runtime.sendMessage({ type: "config.set", config: disarmAllFlags() })
  }

  // G1: no full-rail mode fill — badge carries mode; L1/L2 get a 3px accent line only.
  const modeLine =
    capabilityLevel === "browser"
      ? tokens.modeBrowserLine
      : capabilityLevel === "computer"
        ? tokens.modeComputerLine
        : null

  return (
    <div
      ref={railRef} className="cm-status-rail"
      role="banner"
      aria-label="状态栏"
      data-active-thread-id={state.activeThreadId || undefined}
      style={{
        ...railStyles.rail,
        ...(modeLine ? { boxShadow: `inset 0 -2px 0 ${modeLine}` } : null),
      }}
    >
      <button type="button" className="cm-icon-button cm-navigation-toggle" title="打开工作区导航" aria-label="打开工作区导航" aria-haspopup="dialog" onClick={() => window.dispatchEvent(new Event("cmspark:toggle-navigation"))}><IconList size={16} /><span style={{ fontSize: 12 }}>导航</span></button>
      {inConversation ? <TaskRelationshipNav relationship={relationship} onNavigate={parentId => {
        const id = threadHistoryRequestId(parentId)
        dispatch({ type: "SET_ACTIVE_THREAD", threadId: parentId, historyRequestId: id })
        chrome.runtime.sendMessage({ type: "thread.select", threadId: parentId, id })
      }} /> : <div className="cm-task-title">个人工作台</div>}
      {window.location.pathname !== "/tabs/workspace.html" && <button type="button" className="cm-icon-button cm-workbench-launch" aria-label="个人工作台" title="打开个人工作台" disabled={state.pendingSecurityConfirmations.length > 0 || ["running", "paused"].includes(state.computerTask?.status ?? "")} onClick={() => void openWorkbench("today")}><IconApps size={16} /><span className="cm-workbench-label">工作台</span></button>}
      {inConversation && (compact ? (
        <button type="button" className="cm-icon-button cm-header-new" title="新对话" aria-label="新对话" onClick={onNewThread}>
          <IconNewChat size={19} />
        </button>
      ) : (
        <ModeBadge level={capabilityLevel} label={badgeLabel} pinned={pinned} onTogglePin={togglePin} whisper />
      ))}
      {/* Brand point (small CompanionMark) — #321 PR-3: resident, no longer hidden
          on cruise / disconnect. Decorative (CompanionMark stays aria-hidden). */}
      <div className="cm-rail-brand" style={railStyles.brand} title="CMspark" aria-label="CMspark">
        <CompanionMark size={16} />
      </div>
      <div style={inConversation ? railStyles.cluster : {display: "none"}}>
      {!compact && <button
        type="button"
        style={{
          ...railStyles.ghostBtn,
          ...(canPopout ? {} : { opacity: 0.45, cursor: "not-allowed" }),
        }}
        title="弹出对话框"
        aria-label="弹出对话框"
        onClick={() => {
          if (canPopout) onPopout()
        }}
        disabled={!canPopout}
      >
        <IconExternal size={16} />
      </button>}
      <ThreadList onSelectHistory={onSelectHistory} />
      </div>
      {cruiseLabel && (
        <button
          type="button"
          style={railStyles.cruisePill}
          title={`${cruiseDetail}；左键解除，右键打开安全设置`}
          onClick={disarmCruise}
          onContextMenu={(e) => {
            e.preventDefault()
            dispatch({ type: "OPEN_SETTINGS_SECTION", section: "security" })
          }}
          aria-label={`${cruiseDetail}，点击解除`}
        >
          {cruiseLabel}
        </button>
      )}
      {connectionState === "connected" ? (
        <span
          className="cm-rail-connected" role="status"
          aria-label={connLabel}
          title={connLabel}
          style={railStyles.connDot}
        >
          <span
            style={{
              ...railStyles.statusDot,
              background: connectionColor(connectionState),
              boxShadow: connectionDotShadow(connectionState),
            }}
          />
        </span>
      ) : connectionState === "connecting" ? (
        /* Connecting: no bottom banner yet — keep the rail pill as the route to
           connection settings. */
        <button
          type="button"
          aria-label={connLabel}
          title="正在连接桌面端… 点击打开连接与配对设置"
          style={{
            ...railStyles.connPill,
            cursor: "pointer",
          }}
          onClick={() => {
            dispatch({ type: "OPEN_SETTINGS_SECTION", section: "connection" })
          }}
        >
          <span
            style={{
              ...railStyles.statusDot,
              background: connectionColor(connectionState),
              boxShadow: connectionDotShadow(connectionState),
            }}
          />
          <span style={railStyles.connLabel}>{connLabel}</span>
        </button>
      ) : (
        /* #321 PR-3: disconnected is a passive status in the rail — the single
           recovery CTA is DisconnectedBanner at the bottom (消双喊). Pairing /
           connection settings stay reachable via ⋯ → 设置. */
        <span
          role="status"
          aria-label={connLabel}
          title="桌面端未连接，可在底部重新连接或查看日志"
          style={railStyles.connPill}
        >
          <span
            style={{
              ...railStyles.statusDot,
              background: connectionColor(connectionState),
              boxShadow: connectionDotShadow(connectionState),
            }}
          />
          <span style={railStyles.connLabel}>{connLabel}</span>
        </span>
      )}
      {inConversation && state.activeThreadId && <ChatContextControls compact={compact} />}
      <button type="button" className="cm-icon-button cm-open-settings" title="设置" aria-label="设置"
        onClick={() => dispatch({ type: "SET_SETTINGS_OPEN", open: true })}>
        <IconSettings size={17} />
      </button>
      <div ref={menuRef} style={{ position: "relative", flexShrink: 0 }}
        onBlur={event => { if (event.relatedTarget && !event.currentTarget.contains(event.relatedTarget as Node)) closeMenu() }}>
        <button
          type="button"
          style={{
            ...railStyles.ghostBtn,
            ...(menuOpen || nbState === "warning"
              ? {
                  background: nbState === "warning" ? tokens.warningSoft : tokens.bgActive,
                  color: tokens.accentText,
                }
              : {}),
          }}
          onClick={() => setMenuOpen((v) => !v)}
          title="更多工具与设置"
          aria-label="更多工具与设置"
          aria-expanded={menuOpen}
          aria-haspopup="menu"
        >
          {nbState === "working" ? <IconSpinner size={15} /> : <IconMore size={15} />}
        </button>
        {menuOpen && (
          <div style={railStyles.menu} role="menu" aria-label="更多工具与设置" onKeyDown={event => {
            if (event.key === "Escape") {
              event.preventDefault()
              event.stopPropagation()
              closeMenu()
              menuRef.current?.querySelector<HTMLButtonElement>('button[aria-haspopup="menu"]')?.focus()
              return
            }
            if (!["ArrowDown", "ArrowUp", "Home", "End"].includes(event.key)) return
            const items = Array.from(event.currentTarget.querySelectorAll<HTMLButtonElement>('[role^="menuitem"]:not(:disabled)'))
            if (!items.length) return
            event.preventDefault()
            const current = items.indexOf(document.activeElement as HTMLButtonElement)
            const next = event.key === "Home" ? 0 : event.key === "End" ? items.length - 1 : (current + (event.key === "ArrowDown" ? 1 : -1) + items.length) % items.length
            items[next].focus()
          }}>
            {/* #321 PR-3: grouped IA — 会话 / 能力 / 诊断 */}
            {inConversation && <>
            <div role="presentation" style={railStyles.menuGroupLabel}>
              会话
            </div>
            {compact && <button type="button" role="menuitem" style={railStyles.menuItem} disabled={!canPopout} onClick={() => {
              closeMenu()
              onPopout()
            }}><IconExternal size={15} />弹出对话框</button>}
            <button
              type="button"
              role="menuitem"
              style={{
                ...railStyles.menuItem,
                opacity: hasMessages ? 1 : 0.45,
                cursor: hasMessages ? "pointer" : "not-allowed",
              }}
              disabled={!hasMessages}
              onClick={() => {
                if (!hasMessages) return
                closeMenu()
                onCraft()
              }}
            >
              <IconCraft size={14} />
              <span>提取技能</span>
            </button>
            <button
              type="button"
              role="menuitem"
              style={{
                ...railStyles.menuItem,
                opacity: hasMessages ? 1 : 0.45,
                cursor: hasMessages ? "pointer" : "not-allowed",
              }}
              disabled={!hasMessages}
              onClick={() => {
                if (!hasMessages || !state.activeThreadId) return
                closeMenu()
                exportObsidian(dispatch, {
                  type: "thread.export_obsidian",
                  thread_id: state.activeThreadId,
                  scope: "thread",
                  // Wave D/E: honor Settings exportIncludeReasoning on all export entrypoints (P0-2)
                  include_reasoning: state.exportIncludeReasoning === true,
                })
              }}
            >
              <IconDownload size={14} />
              <span>导出为 Markdown</span>
            </button>
            <button
              type="button"
              role="menuitem"
              style={{
                ...railStyles.menuItem,
                opacity: hasMessages ? 1 : 0.45,
                cursor: hasMessages ? "pointer" : "not-allowed",
              }}
              disabled={!hasMessages || state.summarizingThreadId === state.activeThreadId}
              onClick={() => {
                if (!hasMessages || !state.activeThreadId) return
                closeMenu()
                dispatch({ type: "SET_SUMMARIZING_THREAD", threadId: state.activeThreadId })
                exportObsidian(dispatch, {
                  type: "thread.export_obsidian",
                  thread_id: state.activeThreadId,
                  scope: "summary",
                  include_reasoning: state.exportIncludeReasoning === true,
                })
              }}
            >
              <IconBrain size={14} />
              <span>
                {state.summarizingThreadId === state.activeThreadId
                  ? "摘要导出中…"
                  : "导出摘要"}
              </span>
            </button>
            </>}
            <div role="presentation" style={railStyles.menuGroupLabel}>
              能力
            </div>
            {compact && (
              <button type="button" role="menuitemcheckbox" aria-checked={pinned} style={railStyles.menuItem} onClick={() => {
                togglePin()
                closeMenu()
              }}>
                <IconPin size={14} />
                <span>锁定「{badgeLabel}」能力</span>
              </button>
            )}
            <button type="button" role="menuitem" style={railStyles.menuItem} onClick={() => {
              closeMenu()
              window.dispatchEvent(new CustomEvent("cmspark:open-coding-handoff"))
            }}>
              <span>{codingHandoffCopy.productName}</span>
            </button>
            <button
              type="button"
              role="menuitem"
              style={railStyles.menuItem}
              onClick={() => {
                closeMenu()
                onOpenNotebooklmImporter()
              }}
            >
              <IconNotebook size={14} />
              <span>NotebookLM 导入</span>
            </button>
            <button
              type="button"
              role="menuitem"
              style={railStyles.menuItem}
              disabled={nbState === "working"}
              title={nbTooltip}
              onClick={() => {
                closeMenu()
                void runNotebooklmExport()
              }}
            >
              {nbState === "warning" ? <IconAlert size={14} /> : <IconSave size={14} />}
              <span>离线导出当前页</span>
            </button>
            {onOpenTab && (
              <button type="button" role="menuitem" style={railStyles.menuItem} onClick={() => {
                closeMenu()
                onOpenTab()
              }}>
                <IconExternal size={14} />
                <span>仅连接当前页</span>
              </button>
            )}
            <div role="presentation" style={railStyles.menuGroupLabel}>
              诊断
            </div>
            <button
              type="button"
              role="menuitem"
              style={railStyles.menuItem}
              onClick={() => {
                closeMenu()
                onToggleLogs()
              }}
            >
              <IconLogs size={14} />
              <span>日志</span>
            </button>
            <button
              type="button"
              role="menuitem"
              style={railStyles.menuItem}
              onClick={event => {
                rememberFocusReturn(event.currentTarget, menuRef.current?.querySelector<HTMLElement>('button[aria-haspopup="menu"]') ?? null)
                closeMenu()
                dispatch({ type: "SET_SETTINGS_OPEN", open: true })
              }}
            >
              <IconSettings size={14} />
              <span>设置</span>
            </button>
            <button
              type="button"
              role="menuitem"
              style={railStyles.menuItem}
              onClick={event => {
                rememberFocusReturn(event.currentTarget, menuRef.current?.querySelector<HTMLElement>('button[aria-haspopup="menu"]') ?? null)
                closeMenu()
                dispatch({ type: "OPEN_SETTINGS_SECTION", section: "secrets" })
              }}
            >
              <IconSettings size={14} />
              <span>密钥与环境</span>
            </button>
            {/* Discoverability: slash/copy only — no L0 Board Host entry; Board stays Autonomy (/board).
                BottomBar「更多」is deleted (#321 PR-1); never claim that path. */}
            <div style={railStyles.menuDivider} />
            <div
              role="note"
              style={{ ...railStyles.menuItem, color: tokens.textMuted, fontSize: 11, cursor: "default" }}
            >
              <span>对话工具 /装配　·　任务板 /board</span>
            </div>
          </div>
        )}
      </div>
    </div>
  )
}

const railStyles: Record<string, CSSProperties> = {
  rail: {
    position: "relative",
    display: "flex",
    alignItems: "center",
    justifyContent: "flex-start",
    gap: 2,
    padding: "6px 10px",
    boxSizing: "border-box",
    borderBottom: `1px solid ${tokens.border}`,
    background: tokens.bg,
    flexShrink: 0,
    minHeight: 48,
  },
  brand: {
    display: "flex",
    alignItems: "center",
    minWidth: 0,
    marginLeft: 2,
  },
  cluster: {
    display: "flex",
    alignItems: "center",
    gap: 0,
    flexShrink: 0,
    marginLeft: "auto",
  },
  ghostBtn: {
    width: 32,
    height: 32,
    border: "none",
    background: "transparent",
    borderRadius: tokens.radiusMd,
    color: tokens.text,
    cursor: "pointer",
    flexShrink: 0,
    display: "flex",
    alignItems: "center",
    justifyContent: "center",
    padding: 0,
    fontFamily: tokens.font,
  },
  cruisePill: {
    flexShrink: 1,
    minWidth: 0,
    display: "inline-flex",
    alignItems: "center",
    justifyContent: "center",
    maxWidth: 56,
    padding: "2px 8px",
    borderRadius: tokens.radiusPill,
    border: `1px solid ${tokens.dangerBorder}`,
    background: tokens.dangerSoft,
    color: tokens.danger,
    fontSize: 11,
    fontWeight: 600,
    fontFamily: tokens.font,
    cursor: "pointer",
    overflow: "hidden",
    textOverflow: "ellipsis",
    whiteSpace: "nowrap",
  },
  connDot: {
    width: 28,
    height: 28,
    padding: 0,
    border: "none",
    background: "transparent",
    borderRadius: tokens.radiusMd,
    display: "inline-flex",
    alignItems: "center",
    justifyContent: "center",
    flexShrink: 0,
  },
  connPill: {
    display: "inline-flex",
    alignItems: "center",
    gap: 4,
    padding: "2px 6px",
    borderRadius: tokens.radiusPill,
    background: tokens.bgMuted,
    border: "none",
    flexShrink: 1,
    minWidth: 0,
    maxWidth: 72,
  },
  connLabel: {
    fontSize: 11,
    fontWeight: 500,
    color: tokens.textSecondary,
    letterSpacing: "-0.01em",
    overflow: "hidden",
    textOverflow: "ellipsis",
    whiteSpace: "nowrap" as const,
  },
  // Phase 2b: shared popup density (lock-step with ThreadList)
  menu: {
    ...popupMenuStyles.menu,
    maxHeight: "min(360px, calc(100dvh - 64px))",
    minWidth: 220, // keep rail menu slightly wider than card menus
    position: "absolute",
    right: 0,
    top: "calc(100% + 6px)",
    zIndex: 50,
  },
  menuItem: popupMenuStyles.menuItem,
  menuDivider: popupMenuStyles.menuDivider,
  /** #321 PR-3: ⋯ menu group header (会话 / 能力 / 诊断) */
  menuGroupLabel: {
    fontSize: 11,
    fontWeight: 600,
    letterSpacing: "0.04em",
    color: tokens.textMuted,
    padding: "8px 11px 2px",
    textTransform: "none" as const,
  },
  statusDot: {
    width: 7,
    height: 7,
    borderRadius: "50%",
    flexShrink: 0,
  },
}
