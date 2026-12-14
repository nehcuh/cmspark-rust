import { useEffect, useRef, useState } from "react"
import { pairingCodeKind } from "../../background/ws-client"
import { panelBannerBtnStyles } from "../ui/PanelBanner"
import { tokens } from "../ui/tokens"

export function PairingCode({ place, paired, onBusy }: {
  place: "banner" | "settings"
  paired?: boolean
  onBusy?: (value: boolean) => void
}) {
  const input = useRef<HTMLInputElement>(null)
  const sending = useRef(false)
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
      setMessage({ ok: false, text: "配对码不完整，请从本机桌面端重新复制。" })
      return
    }
    sending.current = true
    setMessage(undefined)
    setBusy(true)
    onBusy?.(true)
    const finish = (ok: boolean) => {
      if (!sending.current) return
      sending.current = false
      setBusy(false)
      onBusy?.(false)
      setMessage({ ok, text: ok
        ? "已配对。桌面端开启连接时，扩展会自动重连。"
        : "配对未更改。请在桌面端点「配对」，再粘贴最新配对码。" })
    }
    try {
      chrome.runtime.sendMessage({ type: "ws.setSecret", secret }, (reply?: { ok?: boolean }) => {
        finish(!chrome.runtime.lastError && reply?.ok === true)
      })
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
        onChange={() => setMessage(undefined)}
        onPaste={event => {
          event.stopPropagation()
          const pasted = event.clipboardData.getData("text/plain").trim()
          if (paired || pairingCodeKind(pasted) !== "native") return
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
