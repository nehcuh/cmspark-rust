import { createMeetingRuntimeChannel } from "./meeting-runtime-channel"

export type SharedText = { transcript: string; minutes?: string }

/** One read request. Never route the result to a meeting editor, persistence,
 * local storage or a model. Closing also invalidates a late get_result. */
export function readDesktopMeeting(id: string, show: (value: SharedText | null) => void): () => void {
  let active = true
  let timer: ReturnType<typeof setTimeout> | undefined
  const started = Date.now()
  const channel = createMeetingRuntimeChannel(() => {}, expire)
  const changed = (m: { type?: string; expired_share_id?: string }) => {
    if (m?.type === "meeting.list_changed" && m.expired_share_id === id) expire()
    return false
  }
  function dispose() {
    if (!active) return
    active = false
    clearTimeout(timer)
    channel.destroy()
    chrome.runtime.onMessage.removeListener(changed)
  }
  function expire() {
    if (!active) return
    dispose()
    show(null)
  }
  chrome.runtime.onMessage.addListener(changed)
  void channel.request({ type: "meeting.get", meeting_id: id }).then(reply => {
    if (!active) return
    const m = reply.meeting, remaining = m?.desktop_expires_in_ms
    if (reply.type !== "meeting.get_result" || m?.id !== id || m.desktop_read_only !== true ||
        !Number.isSafeInteger(remaining) || remaining <= 0 || remaining > 300_000 ||
        !Array.isArray(m.transcript) || !m.transcript.length || m.transcript.length > 2000 ||
        !m.transcript.every((row: any) => typeof row?.text === "string") ||
        (m.minutes != null && typeof m.minutes?.raw_md !== "string")) return expire()
    const duration = remaining - Math.max(0, Date.now() - started)
    if (duration <= 0) return expire()
    timer = setTimeout(expire, duration)
    show({ transcript: m.transcript.map((row: { text: string }) => row.text).join("\n"), minutes: m.minutes?.raw_md })
  }).catch(expire)
  return dispose
}
