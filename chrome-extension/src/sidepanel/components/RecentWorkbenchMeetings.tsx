import { IconMic, IconRefresh } from "../ui/icons"
import { useEffect, useRef, useState } from "react"
import { createMeetingRuntimeChannel } from "../voice/meeting-runtime-channel"
import { deleteWorkbenchMeeting } from "../voice/meeting-local-delete"
import { removeMeetingRecordings } from "../voice/workbench-recording-store"
import { DesktopMeetingPreview } from "./DesktopMeetingPreview"

type Recent = { id: string; title: string; started_at: string; desktop_read_only?: boolean; desktop_managed?: boolean }
export function RecentWorkbenchMeetings({ connected, active = true, recording, onSelect, limit = 10, title = "最近会议", onShowAll, onDeleted }: {
  connected: boolean
  active?: boolean
  recording: boolean
  onSelect: (meetingId: string) => void
  /** null lists every meeting.list row. The today page keeps 10. */
  limit?: number | null
  title?: string
  onShowAll?: () => void
  onDeleted?: (meetingId: string) => void
}) {
  const [rows, setRows] = useState<Recent[]>([])
  const [message, setMessage] = useState("")
  const [revision, refresh] = useState(0)
  const [armed, setArmed] = useState<string | null>(null)
  const [busyId, setBusyId] = useState<string | null>(null)
  const deletedRef = useRef(onDeleted)
  deletedRef.current = onDeleted
  useEffect(() => {
    if (typeof chrome === "undefined" || !chrome.runtime?.onMessage) return
    const onMessage = (message: { type?: string; id?: string }) => {
      if (message?.type !== "meeting.deleted" || typeof message.id !== "string" || !message.id) return false
      const id = message.id
      void removeMeetingRecordings(id).catch(() => {})
      setRows(current => current.filter(row => row.id !== id))
      deletedRef.current?.(id)
      return false
    }
    chrome.runtime.onMessage.addListener(onMessage)
    return () => chrome.runtime.onMessage.removeListener(onMessage)
  }, [])
  useEffect(() => {
    if (!connected) { setRows([]); return }
    if (!active) { setRows(current => current.filter(row => !row.desktop_read_only)); return }
    let current = true
    const channel = createMeetingRuntimeChannel(() => {}, () => {
      current = false
      setRows([])
    })
    const visible = () => { if (!document.hidden) refresh(v => v + 1) }
    const changed = (message: { type?: string; expired_share_id?: string }) => {
      if (message?.type === "meeting.list_changed" && message.expired_share_id) {
        current = false
        setRows(rows => rows.filter(row => row.id !== message.expired_share_id))
      }
      if (message?.type === "meeting.list_changed" || message?.type === "meeting.deleted") visible()
    }
    setMessage("正在读取…")
    void channel.request({ type: "meeting.list" }).then(reply => {
      if (!current) return
      if (reply.type !== "meeting.list_result" || !Array.isArray(reply.meetings)) throw new Error()
      const meetings = reply.meetings as Recent[]
      setRows(limit == null ? meetings : meetings.slice(0, limit))
      setMessage(meetings.length ? "" : "暂无会议记录")
    }).catch(() => { if (current) setMessage("读取失败，请重试。") })
    window.addEventListener("focus", visible)
    document.addEventListener("visibilitychange", visible)
    chrome.runtime.onMessage.addListener(changed)
    return () => {
      current = false
      window.removeEventListener("focus", visible)
      document.removeEventListener("visibilitychange", visible)
      chrome.runtime.onMessage.removeListener(changed)
      channel.destroy()
    }
  }, [connected, active, revision, limit])
  async function remove(id: string) {
    setBusyId(id)
    setMessage("")
    try {
      await deleteWorkbenchMeeting(id)
      setRows(current => current.filter(row => row.id !== id))
      setArmed(null)
      deletedRef.current?.(id)
    } catch {
      setMessage("删除失败，请重试。")
    } finally {
      setBusyId(null)
    }
  }
  return <section className="cm-workbench-recent" aria-label={title}>
    <div className="cm-personal-section-title"><h2>{onShowAll && <IconMic size={19} />}{title}</h2>
      {onShowAll && <button type="button" className="cm-p-link" onClick={onShowAll}>全部</button>}
      <button className="cm-p-link" disabled={!connected} onClick={() => refresh(v => v + 1)}>{onShowAll && <IconRefresh size={14} />}刷新</button>
    </div>
    <div role="status">{connected ? message : "连接 Companion 后查看最近会议"}</div>
    {connected && rows.map(row => row.desktop_read_only === true
      ? active && <DesktopMeetingPreview key={row.id} {...row} disabled={recording} />
      : <div className="cm-recent-meeting-row" key={row.id}>
      <button className="cm-p-link" disabled={recording} onClick={() => onSelect(row.id)}>{row.title} · {new Date(row.started_at).toLocaleString()}</button>
      {row.desktop_managed ? <span>可在桌面归档</span> : armed === row.id
        ? <>
          <button type="button" className="cm-p-link" disabled={recording || busyId === row.id} onClick={() => void remove(row.id)}>确认删除这场会议</button>
          <button type="button" className="cm-p-link" disabled={busyId === row.id} onClick={() => setArmed(null)}>取消</button>
        </>
        : <button type="button" className="cm-p-link" disabled={recording || !!busyId} onClick={() => setArmed(row.id)}>删除这场会议</button>}
    </div>)}
  </section>
}
