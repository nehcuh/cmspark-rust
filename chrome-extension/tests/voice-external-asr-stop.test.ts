/**
 * Actual external listen timer: one candidate that reaches both caps shows both reasons.
 */
import test from "node:test"
import assert from "node:assert/strict"
import fs from "node:fs"
import path from "node:path"
import vm from "node:vm"
import ts from "typescript"
import { externalStopNotice } from "../src/sidepanel/voice/external-asr-ui"

test("a candidate chunk that crosses duration and size names both limits and the kept prefix", () => {
  const notice = externalStopNotice({
    committedWavBytes: 44,
    candidatePcmBytes: 100000,
    maxDurationMs: 1000,
    maxBytes: 32100,
  })
  assert.match(notice, /已到录音时长上限/)
  assert.match(notice, /已到文件大小上限/)
  assert.match(notice, /正在转写已录的这一段/)
})

/**
 * `tones` gives the fake microphone a decoder, so ending a recording yields a
 * real WAV and the upload reaches the waiting state instead of "nothing heard".
 */
function harness(permissions?: { query: () => Promise<{ state: string }> }, tones = false) {
  const root = path.resolve(process.cwd(), "src/sidepanel")
  const at = (relative: string) => path.resolve(root, relative)
  const modules = new Map<string, any>()
  const timers: Array<{ fn: () => void; ms: number }> = []
  const browserLanguages: string[] = []
  const sent: Array<{ type: string; [key: string]: unknown }> = []
  const listeners = new Set<(message: any) => void>()
  let microphoneOpens = 0
  let microphoneStops = 0
  let composerState: any
  const slots = new Map<string, { cells: any[]; effects: any[] }>()
  let frame: { cells: any[]; effects: any[] } | undefined
  let cursor = 0
  let effectCursor = 0
  const effectQueue: Array<() => void> = []
  const flushEffects = () => { while (effectQueue.length) effectQueue.shift()!() }
  const react: any = {
    useState: (initial: any) => {
      const owned = frame!, index = cursor++
      if (!(index in owned.cells)) owned.cells[index] = typeof initial === "function" ? initial() : initial
      return [owned.cells[index], (value: any) => { owned.cells[index] = typeof value === "function" ? value(owned.cells[index]) : value }]
    },
    useRef: (initial: any) => {
      const owned = frame!, index = cursor++
      if (!(index in owned.cells)) owned.cells[index] = { current: initial }
      return owned.cells[index]
    },
    useCallback: (fn: any, deps: any[]) => react.useMemo(() => fn, deps),
    useMemo: (fn: any, deps: any[]) => {
      const owned = frame!, index = cursor++, old = owned.cells[index]
      if (!old || deps.length !== old.deps.length || deps.some((value: any, i: number) => value !== old.deps[i])) owned.cells[index] = { deps, value: fn() }
      return owned.cells[index].value
    },
    useEffect: (effect: () => any, deps: any[]) => {
      const owned = frame!, index = effectCursor++, old = owned.effects[index]
      if (!old || !deps || deps.length !== old.deps.length || deps.some((value: any, i: number) => value !== old.deps[i])) {
        const next = { deps: deps ?? [], cleanup: undefined as any }
        owned.effects[index] = next
        effectQueue.push(() => { old?.cleanup?.(); next.cleanup = effect() })
      }
    },
  }
  const runtime = { jsx: (type: any, props: any) => ({ type, props }), jsxs: (type: any, props: any) => ({ type, props }), Fragment: "fragment" }
  function load(filename: string): any {
    filename = path.resolve(filename)
    if (modules.has(filename)) return modules.get(filename)
    const output: any = {}
    modules.set(filename, output)
    const code = ts.transpileModule(fs.readFileSync(filename, "utf8"), {
      compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.CommonJS, jsx: ts.JsxEmit.ReactJSX },
    }).outputText
    const loadDependency = (id: string) => {
      if (id === "react") return react
      if (id === "react/jsx-runtime") return runtime
      if (id === "../store/agentStore") return { useAgentStore: () => ({ state: composerState, dispatch() {} }) }
      assert.ok(id.startsWith("."), `unexpected nonlocal dependency ${id}`)
      const target = path.resolve(path.dirname(filename), id)
      const actual = [target + ".ts", target + ".tsx", target + "/index.ts", target + "/index.tsx"].find(file => fs.existsSync(file))
      assert.ok(actual, `missing dependency ${id}`)
      return load(actual!)
    }
    vm.runInNewContext(code, {
      exports: output, require: loadDependency,
      SpeechRecognition: class {
        lang = ""
        start() { browserLanguages.push(this.lang) }
        abort() {}
      },
      chrome: {
        storage: { local: {
          get(key: string, cb?: (result: Record<string, unknown>) => void) {
            const result = key === "voice_privacy_ack_external_v1" ? { [key]: true } : {}
            if (typeof cb === "function") cb(result)
            return Promise.resolve(result)
          },
          set() {},
        } },
        runtime: { sendMessage(msg: { type: string }) { sent.push(msg) }, onMessage: { addListener(fn: (message: any) => void) { listeners.add(fn) }, removeListener(fn: (message: any) => void) { listeners.delete(fn) } } },
      },
      navigator: {
        permissions,
        mediaDevices: {
          getUserMedia: async () => { microphoneOpens++; return { getTracks: () => [{ stop() { microphoneStops++ } }] } },
        },
        userAgent: "test",
      },
      MediaRecorder: Object.assign(function MediaRecorder(this: { state: string; onstop?: () => void; ondataavailable?: (ev: { data: Blob }) => void }) {
        this.state = "inactive"
      }, {
        prototype: {
          start(this: { state: string }) { this.state = "recording" },
          stop(this: { state: string; onstop?: () => void; ondataavailable?: (ev: { data: Blob }) => void }) {
            this.state = "inactive"
            if (tones) this.ondataavailable?.({ data: new Blob([new Uint8Array(3200)]) })
            this.onstop?.()
          },
        },
        isTypeSupported: () => false,
      }),
      AudioContext: tones ? class {
        createMediaStreamSource() { return { connect() {} } }
        createAnalyser() { return { fftSize: 256, frequencyBinCount: 128, getByteTimeDomainData() {} } }
        decodeAudioData() {
          return Promise.resolve({
            numberOfChannels: 1, length: 1600, sampleRate: 16000,
            getChannelData: () => new Float32Array(1600).fill(0.2),
          })
        }
        close() { return Promise.resolve() }
      } : undefined,
      requestAnimationFrame: () => 1, cancelAnimationFrame() {},
      // The hook hands the committed text to the composer from a microtask.
      // A vm context has none of its own.
      queueMicrotask: (fn: () => void) => queueMicrotask(fn),
      window: {},
      document: { querySelector: () => null },
      URL, URLSearchParams, AbortController, TextEncoder, TextDecoder, Blob,
      setTimeout: (fn: () => void, ms: number) => { timers.push({ fn, ms }); return timers.length },
      clearTimeout() {},
      setInterval: () => 1,
      clearInterval() {},
      console,
    }, { timeout: 5000, filename })
    return output
  }
  const hook = load(at("hooks/useVoiceInput.ts"))
  function renderHook(key: string, run: () => any) {
    if (!slots.has(key)) slots.set(key, { cells: [], effects: [] })
    frame = slots.get(key); cursor = 0; effectCursor = 0
    const api = run()
    frame = undefined
    flushEffects()
    return api
  }
  function renderComposer(state: any) {
    composerState = state
    return renderHook("composer", () => load(at("hooks/useComposerVoice.ts")).useComposerVoice({ textRef: { current: "" } }))
  }
  return {
    microphoneStops: () => microphoneStops,
    render: (props: any) => renderHook("voice", () => hook.useVoiceInput(props)), renderComposer, timers, sent, browserLanguages, microphoneOpens: () => microphoneOpens,
    /** Deliver a Companion message the way the runtime listener would. */
    emit: (message: any) => listeners.forEach(fn => fn(message)),
  }
}

/** Let capture, decode and the storage read finish before the next step. */
async function settle() {
  for (let i = 0; i < 8; i += 1) await new Promise((resolve) => setTimeout(resolve, 0))
}

const externalDestination = {
  keyConfigured: true, style: "openai", model: "asr", normalizedUrl: "https://first.example/v1/audio/transcriptions",
}

/** Composer state with one dictation engine selected and Companion connected. */
const composerWith = (engine: string) => ({
  connectionState: "connected",
  voiceModel: { sttEngine: engine, external: { ...externalDestination } },
})

test("the composer refreshes the external recipient once on connect and on reconnect with a cached voice model", () => {
  for (const identity of [undefined, "a".repeat(64)]) {
    const ui = harness()
    const count = () => ui.sent.filter(msg => msg.type === "voice.model.get_state").length
    const voiceModel = { sttEngine: "external", external: { targetIdentity: identity } }
    ui.renderComposer({ connectionState: "disconnected", voiceModel })
    assert.equal(count(), 0)
    ui.renderComposer({ connectionState: "connected", voiceModel })
    assert.equal(count(), 1)
    ui.renderComposer({ connectionState: "connected", voiceModel: { ...voiceModel } })
    assert.equal(count(), 1, "a state receipt must not retrigger its own request")
    ui.renderComposer({ connectionState: "disconnected", voiceModel })
    ui.renderComposer({ connectionState: "connected", voiceModel })
    assert.equal(count(), 2, "cached state belongs to the previous process")
    ui.renderComposer({ connectionState: "connected", voiceModel: { ...voiceModel, external: { targetIdentity: identity && "b".repeat(64) } } })
    assert.equal(count(), 2)
  }
})

test("chat hook starts browser recognition in the selected locale and defaults older profiles to Mandarin", () => {
  for (const language of [undefined, "en-US"]) {
    const ui = harness()
    const api = ui.render({ getBaseText: () => "", onDraft() {}, allowStart: true, enabled: true, privacyAck: true, language })
    api.toggle()
    assert.deepEqual(ui.browserLanguages, [language ?? "zh-CN"])
  }
})

test("the listen timer shows both limit sentences when the stop reaches both caps", async () => {
  const ui = harness()
  const props = {
    getBaseText: () => "",
    onDraft: () => {},
    allowStart: true,
    enabled: true,
    companionConnected: true,
    sttEngine: "external",
    externalState: { keyConfigured: true, normalizedUrl: "https://asr.example/v1/audio/transcriptions", style: "openai", model: "asr" },
    externalMaxDurationMs: 1000,
    externalMaxBytes: 32044,
    privacyAckV2: true,
    onNeedPrivacyAck: () => {},
  }
  let api = ui.render(props)
  api.toggle()
  for (let i = 0; i < 30 && ui.microphoneOpens() === 0; i += 1) await Promise.resolve()
  await new Promise((resolve) => setTimeout(resolve, 0))
  const timer = ui.timers.find((item) => item.ms === 1000)
  assert.ok(timer, "external stop timer is armed at the duration cap")
  timer!.fn()
  api = ui.render(props)
  assert.match(api.banner ?? "", /已到录音时长上限/)
  assert.match(api.banner ?? "", /已到文件大小上限/)
  assert.match(api.banner ?? "", /正在转写已录的这一段/)
})

test("a target change while microphone permission is pending blocks capture with new and older Companions", async () => {
  for (const hasIdentity of [false, true]) {
    let grant!: (status: { state: string }) => void
    const ui = harness({ query: () => new Promise(resolve => { grant = resolve }) })
    const external = {
      keyConfigured: true, style: "openai", model: "asr", normalizedUrl: "https://first.example/v1/audio/transcriptions",
      ...(hasIdentity ? { targetIdentity: "a".repeat(64) } : {}),
    }
    const props = { enabled: true, allowStart: true, sttEngine: "external", companionConnected: true, externalState: external }
    ui.render(props).toggle()
    const changed = { ...props, externalState: { ...external, ...(hasIdentity
      ? { targetIdentity: "b".repeat(64) } : { normalizedUrl: "https://second.example/v1/audio/transcriptions" }) } }
    ui.render(changed)
    grant({ state: "granted" })
    await Promise.resolve()
    assert.match(ui.render(changed).banner, /本段音频未发送，请核对接收方并重新开始听写/)
    assert.equal(ui.microphoneOpens(), 0)
  }
})

test("stopping external chat during recording keeps the not-sent sentence and sends no audio", async () => {
  const ui = harness()
  const props = {
    enabled: true, allowStart: true, sttEngine: "external", companionConnected: true,
    getBaseText: () => "", onDraft() {},
    externalState: { keyConfigured: true, style: "openai", model: "asr", normalizedUrl: "https://first.example/v1/audio/transcriptions" },
  }
  ui.render(props).toggle()
  await new Promise((resolve) => setTimeout(resolve, 0))
  assert.equal(ui.render(props).listening, true)
  ui.render(props).abortForChatStop()
  await new Promise((resolve) => setTimeout(resolve, 0))
  const api = ui.render(props)
  assert.equal(api.phase, "idle")
  assert.match(api.banner ?? "", /已取消，没有发送音频/)
  assert.doesNotMatch(api.banner ?? "", /语音识别错误/)
  assert.deepEqual(ui.sent.filter((msg) => msg.type === "voice.stt.start" || msg.type === "voice.stt.chunk" || msg.type === "voice.stt.end"), [])
})

test("external chat refuses capture when the selected destination cannot be verified", () => {
  const ui = harness()
  const props = { enabled: true, allowStart: true, sttEngine: "external", companionConnected: true }
  ui.render(props).toggle()
  assert.match(ui.render(props).banner, /刷新.*核对地址和密钥/)
  assert.equal(ui.microphoneOpens(), 0)
})

test("a changed public address on an older Companion discards the active capture before opening an STT session", async () => {
  const ui = harness()
  const props = {
    enabled: true, allowStart: true, sttEngine: "external", companionConnected: true,
    getBaseText: () => "", onDraft() {},
    externalState: { keyConfigured: true, style: "openai", model: "asr", normalizedUrl: "https://first.example/v1/audio/transcriptions" },
  }
  ui.render(props).toggle()
  await new Promise(resolve => setTimeout(resolve, 0))
  assert.equal(ui.render(props).listening, true)
  const changed = { ...props, externalState: { ...props.externalState, normalizedUrl: "https://second.example/v1/audio/transcriptions" } }
  ui.render(changed).toggle()
  await new Promise(resolve => setTimeout(resolve, 0))
  assert.match(ui.render(changed).banner, /本段音频未发送，请核对接收方并重新开始听写/)
  assert.equal(ui.microphoneOpens(), 1)
  assert.deepEqual(ui.sent.filter(msg => msg.type.startsWith("voice.stt.")), [])
})

const recordingProps = (drafts: string[]) => ({
  enabled: true, allowStart: true, sttEngine: "external", companionConnected: true,
  getBaseText: () => "", onDraft: (text: string) => drafts.push(text),
  externalState: { ...externalDestination },
})

test("desktop dictation binds the raw utterance to refinement and stops on revocation", async () => {
  const ui = harness(undefined, true)
  const drafts: string[] = []
  const sessionId = "v-" + "a".repeat(32) + "-" + "b".repeat(32)
  const props = {
    ...recordingProps(drafts), sttEngine: "local", desktopVoiceSession: sessionId,
    privacyAckV2: true, privacyAckV3: true, asrRefinerEnabled: true, modelId: "medium",
    localReady: { model: true, binary: true }, localStateHydrated: true, autoFallbackToBrowser: false,
  }
  ui.render(props).toggle()
  await settle()
  assert.equal(ui.render(props).phase, "listening")
  ui.render(props).toggle()
  await settle()
  assert.equal(ui.sent.find(m=>m.type==="voice.stt.start")?.sessionId,sessionId)
  assert.equal(ui.render(props).phase,"processing")
  ui.emit({ type: "voice.stt.result", sessionId, text: "今天我们需要确认发版计划" })
  await settle()
  assert.equal(ui.render(props).phase,"refining")
  const request = ui.sent.find(m=>m.type==="voice.refine.request")!
  assert.equal(request.sessionId,sessionId)
  const reply = {type:"voice.refine.result",sessionId,refineGen:request.refineGen,text:"今天，我们需要确认发版计划。"}
  ui.emit({...reply,sessionId:"other"})
  assert.equal(drafts.at(-1),request.text)
  ui.emit(reply)
  assert.equal(drafts.at(-1),reply.text)
  assert.equal(ui.render(props).phase,"idle")
  const fresh = {...props,desktopVoiceSession:sessionId.replaceAll("a","c")}
  ui.render(fresh).toggle()
  await settle()
  assert.equal(ui.render(fresh).phase,"listening")
  const before=ui.microphoneStops()
  const revoked={...fresh,desktopVoiceSession:undefined,allowStart:false}
  ui.render(revoked)
  await settle()
  assert.ok(ui.microphoneStops()>before)
  assert.equal(ui.render(revoked).phase,"idle")
  ui.emit({type:"voice.stt.result",sessionId:fresh.desktopVoiceSession,text:"stale"})
  await settle()
  assert.equal(drafts.at(-1),reply.text)
  assert.equal(ui.sent.filter(m=>m.type==="voice.stt.start").length,1)
})

test("ending an external recording waits for the service and a second click stops the wait with a sentence", async () => {
  const ui = harness(undefined, true)
  const drafts: string[] = []
  const props = recordingProps(drafts)
  const stt = (type: string) => ui.sent.filter(msg => msg.type === type)
  ui.render(props).toggle()
  await settle()
  assert.equal(ui.render(props).phase, "listening")

  ui.render(props).toggle()
  await settle()
  const waiting = ui.render(props)
  assert.equal(waiting.phase, "processing", "the upload is a wait the user can still stop")
  assert.match(waiting.banner ?? "", /发到你填写的转写地址/)
  assert.equal(stt("voice.stt.start").length, 1)
  assert.equal(stt("voice.stt.end").length, 1)

  ui.render(props).toggle()
  await settle()
  const stopped = ui.render(props)
  assert.equal(stopped.phase, "idle")
  assert.match(stopped.banner ?? "", /已停止等待。音频可能已经到达/)
  assert.equal(stt("voice.stt.abort").length, 1)

  // The service answers after the user stopped waiting.
  ui.emit({ type: "voice.stt.result", sessionId: stt("voice.stt.start")[0].sessionId, text: "迟到" })
  await settle()
  assert.deepEqual(drafts, [])
  assert.equal(ui.render(props).phase, "idle")
  assert.match(ui.render(props).banner ?? "", /已停止等待/)
  assert.equal(stt("voice.stt.end").length, 1, "the cancelled recording is not sent again")

  // The next recording is uploaded once more and still delivers its text.
  const start = stt("voice.stt.start").length
  ui.render(props).toggle()
  await settle()
  ui.render(props).toggle()
  await settle()
  assert.equal(stt("voice.stt.start").length, start + 1)
  assert.equal(stt("voice.stt.end").length, 2)
  ui.emit({ type: "voice.stt.result", sessionId: stt("voice.stt.start")[start].sessionId, text: "新的一段" })
  await settle()
  // The hook hands the final to the composer twice by design (live flush and
  // commit); both carry the same text, so nothing is doubled in the draft.
  assert.deepEqual([...new Set(drafts)], ["新的一段"])
  assert.equal(ui.render(props).phase, "idle")
  assert.equal(ui.render(props).banner ?? null, null)
  assert.equal(stt("voice.stt.end").length, 2, "the result does not send the recording again")
})

test("the continuous hint that says a click ends listening does not survive into the external wait", async () => {
  const ui = harness(undefined, true)
  const props = { ...recordingProps([]), dictationMode: "continuous" as const, externalMaxDurationMs: 600_000, externalMaxBytes: 33_554_432 }
  ui.render(props).toggle()
  await settle()
  const soft = ui.timers.filter((item) => item.ms === 5 * 60_000)
  assert.equal(soft.length, 1, "continuous mode arms one soft-cap hint")
  assert.equal(ui.render(props).phase, "listening")
  soft[0]!.fn()
  assert.equal(ui.render(props).banner, "仍在连续听写，可点麦克风结束")

  ui.render(props).toggle()
  await settle()
  const waiting = ui.render(props)
  assert.equal(waiting.phase, "processing")
  // In the wait the next click stops waiting for the text. A hint that invites
  // that click would make the user throw the transcript away.
  assert.doesNotMatch(waiting.banner ?? "", /可点麦克风结束/)
  assert.match(waiting.banner ?? "", /发到你填写的转写地址/)
})

test("a repeated end click uploads once and the text still arrives", async () => {
  const ui = harness(undefined, true)
  const drafts: string[] = []
  const props = recordingProps(drafts)
  const stt = (type: string) => ui.sent.filter(msg => msg.type === type)
  ui.render(props).toggle()
  await settle()
  const recording = ui.render(props)
  recording.toggle()
  recording.toggle()
  await settle()
  assert.equal(stt("voice.stt.end").length, 1)
  assert.equal(stt("voice.stt.abort").length, 0)
  assert.equal(ui.render(props).phase, "processing")
  ui.emit({ type: "voice.stt.result", sessionId: stt("voice.stt.start")[0].sessionId, text: "双击结束" })
  await settle()
  assert.deepEqual([...new Set(drafts)], ["双击结束"])
  assert.equal(stt("voice.stt.start").length + stt("voice.stt.end").length, 2, "one upload for the whole recording")
  assert.equal(stt("voice.stt.abort").length, 0, "a repeated click is not a stop-waiting")
})

test("while the external service is pending the mic names what a click cancels", async () => {
  for (const mode of ["classic", "continuous"] as const) {
    const ui = harness(undefined, true)
    const state = { ...composerWith("external"), voiceDictationMode: mode }
    ui.renderComposer(state).voice.toggle()
    await settle()
    ui.renderComposer(state).voice.toggle()
    await settle()
    const waiting = ui.renderComposer(state)
    assert.equal(waiting.voice.processing, true, mode)
    assert.equal(waiting.voiceMicTitle, "等待外部转写，点击取消", mode)
    assert.equal(waiting.voiceMicLiveStatus, "等待外部转写，点击取消", mode)
    assert.equal(waiting.voiceMicAriaLabel, "等待外部转写，点击取消", mode)
    assert.equal(waiting.externalRecording, false)
    assert.match(waiting.voice.banner ?? "", /发到你填写的转写地址/)
    // The wait is not a segment gap of a continuous session: no time badge.
    assert.equal(waiting.voiceMicTimerLabel, null, mode)
  }
})

test("the composer offers a discard control only while the external engine records", async () => {
  const ui = harness()
  let api = ui.renderComposer(composerWith("external"))
  assert.equal(api.externalRecording, false)
  api.voice.toggle()
  await settle()
  api = ui.renderComposer(composerWith("external"))
  assert.equal(api.voice.phase, "listening")
  assert.equal(api.externalRecording, true)
  assert.equal(api.voiceMicTitle, "结束语音输入")
  api.cancelVoiceRecording()
  await settle()
  api = ui.renderComposer(composerWith("external"))
  assert.equal(api.voice.phase, "idle")
  assert.equal(api.externalRecording, false)
  assert.match(api.voice.banner ?? "", /已取消，没有发送音频/)
  // Only the abort notice leaves. start, chunk and end are the messages that
  // can carry audio, and none of them is sent for a discarded recording.
  assert.deepEqual(ui.sent.filter(msg => msg.type.startsWith("voice.stt.")).map(msg => msg.type), ["voice.stt.abort"])
  assert.equal(ui.microphoneOpens(), 1)
  assert.equal(ui.renderComposer(composerWith("browser")).externalRecording, false)
})

test("a service failure is shown as a readable reason and the engine stays external", async () => {
  const ui = harness(undefined, true)
  const drafts: string[] = []
  const props = recordingProps(drafts)
  ui.render(props).toggle()
  await settle()
  ui.render(props).toggle()
  await settle()
  const start = ui.sent.filter(msg => msg.type === "voice.stt.start")[0]
  ui.emit({ type: "voice.stt.error", sessionId: start.sessionId, code: "external_unavailable", message: "external transcription failed" })
  await settle()
  const failed = ui.render(props)
  assert.equal(failed.phase, "idle")
  assert.match(failed.banner ?? "", /转写服务暂时不可用/)
  assert.doesNotMatch(failed.banner ?? "", /语音识别错误|external_unavailable/)
  assert.equal(failed.sttEngine, "external")
  assert.deepEqual(drafts, [])
  assert.equal(ui.sent.some(msg => msg.type === "voice.model.set_engine"), false)
})
