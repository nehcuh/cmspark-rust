import { useEffect, useRef, useState, type CSSProperties, type MouseEvent } from "react"
import { tokens } from "../ui/tokens"
import type { NativeChatState } from "../utils/native-chat"
import { isUpgrade, isV2CruisePolicy, parseCruiseSites, refreshCruise, requestCruise, requiresCruiseReview, scopeMatches, type CruiseScope, type NativeCruise, type PageRecovery } from "../utils/native-cruise"
import { AUTOPILOT_ARM_PHRASE, COMPOSER_CRUISE_SLOTS, nativeCruiseLabel, tierShortLabel, type ComposerCruiseSlot } from "./autopilot-tier"

const scopes: Record<ComposerCruiseSlot, string> = {
  off: "每次操作前由你确认。",
  browser: "自动读取、滚动、翻页和同源跳转。列出全部标签页、打开跨站文档、点击、填写与提交仍需确认。",
  full: "自动范围与网页巡航相同。点击、填写、选择和回车仍逐次确认，敏感表单交由你操作。",
  full_protocol: "另可逐次确认通过网页中可见的纯收件人链接打开空白邮件草稿（不会发送邮件）。",
}
const shortScope: Record<ComposerCruiseSlot, string> = {
  off: "读取、滚动和操作前都先询问。",
  browser: "自动读页、滚动和同源跳转。点击、填写与提交仍要确认。",
  full: "与网页巡航的自动范围相同，保留供旧配置使用。",
  full_protocol: "另可确认打开空白邮件草稿，不能自动发送。",
}
const limits = "仅适用于本次连接中新发起的普通本机模型对话，最长 8 小时或 300 次。截图、文件、任务委派和应用启动仍单独确认。"
const reset = "更换模型、关闭工具、断开或新增连接后失效。"

export function activeCruiseHint(status: NativeCruise) {
  if (isV2CruisePolicy(status)) return "巡航范围内可自动阅读、翻页。点击、填写和提交仍需逐次确认。"
  return status.tier === "browser" ? "旧版网页巡航可能自动列出和关闭标签页。" : "旧版授权可能自动点击、填写和关闭标签页。"
}

export function cruiseLabel(status: NativeCruise, tier = status.tier) {
  return tier === "off" || isV2CruisePolicy(status) ? nativeCruiseLabel(tier) : "旧版" + tierShortLabel(tier)
}

export function cruiseSummary(status: NativeCruise) {
  if (status.pending_each) return "每次确认 · 等待桌面批准，浏览器工具尚未开启"
  const label = cruiseLabel(status)
  const review = status.pending ? ` · 等待桌面批准「${cruiseLabel(status, status.pending)}」` : ""
  if (status.tier === "off") return status.tools_enabled || status.pending ? label + review : "每次确认 · 浏览器工具未开启"
  const until = new Date(status.expires_at).toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" })
  const range = !isV2CruisePolicy(status) && !status.sites?.length ? " · 旧版未限定网站"
    : status.scope?.kind === "all_supported" ? " · 不限网站" : ""
  return `${label}${range} · 剩余 ${status.remaining} 次 · 至 ${until}${review}`
}

function useCruiseChange(status: NativeCruise) {
  const current = useRef<AbortController | null>(null)
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState("")
  useEffect(() => () => current.current?.abort(), [])
  const change = (event: MouseEvent, tier: ComposerCruiseSlot | "ask_each", phrase = "", sites: string | CruiseScope = "") => {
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

export function CurrentPageRecovery({state, reason}: {state:PageRecovery; reason?:string}) {
  return <div role="status" data-testid="page-permission-recovery"
    style={{...note,margin:"6px 10px",padding:"8px 10px",borderRadius:10,background:tokens.bgMuted}}>
    {state === "checking" ? "正在核对当前页权限，问题尚未发送。"
      : state === "pending" ? "正在等待桌面批准，问题尚未发送。批准后请核对当前标签页，再点发送。"
      : state === "unavailable" ? "当前页暂不可用，问题尚未发送。" + (reason || "请在桌面端核对模型和浏览器连接。")
      : "当前连接无法确认网页权限，问题尚未发送。请先复制保留问题，在 chrome://extensions 重新加载 CMspark，再重新打开侧栏。若仍不可用，请更新扩展和桌面端。"}
  </div>
}

export function CurrentPagePermission({status,canSend,onTextOnly}: {
  status: NativeCruise; canSend:boolean; onTextOnly:()=>void
}) {
  const {busy,error,change} = useCruiseChange(status)
  return <div style={{...note,margin:"6px 10px",padding:"8px 10px",borderRadius:10,background:tokens.bgMuted}}>
    <div role="status">{status.pending_each
      ? "请在桌面端批准。问题尚未发送，批准后请核对当前标签页，再点发送。"
      : "浏览器工具未开启，问题尚未发送。可申请开启工具，每次操作前都会询问你。"}
    </div>
    <div style={{display:"flex",gap:6,flexWrap:"wrap",marginTop:6}}>
      <button type="button" data-testid="page-confirm-each" disabled={busy}
        onClick={event=>change(event,status.pending_each?"off":"ask_each")}
        style={{...button,background:tokens.accentSoft,color:tokens.accentText}}>
        {busy ? "提交中…" : status.pending_each ? "取消申请" : "申请每次确认"}
      </button>
      <button type="button" data-testid="page-text-only" disabled={!canSend}
        onClick={event=>{ if (event.isTrusted && canSend) onTextOnly() }} style={button}>仅对话发送</button>
    </div>
    {(error || status.reason) && <div role="alert">{error || status.reason}</div>}
  </div>
}

/** Keep a single-click stop next to the composer even with its picker closed. */
export function StopCruise({ status, onStop }: { status: NativeCruise; onStop?: () => void }) {
  const { busy, error, change } = useCruiseChange(status)
  const label = status.pending_each ? "取消每次确认申请" : status.tier === "off" ? "取消巡航申请" : "关闭巡航并恢复每次确认"
  useEffect(() => {
    if (error) window.dispatchEvent(new CustomEvent("cmspark:toast", { detail: error }))
  }, [error])
  return <button type="button" className="cm-cruise-revoke" data-testid="native-cruise-revoke" disabled={busy}
    title={label} aria-label={label} onClick={event => {
      if (!event.isTrusted) return
      change(event, "off")
      onStop?.()
    }}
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
  const scoped = status.cruise_scope_v1 === true
  const currentSites = status.scope?.kind === "sites" ? status.scope.sites : status.sites
  const [sites, setSites] = useState(currentSites?.join(" ") ?? "")
  const [kind, setKind] = useState<CruiseScope["kind"] | null>(null)
  const entry = useRef<HTMLInputElement>(null)
  const prefix = compact ? "composer-cruise" : "settings-cruise"
  const v2Policy = isV2CruisePolicy(status)
  const canUpgrade = v2Policy && status.available && !status.pending && !status.pending_each
  const canAsk = canUpgrade && status.confirm_each_v1 && status.tier === "off" && !status.tools_enabled &&
    chat?.protocol === "local" && chat.ready && chat.authorized
  const matches = phrase.trim() === AUTOPILOT_ARM_PHRASE
  const siteList = parseCruiseSites(sites)
  const scope: CruiseScope | undefined = kind === "all_supported" ? {kind}
    : kind === "sites" && siteList ? {kind, sites:siteList} : undefined
  const changed = choice !== status.tier || !scopeMatches(scope,status.scope)
  const review = choice && requiresCruiseReview(status,choice,scope)
  const maySubmit = !!scope && changed && (scoped || matches) && !busy && canUpgrade
  useEffect(() => { if (choice && kind === "sites") entry.current?.focus() }, [choice, kind])
  const pick = (event: MouseEvent, tier: ComposerCruiseSlot) => {
    if (busy || !event.isTrusted) return
    if (tier === "off" && canAsk) return change(event,"ask_each")
    if (!v2Policy && tier !== "off") return
    if (isUpgrade(status.tier, tier) || (scoped && tier !== "off" && tier === status.tier)) {
      if (!canUpgrade) return
      setChoice(tier)
      setSites(currentSites?.join(" ") ?? "")
      setKind(scoped ? status.scope?.kind ?? null : "sites")
      setPhrase("")
    } else change(event, tier)
  }
  function renderTier(tier: ComposerCruiseSlot) {
    const selected = tier === status.tier && (tier !== "off" || status.tools_enabled)
    const ask = tier === "off" && canAsk
    const disabled = busy || selected || (tier === "off" && status.tier === "off" && !ask) ||
      (!v2Policy && tier !== "off") || (!canUpgrade && isUpgrade(status.tier, tier))
    return <button key={tier} type="button" data-testid={prefix + "-slot-" + tier}
      onClick={event => pick(event, tier)} disabled={disabled} aria-pressed={selected}
      style={{ ...button, textAlign: "left", display: "grid", gap: 4, padding: compact ? "8px 10px" : 12,
        background: selected ? tokens.accentSoft : tokens.bgMuted, color: selected ? tokens.accentText : tokens.text,
        cursor: disabled ? "default" : "pointer", opacity: disabled && !selected ? .62 : 1 }}>
      <span style={{ display: "flex", justifyContent: "space-between", gap: 8, fontWeight: 550 }}>
        {cruiseLabel(status, tier)}{ask ? <small>申请开启</small> : selected && <small>当前</small>}
      </span>
      {(v2Policy || tier === "off") && <span style={note}>{compact ? shortScope[tier] : scopes[tier]}</span>}
    </button>
  }
  const advanced = (tier: ComposerCruiseSlot | null) => tier === "full" || tier === "full_protocol"
  return <div aria-label="网页自主度" role="group" style={{ display: "grid", gap: 8, minWidth: 0, padding: compact ? 5 : 0 }}>
    <div role="status" style={{ color: tokens.text, fontSize: 13, lineHeight: 1.6, fontWeight: 600, overflowWrap: "anywhere" }}>
      {cruiseSummary(status)}
    </div>
    {chat?.protocol === "local" && chat.ready && <div style={note}>本机模型 · {chat.model_name}</div>}
    {!!currentSites?.length && <div style={note}>当前仅限 {currentSites.join("、")}</div>}
    {status.pending_scope && <div style={note}>申请范围 · {status.pending_scope.kind === "all_supported" ? "不限网站" : status.pending_scope.sites.join("、")}</div>}
    {status.pending_each && <div style={{...note,...warning}}>
      请在桌面端核对并批准。批准后，每次网页操作都会单独询问。
      <button type="button" style={button} disabled={busy} onClick={event=>change(event,"off")}>取消申请</button>
    </div>}
    {status.pending && <div style={{ ...note, ...warning }}>
      请在申请后 90 秒内回到桌面主窗口，核对模型、地址、权限和站点。批准前沿用原档位和原范围。
      <button type="button" style={{ ...button, marginTop: 6 }} disabled={busy}
        onClick={event => change(event, v2Policy ? status.tier : "off")}>取消申请</button>
    </div>}
    {!v2Policy && <div style={{ ...note, ...warning }}>
      {status.tier !== "off" && activeCruiseHint(status)}
      {status.tier !== "off" && "可点「每次确认」关闭巡航。"}
      请更新桌面端后再申请巡航。
    </div>}
    {status.reason && <div style={note}>{status.reason}</div>}
    {v2Policy && !status.available && !status.reason && <div style={note}>请连接一个已配对的扩展，并选择可用的本机模型。</div>}
    {choice ? <>
      <strong style={{ fontSize: 14 }}>{choice === status.tier ? "更改网站范围" : nativeCruiseLabel(choice)}</strong>
      {scoped ? <fieldset style={{ minWidth:0, margin:0, padding:0, border:0, display:"grid", gap:4 }}>
        <legend style={note}>适用网站</legend>
        <label style={option}>
          <input type="radio" name={prefix + "-scope"} checked={kind==="sites"} disabled={busy}
            data-testid={prefix + "-sites-only"} onChange={() => setKind("sites")} />
          指定网站（推荐）
        </label>
        <label style={option}>
          <input type="radio" name={prefix + "-scope"} checked={kind==="all_supported"} disabled={busy}
            data-testid={prefix + "-all"} onChange={() => setKind("all_supported")} />
          不限网站
        </label>
      </fieldset> : <div style={note}>此版本的桌面端仅支持指定网站。更新桌面端后可选择不限网站。</div>}
      {kind === "all_supported" && <div style={note}>适用于所有受支持的 HTTPS 网站，包括已登录页面。</div>}
      {kind === "sites" && <div style={{ ...note, display:"grid", gap:5 }}>
        <label htmlFor={prefix+"-sites"}>添加 1 至 8 个 HTTPS 网站，用空格分隔</label>
        <input type="text" ref={entry} id={prefix+"-sites"} value={sites} aria-invalid={!!sites && !siteList}
          onChange={event => { setSites(event.target.value); setPhrase("") }}
          disabled={busy} data-testid={prefix + "-sites"} autoComplete="off" spellCheck={false}
          placeholder="example.com 或粘贴网址" maxLength={2048} style={{ boxSizing:"border-box", width:"100%", minWidth:0,
            padding:"8px 10px", fontSize:13, color:tokens.text, background:tokens.bgElevated, borderRadius:8, border:"1px solid "+tokens.borderStrong }} />
        {siteList ? <>
          <span>仅按以下网站授权，不包含网址路径和参数</span>
          {siteList.map(site => <button type="button" key={site} style={{ ...button, overflowWrap:"anywhere" }}
            aria-label={"移除 "+site} disabled={busy}
            onClick={() => { setSites(siteList.filter(s=>s!==site).join(" ")); setPhrase("") }}>{site} ×</button>)}
          {review && siteList.length === 1 && <span>仅申请一个网站时，还可自动打开该站首页。</span>}
        </> : !!sites && <span role="alert" style={{color:tokens.warningText}}>请检查网址和数量，暂不支持通配符、账号或非 HTTPS 地址。</span>}
      </div>}
      <div style={{ ...note, ...warning }}>
        {COMPOSER_CRUISE_SLOTS.filter(tier => tier === "browser" || tier === choice).map(tier => <div key={tier}>{scopes[tier]}</div>)}
      </div>
      <div style={note}>{limits}{reset}{!status.tools_enabled && "批准时将同时开启浏览器工具。"}</div>
      {!scoped && <label style={{ ...note, display: "grid", gap: 5 }}>
        输入「{AUTOPILOT_ARM_PHRASE}」后提交桌面确认
        <input type="text" placeholder={AUTOPILOT_ARM_PHRASE} value={phrase} disabled={busy}
          data-testid={prefix + "-phrase"} autoComplete="off" spellCheck={false} maxLength={32}
          onChange={event => setPhrase(event.target.value)} style={{
            boxSizing: "border-box", width: "100%", minWidth: 0, padding: "8px 10px", fontSize: 14, color: tokens.text,
            background: tokens.bgElevated, borderRadius: 8, border: "1px solid " + tokens.borderStrong,
          }} />
      </label>}
      {phrase && !matches && <div style={{ ...note, color: tokens.warningText }}>请核对确认词，输入时无需引号。</div>}
      <div style={{ display: "flex", gap: 6, flexWrap: "wrap", justifyContent: "flex-end" }}>
        <button type="button" disabled={busy} onClick={() => { setChoice(null); setPhrase("") }} style={button}>返回</button>
        <button type="button" disabled={!maySubmit} data-testid={prefix + "-arm-confirm"}
          onClick={event => { if (maySubmit && scope) change(event, choice, phrase, scoped ? scope : sites) }} style={{
            ...button, ...(maySubmit ? { background: tokens.actionPrimary, color: tokens.actionInk } : { cursor: "default", color: tokens.textMuted }),
          }}>{busy ? "提交中…" : maySubmit && !review ? "立即缩小范围" : "提交桌面确认"}</button>
      </div>
    </> : <>
      {v2Policy ? <>
        {renderTier("off")}
        {renderTier("browser")}
        <details open={advanced(status.tier) || advanced(status.pending)}>
          <summary data-testid={prefix+"-more"} style={{...note,cursor:"pointer",padding:"4px 0"}}>
            更多选项 · 兼容档位和邮件草稿
          </summary>
          <div style={{display:"grid",gap:8,marginTop:6}}>
            {renderTier("full")}
            {renderTier("full_protocol")}
          </div>
        </details>
        <div style={note}>网站登录和验证码请在网页上完成。切入后台任务窗口会停止后续操作。</div>
      </> : COMPOSER_CRUISE_SLOTS.map(renderTier)}
      {v2Policy && <div style={note}>{compact ? "升档需桌面确认。恢复「每次确认」可关闭巡航。" : limits + reset}</div>}
      {v2Policy && status.tier !== "off" && !status.pending && (scoped
        ? <button type="button" disabled={busy} onClick={event=>pick(event,status.tier)} style={button}
            data-testid={prefix+"-edit-scope"}>更改网站范围</button>
        : <div style={note}>仅修改站点时，请先恢复「每次确认」再申请。升档时可同时修改。</div>)}
    </>}
    {error && <div role="alert" style={{ ...note, color: tokens.danger }}>{error}</div>}
  </div>
}

const note: CSSProperties = { fontSize: 12, lineHeight: 1.55, color: tokens.textSecondary, overflowWrap: "anywhere", fontWeight: 400 }
const option: CSSProperties = { display:"flex", alignItems:"center", gap:6, fontSize:13, minHeight:32, cursor:"pointer" }
const warning: CSSProperties = { padding: 10, color: tokens.warningText, background: tokens.warningSoft, borderRadius: 8 }
const button: CSSProperties = {
  border: 0, minHeight: 34, padding: "7px 12px", borderRadius: 9, cursor: "pointer",
  background: tokens.bgMuted, color: tokens.text, fontFamily: tokens.font, fontSize: 13,
}
