import { claimWorkbenchCapture } from "./workbench-capture-owner"
import { createMeetingContinuousCapture } from "./meeting-continuous-capture"
import { MEETING_DISCONNECT_FINALIZE_MS } from "./meeting-caps"
import { createMeetingRuntimeChannel } from "./meeting-runtime-channel"
import { createDesktopMeetingInput } from "./meeting-desktop-input"
import { meetingDirectoryStore } from "./meeting-directory-store"
import { desktopMeetingFailureCode, type DesktopMeetingMedia } from "./desktop-meeting-media"
import type { FrameReporter } from "./meeting-frame-sampler"

/** One explicit plugin Begin. Current-connection capability precedes record/mic admission. */
export function createPanelMeetingCapture(options: {
  meetingOnDevice?: boolean;
  liveAsr?: string; canAcquire?: () => boolean; saveRecording?: boolean;
  desktop?: { select: (signal: AbortSignal, store?: ReturnType<typeof meetingDirectoryStore>) => Promise<DesktopMeetingMedia>; report: (message: string) => void; onFrameStatus?: FrameReporter };
  meetingId: string; modelId: string; lang?: string; speaker?: string;
  /** Owned audio seam; live callers omit it. */ env?: any;
  onStarted: (meeting: any) => void; onStart: () => void; onStopped: () => void;
  onStatus: (status: any) => void; onEnd: (status: any) => void; onError: (code: string) => void;
}) {
  let controller: ReturnType<typeof createMeetingContinuousCapture> | null = null
  let stopped = false, destroyed = false
  let beginPending = false, receiving = false
  let stopCode = "capture_cancelled"
  const stale = () => destroyed || stopped || options.canAcquire?.() === false
  let releaseLock: (() => void) | null = null
  const release = () => { releaseLock?.(); releaseLock = null }
  const captureId = crypto.randomUUID()
  const channel = createMeetingRuntimeChannel(message => controller?.handleStatus(message), () => {
    if (destroyed) return
    destroyed = true; desktop?.close("interrupted"); release(); controller?.destroy(); options.onError("network_unknown"); channel.destroy()
  }, { disconnectGraceMs: MEETING_DISCONNECT_FINALIZE_MS })
  const desktop = options.desktop && createDesktopMeetingInput(options.meetingId, options.desktop.select, options.desktop.report, () => {
    stopped = true
    stopCode = "desktop_source_lost"
    if (receiving) void controller?.stop("input_gap")
    else void controller?.abort()
  }, options.desktop.onFrameStatus, captureId, meetingDirectoryStore(channel.request, options.meetingId, captureId))
  // Snapshot synchronously at the explicit Begin, before any transport await.
  const speaker = options.speaker?.trim().slice(0, 32) || undefined
  async function start() {
    try {
      releaseLock = await claimWorkbenchCapture("microphone")
      if (!releaseLock) throw new Error("capture_busy")
      if (stale()) throw new Error("stale_capture")
      const pong = await channel.request({ type: "system.ping" })
      if (pong.type !== "system.pong" || pong.meeting_pcm_contract !== 1 || stale()) throw new Error("contract_unavailable")
      const loaded = await channel.request({ type: "meeting.get", meeting_id: options.meetingId })
      if (stale() || loaded.type !== "meeting.get_result" || loaded.meeting?.id !== options.meetingId) throw new Error("stale_capture")
      if (loaded.meeting.desktop_capture_allowed === false || loaded.meeting.desktop_read_only === true) throw new Error("stale_capture")
      if (loaded.meeting.privacy?.audio_retained) throw new Error("audio_retention_unsupported")
      if (options.saveRecording && loaded.meeting.desktop_wave_allowed === false) throw new Error("recording_not_approved")
      if (desktop) {
        if (loaded.meeting.desktop_video_supported === false) throw new Error("desktop_recording_unsupported")
        if (loaded.meeting.desktop_video_allowed === false) {
          options.desktop!.report("请先在桌面会议页允许本次录屏与声音保存。")
          throw new Error("desktop_permission_denied")
        }
        try { await desktop.select() }
        catch (error) {
          if (!stale()) options.desktop!.report(error instanceof Error ? error.message : "无法获取桌面或声音")
          // Typed selection failures keep their cause: cancel / denied / no_shared_audio /
          // no_media / source_lost. Only truly unknown failures stay generic.
          throw new Error(stale() ? stopCode : desktopMeetingFailureCode(error))
        }
        if (stale()) throw new Error(stopCode)
      }
      beginPending = true
      const reply = await channel.request({ type: "meeting.start", v: 1, id: options.meetingId, queue_contract: 1,
        capture_id: captureId, expected_capture_epoch: loaded.meeting.capture_epoch ?? 0,
        privacy_ack_v1: true, live_asr: options.liveAsr ?? "local",
        ...(options.liveAsr && options.liveAsr !== "local" ? { privacy_ack_meeting_asr_v1: true } : { privacy_ack_v2: true }),
        ...(options.saveRecording ? { save_recording: true } : {}),
        audio_retained: false, ...(speaker ? { speaker } : {}) })
      beginPending = false
      if (reply.type === "meeting.error" || reply.type === "error") throw new Error(reply.code || "stale_capture")
      const status = reply.continuous_capture
      if (reply.type !== "meeting.started" || reply.meeting?.id !== options.meetingId || status?.capture_id !== captureId ||
          status.meeting_id !== options.meetingId || status.queue_contract !== 1 || !Number.isSafeInteger(status.capture_epoch)) throw new Error("stale_capture")
      // A reconnect or a new desktop permission may change the local engine.
      // Never open a microphone under a different grant from the one shown.
      const onDevice = options.meetingOnDevice === true
      if (onDevice !== (reply.meetingOnDevice === true) || (onDevice && options.liveAsr && options.liveAsr !== "local")) {
        await channel.request({ type: "voice.stt.abort", v: 1, queue_contract: 1, sessionId: captureId, capture_epoch: status.capture_epoch })
        throw new Error("stale_capture")
      }
      if (stale()) {
        await channel.request({ type: "voice.stt.abort", v: 1, queue_contract: 1, sessionId: captureId, capture_epoch: status.capture_epoch })
        throw new Error(stopped ? stopCode : "stale_capture")
      }
      controller = createMeetingContinuousCapture({ meetingId: options.meetingId, captureId, epoch: status.capture_epoch,
        engine: onDevice ? "system" : options.liveAsr && options.liveAsr !== "local" ? "meeting-external" : undefined,
        modelId: onDevice ? "macos-on-device" : options.modelId, lang: onDevice ? "system" : options.lang, env: options.env, request: channel.request,
        acquireAudio: desktop?.acquireAudio,
        onStart: () => { receiving = true; options.onStart() },
        onStopped: () => { desktop?.close("interrupted"); options.onStopped() },
        onStatus: options.onStatus,
        onError: code => { desktop?.close("interrupted"); options.onError(code) },
        onEnd: async value => {
          // The recorder's final blob and directory commit use this same channel.
          let videoFailed = false
          try {
            if (desktop) await desktop.close(value.completion?.outcome === "complete" ? "stop" : "interrupted")
          } catch { videoFailed = true }
          release(); channel.destroy()
          if (destroyed) return
          if (videoFailed || desktop?.failed) options.onError("desktop_video_partial")
          options.onEnd(value)
        } })
      options.onStarted(reply.meeting)
      if (stopped) await controller.abort()
      else await controller.start()
    } catch (error) {
      desktop?.close("interrupted"); release(); channel.destroy()
      if (!destroyed) options.onError(stopped ? stopCode : error instanceof Error ? error.message : "contract_unavailable")
    }
  }
  return { start, markFrame() { desktop?.markFrame() },
    stop() { stopped = true; desktop?.close("stop"); return desktop && !receiving ? controller?.abort() : controller?.stop() },
    abort() { stopped = true; desktop?.close("interrupted"); return controller?.abort() },
    destroy() { destroyed = true; stopped = true; desktop?.close("interrupted"); release(); controller?.destroy(); if (!beginPending) channel.destroy() } }
}
