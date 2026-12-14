// MCP server add/edit form modal. Opens when state.mcpServerFormOpen is true.
// Editing an existing server pre-fills from state.mcpServers by name; new server
// starts blank. Submits via mcp.add (new) or mcp.update (existing) WS messages.

import { useLayoutEffect, useState } from "react"
import { useAgentStore } from "../store/agentStore"
import { Modal } from "./ui/Modal"
import { useMcpChange } from "./useMcpChange"
import type {
  McpDeclaredCapability,
  McpHttpServerConfig,
  McpServerConfig,
  McpStdioServerConfig,
  McpTrustLevel,
  McpTransportKind,
} from "../types"
import { tokens } from "../ui/tokens"

interface EnvEntry {
  key: string
  value: string
}

const TRUST_OPTIONS: { value: McpTrustLevel; label: string; desc: string }[] = [
  { value: "manual", label: "每次确认", desc: "每次调用都弹安全确认（最严格）" },
  { value: "first-use", label: "首次确认", desc: "首次调用确认，同 session 后续跳过（推荐）" },
  { value: "trusted", label: "信任", desc: "完全不确认（仅用于可信 server，如本地 filesystem）" },
]

/**
 * §6.3 Phase 2-B: user-declarable security capabilities. The gate merges these
 * with classifyMcpCall inference via a fail-safe union (companion Option C):
 *   - Declaring a CRITICAL cap (file-write/db-mutate/exec/network-egress) ESCALATES
 *     — forces confirmation even when the tool name looks benign (catches a
 *     dangerous tool whose name evades the heuristic).
 *   - Declaring a non-critical cap (read-only/file-read/db-read) RESOLVES the
 *     "unknown" sentinel — stops the false-positive nag on a vetted tool whose
 *     name the heuristic can't classify.
 *   - Leaving all unchecked = pure automatic inference (Phase 1 default).
 * A declaration can NEVER suppress a positively-inferred critical capability.
 */
const CAPABILITY_OPTIONS: { value: McpDeclaredCapability; label: string; desc: string; critical: boolean }[] = [
  { value: "read-only", label: "只读", desc: "仅读取无副作用；勾选后未识别工具不再强制确认（消除误报）", critical: false },
  { value: "file-read", label: "读取文件", desc: "读取本地文件（同样让未识别工具不再强制确认）", critical: false },
  { value: "file-write", label: "写入文件", desc: "创建/修改/删除文件 → 即便工具名无害也强制确认", critical: true },
  { value: "db-read", label: "读取数据库", desc: "查询数据库（同样让未识别工具不再强制确认）", critical: false },
  { value: "db-mutate", label: "写入数据库", desc: "插入/更新/删除数据 → 即便工具名无害也强制确认", critical: true },
  { value: "exec", label: "执行命令", desc: "运行 shell/子进程 → 即便工具名无害也强制确认", critical: true },
  { value: "network-egress", label: "网络外联", desc: "向外部 URL 发起请求 → 即便工具名无害也强制确认", critical: true },
]

export function McpServerForm() {
  const { state, dispatch } = useAgentStore()
  const { native, send, disabled, busy, notice } = useMcpChange(state, state.mcpServerFormOpen)
  const [name, setName] = useState("")
  const [transport, setTransport] = useState<McpTransportKind>("stdio")
  const [command, setCommand] = useState("")
  const [args, setArgs] = useState("")
  const [envEntries, setEnvEntries] = useState<EnvEntry[]>([{ key: "", value: "" }])
  const [cwd, setCwd] = useState("")
  const [url, setUrl] = useState("")
  const [headerEntries, setHeaderEntries] = useState<EnvEntry[]>([{ key: "", value: "" }])
  const [trustLevel, setTrustLevel] = useState<McpTrustLevel>("first-use")
  const [enabled, setEnabled] = useState(true)
  const [error, setError] = useState<string | null>(null)
  const [confirmTrusted, setConfirmTrusted] = useState(false)
  const [securityCapabilities, setSecurityCapabilities] = useState<McpDeclaredCapability[]>([])

  const [revision, setRevision] = useState<string|null>(null)
  const stale = native && revision !== state.configRevision
  // Opening the menu also requests mcp.list. A late list must not reset
  // typed fields or silently rebase a replacement on newer settings.
  useLayoutEffect(() => {
    if (!state.mcpServerFormOpen) return
    setError(null)
    setRevision(native ? state.configRevision : null)
    setConfirmTrusted(false)
    const editing = state.mcpServerFormEditing
    const existing = editing ? state.mcpServers.find((s) => s.name === editing) : null
    if (existing && !native) {
      const serverCfg = existing.config
      setName(existing.name)
      setTransport(existing.transport)
      setTrustLevel(existing.trust_level)
      setEnabled(existing.enabled)
      setSecurityCapabilities(Array.isArray(serverCfg?.security_capabilities) ? serverCfg.security_capabilities : [])
      if (serverCfg?.transport === "stdio") {
        setCommand(serverCfg.command || "")
        setArgs(Array.isArray(serverCfg.args) ? serverCfg.args.join(" ") : "")
        setEnvEntries(
          serverCfg.env
            ? Object.entries(serverCfg.env).map(([k, v]) => ({ key: k, value: String(v) }))
            : [{ key: "", value: "" }],
        )
        setCwd(serverCfg.cwd || "")
      } else if (serverCfg?.transport === "http") {
        setUrl(serverCfg.url || "")
        setHeaderEntries(
          serverCfg.headers
            ? Object.entries(serverCfg.headers).map(([k, v]) => ({ key: k, value: String(v) }))
            : [{ key: "", value: "" }],
        )
      } else {
        setCommand("")
        setArgs("")
        setEnvEntries([{ key: "", value: "" }])
        setCwd("")
        setUrl("")
        setHeaderEntries([{ key: "", value: "" }])
      }
    } else {
      // New server — defaults
      setName(existing?.name ?? "")
      setTransport(existing?.transport ?? "stdio")
      setCommand("")
      setArgs("")
      setEnvEntries([{ key: "", value: "" }])
      setCwd("")
      setUrl("")
      setHeaderEntries([{ key: "", value: "" }])
      setTrustLevel(native ? "manual" : "first-use")
      setEnabled(existing?.enabled ?? true)
      setSecurityCapabilities([])
    }
  }, [state.mcpServerFormOpen, state.mcpServerFormEditing, native ? null : state.mcpServers, native ? null : state.config, native])

  if (!state.mcpServerFormOpen) return null

  const close = () => dispatch({ type: "CLOSE_MCP_SERVER_FORM" })

  const handleAddEnvRow = () => setEnvEntries([...envEntries, { key: "", value: "" }])
  const handleRemoveEnvRow = (i: number) =>
    setEnvEntries(envEntries.filter((_, idx) => idx !== i))
  const handleEnvChange = (i: number, field: keyof EnvEntry, v: string) => {
    const next = [...envEntries]
    next[i] = { ...next[i], [field]: v }
    setEnvEntries(next)
  }
  const handleAddHeaderRow = () => setHeaderEntries([...headerEntries, { key: "", value: "" }])
  const handleRemoveHeaderRow = (i: number) =>
    setHeaderEntries(headerEntries.filter((_, idx) => idx !== i))
  const handleHeaderChange = (i: number, field: keyof EnvEntry, v: string) => {
    const next = [...headerEntries]
    next[i] = { ...next[i], [field]: v }
    setHeaderEntries(next)
  }
  const toggleCapability = (cap: McpDeclaredCapability) => {
    setSecurityCapabilities((prev) =>
      prev.includes(cap) ? prev.filter((c) => c !== cap) : [...prev, cap],
    )
  }

  const buildConfig = (): McpServerConfig | { error: string } => {
    const trimmedName = name.trim()
    if (!trimmedName) return { error: "Server 名称不能为空" }
    if (!/^[a-zA-Z0-9_-]+$/.test(trimmedName)) {
      return { error: "Server 名称只能包含字母、数字、下划线和连字符" }
    }
    if (native) {
      const bad = /[\u0000-\u001f\u007f\u200b-\u200f\u202a-\u202e\u2066-\u2069\ufeff]|(?:api[_-]?key|pass(?:word|wd)|secret|token|credential|authorization|bearer)\b|\bsk-[a-z0-9_-]{12,}/i
      const base = {enabled, trust_level:"manual" as const}
      if (transport === "http") {
        try {
          const u = new URL(url.trim())
          if (u.username || u.password || u.search || u.hash || bad.test(url) ||
              !(u.protocol==="https:" || (u.protocol==="http:" && ["127.0.0.1","localhost","[::1]"].includes(u.hostname)))) throw Error()
          return {...base, transport, url:url.trim()}
        } catch { return {error:"请填写不含凭据、查询或片段的 HTTPS 或回环 HTTP 地址。"} }
      }
      const absolute = /^(?:\/|[a-zA-Z]:[\\/])/
      if (!absolute.test(command.trim()) || !absolute.test(cwd.trim())) return {error:"请填写程序和工作目录的完整路径。"}
      let values: string[]
      try {
        values = JSON.parse(args.trim() || "[]")
        if (!Array.isArray(values) || values.length>64 || values.some(v => typeof v!=="string" || !v.trim())) throw Error()
      } catch { return {error:"参数需为 JSON 字符串数组，最多 64 项。"} }
      if ([command,cwd,...values].some(s => bad.test(s))) return {error:"请移除凭据或控制字符。带密钥的连接只能在桌面管理。"}
      return {...base,transport:"stdio",command:command.trim(),cwd:cwd.trim(),args:values}
    }
    // Collect env/headers into objects, dropping blank keys
    const envObj: Record<string, string> = {}
    for (const e of envEntries) {
      if (e.key.trim()) envObj[e.key.trim()] = e.value
    }
    const headersObj: Record<string, string> = {}
    for (const h of headerEntries) {
      if (h.key.trim()) headersObj[h.key.trim()] = h.value
    }

    if (transport === "stdio") {
      if (!command.trim()) return { error: "command 不能为空（stdio server 必填）" }
      const cfg: McpStdioServerConfig = {
        transport: "stdio",
        command: command.trim(),
        enabled,
        trust_level: trustLevel,
      }
      const argsArr = args.trim() ? splitArgs(args) : undefined
      if (argsArr && argsArr.length > 0) cfg.args = argsArr
      if (Object.keys(envObj).length > 0) cfg.env = envObj
      if (cwd.trim()) cfg.cwd = cwd.trim()
      if (securityCapabilities.length > 0) cfg.security_capabilities = securityCapabilities
      return cfg
    } else {
      if (!url.trim()) return { error: "url 不能为空（http server 必填）" }
      try {
        new URL(url.trim())
      } catch {
        return { error: "url 格式无效" }
      }
      const cfg: McpHttpServerConfig = {
        transport: "http",
        url: url.trim(),
        enabled,
        trust_level: trustLevel,
      }
      if (Object.keys(headersObj).length > 0) cfg.headers = headersObj
      if (securityCapabilities.length > 0) cfg.security_capabilities = securityCapabilities
      return cfg
    }
  }

  const handleSave = () => {
    if (disabled || stale) return
    setError(null)
    const result = buildConfig()
    if ("error" in result) {
      setError(result.error)
      return
    }
    // Require explicit double-confirm when promoting to trusted
    if (!native && trustLevel === "trusted" && !confirmTrusted) {
      setError("选择 trust=trusted 需要再次确认 — 该 server 的所有调用将不再弹安全确认。请勾选下方确认框。")
      return
    }
    const isEditing = !!state.mcpServerFormEditing
    if (isEditing) {
      send({type:"mcp.update", name:state.mcpServerFormEditing, patch:result},close)
    } else {
      send({type:"mcp.add", name:name.trim(), server:result},close)
    }
  }

  return (
    <Modal
      open={state.mcpServerFormOpen}
      onClose={close}
      overlayStyle={styles.backdrop}
      panelStyle={styles.panel}
      ariaLabel={state.mcpServerFormEditing ? "编辑 MCP Server" : "添加 MCP Server"}
    >
        <div style={styles.header}>
          <h3 style={{ margin: 0, fontSize: 15 }}>
            {state.mcpServerFormEditing ? "编辑 MCP Server" : "添加 MCP Server"}
          </h3>
          <button style={styles.closeBtn} onClick={close}>✕</button>
        </div>

        <div style={styles.body}>
          {native && <div style={{...styles.hint,marginBottom:12}}>
            仅申请保存匿名连接。请勿填写密钥。带凭据的连接请到桌面管理。
            {state.mcpServerFormEditing && "原路径和参数不会传到扩展。请完整填写替换内容。"}
          </div>}
          <fieldset disabled={busy} style={{margin:0,padding:0,border:0,minWidth:0}}>
          {/* Name */}
          <div style={styles.field}>
            <label style={styles.label}>名称 *</label>
            <input
              style={styles.input}
              value={name}
              onChange={(e) => setName(e.target.value)}
              disabled={!!state.mcpServerFormEditing}
              placeholder="filesystem"
            />
            <div style={styles.hint}>{native ? "请使用字母、数字、下划线或连字符。" : "字母、数字、下划线、连字符；用作工具前缀 mcp__<名称>__<工具>"}</div>
          </div>

          {/* Transport */}
          <div style={styles.field}>
            <label style={styles.label}>传输方式</label>
            <div style={styles.radioRow}>
              <label style={styles.radioLabel}>
                <input
                  type="radio"
                  name="transport"
                  checked={transport === "stdio"}
                  onChange={() => setTransport("stdio")}
                />
                <span><b>本地 stdio</b><br /><span style={styles.hint}>{native ? "本机程序，按次运行" : "spawn 子进程，如 npx/python3"}</span></span>
              </label>
              <label style={styles.radioLabel}>
                <input
                  type="radio"
                  name="transport"
                  checked={transport === "http"}
                  onChange={() => setTransport("http")}
                />
                <span><b>远程 HTTP</b><br /><span style={styles.hint}>{native ? "仅桌面可运行" : "Streamable HTTP 端点"}</span></span>
              </label>
            </div>
          </div>

          {/* stdio fields */}
          {transport === "stdio" && (
            <>
              <div style={styles.field}>
                <label style={styles.label}>{native ? "可执行文件完整路径 *" : "command *"}</label>
                <input
                  style={styles.input}
                  value={command}
                  onChange={(e) => setCommand(e.target.value)}
                  placeholder={native ? "/opt/tools/mcp-server" : "npx"}
                />
              </div>
              <div style={styles.field}>
                <label style={styles.label}>{native ? "启动参数（JSON 数组，可选）" : "args（空格分隔）"}</label>
                <input
                  style={styles.input}
                  value={args}
                  onChange={(e) => setArgs(e.target.value)}
                  placeholder={native ? '["--stdio"]' : "-y @modelcontextprotocol/server-filesystem C:/Users/You"}
                />
                {!native && <div style={styles.hint}>
                  filesystem 必须带允许目录：Windows 用主目录如 <code>C:/Users/你</code>；macOS 用{" "}
                  <code>/Users/你</code>。缺省时 companion 会自动补主目录。含空格参数请用双引号。
                </div>}
              </div>
              {!native && <div style={styles.field}>
                <label style={styles.label}>环境变量（可选）</label>
                {envEntries.map((entry, i) => (
                  <div key={i} style={styles.kvRow}>
                    <input
                      style={{ ...styles.input, flex: 1 }}
                      value={entry.key}
                      onChange={(e) => handleEnvChange(i, "key", e.target.value)}
                      placeholder="KEY"
                    />
                    <input
                      style={{ ...styles.input, flex: 2 }}
                      value={entry.value}
                      onChange={(e) => handleEnvChange(i, "value", e.target.value)}
                      placeholder="value"
                    />
                    <button style={styles.minusBtn} onClick={() => handleRemoveEnvRow(i)}>−</button>
                  </div>
                ))}
                <button style={styles.addRowBtn} onClick={handleAddEnvRow}>+ 添加变量</button>
              </div>}
              <div style={styles.field}>
                <label style={styles.label}>{native ? "工作目录完整路径 *" : "工作目录（可选）"}</label>
                <input
                  style={styles.input}
                  value={cwd}
                  onChange={(e) => setCwd(e.target.value)}
                  placeholder="/Users/you/project"
                />
              </div>
            </>
          )}

          {/* http fields */}
          {transport === "http" && (
            <>
              <div style={styles.field}>
                <label style={styles.label}>URL *</label>
                <input
                  style={styles.input}
                  value={url}
                  onChange={(e) => setUrl(e.target.value)}
                  placeholder="https://example.com/mcp"
                />
              </div>
              {!native && <div style={styles.field}>
                <label style={styles.label}>Headers（可选，如 Authorization）</label>
                {headerEntries.map((entry, i) => (
                  <div key={i} style={styles.kvRow}>
                    <input
                      style={{ ...styles.input, flex: 1 }}
                      value={entry.key}
                      onChange={(e) => handleHeaderChange(i, "key", e.target.value)}
                      placeholder="Header-Name"
                    />
                    <input
                      style={{ ...styles.input, flex: 2 }}
                      value={entry.value}
                      onChange={(e) => handleHeaderChange(i, "value", e.target.value)}
                      placeholder="value"
                    />
                    <button style={styles.minusBtn} onClick={() => handleRemoveHeaderRow(i)}>−</button>
                  </div>
                ))}
                <button style={styles.addRowBtn} onClick={handleAddHeaderRow}>+ 添加 Header</button>
              </div>}
            </>
          )}

          {native ? <div style={styles.hint}>每次运行前都需要在桌面确认。</div> : <>
          {/* Trust level */}
          <div style={styles.field}>
            <label style={styles.label}>信任级别</label>
            <div style={{ display: "flex", flexDirection: "column", gap: 6 }}>
              {TRUST_OPTIONS.map((opt) => (
                <label key={opt.value} style={styles.radioLabel}>
                  <input
                    type="radio"
                    name="trust"
                    checked={trustLevel === opt.value}
                    onChange={() => {
                      setTrustLevel(opt.value)
                      setConfirmTrusted(false)
                    }}
                  />
                  <span>
                    <b>{opt.label}</b><br />
                    <span style={styles.hint}>{opt.desc}</span>
                  </span>
                </label>
              ))}
            </div>
            {trustLevel === "trusted" && (
              <label style={styles.confirmRow}>
                <input
                  type="checkbox"
                  checked={confirmTrusted}
                  onChange={(e) => setConfirmTrusted(e.target.checked)}
                />
                <span style={{ color: tokens.danger, fontSize: 11 }}>
                  我理解此 server 的所有调用将不再弹安全确认
                </span>
              </label>
            )}
          </div>

          {/* Security capabilities (§6.3 Phase 2-B) */}
          <div style={styles.field}>
            <label style={styles.label}>安全能力声明（可选）</label>
            <div style={styles.hint}>(留空 = 纯自动推断)</div>
            <div style={{ display: "flex", flexDirection: "column", gap: 4 }}>
              {CAPABILITY_OPTIONS.map((opt) => (
                <label key={opt.value} style={styles.radioLabel}>
                  <input
                    type="checkbox"
                    checked={securityCapabilities.includes(opt.value)}
                    onChange={() => toggleCapability(opt.value)}
                  />
                  <span>
                    <b>{opt.label}</b>
                    {opt.critical && <span style={styles.criticalTag}>高敏感</span>}
                    <br />
                    <span style={styles.hint}>{opt.desc}</span>
                  </span>
                </label>
              ))}
            </div>
          </div>

          </>}
          {/* Enabled */}
          <div style={styles.field}>
            <label style={styles.radioLabel}>
              <input type="checkbox" checked={enabled} onChange={(e) => setEnabled(e.target.checked)} />
              <span><b>启用</b><br /><span style={styles.hint}>{native ? "保存时不会启动程序。" : "关闭后此 server 不会自动启动"}</span></span>
            </label>
          </div>

          </fieldset>
          {stale && <div role="alert" style={styles.errorBox}>桌面配置已变化。请重新打开表单并核对连接。</div>}
          {notice && <div role="status" style={styles.hint}>{notice}</div>}
          {error && (
            <div style={styles.errorBox}>{error}</div>
          )}
        </div>

        <div style={styles.footer}>
          <button style={styles.cancelBtn} onClick={close}>取消</button>
          <button style={styles.saveBtn} disabled={disabled || stale} onClick={handleSave}>
            {native ? "申请在桌面保存" : state.mcpServerFormEditing ? "保存修改" : "添加"}
          </button>
        </div>
    </Modal>
  )
}

/** Split a shell-style args string into an argv array, honoring double quotes. */
function splitArgs(s: string): string[] {
  const re = /"([^"]*)"|'([^']*)'|(\S+)/g
  const out: string[] = []
  let m: RegExpExecArray | null
  while ((m = re.exec(s)) !== null) {
    out.push(m[1] ?? m[2] ?? m[3] ?? "")
  }
  return out
}

const styles: Record<string, React.CSSProperties> = {
  backdrop: {
    position: "fixed",
    inset: 0,
    background: tokens.scrimStrong,
    display: "flex",
    alignItems: "center",
    justifyContent: "center",
    zIndex: 1000,
  },
  panel: {
    background: tokens.bgElevated,
    borderRadius: 8,
    width: "90%",
    maxWidth: 420,
    maxHeight: "90vh",
    display: "flex",
    flexDirection: "column",
    boxShadow: tokens.shadowLg,
  },
  header: {
    display: "flex",
    justifyContent: "space-between",
    alignItems: "center",
    padding: "10px 14px",
    borderBottom: `1px solid ${tokens.border}`,
  },
  closeBtn: {
    border: "none",
    background: "transparent",
    cursor: "pointer",
    fontSize: 16,
    color: tokens.textSecondary,
  },
  body: {
    padding: "12px 14px",
    overflowY: "auto",
    flex: 1,
  },
  field: {
    marginBottom: 12,
    display: "flex",
    flexDirection: "column",
    gap: 4,
  },
  label: {
    fontSize: 12,
    fontWeight: 500,
    color: tokens.text,
  },
  input: {
    padding: "6px 8px",
    border: `1px solid ${tokens.borderStrong}`,
    borderRadius: 4,
    fontSize: 12,
    fontFamily: "ui-monospace, monospace",
    outline: "none",
  },
  hint: {
    fontSize: 10,
    color: tokens.textMuted,
    lineHeight: 1.4,
  },
  criticalTag: {
    display: "inline-block",
    marginLeft: 6,
    padding: "0 4px",
    fontSize: 10,
    color: tokens.danger,
    background: tokens.dangerSoft,
    border: `1px solid ${tokens.danger}`,
    borderRadius: 3,
    verticalAlign: "middle",
  },
  radioRow: {
    display: "flex",
    gap: 8,
  },
  radioLabel: {
    display: "flex",
    alignItems: "flex-start",
    gap: 6,
    cursor: "pointer",
    fontSize: 12,
    padding: 4,
    borderRadius: 4,
  },
  kvRow: {
    display: "flex",
    gap: 4,
    marginBottom: 4,
  },
  minusBtn: {
    border: `1px solid ${tokens.borderStrong}`,
    background: tokens.bgElevated,
    borderRadius: 4,
    cursor: "pointer",
    padding: "0 8px",
    color: tokens.danger,
  },
  addRowBtn: {
    border: `1px dashed ${tokens.textMuted}`,
    background: "transparent",
    borderRadius: 4,
    padding: "4px 8px",
    cursor: "pointer",
    fontSize: 11,
    color: tokens.textSecondary,
    alignSelf: "flex-start",
  },
  confirmRow: {
    display: "flex",
    alignItems: "center",
    gap: 6,
    marginTop: 6,
    padding: "6px 8px",
    background: tokens.dangerSoft,
    borderRadius: 4,
    cursor: "pointer",
  },
  errorBox: {
    padding: "8px 10px",
    background: tokens.dangerSoft,
    color: tokens.danger,
    borderRadius: 4,
    fontSize: 12,
    marginBottom: 8,
  },
  footer: {
    padding: "10px 14px",
    borderTop: `1px solid ${tokens.border}`,
    display: "flex",
    gap: 8,
    justifyContent: "flex-end",
  },
  cancelBtn: {
    padding: "6px 12px",
    border: `1px solid ${tokens.borderStrong}`,
    background: tokens.bgElevated,
    borderRadius: 4,
    cursor: "pointer",
    fontSize: 12,
  },
  saveBtn: {
    padding: "6px 12px",
    border: "none",
    background: tokens.accent,
    color: tokens.userBubbleText,
    borderRadius: 4,
    cursor: "pointer",
    fontSize: 12,
  },
}
