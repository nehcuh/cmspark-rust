import { useEffect, useRef, useState, type CSSProperties } from "react"
import { useAgentStore } from "../store/agentStore"
import { tokens } from "../ui/tokens"
import { AUTOPILOT_ARM_PHRASE } from "./autopilot-tier"
import { Modal } from "./ui/Modal"

type Offer = { scope?: string; review_id: string; apps: { token: string; name: string }[]; receiver: { model: string; endpoint: string } | null
  /** #364: server-side retention disclosure; absent on older Companions. */
  retention_disclosure?: string; launch_blockers?: (keyof typeof steps)[] }
type ArmBlocker = "offer" | "apps" | "images" | "unattended" | "phrase"

const ARM_BLOCKER_MESSAGES: Record<ArmBlocker, string> = {
  offer: "尚未收到 Companion 的授权范围，请检查连接。",
  apps: "暂时不能确认授权：没有符合条件的应用。请在“应用”面板确认“全局 App”和“坐标操作”已开启，至少一个 GUI 应用已“启用”，并在其“···”菜单选择“允许坐标操作”。完成后关闭并重新打开此弹窗。",
  images: "已选择发送窗口图，但当前没有可用的接收模型。请关闭并重新打开弹窗以取消发图，或先在设置中启用视觉分析并复用支持图片的主模型。",
  unattended: "无人值守已武装，不能同时开启桌面最大权限。请关闭弹窗，在“运行自主度”中解除无人值守后重新打开。",
  phrase: `请输入“${AUTOPILOT_ARM_PHRASE}”确认；首尾空白会自动忽略。`,
}

function armBlocker(offer: Offer | undefined, normalizedPhrase: string, images: boolean, unattendedArmed: boolean): ArmBlocker | null {
  if (unattendedArmed) return "unattended"
  if (!offer) return "offer"
  if (!offer.apps.length) return "apps"
  if (images && !offer.receiver) return "images"
  if (normalizedPhrase !== AUTOPILOT_ARM_PHRASE) return "phrase"
  return null
}

const control: CSSProperties = {
  color: tokens.text, background: tokens.bgElevated, border: `1px solid ${tokens.borderStrong}`,
  borderRadius: 9, fontFamily: tokens.font, fontSize: 13, padding: "7px 11px", cursor: "pointer", boxSizing: "border-box",
}
const primary: CSSProperties = { background: tokens.actionPrimary, color: tokens.actionInk, borderColor: "transparent" }

const steps = {
  local_model_required: "在 CMspark 桌面端的「设置」中选择并保存支持工具调用的本机模型。",
  tools_disabled: "在桌面端「设置 → 浏览器扩展」点「启用逐次确认」。",
  no_apps: "在桌面端「设置 → 浏览器扩展」中选择至少一个应用，例如计算器。",
  apps_ineligible: "在扩展的「应用」面板启用目标应用，并选择「允许模型申请启动」。每次修改都需在桌面端批准。",
  busy: "请先在桌面端处理待确认的请求，或撤销已有的启动授权。",
}

function launchIssues(offer: Offer | undefined, armed: boolean): string[] {
  if (armed) return ["请先在扩展的「设置 → 隐私与权限」撤销已有启动权限。"]
  if (!offer) return []
  if (offer.scope !== "launch_only" || !offer.review_id || !Array.isArray(offer.apps)) {
    return ["未收到有效的应用清单，请确认已连接 CMspark 桌面端。"]
  }
  if (offer.launch_blockers?.length) {
    return [...new Set(offer.launch_blockers.map(code => Object.prototype.hasOwnProperty.call(steps,code)
      ? steps[code] : "当前无法授权，请在桌面端核对浏览器扩展设置。"))]
  }
  // 2.1.0 reports the eligible list but not which prerequisite is missing.
  if (!offer.apps.length) return [
    "桌面端没有返回可申请启动的应用。请在 CMspark 桌面端选好本机模型，到「设置 → 浏览器扩展」点「启用逐次确认」。",
    "在该页选择应用。若已通过扩展添加，请确认应用已启用并「允许模型申请启动」。",
  ]
  return []
}

export function DesktopMaximumDialog({ onClose }: { onClose(): void }) {
  const { state } = useAgentStore()
  const [offer, setOffer] = useState<Offer>()
  const [images, setImages] = useState(false)
  const [phrase, setPhrase] = useState("")
  const [pending, setPending] = useState(false)
  const [error, setError] = useState("")
  const [reviewing, setReviewing] = useState(false)
  const [revision, setRevision] = useState(0)
  const submitting = useRef(false)
  const active = (state.desktopMaximumExpiresAt ?? 0) > Date.now()
  const normalizedPhrase = phrase.normalize("NFC").trim()
  const native = state.config.native_approval_policy === "manual_with_app_launch" || !!state.desktopLaunchOnly
  const launchOnly = native || offer?.scope === "launch_only"
  const unattended = state.unattended?.armed === true
  const issues = launchOnly && !active ? launchIssues(offer, unattended) : []
  const blocker = active ? null : armBlocker(offer, normalizedPhrase, !launchOnly && images, unattended)

  const refresh = () => {
    setOffer(undefined)
    setPhrase("")
    setImages(false)
    setError("")
    setRevision(n => n + 1)
  }

  useEffect(() => {
    let mounted = true
    let expiry: ReturnType<typeof setTimeout> | undefined
    let received = false
    submitting.current = false
    setPending(false); setReviewing(false)
    setPhrase(""); setImages(false); setOffer(undefined); setError("")
    const fail = (reason: string) => {
      if (!mounted) return
      submitting.current = false
      setPending(false); setReviewing(false); setOffer(undefined); setPhrase("")
      setError(reason)
    }
    const timeout = !active ? setTimeout(() => {
      fail(native ? "桌面端没有返回清单，请检查扩展连接后重新检查。" : "尚未收到 Companion 的授权范围，请检查连接和版本。")
    }, 8000) : undefined
    const receive = (msg: any, sender: chrome.runtime.MessageSender) => {
      if (!mounted || sender.id !== chrome.runtime.id || sender.tab) return
      if (!active && msg.type === "apps.updated" && (native || msg.scope === "launch_only")) {
        // Any change cancels the previous scope, even when the same app is re-added.
        refresh()
        return
      }
      if (msg.type === "computer.maximum.reviewed" && !active) {
        received = true
        clearTimeout(timeout); clearTimeout(expiry)
        if (!Array.isArray(msg.apps) || typeof msg.review_id !== "string" || !msg.review_id ||
          !msg.apps.every((app: Offer["apps"][number]) => typeof app?.token === "string" && !!app.token && typeof app?.name === "string" && !!app.name) ||
          (msg.launch_blockers !== undefined && (!Array.isArray(msg.launch_blockers) || msg.launch_blockers.some((code:unknown) => typeof code !== "string")))
          || (native && msg.scope !== "launch_only")) {
          fail("授权范围无效，请重新核对桌面连接。")
          return
        }
        if (submitting.current) return
        setError(""); setPhrase(""); setImages(false); setOffer(msg)
        if (msg.scope === "launch_only") {
          expiry = setTimeout(() => {
            if (!submitting.current) fail("应用清单已过期，请重新检查后再授权。")
          }, 5 * 60_000)
        }
        return
      }
      if (msg.type === "native.approval.pending") {
        if (submitting.current && (!msg.scope || msg.scope === "launch_only")) {
          clearTimeout(expiry)
          setReviewing(true)
        }
        return
      }
      if (msg.type === "computer.maximum.error") {
        clearTimeout(timeout); clearTimeout(expiry)
        const reason = typeof msg.error === "string" && msg.error ? msg.error : "授权未生效。"
        fail(native ? reason : `${reason} 请关闭并重新打开弹窗，刷新授权状态和范围后再试。`)
      }
      if (msg.type === "computer.maximum.status" && (!native || active || msg.expiresAt)) {
        submitting.current = false
        setReviewing(false); setPending(false)
      }
    }
    chrome.runtime.onMessage.addListener(receive)
    chrome.runtime.sendMessage({ type: "computer.maximum.get" }).catch(() => {})
    if (!active) chrome.runtime.sendMessage({ type: "computer.maximum.review" }).then(r => {
      if (!received && !r?.ok) {
        clearTimeout(timeout)
        fail(native ? "无法读取应用清单，请检查桌面端连接。" : "请重新加载扩展，并连接支持桌面最大权限的 Companion。")
      }
    }).catch(() => {
      clearTimeout(timeout)
      if (!received) fail(native ? "无法连接桌面端，请重新检查。" : "无法连接 Companion。")
    })
    return () => {
      mounted = false
      clearTimeout(timeout); clearTimeout(expiry)
      chrome.runtime.onMessage.removeListener(receive)
    }
  }, [active, native, revision])

  useEffect(() => {
    if (!launchOnly || !pending) return
    const timeout = setTimeout(() => {
      submitting.current = false
      setPending(false); setReviewing(false); setOffer(undefined); setPhrase("")
      setError("未收到桌面确认结果，请重新检查授权状态。")
    }, 65_000)
    return () => clearTimeout(timeout)
  }, [launchOnly, pending])

  const submit = async () => {
    if (submitting.current || pending || blocker || issues.length || (!active && error)) return
    submitting.current = true
    setPending(true)
    const request = active ? { type: "computer.maximum.revoke" } :
      { type: "computer.maximum.arm", review_id: offer?.review_id, images: launchOnly ? false : images, confirmation_phrase: normalizedPhrase }
    try {
      const reply = await chrome.runtime.sendMessage(request)
      if (!reply?.ok) throw new Error()
    } catch {
      submitting.current = false
      setPending(false); setError("请求未送达，请重新连接后再试。")
    }
  }
  if (launchOnly) {
    const waiting = pending || reviewing
    const configured = !!offer && !issues.length && !error
    const blocked = !active && (!configured || !!blocker)
    const reason = error || issues[0] || (blocker === "phrase" ? ARM_BLOCKER_MESSAGES.phrase : "正在核对桌面设置…")
    return <Modal open onClose={onClose} role="alertdialog" ariaLabel="启动应用" backdropDismiss={false}
      overlayStyle={{ position:"fixed", inset:0, zIndex:20000, background:tokens.scrim, display:"grid", placeItems:"center", padding:12 }}
      panelStyle={{ boxSizing:"border-box", width:"100%", maxWidth:420, padding:18, borderRadius:16, boxShadow:tokens.shadowLg, background:tokens.bgElevated, color:tokens.text, fontFamily:tokens.font, fontSize:13, lineHeight:1.6, maxHeight:"90vh", overflowY:"auto", overflowWrap:"anywhere" }}>
      <div style={{display:"flex", alignItems:"center", justifyContent:"space-between", gap:8, flexWrap:"wrap"}}>
        <strong style={{fontSize:16}}>启动应用</strong>
        <span style={{borderRadius:20, padding:"2px 9px", fontSize:11, color:tokens.accentText, background:tokens.accentSoft}}>
          {active ? "已授权" : reviewing ? "等待桌面确认" : "仅本次连接"}
        </span>
      </div>
      {active ? <p role="status">本机模型可以启动已批准的应用，最晚于 {new Date(state.desktopMaximumExpiresAt!).toLocaleString()} 失效。撤销后不再允许新的启动请求。</p> : <>
        <p style={{color:tokens.textSecondary, margin:"8px 0 12px"}}>仅允许本机模型无参数启动选定的应用。应用可能恢复上次窗口。此授权不改变网页操作权限。</p>
        {!offer && !error && <p role="status">正在核对桌面设置…</p>}
        {issues.length > 0 && !error && <section id="desktop-maximum-arm-reason" role="status" style={{borderRadius:10, background:tokens.bgMuted, padding:12}}>
          <strong>{issues.length > 1 ? "还有 " + issues.length + " 项需要处理" : "授权前请先检查"}</strong>
          <ol style={{paddingLeft:18, margin:"6px 0 0"}}>
            {issues.map(note => <li key={note} style={{marginBottom:4}}>{note}</li>)}
          </ol>
          <div style={{fontSize:12, color:tokens.textMuted, marginTop:6}}>设置后点「重新检查」，无需关闭此窗口。</div>
        </section>}
        {configured && <>
          <div style={{display:"flex", flexWrap:"wrap", gap:6}} aria-label="本次允许启动">
            {offer.apps.map(app => <span key={app.token} title={app.token} style={{background:tokens.accentSoft, color:tokens.accentText, borderRadius:8, padding:"4px 10px", fontWeight:550}}>{app.name}</span>)}
          </div>
          <p style={{color:tokens.textMuted, fontSize:12}}>最长 8 小时、最多 30 次。更换模型、调整清单或断连后需重新授权。不包括点击、键入、截图或读取文件。</p>
          {reviewing ? <div role="status" style={{padding:10, borderRadius:10, background:tokens.accentSoft, color:tokens.accentText}}>请在 60 秒内到 CMspark 桌面端的「设置 → 浏览器扩展」，核对清单后点「批准本次启动范围」。</div> :
            <label style={{display:"grid", gap:5}}>
              <span>输入「{AUTOPILOT_ARM_PHRASE}」确认</span>
              <input value={phrase} disabled={waiting} onChange={e => setPhrase(e.target.value)}
                onCompositionEnd={e => setPhrase(e.currentTarget.value)} autoComplete="off" spellCheck={false}
                placeholder={AUTOPILOT_ARM_PHRASE} style={{...control, width:"100%", cursor:"text", fontSize:14}} />
              {phrase && blocker === "phrase" && <span role="status" style={{color:tokens.warningText}}>请核对确认词，输入时不需要引号。</span>}
            </label>}
        </>}
      </>}
      {error && <p role="alert" style={{color:tokens.danger}}>{error}</p>}
      <div style={{display:"flex", gap:8, marginTop:16, flexWrap:"wrap", alignItems:"center", justifyContent:"flex-end"}}>
        <button type="button" style={{...control,marginRight:"auto"}} onClick={onClose}>关闭</button>
        {!active && !waiting && <button type="button" style={{...control,...(!configured ? primary : {})}} onClick={refresh}>重新检查</button>}
        {(active || configured) && <button type="button" disabled={waiting || blocked}
          title={blocked ? reason : undefined} style={{...control,...primary,...(waiting || blocked ? {background:tokens.bgMuted, color:tokens.textMuted, cursor:"not-allowed"} : {})}}
          onClick={submit}>{active ? "撤销授权" : reviewing ? "等待桌面确认" : pending ? "正在提交…" : "提交桌面确认"}</button>}
      </div>
    </Modal>
  }
  return <Modal open onClose={onClose} role="alertdialog" ariaLabel="桌面最大权限" backdropDismiss={false}
    overlayStyle={{ position: "fixed", inset: 0, zIndex: 20000, background: tokens.scrim, display: "grid", alignItems: "center", padding: 12 }}
    panelStyle={{ background: tokens.bgElevated, color: tokens.text, padding: 16, borderRadius: 12, lineHeight: 1.55, maxHeight: "85vh", overflow: "auto", overflowWrap: "anywhere" }}>
    <strong>桌面最大权限</strong>
    {reviewing && <p role="status">请在 60 秒内到桌面设置的「浏览器扩展」中确认本次申请。</p>}
    {active ? <p role="status">已授权至 {new Date(state.desktopMaximumExpiresAt!).toLocaleTimeString()}。更换模型、接收地址或密钥后，需解除并重新授权才能向新配置发图。解除会停止正在执行的桌面操作。</p> : <>
      <p>允许本次扩展连接下的所有普通对话（包括新建对话）自动启动、查看、点击和键入以下应用。操作可能修改文件或提交表单，执行前不会逐步预览。</p>
      {offer ? (offer.apps.length ? <ul>{offer.apps.map(app => <li key={app.token}>{app.name}（{app.token}）</li>)}</ul>
        : blocker === "apps" ? <p id="desktop-maximum-arm-reason" role="alert">{ARM_BLOCKER_MESSAGES.apps}</p> : null) : !error && <p role="status">正在读取已授权应用…</p>}
      {offer?.receiver && <label><input type="checkbox" checked={images} onChange={e => setImages(e.target.checked)} /> 同时允许把目标窗口图发给 {offer.receiver.model}（{offer.receiver.endpoint}），并自动执行模型建议的点击。窗口图可能包含私人内容，模型也可能点错。</label>}
      {offer?.receiver && images && <p role="note" id="desktop-maximum-retention">{offer.retention_disclosure ?? "外部留存：这张窗口图会发送给上面显示的接收地址所属的服务方；CMspark 不承诺对方不留存、不留存多久，也不承诺对方已删除。"}</p>}
      <p>默认仅使用本机无障碍接口和文字识别。授权最长 8 小时，连接断开或 Companion 重启即失效。点击“急停”可中断任务，也可以随时在此解除。</p>
      <label>输入“{AUTOPILOT_ARM_PHRASE}”确认 <input value={phrase} onChange={e => setPhrase(e.target.value)}
        onCompositionEnd={e => setPhrase(e.currentTarget.value)} autoComplete="off" /></label>
    </>}
    {(blocker === "images" || blocker === "unattended") &&
      <p id="desktop-maximum-arm-reason" role="alert">{ARM_BLOCKER_MESSAGES[blocker]}</p>}
    {error && <p role="alert">{error}</p>}
    <div style={{ display: "flex", gap: 8, marginTop: 12 }}>
      <button type="button" onClick={onClose}>关闭</button>
      <button type="button" disabled={pending || blocker !== null}
        title={pending ? "正在等待 Companion 响应。" : blocker ? ARM_BLOCKER_MESSAGES[blocker] : undefined}
        aria-describedby={blocker === "apps" || blocker === "images" || blocker === "unattended" ? "desktop-maximum-arm-reason" : undefined}
        onClick={submit}>{active ? "解除桌面最大权限" : "确认授权"}</button>
    </div>
  </Modal>
}
