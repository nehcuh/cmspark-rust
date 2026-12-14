import { openDesktopMeetingMedia, type DesktopMeetingMedia, type DesktopMeetingSurface } from "./desktop-meeting-media"
import type { FrameReporter } from "./meeting-frame-sampler"
type RecordingStore = NonNullable<Parameters<typeof openDesktopMeetingMedia>[2]>["store"]

/** The picker must be opened by a fresh click after the asynchronous Companion checks. */
export function chooseDesktopMeetingInput(signal: AbortSignal, includeMicrophone: boolean, source: Exclude<DesktopMeetingSurface, "browser">,
  offer: (choose: () => void) => void,
  /**
   * Optional no-shared-audio fallback. The answer callback must be wired to real user
   * clicks only: true confirms video + own microphone, false cancels for re-selection.
   */
  offerMicrophoneFallback?: (answer: (accepted: boolean) => void) => void,
  store?: RecordingStore) {
  return new Promise<DesktopMeetingMedia>((resolve, reject) => {
    const cancel = () => reject(new Error("capture_cancelled"))
    if (signal.aborted) { cancel(); return }
    signal.addEventListener("abort", cancel, { once: true })
    let chosen = false
    offer(() => {
      if (chosen || signal.aborted) return
      chosen = true
      openDesktopMeetingMedia(signal, includeMicrophone, { source,
        microphoneFallback: offerMicrophoneFallback ? fallbackSignal => new Promise<boolean>((answer, abort) => {
          const cancelFallback = () => abort(new Error("capture_cancelled"))
          if (fallbackSignal.aborted) { cancelFallback(); return }
          fallbackSignal.addEventListener("abort", cancelFallback, { once: true })
          let answered = false
          offerMicrophoneFallback(accepted => {
            if (answered || fallbackSignal.aborted) return
            answered = true
            fallbackSignal.removeEventListener("abort", cancelFallback)
            answer(accepted)
          })
        }) : undefined,
        store,
      }).then(resolve, reject).finally(() => signal.removeEventListener("abort", cancel))
    })
  })
}

export function createDesktopMeetingInput(
  meetingId: string,
  select: (signal: AbortSignal, store?: RecordingStore) => Promise<DesktopMeetingMedia>,
  report: (message: string) => void,
  onInterrupted: () => void,
  onFrameStatus?: FrameReporter,
  captureId?: string,
  store?: RecordingStore,
) {
  const chooser = new AbortController()
  let media: DesktopMeetingMedia | undefined
  let writing: Promise<void> | undefined
  let closing = false
  let failed = false
  let markFrame: (() => void) | undefined
  const interrupted = () => {
    if (closing || failed) return
    failed = true
    onInterrupted()
  }
  function close(reason: "stop" | "interrupted") {
    if (!closing) {
      closing = true
      media?.close(reason)
      chooser.abort()
    }
    return writing
  }
  return {
    async select() {
      media = await select(chooser.signal, store)
      if (closing || media.signal.aborted) {
        media.close("interrupted")
        throw new Error(closing ? "capture_cancelled" : "desktop_source_lost")
      }
      media.signal.addEventListener("abort", interrupted, { once: true })
    },
    async acquireAudio() {
      const selected = media
      if (!selected || closing || selected.signal.aborted) throw new Error("desktop_source_lost")
      await new Promise<void>((resolve, reject) => {
        const frames = onFrameStatus && { report: onFrameStatus, bindMark(mark: () => void) { markFrame = mark } }
        writing = selected.startRecording(meetingId, resolve, frames, captureId).then(row => {
          if (row.state === "complete" && row.bytes > 0) report("会议视频已保存到本机会议目录。打开 Mini 会议窗的「录制文件」即可播放，清掉浏览器数据也不会丢。")
          else {
            report(`会议视频未完整保存：${row.detail}。已写入的分块可在本场会议材料中查看。`)
            interrupted()
            failed = true
          }
          reject(new Error("desktop_recording_ended"))
        }, error => {
          report(error instanceof Error ? error.message : "会议视频写入失败")
          reject(error)
          interrupted()
          failed = true
        })
      })
      if (closing || selected.signal.aborted) throw new Error("desktop_source_lost")
      return selected.audio
    },
    close,
    markFrame() { if (!closing) markFrame?.() },
    get failed() { return failed },
  }
}
