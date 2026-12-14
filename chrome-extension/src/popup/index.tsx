import { useEffect, useState } from "react"
import { openWorkbench } from "../sidepanel/navigation/open-workbench"
import { CompanionMark, IconApps, IconChevronRight, IconSettings, IconTabs } from "../sidepanel/ui/icons"
import { tokens as t, workspaceThemeCSS } from "../sidepanel/ui/tokens"

const labels = { connected: "本机已连接", connecting: "正在连接", disconnected: "未连接到本机 Companion" }
type ConnectionState = keyof typeof labels

const popupCSS = `${workspaceThemeCSS}
  body { margin:0; background:${t.bg}; color:${t.text}; font:14px/1.5 ${t.font} }
  /* Chrome measures this width to size the toolbar popup. */
  .launcher { width:336px; box-sizing:border-box; padding:18px }
  .launcher h1 { margin:0 3px 17px; display:flex; align-items:center; gap:10px; font-size:21px; letter-spacing:-.045em }
  .launcher h1 { --cm-brand-ink:${t.actionPrimary} }
  .launcher .status { display:flex; align-items:center; gap:8px; margin:0 3px 16px; color:${t.textSecondary}; font-size:13px }
  .launcher .status::before { content:""; width:7px; height:7px; border:1.5px solid currentColor; color:${t.warningText}; border-radius:50% }
  .launcher .status[data-state=connected]::before { background:${t.success}; color:${t.success} }
  .launcher .help { margin:-6px 3px 15px; color:${t.textSecondary}; font-size:13px }
  .launcher button { font:inherit; border:0; cursor:pointer; min-height:44px; display:flex; align-items:center; gap:9px }
  .launcher button:focus-visible { outline:3px solid ${t.accent}; outline-offset:2px }
  .launcher button:hover { filter:brightness(.94) }
  .launcher .primary { width:100%; padding:9px 16px 9px 10px; gap:13px; border-radius:24px 24px 12px 24px; background:${t.actionPrimary}; color:${t.actionInk}; font-weight:650; font-size:16px }
  .primary .glyph { padding:10px; background:${t.navSelected}; color:${t.accentText}; border-radius:15px }
  .primary>svg:last-child { margin-left:auto }
  .launcher nav { display:grid; grid-template-columns:1.25fr 1fr; gap:5px; margin-top:6px }
  .launcher nav button { text-align:left; padding:12px; border-radius:11px 11px 20px 20px; background:${t.bgHover}; color:${t.text}; font-weight:550 }
  .launcher [role=alert] { margin:10px 3px 0; color:${t.danger}; overflow-wrap:anywhere }
`

export default function Popup() {
  const [state, setState] = useState<ConnectionState | "checking">("checking")
  const [error, setError] = useState("")

  useEffect(() => {
    let mounted = true
    const refresh = () => chrome.runtime.sendMessage({ type: "getStatus" }, response => {
      const value = chrome.runtime.lastError ? undefined : response?.connectionState
      if (mounted) setState(value === "connected" || value === "connecting" ? value : "disconnected")
    })
    refresh()
    const timer = setInterval(refresh, 3000)
    return () => { mounted = false; clearInterval(timer) }
  }, [])

  const openSidePanel = async (settings = false) => {
    setError("")
    let settingsKey: string | undefined
    try {
      const [tab] = await chrome.tabs.query({ active: true, currentWindow: true })
      if (tab?.windowId === undefined) throw new Error("Missing browser window")
      // Dispatch both in this click. An existing panel observes the write; a new panel reads it on mount.
      settingsKey = settings ? `openSettingsOnSpawn:${tab.windowId}` : undefined
      const intent = settingsKey ? chrome.storage.local.set({ [settingsKey]: true }) : Promise.resolve()
      await Promise.all([intent, chrome.sidePanel.open({ windowId: tab.windowId })])
      window.close()
    } catch {
      if (settingsKey) await chrome.storage.local.remove(settingsKey).catch(() => {})
      setError(settings ? "无法打开设置，请重试。" : "无法打开侧边栏，请重试。")
    }
  }

  return <main className="launcher">
    <style>{popupCSS}</style>
    <h1><CompanionMark size={27} />CMspark</h1>
    <p className="status" role="status" data-state={state}>{state === "checking" ? "正在检查连接" : labels[state]}</p>
    {state === "disconnected" && <p className="help">从托盘启动 Companion，或打开设置检查连接。</p>}
    <button className="primary" onClick={() => void openSidePanel()}><span className="glyph"><IconTabs size={21} /></span>打开侧边栏<IconChevronRight /></button>
    <nav aria-label="其他入口">
      <button onClick={async () => {
        if (await openWorkbench("today")) window.close()
        else setError("无法打开个人工作台，请重试。")
      }}><IconApps />个人工作台</button>
      <button onClick={() => void openSidePanel(true)}><IconSettings />设置</button>
    </nav>
    {error && <p role="alert">{error}</p>}
  </main>
}
