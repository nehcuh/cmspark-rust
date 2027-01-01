import { useEffect, useRef, useState } from "react"
import type { AgentState } from "../store/agentStore"
import { taskScope } from "../utils/task-scope"

type Request = { type: string; [key: string]: unknown }

export function nativeMcpSelection(state: Pick<AgentState, "activeThreadId" | "mcpSelectionMode" | "activeMcpServerIds" | "mcpServers"> &
  Partial<Pick<AgentState, "threads">>, name: string) {
  const eligible = new Set(state.mcpServers.filter(s => s.transport === "stdio" && s.enabled).map(s => s.name))
  if (!state.activeThreadId || !eligible.has(name)) return
  const previous = state.mcpSelectionMode === "manual" ? state.activeMcpServerIds.filter(id => eligible.has(id)) : []
  return {
    type: "mcp.set_selection",
    ...taskScope(state),
    thread_id: state.activeThreadId,
    expected_mcp_scope: { mode: state.mcpSelectionMode, selected: state.activeMcpServerIds },
    mcp_selection_mode: "manual",
    active_mcp_server_ids: previous.includes(name) ? previous.filter(id => id !== name) : [...previous, name],
  }
}

// A send receipt confirms only delivery to the extension. Wait for the
// matching host response. Store values change via the normal broadcasts.
export function useMcpChange(state: AgentState, open = true) {
  const native = !!state.config?.native_approval_policy
  const ready = state.connectionState === "connected" && !!state.configRevision
  const current = useRef<null | (() => void)>(null)
  const [busy,setBusy] = useState(false)
  const [notice,setNotice] = useState("")
  useEffect(() => {
    if (!open || !native || !ready) {
      current.current?.()
      setBusy(false)
      setNotice("")
    }
  }, [open, native, ready])
  useEffect(() => () => current.current?.(), [])

  const send = (frame: Request, onSaved?: () => void) => {
    if (!native) {
      chrome.runtime.sendMessage(frame)
      onSaved?.()
      return
    }
    if (!ready || current.current || !open) return
    const id = "native-mcp:" + crypto.randomUUID()
    const selecting = frame.type === "mcp.set_selection"
    const expected = selecting ? "mcp.selection_updated" :
      frame.type === "mcp.toggle_enabled" ? "mcp.list" : "mcp.servers.updated"
    const listener = (message: any, sender: chrome.runtime.MessageSender) => {
      if (sender.id !== chrome.runtime.id || message?.id !== id) return
      if (message.type === "error") {
        finish(message.error === "user_denied" ? "桌面已拒绝本次请求。" : "未保存，请刷新后核对设置和桌面提示。")
      } else if (message.type === expected && (selecting ?
          message.thread_id === frame.thread_id : Array.isArray(message.servers))) {
        finish(selecting ? "已更新本对话的选择。" : "桌面已确认。", true)
      }
    }
    const cancel = () => {
      chrome.runtime.onMessage.removeListener(listener)
      clearTimeout(timeout)
      current.current = null
    }
    const finish = (text:string, saved=false) => {
      if (current.current !== cancel) return
      cancel()
      setBusy(false)
      setNotice(text)
      if (saved) onSaved?.()
    }
    const timeout = setTimeout(() => finish("尚未收到回执，请刷新核对。"), 120_000)
    current.current = cancel
    chrome.runtime.onMessage.addListener(listener)
    setBusy(true)
    setNotice(selecting ? "正在更新本对话的选择…" : "请在桌面「工作资源 → 程序与工具」核对本次请求。")
    const failed = () => finish("桌面连接已变化，请刷新后重试。")
    try {
      chrome.runtime.sendMessage({...frame, id, config_revision:state.configRevision, require_connected:true},
        result => { if (chrome.runtime.lastError || !result?.ok) failed() })
    } catch { failed() }
  }
  return {native, send, notice, disabled:native && (!ready || busy), busy}
}
