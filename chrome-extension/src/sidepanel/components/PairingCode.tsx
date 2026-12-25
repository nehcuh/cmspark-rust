import { useEffect, useRef, useState } from "react"
import { pairingCodeKind, type PairingFailureReason } from "../../background/ws-client"
import { panelBannerBtnStyles } from "../ui/PanelBanner"
import { tokens } from "../ui/tokens"

export function pairingFailureMessage(reason?: PairingFailureReason | string): string {
  switch (reason) {
    case "unreachable":
      return "无法连接到桌面端本机端口。请确认桌面端已启动并开启扩展连接，再从桌面端复制最新配对码。"
    case "handshake_rejected":
      return "桌面端拒绝了本次配对（可能已超过 5 分钟窗口、已换码，或绑定了旧扩展 ID）。如重装/重载过扩展，请先在桌面端点「撤销并换码」再重新配对。"
    case "storage_read_error":
      return "读取扩展本地存储失败，未更改现有配对。请重试。"
    case "storage_error":
      return "桌面端验证已通过，但扩展本地存储写入失败，未更改现有配对。请重试。"
    case "busy":
      return "当前正在处理配对或重连，请稍候再试。"
    case "invalid_code":
      return "配对码不完整，请从本机桌面端重新复制。"
    default:
      return "配对未更改。请在桌面端点「配对」（或「撤销并换码」），再粘贴最新配对码。"
  }
}

export function PairingCode({ place, paired, onBusy }: {
  place: "banner" | "settings"
  paired?: boolean
  onBusy?: (value: boolean) => void
}) {
  const input = useRef<HTMLInputElement>(null)
  const sending = useRef(false)
  const pasteHintRef = useRef(false)
  const [busy, setBusy] = useState(false)
  const [message, setMessage] = useState<{ ok: boolean; text: string }>()
  useEffect(() => {
    const field = input.current
    return () => { if (field) field.value = "" }
  }, [])

  const submit = (value: string) => {
    // Clear immediately on success, failure, repeat, or malformed input. Never
    // copy the code into React state, the chat draft, a browser form or logs.
    if (input.current) input.current.value = ""
    if (sending.current) return
    const secret = value.trim()
    if (!pairingCodeKind(secret)) {
      setMessage({ ok: false, text: pairingFailureMessage("invalid_code") })
      return
    }
    sending.current = true
    setMessage(undefined)
    setBusy(true)
    onBusy?.(true)
    const finish = (ok: boolean, reason?: PairingFailureReason | string) => {
      if (!sending.current) return
      sending.current = false
      setBusy(false)
      onBusy?.(false)
      setMessage({
        ok,
        text: ok
          ? "已配对。桌面端开启连接时，扩展会自动重连。"
          : pairingFailureMessage(reason),
      })
    }
    try {
      chrome.runtime.sendMessage(
        { type: "ws.setSecret", secret },
        (reply?: { ok?: boolean; reason?: PairingFailureReason | string }) => {
          const ok = !chrome.runtime.lastError && reply?.ok === true
          finish(ok, chrome.runtime.lastError ? undefined : reply?.reason)
        },
      )
    } catch { finish(false) }
  }

  return <>
    <div style={{ display: "flex", gap: 6, marginBlock: 8 }}>
      <input
        type="password" ref={input} data-testid={"pairing-code-" + place}
        aria-label="配对码" placeholder="粘贴桌面端配对码"
        disabled={busy} autoComplete="off" spellCheck={false} autoCapitalize="none"
        style={{ flex: 1, minWidth: 0, font: "inherit", padding: "7px 9px",
          color: tokens.text, background: tokens.bgElevated,
          border: "1px solid " + tokens.borderStrong, borderRadius: tokens.radiusSm }}
        onChange={() => {
          if (pasteHintRef.current) {
            pasteHintRef.current = false
            return
          }
          setMessage(undefined)
        }}
        onPaste={event => {
          event.stopPropagation()
          const pasted = event.clipboardData.getData("text/plain").trim()
          if (pairingCodeKind(pasted) !== "native") return
          if (paired) {
            pasteHintRef.current = true
            setMessage({ ok: true, text: "已粘贴新配对码，请点击「验证并切换」以确认更换桌面端。" })
            return
          }
          event.preventDefault()
          submit(pasted)
        }}
        onKeyDown={event => {
          if (event.key !== "Enter" || event.nativeEvent.isComposing) return
          event.preventDefault()
          event.stopPropagation()
          if (!event.repeat) submit(event.currentTarget.value)
        }}
      />
      <button type="button" data-testid={"pairing-submit-" + place}
        style={{ ...panelBannerBtnStyles.primary, flexShrink: 0 }}
        disabled={busy} onClick={() => submit(input.current?.value ?? "")}>
        {busy ? "验证中…" : paired ? "验证并切换" : "连接"}
      </button>
    </div>
    <div role="status" style={{ color: message && !message.ok ? tokens.danger : tokens.textSecondary, fontSize: 12 }}>
      {message?.text}
    </div>
  </>
}
