import { MeetingPcmEncoder, validateMeetingCredit, type MeetingBlock, type MeetingCredit } from "./meeting-continuous-pcm"
import { MEETING_PCM_WORKLET_JS } from "./meeting-pcm-worklet-generated"

export { mountMeetingAssistant } from "./meeting-assistant"
export { meetingChapters, linkMeetingQuotes, turnTime } from "./meeting-chapters"
export { openDesktopMeetingMedia } from "./desktop-meeting-media"
export { meetingLanguages } from "./meeting-language"

export type MeetingCaptureOptions = {
  meetingId: string; captureId: string; epoch: number; modelId: string; engine?: "system" | "meeting-external"; lang?: string;
  request: (message: Record<string, unknown>) => Promise<any>;
  onStart?: () => void; onStatus?: (status: any) => void; onStopped?: () => void;
  onError?: (code: string) => void; onEnd?: (status: any) => void;
  /** Start the selected desktop recording and return its dedicated mixed audio track. */
  acquireAudio?: () => Promise<MediaStream>;
  /** Owned audio environment seam; production uses the current browser APIs. */
  env?: any;
}

function b64(pcm: Uint8Array): string {
  let binary = ""; for (const byte of pcm) binary += String.fromCharCode(byte)
  return btoa(binary)
}
function timeout<T>(promise: Promise<T>, ms: number): Promise<T> {
  return new Promise((resolve, reject) => {
    const timer = setTimeout(() => reject(new Error("network_unknown")), Math.max(0, ms))
    promise.then(value => { clearTimeout(timer); resolve(value) }, error => { clearTimeout(timer); reject(error) })
  })
}

/** Same controller in the plugin and generated Summoner asset. Inference never closes this graph. */
export function createMeetingContinuousCapture(options: MeetingCaptureOptions) {
  const env = options.env ?? globalThis
  let stream: MediaStream | null = null, context: AudioContext | null = null
  let source: MediaStreamAudioSourceNode | null = null, mute: GainNode | null = null
  let processor: ScriptProcessorNode | null = null, worklet: AudioWorkletNode | null = null
  let workletUrl: string | null = null, encoder: MeetingPcmEncoder | null = null
  let backend: "audioworklet" | "scriptprocessor" | null = null
  let workletSealed = false, startConfirmed = false, cancelled = false
  let stopping = false, ended = false, silent = false, started = false
  let cursor = 0, rpc = 0, stopReason = "user_stop"
  let sealedResolve: (() => void) | null = null
  let stopPromise: Promise<void> | null = null
  let deadline: ReturnType<typeof setTimeout> | null = null, idle: ReturnType<typeof setTimeout> | null = null
  const inflight = new Map<number, Promise<void>>()
  const waitingCredits = new Map<number, MeetingCredit>()
  let grantedThrough = 0, acknowledgedBlocks = 0
  const stoppedTracks = new Set<MediaStreamTrack>()
  const identity = { queue_contract: 1, sessionId: options.captureId, capture_epoch: options.epoch }
  const request = (type: string, fields: Record<string, unknown> = {}) => {
    try { return Promise.resolve(options.request({ ...identity, ...fields, type, v: 1, id: `pcm-${options.captureId}-${++rpc}` })) }
    catch (error) { return Promise.reject(error) }
  }

  function matches(message: any): boolean {
    return message?.queue_contract === 1 && message.meeting_id === options.meetingId && message.capture_id === options.captureId && message.capture_epoch === options.epoch
  }
  function stopStream(s: MediaStream | null) { for (const track of s?.getTracks() ?? []) if (!stoppedTracks.has(track)) { stoppedTracks.add(track); try { track.stop() } catch { /* */ } } }
  function tracksStop() { stopStream(stream) }
  function closeGraph() {
    tracksStop()
    if (deadline) clearTimeout(deadline); if (idle) clearTimeout(idle)
    deadline = idle = null
    if (processor) { processor.onaudioprocess = null; try { processor.disconnect() } catch { /* */ } }
    if (worklet) { worklet.port.onmessage = null; try { worklet.disconnect() } catch { /* */ } }
    try { source?.disconnect(); mute?.disconnect() } catch { /* */ }
    const old = context; context = null
    if (old) { old.onstatechange = null; void old.close().catch(() => {}) }
    if (workletUrl) { try { env.URL.revokeObjectURL(workletUrl) } catch { /* */ }; workletUrl = null }
    processor = null; worklet = null; source = null; mute = null; encoder = null
  }
  function armIdle() {
    if (idle) clearTimeout(idle)
    if (!stopping) idle = setTimeout(() => { void stop("input_gap") }, 10000)
  }
  function credits(value: MeetingCredit[]) {
    if (!startConfirmed) return
    // A status can advertise server reservations before the corresponding
    // chunk replies have freed any of the eight local transport slots.
    for (const credit of value) {
      validateMeetingCredit(credit)
      if (credit.credit_id <= grantedThrough) continue
      const old = waitingCredits.get(credit.credit_id)
      if (old && old.max_frames !== credit.max_frames) throw new Error("queue_protocol_error")
      waitingCredits.set(credit.credit_id, credit)
      if (waitingCredits.size > 8) throw new Error("queue_protocol_error")
    }
    const ready: MeetingCredit[] = []
    while (grantedThrough < acknowledgedBlocks + 8) {
      const next = waitingCredits.get(grantedThrough + 1)
      if (!next) break
      waitingCredits.delete(++grantedThrough)
      ready.push(next)
    }
    if (!ready.length) return
    if (worklet) worklet.port.postMessage({ type: "credits", credits: ready })
    else encoder?.grant(ready)
  }
  function handleStatus(status: any) {
    if (!matches(status) || ended) return
    if (!["meeting.capture.status", "voice.stt.partial"].includes(status.type)) return
    if (!Array.isArray(status.credits) || status.credits.length > 8) { void abort(); return }
    try { credits(status.credits) } catch { void abort(); options.onError?.("queue_protocol_error"); return }
    options.onStatus?.(status)
    // retiring / cleanup_pending can win the race against the failed frame.
    if (status.phase === "finished" || status.phase === "failed" || status.phase === "retiring" || status.code === "cleanup_pending") {
      ended = true; stopping = true; closeGraph()
      if (!silent) options.onEnd?.(status)
    } else if (!status.input_open && started && !stopping && status.stop_reason) void stop(status.stop_reason)
  }
  function block(value: MeetingBlock) {
    cursor = Math.max(cursor, value.sample_offset + value.frame_count)
    if (inflight.size >= 8) { options.onError?.("queue_protocol_error"); void stop("transport_backpressure"); return }
    const pending = request("voice.stt.chunk", { credit_id: value.credit_id, sample_offset: value.sample_offset,
      frame_count: value.frame_count, data: b64(value.pcm) }).then(ack => {
      if (!matches(ack) || ack.type !== "meeting.capture.status" || ack.credit_id !== value.credit_id || ack.accepted_through !== value.sample_offset + value.frame_count) throw new Error("queue_protocol_error")
      inflight.delete(value.credit_id)
      acknowledgedBlocks++
      handleStatus(ack)
    }).catch(() => {
      if (ended || silent) return
      options.onError?.("network_unknown")
      if (!stopping) void stop("transport_backpressure")
    })
      .finally(() => inflight.delete(value.credit_id))
    inflight.set(value.credit_id, pending)
  }
  function startupFull() {
    tracksStop()
    stopReason = "startup_timeout"
    options.onStopped?.()
  }
  function sealed(end: number, reason: string) {
    workletSealed = true
    cursor = end; stopReason = reason
    sealedResolve?.(); sealedResolve = null
    if (!stopping) void stop(reason)
  }
  async function stop(reason = "user_stop"): Promise<void> {
    if (stopPromise || ended) return stopPromise ?? undefined
    stopping = true; stopReason = reason; tracksStop(); options.onStopped?.()
    if (deadline) clearTimeout(deadline); if (idle) clearTimeout(idle)
    stopPromise = (async () => {
      try {
        const startedAt = Date.now()
        if (!workletSealed && (worklet || encoder)) {
          await timeout(new Promise<void>(resolve => {
            sealedResolve = resolve
            if (worklet) worklet.port.postMessage({ type: "seal", reason })
            else encoder!.seal(reason)
          }), 2000)
        }
        closeGraph()
        await timeout(Promise.all([...inflight.values()]).then(() => {}), 2000 - (Date.now() - startedAt))
        if (ended) return
        const ack = await request("voice.stt.end", { final_sample_end: cursor, last_credit_id: Math.ceil(cursor / 640), stop_reason: stopReason })
        if (!matches(ack)) throw new Error("stale_capture")
        handleStatus(ack)
      } catch { closeGraph(); if (!silent && !ended) options.onError?.("network_unknown") }
    })()
    return stopPromise
  }
  async function abort() {
    if (ended) { closeGraph(); return }
    cancelled = true; stopping = true; stopReason = "user_stop"; tracksStop()
    // Cancel discards any local partial; it must not manufacture an end/drain.
    closeGraph()
    try { const ack = await request("voice.stt.abort"); if (!matches(ack)) throw new Error("stale_capture"); handleStatus(ack) }
    catch { if (!silent && !ended) options.onError?.("network_unknown") }
  }
  async function start() {
    if (started || stopping || ended) return
    const startupEnd = Date.now() + 30000
    try {
      const Ctx = env.AudioContext ?? env.webkitAudioContext
      context = new Ctx()
      if (context!.state === "suspended") await timeout(context!.resume(), startupEnd - Date.now())
      if (stopping || ended) { closeGraph(); return }
      mute = context!.createGain(); mute.gain.value = 0; mute.connect(context!.destination)
      if (typeof context!.audioWorklet?.addModule === "function" && env.AudioWorkletNode && env.Blob && env.URL?.createObjectURL) {
        try {
          workletUrl = env.URL.createObjectURL(new env.Blob([MEETING_PCM_WORKLET_JS], { type: "application/javascript" }))
          await timeout(context!.audioWorklet.addModule(workletUrl!), startupEnd - Date.now())
          if (stopping || ended) { closeGraph(); return }
          const node: AudioWorkletNode = new env.AudioWorkletNode(context, "cmspark-meeting-pcm-q1", { numberOfInputs: 1, numberOfOutputs: 1, channelCount: 1, channelCountMode: "explicit" })
          worklet = node
          await timeout(new Promise<void>(resolve => {
            node.port.onmessage = event => {
              const m = event.data
              if (m?.type === "ready") resolve()
              else if (m?.type === "block" && m.pcm instanceof Uint8Array) { armIdle(); block(m) }
              else if (m?.type === "startup_full") startupFull()
              else if (m?.type === "sealed") sealed(m.end, m.reason)
            }
            node.port.postMessage({ type: "init", credits: [] })
          }), startupEnd - Date.now())
          backend = "audioworklet"
        } catch {
          if (worklet) { worklet.port.onmessage = null; worklet.disconnect(); worklet = null }
          if (workletUrl) { env.URL.revokeObjectURL(workletUrl); workletUrl = null }
        }
      }
      if (stopping || ended) { closeGraph(); return }
      if (!worklet) {
        encoder = new MeetingPcmEncoder(block, sealed, startupFull)
        processor = context!.createScriptProcessor(1024, 1, 1)
        let nextInputFrame: number | null = null
        processor.onaudioprocess = event => {
          if (stopping) return
          const input = event.inputBuffer.getChannelData(0), rate = context!.sampleRate
          // playbackTime describes output scheduling, not an input sample cursor.
          // A real input cursor (worklet currentFrame, or a test double) uses the
          // same hole rule: shorter than one second is silence, not the end.
          const frame = (event as { currentFrame?: number }).currentFrame
          if (typeof frame === "number" && Number.isFinite(frame)) {
            if (nextInputFrame !== null && frame !== nextInputFrame) {
              const gap = frame - nextInputFrame
              if (!(gap > 0) || gap >= rate) { void stop("input_gap"); return }
              encoder!.push(new Float32Array(gap), rate)
              if (encoder!.closed) return
            }
            nextInputFrame = frame + input.length
          }
          armIdle(); encoder!.push(input, rate)
        }
        backend = "scriptprocessor"
      }
      // Build the graph before opening the device. Module compilation, the port
      // handshake and AudioContext.resume cannot consume the first syllable.
      const input = options.acquireAudio ? options.acquireAudio() :
        env.navigator.mediaDevices.getUserMedia({ audio: { channelCount: 1, echoCancellation: true, noiseSuppression: true } })
      const gum = input.then((s: MediaStream) => {
        if (stopping || ended) stopStream(s)
        return s
      })
      stream = await timeout(gum, startupEnd - Date.now())
      if (stopping || ended) { closeGraph(); return }
      source = context!.createMediaStreamSource(stream!)
      const receiver = worklet ?? processor!
      source.connect(receiver); receiver.connect(mute!)
      for (const track of stream!.getTracks()) {
        track.onended = () => { if (!stopping) void stop("permission_revoked") }
        track.onmute = () => { if (!stopping) void stop("input_gap") }
      }
      context!.onstatechange = () => { if (!stopping && context?.state === "suspended") void stop("suspended") }
      const ack = await timeout(request("voice.stt.start", { format: "pcm_s16le", sampleRate: 16000, channels: 1,
        ...(options.engine === "meeting-external" ? {} : { modelId: options.modelId }), ...(options.engine ? { engine: options.engine } : {}), ...(options.engine === "meeting-external" ? {} : { privacy_ack_v2: true }), lang: options.lang ?? "zh" }), startupEnd - Date.now())
      if (!matches(ack) || ack.type !== "voice.stt.partial" || ack.status !== "receiving" || !Array.isArray(ack.credits)) throw new Error("stale_capture")
      if (cancelled || ended || silent) return

      startConfirmed = true
      credits(ack.credits)
      if (stopping || ended) return
      started = true; armIdle(); deadline = setTimeout(() => { void stop("hard_limit") }, Math.max(0, 10800000))
      if (!silent) { if (stopReason !== "startup_timeout") options.onStart?.(); options.onStatus?.(ack) }
    } catch (error) {
      if (silent || ended) return
      stopping = true; closeGraph()
      const code = error instanceof Error && error.name === "NotAllowedError" ? "permission_denied" : "startup_timeout"
      options.onError?.(code)
      if (!cancelled) await abort()
    }
  }
  return { start, stop, abort, handleStatus, get backend() { return backend },
    destroy() { silent = true; void abort() }, get admittedEnd() { return cursor } }
}

export { meetingSourceRangeLabel, meetingCaptureErrorMessage, meetingCaptureStopLabel } from "./meeting-continuous-pcm"
