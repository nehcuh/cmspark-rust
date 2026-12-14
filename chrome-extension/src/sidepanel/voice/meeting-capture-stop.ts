/**
 * Stop / disconnect decisions for the meeting panel.
 * Continuous capture uses the same grace and drain cap as a segmented session.
 * `connecting` is not a loss; recovering inside the grace cancels finalize.
 */
import { MEETING_DISCONNECT_FINALIZE_MS, MEETING_STOP_FAILSAFE_MS } from "./meeting-caps"

export type MeetingLink = "connected" | "connecting" | "disconnected"

export function meetingLinkOf(state: string | undefined): MeetingLink {
  if (state === "connected" || state === "connecting") return state
  return "disconnected"
}

export type MeetingDisconnectAction = "wait" | "finalize" | "cancel"

/**
 * `elapsedMs` is how long the link has been down while capture is not idle.
 * 4999ms waits; 5000ms finalizes. Connected and connecting cancel.
 */
export function meetingDisconnectAction(input: {
  link: MeetingLink
  phase: string
  elapsedMs: number
  graceMs?: number
}): MeetingDisconnectAction {
  if (input.link !== "disconnected") return "cancel"
  if (input.phase === "idle" || input.phase === "connecting") return "cancel"
  const grace = input.graceMs ?? MEETING_DISCONNECT_FINALIZE_MS
  if (input.elapsedMs >= grace) return "finalize"
  return "wait"
}

export type MeetingStopDrainAction = "ignore" | "wait" | "abort-and-finalize"

/** Stopping has a drain cap even while a continuous capture is still open. */
export function meetingStopDrainAction(input: {
  phase: string
  elapsedMs: number
  failsafeMs?: number
}): MeetingStopDrainAction {
  if (input.phase !== "stopping") return "ignore"
  const limit = input.failsafeMs ?? MEETING_STOP_FAILSAFE_MS
  if (input.elapsedMs >= limit) return "abort-and-finalize"
  return "wait"
}

export type MeetingStopClickAction = "ignore" | "begin-stop" | "still-stopping"

/** A second click while stopping must not disappear; the caller aborts and says so. */
export function meetingStopClickAction(phase: string): MeetingStopClickAction {
  if (phase === "idle") return "ignore"
  if (phase === "stopping") return "still-stopping"
  return "begin-stop"
}

/** Unmount ends the server session for a live capture, including continuous. */
export function meetingUnmountShouldEnd(input: {
  finalized: boolean
  meetingId: string | null
  phase: string
  continuous: boolean
}): boolean {
  if (input.finalized || !input.meetingId) return false
  return input.phase !== "idle" || input.continuous
}

/** Surface machine codes (especially already_recording) instead of swallowing them. */
export function meetingRuntimeErrorText(msg: { code?: unknown; message?: unknown }): string {
  const code = typeof msg.code === "string" ? msg.code.trim() : ""
  const message = typeof msg.message === "string" ? msg.message.trim() : ""
  if (code && message.includes(code)) return message
  if (code && message) return `${code}：${message}`
  return code || message || "meeting.error"
}
