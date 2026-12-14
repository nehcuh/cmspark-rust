import { useEffect, useRef, useState, type CSSProperties } from "react"
import { exportMeetingMp4, prepareMeetingMp4, saveMeetingOriginal, type MeetingExportOptions } from "../voice/meeting-mp4-export"
import { chooseRecordingFormat } from "../voice/meeting-recording-format"
import type { ScreenRecording } from "../voice/workbench-recording-store"

export function recordingFilename(row: ScreenRecording, stem = row.id) {
  return stem + (row.state === "complete" ? "" : ".partial") + (row.mime.startsWith("video/mp4") ? ".mp4" : ".webm")
}

export function RecordingDownload({ source, filename, bytes, disabled, onBusyChange, style }: {
  source: MeetingExportOptions["source"]; filename: string; bytes: number
  disabled?: boolean; onBusyChange?: (value: boolean) => void; style?: CSSProperties
}) {
  const controller = useRef<AbortController | null>(null)
  const chooser = useRef<HTMLDialogElement | null>(null)
  const [busy, setBusy] = useState(false)
  const [status, setStatus] = useState("")
  useEffect(() => () => {
    chooser.current?.close()
    if (controller.current) {
      controller.current.abort()
      controller.current = null
      onBusyChange?.(false)
    }
  }, [onBusyChange])

  async function save(mp4: boolean) {
    if (controller.current) return
    const job = new AbortController()
    controller.current = job
    const action = mp4 ? "导出 MP4" : "下载原录屏"
    setBusy(true)
    onBusyChange?.(true)
    setStatus("正在" + action + "…")
    try {
      const write = mp4 ? exportMeetingMp4 : saveMeetingOriginal
      await write({ source, filename, bytes, signal: job.signal,
        onProgress: fraction => { if (controller.current === job) setStatus(`正在${action} · ${Math.round(fraction * 100)}%`) } })
      if (controller.current === job) setStatus(mp4 ? "MP4 已交给浏览器保存。" : "原录屏已交给浏览器保存。")
    } catch (reason) {
      if (controller.current === job) {
        const cancelled = job.signal.aborted || (reason instanceof Error && reason.name === "AbortError")
        setStatus(cancelled ? "已取消" + action + "。" : action + "失败。" + (reason instanceof Error ? reason.message : "请重试。"))
      }
    } finally {
      if (controller.current === job) { controller.current = null; setBusy(false); onBusyChange?.(false) }
    }
  }

  return <>
    <button type="button" style={style} disabled={busy || disabled} aria-haspopup="dialog"
      onClick={event => { chooser.current = chooseRecordingFormat(event.currentTarget, filename, save, prepareMeetingMp4) }}>下载录屏</button>
    {status && <span role="status">{status}</span>}
    {busy && <button type="button" style={style} onClick={() => controller.current?.abort()}>取消</button>}
  </>
}
