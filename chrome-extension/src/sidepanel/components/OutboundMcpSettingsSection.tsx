// Outbound MCP L4+ grants — Settings UI (issue / copy once / revoke / require_grant).
// Design: docs/decisions/outbound-mcp-l4-grant-design-2026-08-04.md

import { useCallback, useEffect, useState, type CSSProperties } from "react"
import { tokens } from "../ui/tokens"
import { SectionHeader } from "../ui/SectionHeader"
import {
  OUTBOUND_GRANT_PROFILE_OPTIONS,
  OUTBOUND_DEFAULT_PROFILE_FOR_UI,
  OUTBOUND_CONTEXT_PROFILE,
  isOutboundGrantProfileForUi,
  type OutboundGrantProfile,
} from "../utils/outbound-profiles"

type GrantRow = {
  id: string
  label: string
  caller_id: string
  profile: string
  created_at: string
  expires_at: string | null
  revoked_at: string | null
  last_used_at: string | null
  allow_page_export?: boolean
  allow_context_export?: boolean
  context_origins?: string[]
  context_knowledge_ids?: string[]
}

type IssuedGrant = GrantRow & { token: string }

type HostOs = "mac" | "win" | "linux"

/** Mirror of companion grant-cli outboundMcpLaunchSpec — do not import companion. */
function outboundMcpLaunchSpec(os: HostOs): { command: string; args: string[] } {
  if (os === "mac") {
    return {
      command: "/Applications/CMspark.app/Contents/Resources/cmspark-agent",
      args: ["mcp-outbound"],
    }
  }
  if (os === "win") {
    // MCP hosts do not expand %LOCALAPPDATA%. Explorer does — user pastes the real path.
    const winDir = "C:\\Users\\<你的用户名>\\AppData\\Local\\CMspark"
    return {
      command: `${winDir}\\node.exe`,
      args: [`${winDir}\\cmspark-agent.js`, "mcp-outbound"],
    }
  }
  return {
    command: "cmspark-agent",
    args: ["mcp-outbound"],
  }
}

const TTL_OPTIONS: { label: string; ttl_ms: number }[] = [
  { label: "1 小时", ttl_ms: 60 * 60 * 1000 },
  { label: "24 小时", ttl_ms: 24 * 60 * 60 * 1000 },
  { label: "7 天", ttl_ms: 7 * 24 * 60 * 60 * 1000 },
  { label: "30 天（默认）", ttl_ms: 30 * 24 * 60 * 60 * 1000 },
  { label: "不过期", ttl_ms: 0 },
]

function fmtTime(iso: string | null | undefined): string {
  if (!iso) return "—"
  try {
    return new Date(iso).toLocaleString()
  } catch {
    return iso
  }
}

export function OutboundMcpSettingsSection() {
  const [grants, setGrants] = useState<GrantRow[]>([])
  const [requireGrant, setRequireGrant] = useState(false)
  const [status, setStatus] = useState("")
  const [busy, setBusy] = useState<string | null>(null)
  const [label, setLabel] = useState("grok-build")
  const [callerId, setCallerId] = useState("grok-build")
  const [ttlMs, setTtlMs] = useState(30 * 24 * 60 * 60 * 1000)
  const [allowPageExport, setAllowPageExport] = useState(false)
  const [allowContextExport, setAllowContextExport] = useState(false)
  const [contextOrigins, setContextOrigins] = useState("")
  const [contextIds, setContextIds] = useState<string[]>([])
  const [knowledgeChoices, setKnowledgeChoices] = useState<Array<{ id: string; title: string }>>([])
  const [profile, setProfile] = useState<OutboundGrantProfile>(OUTBOUND_DEFAULT_PROFILE_FOR_UI)
  const [issued, setIssued] = useState<IssuedGrant | null>(null)
  const [copyOk, setCopyOk] = useState(false)
  const [hostOs, setHostOs] = useState<HostOs>("linux")

  const flash = (msg: string, ms = 4000) => {
    setStatus(msg)
    setTimeout(() => setStatus(""), ms)
  }

  const refresh = useCallback(() => {
    chrome.runtime.sendMessage({ type: "outbound_mcp.grants.list" })
    chrome.runtime.sendMessage({ type: "knowledge.list" })
  }, [])

  useEffect(() => {
    try {
      chrome.runtime.getPlatformInfo((info) => {
        if (info.os === "mac") setHostOs("mac")
        else if (info.os === "win") setHostOs("win")
        else setHostOs("linux")
      })
    } catch {
      setHostOs("linux")
    }
  }, [])

  useEffect(() => {
    refresh()
    const handler = (msg: any) => {
      if (!msg?.type) return
      if (msg.type === "knowledge.list" && Array.isArray(msg.docs)) {
        setKnowledgeChoices(msg.docs.map((doc: any) => ({ id: String(doc.id || doc.name), title: String(doc.title || doc.name || doc.id) })))
      }
      if (
        msg.type === "outbound_mcp.grants.list" ||
        msg.type === "outbound_mcp.grants.issued"
      ) {
        if (Array.isArray(msg.grants)) setGrants(msg.grants)
        if (typeof msg.require_grant === "boolean") setRequireGrant(msg.require_grant)
        setBusy(null)
        if (msg.type === "outbound_mcp.grants.issued" && msg.grant?.token) {
          setIssued(msg.grant as IssuedGrant)
          flash("已签发 — 请立即复制 token（只显示一次）", 6000)
        }
        if (msg.revoked_id) flash(`已撤销 ${msg.revoked_id}`, 2500)
        if (typeof msg.revoked_count === "number") {
          flash(`已撤销 ${msg.revoked_count} 个 grant`, 2500)
        }
      }
      if (msg.type === "error") {
        flash(msg.error || "操作失败", 5000)
        setBusy(null)
      }
    }
    chrome.runtime.onMessage.addListener(handler)
    return () => chrome.runtime.onMessage.removeListener(handler)
  }, [refresh])

  const activeGrants = grants.filter((g) => !g.revoked_at)
  const revokedGrants = grants.filter((g) => !!g.revoked_at)

  const issue = () => {
    const cid = callerId.trim()
    if (!cid) {
      flash("caller_id 必填", 3000)
      return
    }
    const origins = contextOrigins.split(/\r?\n/).map(value => value.trim()).filter(Boolean)
    if (profile === OUTBOUND_CONTEXT_PROFILE && allowContextExport && !origins.length) { flash("请填写允许的精确站点 origin", 3000); return }
    setBusy("issue")
    setIssued(null)
    chrome.runtime.sendMessage({
      type: "outbound_mcp.grants.issue",
      label: label.trim() || cid,
      caller_id: cid,
      ttl_ms: ttlMs,
      allow_page_export: allowPageExport === true,
      profile,
      ...(profile === OUTBOUND_CONTEXT_PROFILE ? { allow_context_export: allowContextExport, context_origins: origins, context_knowledge_ids: contextIds } : {}),
    })
  }

  const revoke = (grant_id: string) => {
    if (!confirm(`撤销 grant ${grant_id}？相关 IDE 配置中的 token 将立即失效。`)) return
    setBusy(`revoke:${grant_id}`)
    chrome.runtime.sendMessage({ type: "outbound_mcp.grants.revoke", grant_id })
  }

  const revokeAll = () => {
    if (!confirm("撤销全部 Outbound grant？所有编程 Agent 需重新签发。")) return
    setBusy("revoke_all")
    chrome.runtime.sendMessage({ type: "outbound_mcp.grants.revoke_all" })
  }

  const toggleRequire = (next: boolean) => {
    setBusy("require")
    chrome.runtime.sendMessage({
      type: "outbound_mcp.set_require_grant",
      require_grant: next,
    })
  }

  const copyToken = async () => {
    if (!issued?.token) return
    try {
      await navigator.clipboard.writeText(issued.token)
      setCopyOk(true)
      setTimeout(() => setCopyOk(false), 2000)
    } catch {
      flash("复制失败，请手动选中 token", 3000)
    }
  }

  const copyEnvSnippet = async () => {
    if (!issued?.token) return
    const launch = outboundMcpLaunchSpec(hostOs)
    const snippet =
      `CMSPARK_OUTBOUND_GRANT=${issued.token}\n` +
      `CMSPARK_OUTBOUND_CALLER_ID=${issued.caller_id}\n` +
      `CMSPARK_OUTBOUND_PORT=23401\n` +
      `\n` +
      `command: ${launch.command}\n` +
      `args: ${JSON.stringify(launch.args)}\n` +
      `# CMSPARK_OUTBOUND_CALLER_ID 必须与上面这把钥匙的 caller_id 逐字相同\n` +
      `# 命令行 cmspark-agent outbound-grant issue 也会打印 command / args\n` +
      (hostOs === "win"
        ? `# Windows：资源管理器地址栏输入 %LOCALAPPDATA%\\CMspark，把真实路径换掉 <你的用户名>。不要把 %LOCALAPPDATA% 写进 command。\n`
        : "")
    try {
      await navigator.clipboard.writeText(snippet)
      setCopyOk(true)
      setTimeout(() => setCopyOk(false), 2000)
    } catch {
      flash("复制失败", 3000)
    }
  }

  return (
    <div>
      <SectionHeader title="Outbound MCP 调用方授权" />
      <div style={styles.helpText}>
        推荐命令行签发（五分钟主路）。这里是备用与撤销。
        <code>cmspark-agent outbound-grant issue --caller-id …</code> 会打印钥匙、env 和 command / args。
        钥匙与扩展配对码（ws_secret）分离。写入 IDE 的 <code>CMSPARK_OUTBOUND_GRANT</code>。
        编程助手里的 <code>CMSPARK_OUTBOUND_CALLER_ID</code> 必须和下面的调用方逐字相同。
      </div>
      {hostOs === "win" && (
        <div style={{ ...styles.helpText, marginTop: 6 }}>
          Windows：在资源管理器地址栏输入 %LOCALAPPDATA%\CMspark，把看到的真实路径写进 MCP 的 command / args。不要写 %LOCALAPPDATA% 本身，编程助手启动时不会展开它。
        </div>
      )}

      <div style={{ ...styles.row, marginTop: 10, alignItems: "flex-start" }}>
        <label style={{ ...styles.label, flex: 1, marginBottom: 0 }}>
          强制 require_grant
          <div style={{ ...styles.helpText, marginTop: 2 }}>
            默认开启：loopback 只接受租手钥匙（cmg_），拒绝扩展配对码 ws_secret。关闭仅供调试回退，不是 MCP 配对。
          </div>
        </label>
        <button
          type="button"
          style={{
            ...styles.toggleBtn,
            background: requireGrant ? tokens.dangerSoft : tokens.bgMuted,
            color: requireGrant ? tokens.danger : tokens.textSecondary,
          }}
          disabled={busy === "require"}
          onClick={() => toggleRequire(!requireGrant)}
        >
          {requireGrant ? "已开启" : "关闭"}
        </button>
      </div>

      <div style={{ ...styles.field, marginTop: 12 }}>
        <div style={styles.label}>签发新 grant</div>
        <label style={styles.label} htmlFor="outbound-grant-label">显示名称</label>
        <input
          id="outbound-grant-label"
          style={styles.input}
          value={label}
          onChange={(e) => setLabel(e.target.value)}
          placeholder="如 grok-build"
        />
        <label style={{ ...styles.label, marginTop: 8 }} htmlFor="outbound-grant-caller">
          调用方 caller_id
        </label>
        <input
          id="outbound-grant-caller"
          style={styles.input}
          value={callerId}
          onChange={(e) => setCallerId(e.target.value)}
          placeholder="与 CMSPARK_OUTBOUND_CALLER_ID 逐字相同"
          aria-label="caller_id"
          spellCheck={false}
        />
        <div style={styles.helpText}>
          必填。编程助手环境变量 CMSPARK_OUTBOUND_CALLER_ID 必须和这里逐字相同，否则 GRANT_CALLER_MISMATCH，工具直接失败。
        </div>
        <label style={{ ...styles.label, marginTop: 8 }} htmlFor="outbound-grant-ttl">有效期</label>
        <select
          id="outbound-grant-ttl"
          style={styles.input}
          value={String(ttlMs)}
          onChange={(e) => setTtlMs(Number(e.target.value))}
        >
          {TTL_OPTIONS.map((o) => (
            <option key={o.ttl_ms} value={o.ttl_ms}>
              {o.label}
            </option>
          ))}
        </select>
        <label style={{ ...styles.label, marginTop: 8 }} htmlFor="outbound-grant-profile">工具档</label>
        <select
          id="outbound-grant-profile"
          style={styles.input}
          value={profile}
          onChange={(e) => {
            const v = e.target.value
            if (isOutboundGrantProfileForUi(v)) setProfile(v)
          }}
          aria-label="grant profile"
        >
          {OUTBOUND_GRANT_PROFILE_OPTIONS.map((o) => (
            <option key={o.value} value={o.value}>
              {o.label}
            </option>
          ))}
        </select>
        <div style={styles.helpText}>
          {OUTBOUND_GRANT_PROFILE_OPTIONS.find((o) => o.value === profile)?.hint}
          — 交互档含 get_page_html / analyze_image（页面内容外泄），需勾下方外泄允许并经确认台。
        </div>
        <div style={styles.label}>权限</div>
        <div style={styles.helpText}>
          页面外泄可直接勾选。不勾时，读正文、截图、DOM 会直接拒绝，确认台也不会弹出。上下文出口要先把工具档选成「站点上下文档」。
        </div>
        <label style={{ ...styles.helpText, display: "flex", gap: 6, marginTop: 8, alignItems: "flex-start" }}>
          <input
            type="checkbox"
            checked={allowPageExport}
            onChange={(e) => setAllowPageExport(e.target.checked)}
            style={{ marginTop: 2 }}
          />
          <span>
            允许 {callerId.trim() || "<caller>"} 把页文/截图发给其云模型
            <div style={{ marginTop: 2 }}>
              勾选写在这把钥匙上，可撤销。首次外泄仍走确认台，不跳过 HITL。确认台会到前面。
            </div>
          </span>
        </label>
        {profile === OUTBOUND_CONTEXT_PROFILE && <div style={{ marginTop: 10 }}>
          <div style={styles.label}>上下文出口</div>
          <label style={styles.label}>允许导出上下文的精确站点（每行一个 origin）</label>
          <textarea style={styles.input} rows={3} value={contextOrigins} onChange={event => setContextOrigins(event.target.value)} placeholder="https://devops.example.com" spellCheck={false} />
          <div style={styles.helpText}>只写协议、主机和端口，不含路径或通配符。所选知识正文片段及当前目标地址会发送给外部助手。</div>
          <div style={styles.helpText}>站点范围仅限制上下文出口；页面出口仍按原有标签页授权和确认规则执行，不受此列表限制。</div>
          <div style={{ maxHeight: 160, overflowY: "auto", marginTop: 6 }}>
            {knowledgeChoices.map(doc => <label key={doc.id} style={{ ...styles.helpText, display: "flex", gap: 6, marginTop: 4 }}>
              <input type="checkbox" checked={contextIds.includes(doc.id)} onChange={event => setContextIds(current => event.target.checked ? [...current, doc.id] : current.filter(id => id !== doc.id))} />
              <span>{doc.title}</span>
            </label>)}
            {!knowledgeChoices.length && <div style={styles.helpText}>当前没有可选知识；可先到知识页添加。</div>}
          </div>
          <label style={{ ...styles.helpText, display: "flex", gap: 6, marginTop: 8 }}>
            <input type="checkbox" checked={allowContextExport} onChange={event => setAllowContextExport(event.target.checked)} />
            <span>允许这把钥匙导出以上站点的所选知识和当前授权会话经验。此许可独立于页面出口，可通过撤销钥匙终止新调用。</span>
          </label>
        </div>}
        <button
          type="button"
          style={{ ...styles.primaryBtn, marginTop: 8 }}
          disabled={busy === "issue"}
          onClick={issue}
        >
          {busy === "issue" ? "签发中…" : "签发 grant"}
        </button>
      </div>

      {issued?.token && (
        <div style={styles.issuedBox}>
          <div style={{ fontWeight: 600, fontSize: 12, marginBottom: 6 }}>
            这把钥匙只出现一次。它不是扩展配对码。
          </div>
          <code style={styles.tokenCode}>{issued.token}</code>
          <div style={{ display: "flex", gap: 6, marginTop: 8, flexWrap: "wrap" }}>
            <button type="button" style={styles.toggleBtn} onClick={copyToken}>
              {copyOk ? "已复制" : "复制 token"}
            </button>
            <button type="button" style={styles.toggleBtn} onClick={copyEnvSnippet}>
              复制 env 片段
            </button>
            <button
              type="button"
              style={styles.secondaryBtn}
              onClick={() => setIssued(null)}
            >
              隐藏
            </button>
          </div>
          <div style={{ ...styles.helpText, marginTop: 6 }}>
            caller_id=<code>{issued.caller_id}</code>
            {issued.expires_at ? ` · 过期 ${fmtTime(issued.expires_at)}` : " · 不过期"}
            {allowPageExport ? " · 已允许页文/截图外泄（首次仍确认台）" : " · 未允许页文/截图外泄"}
          </div>
          <div style={{ ...styles.helpText, marginTop: 4 }}>
            复制 env 含 GRANT / CALLER_ID / PORT 和本机 command / args。CLI{" "}
            <code>outbound-grant issue</code> 也会打印 command。
          </div>
        </div>
      )}

      <div style={{ ...styles.row, marginTop: 14 }}>
        <div style={styles.label}>
          有效 grant（{activeGrants.length}）
        </div>
        <div style={{ display: "flex", gap: 6 }}>
          <button type="button" style={styles.secondaryBtn} onClick={refresh} disabled={!!busy}>
            刷新
          </button>
          <button
            type="button"
            style={{ ...styles.secondaryBtn, color: tokens.danger }}
            onClick={revokeAll}
            disabled={!!busy || activeGrants.length === 0}
          >
            全部撤销
          </button>
        </div>
      </div>

      {activeGrants.length === 0 ? (
        <div style={{ ...styles.helpText, marginTop: 6 }}>尚无有效 grant</div>
      ) : (
        <ul style={styles.list}>
          {activeGrants.map((g) => (
            <li key={g.id} style={styles.listItem}>
              <div style={{ flex: 1, minWidth: 0 }}>
                <div style={{ fontWeight: 600, fontSize: 12 }}>
                  {g.label}{" "}
                  <span style={{ fontWeight: 400, color: tokens.textSecondary }}>
                    ({g.caller_id})
                  </span>
                </div>
                <div style={styles.meta}>
                  {g.id.slice(0, 12)}… · 创建于 {fmtTime(g.created_at)}
                  {g.expires_at ? ` · 过期 ${fmtTime(g.expires_at)}` : " · 不过期"}
                  {g.last_used_at ? ` · 最近使用 ${fmtTime(g.last_used_at)}` : ""}
                  {g.allow_page_export ? " · 页文/截图已允许" : ""}
                  {g.allow_context_export ? ` · 上下文已允许（${g.context_origins?.length || 0} 站点 / ${g.context_knowledge_ids?.length || 0} 知识）` : ""}
                </div>
              </div>
              <button
                type="button"
                style={{ ...styles.secondaryBtn, color: tokens.danger, flexShrink: 0 }}
                disabled={busy === `revoke:${g.id}`}
                onClick={() => revoke(g.id)}
              >
                撤销
              </button>
            </li>
          ))}
        </ul>
      )}

      {revokedGrants.length > 0 && (
        <details style={{ marginTop: 10 }}>
          <summary style={{ ...styles.helpText, cursor: "pointer" }}>
            已撤销（{revokedGrants.length}）
          </summary>
          <ul style={styles.list}>
            {revokedGrants.slice(0, 10).map((g) => (
              <li key={g.id} style={{ ...styles.listItem, opacity: 0.7 }}>
                <div style={{ fontSize: 11 }}>
                  {g.label} / {g.caller_id} · 撤销于 {fmtTime(g.revoked_at)}
                </div>
              </li>
            ))}
          </ul>
        </details>
      )}

      {status && (
        <div
          style={{
            ...styles.helpText,
            marginTop: 8,
            color: status.includes("失败") ? tokens.danger : tokens.success,
          }}
        >
          {status}
        </div>
      )}
    </div>
  )
}

const styles: Record<string, CSSProperties> = {
  field: { marginBottom: 8 },
  label: {
    display: "block",
    fontSize: 12,
    fontWeight: 600,
    marginBottom: 4,
    color: tokens.text,
  },
  input: {
    width: "100%",
    boxSizing: "border-box",
    fontSize: 12,
    padding: "6px 8px",
    borderRadius: 6,
    border: `1px solid ${tokens.border}`,
    background: tokens.bg,
    color: tokens.text,
  },
  helpText: {
    fontSize: 11,
    color: tokens.textSecondary,
    lineHeight: 1.45,
  },
  row: {
    display: "flex",
    alignItems: "center",
    justifyContent: "space-between",
    gap: 8,
  },
  toggleBtn: {
    fontSize: 11,
    padding: "4px 10px",
    borderRadius: 6,
    border: `1px solid ${tokens.border}`,
    background: tokens.bgMuted,
    cursor: "pointer",
    color: tokens.text,
  },
  primaryBtn: {
    fontSize: 12,
    padding: "6px 12px",
    borderRadius: 6,
    border: "none",
    background: tokens.accent,
    color: tokens.userBubbleText,
    cursor: "pointer",
    fontWeight: 600,
  },
  secondaryBtn: {
    fontSize: 11,
    padding: "4px 8px",
    borderRadius: 6,
    border: `1px solid ${tokens.border}`,
    background: "transparent",
    cursor: "pointer",
    color: tokens.text,
  },
  issuedBox: {
    marginTop: 10,
    padding: 10,
    borderRadius: 8,
    border: `1px solid ${tokens.accent}`,
    background: tokens.accentSoft,
  },
  tokenCode: {
    display: "block",
    fontSize: 10,
    wordBreak: "break-all",
    lineHeight: 1.4,
    padding: 6,
    borderRadius: 4,
    background: tokens.bg,
    border: `1px solid ${tokens.border}`,
  },
  list: {
    listStyle: "none",
    margin: "8px 0 0",
    padding: 0,
  },
  listItem: {
    display: "flex",
    alignItems: "center",
    gap: 8,
    padding: "8px 0",
    borderBottom: `1px solid ${tokens.border}`,
  },
  meta: {
    fontSize: 10,
    color: tokens.textSecondary,
    marginTop: 2,
  },
}
