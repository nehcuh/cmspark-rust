import { useEffect, useState } from "react"
import { openWorkbench } from "../sidepanel/navigation/open-workbench"
import { Mascot } from "../sidepanel/ui/Mascot"
import { IconApps, IconChevronRight, IconSettings, IconTabs } from "../sidepanel/ui/icons"
import { tokens as t, workspaceThemeCSS } from "../sidepanel/ui/tokens"

const labels = { connected: "已连接桌面端", connecting: "正在连接", disconnected: "未连接桌面端" }
type ConnectionState = keyof typeof labels

const popupCSS = `${workspaceThemeCSS}
  body { margin:0; background:${t.bg}; color:${t.text}; font:14px/1.5 ${t.font} }
  /* Chrome measures this width to size the toolbar popup. */
  .launcher { width:336px; box-sizing:border-box; padding:18px }
  .launcher header,.launcher h1 { display:flex; align-items:center; gap:8px; margin:0; font-size:17px; letter-spacing:-.025em }
  .launcher header { justify-content:space-between; margin-bottom:18px }
  .launcher .status { display:flex; align-items:center; gap:8px; margin:0; color:${t.textSecondary}; font-size:12px }
  .launcher .status::before { content:""; width:7px; height:7px; border:1.5px solid currentColor; color:${t.warningText}; border-radius:50% }
  .launcher .status[data-state=connected]::before { background:${t.success}; color:${t.success} }
  .launcher .help { margin:-6px 3px 15px; color:${t.textSecondary}; font-size:13px }
  .launcher button { font:inherit; border:0; cursor:pointer; min-height:44px; display:flex; align-items:center; gap:9px }
  .launcher button:focus-visible { outline:3px solid ${t.accent}; outline-offset:2px }
  .launcher button:hover { filter:brightness(.94) }
  .launcher .primary { width:100%; padding:10px 14px; gap:9px; border-radius:12px; background:${t.actionPrimary}; color:${t.actionInk}; font-weight:550; font-size:14px }
  .primary .glyph { display:inline-flex }
  .primary>svg:last-child { margin-left:auto }
  .launcher nav { display:grid; grid-template-columns:1.25fr 1fr; gap:8px; margin-top:8px }
  .launcher nav button { text-align:left; padding:12px; border-radius:10px; background:${t.bgMuted}; color:${t.text}; font-weight:550 }
  .launcher [role=alert] { margin:10px 3px 0; color:${t.danger}; overflow-wrap:anywhere }
`

export default function Popup() {
  const [state, setState] = useState<ConnectionState | "checking">("checking")
  const [error, setError] = useState("")
  const [windowId, setWindowId] = useState<number>()

  useEffect(() => {
    let mounted = true
    // Resolve the owning window before the gesture. Awaiting a tabs query
    // inside onClick sometimes loses transient activation on cold starts.
    void chrome.windows.getCurrent().then(win => {
      if (win.id === undefined) throw new Error("Missing browser window")
      if (mounted) setWindowId(win.id)
    }).catch(() => { if (mounted) setError("无法确定浏览器窗口，请重新打开扩展。") })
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
      if (windowId === undefined) return
      // Dispatch both in this click. An existing panel observes the write; a new panel reads it on mount.
      settingsKey = settings ? `openSettingsOnSpawn:${windowId}` : undefined
      const intent = settingsKey ? chrome.storage.local.set({ [settingsKey]: true }) : Promise.resolve()
      await Promise.all([intent, chrome.sidePanel.open({ windowId })])
      window.close()
    } catch {
      if (settingsKey) await chrome.storage.local.remove(settingsKey).catch(() => {})
      setError(settings ? "无法打开设置，请重试。" : "无法打开侧边栏，请重试。")
    }
  }

  return <main className="launcher">
    <style>{popupCSS}</style>
    <header><h1><Mascot size={34} />CMspark</h1>
    <p className="status" role="status" data-state={state}>{state === "checking" ? "正在检查连接" : labels[state]}</p></header>
    {state === "disconnected" && <p className="help">打开 CMspark 桌面端，再打开侧边栏。首次连接请在桌面端点「配对」，已配对时点「重连扩展」。</p>}
    <button className="primary" disabled={windowId === undefined} onClick={() => void openSidePanel()}><span className="glyph"><IconTabs size={21} /></span>打开侧边栏<IconChevronRight /></button>
    <nav aria-label="其他入口">
      <button onClick={async () => {
        if (await openWorkbench("today")) window.close()
        else setError("无法打开个人工作台，请重试。")
      }}><IconApps />个人工作台</button>
      <button disabled={windowId === undefined} onClick={() => void openSidePanel(true)}><IconSettings />设置</button>
    </nav>
    {error && <p role="alert">{error}</p>}
  </main>
}
