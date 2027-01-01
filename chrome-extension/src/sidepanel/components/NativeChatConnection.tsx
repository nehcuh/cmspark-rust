import { useEffect, useRef, useState, type MouseEvent } from "react"
import { tokens } from "../ui/tokens"
import { isNativeChatProtocol, nativeChatLabels, nativeChatStatus, type NativeChatProtocol, type NativeChatState } from "../utils/native-chat"
import { requestNativeChat } from "../utils/native-chat-request"

type Props = { active: boolean; connected: boolean; chat?: NativeChatState }

export function NativeChatConnection({ active, connected, chat }: Props) {
  useEffect(() => {
    if (!active || !connected) return
    const refresh = () => { void chrome.runtime.sendMessage({ type: "config.get" }).catch(() => {}) }
    refresh()
    window.addEventListener("focus", refresh)
    return () => window.removeEventListener("focus", refresh)
  }, [active, connected])

  // A test receipt belongs to exactly one saved route and authorization state.
  const current = connected ? chat : undefined
  const identity = JSON.stringify([current?.protocol, current?.model_name, current?.ready, current?.authorized])
  return <ConnectionForm key={identity} active={active} connected={connected} chat={current} />
}

function ConnectionForm({ active, connected, chat }: Props) {
  const [protocol, setProtocol] = useState<NativeChatProtocol | "">(chat?.protocol ?? "")
  const [pending, setPending] = useState<"open" | "test" | null>(null)
  const [notice, setNotice] = useState<{ error: boolean; text: string } | null>(null)
  const controller = useRef<AbortController | null>(null)
  useEffect(() => {
    if (!active) {
      setPending(null)
      setNotice(null)
    }
    return () => { controller.current?.abort(); controller.current = null }
  }, [active])
  const same = chat?.protocol === protocol
  const needsGrant = same && !!chat?.ready && !chat.authorized
  const testable = same && !!chat?.ready && chat.authorized

  const send = (event: MouseEvent<HTMLButtonElement>, action: "open" | "test") => {
    if (!event.isTrusted || !active || !chat || !protocol || controller.current || (action === "test" && !testable)) return
    const control = new AbortController()
    controller.current = control
    setNotice(null)
    setPending(action)
    void requestNativeChat(action === "open" ? { action, protocol } : { action, chat }, control.signal)
      .then(text => { if (!control.signal.aborted) setNotice({ text, error: false }) },
        err => { if (!control.signal.aborted) setNotice({ text: err.message, error: true }) })
      .finally(() => { if (controller.current === control) { controller.current = null; setPending(null) } })
  }

  return <div className="cm-native-chat" style={{ display: "grid", gap: 12, marginBottom: 20 }}>
    {chat ? <div className="cm-native-chat-current" aria-live="polite"
      style={{ display: "flex", alignItems: "center", gap: 8, padding: 12, borderRadius: 12, background: tokens.bgMuted }}>
      <div style={{ minWidth: 0, flex: 1 }}>
        <span style={{ fontSize: 12, color: tokens.textMuted }}>当前连接 · {nativeChatLabels[chat.protocol]}</span>
        <strong style={{ display: "block", fontSize: 14, marginTop: 4, overflowWrap: "anywhere" }}>{chat.model_name || "尚未选择模型"}</strong>
      </div>
      <span className="cm-native-chat-status" style={{ borderRadius: 8, padding: "4px 8px", fontSize: 12,
        color: chat.authorized ? tokens.success : tokens.warningText,
        background: chat.authorized ? tokens.successSoft : tokens.warningSoft }}>{nativeChatStatus(chat)}</span>
    </div> : <p className="cm-settings-note" role="status">{connected
      ? "桌面端尚未提供当前模型状态。请在桌面端「模型连接」配置，更新桌面端后可从这里打开。"
      : "连接后可查看当前模型，并前往桌面端配置协议。"}</p>}
    <label className="cm-native-chat-protocol" style={{ display: "grid", gap: 6, fontSize: 13, fontWeight: 500 }}>
      配置协议
      <select value={protocol} disabled={!!pending} aria-describedby="cm-native-chat-help"
        style={{ minWidth: 0, width: "100%", padding: "8px 10px", border: `1px solid ${tokens.borderStrong}`, borderRadius: 8,
          color: tokens.text, background: tokens.bgElevated, font: "inherit" }}
        onChange={event => {
          if (!isNativeChatProtocol(event.target.value)) return
          setProtocol(event.target.value)
          setNotice(null)
        }}>
        {!protocol && <option value="" disabled>选择协议</option>}
        {Object.entries(nativeChatLabels).map(([key, name]) => <option key={key} value={key}>{name}</option>)}
      </select>
    </label>
    <p className="cm-settings-note" id="cm-native-chat-help" style={{ margin: 0 }}>
      选择协议不会切换当前连接。
      {needsGrant ? "在桌面端选择「查看扩展授权」，允许扩展本次使用此远程模型。"
        : protocol === "local" ? "在桌面端填写本机地址，获取或填写模型并保存。"
        : "在桌面端确认协议、填写密钥并获取模型。启用后，需在「浏览器扩展」单独授权。"}
      {protocol && protocol !== "local" && " 授权后，对话、附件和所选资料会发送到该服务。在桌面端「浏览器扩展」可另行允许远程网页阅读或浏览器交互。读取、点击和输入等操作都要逐次确认。自动操作仅限本机模型。"}
    </p>
    <div className="cm-native-chat-actions" style={{ display: "flex", gap: 8, flexWrap: "wrap" }}>
      <button className="cm-native-chat-configure" type="button" disabled={!active || !chat || !protocol || !!pending}
        style={{ padding: "8px 12px", borderRadius: 8, border: 0, fontSize: 13, fontWeight: 500,
          color: tokens.actionInk, background: tokens.actionPrimary, opacity: !chat || !protocol || pending ? 0.55 : 1 }}
        onClick={event => send(event, "open")}>
        {pending === "open" ? "正在打开…" : needsGrant ? "前往桌面端授权" : "在桌面端配置"}
      </button>
      {testable && <button className="cm-settings-text-link" type="button" disabled={!active || !!pending}
        onClick={event => send(event, "test")}>{pending === "test" ? "测试中…" : "测试当前连接"}</button>}
    </div>
    {notice && <div role={notice.error ? "alert" : "status"} style={{ color: notice.error ? tokens.danger : tokens.textSecondary, fontSize: 12 }}>{notice.text}</div>}
  </div>
}
