import { useCallback, useEffect, useRef, useState } from "react"
import { boardCommand, readBoardSnapshot, type BoardAction, type BoardSnapshot } from "../utils/board-runs"

type View = { threadId: string | null; selectionRevision: number; connected: boolean; connectionRevision: number }
type Action = { id: string; kind: BoardAction }
const terminal = { release: "board.released", stop: "board.stopped", next: "board.started" }

export function useBoardSession({ threadId, selectionRevision, connected, connectionRevision }: View) {
  const selection = JSON.stringify([threadId, selectionRevision, connectionRevision])
  const [archive, setArchive] = useState<{ selection: string; runId: string }>()
  const historyRun = archive?.selection === selection ? archive.runId : undefined
  const scope = JSON.stringify([selection, historyRun])
  const [snapshot, setSnapshot] = useState<{ scope: string; data: BoardSnapshot }>()
  const [readError, setReadError] = useState("")
  const [actionError, setActionError] = useState("")
  const [busy, setBusy] = useState<BoardAction>()
  const action = useRef<Action>()
  const loading = useRef<{ id: string; at: number }>()
  const current = connected && snapshot?.scope === scope ? snapshot.data : undefined

  const refresh = useCallback(() => {
    if (!threadId || !connected) return
    const id = "board-read:" + crypto.randomUUID()
    loading.current = { id, at: Date.now() }
    const fail = () => {
      if (loading.current?.id !== id) return
      loading.current = undefined
      setSnapshot(undefined)
      setReadError("无法连接工作区，请检查连接后刷新。")
    }
    try {
      chrome.runtime.sendMessage({ type: "board.get", id, thread_id: threadId,
        ...(historyRun && { run_id: historyRun }),
      }, ack => { if (chrome.runtime.lastError || ack?.ok === false) fail() })
    } catch { fail() }
  }, [threadId, connected, historyRun, scope])

  const finish = useCallback((id: string, error = "") => {
    if (action.current?.id !== id) return
    action.current = undefined
    setBusy(undefined)
    setActionError(error)
    setSnapshot(undefined)
    refresh()
  }, [refresh])

  useEffect(() => {
    setBusy(undefined)
    setActionError("")
    setReadError("")
    setSnapshot(undefined)
    if (!threadId || !connected) return
    const onMsg = (msg: Record<string, unknown>) => {
      if (!msg || msg.thread_id !== threadId) return
      const pending = action.current
      if (pending && msg.id === pending.id) {
        if (msg.type === terminal[pending.kind]) finish(pending.id)
        else if (msg.type === "error" && msg.request_type === "board." + pending.kind) {
          finish(pending.id, msg.error === "BOARD_CHANGED" ? "任务已变化，请核对最新进度后再试。"
            : msg.error === "BOARD_NOT_OWNED" ? "另一窗口正在编辑这块任务板，请在原窗口交还编辑权。"
            : msg.error === "当前助手绑定了固定资料或工具。请先在此对话取消应用该助手，再开始下一项任务。" ? msg.error
            : "请等当前任务和确认结束后再试。")
        }
        return
      }
      if (!historyRun && (msg.type === "board.started" || msg.type === "board.stopped" ||
          msg.type === "board.released" || msg.type === "fleet.suggest.receipt" && msg.status === "accepted")) {
        setSnapshot(undefined)
        refresh()
        return
      }
      if (!loading.current) return
      // Only older, single-board hosts can omit the read ID. A history reply
      // must never become the active board on a later visit to this thread.
      if (msg.id == null ? historyRun || "run_id" in msg || "history" in msg : msg.id !== loading.current.id) return
      if (msg.type !== "board.get" && !(msg.type === "error" && msg.request_type === "board.get")) return
      loading.current = undefined
      try {
        if (msg.error) throw Error("无法查看这项任务，请稍后刷新。")
        const data = readBoardSnapshot(msg, threadId, historyRun)
        setSnapshot({ scope, data })
        setReadError("")
      } catch (error) {
        setSnapshot(undefined)
        setReadError(error instanceof Error ? error.message : "读取任务板失败。")
      }
    }
    chrome.runtime.onMessage.addListener(onMsg)
    refresh()
    const timer = setInterval(() => {
      if (loading.current) {
        if (Date.now() - loading.current.at < 15000) return
        setSnapshot(undefined)
        setReadError("还没收到任务进度，正在重新连接…")
      }
      refresh()
    }, 5000)
    return () => {
      loading.current = undefined
      action.current = undefined
      clearInterval(timer)
      chrome.runtime.onMessage.removeListener(onMsg)
    }
  }, [scope, threadId, connected, historyRun, refresh, finish])

  useEffect(() => {
    const id = action.current?.id
    if (!id) return
    const timer = setTimeout(() => finish(id, "尚未收到操作回执，请核对最新进度。"), 12000)
    return () => clearTimeout(timer)
  }, [busy, finish])

  const act = (kind: BoardAction) => {
    if (action.current || !current || !threadId) return
    const command = boardCommand(kind, current, threadId)
    if (!command) return
    if (kind === "release" && !window.confirm("交还编辑权后，下一个补充任务信息的已连接侧栏可以接手。确认交还？")) return
    if (kind === "stop" && !window.confirm("停止这块任务板？已完成的步骤和核对记录会保留，其余步骤标为已取消。停止后不能继续这份计划。")) return
    const id = "board-" + kind + ":" + crypto.randomUUID()
    action.current = { id, kind }
    setBusy(kind)
    setActionError("")
    const fail = () => finish(id, "无法连接工作区，请刷新核对。")
    try {
      chrome.runtime.sendMessage({ ...command, id }, ack => { if (chrome.runtime.lastError || ack?.ok === false) fail() })
    } catch { fail() }
  }

  const showRun = (runId?: string) => {
    if (action.current || (runId && !current?.history.some(h => h.runId === runId))) return
    setArchive(runId ? { selection, runId } : undefined)
  }
  return { current, historyRun, readError, actionError, busy, act, refresh, showRun }
}
