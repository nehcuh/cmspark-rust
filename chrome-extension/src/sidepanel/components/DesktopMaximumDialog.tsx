import { useEffect, useState } from "react"
import { useAgentStore } from "../store/agentStore"
import { tokens } from "../ui/tokens"
import { AUTOPILOT_ARM_PHRASE } from "./autopilot-tier"
import { Modal } from "./ui/Modal"

type Offer = { scope?: string; review_id: string; apps: { token: string; name: string }[]; receiver: { model: string; endpoint: string } | null
  /** #364: server-side retention disclosure; absent on older Companions. */
  retention_disclosure?: string }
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

export function DesktopMaximumDialog({ onClose }: { onClose(): void }) {
  const { state } = useAgentStore()
  const [offer, setOffer] = useState<Offer>()
  const [images, setImages] = useState(false)
  const [phrase, setPhrase] = useState("")
  const [pending, setPending] = useState(false)
  const [error, setError] = useState("")
  const [reviewing, setReviewing] = useState(false)
  const active = (state.desktopMaximumExpiresAt ?? 0) > Date.now()
  const normalizedPhrase = phrase.normalize("NFC").trim()
  const launchOnly = state.desktopLaunchOnly || offer?.scope === "launch_only"
  const title = launchOnly ? "启动应用" : "桌面最大权限"
  const blocker = active ? null : armBlocker(offer, normalizedPhrase, images, state.unattended?.armed === true)
  useEffect(() => {
    let mounted = true
    setPhrase(""); setImages(false); setOffer(undefined); setError("")
    const timeout = !active ? setTimeout(() => setError("尚未收到 Companion 的授权范围，请检查连接和版本。"), 8000) : undefined
    const receive = (msg: any, sender: chrome.runtime.MessageSender) => {
      if (sender.id !== chrome.runtime.id || sender.tab) return
      if (msg.type === "computer.maximum.reviewed") { clearTimeout(timeout); setError(""); setOffer(msg) }
      if (msg.type === "native.approval.pending") { setReviewing(true); return }
      if (msg.type === "computer.maximum.error") {
        clearTimeout(timeout); setReviewing(false)
        const reason = typeof msg.error === "string" && msg.error ? msg.error : "授权未生效。"
        setPending(false); setOffer(undefined)
        setError(`${reason} 请关闭并重新打开弹窗，刷新授权状态和范围后再试。`)
      }
      if (msg.type === "computer.maximum.status") {setReviewing(false); setPending(false)}
    }
    chrome.runtime.onMessage.addListener(receive)
    chrome.runtime.sendMessage({ type: "computer.maximum.get" }).catch(() => {})
    if (!active) chrome.runtime.sendMessage({ type: "computer.maximum.review" }).then(r => {
      if (mounted && !r?.ok) { clearTimeout(timeout); setError("请重新加载扩展，并连接支持桌面最大权限的 Companion。") }
    }).catch(() => { if (mounted) setError("无法连接 Companion。") })
    return () => { mounted = false; clearTimeout(timeout); chrome.runtime.onMessage.removeListener(receive) }
  }, [active])
  const submit = async () => {
    if (pending || blocker) return
    setPending(true)
    const request = active ? { type: "computer.maximum.revoke" } :
      { type: "computer.maximum.arm", review_id: offer?.review_id, images, confirmation_phrase: normalizedPhrase }
    try {
      const reply = await chrome.runtime.sendMessage(request)
      if (!reply?.ok) throw new Error()
    } catch { setPending(false); setError("请求未送达，请重新连接后再试。") }
  }
  return <Modal open onClose={onClose} role="alertdialog" ariaLabel={title} backdropDismiss={false}
    overlayStyle={{ position: "fixed", inset: 0, zIndex: 20000, background: tokens.scrim, display: "grid", alignItems: "center", padding: 12 }}
    panelStyle={{ background: tokens.bgElevated, color: tokens.text, padding: 16, borderRadius: 12, lineHeight: 1.55, maxHeight: "85vh", overflow: "auto", overflowWrap: "anywhere" }}>
    <strong>{title}</strong>
    {reviewing && <p role="status">请在 60 秒内到桌面设置的「浏览器扩展」中确认本次申请。</p>}
    {active && launchOnly ? <p role="status">已批准启动应用，最晚于 {new Date(state.desktopMaximumExpiresAt!).toLocaleTimeString()} 失效。撤销后不会再发出新的启动请求。</p> : active ? <p role="status">已授权至 {new Date(state.desktopMaximumExpiresAt!).toLocaleTimeString()}。更换模型、接收地址或密钥后，需解除并重新授权才能向新配置发图。解除会停止正在执行的桌面操作。</p> : <>
      {launchOnly ? <p>允许本次连接的本机模型无参数启动以下应用。应用可能恢复上次的窗口。此授权不包括点击、键入、读取文件和截图。</p> : <p>允许本次扩展连接下的所有普通对话（包括新建对话）自动启动、查看、点击和键入以下应用。操作可能修改文件或提交表单，执行前不会逐步预览。</p>}
      {offer ? (offer.apps.length ? <ul>{offer.apps.map(app => <li key={app.token}>{app.name}（{app.token}）</li>)}</ul>
        : blocker === "apps" ? <p id="desktop-maximum-arm-reason" role="alert">{launchOnly ? "请在独立版的浏览器扩展设置中启用工具并选择应用，再重新打开此窗口。" : ARM_BLOCKER_MESSAGES.apps}</p> : null) : !error && <p role="status">正在读取已授权应用…</p>}
      {offer?.receiver && <label><input type="checkbox" checked={images} onChange={e => setImages(e.target.checked)} /> 同时允许把目标窗口图发给 {offer.receiver.model}（{offer.receiver.endpoint}），并自动执行模型建议的点击。窗口图可能包含私人内容，模型也可能点错。</label>}
      {offer?.receiver && images && <p role="note" id="desktop-maximum-retention">{offer.retention_disclosure ?? "外部留存：这张窗口图会发送给上面显示的接收地址所属的服务方；CMspark 不承诺对方不留存、不留存多久，也不承诺对方已删除。"}</p>}
      {launchOnly ? <p>最长 8 小时。更换模型、调整应用列表或断开连接后需重新授权。</p> : <p>默认仅使用本机无障碍接口和文字识别。授权最长 8 小时，连接断开或 Companion 重启即失效。点击“急停”可中断任务，也可以随时在此解除。</p>}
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
        onClick={submit}>{active ? (launchOnly ? "撤销授权" : "解除桌面最大权限") : (launchOnly ? "提交桌面确认" : "确认授权")}</button>
    </div>
  </Modal>
}
