import { useEffect, useRef, useState } from "react"
import { formatMeetingElapsed } from "../voice/meeting-caps"
import { createMeetingRuntimeChannel } from "../voice/meeting-runtime-channel"
import { RecordingDownload, recordingFilename } from "./RecordingDownload"
import { RECORDING_REMOVALS, recordingStore, type ScreenRecording } from "../voice/workbench-recording-store"

type DirectoryFile = { name: string; started: number; bytes: number }
type Recording = {
  key: string
  audio: boolean
  started: number
  bytes: number
  detail?: string
  file?: DirectoryFile
  local?: ScreenRecording
}

function meetingFiles(reply: any, meetingId: string): DirectoryFile[] {
  if (reply?.type !== "meeting.recordings.list_result" || reply.meeting_id !== meetingId ||
      !Array.isArray(reply.recordings)) throw new Error("无法读取会议目录")
  return reply.recordings.filter((file: DirectoryFile) =>
    typeof file?.name === "string" && /\.(wav|webm|mp4)$/i.test(file.name) &&
    Number.isSafeInteger(file.bytes) && file.bytes > 0 && Number.isFinite(file.started))
}

function recordings(files: DirectoryFile[], local: ScreenRecording[]): Recording[] {
  const rows = new Map<string, Recording>()
  for (const row of local) {
    const key = row.id + (row.mime.startsWith("video/mp4") ? ".mp4" : ".webm")
    rows.set(key, { key, audio: false, started: row.started, bytes: row.bytes, local: row,
      detail: [row.state === "partial" ? "未完整保存" : row.state === "open" ? "尚未封装" : "",
        "约 " + formatMeetingElapsed(row.elapsedMs)].filter(Boolean).join(" · ") })
  }
  for (const file of files) {
    const audio = /\.wav$/i.test(file.name)
    const key = file.name.replace(/\.partial\.webm$/i, ".webm")
    const prior = rows.get(key)
    if (prior && prior.bytes > file.bytes) continue
    rows.set(key, { key, audio, started: file.started, bytes: file.bytes, file,
      detail: file.name.endsWith(".partial.webm") ? "未完整保存" : undefined })
  }
  return [...rows.values()].sort((a, b) => a.started - b.started || a.key.localeCompare(b.key))
}

export function MeetingLocalRecordings({ meetingId, connected, active = true }: { meetingId: string; connected: boolean; active?: boolean }) {
  const [rows, setRows] = useState<Recording[]>([])
  const [loading, setLoading] = useState(true)
  const [notice, setNotice] = useState("")
  const [error, setError] = useState("")
  const [retry, setRetry] = useState(0)
  const [preview, setPreview] = useState<{ key: string; url: string } | null>(null)
  const previewVersion = useRef(0)
  const [saving, setSaving] = useState(false)
  useEffect(() => () => { if (preview?.url.startsWith("blob:")) URL.revokeObjectURL(preview.url) }, [preview])
  useEffect(() => () => {
    previewVersion.current++
  }, [])
  useEffect(() => {
    if (!active) return
    const channel = connected ? createMeetingRuntimeChannel(() => {}, () => {}) : undefined
    let version = 0
    async function refresh() {
      const ticket = ++version
      setLoading(true)
      const [disk, cache] = await Promise.allSettled([
        channel ? channel.request({ type: "meeting.recordings.list", meeting_id: meetingId })
          .then(reply => meetingFiles(reply, meetingId)) : Promise.resolve([]),
        recordingStore.list(meetingId),
      ])
      if (ticket !== version) return
      const next = recordings(disk.status === "fulfilled" ? disk.value : [],
        cache.status === "fulfilled" ? cache.value : [])
      setRows(next)
      setPreview(current => current && next.some(row => row.key === current.key) ? current : null)
      setNotice([connected ? (disk.status === "rejected" ? "无法读取会议目录。" : "") : "连接 Companion 后可查看会议目录中的录制。",
        cache.status === "rejected" ? "无法读取浏览器保存的录屏。" : ""].join(""))
      setLoading(false)
    }
    void refresh()
    const visible = () => { if (!document.hidden) void refresh() }
    window.addEventListener("focus", visible)
    document.addEventListener("visibilitychange", visible)
    window.addEventListener("cmspark:screen-recording-saved", refresh)
    const channelRemovals = typeof BroadcastChannel === "undefined" ? undefined : new BroadcastChannel(RECORDING_REMOVALS)
    if (channelRemovals) channelRemovals.onmessage = refresh
    return () => {
      ++version
      window.removeEventListener("focus", visible)
      document.removeEventListener("visibilitychange", visible)
      window.removeEventListener("cmspark:screen-recording-saved", refresh)
      channelRemovals?.close()
      channel?.destroy()
    }
  }, [meetingId, connected, active, retry])

  function sourceFor(row: Recording): string | (() => Promise<Blob>) {
    if (row.file) {
      const source = new URL(chrome.runtime.getURL("meeting-recording"))
      source.search = new URLSearchParams({ meeting: meetingId, file: row.file.name, size: String(row.bytes) }).toString()
      return source.href
    }
    return async () => {
      const local = { ...row.local! }
      const blob = await recordingStore.read(local)
      if ((blob as Blob & { partial?: boolean }).partial) {
        setRows(current => current.map(item => item.key === row.key && item.local
          ? { ...item, local, bytes: blob.size, detail: "仅保留了开头连续分块" } : item))
      }
      if (!blob.size) throw new Error("没有可恢复的连续录屏分块。")
      return blob
    }
  }
  async function show(row: Recording) {
    const ticket = ++previewVersion.current
    setError("")
    try {
      const source = sourceFor(row)
      const media = typeof source === "string" ? source : await source()
      if (ticket === previewVersion.current) setPreview({ key: row.key, url: typeof media === "string" ? media : URL.createObjectURL(media) })
    } catch {
      if (ticket === previewVersion.current) setError("无法打开这份录制。")
    }
  }
  return <section aria-label="会议回放" className="meeting-playback">
    <h2>会议回放</h2>
    {notice && <p role="status">{notice}{connected && <button type="button" onClick={() => setRetry(n => n + 1)}>重试</button>}</p>}
    {!rows.length && !notice && <p>{loading ? "正在查找音视频…" : "这场会议没有已保存的录音或录屏。"}</p>}
    {rows.map(row => {
      const label = row.audio ? "录音" : "录屏"
      const Player = row.audio ? "audio" : "video"
      return <article key={row.key}>
        <div><strong>{row.audio ? label : label + (row.key.endsWith(".mp4") ? " · MP4" : " · WebM")}</strong>
          <span>{new Date(row.started).toLocaleString()} · {(row.bytes / (1024 * 1024)).toFixed(1)} MB{row.detail && " · " + row.detail}</span>
          {row.bytes > 0 && <div className="meeting-media-actions">
            <button type="button" onClick={() => void show(row)}>播放{label}</button>
            {!row.audio && <RecordingDownload source={sourceFor(row)} filename={row.file?.name ?? recordingFilename(row.local!)}
              bytes={row.bytes} disabled={saving} onBusyChange={setSaving} />}
          </div>}</div>
        {preview?.key === row.key && <Player key={preview.url} controls controlsList={row.audio ? undefined : "nodownload"} autoPlay preload="metadata" src={preview.url}
          aria-label={"会议" + label + "播放器"} onError={() => setError("无法播放这份" + label + "，请检查本机文件和 Companion 连接。")} />}
      </article>
    })}
    {error && <p role="status">{error}</p>}
  </section>
}
