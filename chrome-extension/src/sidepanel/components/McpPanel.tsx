// MCP servers panel — mirrors SkillsPanel layout for consistency.
// Shows configured MCP servers, their connection status, exposed tools, and lets the
// user toggle per-thread enable mode (auto/all/manual) plus open the add/edit form.

import { useState } from "react"
import { useAgentStore } from "../store/agentStore"
import type { McpServerMeta, McpSelectionMode } from "../types"
import { tokens } from "../ui/tokens"
import { popupMenuStyles } from "../ui/popupMenuStyles"
import { nativeMcpSelection, useMcpChange } from "./useMcpChange"

const STATUS_COLORS: Record<string, string> = {
  connected: tokens.success,
  connecting: tokens.warning,
  disconnected: tokens.textMuted,
  error: tokens.danger,
  dead: tokens.textSecondary,
}

const STATUS_LABELS: Record<string, string> = {
  connected: "已连接",
  connecting: "连接中",
  disconnected: "未连接",
  error: "错误",
  dead: "已停止",
}

const TRUST_LABELS: Record<string, string> = {
  manual: "每次确认",
  "first-use": "首次确认",
  trusted: "信任",
}

export function McpPanel() {
  const { state, dispatch } = useAgentStore()
  const [expanded, setExpanded] = useState<Set<string>>(new Set())
  const [menuOpen, setMenuOpen] = useState<string | null>(null)

  const { native, send, notice, disabled } = useMcpChange(state)
  const mcpEnabled = state.companionConfig?.mcp_enabled ?? false
  const canSelect = !!state.activeThreadId && !state.isProcessing &&
    state.threads.find(t => t.id === state.activeThreadId)?.execution_policy !== "plan_readonly"

  const toggleExpand = (name: string) => {
    setExpanded((prev) => {
      const next = new Set(prev)
      if (next.has(name)) next.delete(name)
      else next.add(name)
      return next
    })
  }

  const handleModeChange = (mode: McpSelectionMode) => {
    dispatch({ type: "SET_MCP_SELECTION_MODE", mode })
    if (state.activeThreadId) {
      chrome.runtime.sendMessage({
        type: "thread.update",
        threadId: state.activeThreadId,
        updates: { mcp_selection_mode: mode },
      })
    }
  }

  const handleToggleServer = (name: string, enabledInConfig: boolean) => {
    // Toggle the config-level enabled flag (not the per-thread active set)
    send({
      type: "mcp.toggle_server",
      name,
      enabled: !enabledInConfig,
    })
  }

  const handleToggleGlobal = () => {
    send({
      type: "mcp.toggle_enabled",
      enabled: !mcpEnabled,
    })
  }

  const handleToggleActive = (name: string) => {
    if (native) {
      const selection = nativeMcpSelection(state, name)
      if (selection && canSelect && mcpEnabled) send(selection)
      return
    }
    const next = state.activeMcpServerIds.includes(name)
      ? state.activeMcpServerIds.filter((id) => id !== name)
      : [...state.activeMcpServerIds, name]
    dispatch({ type: "TOGGLE_MCP_SERVER", serverName: name })
    if (state.activeThreadId) {
      chrome.runtime.sendMessage({
        type: "thread.update",
        threadId: state.activeThreadId,
        updates: { active_mcp_server_ids: next },
      })
    }
  }

  const handleEdit = (name: string) => {
    dispatch({ type: "OPEN_MCP_SERVER_FORM", editing: name })
    setMenuOpen(null)
  }

  const handleDelete = (name: string) => {
    if (confirm(`确定删除 MCP server "${name}"？此操作不可撤销。`)) {
      send({ type: "mcp.delete", name })
    }
    setMenuOpen(null)
  }

  const handleAdd = () => {
    dispatch({ type: "OPEN_MCP_SERVER_FORM", editing: null })
  }

  const handleRefresh = () => {
    chrome.runtime.sendMessage({ type: "mcp.list" })
    if (native && state.connectionState === "connected") chrome.runtime.sendMessage({ type: "config.get" })
  }

  // #230 切片 A：撤销**本连接**已授予的首次确认与整服信任。
  // 只影响当前连接派生的会话；其他连接、其他会话的授权不动。
  const handleRevokeConfirm = (name: string) => {
    chrome.runtime.sendMessage({ type: "mcp.confirm.revoke", server: name })
    chrome.runtime.sendMessage({ type: "mcp.list" })
  }

  const modeLabels: Record<string, string> = { auto: "自动", all: "全部", manual: "按需" }
  const modeHints: Record<string, string> = {
    auto: "索引注入 system prompt，LLM 按需调用（无需勾选「当前」）",
    all: "所有已启用 server 的 tools 直接给 LLM（无需勾选「当前」）",
    manual: "仅勾选「当前」的 server 暴露工具",
  }
  const mcpMode = state.mcpSelectionMode || "auto"

  return (
    <div style={styles.panelContent}>
      {/* Global MCP kill-switch — master toggle above everything else.
          When off, McpManager refuses to start any client, so server cards
          below show "未连接" regardless of their per-server enabled flag. */}
      <div style={styles.globalToggleRow}>
        <label style={styles.globalToggleLabel} title={native ? "仅管理桌面已分享的 MCP 服务" : "全局 MCP 总开关：关闭后所有 server 都不会启动"}>
          <input
            type="checkbox"
            disabled={disabled}
            checked={mcpEnabled}
            onChange={handleToggleGlobal}
            style={{ marginRight: 6 }}
          />
          <span style={{ fontWeight: 500 }}>{native ? "已分享的 MCP 服务" : "全局 MCP"}</span>
        </label>
        {!mcpEnabled && (
          <span style={styles.globalOffHint}>{native ? "未启用" : "已关闭 · server 不会启动"}</span>
        )}
      </div>

      {native && <>
        <div style={{fontSize:12,lineHeight:1.6,color:tokens.textSecondary}}>
          {state.connectionState !== "connected" ? "请先连接桌面端。" :
           !canSelect ? "请先打开可使用工具的空闲对话。" :
           "勾选本对话可申请的本地服务。仅本机模型可请求，运行和回传结果都需在桌面逐次确认。"}
        </div>
        {notice && <span role="status" style={{fontSize:12,color:tokens.text}}>{notice}</span>}
      </>}
      <div style={{ ...styles.mcpBody, opacity: mcpEnabled || native ? 1 : 0.5, pointerEvents: mcpEnabled || native ? "auto" : "none" }}>
        {/* Mode switcher */}
        <div style={styles.modeSwitcher}>
          {native ? <strong style={{fontSize:12,color:tokens.text}}>本对话 · 手动选择</strong> : (["auto", "all", "manual"] as const).map((mode) => (
            <button
              key={mode}
              style={{
                ...styles.modeBtn,
                background: mcpMode === mode ? tokens.accent : tokens.bgElevated,
                color: mcpMode === mode ? tokens.bgElevated : tokens.textSecondary,
                borderColor: mcpMode === mode ? tokens.accent : tokens.border,
              }}
              onClick={() => handleModeChange(mode)}
              title={modeHints[mode]}
            >
              {modeLabels[mode]}
            </button>
          ))}
          <button
            style={{ ...styles.modeBtn, marginLeft: "auto", minWidth: "auto" }}
            onClick={handleRefresh}
            title="刷新 MCP 状态"
          >
            ↻
          </button>
        </div>
        {!native && <div style={{ fontSize: 10, color: tokens.textMuted, lineHeight: 1.4, marginBottom: 6 }}>
          {modeHints[mcpMode]}
        </div>}

        {/* Server list */}
        {state.mcpServers.length === 0 && (
          <div style={styles.emptyText}>
            {native ? "还没有共享服务。可从桌面分享连接，或申请添加匿名连接。" : "尚未配置 MCP server。点击下方按钮添加，让 agent 接入 filesystem / git / 数据库等外部工具。"}
          </div>
        )}

        {state.mcpServers.map((server) => (
          <ServerCard
            key={server.name}
            server={server}
            native={native}
            disabled={disabled}
            canSelect={mcpEnabled && canSelect}
            selectionMode={native ? "manual" : state.mcpSelectionMode}
            activeInThread={(!native || (mcpMode==="manual" && server.transport==="stdio" && server.enabled && mcpEnabled)) && state.activeMcpServerIds.includes(server.name)}
            expanded={expanded.has(server.name)}
            menuOpen={menuOpen === server.name}
            onToggleExpand={() => toggleExpand(server.name)}
            onToggleEnabled={() => handleToggleServer(server.name, server.enabled)}
            onToggleActive={() => handleToggleActive(server.name)}
            onEdit={() => handleEdit(server.name)}
            onDelete={() => handleDelete(server.name)}
            onMenuToggle={() => setMenuOpen(menuOpen === server.name ? null : server.name)}
            onRevokeConfirm={() => handleRevokeConfirm(server.name)}
          />
        ))}
      </div>

      {/* Add button */}
      <button style={styles.addBtn} disabled={disabled} onClick={handleAdd}>
        + 添加 MCP Server
      </button>
    </div>
  )
}

interface ServerCardProps {
  native: boolean
  disabled: boolean
  canSelect: boolean
  server: McpServerMeta
  selectionMode: McpSelectionMode
  activeInThread: boolean
  expanded: boolean
  menuOpen: boolean
  onToggleExpand: () => void
  onToggleEnabled: () => void
  onToggleActive: () => void
  onEdit: () => void
  onDelete: () => void
  onMenuToggle: () => void
  onRevokeConfirm: () => void
}

function ServerCard(props: ServerCardProps) {
  const { server, selectionMode, activeInThread, expanded, menuOpen, native } = props
  const status = server.connection.status
  const transportLabel = server.transport === "stdio" ? "本地" : "远程"
  const enabledInThread = selectionMode === "all" || (selectionMode === "manual" && activeInThread) || selectionMode === "auto"

  return (
    <div
      style={{
        ...styles.serverCard,
        background: enabledInThread ? tokens.bgActive : tokens.bgMuted,
        opacity: server.enabled ? 1 : 0.55,
        borderColor: status === "error" || status === "dead" ? tokens.danger : tokens.border,
      }}
    >
      <div style={styles.cardHeader}>
        {!native && <span
          style={{ ...styles.statusDot, background: STATUS_COLORS[status] }}
          title={STATUS_LABELS[status] + (server.connection.last_error ? `: ${server.connection.last_error}` : "")}
        />}
        <div style={{ flex: 1, minWidth: 0 }}>
          <div style={styles.cardTitle}>
            <span style={{ fontWeight: 500 }}>{server.name}</span>
            <span style={styles.transportBadge}>{transportLabel}</span>
            <span style={styles.trustBadge}>信任：{TRUST_LABELS[server.trust_level]}</span>
            {Array.isArray(server.config?.security_capabilities) && server.config.security_capabilities.length > 0 && (
              <span
                style={styles.capBadge}
                title={`声明的安全能力（§6.3 能力门）：${server.config.security_capabilities.join(", ")}`}
              >
                🔒 {server.config.security_capabilities.join("/")}
              </span>
            )}
          </div>
          <div style={styles.cardMeta}>
            {server.tools.length > 0 && <span>🛠 {server.tools.length} 工具</span>}
            {native ? <span>{server.transport==="http" ? "仅桌面可运行" : "按次启动"}</span> : <button
              style={styles.revokeBtn}
              onClick={(e) => {
                e.stopPropagation()
                props.onRevokeConfirm()
              }}
              title="撤销本次连接已授予的首次确认与整服信任（只影响当前连接）"
            >
              撤销本会话授权
            </button>}
            {server.capabilities.resources && <span>📦 资源</span>}
            {server.capabilities.prompts && <span>💬 提示词</span>}
            {server.connection.restart_count > 0 && (
              <span style={{ color: tokens.warning }}>↻ 重启 {server.connection.restart_count}</span>
            )}
          </div>
        </div>
        <label
          style={styles.enabledToggle}
          title={server.enabled ? "已启用（点击关闭）" : "已停用（点击启用）"}
          onClick={(e) => e.stopPropagation()}
        >
          <input
            type="checkbox"
            disabled={props.disabled}
            checked={server.enabled}
            onChange={props.onToggleEnabled}
            style={{ marginRight: 4 }}
          />
          启用
        </label>
        {selectionMode === "manual" && (!native || server.transport==="stdio") && (
          <label style={styles.activeToggle} title="在此线程激活" onClick={(e) => e.stopPropagation()}>
            <input
              type="checkbox"
              disabled={props.disabled || (native && (!props.canSelect || !server.enabled))}
              checked={activeInThread}
              onChange={props.onToggleActive}
              style={{ marginRight: 4 }}
            />
            当前
          </label>
        )}
        {!native && <button
          style={styles.expandBtn}
          onClick={props.onToggleExpand}
          title={expanded ? "收起" : "展开工具列表"}
        >
          {expanded ? "▾" : "▸"}
        </button>}
        <button disabled={props.disabled} style={styles.menuBtn} onClick={props.onMenuToggle} title="更多操作">
          ···
        </button>
        {menuOpen && !props.disabled && (
          <div style={styles.menuDropdown}>
            <button style={styles.menuItem} onClick={props.onEdit}>✏️ 编辑</button>
            <button
              style={{ ...styles.menuItem, color: tokens.danger }}
              onClick={props.onDelete}
            >
              🗑️ 删除
            </button>
          </div>
        )}
      </div>

      {expanded && (
        <div style={styles.cardExpanded}>
          {server.connection.last_error && (
            <div style={styles.errorLine}>⚠ {server.connection.last_error}</div>
          )}
          {server.server_info?.name && (
            <div style={styles.serverInfoLine}>
              服务端：{server.server_info.name} {server.server_info.version ? `v${server.server_info.version}` : ""}
            </div>
          )}
          {server.tools.length === 0 && server.capabilities.tools && (
            <div style={styles.emptyMini}>工具列表为空</div>
          )}
          {status === "connected" && server.tools.length === 0 && !server.capabilities.tools && (
            <div style={styles.emptyMini}>此 server 未声明 tools 能力</div>
          )}
          {(status === "disconnected" || status === "connecting") && server.tools.length === 0 && (
            <div style={styles.emptyMini}>{STATUS_LABELS[status]}，无法获取工具列表</div>
          )}
          {server.tools.map((tool) => (
            <div key={tool.namespacedName} style={styles.toolRow}>
              <code style={styles.toolName}>{tool.name}</code>
              {tool.description && (
                <div style={styles.toolDesc}>{tool.description.slice(0, 120)}</div>
              )}
            </div>
          ))}
        </div>
      )}
    </div>
  )
}

const styles: Record<string, React.CSSProperties> = {
  panelContent: {
    padding: 8,
    display: "flex",
    flexDirection: "column",
    gap: 6,
  },
  globalToggleRow: {
    display: "flex",
    alignItems: "center",
    gap: 8,
    padding: "6px 8px",
    background: tokens.bgMuted,
    border: `1px solid ${tokens.border}`,
    borderRadius: 4,
  },
  globalToggleLabel: {
    display: "flex",
    alignItems: "center",
    fontSize: 12,
    color: tokens.textSecondary,
    cursor: "pointer",
  },
  globalOffHint: {
    fontSize: 10,
    color: tokens.textMuted,
  },
  mcpBody: {
    display: "flex",
    flexDirection: "column",
    gap: 6,
  },
  modeSwitcher: {
    display: "flex",
    gap: 4,
    marginBottom: 4,
  },
  modeBtn: {
    flex: 1,
    padding: "6px 8px",
    border: `1px solid ${tokens.borderStrong}`,
    borderRadius: 4,
    fontSize: 12,
    cursor: "pointer",
    background: tokens.bgElevated,
    color: tokens.textSecondary,
  },
  emptyText: {
    padding: "16px 8px",
    textAlign: "center",
    fontSize: 12,
    color: tokens.textSecondary,
    lineHeight: 1.5,
  },
  serverCard: {
    border: `1px solid ${tokens.border}`,
    borderRadius: 6,
    padding: 8,
    background: tokens.bgMuted,
  },
  cardHeader: {
    display: "flex",
    alignItems: "center",
    gap: 6,
    position: "relative",
  },
  statusDot: {
    width: 8,
    height: 8,
    borderRadius: "50%",
    flexShrink: 0,
  },
  cardTitle: {
    display: "flex",
    alignItems: "center",
    gap: 6,
    fontSize: 13,
    flexWrap: "wrap",
  },
  transportBadge: {
    fontSize: 10,
    padding: "1px 4px",
    borderRadius: 3,
    background: tokens.accentSoft,
    color: tokens.accentText,
  },
  trustBadge: {
    fontSize: 10,
    padding: "1px 4px",
    borderRadius: 3,
    background: tokens.warningSoft,
    color: tokens.warning,
  },
  capBadge: {
    fontSize: 10,
    padding: "1px 4px",
    borderRadius: 3,
    background: tokens.accentSoft,
    color: tokens.accentText,
  },
  revokeBtn: {
    border: `1px solid ${tokens.border}`,
    background: "transparent",
    color: tokens.textSecondary,
    borderRadius: 4,
    fontSize: 11,
    padding: "1px 6px",
    cursor: "pointer",
    // #230 切片 A：全局 MCP 关闭时正文容器是 pointer-events: none，撤销必须仍然点得中——
    // 撤销只收回本连接已授予的授权，不启动任何 server，不需要先打开全局开关。
    pointerEvents: "auto",
  },
  cardMeta: {
    display: "flex",
    gap: 8,
    fontSize: 11,
    color: tokens.textSecondary,
    marginTop: 2,
    flexWrap: "wrap",
  },
  enabledToggle: {
    fontSize: 10,
    color: tokens.textSecondary,
    display: "flex",
    alignItems: "center",
    cursor: "pointer",
  },
  activeToggle: {
    fontSize: 10,
    color: tokens.accent,
    display: "flex",
    alignItems: "center",
    cursor: "pointer",
  },
  expandBtn: {
    border: "none",
    background: "transparent",
    cursor: "pointer",
    padding: "2px 6px",
    fontSize: 14,
    color: tokens.textSecondary,
  },
  menuBtn: {
    border: "none",
    background: "transparent",
    cursor: "pointer",
    padding: "2px 4px",
    fontSize: 14,
    color: tokens.textSecondary,
    letterSpacing: -1,
  },
  menuDropdown: {
    ...popupMenuStyles.menu,
    position: "absolute" as const,
    right: 0,
    top: "100%",
    zIndex: 10,
    minWidth: 100,
  },
  menuItem: popupMenuStyles.menuItem,
  cardExpanded: {
    marginTop: 8,
    paddingTop: 8,
    borderTop: `1px dashed ${tokens.border}`,
  },
  errorLine: {
    fontSize: 11,
    color: tokens.danger,
    marginBottom: 4,
  },
  serverInfoLine: {
    fontSize: 11,
    color: tokens.textMuted,
    marginBottom: 4,
  },
  emptyMini: {
    fontSize: 11,
    color: tokens.textSecondary,
    fontStyle: "italic",
  },
  toolRow: {
    marginBottom: 6,
    padding: "4px 6px",
    background: tokens.bgElevated,
    borderRadius: 3,
    border: `1px solid ${tokens.border}`,
  },
  toolName: {
    fontSize: 11,
    color: tokens.accent,
    fontFamily: "ui-monospace, monospace",
  },
  toolDesc: {
    fontSize: 11,
    color: tokens.textSecondary,
    marginTop: 2,
  },
  addBtn: {
    marginTop: 6,
    padding: "8px 12px",
    border: `1px dashed ${tokens.accent}`,
    borderRadius: 6,
    background: "transparent",
    color: tokens.accent,
    cursor: "pointer",
    fontSize: 12,
  },
}
