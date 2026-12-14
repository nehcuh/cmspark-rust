import test from "node:test"
import assert from "node:assert/strict"
import { createDesktopMeetingInput, chooseDesktopMeetingInput } from "../src/sidepanel/voice/meeting-desktop-input"
import { createPanelMeetingCapture } from "../src/sidepanel/voice/meeting-panel-continuous"
import { DesktopMeetingCaptureError, desktopMeetingFailureCode, type DesktopMeetingMedia } from "../src/sidepanel/voice/desktop-meeting-media"
import type { ScreenRecording } from "../src/sidepanel/voice/workbench-recording-store"

function deferred<T>() {
  let resolve!: (value: T) => void
  const promise = new Promise<T>(done => { resolve = done })
  return { promise, resolve }
}

function selection() {
  const lifetime = new AbortController()
  const flush = deferred<ScreenRecording>()
  const ready = deferred<() => void>()
  const audio = new EventTarget() as MediaStream
  const messages: string[] = [], meetingIds: string[] = [], stops: string[] = []
  let interruptions = 0
  const media: DesktopMeetingMedia = {
    surface: "monitor", audioSource: "shared+microphone", audio, signal: lifetime.signal,
    startRecording(id, started) { meetingIds.push(id); ready.resolve(started); return flush.promise },
    close(reason = "stop") { stops.push(reason); lifetime.abort(reason) },
  }
  const input = createDesktopMeetingInput("meeting-880", async () => media, message => messages.push(message), () => interruptions++)
  return { input, audio, ready, flush, stops, meetingIds, messages, lifetime, interruptions: () => interruptions }
}

const row: ScreenRecording = { id: "video-880", mime: "video/webm", bytes: 256, chunks: 1, started: 100,
  elapsedMs: 60, state: "complete", detail: "已保存" }

test("the meeting waits for recorder admission, gives ASR the selected mix and waits for the WebM commit", async () => {
  const s = selection()
  await s.input.select()
  let ready = false
  const input = s.input.acquireAudio().then(stream => { ready = true; return stream })
  const start = await s.ready.promise
  assert.equal(ready, false)
  assert.deepEqual(s.meetingIds, ["meeting-880"])
  start()
  assert.equal(await input, s.audio)
  const closed = s.input.close("stop")
  assert.deepEqual(s.stops, ["stop"])
  assert.equal(s.interruptions(), 0)
  assert.deepEqual(s.messages, [])
  s.flush.resolve(row)
  await closed
  assert.equal(s.input.failed, false)
  assert.match(s.messages.join(""), /视频已保存/)
})

test("source loss immediately signals capture and the final partial video cannot produce a success receipt", async () => {
  const s = selection()
  await s.input.select()
  const input = s.input.acquireAudio()
  const start = await s.ready.promise
  start()
  await input
  s.lifetime.abort("共享来源已断开")
  assert.equal(s.interruptions(), 1)
  const closed = s.input.close("interrupted")
  s.flush.resolve({ ...row, state: "partial", detail: "共享来源已断开" })
  await closed
  assert.match(s.messages.join(""), /未完整保存/)
  assert.equal(s.input.failed, true)
})

test("cancelling the panel before the source-selection click rejects promptly and the stale button cannot open a picker", async () => {
  const lifetime = new AbortController()
  let click!: () => void
  const selection = chooseDesktopMeetingInput(lifetime.signal, true, "monitor", choose => { click = choose })
  lifetime.abort()
  assert.match(await selection.then(() => "unexpected success", error => error.message), /capture_cancelled/)
  click()
})

test("panel sends to its confirmed meeting ASR only after selection and finishes only after the video is saved", async () => {
  const restore: Array<() => void> = []
  function replace(target: object, name: string, value: unknown) {
    const descriptor = Object.getOwnPropertyDescriptor(target, name)
    Object.defineProperty(target, name, { value, configurable: true })
    restore.push(() => { if (descriptor) Object.defineProperty(target, name, descriptor); else Reflect.deleteProperty(target, name) })
  }
  const listeners = new Set<(reply: any) => void>()
  const frames: any[] = []
  const meeting = { id: "desktop-test", capture_epoch: 0 }
  let identity: Record<string, unknown> = {}
  const terminal = deferred<void>()
  function replyTo(frame: any) {
    switch (frame.type) {
      case "system.ping": return { type: "system.pong", meeting_pcm_contract: 1 }
      case "meeting.get": return { type: "meeting.get_result", meeting }
      case "meeting.start":
        identity = { capture_id: frame.capture_id, meeting_id: meeting.id, queue_contract: 1, capture_epoch: 1 }
        return { type: "meeting.started", meeting, continuous_capture: identity }
      case "voice.stt.start": return { ...identity, type: "voice.stt.partial", status: "receiving", credits: [], input_open: true }
      case "voice.stt.end":
        terminal.resolve()
        return { ...identity, type: "meeting.capture.status", phase: "finished", credits: [], completion: { outcome: "complete" } }
      default: throw new Error(String(frame.type))
    }
  }
  replace(globalThis, "chrome", { runtime: {
    onMessage: { addListener: (fn: (m: unknown) => void) => listeners.add(fn), removeListener: (fn: (m: unknown) => void) => listeners.delete(fn) },
    sendMessage(frame: any, receipt: (r: object) => void) {
      frames.push(frame); receipt({ ok: true })
      queueMicrotask(() => { const reply = { ...replyTo(frame), id: frame.id }; listeners.forEach(fn => fn(reply)) })
    },
  } })
  replace(navigator, "locks", { request: async (_name: string, _options: object, own: (lock: object) => Promise<void>) => own({}) })
  const lifetime = new AbortController(), video = deferred<ScreenRecording>()
  const offered = deferred<void>(), selected = deferred<DesktopMeetingMedia>(), finished = deferred<void>()
  const track = { stop() {} }, audio = { getTracks: () => [track] } as unknown as MediaStream
  const node = () => ({ connect() {}, disconnect() {} })
  class Context {
    state = "running"; destination = {}; sampleRate = 16000
    createGain() { return { ...node(), gain: { value: 1 } } }
    createMediaStreamSource(s: MediaStream) { assert.equal(s, audio); return node() }
    createScriptProcessor() { return node() }
    async close() { this.state = "closed" }
  }
  const messages: string[] = [], errors: string[] = []
  const actor = createPanelMeetingCapture({ meetingId: meeting.id, modelId: "", liveAsr: "confirmed-endpoint",
    env: { AudioContext: Context, navigator: { mediaDevices: { getUserMedia() { throw new Error("second microphone") } } } },
    desktop: { select: () => { offered.resolve(); return selected.promise }, report: m => messages.push(m) },
    onStarted() {}, onStart() {}, onStopped() {}, onStatus() {}, onError: error => errors.push(error), onEnd: () => finished.resolve(),
  })
  try {
    const starting = actor.start()
    await offered.promise
    assert.deepEqual(frames.map(f => f.type), ["system.ping", "meeting.get"])
    selected.resolve({ surface: "window", audioSource: "shared+microphone", audio, signal: lifetime.signal, startRecording(id, began) { assert.equal(id, meeting.id); began(); return video.promise },
      close(reason) { lifetime.abort(reason) } })
    await starting
    assert.deepEqual(frames.slice(2).map(f => f.type), ["meeting.start", "voice.stt.start"])
    assert.equal(frames[2].live_asr, "confirmed-endpoint")
    assert.equal(frames[2].privacy_ack_meeting_asr_v1, true)
    assert.equal(frames[3].engine, "meeting-external")
    let ended = false
    void finished.promise.then(() => { ended = true })
    await actor.stop()
    await terminal.promise
    assert.equal(ended, false)
    assert.equal(lifetime.signal.reason, "stop")
    video.resolve({ ...row, meetingId: meeting.id })
    await finished.promise
    assert.equal(ended, true)
    assert.deepEqual(errors, [])
    assert.match(messages.join(""), /视频已保存/)
  } finally { actor.destroy(); restore.reverse().forEach(reset => reset()) }
})

/** Minimal real openDesktopMeetingMedia environment for the chooser fallback wiring. */
function chooserFixture(restore: Array<() => void>, options: { shared?: boolean } = {}) {
  function patch(object: object, name: string, value: unknown) {
    const descriptor = Object.getOwnPropertyDescriptor(object, name)
    Object.defineProperty(object, name, { configurable: true, value })
    restore.push(() => { if (descriptor) Object.defineProperty(object, name, descriptor); else Reflect.deleteProperty(object, name) })
  }
  class Track extends EventTarget {
    readyState = "live"
    constructor(readonly kind: "audio" | "video") { super() }
    getSettings() { return { displaySurface: "monitor" } }
    clone() { return new Track(this.kind) }
    stop() { this.readyState = "ended" }
  }
  class Stream {
    constructor(private readonly tracks: Track[]) {}
    getTracks() { return this.tracks }
    getVideoTracks() { return this.tracks.filter(t => t.kind === "video") }
    getAudioTracks() { return this.tracks.filter(t => t.kind === "audio") }
  }
  const video = new Track("video"), shared = new Track("audio"), mic = new Track("audio"), mixed = new Track("audio")
  const display = new Stream(options.shared === false ? [video] : [video, shared])
  let micOpens = 0
  patch(navigator, "mediaDevices", {
    async getDisplayMedia() { return display },
    async getUserMedia() { micOpens++; return new Stream([mic]) },
  })
  patch(navigator, "locks", { request: (_key: string, _opts: any, run: Function) => run({}) })
  patch(globalThis, "MediaStream", Stream)
  const destination = { stream: new Stream([mixed]) }
  class Context {
    state = "running"
    async close() {}
    createMediaStreamDestination() { return destination }
    createGain() { return { gain: { value: 0 }, connect() {} } }
    createMediaStreamSource() { return { connect() {} } }
  }
  patch(globalThis, "AudioContext", Context)
  class Recorder { static isTypeSupported = () => true }
  patch(globalThis, "MediaRecorder", Recorder)
  return { video, mic, micOpens: () => micOpens }
}

const flush = () => new Promise(resolve => setTimeout(resolve, 0))

test("the mic-only fallback is offered only after the picker click and opens the mic only after the explicit answer", async () => {
  const restore: Array<() => void> = []
  try {
    const h = chooserFixture(restore, { shared: false })
    const lifetime = new AbortController()
    let click!: () => void
    let answer!: (accepted: boolean) => void
    let offers = 0
    const selection = chooseDesktopMeetingInput(lifetime.signal, true, "monitor", choose => { click = choose },
      callback => { offers++; answer = callback })
    assert.equal(offers, 0, "no fallback offer before the selection click")
    click()
    await flush()
    assert.equal(offers, 1, "no shared audio offers the explicit choice")
    assert.equal(h.micOpens(), 0, "no getUserMedia before a real answer")
    answer(true)
    const media = await selection
    assert.equal(media.audioSource, "microphone")
    assert.equal(h.micOpens(), 1, "exactly one microphone open")
    media.close()
    assert.equal(h.video.readyState, "ended")
  } finally { restore.reverse().forEach(reset => reset()) }
})

test("declining the offered fallback rejects as cancel so the panel returns to idle for re-selection", async () => {
  const restore: Array<() => void> = []
  try {
    const h = chooserFixture(restore, { shared: false })
    const lifetime = new AbortController()
    let click!: () => void
    let answer!: (accepted: boolean) => void
    const selection = chooseDesktopMeetingInput(lifetime.signal, true, "monitor", choose => { click = choose },
      callback => { answer = callback })
    click()
    await flush()
    answer(false)
    const error = await selection.then(() => assert.fail("expected rejection"), reason => reason)
    assert.equal(desktopMeetingFailureCode(error), "capture_cancelled")
    assert.equal(h.micOpens(), 0)
    assert.equal(h.video.readyState, "ended")
  } finally { restore.reverse().forEach(reset => reset()) }
})

test("cancelling while the fallback is offered rejects promptly and a stale answer cannot open the mic", async () => {
  const restore: Array<() => void> = []
  try {
    const h = chooserFixture(restore, { shared: false })
    const lifetime = new AbortController()
    let click!: () => void
    let answer!: (accepted: boolean) => void
    const selection = chooseDesktopMeetingInput(lifetime.signal, true, "monitor", choose => { click = choose },
      callback => { answer = callback })
    click()
    await flush()
    lifetime.abort()
    const reason = await selection.then(() => assert.fail("expected rejection"), error => error)
    assert.match(reason.message, /capture_cancelled/)
    answer(true)
    await flush()
    assert.equal(h.micOpens(), 0, "a stale late answer stays inert")
    assert.equal(h.video.readyState, "ended")
  } finally { restore.reverse().forEach(reset => reset()) }
})

test("shared audio never offers the mic-only fallback through the chooser", async () => {
  const restore: Array<() => void> = []
  try {
    const h = chooserFixture(restore, { shared: true })
    const lifetime = new AbortController()
    let click!: () => void
    let offers = 0
    const selection = chooseDesktopMeetingInput(lifetime.signal, true, "monitor", choose => { click = choose },
      () => { offers++ })
    click()
    const media = await selection
    assert.equal(offers, 0)
    assert.equal(media.audioSource, "shared+microphone")
    assert.equal(h.micOpens(), 1)
    media.close()
  } finally { restore.reverse().forEach(reset => reset()) }
})

/** Drive the real panel actor up to a failing desktop selection and collect the onError code. */
async function panelSelectionError(selectError: unknown, desktop_video_allowed?: boolean, desktop_video_supported?: boolean) {
  const restore: Array<() => void> = []
  function replace(target: object, name: string, value: unknown) {
    const descriptor = Object.getOwnPropertyDescriptor(target, name)
    Object.defineProperty(target, name, { value, configurable: true })
    restore.push(() => { if (descriptor) Object.defineProperty(target, name, descriptor); else Reflect.deleteProperty(target, name) })
  }
  const listeners = new Set<(reply: any) => void>()
  const meeting = { id: "desktop-error", capture_epoch: 0, desktop_video_allowed, desktop_video_supported }
  function replyTo(frame: any) {
    switch (frame.type) {
      case "system.ping": return { type: "system.pong", meeting_pcm_contract: 1 }
      case "meeting.get": return { type: "meeting.get_result", meeting }
      default: throw new Error(String(frame.type))
    }
  }
  replace(globalThis, "chrome", { runtime: {
    onMessage: { addListener: (fn: (m: unknown) => void) => listeners.add(fn), removeListener: (fn: (m: unknown) => void) => listeners.delete(fn) },
    sendMessage(frame: any, receipt: (r: object) => void) {
      receipt({ ok: true })
      queueMicrotask(() => { const reply = { ...replyTo(frame), id: frame.id }; listeners.forEach(fn => fn(reply)) })
    },
  } })
  replace(navigator, "locks", { request: async (_name: string, _options: object, own: (lock: object) => Promise<void>) => own({}) })
  const errors: string[] = []
  let selections = 0
  const actor = createPanelMeetingCapture({ meetingId: meeting.id, modelId: "", liveAsr: "local",
    desktop: { select: () => { selections++; return Promise.reject(selectError) }, report() {} },
    onStarted() {}, onStart() {}, onStopped() {}, onStatus() {}, onError: code => errors.push(code), onEnd() {},
  })
  try {
    await actor.start()
    // Stop and destroy must remain reachable after any selection failure (no hang, no throw).
    await actor.stop()
    assert.equal(selections, desktop_video_allowed === false || desktop_video_supported === false ? 0 : 1)
    return errors
  } finally { actor.destroy(); restore.reverse().forEach(reset => reset()) }
}

test("desktop recording needs an explicit host grant before opening the picker", async () => {
  assert.deepEqual(await panelSelectionError(new Error("unexpected picker"), false), ["desktop_permission_denied"])
  assert.deepEqual(await panelSelectionError(new Error("unexpected picker"), false, false), ["desktop_recording_unsupported"])
})

test("panel keeps every typed selection cause instead of one generic desktop_selection_failed", async () => {
  assert.deepEqual(await panelSelectionError(new DesktopMeetingCaptureError("denied", "未获权限")), ["desktop_permission_denied"])
  assert.deepEqual(await panelSelectionError(new DesktopMeetingCaptureError("no_shared_audio", "没有共享声音")), ["desktop_no_shared_audio"])
  assert.deepEqual(await panelSelectionError(new DesktopMeetingCaptureError("no_media", "未取得麦克风音轨")), ["desktop_no_media"])
  assert.deepEqual(await panelSelectionError(new DesktopMeetingCaptureError("source_lost", "已断开")), ["desktop_source_lost"])
  assert.deepEqual(await panelSelectionError(new DesktopMeetingCaptureError("cancel", "已取消")), ["capture_cancelled"])
  assert.deepEqual(await panelSelectionError(new Error("capture_cancelled")), ["capture_cancelled"])
  assert.deepEqual(await panelSelectionError(new Error("未知失败")), ["desktop_selection_failed"])
})

test("workbench mic meeting passes save_recording:true when saveRecording is enabled and omits it for transcribe", async () => {
  const sendAndCaptureStartFrame = async (saveRecording?: boolean) => {
    const restore: Array<() => void> = []
    const replace = (obj: any, key: string, value: unknown) => {
      const had = Object.prototype.hasOwnProperty.call(obj, key), prev = obj[key]
      Object.defineProperty(obj, key, { value, configurable: true, writable: true })
      restore.push(() => { if (had) Object.defineProperty(obj, key, { value: prev, configurable: true, writable: true }); else delete obj[key] })
    }
    const listeners = new Set<(m: unknown) => void>()
    let startFrame: any = null
    replace(globalThis, "chrome", { runtime: {
      onMessage: { addListener: (fn: (m: unknown) => void) => listeners.add(fn), removeListener: (fn: (m: unknown) => void) => listeners.delete(fn) },
      sendMessage(frame: any, receipt: (r: object) => void) {
        receipt({ ok: true })
        queueMicrotask(() => {
          let reply: any
          if (frame.type === "system.ping") reply = { type: "system.pong", meeting_pcm_contract: 1 }
          else if (frame.type === "meeting.get") reply = { type: "meeting.get_result", meeting: { id: "m_save_rec", capture_epoch: 0 } }
          else if (frame.type === "meeting.start") {
            startFrame = frame
            reply = { type: "meeting.error", code: "test_stop_after_start" }
          }
          listeners.forEach(fn => fn({ ...reply, id: frame.id }))
        })
      },
    } })
    replace(navigator, "locks", { request: async (_name: string, _options: object, own: (lock: object) => Promise<void>) => own({}) })
    const actor = createPanelMeetingCapture({
      meetingId: "m_save_rec", modelId: "", liveAsr: "local", saveRecording,
      onStarted() {}, onStart() {}, onStopped() {}, onStatus() {}, onError() {}, onEnd() {},
    })
    try { await actor.start() } finally { actor.destroy(); restore.reverse().forEach(reset => reset()) }
    return startFrame
  }
  const micMeetingStart = await sendAndCaptureStartFrame(true)
  assert.equal(micMeetingStart?.save_recording, true)
  const transcribeStart = await sendAndCaptureStartFrame(false)
  assert.equal("save_recording" in (transcribeStart || {}), false)
})

test("a changed on-device meeting grant aborts before microphone acquisition", async () => {
  const prior = Object.getOwnPropertyDescriptor(globalThis, "chrome")
  const locks = Object.getOwnPropertyDescriptor(navigator, "locks")
  const listeners = new Set<(m: unknown) => void>()
  let aborts = 0, opened = 0
  Object.defineProperty(globalThis, "chrome", { configurable: true, value: { runtime: {
    onMessage: { addListener: (f: (m: unknown) => void) => listeners.add(f), removeListener: (f: (m: unknown) => void) => listeners.delete(f) },
    sendMessage(frame: any, cb: (r: object) => void) {
      cb({ ok: true })
      queueMicrotask(() => {
        const meeting = { id: "solo", capture_epoch: 0 }
        const reply = frame.type === "system.ping" ? { type: "system.pong", meeting_pcm_contract: 1 }
          : frame.type === "meeting.get" ? { type: "meeting.get_result", meeting }
          : frame.type === "meeting.start" ? { type: "meeting.started", meeting, meetingOnDevice: false,
            continuous_capture: { capture_id: frame.capture_id, meeting_id: "solo", queue_contract: 1, capture_epoch: 1 } }
          : { type: "meeting.capture.status" }
        if (frame.type === "voice.stt.abort") aborts++
        listeners.forEach(f => f({ ...reply, id: frame.id }))
      })
    },
  } } })
  Object.defineProperty(navigator, "locks", { configurable: true, value: {
    request: async (_: string, _options: object, fn: (lock: object) => Promise<void>) => fn({}),
  } })
  let error = ""
  const actor = createPanelMeetingCapture({ meetingId: "solo", modelId: "medium", liveAsr: "local", meetingOnDevice: true,
    env: { navigator: { mediaDevices: { getUserMedia() { opened++; throw Error("unexpected device") } } } },
    onStarted() {}, onStart() {}, onStopped() {}, onStatus() {}, onEnd() {}, onError(code) { error = code },
  })
  try {
    await actor.start()
    assert.equal(error, "stale_capture")
    assert.equal(aborts, 1)
    assert.equal(opened, 0)
  } finally {
    actor.destroy()
    if (locks) Object.defineProperty(navigator, "locks", locks); else Reflect.deleteProperty(navigator, "locks")
    if (prior) Object.defineProperty(globalThis, "chrome", prior); else Reflect.deleteProperty(globalThis, "chrome")
  }
})
