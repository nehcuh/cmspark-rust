import { useEffect, useRef, useState, type MouseEvent } from "react"
import { createPortal } from "react-dom"
import { useModalDialog } from "../hooks/useModalDialog"
import { freshConsent, REVIEW_MS, SelectedTab, type View } from "../selected-tab"
import { panelBannerBtnStyles as button } from "../ui/PanelBanner"
import { tokens } from "../ui/tokens"

function trusted(e: MouseEvent) {
  return e.isTrusted && navigator.userActivation.isActive && document.hasFocus() && !document.hidden
}

function ConsentButton({ children, approve, confirm, secondary }: {
  children: string; approve: (event: MouseEvent) => void; confirm?: boolean; secondary?: boolean
}) {
  const [readyAt, setReadyAt] = useState(Infinity)
  useEffect(() => {
    const timer = window.setTimeout(() => setReadyAt(performance.now()), REVIEW_MS)
    return () => window.clearTimeout(timer)
  }, [])
  const ready = Number.isFinite(readyAt)
  return <button type="button" aria-disabled={!ready}
    style={{ ...(secondary ? button.secondary : button.primary), justifySelf: confirm ? "end" : "start",
      maxWidth: "49%", opacity: ready ? 1 : 0.6, cursor: ready ? "pointer" : "default" }}
    onClick={e => { if (trusted(e) && freshConsent(e, readyAt)) approve(e) }}>
    {children}
  </button>
}

export function SelectedTabDialog({ onClose }: { onClose: () => void }) {
  const [view, setView] = useState<View>({ stage: "pair" })
  const code = useRef<HTMLInputElement>(null)
  const cancel = useRef<HTMLButtonElement>(null)
  const session = useRef<SelectedTab>()
  const close = () => {
    const old = session.current
    session.current = undefined
    old?.stop()
    onClose()
  }
  const overlay = useModalDialog({ open: true, onClose: close, initialFocusRef: cancel, deps: [view.stage] })
  useEffect(() => () => {
    const old = session.current
    session.current = undefined
    old?.stop()
  }, [])
  const pair = (e: MouseEvent) => {
    if (!trusted(e) || !code.current || session.current) return
    const raw = code.current.value.trim()
    code.current.value = ""
    try {
      const link: SelectedTab = new SelectedTab(raw, next => {
        if (next.stage === "pair") session.current = undefined
        setView(next)
      })
      session.current = link
    } catch {
      setView({ stage: "pair", note: "请粘贴本机独立版刚生成的一次性连接码。" })
    }
  }
  const copy = async (e: MouseEvent) => {
    if (!trusted(e)) return
    try {
      await navigator.clipboard.writeText(chrome.runtime.id)
      setView(previous => previous.stage === "pair" ? { stage: "pair", note: "已复制，请回到桌面「浏览器」粘贴扩展 ID。" } : previous)
    } catch {
      setView(previous => previous.stage === "pair" ? { stage: "pair", note: "请手动复制上方扩展 ID。" } : previous)
    }
  }
  return createPortal(
    <div ref={overlay} role="dialog" aria-modal="true" aria-label="仅连接当前页"
      style={{ position: "fixed", inset: 0, zIndex: 10001, display: "flex", flexDirection: "column",
        overflow: "auto", padding: 16, background: tokens.bg, color: tokens.text, fontFamily: tokens.font, lineHeight: 1.55, fontSize: 13 }}>
      <div style={{ margin: "auto 0", padding: 16, border: `1px solid ${tokens.border}`, background: tokens.bgElevated,
        display: "grid", gap: 12, borderRadius: tokens.radiusLg, overflowWrap: "anywhere" }}>
        <strong style={{ fontSize: 16 }}>仅连接当前页</strong>
        {view.stage === "pair" && <>
          <span>这里仅分享一个标签页。连接整个工作区，请返回侧栏粘贴桌面端的配对码。</span>
          <span>1 · 复制扩展 ID，在本机 CMspark 独立版的「浏览器」中粘贴。</span>
          <code style={{ fontSize: 11, color: tokens.textSecondary, userSelect: "all" }}>{chrome.runtime.id}</code>
          <button type="button" style={button.secondary} onClick={copy}>复制扩展 ID</button>
          <label htmlFor="tab-code">2 · 只粘贴你刚在本机生成的连接码。不要使用他人提供的码。</label>
          <input ref={code} id="tab-code" aria-label="一次性连接码" type="password" autoComplete="off"
            onPaste={event => {
              if (event.clipboardData.getData("text/plain").trim().startsWith("cmspark-rust-v1.")) {
                event.preventDefault()
                event.stopPropagation()
                event.currentTarget.value = ""
                setView({stage: "pair", note: "这是工作区配对码，请返回侧栏或打开连接设置粘贴。"})
              }
            }}
            spellCheck={false} maxLength={48} placeholder="一次性连接码"
            style={{ color: tokens.text, background: tokens.bg, minWidth: 0, padding: 10,
              borderRadius: tokens.radiusMd, border: `1px solid ${tokens.borderStrong}` }} />
          <button type="button" style={{ ...button.primary, justifySelf: "end", maxWidth: "49%" }} onClick={pair}>连接并核对当前页</button>
          {view.note && <span role="status" style={{ color: tokens.textSecondary }}>{view.note}</span>}
        </>}
        {view.stage === "busy" && <span role="status">{view.note}</span>}
        {view.stage === "review" && <>
          <strong dir="ltr">{view.origin}</strong>
          <bdi>{view.title}</bdi>
          <span>仅将此页的站点、标题和最多 4,096 字正文交给本机独立版。正文可能含隐私，请先核对。跳过表单内容，不保存、不发给模型。</span>
          <ConsentButton approve={e => void session.current?.share(false, e)}>仅分享一次正文</ConsentButton>
          <span>可附带最多 12 个可见同站普通链接的名称，跳过带参数、锚点或交互控件的链接。打开一个链接前须在这里再次确认。</span>
          <ConsentButton secondary approve={e => void session.current?.share(true, e)}>分享并允许询问链接</ConsentButton>
        </>}
        {view.stage === "shared" && <span role="status">{view.noLinks && "没有找到可分享的同站链接。"}{view.count
          ? `已分享正文及 ${view.count} 个同站链接名称。请回到桌面查看，30 秒内可以请求一次导航。`
          : "已分享只读快照。请回到桌面查看，90 秒内自动清除。"}切换标签页或刷新后授权结束。</span>}
        {view.stage === "confirm" && <>
          <strong>是否在当前标签页打开这个链接？</strong>
          <bdi>{view.link.label}</bdi>
          <code dir="ltr" style={{ color: tokens.textSecondary, whiteSpace: "normal" }}>{view.link.href}</code>
          <span>将使用你当前的登录身份。请核对完整地址，确认后立即结束授权。</span>
          <ConsentButton confirm approve={e => void session.current?.confirm(e)}>确认打开一次</ConsentButton>
        </>}
        <button ref={cancel} type="button" style={button.secondary} onClick={close}>
          {view.stage === "pair" ? "关闭" : view.stage === "confirm" ? "拒绝并断开" : "断开并撤销授权"}
        </button>
      </div>
    </div>, document.body)
}
