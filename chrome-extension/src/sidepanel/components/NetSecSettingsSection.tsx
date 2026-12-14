// NetSec allowlist + per-thread task auth — lives in Settings (not 场景 panel).
// Product: docs/superpowers/specs/2026-07-31-mission-pack-ux-redesign.md scheme T

import { useEffect, useRef, useState, type CSSProperties } from "react"
import { useAgentStore } from "../store/agentStore"
import { tokens } from "../ui/tokens"
import { issueModulesListId, modulesListGeneration } from "../utils/modules-list-epoch"

type ModuleStateView = {
  available?: boolean
  enabled?: boolean
  target_allowlist?: string[]
  require_task_auth?: boolean
}

/** Client-side mirror of companion isValidNetsecAllowlistEntry (best-effort UX). */
function looksLikeAllowlistEntry(raw: string): boolean {
  const t = raw.trim()
  if (!t || t.length > 253) return false
  if (t === "*" || t === "*.*" || t === "*.") return false
  if (t.includes(":")) return false
  if (/^\d{1,3}(?:\.\d{1,3}){3}(?:\/\d{1,2})?$/.test(t)) return true
  if (t.startsWith("*.")) return t.length > 2 && !t.slice(2).includes("*")
  return /^[a-zA-Z0-9]([a-zA-Z0-9.-]*[a-zA-Z0-9])?$/.test(t)
}

type NetsecStatus = { text: string; tone: "status" | "alert" }

type PendingNetsecOp =
  | { kind: "enable"; id: string; timer: ReturnType<typeof setTimeout> }
  | {
      kind: "allowlist"
      id: string
      expectedAllowlist: string[]
      draftToClear?: string
      thenAuthorize?: { threadId: string; targets: string[] }
      timer: ReturnType<typeof setTimeout>
    }
  | {
      kind: "auth"
      id: string
      threadId: string
      targets: string[]
      timer: ReturnType<typeof setTimeout>
    }

const NETSEC_OP_TIMEOUT_MS = 10_000
let netsecReqSeq = 0

function nextNetsecRequestId(kind: PendingNetsecOp["kind"]): string {
  const uuid = globalThis.crypto?.randomUUID?.()
  if (uuid) return `netsec-${kind}-${uuid}`
  netsecReqSeq += 1
  return `netsec-${kind}-${netsecReqSeq}-${Date.now()}`
}

function isOwnedNetsecError(msg: any, op: PendingNetsecOp): boolean {
  const msgId = typeof msg?.id === "string" && msg.id.length > 0 ? msg.id : null
  if (msgId) return msgId === op.id
  const family = typeof msg?.family === "string" && msg.family.length > 0 ? msg.family : null
  if (family && family !== "modules" && family !== "netsec") return false
  const reqType = typeof msg?.request_type === "string" && msg.request_type.length > 0 ? msg.request_type : null
  const expectedType =
    op.kind === "enable"
      ? "modules.set_enabled"
      : op.kind === "allowlist"
        ? "modules.update"
        : "netsec.authorize_task"
  if (reqType) return reqType === expectedType
  if (family === "modules" || family === "netsec") return true
  const text = typeof msg?.error === "string" ? msg.error : ""
  return /enterprise_profile_required|netsec|target_allowlist|allowlist|user_gesture|module_disabled|module_unavailable|module not available|thread not found|targets required|authorized must be true/i.test(
    text,
  )
}

export function NetSecSettingsSection() {
  const { state, dispatch } = useAgentStore()
  const [modules, setModules] = useState<Record<string, ModuleStateView>>({})
  const [status, setStatus] = useState<NetsecStatus | null>(null)
  const [busy, setBusy] = useState<string | null>(null)
  const [newTarget, setNewTarget] = useState("")
  const [selectedAuth, setSelectedAuth] = useState<Set<string>>(new Set())
  const [authorizeAlso, setAuthorizeAlso] = useState(true)
  const appliedList = useRef(0)
  const pendingOpRef = useRef<PendingNetsecOp | null>(null)
  const retiredIdsRef = useRef<Set<string>>(new Set())

  const activeThread = (state.threads || []).find((t: any) => t.id === state.activeThreadId)
  const threadAuth = (activeThread as any)?.netsec_task_auth as
    | { authorized?: boolean; targets?: string[]; at?: string }
    | null
    | undefined

  const netsec = modules.netsec
  const netsecEnabled = netsec?.enabled === true
  const allowlist = Array.isArray(netsec?.target_allowlist) ? netsec!.target_allowlist! : []
  const authTargets = threadAuth?.authorized ? threadAuth.targets || [] : []

  const reportStatus = (text: string, tone: NetsecStatus["tone"] = "status") => {
    setStatus({ text, tone })
  }

  const retirePendingOp = (): PendingNetsecOp | null => {
    const op = pendingOpRef.current
    if (!op) return null
    clearTimeout(op.timer)
    retiredIdsRef.current.add(op.id)
    pendingOpRef.current = null
    return op
  }

  const refresh = () => {
    chrome.runtime.sendMessage({ type: "modules.list", id: issueModulesListId() })
  }

  const sendAuthorizeTask = (threadId: string, targets: string[]) => {
    if (pendingOpRef.current) return
    const id = nextNetsecRequestId("auth")
    setBusy("netsec-auth")
    const timer = setTimeout(() => {
      if (pendingOpRef.current?.id !== id) return
      retirePendingOp()
      setBusy(null)
      reportStatus("本对话扫描授权结果未知。请刷新后核对当前授权状态，不要盲目重试。", "alert")
    }, NETSEC_OP_TIMEOUT_MS)
    pendingOpRef.current = { kind: "auth", id, threadId, targets, timer }
    try {
      chrome.runtime.sendMessage(
        {
          type: "netsec.authorize_task",
          id,
          thread_id: threadId,
          authorized: true,
          user_gesture: true,
          targets,
        },
        (resp?: { ok?: boolean; error?: string }) => {
          if (pendingOpRef.current?.id !== id) return
          const channel = chrome.runtime.lastError?.message
          if (channel || resp?.ok === false) {
            retirePendingOp()
            setBusy(null)
            reportStatus(channel || resp?.error || "本对话扫描授权请求未送达，请检查 Companion 连接", "alert")
          }
        },
      )
    } catch (err) {
      if (pendingOpRef.current?.id === id) {
        retirePendingOp()
        setBusy(null)
        reportStatus(err instanceof Error ? err.message : "本对话扫描授权请求未送达，请检查 Companion 连接", "alert")
      }
    }
  }

  useEffect(() => {
    refresh()
    const handler = (msg: any) => {
      const msgId = typeof msg?.id === "string" && msg.id.length > 0 ? msg.id : null
      if (msg?.type === "thread.mutation.connection" && msg.state !== "connected") {
        const op = retirePendingOp()
        if (op) {
          setBusy(null)
          reportStatus(
            op.kind === "allowlist"
              ? "连接已断开，允许扫描目标保存结果未知，输入草稿已保留，未自动发送本对话授权。请重连后核对。"
              : op.kind === "auth"
                ? "连接已断开，本对话扫描授权结果未知。请重连后核对。"
                : "连接已断开，网络扫描开启结果未知。请重连后刷新核对。",
            "alert",
          )
        }
        return
      }
      if (msg?.type === "modules.list") {
        const generation = modulesListGeneration(msg.id)
        if (generation == null || generation <= appliedList.current) return
        appliedList.current = generation
        if (msg.modules) setModules(msg.modules)
        return
      }
      if (msg?.type === "modules.updated") {
        if (msg.modules) setModules(msg.modules)
        if (msgId && retiredIdsRef.current.has(msgId)) return
        const op = pendingOpRef.current
        if (!op) return
        if (op.kind === "enable") {
          if (msgId && msgId !== op.id) return
          if (!msgId && msg.modules?.netsec?.enabled !== true) return
          retirePendingOp()
          setBusy(null)
          if (msg.modules?.netsec?.enabled === true) {
            reportStatus("网络扫描能力已开启", "status")
          } else {
            reportStatus("网络扫描能力未开启，请核对当前能力档与配置后重试", "alert")
          }
          return
        }
        if (op.kind === "allowlist") {
          if (msgId && msgId !== op.id) return
          const updatedAllowlist = Array.isArray(msg.module?.target_allowlist)
            ? (msg.module.target_allowlist as string[])
            : null
          if (
            !updatedAllowlist ||
            updatedAllowlist.length !== op.expectedAllowlist.length ||
            !op.expectedAllowlist.every((entry) => updatedAllowlist.includes(entry))
          ) {
            return
          }
          retirePendingOp()
          if (op.draftToClear) {
            const targetToClear = op.draftToClear
            setNewTarget((current) => (current.trim() === targetToClear ? "" : current))
          }
          if (op.thenAuthorize) {
            reportStatus("允许扫描的目标已更新，正在提交本对话授权…", "status")
            sendAuthorizeTask(op.thenAuthorize.threadId, op.thenAuthorize.targets)
            return
          }
          setBusy(null)
          reportStatus("允许扫描的目标已更新", "status")
          return
        }
        return
      }
      if (msg?.type === "netsec.authorized" && msg.thread?.id) {
        dispatch({ type: "UPSERT_THREAD", thread: msg.thread })
        if (msgId && retiredIdsRef.current.has(msgId)) return
        const op = pendingOpRef.current
        if (op?.kind !== "auth") return
        if (msgId && msgId !== op.id) return
        if (msg.thread.id !== op.threadId) return
        retirePendingOp()
        setBusy(null)
        const n = msg.thread?.netsec_task_auth?.targets?.length ?? 0
        reportStatus(`本对话已授权 ${n} 个扫描目标`, "status")
        return
      }
      if (msg?.type === "error") {
        if (msgId && retiredIdsRef.current.has(msgId)) return
        const op = pendingOpRef.current
        if (!op || !isOwnedNetsecError(msg, op)) return
        retirePendingOp()
        setBusy(null)
        reportStatus(typeof msg.error === "string" && msg.error ? msg.error : "操作失败", "alert")
      }
    }
    chrome.runtime.onMessage.addListener(handler)
    return () => {
      retirePendingOp()
      chrome.runtime.onMessage.removeListener(handler)
    }
  }, [dispatch])

  useEffect(() => {
    setSelectedAuth((prev) => {
      const next = new Set<string>()
      for (const e of allowlist) {
        if (prev.has(e) || prev.size === 0) next.add(e)
      }
      if (prev.size > 0) {
        for (const e of allowlist) {
          if (!prev.has(e)) next.add(e)
        }
      }
      return next
    })
  }, [allowlist.join("\0")])

  const enableNetsec = () => {
    if (pendingOpRef.current) return
    const id = nextNetsecRequestId("enable")
    setBusy("modules")
    setStatus(null)
    const timer = setTimeout(() => {
      if (pendingOpRef.current?.id !== id) return
      retirePendingOp()
      setBusy(null)
      reportStatus("网络扫描开启结果未知，请刷新本机能力列表核对，不要盲目重试。", "alert")
    }, NETSEC_OP_TIMEOUT_MS)
    pendingOpRef.current = { kind: "enable", id, timer }
    try {
      chrome.runtime.sendMessage(
        { type: "modules.set_enabled", id, module: "netsec", enabled: true },
        (resp?: { ok?: boolean; error?: string }) => {
          if (pendingOpRef.current?.id !== id) return
          const channel = chrome.runtime.lastError?.message
          if (channel || resp?.ok === false) {
            retirePendingOp()
            setBusy(null)
            reportStatus(channel || resp?.error || "网络扫描开启请求未送达，请检查 Companion 连接", "alert")
            return
          }
          reportStatus("已发送开启请求，等待 Companion 确认（需 enterprise 档）", "status")
        },
      )
    } catch (err) {
      if (pendingOpRef.current?.id === id) {
        retirePendingOp()
        setBusy(null)
        reportStatus(err instanceof Error ? err.message : "网络扫描开启请求未送达，请检查 Companion 连接", "alert")
      }
    }
  }

  const persistAllowlist = (next: string[], thenAuthorize?: string[], draftToClear?: string) => {
    if (pendingOpRef.current) return
    const id = nextNetsecRequestId("allowlist")
    setBusy("netsec-allowlist")
    setStatus(null)
    const timer = setTimeout(() => {
      if (pendingOpRef.current?.id !== id) return
      retirePendingOp()
      setBusy(null)
      reportStatus("允许扫描目标保存结果未知，输入草稿已保留，未自动发送本对话授权。请刷新后核对当前列表。", "alert")
    }, NETSEC_OP_TIMEOUT_MS)
    pendingOpRef.current = {
      kind: "allowlist",
      id,
      expectedAllowlist: next,
      draftToClear,
      thenAuthorize:
        thenAuthorize && thenAuthorize.length > 0 && state.activeThreadId
          ? { threadId: state.activeThreadId, targets: thenAuthorize }
          : undefined,
      timer,
    }
    try {
      chrome.runtime.sendMessage(
        {
          type: "modules.update",
          id,
          module: "netsec",
          patch: { target_allowlist: next },
        },
        (resp?: { ok?: boolean; error?: string }) => {
          if (pendingOpRef.current?.id !== id) return
          const channel = chrome.runtime.lastError?.message
          if (channel || resp?.ok === false) {
            retirePendingOp()
            setBusy(null)
            reportStatus(channel || resp?.error || "允许扫描列表请求未送达，请检查 Companion 连接", "alert")
          }
        },
      )
    } catch (err) {
      if (pendingOpRef.current?.id === id) {
        retirePendingOp()
        setBusy(null)
        reportStatus(err instanceof Error ? err.message : "允许扫描列表请求未送达，请检查 Companion 连接", "alert")
      }
    }
  }

  const addTarget = () => {
    if (pendingOpRef.current) return
    const entry = newTarget.trim()
    if (!entry) {
      reportStatus("请输入 IP / CIDR / 主机名", "alert")
      return
    }
    if (!looksLikeAllowlistEntry(entry)) {
      reportStatus("格式无效：支持 IPv4、CIDR、hostname、*.suffix", "alert")
      return
    }
    if (allowlist.includes(entry)) {
      reportStatus("已在允许列表中", "status")
      setNewTarget("")
      return
    }
    const next = [...allowlist, entry]
    if (authorizeAlso && state.activeThreadId) {
      const ok = window.confirm(
        `将添加并授权本对话扫描：\n${entry}\n\n确认你拥有该目标的测试授权？`,
      )
      if (!ok) return
      persistAllowlist(
        next,
        [entry, ...(threadAuth?.targets || [])].filter((v, i, a) => a.indexOf(v) === i),
        entry,
      )
    } else {
      persistAllowlist(next, undefined, entry)
    }
  }

  const removeTarget = (entry: string) => {
    if (pendingOpRef.current) return
    const next = allowlist.filter((x) => x !== entry)
    setSelectedAuth((prev) => {
      const s = new Set(prev)
      s.delete(entry)
      return s
    })
    persistAllowlist(next)
  }

  const toggleAuthSelect = (entry: string) => {
    setSelectedAuth((prev) => {
      const s = new Set(prev)
      if (s.has(entry)) s.delete(entry)
      else s.add(entry)
      return s
    })
  }

  const authorizeSelected = () => {
    if (pendingOpRef.current) return
    if (!state.activeThreadId) {
      reportStatus("请先选择对话（侧栏线程）", "alert")
      return
    }
    const targets = allowlist.filter((e) => selectedAuth.has(e))
    if (targets.length === 0) {
      reportStatus("请先勾选要授权的目标", "alert")
      return
    }
    const ok = window.confirm(
      `确认你拥有对这些目标的测试授权？\n${targets.join("\n")}\n\n授权仅作用于当前对话。`,
    )
    if (!ok) return
    setStatus(null)
    sendAuthorizeTask(state.activeThreadId, targets)
  }

  const authorizeAll = () => {
    if (pendingOpRef.current) return
    if (!allowlist.length) {
      reportStatus("允许列表为空，请先添加目标", "alert")
      return
    }
    setSelectedAuth(new Set(allowlist))
    if (!state.activeThreadId) {
      reportStatus("请先选择对话（侧栏线程）", "alert")
      return
    }
    const ok = window.confirm(
      `确认你拥有对全部目标的测试授权？\n${allowlist.join("\n")}\n\n授权仅作用于当前对话。`,
    )
    if (!ok) return
    setStatus(null)
    sendAuthorizeTask(state.activeThreadId, allowlist)
  }

  return (
    <div data-testid="netsec-settings">
      <div style={styles.sectionTitle}>网络扫描（NetSec）</div>
      <div style={styles.help}>
        允许扫描的目标为 <strong>安装级</strong> 配置；对本对话的扫描授权绑定当前线程。
        真正调用 <code>netsec_port_scan</code> 时仍可能弹出确认台（L2）。
      </div>
      {status && (
        <div
          role={status.tone === "alert" ? "alert" : "status"}
          aria-live={status.tone === "alert" ? "assertive" : "polite"}
          style={status.tone === "alert" ? styles.statusAlert : styles.status}
        >
          {status.text}
        </div>
      )}

      {!netsecEnabled ? (
        <div style={styles.banner}>
          <span>本机「网络扫描」能力未开启</span>
          <button type="button" style={styles.primaryBtn} onClick={enableNetsec} disabled={!!busy}>
            开启
          </button>
        </div>
      ) : (
        <div style={styles.card}>
          {allowlist.length === 0 ? (
            <div style={styles.empty}>尚未添加目标 — 添加 IP/主机后才能扫描</div>
          ) : (
            <ul style={styles.chipList}>
              {allowlist.map((entry) => {
                const authed = authTargets.some((t) => t.toLowerCase() === entry.toLowerCase())
                return (
                  <li key={entry} style={styles.chipRow}>
                    <label style={styles.chipLabel}>
                      <input
                        type="checkbox"
                        checked={selectedAuth.has(entry)}
                        onChange={() => toggleAuthSelect(entry)}
                        style={{ marginRight: 6 }}
                      />
                      <code style={styles.chipCode}>{entry}</code>
                      {authed && <span style={styles.badgeOk}>本对话已授权</span>}
                    </label>
                    <button
                      type="button"
                      style={styles.removeBtn}
                      title="从允许列表移除"
                      onClick={() => removeTarget(entry)}
                      disabled={busy === "netsec-allowlist"}
                    >
                      ×
                    </button>
                  </li>
                )
              })}
            </ul>
          )}

          <div style={styles.addRow}>
            <input
              type="text"
              value={newTarget}
              onChange={(e) => setNewTarget(e.target.value)}
              onKeyDown={(e) => {
                if (e.key === "Enter") {
                  e.preventDefault()
                  addTarget()
                }
              }}
              placeholder="IPv4 / CIDR / hostname / *.suffix"
              style={styles.input}
              disabled={!!busy}
            />
            <button type="button" style={styles.primaryBtn} onClick={addTarget} disabled={!!busy}>
              添加
            </button>
          </div>
          <label style={styles.checkLabel}>
            <input
              type="checkbox"
              checked={authorizeAlso}
              onChange={(e) => setAuthorizeAlso(e.target.checked)}
              style={{ marginRight: 6 }}
            />
            添加后立即授权本对话扫描该目标
          </label>

          <div style={styles.authRow}>
            <button
              type="button"
              style={styles.primaryBtn}
              onClick={authorizeSelected}
              disabled={!!busy || !allowlist.length}
            >
              授权所选 → 本对话
            </button>
            <button
              type="button"
              style={styles.secondaryBtn}
              onClick={authorizeAll}
              disabled={!!busy || !allowlist.length}
            >
              授权全部
            </button>
          </div>
          {authTargets.length > 0 ? (
            <div style={styles.authHint}>
              本对话已授权: <code style={{ fontSize: 10 }}>{authTargets.join(", ")}</code>
              {threadAuth?.at ? (
                <span style={{ color: tokens.textMuted }}> · {new Date(threadAuth.at).toLocaleString()}</span>
              ) : null}
            </div>
          ) : (
            <div style={styles.authHint}>本对话尚未授权扫描 — 勾选目标后点「授权所选」</div>
          )}
          {!state.activeThreadId && (
            <div style={{ ...styles.authHint, color: tokens.warning }}>
              当前无活动对话 — 授权前请先在侧栏选择线程
            </div>
          )}
        </div>
      )}
    </div>
  )
}

const styles: Record<string, CSSProperties> = {
  sectionTitle: {
    fontSize: 13,
    fontWeight: 650,
    color: tokens.text,
    marginBottom: 6,
  },
  help: {
    fontSize: 11,
    color: tokens.textMuted,
    lineHeight: 1.45,
    marginBottom: 8,
  },
  status: { fontSize: 11, color: tokens.accent, marginBottom: 6 },
  statusAlert: { fontSize: 11, color: tokens.danger, marginBottom: 6 },
  banner: {
    display: "flex",
    justifyContent: "space-between",
    alignItems: "center",
    gap: 8,
    padding: "8px 10px",
    background: tokens.warningSoft,
    borderRadius: 8,
    fontSize: 12,
  },
  card: {
    border: `1px solid ${tokens.border}`,
    borderRadius: 8,
    padding: 10,
    background: tokens.bg,
  },
  empty: { fontSize: 11, color: tokens.textSecondary, marginBottom: 8 },
  chipList: { listStyle: "none", margin: 0, padding: 0, marginBottom: 8 },
  chipRow: {
    display: "flex",
    alignItems: "center",
    justifyContent: "space-between",
    gap: 6,
    padding: "4px 0",
    borderBottom: `1px solid ${tokens.border}`,
  },
  chipLabel: { display: "flex", alignItems: "center", flex: 1, minWidth: 0, fontSize: 12 },
  chipCode: { fontSize: 11, overflow: "hidden", textOverflow: "ellipsis" },
  badgeOk: {
    marginLeft: 6,
    fontSize: 10,
    color: tokens.success,
    fontWeight: 600,
    flexShrink: 0,
  },
  removeBtn: {
    border: "none",
    background: "transparent",
    color: tokens.textMuted,
    cursor: "pointer",
    fontSize: 14,
    lineHeight: 1,
  },
  addRow: { display: "flex", gap: 6, marginBottom: 6 },
  input: {
    flex: 1,
    fontSize: 12,
    padding: "6px 8px",
    borderRadius: 6,
    border: `1px solid ${tokens.border}`,
    fontFamily: tokens.fontMono,
  },
  checkLabel: {
    display: "flex",
    alignItems: "center",
    fontSize: 11,
    color: tokens.textSecondary,
    marginBottom: 8,
  },
  authRow: { display: "flex", gap: 6, flexWrap: "wrap", marginBottom: 6 },
  authHint: { fontSize: 11, color: tokens.textMuted },
  primaryBtn: {
    fontSize: 11,
    padding: "4px 8px",
    borderRadius: 6,
    border: `1px solid ${tokens.borderStrong}`,
    background: tokens.bgActive,
    color: tokens.accent,
    cursor: "pointer",
    fontFamily: tokens.font,
  },
  secondaryBtn: {
    fontSize: 11,
    padding: "4px 8px",
    borderRadius: 6,
    border: `1px solid ${tokens.borderStrong}`,
    background: tokens.bgElevated,
    color: tokens.text,
    cursor: "pointer",
    fontFamily: tokens.font,
  },
}
