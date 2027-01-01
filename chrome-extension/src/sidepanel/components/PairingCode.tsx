import { useEffect, useRef, useState } from "react"
import { pairingCodeKind, pairingFailureMessage, reconnectDesktop, type PairingFailureReason } from "../../background/ws-client"
import { panelBannerBtnStyles } from "../ui/PanelBanner"
import { tokens } from "../ui/tokens"

type PairingStatus = { paired?: boolean; desktop?: string; port?: number; unavailable?: boolean }

// A disconnected desktop can still have a valid saved pairing. Never let a
// failed status read put an existing user through first-time auto-pairing.
export function pairingRecovery(status?: PairingStatus) {
  if (status?.unavailable || typeof status?.paired !== "boolean") {
    return { paired: null, desktop: "", hint: "暂时无法读取本机配对。请重新检查，仍失败时请重新打开侧栏。" }
  }
  if (!status.paired) return { paired: false, desktop: "", hint: "在桌面端点「配对并复制」或顶部「配对」，在这里粘贴一次。已配对其他扩展时，选「配对新扩展」。" }
  if (status.desktop === "legacy") {
    return { paired: true, desktop: "旧版桌面端", hint: "已保存旧版配对。请启动已配对的旧版桌面端，或粘贴新桌面端的配对码并点「验证并切换」。" }
  }
  return {
    paired: true, desktop: status.port ? `本机桌面端 · 端口 ${status.port}` : "本机桌面端",
    hint: "已保存配对。" + reconnectDesktop,
  }
}

// Chrome can keep the previous registration after a same-version unpacked
// upgrade. A sleeping worker, an offline desktop or an absent registration
// alone is never a reason to reload the extension.
export function needsWorkerReload(expected: string, active?: string) {
  return !!active && active !== expected && active.startsWith("chrome-extension://" + chrome.runtime.id + "/")
}

async function staleWorker() {
  try {
    const bg = chrome.runtime.getManifest().background
    if (!bg || !("service_worker" in bg)) return false
    const registration = await navigator.serviceWorker.getRegistration()
    return !registration?.installing && !registration?.waiting &&
      needsWorkerReload(chrome.runtime.getURL(bg.service_worker), registration?.active?.scriptURL)
  } catch { return false }
}

export function ExtensionManager() {
  const [failed, setFailed] = useState(false)
  return failed ? <span>请在地址栏打开 chrome://extensions</span> :
    <button type="button" style={panelBannerBtnStyles.primary}
      onClick={() => void chrome.tabs.create({url: "chrome://extensions/"}).catch(() => setFailed(true))}>
      打开扩展管理
    </button>
}

export function usePairingRecovery(visible: boolean, busy: boolean, connection?: string) {
  const [status, setStatus] = useState<ReturnType<typeof pairingRecovery>>()
  const [retry, setRetry] = useState(0)
  const [needsReload, setNeedsReload] = useState(false)
  useEffect(() => {
    if (!visible) { setStatus(undefined); setNeedsReload(false); return }
    if (busy) return
    let active = true
    setNeedsReload(false)
    const timeout = setTimeout(() => { if (active) setStatus(pairingRecovery()) }, 5000)
    // Let a normal update activate before offering a disruptive user action.
    const check = setTimeout(async () => {
      if (await staleWorker() && active) setNeedsReload(true)
    }, 1200)
    try {
      chrome.runtime.sendMessage({ type: "ws.getPairingStatus" }, (reply?: PairingStatus) => {
        const error = chrome.runtime.lastError
        clearTimeout(timeout)
        if (active) setStatus(pairingRecovery(error ? undefined : reply))
      })
    } catch { clearTimeout(timeout); setStatus(pairingRecovery()) }
    return () => { active = false; clearTimeout(check); clearTimeout(timeout) }
  }, [visible, busy, connection, retry])
  return { needsReload, status: needsReload ? {
    paired: null, desktop: "", hint: "Chrome 仍在用旧版后台。请先保留草稿，等任务结束后在扩展管理中重新加载 CMspark，再打开侧栏。无需删除扩展或重新配对。"
  } : status, recheck: () => setRetry(n => n + 1) }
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
