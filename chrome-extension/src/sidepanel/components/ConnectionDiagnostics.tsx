import { useState } from "react"
import type { ConnectionState } from "../types"
import { panelBannerBtnStyles } from "../ui/PanelBanner"
import { tokens } from "../ui/tokens"

interface ConnectionFacts {
  connection: ConnectionState
  paired?: boolean | null
}

// Never serialize the store, logs, pairing reply, errors or page context.
// These three values are useful even with no live desktop connection.
export function connectionSummary({ connection, paired }: ConnectionFacts, version: unknown): string {
  const release = typeof version === "string" && /^\d{1,5}(?:\.\d{1,5}){0,3}$/.test(version) ? version : "未知版本"
  const link = connection === "connected" ? "已连接" : connection === "connecting" ? "连接中" : "未连接"
  const pairing = paired === true ? "已保存" : paired === false ? "未配对" : paired === null ? "无法读取" : "尚未确认"
  return [`CMspark Chrome 扩展 ${release}`, `桌面端连接 · ${link}`, `本机配对 · ${pairing}`].join("\n")
}

function installedVersion() {
  try { return chrome.runtime.getManifest().version } catch { return undefined }
}

export function ConnectionDiagnostics(facts: ConnectionFacts) {
  const [receipt, setReceipt] = useState<{ summary: string; copied: boolean }>()
  const summary = connectionSummary(facts, installedVersion())
  const copy = async () => {
    try {
      await navigator.clipboard.writeText(summary)
      setReceipt({ summary, copied: true })
    } catch {
      setReceipt({ summary, copied: false })
    }
  }
  return <>
    <button type="button" style={panelBannerBtnStyles.secondary}
      title="仅含扩展版本、桌面端连接和配对状态，不含日志、对话或配对码"
      onClick={copy}>复制诊断摘要</button>
    {receipt?.summary === summary && <div role="status"
      style={{ flexBasis: "100%", minWidth: 0, fontFamily: tokens.font, fontSize: 12, color: tokens.textSecondary }}>
      {receipt.copied ? "已复制扩展版本、连接和配对状态。" : <>
        <label>无法写入剪贴板，请手动复制下方摘要。
          <textarea aria-label="诊断摘要" readOnly autoFocus rows={3} value={summary}
            onFocus={event => event.currentTarget.select()}
            style={{ display: "block", boxSizing: "border-box", width: "100%", marginTop: 4, padding: 6,
              border: "1px solid " + tokens.borderStrong, borderRadius: tokens.radiusSm,
              color: tokens.text, background: tokens.bgElevated, font: "inherit" }} />
        </label>
        <button type="button" style={panelBannerBtnStyles.secondary} onClick={() => setReceipt(undefined)}>收起摘要</button>
      </>}
    </div>}
  </>
}
