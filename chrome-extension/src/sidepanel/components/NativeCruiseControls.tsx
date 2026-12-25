import { useEffect, useRef, useState, type CSSProperties, type MouseEvent } from "react"
import { tokens } from "../ui/tokens"
import type { NativeChatState } from "../utils/native-chat"
import { isCruiseSites, isUpgrade, isV2CruisePolicy, refreshCruise, requestCruise, type NativeCruise } from "../utils/native-cruise"
import { AUTOPILOT_ARM_PHRASE, COMPOSER_CRUISE_SLOTS, tierShortLabel, type ComposerCruiseSlot } from "./autopilot-tier"

const scopes: Record<ComposerCruiseSlot, string> = {
  off: "每次操作前由你确认。",
  browser: "仅在限定站点内自动读取网页与结构、观察控件、滚动、翻页、等待和同源导航（单站点时可打开该站点首页）。列出全部标签页、悬停、双击、拖放、关闭标签仍逐次确认。",
  full: "点击、填写、下拉选择、聚焦回车等可能改变页面或触发提交表单的操作仍逐次确认；敏感表单强制人工接管。",
  full_protocol: "在限定站点内经逐次确认后，另允许打开受支持的跨站公开文档，或用网页中可见的纯收件人链接打开空白邮件草稿（不会发送邮件）。不允许任意执行脚本、系统命令或读写 Cookie。",
}
const limits = "仅适用于本次连接中新发起的普通本机模型对话，最长 8 小时或 300 次。截图、文件、任务委派和应用启动仍单独确认。"
const reset = "更换模型、关闭工具、断开或新增连接后失效。"

export function cruiseSummary(status: NativeCruise) {
  const label = tierShortLabel(status.tier)
  const review = status.pending ? ` · 等待桌面批准「${tierShortLabel(status.pending)}」` : ""
  if (status.tier === "off") return status.tools_enabled || status.pending ? label + review : "每次确认 · 浏览器工具未开启"
  const until = new Date(status.expires_at).toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" })
  return `${label} · 剩余 ${status.remaining} 次 · 至 ${until}${review}`
}

function useCruiseChange(status: NativeCruise) {
  const current = useRef<AbortController | null>(null)
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState("")
  useEffect(() => () => current.current?.abort(), [])
  const change = (event: MouseEvent, tier: ComposerCruiseSlot, phrase = "", sites = "") => {
    if (!event.isTrusted || current.current) return
    const control = new AbortController()
    current.current = control
    setBusy(true)
    setError("")
    void requestCruise(status, tier, phrase, control.signal, sites).catch(err => {
      if (control.signal.aborted) return
      setError(err.message)
      refreshCruise()
    }).finally(() => {
      if (control.signal.aborted) return
      current.current = null
      setBusy(false)
    })
  }
  return { busy, error, change }
}

/** Keep a single-click stop next to the composer even with its picker closed. */
export function StopCruise({ status }: { status: NativeCruise }) {
  const { busy, error, change } = useCruiseChange(status)
  const label = status.tier === "off" ? "取消巡航申请" : "关闭巡航并恢复每次确认"
  useEffect(() => {
    if (error) window.dispatchEvent(new CustomEvent("cmspark:toast", { detail: error }))
  }, [error])
  return <button type="button" className="cm-cruise-revoke" data-testid="native-cruise-revoke" disabled={busy}
    title={label} aria-label={label} onClick={event => change(event, "off")}
    style={{ ...button, minWidth: 30, minHeight: 30, padding: 0, borderRadius: 16, background: tokens.dangerSoft, color: tokens.danger }}>
    <svg width="14" height="14" viewBox="0 0 16 16" aria-hidden="true">
      <rect x="3" y="3" width="10" height="10" fill="currentColor" rx="2" />
    </svg>
  </button>
}

/** Shared by the settings page and the compact permission menu. Nothing writes
 * legacy trust flags. A new desktop revision remounts the form with no phrase. */
export function NativeCruiseControls({ status, chat, compact = false }: { status: NativeCruise; chat?: NativeChatState; compact?: boolean }) {
  const { busy, error, change } = useCruiseChange(status)
  const [choice, setChoice] = useState<ComposerCruiseSlot | null>(null)
  const [phrase, setPhrase] = useState("")
  const [sites, setSites] = useState(status.sites?.join(" ") ?? "")
  const entry = useRef<HTMLInputElement>(null)
  const prefix = compact ? "composer-cruise" : "settings-cruise"
  const v2Policy = isV2CruisePolicy(status)
  const canUpgrade = v2Policy && status.available && !status.pending
  const matches = phrase.trim() === AUTOPILOT_ARM_PHRASE
  const siteList = sites.trim() ? sites.trim().split(/\s+/) : []
  const invalidSites = siteList.length === 0 || !isCruiseSites(siteList)
  const maySubmit = matches && !invalidSites && !busy && canUpgrade
  useEffect(() => { if (choice) entry.current?.focus() }, [choice])
  const pick = (event: MouseEvent, tier: ComposerCruiseSlot) => {
    if (busy || !event.isTrusted) return
    if (!v2Policy && tier !== "off") return
    if (isUpgrade(status.tier, tier)) {
      if (!canUpgrade) return
      setChoice(tier)
      setSites(status.sites?.join(" ") ?? "")
      setPhrase("")
    } else change(event, tier)
  }
  return <div aria-label="网页自主度" role="group" style={{ display: "grid", gap: 8, minWidth: 0, padding: compact ? 5 : 0 }}>
    <div role="status" style={{ color: tokens.text, fontSize: 13, lineHeight: 1.6, fontWeight: 600, overflowWrap: "anywhere" }}>
      {cruiseSummary(status)}
    </div>
    {chat?.protocol === "local" && chat.ready && <div style={note}>本机模型 · {chat.model_name}</div>}
    {!!status.sites?.length && <div style={note}>当前仅限 {status.sites.join("、")}。列出标签页、检索对话和其他站点操作仍需确认，范围外邮件链接不可用。</div>}
    {status.pending && <div style={{ ...note, ...warning }}>
      请在申请后 90 秒内到桌面端「设置 → 浏览器扩展」核对模型、地址、权限和站点。批准前沿用原档位和原范围。
      <button type="button" style={{ ...button, marginTop: 6 }} disabled={busy}
        onClick={event => change(event, v2Policy ? status.tier : "off")}>取消申请</button>
    </div>}
    {!v2Policy && <div style={{ ...note, ...warning }}>当前桌面端未协商 ActionClass v2 分级策略（旧版主机），暂不支持从此面板开启或升级巡航；如已有巡航生效，可随时点击恢复「每次确认」。</div>}
    {status.reason && <div style={note}>{status.reason}</div>}
    {v2Policy && !status.available && !status.reason && <div style={note}>请连接一个已配对的扩展，并选择可用的本机模型。</div>}
    {choice ? <>
      <strong style={{ fontSize: 14 }}>申请「{tierShortLabel(choice)}」</strong>
      <div style={{ ...note, ...warning }}>
        {COMPOSER_CRUISE_SLOTS.filter(tier => tier !== "off" && !isUpgrade(choice, tier)).map(tier => <div key={tier}>{scopes[tier]}</div>)}
      </div>
      <div style={note}>{limits}{reset}{!status.tools_enabled && "批准时将同时开启浏览器工具。"}</div>
      {status.tier !== "off" && <div style={note}>升档时可更换限定站点名单，桌面批准后才生效，不支持无站点限制的全局巡航。</div>}
      <label style={{ ...note, display: "grid", gap: 5 }}>
        限定自动操作的站点（必填，1-8 个 HTTPS 站点）
        <input type="text" value={sites} aria-invalid={invalidSites} onChange={event => { setSites(event.target.value); setPhrase("") }}
          disabled={busy} data-testid={prefix + "-sites"} autoComplete="off" spellCheck={false}
          placeholder="https://example.com" maxLength={2048} style={{ boxSizing:"border-box", width:"100%", minWidth:0,
            padding:"8px 10px", fontSize:13, color:tokens.text, background:tokens.bgElevated, borderRadius:8, border:"1px solid "+tokens.borderStrong }} />
        {invalidSites ? <span role="alert" style={{ color: tokens.warningText }}>请填写 1 至 8 个 HTTPS 站点，用空格分隔。请去掉路径、结尾斜线、通配符和重复项。</span>
          : "仅限上述 1 至 8 个 HTTPS 站点（空格分隔）。列出全部标签页、点击、输入、悬停、拖放、关闭标签与其他站点操作仍逐次确认。"}
      </label>
      <label style={{ ...note, display: "grid", gap: 5 }}>
        输入「{AUTOPILOT_ARM_PHRASE}」后提交桌面确认
        <input type="text" ref={entry} placeholder={AUTOPILOT_ARM_PHRASE} value={phrase} disabled={busy}
          data-testid={prefix + "-phrase"} autoComplete="off" spellCheck={false} maxLength={32}
          onChange={event => setPhrase(event.target.value)} style={{
            boxSizing: "border-box", width: "100%", minWidth: 0, padding: "8px 10px", fontSize: 14, color: tokens.text,
            background: tokens.bgElevated, borderRadius: 8, border: "1px solid " + tokens.borderStrong,
          }} />
      </label>
      {phrase && !matches && <div style={{ ...note, color: tokens.warningText }}>请核对确认词，输入时无需引号。</div>}
      <div style={{ display: "flex", gap: 6, flexWrap: "wrap", justifyContent: "flex-end" }}>
        <button type="button" disabled={busy} onClick={() => { setChoice(null); setPhrase("") }} style={button}>返回</button>
        <button type="button" disabled={!maySubmit} data-testid={prefix + "-arm-confirm"}
          onClick={event => change(event, choice, phrase, sites)} style={{
            ...button, ...(maySubmit ? { background: tokens.actionPrimary, color: tokens.actionInk } : { cursor: "default", color: tokens.textMuted }),
          }}>{busy ? "提交中…" : "提交桌面确认"}</button>
      </div>
    </> : <>
      {COMPOSER_CRUISE_SLOTS.map(tier => {
        const selected = tier === status.tier
        const disabled = busy || selected || (!v2Policy && tier !== "off") || (!canUpgrade && isUpgrade(status.tier, tier))
        return <button key={tier} type="button" data-testid={prefix + "-slot-" + tier}
          onClick={event => pick(event, tier)} disabled={disabled} aria-pressed={selected}
          style={{ ...button, textAlign: "left", display: "grid", gap: 4, padding: compact ? "8px 10px" : 12,
            background: selected ? tokens.accentSoft : tokens.bgMuted, color: selected ? tokens.accentText : tokens.text,
            cursor: disabled ? "default" : "pointer", opacity: disabled && !selected ? .62 : 1 }}>
          <span style={{ display: "flex", justifyContent: "space-between", gap: 8, fontWeight: 550 }}>
            {tierShortLabel(tier)}{selected && <small>当前</small>}
          </span>
          {!compact && <span style={note}>{v2Policy || tier === "off" ? scopes[tier] : "需升级桌面端并协商 ActionClass v2 后才可启用此档位。"}</span>}
        </button>
      })}
      <div style={note}>{compact ? "升档需桌面确认。恢复「每次确认」可关闭巡航。" : limits + reset}</div>
      {status.tier !== "off" && !status.pending && <div style={note}>仅修改站点时，请先恢复「每次确认」再申请。升档时可同时修改。</div>}
    </>}
    {error && <div role="alert" style={{ ...note, color: tokens.danger }}>{error}</div>}
  </div>
}

const note: CSSProperties = { fontSize: 12, lineHeight: 1.55, color: tokens.textSecondary, overflowWrap: "anywhere", fontWeight: 400 }
const warning: CSSProperties = { padding: 10, color: tokens.warningText, background: tokens.warningSoft, borderRadius: 8 }
const button: CSSProperties = {
  border: 0, minHeight: 34, padding: "7px 12px", borderRadius: 9, cursor: "pointer",
  background: tokens.bgMuted, color: tokens.text, fontFamily: tokens.font, fontSize: 13,
}
