// Settings → 编程助手 (Phase A minimal + ACP opt-in flag display)

import { useState, type CSSProperties } from "react"
import { tokens } from "../ui/tokens"
import { SectionHeader } from "../ui/SectionHeader"
import { codingHandoffCopy } from "../coding-handoff/copy"

type AcpAgent = {
  id: string
  display_name: string
  enabled: boolean
  command: string
  source?: "config" | "discovered"
}

/** Preset options for coding_handoff.local_terminal_app */
export const LOCAL_TERMINAL_APP_OPTIONS: Array<{ value: string; label: string }> = [
  { value: "auto", label: "系统自动（推荐）" },
  { value: "wt", label: "Windows Terminal" },
  { value: "cmd", label: "Windows 控制台 (cmd)" },
  { value: "Terminal", label: "Terminal.app（macOS）" },
  { value: "iTerm", label: "iTerm2" },
  { value: "Warp", label: "Warp（可能需粘贴任务）" },
  { value: "Alacritty", label: "Alacritty" },
  { value: "Kitty", label: "Kitty" },
  { value: "Ghostty", label: "Ghostty" },
]

type Props = {
  nativeReview?: boolean
  /** From companion config.acp.enabled when available */
  acpEnabled?: boolean
  maxConcurrentSessions?: 1 | 2 | 3 | 4
  onChangeMaxConcurrentSessions?: (value: 1 | 2 | 3 | 4) => void
  autoSuggest?: boolean
  /** Mode C: open host Terminal with interactive agent on start */
  openLocalTerminal?: boolean
  /** Mode C: preferred terminal app id or path */
  localTerminalApp?: string
  /** Last acp.list agents (discovery independent of master switch) */
  acpAgents?: AcpAgent[]
  onToggleAutoSuggest?: (v: boolean) => void
  onToggleAcp?: (v: boolean) => void
  onToggleOpenLocalTerminal?: (v: boolean) => void
  /** #432: embedded_terminal.enabled（默认关） */
  embeddedTerminal?: boolean
  onToggleEmbeddedTerminal?: (v: boolean) => void
  onChangeLocalTerminalApp?: (v: string) => void
}

let acpListReqSeq = 0

type ListCommand = "acp.rediscover" | "acp.adopt_discovered" | "acp.toggle_enabled"
function nextAcpListRequestId(type: ListCommand): string {
  const uuid = globalThis.crypto?.randomUUID?.()
  const prefix = type === "acp.rediscover" ? "acp-rediscover" : "acp-adopt"
  if (uuid) return `${prefix}-${uuid}`
  acpListReqSeq += 1
  return `${prefix}-${acpListReqSeq}-${Date.now()}`
}

type FlashNotice = { text: string; tone: "status" | "alert" }

export function CodingHandoffSettingsSection({
  nativeReview = false,
  acpEnabled = false,
  maxConcurrentSessions = 1,
  onChangeMaxConcurrentSessions,
  autoSuggest = true,
  openLocalTerminal = false,
  localTerminalApp = "auto",
  acpAgents = [],
  onToggleAutoSuggest,
  onToggleAcp,
  onToggleOpenLocalTerminal,
  embeddedTerminal = false,
  onToggleEmbeddedTerminal,
  onChangeLocalTerminalApp,
}: Props) {
  const [busy, setBusy] = useState<"none" | "rediscover" | "adopt">("none")
  const [flash, setFlash] = useState<FlashNotice | null>(null)

  const runList = (type: ListCommand, label: string) => {
    if (busy !== "none") return
    const reqId = nextAcpListRequestId(type)
    setBusy(type === "acp.rediscover" ? "rediscover" : "adopt")
    const needsApproval = nativeReview && type !== "acp.rediscover"
    setFlash(needsApproval ? { text: "请在桌面的「程序与工具」核对本次更改。", tone: "status" } : null)
    let settled = false
    let timer: ReturnType<typeof setTimeout> | null = null
    const cleanup = () => {
      if (timer != null) {
        clearTimeout(timer)
        timer = null
      }
      chrome.runtime?.onMessage?.removeListener?.(onMessage)
    }
    const finish = (text: string, tone: FlashNotice["tone"]) => {
      if (settled) return
      settled = true
      cleanup()
      setBusy("none")
      setFlash({ text, tone })
    }
    const onMessage = (msg: any) => {
      if (settled || !msg || typeof msg !== "object") return
      if (msg.type === "thread.mutation.connection" && msg.state !== "connected") {
        finish("连接已断开，操作结果未知，请重连后刷新核对", "alert")
        return
      }
      const msgId = typeof msg.id === "string" && msg.id.length > 0 ? msg.id : null
      if (nativeReview && msgId !== reqId) return
      if (msgId && msgId !== reqId) return
      if (msg.type === "acp.list") {
        if (type === "acp.adopt_discovered") {
          const adopted = typeof msg.adopted === "number" ? msg.adopted : null
          finish(
            nativeReview ? `已分享 ${adopted ?? 0} 个编程助手` :
              adopted === null ? label : adopted > 0 ? `已写入 ${adopted} 项配置` : "未发现需新增写入的编程助手",
            "status",
          )
        } else {
          finish(label, "status")
        }
        return
      }
      if (msg.type === "error") {
        const owned = msgId === reqId || (!msgId && (msg.request_type === type || (!msg.request_type && msg.family === "acp")))
        if (owned) {
          finish(typeof msg.error === "string" && msg.error ? msg.error : "操作失败，请稍后重试", "alert")
        }
      }
    }
    chrome.runtime?.onMessage?.addListener?.(onMessage)
    timer = setTimeout(() => {
      finish("操作结果未知，请检查 Companion 连接后刷新核对", "alert")
    }, needsApproval ? 95_000 : 10000)
    try {
      const request = type === "acp.toggle_enabled" ? { type, id: reqId, enabled: !acpEnabled } : { type, id: reqId }
      chrome.runtime.sendMessage(request, (resp?: { ok?: boolean; error?: string }) => {
        const channel = chrome.runtime?.lastError?.message
        if (channel || resp?.ok === false) {
          finish(channel || resp?.error || "请求未送达，请检查 Companion 连接", "alert")
        }
      })
    } catch (err) {
      finish(err instanceof Error ? err.message : "请求未送达，请检查 Companion 连接", "alert")
    }
  }

  if (nativeReview) {
    return (
      <div style={styles.wrap}>
        <SectionHeader title={codingHandoffCopy.settingsTitle} />
        <p style={styles.blurb}>桌面一次处理一个编程任务。启动程序和应用补丁都需要你在桌面确认。</p>
        <label style={styles.row}>
          <input type="checkbox" checked={acpEnabled} disabled={busy !== "none" || !acpAgents.length}
            onChange={() => runList("acp.toggle_enabled", "已更新编程接力设置")} />
          <span>允许此扩展申请编程接力</span>
        </label>
        <div style={styles.detectBox}>
          <div style={styles.detectTitle}>桌面已分享的编程助手</div>
          {acpAgents.length ? <ul style={styles.agentList}>
            {acpAgents.map(a => <li key={a.id} style={styles.agentItem}>
              <strong>{a.display_name}</strong>
              <span style={styles.agentMeta}>{a.enabled ? "逐次批准" : "暂不可用"}</span>
            </li>)}
          </ul> : <p style={styles.hint}>请在桌面的「工作资源 → 程序与工具」中保存 ACP 连接。只有你选择分享的名称会显示在这里。</p>}
        </div>
        <button type="button" style={styles.redetect} disabled={busy !== "none"}
          onClick={() => runList("acp.rediscover", "已核对本机连接")}>重新检查连接</button>
        <button type="button" style={styles.redetect} disabled={busy !== "none"}
          onClick={() => runList("acp.adopt_discovered", "已更新共享列表")}>申请分享本机无密钥连接</button>
        {flash && <p role={flash.tone === "alert" ? "alert" : "status"}
          style={flash.tone === "alert" ? styles.flashAlert : styles.flash}>{flash.text}</p>}
      </div>
    )
  }
  return (
    <div style={styles.wrap}>
      <SectionHeader title={codingHandoffCopy.settingsTitle} />
      <p style={styles.blurb}>{codingHandoffCopy.productBlurb}</p>
      <p style={styles.contrast}>{codingHandoffCopy.outboundContrast}</p>

      <label style={styles.row}>
        <input
          type="checkbox"
          checked={autoSuggest}
          onChange={(e) => onToggleAutoSuggest?.(e.target.checked)}
        />
        <span>{codingHandoffCopy.settingsAutoSuggest}</span>
      </label>

      <label style={styles.row}>
        <input
          type="checkbox"
          checked={acpEnabled}
          onChange={(e) => onToggleAcp?.(e.target.checked)}
        />
        <span>{codingHandoffCopy.settingsAcpEnabled}</span>
      </label>
      <p style={styles.hint}>{codingHandoffCopy.settingsAcpHint}</p>
      <label style={styles.row}>
        <span>同时运行的编程接力上限</span>
        <select aria-label="编程接力并发上限" value={maxConcurrentSessions} onChange={event => {
          const value = Number(event.target.value)
          if (value === 1 || value === 2 || value === 3 || value === 4) onChangeMaxConcurrentSessions?.(value)
        }}>
          {[1, 2, 3, 4].map(value => <option key={value} value={value}>{value}</option>)}
        </select>
      </label>
      <p style={styles.hint}>默认 1；每次启动仍须分别确认，同一 Agent 同时最多运行一份。大于 1 时仅支持提案时已关闭本机终端的 bridge-only 会话。降额不会停止已有会话。</p>

      <label style={styles.row}>
        <input
          type="checkbox"
          checked={openLocalTerminal}
          onChange={(e) => onToggleOpenLocalTerminal?.(e.target.checked)}
        />
        <span>{codingHandoffCopy.settingsOpenLocalTerminal}</span>
      </label>
      <p style={styles.hint}>{codingHandoffCopy.settingsOpenLocalTerminalHint}</p>

      <label style={styles.row}>
        <input
          type="checkbox"
          checked={embeddedTerminal}
          onChange={(e) => onToggleEmbeddedTerminal?.(e.target.checked)}
        />
        <span>{codingHandoffCopy.settingsEmbeddedTerminal}</span>
      </label>
      <p style={styles.hint}>{codingHandoffCopy.settingsEmbeddedTerminalHint}</p>
      {embeddedTerminal ? (
        <button
          type="button"
          style={{ ...styles.select, cursor: "pointer", textAlign: "left" }}
          onClick={() => {
            chrome.runtime.sendMessage({ type: "terminal.open_tab" }, () => {
              void chrome.runtime.lastError
            })
          }}
        >
          {codingHandoffCopy.settingsEmbeddedTerminalOpen} →
        </button>
      ) : null}

      <label style={{ ...styles.row, flexDirection: "column", alignItems: "stretch", gap: 6 }}>
        <span style={{ fontSize: 12, fontWeight: 500 }}>{codingHandoffCopy.settingsLocalTerminalApp}</span>
        <select
          style={styles.select}
          value={
            LOCAL_TERMINAL_APP_OPTIONS.some((o) => o.value === (localTerminalApp || "auto"))
              ? localTerminalApp || "auto"
              : "__custom__"
          }
          disabled={!openLocalTerminal}
          onChange={(e) => {
            const v = e.target.value
            if (v === "__custom__") return
            onChangeLocalTerminalApp?.(v)
          }}
        >
          {LOCAL_TERMINAL_APP_OPTIONS.map((o) => (
            <option key={o.value} value={o.value}>
              {o.label}
            </option>
          ))}
          {!LOCAL_TERMINAL_APP_OPTIONS.some((o) => o.value === (localTerminalApp || "auto")) ? (
            <option value="__custom__">自定义：{localTerminalApp}</option>
          ) : null}
        </select>
        <input
          type="text"
          style={styles.pathInput}
          placeholder="或填绝对路径，如 /Applications/iTerm.app"
          disabled={!openLocalTerminal}
          defaultValue={
            LOCAL_TERMINAL_APP_OPTIONS.some((o) => o.value === (localTerminalApp || "auto"))
              ? ""
              : localTerminalApp || ""
          }
          onBlur={(e) => {
            const v = e.target.value.trim()
            if (v) onChangeLocalTerminalApp?.(v)
          }}
          onKeyDown={(e) => {
            if (e.key === "Enter") {
              const v = (e.target as HTMLInputElement).value.trim()
              if (v) onChangeLocalTerminalApp?.(v)
            }
          }}
        />
      </label>
      <p style={styles.hint}>{codingHandoffCopy.settingsLocalTerminalAppHint}</p>

      <div style={styles.detectBox}>
        <div style={styles.detectTitle}>{codingHandoffCopy.discoveredTitle}</div>
        {acpAgents.length === 0 ? (
          <p style={styles.hint}>{codingHandoffCopy.discoveredEmpty}</p>
        ) : (
          <ul style={styles.agentList}>
            {acpAgents.map((a) => (
              <li key={a.id} style={styles.agentItem}>
                <strong>{a.display_name}</strong>
                <span style={styles.agentMeta}>
                  {" "}
                  · {a.command || "—"}
                  {a.source === "discovered" ? " · 已检测" : " · 已配置"}
                  {!a.enabled ? " · 已禁用" : ""}
                </span>
              </li>
            ))}
          </ul>
        )}
        {!acpEnabled && acpAgents.length > 0 ? (
          <p style={styles.needEnable}>{codingHandoffCopy.discoveredNeedEnable}</p>
        ) : null}
        <p style={styles.hint}>{codingHandoffCopy.rediscoverHint}</p>
      </div>

      <p style={styles.hint}>
        快捷入口：对话中输入 <code>/code</code> 或 <code>/编程</code>，或消息旁「
        {codingHandoffCopy.ctaHandoff}」。
      </p>
      <button
        type="button"
        style={styles.redetect}
        disabled={busy !== "none"}
        onClick={() => runList("acp.rediscover", "已重新检测")}
      >
        {busy === "rediscover" ? "检测中…" : codingHandoffCopy.rediscover}
      </button>
      <button
        type="button"
        style={styles.redetect}
        disabled={busy !== "none"}
        onClick={() => runList("acp.adopt_discovered", "已写入 config（若有新增）")}
      >
        {busy === "adopt" ? "写入中…" : codingHandoffCopy.adoptConfig}
      </button>
      {flash ? (
        <p
          role={flash.tone === "alert" ? "alert" : "status"}
          aria-live={flash.tone === "alert" ? "assertive" : "polite"}
          style={flash.tone === "alert" ? styles.flashAlert : styles.flash}
        >
          {flash.text}
        </p>
      ) : null}
      <p style={styles.hint}>
        开启 ACP 后可用列表中的 claude / gemini / codex / pi / grok / kimi / opencode
        启动会话；也可「写入 config」持久化路径。
      </p>
    </div>
  )
}

const styles: Record<string, CSSProperties> = {
  wrap: { padding: "4px 0 12px" },
  blurb: {
    fontSize: 12,
    color: tokens.textSecondary || "#555",
    lineHeight: 1.45,
    margin: "0 0 6px",
  },
  contrast: {
    fontSize: 11,
    color: tokens.textMuted || "#888",
    lineHeight: 1.4,
    margin: "0 0 10px",
  },
  row: {
    display: "flex",
    gap: 8,
    alignItems: "flex-start",
    fontSize: 12,
    marginBottom: 8,
    color: tokens.text || "#111",
  },
  select: {
    width: "100%",
    fontSize: 12,
    padding: "6px 8px",
    borderRadius: 6,
    border: `1px solid ${tokens.border || "#ddd"}`,
    background: tokens.bgElevated || "#fff",
    color: tokens.text || "#111",
  },
  pathInput: {
    width: "100%",
    fontSize: 11,
    padding: "5px 8px",
    borderRadius: 6,
    border: `1px solid ${tokens.border || "#ddd"}`,
    background: tokens.bgElevated || "#fff",
    color: tokens.text || "#111",
    boxSizing: "border-box" as const,
  },
  hint: {
    fontSize: 11,
    color: tokens.textMuted || "#888",
    lineHeight: 1.4,
    margin: "0 0 8px",
  },
  detectBox: {
    border: `1px solid ${tokens.border || "#e5e5e5"}`,
    borderRadius: 8,
    padding: "8px 10px",
    marginBottom: 10,
    background: tokens.bgElevated || "#fafafa",
  },
  detectTitle: {
    fontSize: 12,
    fontWeight: 600,
    marginBottom: 6,
    color: tokens.text || "#111",
  },
  agentList: {
    margin: "0 0 6px",
    paddingLeft: 18,
    fontSize: 12,
    color: tokens.text || "#111",
  },
  agentItem: { marginBottom: 4, lineHeight: 1.35 },
  agentMeta: { fontWeight: 400, color: tokens.textMuted || "#888", fontSize: 11 },
  needEnable: {
    fontSize: 11,
    color: tokens.accent || "#0b6bcb",
    margin: "0 0 6px",
    lineHeight: 1.4,
  },
  redetect: {
    fontSize: 12,
    padding: "6px 10px",
    borderRadius: 6,
    border: `1px solid ${tokens.border || "#ddd"}`,
    background: tokens.bg || "#fff",
    cursor: "pointer",
    marginBottom: 8,
    marginRight: 8,
  },
  flash: {
    fontSize: 11,
    color: tokens.accent || "#0b6bcb",
    margin: "0 0 8px",
  },
  flashAlert: {
    fontSize: 11,
    color: tokens.danger,
    margin: "0 0 8px",
  },
}
