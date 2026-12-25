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
function harness(
  permissions?: { query: () => Promise<{ state: string }> },
  tones = false,
  opts?: {
    holdMicrotasks?: boolean
    deferStateUpdates?: boolean
    insertReply?: { ok: boolean; error?: string; targetChanged?: boolean; outcome_unknown?: boolean }
    refineReply?: { ok: boolean } | (() => Promise<{ ok: boolean }>)
    claimReply?: (msg: any) => any
    acceptReply?: (msg: any) => any
    userAgent?: string
    platform?: string
    initialOnLine?: boolean
  },
) {
  const root = path.resolve(process.cwd(), "src/sidepanel")
  const at = (relative: string) => path.resolve(root, relative)
  const modules = new Map<string, any>()
  const timers: Array<{ id: number; fn: () => void; ms: number; cleared: boolean }> = []
  const heldMicrotasks: Array<() => void> = []
  const pendingStateUpdates: Array<() => void> = []
  let holdMicrotasks = opts?.holdMicrotasks === true
  const deferStateUpdates = opts?.deferStateUpdates === true
  const insertReply = opts?.insertReply ?? { ok: true }
  const refineReply = opts?.refineReply ?? { ok: true }
  const claimReply = opts?.claimReply
  const acceptReply = opts?.acceptReply
  let onLine = opts?.initialOnLine ?? true
  const browserLanguages: string[] = []
  const speechInstances: any[] = []
  const windowListeners = new Map<string, Set<(ev: any) => void>>()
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
  const flushStateUpdates = () => {
    while (pendingStateUpdates.length) pendingStateUpdates.shift()!()
  }
  const flushEffects = () => { while (effectQueue.length) effectQueue.shift()!() }
  const react: any = {
    useState: (initial: any) => {
      const owned = frame!, index = cursor++
      if (!(index in owned.cells)) owned.cells[index] = typeof initial === "function" ? initial() : initial
      const setState = (value: any) => {
        const apply = () => {
          owned.cells[index] = typeof value === "function" ? value(owned.cells[index]) : value
        }
        if (deferStateUpdates) pendingStateUpdates.push(apply)
        else apply()
      }
      return [owned.cells[index], setState]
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
        continuous = false
        interimResults = false
        onstart: (() => void) | null = null
        onresult: ((ev: any) => void) | null = null
        onerror: ((ev: any) => void) | null = null
        onend: (() => void) | null = null
        stopped = false
        constructor() { speechInstances.push(this) }
        start() { browserLanguages.push(this.lang) }
        stop() { this.stopped = true }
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
        runtime: {
          sendMessage(msg: { type: string }, cb?: (res: any) => void) {
            sent.push(msg)
            if (msg.type === "voice.ptt.claim_gesture") {
              const out = claimReply ? claimReply(msg) : { ok: true, claimed: true }
              if (out && typeof out.then === "function") {
                out.then((v: any) => cb?.(v))
                return
              }
              cb?.(out)
              return
            }
            if (msg.type === "voice.ptt.page_accept") {
              const out = acceptReply ? acceptReply(msg) : { ok: true }
              if (out && typeof out.then === "function") {
                out.then((v: any) => cb?.(v))
                return
              }
              cb?.(out)
              return
            }
            if (msg.type === "voice.ptt.insert_text") {
              cb?.(insertReply)
              return
            }
            if (msg.type === "voice.refine.request") {
              if (typeof refineReply === "function") {
                return refineReply()
              }
              cb?.(refineReply)
              return
            }
            cb?.({ ok: true })
          },
          onMessage: { addListener(fn: (message: any) => void) { listeners.add(fn) }, removeListener(fn: (message: any) => void) { listeners.delete(fn) } },
        },
      },
      navigator: {
        permissions,
        mediaDevices: {
          getUserMedia: async () => { microphoneOpens++; return { getTracks: () => [{ stop() { microphoneStops++ } }] } },
        },
        userAgent: opts?.userAgent ?? "test",
        platform: opts?.platform ?? "test",
        ...(opts?.platform ? { userAgentData: { platform: opts.platform } } : {}),
        get onLine() { return onLine },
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
        sampleRate = 16000
        destination = {}
        createMediaStreamSource() { return { connect() {}, disconnect() {} } }
        createAnalyser() { return { fftSize: 256, frequencyBinCount: 128, getByteTimeDomainData() {} } }
        createGain() { return { gain: { value: 1 }, connect() {}, disconnect() {} } }
        createScriptProcessor() { return { connect() {}, disconnect() {}, onaudioprocess: null as any } }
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
      queueMicrotask: (fn: () => void) => {
        if (holdMicrotasks) heldMicrotasks.push(fn)
        else queueMicrotask(fn)
      },
      window: {
        addEventListener(type: string, fn: (ev: any) => void) {
          let set = windowListeners.get(type)
          if (!set) { set = new Set(); windowListeners.set(type, set) }
          set.add(fn)
        },
        removeEventListener(type: string, fn: (ev: any) => void) {
          windowListeners.get(type)?.delete(fn)
        },
      },
      document: { querySelector: () => null },
      URL, URLSearchParams, AbortController, TextEncoder, TextDecoder, Blob,
      setTimeout: (fn: () => void, ms: number) => {
        const id = timers.length + 1
        timers.push({ id, fn, ms, cleared: false })
        return id
      },
      clearTimeout: (id: number) => {
        const entry = timers.find(t => t.id === id)
        if (entry) entry.cleared = true
      },
      setInterval: () => 1,
      clearInterval() {},
      console,
    }, { timeout: 5000, filename })
    return output
  }
  const hook = load(at("hooks/useVoiceInput.ts"))
  function renderHook(key: string, run: () => any, skipFlushEffects = false) {
    if (deferStateUpdates) flushStateUpdates()
    if (!slots.has(key)) slots.set(key, { cells: [], effects: [] })
    frame = slots.get(key); cursor = 0; effectCursor = 0
    const api = run()
    frame = undefined
    if (!skipFlushEffects) flushEffects()
    return api
  }
  function renderComposerAs(slotKey: string, state: any, opts?: Record<string, unknown>, skipFlushEffects = false) {
    composerState = state
    return renderHook(
      slotKey,
      () =>
        load(at("hooks/useComposerVoice.ts")).useComposerVoice({
          textRef: { current: "" },
          setText: () => {},
          textareaRef: { current: null },
          threadBusy: false,
          needsThread: false,
          isWorker: false,
          closePanel: () => {},
          setComposeOpen: () => {},
          ...(opts || {}),
        }),
      skipFlushEffects,
    )
  }
  function renderComposer(state: any, opts?: Record<string, unknown>, skipFlushEffects = false) {
    return renderComposerAs("composer", state, opts, skipFlushEffects)
  }
  function unmount(slotKey = "voice") {
    const slot = slots.get(slotKey)
    if (!slot) return
    for (const eff of slot.effects) {
      eff?.cleanup?.()
    }
    slots.delete(slotKey)
  }
  const runActiveTimers = (maxMs = 500) => {
    for (const t of timers.splice(0)) {
      if (!t.cleared && t.ms <= maxMs) t.fn()
    }
  }
  const dispatchWindow = (type: string, ev: any) => {
    for (const fn of [...(windowListeners.get(type) ?? [])]) fn(ev)
  }
  return {
    microphoneStops: () => microphoneStops,
    render: (props: any) => renderHook("voice", () => hook.useVoiceInput(props)), renderComposer, renderComposerAs, unmount,
    setOnLine: (v: boolean) => { onLine = v },
    timers, sent, browserLanguages, speechInstances, microphoneOpens: () => microphoneOpens,
    flushStateUpdates, flushEffects, runActiveTimers, dispatchWindow,
    setHoldMicrotasks: (hold: boolean) => { holdMicrotasks = hold },
    heldMicrotasks,
    flushHeldMicrotasks: () => {
      const drained = heldMicrotasks.splice(0)
      for (const fn of drained) fn()
      return drained.length
    },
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

test("R31-P0-01: voice rawSnapshot binds provenance and never leaks Thread A private meeting content into Thread B", async () => {
  const ui = harness(undefined, true)
  const drafts: Array<{ text: string; provenance?: any }> = []
  let activeThread = "thread-a"
  let draftA = "【内部会议纪要】机密议题"
  let draftB = ""
  const baseProps = () => ({
    ...recordingProps([]),
    threadId: activeThread,
    getBaseText: () => (activeThread === "thread-a" ? draftA : draftB),
    getCurrentDraft: () => (activeThread === "thread-a" ? draftA : draftB),
    getDraftProvenance: () => ({
      owner: activeThread,
      provenance:
        activeThread === "thread-a"
          ? { privateMaterial: true, sourceTaints: 2, threadRefs: [{ id: "ref-m", title: "内部会议" }] }
          : {},
    }),
    asrRefinerEnabled: true,
    privacyAckV3: true,
    onDraft: (text: string, meta?: any) => {
      if (activeThread === "thread-a") draftA = text
      else draftB = text
      drafts.push({ text, provenance: meta?.provenance })
    },
  })

  // 1. Dictate + refine on private Thread A -> returns to idle with restore banner available
  ui.render(baseProps()).toggle()
  await settle()
  ui.render(baseProps()).toggle()
  await settle()
  const start = ui.sent.filter(msg => msg.type === "voice.stt.start")[0]
  ui.emit({ type: "voice.stt.result", sessionId: start.sessionId, text: "补充发言" })
  await settle()
  ui.render(baseProps())
  const refineReq = ui.sent.filter(msg => msg.type === "voice.refine.request")[0]
  assert.ok(refineReq, "expected voice.refine.request after dictation")
  ui.emit({
    type: "voice.refine.result",
    sessionId: start.sessionId,
    refineGen: refineReq.refineGen,
    text: "补充发言。",
    unchanged: false,
  })
  await settle()
  const idleAfterRefine = ui.render(baseProps())
  assert.equal(idleAfterRefine.phase, "idle")
  assert.equal(idleAfterRefine.rawSnapshot, "【内部会议纪要】机密议题补充发言")

  // 2. Switch to clean Thread B while idle -> MUST wipe rawSnapshot & banner; restoreRaw MUST NOT leak!
  activeThread = "thread-b"
  const onThreadB = ui.render(baseProps())
  await settle()
  const settledB = ui.render(baseProps())
  assert.equal(settledB.rawSnapshot, null, "R31-P0-01: switching thread while idle MUST clear rawSnapshot")
  assert.equal(settledB.banner, null, "R31-P0-01: switching thread while idle MUST clear restore banner")
  const beforeRestoreLen = drafts.length
  assert.equal(onThreadB.restoreRaw(), false, "R31-P0-01: stale Thread A restoreRaw MUST fail on Thread B")
  assert.equal(drafts.length, beforeRestoreLen, "R31-P0-01: Thread A private text MUST NOT be written to Thread B")

  // 3. Same-thread restore on Thread A MUST atomically restore privateMaterial + sourceTaints + threadRefs!
  activeThread = "thread-a"
  draftA = "【内部会议纪要】机密议题"
  ui.render(baseProps()).toggle()
  await settle()
  ui.render(baseProps()).toggle()
  await settle()
  const start2 = ui.sent.filter(msg => msg.type === "voice.stt.start")[1]
  ui.emit({ type: "voice.stt.result", sessionId: start2.sessionId, text: "补充发言" })
  await settle()
  ui.render(baseProps())
  const refineReq2 = ui.sent.filter(msg => msg.type === "voice.refine.request")[1]
  ui.emit({
    type: "voice.refine.result",
    sessionId: start2.sessionId,
    refineGen: refineReq2.refineGen,
    text: "补充发言！",
    unchanged: false,
  })
  await settle()
  const sameThread = ui.render(baseProps())
  assert.equal(sameThread.restoreRaw(), true)
  const restored = drafts[drafts.length - 1]
  assert.equal(restored.text, "【内部会议纪要】机密议题补充发言")
  assert.equal(restored.provenance?.privateMaterial, true)
  assert.equal(restored.provenance?.sourceTaints, 2)
  assert.deepEqual(restored.provenance?.threadRefs, [{ id: "ref-m", title: "内部会议" }])
})

test("R32-P0-01, R33-P2-01, R32-P2-03 & R33-P2-03: paused finalization microtask never binds Thread A to Thread B, and Latin/prefix-overlap refine keeps full base", async () => {
  // 1. R32-P0-01 / R33-P2-01: Hold `queueMicrotask` right before `voice.stt.result`,
  //    wait for the adapter continuation so finalization callbacks are ACTUALLY queued
  //    (`heldMicrotasks.length >= 1`), switch active thread A -> B BEFORE draining,
  //    then drain and verify 0 writes to B, 0 refine requests, `rawSnapshot === null`!
  const ui = harness(undefined, true)
  const drafts: Array<{ thread: string; text: string; provenance?: any; owner?: any }> = []
  let activeThread = "thread-a"
  const baseProps = () => ({
    ...recordingProps([]),
    threadId: activeThread,
    getBaseText: () => (activeThread === "thread-a" ? "【私密会议】A草稿" : ""),
    getCurrentDraft: () => (activeThread === "thread-a" ? "【私密会议】A草稿补充" : ""),
    getDraftProvenance: () => ({
      owner: activeThread,
      provenance:
        activeThread === "thread-a"
          ? { privateMaterial: true, sourceTaints: 2, threadRefs: [{ id: "ref-a", title: "A" }] }
          : {},
    }),
    asrRefinerEnabled: true,
    privacyAckV3: true,
    onDraft: (text: string, meta?: any) =>
      drafts.push({ thread: activeThread, text, provenance: meta?.provenance, owner: meta?.owner }),
  })

  ui.render(baseProps()).toggle()
  await settle()
  ui.render(baseProps()).toggle()
  await settle()
  const start = ui.sent.filter(msg => msg.type === "voice.stt.start")[0]
  assert.ok(start)
  // Capture microtasks queued by `dispatchEv(ENGINE_RESULT/ENGINE_END)` AFTER adapter runs!
  ui.setHoldMicrotasks(true)
  ui.emit({ type: "voice.stt.result", sessionId: start.sessionId, text: "补充" })
  await settle()
  assert.ok(
    ui.heldMicrotasks.length >= 1,
    `R33-P2-01: expected >= 1 queued finalization microtask before thread switch, got ${ui.heldMicrotasks.length}`,
  )
  // Switch to Thread B while finalization callbacks are queued, THEN drain them!
  activeThread = "thread-b"
  ui.render(baseProps())
  const drainedCount = ui.flushHeldMicrotasks()
  assert.ok(drainedCount >= 1)
  ui.setHoldMicrotasks(false)
  await settle()
  const settledB = ui.render(baseProps())
  assert.equal(
    drafts.filter(d => d.thread === "thread-b").length,
    0,
    "R32-P0-01: Thread A finalization microtask MUST NOT write into Thread B",
  )
  assert.equal(
    ui.sent.filter(msg => msg.type === "voice.refine.request").length,
    0,
    "R32-P0-01: Thread A finalization MUST NOT start refine after switching to Thread B",
  )
  assert.equal(settledB.rawSnapshot, null, "R32-P0-01: Thread B MUST NOT inherit Thread A rawSnapshot")
  assert.equal(settledB.restoreRaw(), false, "R32-P0-01: restoreRaw on Thread B MUST return false")

  // 2. R32-P2-03 & R33-P2-03: Latin `Hello` + `world` AND prefix-overlapping `I` + `Iceland`
  //    MUST preserve complete `base + refined` spacing without losing `I`!
  for (const [base, dictated, expected] of [
    ["Hello", "world", "Hello world"],
    ["I", "Iceland", "I Iceland"],
  ] as const) {
    const uiLatin = harness(undefined, true)
    const latinDrafts: string[] = []
    let currentLatin: string = base
    const latinProps = () => ({
      ...recordingProps([]),
      threadId: "thread-en",
      getBaseText: () => base,
      getCurrentDraft: () => currentLatin,
      getDraftProvenance: () => ({ owner: "thread-en", provenance: {} }),
      asrRefinerEnabled: true,
      privacyAckV3: true,
      onDraft: (text: string) => {
        currentLatin = text
        latinDrafts.push(text)
      },
    })
    uiLatin.render(latinProps()).toggle()
    await settle()
    uiLatin.render(latinProps()).toggle()
    await settle()
    const enStart = uiLatin.sent.filter(msg => msg.type === "voice.stt.start")[0]
    uiLatin.emit({ type: "voice.stt.result", sessionId: enStart.sessionId, text: dictated })
    await settle()
    uiLatin.render(latinProps())
    assert.equal(latinDrafts[latinDrafts.length - 1], expected)
    const enRefine = uiLatin.sent.filter(msg => msg.type === "voice.refine.request")[0]
    assert.ok(enRefine)
    uiLatin.emit({
      type: "voice.refine.result",
      sessionId: enStart.sessionId,
      refineGen: enRefine.refineGen,
      text: dictated,
      unchanged: true,
    })
    await settle()
    assert.equal(
      latinDrafts[latinDrafts.length - 1],
      expected,
      `R32-P2-03/R33-P2-03: unchanged refine for base=${base} dictated=${dictated} MUST keep "${expected}"`,
    )
  }
})

test("R32-P0-02: page push-to-talk dictation sends only dictated text and never leaks composer draft-A", async () => {
  const ui = harness(undefined, true)
  const composerState = {
    activeThreadId: "thread-a",
    connectionState: "connected",
    voiceInputEnabled: true,
    meetingCaptureActive: false,
    chatDictationLanguage: "zh-CN",
    voiceRealtimeStreaming: false,
    voicePrivacyAckV1: true,
    voicePrivacyAckV2: true,
    voicePrivacyAckV3: true,
    voiceDictationMode: "classic",
    asrRefinerEnabled: false,
    dictationHotkeyEnabled: true,
    dictationHotkeyChord: "Alt+Space",
    voiceSoundEffects: false,
    voiceSystemState: null,
    voiceModel: {
      sttEngine: "local",
      localModelId: "medium",
      autoFallbackToBrowser: false,
      binary: { status: "ready" },
      models: { medium: { status: "ready" } },
      // Legacy / no desktopVoice session -> page PTT allowed
      desktopVoice: undefined,
    },
  }
  const textRef = { current: "draft-A" }
  const composerOpts = {
    textRef,
    setText: (v: string | ((prev: string) => string)) => {
      textRef.current = typeof v === "function" ? v(textRef.current) : v
    },
    getDraftProvenance: () => ({
      owner: "thread-a",
      provenance: { privateMaterial: true, sourceTaints: 2 },
    }),
  }
  ui.renderComposer(composerState, composerOpts)
  await settle()
  // Trigger page push-to-talk down -> wait past 300ms accidental hold window -> fire tick -> commit up
  ui.emit({ type: "voice.ptt.from_page", kind: "down" })
  await new Promise(resolve => setTimeout(resolve, 330))
  for (const t of ui.timers.splice(0)) t.fn()
  await settle()
  ui.renderComposer(composerState, composerOpts)
  ui.emit({ type: "voice.ptt.from_page", kind: "up" })
  await settle()
  const sttStart = ui.sent.find(msg => msg.type === "voice.stt.start")
  assert.ok(sttStart, "R32-P0-02: page PTT should start STT session")
  ui.emit({ type: "voice.stt.result", sessionId: sttStart!.sessionId, text: "note" })
  await settle()
  ui.renderComposer(composerState, composerOpts)
  await settle()
  const pttInsert = ui.sent.find(msg => msg.type === "voice.ptt.insert_text")
  assert.ok(pttInsert, "R32-P0-02: page PTT should emit voice.ptt.insert_text")
  assert.equal(
    pttInsert!.text,
    "note",
    "R32-P0-02: page dictation MUST send only dictated span `note`, NEVER composer `draft-A note`",
  )
  assert.equal(textRef.current, "draft-A", "R32-P0-02: composer draft MUST remain untouched")
})

test("R33-P0-01, R33-P0-02 & R33-P1-01: rejected page PTT never redirects composer, cancelled page refine never leaks into Thread B, and page refine never restores into composer", async () => {
  function makeState(activeThreadId: string, asrRefinerEnabled: boolean) {
    return {
      activeThreadId,
      connectionState: "connected",
      voiceInputEnabled: true,
      meetingCaptureActive: false,
      chatDictationLanguage: "zh-CN",
      voiceRealtimeStreaming: false,
      voicePrivacyAckV1: true,
      voicePrivacyAckV2: true,
      voicePrivacyAckV3: true,
      voiceDictationMode: "classic",
      asrRefinerEnabled,
      dictationHotkeyEnabled: true,
      dictationHotkeyChord: "Alt+Space",
      voiceSoundEffects: false,
      voiceSystemState: null,
      voiceModel: {
        sttEngine: "local",
        localModelId: "medium",
        autoFallbackToBrowser: false,
        binary: { status: "ready" },
        models: { medium: { status: "ready" } },
        desktopVoice: undefined,
      },
    }
  }

  // 1. R33-P0-01: Composer dictation pending ASR + rejected page PTT hold/release MUST keep
  //    destination = "composer" and emit ZERO `voice.ptt.insert_text` frames!
  {
    const ui = harness(undefined, true)
    const textRef = { current: "draft-A" }
    const st = makeState("thread-a", false)
    const opts = {
      textRef,
      setText: (v: string | ((prev: string) => string)) => {
        textRef.current = typeof v === "function" ? v(textRef.current) : v
      },
      getDraftProvenance: () => ({ owner: "thread-a", provenance: { privateMaterial: true, sourceTaints: 2 } }),
      applyDraftWithProvenance: (t: string) => { textRef.current = t },
    }
    const c1 = ui.renderComposer(st, opts)
    await settle()
    c1.voice.toggle()
    await settle()
    ui.renderComposer(st, opts).voice.toggle()
    await settle()
    // Now ASR is pending (`processing`); user holds page PTT 330ms and releases (MUST be rejected!).
    ui.renderComposer(st, opts)
    ui.emit({ type: "voice.ptt.from_page", kind: "down" })
    await new Promise(r => setTimeout(r, 330))
    for (const t of ui.timers.splice(0)) {
      if (t.ms <= 500) t.fn()
    }
    await settle()
    ui.emit({ type: "voice.ptt.from_page", kind: "up" })
    await settle()
    const starts = ui.sent.filter(m => m.type === "voice.stt.start")
    assert.equal(starts.length, 1, "R33-P0-01: rejected page PTT must not open a second STT session")
    ui.emit({ type: "voice.stt.result", sessionId: starts[0].sessionId, text: "note" })
    await settle()
    ui.renderComposer(st, opts)
    await settle()
    assert.equal(
      ui.sent.filter(m => m.type === "voice.ptt.insert_text").length,
      0,
      "R33-P0-01: rejected page PTT MUST NOT redirect composer draft into voice.ptt.insert_text",
    )
    assert.equal(textRef.current, "draft-A note", "R33-P0-01: original composer dictation must land in composer")
  }

  // 2. R33-P0-02: Cancelled page dictation while refining + thread switch to Thread B with
  //    failing page insert callback MUST NOT attempt insertion or write into Thread B!
  {
    const ui = harness(undefined, true, { insertReply: { ok: false } })
    let activeThread = "thread-a"
    const draftsByThread: Record<string, string> = { "thread-a": "draft-A", "thread-b": "draft-B" }
    const textRef = { current: "draft-A" }
    const makeOpts = () => ({
      textRef,
      setText: (v: string | ((prev: string) => string)) => {
        textRef.current = typeof v === "function" ? v(textRef.current) : v
        draftsByThread[activeThread] = textRef.current
      },
      getDraftProvenance: () => ({ owner: activeThread, provenance: {} }),
    })
    ui.renderComposer(makeState(activeThread, true), makeOpts())
    await settle()
    ui.emit({ type: "voice.ptt.from_page", kind: "down" })
    await new Promise(r => setTimeout(r, 330))
    for (const t of ui.timers.splice(0)) {
      if (t.ms <= 500) t.fn()
    }
    await settle()
    ui.renderComposer(makeState(activeThread, true), makeOpts())
    ui.emit({ type: "voice.ptt.from_page", kind: "up" })
    await settle()
    const start = ui.sent.find(m => m.type === "voice.stt.start")!
    ui.emit({ type: "voice.stt.result", sessionId: start.sessionId, text: "note" })
    await settle()
    const refining = ui.renderComposer(makeState(activeThread, true), makeOpts())
    assert.equal(refining.voice.phase, "refining")
    // Switch to Thread B while refining -> cancels page session cleanly!
    activeThread = "thread-b"
    textRef.current = draftsByThread["thread-b"]
    ui.renderComposer(makeState(activeThread, true), makeOpts())
    await settle()
    ui.renderComposer(makeState(activeThread, true), makeOpts())
    await settle()
    assert.equal(
      ui.sent.filter(m => m.type === "voice.ptt.insert_text").length,
      0,
      "R33-P0-02: cancelled page dictation MUST NOT attempt voice.ptt.insert_text",
    )
    assert.equal(
      draftsByThread["thread-b"],
      "draft-B",
      "R33-P0-02: Thread B composer MUST remain untouched after Thread A page dictation cancel",
    )
  }

  // 3. R33-P1-01: Completed page dictation with refinement MUST NOT leave a composer-restorable
  //    rawSnapshot or overwrite composer `draft-A` / strip `[Ref]`!
  {
    const ui = harness(undefined, true)
    const textRef = { current: "draft-A" }
    let refs = [{ id: "ref-1", title: "Ref" }]
    const st = makeState("thread-a", true)
    const opts = {
      textRef,
      setText: (v: string | ((prev: string) => string)) => {
        textRef.current = typeof v === "function" ? v(textRef.current) : v
      },
      getDraftProvenance: () => ({
        owner: "thread-a",
        provenance: { privateMaterial: true, threadRefs: [...refs] },
      }),
      applyDraftWithProvenance: (t: string, p: any) => {
        textRef.current = t
        refs = p.threadRefs ?? []
      },
    }
    ui.renderComposer(st, opts)
    await settle()
    ui.emit({ type: "voice.ptt.from_page", kind: "down" })
    await new Promise(r => setTimeout(r, 330))
    for (const t of ui.timers.splice(0)) {
      if (t.ms <= 500) t.fn()
    }
    await settle()
    ui.renderComposer(st, opts)
    ui.emit({ type: "voice.ptt.from_page", kind: "up" })
    await settle()
    const start = ui.sent.find(m => m.type === "voice.stt.start")!
    ui.emit({ type: "voice.stt.result", sessionId: start.sessionId, text: "note" })
    await settle()
    ui.renderComposer(st, opts)
    const refReq = ui.sent.find(m => m.type === "voice.refine.request")!
    assert.ok(refReq)
    ui.emit({
      type: "voice.refine.result",
      sessionId: refReq.sessionId,
      refineGen: refReq.refineGen,
      text: "Note.",
      unchanged: false,
    })
    await settle()
    const afterPage = ui.renderComposer(st, opts)
    assert.equal(afterPage.voice.phase, "idle")
    const inserts = ui.sent.filter(m => m.type === "voice.ptt.insert_text")
    assert.equal(inserts.length, 1)
    assert.equal(inserts[0].text, "Note.")
    assert.equal(afterPage.voice.rawSnapshot, null, "R33-P1-01: page refine MUST NOT retain composer rawSnapshot")
    assert.equal(afterPage.voice.banner, null, "R33-P1-01: page refine MUST NOT show composer restore banner")
    assert.equal(afterPage.voice.restoreRaw(), false, "R33-P1-01: restoreRaw after page refine MUST return false")
    assert.equal(textRef.current, "draft-A", "R33-P1-01: composer draft-A MUST remain intact")
    assert.deepEqual(refs, [{ id: "ref-1", title: "Ref" }], "R33-P1-01: composer threadRefs MUST remain intact")
  }
})

test("R34-P0-01, R34-P0-02, R34-P0-03 & R34-P1-01..04: permission-race start ownership, idle-abort fence, tab/doc binding, stale microtask isolation, accidental tap, dismissed refs, and refine send failure", async () => {
  function makeState(activeThreadId: string, asrRefinerEnabled: boolean) {
    return {
      activeThreadId,
      connectionState: "connected",
      voiceInputEnabled: true,
      meetingCaptureActive: false,
      chatDictationLanguage: "zh-CN",
      voiceRealtimeStreaming: false,
      voicePrivacyAckV1: true,
      voicePrivacyAckV2: true,
      voicePrivacyAckV3: true,
      voiceDictationMode: "classic",
      asrRefinerEnabled,
      dictationHotkeyEnabled: true,
      dictationHotkeyChord: "Alt+Space",
      voiceSoundEffects: false,
      voiceSystemState: null,
      voiceModel: {
        sttEngine: "local",
        localModelId: "medium",
        autoFallbackToBrowser: false,
        binary: { status: "ready" },
        models: { medium: { status: "ready" } },
        desktopVoice: undefined,
      },
    }
  }

  // 1. R34-P0-01: Released page PTT while mic permission lookup is pending MUST NOT
  //    hijack a subsequent composer mic click when the older permission query resolves first!
  {
    const resolvers: Array<(st: { state: string }) => void> = []
    const ui = harness(
      {
        query: () => new Promise<{ state: string }>(resolve => { resolvers.push(resolve) }),
      },
      true,
    )
    const textRef = { current: "typed draft" }
    const st = makeState("thread-a", false)
    const opts = {
      textRef,
      setText: (v: string | ((prev: string) => string)) => {
        textRef.current = typeof v === "function" ? v(textRef.current) : v
      },
    }
    ui.renderComposer(st, opts)
    await settle()
    // Arm page PTT -> 330ms -> holdStart fires -> first permissions.query pending!
    ui.emit({ type: "voice.ptt.from_page", kind: "down", pageTarget: { tabId: 11, url: "https://a.example/", targetToken: "tok-11" } })
    await new Promise(r => setTimeout(r, 330))
    for (const t of ui.timers.splice(0)) if (t.ms <= 500) t.fn()
    await settle()
    assert.equal(resolvers.length, 1)
    // Release page PTT before permission resolves -> invalidates page start generation!
    ui.emit({ type: "voice.ptt.from_page", kind: "up" })
    await settle()
    const afterUp = ui.renderComposer(st, opts)
    assert.equal(afterUp.voice.phase, "idle")
    // Now click composer mic -> second permissions.query pending!
    afterUp.voice.toggle()
    await settle()
    assert.equal(resolvers.length, 2)
    // Resolve OLDER page query first, THEN composer query!
    resolvers[0]({ state: "granted" })
    await settle()
    resolvers[1]({ state: "granted" })
    await settle()
    // Stop and finish composer dictation!
    ui.renderComposer(st, opts).voice.toggle()
    await settle()
    const starts = ui.sent.filter(m => m.type === "voice.stt.start")
    assert.equal(starts.length, 1)
    ui.emit({ type: "voice.stt.result", sessionId: starts[0].sessionId, text: "dictated after mic click" })
    await settle()
    ui.renderComposer(st, opts)
    assert.equal(
      ui.sent.filter(m => m.type === "voice.ptt.insert_text").length,
      0,
      "R34-P0-01: released page PTT permission MUST NOT hijack subsequent composer dictation",
    )
    assert.equal(textRef.current, "typed draft dictated after mic click")
  }

  // 2. R34-P0-02 Trace B: `abortForChatStop()` while SM is already `idle` with queued
  //    ENGINE_END finalization microtasks MUST prevent `voice.ptt.insert_text`!
  {
    const ui = harness(undefined, true)
    const textRef = { current: "draft-A" }
    const st = makeState("thread-a", false)
    const opts = {
      textRef,
      setText: (v: string | ((prev: string) => string)) => {
        textRef.current = typeof v === "function" ? v(textRef.current) : v
      },
    }
    ui.renderComposer(st, opts)
    await settle()
    ui.emit({ type: "voice.ptt.from_page", kind: "down", pageTarget: { tabId: 11, url: "https://a.example/", targetToken: "tok-ab" } })
    await new Promise(r => setTimeout(r, 330))
    for (const t of ui.timers.splice(0)) if (t.ms <= 500) t.fn()
    await settle()
    ui.renderComposer(st, opts)
    ui.emit({ type: "voice.ptt.from_page", kind: "up" })
    await settle()
    const start = ui.sent.find(m => m.type === "voice.stt.start")!
    ui.setHoldMicrotasks(true)
    ui.emit({ type: "voice.stt.result", sessionId: start.sessionId, text: "aborted text" })
    await settle()
    assert.ok(ui.heldMicrotasks.length >= 1, "R34-P0-02: finalization microtasks must be held before abort")
    const idleApi = ui.renderComposer(st, opts)
    assert.equal(idleApi.voice.phase, "idle")
    idleApi.voice.abortForChatStop()
    ui.setHoldMicrotasks(false)
    ui.flushHeldMicrotasks()
    await settle()
    assert.equal(
      ui.sent.filter(m => m.type === "voice.ptt.insert_text").length,
      0,
      "R34-P0-02: abortForChatStop after ENGINE_END->idle MUST fence queued page insertion",
    )
  }

  // 3. R34-P1-01: Stale Thread A finalization microtask drained AFTER Thread B has started
  //    a new recording MUST NOT transition Thread B to `stopping`!
  {
    const ui = harness(undefined, true)
    let activeThread = "thread-a"
    const drafts: Record<string, string> = { "thread-a": "A0", "thread-b": "B0" }
    const textRef = { current: "A0" }
    const opts = {
      textRef,
      setText: (v: string | ((prev: string) => string)) => {
        textRef.current = typeof v === "function" ? v(textRef.current) : v
        drafts[activeThread] = textRef.current
      },
    }
    const cA = ui.renderComposer(makeState(activeThread, false), opts)
    await settle()
    cA.voice.toggle()
    await settle()
    ui.renderComposer(makeState(activeThread, false), opts).voice.toggle()
    await settle()
    const startA = ui.sent.find(m => m.type === "voice.stt.start")!
    ui.setHoldMicrotasks(true)
    ui.emit({ type: "voice.stt.result", sessionId: startA.sessionId, text: "late A" })
    await settle()
    assert.ok(ui.heldMicrotasks.length >= 1)
    // Switch to Thread B and start a NEW recording on Thread B before draining A's callbacks!
    activeThread = "thread-b"
    textRef.current = drafts["thread-b"]
    const cB = ui.renderComposer(makeState(activeThread, false), opts)
    await settle()
    cB.voice.toggle()
    await settle()
    const bBeforeDrain = ui.renderComposer(makeState(activeThread, false), opts)
    assert.equal(bBeforeDrain.voice.phase, "listening")
    ui.setHoldMicrotasks(false)
    ui.flushHeldMicrotasks()
    await settle()
    const bAfterDrain = ui.renderComposer(makeState(activeThread, false), opts)
    assert.equal(
      bAfterDrain.voice.phase,
      "listening",
      "R34-P1-01: stale Thread A finalization microtask MUST NOT stop Thread B's active recording",
    )
    assert.equal(drafts["thread-b"], "B0")
  }

  // 4. R34-P1-02: Accidental <300ms page PTT tap while composer recognition is `processing`
  //    MUST NOT emit `voice.stt.abort` or cancel composer dictation!
  {
    const ui = harness(undefined, true)
    const textRef = { current: "draft-A" }
    const st = makeState("thread-a", false)
    const opts = {
      textRef,
      setText: (v: string | ((prev: string) => string)) => {
        textRef.current = typeof v === "function" ? v(textRef.current) : v
      },
    }
    const c1 = ui.renderComposer(st, opts)
    await settle()
    c1.voice.toggle()
    await settle()
    ui.renderComposer(st, opts).voice.toggle()
    await settle()
    ui.renderComposer(st, opts)
    // Accidental <300ms page tap (down + immediate up) while composer is `processing`!
    ui.emit({ type: "voice.ptt.from_page", kind: "down", pageTarget: { tabId: 11, url: "https://a.example/", targetToken: "tok-tap" } })
    ui.emit({ type: "voice.ptt.from_page", kind: "up" })
    await settle()
    assert.equal(
      ui.sent.filter(m => m.type === "voice.stt.abort").length,
      0,
      "R34-P1-02: accidental page PTT tap MUST NOT abort active composer recognition",
    )
    const start = ui.sent.find(m => m.type === "voice.stt.start")!
    ui.emit({ type: "voice.stt.result", sessionId: start.sessionId, text: "finished" })
    await settle()
    ui.renderComposer(st, opts)
    assert.equal(textRef.current, "draft-A finished")
  }

  // 5. R34-P1-03: Dismissing a thread reference while composer recognition is pending
  //    MUST NOT resurrect the dismissed ref or old text on completion!
  {
    const ui = harness(undefined, true)
    const textRef = { current: "@「Spec」 draft" }
    let refs = [{ id: "t2", title: "Spec" }]
    let draftRev = 1
    const st = makeState("thread-a", false)
    const opts = {
      textRef,
      setText: (v: string | ((prev: string) => string)) => {
        draftRev += 1
        textRef.current = typeof v === "function" ? v(textRef.current) : v
      },
      getDraftProvenance: () => ({
        owner: "thread-a",
        provenance: { privateMaterial: true, sourceTaints: 2, threadRefs: [...refs] },
      }),
      applyDraftWithProvenance: (t: string, p: any) => {
        draftRev += 1
        textRef.current = t
        // Mirrors App.tsx: preserve live `refs`, never resurrect dismissed refs!
        assert.equal(p.threadRefs, undefined, "R34-P1-03: dictation completion MUST NOT pass stale threadRefs")
      },
      getDraftRevision: () => draftRev,
    }
    const c1 = ui.renderComposer(st, opts)
    await settle()
    c1.voice.toggle()
    await settle()
    ui.renderComposer(st, opts).voice.toggle()
    await settle()
    // User dismisses `@「Spec」` while ASR is pending!
    refs = []
    textRef.current = "draft"
    draftRev += 1
    ui.renderComposer(st, opts)
    const start = ui.sent.find(m => m.type === "voice.stt.start")!
    ui.emit({ type: "voice.stt.result", sessionId: start.sessionId, text: "spoken" })
    await settle()
    ui.renderComposer(st, opts)
    assert.equal(textRef.current, "draft spoken", "R34-P1-03: completion MUST merge onto post-dismissal draft")
    assert.deepEqual(refs, [], "R34-P1-03: dismissed threadRefs MUST stay empty")
  }

  // 6. R34-P1-04: `voice.refine.request` returning `{ ok: false }` MUST settle out of
  //    `refining` immediately and commit raw transcript for page PTT!
  {
    const ui = harness(undefined, true, { refineReply: { ok: false } })
    const textRef = { current: "draft-A" }
    const st = makeState("thread-a", true)
    const opts = {
      textRef,
      setText: (v: string | ((prev: string) => string)) => {
        textRef.current = typeof v === "function" ? v(textRef.current) : v
      },
    }
    ui.renderComposer(st, opts)
    await settle()
    ui.emit({ type: "voice.ptt.from_page", kind: "down", pageTarget: { tabId: 11, url: "https://a.example/", targetToken: "tok-ref" } })
    await new Promise(r => setTimeout(r, 330))
    for (const t of ui.timers.splice(0)) if (t.ms <= 500) t.fn()
    await settle()
    ui.renderComposer(st, opts)
    ui.emit({ type: "voice.ptt.from_page", kind: "up" })
    await settle()
    const start = ui.sent.find(m => m.type === "voice.stt.start")!
    ui.emit({ type: "voice.stt.result", sessionId: start.sessionId, text: "raw page text" })
    await settle()
    const settled = ui.renderComposer(st, opts)
    assert.equal(settled.voice.phase, "idle", "R34-P1-04: negative refine ACK MUST exit refining cleanly")
    const inserts = ui.sent.filter(m => m.type === "voice.ptt.insert_text")
    assert.equal(inserts.length, 1, "R34-P1-04: negative refine ACK MUST fall back to raw page insertion")
    assert.equal(inserts[0].text, "raw page text")
    assert.deepEqual(inserts[0].pageTarget, { tabId: 11, url: "https://a.example/", targetToken: "tok-ref" })
    assert.equal(textRef.current, "draft-A")
  }

  // 7. R34-P0-03 & R35-P0-03: Actual background `voice.ptt.page_chord` + `voice.ptt.insert_text`
  //    + REAL `BrowserBridge.insertBoundPageText` + REAL `TabQueue`!
  //    (a) Missing `pageDocId` rejected at admission;
  //    (b) Occupied tab 11 queue + D1->D2 replacement BEFORE queue release -> ZERO writes to D2!
  //    (c) Tab switch / URL nav / doc reload rejected;
  //    (d) Matching doc succeeds atomically in one turn via `voice.ptt.commit_text`; replay rejected!
  {
    const { TabQueue } = await import("../src/background/tab-queue")
    const { BrowserBridge } = await import("../src/background/browser-bridge")
    const bgFile = path.resolve(process.cwd(), "src/background/index.ts")
    const bgSrc = fs.readFileSync(bgFile, "utf8")
    const helperStart = bgSrc.indexOf("type BoundPagePttTarget =")
    const helperEnd = bgSrc.indexOf("function stripUrlFragment", helperStart)
    const stripEnd = bgSrc.indexOf("\n}", helperEnd) + 2
    const caseStart = bgSrc.indexOf('case "voice.ptt.page_chord":')
    const caseEnd = bgSrc.indexOf('case "thread_graph.prepare":', caseStart)
    assert.ok(helperStart > 0 && caseStart > 0 && caseEnd > caseStart)
    const snippet =
      bgSrc.slice(helperStart, stripEnd) +
      "\nfunction dispatchBg(message: any, sender: any, sendResponse: (r: any) => void) {\n" +
      "  switch (message.type) {\n" +
      bgSrc.slice(caseStart, caseEnd) +
      "\n  }\n}\n"
    const js = ts.transpileModule(snippet, {
      compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.CommonJS },
    }).outputText

    let activeTab: { id: number; url: string } = { id: 11, url: "https://a.example/form" }
    let liveDocId = "doc-D1"
    const docWrites: Array<{ docId: string; text: string; channel: "dom" | "cdp" }> = []
    let forceUnsupportedDom = false
    const forwarded: any[] = []
    const prevChrome = (globalThis as any).chrome
    const fakeChrome: any = {
      runtime: {
        id: "ext-test-id",
        lastError: undefined,
        sendMessage: (m: any) => { forwarded.push(m) },
      },
      tabs: {
        query: (_q: any, cb?: (tabs: any[]) => void) => {
          const rows = [activeTab]
          if (cb) { cb(rows); return }
          return Promise.resolve(rows)
        },
        sendMessage: (_tabId: number, msg: any, cb?: (res: any) => void) => {
          let reply: any
          if (msg?.type === "voice.ptt.commit_text") {
            const sameDoc = msg.docId === liveDocId && activeTab.url.split("#")[0] === msg.expectedUrl
            if (!sameDoc) {
              reply = { ok: false, sameDoc: false, url: activeTab.url, editable: true }
            } else if (forceUnsupportedDom) {
              reply = { ok: false, sameDoc: true, url: activeTab.url, editable: true, unsupported: true }
            } else {
              docWrites.push({ docId: liveDocId, text: msg.text, channel: "dom" })
              reply = { ok: true, sameDoc: true, url: activeTab.url, editable: true, inserted: true }
            }
          } else if (msg?.type === "voice.ptt.verify_doc") {
            const sameDoc = msg.docId === liveDocId && activeTab.url.split("#")[0] === activeTab.url.split("#")[0]
            reply = { ok: true, sameDoc, url: activeTab.url, editable: true }
          } else {
            reply = { ok: false }
          }
          if (cb) { cb(reply); return }
          return Promise.resolve(reply)
        },
      },
      debugger: {
        attach: (_t: any, _v: string, cb: () => void) => cb(),
        sendCommand: (_t: any, method: string, params: any, cb: (r: any) => void) => {
          if (method === "Input.insertText") {
            docWrites.push({ docId: liveDocId, text: params.text, channel: "cdp" })
          }
          cb({})
        },
        onDetach: { addListener() {} },
      },
    }
    ;(globalThis as any).chrome = fakeChrome
    try {
      const realBridge = new BrowserBridge()
      const tabQueue = (realBridge as any).tabQueue as InstanceType<typeof TabQueue>
      const ctx: any = { chrome: fakeChrome, browserBridge: realBridge }
      vm.runInNewContext(js, ctx)
      const callBg = (msg: any, sender: any = {}) =>
        new Promise<any>(resolve => ctx.dispatchBg(msg, sender, resolve))

      // (a) Missing `pageDocId` MUST be rejected at admission!
      const missingDoc = await callBg(
        { type: "voice.ptt.page_chord", kind: "down", pageUrl: "https://a.example/form" },
        { tab: { id: 11, url: "https://a.example/form" }, frameId: 0 },
      )
      assert.equal(missingDoc.ok, false, "R35-P0-03: chord without pageDocId MUST be rejected at admission")
      assert.equal(missingDoc.error, "missing_document_identity")

      // (b) R35-P0-03 exact TabQueue race:
      //     1. Occupy tab 11's real TabQueue
      //     2. Start PTT on D1 -> submit insert_text while queue is occupied
      //     3. Replace D1 with D2 while queued
      //     4. Release queue -> ZERO writes to D2!
      activeTab = { id: 11, url: "https://a.example/form" }
      liveDocId = "doc-D1"
      const downQueued = await callBg(
        { type: "voice.ptt.page_chord", kind: "down", pageDocId: "doc-D1", pageUrl: "https://a.example/form" },
        { tab: { id: 11, url: "https://a.example/form" }, frameId: 0 },
      )
      assert.equal(downQueued.ok, true)
      let releaseQueue!: () => void
      const queueEntered = new Promise<void>(entered => {
        void tabQueue.run(11, () => {
          entered()
          return new Promise<void>(resolve => { releaseQueue = resolve })
        })
      })
      await queueEntered
      const insertPromise = callBg({
        type: "voice.ptt.insert_text",
        text: "secret for D1",
        sessionId: "sess-queue",
        pageTarget: downQueued.pageTarget,
      })
      liveDocId = "doc-D2"
      assert.equal(docWrites.length, 0, "R35-P0-03: zero writes before queue releases")
      releaseQueue()
      const resQueueRace = await insertPromise
      assert.equal(resQueueRace.ok, false, "R35-P0-03: D1->D2 replacement while queued MUST reject")
      assert.equal(resQueueRace.error, "target_document_changed")
      assert.equal(resQueueRace.targetChanged, true)
      assert.equal(docWrites.length, 0, "R35-P0-03: replacement document D2 MUST NEVER receive D1's text")

      // (c) Tab switch -> rejected with zero writes!
      liveDocId = "doc-D1"
      const down1 = await callBg(
        { type: "voice.ptt.page_chord", kind: "down", pageDocId: "doc-D1", pageUrl: "https://a.example/form" },
        { tab: { id: 11, url: "https://a.example/form" }, frameId: 0 },
      )
      activeTab = { id: 22, url: "https://b.example/" }
      const resTabSwitch = await callBg({
        type: "voice.ptt.insert_text",
        text: "note",
        sessionId: "sess-1",
        pageTarget: down1.pageTarget,
      })
      assert.equal(resTabSwitch.ok, false)
      assert.equal(resTabSwitch.error, "target_tab_changed")
      assert.equal(docWrites.length, 0)

      // (d) URL navigation -> rejected with zero writes!
      activeTab = { id: 11, url: "https://a.example/form" }
      const down2 = await callBg(
        { type: "voice.ptt.page_chord", kind: "down", pageDocId: "doc-D1", pageUrl: "https://a.example/form" },
        { tab: { id: 11, url: "https://a.example/form" }, frameId: 0 },
      )
      activeTab = { id: 11, url: "https://a.example/other" }
      const resNav = await callBg({
        type: "voice.ptt.insert_text",
        text: "note",
        sessionId: "sess-2",
        pageTarget: down2.pageTarget,
      })
      assert.equal(resNav.ok, false)
      assert.equal(resNav.error, "target_document_changed")
      assert.equal(docWrites.length, 0)

      // (e) Matching tab + URL + docId succeeds atomically ONCE; replay rejected!
      activeTab = { id: 11, url: "https://a.example/form" }
      liveDocId = "doc-D1"
      const down4 = await callBg(
        { type: "voice.ptt.page_chord", kind: "down", pageDocId: "doc-D1", pageUrl: "https://a.example/form" },
        { tab: { id: 11, url: "https://a.example/form" }, frameId: 0 },
      )
      const resOk = await callBg({
        type: "voice.ptt.insert_text",
        text: "exact note",
        sessionId: "sess-4",
        pageTarget: down4.pageTarget,
      })
      assert.equal(resOk.ok, true)
      assert.deepEqual(docWrites, [{ docId: "doc-D1", text: "exact note", channel: "dom" }])
      const resReplay = await callBg({
        type: "voice.ptt.insert_text",
        text: "replay",
        sessionId: "sess-4",
        pageTarget: down4.pageTarget,
      })
      assert.equal(resReplay.ok, false)
      assert.equal(resReplay.error, "target_unbound")
      assert.equal(docWrites.length, 1)
    } finally {
      ;(globalThis as any).chrome = prevChrome
    }
  }
})

test("R35-P0-01, R35-P0-02, R35-P0-04, R35-P1-01 & R35-P1-02: React 18 deferred/batched voice lifecycle, gesture generation ownership, engine abort precedence, and draft sync", async () => {
  const makeState = (activeThreadId: string | null, extra: Record<string, unknown> = {}) => {
    return {
      activeThreadId,
      connectionState: "connected",
      voiceInputEnabled: true,
      voicePrivacyAckV1: true,
      voicePrivacyAckV2: true,
      voicePrivacyAckV3: true,
      voiceDictationMode: "classic",
      voiceRealtimeStreaming: false,
      asrRefinerEnabled: true,
      dictationHotkeyEnabled: true,
      dictationHotkeyChord: "Alt+Space",
      voiceSoundEffects: false,
      meetingCaptureActive: false,
      voiceSystemState: null,
      voiceModel: {
        sttEngine: "local",
        localModelId: "medium",
        autoFallbackToBrowser: false,
        models: { medium: { status: "ready" } },
        binary: { status: "ready" },
      },
      ...extra,
    }
  }

  // 1. R35-P0-01 Trace A: page PTT arms 300ms -> pending permission -> meeting capture activates -> release -> permission resolves -> ZERO mic starts!
  {
    let resolvePerm!: (v: { state: string }) => void
    let permQueries = 0
    const ui = harness(
      { query: () => { permQueries += 1; return new Promise(r => { resolvePerm = r }) } },
      true,
    )
    let st = makeState("thread-a")
    const opts = { textRef: { current: "" }, setText() {} }
    ui.renderComposer(st, opts)
    await settle()
    ui.emit({ type: "voice.ptt.from_page", kind: "down", pageTarget: { tabId: 11, url: "https://a.example/", targetToken: "tok-mtg" } })
    await new Promise(r => setTimeout(r, 330))
    ui.runActiveTimers(500)
    await settle()
    assert.equal(permQueries, 1)
    st = makeState("thread-a", { meetingCaptureActive: true })
    ui.renderComposer(st, opts)
    ui.emit({ type: "voice.ptt.from_page", kind: "up" })
    resolvePerm({ state: "granted" })
    await settle()
    const after = ui.renderComposer(st, opts)
    assert.equal(ui.microphoneOpens(), 0, "R35-P0-01 Trace A: meeting capture + release MUST suppress pending mic start")
    assert.equal(after.voice.phase, "idle")
  }

  // 2. R35-P0-01 Trace B: sidepanel chord down in Thread A -> switch to Thread B before 300ms -> timer fires -> ZERO mic starts & ZERO drafts on Thread B!
  {
    const ui = harness(undefined, true)
    let st = makeState("thread-a")
    const textRef = { current: "" }
    const drafts: string[] = []
    const opts = {
      textRef,
      setText: (v: any) => {
        textRef.current = typeof v === "function" ? v(textRef.current) : v
        drafts.push(textRef.current)
      },
    }
    ui.renderComposer(st, opts)
    await settle()
    ui.dispatchWindow("keydown", {
      key: " ",
      code: "Space",
      altKey: true,
      ctrlKey: false,
      metaKey: false,
      shiftKey: false,
      repeat: false,
      preventDefault() {},
      stopPropagation() {},
    })
    st = makeState("thread-b")
    ui.renderComposer(st, opts)
    await new Promise(r => setTimeout(r, 330))
    ui.runActiveTimers(500)
    await settle()
    assert.equal(ui.microphoneOpens(), 0, "R35-P0-01 Trace B: thread switch MUST cancel armed 300ms PTT timer")
    assert.deepEqual(drafts, [])
  }

  // 3. R35-P0-01 Pending-permission thread switch: hold on Thread A -> pending permission -> switch to Thread B -> next hold in Thread B MUST issue fresh permission request!
  {
    const resolvers: Array<(v: { state: string }) => void> = []
    const ui = harness(
      { query: () => new Promise(r => { resolvers.push(r) }) },
      true,
    )
    let st = makeState("thread-a")
    const opts = { textRef: { current: "" }, setText() {} }
    ui.renderComposer(st, opts)
    await settle()
    ui.emit({ type: "voice.ptt.from_page", kind: "down", pageTarget: { tabId: 11, url: "https://a.example/", targetToken: "tok-a" } })
    await new Promise(r => setTimeout(r, 330))
    ui.runActiveTimers(500)
    assert.equal(resolvers.length, 1)
    st = makeState("thread-b")
    ui.renderComposer(st, opts)
    ui.emit({ type: "voice.ptt.from_page", kind: "down", pageTarget: { tabId: 11, url: "https://a.example/", targetToken: "tok-b" } })
    await new Promise(r => setTimeout(r, 330))
    ui.runActiveTimers(500)
    assert.equal(resolvers.length, 2, "R35-P0-01: next hold after pending-permission thread switch MUST issue a fresh permission request")
    resolvers[0]({ state: "granted" })
    await settle()
    assert.equal(ui.microphoneOpens(), 0, "R35-P0-01: stale Thread A permission MUST NOT start")
    resolvers[1]({ state: "granted" })
    await settle()
    assert.equal(ui.microphoneOpens(), 1, "R35-P0-01: fresh Thread B permission MUST start cleanly")
  }

  // 4. R35-P0-02: Web Speech `USER_TOGGLE_STOP -> ENGINE_ERROR("aborted") -> ENGINE_END` AND held `ENGINE_RESULT` microtask fenced by `ENGINE_ERROR("aborted")`!
  {
    const ui = harness(undefined, false, { holdMicrotasks: true })
    const st = makeState("thread-a", {
      asrRefinerEnabled: false,
      voiceModel: { sttEngine: "browser", localModelId: "medium", models: {}, binary: { status: "ready" } },
    })
    const textRef = { current: "prefix" }
    const opts = {
      textRef,
      setText: (v: any) => { textRef.current = typeof v === "function" ? v(textRef.current) : v },
    }
    const c = ui.renderComposer(st, opts)
    await settle()
    c.voice.toggle()
    await settle()
    const sr = ui.speechInstances[ui.speechInstances.length - 1]
    assert.ok(sr, "expected browser SpeechRecognition instance")
    sr.onstart?.()
    sr.onresult?.({
      resultIndex: 0,
      results: [{ isFinal: true, 0: { transcript: "spoken" }, length: 1 }],
    })
    ui.renderComposer(st, opts).voice.toggle()
    sr.onerror?.({ error: "aborted" })
    sr.onend?.()
    ui.flushHeldMicrotasks()
    await settle()
    assert.equal(textRef.current, "prefix", "R35-P0-02: engine abort after stop MUST suppress both ENGINE_END commit AND held ENGINE_RESULT microtask")
    assert.equal(ui.sent.filter(m => m.type === "voice.ptt.insert_text").length, 0)
  }

  // 5. R35-P0-04: Deferred React 18 state updates — `START_REFINE` + `abortForChatStop()` BEFORE commit + late `voice.refine.result` -> ZERO page insertion, phase stays `idle`!
  {
    const opts = { textRef: { current: "draft-A" }, setText() {} }
    const st = makeState("thread-a")
    const uiRace = harness(undefined, true, { deferStateUpdates: true })
    uiRace.renderComposer(st, opts)
    await settle()
    uiRace.emit({ type: "voice.ptt.from_page", kind: "down", pageTarget: { tabId: 11, url: "https://a.example/", targetToken: "tok-race" } })
    await new Promise(r => setTimeout(r, 330))
    uiRace.runActiveTimers(500)
    await settle()
    const apiLive = uiRace.renderComposer(st, opts)
    uiRace.emit({ type: "voice.ptt.from_page", kind: "up" })
    await settle()
    const startRace = uiRace.sent.find(m => m.type === "voice.stt.start")!
    uiRace.emit({ type: "voice.stt.result", sessionId: startRace.sessionId, text: "raw page" })
    await settle()
    const refRace = uiRace.sent.find(m => m.type === "voice.refine.request")!
    assert.ok(refRace, "R35-P0-04: refine request issued before React commit")
    // Invoke Stop BEFORE flushing deferred React state updates!
    apiLive.voice.abortForChatStop()
    const afterStop = uiRace.renderComposer(st, opts)
    assert.equal(afterStop.voice.phase, "idle", "R35-P0-04: Stop before deferred START_REFINE commit MUST land in idle")
    assert.ok(uiRace.sent.some(m => m.type === "voice.refine.abort"), "R35-P0-04: Stop MUST send voice.refine.abort")
    uiRace.emit({
      type: "voice.refine.result",
      sessionId: refRace.sessionId,
      refineGen: refRace.refineGen,
      text: "corrected",
      unchanged: false,
    })
    await settle()
    assert.equal(
      uiRace.sent.filter(m => m.type === "voice.ptt.insert_text").length,
      0,
      "R35-P0-04: late refine result after Stop MUST NEVER emit voice.ptt.insert_text",
    )
  }

  // 6. R35-P1-01 Case 1 (superseding composer click) & Case 2 (double-tap lock retains fresh pageTarget)
  {
    const resolvers: Array<(v: { state: string }) => void> = []
    const ui = harness({ query: () => new Promise(r => { resolvers.push(r) }) }, true)
    const st = makeState("thread-a")
    const opts = { textRef: { current: "" }, setText() {} }
    const comp = ui.renderComposer(st, opts)
    await settle()
    ui.emit({ type: "voice.ptt.from_page", kind: "down", pageTarget: { tabId: 11, url: "https://a.example/", targetToken: "tok-sup" } })
    await new Promise(r => setTimeout(r, 330))
    ui.runActiveTimers(500)
    assert.equal(resolvers.length, 1)
    comp.voice.toggle()
    assert.equal(resolvers.length, 2)
    ui.emit({ type: "voice.ptt.from_page", kind: "up" })
    resolvers[0]({ state: "granted" })
    resolvers[1]({ state: "granted" })
    await settle()
    assert.equal(ui.microphoneOpens(), 1, "R35-P1-01: releasing superseded hold MUST NOT cancel newer composer start")

    const ui2 = harness(undefined, true)
    const st2 = makeState("thread-a", { asrRefinerEnabled: false })
    ui2.renderComposer(st2, { textRef: { current: "" }, setText() {} })
    await settle()
    ui2.emit({ type: "voice.ptt.from_page", kind: "down", pageTarget: { tabId: 11, url: "https://a.example/", targetToken: "tok-tap1" } })
    ui2.emit({ type: "voice.ptt.from_page", kind: "up" })
    const freshTarget = { tabId: 11, url: "https://a.example/", targetToken: "tok-tap2" }
    ui2.emit({ type: "voice.ptt.from_page", kind: "down", pageTarget: freshTarget })
    await settle()
    ui2.renderComposer(st2, { textRef: { current: "" }, setText() {} })
    ui2.emit({ type: "voice.ptt.from_page", kind: "down" })
    await settle()
    const start2 = ui2.sent.find(m => m.type === "voice.stt.start")!
    ui2.emit({ type: "voice.stt.result", sessionId: start2.sessionId, text: "locked speech" })
    await settle()
    const ins = ui2.sent.filter(m => m.type === "voice.ptt.insert_text")
    assert.equal(ins.length, 1, "R35-P1-01: double-tap lock MUST insert into page")
    assert.deepEqual(ins[0].pageTarget, freshTarget, "R35-P1-01: double-tap lock MUST carry fresh pageTarget")
  }

  // 7. R35-P1-02: Deferred/batched updates + App-equivalent sync draft/revision lifecycle
  {
    const runDraftCase = async (mode: "render_between" | "batched_refine" | "batched_no_refine" | "mid_edit") => {
      const ui = harness(undefined, true, { deferStateUpdates: true })
      const st = makeState("thread-a", { asrRefinerEnabled: mode !== "batched_no_refine" })
      const textRef = { current: "prefix" }
      let userRev = 0
      const opts = {
        textRef,
        getDraftRevision: () => userRev,
        getDraftProvenance: () => ({ owner: "thread-a", provenance: {} }),
        applyDraftWithProvenance: (nextText: string) => {
          textRef.current = nextText
        },
        setText: (v: any) => {
          textRef.current = typeof v === "function" ? v(textRef.current) : v
          userRev += 1
        },
      }
      if (mode === "mid_edit") {
        const uiCont = harness(undefined, false, { deferStateUpdates: true })
        const stCont = makeState("thread-a", {
          asrRefinerEnabled: true,
          voiceModel: { sttEngine: "browser", localModelId: "medium", models: {}, binary: { status: "ready" } },
        })
        uiCont.renderComposer(stCont, opts).voice.toggle()
        await settle()
        const sr = uiCont.speechInstances[uiCont.speechInstances.length - 1]
        sr.onstart?.()
        sr.onresult?.({
          resultIndex: 0,
          results: [{ isFinal: true, 0: { transcript: "spoken" }, length: 1 }],
        })
        await settle()
        assert.equal(textRef.current, "prefix spoken")
        opts.setText("user replacement")
        sr.onend?.()
        await settle()
        assert.equal(textRef.current, "user replacement", "R35-P1-02: user replacement MUST be preserved")
        assert.equal(
          uiCont.sent.filter(m => m.type === "voice.refine.request").length,
          0,
          "R35-P1-02: empty remaining voice span MUST NEVER submit user's replacement text for refinement",
        )
        return
      }
      ui.renderComposer(st, opts).voice.toggle()
      await settle()
      ui.renderComposer(st, opts).voice.toggle()
      await settle()
      const start = ui.sent.find(m => m.type === "voice.stt.start")!
      ui.emit({ type: "voice.stt.result", sessionId: start.sessionId, text: "spoken" })
      if (mode === "render_between") {
        await settle()
        ui.renderComposer(st, opts)
      }
      await settle()
      const refReqs = ui.sent.filter(m => m.type === "voice.refine.request")
      assert.equal(textRef.current, "prefix spoken", `R35-P1-02 (${mode}): draft MUST stay "prefix spoken"`)
      if (mode === "batched_no_refine") {
        assert.equal(refReqs.length, 0)
      } else {
        assert.equal(refReqs.length, 1, `R35-P1-02 (${mode}): expected exactly 1 refine request`)
        assert.equal(refReqs[0].text, "spoken", `R35-P1-02 (${mode}): refine input MUST be ONLY dictated "spoken", never existing prefix`)
      }
    }
    await runDraftCase("render_between")
    await runDraftCase("batched_refine")
    await runDraftCase("batched_no_refine")
    await runDraftCase("mid_edit")
  }
})

test("R36-P0-01..03 & R36-P1-01..04: retry-from-error/escalation/hotkey-cleanup ownership, fail-closed DOM insertion & scroll, flushed-final retraction, no-speech sessionId/unmount refine abort, continuous hold preservation, and single-owner page PTT", async () => {
  const makeState = (activeThreadId: string | null, extra: Record<string, unknown> = {}) => {
    return {
      activeThreadId,
      connectionState: "connected",
      voiceInputEnabled: true,
      voicePrivacyAckV1: true,
      voicePrivacyAckV2: true,
      voicePrivacyAckV3: true,
      voiceDictationMode: "classic",
      voiceRealtimeStreaming: false,
      asrRefinerEnabled: true,
      dictationHotkeyEnabled: true,
      dictationHotkeyChord: "Alt+Space",
      voiceSoundEffects: false,
      meetingCaptureActive: false,
      voiceSystemState: null,
      voiceModel: {
        sttEngine: "local",
        localModelId: "medium",
        autoFallbackToBrowser: false,
        models: { medium: { status: "ready" } },
        binary: { status: "ready" },
      },
      ...extra,
    }
  }

  // 1. R36-P0-02: `isEditableTarget` rejects readOnly/disabled inputs, AND `insertBoundPageText`
  //    fails closed (`TYPE_UNSUPPORTED_EDITOR`) with ZERO CDP `Input.insertText` fallback!
  {
    const { isEditableTarget } = await import("../src/sidepanel/voice/insert-target")
    assert.equal(isEditableTarget({ tagName: "INPUT", readOnly: true } as any), false)
    assert.equal(isEditableTarget({ tagName: "TEXTAREA", disabled: true } as any), false)
    assert.equal(isEditableTarget({ tagName: "INPUT", readOnly: false, disabled: false } as any), true)

    const { BrowserBridge } = await import("../src/background/browser-bridge")
    const prevChrome = (globalThis as any).chrome
    let cdpInsertCalls = 0
    const fakeChrome: any = {
      runtime: { id: "ext-test-id", lastError: undefined },
      tabs: {
        query: (_q: any, cb?: (tabs: any[]) => void) => {
          const rows = [{ id: 11, url: "https://a.example/form" }]
          if (cb) { cb(rows); return }
          return Promise.resolve(rows)
        },
        sendMessage: (_tabId: number, msg: any, cb?: (res: any) => void) => {
          const reply =
            msg?.type === "voice.ptt.commit_text"
              ? { ok: false, sameDoc: true, url: "https://a.example/form", editable: true, unsupported: true }
              : { ok: false }
          if (cb) { cb(reply); return }
          return Promise.resolve(reply)
        },
      },
      debugger: {
        attach: (_t: any, _v: string, cb: () => void) => cb(),
        sendCommand: (_t: any, method: string, _params: any, cb: (r: any) => void) => {
          if (method === "Input.insertText") cdpInsertCalls += 1
          cb({})
        },
        onDetach: { addListener() {} },
      },
    }
    ;(globalThis as any).chrome = fakeChrome
    try {
      const bridge = new BrowserBridge()
      const res = await bridge.insertBoundPageText({
        tabId: 11,
        expectedUrl: "https://a.example/form",
        expectedDocId: "doc-D1",
        text: "secret",
      })
      assert.equal(res.ok, false)
      assert.equal(res.error, "TYPE_UNSUPPORTED_EDITOR")
      assert.equal(cdpInsertCalls, 0, "R36-P0-02: unsupported editor MUST NEVER fall back to tab-scoped CDP Input.insertText")
    } finally {
      ;(globalThis as any).chrome = prevChrome
    }
  }

  // 2. R36-P0-03: Real `BrowserBridge.execute("scroll", ...)` stops IMMEDIATELY with
  //    `outcome_unknown: true, dispatched: true` on any post-dispatch drop/reject/connection loss
  //    with ZERO fallback mouseWheel/PageDown/chrome.scripting replays!
  {
    const { BrowserBridge } = await import("../src/background/browser-bridge")
    const { browserSiteTarget } = await import("../src/background/browser-site-target")
    const runScrollScenario = async (scenario: "runtime_drops" | "keyup_rejects" | "conn_dies") => {
      const prevChrome = (globalThis as any).chrome
      const cdpMethods: string[] = []
      let scriptingCalls = 0
      let connAlive = true
      const fakeChrome: any = {
        runtime: { lastError: undefined },
        tabs: {
          get: async (id: number) => ({ id, url: "https://example.com/feed", active: true }),
        },
        scripting: {
          executeScript: async () => {
            scriptingCalls += 1
            return [{ result: { mode: "window", moved: true, deltaRequested: 400 } }]
          },
        },
        debugger: {
          attach: (_t: any, _v: string, cb?: () => void) => {
            if (cb) { cb(); return }
            return Promise.resolve()
          },
          getTargets: async () => [{ tabId: 11, attached: false }],
          sendCommand: (_t: any, method: string, params: any, cb?: (r: any) => void) => {
            cdpMethods.push(method === "Input.dispatchKeyEvent" ? `${method}:${params.type}` : method === "Input.dispatchMouseEvent" ? `${method}:${params.type}` : method)
            const finish = (err: Error | null, res?: any) => {
              if (cb) {
                if (err) { fakeChrome.runtime.lastError = { message: err.message }; cb(undefined); fakeChrome.runtime.lastError = undefined }
                else cb(res)
                return
              }
              return err ? Promise.reject(err) : Promise.resolve(res)
            }
            if (method === "Runtime.evaluate") {
              if (scenario === "runtime_drops") return finish(new Error("detached after scrollY 0->400"))
              if (scenario === "conn_dies") {
                connAlive = false
                return finish(null, { result: { type: "object", value: { mode: "window", moved: false, before: 0, after: 0, windowScrollY: 0, deltaRequested: 400 } } })
              }
              return finish(null, { result: { type: "object", value: { mode: "window", moved: false, before: 0, after: 0, windowScrollY: 0, deltaRequested: 400 } } })
            }
            if (method === "Input.dispatchMouseEvent") {
              return finish(null, {})
            }
            if (method === "Input.dispatchKeyEvent" && params.type === "keyDown") {
              return finish(null, {})
            }
            if (method === "Input.dispatchKeyEvent" && params.type === "keyUp") {
              if (scenario === "keyup_rejects") return finish(new Error("target closed during keyUp"))
              return finish(null, {})
            }
            return finish(null, {})
          },
          onDetach: { addListener() {} },
        },
      }
      ;(globalThis as any).chrome = fakeChrome
      try {
        const site = await browserSiteTarget(11, "https://example.com/feed")
        assert.ok(site?.navigation_key)
        const bridge = new BrowserBridge()
        const res = await bridge.execute(
          "scroll",
          { tabId: 11, deltaY: 400 },
          undefined,
          undefined,
          { native: true, current: () => connAlive, navigationKey: site!.navigation_key },
        )
        return { res, cdpMethods, scriptingCalls }
      } finally {
        ;(globalThis as any).chrome = prevChrome
      }
    }

    const r1 = await runScrollScenario("runtime_drops")
    assert.equal(r1.res.success, false)
    assert.equal(r1.res.dispatched, true)
    assert.equal(r1.res.outcome_unknown, true)
    assert.deepEqual(
      r1.cdpMethods.filter(m => m !== "Page.enable"),
      ["Runtime.evaluate"],
      "R36-P0-03: dropped Runtime.evaluate MUST NOT replay mouseWheel or PageDown",
    )
    assert.equal(r1.scriptingCalls, 0, "R36-P0-03: dropped Runtime.evaluate MUST NOT replay chrome.scripting")

    const r2 = await runScrollScenario("keyup_rejects")
    assert.equal(r2.res.success, false)
    assert.equal(r2.res.dispatched, true)
    assert.equal(r2.res.outcome_unknown, true)
    assert.deepEqual(
      r2.cdpMethods.filter(m => m !== "Page.enable"),
      ["Runtime.evaluate", "Input.dispatchMouseEvent:mouseWheel", "Input.dispatchKeyEvent:keyDown", "Input.dispatchKeyEvent:keyUp"],
    )
    assert.equal(r2.scriptingCalls, 0, "R36-P0-03: failed keyUp MUST NOT replay chrome.scripting or report earlier success")

    const r3 = await runScrollScenario("conn_dies")
    assert.equal(r3.res.success, false)
    assert.equal(r3.res.dispatched, true)
    assert.equal(r3.res.outcome_unknown, true)
    assert.deepEqual(
      r3.cdpMethods.filter(m => m !== "Page.enable"),
      ["Runtime.evaluate"],
      "R36-P0-03: dead connection after Runtime.evaluate MUST halt immediately",
    )
    assert.equal(r3.scriptingCalls, 0)
  }

  // 3. R36-P0-01 Trace A: offline start (`phase === "error"`) -> reconnect -> page hold (pending perm) -> release -> resolve perm -> ZERO speech starts!
  {
    let resolvePerm!: (v: { state: string }) => void
    const ui = harness(
      { query: () => new Promise(r => { resolvePerm = r }) },
      false,
      { initialOnLine: false },
    )
    const st = makeState("thread-a", {
      voiceModel: { sttEngine: "browser", localModelId: "medium", models: {}, binary: { status: "ready" } },
    })
    const opts = { textRef: { current: "" }, setText() {} }
    const comp = ui.renderComposer(st, opts)
    await settle()
    // Offline toggle puts voice session into `phase === "error"`
    comp.voice.toggle()
    const afterErr = ui.renderComposer(st, opts)
    assert.equal(afterErr.voice.phase, "error")
    // Reconnect and hold page PTT while mic permission is still pending
    ui.setOnLine(true)
    ui.emit({ type: "voice.ptt.from_page", kind: "down", pageTarget: { tabId: 11, url: "https://a.example/", targetToken: "tok-err-retry" } })
    await new Promise(r => setTimeout(r, 330))
    ui.runActiveTimers(500)
    assert.ok(resolvePerm, "R36-P0-01 Trace A: retry from phase=error must reach permission lookup")
    // Release BEFORE permission resolves -> must cancel pending start!
    ui.emit({ type: "voice.ptt.from_page", kind: "up" })
    resolvePerm({ state: "granted" })
    await settle()
    assert.equal(ui.speechInstances.length, 0, "R36-P0-01 Trace A: releasing retry hold from phase=error MUST cancel pending start")
  }

    // 4. R36-P0-01 Trace B: Windows browser PTT hits `network` -> user releases BEFORE escalation render commits -> ZERO system `getUserMedia` opens!
  {
    const ui = harness(undefined, true, {
      userAgent: "Mozilla/5.0 (Windows NT 10.0; Win64; x64) Chrome/130.0.0.0",
      platform: "Win32",
      deferStateUpdates: true,
    })
    const st = makeState("thread-a", {
      voiceSystemState: { platform: "win32", helper: { ok: true, pinned: true }, systemSpeech: { available: true } },
      voiceModel: { sttEngine: "browser", localModelId: "medium", models: {}, binary: { status: "ready" } },
    })
    const opts = { textRef: { current: "" }, setText() {} }
    ui.renderComposer(st, opts)
    await settle()
    ui.emit({ type: "voice.ptt.from_page", kind: "down", pageTarget: { tabId: 11, url: "https://a.example/", targetToken: "tok-win-esc" } })
    await new Promise(r => setTimeout(r, 330))
    ui.runActiveTimers(500)
    await settle()
    assert.equal(ui.speechInstances.length, 1)
    const sr = ui.speechInstances[0]
    sr.onstart?.()
    // Browser hits network error -> schedules Windows system escalation (not yet committed because deferStateUpdates=true)
    sr.onerror?.({ error: "network" })
    // User releases BEFORE escalation render commits!
    ui.emit({ type: "voice.ptt.from_page", kind: "up" })
    // Now flush deferred React state updates & commit escalation effect
    ui.renderComposer(st, opts)
    await settle()
    assert.equal(ui.microphoneOpens(), 0, "R36-P0-01 Trace B: releasing PTT before Windows escalation commits MUST open ZERO system microphones")
  }

  // 5. R36-P0-01 Trace C: pending perm page hold -> disable hotkey (effect cleanup) -> resolve perm -> ZERO mic opens!
  {
    let resolvePerm!: (v: { state: string }) => void
    const ui = harness({ query: () => new Promise(r => { resolvePerm = r }) }, true)
    const stOn = makeState("thread-a", { dictationHotkeyEnabled: true })
    const stOff = makeState("thread-a", { dictationHotkeyEnabled: false })
    const opts = { textRef: { current: "" }, setText() {} }
    ui.renderComposer(stOn, opts)
    await settle()
    ui.emit({ type: "voice.ptt.from_page", kind: "down", pageTarget: { tabId: 11, url: "https://a.example/", targetToken: "tok-hk-off" } })
    await new Promise(r => setTimeout(r, 330))
    ui.runActiveTimers(500)
    assert.ok(resolvePerm)
    // Disable dictation hotkey while permission is still pending -> cleanup must retire hold!
    ui.renderComposer(stOff, opts)
    resolvePerm({ state: "granted" })
    await settle()
    assert.equal(ui.microphoneOpens(), 0, "R36-P0-01 Trace C: disabling hotkey while permission is pending MUST cancel mic start")
  }

  // 6. R36-P1-01: flushed speculative composer final is retracted on abort, while genuine user edit is preserved!
  {
    const runFlushAbortCase = async (userEditsAfterFlush: boolean) => {
      const ui = harness(undefined, false)
      const st = makeState("thread-a", {
        voiceDictationMode: "continuous",
        asrRefinerEnabled: false,
        voiceModel: { sttEngine: "browser", localModelId: "medium", models: {}, binary: { status: "ready" } },
      })
      const textRef = { current: "prefix" }
      let rev = 0
      const opts = {
        textRef,
        getDraftRevision: () => rev,
        applyDraftWithProvenance: (next: string) => { textRef.current = next },
        setText: (v: any) => { textRef.current = typeof v === "function" ? v(textRef.current) : v; rev += 1 },
      }
      ui.renderComposer(st, opts).voice.toggle()
      await settle()
      const sr = ui.speechInstances[ui.speechInstances.length - 1]
      sr.onstart?.()
      sr.onresult?.({
        resultIndex: 0,
        results: [{ isFinal: true, 0: { transcript: "spoken" }, length: 1 }],
      })
      await settle()
      assert.equal(textRef.current, "prefix spoken", "flushed final should land in composer before stop")
      if (userEditsAfterFlush) {
        opts.setText("my manual edit")
      }
      ui.renderComposer(st, opts).voice.toggle()
      sr.onerror?.({ error: "aborted" })
      sr.onend?.()
      await settle()
      assert.equal(
        textRef.current,
        userEditsAfterFlush ? "my manual edit" : "prefix",
        userEditsAfterFlush
          ? "R36-P1-01: genuine user edit after flush MUST be preserved on abort"
          : "R36-P1-01: flushed voice-only final MUST be retracted back to prefix on abort",
      )
    }
    await runFlushAbortCase(false)
    await runFlushAbortCase(true)
  }

  // 7. R36-P1-02: `no-speech` with existing final preserves `sessionId` for refine settlement, AND unmount during refine sends `voice.refine.abort`!
  {
    const ui = harness(undefined, false)
    const st = makeState("thread-a", {
      asrRefinerEnabled: true,
      voiceModel: { sttEngine: "browser", localModelId: "medium", models: {}, binary: { status: "ready" } },
    })
    const opts = { textRef: { current: "" }, setText() {} }
    ui.renderComposer(st, opts)
    await settle()
    ui.emit({ type: "voice.ptt.from_page", kind: "down", pageTarget: { tabId: 11, url: "https://a.example/", targetToken: "tok-nospeech" } })
    await new Promise(r => setTimeout(r, 330))
    ui.runActiveTimers(500)
    await settle()
    const sr = ui.speechInstances[ui.speechInstances.length - 1]
    sr.onstart?.()
    sr.onresult?.({
      resultIndex: 0,
      results: [{ isFinal: true, 0: { transcript: "hello world" }, length: 1 }],
    })
    ui.emit({ type: "voice.ptt.from_page", kind: "up" })
    sr.onerror?.({ error: "no-speech" })
    sr.onend?.()
    await settle()
    const refReq = ui.sent.find(m => m.type === "voice.refine.request")
    if (!refReq) assert.fail("R36-P1-02: non-empty finals after no-speech MUST still send refine request")
    ui.emit({
      type: "voice.refine.result",
      sessionId: refReq.sessionId,
      refineGen: refReq.refineGen,
      text: "Hello, world.",
      unchanged: false,
    })
    await settle()
    const afterRef = ui.renderComposer(st, opts)
    assert.equal(afterRef.voice.phase, "idle", "R36-P1-02: voice.refine.result MUST settle phase to idle after no-speech")
    const ins = ui.sent.filter(m => m.type === "voice.ptt.insert_text")
    assert.equal(ins.length, 1, "R36-P1-02: refined page text MUST be inserted after no-speech")
    assert.equal(ins[0].text, "Hello, world.")

    // Unmount during active refining MUST send `voice.refine.abort`!
    const uiUnmount = harness(undefined, true)
    uiUnmount.renderComposer(makeState("thread-a", { asrRefinerEnabled: true }), { textRef: { current: "" }, setText() {} }).voice.toggle()
    await settle()
    uiUnmount.renderComposer(makeState("thread-a", { asrRefinerEnabled: true }), { textRef: { current: "" }, setText() {} }).voice.toggle()
    await settle()
    const sttStart = uiUnmount.sent.find(m => m.type === "voice.stt.start")!
    uiUnmount.emit({ type: "voice.stt.result", sessionId: sttStart.sessionId, text: "unmount test" })
    await settle()
    assert.ok(uiUnmount.sent.some(m => m.type === "voice.refine.request"))
    uiUnmount.unmount("composer")
    assert.ok(
      uiUnmount.sent.some(m => m.type === "voice.refine.abort"),
      "R36-P1-02: unmounting during active refining MUST send voice.refine.abort",
    )
  }

  // 8. R36-P1-03: Classic pref + holdStart (continuous) + rerender during `processing` + release -> graceful stop (ZERO `voice.stt.abort`!), late result still commits!
  {
    const ui = harness(undefined, true)
    const st = makeState("thread-a", {
      voiceDictationMode: "classic",
      asrRefinerEnabled: false,
    })
    const opts = { textRef: { current: "" }, setText() {} }
    ui.renderComposer(st, opts)
    await settle()
    ui.emit({ type: "voice.ptt.from_page", kind: "down", pageTarget: { tabId: 11, url: "https://a.example/", targetToken: "tok-cont-hold" } })
    await new Promise(r => setTimeout(r, 330))
    ui.runActiveTimers(500)
    await settle()
    // Re-render while holding in `listening` (and before release): `modeRef` MUST remain `"continuous"`!
    const midHold = ui.renderComposer(st, opts)
    assert.equal(midHold.voice.dictationMode, "continuous", "R36-P1-03: mid-hold rerender MUST preserve continuous mode")
    // Trigger soft segment processing by emitting partial stop/processing or holding into release:
    // Releasing after rerender must NOT send `voice.stt.abort`!
    ui.emit({ type: "voice.ptt.from_page", kind: "up" })
    await settle()
    // Simulate segment now in `processing` + another rerender while still finishing
    const duringProc = ui.renderComposer(st, opts)
    assert.equal(duringProc.voice.phase, "processing")
    // Even if a second stop arrives while in processing during active continuous hold, verify ZERO abort was sent
    assert.equal(
      ui.sent.filter(m => m.type === "voice.stt.abort").length,
      0,
      "R36-P1-03: graceful continuous hold release MUST NOT send voice.stt.abort",
    )
    const sttStart = ui.sent.find(m => m.type === "voice.stt.start")!
    ui.emit({ type: "voice.stt.result", sessionId: sttStart.sessionId, text: "preserved segment" })
    await settle()
    const ins = ui.sent.filter(m => m.type === "voice.ptt.insert_text")
    assert.equal(ins.length, 1, "R36-P1-03: late segment result MUST still commit")
    assert.equal(ins[0].text, "preserved segment")
  }

  // 9. R36-P1-04: Two co-mounted composer instances + real `background/index.ts` `voice.ptt.claim_gesture` single-owner election!
  {
    let permQueries = 0
    const claimedTokens = new Map<string, string>()
    const ui = harness(
      { query: async () => { permQueries += 1; return { state: "granted" } } },
      true,
      {
        claimReply: (msg: any) => {
          const existing = claimedTokens.get(msg.targetToken)
          if (existing && existing !== msg.viewId) return { ok: true, claimed: false }
          claimedTokens.set(msg.targetToken, msg.viewId)
          return { ok: true, claimed: true }
        },
      },
    )
    const st = makeState("thread-a", { asrRefinerEnabled: true })
    ui.renderComposerAs("composer-1", st, { textRef: { current: "" }, setText() {} })
    ui.renderComposerAs("composer-2", st, { textRef: { current: "" }, setText() {} })
    await settle()
    const pageTarget = { tabId: 11, url: "https://a.example/", targetToken: "tok-dual-view" }
    ui.emit({ type: "voice.ptt.from_page", kind: "down", pageTarget })
    await new Promise(r => setTimeout(r, 330))
    ui.runActiveTimers(500)
    await settle()
    assert.equal(permQueries, 1, "R36-P1-04: two co-mounted views MUST trigger ONLY 1 permission query")
    assert.equal(ui.microphoneOpens(), 1, "R36-P1-04: two co-mounted views MUST open ONLY 1 microphone")
    ui.emit({ type: "voice.ptt.from_page", kind: "up" })
    await settle()
    const sttStarts = ui.sent.filter(m => m.type === "voice.stt.start")
    assert.equal(sttStarts.length, 1)
    ui.emit({ type: "voice.stt.result", sessionId: sttStarts[0].sessionId, text: "single owner speech" })
    await settle()
    assert.equal(
      ui.sent.filter(m => m.type === "voice.refine.request").length,
      1,
      "R36-P1-04: two co-mounted views MUST send ONLY 1 refine request",
    )

    // Real `background/index.ts` `voice.ptt.claim_gesture` handler test:
    const bgFile = path.resolve(process.cwd(), "src/background/index.ts")
    const bgSrc = fs.readFileSync(bgFile, "utf8")
    const helperStart = bgSrc.indexOf("type BoundPagePttTarget =")
    const helperEnd = bgSrc.indexOf("function stripUrlFragment", helperStart)
    const stripEnd = bgSrc.indexOf("\n}", helperEnd) + 2
    const caseStart = bgSrc.indexOf('case "voice.ptt.page_chord":')
    const caseEnd = bgSrc.indexOf('case "thread_graph.prepare":', caseStart)
    const snippet =
      bgSrc.slice(helperStart, stripEnd) +
      "\nfunction dispatchBg(message: any, sender: any, sendResponse: (r: any) => void) {\n" +
      "  switch (message.type) {\n" +
      bgSrc.slice(caseStart, caseEnd) +
      "\n  }\n}\n"
    const js = ts.transpileModule(snippet, {
      compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.CommonJS },
    }).outputText
    const ctx: any = {
      chrome: {
        runtime: { id: "ext-bg-id", sendMessage() {} },
      },
      browserBridge: null,
    }
    vm.runInNewContext(js, ctx)
    const callBg = (msg: any, sender: any = {}) =>
      new Promise<any>(resolve => ctx.dispatchBg(msg, sender, resolve))
    const down = await callBg(
      { type: "voice.ptt.page_chord", kind: "down", pageDocId: "doc-1", pageUrl: "https://a.example/" },
      { tab: { id: 11, url: "https://a.example/" }, frameId: 0 },
    )
    assert.equal(down.ok, true)
    const token = down.pageTarget.targetToken
    const c1 = await callBg(
      { type: "voice.ptt.claim_gesture", targetToken: token, viewId: "view-sidepanel" },
      { id: "ext-bg-id" },
    )
    assert.equal(c1.ok, true)
    assert.equal(c1.claimed, true)
    const c2 = await callBg(
      { type: "voice.ptt.claim_gesture", targetToken: token, viewId: "view-workspace" },
      { id: "ext-bg-id", tab: { id: 99 }, url: "chrome-extension://ext-bg-id/tabs/workspace.html" },
    )
    assert.equal(c2.ok, true)
    assert.equal(c2.claimed, false, "R36-P1-04: second extension view MUST lose claim_gesture election")
    const cWeb = await callBg(
      { type: "voice.ptt.claim_gesture", targetToken: token, viewId: "evil" },
      { id: "ext-bg-id", tab: { id: 11 }, url: "https://evil.example/" },
    )
    assert.equal(cWeb.ok, false)
    assert.equal(cWeb.error, "forbidden_sender")
  }
})

test("R37-P0-01, R37-P0-02 & R37-P1-01..04: strict scroll receipt validation & attach-gap fence, continuous soft-error lifecycle & zero leaked handles, real Windows escalation positive/negative & system fallback commits, cross-thread/grant-revocation retraction, and independent-document desktop PTT election", async () => {
  const makeState = (activeThreadId: string | null, extra: Record<string, unknown> = {}) => {
    return {
      activeThreadId,
      connectionState: "connected",
      voiceInputEnabled: true,
      voicePrivacyAckV1: true,
      voicePrivacyAckV2: true,
      voicePrivacyAckV3: true,
      voiceDictationMode: "classic",
      voiceRealtimeStreaming: false,
      asrRefinerEnabled: false,
      dictationHotkeyEnabled: true,
      dictationHotkeyChord: "Alt+Space",
      voiceSoundEffects: false,
      meetingCaptureActive: false,
      voiceSystemState: null,
      voiceModel: {
        sttEngine: "local",
        localModelId: "medium",
        autoFallbackToBrowser: false,
        models: { medium: { status: "ready" } },
        binary: { status: "ready" },
      },
      ...extra,
    }
  }

  // 1. R37-P0-01: ALL 5 malformed/missing scroll receipt cases + internal `ensureAttached()` connection-drop gap + positive control!
  {
    const { BrowserBridge } = await import("../src/background/browser-bridge")
    const { browserSiteTarget } = await import("../src/background/browser-site-target")
    type ScrollCase =
      | "runtime_rejects"
      | "runtime_empty_obj"
      | "wheel_undef"
      | "keydown_undef"
      | "scripting_empty_obj"
      | "conn_dies_during_reattach"
      | "positive_moved"
    const runCase = async (scenario: ScrollCase) => {
      const prevChrome = (globalThis as any).chrome
      const cdpMethods: string[] = []
      let scriptingCalls = 0
      let connAlive = true
      let attachCount = 0
      const detachListeners: Array<(source: { tabId?: number }) => void> = []
      const fakeChrome: any = {
        runtime: { lastError: undefined },
        tabs: {
          get: async (id: number) => ({ id, url: "https://example.com/feed", active: true }),
        },
        scripting: {
          executeScript: async () => {
            scriptingCalls += 1
            if (scenario === "scripting_empty_obj") return [{ result: {} }]
            return [{ result: { mode: "window", moved: true, deltaRequested: 400 } }]
          },
        },
        debugger: {
          attach: async () => {
            attachCount += 1
            if (scenario === "conn_dies_during_reattach" && attachCount === 2) {
              // Simulate connection dying DURING async `ensureAttached()` before Step 2 (`mouseWheel`)!
              connAlive = false
            }
          },
          getTargets: async () => [{ tabId: 11, attached: false }],
          sendCommand: async (_t: any, method: string, params?: any) => {
            cdpMethods.push(
              method === "Input.dispatchKeyEvent"
                ? `${method}:${params.type}`
                : method === "Input.dispatchMouseEvent"
                  ? `${method}:${params.type}`
                  : method,
            )
            if (method === "Page.enable") return {}
            if (method === "Runtime.evaluate") {
              if (scenario === "runtime_rejects") throw new Error("detached")
              if (scenario === "runtime_empty_obj") return { result: { value: {} } }
              if (scenario === "positive_moved") {
                return { result: { type: "object", value: { mode: "window", moved: true, before: 0, after: 400, windowScrollY: 400, deltaRequested: 400 } } }
              }
              if (scenario === "conn_dies_during_reattach") {
                // Trigger debugger detach right after Step 1 so Step 2 must re-enter `ensureAttached()`!
                for (const fn of detachListeners) fn({ tabId: 11 })
              }
              return { result: { type: "object", value: { mode: "window", moved: false, before: 0, after: 0, windowScrollY: 0, deltaRequested: 400 } } }
            }
            if (method === "Input.dispatchMouseEvent") {
              if (scenario === "wheel_undef") return undefined
              return {}
            }
            if (method === "Input.dispatchKeyEvent" && params.type === "keyDown") {
              if (scenario === "keydown_undef") return undefined
              return {}
            }
            if (method === "Input.dispatchKeyEvent" && params.type === "keyUp") {
              return {}
            }
            return {}
          },
          onDetach: {
            addListener(fn: (source: { tabId?: number }) => void) {
              detachListeners.push(fn)
            },
          },
        },
      }
      ;(globalThis as any).chrome = fakeChrome
      try {
        const site = await browserSiteTarget(11, "https://example.com/feed")
        const bridge = new BrowserBridge()
        const res = await bridge.execute(
          "scroll",
          { tabId: 11, deltaY: 400 },
          undefined,
          undefined,
          { native: true, current: () => connAlive, navigationKey: site!.navigation_key },
        )
        return { res, cdpMethods: cdpMethods.filter(m => m !== "Page.enable"), scriptingCalls }
      } finally {
        ;(globalThis as any).chrome = prevChrome
      }
    }

    const c1 = await runCase("runtime_rejects")
    assert.equal(c1.res.success, false)
    assert.equal(c1.res.outcome_unknown, true)
    assert.deepEqual(c1.cdpMethods, ["Runtime.evaluate"])
    assert.equal(c1.scriptingCalls, 0)

    const c2 = await runCase("runtime_empty_obj")
    assert.equal(c2.res.success, false)
    assert.equal(c2.res.outcome_unknown, true)
    assert.deepEqual(c2.cdpMethods, ["Runtime.evaluate"], "R37-P0-01: malformed {} Runtime.evaluate receipt MUST halt with 0 subsequent ops")
    assert.equal(c2.scriptingCalls, 0)

    const c3 = await runCase("wheel_undef")
    assert.equal(c3.res.success, false)
    assert.equal(c3.res.outcome_unknown, true)
    assert.deepEqual(c3.cdpMethods, ["Runtime.evaluate", "Input.dispatchMouseEvent:mouseWheel"], "R37-P0-01: undefined wheel receipt MUST halt before keyDown/keyUp/scripting")
    assert.equal(c3.scriptingCalls, 0)

    const c4 = await runCase("keydown_undef")
    assert.equal(c4.res.success, false)
    assert.equal(c4.res.outcome_unknown, true)
    assert.deepEqual(
      c4.cdpMethods,
      ["Runtime.evaluate", "Input.dispatchMouseEvent:mouseWheel", "Input.dispatchKeyEvent:keyDown"],
      "R37-P0-01: undefined keyDown receipt MUST halt before keyUp/scripting",
    )
    assert.equal(c4.scriptingCalls, 0)

    const c5 = await runCase("scripting_empty_obj")
    assert.equal(c5.res.success, false)
    assert.equal(c5.res.outcome_unknown, true)
    assert.equal(c5.scriptingCalls, 1)

    const c6 = await runCase("conn_dies_during_reattach")
    assert.equal(c6.res.success, false)
    assert.equal(c6.res.outcome_unknown, true)
    assert.deepEqual(c6.cdpMethods, ["Runtime.evaluate"], "R37-P0-01: connection dying during ensureAttached() MUST prevent mouseWheel dispatch")
    assert.equal(c6.scriptingCalls, 0)

    const cOk = await runCase("positive_moved")
    assert.equal(cOk.res.success, true)
    assert.equal(cOk.res.dispatched, true)
    assert.equal(cOk.res.data?.moved, true)
  }

  // 2. R37-P0-02: Recoverable continuous segment failure (`infer_failed`) keeps UI in active listening/processing
  //    with prior finals & owner intact, AND terminal failure (`oom`) closes ALL active capture handles!
  {
    const { createLocalSttAdapter } = await import("../src/sidepanel/voice/local-stt-adapter")
    const { reduceVoiceSession } = await import("../src/sidepanel/voice/session-reducer")
    const { initialVoiceSession } = await import("../src/sidepanel/voice/types")

    let openedCaptures = 0
    let stoppedCaptures = 0
    const listeners = new Set<(m: any) => void>()
    const sent: any[] = []
    let sm = initialVoiceSession(true)
    const dispatchSm = (ev: any) => { sm = reduceVoiceSession(sm, ev) }

    const adapter = createLocalSttAdapter(
      {
        onStart: () => dispatchSm({ type: "ENGINE_START" }),
        onResult: (r) => dispatchSm({ type: "ENGINE_RESULT", ...r }),
        onSoftSegmentError: (code) => dispatchSm({ type: "SOFT_CAP_HINT", message: `soft:${code}` }),
        onError: (code) => {
          dispatchSm({ type: "ENGINE_ERROR", code })
        },
        onEnd: () => dispatchSm({ type: "ENGINE_END" }),
        onCaptureStopped: () => dispatchSm({ type: "CAPTURE_STOPPED" }),
        onSegmentContinue: () => dispatchSm({ type: "SEGMENT_CONTINUE" }),
      },
      {
        send: (m) => { sent.push(m); return true },
        onMessage: (fn) => { listeners.add(fn); return () => listeners.delete(fn) },
        modelId: "medium",
        startCapture: async () => {
          openedCaptures += 1
          let stopped = false
          return {
            stop: async () => {
              if (!stopped) { stopped = true; stoppedCaptures += 1 }
              return new Uint8Array(64)
            },
            abort: () => {
              if (!stopped) { stopped = true; stoppedCaptures += 1 }
            },
          }
        },
      },
    )
    const emit = (m: any) => listeners.forEach(fn => fn(m))

    dispatchSm({ type: "USER_TOGGLE_START", sessionId: "p-cont", baseText: "" })
    adapter.start({ sessionId: "p-cont", mode: "continuous", segmentMs: 20, hardCapMs: 60000 })
    await new Promise(r => setTimeout(r, 40))
    await settle()
    assert.equal(openedCaptures, 1)
    assert.equal(sm.phase, "processing")

    // Segment 1 succeeds with "one"
    const s1 = sent.filter(m => m.type === "voice.stt.start").pop()!
    emit({ type: "voice.stt.result", sessionId: s1.sessionId, text: "one" })
    await new Promise(r => setTimeout(r, 40))
    await settle()
    assert.deepEqual(sm.finals, ["one"])
    assert.equal(openedCaptures, 2)

    // Segment 2 fails with recoverable `infer_failed` -> UI MUST NOT enter terminal `error` and MUST keep `finals: ["one"]`!
    const s2 = sent.filter(m => m.type === "voice.stt.start").pop()!
    emit({ type: "voice.stt.error", sessionId: s2.sessionId, code: "infer_failed" })
    await new Promise(r => setTimeout(r, 40))
    await settle()
    assert.ok(sm.phase !== "error", "R37-P0-02: recoverable infer_failed MUST NOT enter terminal error while Segment 3 runs")
    assert.deepEqual(sm.finals, ["one"], "R37-P0-02: recoverable infer_failed MUST preserve prior finals")
    assert.equal(openedCaptures, 3)

    // Segment 3 hits hard terminal `oom` -> UI settles out of listening AND leaves ZERO active capture handles!
    const s3 = sent.filter(m => m.type === "voice.stt.start").pop()!
    emit({ type: "voice.stt.error", sessionId: s3.sessionId, code: "oom" })
    await settle()
    assert.equal(openedCaptures - stoppedCaptures, 0, "R37-P0-02: terminal error MUST leave zero active capture handles")
    assert.equal(sm.phase, "idle")
    assert.equal(sm.errorCode, "oom")
  }

  // 3. R37-P1-01 & R37-P1-02: Real Windows (`platform: "Win32"`) escalation positive hold + positive click + degraded `system_unavailable` commit!
  {
    // (a) Positive hold-initiated Windows browser -> system escalation end-to-end!
    const uiHold = harness(undefined, true, { platform: "Win32", userAgent: "Mozilla/5.0 (Windows NT 10.0)" })
    const stWin = makeState("thread-win", {
      voiceSystemState: { platform: "win32", helper: { ok: true, pinned: true }, systemSpeech: { available: true } },
      voiceModel: { sttEngine: "browser", localModelId: "medium", models: {}, binary: { status: "ready" } },
    })
    const optsHold = { textRef: { current: "" }, setText() {} }
    uiHold.renderComposer(stWin, optsHold)
    await settle()
    uiHold.emit({ type: "voice.ptt.from_page", kind: "down", pageTarget: { tabId: 11, url: "https://a.example/", targetToken: "tok-win-pos" } })
    await new Promise(r => setTimeout(r, 330))
    uiHold.runActiveTimers(500)
    await settle()
    assert.equal(uiHold.speechInstances.length, 1)
    uiHold.speechInstances[0].onstart?.()
    // Browser hits network error while hold is STILL pressed -> schedules system escalation!
    uiHold.speechInstances[0].onerror?.({ error: "network" })
    // Re-render to flip adapter from browser -> system and execute escalation restart effect!
    const escalated = uiHold.renderComposer(stWin, optsHold)
    await settle()
    assert.equal(escalated.voice.sttEngine, "system", "R37-P1-01: browser network error on Win32 MUST escalate engine to system")
    assert.equal(uiHold.microphoneOpens(), 1, "R37-P1-01: held Windows escalation MUST open system microphone (not wiped by UNMOUNT)")
    // Release hold -> stops system capture -> result arrives -> MUST commit with `system_fallback` banner!
    uiHold.emit({ type: "voice.ptt.from_page", kind: "up" })
    await settle()
    const sysStart = uiHold.sent.find(m => m.type === "voice.stt.start")
    assert.ok(sysStart, "R37-P1-01: system STT session MUST start after hold release")
    uiHold.emit({ type: "voice.stt.result", sessionId: sysStart!.sessionId, text: "windows escalated ok" })
    await settle()
    const pageInserts = uiHold.sent.filter(m => m.type === "voice.ptt.insert_text")
    assert.equal(pageInserts.length, 1, "R37-P1-02: `system_fallback` hint MUST commit recognized finals to page")
    assert.equal(pageInserts[0].text, "windows escalated ok")
    assert.equal(uiHold.microphoneOpens(), uiHold.microphoneStops())

    // (b) Positive click-initiated Windows escalation end-to-end!
    const uiClick = harness(undefined, true, { platform: "Win32" })
    const textRefClick = { current: "base" }
    const optsClick = { textRef: textRefClick, setText: (v: any) => { textRefClick.current = typeof v === "function" ? v(textRefClick.current) : v } }
    uiClick.renderComposer(stWin, optsClick).voice.toggle()
    await settle()
    uiClick.speechInstances[0].onstart?.()
    uiClick.speechInstances[0].onerror?.({ error: "network" })
    uiClick.renderComposer(stWin, optsClick)
    await settle()
    assert.equal(uiClick.microphoneOpens(), 1, "R37-P1-01: click-initiated Windows escalation MUST start system capture")
    uiClick.renderComposer(stWin, optsClick).voice.toggle()
    await settle()
    const clickStart = uiClick.sent.find(m => m.type === "voice.stt.start")!
    uiClick.emit({ type: "voice.stt.result", sessionId: clickStart.sessionId, text: "click win ok" })
    await settle()
    assert.equal(textRefClick.current, "base click win ok", "R37-P1-01 & R37-P1-02: click Windows escalation MUST commit finals")

    // (c) Degraded `system_unavailable` (configured system when helper unavailable) MUST commit browser finals!
    const uiDeg = harness(undefined, false, { platform: "Win32" })
    const stDeg = makeState("thread-deg", {
      voiceSystemState: { platform: "win32", helper: { ok: false, reason: "missing" }, systemSpeech: { available: false } },
      voiceModel: { sttEngine: "system", localModelId: "medium", models: {}, binary: { status: "ready" } },
    })
    const textRefDeg = { current: "" }
    const optsDeg = { textRef: textRefDeg, setText: (v: any) => { textRefDeg.current = typeof v === "function" ? v(textRefDeg.current) : v } }
    uiDeg.renderComposer(stDeg, optsDeg).voice.toggle()
    await settle()
    const srDeg = uiDeg.speechInstances[0]
    srDeg.onstart?.()
    srDeg.onresult?.({ resultIndex: 0, results: [{ isFinal: true, 0: { transcript: "degraded browser ok" }, length: 1 }] })
    uiDeg.renderComposer(stDeg, optsDeg).voice.toggle()
    srDeg.onend?.()
    await settle()
    assert.equal(textRefDeg.current, "degraded browser ok", "R37-P1-02: `system_unavailable` hint MUST commit recognized finals")
  }

  // 4. R37-P1-03: Same-thread desktop grant revocation AND cross-thread switch A -> B -> A retract unfinalized flushed composer text!
  {
    const { createDraftStore, setDraftText } = await import("../src/sidepanel/utils/draft-provenance")

    // (a) Same-thread desktop grant revocation retracts flushed speculative text!
    const uiRevoke = harness(undefined, false)
    const desktopSess = "v-0123456789abcdef0123456789abcdef-0123456789abcdef0123456789abcdef"
    const stActive = makeState("thread-a", {
      voiceDictationMode: "continuous",
      voiceModel: {
        sttEngine: "browser",
        localModelId: "medium",
        models: {},
        binary: { status: "ready" },
        desktopVoice: { active: null, registered: [], dictation: true, refine: false, preload: "idle", session: desktopSess },
      },
    })
    const stRevoked = makeState("thread-a", {
      voiceDictationMode: "continuous",
      voiceModel: {
        sttEngine: "browser",
        localModelId: "medium",
        models: {},
        binary: { status: "ready" },
        desktopVoice: { active: null, registered: [], dictation: false, refine: false, preload: "idle" },
      },
    })
    const textRefRev = { current: "prefix" }
    const optsRev = {
      textRef: textRefRev,
      applyDraftWithProvenance: (next: string) => { textRefRev.current = next },
      setText: (v: any) => { textRefRev.current = typeof v === "function" ? v(textRefRev.current) : v },
    }
    uiRevoke.renderComposer(stActive, optsRev).voice.toggle()
    await settle()
    const srRev = uiRevoke.speechInstances[0]
    srRev.onstart?.()
    srRev.onresult?.({ resultIndex: 0, results: [{ isFinal: true, 0: { transcript: "spoken" }, length: 1 }] })
    await settle()
    assert.equal(textRefRev.current, "prefix spoken")
    // Revoke desktop dictation grant while staying on Thread A!
    uiRevoke.renderComposer(stRevoked, optsRev)
    await settle()
    assert.equal(textRefRev.current, "prefix", "R37-P1-03: revoking desktop dictation grant MUST retract unfinalized flushed composer text")

    // (b) Cross-thread switch A -> B -> A retracts Thread A's speculative flushed text via `retractOwnerDraft` without touching Thread B!
    const uiSwitch = harness(undefined, false)
    let store = setDraftText(setDraftText(createDraftStore(), "thread-a", "prefix-A"), "thread-b", "keep-B")
    let curOwner: string | null = "thread-a"
    const textRefSw = { current: "prefix-A" }
    const syncTextRef = () => { textRefSw.current = store.drafts.get(curOwner) ?? "" }
    const optsSw = {
      textRef: textRefSw,
      applyDraftWithProvenance: (next: string, _prov: any, expectedOwner?: string | null) => {
        if (expectedOwner !== undefined && expectedOwner !== curOwner) return
        store = setDraftText(store, curOwner, next)
        syncTextRef()
      },
      retractOwnerDraft: (owner: string | null, baseText: string, expectedCurrent: string) => {
        if ((store.drafts.get(owner) ?? "") !== expectedCurrent) return
        store = setDraftText(store, owner, baseText)
        syncTextRef()
      },
      setText: (v: any) => {
        const next = typeof v === "function" ? v(textRefSw.current) : v
        store = setDraftText(store, curOwner, next)
        syncTextRef()
      },
    }
    const stSwA = makeState("thread-a", {
      voiceDictationMode: "continuous",
      voiceModel: { sttEngine: "browser", localModelId: "medium", models: {}, binary: { status: "ready" } },
    })
    const stSwB = makeState("thread-b", {
      voiceDictationMode: "continuous",
      voiceModel: { sttEngine: "browser", localModelId: "medium", models: {}, binary: { status: "ready" } },
    })
    uiSwitch.renderComposer(stSwA, optsSw).voice.toggle()
    await settle()
    const srSw = uiSwitch.speechInstances[0]
    srSw.onstart?.()
    srSw.onresult?.({ resultIndex: 0, results: [{ isFinal: true, 0: { transcript: "leaked" }, length: 1 }] })
    await settle()
    assert.equal(store.drafts.get("thread-a"), "prefix-A leaked")
    // Switch A -> B!
    curOwner = "thread-b"
    syncTextRef()
    uiSwitch.renderComposer(stSwB, optsSw)
    await settle()
    assert.equal(store.drafts.get("thread-b"), "keep-B", "R37-P1-03: Thread B draft MUST remain untouched")
    assert.equal(store.drafts.get("thread-a"), "prefix-A", "R37-P1-03: switching A -> B MUST retract Thread A's speculative flushed text")
  }

  // 5. R37-P1-04: Two COMPLETELY INDEPENDENT document realms (sidepanel + workspace, separate module caches!)
  //    sharing ONE `voice.ptt.claim_gesture` background arbiter with an active desktop dictation session
  //    MUST elect ONLY ONE owner (1 permission query, 1 mic open)!
  {
    const sharedClaims = new Map<string, string>()
    let totalPermQueries = 0
    const sharedClaimReply = (msg: any) => {
      const existing = sharedClaims.get(msg.targetToken)
      if (existing && existing !== msg.viewId) return { ok: true, claimed: false }
      sharedClaims.set(msg.targetToken, msg.viewId)
      return { ok: true, claimed: true }
    }
    const docSidepanel = harness(
      { query: async () => { totalPermQueries += 1; return { state: "granted" } } },
      true,
      { claimReply: sharedClaimReply },
    )
    const docWorkspace = harness(
      { query: async () => { totalPermQueries += 1; return { state: "granted" } } },
      true,
      { claimReply: sharedClaimReply },
    )
    const desktopSess = "v-abcdef0123456789abcdef0123456789-abcdef0123456789abcdef0123456789"
    const stDesktop = makeState("thread-a", {
      voiceModel: {
        sttEngine: "local",
        localModelId: "medium",
        autoFallbackToBrowser: false,
        models: { medium: { status: "ready" } },
        binary: { status: "ready" },
        desktopVoice: { active: "medium", registered: ["medium"], dictation: true, refine: false, preload: "ready", session: desktopSess },
      },
    })
    docSidepanel.renderComposer(stDesktop, { textRef: { current: "" }, setText() {} })
    docWorkspace.renderComposer(stDesktop, { textRef: { current: "" }, setText() {} })
    await settle()
    const gesture = { type: "voice.ptt.from_page", kind: "down", pageTarget: { tabId: 11, url: "https://a.example/", targetToken: "tok-desktop-dual-doc" } }
    docSidepanel.emit(gesture)
    docWorkspace.emit(gesture)
    await new Promise(r => setTimeout(r, 330))
    docSidepanel.runActiveTimers(500)
    docWorkspace.runActiveTimers(500)
    await settle()
    assert.equal(totalPermQueries, 1, "R37-P1-04: two independent documents with desktop dictation MUST issue ONLY 1 permission query")
    assert.equal(
      docSidepanel.microphoneOpens() + docWorkspace.microphoneOpens(),
      1,
      "R37-P1-04: two independent documents with desktop dictation MUST open ONLY 1 microphone",
    )
  }
})

test("R38-P0-01, R38-P0-02, R38-P1-01..03 & R38-P2-01: contradictory/error scroll receipts halt with 0 fallback writes, streaming mid-session errors synchronously retire capture or roll cleanly without sending chunks to dead sessions, reversed Windows PTT release+error order blocks mic reopen, missing gesture-claim replies fail closed, stop-grace timeout preserves prior finals, and settled Windows fallback restores informational banner", async () => {
  const makeState = (activeThreadId: string | null, extra: Record<string, unknown> = {}) => {
    return {
      activeThreadId,
      connectionState: "connected",
      voiceInputEnabled: true,
      voicePrivacyAckV1: true,
      voicePrivacyAckV2: true,
      voicePrivacyAckV3: true,
      voiceDictationMode: "classic",
      voiceRealtimeStreaming: false,
      asrRefinerEnabled: false,
      dictationHotkeyEnabled: true,
      dictationHotkeyChord: "Alt+Space",
      voiceSoundEffects: false,
      meetingCaptureActive: false,
      voiceSystemState: null,
      voiceModel: {
        sttEngine: "local",
        localModelId: "medium",
        autoFallbackToBrowser: false,
        models: { medium: { status: "ready" } },
        binary: { status: "ready" },
      },
      ...extra,
    }
  }

  // 1. R38-P0-01: Contradictory Runtime.evaluate receipts, direction mismatches, top-level CDP errors,
  //    and contradictory/error-bearing executeScript receipts MUST terminate immediately with outcome_unknown
  //    and ZERO subsequent write operations!
  {
    const { BrowserBridge } = await import("../src/background/browser-bridge")
    const { browserSiteTarget } = await import("../src/background/browser-site-target")
    type Probe =
      | "contradictory_report"
      | "wrong_direction"
      | "cdp_top_level_error"
      | "scripting_error_envelope"
      | "scripting_contradictory"
    const runProbe = async (probe: Probe) => {
      const prevChrome = (globalThis as any).chrome
      const cdpMethods: string[] = []
      let scriptingCalls = 0
      const failAttach = probe === "scripting_error_envelope" || probe === "scripting_contradictory"
      const fakeChrome: any = {
        runtime: { lastError: undefined },
        tabs: {
          get: async (id: number) => ({ id, url: "https://example.com/feed", active: true }),
        },
        scripting: {
          executeScript: async (req: any) => {
            if (req?.world === "ISOLATED") {
              return [{ frameId: 0, documentId: "doc-r38", result: "https://example.com/feed" }]
            }
            scriptingCalls += 1
            if (probe === "scripting_error_envelope") {
              return [{ frameId: 0, documentId: "doc-r38", error: "script failed", result: { mode: "window", moved: true, before: 0, after: 400, deltaRequested: 400 } }]
            }
            return [{ frameId: 0, documentId: "doc-r38", result: { mode: "window", moved: false, before: 0, after: 400, deltaRequested: -400 } }]
          },
        },
        debugger: {
          attach: async () => {
            if (failAttach) throw new Error("attach denied")
          },
          getTargets: async () => [{ tabId: 11, attached: false }],
          sendCommand: async (_t: any, method: string, params?: any) => {
            cdpMethods.push(
              method === "Input.dispatchKeyEvent" || method === "Input.dispatchMouseEvent"
                ? `${method}:${params.type}`
                : method,
            )
            if (method === "Page.enable") return {}
            if (method === "Runtime.evaluate") {
              if (probe === "contradictory_report") {
                return {
                  result: {
                    value: { mode: "window", moved: false, before: 0, after: 400, deltaRequested: -400 },
                  },
                }
              }
              if (probe === "wrong_direction") {
                return {
                  result: {
                    value: { mode: "window", moved: true, before: 400, after: 0, deltaRequested: 400 },
                  },
                }
              }
              if (probe === "cdp_top_level_error") {
                return {
                  error: "CDP internal failure",
                  result: {
                    value: { mode: "window", moved: false, before: 0, after: 0, deltaRequested: 400 },
                  },
                }
              }
            }
            return {}
          },
          onDetach: { addListener() {} },
        },
      }
      ;(globalThis as any).chrome = fakeChrome
      try {
        const site = await browserSiteTarget(11, "https://example.com/feed")
        const bridge = new BrowserBridge()
        const res = await bridge.execute(
          "scroll",
          { tabId: 11, deltaY: 400 },
          undefined,
          undefined,
          { native: true, current: () => true, navigationKey: site!.navigation_key },
        )
        return { res, cdpMethods: cdpMethods.filter(m => m !== "Page.enable"), scriptingCalls }
      } finally {
        ;(globalThis as any).chrome = prevChrome
      }
    }

    for (const probe of ["contradictory_report", "wrong_direction", "cdp_top_level_error"] as const) {
      const out = await runProbe(probe)
      assert.equal(out.res.success, false, `R38-P0-01 (${probe}): must fail`)
      assert.equal(out.res.dispatched, true, `R38-P0-01 (${probe}): must mark dispatched`)
      assert.equal(out.res.outcome_unknown, true, `R38-P0-01 (${probe}): must return outcome_unknown`)
      assert.deepEqual(
        out.cdpMethods,
        ["Runtime.evaluate"],
        `R38-P0-01 (${probe}): MUST halt immediately after Runtime.evaluate with 0 wheel/key fallbacks`,
      )
      assert.equal(out.scriptingCalls, 0, `R38-P0-01 (${probe}): MUST NOT run executeScript fallback`)
    }
    for (const probe of ["scripting_error_envelope", "scripting_contradictory"] as const) {
      const out = await runProbe(probe)
      assert.equal(out.res.success, false)
      assert.equal(out.res.outcome_unknown, true)
      assert.equal(out.scriptingCalls, 1)
    }
  }

  // 2. R38-P0-02: Streaming continuous (`streamPartial: true`) mid-stream `voice.stt.error` BEFORE `voice.stt.end`:
  //    (a) Recoverable `infer_failed` (streak 1) keeps UI non-terminal, sends `voice.stt.abort`, drops
  //        subsequent PCM chunks to dead session, skips `voice.stt.end` on dead session, and rolls to window 2.
  //    (b) Terminal `oom` AND 3× `infer_failed` synchronously retire capture (`activeCaptures === 0`) BEFORE
  //        returning and send ZERO further `voice.stt.chunk` frames!
  {
    const { createLocalSttAdapter } = await import("../src/sidepanel/voice/local-stt-adapter")
    const { reduceVoiceSession } = await import("../src/sidepanel/voice/session-reducer")
    const { initialVoiceSession } = await import("../src/sidepanel/voice/types")

    const makeStreamHarness = () => {
      let activeCaptures = 0
      const pushChunkFns: Array<(pcm: Uint8Array) => void> = []
      const listeners = new Set<(m: any) => void>()
      const sent: any[] = []
      let sm = initialVoiceSession(true)
      const dispatchSm = (ev: any) => { sm = reduceVoiceSession(sm, ev) }
      const adapter = createLocalSttAdapter(
        {
          onStart: () => dispatchSm({ type: "ENGINE_START" }),
          onResult: (r) => dispatchSm({ type: "ENGINE_RESULT", ...r }),
          onSoftSegmentError: (code) => dispatchSm({ type: "SOFT_CAP_HINT", message: `soft:${code}` }),
          onError: (code) => dispatchSm({ type: "ENGINE_ERROR", code }),
          onEnd: () => dispatchSm({ type: "ENGINE_END" }),
          onCaptureStopped: () => dispatchSm({ type: "CAPTURE_STOPPED" }),
          onSegmentContinue: () => dispatchSm({ type: "SEGMENT_CONTINUE" }),
        },
        {
          send: (m) => { sent.push(m); return true },
          onMessage: (fn) => { listeners.add(fn); return () => listeners.delete(fn) },
          modelId: "medium",
          startPcmStreamCapture: async (opts) => {
            activeCaptures += 1
            let closed = false
            const close = () => {
              if (!closed) {
                closed = true
                activeCaptures -= 1
              }
            }
            pushChunkFns.push((pcm) => opts.onPcmChunk(pcm))
            return {
              backend: "audioworklet" as const,
              stop: async () => { close() },
              abort: () => { close() },
            }
          },
        },
      )
      return {
        adapter,
        sent,
        getSm: () => sm,
        getActiveCaptures: () => activeCaptures,
        pushChunk: (idx: number) => pushChunkFns[idx]?.(new Uint8Array(320)),
        emit: (m: any) => listeners.forEach(fn => fn(m)),
        dispatchSm,
      }
    }

    // (a) Recoverable mid-stream `infer_failed` -> rolls cleanly to window 2 without sending chunks or `end` to dead s1!
    const hRec = makeStreamHarness()
    hRec.dispatchSm({ type: "USER_TOGGLE_START", sessionId: "p-stream", baseText: "" })
    hRec.adapter.start({ sessionId: "p-stream", mode: "continuous", streamPartial: true, segmentMs: 5000, hardCapMs: 60000 })
    await settle()
    assert.equal(hRec.getActiveCaptures(), 1)
    assert.equal(hRec.getSm().phase, "listening")
    const s1 = hRec.sent.find(m => m.type === "voice.stt.start")!
    hRec.pushChunk(0)
    assert.equal(hRec.sent.filter(m => m.type === "voice.stt.chunk" && m.sessionId === s1.sessionId).length, 1)

    // Mid-stream soft error BEFORE `voice.stt.end`:
    hRec.emit({ type: "voice.stt.error", sessionId: s1.sessionId, code: "infer_failed" })
    // Deliver another PCM chunk immediately on the old stream handle -> MUST be dropped (0 chunks to s1)!
    hRec.pushChunk(0)
    assert.equal(
      hRec.sent.filter(m => m.type === "voice.stt.chunk" && m.sessionId === s1.sessionId).length,
      1,
      "R38-P0-02: dead streaming session MUST drop subsequent PCM chunks immediately",
    )
    assert.ok(hRec.sent.some(m => m.type === "voice.stt.abort" && m.sessionId === s1.sessionId))
    await settle()
    assert.equal(
      hRec.sent.filter(m => m.type === "voice.stt.end" && m.sessionId === s1.sessionId).length,
      0,
      "R38-P0-02: aborted mid-stream session MUST skip voice.stt.end on rollover",
    )
    assert.equal(hRec.getSm().phase, "listening", "R38-P0-02: recoverable mid-stream soft error MUST keep UI listening")
    const starts = hRec.sent.filter(m => m.type === "voice.stt.start")
    assert.equal(starts.length, 2, "R38-P0-02: recoverable mid-stream error MUST roll cleanly to window 2")

    // Now hit terminal `oom` on window 2 -> SYNCHRONOUS capture retirement BEFORE returning!
    const s2 = starts[1]
    hRec.emit({ type: "voice.stt.error", sessionId: s2.sessionId, code: "oom" })
    assert.equal(hRec.getActiveCaptures(), 0, "R38-P0-02: terminal mid-stream error MUST retire capture synchronously")
    const chunksBefore = hRec.sent.filter(m => m.type === "voice.stt.chunk").length
    hRec.pushChunk(1)
    assert.equal(
      hRec.sent.filter(m => m.type === "voice.stt.chunk").length,
      chunksBefore,
      "R38-P0-02: terminal mid-stream error MUST send ZERO further voice.stt.chunk frames",
    )
    assert.equal(hRec.getSm().phase, "idle")
    assert.equal(hRec.getSm().errorCode, "oom")

    // (b) 3 consecutive mid-stream `infer_failed` errors hit SOFT_FAIL_MAX and retire capture synchronously!
    const hMax = makeStreamHarness()
    hMax.dispatchSm({ type: "USER_TOGGLE_START", sessionId: "p-stream-max", baseText: "" })
    hMax.adapter.start({ sessionId: "p-stream-max", mode: "continuous", streamPartial: true, segmentMs: 5000, hardCapMs: 60000 })
    await settle()
    for (let i = 0; i < 3; i++) {
      const curStart = hMax.sent.filter(m => m.type === "voice.stt.start")[i]
      assert.ok(curStart, `expected streaming window ${i + 1}`)
      hMax.pushChunk(i)
      hMax.emit({ type: "voice.stt.error", sessionId: curStart.sessionId, code: "infer_failed" })
      if (i < 2) await settle()
    }
    assert.equal(hMax.getActiveCaptures(), 0, "R38-P0-02: 3rd mid-stream soft error MUST retire capture synchronously")
    const maxChunksBefore = hMax.sent.filter(m => m.type === "voice.stt.chunk").length
    hMax.pushChunk(2)
    assert.equal(hMax.sent.filter(m => m.type === "voice.stt.chunk").length, maxChunksBefore)
    assert.equal(hMax.getSm().phase, "idle")
    assert.equal(hMax.getSm().errorCode, "infer_failed")
  }

  // 3. R38-P1-01: Reversed Windows escalation order (`PTT down -> browser onstart -> PTT up -> browser network error -> React commit`)
  //    MUST reject escalation from the already-released/stopping session with ZERO system mic opens!
  {
    const uiRev = harness(undefined, true, { platform: "Win32", userAgent: "Mozilla/5.0 (Windows NT 10.0)" })
    const stWin = makeState("thread-win-rev", {
      voiceSystemState: { platform: "win32", helper: { ok: true, pinned: true }, systemSpeech: { available: true } },
      voiceModel: { sttEngine: "browser", localModelId: "medium", models: {}, binary: { status: "ready" } },
    })
    const optsRev = { textRef: { current: "" }, setText() {} }
    uiRev.renderComposer(stWin, optsRev)
    await settle()
    uiRev.emit({ type: "voice.ptt.from_page", kind: "down", pageTarget: { tabId: 11, url: "https://a.example/", targetToken: "tok-win-rev" } })
    await new Promise(r => setTimeout(r, 330))
    uiRev.runActiveTimers(500)
    await settle()
    assert.equal(uiRev.speechInstances.length, 1)
    uiRev.speechInstances[0].onstart?.()
    // Release PTT FIRST (clears activeHoldGestureRef and transitions to `stopping`):
    uiRev.emit({ type: "voice.ptt.from_page", kind: "up" })
    const afterRelease = uiRev.renderComposer(stWin, optsRev)
    assert.equal(afterRelease.voice.phase, "stopping")
    // THEN browser reports network error + React commits:
    uiRev.speechInstances[0].onerror?.({ error: "network" })
    const afterErr = uiRev.renderComposer(stWin, optsRev)
    await settle()
    assert.equal(uiRev.microphoneOpens(), 0, "R38-P1-01: released PTT session MUST NOT escalate to system microphone")
    assert.ok(afterErr.voice.phase !== "listening", "R38-P1-01: released PTT session MUST NOT reopen listening")
  }

  // 4. R38-P1-02: Missing/malformed `voice.ptt.claim_gesture` reply (`undefined` or `{}`) MUST fail closed!
  for (const badReply of [undefined, {}, { ok: true }, { claimed: true }] as const) {
    let totalPermQueries = 0
    const doc1 = harness(
      { query: async () => { totalPermQueries += 1; return { state: "granted" } } },
      true,
      { claimReply: () => ({ ok: true, claimed: true }) },
    )
    const doc2 = harness(
      { query: async () => { totalPermQueries += 1; return { state: "granted" } } },
      true,
      { claimReply: () => badReply },
    )
    const st = makeState("thread-claim-closed")
    doc1.renderComposer(st, { textRef: { current: "" }, setText() {} })
    doc2.renderComposer(st, { textRef: { current: "" }, setText() {} })
    await settle()
    const gesture = { type: "voice.ptt.from_page", kind: "down", pageTarget: { tabId: 11, url: "https://a.example/", targetToken: "tok-missing-reply" } }
    doc1.emit(gesture)
    doc2.emit(gesture)
    await new Promise(r => setTimeout(r, 330))
    doc1.runActiveTimers(500)
    doc2.runActiveTimers(500)
    await settle()
    assert.equal(totalPermQueries, 1, `R38-P1-02 (reply=${JSON.stringify(badReply)}): malformed claim reply MUST NOT query permission`)
    assert.equal(
      doc1.microphoneOpens() + doc2.microphoneOpens(),
      1,
      `R38-P1-02 (reply=${JSON.stringify(badReply)}): malformed claim reply MUST NOT open a second microphone`,
    )
  }

  // 5. R38-P1-03: Graceful stop grace timeout (`empty_result`) during Segment 2 MUST preserve Segment 1 finals!
  {
    const { createLocalSttAdapter } = await import("../src/sidepanel/voice/local-stt-adapter")
    const { reduceVoiceSession } = await import("../src/sidepanel/voice/session-reducer")
    const { initialVoiceSession } = await import("../src/sidepanel/voice/types")

    const listeners = new Set<(m: any) => void>()
    const sent: any[] = []
    let sm = initialVoiceSession(true)
    const dispatchSm = (ev: any) => { sm = reduceVoiceSession(sm, ev) }
    const adapter = createLocalSttAdapter(
      {
        onStart: () => dispatchSm({ type: "ENGINE_START" }),
        onResult: (r) => dispatchSm({ type: "ENGINE_RESULT", ...r }),
        onSoftSegmentError: (code) => dispatchSm({ type: "SOFT_CAP_HINT", message: `soft:${code}` }),
        onError: (code) => dispatchSm({ type: "ENGINE_ERROR", code }),
        onEnd: () => dispatchSm({ type: "ENGINE_END" }),
        onCaptureStopped: () => dispatchSm({ type: "CAPTURE_STOPPED" }),
        onSegmentContinue: () => dispatchSm({ type: "SEGMENT_CONTINUE" }),
      },
      {
        send: (m) => { sent.push(m); return true },
        onMessage: (fn) => { listeners.add(fn); return () => listeners.delete(fn) },
        modelId: "medium",
        stopGraceMs: 25,
        startCapture: async () => ({
          stop: async () => new Uint8Array(64),
          abort: () => {},
        }),
      },
    )
    const emit = (m: any) => listeners.forEach(fn => fn(m))
    dispatchSm({ type: "USER_TOGGLE_START", sessionId: "p-grace", baseText: "" })
    adapter.start({ sessionId: "p-grace", mode: "continuous", segmentMs: 20, hardCapMs: 60000 })
    await new Promise(r => setTimeout(r, 40))
    await settle()
    const s1 = sent.filter(m => m.type === "voice.stt.start").pop()!
    emit({ type: "voice.stt.result", sessionId: s1.sessionId, text: "one" })
    await new Promise(r => setTimeout(r, 40))
    await settle()
    assert.deepEqual(sm.finals, ["one"])
    assert.equal(sm.phase, "processing")

    // User clicks Stop while Segment 2 is processing; server sends NO result; stopGraceMs fires `empty_result`:
    dispatchSm({ type: "USER_STOP" })
    adapter.stop()
    await new Promise(r => setTimeout(r, 60))
    await settle()
    assert.equal(sm.phase, "idle", "R38-P1-03: graceful stop timeout MUST settle to idle")
    assert.deepEqual(sm.finals, ["one"], "R38-P1-03: graceful stop timeout MUST preserve Segment 1 finals")
    assert.ok(sm.errorCode !== "empty_result", "R38-P1-03: graceful stop timeout MUST NOT emit empty_result error")
  }

  // 6. R38-P2-01: Successful Windows system fallback recognition MUST restore `SYSTEM_FALLBACK_BANNER`
  //    (NOT linger on `"本机识别中…"` from `CAPTURE_STOPPED`)!
  {
    const { SYSTEM_FALLBACK_BANNER } = await import("../src/sidepanel/voice/error-map")
    const uiWin = harness(undefined, true, { platform: "Win32", userAgent: "Mozilla/5.0 (Windows NT 10.0)" })
    const stWin = makeState("thread-win-banner", {
      voiceSystemState: { platform: "win32", helper: { ok: true, pinned: true }, systemSpeech: { available: true } },
      voiceModel: { sttEngine: "browser", localModelId: "medium", models: {}, binary: { status: "ready" } },
    })
    const textRef = { current: "" }
    const opts = { textRef, setText: (v: any) => { textRef.current = typeof v === "function" ? v(textRef.current) : v } }
    uiWin.renderComposer(stWin, opts).voice.toggle()
    await settle()
    uiWin.speechInstances[0].onstart?.()
    uiWin.speechInstances[0].onerror?.({ error: "network" })
    uiWin.renderComposer(stWin, opts)
    await settle()
    uiWin.renderComposer(stWin, opts).voice.toggle()
    await settle()
    const sysStart = uiWin.sent.find(m => m.type === "voice.stt.start")!
    uiWin.emit({ type: "voice.stt.result", sessionId: sysStart.sessionId, text: "banner ok" })
    await settle()
    const settled = uiWin.renderComposer(stWin, opts)
    assert.equal(textRef.current, "banner ok")
    assert.equal(settled.voice.phase, "idle")
    assert.equal(settled.voice.errorCode, "system_fallback")
    assert.equal(
      settled.voice.banner,
      SYSTEM_FALLBACK_BANNER,
      "R38-P2-01: settled Windows system fallback MUST restore informational SYSTEM_FALLBACK_BANNER instead of 本机识别中…",
    )
    assert.ok(settled.voice.banner !== "本机识别中…")
  }
})

test("R39-P0-01, R39-P0-02, R39-P1-01, R39-P1-03, R39-P1-04 & R39-P2-01: contradictory secondary/horizontal scroll receipts & press_key disconnect/bad-ack halt fail-closed, 1px scroll executes once, async PTT losers never emit hold_state, graceful stop/0-chunk abort server segment, and 3-hop Windows fallback shows system banner", async () => {
  const makeState = (activeThreadId: string | null, extra: Record<string, unknown> = {}) => {
    return {
      activeThreadId,
      connectionState: "connected",
      voiceInputEnabled: true,
      voicePrivacyAckV1: true,
      voicePrivacyAckV2: true,
      voicePrivacyAckV3: true,
      voiceDictationMode: "classic",
      voiceRealtimeStreaming: false,
      asrRefinerEnabled: false,
      dictationHotkeyEnabled: true,
      dictationHotkeyChord: "Alt+Space",
      voiceSoundEffects: false,
      meetingCaptureActive: false,
      voiceSystemState: null,
      voiceModel: {
        sttEngine: "local",
        localModelId: "medium",
        autoFallbackToBrowser: false,
        models: { medium: { status: "ready" } },
        binary: { status: "ready" },
      },
      ...extra,
    }
  }

  // 1. R39-P0-01 & R39-P1-01: Contradictory secondary vertical fields (`scrolled:true`,
  //    `outcome_unknown:true`, `error:"failed"`), horizontal preflight/exec errors, AND 1px real scroll!
  {
    const { BrowserBridge } = await import("../src/background/browser-bridge")
    const { browserSiteTarget } = await import("../src/background/browser-site-target")
    const { buildSpaScrollExpression } = await import("../src/background/spa-scroll-expr")

    for (const [label, value] of [
      ["scrolled_conflict", { mode: "window", moved: false, scrolled: true, deltaRequested: 400 }],
      ["nested_outcome_unknown", { mode: "window", moved: false, outcome_unknown: true, deltaRequested: 400 }],
      ["nested_error", { mode: "window", moved: false, error: "failed", deltaRequested: 400 }],
    ] as const) {
      const prevChrome = (globalThis as any).chrome
      const cdpMethods: string[] = []
      let scriptingCalls = 0
      ;(globalThis as any).chrome = {
        runtime: { lastError: undefined },
        tabs: { get: async (id: number) => ({ id, url: "https://example.com/feed", active: true }) },
        scripting: { executeScript: async () => { scriptingCalls += 1; return [{ result: { mode: "window", moved: true, deltaRequested: 400 } }] } },
        debugger: {
          attach: async () => {},
          getTargets: async () => [{ tabId: 11, attached: false }],
          sendCommand: async (_t: any, method: string, params?: any) => {
            cdpMethods.push(method.startsWith("Input.") ? `${method}:${params.type}` : method)
            if (method === "Runtime.evaluate") return { result: { value } }
            return {}
          },
          onDetach: { addListener() {} },
        },
      }
      try {
        const site = await browserSiteTarget(11, "https://example.com/feed")
        const res = await new BrowserBridge().execute(
          "scroll",
          { tabId: 11, deltaY: 400 },
          undefined,
          undefined,
          { native: true, current: () => true, navigationKey: site!.navigation_key },
        )
        assert.equal(res.success, false, `R39-P0-01 (${label}): must fail`)
        assert.equal(res.outcome_unknown, true, `R39-P0-01 (${label}): must return outcome_unknown`)
        assert.deepEqual(cdpMethods.filter(m => m !== "Page.enable"), ["Runtime.evaluate"])
        assert.equal(scriptingCalls, 0)
      } finally {
        ;(globalThis as any).chrome = prevChrome
      }
    }

    // Horizontal scroll preflight error vs execution error:
    for (const kind of ["preflight_error", "exec_error"] as const) {
      const prevChrome = (globalThis as any).chrome
      let execCalls = 0
      ;(globalThis as any).chrome = {
        runtime: { lastError: undefined },
        tabs: { get: async (id: number) => ({ id, url: "https://example.com/feed", active: true, discarded: false, incognito: false }) },
        scripting: {
          executeScript: async () => {
            execCalls += 1
            if (execCalls === 1) {
              return [
                kind === "preflight_error"
                  ? { frameId: 0, documentId: "doc-1", result: "https://example.com/feed", error: "preflight failed" }
                  : { frameId: 0, documentId: "doc-1", result: "https://example.com/feed" },
              ]
            }
            return [{ frameId: 0, documentId: "doc-1", result: true, error: "exec failed" }]
          },
        },
        debugger: { onDetach: { addListener() {} } },
      }
      try {
        const site = await browserSiteTarget(11, "https://example.com/feed")
        const res = await new BrowserBridge().execute(
          "scroll",
          { tabId: 11, deltaX: 200 },
          undefined,
          undefined,
          { native: true, current: () => true, navigationKey: site!.navigation_key },
        )
        assert.equal(res.success, false, `R39-P0-01 horizontal (${kind}): must fail`)
        if (kind === "preflight_error") {
          assert.equal(execCalls, 1, "R39-P0-01: horizontal preflight error MUST NOT execute second script")
          assert.equal(res.proven_not_dispatched, true)
        } else {
          assert.equal(execCalls, 2)
          assert.equal(res.outcome_unknown, true, "R39-P0-01: horizontal execution error MUST return outcome_unknown")
        }
      } finally {
        ;(globalThis as any).chrome = prevChrome
      }
    }

    // R39-P1-01: Real `buildSpaScrollExpression` with `deltaY: 1` moves 0 -> 1 and stops after 1 op!
    {
      const prevChrome = (globalThis as any).chrome
      const cdpMethods: string[] = []
      let scriptingCalls = 0
      let mockScrollY = 0
      ;(globalThis as any).chrome = {
        runtime: { lastError: undefined },
        tabs: { get: async (id: number) => ({ id, url: "https://example.com/feed", active: true }) },
        scripting: { executeScript: async () => { scriptingCalls += 1; return [] } },
        debugger: {
          attach: async () => {},
          getTargets: async () => [{ tabId: 11, attached: false }],
          sendCommand: async (_t: any, method: string, params?: any) => {
            cdpMethods.push(method.startsWith("Input.") ? `${method}:${params.type}` : method)
            if (method === "Runtime.evaluate") {
              const domCtx = {
                window: {
                  get scrollY() { return mockScrollY },
                  scrollBy: (_dx: number, dy: number) => { mockScrollY += dy },
                },
                document: {
                  documentElement: { get scrollTop() { return mockScrollY } },
                  querySelector: () => null,
                  querySelectorAll: () => [],
                  dispatchEvent: () => true,
                },
                WheelEvent: class { constructor(_t: string, _i: any) {} },
                getComputedStyle: () => ({ overflowY: "visible" }),
              }
              const value = vm.runInNewContext(params.expression || buildSpaScrollExpression(0, 1, 100, 100), domCtx)
              return { result: { type: "object", value } }
            }
            return {}
          },
          onDetach: { addListener() {} },
        },
      }
      try {
        const site = await browserSiteTarget(11, "https://example.com/feed")
        const res = await new BrowserBridge().execute(
          "scroll",
          { tabId: 11, deltaY: 1 },
          undefined,
          undefined,
          { native: true, current: () => true, navigationKey: site!.navigation_key },
        )
        assert.equal(res.success, true)
        assert.equal(res.dispatched, true)
        assert.equal(res.data?.moved, true, "R39-P1-01: 1px scroll MUST report moved:true")
        assert.equal(mockScrollY, 1, "R39-P1-01: 1px scroll MUST stop at scrollY=1 without extra writes")
        assert.deepEqual(cdpMethods.filter(m => m !== "Page.enable"), ["Runtime.evaluate"])
        assert.equal(scriptingCalls, 0)
      } finally {
        ;(globalThis as any).chrome = prevChrome
      }
    }
  }

  // 2. R39-P0-02: `press_key` revalidates connection after attach AND checks every CDP ACK!
  {
    const { BrowserBridge } = await import("../src/background/browser-bridge")
    const { browserSiteTarget } = await import("../src/background/browser-site-target")
    for (const scenario of ["disconnect_during_attach", "keydown_error_ack", "positive_ok"] as const) {
      const prevChrome = (globalThis as any).chrome
      const cdpMethods: string[] = []
      let alive = true
      ;(globalThis as any).chrome = {
        runtime: { lastError: undefined },
        tabs: { get: async (id: number) => ({ id, url: "https://example.com/feed", active: true }) },
        debugger: {
          attach: async () => {
            if (scenario === "disconnect_during_attach") alive = false
          },
          getTargets: async () => [{ tabId: 11, attached: false }],
          sendCommand: async (_t: any, method: string, params?: any) => {
            cdpMethods.push(method.startsWith("Input.") ? `${method}:${params.type}` : method)
            if (method === "Input.dispatchKeyEvent" && params.type === "keyDown" && scenario === "keydown_error_ack") {
              return { error: "failed" }
            }
            return {}
          },
          onDetach: { addListener() {} },
        },
      }
      try {
        const site = await browserSiteTarget(11, "https://example.com/feed")
        const res = await new BrowserBridge().execute(
          "press_key",
          { tabId: 11, key: "PageDown", code: "PageDown" },
          undefined,
          undefined,
          { native: true, current: () => alive, navigationKey: site!.navigation_key },
        )
        const keys = cdpMethods.filter(m => m.startsWith("Input."))
        if (scenario === "disconnect_during_attach") {
          assert.equal(res.success, false)
          assert.deepEqual(keys, [], "R39-P0-02: disconnect during attach MUST dispatch ZERO key events")
        } else if (scenario === "keydown_error_ack") {
          assert.equal(res.success, false)
          assert.equal(res.outcome_unknown, true, "R39-P0-02: keyDown error ACK MUST terminate as outcome_unknown")
          assert.deepEqual(keys, ["Input.dispatchKeyEvent:keyDown"], "R39-P0-02: keyDown error ACK MUST NOT dispatch keyUp")
        } else {
          assert.equal(res.success, true)
          assert.equal(res.dispatched, true)
          assert.equal(res.data?.dispatched, "press_key")
          assert.deepEqual(keys, ["Input.dispatchKeyEvent:keyDown", "Input.dispatchKeyEvent:keyUp"])
        }
      } finally {
        ;(globalThis as any).chrome = prevChrome
      }
    }
  }

  // 3. R39-P1-03: Two independent document harnesses with ASYNC `claim_gesture`:
  //    ONLY the winner sends `voice.dictation.hold_state { active: true }`, and closing
  //    the losing document sends ZERO `voice.dictation.hold_state { active: false }` frames!
  {
    const sharedClaims = new Map<string, string>()
    const pendingClaims: Array<() => void> = []
    const makeAsyncClaim = (msg: any) =>
      new Promise<any>((resolve) => {
        pendingClaims.push(() => {
          const existing = sharedClaims.get(msg.targetToken)
          if (existing && existing !== msg.viewId) {
            resolve({ ok: true, claimed: false })
          } else {
            sharedClaims.set(msg.targetToken, msg.viewId)
            resolve({ ok: true, claimed: true })
          }
        })
      })
    const docWin = harness(undefined, true, { claimReply: makeAsyncClaim })
    const docLose = harness(undefined, true, { claimReply: makeAsyncClaim })
    const desktopSess = "v-11111111111111111111111111111111-22222222222222222222222222222222"
    const stDesktop = makeState("thread-a", {
      voiceModel: {
        sttEngine: "local",
        localModelId: "medium",
        autoFallbackToBrowser: false,
        models: { medium: { status: "ready" } },
        binary: { status: "ready" },
        desktopVoice: { active: "medium", registered: ["medium"], dictation: true, refine: false, preload: "ready", session: desktopSess },
      },
    })
    docWin.renderComposer(stDesktop, { textRef: { current: "" }, setText() {} })
    docLose.renderComposer(stDesktop, { textRef: { current: "" }, setText() {} })
    await settle()
    const down = { type: "voice.ptt.from_page", kind: "down", pageTarget: { tabId: 11, url: "https://a.example/", targetToken: "tok-async-r39" } }
    docWin.emit(down)
    docLose.emit(down)
    await new Promise(r => setTimeout(r, 330))
    docWin.runActiveTimers(500)
    docLose.runActiveTimers(500)
    // Before async claim resolves, NEITHER document has sent `voice.dictation.hold_state`!
    assert.equal(docWin.sent.filter(m => m.type === "voice.dictation.hold_state").length, 0)
    assert.equal(docLose.sent.filter(m => m.type === "voice.dictation.hold_state").length, 0)
    // Resolve async election: docWin wins, docLose loses!
    for (const run of pendingClaims) run()
    await settle()
    assert.equal(docWin.microphoneOpens(), 1)
    assert.equal(docLose.microphoneOpens(), 0)
    assert.equal(docWin.sent.filter(m => m.type === "voice.dictation.hold_state" && m.active === true).length, 1)
    assert.equal(docLose.sent.filter(m => m.type === "voice.dictation.hold_state").length, 0, "R39-P1-03: election loser MUST NOT send hold_state active:true")
    // Closing/unmounting the losing document MUST send ZERO `hold_state active:false` for the winner's session!
    docLose.unmount("composer")
    await settle()
    assert.equal(
      docLose.sent.filter(m => m.type === "voice.dictation.hold_state").length,
      0,
      "R39-P1-03: closing losing document MUST NOT send hold_state active:false for winner's session",
    )
  }

  // 4. R39-P1-04: (a) Graceful stop timeout sends `voice.stt.abort` for timed-out Segment 2;
  //    (b) Streaming immediate stop with 0 PCM chunks sends `voice.stt.abort` for opened `segSid`!
  {
    const { createLocalSttAdapter } = await import("../src/sidepanel/voice/local-stt-adapter")
    // (a) Graceful stop grace timeout
    {
      const listeners = new Set<(m: any) => void>()
      const sent: any[] = []
      const finals: string[] = []
      const adapter = createLocalSttAdapter(
        {
          onStart: () => {},
          onResult: (r) => { if (r.finalChunk) finals.push(r.finalChunk) },
          onError: () => {},
          onEnd: () => {},
        },
        {
          send: (m) => { sent.push(m); return true },
          onMessage: (fn) => { listeners.add(fn); return () => listeners.delete(fn) },
          modelId: "medium",
          stopGraceMs: 25,
          startCapture: async () => ({ stop: async () => new Uint8Array(64), abort: () => {} }),
        },
      )
      adapter.start({ sessionId: "p-r39-grace", mode: "continuous", segmentMs: 20, hardCapMs: 60000 })
      await new Promise(r => setTimeout(r, 40))
      await settle()
      const s1 = sent.filter(m => m.type === "voice.stt.start")[0]!
      listeners.forEach(fn => fn({ type: "voice.stt.result", sessionId: s1.sessionId, text: "one" }))
      await new Promise(r => setTimeout(r, 40))
      await settle()
      const s2 = sent.filter(m => m.type === "voice.stt.start")[1]!
      adapter.stop()
      await new Promise(r => setTimeout(r, 60))
      await settle()
      assert.deepEqual(finals, ["one"])
      assert.ok(
        sent.some(m => m.type === "voice.stt.abort" && m.sessionId === s2.sessionId),
        "R39-P1-04: graceful stop timeout MUST explicitly send voice.stt.abort for timed-out Segment 2",
      )
    }

    // (b) Streaming immediate stop with 0 PCM chunks (`streamSeq === 0`)
    {
      const sent: any[] = []
      const adapter = createLocalSttAdapter(
        { onStart: () => {}, onResult: () => {}, onError: () => {}, onEnd: () => {} },
        {
          send: (m) => { sent.push(m); return true },
          onMessage: () => () => {},
          modelId: "medium",
          startPcmStreamCapture: async () => ({
            backend: "audioworklet" as const,
            stop: async () => {},
            abort: () => {},
          }),
        },
      )
      adapter.start({ sessionId: "p-r39-zero", mode: "continuous", streamPartial: true, segmentMs: 5000, hardCapMs: 60000 })
      await settle()
      const startFrame = sent.find(m => m.type === "voice.stt.start")!
      assert.ok(startFrame)
      adapter.stop()
      await settle()
      assert.ok(
        sent.some(m => m.type === "voice.stt.abort" && m.sessionId === startFrame.sessionId),
        "R39-P1-04: immediate stop before first PCM chunk MUST send voice.stt.abort to close server segment",
      )
    }
  }

  // 5. R39-P2-01: Three-hop fallback (`local` unavailable -> `browser` -> Windows `system`)
  //    MUST settle with `errorCode === "system_fallback"` and `SYSTEM_FALLBACK_BANNER`!
  {
    const { SYSTEM_FALLBACK_BANNER, LOCAL_FALLBACK_BROWSER_BANNER } = await import("../src/sidepanel/voice/error-map")
    const ui3 = harness(undefined, true, { platform: "Win32", userAgent: "Mozilla/5.0 (Windows NT 10.0)" })
    const st3Hop = makeState("thread-3hop", {
      voiceSystemState: { platform: "win32", helper: { ok: true, pinned: true }, systemSpeech: { available: true } },
      voiceModel: {
        sttEngine: "local",
        localModelId: "medium",
        autoFallbackToBrowser: true,
        models: { medium: { status: "missing" } },
        binary: { status: "ready" },
      },
    })
    const textRef = { current: "" }
    const opts = { textRef, setText: (v: any) => { textRef.current = typeof v === "function" ? v(textRef.current) : v } }
    // Hop 1->2: local unavailable falls back to browser
    ui3.renderComposer(st3Hop, opts).voice.toggle()
    await settle()
    assert.equal(ui3.speechInstances.length, 1)
    ui3.speechInstances[0].onstart?.()
    // Hop 2->3: browser hits network error -> escalates to Windows system
    ui3.speechInstances[0].onerror?.({ error: "network" })
    ui3.renderComposer(st3Hop, opts)
    await settle()
    ui3.renderComposer(st3Hop, opts).voice.toggle()
    await settle()
    const sysStart = ui3.sent.find(m => m.type === "voice.stt.start")!
    ui3.emit({ type: "voice.stt.result", sessionId: sysStart.sessionId, text: "three hop ok" })
    await settle()
    const settled = ui3.renderComposer(st3Hop, opts)
    assert.equal(textRef.current, "three hop ok")
    assert.equal(settled.voice.sttEngine, "system")
    assert.equal(settled.voice.phase, "idle")
    assert.equal(settled.voice.errorCode, "system_fallback", "R39-P2-01: 3-hop fallback MUST set errorCode=system_fallback")
    assert.equal(settled.voice.banner, SYSTEM_FALLBACK_BANNER, "R39-P2-01: 3-hop fallback MUST display SYSTEM_FALLBACK_BANNER")
    assert.ok(settled.voice.banner !== LOCAL_FALLBACK_BROWSER_BANNER)
  }
})

test("R40-P0-01, R40-P0-02, R40-P1-03..07, R40-P1-11 & R40-P1-12: strict scroll/CDP/attach/page-insert contracts and voice/PTT settlement", async () => {
  const settle = () => new Promise<void>((r) => setTimeout(r, 30))
  const makeState = (activeThreadId: string | null, extra: Record<string, unknown> = {}) => {
    return {
      activeThreadId,
      connectionState: "connected",
      voiceInputEnabled: true,
      voicePrivacyAckV1: true,
      voicePrivacyAckV2: true,
      voicePrivacyAckV3: true,
      voiceDictationMode: "classic",
      voiceRealtimeStreaming: false,
      asrRefinerEnabled: false,
      dictationHotkeyEnabled: true,
      dictationHotkeyChord: "Alt+Space",
      voiceSoundEffects: false,
      meetingCaptureActive: false,
      voiceSystemState: null,
      voiceModel: {
        sttEngine: "local",
        localModelId: "medium",
        autoFallbackToBrowser: false,
        models: { medium: { status: "ready" } },
        binary: { status: "ready" },
      },
      ...extra,
    }
  }

  // 1. R40-P0-01 & R40-P0-02 & R40-P1-04: Contradictory scroll reports (`exhausted:true`,
  //    `path:"cdp_pageup"`, `mode:"cdp_pageup"`, foreign `clicked:true`), contradictory CDP
  //    keyDown/keyUp acks (`{success:false,dispatched:false,outcome_unknown:true}`), and
  //    bounded pre-dispatch `press_key` attach refusal!
  {
    const { BrowserBridge } = await import("../src/background/browser-bridge")
    const { browserSiteTarget } = await import("../src/background/browser-site-target")
    const prevChrome = (globalThis as any).chrome
    try {
      for (const badReport of [
        { mode: "window", moved: false, before: 0, after: 0, deltaRequested: 400, exhausted: true },
        { mode: "window", moved: false, before: 0, after: 0, deltaRequested: 400, path: "cdp_pageup" },
        { mode: "cdp_pageup", moved: false, before: 0, after: 0, deltaRequested: 400 },
        { mode: "window", moved: false, before: 0, after: 0, deltaRequested: 400, clicked: true },
      ]) {
        const cdpMethods: string[] = []
        let scriptCalls = 0
        ;(globalThis as any).chrome = {
          debugger: {
            getTargets: async () => [{ tabId: 31, attached: false }],
            attach: async () => {},
            sendCommand: async (_t: any, method: string, params?: any) => {
              cdpMethods.push(
                method === "Input.dispatchKeyEvent" || method === "Input.dispatchMouseEvent"
                  ? `${method}:${params?.type}`
                  : method,
              )
              if (method === "Page.enable") return {}
              if (method === "Runtime.evaluate") return { result: { value: badReport } }
              return {}
            },
            onDetach: { addListener: () => {} },
            onEvent: { addListener: () => {} },
          },
          scripting: {
            executeScript: async () => {
              scriptCalls += 1
              return [{ result: { mode: "window", moved: true, before: 0, after: 400, deltaRequested: 400 } }]
            },
          },
          tabs: { get: async () => ({ id: 31, url: "https://example.test/", active: true, discarded: false, incognito: false }), onUpdated: { addListener: () => {} }, onRemoved: { addListener: () => {} } },
          webNavigation: { onCommitted: { addListener: () => {} }, onHistoryStateUpdated: { addListener: () => {} } },
        }
        const site = await browserSiteTarget(31, "https://example.test/")
        const bridge = new BrowserBridge()
        const res = await bridge.execute(
          "scroll",
          { tabId: 31, deltaY: 400 },
          undefined,
          undefined,
          { current: () => true, native: true, navigationKey: site!.navigation_key },
        )
        assert.equal(res.success, false, `R40-P0-01 (${JSON.stringify(badReport)}): must fail`)
        assert.equal(res.outcome_unknown, true, `R40-P0-01 (${JSON.stringify(badReport)}): must be outcome_unknown`)
        assert.deepEqual(cdpMethods, ["Page.enable", "Runtime.evaluate"], "R40-P0-01: ZERO fallback CDP writes permitted")
        assert.equal(scriptCalls, 0, "R40-P0-01: ZERO scripting fallback permitted")
      }

      // R40-P0-02: Contradictory CDP input ack on keyDown AND on keyUp
      for (const badAt of ["keyDown", "keyUp"] as const) {
        const keys: string[] = []
        ;(globalThis as any).chrome = {
          debugger: {
            getTargets: async () => [{ tabId: 32, attached: false }],
            attach: async () => {},
            sendCommand: async (_t: any, method: string, params?: any) => {
              if (method === "Page.enable") return {}
              if (method === "Input.dispatchKeyEvent") {
                keys.push(params.type)
                if (params.type === badAt) {
                  return { success: false, dispatched: false, outcome_unknown: true }
                }
                return {}
              }
              return {}
            },
            onDetach: { addListener: () => {} },
            onEvent: { addListener: () => {} },
          },
          tabs: { get: async () => ({ id: 32, url: "https://example.test/", active: true, discarded: false, incognito: false }), onUpdated: { addListener: () => {} }, onRemoved: { addListener: () => {} } },
          webNavigation: { onCommitted: { addListener: () => {} }, onHistoryStateUpdated: { addListener: () => {} } },
        }
        const site = await browserSiteTarget(32, "https://example.test/")
        const bridge = new BrowserBridge()
        const res = await bridge.execute(
          "press_key",
          { tabId: 32, key: "PageDown", code: "PageDown" },
          undefined,
          undefined,
          { current: () => true, native: true, navigationKey: site!.navigation_key },
        )
        assert.equal(res.success, false, `R40-P0-02 (${badAt}): must fail`)
        assert.equal(res.outcome_unknown, true, `R40-P0-02 (${badAt}): must be outcome_unknown`)
        assert.deepEqual(
          keys,
          badAt === "keyDown" ? ["keyDown"] : ["keyDown", "keyUp"],
          `R40-P0-02 (${badAt}): bad keyDown must halt before keyUp`,
        )
      }

      // R40-P1-04: Debugger attach failure returns bounded pre-dispatch refusal envelope (no tab_url/suggested_action)
      {
        const keys: string[] = []
        ;(globalThis as any).chrome = {
          debugger: {
            getTargets: async () => [{ tabId: 33, attached: false }],
            attach: async () => {
              throw new Error("Another debugger is already attached")
            },
            sendCommand: async (_t: any, method: string) => {
              keys.push(method)
              return {}
            },
            onDetach: { addListener: () => {} },
            onEvent: { addListener: () => {} },
          },
          tabs: { get: async () => ({ id: 33, url: "https://example.test/secret", active: true, discarded: false, incognito: false }), onUpdated: { addListener: () => {} }, onRemoved: { addListener: () => {} } },
          webNavigation: { onCommitted: { addListener: () => {} }, onHistoryStateUpdated: { addListener: () => {} } },
        }
        const site = await browserSiteTarget(33, "https://example.test/secret")
        const bridge = new BrowserBridge()
        const res = await bridge.execute(
          "press_key",
          { tabId: 33, key: "PageDown", code: "PageDown" },
          undefined,
          undefined,
          { current: () => true, native: true, navigationKey: site!.navigation_key },
        )
        assert.equal(res.success, false)
        assert.equal(res.proven_not_dispatched, true, "R40-P1-04: attach failure must prove not dispatched")
        assert.equal(res.dispatched, false)
        assert.deepEqual(keys, [], "R40-P1-04: zero CDP commands after attach failure")
        assert.deepEqual(Object.keys(res.data || {}), ["error_code"], "R40-P1-04: bounded envelope must omit tab_url/suggested_action")
      }
    } finally {
      ;(globalThis as any).chrome = prevChrome
    }
  }

  // 2. R40-P1-03: Real SPA 1px scroll with active wheel listener moves EXACTLY 1px (0 -> 1) and dispatches 0 synthetic WheelEvents!
  {
    const { buildSpaScrollExpression } = await import("../src/background/spa-scroll-expr")
    const expr = buildSpaScrollExpression(0, 1, 100, 100)
    let scrollY = 0
    let scrollByCalls = 0
    let wheelEvents = 0
    const fakeWin = {
      get scrollY() {
        return scrollY
      },
      scrollBy: (_dx: number, dy: number) => {
        scrollByCalls += 1
        scrollY += dy
      },
    }
    const fakeDoc = {
      documentElement: {
        get scrollTop() {
          return scrollY
        },
      },
      querySelector: () => null,
      querySelectorAll: () => [],
      dispatchEvent: (ev: any) => {
        wheelEvents += 1
        scrollY += ev?.deltaY ?? 0
        return true
      },
    }
    const FakeWheel = class {
      deltaY: number
      constructor(_t: string, init: any) {
        this.deltaY = init?.deltaY ?? 0
      }
    }
    const result = new Function("window", "document", "getComputedStyle", "WheelEvent", `return ${expr}`)(
      fakeWin,
      fakeDoc,
      () => ({ overflowY: "visible" }),
      FakeWheel,
    )
    assert.equal(scrollByCalls, 1)
    assert.equal(wheelEvents, 0, "R40-P1-03: successful 1px scroll MUST NOT dispatch redundant synthetic WheelEvent")
    assert.equal(result.before, 0)
    assert.equal(result.after, 1, "R40-P1-03: 1px scroll must move 0 -> 1, NOT 0 -> 2")
    assert.equal(result.moved, true)
  }

  // 3. R40-P1-05 & R40-P1-06: (a) Graceful Stop + trailing `infer_failed` preserves earlier final `"one"`
  //    with non-terminal warning banner; (b) Continuous inference timeout aborts `-s1` BEFORE `-s2`!
  {
    const { createLocalSttAdapter } = await import("../src/sidepanel/voice/local-stt-adapter")
    const { reduceVoiceSession } = await import("../src/sidepanel/voice/session-reducer")
    const { initialVoiceSession } = await import("../src/sidepanel/voice/types")

    // (a) R40-P1-05: segment 1 -> "one", segment 2 -> user stops -> `infer_failed`
    {
      const sent: any[] = []
      const listeners = new Set<(m: any) => void>()
      const emitMsg = (m: any) => listeners.forEach(fn => fn(m))
      let sm = reduceVoiceSession(initialVoiceSession(true), {
        type: "USER_TOGGLE_START",
        sessionId: "p-r40-stop",
        baseText: "",
      })
      const adapter = createLocalSttAdapter(
        {
          onStart: () => { sm = reduceVoiceSession(sm, { type: "ENGINE_START" }) },
          onResult: ({ interim, finalChunk }) => {
            sm = reduceVoiceSession(sm, { type: "ENGINE_RESULT", interim, finalChunk: finalChunk || undefined })
          },
          onSoftSegmentError: (_code, opts) => {
            if (opts?.partialStop) {
              sm = reduceVoiceSession(sm, {
                type: "SOFT_CAP_HINT",
                code: "trailing_segment_failed",
                message: "最后一段识别失败，已保留先前识别的文字。",
              })
            }
          },
          onError: (code) => { sm = reduceVoiceSession(sm, { type: "ENGINE_ERROR", code }) },
          onEnd: () => { sm = reduceVoiceSession(sm, { type: "ENGINE_END" }) },
          onCaptureStopped: () => { sm = reduceVoiceSession(sm, { type: "CAPTURE_STOPPED" }) },
          onSegmentContinue: () => { sm = reduceVoiceSession(sm, { type: "SEGMENT_CONTINUE" }) },
        },
        {
          send: (m) => { sent.push(m); return true },
          onMessage: (fn) => { listeners.add(fn); return () => listeners.delete(fn) },
          modelId: "medium",
          startPcmStreamCapture: async (opts) => {
            setTimeout(() => opts.onPcmChunk(new Uint8Array(3200)), 5)
            return { backend: "audioworklet" as const, stop: async () => {}, abort: () => {} }
          },
        },
      )
      adapter.start({ sessionId: "p-r40-stop", mode: "continuous", streamPartial: true, segmentMs: 30, hardCapMs: 60000 })
      await new Promise(r => setTimeout(r, 70))
      const end1 = sent.find(m => m.type === "voice.stt.end" && m.sessionId === "p-r40-stop-s1")
      assert.ok(end1, "expected segment 1 end")
      emitMsg({ type: "voice.stt.result", sessionId: "p-r40-stop-s1", text: "one" })
      await new Promise(r => setTimeout(r, 40))
      // Press Stop while segment 2 is active, then deliver `infer_failed` for segment 2!
      adapter.stop()
      await new Promise(r => setTimeout(r, 40))
      const end2 = sent.find(m => m.type === "voice.stt.end" && m.sessionId === "p-r40-stop-s2")
      assert.ok(end2, "expected segment 2 end")
      emitMsg({ type: "voice.stt.error", sessionId: "p-r40-stop-s2", code: "infer_failed" })
      await settle()
      assert.equal(sm.phase, "idle")
      assert.equal(sm.committed, true, "R40-P1-05: prior finals MUST commit on graceful stop + trailing infer_failed")
      assert.deepEqual(sm.finals, ["one"], "R40-P1-05: recognized text 'one' MUST survive trailing infer_failed")
      assert.equal(sm.errorCode, "trailing_segment_failed")
      assert.ok(sm.banner?.includes("最后一段"), `expected trailing-segment banner, got: ${sm.banner}`)
    }

    // (b) R40-P1-06: Continuous inference timeout MUST emit `voice.stt.abort` for `s1` BEFORE `voice.stt.start` for `s2`!
    {
      const wire: Array<{ type: string; sessionId?: string }> = []
      const adapter = createLocalSttAdapter(
        { onStart: () => {}, onResult: () => {}, onError: () => {}, onEnd: () => {}, onSoftSegmentError: () => {} },
        {
          send: (m) => { wire.push({ type: String(m.type), sessionId: String(m.sessionId || "") }); return true },
          onMessage: () => () => {},
          modelId: "medium",
          pendingTimeoutMs: 40,
          startPcmStreamCapture: async (opts) => {
            setTimeout(() => opts.onPcmChunk(new Uint8Array(3200)), 5)
            return { backend: "audioworklet" as const, stop: async () => {}, abort: () => {} }
          },
        },
      )
      adapter.start({ sessionId: "p-r40-to", mode: "continuous", streamPartial: true, segmentMs: 30, hardCapMs: 60000 })
      await new Promise(r => setTimeout(r, 150))
      adapter.abort()
      await settle()
      const idxAbortS1 = wire.findIndex(m => m.type === "voice.stt.abort" && m.sessionId === "p-r40-to-s1")
      const idxStartS2 = wire.findIndex(m => m.type === "voice.stt.start" && m.sessionId === "p-r40-to-s2")
      assert.ok(idxAbortS1 >= 0, "R40-P1-06: timed-out segment s1 MUST send voice.stt.abort while listening")
      assert.ok(idxStartS2 > idxAbortS1, "R40-P1-06: voice.stt.abort(s1) MUST precede voice.stt.start(s2)")
    }
  }

  // 4. R40-P1-07: Classic realtime streaming AND PTT from classic preference MUST send `hold_state { finished: true }`!
  {
    const uiClassic = harness(undefined, true)
    const stClassic = makeState("thread-r40-classic", {
      voiceDictationMode: "classic",
      voiceRealtimeStreaming: true,
      voiceModel: {
        sttEngine: "local",
        localModelId: "medium",
        autoFallbackToBrowser: false,
        models: { medium: { status: "ready" } },
        binary: { status: "ready" },
        desktopVoice: {
          active: "medium",
          registered: ["medium"],
          dictation: true,
          refine: false,
          preload: "ready",
          session: "v-r40-classic",
        },
      },
    })
    const textRef = { current: "" }
    const opts = { textRef, setText: (v: any) => { textRef.current = typeof v === "function" ? v(textRef.current) : v } }
    uiClassic.renderComposer(stClassic, opts).voice.toggle()
    await settle()
    const start1 = uiClassic.sent.find(m => m.type === "voice.stt.start")
    assert.ok(start1 && start1.sessionId === "v-r40-classic-s1", "expected classic realtime PCM stream -s1")
    // Immediate 0-chunk stop on classic realtime streaming!
    uiClassic.renderComposer(stClassic, opts).voice.toggle()
    await settle()
    assert.ok(
      uiClassic.sent.some(
        m => m.type === "voice.dictation.hold_state" && m.sessionId === "v-r40-classic" && m.active === false && m.finished === true,
      ),
      "R40-P1-07: classic realtime streaming MUST settle parent grant with finished:true",
    )

    // PTT started from classic preference: holdStop restores modeRef="classic" BEFORE async onEnd!
    const uiPtt = harness(undefined, true)
    const stPtt = makeState("thread-r40-ptt-classic", {
      voiceDictationMode: "classic",
      voiceRealtimeStreaming: false,
      voiceModel: {
        sttEngine: "local",
        localModelId: "medium",
        autoFallbackToBrowser: false,
        models: { medium: { status: "ready" } },
        binary: { status: "ready" },
        desktopVoice: {
          active: "medium",
          registered: ["medium"],
          dictation: true,
          refine: false,
          preload: "ready",
          session: "v-r40-ptt",
        },
      },
    })
    const t2 = { current: "" }
    const o2 = { textRef: t2, setText: (v: any) => { t2.current = typeof v === "function" ? v(t2.current) : v } }
    const vPtt = uiPtt.renderComposer(stPtt, o2).voice
    assert.equal(vPtt.holdStart({ gestureId: 77 }), true)
    await settle()
    // Release hold (restores modeRef back to classic!) BEFORE segment result arrives!
    assert.equal(uiPtt.renderComposer(stPtt, o2).voice.holdStop(77), true)
    await settle()
    const pttStart = uiPtt.sent.find(m => m.type === "voice.stt.start")
    assert.ok(pttStart && pttStart.sessionId === "v-r40-ptt-s1")
    uiPtt.emit({ type: "voice.stt.result", sessionId: "v-r40-ptt-s1", text: "ptt classic ok" })
    await settle()
    assert.ok(
      uiPtt.sent.some(
        m => m.type === "voice.dictation.hold_state" && m.sessionId === "v-r40-ptt" && m.active === false && m.finished === true,
      ),
      "R40-P1-07: PTT released back to classic preference MUST still settle parent grant with finished:true",
    )
  }

  // 5. R40-P1-11: Lost renderer acknowledgement after page DOM insertion returns distinct
  //    `outcome_unknown: true` and `useComposerVoice` neither reports cancellation nor copies into composer!
  {
    const { BrowserBridge } = await import("../src/background/browser-bridge")
    const prevChrome = (globalThis as any).chrome
    try {
      let sentCommit = false
      ;(globalThis as any).chrome = {
        tabs: {
          query: (_q: any, cb: any) => cb([{ id: 41, url: "https://example.test/form" }]),
          sendMessage: (_id: number, payload: any, cb: any) => {
            if (payload?.type === "voice.ptt.commit_text") {
              sentCommit = true
              cb(null) // Renderer inserted text then dropped ack!
            }
          },
          onUpdated: { addListener: () => {} },
          onRemoved: { addListener: () => {} },
        },
        debugger: { onDetach: { addListener: () => {} }, onEvent: { addListener: () => {} } },
        webNavigation: { onCommitted: { addListener: () => {} }, onHistoryStateUpdated: { addListener: () => {} } },
        runtime: {},
      }
      const bridge = new BrowserBridge()
      const res = await bridge.insertBoundPageText({
        tabId: 41,
        expectedUrl: "https://example.test/form",
        expectedDocId: "doc-41",
        text: "inserted once",
      })
      assert.equal(sentCommit, true)
      assert.equal(res.ok, false)
      assert.equal(res.outcome_unknown, true, "R40-P1-11: dropped renderer ack MUST return outcome_unknown:true")
      assert.equal(res.targetChanged, undefined, "R40-P1-11: dropped renderer ack MUST NOT report targetChanged:true")
    } finally {
      ;(globalThis as any).chrome = prevChrome
    }

    // Verify useComposerVoice handles `{ ok: false, outcome_unknown: true }` without copying into composer!
    const uiIns = harness(undefined, true, {
      insertReply: { ok: false, outcome_unknown: true, error: "insert_outcome_unknown" },
    })
    const stIns = makeState("thread-r40-ins", {
      dictationHotkeyEnabled: true,
      dictationHotkeyChord: "Control+Shift+Space",
      voiceModel: { sttEngine: "browser" },
    })
    const composerText = { current: "" }
    const oIns = {
      textRef: composerText,
      setText: (v: any) => { composerText.current = typeof v === "function" ? v(composerText.current) : v },
    }
    uiIns.renderComposer(stIns, oIns)
    uiIns.emit({
      type: "voice.ptt.from_page",
      kind: "down",
      tabId: 41,
      pageTarget: { tabId: 41, url: "https://example.test/form", docId: "doc-41", targetToken: "tok-41" },
    })
    await new Promise(r => setTimeout(r, 340))
    uiIns.runActiveTimers(500)
    await settle()
    assert.equal(uiIns.speechInstances.length, 1)
    uiIns.speechInstances[0].onstart?.()
    uiIns.speechInstances[0].onresult?.({
      resultIndex: 0,
      results: [{ isFinal: true, 0: { transcript: "do not duplicate" } }],
    })
    // R40-P1-12: Foreign tab blur MUST be ignored while owning page blur settles the hold!
    uiIns.emit({ type: "voice.ptt.from_page", kind: "blur", tabId: 99, targetToken: "tok-foreign" })
    await settle()
    assert.equal(uiIns.speechInstances[0].stopped, false, "R40-P1-12: foreign-tab blur MUST NOT stop owning hold")
    uiIns.emit({ type: "voice.ptt.from_page", kind: "blur", tabId: 41, targetToken: "tok-41" })
    await settle()
    assert.equal(uiIns.speechInstances[0].stopped, true, "R40-P1-12: originating-page blur MUST settle armed PTT hold")
    uiIns.speechInstances[0].onend?.()
    await settle()
    const rendered = uiIns.renderComposer(stIns, oIns)
    assert.equal(composerText.current, "", "R40-P1-11: outcome_unknown MUST NOT copy text into composer")
    assert.ok(
      rendered.voiceCapsuleHint?.includes("写入结果未确认"),
      `R40-P1-11: expected unknown-outcome notice, got: ${rendered.voiceCapsuleHint}`,
    )
  }
})

test("R41-P0-01, R41-P0-02, R41-P1-03..05, R41-P1-09 & R41-P1-10: strict allowlists for scroll/CDP/page-insert, stop deadline cap, refine warning persistence, unstarted desktop hold settlement, and full-chain double-tap lock blur", async () => {
  const settle = () => new Promise<void>((r) => setTimeout(r, 30))
  const makeState = (activeThreadId: string | null, extra: Record<string, unknown> = {}) => {
    return {
      activeThreadId,
      connectionState: "connected",
      voiceInputEnabled: true,
      voicePrivacyAckV1: true,
      voicePrivacyAckV2: true,
      voicePrivacyAckV3: true,
      voiceDictationMode: "classic",
      voiceRealtimeStreaming: false,
      asrRefinerEnabled: false,
      dictationHotkeyEnabled: true,
      dictationHotkeyChord: "Control+Shift+Space",
      voiceSoundEffects: false,
      meetingCaptureActive: false,
      voiceSystemState: null,
      voiceModel: {
        sttEngine: "local",
        localModelId: "medium",
        autoFallbackToBrowser: false,
        models: { medium: { status: "ready" } },
        binary: { status: "ready" },
      },
      ...extra,
    }
  }

  // 1. R41-P0-01 & R41-P0-02: Foreign scroll evidence (`page_changed`, `effect_verified`,
  //    `focused`, `hovered`, `dragged`, `locator_kind`) AND contradictory CDP RemoteObject
  //    (`result.type: "undefined"`, `result.outcome_unknown: true`) halt with 0 subsequent writes!
  {
    const { BrowserBridge } = await import("../src/background/browser-bridge")
    const { browserSiteTarget } = await import("../src/background/browser-site-target")
    const prevChrome = (globalThis as any).chrome
    try {
      const badScrollEnvelopes: Array<{ label: string; evalReply: any }> = [
        {
          label: "page_changed",
          evalReply: { result: { type: "object", value: { mode: "window", moved: false, before: 0, after: 0, deltaRequested: 120, page_changed: true } } },
        },
        {
          label: "effect_verified",
          evalReply: { result: { type: "object", value: { mode: "window", moved: false, before: 0, after: 0, deltaRequested: 120, effect_verified: true } } },
        },
        {
          label: "focused",
          evalReply: { result: { type: "object", value: { mode: "window", moved: false, before: 0, after: 0, deltaRequested: 120, focused: true } } },
        },
        {
          label: "locator_kind",
          evalReply: { result: { type: "object", value: { mode: "window", moved: false, before: 0, after: 0, deltaRequested: 120, locator_kind: "snapshot" } } },
        },
        {
          label: "cdp_result_type_undefined",
          evalReply: { result: { type: "undefined", value: { mode: "window", moved: false, before: 0, after: 0, deltaRequested: 120 } } },
        },
        {
          label: "cdp_result_outcome_unknown",
          evalReply: { result: { type: "object", outcome_unknown: true, value: { mode: "window", moved: false, before: 0, after: 0, deltaRequested: 120 } } },
        },
        {
          label: "window_scroll_y_contradiction",
          evalReply: { result: { type: "object", value: { mode: "window", moved: false, before: 0, after: 0, deltaRequested: 120, windowScrollY: 120 } } },
        },
        {
          label: "window_element_field_contradiction",
          evalReply: { result: { type: "object", value: { mode: "window", moved: false, before: 0, after: 0, deltaRequested: 120, tag: "DIV" } } },
        },
        {
          label: "cdp_result_unserializable_value",
          evalReply: { result: { type: "object", unserializableValue: "NaN", value: { mode: "window", moved: false, before: 0, after: 0, deltaRequested: 120 } } },
        },
        {
          label: "cdp_result_object_id",
          evalReply: { result: { type: "object", objectId: "obj-1", value: { mode: "window", moved: false, before: 0, after: 0, deltaRequested: 120 } } },
        },
        {
          label: "element_negative_scroll_height_alone",
          evalReply: { result: { type: "object", value: { mode: "element", moved: false, before: 0, after: 0, deltaRequested: 120, scrollHeight: -1 } } },
        },
        {
          label: "element_negative_client_height_alone",
          evalReply: { result: { type: "object", value: { mode: "element", moved: false, before: 0, after: 0, deltaRequested: 120, clientHeight: -1 } } },
        },
      ]
      for (const { label, evalReply } of badScrollEnvelopes) {
        const cdpMethods: string[] = []
        let scriptCalls = 0
        ;(globalThis as any).chrome = {
          debugger: {
            getTargets: async () => [{ tabId: 51, attached: false }],
            attach: async () => {},
            sendCommand: async (_t: any, method: string, params?: any) => {
              cdpMethods.push(
                method === "Input.dispatchKeyEvent" || method === "Input.dispatchMouseEvent"
                  ? `${method}:${params?.type}`
                  : method,
              )
              if (method === "Page.enable") return {}
              if (method === "Runtime.evaluate") return evalReply
              return {}
            },
            onDetach: { addListener: () => {} },
            onEvent: { addListener: () => {} },
          },
          scripting: {
            executeScript: async () => {
              scriptCalls += 1
              return [{ result: { mode: "window", moved: true, before: 0, after: 120, deltaRequested: 120 } }]
            },
          },
          tabs: { get: async () => ({ id: 51, url: "https://example.test/", active: true, discarded: false, incognito: false }), onUpdated: { addListener: () => {} }, onRemoved: { addListener: () => {} } },
          webNavigation: { onCommitted: { addListener: () => {} }, onHistoryStateUpdated: { addListener: () => {} } },
        }
        const site = await browserSiteTarget(51, "https://example.test/")
        const res = await new BrowserBridge().execute(
          "scroll",
          { tabId: 51, deltaY: 120 },
          undefined,
          undefined,
          { current: () => true, native: true, navigationKey: site!.navigation_key },
        )
        assert.equal(res.success, false, `R41-P0 (${label}): must fail`)
        assert.equal(res.outcome_unknown, true, `R41-P0 (${label}): must be outcome_unknown`)
        assert.deepEqual(cdpMethods, ["Page.enable", "Runtime.evaluate"], `R41-P0 (${label}): ZERO fallback writes permitted`)
        assert.equal(scriptCalls, 0, `R41-P0 (${label}): ZERO scripting fallback permitted`)
      }

      // 2. R41-P1-09: Contradictory page-insertion renderer acks MUST return `insert_outcome_unknown`!
      for (const badAck of [
        { ok: true, inserted: true, outcome_unknown: true, sameDoc: true, editable: true, url: "https://example.test/form" },
        { ok: true, inserted: true, sameDoc: false, editable: true, url: "https://example.test/form" },
        { ok: false, unsupported: true, inserted: true, sameDoc: true, editable: true, url: "https://example.test/form" },
        { ok: false, unsupported: true, inserted: "true", sameDoc: true, editable: true, url: "https://example.test/form" },
        { ok: false, unsupported: true, inserted: 1, sameDoc: true, editable: true, url: "https://example.test/form" },
      ]) {
        ;(globalThis as any).chrome = {
          tabs: {
            query: (_q: any, cb: any) => cb([{ id: 52, url: "https://example.test/form" }]),
            sendMessage: (_id: number, _payload: any, cb: any) => cb(badAck),
            onUpdated: { addListener: () => {} },
            onRemoved: { addListener: () => {} },
          },
          debugger: { onDetach: { addListener: () => {} }, onEvent: { addListener: () => {} } },
          webNavigation: { onCommitted: { addListener: () => {} }, onHistoryStateUpdated: { addListener: () => {} } },
          runtime: {},
        }
        const res = await new BrowserBridge().insertBoundPageText({
          tabId: 52,
          expectedUrl: "https://example.test/form",
          expectedDocId: "doc-52",
          text: "no duplicate",
        })
        assert.equal(res.ok, false, `R41-P1-09 (${JSON.stringify(badAck)}): must fail`)
        assert.equal(res.outcome_unknown, true, `R41-P1-09 (${JSON.stringify(badAck)}): must return outcome_unknown:true`)
        assert.equal(res.error, "insert_outcome_unknown")
      }
    } finally {
      ;(globalThis as any).chrome = prevChrome
    }
  }

  // 3. R41-P1-03: Graceful Stop MUST NOT extend inference timer past the original deadline!
  {
    const { createLocalSttAdapter } = await import("../src/sidepanel/voice/local-stt-adapter")
    const listeners = new Set<(m: any) => void>()
    const sent: any[] = []
    let endedAt = 0
    const softStopErrors: Array<{ code: string; partialStop?: boolean }> = []
    const adapter = createLocalSttAdapter(
      {
        onStart: () => {},
        onResult: () => {},
        onError: () => {},
        onSoftSegmentError: (code, opts) => { softStopErrors.push({ code, partialStop: opts?.partialStop }) },
        onEnd: () => { endedAt = Date.now() },
      },
      {
        send: (m) => { sent.push(m); return true },
        onMessage: (fn) => { listeners.add(fn); return () => listeners.delete(fn) },
        modelId: "medium",
        pendingTimeoutMs: 260,
        stopGraceMs: 900,
        startPcmStreamCapture: async (opts) => {
          setTimeout(() => opts.onPcmChunk(new Uint8Array(3200)), 5)
          return { backend: "audioworklet" as const, stop: async () => {}, abort: () => {} }
        },
      },
    )
    adapter.start({ sessionId: "p-r41-cap", mode: "continuous", streamPartial: true, segmentMs: 30, hardCapMs: 60000 })
    await new Promise((r) => setTimeout(r, 70))
    const end1 = sent.find((m) => m.type === "voice.stt.end" && m.sessionId === "p-r41-cap-s1")
    assert.ok(end1)
    listeners.forEach((fn) => fn({ type: "voice.stt.result", sessionId: "p-r41-cap-s1", text: "one" }))
    await new Promise((r) => setTimeout(r, 70))
    const end2 = sent.find((m) => m.type === "voice.stt.end" && m.sessionId === "p-r41-cap-s2")
    assert.ok(end2)
    const s2WaitStarted = Date.now()
    // Press Stop ~80ms into the 260ms budget (clearly BEFORE timeout, while stopGraceMs is 900ms!).
    await new Promise((r) => setTimeout(r, 80))
    adapter.stop()
    await new Promise((r) => setTimeout(r, 260))
    assert.ok(endedAt > 0, "R41-P1-03: graceful Stop MUST fire within original 260ms budget (NOT 80+900ms)")
    assert.ok(endedAt - s2WaitStarted < 450, `R41-P1-03: elapsed ${endedAt - s2WaitStarted}ms exceeded original deadline cap`)
    assert.ok(sent.some((m) => m.type === "voice.stt.abort" && m.sessionId === "p-r41-cap-s2"))
    assert.ok(
      softStopErrors.some((e) => e.code === "infer_timeout" && e.partialStop === true),
      `R42-P1-03: graceful Stop timeout after prior finals MUST emit onSoftSegmentError(infer_timeout, { partialStop: true }), got ${JSON.stringify(softStopErrors)}`,
    )
  }

  // 4. R41-P1-04: Automatic refinement preserves `trailing_segment_failed` warning through
  //    `START_REFINE -> REFINE_OK(unchanged)` AND `REFINE_OK(changed)` AND `REFINE_FAIL`!
  {
    const { reduceVoiceSession } = await import("../src/sidepanel/voice/session-reducer")
    const { initialVoiceSession } = await import("../src/sidepanel/voice/types")
    const makeRefining = () => {
      let s = reduceVoiceSession(initialVoiceSession(true), { type: "USER_TOGGLE_START", sessionId: "s-r41", baseText: "" })
      s = reduceVoiceSession(s, { type: "ENGINE_START" })
      s = reduceVoiceSession(s, { type: "ENGINE_RESULT", finalChunk: "one" })
      s = reduceVoiceSession(s, { type: "CAPTURE_STOPPED" })
      s = reduceVoiceSession(s, { type: "SOFT_CAP_HINT", code: "trailing_segment_failed", message: "最后一段识别失败，已保留先前识别的文字。" })
      s = reduceVoiceSession(s, { type: "ENGINE_END" })
      assert.equal(s.errorCode, "trailing_segment_failed")
      s = reduceVoiceSession(s, { type: "START_REFINE", refineGen: 1, rawSnapshot: "one", owner: "t1", destination: "composer" })
      assert.equal(s.phase, "refining")
      return s
    }
    const okUnchanged = reduceVoiceSession(makeRefining(), { type: "REFINE_OK", refineGen: 1, text: "one", unchanged: true })
    assert.equal(okUnchanged.errorCode, "trailing_segment_failed")
    assert.ok(okUnchanged.banner?.includes("最后一段识别失败"), `R41-P1-04 unchanged: got ${okUnchanged.banner}`)
    const okChanged = reduceVoiceSession(makeRefining(), { type: "REFINE_OK", refineGen: 1, text: "One.", unchanged: false })
    assert.equal(okChanged.errorCode, "trailing_segment_failed")
    assert.ok(okChanged.banner?.includes("最后一段识别失败") && okChanged.banner?.includes("已应用识别纠错"))
    const failed = reduceVoiceSession(makeRefining(), { type: "REFINE_FAIL", refineGen: 1, code: "timeout" })
    assert.equal(failed.errorCode, "trailing_segment_failed")
    assert.ok(failed.banner?.includes("最后一段识别失败"))
  }

  // 5. R41-P1-05B: Desktop PTT hold claimed & released BEFORE mic permission resolves
  //    MUST send `{ active: false, finished: true }` (NO `chord`) so native retires grant!
  {
    let resolvePerm!: (v: { state: string }) => void
    const permPromise = new Promise<{ state: string }>((r) => { resolvePerm = r })
    const uiEarly = harness({ query: () => permPromise }, true)
    const desktopSess = "v-aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa-bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"
    const stDesk = makeState("thread-r41-early", {
      voiceModel: {
        sttEngine: "local",
        localModelId: "medium",
        autoFallbackToBrowser: false,
        models: { medium: { status: "ready" } },
        binary: { status: "ready" },
        desktopVoice: {
          active: "medium",
          registered: ["medium"],
          dictation: true,
          refine: false,
          preload: "ready",
          session: desktopSess,
        },
      },
    })
    uiEarly.renderComposer(stDesk, { textRef: { current: "" }, setText() {} })
    await settle()
    // Hold down on page -> wait 330ms -> claims & notifies `active: true` -> waits on `permPromise`!
    uiEarly.emit({
      type: "voice.ptt.from_page",
      kind: "down",
      tabId: 61,
      pageTarget: { tabId: 61, url: "https://a.example/", docId: "doc-61", targetToken: "tok-early-61" },
    })
    await new Promise((r) => setTimeout(r, 330))
    uiEarly.runActiveTimers(500)
    await settle()
    assert.equal(uiEarly.microphoneOpens(), 0, "still awaiting mic permission")
    assert.ok(
      uiEarly.sent.some((m) => m.type === "voice.dictation.hold_state" && m.sessionId === desktopSess && m.active === true),
      "expected hold_state active:true after claim",
    )
    // Release BEFORE permission resolves!
    uiEarly.emit({ type: "voice.ptt.from_page", kind: "up", tabId: 61, targetToken: "tok-early-61" })
    await settle()
    resolvePerm({ state: "granted" })
    await settle()
    assert.equal(uiEarly.microphoneOpens(), 0, "released hold MUST NOT open mic after late permission")
    const settleFrame = uiEarly.sent.find(
      (m) => m.type === "voice.dictation.hold_state" && m.sessionId === desktopSess && m.active === false && m.finished === true,
    )
    assert.ok(settleFrame, "R41-P1-05B: unstarted desktop hold release MUST send hold_state finished:true")
    assert.equal("chord" in settleFrame!, false, "R41-P1-05B: finished:true frame MUST omit chord for dictation.rs:157")
  }

  // 6. R41-P1-10: Complete content-script (`voice-ptt.ts`) -> background worker (`handleRuntimeMessage`)
  //    -> `useComposerVoice` chain for double-tap lock (`down -> up -> down -> up -> blur`)!
  {
    const bgFile = path.resolve(process.cwd(), "src/background/index.ts")
    const bgRaw = fs.readFileSync(bgFile, "utf8")
    const bgSource = ts.createSourceFile(bgFile, bgRaw, ts.ScriptTarget.Latest, true)
    const handlerNode = bgSource.statements.find(
      (n) => ts.isFunctionDeclaration(n) && n.name?.text === "handleRuntimeMessage",
    )
    const stripNode = bgSource.statements.find(
      (n) => ts.isFunctionDeclaration(n) && n.name?.text === "stripUrlFragment",
    )
    assert.ok(handlerNode && stripNode)
    const bgJs = ts.transpileModule(
      `const pagePttTargets = new Map(); const activePagePttByTab = new Map(); const claimedPagePttGestures = new Map(); const usedPagePttSessions = new Set();\n${stripNode!.getText(bgSource)}\n${handlerNode!.getText(bgSource)}\nreturn handleRuntimeMessage`,
      { compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.CommonJS } },
    ).outputText

    const uiLock = harness(undefined, true)
    const stLock = makeState("thread-r41-lock", {
      dictationHotkeyEnabled: true,
      dictationHotkeyChord: "Control+Shift+Space",
      voiceModel: { sttEngine: "browser" },
    })
    const textLock = { current: "" }
    uiLock.renderComposer(stLock, {
      textRef: textLock,
      setText: (v: any) => { textLock.current = typeof v === "function" ? v(textLock.current) : v },
    })
    await settle()

    const forwardedFromBg: any[] = []
    const bgRouter = new Function("chrome", bgJs)({
      runtime: {
        id: "ext-r41",
        sendMessage: (msg: any) => {
          forwardedFromBg.push(msg)
          uiLock.emit(msg)
        },
      },
    })

    // Execute real `src/contents/voice-ptt.ts` in a VM sandbox wired directly to `bgRouter`!
    const contentFile = path.resolve(process.cwd(), "src/contents/voice-ptt.ts")
    const contentJs = ts.transpileModule(fs.readFileSync(contentFile, "utf8"), {
      compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.CommonJS },
    }).outputText
    const winHandlers = new Map<string, Set<(ev: any) => void>>()
    const docHandlers = new Map<string, Set<(ev: any) => void>>()
    const fakeTextarea = { tagName: "TEXTAREA", isContentEditable: false }
    const contentMods = new Map<string, any>()
    const loadContentDep = (id: string) => {
      const target = path.resolve(path.dirname(contentFile), id)
      const actual = [target + ".ts", target + ".tsx"].find((f) => fs.existsSync(f))!
      if (contentMods.has(actual)) return contentMods.get(actual)
      const mod = { exports: {} as any }
      contentMods.set(actual, mod.exports)
      const code = ts.transpileModule(fs.readFileSync(actual, "utf8"), {
        compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.CommonJS },
      }).outputText
      vm.runInNewContext(code, { exports: mod.exports, module: mod, require: loadContentDep })
      contentMods.set(actual, mod.exports)
      return mod.exports
    }
    const contentCtx: any = {
      exports: {},
      module: { exports: {} },
      require: loadContentDep,
      setTimeout,
      clearTimeout,
      Date,
      Math,
      window: {
        location: { href: "https://page.example/edit" },
        addEventListener: (t: string, fn: (ev: any) => void) => {
          if (!winHandlers.has(t)) winHandlers.set(t, new Set())
          winHandlers.get(t)!.add(fn)
        },
      },
      document: {
        activeElement: fakeTextarea,
        hidden: false,
        addEventListener: (t: string, fn: (ev: any) => void) => {
          if (!docHandlers.has(t)) docHandlers.set(t, new Set())
          docHandlers.get(t)!.add(fn)
        },
      },
      chrome: {
        storage: {
          local: { get: (_k: any, cb: any) => cb({ dictationHotkeyEnabled: true, dictationHotkeyChord: "Control+Shift+Space" }) },
          onChanged: { addListener: () => {} },
        },
        runtime: {
          onMessage: { addListener: () => {} },
          sendMessage: (msg: any) => {
            bgRouter(msg, () => {}, { tab: { id: 71, url: "https://page.example/edit" }, frameId: 0 })
          },
        },
      },
    }
    vm.runInNewContext(contentJs, contentCtx)
    const fireKey = (type: "keydown" | "keyup") => {
      const ev = {
        key: " ",
        code: "Space",
        ctrlKey: true,
        shiftKey: true,
        altKey: false,
        metaKey: false,
        repeat: false,
        preventDefault() {},
        stopPropagation() {},
      }
      winHandlers.get(type)?.forEach((fn) => fn(ev))
    }
    // Double-tap lock: down -> up -> down -> up
    fireKey("keydown")
    fireKey("keyup")
    fireKey("keydown")
    fireKey("keyup")
    await settle()
    const lockedState = uiLock.renderComposer(stLock, { textRef: textLock, setText() {} })
    assert.equal(lockedState.pttLocked, true, "R41-P1-10: double-tap MUST enter locked state")
    assert.equal(uiLock.speechInstances.length, 1)
    uiLock.speechInstances[0].onstart?.()
    assert.equal(uiLock.speechInstances[0].stopped, false)
    // Originating page loses focus (`blur`) AFTER second `up`!
    winHandlers.get("blur")?.forEach((fn) => fn({}))
    await settle()
    assert.ok(
      forwardedFromBg.some((m) => m.type === "voice.ptt.from_page" && m.kind === "blur" && m.tabId === 71 && typeof m.targetToken === "string"),
      "R41-P1-10: content-script -> background MUST forward scoped blur during double-tap lock",
    )
    assert.equal(
      uiLock.speechInstances[0].stopped,
      true,
      "R41-P1-10: originating-page blur MUST settle double-tap locked PTT recording",
    )
  }

  // 7. R42-P1-04: Releasing a superseded desktop PTT hold (after composer mic click
  //    superseded it while mic permission was pending) MUST NOT send `finished: true`!
  {
    let resolvePerm1!: (v: { state: string }) => void
    let resolvePerm2!: (v: { state: string }) => void
    let queryCount = 0
    const uiSup = harness(
      {
        query: () => {
          queryCount += 1
          if (queryCount === 1) return new Promise<{ state: string }>((r) => { resolvePerm1 = r })
          return new Promise<{ state: string }>((r) => { resolvePerm2 = r })
        },
      },
      true,
    )
    const desktopSess = "v-cccccccccccccccccccccccccccccccc-dddddddddddddddddddddddddddddddd"
    const stSup = makeState("thread-r42-sup", {
      voiceModel: {
        sttEngine: "local",
        localModelId: "medium",
        autoFallbackToBrowser: false,
        models: { medium: { status: "ready" } },
        binary: { status: "ready" },
        desktopVoice: {
          active: "medium",
          registered: ["medium"],
          dictation: true,
          refine: false,
          preload: "ready",
          session: desktopSess,
        },
      },
    })
    const composerSup = uiSup.renderComposer(stSup, { textRef: { current: "" }, setText() {} })
    await settle()
    // 1. Claim desktop PTT hold while mic permission 1 remains pending
    uiSup.emit({
      type: "voice.ptt.from_page",
      kind: "down",
      tabId: 72,
      pageTarget: { tabId: 72, url: "https://sup.example/", docId: "doc-72", targetToken: "tok-sup-72" },
    })
    await new Promise((r) => setTimeout(r, 330))
    uiSup.runActiveTimers(500)
    await settle()
    assert.ok(
      uiSup.sent.some((m) => m.type === "voice.dictation.hold_state" && m.sessionId === desktopSess && m.active === true),
    )
    // 2. Click composer microphone to supersede the pending hold
    composerSup.voice.toggle()
    await settle()
    // 3. Release the former hotkey BEFORE permission 2 resolves
    uiSup.emit({ type: "voice.ptt.from_page", kind: "up", tabId: 72, targetToken: "tok-sup-72" })
    await settle()
    const retiredBySupersededHold = uiSup.sent.some(
      (m) => m.type === "voice.dictation.hold_state" && m.sessionId === desktopSess && m.finished === true,
    )
    assert.equal(
      retiredBySupersededHold,
      false,
      "R42-P1-04: releasing a superseded PTT hold MUST NOT send finished:true and retire the newer grant",
    )
    // 4. Permission 2 resolves -> newer composer mic recording starts normally!
    resolvePerm1({ state: "granted" })
    resolvePerm2({ state: "granted" })
    await settle()
    assert.equal(uiSup.microphoneOpens(), 1, "R42-P1-04: newer composer mic start MUST proceed cleanly")
  }

  // 8. R42-P1-09: Short-tap blur during `await_double` (`0ms Down -> 40ms Up -> 60ms Blur
  //    -> 140ms Refocus+Down -> 180ms Up -> timer -> blur`) keeps page & sidepanel in 100% lockstep!
  {
    const bgFile = path.resolve(process.cwd(), "src/background/index.ts")
    const bgRaw = fs.readFileSync(bgFile, "utf8")
    const bgSource = ts.createSourceFile(bgFile, bgRaw, ts.ScriptTarget.Latest, true)
    const handlerNode = bgSource.statements.find(
      (n) => ts.isFunctionDeclaration(n) && n.name?.text === "handleRuntimeMessage",
    )
    const stripNode = bgSource.statements.find(
      (n) => ts.isFunctionDeclaration(n) && n.name?.text === "stripUrlFragment",
    )
    assert.ok(handlerNode && stripNode)
    const bgJs = ts.transpileModule(
      `const pagePttTargets = new Map(); const activePagePttByTab = new Map(); const claimedPagePttGestures = new Map(); const usedPagePttSessions = new Set();\n${stripNode!.getText(bgSource)}\n${handlerNode!.getText(bgSource)}\nreturn handleRuntimeMessage`,
      { compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.CommonJS } },
    ).outputText

    const uiSync = harness(undefined, true)
    const stSync = makeState("thread-r42-sync", {
      dictationHotkeyEnabled: true,
      dictationHotkeyChord: "Control+Shift+Space",
      voiceModel: { sttEngine: "browser" },
    })
    const textSync = { current: "" }
    uiSync.renderComposer(stSync, { textRef: textSync, setText() {} })
    await settle()

    const forwardedSync: any[] = []
    const bgRouter = new Function("chrome", bgJs)({
      runtime: {
        id: "ext-test",
        sendMessage: (m: any) => {
          forwardedSync.push(m)
          if (m?.type === "voice.ptt.from_page") uiSync.emit(m)
        },
      },
    })
    const contentRaw = fs.readFileSync(path.resolve(process.cwd(), "src/contents/voice-ptt.ts"), "utf8")
    const contentJs = ts.transpileModule(contentRaw, {
      compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.CommonJS },
    }).outputText
    const winHandlers = new Map<string, Array<(ev: any) => void>>()
    const hotkeyMod = await import("../src/sidepanel/voice/hotkey-chord")
    const insertMod = await import("../src/sidepanel/voice/insert-target")
    const pttMod = await import("../src/sidepanel/voice/ptt-reducer")
    const contentCtx: any = {
      exports: {},
      require: (id: string) => {
        if (id.includes("hotkey-chord")) return hotkeyMod
        if (id.includes("insert-target")) return insertMod
        if (id.includes("ptt-reducer")) return pttMod
        throw new Error(`unexpected require: ${id}`)
      },
      setTimeout,
      clearTimeout,
      Date,
      Math,
      Event: class {},
      window: {
        location: { href: "https://page.example/edit2" },
        addEventListener: (t: string, fn: (ev: any) => void) => {
          const list = winHandlers.get(t) ?? []
          list.push(fn)
          winHandlers.set(t, list)
        },
      },
      document: {
        hidden: false,
        activeElement: { tagName: "TEXTAREA", isContentEditable: false },
        addEventListener: () => {},
      },
      chrome: {
        storage: {
          local: { get: (_keys: any, cb: any) => cb({ dictationHotkeyEnabled: true, dictationHotkeyChord: "Control+Shift+Space" }) },
          onChanged: { addListener: () => {} },
        },
        runtime: {
          onMessage: { addListener: () => {} },
          sendMessage: (msg: any) => {
            bgRouter(msg, () => {}, { tab: { id: 73, url: "https://page.example/edit2" }, frameId: 0 })
          },
        },
      },
    }
    vm.runInNewContext(contentJs, contentCtx)
    const fireKey = (type: "keydown" | "keyup") => {
      const ev = {
        key: " ",
        code: "Space",
        ctrlKey: true,
        shiftKey: true,
        altKey: false,
        metaKey: false,
        repeat: false,
        preventDefault() {},
        stopPropagation() {},
      }
      winHandlers.get(type)?.forEach((fn) => fn(ev))
    }
    // 0ms Down -> 40ms Up -> 60ms Blur (during `await_double`!)
    fireKey("keydown")
    await new Promise((r) => setTimeout(r, 40))
    fireKey("keyup")
    await new Promise((r) => setTimeout(r, 20))
    winHandlers.get("blur")?.forEach((fn) => fn({}))
    await settle()
    // 140ms Refocus + Down -> 180ms Up (MUST NOT enter locked!)
    await new Promise((r) => setTimeout(r, 80))
    fireKey("keydown")
    await new Promise((r) => setTimeout(r, 40))
    fireKey("keyup")
    await settle()
    const afterSecondTap = uiSync.renderComposer(stSync, { textRef: textSync, setText() {} })
    assert.equal(
      afterSecondTap.pttLocked,
      false,
      "R42-P1-09: short-tap blur during await_double MUST settle sidepanel so subsequent tap does NOT falsely lock",
    )
    assert.equal(
      uiSync.speechInstances.length,
      0,
      "R42-P1-09: short tap after blur MUST NOT start locked recording",
    )
  }

  // 9. R43-P1-03: Permission refusal (`prompt` and `denied`) MUST settle claimed desktop
  //    dictation grant ONCE (`finished: true`, no `chord`) so the next hold is never stranded!
  for (const permState of ["prompt", "denied"] as const) {
    let resolvePerm!: (v: { state: string }) => void
    const uiPerm = harness(
      { query: () => new Promise<{ state: string }>((r) => { resolvePerm = r }) },
      true,
    )
    const desktopSess = `v-eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee-${permState.padEnd(32, "0")}`
    const stPerm = makeState(`thread-r43-perm-${permState}`, {
      voiceModel: {
        sttEngine: "local",
        localModelId: "medium",
        autoFallbackToBrowser: false,
        models: { medium: { status: "ready" } },
        binary: { status: "ready" },
        desktopVoice: {
          active: "medium",
          registered: ["medium"],
          dictation: true,
          refine: false,
          preload: "ready",
          session: desktopSess,
        },
      },
    })
    uiPerm.renderComposer(stPerm, { textRef: { current: "" }, setText() {} })
    await settle()
    uiPerm.emit({
      type: "voice.ptt.from_page",
      kind: "down",
      tabId: 81,
      pageTarget: { tabId: 81, url: "https://perm.example/", docId: "doc-81", targetToken: `tok-perm-${permState}` },
    })
    await new Promise((r) => setTimeout(r, 330))
    uiPerm.runActiveTimers(500)
    await settle()
    assert.ok(
      uiPerm.sent.some((m) => m.type === "voice.dictation.hold_state" && m.sessionId === desktopSess && m.active === true),
      `R43-P1-03 (${permState}): expected active:true hold frame`,
    )
    // Permission resolves as prompt/denied BEFORE release!
    resolvePerm({ state: permState })
    await settle()
    // Release the chord after permission refusal.
    uiPerm.emit({ type: "voice.ptt.from_page", kind: "up", tabId: 81, targetToken: `tok-perm-${permState}` })
    await settle()
    const finishes = uiPerm.sent.filter(
      (m) => m.type === "voice.dictation.hold_state" && m.sessionId === desktopSess && m.active === false && m.finished === true,
    )
    assert.equal(
      finishes.length,
      1,
      `R43-P1-03 (${permState}): permission refusal MUST settle desktop grant exactly once, got ${JSON.stringify(finishes)}`,
    )
    assert.equal("chord" in finishes[0]!, false, `R43-P1-03 (${permState}): finished:true MUST omit chord`)
  }

  // 10. R43-P1-05: Delayed page dictation MUST bind originating editable input A and refuse
  //     to overwrite input B when focus moves from A to B before transcript delivery!
  {
    const contentRaw = fs.readFileSync(path.resolve(process.cwd(), "src/contents/voice-ptt.ts"), "utf8")
    const contentJs = ts.transpileModule(contentRaw, {
      compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.CommonJS },
    }).outputText
    const hotkeyMod = await import("../src/sidepanel/voice/hotkey-chord")
    const insertMod = await import("../src/sidepanel/voice/insert-target")
    const pttMod = await import("../src/sidepanel/voice/ptt-reducer")

    const makeInput = (initial: string) => ({
      tagName: "INPUT",
      isContentEditable: false,
      disabled: false,
      readOnly: false,
      isConnected: true,
      value: initial,
      selectionStart: 0,
      selectionEnd: initial.length,
      setRangeText(text: string, start: number, end: number) {
        this.value = this.value.slice(0, start) + text + this.value.slice(end)
      },
      dispatchEvent() {},
    })
    const inputA = makeInput("")
    const inputB = makeInput("keep")
    const docObj: any = { hidden: false, activeElement: inputA, addEventListener: () => {} }
    const winHandlers = new Map<string, Array<(ev: any) => void>>()
    let msgListener: ((msg: any, sender: any, sendResponse: (r: any) => void) => any) | null = null
    const sentPageChords: any[] = []
    vm.runInNewContext(contentJs, {
      exports: {},
      require: (id: string) => {
        if (id.includes("hotkey-chord")) return hotkeyMod
        if (id.includes("insert-target")) return insertMod
        if (id.includes("ptt-reducer")) return pttMod
        throw new Error(`unexpected require: ${id}`)
      },
      setTimeout,
      clearTimeout,
      Date,
      Math,
      Event: class {},
      window: {
        location: { href: "https://page.example/two-inputs" },
        addEventListener: (t: string, fn: (ev: any) => void) => {
          const list = winHandlers.get(t) ?? []
          list.push(fn)
          winHandlers.set(t, list)
        },
      },
      document: docObj,
      chrome: {
        storage: {
          local: { get: (_keys: any, cb: any) => cb({ dictationHotkeyEnabled: true, dictationHotkeyChord: "Control+Shift+Space" }) },
          onChanged: { addListener: () => {} },
        },
        runtime: {
          onMessage: { addListener: (fn: any) => { msgListener = fn } },
          sendMessage: (m: any) => { sentPageChords.push(m) },
        },
      },
    })
    const keyEv = {
      key: " ",
      code: "Space",
      ctrlKey: true,
      shiftKey: true,
      altKey: false,
      metaKey: false,
      repeat: false,
      preventDefault() {},
      stopPropagation() {},
    }
    // Start dictation in input A and release chord
    winHandlers.get("keydown")?.forEach((fn) => fn(keyEv))
    winHandlers.get("keyup")?.forEach((fn) => fn(keyEv))
    const downChord = sentPageChords.find((m) => m.type === "voice.ptt.page_chord" && m.kind === "down")
    assert.ok(downChord?.pageDocId && downChord?.pageGestureId, "R43-P1-05: page down chord MUST bind pageGestureId")

    // Move focus to input B (with `"keep"` selected) BEFORE transcript arrives!
    docObj.activeElement = inputB
    let commitReply: any = null
    msgListener!(
      {
        type: "voice.ptt.commit_text",
        docId: downChord.pageDocId,
        expectedUrl: "https://page.example/two-inputs",
        gestureId: downChord.pageGestureId,
        text: "new",
      },
      {},
      (res: any) => { commitReply = res },
    )
    assert.equal(commitReply?.ok, false, "R43-P1-05: commit MUST refuse when focus moved to input B")
    assert.equal(commitReply?.targetChanged, true)
    assert.equal(inputA.value, "", "R43-P1-05: input A stays untouched")
    assert.equal(inputB.value, "keep", "R43-P1-05: input B MUST NOT be overwritten with 'new'")
  }

  // 11. R43-P1-06: Full-chain asynchronous delivery (`voice-ptt.ts` -> `background/index.ts`
  //     -> `useComposerVoice`) with compressed IPC jitter (`Down@0ms->100ms`, `Up@40ms->140ms`,
  //     `Down@360ms->365ms`, `Up@400ms->405ms`, `Tick@701ms`) uses ONE authoritative `eventAt`
  //     timeline so page & sidepanel NEVER diverge into idle vs locked!
  {
    const bgFile = path.resolve(process.cwd(), "src/background/index.ts")
    const bgRaw = fs.readFileSync(bgFile, "utf8")
    const bgSource = ts.createSourceFile(bgFile, bgRaw, ts.ScriptTarget.Latest, true)
    const handlerNode = bgSource.statements.find(
      (n) => ts.isFunctionDeclaration(n) && n.name?.text === "handleRuntimeMessage",
    )
    const stripNode = bgSource.statements.find(
      (n) => ts.isFunctionDeclaration(n) && n.name?.text === "stripUrlFragment",
    )
    assert.ok(handlerNode && stripNode)
    const bgJs = ts.transpileModule(
      `const pagePttTargets = new Map(); const activePagePttByTab = new Map(); const claimedPagePttGestures = new Map(); const usedPagePttSessions = new Set();\n${stripNode!.getText(bgSource)}\n${handlerNode!.getText(bgSource)}\nreturn handleRuntimeMessage`,
      { compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.CommonJS } },
    ).outputText

    const uiAsync = harness(undefined, true)
    const stAsync = makeState("thread-r43-async", {
      dictationHotkeyEnabled: true,
      dictationHotkeyChord: "Control+Shift+Space",
      voiceModel: { sttEngine: "browser" },
    })
    const textAsync = { current: "" }
    uiAsync.renderComposer(stAsync, { textRef: textAsync, setText() {} })
    await settle()

    const queuedFromBg: any[] = []
    const bgRouter = new Function("chrome", bgJs)({
      runtime: {
        id: "ext-async",
        sendMessage: (m: any) => {
          if (m?.type === "voice.ptt.from_page") queuedFromBg.push(m)
        },
      },
    })
    const contentRaw = fs.readFileSync(path.resolve(process.cwd(), "src/contents/voice-ptt.ts"), "utf8")
    const contentJs = ts.transpileModule(contentRaw, {
      compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.CommonJS },
    }).outputText
    const hotkeyMod = await import("../src/sidepanel/voice/hotkey-chord")
    const insertMod = await import("../src/sidepanel/voice/insert-target")
    const pttMod = await import("../src/sidepanel/voice/ptt-reducer")
    const winHandlers = new Map<string, Array<(ev: any) => void>>()
    const baseT = Date.now()
    let fakePageNow = baseT
    const FakeDate = class extends Date {
      static override now() { return fakePageNow }
    }
    const vmTimers = new Set<ReturnType<typeof setTimeout>>()
    vm.runInNewContext(contentJs, {
      exports: {},
      require: (id: string) => {
        if (id.includes("hotkey-chord")) return hotkeyMod
        if (id.includes("insert-target")) return insertMod
        if (id.includes("ptt-reducer")) return pttMod
        throw new Error(`unexpected require: ${id}`)
      },
      setTimeout: (fn: (...a: any[]) => void, ms?: number) => {
        const h = setTimeout(() => {
          vmTimers.delete(h)
          fn()
        }, ms)
        vmTimers.add(h)
        return h
      },
      clearTimeout: (h: ReturnType<typeof setTimeout>) => {
        vmTimers.delete(h)
        clearTimeout(h)
      },
      Date: FakeDate,
      Math,
      Event: class {},
      window: {
        location: { href: "https://async.example/edit" },
        addEventListener: (t: string, fn: (ev: any) => void) => {
          const list = winHandlers.get(t) ?? []
          list.push(fn)
          winHandlers.set(t, list)
        },
      },
      document: {
        hidden: false,
        activeElement: { tagName: "TEXTAREA", isContentEditable: false },
        addEventListener: () => {},
      },
      chrome: {
        storage: {
          local: { get: (_keys: any, cb: any) => cb({ dictationHotkeyEnabled: true, dictationHotkeyChord: "Control+Shift+Space" }) },
          onChanged: { addListener: () => {} },
        },
        runtime: {
          onMessage: { addListener: () => {} },
          sendMessage: (msg: any) => {
            bgRouter(msg, () => {}, { tab: { id: 83, url: "https://async.example/edit" }, frameId: 0 })
          },
        },
      },
    })
    const fireKey = (type: "keydown" | "keyup") => {
      const ev = {
        key: " ",
        code: "Space",
        ctrlKey: true,
        shiftKey: true,
        altKey: false,
        metaKey: false,
        repeat: false,
        preventDefault() {},
        stopPropagation() {},
      }
      winHandlers.get(type)?.forEach((fn) => fn(ev))
    }
    // Page timeline: Down@0ms, Up@40ms, Down@360ms (gap 320ms > 300ms!), Up@400ms
    fakePageNow = baseT
    fireKey("keydown")
    fakePageNow = baseT + 40
    fireKey("keyup")
    fakePageNow = baseT + 360
    fireKey("keydown")
    fakePageNow = baseT + 400
    fireKey("keyup")
    assert.equal(queuedFromBg.length, 4, "R43-P1-06: full chain must forward all 4 chord frames")
    assert.deepEqual(
      queuedFromBg.map((m) => m.eventAt),
      [baseT, baseT + 40, baseT + 360, baseT + 400],
      "R43-P1-06: background worker MUST preserve authoritative page eventAt timestamps",
    )
    // Deliver ALL 4 frames back-to-back to sidepanel (simulating compressed IPC jitter
    // where wall-clock gap is <5ms << 300ms while authoritative page gap is 320ms > 300ms)!
    for (const msg of queuedFromBg) {
      uiAsync.emit(msg)
    }
    fakePageNow = baseT + 701
    for (const h of vmTimers) clearTimeout(h)
    vmTimers.clear()
    await settle()
    const asyncView = uiAsync.renderComposer(stAsync, { textRef: textAsync, setText() {} })
    assert.equal(
      asyncView.pttLocked,
      false,
      "R43-P1-06: full-chain IPC jitter compressing 320ms page gap into <5ms panel gap MUST NOT falsely lock",
    )
    assert.equal(
      uiAsync.speechInstances.length,
      0,
      "R43-P1-06: authoritative eventAt timeline MUST keep sidepanel idle alongside page",
    )
  }

  // 12. R44-P0-01, R44-P0-02, R44-P0-04: Mid-scroll navigation invalidation, impossible
  //     element dimensions independent of `moved`, and multi-row scripting receipt rejection!
  {
    const { BrowserBridge } = await import("../src/background/browser-bridge")
    const { browserSiteTarget } = await import("../src/background/browser-site-target")

    // R44-P0-01: Navigate tab 31 from document A -> B while `mouseWheel` awaits ack.
    // MUST return `outcome_unknown: true` with 0 `keyDown`, 0 `keyUp`, and 0 `scripting` writes!
    for (const signalMode of ["tab_updated_event", "live_url_change_only"] as const) {
      const prevChrome = (globalThis as any).chrome
      const cdpMethods: string[] = []
      let scriptingCalls = 0
      let currentUrl = "https://doc-a.example/page"
      const tabUpdatedListeners: Array<(tabId: number, info: any, tab: any) => void> = []
      let resolveWheel: ((v: any) => void) | null = null
      ;(globalThis as any).chrome = {
        runtime: { lastError: undefined },
        tabs: {
          get: async (id: number) => ({ id, url: currentUrl, active: true, incognito: false }),
          onActivated: { addListener() {} },
          onRemoved: { addListener() {} },
          onUpdated: { addListener: (fn: any) => tabUpdatedListeners.push(fn) },
          onDetached: { addListener() {} },
        },
        scripting: {
          executeScript: async () => {
            scriptingCalls += 1
            return [{ frameId: 0, documentId: "doc-b", result: { mode: "window", moved: true, before: 0, after: 400, windowScrollY: 400, deltaRequested: 400 } }]
          },
        },
        debugger: {
          attach: async () => {},
          getTargets: async () => [{ tabId: 31, attached: false }],
          sendCommand: async (_t: any, method: string, params?: any) => {
            const label = method.startsWith("Input.") ? `${method}:${params.type}` : method
            cdpMethods.push(label)
            if (method === "Runtime.evaluate") {
              return {
                result: {
                  type: "object",
                  value: {
                    mode: "window",
                    moved: false,
                    before: 0,
                    after: 0,
                    windowScrollY: 0,
                    deltaRequested: 400,
                  },
                },
              }
            }
            if (method === "Input.dispatchMouseEvent" && params?.type === "mouseWheel") {
              return new Promise((resolve) => {
                resolveWheel = resolve
              })
            }
            return {}
          },
          onDetach: { addListener() {} },
          onEvent: { addListener() {} },
        },
      }
      try {
        const siteA = await browserSiteTarget(31, currentUrl)
        const bridge = new BrowserBridge()
        const scrollPromise = bridge.execute(
          "scroll",
          { tabId: 31, deltaY: 400 },
          undefined,
          undefined,
          { native: true, current: () => true, navigationKey: siteA!.navigation_key },
        )
        // Wait until `mouseWheel` is in-flight
        for (let i = 0; i < 40 && !resolveWheel; i++) await settle()
        assert.ok(resolveWheel, `R44-P0-01 (${signalMode}): mouseWheel must be awaiting ack`)
        // Navigate tab 31 to document B while WebSocket stays connected!
        currentUrl = "https://doc-b.example/other"
        if (signalMode === "tab_updated_event") {
          for (const fn of tabUpdatedListeners) {
            fn(31, { url: currentUrl, status: "loading" }, { id: 31, url: currentUrl })
          }
          bridge.invalidateInteractiveSnapshots(31)
        }
        resolveWheel!({})
        const res = await scrollPromise
        assert.equal(res.success, false, `R44-P0-01 (${signalMode}): navigated scroll must fail`)
        assert.equal(res.outcome_unknown, true, `R44-P0-01 (${signalMode}): navigated scroll must return outcome_unknown`)
        assert.deepEqual(
          cdpMethods.filter((m) => m !== "Page.enable"),
          ["Runtime.evaluate", "Input.dispatchMouseEvent:mouseWheel"],
          `R44-P0-01 (${signalMode}): MUST send 0 keyDown/keyUp to document B`,
        )
        assert.equal(scriptingCalls, 0, `R44-P0-01 (${signalMode}): MUST send 0 scripting writes to document B`)
      } finally {
        ;(globalThis as any).chrome = prevChrome
      }
    }

    // R44-P0-02: Impossible element dimensions (`scrollHeight: 100, clientHeight: 200`) with
    // `moved: false` MUST return `outcome_unknown: true` and dispatch 0 fallback writes!
    {
      const prevChrome = (globalThis as any).chrome
      const cdpMethods: string[] = []
      let scriptingCalls = 0
      ;(globalThis as any).chrome = {
        runtime: { lastError: undefined },
        tabs: {
          get: async (id: number) => ({ id, url: "https://doc-a.example/feed", active: true, incognito: false }),
          onActivated: { addListener() {} },
          onRemoved: { addListener() {} },
        },
        scripting: {
          executeScript: async () => {
            scriptingCalls += 1
            return [{ frameId: 0, result: { mode: "window", moved: true, before: 0, after: 400, windowScrollY: 400, deltaRequested: 400 } }]
          },
        },
        debugger: {
          attach: async () => {},
          getTargets: async () => [{ tabId: 31, attached: false }],
          sendCommand: async (_t: any, method: string, params?: any) => {
            cdpMethods.push(method.startsWith("Input.") ? `${method}:${params.type}` : method)
            if (method === "Runtime.evaluate") {
              return {
                result: {
                  type: "object",
                  value: {
                    mode: "element",
                    moved: false,
                    before: 0,
                    after: 0,
                    deltaRequested: 400,
                    scrollHeight: 100,
                    clientHeight: 200,
                  },
                },
              }
            }
            return {}
          },
          onDetach: { addListener() {} },
          onEvent: { addListener() {} },
        },
      }
      try {
        const site = await browserSiteTarget(31, "https://doc-a.example/feed")
        const res = await new BrowserBridge().execute(
          "scroll",
          { tabId: 31, deltaY: 400 },
          undefined,
          undefined,
          { native: true, current: () => true, navigationKey: site!.navigation_key },
        )
        assert.equal(res.success, false)
        assert.equal(res.outcome_unknown, true, "R44-P0-02: scrollHeight<clientHeight with moved:false MUST return outcome_unknown")
        assert.deepEqual(cdpMethods.filter((m) => m !== "Page.enable"), ["Runtime.evaluate"])
        assert.equal(scriptingCalls, 0)
      } finally {
        ;(globalThis as any).chrome = prevChrome
      }
    }

    // R44-P0-04: Multi-row or wrong-frame scripting fallback receipts MUST return `outcome_unknown: true`!
    const validWinReport = {
      mode: "window",
      before: 0,
      after: 400,
      windowScrollY: 400,
      deltaRequested: 400,
      moved: true,
    }
    for (const [label, injectedRows] of [
      [
        "multi_row_with_error",
        [
          { frameId: 0, result: validWinReport },
          { frameId: 0, error: "script failed" },
        ],
      ],
      ["wrong_frame_id", [{ frameId: 1, result: validWinReport }]],
      ["empty_document_id", [{ frameId: 0, documentId: "", result: validWinReport }]],
      ["missing_frame_id_native", [{ result: validWinReport }]],
    ] as const) {
      const prevChrome = (globalThis as any).chrome
      ;(globalThis as any).chrome = {
        runtime: { lastError: undefined },
        tabs: {
          get: async (id: number) => ({ id, url: "https://doc-a.example/feed", active: true, incognito: false }),
          onActivated: { addListener() {} },
          onRemoved: { addListener() {} },
        },
        scripting: {
          executeScript: async (req: any) =>
            req?.world === "ISOLATED"
              ? [{ frameId: 0, documentId: "doc-a-r44", result: "https://doc-a.example/feed" }]
              : injectedRows,
        },
        debugger: {
          attach: async () => {
            throw new Error("attach failed")
          },
          getTargets: async () => [{ tabId: 31, attached: false }],
          sendCommand: async () => ({}),
          onDetach: { addListener() {} },
          onEvent: { addListener() {} },
        },
      }
      try {
        const site = await browserSiteTarget(31, "https://doc-a.example/feed")
        const res = await new BrowserBridge().execute(
          "scroll",
          { tabId: 31, deltaY: 400 },
          undefined,
          undefined,
          { native: true, current: () => true, navigationKey: site!.navigation_key },
        )
        assert.equal(res.success, false, `R44-P0-04 (${label}): must fail`)
        assert.equal(res.outcome_unknown, true, `R44-P0-04 (${label}): must return outcome_unknown`)
      } finally {
        ;(globalThis as any).chrome = prevChrome
      }
    }
  }

  // 13. R44-P1-03: Pre-recording gate change (`threadBusy = true` while `permissions.query()`
  //     is pending, preserving the desktop voice session) MUST settle the claimed desktop hold
  //     ONCE (`finished: true` without `chord`) instead of stranding the native grant!
  {
    let resolvePerm!: (s: { state: string }) => void
    const uiGate = harness(
      {
        query: () =>
          new Promise<{ state: string }>((resolve) => {
            resolvePerm = resolve
          }),
      },
      true,
    )
    const desktopSess = "v-ffffffffffffffffffffffffffffffff-gatechange0000000000000000000000"
    const stGate = makeState("thread-r44-gate", {
      voiceModel: {
        sttEngine: "local",
        localModelId: "medium",
        autoFallbackToBrowser: false,
        models: { medium: { status: "ready" } },
        binary: { status: "ready" },
        desktopVoice: {
          active: "medium",
          registered: ["medium"],
          dictation: true,
          refine: false,
          preload: "ready",
          session: desktopSess,
        },
      },
    })
    const textGate = { current: "" }
    uiGate.renderComposer(stGate, { textRef: textGate, setText() {}, threadBusy: false })
    await settle()
    // Arm & claim desktop PTT hold (emits `active: true`, starts pending `permissions.query()`).
    uiGate.emit({
      type: "voice.ptt.from_page",
      kind: "down",
      tabId: 90,
      pageTarget: { tabId: 90, url: "https://gate.example/", docId: "doc-90", targetToken: "tok-r44-gate" },
    })
    await new Promise((r) => setTimeout(r, 330))
    uiGate.runActiveTimers(500)
    await settle()
    assert.ok(resolvePerm, "R44-P1-03: permissions.query() must be pending")
    const beforeGate = uiGate.sent.filter(
      (m: any) => m.type === "voice.dictation.hold_state" && m.sessionId === desktopSess,
    )
    assert.equal(beforeGate.length, 1, "R44-P1-03: claimed desktop hold must emit initial active:true frame")
    assert.equal(beforeGate[0].active, true)

    // Flip `threadBusy` -> `true` while preserving `desktopVoiceSession`!
    uiGate.renderComposer(stGate, { textRef: textGate, setText() {}, threadBusy: true })
    await settle()
    // Now resolve the stale pending permission as `"denied"`!
    resolvePerm({ state: "denied" })
    await settle()

    const holdFrames = uiGate.sent.filter(
      (m: any) => m.type === "voice.dictation.hold_state" && m.sessionId === desktopSess,
    )
    const terminalFrames = holdFrames.filter((m: any) => m.active === false && m.finished === true)
    assert.equal(
      terminalFrames.length,
      1,
      `R44-P1-03: pre-recording threadBusy flip MUST settle claimed desktop grant ONCE; frames=${JSON.stringify(holdFrames)}`,
    )
    assert.equal(terminalFrames[0].sessionId, desktopSess)
    assert.equal("chord" in terminalFrames[0], false, "R44-P1-03: terminal settlement frame must omit chord")
  }

  // 14. R44-P1-05: Hold-threshold IPC jitter (`Down@0ms` + `Up@330ms` delivered consecutively
  //     at `350ms` BEFORE panel's hold timer executes, followed by `Down@420ms` + `Up@460ms`)
  //     MUST keep BOTH page and sidepanel in `idle` (NEVER turning a real hold into `await_double` -> `locked`)!
  {
    const { reducePtt, initialPtt } = await import("../src/sidepanel/voice/ptt-reducer")
    // Exact Codex repro table on the pure compiled reducer:
    // Page timeline: Down@0 -> tick@301 -> Up@330 -> Down@420 -> Up@460 -> tick@761
    let page = initialPtt
    page = reducePtt(page, { type: "down", now: 0 }).state
    page = reducePtt(page, { type: "tick", now: 301 }).state
    page = reducePtt(page, { type: "up", now: 330 }).state
    page = reducePtt(page, { type: "down", now: 420 }).state
    page = reducePtt(page, { type: "up", now: 460 }).state
    page = reducePtt(page, { type: "tick", now: 761 }).state
    assert.equal(page.phase, "idle", "R44-P1-05: page machine must settle idle")

    // Panel timeline: Down@0 and Up@330 delivered consecutively at 350ms WITHOUT intervening tick!
    let panel = initialPtt
    panel = reducePtt(panel, { type: "down", now: 0 }).state
    panel = reducePtt(panel, { type: "up", now: 330 }).state
    assert.equal(
      panel.phase,
      "idle",
      "R44-P1-05: Up@330ms after Down@0ms without intervening tick MUST settle idle, NEVER await_double",
    )
    panel = reducePtt(panel, { type: "down", now: 420 }).state
    panel = reducePtt(panel, { type: "up", now: 460 }).state
    panel = reducePtt(panel, { type: "tick", now: 761 }).state
    assert.equal(panel.phase, "idle", "R44-P1-05: sidepanel machine MUST match page in idle (NEVER locked)")

    // Also verify end-to-end inside `useComposerVoice` harness with back-to-back IPC delivery:
    const uiJitter = harness(undefined, true)
    const stJitter = makeState("thread-r44-jitter", {
      dictationHotkeyEnabled: true,
      dictationHotkeyChord: "Control+Shift+Space",
      voiceModel: { sttEngine: "browser" },
    })
    const textJitter = { current: "" }
    uiJitter.renderComposer(stJitter, { textRef: textJitter, setText() {} })
    await settle()
    const t0 = Date.now() - 350
    const pageTarget = { tabId: 91, url: "https://jitter.example/", docId: "doc-91", targetToken: "tok-r44-jitter" }
    uiJitter.emit({ type: "voice.ptt.from_page", kind: "down", tabId: 91, eventAt: t0, pageTarget })
    uiJitter.emit({ type: "voice.ptt.from_page", kind: "up", tabId: 91, eventAt: t0 + 330, pageTarget })
    uiJitter.emit({ type: "voice.ptt.from_page", kind: "down", tabId: 91, eventAt: t0 + 420, pageTarget })
    uiJitter.emit({ type: "voice.ptt.from_page", kind: "up", tabId: 91, eventAt: t0 + 460, pageTarget })
    await settle()
    const jView = uiJitter.renderComposer(stJitter, { textRef: textJitter, setText() {} })
    assert.equal(
      jView.pttLocked,
      false,
      "R44-P1-05: useComposerVoice MUST NOT enter locked state under hold-threshold IPC jitter",
    )
    assert.equal(uiJitter.speechInstances.length, 0)
  }

  // 15. R45-P0-01, R45-P0-02, R45-P0-03, R45-P1-03 & R45-P1-05:
  //     Standalone press_key document binding, vertical scripting documentId + in-page href guard,
  //     impossible scroll positions, desktop voice session replacement isolation, and reverse IPC jitter!
  {
    const { BrowserBridge } = await import("../src/background/browser-bridge")
    const { browserSiteTarget } = await import("../src/background/browser-site-target")
    const { reducePtt, initialPtt } = await import("../src/sidepanel/voice/ptt-reducer")

    // R45-P0-01: Standalone `press_key(PageDown)` on tab 31 when document A -> B navigates
    // during debugger attach (0 keyDown/keyUp!) OR during `keyDown` ack (0 keyUp + outcome_unknown!).
    for (const navAt of ["during_attach", "during_keydown"] as const) {
      const prevChrome = (globalThis as any).chrome
      const cdpMethods: string[] = []
      let currentUrl = "https://doc-a.example/list"
      let resolveAttach: (() => void) | null = null
      let resolveKeyDown: ((v: any) => void) | null = null
      ;(globalThis as any).chrome = {
        runtime: { lastError: undefined },
        tabs: {
          get: async (id: number) => ({ id, url: currentUrl, active: true, incognito: false }),
          onActivated: { addListener() {} },
          onRemoved: { addListener() {} },
          onUpdated: { addListener() {} },
          onDetached: { addListener() {} },
        },
        debugger: {
          attach: async () => {
            if (navAt === "during_attach") {
              await new Promise<void>((r) => { resolveAttach = r })
            }
          },
          getTargets: async () => [{ tabId: 31, attached: false }],
          sendCommand: async (_t: any, method: string, params?: any) => {
            const label = method.startsWith("Input.") ? `${method}:${params.type}` : method
            cdpMethods.push(label)
            if (navAt === "during_keydown" && method === "Input.dispatchKeyEvent" && params?.type === "keyDown") {
              return new Promise((r) => { resolveKeyDown = r })
            }
            return {}
          },
          onDetach: { addListener() {} },
          onEvent: { addListener() {} },
        },
      }
      try {
        const siteA = await browserSiteTarget(31, currentUrl)
        const bridge = new BrowserBridge()
        const p = bridge.execute(
          "press_key",
          { tabId: 31, key: "PageDown" },
          undefined,
          undefined,
          { native: true, current: () => true, navigationKey: siteA!.navigation_key },
        )
        if (navAt === "during_attach") {
          for (let i = 0; i < 40 && !resolveAttach; i++) await settle()
          assert.ok(resolveAttach)
          currentUrl = "https://doc-b.example/other"
          bridge.invalidateInteractiveSnapshots(31)
          resolveAttach!()
          const res = await p
          assert.equal(res.success, false, "R45-P0-01 (attach): navigated press_key MUST fail")
          assert.equal(res.proven_not_dispatched, true, "R45-P0-01 (attach): MUST prove not dispatched")
          assert.deepEqual(
            cdpMethods.filter((m) => m !== "Page.enable"),
            [],
            "R45-P0-01 (attach): MUST dispatch 0 keyDown/keyUp to document B",
          )
        } else {
          for (let i = 0; i < 40 && !resolveKeyDown; i++) await settle()
          assert.ok(resolveKeyDown)
          currentUrl = "https://doc-b.example/other"
          bridge.invalidateInteractiveSnapshots(31)
          resolveKeyDown!({})
          const res = await p
          assert.equal(res.success, false, "R45-P0-01 (keyDown): navigated press_key MUST fail")
          assert.equal(res.outcome_unknown, true, "R45-P0-01 (keyDown): MUST return outcome_unknown")
          assert.deepEqual(
            cdpMethods.filter((m) => m !== "Page.enable"),
            ["Input.dispatchKeyEvent:keyDown"],
            "R45-P0-01 (keyDown): MUST dispatch 0 keyUp to document B",
          )
        }
      } finally {
        ;(globalThis as any).chrome = prevChrome
      }
    }

    // R45-P0-02: Vertical scripting fallback binds `target: { tabId, documentIds: [boundDocId] }`
    // AND verifies `window === top && location.href === expectedUrl` inside the compiled callback
    // BEFORE scrolling so document B receives 0 DOM writes!
    {
      const prevChrome = (globalThis as any).chrome
      let mainTarget: any = null
      let scrolledB = 0
      ;(globalThis as any).chrome = {
        runtime: { lastError: undefined },
        tabs: {
          get: async (id: number) => ({ id, url: "https://doc-a.example/feed", active: true, incognito: false }),
          onActivated: { addListener() {} },
          onRemoved: { addListener() {} },
        },
        scripting: {
          executeScript: async (req: any) => {
            if (req.world === "ISOLATED") {
              return [{ frameId: 0, documentId: "doc-A-exact", result: "https://doc-a.example/feed" }]
            }
            mainTarget = req.target
            // Simulate replacement document B loaded right before the MAIN callback executes!
            const origWindow = (globalThis as any).window
            const origTop = (globalThis as any).top
            const origLocation = (globalThis as any).location
            try {
              const fakeWin = { scrollBy: () => { scrolledB += 1 }, scrollY: 0 }
              ;(globalThis as any).window = fakeWin
              ;(globalThis as any).top = fakeWin
              ;(globalThis as any).location = { href: "https://doc-b.example/replaced" }
              const val = req.func(...req.args)
              return [{ frameId: 0, documentId: "doc-A-exact", result: val }]
            } finally {
              ;(globalThis as any).window = origWindow
              ;(globalThis as any).top = origTop
              ;(globalThis as any).location = origLocation
            }
          },
        },
        debugger: {
          attach: async () => { throw new Error("attach failed") },
          getTargets: async () => [{ tabId: 31, attached: false }],
          sendCommand: async () => ({}),
          onDetach: { addListener() {} },
          onEvent: { addListener() {} },
        },
      }
      try {
        const siteA = await browserSiteTarget(31, "https://doc-a.example/feed")
        const res = await new BrowserBridge().execute(
          "scroll",
          { tabId: 31, deltaY: 400 },
          undefined,
          undefined,
          { native: true, current: () => true, navigationKey: siteA!.navigation_key },
        )
        assert.deepEqual(
          mainTarget,
          { tabId: 31, documentIds: ["doc-A-exact"] },
          "R45-P0-02: vertical scripting fallback MUST bind target.documentIds to pre-observed docId",
        )
        assert.equal(scrolledB, 0, "R45-P0-02: replacement document B MUST receive 0 scroll mutations")
        assert.equal(res.success, false)
        assert.equal(res.outcome_unknown, true)
      } finally {
        ;(globalThis as any).chrome = prevChrome
      }
    }

    // R45-P0-03: Impossible scroll position (`before: 400, after: 400` when `scrollHeight: 300, clientHeight: 200`)
    // MUST return `outcome_unknown: true` with 0 fallback writes!
    {
      const prevChrome = (globalThis as any).chrome
      const cdpMethods: string[] = []
      let scriptingCalls = 0
      ;(globalThis as any).chrome = {
        runtime: { lastError: undefined },
        tabs: {
          get: async (id: number) => ({ id, url: "https://doc-a.example/feed", active: true, incognito: false }),
          onActivated: { addListener() {} },
          onRemoved: { addListener() {} },
        },
        scripting: { executeScript: async () => { scriptingCalls += 1; return [] } },
        debugger: {
          attach: async () => {},
          getTargets: async () => [{ tabId: 31, attached: false }],
          sendCommand: async (_t: any, method: string, params?: any) => {
            cdpMethods.push(method.startsWith("Input.") ? `${method}:${params.type}` : method)
            if (method === "Runtime.evaluate") {
              return {
                result: {
                  type: "object",
                  value: {
                    mode: "element",
                    before: 400,
                    after: 400,
                    scrollHeight: 300,
                    clientHeight: 200,
                    deltaRequested: 400,
                    moved: false,
                  },
                },
              }
            }
            return {}
          },
          onDetach: { addListener() {} },
          onEvent: { addListener() {} },
        },
      }
      try {
        const site = await browserSiteTarget(31, "https://doc-a.example/feed")
        const res = await new BrowserBridge().execute(
          "scroll",
          { tabId: 31, deltaY: 400 },
          undefined,
          undefined,
          { native: true, current: () => true, navigationKey: site!.navigation_key },
        )
        assert.equal(res.success, false)
        assert.equal(res.outcome_unknown, true, "R45-P0-03: out-of-range vertical scroll position MUST return outcome_unknown")
        assert.deepEqual(cdpMethods.filter((m) => m !== "Page.enable"), ["Runtime.evaluate"])
        assert.equal(scriptingCalls, 0)
      } finally {
        ;(globalThis as any).chrome = prevChrome
      }
    }

    // R45-P1-03: Claim desktop hold under session A -> keep permissions.query() pending ->
    // replace desktop session A -> B -> re-render -> flip `threadBusy = true` ->
    // MUST emit ZERO `finished: true` frames for replacement session B!
    {
      let resolvePerm!: (v: { state: string }) => void
      const uiReplace = harness(
        { query: () => new Promise<{ state: string }>((r) => { resolvePerm = r }) },
        true,
      )
      const sessA = "v-aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa-sessiona000000000000000000000000"
      const sessB = "v-bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb-sessionb000000000000000000000000"
      const makeSessState = (sess: string) =>
        makeState("thread-r45-sess-replace", {
          voiceModel: {
            sttEngine: "local",
            localModelId: "medium",
            autoFallbackToBrowser: false,
            models: { medium: { status: "ready" } },
            binary: { status: "ready" },
            desktopVoice: {
              active: "medium",
              registered: ["medium"],
              dictation: true,
              refine: false,
              preload: "ready",
              session: sess,
            },
          },
        })
      uiReplace.renderComposer(makeSessState(sessA), { textRef: { current: "" }, setText() {}, threadBusy: false })
      await settle()
      uiReplace.emit({
        type: "voice.ptt.from_page",
        kind: "down",
        tabId: 95,
        pageTarget: { tabId: 95, url: "https://replace.example/", docId: "doc-95", targetToken: "tok-r45-rep" },
      })
      await new Promise((r) => setTimeout(r, 330))
      uiReplace.runActiveTimers(500)
      await settle()
      assert.ok(
        uiReplace.sent.some((m: any) => m.type === "voice.dictation.hold_state" && m.sessionId === sessA && m.active === true),
        "R45-P1-03: session A must claim active:true",
      )
      // Replace desktop session A -> B, re-render, then flip `threadBusy = true`!
      const stB = makeSessState(sessB)
      uiReplace.renderComposer(stB, { textRef: { current: "" }, setText() {}, threadBusy: false })
      await settle()
      uiReplace.renderComposer(stB, { textRef: { current: "" }, setText() {}, threadBusy: true })
      await settle()
      resolvePerm({ state: "denied" })
      await settle()
      const bFrames = uiReplace.sent.filter(
        (m: any) => m.type === "voice.dictation.hold_state" && m.sessionId === sessB,
      )
      assert.equal(
        bFrames.length,
        0,
        `R45-P1-03: pending hold from session A MUST emit 0 terminal frames for replacement session B; got=${JSON.stringify(bFrames)}`,
      )
    }

    // R45-P1-05: Reverse IPC jitter (BOTH Repro 1: delayed Up@40 AND Repro 2: delayed Down@200 after Tick@341)!
    {
      // Pure reducer Repro 1: Down@0 -> Tick@301 -> Up@40 MUST discard (NEVER commit!) and enter await_double!
      let s1 = initialPtt
      s1 = reducePtt(s1, { type: "down", now: 0 }).state
      const t1 = reducePtt(s1, { type: "tick", now: 301 })
      s1 = t1.state
      const u1 = reducePtt(s1, { type: "up", now: 40 })
      assert.equal(u1.effect, "discard", "R45-P1-05 Repro 1: Up@40 after Tick@301 MUST discard, NEVER commit")
      assert.equal(u1.state.phase, "await_double")

      // Pure reducer Repro 2: Down@0 -> Up@40 -> Tick@341 -> Down@200 -> Up@240 MUST end in `locked`!
      let s2 = initialPtt
      s2 = reducePtt(s2, { type: "down", now: 0 }).state
      s2 = reducePtt(s2, { type: "up", now: 40 }).state
      s2 = reducePtt(s2, { type: "tick", now: 341 }).state
      const d2 = reducePtt(s2, { type: "down", now: 200 })
      s2 = d2.state
      assert.equal(d2.effect, "lock", "R45-P1-05 Repro 2: delayed Down@200 after Tick@341 MUST still lock")
      s2 = reducePtt(s2, { type: "up", now: 240 }).state
      assert.equal(s2.phase, "locked", "R45-P1-05 Repro 2: panel MUST end locked matching page")

      // Page-authoritative Repro 1 end-to-end in `useComposerVoice`:
      // Down@0 arrives immediately with `pageAuthoritative: true`, wait >300ms (panel runs no competing timer),
      // then delayed Up@40 arrives -> 0 SpeechRecognition instances opened!
      const uiRev = harness(undefined, true)
      const stRev = makeState("thread-r45-rev-jitter", {
        dictationHotkeyEnabled: true,
        dictationHotkeyChord: "Control+Shift+Space",
        voiceModel: { sttEngine: "browser" },
      })
      uiRev.renderComposer(stRev, { textRef: { current: "" }, setText() {} })
      await settle()
      const baseMs = Date.now()
      const pt = { tabId: 96, url: "https://rev.example/", docId: "doc-96", targetToken: "tok-r45-rev" }
      uiRev.emit({ type: "voice.ptt.from_page", kind: "down", tabId: 96, eventAt: baseMs, pageAuthoritative: true, pageTarget: pt })
      await new Promise((r) => setTimeout(r, 330))
      uiRev.runActiveTimers(500)
      await settle()
      uiRev.emit({ type: "voice.ptt.from_page", kind: "up", tabId: 96, eventAt: baseMs + 40, pageAuthoritative: true, targetToken: pt.targetToken })
      await settle()
      assert.equal(
        uiRev.speechInstances.length,
        0,
        "R45-P1-05 Repro 1: page-authoritative Down@0 + delayed Up@40 MUST open 0 speech instances",
      )
    }

    // R46-P0-03: Incomplete raw DOM reports from Runtime.evaluate (missing before/after/windowScrollY
    // or element scrollHeight/clientHeight) MUST return outcome_unknown with ZERO follow-up input writes!
    for (const [label, incompleteValue] of [
      ["window_missing_before_after", { mode: "window", moved: false, deltaRequested: 400 }],
      ["window_missing_windowScrollY", { mode: "window", moved: false, before: 0, after: 0, deltaRequested: 400 }],
      ["element_missing_dimensions", { mode: "element", moved: false, before: 0, after: 0, deltaRequested: 400 }],
    ] as const) {
      const prevChrome = (globalThis as any).chrome
      const cdpMethods: string[] = []
      let scriptingCalls = 0
      ;(globalThis as any).chrome = {
        runtime: { lastError: undefined },
        tabs: {
          get: async (id: number) => ({ id, url: "https://doc-r46.example/feed", active: true, incognito: false }),
          onActivated: { addListener() {} },
          onRemoved: { addListener() {} },
        },
        scripting: { executeScript: async () => { scriptingCalls += 1; return [] } },
        debugger: {
          attach: async () => {},
          getTargets: async () => [{ tabId: 31, attached: false }],
          sendCommand: async (_t: any, method: string, params?: any) => {
            cdpMethods.push(method.startsWith("Input.") ? `${method}:${params.type}` : method)
            if (method === "Runtime.evaluate") {
              return { result: { type: "object", value: incompleteValue } }
            }
            return {}
          },
          onDetach: { addListener() {} },
          onEvent: { addListener() {} },
        },
      }
      try {
        const site = await browserSiteTarget(31, "https://doc-r46.example/feed")
        const res = await new BrowserBridge().execute(
          "scroll",
          { tabId: 31, deltaY: 400 },
          undefined,
          undefined,
          { native: true, current: () => true, navigationKey: site!.navigation_key },
        )
        assert.equal(res.success, false, `R46-P0-03 (${label}) must fail closed`)
        assert.equal(res.outcome_unknown, true, `R46-P0-03 (${label}) must return outcome_unknown`)
        assert.deepEqual(
          cdpMethods.filter((m) => m !== "Page.enable"),
          ["Runtime.evaluate"],
          `R46-P0-03 (${label}) must NOT dispatch mouseWheel/keyDown/keyUp`,
        )
        assert.equal(scriptingCalls, 0, `R46-P0-03 (${label}) must NOT invoke scripting fallback`)
      } finally {
        ;(globalThis as any).chrome = prevChrome
      }
    }

    // R46-P1-12: When debugger attachment fails AND the read-only ISOLATED probe throws,
    // ZERO mutating commands ran -> MUST return proven_not_dispatched: true, NEVER outcome_unknown: true!
    {
      const prevChrome = (globalThis as any).chrome
      let mainScriptCalls = 0
      ;(globalThis as any).chrome = {
        runtime: { lastError: undefined },
        tabs: {
          get: async (id: number) => ({ id, url: "https://doc-r46.example/feed", active: true, incognito: false }),
          onActivated: { addListener() {} },
          onRemoved: { addListener() {} },
        },
        scripting: {
          executeScript: async (req: any) => {
            if (req?.world === "MAIN") mainScriptCalls += 1
            throw new Error("cannot access contents of url")
          },
        },
        debugger: {
          attach: async () => { throw new Error("Another debugger is already attached") },
          getTargets: async () => [],
          sendCommand: async () => { throw new Error("should not send CDP when attach failed") },
          onDetach: { addListener() {} },
          onEvent: { addListener() {} },
        },
      }
      try {
        const site = await browserSiteTarget(31, "https://doc-r46.example/feed")
        const res = await new BrowserBridge().execute(
          "scroll",
          { tabId: 31, deltaY: 400 },
          undefined,
          undefined,
          { native: true, current: () => true, navigationKey: site!.navigation_key },
        )
        assert.equal(res.success, false)
        assert.equal(res.proven_not_dispatched, true, "R46-P1-12: attach failure + read-only probe throw MUST set proven_not_dispatched:true")
        assert.equal(res.dispatched, false, "R46-P1-12: 0 mutating commands ran -> dispatched MUST be false")
        assert.equal(res.outcome_unknown, undefined, "R46-P1-12: MUST NOT falsely report outcome_unknown")
        assert.equal(mainScriptCalls, 0)
      } finally {
        ;(globalThis as any).chrome = prevChrome
      }
    }

    // R46-P1-03: Down under session A -> replace desktop session A -> B BEFORE 300ms hold timer fires ->
    // Tick@301 -> Up@330 -> ZERO hold_state frames (neither active:true nor finished:true) emitted for B!
    {
      const uiPreArm = harness({ query: () => new Promise(() => {}) }, true)
      const sessA = "v-aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa-prearma0000000000000000000000000"
      const sessB = "v-bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb-prearmb0000000000000000000000000"
      const makePreArmState = (sess: string) =>
        makeState("thread-r46-prearm", {
          voiceModel: {
            sttEngine: "local",
            localModelId: "medium",
            autoFallbackToBrowser: false,
            models: { medium: { status: "ready" } },
            binary: { status: "ready" },
            desktopVoice: {
              active: "medium",
              registered: ["medium"],
              dictation: true,
              refine: false,
              preload: "ready",
              session: sess,
            },
          },
        })
      uiPreArm.renderComposer(makePreArmState(sessA), { textRef: { current: "" }, setText() {}, threadBusy: false })
      await settle()
      // Press Down under A (hold timer pending, NOT yet armed!)
      uiPreArm.emit({
        type: "voice.ptt.from_page",
        kind: "down",
        tabId: 97,
        pageTarget: { tabId: 97, url: "https://prearm.example/", docId: "doc-97", targetToken: "tok-r46-prearm" },
      })
      // Replace session A -> B BEFORE 300ms hold timer fires!
      uiPreArm.renderComposer(makePreArmState(sessB), { textRef: { current: "" }, setText() {}, threadBusy: false })
      await settle()
      // Advance past 300ms hold timer and release Up@330
      await new Promise((r) => setTimeout(r, 330))
      uiPreArm.runActiveTimers(500)
      uiPreArm.emit({
        type: "voice.ptt.from_page",
        kind: "up",
        tabId: 97,
        targetToken: "tok-r46-prearm",
      })
      await settle()
      const bFrames = uiPreArm.sent.filter(
        (m: any) => m.type === "voice.dictation.hold_state" && m.sessionId === sessB,
      )
      assert.equal(
        bFrames.length,
        0,
        `R46-P1-03: pre-arm Down under A replaced by B MUST emit 0 hold_state frames for B; got=${JSON.stringify(bFrames)}`,
      )
    }

    // R46-P1-04: Claim desktop PTT -> supersede with composer mic click -> release old hold ->
    // second mic permission resolves "denied" -> MUST settle desktop hold ONCE with finished:true (no chord)!
    {
      const permResolvers: Array<(v: { state: string }) => void> = []
      const uiSup = harness(
        { query: () => new Promise<{ state: string }>((r) => { permResolvers.push(r) }) },
        true,
      )
      const sessS = "v-cccccccccccccccccccccccccccccccc-superseded0000000000000000000000"
      const stSup = makeState("thread-r46-superseded", {
        voiceModel: {
          sttEngine: "local",
          localModelId: "medium",
          autoFallbackToBrowser: false,
          models: { medium: { status: "ready" } },
          binary: { status: "ready" },
          desktopVoice: {
            active: "medium",
            registered: ["medium"],
            dictation: true,
            refine: false,
            preload: "ready",
            session: sessS,
          },
        },
      })
      let composerRes = uiSup.renderComposer(stSup, { textRef: { current: "" }, setText() {}, threadBusy: false })
      await settle()
      uiSup.emit({
        type: "voice.ptt.from_page",
        kind: "down",
        tabId: 98,
        pageTarget: { tabId: 98, url: "https://sup.example/", docId: "doc-98", targetToken: "tok-r46-sup" },
      })
      await new Promise((r) => setTimeout(r, 330))
      uiSup.runActiveTimers(500)
      await settle()
      assert.equal(permResolvers.length, 1, "R46-P1-04: PTT claim must start first permission query")
      assert.ok(
        uiSup.sent.some((m: any) => m.type === "voice.dictation.hold_state" && m.sessionId === sessS && m.active === true),
        "R46-P1-04: PTT claim must emit active:true",
      )
      // Supersede with explicit composer mic click!
      composerRes = uiSup.renderComposer(stSup, { textRef: { current: "" }, setText() {}, threadBusy: false })
      composerRes.voice.toggle()
      await settle()
      assert.equal(permResolvers.length, 2, "R46-P1-04: composer mic click must start second permission query")
      // Release old PTT hold -> MUST NOT prematurely settle yet (R42-P1-04 preserved)!
      uiSup.emit({ type: "voice.ptt.from_page", kind: "up", tabId: 98, targetToken: "tok-r46-sup" })
      await settle()
      assert.equal(
        uiSup.sent.filter((m: any) => m.type === "voice.dictation.hold_state" && m.finished === true).length,
        0,
        "R46-P1-04 / R42-P1-04: releasing superseded hold while mic click is pending must NOT prematurely emit finished:true",
      )
      // Second permission query resolves "denied" -> MUST settle S1 ONCE with finished:true (no chord)!
      permResolvers[1]!({ state: "denied" })
      await settle()
      const settled = uiSup.sent.filter(
        (m: any) => m.type === "voice.dictation.hold_state" && m.sessionId === sessS && m.finished === true,
      )
      assert.equal(
        settled.length,
        1,
        `R46-P1-04: denied superseding composer click MUST emit exactly 1 finished:true; got=${JSON.stringify(settled)}`,
      )
      assert.equal(settled[0].active, false)
      assert.equal("chord" in settled[0], false, "R46-P1-04: terminal settlement MUST omit chord")
    }

    // R46-P1-05: Full voice-ptt.ts -> background/index.ts -> useComposerVoice chain:
    // Double-tap while threadBusy=true -> clear busy -> double-tap again -> wait 350ms -> blur
    // MUST stop speech instance and settle panel idle (tested BOTH with AND without chrome.tabs.sendMessage)!
    for (const deliverTabReset of [true, false]) {
      const bgFile = path.resolve(process.cwd(), "src/background/index.ts")
      const bgRaw = fs.readFileSync(bgFile, "utf8")
      const bgSource = ts.createSourceFile(bgFile, bgRaw, ts.ScriptTarget.Latest, true)
      const handlerNode = bgSource.statements.find(
        (n) => ts.isFunctionDeclaration(n) && n.name?.text === "handleRuntimeMessage",
      )
      const stripNode = bgSource.statements.find(
        (n) => ts.isFunctionDeclaration(n) && n.name?.text === "stripUrlFragment",
      )
      assert.ok(handlerNode && stripNode)
      const bgJs = ts.transpileModule(
        `const pagePttTargets = new Map(); const activePagePttByTab = new Map(); const claimedPagePttGestures = new Map(); const usedPagePttSessions = new Set();\n${stripNode!.getText(bgSource)}\n${handlerNode!.getText(bgSource)}\nreturn handleRuntimeMessage`,
        { compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.CommonJS } },
      ).outputText

      const uiBusy = harness(undefined, true)
      const stBusy = makeState(`thread-r46-busy-${deliverTabReset}`, {
        dictationHotkeyEnabled: true,
        dictationHotkeyChord: "Control+Shift+Space",
        voiceModel: { sttEngine: "browser" },
      })
      const textBusy = { current: "" }
      uiBusy.renderComposer(stBusy, { textRef: textBusy, setText() {}, threadBusy: true })
      await settle()

      const contentMsgListeners: Array<(msg: any, sender: any, sendResponse: any) => any> = []
      const bgRouter = new Function("chrome", bgJs)({
        runtime: {
          id: "ext-r46",
          sendMessage: (msg: any) => { uiBusy.emit(msg) },
        },
        tabs: {
          sendMessage: deliverTabReset
            ? (_tabId: number, msg: any) => {
                for (const l of contentMsgListeners) l(msg, {}, () => {})
                return Promise.resolve({ ok: true })
              }
            : undefined,
        },
      })

      const contentFile = path.resolve(process.cwd(), "src/contents/voice-ptt.ts")
      const contentJs = ts.transpileModule(fs.readFileSync(contentFile, "utf8"), {
        compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.CommonJS },
      }).outputText
      const winHandlers = new Map<string, Set<(ev: any) => void>>()
      const fakeTextarea = { tagName: "TEXTAREA", isContentEditable: false }
      const contentMods = new Map<string, any>()
      const loadContentDep = (id: string) => {
        const target = path.resolve(path.dirname(contentFile), id)
        const actual = [target + ".ts", target + ".tsx"].find((f) => fs.existsSync(f))!
        if (contentMods.has(actual)) return contentMods.get(actual)
        const mod = { exports: {} as any }
        contentMods.set(actual, mod.exports)
        const code = ts.transpileModule(fs.readFileSync(actual, "utf8"), {
          compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.CommonJS },
        }).outputText
        vm.runInNewContext(code, { exports: mod.exports, module: mod, require: loadContentDep })
        contentMods.set(actual, mod.exports)
        return mod.exports
      }
      const contentCtx: any = {
        exports: {},
        module: { exports: {} },
        require: loadContentDep,
        setTimeout,
        clearTimeout,
        Date,
        Math,
        window: {
          location: { href: "https://busy-r46.example/edit" },
          addEventListener: (t: string, fn: (ev: any) => void) => {
            if (!winHandlers.has(t)) winHandlers.set(t, new Set())
            winHandlers.get(t)!.add(fn)
          },
        },
        document: {
          activeElement: fakeTextarea,
          hidden: false,
          addEventListener: () => {},
        },
        chrome: {
          storage: {
            local: { get: (_k: any, cb: any) => cb({ dictationHotkeyEnabled: true, dictationHotkeyChord: "Control+Shift+Space" }) },
            onChanged: { addListener: () => {} },
          },
          runtime: {
            onMessage: { addListener: (fn: any) => { contentMsgListeners.push(fn) } },
            sendMessage: (msg: any, cb?: any) => {
              bgRouter(msg, cb ?? (() => {}), { tab: { id: 99, url: "https://busy-r46.example/edit" }, frameId: 0 })
            },
          },
        },
      }
      vm.runInNewContext(contentJs, contentCtx)
      const fireKey = (type: "keydown" | "keyup") => {
        const ev = {
          key: " ",
          code: "Space",
          ctrlKey: true,
          shiftKey: true,
          altKey: false,
          metaKey: false,
          repeat: false,
          preventDefault() {},
          stopPropagation() {},
        }
        winHandlers.get(type)?.forEach((fn) => fn(ev))
      }
      // 1. Double-tap while threadBusy = true
      fireKey("keydown")
      fireKey("keyup")
      fireKey("keydown")
      fireKey("keyup")
      await settle()
      assert.equal(uiBusy.speechInstances.length, 0, "R46-P1-05: busy double-tap must not open speech")
      const resetMsgs = uiBusy.sent.filter((m: any) => m?.type === "voice.ptt.page_reset")
      assert.ok(resetMsgs.length >= 1, "R46-P1-05: rejected page down while busy MUST emit voice.ptt.page_reset")
      if (deliverTabReset) {
        for (const rMsg of resetMsgs) {
          bgRouter(rMsg, () => {}, { id: "ext-r46", url: "chrome-extension://ext-r46/sidepanel.html" })
        }
      }
      // 2. Clear busy and double-tap again
      uiBusy.renderComposer(stBusy, { textRef: textBusy, setText() {}, threadBusy: false })
      await settle()
      fireKey("keydown")
      fireKey("keyup")
      fireKey("keydown")
      fireKey("keyup")
      await settle()
      const lockedView = uiBusy.renderComposer(stBusy, { textRef: textBusy, setText() {}, threadBusy: false })
      assert.equal(lockedView.pttLocked, true, `R46-P1-05 (reset=${deliverTabReset}): second double-tap must lock panel`)
      assert.equal(uiBusy.speechInstances.length, 1)
      uiBusy.speechInstances[0].onstart?.()
      // 3. Wait 350ms (past await_double window) then blur page!
      await new Promise((r) => setTimeout(r, 360))
      winHandlers.get("blur")?.forEach((fn) => fn({}))
      await settle()
      const afterBlur = uiBusy.renderComposer(stBusy, { textRef: textBusy, setText() {}, threadBusy: false })
      assert.equal(
        uiBusy.speechInstances[0].stopped,
        true,
        `R46-P1-05 (reset=${deliverTabReset}): blur after 350ms MUST stop locked speech instance`,
      )
      assert.equal(
        afterBlur.pttLocked,
        false,
        `R46-P1-05 (reset=${deliverTabReset}): panel MUST settle idle after blur`,
      )
    }

    // R47-P0-03: Incomplete element DOM report missing `windowScrollY` (both moved:false AND moved:true)
    // AND CDP RemoteObject missing `type: "object"` MUST all fail closed with outcome_unknown:true
    // and ZERO mouseWheel/keyDown/keyUp/scripting dispatches!
    for (const [label, evalResp] of [
      [
        "element_missing_windowScrollY_moved_false",
        {
          result: {
            type: "object",
            value: {
              mode: "element",
              moved: false,
              before: 0,
              after: 0,
              deltaRequested: 400,
              scrollHeight: 900,
              clientHeight: 400,
              tag: "DIV",
              testid: null,
            },
          },
        },
      ],
      [
        "element_missing_windowScrollY_moved_true",
        {
          result: {
            type: "object",
            value: {
              mode: "element",
              moved: true,
              before: 0,
              after: 400,
              deltaRequested: 400,
              scrollHeight: 900,
              clientHeight: 400,
              tag: "DIV",
              testid: null,
            },
          },
        },
      ],
      [
        "cdp_remote_object_missing_type",
        {
          result: {
            value: {
              mode: "window",
              moved: false,
              before: 0,
              after: 0,
              windowScrollY: 0,
              deltaRequested: 400,
            },
          },
        },
      ],
    ] as const) {
      const prevChrome = (globalThis as any).chrome
      const cdpMethods: string[] = []
      let scriptingCalls = 0
      ;(globalThis as any).chrome = {
        runtime: { lastError: undefined },
        tabs: {
          get: async (id: number) => ({ id, url: "https://doc-r47.example/feed", active: true, incognito: false }),
          onActivated: { addListener() {} },
          onRemoved: { addListener() {} },
        },
        scripting: { executeScript: async () => { scriptingCalls += 1; return [] } },
        debugger: {
          attach: async () => {},
          getTargets: async () => [{ tabId: 31, attached: false }],
          sendCommand: async (_t: any, method: string, params?: any) => {
            cdpMethods.push(method.startsWith("Input.") ? `${method}:${params.type}` : method)
            if (method === "Runtime.evaluate") return evalResp
            return {}
          },
          onDetach: { addListener() {} },
          onEvent: { addListener() {} },
        },
      }
      try {
        const site = await browserSiteTarget(31, "https://doc-r47.example/feed")
        const res = await new BrowserBridge().execute(
          "scroll",
          { tabId: 31, deltaY: 400 },
          undefined,
          undefined,
          { native: true, current: () => true, navigationKey: site!.navigation_key },
        )
        assert.equal(res.success, false, `R47-P0-03 (${label}): MUST NOT report success`)
        assert.equal(res.outcome_unknown, true, `R47-P0-03 (${label}): MUST return outcome_unknown`)
        assert.deepEqual(
          cdpMethods.filter((m) => m !== "Page.enable"),
          ["Runtime.evaluate"],
          `R47-P0-03 (${label}): MUST NOT authorize mouseWheel/keyDown/keyUp`,
        )
        assert.equal(scriptingCalls, 0, `R47-P0-03 (${label}): MUST NOT invoke scripting fallback`)
      } finally {
        ;(globalThis as any).chrome = prevChrome
      }
    }

    // R47-P1-03: Sidepanel hold starts under session A -> render replacement session B WITHOUT
    // flushing passive effects -> run expired hold timer BEFORE passive effects flush -> release key ->
    // MUST emit ZERO hold_state frames for replacement session B!
    {
      const uiPreFx = harness({ query: () => new Promise(() => {}) }, true)
      const sessA = "v-aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa-prefxa00000000000000000000000000"
      const sessB = "v-bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb-prefxb00000000000000000000000000"
      const makePreFxState = (sess: string) =>
        makeState("thread-r47-prefx", {
          dictationHotkeyEnabled: true,
          dictationHotkeyChord: "Control+Shift+Space",
          voiceModel: {
            sttEngine: "local",
            localModelId: "medium",
            autoFallbackToBrowser: false,
            models: { medium: { status: "ready" } },
            binary: { status: "ready" },
            desktopVoice: {
              active: "medium",
              registered: ["medium"],
              dictation: true,
              refine: false,
              preload: "ready",
              session: sess,
            },
          },
        })
      uiPreFx.renderComposer(makePreFxState(sessA), { textRef: { current: "" }, setText() {}, threadBusy: false })
      await settle()
      // Start sidepanel hold under A
      const keyEv = {
        key: " ",
        code: "Space",
        ctrlKey: true,
        shiftKey: true,
        altKey: false,
        metaKey: false,
        repeat: false,
        preventDefault() {},
        stopPropagation() {},
      }
      uiPreFx.dispatchWindow("keydown", keyEv)
      // Render replacement session B WITHOUT flushing passive effects yet (`skipFlushEffects = true`),
      // run the expired hold timer BEFORE passive effects execute, then release key and flush effects!
      uiPreFx.renderComposer(makePreFxState(sessB), { textRef: { current: "" }, setText() {}, threadBusy: false }, true)
      await new Promise((r) => setTimeout(r, 330))
      uiPreFx.runActiveTimers(500)
      uiPreFx.dispatchWindow("keyup", keyEv)
      uiPreFx.flushEffects()
      await settle()
      const bFrames = uiPreFx.sent.filter(
        (m: any) => m.type === "voice.dictation.hold_state" && m.sessionId === sessB,
      )
      assert.equal(
        bFrames.length,
        0,
        `R47-P1-03: pre-effect timer after A->B render MUST emit 0 frames for B; got=${JSON.stringify(bFrames)}`,
      )
    }

    // R47-P1-04: Claim desktop hold S -> supersede with composer mic click -> release old hold ->
    // start a second page hold with delayed gesture-election reply -> release second page hold
    // BEFORE election returns -> resolve election success + deny permissions ->
    // MUST emit active:true and EXACTLY ONE finished:true (no chord)!
    {
      const permResolvers: Array<(v: { state: string }) => void> = []
      const claimResolvers: Array<(v: { ok: boolean; claimed: boolean }) => void> = []
      const uiOverlap = harness(
        { query: () => new Promise<{ state: string }>((r) => { permResolvers.push(r) }) },
        true,
        {
          claimReply: () =>
            new Promise<{ ok: boolean; claimed: boolean }>((r) => {
              claimResolvers.push(r)
            }),
        },
      )
      const sessS = "v-dddddddddddddddddddddddddddddddd-overlap0000000000000000000000000"
      const stOv = makeState("thread-r47-overlap", {
        voiceModel: {
          sttEngine: "local",
          localModelId: "medium",
          autoFallbackToBrowser: false,
          models: { medium: { status: "ready" } },
          binary: { status: "ready" },
          desktopVoice: {
            active: "medium",
            registered: ["medium"],
            dictation: true,
            refine: false,
            preload: "ready",
            session: sessS,
          },
        },
      })
      let viewOv = uiOverlap.renderComposer(stOv, { textRef: { current: "" }, setText() {}, threadBusy: false })
      await settle()
      const t0 = Date.now()
      // 1. Claim desktop hold S via page PTT
      uiOverlap.emit({
        type: "voice.ptt.from_page",
        kind: "down",
        tabId: 101,
        eventAt: t0,
        pageAuthoritative: true,
        pageTarget: { tabId: 101, url: "https://ov.example/", docId: "doc-101", targetToken: "tok-ov-1" },
      })
      uiOverlap.emit({
        type: "voice.ptt.from_page",
        kind: "tick",
        tabId: 101,
        eventAt: t0 + 310,
        pageAuthoritative: true,
        targetToken: "tok-ov-1",
      })
      await settle()
      assert.equal(claimResolvers.length, 1)
      claimResolvers[0]!({ ok: true, claimed: true })
      await settle()
      assert.equal(permResolvers.length, 1)
      assert.equal(
        uiOverlap.sent.filter((m: any) => m.type === "voice.dictation.hold_state" && m.sessionId === sessS && m.active === true).length,
        1,
      )
      // 2. Supersede with composer mic click
      viewOv = uiOverlap.renderComposer(stOv, { textRef: { current: "" }, setText() {}, threadBusy: false })
      viewOv.voice.toggle()
      await settle()
      assert.equal(permResolvers.length, 2)
      // 3. Release original hold (MUST NOT settle prematurely while click #2 is pending)
      uiOverlap.emit({
        type: "voice.ptt.from_page",
        kind: "up",
        tabId: 101,
        eventAt: t0 + 350,
        pageAuthoritative: true,
        targetToken: "tok-ov-1",
      })
      await settle()
      assert.equal(
        uiOverlap.sent.filter((m: any) => m.type === "voice.dictation.hold_state" && m.finished === true).length,
        0,
      )
      // 4. Start second page hold with delayed election reply
      uiOverlap.emit({
        type: "voice.ptt.from_page",
        kind: "down",
        tabId: 101,
        eventAt: t0 + 500,
        pageAuthoritative: true,
        pageTarget: { tabId: 101, url: "https://ov.example/", docId: "doc-101", targetToken: "tok-ov-2" },
      })
      uiOverlap.emit({
        type: "voice.ptt.from_page",
        kind: "tick",
        tabId: 101,
        eventAt: t0 + 810,
        pageAuthoritative: true,
        targetToken: "tok-ov-2",
      })
      await settle()
      assert.equal(claimResolvers.length, 2)
      // 5. Release second page hold BEFORE election returns!
      uiOverlap.emit({
        type: "voice.ptt.from_page",
        kind: "up",
        tabId: 101,
        eventAt: t0 + 850,
        pageAuthoritative: true,
        targetToken: "tok-ov-2",
      })
      await settle()
      // 6. Now return late election success + deny outstanding permissions!
      claimResolvers[1]!({ ok: true, claimed: true })
      permResolvers[0]!({ state: "denied" })
      permResolvers[1]!({ state: "denied" })
      await settle()
      const finishedFrames = uiOverlap.sent.filter(
        (m: any) => m.type === "voice.dictation.hold_state" && m.sessionId === sessS && m.finished === true,
      )
      assert.equal(
        finishedFrames.length,
        1,
        `R47-P1-04: overlapping abandoned page hold MUST emit exactly 1 finished:true; got=${JSON.stringify(finishedFrames)}`,
      )
      assert.equal(finishedFrames[0].active, false)
      assert.equal("chord" in finishedFrames[0], false)
    }

    // R47-P1-05: Delayed old busy `voice.ptt.page_reset` delivered AFTER a subsequent valid
    // double-tap has locked recording MUST NOT clear the newer gesture's blur settlement!
    {
      const bgFile = path.resolve(process.cwd(), "src/background/index.ts")
      const bgRaw = fs.readFileSync(bgFile, "utf8")
      const bgSource = ts.createSourceFile(bgFile, bgRaw, ts.ScriptTarget.Latest, true)
      const handlerNode = bgSource.statements.find(
        (n) => ts.isFunctionDeclaration(n) && n.name?.text === "handleRuntimeMessage",
      )
      const stripNode = bgSource.statements.find(
        (n) => ts.isFunctionDeclaration(n) && n.name?.text === "stripUrlFragment",
      )
      assert.ok(handlerNode && stripNode)
      const bgJs = ts.transpileModule(
        `const pagePttTargets = new Map(); const activePagePttByTab = new Map(); const claimedPagePttGestures = new Map(); const usedPagePttSessions = new Set();\n${stripNode!.getText(bgSource)}\n${handlerNode!.getText(bgSource)}\nreturn handleRuntimeMessage`,
        { compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.CommonJS } },
      ).outputText

      const uiDelay = harness(undefined, true)
      const stDelay = makeState("thread-r47-delayed-reset", {
        dictationHotkeyEnabled: true,
        dictationHotkeyChord: "Control+Shift+Space",
        voiceModel: { sttEngine: "browser" },
      })
      const textDelay = { current: "" }
      uiDelay.renderComposer(stDelay, { textRef: textDelay, setText() {}, threadBusy: true })
      await settle()

      const contentMsgListeners: Array<(msg: any, sender: any, sendResponse: any) => any> = []
      const bgRouter = new Function("chrome", bgJs)({
        runtime: {
          id: "ext-r47",
          sendMessage: (msg: any) => { uiDelay.emit(msg) },
        },
        tabs: {
          sendMessage: (_tabId: number, msg: any) => {
            for (const l of contentMsgListeners) l(msg, {}, () => {})
            return Promise.resolve({ ok: true })
          },
        },
      })
      const contentFile = path.resolve(process.cwd(), "src/contents/voice-ptt.ts")
      const contentJs = ts.transpileModule(fs.readFileSync(contentFile, "utf8"), {
        compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.CommonJS },
      }).outputText
      const winHandlers = new Map<string, Set<(ev: any) => void>>()
      const fakeTextarea = { tagName: "TEXTAREA", isContentEditable: false }
      const contentMods = new Map<string, any>()
      const loadContentDep = (id: string) => {
        const target = path.resolve(path.dirname(contentFile), id)
        const actual = [target + ".ts", target + ".tsx"].find((f) => fs.existsSync(f))!
        if (contentMods.has(actual)) return contentMods.get(actual)
        const mod = { exports: {} as any }
        contentMods.set(actual, mod.exports)
        const code = ts.transpileModule(fs.readFileSync(actual, "utf8"), {
          compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.CommonJS },
        }).outputText
        vm.runInNewContext(code, { exports: mod.exports, module: mod, require: loadContentDep })
        contentMods.set(actual, mod.exports)
        return mod.exports
      }
      vm.runInNewContext(contentJs, {
        exports: {},
        module: { exports: {} },
        require: loadContentDep,
        setTimeout,
        clearTimeout,
        Date,
        Math,
        window: {
          location: { href: "https://delay-r47.example/edit" },
          addEventListener: (t: string, fn: (ev: any) => void) => {
            if (!winHandlers.has(t)) winHandlers.set(t, new Set())
            winHandlers.get(t)!.add(fn)
          },
        },
        document: { activeElement: fakeTextarea, hidden: false, addEventListener: () => {} },
        chrome: {
          storage: {
            local: { get: (_k: any, cb: any) => cb({ dictationHotkeyEnabled: true, dictationHotkeyChord: "Control+Shift+Space" }) },
            onChanged: { addListener: () => {} },
          },
          runtime: {
            onMessage: { addListener: (fn: any) => { contentMsgListeners.push(fn) } },
            sendMessage: (msg: any, cb?: any) => {
              bgRouter(msg, cb ?? (() => {}), { tab: { id: 102, url: "https://delay-r47.example/edit" }, frameId: 0 })
            },
          },
        },
      })
      const fireKey = (type: "keydown" | "keyup") => {
        const ev = {
          key: " ",
          code: "Space",
          ctrlKey: true,
          shiftKey: true,
          altKey: false,
          metaKey: false,
          repeat: false,
          preventDefault() {},
          stopPropagation() {},
        }
        winHandlers.get(type)?.forEach((fn) => fn(ev))
      }
      // 1. Busy double-tap -> capture reset messages WITHOUT delivering them yet!
      fireKey("keydown")
      fireKey("keyup")
      fireKey("keydown")
      fireKey("keyup")
      await settle()
      const delayedOldResets = uiDelay.sent.filter((m: any) => m?.type === "voice.ptt.page_reset")
      assert.ok(delayedOldResets.length >= 1)
      // 2. Clear busy and double-tap again to lock recording!
      uiDelay.renderComposer(stDelay, { textRef: textDelay, setText() {}, threadBusy: false })
      await settle()
      fireKey("keydown")
      fireKey("keyup")
      fireKey("keydown")
      fireKey("keyup")
      await settle()
      assert.equal(uiDelay.speechInstances.length, 1)
      uiDelay.speechInstances[0].onstart?.()
      // 3. Wait 360ms, deliver the STALE old busy resets right before blur, then fire blur!
      await new Promise((r) => setTimeout(r, 360))
      for (const staleReset of delayedOldResets) {
        bgRouter(staleReset, () => {}, { id: "ext-r47", url: "chrome-extension://ext-r47/sidepanel.html" })
      }
      winHandlers.get("blur")?.forEach((fn) => fn({}))
      await settle()
      const afterBlur = uiDelay.renderComposer(stDelay, { textRef: textDelay, setText() {}, threadBusy: false })
      assert.equal(
        uiDelay.speechInstances[0].stopped,
        true,
        "R47-P1-05: delayed old busy reset MUST NOT suppress blur for newer locked recording",
      )
      assert.equal(afterBlur.pttLocked, false)
    }

    // R48-P0-02: Contradictory CDP RemoteObject metadata (`className: "Array"`, `description: "Array(0)"`),
    // invalid DOM tag (`"<DIV>"`), and non-integer layout dimensions (`clientHeight: 400.5`) MUST ALL
    // return `outcome_unknown: true` with ZERO follow-up input writes (both moved:false and moved:true)!
    const completeElementBase = {
      mode: "element",
      moved: false,
      before: 0,
      after: 0,
      deltaRequested: 400,
      scrollHeight: 900,
      clientHeight: 400,
      windowScrollY: 0,
      tag: "DIV",
      testid: null,
    }
    for (const [label, evalResp] of [
      [
        "array_metadata_moved_false",
        { result: { type: "object", className: "Array", description: "Array(0)", value: completeElementBase } },
      ],
      [
        "array_metadata_moved_true",
        {
          result: {
            type: "object",
            className: "Array",
            description: "Array(0)",
            value: { ...completeElementBase, moved: true, after: 400 },
          },
        },
      ],
      [
        "invalid_tag_markup",
        { result: { type: "object", value: { ...completeElementBase, tag: "<DIV>" } } },
      ],
      [
        "fractional_clientHeight",
        { result: { type: "object", value: { ...completeElementBase, clientHeight: 400.5 } } },
      ],
    ] as const) {
      const prevChrome = (globalThis as any).chrome
      const cdpMethods: string[] = []
      let scriptingCalls = 0
      ;(globalThis as any).chrome = {
        runtime: { lastError: undefined },
        tabs: {
          get: async (id: number) => ({ id, url: "https://doc-r48.example/feed", active: true, incognito: false }),
          onActivated: { addListener() {} },
          onRemoved: { addListener() {} },
        },
        scripting: { executeScript: async () => { scriptingCalls += 1; return [] } },
        debugger: {
          attach: async () => {},
          getTargets: async () => [{ tabId: 31, attached: false }],
          sendCommand: async (_t: any, method: string, params?: any) => {
            cdpMethods.push(method.startsWith("Input.") ? `${method}:${params.type}` : method)
            if (method === "Runtime.evaluate") return evalResp
            return {}
          },
          onDetach: { addListener() {} },
          onEvent: { addListener() {} },
        },
      }
      try {
        const site = await browserSiteTarget(31, "https://doc-r48.example/feed")
        const res = await new BrowserBridge().execute(
          "scroll",
          { tabId: 31, deltaY: 400 },
          undefined,
          undefined,
          { native: true, current: () => true, navigationKey: site!.navigation_key },
        )
        assert.equal(res.success, false, `R48-P0-02 (${label}): MUST NOT return success`)
        assert.equal(res.outcome_unknown, true, `R48-P0-02 (${label}): MUST return outcome_unknown`)
        assert.deepEqual(
          cdpMethods.filter((m) => m !== "Page.enable"),
          ["Runtime.evaluate"],
          `R48-P0-02 (${label}): MUST NOT dispatch mouseWheel/keyDown/keyUp`,
        )
        assert.equal(scriptingCalls, 0, `R48-P0-02 (${label}): MUST NOT invoke scripting fallback`)
      } finally {
        ;(globalThis as any).chrome = prevChrome
      }
    }

    // R48-P1-03: Expire A's hold timer -> leave mic permission pending -> render replacement B
    // WITHOUT flushing passive effects -> grant A's permission -> MUST open 0 microphones and
    // emit 0 `finished:true` / 0 `voice.stt.abort` frames for B!
    {
      let resolvePerm!: (v: { state: string }) => void
      const uiPermRace = harness(
        { query: () => new Promise<{ state: string }>((r) => { resolvePerm = r }) },
        true,
      )
      const sessA = "v-aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa-permracea00000000000000000000000"
      const sessB = "v-bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb-permraceb00000000000000000000000"
      const makeRaceState = (sess: string) =>
        makeState("thread-r48-permrace", {
          dictationHotkeyEnabled: true,
          dictationHotkeyChord: "Control+Shift+Space",
          voiceModel: {
            sttEngine: "local",
            localModelId: "medium",
            autoFallbackToBrowser: false,
            models: { medium: { status: "ready" } },
            binary: { status: "ready" },
            desktopVoice: {
              active: "medium",
              registered: ["medium"],
              dictation: true,
              refine: false,
              preload: "ready",
              session: sess,
            },
          },
        })
      uiPermRace.renderComposer(makeRaceState(sessA), { textRef: { current: "" }, setText() {}, threadBusy: false })
      await settle()
      const keyEv = {
        key: " ",
        code: "Space",
        ctrlKey: true,
        shiftKey: true,
        altKey: false,
        metaKey: false,
        repeat: false,
        preventDefault() {},
        stopPropagation() {},
      }
      uiPermRace.dispatchWindow("keydown", keyEv)
      await new Promise((r) => setTimeout(r, 330))
      uiPermRace.runActiveTimers(500)
      await settle()
      assert.ok(resolvePerm, "R48-P1-03: A's hold timer must enter pending permission")
      // Render replacement B WITHOUT flushing passive effects yet!
      uiPermRace.renderComposer(makeRaceState(sessB), { textRef: { current: "" }, setText() {}, threadBusy: false }, true)
      // Grant A's pending mic permission BEFORE effects flush!
      resolvePerm({ state: "granted" })
      await settle()
      uiPermRace.flushEffects()
      await settle()
      assert.equal(uiPermRace.microphoneOpens(), 0, "R48-P1-03: A's granted permission MUST NOT open mic under B")
      const bHoldFrames = uiPermRace.sent.filter(
        (m: any) => m.type === "voice.dictation.hold_state" && m.sessionId === sessB,
      )
      const bAbortFrames = uiPermRace.sent.filter(
        (m: any) => m.type === "voice.stt.abort" && String(m.sessionId || "").includes(sessB),
      )
      assert.equal(bHoldFrames.length, 0, `R48-P1-03: MUST emit 0 hold_state frames for B; got=${JSON.stringify(bHoldFrames)}`)
      assert.equal(bAbortFrames.length, 0, `R48-P1-03: MUST emit 0 voice.stt.abort frames for B; got=${JSON.stringify(bAbortFrames)}`)
    }

    // R48-P1-04: Claim S, leave permission pending, disable `dictationHotkeyEnabled` ->
    // MUST emit 1 `active:true` and EXACTLY ONE `finished:true` (NEVER duplicate)!
    {
      const uiDis = harness({ query: () => new Promise(() => {}) }, true)
      const sessS = "v-eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee-disable0000000000000000000000000"
      const makeDisState = (hotkeyEnabled: boolean) =>
        makeState("thread-r48-disable", {
          dictationHotkeyEnabled: hotkeyEnabled,
          dictationHotkeyChord: "Control+Shift+Space",
          voiceModel: {
            sttEngine: "local",
            localModelId: "medium",
            autoFallbackToBrowser: false,
            models: { medium: { status: "ready" } },
            binary: { status: "ready" },
            desktopVoice: {
              active: "medium",
              registered: ["medium"],
              dictation: true,
              refine: false,
              preload: "ready",
              session: sessS,
            },
          },
        })
      uiDis.renderComposer(makeDisState(true), { textRef: { current: "" }, setText() {}, threadBusy: false })
      await settle()
      uiDis.emit({
        type: "voice.ptt.from_page",
        kind: "down",
        tabId: 103,
        pageTarget: { tabId: 103, url: "https://dis.example/", docId: "doc-103", targetToken: "tok-r48-dis" },
      })
      await new Promise((r) => setTimeout(r, 330))
      uiDis.runActiveTimers(500)
      await settle()
      // Disable dictationHotkeyEnabled while mic permission is still pending!
      uiDis.renderComposer(makeDisState(false), { textRef: { current: "" }, setText() {}, threadBusy: false })
      await settle()
      const activeFrames = uiDis.sent.filter(
        (m: any) => m.type === "voice.dictation.hold_state" && m.sessionId === sessS && m.active === true,
      )
      const finishedFrames = uiDis.sent.filter(
        (m: any) => m.type === "voice.dictation.hold_state" && m.sessionId === sessS && m.finished === true,
      )
      assert.equal(activeFrames.length, 1)
      assert.equal(
        finishedFrames.length,
        1,
        `R48-P1-04: hotkey cleanup MUST emit EXACTLY 1 finished:true (no duplicate); got=${JSON.stringify(finishedFrames)}`,
      )
    }

    // R48-P1-05: Co-mounted idle sidepanel + busy workspace (tested in BOTH mount orders!) ->
    // double-tap page chord -> busy view's `voice.ptt.page_reset` MUST NOT defeat elected owner's blur!
    for (const busyFirst of [false, true]) {
      const bgFile = path.resolve(process.cwd(), "src/background/index.ts")
      const bgRaw = fs.readFileSync(bgFile, "utf8")
      const bgSource = ts.createSourceFile(bgFile, bgRaw, ts.ScriptTarget.Latest, true)
      const handlerNode = bgSource.statements.find(
        (n) => ts.isFunctionDeclaration(n) && n.name?.text === "handleRuntimeMessage",
      )
      const stripNode = bgSource.statements.find(
        (n) => ts.isFunctionDeclaration(n) && n.name?.text === "stripUrlFragment",
      )
      assert.ok(handlerNode && stripNode)
      const bgJs = ts.transpileModule(
        `const pagePttTargets = new Map(); const activePagePttByTab = new Map(); const claimedPagePttGestures = new Map(); const usedPagePttSessions = new Set();\n${stripNode!.getText(bgSource)}\n${handlerNode!.getText(bgSource)}\nreturn handleRuntimeMessage`,
        { compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.CommonJS } },
      ).outputText

      const uiCo = harness(undefined, true)
      const stCo = makeState(`thread-r48-co-${busyFirst}`, {
        dictationHotkeyEnabled: true,
        dictationHotkeyChord: "Control+Shift+Space",
        voiceModel: { sttEngine: "browser" },
      })
      const idleText = { current: "" }
      const busyText = { current: "" }
      if (busyFirst) {
        uiCo.renderComposerAs("workspace", stCo, { textRef: busyText, setText() {}, threadBusy: true })
        uiCo.renderComposerAs("sidepanel", stCo, { textRef: idleText, setText() {}, threadBusy: false })
      } else {
        uiCo.renderComposerAs("sidepanel", stCo, { textRef: idleText, setText() {}, threadBusy: false })
        uiCo.renderComposerAs("workspace", stCo, { textRef: busyText, setText() {}, threadBusy: true })
      }
      await settle()

      const contentMsgListeners: Array<(msg: any, sender: any, sendResponse: any) => any> = []
      const bgRouter = new Function("chrome", bgJs)({
        runtime: {
          id: "ext-r48",
          sendMessage: (msg: any) => { uiCo.emit(msg) },
        },
        tabs: {
          sendMessage: (_tabId: number, msg: any) => {
            for (const l of contentMsgListeners) l(msg, {}, () => {})
            return Promise.resolve({ ok: true })
          },
        },
      })
      let forwardedSentCursor = 0
      const flushExtensionPttMsgsToBg = () => {
        while (forwardedSentCursor < uiCo.sent.length) {
          const m = uiCo.sent[forwardedSentCursor++]
          if (
            m?.type === "voice.ptt.page_accept" ||
            m?.type === "voice.ptt.page_reset" ||
            m?.type === "voice.ptt.claim_gesture"
          ) {
            bgRouter(m, () => {}, { id: "ext-r48", url: "chrome-extension://ext-r48/sidepanel.html" })
          }
        }
      }

      const contentFile = path.resolve(process.cwd(), "src/contents/voice-ptt.ts")
      const contentJs = ts.transpileModule(fs.readFileSync(contentFile, "utf8"), {
        compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.CommonJS },
      }).outputText
      const winHandlers = new Map<string, Set<(ev: any) => void>>()
      const fakeTextarea = { tagName: "TEXTAREA", isContentEditable: false }
      const contentMods = new Map<string, any>()
      const loadContentDep = (id: string) => {
        const target = path.resolve(path.dirname(contentFile), id)
        const actual = [target + ".ts", target + ".tsx"].find((f) => fs.existsSync(f))!
        if (contentMods.has(actual)) return contentMods.get(actual)
        const mod = { exports: {} as any }
        contentMods.set(actual, mod.exports)
        const code = ts.transpileModule(fs.readFileSync(actual, "utf8"), {
          compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.CommonJS },
        }).outputText
        vm.runInNewContext(code, { exports: mod.exports, module: mod, require: loadContentDep })
        contentMods.set(actual, mod.exports)
        return mod.exports
      }
      vm.runInNewContext(contentJs, {
        exports: {},
        module: { exports: {} },
        require: loadContentDep,
        setTimeout,
        clearTimeout,
        Date,
        Math,
        window: {
          location: { href: "https://co-r48.example/edit" },
          addEventListener: (t: string, fn: (ev: any) => void) => {
            if (!winHandlers.has(t)) winHandlers.set(t, new Set())
            winHandlers.get(t)!.add(fn)
          },
        },
        document: { activeElement: fakeTextarea, hidden: false, addEventListener: () => {} },
        chrome: {
          storage: {
            local: { get: (_k: any, cb: any) => cb({ dictationHotkeyEnabled: true, dictationHotkeyChord: "Control+Shift+Space" }) },
            onChanged: { addListener: () => {} },
          },
          runtime: {
            onMessage: { addListener: (fn: any) => { contentMsgListeners.push(fn) } },
            sendMessage: (msg: any, cb?: any) => {
              bgRouter(msg, cb ?? (() => {}), { tab: { id: 104, url: "https://co-r48.example/edit" }, frameId: 0 })
            },
          },
        },
      })
      const fireKey = (type: "keydown" | "keyup") => {
        const ev = {
          key: " ",
          code: "Space",
          ctrlKey: true,
          shiftKey: true,
          altKey: false,
          metaKey: false,
          repeat: false,
          preventDefault() {},
          stopPropagation() {},
        }
        winHandlers.get(type)?.forEach((fn) => fn(ev))
        flushExtensionPttMsgsToBg()
      }
      // Double-tap page chord with BOTH idle sidepanel AND busy workspace mounted!
      fireKey("keydown")
      fireKey("keyup")
      fireKey("keydown")
      fireKey("keyup")
      await settle()
      flushExtensionPttMsgsToBg()
      await settle()
      assert.equal(uiCo.speechInstances.length, 1, `R48-P1-05 (busyFirst=${busyFirst}): idle sidepanel must start 1 speech instance`)
      uiCo.speechInstances[0].onstart?.()
      // Blur page -> speech instance MUST stop and sidepanel MUST settle idle!
      winHandlers.get("blur")?.forEach((fn) => fn({}))
      await settle()
      const sideAfter = uiCo.renderComposerAs("sidepanel", stCo, { textRef: idleText, setText() {}, threadBusy: false })
      assert.equal(
        uiCo.speechInstances[0].stopped,
        true,
        `R48-P1-05 (busyFirst=${busyFirst}): co-mounted busy view resets MUST NOT suppress blur`,
      )
      assert.equal(sideAfter.pttLocked, false)
    }

    // R49-P1-05: First desktop grant (`undefined -> B`) during a pending/active browser hold
    // MUST clean up local hold/adapter ownership WITHOUT emitting `finished:true` or
    // `voice.stt.abort` for B, and subsequent holds under B MUST succeed cleanly!
    {
      let resolvePermBrowser!: (v: { state: string }) => void
      let permCalls = 0
      const uiFirstGrant = harness(
        {
          query: () => {
            permCalls += 1
            if (permCalls === 1) {
              return new Promise<{ state: string }>((r) => {
                resolvePermBrowser = r
              })
            }
            return Promise.resolve({ state: "granted" })
          },
        },
        true,
      )
      const sessB = "v-bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb-firstgrant0000000000000000000000"
      const stateNoGrant = makeState("thread-r49-firstgrant", {
        dictationHotkeyEnabled: true,
        dictationHotkeyChord: "Control+Shift+Space",
        voiceModel: {
          sttEngine: "browser",
          autoFallbackToBrowser: false,
          models: { medium: { status: "ready" } },
          binary: { status: "ready" },
        },
      })
      const stateWithB = makeState("thread-r49-firstgrant", {
        dictationHotkeyEnabled: true,
        dictationHotkeyChord: "Control+Shift+Space",
        voiceModel: {
          sttEngine: "local",
          localModelId: "medium",
          autoFallbackToBrowser: false,
          models: { medium: { status: "ready" } },
          binary: { status: "ready" },
          desktopVoice: {
            active: "medium",
            registered: ["medium"],
            dictation: true,
            refine: false,
            preload: "ready",
            session: sessB,
          },
        },
      })
      const keyEv = {
        key: " ",
        code: "Space",
        ctrlKey: true,
        shiftKey: true,
        altKey: false,
        metaKey: false,
        repeat: false,
        preventDefault() {},
        stopPropagation() {},
      }
      uiFirstGrant.renderComposer(stateNoGrant, { textRef: { current: "" }, setText() {}, threadBusy: false })
      await settle()
      uiFirstGrant.dispatchWindow("keydown", keyEv)
      await new Promise((r) => setTimeout(r, 330))
      uiFirstGrant.runActiveTimers(500)
      await settle()
      assert.ok(resolvePermBrowser, "R49-P1-05: browser hold entered pending permission")
      // First desktop grant B arrives (`undefined -> B`)!
      uiFirstGrant.renderComposer(stateWithB, { textRef: { current: "" }, setText() {}, threadBusy: false })
      await settle()
      resolvePermBrowser({ state: "granted" })
      await settle()
      assert.equal(uiFirstGrant.speechInstances.length, 0, "R49-P1-05: superseded browser hold must not open browser speech")
      const bFinish = uiFirstGrant.sent.filter(
        (m: any) => m.type === "voice.dictation.hold_state" && m.sessionId === sessB && m.finished === true,
      )
      const bAbort = uiFirstGrant.sent.filter(
        (m: any) => m.type === "voice.stt.abort" && String(m.sessionId || "").includes(sessB),
      )
      assert.equal(bFinish.length, 0, "R49-P1-05: undefined -> B MUST NOT settle B")
      assert.equal(bAbort.length, 0, "R49-P1-05: undefined -> B MUST NOT abort B")
      // Subsequent hold under B MUST succeed (`holdSessionRef` was NOT orphaned)!
      uiFirstGrant.dispatchWindow("keydown", keyEv)
      await new Promise((r) => setTimeout(r, 330))
      uiFirstGrant.runActiveTimers(500)
      await settle()
      assert.ok(
        uiFirstGrant.microphoneOpens() >= 1,
        "R49-P1-05: subsequent hold under desktop grant B MUST succeed after undefined -> B cleanup",
      )
    }

    // R49-P1-06: Armed hold timer in thread A -> render thread B (SAME desktop grant!) WITHOUT
    // flushing passive effects -> expire timer -> MUST claim/open 0 captures under thread B!
    {
      const uiThreadTimer = harness({ query: () => Promise.resolve({ state: "granted" }) }, true)
      const sessSame = "v-cccccccccccccccccccccccccccccccc-samegrant00000000000000000000000"
      const makeThreadState = (tid: string) =>
        makeState(tid, {
          dictationHotkeyEnabled: true,
          dictationHotkeyChord: "Control+Shift+Space",
          voiceModel: {
            sttEngine: "local",
            localModelId: "medium",
            autoFallbackToBrowser: false,
            models: { medium: { status: "ready" } },
            binary: { status: "ready" },
            desktopVoice: {
              active: "medium",
              registered: ["medium"],
              dictation: true,
              refine: false,
              preload: "ready",
              session: sessSame,
            },
          },
        })
      const keyEv = {
        key: " ",
        code: "Space",
        ctrlKey: true,
        shiftKey: true,
        altKey: false,
        metaKey: false,
        repeat: false,
        preventDefault() {},
        stopPropagation() {},
      }
      uiThreadTimer.renderComposer(makeThreadState("thread-r49-A"), { textRef: { current: "" }, setText() {}, threadBusy: false })
      await settle()
      uiThreadTimer.dispatchWindow("keydown", keyEv)
      // Render thread B with the SAME desktop grant WITHOUT flushing passive effects!
      uiThreadTimer.renderComposer(makeThreadState("thread-r49-B"), { textRef: { current: "" }, setText() {}, threadBusy: false }, true)
      await new Promise((r) => setTimeout(r, 330))
      uiThreadTimer.runActiveTimers(500)
      await settle()
      uiThreadTimer.flushEffects()
      await settle()
      assert.equal(uiThreadTimer.microphoneOpens(), 0, "R49-P1-06: armed thread-A timer MUST NOT open mic under thread B")
      const holdClaims = uiThreadTimer.sent.filter((m: any) => m.type === "voice.dictation.hold_state")
      assert.equal(holdClaims.length, 0, `R49-P1-06: MUST NOT emit hold_state under thread B; got=${JSON.stringify(holdClaims)}`)
    }

    // R49-P1-07: Claim S + leave permission pending -> click composer mic (superseding hold) ->
    // release original hold -> disable `dictationHotkeyEnabled` before replacement permission
    // resolves -> MUST emit 0 `finished:true` on hotkey teardown AND replacement click starts cleanly!
    {
      const permResolvers: Array<(v: { state: string }) => void> = []
      const uiSup = harness(
        {
          query: () =>
            new Promise<{ state: string }>((r) => {
              permResolvers.push(r)
            }),
        },
        true,
      )
      const sessS = "v-dddddddddddddddddddddddddddddddd-supersede00000000000000000000000"
      const makeSupState = (hotkeyEnabled: boolean) =>
        makeState("thread-r49-sup", {
          dictationHotkeyEnabled: hotkeyEnabled,
          dictationHotkeyChord: "Control+Shift+Space",
          voiceModel: {
            sttEngine: "local",
            localModelId: "medium",
            autoFallbackToBrowser: false,
            models: { medium: { status: "ready" } },
            binary: { status: "ready" },
            desktopVoice: {
              active: "medium",
              registered: ["medium"],
              dictation: true,
              refine: false,
              preload: "ready",
              session: sessS,
            },
          },
        })
      const keyEv = {
        key: " ",
        code: "Space",
        ctrlKey: true,
        shiftKey: true,
        altKey: false,
        metaKey: false,
        repeat: false,
        preventDefault() {},
        stopPropagation() {},
      }
      const rendered1 = uiSup.renderComposer(makeSupState(true), { textRef: { current: "" }, setText() {}, threadBusy: false })
      await settle()
      // 1. Claim desktop session S via PTT hold, leaving permission pending
      uiSup.dispatchWindow("keydown", keyEv)
      await new Promise((r) => setTimeout(r, 330))
      uiSup.runActiveTimers(500)
      await settle()
      assert.equal(permResolvers.length, 1, "R49-P1-07: hold started pending permission")
      // 2. Click composer mic -> supersedes the original hold
      rendered1.voice.toggle()
      await settle()
      assert.equal(permResolvers.length, 2, "R49-P1-07: composer mic click started replacement permission")
      // 3. Release original hold
      uiSup.dispatchWindow("keyup", keyEv)
      await settle()
      // 4. Disable dictationHotkeyEnabled before replacement permission resolves
      uiSup.renderComposer(makeSupState(false), { textRef: { current: "" }, setText() {}, threadBusy: false })
      await settle()
      const prematureFinish = uiSup.sent.filter(
        (m: any) => m.type === "voice.dictation.hold_state" && m.finished === true,
      )
      assert.equal(
        prematureFinish.length,
        0,
        `R49-P1-07: hotkey teardown MUST NOT prematurely settle superseding mic click; got=${JSON.stringify(prematureFinish)}`,
      )
      // Grant replacement click's permission -> mic MUST open cleanly under S!
      permResolvers[1]({ state: "granted" })
      await settle()
      assert.equal(uiSup.microphoneOpens(), 1, "R49-P1-07: superseding composer mic click MUST open mic cleanly")
    }

    // R49-P1-08: Busy sibling `voice.ptt.page_reset` delivered in an EARLIER macrotask (fully
    // settling its microtask and sending `voice.ptt.reset` to content script) BEFORE idle view's
    // `voice.ptt.page_accept` / `voice.ptt.claim_gesture` arrives in a SEPARATE macrotask ->
    // background MUST restore `activePagePttByTab` and send `voice.ptt.restore` so blur still settles!
    {
      const bgFile = path.resolve(process.cwd(), "src/background/index.ts")
      const bgSrc = fs.readFileSync(bgFile, "utf8")
      const bgSource = ts.createSourceFile(bgFile, bgSrc, ts.ScriptTarget.ES2022, true)
      const handlerNode = bgSource.statements.find(
        (n) => ts.isFunctionDeclaration(n) && n.name?.text === "handleRuntimeMessage",
      )
      const stripNode = bgSource.statements.find(
        (n) => ts.isFunctionDeclaration(n) && n.name?.text === "stripUrlFragment",
      )
      assert.ok(handlerNode && stripNode)
      const bgJs = ts.transpileModule(
        `const pagePttTargets = new Map(); const activePagePttByTab = new Map(); const claimedPagePttGestures = new Map(); const usedPagePttSessions = new Set();\n${stripNode!.getText(bgSource)}\n${handlerNode!.getText(bgSource)}\nreturn handleRuntimeMessage`,
        { compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.CommonJS } },
      ).outputText

      const uiSep = harness(undefined, true)
      const stSep = makeState("thread-r49-sep-tasks", {
        dictationHotkeyEnabled: true,
        dictationHotkeyChord: "Control+Shift+Space",
        voiceModel: { sttEngine: "browser" },
      })
      const idleText = { current: "" }
      const busyText = { current: "" }
      uiSep.renderComposerAs("workspace", stSep, { textRef: busyText, setText() {}, threadBusy: true })
      uiSep.renderComposerAs("sidepanel", stSep, { textRef: idleText, setText() {}, threadBusy: false })
      await settle()

      const contentMsgListeners: Array<(msg: any, sender: any, sendResponse: any) => any> = []
      const bgRouter = new Function("chrome", bgJs)({
        runtime: {
          id: "ext-r49",
          sendMessage: (msg: any) => { uiSep.emit(msg) },
        },
        tabs: {
          sendMessage: (_tabId: number, msg: any) => {
            for (const l of contentMsgListeners) l(msg, {}, () => {})
            return Promise.resolve({ ok: true })
          },
        },
      })
      const contentFile = path.resolve(process.cwd(), "src/contents/voice-ptt.ts")
      const contentJs = ts.transpileModule(fs.readFileSync(contentFile, "utf8"), {
        compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.CommonJS },
      }).outputText
      const winHandlers = new Map<string, Set<(ev: any) => void>>()
      const fakeTextarea = { tagName: "TEXTAREA", isContentEditable: false }
      const contentMods = new Map<string, any>()
      const loadContentDep = (id: string) => {
        const target = path.resolve(path.dirname(contentFile), id)
        const actual = [target + ".ts", target + ".tsx"].find((f) => fs.existsSync(f))!
        if (contentMods.has(actual)) return contentMods.get(actual)
        const mod = { exports: {} as any }
        contentMods.set(actual, mod.exports)
        const code = ts.transpileModule(fs.readFileSync(actual, "utf8"), {
          compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.CommonJS },
        }).outputText
        vm.runInNewContext(code, { exports: mod.exports, module: mod, require: loadContentDep })
        contentMods.set(actual, mod.exports)
        return mod.exports
      }
      vm.runInNewContext(contentJs, {
        exports: {},
        module: { exports: {} },
        require: loadContentDep,
        setTimeout,
        clearTimeout,
        Date,
        Math,
        window: {
          location: { href: "https://sep-r49.example/edit" },
          addEventListener: (t: string, fn: (ev: any) => void) => {
            if (!winHandlers.has(t)) winHandlers.set(t, new Set())
            winHandlers.get(t)!.add(fn)
          },
        },
        document: {
          activeElement: fakeTextarea,
          hidden: false,
          hasFocus: () => true,
          addEventListener: () => {},
        },
        chrome: {
          storage: {
            local: { get: (_k: any, cb: any) => cb({ dictationHotkeyEnabled: true, dictationHotkeyChord: "Control+Shift+Space" }) },
            onChanged: { addListener: () => {} },
          },
          runtime: {
            onMessage: { addListener: (fn: any) => { contentMsgListeners.push(fn) } },
            sendMessage: (msg: any, cb?: any) => {
              bgRouter(msg, cb ?? (() => {}), { tab: { id: 109, url: "https://sep-r49.example/edit" }, frameId: 0 })
            },
          },
        },
      })
      const fireKeyRaw = (type: "keydown" | "keyup") => {
        const ev = {
          key: " ",
          code: "Space",
          ctrlKey: true,
          shiftKey: true,
          altKey: false,
          metaKey: false,
          repeat: false,
          preventDefault() {},
          stopPropagation() {},
        }
        winHandlers.get(type)?.forEach((fn) => fn(ev))
      }
      // Double-tap page chord: capture queued extension messages without delivering yet
      fireKeyRaw("keydown")
      fireKeyRaw("keyup")
      fireKeyRaw("keydown")
      fireKeyRaw("keyup")
      // Separate Task 1: deliver ONLY busy view's `voice.ptt.page_reset` messages and let microtasks + macrotask fully settle!
      const resets = uiSep.sent.filter((m: any) => m?.type === "voice.ptt.page_reset")
      const acceptsAndClaims = uiSep.sent.filter(
        (m: any) => m?.type === "voice.ptt.page_accept" || m?.type === "voice.ptt.claim_gesture",
      )
      assert.ok(resets.length > 0 && acceptsAndClaims.length > 0, "R49-P1-08: both busy reset and idle accept/claim must be queued")
      for (const m of resets) {
        bgRouter(m, () => {}, { id: "ext-r49", url: "chrome-extension://ext-r49/workspace.html" })
      }
      await new Promise((r) => setTimeout(r, 15))
      // Separate Task 2 (later macrotask AFTER reset ran!): deliver idle view's accept/claim messages!
      for (const m of acceptsAndClaims) {
        bgRouter(m, () => {}, { id: "ext-r49", url: "chrome-extension://ext-r49/sidepanel.html" })
      }
      await new Promise((r) => setTimeout(r, 15))
      await settle()
      assert.equal(uiSep.speechInstances.length, 1, "R49-P1-08: idle sidepanel started 1 speech instance")
      uiSep.speechInstances[0].onstart?.()
      // Blur page -> MUST still forward blur and settle idle sidepanel cleanly!
      winHandlers.get("blur")?.forEach((fn) => fn({}))
      await settle()
      const sideAfterSep = uiSep.renderComposerAs("sidepanel", stSep, { textRef: idleText, setText() {}, threadBusy: false })
      assert.equal(
        uiSep.speechInstances[0].stopped,
        true,
        "R49-P1-08: separate-task busy reset BEFORE idle accept/claim MUST NOT defeat page blur settlement",
      )
      assert.equal(sideAfterSep.pttLocked, false)
    }

    // R51-P1-08: Local & system PTT MUST strictly require actual V2 privacy acknowledgement —
    // V1 (`voicePrivacyAck: true`) + V3 (`voicePrivacyAckV3: true`) with V2 unset MUST NEVER
    // open a microphone or start capture on `local` or `system` engines!
    for (const eng of ["local", "system"] as const) {
      let micQueried = false
      const uiV2Gate = harness(
        {
          query: async () => {
            micQueried = true
            return { state: "granted" }
          },
        },
        true,
        { platform: "Win32", userAgent: "Mozilla/5.0 (Windows NT 10.0)" },
      )
      const sessV2 = `v-eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee-v2gate00000000000000000000000${eng === "local" ? "1" : "2"}`
      const stV2 = makeState(`thread-r51-v2gate-${eng}`, {
        dictationHotkeyEnabled: true,
        dictationHotkeyChord: "Control+Shift+Space",
        voicePrivacyAckV1: true,
        voicePrivacyAckV2: false,
        voicePrivacyAckV3: true,
        voiceSystemState: {
          platform: "win32",
          helper: { ok: true, pinned: true },
          systemSpeech: { available: true },
        },
        voiceModel: {
          sttEngine: eng,
          localModelId: "medium",
          autoFallbackToBrowser: false,
          models: { medium: { status: "ready" } },
          binary: { status: "ready" },
          desktopVoice: {
            active: "medium",
            registered: ["medium"],
            dictation: true,
            refine: false,
            preload: "ready",
            session: sessV2,
          },
        },
      })
      const renderedV2 = uiV2Gate.renderComposer(stV2, {
        textRef: { current: "" },
        setText() {},
        threadBusy: false,
      })
      assert.equal(renderedV2.voice.sttEngine, eng, `R51-P1-08 (${eng}): test MUST exercise actual ${eng} engine`)
      await settle()
      uiV2Gate.dispatchWindow("keydown", {
        key: " ",
        code: "Space",
        ctrlKey: true,
        shiftKey: true,
        altKey: false,
        metaKey: false,
        repeat: false,
        preventDefault() {},
        stopPropagation() {},
      })
      await new Promise((r) => setTimeout(r, 330))
      uiV2Gate.runActiveTimers(500)
      await settle()
      assert.equal(micQueried, false, `R51-P1-08 (${eng}): V1+V3 without V2 MUST fail closed before mic query`)
      assert.equal(uiV2Gate.microphoneOpens(), 0, `R51-P1-08 (${eng}): MUST open 0 microphones without V2`)
    }

    // R50-P1-04: Failed mic takeover (valid hold enters pending mic permission, then plain
    // composer click fails a pre-start gate and returns early!) MUST synchronously invalidate
    // the original hold's pending permission generation so resolving it later opens 0 microphones!
    {
      let resolveOriginalHoldPerm!: (v: { state: string }) => void
      const uiFailedTakeover = harness(
        {
          query: () =>
            new Promise<{ state: string }>((r) => {
              resolveOriginalHoldPerm = r
            }),
        },
        true,
      )
      const sessS = "v-ffffffffffffffffffffffffffffffff-failtakeover00000000000000000000"
      const stateV2V3 = makeState("thread-r50-failtakeover", {
        dictationHotkeyEnabled: true,
        dictationHotkeyChord: "Control+Shift+Space",
        voicePrivacyAckV1: true,
        voicePrivacyAckV2: true,
        voicePrivacyAckV3: true,
        voiceModel: {
          sttEngine: "local",
          localModelId: "medium",
          autoFallbackToBrowser: false,
          models: { medium: { status: "ready" } },
          binary: { status: "ready" },
          desktopVoice: {
            active: "medium",
            registered: ["medium"],
            dictation: true,
            refine: false,
            preload: "ready",
            session: sessS,
          },
        },
      })
      uiFailedTakeover.renderComposer(stateV2V3, {
        textRef: { current: "" },
        setText() {},
        threadBusy: false,
      })
      await settle()
      const keyEv = {
        key: " ",
        code: "Space",
        ctrlKey: true,
        shiftKey: true,
        altKey: false,
        metaKey: false,
        repeat: false,
        preventDefault() {},
        stopPropagation() {},
      }
      // 1. Valid local hold (V2+V3 acked) claims S and awaits mic permission
      uiFailedTakeover.dispatchWindow("keydown", keyEv)
      await new Promise((r) => setTimeout(r, 330))
      uiFailedTakeover.runActiveTimers(500)
      await settle()
      assert.ok(resolveOriginalHoldPerm, "R50-P1-04: original hold entered pending mic permission")
      // 2. User clicks continuous composer mic with V3 unset -> supersedes hold,
      //    fails V3 privacy gate, returns early
      const stateContinuousNoV3 = makeState("thread-r50-failtakeover", {
        ...stateV2V3,
        voiceDictationMode: "continuous",
        voicePrivacyAckV3: false,
      })
      const renderedFtCont = uiFailedTakeover.renderComposer(stateContinuousNoV3, {
        textRef: { current: "" },
        setText() {},
        threadBusy: false,
      })
      renderedFtCont.voice.toggle()
      await settle()
      // Restore V3 ack before resolving original hold's permission so ONLY the invalidated
      // startGen prevents mic opening!
      uiFailedTakeover.renderComposer(stateV2V3, {
        textRef: { current: "" },
        setText() {},
        threadBusy: false,
      })
      // 3. Original hold's pending permission resolves granted while S is still current
      resolveOriginalHoldPerm({ state: "granted" })
      await settle()
      assert.equal(
        uiFailedTakeover.microphoneOpens(),
        0,
        "R50-P1-04: late resolution of superseded hold's permission after failed takeover MUST open 0 mics",
      )
    }

    // R50-P1-05: Cross-task busy reset + idle restore MUST preserve (a) single-hold 300ms timer,
    // (b) locked double-tap Escape handling, and (c) intervening blur occurring BETWEEN reset & restore!
    for (const mode of ["single_hold_timer", "locked_escape", "intervening_blur"] as const) {
      const bgFile = path.resolve(process.cwd(), "src/background/index.ts")
      const bgSrc = fs.readFileSync(bgFile, "utf8")
      const bgSource = ts.createSourceFile(bgFile, bgSrc, ts.ScriptTarget.ES2022, true)
      const handlerNode = bgSource.statements.find(
        (n) => ts.isFunctionDeclaration(n) && n.name?.text === "handleRuntimeMessage",
      )
      const stripNode = bgSource.statements.find(
        (n) => ts.isFunctionDeclaration(n) && n.name?.text === "stripUrlFragment",
      )
      assert.ok(handlerNode && stripNode)
      const bgJs = ts.transpileModule(
        `const pagePttTargets = new Map(); const activePagePttByTab = new Map(); const claimedPagePttGestures = new Map(); const usedPagePttSessions = new Set();\n${stripNode!.getText(bgSource)}\n${handlerNode!.getText(bgSource)}\nreturn handleRuntimeMessage`,
        { compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.CommonJS } },
      ).outputText

      const uiR50 = harness(undefined, true)
      const stR50 = makeState(`thread-r50-ptt-${mode}`, {
        dictationHotkeyEnabled: true,
        dictationHotkeyChord: "Control+Shift+Space",
        voiceModel: { sttEngine: "browser" },
      })
      const idleText = { current: "" }
      const busyText = { current: "" }
      uiR50.renderComposerAs("workspace", stR50, { textRef: busyText, setText() {}, threadBusy: true })
      uiR50.renderComposerAs("sidepanel", stR50, { textRef: idleText, setText() {}, threadBusy: false })
      await settle()

      const contentMsgListeners: Array<(msg: any, sender: any, sendResponse: any) => any> = []
      const bgRouter = new Function("chrome", bgJs)({
        runtime: {
          id: "ext-r50",
          sendMessage: (msg: any) => { uiR50.emit(msg) },
        },
        tabs: {
          sendMessage: (_tabId: number, msg: any) => {
            for (const l of contentMsgListeners) l(msg, {}, () => {})
            return Promise.resolve({ ok: true })
          },
        },
      })
      const contentFile = path.resolve(process.cwd(), "src/contents/voice-ptt.ts")
      const contentJs = ts.transpileModule(fs.readFileSync(contentFile, "utf8"), {
        compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.CommonJS },
      }).outputText
      const winHandlers = new Map<string, Set<(ev: any) => void>>()
      const fakeTextarea = { tagName: "TEXTAREA", isContentEditable: false }
      const contentMods = new Map<string, any>()
      const loadContentDep = (id: string) => {
        const target = path.resolve(path.dirname(contentFile), id)
        const actual = [target + ".ts", target + ".tsx"].find((f) => fs.existsSync(f))!
        if (contentMods.has(actual)) return contentMods.get(actual)
        const mod = { exports: {} as any }
        contentMods.set(actual, mod.exports)
        const code = ts.transpileModule(fs.readFileSync(actual, "utf8"), {
          compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.CommonJS },
        }).outputText
        vm.runInNewContext(code, { exports: mod.exports, module: mod, require: loadContentDep })
        contentMods.set(actual, mod.exports)
        return mod.exports
      }
      vm.runInNewContext(contentJs, {
        exports: {},
        module: { exports: {} },
        require: loadContentDep,
        setTimeout,
        clearTimeout,
        Date,
        Math,
        window: {
          location: { href: `https://r50-${mode}.example/edit` },
          addEventListener: (t: string, fn: (ev: any) => void) => {
            if (!winHandlers.has(t)) winHandlers.set(t, new Set())
            winHandlers.get(t)!.add(fn)
          },
        },
        document: {
          activeElement: fakeTextarea,
          hidden: false,
          hasFocus: () => true,
          addEventListener: () => {},
        },
        chrome: {
          storage: {
            local: { get: (_k: any, cb: any) => cb({ dictationHotkeyEnabled: true, dictationHotkeyChord: "Control+Shift+Space" }) },
            onChanged: { addListener: () => {} },
          },
          runtime: {
            onMessage: { addListener: (fn: any) => { contentMsgListeners.push(fn) } },
            sendMessage: (msg: any, cb?: any) => {
              bgRouter(msg, cb ?? (() => {}), { tab: { id: 112, url: `https://r50-${mode}.example/edit` }, frameId: 0 })
            },
          },
        },
      })
      const fireChord = (type: "keydown" | "keyup", keyOverride?: string) => {
        const ev = {
          key: keyOverride ?? " ",
          code: keyOverride === "Escape" ? "Escape" : "Space",
          ctrlKey: keyOverride === "Escape" ? false : true,
          shiftKey: keyOverride === "Escape" ? false : true,
          altKey: false,
          metaKey: false,
          repeat: false,
          preventDefault() {},
          stopPropagation() {},
        }
        winHandlers.get(type)?.forEach((fn) => fn(ev))
      }

      if (mode === "single_hold_timer") {
        // 0 ms: single keydown arms 300ms page timer
        fireChord("keydown")
        const resets = uiR50.sent.filter((m: any) => m?.type === "voice.ptt.page_reset")
        const accepts = uiR50.sent.filter((m: any) => m?.type === "voice.ptt.page_accept")
        // 30 ms: busy sibling reset clears page timer + snapshots state
        await new Promise((r) => setTimeout(r, 30))
        for (const m of resets) {
          bgRouter(m, () => {}, { id: "ext-r50", url: "chrome-extension://ext-r50/workspace.html" })
        }
        await new Promise((r) => setTimeout(r, 20))
        // 50 ms: idle sibling accept restores page state + remaining timer!
        for (const m of accepts) {
          bgRouter(m, () => {}, { id: "ext-r50", url: "chrome-extension://ext-r50/sidepanel.html" })
        }
        // Wait past 300 ms -> restored authoritative page timer MUST fire `tick` and start capture!
        await new Promise((r) => setTimeout(r, 300))
        for (const m of uiR50.sent.filter((x: any) => x?.type === "voice.ptt.claim_gesture")) {
          bgRouter(m, () => {}, { id: "ext-r50", url: "chrome-extension://ext-r50/sidepanel.html" })
        }
        await settle()
        assert.equal(
          uiR50.speechInstances.length,
          1,
          "R50-P1-05 (single_hold_timer): restored 300ms page timer MUST arm and start speech",
        )
        uiR50.speechInstances[0].onstart?.()
        fireChord("keyup")
        await settle()
        assert.equal(uiR50.speechInstances[0].stopped, true, "R50-P1-05 (single_hold_timer): keyup stops speech")
      } else {
        // Double-tap enters `locked`
        fireChord("keydown")
        fireChord("keyup")
        fireChord("keydown")
        fireChord("keyup")
        const resets = uiR50.sent.filter((m: any) => m?.type === "voice.ptt.page_reset")
        const acceptsAndClaims = uiR50.sent.filter(
          (m: any) => m?.type === "voice.ptt.page_accept" || m?.type === "voice.ptt.claim_gesture",
        )
        // Task 1: busy resets run and suspend page state
        for (const m of resets) {
          bgRouter(m, () => {}, { id: "ext-r50", url: "chrome-extension://ext-r50/workspace.html" })
        }
        await new Promise((r) => setTimeout(r, 15))
        if (mode === "intervening_blur") {
          // Blur fires BETWEEN reset and restore!
          winHandlers.get("blur")?.forEach((fn) => fn({}))
        }
        // Task 2: idle accept/claim runs and sends `voice.ptt.restore`
        for (const m of acceptsAndClaims) {
          bgRouter(m, () => {}, { id: "ext-r50", url: "chrome-extension://ext-r50/sidepanel.html" })
        }
        await new Promise((r) => setTimeout(r, 15))
        await settle()
        assert.equal(uiR50.speechInstances.length, 1, `R50-P1-05 (${mode}): idle sidepanel started speech`)
        uiR50.speechInstances[0].onstart?.()
        if (mode === "locked_escape") {
          // Escape after restore MUST recognize restored `locked` phase and stop recording!
          fireChord("keydown", "Escape")
          await settle()
        }
        const sideAfterMode = uiR50.renderComposerAs("sidepanel", stR50, { textRef: idleText, setText() {}, threadBusy: false })
        assert.equal(
          uiR50.speechInstances[0].stopped,
          true,
          `R50-P1-05 (${mode}): speech MUST be stopped cleanly`,
        )
        assert.equal(sideAfterMode.pttLocked, false, `R50-P1-05 (${mode}): pttLocked MUST settle false`)
      }
    }

    // R51-P1-04 & R51-P1-05: Mocked-clock verification of exact suspension sequences:
    // (a) R51-P1-04: 0ms down -> 10ms reset -> 20ms physical up -> 250ms restore -> 400ms 2nd down
    //     -> 430ms 2nd up: MUST preserve original release timestamp 20ms (380ms apart > 300ms
    //     double-tap window), NEVER enter `locked`, and open 0 speech instances!
    // (b) R51-P1-05: 0/20ms first tap -> 40ms reset -> 80/100ms 2nd tap during suspension ->
    //     140ms first-gesture restore -> 210ms Escape: MUST reconcile conservatively so sidepanel
    //     NEVER stays `locked` without page Escape handling!
    for (const seq of ["r51_keyup_ts", "r51_second_tap_suspended"] as const) {
      let fakeNow = 0
      const FakeDate: any = { now: () => fakeNow }
      let nextTid = 1
      const timers = new Map<number, { fireAt: number; fn: () => void }>()
      const fakeSetTimeout = (fn: () => void, ms = 0) => {
        const id = nextTid++
        timers.set(id, { fireAt: fakeNow + Math.max(0, ms), fn })
        return id
      }
      const fakeClearTimeout = (id: number) => {
        timers.delete(id)
      }
      const advanceClock = (toMs: number) => {
        fakeNow = toMs
        for (const [id, t] of [...timers.entries()]) {
          if (t.fireAt <= fakeNow) {
            timers.delete(id)
            t.fn()
          }
        }
      }

      const bgFile = path.resolve(process.cwd(), "src/background/index.ts")
      const bgSrc = fs.readFileSync(bgFile, "utf8")
      const bgSource = ts.createSourceFile(bgFile, bgSrc, ts.ScriptTarget.ES2022, true)
      const handlerNode = bgSource.statements.find(
        (n) => ts.isFunctionDeclaration(n) && n.name?.text === "handleRuntimeMessage",
      )
      const stripNode = bgSource.statements.find(
        (n) => ts.isFunctionDeclaration(n) && n.name?.text === "stripUrlFragment",
      )
      const bgJs = ts.transpileModule(
        `const pagePttTargets = new Map(); const activePagePttByTab = new Map(); const claimedPagePttGestures = new Map(); const usedPagePttSessions = new Set();\n${stripNode!.getText(bgSource)}\n${handlerNode!.getText(bgSource)}\nreturn handleRuntimeMessage`,
        { compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.CommonJS } },
      ).outputText

      const uiClk = harness(undefined, true)
      const stClk = makeState(`thread-${seq}`, {
        dictationHotkeyEnabled: true,
        dictationHotkeyChord: "Control+Shift+Space",
        voiceModel: { sttEngine: "browser" },
      })
      const idleTxt = { current: "" }
      uiClk.renderComposerAs("workspace", stClk, { textRef: { current: "" }, setText() {}, threadBusy: true })
      uiClk.renderComposerAs("sidepanel", stClk, { textRef: idleTxt, setText() {}, threadBusy: false })
      await settle()

      const contentMsgListeners: Array<(msg: any, sender: any, sendResponse: any) => any> = []
      const emittedChords: any[] = []
      let resetsReceivedOnPage = 0
      let restoresReceivedOnPage = 0
      const bgRouter = new Function("chrome", bgJs)({
        runtime: {
          id: "ext-r51",
          sendMessage: (msg: any) => { uiClk.emit(msg) },
        },
        tabs: {
          sendMessage: (_tabId: number, msg: any) => {
            if (msg?.type === "voice.ptt.reset") resetsReceivedOnPage += 1
            if (msg?.type === "voice.ptt.restore") restoresReceivedOnPage += 1
            for (const l of contentMsgListeners) l(msg, {}, () => {})
            return Promise.resolve({ ok: true })
          },
        },
      })
      const contentFile = path.resolve(process.cwd(), "src/contents/voice-ptt.ts")
      const contentJs = ts.transpileModule(fs.readFileSync(contentFile, "utf8"), {
        compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.CommonJS },
      }).outputText
      const winHandlers = new Map<string, Set<(ev: any) => void>>()
      const fakeTextarea = { tagName: "TEXTAREA", isContentEditable: false }
      const contentMods = new Map<string, any>()
      const loadContentDep = (id: string) => {
        const target = path.resolve(path.dirname(contentFile), id)
        const actual = [target + ".ts", target + ".tsx"].find((f) => fs.existsSync(f))!
        if (contentMods.has(actual)) return contentMods.get(actual)
        const mod = { exports: {} as any }
        contentMods.set(actual, mod.exports)
        const code = ts.transpileModule(fs.readFileSync(actual, "utf8"), {
          compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.CommonJS },
        }).outputText
        vm.runInNewContext(code, { exports: mod.exports, module: mod, require: loadContentDep })
        contentMods.set(actual, mod.exports)
        return mod.exports
      }
      vm.runInNewContext(contentJs, {
        exports: {},
        module: { exports: {} },
        require: loadContentDep,
        setTimeout: fakeSetTimeout,
        clearTimeout: fakeClearTimeout,
        Date: FakeDate,
        Math,
        window: {
          location: { href: `https://${seq}.example/edit` },
          addEventListener: (t: string, fn: (ev: any) => void) => {
            if (!winHandlers.has(t)) winHandlers.set(t, new Set())
            winHandlers.get(t)!.add(fn)
          },
        },
        document: {
          activeElement: fakeTextarea,
          hidden: false,
          hasFocus: () => true,
          addEventListener: () => {},
        },
        chrome: {
          storage: {
            local: { get: (_k: any, cb: any) => cb({ dictationHotkeyEnabled: true, dictationHotkeyChord: "Control+Shift+Space" }) },
            onChanged: { addListener: () => {} },
          },
          runtime: {
            onMessage: { addListener: (fn: any) => { contentMsgListeners.push(fn) } },
            sendMessage: (msg: any, cb?: any) => {
              emittedChords.push(msg)
              bgRouter(msg, cb ?? (() => {}), { tab: { id: 113, url: `https://${seq}.example/edit` }, frameId: 0 })
            },
          },
        },
      })
      const fireChord = (type: "keydown" | "keyup", keyOverride?: string) => {
        const ev = {
          key: keyOverride ?? " ",
          code: keyOverride === "Escape" ? "Escape" : "Space",
          ctrlKey: keyOverride === "Escape" ? false : true,
          shiftKey: keyOverride === "Escape" ? false : true,
          altKey: false,
          metaKey: false,
          repeat: false,
          preventDefault() {},
          stopPropagation() {},
        }
        winHandlers.get(type)?.forEach((fn) => fn(ev))
      }

      if (seq === "r51_keyup_ts") {
        // 0ms: First down
        advanceClock(0)
        fireChord("keydown")
        const g1Resets = uiClk.sent.filter((m: any) => m?.type === "voice.ptt.page_reset")
        const g1Accepts = uiClk.sent.filter((m: any) => m?.type === "voice.ptt.page_accept")
        // 10ms: Busy-view reset -> FLUSH microtask so `voice.ptt.reset` ACTUALLY delivers
        // and suspends `voice-ptt.ts` BEFORE physical keyup@20 (`R52-P1-08`)!
        advanceClock(10)
        for (const m of g1Resets) {
          bgRouter(m, () => {}, { id: "ext-r51", url: "chrome-extension://ext-r51/workspace.html" })
        }
        await Promise.resolve()
        await Promise.resolve()
        assert.ok(resetsReceivedOnPage >= 1, "R52-P1-08: voice.ptt.reset MUST actually be delivered before keyup")
        // 20ms: Physical release while suspended -> MUST NOT emit premature `up` yet!
        advanceClock(20)
        fireChord("keyup")
        assert.equal(
          emittedChords.filter((m) => m?.type === "voice.ptt.page_chord" && m.kind === "up").length,
          0,
          "R52-P1-08: keyup during active suspension MUST be captured in suspendedPagePtt (0 premature up)",
        )
        // 250ms: Idle-view restore MUST replay `up` with `eventAt === 20`, NOT `250`!
        advanceClock(250)
        for (const m of g1Accepts) {
          bgRouter(m, () => {}, { id: "ext-r51", url: "chrome-extension://ext-r51/sidepanel.html" })
        }
        assert.ok(restoresReceivedOnPage >= 1, "R52-P1-08: voice.ptt.restore MUST actually be delivered")
        const restoredUp = emittedChords.find((m) => m?.type === "voice.ptt.page_chord" && m.kind === "up")
        assert.ok(restoredUp, "R51-P1-04: restore MUST emit deferred up event")
        assert.equal(restoredUp.eventAt, 20, "R51-P1-04: restored up MUST preserve original 20ms physical timestamp")
        // 400ms / 430ms: Second tap 380ms after physical release (> 300ms double-tap window!)
        advanceClock(400)
        fireChord("keydown")
        advanceClock(430)
        fireChord("keyup")
        for (const m of uiClk.sent.filter((x: any) => x?.type === "voice.ptt.claim_gesture")) {
          bgRouter(m, () => {}, { id: "ext-r51", url: "chrome-extension://ext-r51/sidepanel.html" })
        }
        await settle()
        const sideAfterTs = uiClk.renderComposerAs("sidepanel", stClk, { textRef: idleTxt, setText() {}, threadBusy: false })
        assert.equal(sideAfterTs.pttLocked, false, "R51-P1-04: 380ms-separated taps MUST NOT enter locked")
        assert.equal(uiClk.speechInstances.length, 0, "R51-P1-04: 380ms-separated taps MUST NOT start recording")
      } else {
        // 0/20ms: First down/up
        advanceClock(0)
        fireChord("keydown")
        advanceClock(20)
        fireChord("keyup")
        const g1Resets = uiClk.sent.filter((m: any) => m?.type === "voice.ptt.page_reset")
        const g1Accepts = uiClk.sent.filter((m: any) => m?.type === "voice.ptt.page_accept")
        // 40ms: Busy-view reset -> FLUSH microtask so `voice.ptt.reset` actually suspends page (`R52-P1-08`)!
        advanceClock(40)
        for (const m of g1Resets) {
          bgRouter(m, () => {}, { id: "ext-r51", url: "chrome-extension://ext-r51/workspace.html" })
        }
        await Promise.resolve()
        await Promise.resolve()
        assert.ok(resetsReceivedOnPage >= 1, "R52-P1-08: voice.ptt.reset MUST actually be delivered before 2nd tap")
        // 80/100ms: Second down/up arrives BETWEEN reset and restore -> MUST emit conservative blur first!
        advanceClock(80)
        fireChord("keydown")
        assert.ok(
          emittedChords.some((m) => m?.type === "voice.ptt.page_chord" && m.kind === "blur"),
          "R52-P1-08: second tap during suspension MUST emit conservative blur before new down",
        )
        advanceClock(100)
        fireChord("keyup")
        // 140ms: Late first-gesture restore arrives
        advanceClock(140)
        for (const m of g1Accepts) {
          bgRouter(m, () => {}, { id: "ext-r51", url: "chrome-extension://ext-r51/sidepanel.html" })
        }
        for (const m of uiClk.sent.filter((x: any) => x?.type === "voice.ptt.claim_gesture")) {
          bgRouter(m, () => {}, { id: "ext-r51", url: "chrome-extension://ext-r51/sidepanel.html" })
        }
        await settle()
        // 210ms: Escape pressed on page
        advanceClock(210)
        fireChord("keydown", "Escape")
        await settle()
        const sideAfterSeq = uiClk.renderComposerAs("sidepanel", stClk, { textRef: idleTxt, setText() {}, threadBusy: false })
        assert.equal(
          sideAfterSeq.pttLocked,
          false,
          "R51-P1-05: second tap between reset and restore MUST NOT leave sidepanel stuck in locked",
        )
        assert.equal(
          uiClk.speechInstances.filter((s) => !s.stopped).length,
          0,
          "R51-P1-05: 0 active recordings may survive after Escape",
        )
      }
    }

    // R52-P1-06 & R52-P1-07:
    // (a) R52-P1-06: Delayed reset fails gesture matching -> 3rd tap puts page `idle` while
    //     panel enters `locked` -> Escape on page MUST STILL forward settlement and stop recording!
    // (b) R52-P1-07: Document `pagehide` departure while suspended (after busy reset, before
    //     idle accept/claim) MUST invalidate gesture tokens, reject late claim, and leave 0 recordings!
    for (const seq52 of ["r52_delayed_reset_escape", "r52_suspended_pagehide"] as const) {
      let fakeNow = 0
      const FakeDate: any = { now: () => fakeNow }
      let nextTid = 1
      const timers = new Map<number, { fireAt: number; fn: () => void }>()
      const fakeSetTimeout = (fn: () => void, ms = 0) => {
        const id = nextTid++
        timers.set(id, { fireAt: fakeNow + Math.max(0, ms), fn })
        return id
      }
      const fakeClearTimeout = (id: number) => {
        timers.delete(id)
      }
      const advanceClock = (toMs: number) => {
        fakeNow = toMs
        for (const [id, t] of [...timers.entries()]) {
          if (t.fireAt <= fakeNow) {
            timers.delete(id)
            t.fn()
          }
        }
      }

      const bgFile = path.resolve(process.cwd(), "src/background/index.ts")
      const bgSrc = fs.readFileSync(bgFile, "utf8")
      const bgSource = ts.createSourceFile(bgFile, bgSrc, ts.ScriptTarget.ES2022, true)
      const handlerNode = bgSource.statements.find(
        (n) => ts.isFunctionDeclaration(n) && n.name?.text === "handleRuntimeMessage",
      )
      const stripNode = bgSource.statements.find(
        (n) => ts.isFunctionDeclaration(n) && n.name?.text === "stripUrlFragment",
      )
      const bgJs = ts.transpileModule(
        `const pagePttTargets = new Map(); const activePagePttByTab = new Map(); const claimedPagePttGestures = new Map(); const usedPagePttSessions = new Set();\n${stripNode!.getText(bgSource)}\n${handlerNode!.getText(bgSource)}\nreturn handleRuntimeMessage`,
        { compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.CommonJS } },
      ).outputText

      let bgRouter!: (msg: any, cb: any, sender: any) => any
      const ui52 = harness(undefined, true, {
        acceptReply: (msg: any) => {
          if (seq52 !== "r52_delayed_reset_escape") return { ok: true }
          let out: any = { ok: true }
          bgRouter(msg, (r: any) => { out = r }, { id: "ext-r52", url: "chrome-extension://ext-r52/sidepanel.html" })
          return out
        },
      })
      const st52 = makeState(`thread-${seq52}`, {
        dictationHotkeyEnabled: true,
        dictationHotkeyChord: "Control+Shift+Space",
        voiceModel: { sttEngine: "browser" },
      })
      const txt52 = { current: "" }
      if (seq52 === "r52_delayed_reset_escape") {
        // Single view: starts busy, becomes idle at 60ms
        ui52.renderComposerAs("sidepanel", st52, { textRef: txt52, setText() {}, threadBusy: true })
      } else {
        ui52.renderComposerAs("workspace", st52, { textRef: { current: "" }, setText() {}, threadBusy: true })
        ui52.renderComposerAs("sidepanel", st52, { textRef: txt52, setText() {}, threadBusy: false })
      }
      await settle()

      const contentMsgListeners: Array<(msg: any, sender: any, sendResponse: any) => any> = []
      bgRouter = new Function("chrome", bgJs)({
        runtime: {
          id: "ext-r52",
          sendMessage: (msg: any) => { ui52.emit(msg) },
        },
        tabs: {
          sendMessage: (_tabId: number, msg: any) => {
            for (const l of contentMsgListeners) l(msg, {}, () => {})
            return Promise.resolve({ ok: true })
          },
        },
      })
      const contentFile = path.resolve(process.cwd(), "src/contents/voice-ptt.ts")
      const contentJs = ts.transpileModule(fs.readFileSync(contentFile, "utf8"), {
        compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.CommonJS },
      }).outputText
      const winHandlers = new Map<string, Set<(ev: any) => void>>()
      const fakeTextarea = { tagName: "TEXTAREA", isContentEditable: false }
      const contentMods = new Map<string, any>()
      const loadContentDep = (id: string) => {
        const target = path.resolve(path.dirname(contentFile), id)
        const actual = [target + ".ts", target + ".tsx"].find((f) => fs.existsSync(f))!
        if (contentMods.has(actual)) return contentMods.get(actual)
        const mod = { exports: {} as any }
        contentMods.set(actual, mod.exports)
        const code = ts.transpileModule(fs.readFileSync(actual, "utf8"), {
          compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.CommonJS },
        }).outputText
        vm.runInNewContext(code, { exports: mod.exports, module: mod, require: loadContentDep })
        contentMods.set(actual, mod.exports)
        return mod.exports
      }
      vm.runInNewContext(contentJs, {
        exports: {},
        module: { exports: {} },
        require: loadContentDep,
        setTimeout: fakeSetTimeout,
        clearTimeout: fakeClearTimeout,
        Date: FakeDate,
        Math,
        window: {
          location: { href: `https://${seq52}.example/edit` },
          addEventListener: (t: string, fn: (ev: any) => void) => {
            if (!winHandlers.has(t)) winHandlers.set(t, new Set())
            winHandlers.get(t)!.add(fn)
          },
        },
        document: {
          activeElement: fakeTextarea,
          hidden: false,
          hasFocus: () => true,
          addEventListener: () => {},
        },
        chrome: {
          storage: {
            local: { get: (_k: any, cb: any) => cb({ dictationHotkeyEnabled: true, dictationHotkeyChord: "Control+Shift+Space" }) },
            onChanged: { addListener: () => {} },
          },
          runtime: {
            onMessage: { addListener: (fn: any) => { contentMsgListeners.push(fn) } },
            sendMessage: (msg: any, cb?: any) => {
              bgRouter(msg, cb ?? (() => {}), { tab: { id: 114, url: `https://${seq52}.example/edit` }, frameId: 0 })
            },
          },
        },
      })
      const fireChord = (type: "keydown" | "keyup", keyOverride?: string) => {
        const ev = {
          key: keyOverride ?? " ",
          code: keyOverride === "Escape" ? "Escape" : "Space",
          ctrlKey: keyOverride === "Escape" ? false : true,
          shiftKey: keyOverride === "Escape" ? false : true,
          altKey: false,
          metaKey: false,
          repeat: false,
          preventDefault() {},
          stopPropagation() {},
        }
        winHandlers.get(type)?.forEach((fn) => fn(ev))
      }

      if (seq52 === "r52_delayed_reset_escape") {
        // 1. 0/20ms: Tap 1 while panel busy -> rejected, reset queued
        advanceClock(0)
        fireChord("keydown")
        advanceClock(20)
        fireChord("keyup")
        const delayedResets = ui52.sent.filter((m: any) => m?.type === "voice.ptt.page_reset")
        // Panel becomes idle at 60ms
        ui52.renderComposerAs("sidepanel", st52, { textRef: txt52, setText() {}, threadBusy: false })
        await settle()
        // 2. 80/100ms: Tap 2 accepted by idle panel (panel -> await_double; page -> locked)
        advanceClock(80)
        fireChord("keydown")
        advanceClock(100)
        fireChord("keyup")
        // 3. 140ms: Delayed Tap-1 reset arrives and fails gesture matching
        advanceClock(140)
        for (const m of delayedResets) {
          bgRouter(m, () => {}, { id: "ext-r52", url: "chrome-extension://ext-r52/sidepanel.html" })
        }
        await Promise.resolve()
        await Promise.resolve()
        // 4. 180/200ms: Tap 3 -> page exits lock to `idle`, panel enters `locked`!
        advanceClock(180)
        fireChord("keydown")
        advanceClock(200)
        fireChord("keyup")
        for (const m of ui52.sent.filter((x: any) => x?.type === "voice.ptt.claim_gesture")) {
          bgRouter(m, () => {}, { id: "ext-r52", url: "chrome-extension://ext-r52/sidepanel.html" })
        }
        await settle()
        assert.equal(ui52.speechInstances.length, 1, "R52-P1-06: panel entered locked recording on tap 3")
        ui52.speechInstances[0].onstart?.()
        // 5. 210ms: Escape on page MUST STILL forward settlement even though page reducer is idle!
        advanceClock(210)
        fireChord("keydown", "Escape")
        await settle()
        const afterEsc = ui52.renderComposerAs("sidepanel", st52, { textRef: txt52, setText() {}, threadBusy: false })
        assert.equal(ui52.speechInstances[0].stopped, true, "R52-P1-06: Escape MUST stop locked recording after delayed reset")
        assert.equal(afterEsc.pttLocked, false, "R52-P1-06: pttLocked MUST settle false after Escape")
      } else {
        // R52-P1-07: Double-tap -> busy reset suspends page -> pagehide departure -> late accept/claim MUST fail!
        advanceClock(0)
        fireChord("keydown")
        advanceClock(20)
        fireChord("keyup")
        advanceClock(50)
        fireChord("keydown")
        advanceClock(70)
        fireChord("keyup")
        const depResets = ui52.sent.filter((m: any) => m?.type === "voice.ptt.page_reset")
        const depAccepts = ui52.sent.filter((m: any) => m?.type === "voice.ptt.page_accept")
        const depClaims = ui52.sent.filter((m: any) => m?.type === "voice.ptt.claim_gesture")
        advanceClock(90)
        for (const m of depResets) {
          bgRouter(m, () => {}, { id: "ext-r52", url: "chrome-extension://ext-r52/workspace.html" })
        }
        await Promise.resolve()
        await Promise.resolve()
        // Originating page unloads while suspended!
        advanceClock(110)
        winHandlers.get("pagehide")?.forEach((fn) => fn({}))
        // Now idle view's late accept + claim arrive AFTER document departed!
        advanceClock(130)
        const claimReplies: any[] = []
        for (const m of depAccepts) {
          bgRouter(m, () => {}, { id: "ext-r52", url: "chrome-extension://ext-r52/sidepanel.html" })
        }
        for (const m of depClaims) {
          bgRouter(m, (rep: any) => claimReplies.push(rep), { id: "ext-r52", url: "chrome-extension://ext-r52/sidepanel.html" })
        }
        await settle()
        assert.ok(
          claimReplies.every((r) => r?.claimed === false),
          "R52-P1-07: late claim for departed suspended document MUST be rejected",
        )
        const afterDep = ui52.renderComposerAs("sidepanel", st52, { textRef: txt52, setText() {}, threadBusy: false })
        assert.equal(afterDep.pttLocked, false, "R52-P1-07: departed suspended page MUST NOT leave panel locked")
        assert.equal(
          ui52.speechInstances.filter((s) => !s.stopped).length,
          0,
          "R52-P1-07: departed suspended page MUST leave 0 active recordings",
        )
      }
    }
  }

  // R53-P1-05: Stale `page_accept(g1)` after dual busy-view resets MUST NOT restore active
  // routing or defeat Escape before delayed `page_accept(g2)` + REAL deferred `claim_gesture(g2)`!
  {
    const prevNow = Date.now
    let now = 2_000_000
    Date.now = () => now
    const advanceClock = (ms: number) => { now += ms }
    try {
      const bgFile = path.resolve(process.cwd(), "src/background/index.ts")
      const bgSrc = fs.readFileSync(bgFile, "utf8")
      const bgSource = ts.createSourceFile(bgFile, bgSrc, ts.ScriptTarget.ES2022, true)
      const handlerNode = bgSource.statements.find(
        (n) => ts.isFunctionDeclaration(n) && n.name?.text === "handleRuntimeMessage",
      )
      const stripNode = bgSource.statements.find(
        (n) => ts.isFunctionDeclaration(n) && n.name?.text === "stripUrlFragment",
      )
      const bgJs = ts.transpileModule(
        `const pagePttTargets = new Map(); const activePagePttByTab = new Map(); const claimedPagePttGestures = new Map(); const usedPagePttSessions = new Set();\n${stripNode!.getText(bgSource)}\n${handlerNode!.getText(bgSource)}\nreturn handleRuntimeMessage`,
        { compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.CommonJS } },
      ).outputText

      // Defer EVERY `voice.ptt.claim_gesture` reply until we explicitly route it through `bgRouter`!
      const deferredClaims: Array<{ msg: any; resolve: (res: any) => void }> = []
      const ui53 = harness(undefined, true, {
        claimReply: (msg: any) =>
          new Promise((resolve) => {
            deferredClaims.push({ msg, resolve })
          }),
      })
      const st53 = makeState("thread-r53-stale-accept", {
        dictationHotkeyEnabled: true,
        dictationHotkeyChord: "Control+Shift+Space",
        voiceModel: { sttEngine: "browser" },
      })
      const txt53 = { current: "" }
      ui53.renderComposerAs("workspace", st53, { textRef: { current: "" }, setText() {}, threadBusy: true })
      ui53.renderComposerAs("sidepanel", st53, { textRef: txt53, setText() {}, threadBusy: false })
      await settle()

      const contentMsgListeners: Array<(msg: any, sender: any, sendResponse: any) => any> = []
      const forwardedToViews: any[] = []
      const bgRouter = new Function("chrome", bgJs)({
        runtime: {
          id: "ext-r53",
          sendMessage: (msg: any) => {
            forwardedToViews.push(msg)
            ui53.emit(msg)
          },
        },
        tabs: {
          sendMessage: (_tabId: number, msg: any) => {
            for (const l of contentMsgListeners) l(msg, {}, () => {})
            return Promise.resolve({ ok: true })
          },
        },
      })
      const contentFile = path.resolve(process.cwd(), "src/contents/voice-ptt.ts")
      const contentJs = ts.transpileModule(fs.readFileSync(contentFile, "utf8"), {
        compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.CommonJS },
      }).outputText
      const winHandlers = new Map<string, Array<(ev: any) => void>>()
      const docHandlers = new Map<string, Array<(ev: any) => void>>()
      const fakeInput = {
        tagName: "TEXTAREA",
        isContentEditable: false,
        disabled: false,
        readOnly: false,
        value: "",
        selectionStart: 0,
        selectionEnd: 0,
        dispatchEvent() {},
      }
      const sentFromPage: any[] = []
      const contentMods53 = new Map<string, any>()
      const loadContentDep53 = (id: string) => {
        const target = path.resolve(path.dirname(contentFile), id)
        const actual = [target + ".ts", target + ".tsx"].find((f) => fs.existsSync(f))!
        if (contentMods53.has(actual)) return contentMods53.get(actual)
        const mod = { exports: {} as any }
        contentMods53.set(actual, mod.exports)
        const code = ts.transpileModule(fs.readFileSync(actual, "utf8"), {
          compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.CommonJS },
        }).outputText
        vm.runInNewContext(code, { exports: mod.exports, module: mod, require: loadContentDep53 })
        contentMods53.set(actual, mod.exports)
        return mod.exports
      }
      vm.runInNewContext(contentJs, {
        exports: {},
        module: { exports: {} },
        require: loadContentDep53,
        Date,
        Math,
        setTimeout: (fn: () => void) => { void fn; return 1 },
        clearTimeout: () => {},
        window: {
          location: { href: "https://example.org/r53" },
          addEventListener: (ev: string, fn: (e: any) => void) => {
            const list = winHandlers.get(ev) ?? []
            list.push(fn)
            winHandlers.set(ev, list)
          },
          getSelection: () => null,
        },
        document: {
          activeElement: fakeInput,
          hidden: false,
          hasFocus: () => true,
          addEventListener: (ev: string, fn: (e: any) => void) => {
            const list = docHandlers.get(ev) ?? []
            list.push(fn)
            docHandlers.set(ev, list)
          },
        },
        chrome: {
          runtime: {
            onMessage: { addListener: (fn: any) => contentMsgListeners.push(fn) },
            sendMessage: (msg: any, cb?: any) => {
              sentFromPage.push(msg)
              bgRouter(msg, cb ?? (() => {}), { tab: { id: 81, url: "https://example.org/r53" }, frameId: 0 })
            },
          },
          storage: {
            local: {
              get: (_keys: any, cb: any) =>
                cb({ dictationHotkeyEnabled: true, dictationHotkeyChord: "Control+Shift+Space" }),
            },
            onChanged: { addListener() {} },
          },
        },
      })
      const fireChord = (evType: "keydown" | "keyup", key = " ") => {
        const ev = {
          key,
          code: key === "Escape" ? "Escape" : "Space",
          ctrlKey: key !== "Escape",
          shiftKey: key !== "Escape",
          altKey: false,
          metaKey: false,
          repeat: false,
          preventDefault() {},
          stopPropagation() {},
        }
        winHandlers.get(evType)?.forEach((fn) => fn(ev))
      }

      // Step 1: Dual-view double-tap (`g1`, `g2`) -> both busy resets queued, claim_gesture deferred!
      fireChord("keydown")
      advanceClock(20)
      fireChord("keyup")
      advanceClock(50)
      fireChord("keydown")
      advanceClock(70)
      fireChord("keyup")

      const allResets = ui53.sent.filter((m: any) => m?.type === "voice.ptt.page_reset")
      const allAccepts = ui53.sent.filter((m: any) => m?.type === "voice.ptt.page_accept")
      assert.ok(allResets.length >= 2, "R53-P1-05: busy workspace must emit resets for g1 and g2")
      assert.ok(allAccepts.length >= 2, "R53-P1-05: idle sidepanel must emit accepts for g1 and g2")
      assert.ok(deferredClaims.length >= 1, "R53-P1-05: idle sidepanel must have a real deferred claim in flight")
      // No speech recording may have started while claim_gesture is still deferred
      assert.equal(ui53.speechInstances.length, 0, "R53-P1-05: recording must wait for real deferred claim reply")

      // Step 2: Deliver and flush BOTH busy-view resets -> suspends `g2` and clears `activePagePttByTab`
      advanceClock(90)
      for (const r of allResets) {
        bgRouter(r, () => {}, { id: "ext-r53", url: "chrome-extension://ext-r53/workspace.html" })
      }
      await Promise.resolve()
      await Promise.resolve()

      // Step 3: Deliver ONLY delayed `page_accept(g1)` -> MUST be rejected as stale!
      advanceClock(100)
      const acceptG1Reply: any[] = []
      bgRouter(allAccepts[0], (rep: any) => acceptG1Reply.push(rep), {
        id: "ext-r53",
        url: "chrome-extension://ext-r53/sidepanel.html",
      })
      assert.equal(
        acceptG1Reply[0]?.ok,
        false,
        "R53-P1-05: stale page_accept(g1) MUST be rejected and MUST NOT restore activePagePttByTab",
      )
      assert.equal(acceptG1Reply[0]?.error, "stale_page_gesture")

      // Step 4: Press Escape BEFORE delivering `page_accept(g2)` and resolving deferred `claim_gesture(g2)`
      advanceClock(110)
      fireChord("keydown", "Escape")
      const escBlurFrame = forwardedToViews.find(
        (m: any) => m?.type === "voice.ptt.from_page" && m?.kind === "blur",
      )
      assert.ok(escBlurFrame, "R53-P1-05: Escape must broadcast blur")
      assert.equal(
        escBlurFrame.targetToken,
        allAccepts[allAccepts.length - 1].targetToken,
        "R53-P1-05: Escape blur MUST target g2's token (NOT stale g1)",
      )

      // Step 5: Deliver delayed `page_accept(g2)` AND resolve ALL deferred claims through real `bgRouter`!
      advanceClock(120)
      const acceptG2Reply: any[] = []
      bgRouter(allAccepts[allAccepts.length - 1], (rep: any) => acceptG2Reply.push(rep), {
        id: "ext-r53",
        url: "chrome-extension://ext-r53/sidepanel.html",
      })
      assert.equal(acceptG2Reply[0]?.ok, false, "R53-P1-05: page_accept(g2) after Escape MUST be rejected")

      const claimReplies: any[] = []
      for (const pending of deferredClaims) {
        bgRouter(
          pending.msg,
          (rep: any) => {
            claimReplies.push(rep)
            pending.resolve(rep)
          },
          { id: "ext-r53", url: "chrome-extension://ext-r53/sidepanel.html" },
        )
      }
      await settle()

      assert.ok(
        claimReplies.length >= 1 && claimReplies.every((r) => r?.claimed === false),
        `R53-P1-05: deferred claim_gesture(g2) after Escape MUST return claimed:false, got ${JSON.stringify(claimReplies)}`,
      )
      const finalView = ui53.renderComposerAs("sidepanel", st53, {
        textRef: txt53,
        setText() {},
        threadBusy: false,
      })
      assert.equal(finalView.pttLocked, false, "R53-P1-05: pttLocked MUST be false after Escape")
      assert.equal(
        ui53.speechInstances.filter((s) => !s.stopped).length,
        0,
        "R53-P1-05: Escape MUST prevent recording from starting on delayed g2 claim",
      )
    } finally {
      Date.now = prevNow
    }
  }

  // R54-P1-06: `window.blur` while gesture `g2` is suspended MUST immediately broadcast
  // cancellation to background (WITHOUT waiting for `voice.ptt.restore`) so delayed
  // `page_accept(g2)` + deferred `claim_gesture(g2)` are rejected with 0 active recordings!
  {
    const prevNow = Date.now
    let now = 2_200_000
    Date.now = () => now
    const advanceClock = (ms: number) => { now += ms }
    try {
      const bgFile = path.resolve(process.cwd(), "src/background/index.ts")
      const bgSrc = fs.readFileSync(bgFile, "utf8")
      const bgSource = ts.createSourceFile(bgFile, bgSrc, ts.ScriptTarget.ES2022, true)
      const handlerNode = bgSource.statements.find(
        (n) => ts.isFunctionDeclaration(n) && n.name?.text === "handleRuntimeMessage",
      )
      const stripNode = bgSource.statements.find(
        (n) => ts.isFunctionDeclaration(n) && n.name?.text === "stripUrlFragment",
      )
      const bgJs = ts.transpileModule(
        `const pagePttTargets = new Map(); const activePagePttByTab = new Map(); const claimedPagePttGestures = new Map(); const usedPagePttSessions = new Set();\n${stripNode!.getText(bgSource)}\n${handlerNode!.getText(bgSource)}\nreturn handleRuntimeMessage`,
        { compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.CommonJS } },
      ).outputText

      const deferredClaims: Array<{ msg: any; resolve: (res: any) => void }> = []
      const ui54 = harness(undefined, true, {
        claimReply: (msg: any) =>
          new Promise((resolve) => {
            deferredClaims.push({ msg, resolve })
          }),
      })
      const st54 = makeState("thread-r54-suspended-blur", {
        dictationHotkeyEnabled: true,
        dictationHotkeyChord: "Control+Shift+Space",
        voiceModel: { sttEngine: "browser" },
      })
      const txt54 = { current: "" }
      ui54.renderComposerAs("workspace", st54, { textRef: { current: "" }, setText() {}, threadBusy: true })
      ui54.renderComposerAs("sidepanel", st54, { textRef: txt54, setText() {}, threadBusy: false })
      await settle()

      const contentMsgListeners: Array<(msg: any, sender: any, sendResponse: any) => any> = []
      const forwardedToViews: any[] = []
      const bgRouter = new Function("chrome", bgJs)({
        runtime: {
          id: "ext-r54",
          sendMessage: (msg: any) => {
            forwardedToViews.push(msg)
            ui54.emit(msg)
          },
        },
        tabs: {
          // Deliberately drop/delay `voice.ptt.restore` to prove cancellation does NOT depend on restore!
          sendMessage: (_tabId: number, msg: any) => {
            if (msg?.type !== "voice.ptt.restore") {
              for (const l of contentMsgListeners) l(msg, {}, () => {})
            }
            return Promise.resolve({ ok: true })
          },
        },
      })
      const contentFile = path.resolve(process.cwd(), "src/contents/voice-ptt.ts")
      const contentJs = ts.transpileModule(fs.readFileSync(contentFile, "utf8"), {
        compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.CommonJS },
      }).outputText
      const winHandlers = new Map<string, Array<(ev: any) => void>>()
      const docHandlers = new Map<string, Array<(ev: any) => void>>()
      const fakeInput = { tagName: "TEXTAREA", isContentEditable: false }
      const contentMods54 = new Map<string, any>()
      const loadContentDep54 = (id: string) => {
        const target = path.resolve(path.dirname(contentFile), id)
        const actual = [target + ".ts", target + ".tsx"].find((f) => fs.existsSync(f))!
        if (contentMods54.has(actual)) return contentMods54.get(actual)
        const mod = { exports: {} as any }
        contentMods54.set(actual, mod.exports)
        const code = ts.transpileModule(fs.readFileSync(actual, "utf8"), {
          compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.CommonJS },
        }).outputText
        vm.runInNewContext(code, { exports: mod.exports, module: mod, require: loadContentDep54 })
        contentMods54.set(actual, mod.exports)
        return mod.exports
      }
      vm.runInNewContext(contentJs, {
        exports: {},
        module: { exports: {} },
        require: loadContentDep54,
        Date,
        Math,
        setTimeout: (fn: () => void) => { void fn; return 1 },
        clearTimeout: () => {},
        window: {
          location: { href: "https://example.org/r54-blur" },
          addEventListener: (ev: string, fn: (e: any) => void) => {
            const list = winHandlers.get(ev) ?? []
            list.push(fn)
            winHandlers.set(ev, list)
          },
          getSelection: () => null,
        },
        document: {
          activeElement: fakeInput,
          hidden: false,
          hasFocus: () => true,
          addEventListener: (ev: string, fn: (e: any) => void) => {
            const list = docHandlers.get(ev) ?? []
            list.push(fn)
            docHandlers.set(ev, list)
          },
        },
        chrome: {
          runtime: {
            onMessage: { addListener: (fn: any) => contentMsgListeners.push(fn) },
            sendMessage: (msg: any, cb?: any) => {
              bgRouter(msg, cb ?? (() => {}), { tab: { id: 82, url: "https://example.org/r54-blur" }, frameId: 0 })
            },
          },
          storage: {
            local: {
              get: (_keys: any, cb: any) =>
                cb({ dictationHotkeyEnabled: true, dictationHotkeyChord: "Control+Shift+Space" }),
            },
            onChanged: { addListener() {} },
          },
        },
      })
      const fireChord = (evType: "keydown" | "keyup") => {
        const ev = {
          key: " ",
          code: "Space",
          ctrlKey: true,
          shiftKey: true,
          altKey: false,
          metaKey: false,
          repeat: false,
          preventDefault() {},
          stopPropagation() {},
        }
        winHandlers.get(evType)?.forEach((fn) => fn(ev))
      }

      fireChord("keydown")
      advanceClock(20)
      fireChord("keyup")
      advanceClock(50)
      fireChord("keydown")
      advanceClock(70)
      fireChord("keyup")
      const allResets = ui54.sent.filter((m: any) => m?.type === "voice.ptt.page_reset")
      const allAccepts = ui54.sent.filter((m: any) => m?.type === "voice.ptt.page_accept")
      advanceClock(90)
      for (const r of allResets) {
        bgRouter(r, () => {}, { id: "ext-r54", url: "chrome-extension://ext-r54/workspace.html" })
      }
      await Promise.resolve()
      await Promise.resolve()
      // Fire `window.blur` while `g2` is suspended and `voice.ptt.restore` is delayed/undelivered!
      advanceClock(100)
      winHandlers.get("blur")?.forEach((fn) => fn({}))
      assert.ok(
        forwardedToViews.some((m: any) => m?.type === "voice.ptt.from_page" && m?.kind === "blur"),
        "R54-P1-06: window.blur on suspended gesture MUST immediately broadcast blur",
      )
      const g2AcceptReplies: any[] = []
      bgRouter(allAccepts[allAccepts.length - 1], (rep: any) => g2AcceptReplies.push(rep), {
        id: "ext-r54",
        url: "chrome-extension://ext-r54/sidepanel.html",
      })
      assert.equal(g2AcceptReplies[0]?.ok, false, "R54-P1-06: delayed page_accept(g2) after blur MUST fail")
      const claimReplies: any[] = []
      for (const pending of deferredClaims) {
        bgRouter(
          pending.msg,
          (rep: any) => {
            claimReplies.push(rep)
            pending.resolve(rep)
          },
          { id: "ext-r54", url: "chrome-extension://ext-r54/sidepanel.html" },
        )
      }
      await settle()
      assert.ok(claimReplies.length >= 1 && claimReplies.every((r) => r?.claimed === false))
      assert.equal(ui54.speechInstances.filter((s) => !s.stopped).length, 0)
      const viewAfterBlur = ui54.renderComposerAs("sidepanel", st54, {
        textRef: txt54,
        setText() {},
        threadBusy: false,
      })
      assert.equal(viewAfterBlur.pttLocked, false)

      // R54-P1-07: Consuming the newest gesture `g2` via `voice.ptt.insert_text` MUST NOT
      // revive an older superseded gesture `g1` on the same tab!
      const bgRouter54b = new Function("chrome", "browserBridge", bgJs)(
        {
          runtime: { id: "ext-r54b", sendMessage: () => {} },
          tabs: {
            get: async (id: number) => ({ id, url: "https://example.org/r54-gen", active: true }),
            sendMessage: (_id: number, _msg: any, _opts: any, cb?: any) => {
              if (typeof cb === "function") cb({ ok: true })
              return Promise.resolve({ ok: true })
            },
          },
        },
        { insertBoundPageText: async () => ({ ok: true }) },
      )
      const pageSender = { tab: { id: 91, url: "https://example.org/r54-gen" }, frameId: 0 }
      const panelSender = { id: "ext-r54b", url: "chrome-extension://ext-r54b/sidepanel.html" }
      let g1Target: any
      let g2Target: any
      bgRouter54b(
        { type: "voice.ptt.page_chord", kind: "down", editable: true, pageDocId: "doc-91", pageUrl: "https://example.org/r54-gen", pageGestureId: "g-1" },
        (res: any) => { g1Target = res?.pageTarget },
        pageSender,
      )
      bgRouter54b(
        { type: "voice.ptt.page_chord", kind: "down", editable: true, pageDocId: "doc-91", pageUrl: "https://example.org/r54-gen", pageGestureId: "g-2" },
        (res: any) => { g2Target = res?.pageTarget },
        pageSender,
      )
      assert.ok(g1Target?.targetToken && g2Target?.targetToken)
      let r1: any
      bgRouter54b({ type: "voice.ptt.page_accept", targetToken: g1Target.targetToken }, (res: any) => { r1 = res }, panelSender)
      assert.equal(r1?.error, "stale_page_gesture")
      // Accept, claim, and consume g2 via insert_text (which deletes g2 from pagePttTargets)
      let r2Accept: any
      let r2Claim: any
      bgRouter54b({ type: "voice.ptt.page_accept", targetToken: g2Target.targetToken }, (res: any) => { r2Accept = res }, panelSender)
      bgRouter54b({ type: "voice.ptt.claim_gesture", targetToken: g2Target.targetToken, viewId: "v1" }, (res: any) => { r2Claim = res }, panelSender)
      assert.equal(r2Accept?.ok, true)
      assert.equal(r2Claim?.claimed, true)
      await new Promise<void>((resolve) => {
        bgRouter54b(
          { type: "voice.ptt.insert_text", text: "hello", sessionId: "sess-g2", pageTarget: g2Target },
          () => resolve(),
          panelSender,
        )
      })
      // Now replay delayed `page_accept(g1)` and `claim_gesture(g1)` AFTER g2 was deleted -> MUST STAY REJECTED!
      let r1AfterAccept: any
      let r1AfterClaim: any
      bgRouter54b({ type: "voice.ptt.page_accept", targetToken: g1Target.targetToken }, (res: any) => { r1AfterAccept = res }, panelSender)
      bgRouter54b({ type: "voice.ptt.claim_gesture", targetToken: g1Target.targetToken, viewId: "v1" }, (res: any) => { r1AfterClaim = res }, panelSender)
      assert.equal(r1AfterAccept?.ok, false, "R54-P1-07: consuming g2 MUST NOT revive superseded g1 page_accept")
      assert.equal(r1AfterAccept?.error, "stale_page_gesture")
      assert.equal(r1AfterClaim?.claimed, false, "R54-P1-07: consuming g2 MUST NOT revive superseded g1 claim_gesture")
      assert.equal(r1AfterClaim?.error, "stale_page_gesture")

      // R55-P1-06: Suspended `holding && armed` gesture released physically (`keyup`) while
      // `voice.ptt.restore` is withheld MUST immediately broadcast `blur` with its original
      // gesture identity so delayed `page_accept` / `claim_gesture` returns `gesture_cancelled`!
      {
        let clockR55 = 1_800_000_000_000
        Date.now = () => clockR55
        const scheduledTimers: Array<{ id: number; fn: () => void; at: number; cleared: boolean }> = []
        let nextTimerId = 1
        const contentMsgListeners55: Array<(msg: any, sender: any, sendResponse: any) => any> = []
        const deferredClaims55: Array<{ msg: any; resolve: (v: any) => void }> = []
        const ui55 = harness(undefined, true, {
          claimReply: (msg: any) =>
            new Promise((resolve) => {
              deferredClaims55.push({ msg, resolve })
            }),
        })
        const st55 = makeState("thread-r55-p106", {
          dictationHotkeyEnabled: true,
          dictationHotkeyChord: "Control+Shift+Space",
          voiceModel: { sttEngine: "browser" },
        })
        const txt55 = { current: "" }
        ui55.renderComposerAs("workspace", st55, { textRef: txt55, setText() {}, threadBusy: true })
        ui55.renderComposerAs("sidepanel", st55, { textRef: txt55, setText() {}, threadBusy: false })
        await settle()
        const forwarded55: any[] = []
        const bgRouter55 = new Function("chrome", bgJs)({
          runtime: {
            id: "ext-r55",
            sendMessage: (msg: any) => {
              forwarded55.push(msg)
              ui55.emit(msg)
            },
          },
          tabs: {
            // Withhold `voice.ptt.restore` to match exact R55-P1-06 reproduction!
            sendMessage: (_tabId: number, msg: any) => {
              if (msg?.type !== "voice.ptt.restore") {
                for (const l of contentMsgListeners55) l(msg, {}, () => {})
              }
              return Promise.resolve({ ok: true })
            },
          },
        })
        const winHandlers55 = new Map<string, Array<(ev: any) => void>>()
        const fakeInput55 = { tagName: "TEXTAREA", isContentEditable: false }
        vm.runInNewContext(contentJs, {
          exports: {},
          module: { exports: {} },
          require: loadContentDep54,
          Date,
          Math,
          setTimeout: (fn: () => void, ms = 0) => {
            const id = nextTimerId++
            scheduledTimers.push({ id, fn, at: clockR55 + ms, cleared: false })
            return id
          },
          clearTimeout: (id: number) => {
            const t = scheduledTimers.find((item) => item.id === id)
            if (t) t.cleared = true
          },
          window: {
            location: { href: "https://example.org/r55-hold-release" },
            addEventListener: (ev: string, fn: (e: any) => void) => {
              const list = winHandlers55.get(ev) ?? []
              list.push(fn)
              winHandlers55.set(ev, list)
            },
            getSelection: () => null,
          },
          document: {
            activeElement: fakeInput55,
            hidden: false,
            hasFocus: () => true,
            addEventListener: () => {},
          },
          chrome: {
            runtime: {
              onMessage: { addListener: (fn: any) => contentMsgListeners55.push(fn) },
              sendMessage: (msg: any, cb?: any) => {
                bgRouter55(msg, cb ?? (() => {}), { tab: { id: 83, url: "https://example.org/r55-hold-release" }, frameId: 0 })
              },
            },
            storage: {
              local: {
                get: (_keys: any, cb: any) =>
                  cb({ dictationHotkeyEnabled: true, dictationHotkeyChord: "Control+Shift+Space" }),
              },
              onChanged: { addListener() {} },
            },
          },
        })
        const fireChord55 = (evType: "keydown" | "keyup") => {
          const ev = {
            key: " ",
            code: "Space",
            ctrlKey: true,
            shiftKey: true,
            altKey: false,
            metaKey: false,
            repeat: false,
            preventDefault() {},
            stopPropagation() {},
          }
          winHandlers55.get(evType)?.forEach((fn) => fn(ev))
        }
        // 0 ms: Page chord down
        fireChord55("keydown")
        // 301 ms: Authoritative hold tick arms the gesture
        clockR55 += 301
        for (const t of scheduledTimers) {
          if (!t.cleared && t.at <= clockR55) {
            t.cleared = true
            t.fn()
          }
        }
        // 310 ms: Busy sibling reset suspends the armed hold
        clockR55 += 9
        const resets55 = ui55.sent.filter((m: any) => m?.type === "voice.ptt.page_reset")
        const accepts55 = ui55.sent.filter((m: any) => m?.type === "voice.ptt.page_accept")
        assert.ok(resets55.length >= 1 && accepts55.length >= 1)
        for (const r of resets55) {
          bgRouter55(r, () => {}, { id: "ext-r55", url: "chrome-extension://ext-r55/workspace.html" })
        }
        await Promise.resolve()
        await Promise.resolve()
        // 330 ms: User physically releases the chord while suspended (NO restore delivered!)
        clockR55 += 20
        fireChord55("keyup")
        assert.ok(
          forwarded55.some((m: any) => m?.type === "voice.ptt.from_page" && m?.kind === "blur"),
          "R55-P1-06: physical keyup on suspended armed hold MUST immediately emit blur",
        )
        // 350 ms: Deliver delayed page_accept and claim_gesture with restore withheld
        clockR55 += 20
        const accRep55: any[] = []
        bgRouter55(accepts55[accepts55.length - 1], (rep: any) => accRep55.push(rep), {
          id: "ext-r55",
          url: "chrome-extension://ext-r55/sidepanel.html",
        })
        assert.equal(accRep55[0]?.ok, false)
        assert.equal(accRep55[0]?.error, "gesture_cancelled")
        assert.ok(deferredClaims55.length >= 1, "R55-P1-06: sidepanel must have issued a deferred claim_gesture")
        const claimReps55: any[] = []
        for (const pending of deferredClaims55) {
          bgRouter55(
            pending.msg,
            (rep: any) => {
              claimReps55.push(rep)
              pending.resolve(rep)
            },
            { id: "ext-r55", url: "chrome-extension://ext-r55/sidepanel.html" },
          )
        }
        await settle()
        assert.ok(claimReps55.length >= 1)
        assert.ok(
          claimReps55.every((r) => r?.claimed === false && r?.error === "gesture_cancelled"),
          `R55-P1-06: delayed claim after suspended armed release MUST fail gesture_cancelled, got ${JSON.stringify(claimReps55)}`,
        )
        assert.equal(ui55.speechInstances.filter((s) => !s.stopped).length, 0)
      }

      // R55-P1-07: Two-document independent election regression:
      // Mount TWO independent `harness(...)` document contexts (separate `useComposerVoice.ts`
      // module caches + independent `claimedPageTokensInProcess`!), both electing via real
      // `background/index.ts` `handleRuntimeMessage` `voice.ptt.claim_gesture`!
      // Double-tap 0/40 & 100/140 (workspace wins locked claim, sidepanel loses & goes idle),
      // stop locked session at 1000/1040 via `stop_locked` (NO new `down` token minted!),
      // then start fresh hold at 1200..1700 -> ALL views + page end IDLE with 0 active recordings!
      {
        let clock57 = 1_800_100_000_000
        Date.now = () => clock57
        const timers57: Array<{ id: number; fn: () => void; at: number; cleared: boolean }> = []
        let nextTimer57 = 1
        const forwarded57: any[] = []
        const wsClaimLog: any[] = []
        const spClaimLog: any[] = []
        let bgRouter57!: any
        const routeClaim = (viewUrl: string, log: any[]) => (msg: any) =>
          new Promise((resolve) => {
            bgRouter57(
              msg,
              (rep: any) => {
                log.push(rep)
                resolve(rep)
              },
              { id: "ext-r55-p107", url: viewUrl },
            )
          })
        const uiWorkspace = harness(undefined, true, {
          claimReply: routeClaim("chrome-extension://ext-r55-p107/workspace.html", wsClaimLog),
        })
        const uiSidepanel = harness(undefined, true, {
          claimReply: routeClaim("chrome-extension://ext-r55-p107/sidepanel.html", spClaimLog),
        })
        bgRouter57 = new Function("chrome", bgJs)({
          runtime: {
            id: "ext-r55-p107",
            sendMessage: (msg: any) => {
              forwarded57.push(msg)
              // Deliver to workspace FIRST so workspace wins cross-document claim_gesture election
              uiWorkspace.emit(msg)
              uiSidepanel.emit(msg)
            },
          },
          tabs: { sendMessage: () => Promise.resolve({ ok: true }) },
        })
        const st57 = makeState("thread-r55-p107", {
          dictationHotkeyEnabled: true,
          dictationHotkeyChord: "Control+Shift+Space",
          voiceModel: { sttEngine: "browser" },
        })
        const txtW = { current: "" }
        const txtS = { current: "" }
        uiWorkspace.renderComposerAs("workspace", st57, {
          textRef: txtW,
          setText() {},
          threadBusy: false,
        })
        uiSidepanel.renderComposerAs("sidepanel", st57, {
          textRef: txtS,
          setText() {},
          threadBusy: false,
        })
        const winHandlers57 = new Map<string, Array<(ev: any) => void>>()
        const fakeInput57 = { tagName: "TEXTAREA", isContentEditable: false }
        vm.runInNewContext(contentJs, {
          exports: {},
          module: { exports: {} },
          require: loadContentDep54,
          Date,
          Math,
          setTimeout: (fn: () => void, ms = 0) => {
            const id = nextTimer57++
            timers57.push({ id, fn, at: clock57 + ms, cleared: false })
            return id
          },
          clearTimeout: (id: number) => {
            const t = timers57.find((item) => item.id === id)
            if (t) t.cleared = true
          },
          window: {
            location: { href: "https://example.org/r55-twoview" },
            addEventListener: (ev: string, fn: (e: any) => void) => {
              const list = winHandlers57.get(ev) ?? []
              list.push(fn)
              winHandlers57.set(ev, list)
            },
            getSelection: () => null,
          },
          document: {
            activeElement: fakeInput57,
            hidden: false,
            hasFocus: () => true,
            addEventListener: () => {},
          },
          chrome: {
            runtime: {
              onMessage: { addListener: () => {} },
              sendMessage: (msg: any, cb?: any) => {
                bgRouter57(msg, cb ?? (() => {}), {
                  tab: { id: 84, url: "https://example.org/r55-twoview" },
                  frameId: 0,
                })
              },
            },
            storage: {
              local: {
                get: (_keys: any, cb: any) =>
                  cb({ dictationHotkeyEnabled: true, dictationHotkeyChord: "Control+Shift+Space" }),
              },
              onChanged: { addListener() {} },
            },
          },
        })
        const fireChord57 = (evType: "keydown" | "keyup") => {
          const ev = {
            key: " ",
            code: "Space",
            ctrlKey: true,
            shiftKey: true,
            altKey: false,
            metaKey: false,
            repeat: false,
            preventDefault() {},
            stopPropagation() {},
          }
          winHandlers57.get(evType)?.forEach((fn) => fn(ev))
        }
        const flushPageTimers57 = () => {
          for (const t of timers57) {
            if (!t.cleared && t.at <= clock57) {
              t.cleared = true
              t.fn()
            }
          }
        }
        // Step 1: Double-tap 0/40 and 100/140 (workspace wins locked claim, sidepanel loses!)
        fireChord57("keydown")
        clock57 += 40
        fireChord57("keyup")
        clock57 += 60
        fireChord57("keydown")
        clock57 += 40
        fireChord57("keyup")
        await settle()
        assert.equal(wsClaimLog[0]?.claimed, true, "R55-P1-07: workspace must win real background election")
        assert.equal(spClaimLog[0]?.claimed, false, "R55-P1-07: independent sidepanel must lose real background election")
        const wsLocked = uiWorkspace.renderComposerAs("workspace", st57, {
          textRef: txtW,
          setText() {},
          threadBusy: false,
        })
        const spAfterLock = uiSidepanel.renderComposerAs("sidepanel", st57, {
          textRef: txtS,
          setText() {},
          threadBusy: false,
        })
        assert.equal(wsLocked.pttLocked, true, "R55-P1-07: workspace must own locked session")
        assert.equal(spAfterLock.pttLocked, false, "R55-P1-07: losing sidepanel must stay unlocked/idle")
        uiWorkspace.speechInstances.forEach((s) => s.onstart?.())
        const downCountBeforeStop = forwarded57.filter((m) => m?.kind === "down").length

        // Step 2: Stop locked session at 1000/1040 ms
        clock57 += 860 // t = 1000
        fireChord57("keydown")
        clock57 += 40 // t = 1040
        fireChord57("keyup")
        await settle()
        assert.equal(
          forwarded57.filter((m) => m?.kind === "down").length,
          downCountBeforeStop,
          "R55-P1-07: stopping a locked session MUST NOT mint or forward a new `down` token",
        )
        assert.ok(
          forwarded57.some((m) => m?.kind === "stop_locked"),
          "R55-P1-07: stopping a locked session MUST forward explicit `stop_locked` event",
        )
        const wsAfterStop = uiWorkspace.renderComposerAs("workspace", st57, {
          textRef: txtW,
          setText() {},
          threadBusy: false,
        })
        assert.equal(wsAfterStop.pttLocked, false, "R55-P1-07: workspace must exit locked on stop_locked")

        // Step 3: Start a fresh hold at 1200 ms, arm at 1501 ms, release at 1700 ms!
        clock57 += 160 // t = 1200 (160ms after 1040 — inside 300ms double-tap window if sidepanel had misread 1000/1040 as tap 1!)
        fireChord57("keydown")
        clock57 += 301 // t = 1501
        flushPageTimers57()
        await settle()
        uiWorkspace.speechInstances.forEach((s) => s.onstart?.())
        uiSidepanel.speechInstances.forEach((s) => s.onstart?.())
        clock57 += 199 // t = 1700
        fireChord57("keyup")
        await settle()
        const wsFinal = uiWorkspace.renderComposerAs("workspace", st57, {
          textRef: txtW,
          setText() {},
          threadBusy: false,
        })
        const spFinal = uiSidepanel.renderComposerAs("sidepanel", st57, {
          textRef: txtS,
          setText() {},
          threadBusy: false,
        })
        assert.equal(wsFinal.pttLocked, false, "R55-P1-07: workspace must end idle after fresh hold release")
        assert.equal(spFinal.pttLocked, false, "R55-P1-07: sidepanel MUST NOT become locked after fresh hold release")
        assert.equal(
          uiWorkspace.speechInstances.filter((s) => !s.stopped).length,
          0,
          "R55-P1-07: workspace must have 0 active recordings",
        )
        assert.equal(
          uiSidepanel.speechInstances.filter((s) => !s.stopped).length,
          0,
          "R55-P1-07: sidepanel must have 0 active recordings",
        )
      }

      // R56-P1-06, R56-P2-02 & R56-P2-03:
      // (a) R56-P1-06: Suspended locked stop on an editable field MUST emit ONLY `stop_locked`
      //     (ZERO second `down g-3` emitted on the same physical keydown!), leaving all views idle
      //     after the subsequent fresh hold!
      // (b) R56-P2-02: Second modifier keyup (Shift at 310ms) after an already-recorded short release
      //     (Space at 180ms) during suspension MUST NOT emit `blur` or lose the 180ms tap!
      // (c) R56-P2-03: Promoting an unaccepted locked stop to `"down"` MUST arm the page's 300ms hold timer!
      {
        let clock56 = 1_800_200_000_000
        Date.now = () => clock56
        const timers56: Array<{ id: number; fn: () => void; at: number; cleared: boolean }> = []
        let nextTimer56 = 1
        const contentMsg56: Array<(msg: any, sender: any, sendResponse: any) => any> = []
        const rawPageEvents56: any[] = []
        const forwarded56: any[] = []
        let bgRouter56!: any
        const uiWs56 = harness(undefined, true, {
          claimReply: (msg: any) =>
            new Promise((resolve) => {
              bgRouter56(msg, resolve, { id: "ext-r56", url: "chrome-extension://ext-r56/workspace.html" })
            }),
        })
        const uiBusy56 = harness(undefined, true)
        bgRouter56 = new Function("chrome", bgJs)({
          runtime: {
            id: "ext-r56",
            sendMessage: (msg: any) => {
              forwarded56.push(msg)
              uiWs56.emit(msg)
              uiBusy56.emit(msg)
            },
          },
          tabs: {
            sendMessage: (_tabId: number, msg: any) => {
              if (msg?.type !== "voice.ptt.restore") {
                for (const l of contentMsg56) l(msg, {}, () => {})
              }
              return Promise.resolve({ ok: true })
            },
          },
        })
        const st56 = makeState("thread-r56-p106", {
          dictationHotkeyEnabled: true,
          dictationHotkeyChord: "Control+Shift+Space",
          voiceModel: { sttEngine: "browser" },
        })
        const txtWs56 = { current: "" }
        const txtBusy56 = { current: "" }
        uiWs56.renderComposerAs("workspace", st56, { textRef: txtWs56, setText() {}, threadBusy: false })
        uiBusy56.renderComposerAs("sidepanel", st56, { textRef: txtBusy56, setText() {}, threadBusy: true })
        const winH56 = new Map<string, Array<(ev: any) => void>>()
        const fakeEl56 = { tagName: "TEXTAREA", isContentEditable: false }
        vm.runInNewContext(contentJs, {
          exports: {},
          module: { exports: {} },
          require: loadContentDep54,
          Date,
          Math,
          setTimeout: (fn: () => void, ms = 0) => {
            const id = nextTimer56++
            timers56.push({ id, fn, at: clock56 + ms, cleared: false })
            return id
          },
          clearTimeout: (id: number) => {
            const t = timers56.find((x) => x.id === id)
            if (t) t.cleared = true
          },
          window: {
            location: { href: "https://example.org/r56-susp-lock" },
            addEventListener: (ev: string, fn: (e: any) => void) => {
              const list = winH56.get(ev) ?? []
              list.push(fn)
              winH56.set(ev, list)
            },
            getSelection: () => null,
          },
          document: {
            activeElement: fakeEl56,
            hidden: false,
            hasFocus: () => true,
            addEventListener: () => {},
          },
          chrome: {
            runtime: {
              onMessage: { addListener: (fn: any) => contentMsg56.push(fn) },
              sendMessage: (msg: any, cb?: any) => {
                rawPageEvents56.push(msg)
                bgRouter56(msg, cb ?? (() => {}), { tab: { id: 85, url: "https://example.org/r56-susp-lock" }, frameId: 0 })
              },
            },
            storage: {
              local: {
                get: (_k: any, cb: any) =>
                  cb({ dictationHotkeyEnabled: true, dictationHotkeyChord: "Control+Shift+Space" }),
              },
              onChanged: { addListener() {} },
            },
          },
        })
        const fireKey56 = (evType: "keydown" | "keyup", overrides?: Record<string, unknown>) => {
          const ev = {
            key: " ",
            code: "Space",
            ctrlKey: true,
            shiftKey: true,
            altKey: false,
            metaKey: false,
            repeat: false,
            preventDefault() {},
            stopPropagation() {},
            ...(overrides || {}),
          }
          winH56.get(evType)?.forEach((fn) => fn(ev))
        }
        // 0/40ms tap 1, 100ms tap 2 -> workspace wins locked claim!
        fireKey56("keydown")
        clock56 += 40
        fireKey56("keyup")
        clock56 += 60
        fireKey56("keydown")
        await settle()
        uiWs56.speechInstances.forEach((s) => s.onstart?.())
        // 120ms: busy sibling reset suspends locked `g-2` on page (restore withheld!)
        clock56 += 20
        for (const l of contentMsg56) {
          l({ type: "voice.ptt.reset", docId: rawPageEvents56[0].pageDocId, gestureId: "g-2" }, {}, () => {})
        }
        const eventsBeforeStop = rawPageEvents56.length
        // 1000ms: stop suspended locked session on editable field!
        clock56 += 880
        fireKey56("keydown")
        const stopEmitted = rawPageEvents56.slice(eventsBeforeStop)
        assert.equal(stopEmitted.length, 1, "R56-P1-06: suspended locked stop MUST emit exactly 1 event")
        assert.equal(stopEmitted[0]?.kind, "stop_locked", "R56-P1-06: suspended locked stop MUST emit stop_locked (NEVER a 2nd down)")
        assert.equal(
          forwarded56.filter((m) => m?.kind === "down").length,
          2,
          "R56-P1-06: background MUST NOT mint a 3rd down token on owned suspended lock stop",
        )
        clock56 += 40
        fireKey56("keyup")
        await settle()
        // 1200..1700ms: fresh hold -> workspace ends idle (NOT locked!)
        clock56 += 160
        fireKey56("keydown")
        clock56 += 301
        for (const t of timers56) {
          if (!t.cleared && t.at <= clock56) {
            t.cleared = true
            t.fn()
          }
        }
        await settle()
        uiWs56.speechInstances.forEach((s) => s.onstart?.())
        clock56 += 199
        fireKey56("keyup")
        await settle()
        const wsEnd56 = uiWs56.renderComposerAs("workspace", st56, { textRef: txtWs56, setText() {}, threadBusy: false })
        assert.equal(wsEnd56.pttLocked, false, "R56-P1-06: fresh hold after suspended locked stop MUST NOT lock")
        assert.equal(uiWs56.speechInstances.filter((s) => !s.stopped).length, 0)

        // R56-P2-02: Short release (Space up at 180ms) followed by Shift up at 310ms during suspension
        // MUST NOT emit `blur`!
        const blurBeforeP202 = rawPageEvents56.filter((m) => m?.kind === "blur").length
        clock56 += 1000
        fireKey56("keydown")
        const tapGid = rawPageEvents56[rawPageEvents56.length - 1]?.pageGestureId
        const tapDocId = rawPageEvents56[rawPageEvents56.length - 1]?.pageDocId
        clock56 += 100
        for (const l of contentMsg56) {
          l({ type: "voice.ptt.reset", docId: tapDocId, gestureId: tapGid }, {}, () => {})
        }
        clock56 += 80 // +180ms from down: Space up
        fireKey56("keyup", { key: " ", code: "Space", ctrlKey: true, shiftKey: true })
        clock56 += 130 // +310ms from down: Shift up
        fireKey56("keyup", { key: "Shift", code: "ShiftLeft", ctrlKey: true, shiftKey: false })
        assert.equal(
          rawPageEvents56.filter((m) => m?.kind === "blur").length,
          blurBeforeP202,
          "R56-P2-02: second modifier keyup at 310ms MUST NOT reinterpret already-recorded 180ms short tap as armed hold",
        )
        // Clean up suspension for P2-03 subtest
        for (const l of contentMsg56) {
          l({ type: "voice.ptt.restore", docId: tapDocId, gestureId: tapGid }, {}, () => {})
        }
        clock56 += 500
        for (const t of timers56) {
          if (!t.cleared && t.at <= clock56) {
            t.cleared = true
            t.fn()
          }
        }

        // R56-P2-03: Unaccepted locked stop promoted to fresh `"down"` MUST arm authoritative 300ms hold timer!
        uiWs56.renderComposerAs("workspace", st56, { textRef: txtWs56, setText() {}, threadBusy: true })
        await settle()
        fireKey56("keydown")
        clock56 += 40
        fireKey56("keyup")
        clock56 += 60
        fireKey56("keydown")
        clock56 += 40
        fireKey56("keyup")
        await settle()
        // Busy cleared; page is still in `locked` (no view ever accepted/claimed that lock)
        uiWs56.renderComposerAs("workspace", st56, { textRef: txtWs56, setText() {}, threadBusy: false })
        await settle()
        const ticksBeforePromo = rawPageEvents56.filter((m) => m?.kind === "tick").length
        clock56 += 500
        fireKey56("keydown") // promoted by background to fresh `"down"` with `{ convertedToDown: true }`!
        clock56 += 305 // > 300ms hold
        for (const t of timers56) {
          if (!t.cleared && t.at <= clock56) {
            t.cleared = true
            t.fn()
          }
        }
        assert.ok(
          rawPageEvents56.filter((m) => m?.kind === "tick").length > ticksBeforePromo,
          "R56-P2-03: promoted unaccepted locked stop MUST arm authoritative 300ms page hold timer",
        )
        fireKey56("keyup")
        await settle()
      }

      // R56-P1-07: Asymmetric sibling view histories (View B misses Tap 1 at 0-40ms, receives
      // Tap 2 at 100-140ms entering `await_double` while View A enters `locked` and wins claim;
      // `stop_locked` at 220ms MUST clear View B's `await_double` + `lastTapUpAt` so a fresh
      // hold at 350-850ms NEVER locks View B)!
      {
        let clockAsym = 1_800_300_000_000
        Date.now = () => clockAsym
        const timersAsym: Array<{ id: number; fn: () => void; at: number; cleared: boolean }> = []
        let nextTimerAsym = 1
        let bgRouterAsym!: any
        let viewBMounted = false
        const uiViewA = harness(undefined, true, {
          claimReply: (msg: any) =>
            new Promise((resolve) => {
              bgRouterAsym(msg, resolve, { id: "ext-r56-asym", url: "chrome-extension://ext-r56-asym/workspace.html" })
            }),
        })
        const uiViewB = harness(undefined, true, {
          claimReply: (msg: any) =>
            new Promise((resolve) => {
              bgRouterAsym(msg, resolve, { id: "ext-r56-asym", url: "chrome-extension://ext-r56-asym/sidepanel.html" })
            }),
        })
        bgRouterAsym = new Function("chrome", bgJs)({
          runtime: {
            id: "ext-r56-asym",
            sendMessage: (msg: any) => {
              uiViewA.emit(msg)
              if (viewBMounted) uiViewB.emit(msg)
            },
          },
          tabs: { sendMessage: () => Promise.resolve({ ok: true }) },
        })
        const stAsym = makeState("thread-r56-asym", {
          dictationHotkeyEnabled: true,
          dictationHotkeyChord: "Control+Shift+Space",
          voiceModel: { sttEngine: "browser" },
        })
        const txtA = { current: "" }
        const txtB = { current: "" }
        uiViewA.renderComposerAs("workspace", stAsym, { textRef: txtA, setText() {}, threadBusy: false })
        const winAsym = new Map<string, Array<(ev: any) => void>>()
        vm.runInNewContext(contentJs, {
          exports: {},
          module: { exports: {} },
          require: loadContentDep54,
          Date,
          Math,
          setTimeout: (fn: () => void, ms = 0) => {
            const id = nextTimerAsym++
            timersAsym.push({ id, fn, at: clockAsym + ms, cleared: false })
            return id
          },
          clearTimeout: (id: number) => {
            const t = timersAsym.find((x) => x.id === id)
            if (t) t.cleared = true
          },
          window: {
            location: { href: "https://example.org/r56-asym" },
            addEventListener: (ev: string, fn: (e: any) => void) => {
              const list = winAsym.get(ev) ?? []
              list.push(fn)
              winAsym.set(ev, list)
            },
            getSelection: () => null,
          },
          document: {
            activeElement: { tagName: "TEXTAREA", isContentEditable: false },
            hidden: false,
            hasFocus: () => true,
            addEventListener: () => {},
          },
          chrome: {
            runtime: {
              onMessage: { addListener: () => {} },
              sendMessage: (msg: any, cb?: any) => {
                bgRouterAsym(msg, cb ?? (() => {}), { tab: { id: 86, url: "https://example.org/r56-asym" }, frameId: 0 })
              },
            },
            storage: {
              local: {
                get: (_k: any, cb: any) =>
                  cb({ dictationHotkeyEnabled: true, dictationHotkeyChord: "Control+Shift+Space" }),
              },
              onChanged: { addListener() {} },
            },
          },
        })
        const fireAsym = (evType: "keydown" | "keyup") => {
          const ev = {
            key: " ",
            code: "Space",
            ctrlKey: true,
            shiftKey: true,
            altKey: false,
            metaKey: false,
            repeat: false,
            preventDefault() {},
            stopPropagation() {},
          }
          winAsym.get(evType)?.forEach((fn) => fn(ev))
        }
        // 0-40ms: Tap 1 (only View A mounted -> View A enters `await_double`, View B misses!)
        fireAsym("keydown")
        clockAsym += 40
        fireAsym("keyup")
        // Mount View B at 50ms between taps!
        clockAsym += 10
        viewBMounted = true
        uiViewB.renderComposerAs("sidepanel", stAsym, { textRef: txtB, setText() {}, threadBusy: false })
        // 100-140ms: Tap 2 -> View A enters `locked` & wins claim; View B enters `await_double`!
        clockAsym += 50
        fireAsym("keydown")
        clockAsym += 40
        fireAsym("keyup")
        await settle()
        uiViewA.speechInstances.forEach((s) => s.onstart?.())
        assert.equal(
          uiViewA.renderComposerAs("workspace", stAsym, { textRef: txtA, setText() {}, threadBusy: false }).pttLocked,
          true,
          "R56-P1-07: View A must own locked session",
        )
        // 220ms: Stop locked session (`stop_locked`) -> clears BOTH View A AND View B (`await_double` -> `idle`)!
        clockAsym += 80
        fireAsym("keydown")
        clockAsym += 40
        fireAsym("keyup")
        await settle()
        // 350-850ms: Fresh hold (within 300ms of 140ms!) -> View B MUST NOT enter `locked`!
        clockAsym += 90 // t = 350
        fireAsym("keydown")
        clockAsym += 301 // t = 651
        for (const t of timersAsym) {
          if (!t.cleared && t.at <= clockAsym) {
            t.cleared = true
            t.fn()
          }
        }
        await settle()
        uiViewA.speechInstances.forEach((s) => s.onstart?.())
        uiViewB.speechInstances.forEach((s) => s.onstart?.())
        clockAsym += 199 // t = 850
        fireAsym("keyup")
        await settle()
        const viewAEnd = uiViewA.renderComposerAs("workspace", stAsym, { textRef: txtA, setText() {}, threadBusy: false })
        const viewBEnd = uiViewB.renderComposerAs("sidepanel", stAsym, { textRef: txtB, setText() {}, threadBusy: false })
        assert.equal(viewAEnd.pttLocked, false, "R56-P1-07: View A must end idle")
        assert.equal(viewBEnd.pttLocked, false, "R56-P1-07: asymmetric View B MUST NOT end locked")
        assert.equal(uiViewA.speechInstances.filter((s) => !s.stopped).length, 0)
        assert.equal(uiViewB.speechInstances.filter((s) => !s.stopped).length, 0)
      }

      // R57-P1-12: Delayed `convertedToDown` reply (withheld across second keydown at 600ms
      // until 615ms) MUST keep page and recording owner synchronized in `locked` so a
      // subsequent stop at 1,100ms from a non-editable element still stops recording!
      {
        let clock12 = 1_400_000
        Date.now = () => clock12
        const timers12: Array<{ id: number; fn: () => void; at: number; cleared: boolean }> = []
        let nextTimer12 = 1
        const flushTimers12 = () => {
          for (const t of timers12) {
            if (!t.cleared && t.at <= clock12) {
              t.cleared = true
              t.fn()
            }
          }
        }
        let bgRouter12!: (msg: any, cb: any, sender: any) => any
        const ui12 = harness(undefined, true, {
          acceptReply: (msg: any) => {
            let out: any = { ok: true }
            bgRouter12(msg, (r: any) => { out = r }, { id: "ext-r57-12", url: "chrome-extension://ext-r57-12/sidepanel.html" })
            return out
          },
          claimReply: (msg: any) =>
            new Promise((resolve) => {
              bgRouter12(msg, resolve, { id: "ext-r57-12", url: "chrome-extension://ext-r57-12/sidepanel.html" })
            }),
        })
        const contentMsg12: Array<(msg: any, sender: any, cb: any) => any> = []
        bgRouter12 = new Function("chrome", bgJs)({
          runtime: {
            id: "ext-r57-12",
            sendMessage: (msg: any) => { ui12.emit(msg) },
          },
          tabs: {
            sendMessage: (_tabId: number, msg: any) => {
              if (msg?.type !== "voice.ptt.restore") {
                for (const l of contentMsg12) l(msg, {}, () => {})
              }
              return Promise.resolve({ ok: true })
            },
          },
        })
        const st12 = makeState("thread-r57-12", {
          dictationHotkeyEnabled: true,
          dictationHotkeyChord: "Control+Shift+Space",
          voiceModel: { sttEngine: "browser" },
        })
        const txt12 = { current: "" }
        ui12.renderComposerAs("sidepanel", st12, { textRef: txt12, setText() {}, threadBusy: true })
        const editableEl12 = { tagName: "TEXTAREA", isContentEditable: false }
        const nonEditableEl12 = { tagName: "DIV", isContentEditable: false }
        const doc12: any = {
          activeElement: editableEl12,
          hidden: false,
          hasFocus: () => true,
          addEventListener: () => {},
        }
        const win12 = new Map<string, Array<(ev: any) => void>>()
        const heldStopReplies12: Array<() => void> = []
        let holdNextStopReply12 = false
        vm.runInNewContext(contentJs, {
          exports: {},
          module: { exports: {} },
          require: loadContentDep54,
          Date,
          Math,
          setTimeout: (fn: () => void, ms = 0) => {
            const id = nextTimer12++
            timers12.push({ id, fn, at: clock12 + ms, cleared: false })
            return id
          },
          clearTimeout: (id: number) => {
            const t = timers12.find((x) => x.id === id)
            if (t) t.cleared = true
          },
          window: {
            location: { href: "https://example.org/r57-12" },
            addEventListener: (ev: string, fn: (e: any) => void) => {
              const list = win12.get(ev) ?? []
              list.push(fn)
              win12.set(ev, list)
            },
            getSelection: () => null,
          },
          document: doc12,
          chrome: {
            runtime: {
              onMessage: { addListener: (fn: any) => { contentMsg12.push(fn) } },
              sendMessage: (msg: any, cb?: any) => {
                if (holdNextStopReply12 && msg?.kind === "stop_locked") {
                  holdNextStopReply12 = false
                  let savedReply: any
                  bgRouter12(msg, (r: any) => { savedReply = r }, { tab: { id: 91, url: "https://example.org/r57-12" }, frameId: 0 })
                  heldStopReplies12.push(() => cb?.(savedReply))
                  return
                }
                bgRouter12(msg, cb ?? (() => {}), { tab: { id: 91, url: "https://example.org/r57-12" }, frameId: 0 })
              },
            },
            storage: {
              local: { get: (_k: any, cb: any) => cb({ dictationHotkeyEnabled: true, dictationHotkeyChord: "Control+Shift+Space" }) },
              onChanged: { addListener() {} },
            },
          },
        })
        const fire12 = (evType: "keydown" | "keyup") => {
          const ev = {
            key: " ", code: "Space", ctrlKey: true, shiftKey: true, altKey: false, metaKey: false,
            repeat: false, preventDefault() {}, stopPropagation() {},
          }
          win12.get(evType)?.forEach((fn) => fn(ev))
        }
        // 0-40ms & 100-140ms: Double-tap while busy -> rejected page lock (reset never delivered)
        fire12("keydown")
        clock12 += 40
        fire12("keyup")
        clock12 += 60
        fire12("keydown")
        clock12 += 40
        fire12("keyup")
        // Panel becomes idle; 500-540ms fresh tap is promoted by background with reply WITHHELD!
        ui12.renderComposerAs("sidepanel", st12, { textRef: txt12, setText() {}, threadBusy: false })
        clock12 += 360 // t = 500
        holdNextStopReply12 = true
        fire12("keydown")
        clock12 += 40 // t = 540
        fire12("keyup")
        // 600ms: Second keydown arrives BEFORE the 500ms `convertedToDown` reply!
        clock12 += 60 // t = 600
        fire12("keydown")
        // 615ms: Deliver the withheld `convertedToDown` reply!
        clock12 += 15 // t = 615
        while (heldStopReplies12.length) heldStopReplies12.shift()!()
        // 640ms: Keyup -> both page and view MUST now be synchronized in `locked`!
        clock12 += 25 // t = 640
        fire12("keyup")
        flushTimers12()
        await settle()
        assert.equal(ui12.speechInstances.length, 1, "R57-P1-12: double-tap after delayed promotion MUST start 1 locked recording")
        ui12.speechInstances[0].onstart?.()
        // 1,100ms: Attempt to stop from a NON-EDITABLE element -> MUST stop recording!
        clock12 += 460 // t = 1100
        doc12.activeElement = nonEditableEl12
        fire12("keydown")
        fire12("keyup")
        await settle()
        assert.equal(ui12.speechInstances[0].stopped, true, "R57-P1-12: non-editable stop at 1,100ms MUST stop locked recording")
        assert.equal(
          ui12.renderComposerAs("sidepanel", st12, { textRef: txt12, setText() {}, threadBusy: false }).pttLocked,
          false,
          "R57-P1-12: panel MUST return to unlocked idle after non-editable stop",
        )
      }

      // R57-P1-13: Asymmetric View B receiving stale Tap 2 (rejected with `stale_page_gesture`
      // by real `background/index.ts` `page_accept`) + background-promoted fresh hold at 220-720ms
      // MUST NOT enter `locked` and MUST end idle with 0 active recordings after release!
      {
        let clock13 = 1_500_000
        Date.now = () => clock13
        const timers13: Array<{ id: number; fn: () => void; at: number; cleared: boolean }> = []
        let nextTimer13 = 1
        let bgRouter13!: (msg: any, cb: any, sender: any) => any
        const queuedForViewB13: any[] = []
        let deliverDirectToB13 = false
        const uiViewB13 = harness(undefined, true, {
          acceptReply: (msg: any) =>
            new Promise((resolve) => {
              bgRouter13(msg, resolve, { id: "ext-r57-13", url: "chrome-extension://ext-r57-13/sidepanel.html" })
            }),
          claimReply: (msg: any) =>
            new Promise((resolve) => {
              bgRouter13(msg, resolve, { id: "ext-r57-13", url: "chrome-extension://ext-r57-13/sidepanel.html" })
            }),
        })
        bgRouter13 = new Function("chrome", bgJs)({
          runtime: {
            id: "ext-r57-13",
            sendMessage: (msg: any) => {
              if (deliverDirectToB13) {
                uiViewB13.emit(msg)
              } else {
                queuedForViewB13.push(msg)
              }
            },
          },
          tabs: { sendMessage: () => Promise.resolve({ ok: true }) },
        })
        const st13 = makeState("thread-r57-13", {
          dictationHotkeyEnabled: true,
          dictationHotkeyChord: "Control+Shift+Space",
          voiceModel: { sttEngine: "browser" },
        })
        const txtB13 = { current: "" }
        const win13 = new Map<string, Array<(ev: any) => void>>()
        vm.runInNewContext(contentJs, {
          exports: {},
          module: { exports: {} },
          require: loadContentDep54,
          Date,
          Math,
          setTimeout: (fn: () => void, ms = 0) => {
            const id = nextTimer13++
            timers13.push({ id, fn, at: clock13 + ms, cleared: false })
            return id
          },
          clearTimeout: (id: number) => {
            const t = timers13.find((x) => x.id === id)
            if (t) t.cleared = true
          },
          window: {
            location: { href: "https://example.org/r57-13" },
            addEventListener: (ev: string, fn: (e: any) => void) => {
              const list = win13.get(ev) ?? []
              list.push(fn)
              win13.set(ev, list)
            },
            getSelection: () => null,
          },
          document: {
            activeElement: { tagName: "TEXTAREA", isContentEditable: false },
            hidden: false,
            hasFocus: () => true,
            addEventListener: () => {},
          },
          chrome: {
            runtime: {
              onMessage: { addListener: () => {} },
              sendMessage: (msg: any, cb?: any) => {
                bgRouter13(msg, cb ?? (() => {}), { tab: { id: 92, url: "https://example.org/r57-13" }, frameId: 0 })
              },
            },
            storage: {
              local: { get: (_k: any, cb: any) => cb({ dictationHotkeyEnabled: true, dictationHotkeyChord: "Control+Shift+Space" }) },
              onChanged: { addListener() {} },
            },
          },
        })
        const fire13 = (evType: "keydown" | "keyup") => {
          const ev = {
            key: " ", code: "Space", ctrlKey: true, shiftKey: true, altKey: false, metaKey: false,
            repeat: false, preventDefault() {}, stopPropagation() {},
          }
          win13.get(evType)?.forEach((fn) => fn(ev))
        }
        // 0-40ms: View B misses Tap 1 completely!
        fire13("keydown")
        clock13 += 40
        fire13("keyup")
        queuedForViewB13.length = 0
        // 60ms: View B mounts and becomes available
        clock13 += 20
        uiViewB13.renderComposerAs("sidepanel", st13, { textRef: txtB13, setText() {}, threadBusy: false })
        // 100-140ms: Tap 2 occurs (buffered before View B receives it)
        clock13 += 40 // t = 100
        fire13("keydown")
        clock13 += 40 // t = 140
        fire13("keyup")
        // 220ms: Fresh hold starts (promoted by background from unaccepted lock -> supersedes Tap 2!)
        clock13 += 80 // t = 220
        fire13("keydown")
        // 230ms: Deliver buffered extension messages to View B in original order!
        clock13 += 10 // t = 230
        deliverDirectToB13 = true
        while (queuedForViewB13.length) {
          uiViewB13.emit(queuedForViewB13.shift()!)
        }
        await settle()
        assert.equal(
          uiViewB13.renderComposerAs("sidepanel", st13, { textRef: txtB13, setText() {}, threadBusy: false }).pttLocked,
          false,
          "R57-P1-13: stale Tap 2 MUST NOT lock fresh promoted hold at 230ms",
        )
        // Advance past 300ms hold threshold (t = 521) -> page arms hold
        clock13 += 291 // t = 521
        for (const t of timers13) {
          if (!t.cleared && t.at <= clock13) {
            t.cleared = true
            t.fn()
          }
        }
        await settle()
        uiViewB13.speechInstances.forEach((s) => s.onstart?.())
        assert.equal(
          uiViewB13.speechInstances.length,
          1,
          "R57-P1-13: intended promoted hold MUST actually start 1 recording before release",
        )
        assert.equal(
          uiViewB13.speechInstances.filter((s) => !s.stopped).length,
          1,
          "R57-P1-13: intended promoted hold MUST be actively recording before release",
        )
        // 720ms: Release hold -> View B MUST commit & return to idle with 0 active recordings!
        clock13 += 199 // t = 720
        fire13("keyup")
        await settle()
        assert.equal(
          uiViewB13.renderComposerAs("sidepanel", st13, { textRef: txtB13, setText() {}, threadBusy: false }).pttLocked,
          false,
          "R57-P1-13: View B MUST end unlocked after hold release",
        )
        assert.equal(
          uiViewB13.speechInstances.filter((s) => !s.stopped).length,
          0,
          "R57-P1-13: View B MUST have 0 active recordings after hold release",
        )
      }

      // R57-P2-03: Promoted long press (500-900ms) where `convertedToDown` response arrives
      // AFTER release (950ms) MUST emit hold-arming `tick` before `up` and produce 1 recording!
      {
        let clock23 = 1_600_000
        Date.now = () => clock23
        let bgRouter23!: (msg: any, cb: any, sender: any) => any
        const ui23 = harness(undefined, true, {
          acceptReply: (msg: any) => {
            let out: any = { ok: true }
            bgRouter23(msg, (r: any) => { out = r }, { id: "ext-r57-23", url: "chrome-extension://ext-r57-23/sidepanel.html" })
            return out
          },
          claimReply: (msg: any) =>
            new Promise((resolve) => {
              bgRouter23(msg, resolve, { id: "ext-r57-23", url: "chrome-extension://ext-r57-23/sidepanel.html" })
            }),
        })
        bgRouter23 = new Function("chrome", bgJs)({
          runtime: {
            id: "ext-r57-23",
            sendMessage: (msg: any) => { ui23.emit(msg) },
          },
          tabs: { sendMessage: () => Promise.resolve({ ok: true }) },
        })
        const st23 = makeState("thread-r57-23", {
          dictationHotkeyEnabled: true,
          dictationHotkeyChord: "Control+Shift+Space",
          voiceModel: { sttEngine: "browser" },
        })
        const txt23 = { current: "" }
        ui23.renderComposerAs("sidepanel", st23, { textRef: txt23, setText() {}, threadBusy: true })
        const win23 = new Map<string, Array<(ev: any) => void>>()
        const timers23: Array<{ id: number; fn: () => void; at: number; cleared: boolean }> = []
        let nextTimer23 = 1
        const flushTimers23 = () => {
          for (const t of timers23) {
            if (!t.cleared && t.at <= clock23) {
              t.cleared = true
              t.fn()
            }
          }
        }
        const heldReplies23: Array<() => void> = []
        let holdReply23 = false
        vm.runInNewContext(contentJs, {
          exports: {},
          module: { exports: {} },
          require: loadContentDep54,
          Date,
          Math,
          setTimeout: (fn: () => void, ms = 0) => {
            const id = nextTimer23++
            timers23.push({ id, fn, at: clock23 + ms, cleared: false })
            return id
          },
          clearTimeout: (id: number) => {
            const t = timers23.find((x) => x.id === id)
            if (t) t.cleared = true
          },
          window: {
            location: { href: "https://example.org/r57-23" },
            addEventListener: (ev: string, fn: (e: any) => void) => {
              const list = win23.get(ev) ?? []
              list.push(fn)
              win23.set(ev, list)
            },
            getSelection: () => null,
          },
          document: {
            activeElement: { tagName: "TEXTAREA", isContentEditable: false },
            hidden: false,
            hasFocus: () => true,
            addEventListener: () => {},
          },
          chrome: {
            runtime: {
              onMessage: { addListener: () => {} },
              sendMessage: (msg: any, cb?: any) => {
                if (holdReply23 && msg?.kind === "stop_locked") {
                  holdReply23 = false
                  let saved: any
                  bgRouter23(msg, (r: any) => { saved = r }, { tab: { id: 93, url: "https://example.org/r57-23" }, frameId: 0 })
                  heldReplies23.push(() => cb?.(saved))
                  return
                }
                bgRouter23(msg, cb ?? (() => {}), { tab: { id: 93, url: "https://example.org/r57-23" }, frameId: 0 })
              },
            },
            storage: {
              local: { get: (_k: any, cb: any) => cb({ dictationHotkeyEnabled: true, dictationHotkeyChord: "Control+Shift+Space" }) },
              onChanged: { addListener() {} },
            },
          },
        })
        const fire23 = (evType: "keydown" | "keyup") => {
          const ev = {
            key: " ", code: "Space", ctrlKey: true, shiftKey: true, altKey: false, metaKey: false,
            repeat: false, preventDefault() {}, stopPropagation() {},
          }
          win23.get(evType)?.forEach((fn) => fn(ev))
        }
        // Double-tap while busy -> unowned lock
        fire23("keydown")
        clock23 += 40
        fire23("keyup")
        clock23 += 60
        fire23("keydown")
        clock23 += 40
        fire23("keyup")
        // Panel becomes idle; 500ms down starts promoted hold with reply delayed until AFTER 900ms release!
        ui23.renderComposerAs("sidepanel", st23, { textRef: txt23, setText() {}, threadBusy: false })
        clock23 += 360 // t = 500
        holdReply23 = true
        fire23("keydown")
        // 801ms: Pending-promote hold timer fires on time -> arms hold & starts recording!
        clock23 += 301 // t = 801
        flushTimers23()
        await settle()
        ui23.speechInstances.forEach((s) => s.onstart?.())
        // 900ms: Release key BEFORE `convertedToDown` reply arrives -> MUST stop capture
        // IMMEDIATELY at physical release even while promotion reply is delayed by 5 seconds (`R58-P1-11`)!
        clock23 += 99 // t = 900
        fire23("keyup")
        await settle()
        assert.equal(
          ui23.speechInstances.length,
          1,
          "R58-P1-11: promoted hold MUST have started 1 recording on hold timer",
        )
        assert.equal(
          ui23.speechInstances[0].stopped,
          true,
          "R58-P1-11: microphone capture MUST stop IMMEDIATELY upon physical release before delayed promotion reply arrives!",
        )
        // 5900ms: Deliver delayed `convertedToDown` reply 5 seconds later -> exact-once settlement, still 1 stopped recording!
        clock23 += 5000 // t = 5900
        while (heldReplies23.length) heldReplies23.shift()!()
        await settle()
        assert.equal(
          ui23.speechInstances.length,
          1,
          "R57-P2-03: promoted long press whose reply arrives after release MUST still have exactly 1 recording",
        )
        assert.equal(
          ui23.speechInstances[0].stopped,
          true,
          "R57-P2-03: promoted long press MUST stay cleanly stopped after delayed reply settles",
        )
      }

      // R58-P1-10: Accepted Tap 2 -> delayed Tap 1 reset -> promoted Tap 3 MUST enter `locked`
      // on BOTH the recording owner AND the page, so a non-editable stop chord at 1100ms stops capture!
      {
        let clock10 = 1_700_000
        Date.now = () => clock10
        let bgRouter10!: (msg: any, cb: any, sender: any) => any
        const ui10 = harness(undefined, true, {
          acceptReply: (msg: any) => {
            let out: any = { ok: true }
            bgRouter10(msg, (r: any) => { out = r }, { id: "ext-r58-10", url: "chrome-extension://ext-r58-10/sidepanel.html" })
            return out
          },
          claimReply: (msg: any) =>
            new Promise((resolve) => {
              bgRouter10(msg, resolve, { id: "ext-r58-10", url: "chrome-extension://ext-r58-10/sidepanel.html" })
            }),
        })
        const pageTabsListeners10: Array<(msg: any) => void> = []
        const deferredResets10: any[] = []
        bgRouter10 = new Function("chrome", bgJs)({
          runtime: {
            id: "ext-r58-10",
            sendMessage: (msg: any) => { ui10.emit(msg) },
          },
          tabs: {
            sendMessage: (_tabId: number, msg: any) => {
              if (msg?.type === "voice.ptt.reset") {
                deferredResets10.push(msg)
              } else {
                pageTabsListeners10.forEach((fn) => fn(msg))
              }
              return Promise.resolve({ ok: true })
            },
          },
        })
        const st10 = makeState("thread-r58-10", {
          dictationHotkeyEnabled: true,
          dictationHotkeyChord: "Control+Shift+Space",
          voiceModel: { sttEngine: "browser" },
        })
        const txt10 = { current: "" }
        ui10.renderComposerAs("sidepanel", st10, { textRef: txt10, setText() {}, threadBusy: true })
        const win10 = new Map<string, Array<(ev: any) => void>>()
        const doc10: any = {
          activeElement: { tagName: "TEXTAREA", isContentEditable: false },
          hidden: false,
          hasFocus: () => true,
          addEventListener: () => {},
        }
        vm.runInNewContext(contentJs, {
          exports: {},
          module: { exports: {} },
          require: loadContentDep54,
          Date,
          Math,
          setTimeout: () => 1,
          clearTimeout: () => {},
          window: {
            location: { href: "https://example.org/r58-10" },
            addEventListener: (ev: string, fn: (e: any) => void) => {
              const list = win10.get(ev) ?? []
              list.push(fn)
              win10.set(ev, list)
            },
            getSelection: () => null,
          },
          document: doc10,
          chrome: {
            runtime: {
              onMessage: { addListener: (fn: (m: any) => void) => pageTabsListeners10.push(fn) },
              sendMessage: (msg: any, cb?: any) => {
                bgRouter10(msg, cb ?? (() => {}), { tab: { id: 94, url: "https://example.org/r58-10" }, frameId: 0 })
              },
            },
            storage: {
              local: { get: (_k: any, cb: any) => cb({ dictationHotkeyEnabled: true, dictationHotkeyChord: "Control+Shift+Space" }) },
              onChanged: { addListener() {} },
            },
          },
        })
        const fire10 = (evType: "keydown" | "keyup") => {
          const ev = {
            key: " ", code: "Space", ctrlKey: true, shiftKey: true, altKey: false, metaKey: false,
            repeat: false, preventDefault() {}, stopPropagation() {},
          }
          win10.get(evType)?.forEach((fn) => fn(ev))
        }
        // 0-20ms: First tap while panel is busy
        fire10("keydown")
        clock10 += 20
        fire10("keyup")
        // 60ms: Panel becomes idle
        clock10 += 40
        ui10.renderComposerAs("sidepanel", st10, { textRef: txt10, setText() {}, threadBusy: false })
        // 80-100ms: Second tap accepted by panel (ordinary tap, page thinks locked!)
        clock10 += 20
        fire10("keydown")
        clock10 += 20
        fire10("keyup")
        // 140ms: Delayed first-tap reset arrives (ignored because newer gesture exists)
        clock10 += 40
        while (deferredResets10.length) {
          const m = deferredResets10.shift()
          pageTabsListeners10.forEach((fn) => fn(m))
        }
        // 180-200ms: Third tap is promoted (`convertedToDown: true, freshStart: false`) -> BOTH panel & page enter `locked`!
        clock10 += 40
        fire10("keydown")
        clock10 += 20
        fire10("keyup")
        await settle()
        ui10.speechInstances.forEach((s) => s.onstart?.())
        assert.equal(ui10.speechInstances.length, 1, "R58-P1-10: promoted Tap 3 MUST start locked recording")
        assert.equal(
          ui10.renderComposerAs("sidepanel", st10, { textRef: txt10, setText() {}, threadBusy: false }).pttLocked,
          true,
          "R58-P1-10: panel MUST be locked",
        )
        // 1100ms: Focus a NON-EDITABLE element and press stop chord -> MUST stop locked recording!
        clock10 += 900
        doc10.activeElement = { tagName: "DIV", isContentEditable: false }
        fire10("keydown")
        clock10 += 20
        fire10("keyup")
        await settle()
        assert.equal(
          ui10.renderComposerAs("sidepanel", st10, { textRef: txt10, setText() {}, threadBusy: false }).pttLocked,
          false,
          "R58-P1-10: non-editable stop chord MUST exit locked phase",
        )
        assert.equal(
          ui10.speechInstances.filter((s) => !s.stopped).length,
          0,
          "R58-P1-10: non-editable stop chord MUST stop the active recording",
        )
      }

      // R58-P2-04: Delayed batch delivering BOTH earlier stale taps (Tap 1 + Tap 2) AND
      // promoted `freshStart: true` hold BEFORE stale `page_accept` rejections settle MUST
      // discard the transient unconfirmed lock and start the fresh hold cleanly!
      {
        let clock24 = 1_800_000
        Date.now = () => clock24
        let bgRouter24!: (msg: any, cb: any, sender: any) => any
        const heldAccepts24: Array<() => void> = []
        const ui24 = harness(undefined, true, {
          acceptReply: (msg: any) =>
            new Promise((resolve) => {
              let saved: any
              bgRouter24(msg, (r: any) => { saved = r }, { id: "ext-r58-24", url: "chrome-extension://ext-r58-24/sidepanel.html" })
              heldAccepts24.push(() => resolve(saved))
            }),
          claimReply: (msg: any) =>
            new Promise((resolve) => {
              bgRouter24(msg, resolve, { id: "ext-r58-24", url: "chrome-extension://ext-r58-24/sidepanel.html" })
            }),
        })
        const queuedForB24: any[] = []
        let direct24 = false
        bgRouter24 = new Function("chrome", bgJs)({
          runtime: {
            id: "ext-r58-24",
            sendMessage: (msg: any) => {
              if (direct24) ui24.emit(msg)
              else queuedForB24.push(msg)
            },
          },
          tabs: { sendMessage: () => Promise.resolve({ ok: true }) },
        })
        const st24 = makeState("thread-r58-24", {
          dictationHotkeyEnabled: true,
          dictationHotkeyChord: "Control+Shift+Space",
          voiceModel: { sttEngine: "browser" },
        })
        const txt24 = { current: "" }
        ui24.renderComposerAs("sidepanel", st24, { textRef: txt24, setText() {}, threadBusy: false })
        const win24 = new Map<string, Array<(ev: any) => void>>()
        const timers24: Array<{ id: number; fn: () => void; at: number; cleared: boolean }> = []
        let nextTimer24 = 1
        vm.runInNewContext(contentJs, {
          exports: {},
          module: { exports: {} },
          require: loadContentDep54,
          Date,
          Math,
          setTimeout: (fn: () => void, ms = 0) => {
            const id = nextTimer24++
            timers24.push({ id, fn, at: clock24 + ms, cleared: false })
            return id
          },
          clearTimeout: (id: number) => {
            const t = timers24.find((x) => x.id === id)
            if (t) t.cleared = true
          },
          window: {
            location: { href: "https://example.org/r58-24" },
            addEventListener: (ev: string, fn: (e: any) => void) => {
              const list = win24.get(ev) ?? []
              list.push(fn)
              win24.set(ev, list)
            },
            getSelection: () => null,
          },
          document: {
            activeElement: { tagName: "TEXTAREA", isContentEditable: false },
            hidden: false,
            hasFocus: () => true,
            addEventListener: () => {},
          },
          chrome: {
            runtime: {
              onMessage: { addListener: () => {} },
              sendMessage: (msg: any, cb?: any) => {
                bgRouter24(msg, cb ?? (() => {}), { tab: { id: 95, url: "https://example.org/r58-24" }, frameId: 0 })
              },
            },
            storage: {
              local: { get: (_k: any, cb: any) => cb({ dictationHotkeyEnabled: true, dictationHotkeyChord: "Control+Shift+Space" }) },
              onChanged: { addListener() {} },
            },
          },
        })
        const fire24 = (evType: "keydown" | "keyup") => {
          const ev = {
            key: " ", code: "Space", ctrlKey: true, shiftKey: true, altKey: false, metaKey: false,
            repeat: false, preventDefault() {}, stopPropagation() {},
          }
          win24.get(evType)?.forEach((fn) => fn(ev))
        }
        // Buffer BOTH Tap 1 (0-40ms), Tap 2 (100-140ms), AND promoted fresh hold down (220ms)!
        fire24("keydown")
        clock24 += 40
        fire24("keyup")
        clock24 += 60
        fire24("keydown")
        clock24 += 40
        fire24("keyup")
        clock24 += 80
        fire24("keydown")
        // Deliver ALL buffered messages BEFORE any `page_accept` promises settle!
        direct24 = true
        while (queuedForB24.length) {
          ui24.emit(queuedForB24.shift()!)
        }
        // Settle delayed accept promises now
        while (heldAccepts24.length) heldAccepts24.shift()!()
        await settle()
        assert.equal(
          ui24.renderComposerAs("sidepanel", st24, { textRef: txt24, setText() {}, threadBusy: false }).pttLocked,
          false,
          "R58-P2-04: transient unconfirmed lock MUST be discarded when promoted freshStart arrives",
        )
        // Advance past 300ms hold threshold -> fresh hold MUST arm and record!
        clock24 += 305
        for (const t of timers24) {
          if (!t.cleared && t.at <= clock24) {
            t.cleared = true
            t.fn()
          }
        }
        await settle()
        ui24.speechInstances.forEach((s) => s.onstart?.())
        assert.equal(
          ui24.speechInstances.filter((s) => !s.stopped).length,
          1,
          "R58-P2-04: promoted fresh hold MUST be actively recording before release",
        )
        // Release hold -> recording MUST stop cleanly!
        clock24 += 100
        fire24("keyup")
        await settle()
        assert.equal(
          ui24.speechInstances.filter((s) => !s.stopped).length,
          0,
          "R58-P2-04: fresh hold MUST settle to 0 active recordings on release",
        )
      }

      // R58-P2-05: Nested non-editable stop inside queued replay MUST preserve and replay
      // subsequent queued editable gestures instead of discarding them!
      {
        let clock25 = 1_900_000
        Date.now = () => clock25
        const sentChords25: any[] = []
        const heldReplies25: Array<(reply: any) => void> = []
        const win25 = new Map<string, Array<(ev: any) => void>>()
        const doc25: any = {
          activeElement: { tagName: "TEXTAREA", isContentEditable: false },
          hidden: false,
          hasFocus: () => true,
          addEventListener: () => {},
        }
        vm.runInNewContext(contentJs, {
          exports: {},
          module: { exports: {} },
          require: loadContentDep54,
          Date,
          Math,
          setTimeout: () => 1,
          clearTimeout: () => {},
          window: {
            location: { href: "https://example.org/r58-25" },
            addEventListener: (ev: string, fn: (e: any) => void) => {
              const list = win25.get(ev) ?? []
              list.push(fn)
              win25.set(ev, list)
            },
            getSelection: () => null,
          },
          document: doc25,
          chrome: {
            runtime: {
              onMessage: { addListener: () => {} },
              sendMessage: (msg: any, cb?: any) => {
                sentChords25.push(msg)
                if (msg?.kind === "stop_locked" && msg?.editable === true) {
                  heldReplies25.push((r) => cb?.(r))
                  return
                }
                cb?.({ ok: true })
              },
            },
            storage: {
              local: { get: (_k: any, cb: any) => cb({ dictationHotkeyEnabled: true, dictationHotkeyChord: "Control+Shift+Space" }) },
              onChanged: { addListener() {} },
            },
          },
        })
        const fire25 = (evType: "keydown" | "keyup") => {
          const ev = {
            key: " ", code: "Space", ctrlKey: true, shiftKey: true, altKey: false, metaKey: false,
            repeat: false, preventDefault() {}, stopPropagation() {},
          }
          win25.get(evType)?.forEach((fn) => fn(ev))
        }
        // Enter locked phase via double-tap
        fire25("keydown"); clock25 += 20; fire25("keyup")
        clock25 += 60
        fire25("keydown"); clock25 += 20; fire25("keyup")
        // Send editable stop_locked (held awaiting reply), release, then queue:
        // (1) editable tap 2 -> enters locked, (2) non-editable stop -> nested stop_locked,
        // (3) subsequent editable tap -> MUST NOT be discarded!
        clock25 += 80
        fire25("keydown"); clock25 += 20; fire25("keyup")
        clock25 += 40
        fire25("keydown"); clock25 += 20; fire25("keyup")
        clock25 += 40
        doc25.activeElement = { tagName: "DIV", isContentEditable: false }
        fire25("keydown"); clock25 += 20; fire25("keyup")
        clock25 += 40
        doc25.activeElement = { tagName: "TEXTAREA", isContentEditable: false }
        fire25("keydown"); clock25 += 20; fire25("keyup")
        // Reply `convertedToDown: true, freshStart: true` to the first held stop_locked!
        assert.equal(heldReplies25.length, 1)
        // R59-P2-06: Snapshot setup down count BEFORE replay and verify BOTH queued
        // editable downs (before AND after the nested non-editable stop) are emitted!
        const downsBeforeReply25 = sentChords25.filter((m) => m?.kind === "down").length
        heldReplies25.shift()!({ ok: true, convertedToDown: true, freshStart: true })
        const postNestedDowns = sentChords25.filter((m) => m?.kind === "down")
        assert.equal(
          postNestedDowns.length,
          downsBeforeReply25 + 2,
          `R58-P2-05 / R59-P2-06: BOTH queued editable downs (including after nested non-editable stop) MUST be replayed (before=${downsBeforeReply25}, after=${postNestedDowns.length})`,
        )
      }

      // R59-P1-07: Expired promotion timeline (0-20ms busy tap 1, 80-100ms accepted tap 2,
      // 500-900ms promoted press 3) MUST enter `holding` on BOTH panel and page, arm the
      // hold timer at 800ms, start recording before release, and commit cleanly at 900ms!
      {
        let clock07 = 2_000_000
        Date.now = () => clock07
        let bgRouter07!: (msg: any, cb: any, sender: any) => any
        const ui07 = harness(undefined, true, {
          acceptReply: (msg: any) => {
            let out: any = { ok: true }
            bgRouter07(msg, (r: any) => { out = r }, { id: "ext-r59-07", url: "chrome-extension://ext-r59-07/sidepanel.html" })
            return out
          },
          claimReply: (msg: any) =>
            new Promise((resolve) => {
              bgRouter07(msg, resolve, { id: "ext-r59-07", url: "chrome-extension://ext-r59-07/sidepanel.html" })
            }),
        })
        const pageTabsListeners07: Array<(msg: any) => void> = []
        bgRouter07 = new Function("chrome", bgJs)({
          runtime: {
            id: "ext-r59-07",
            sendMessage: (msg: any) => { ui07.emit(msg) },
          },
          tabs: {
            sendMessage: (_tabId: number, msg: any) => {
              // Simulate lost/dropped reset from busy tap 1 (`R59-P1-07`)
              if (msg?.type !== "voice.ptt.reset") {
                pageTabsListeners07.forEach((fn) => fn(msg))
              }
              return Promise.resolve({ ok: true })
            },
          },
        })
        const st07 = makeState("thread-r59-07", {
          dictationHotkeyEnabled: true,
          dictationHotkeyChord: "Control+Shift+Space",
          voiceModel: { sttEngine: "browser" },
        })
        const txt07 = { current: "" }
        // Busy during Tap 1 (0-20ms)
        ui07.renderComposerAs("sidepanel", st07, { textRef: txt07, setText() {}, threadBusy: true })
        const win07 = new Map<string, Array<(ev: any) => void>>()
        const timers07: Array<{ id: number; fn: () => void; at: number; cleared: boolean }> = []
        let nextTimer07 = 1
        vm.runInNewContext(contentJs, {
          exports: {},
          module: { exports: {} },
          require: loadContentDep54,
          Date,
          Math,
          setTimeout: (fn: () => void, ms = 0) => {
            const id = nextTimer07++
            timers07.push({ id, fn, at: clock07 + ms, cleared: false })
            return id
          },
          clearTimeout: (id: number) => {
            const t = timers07.find((x) => x.id === id)
            if (t) t.cleared = true
          },
          window: {
            location: { href: "https://example.org/r59-07" },
            addEventListener: (ev: string, fn: (e: any) => void) => {
              const list = win07.get(ev) ?? []
              list.push(fn)
              win07.set(ev, list)
            },
            getSelection: () => null,
          },
          document: {
            activeElement: { tagName: "TEXTAREA", isContentEditable: false },
            hidden: false,
            hasFocus: () => true,
            addEventListener: () => {},
          },
          chrome: {
            runtime: {
              onMessage: { addListener: (fn: (m: any) => void) => pageTabsListeners07.push(fn) },
              sendMessage: (msg: any, cb?: any) => {
                bgRouter07(msg, cb ?? (() => {}), { tab: { id: 96, url: "https://example.org/r59-07" }, frameId: 0 })
              },
            },
            storage: {
              local: { get: (_k: any, cb: any) => cb({ dictationHotkeyEnabled: true, dictationHotkeyChord: "Control+Shift+Space" }) },
              onChanged: { addListener() {} },
            },
          },
        })
        const fire07 = (evType: "keydown" | "keyup") => {
          const ev = {
            key: " ", code: "Space", ctrlKey: true, shiftKey: true, altKey: false, metaKey: false,
            repeat: false, preventDefault() {}, stopPropagation() {},
          }
          win07.get(evType)?.forEach((fn) => fn(ev))
        }
        const runDueTimers07 = () => {
          for (const t of [...timers07]) {
            if (!t.cleared && t.at <= clock07) {
              t.cleared = true
              t.fn()
            }
          }
        }
        // 0-20ms: Tap 1 while panel is busy
        fire07("keydown")
        clock07 += 20
        fire07("keyup")
        await settle()
        // Panel becomes idle before Tap 2 (80-100ms)
        ui07.renderComposerAs("sidepanel", st07, { textRef: txt07, setText() {}, threadBusy: false })
        clock07 += 60 // t=80ms
        fire07("keydown")
        clock07 += 20 // t=100ms
        fire07("keyup")
        await settle()
        // 500ms: Tap 3 begins AFTER the 300ms double-tap window (100+300=400ms) has expired!
        clock07 += 400 // t=500ms
        fire07("keydown")
        await settle()
        assert.equal(
          ui07.renderComposerAs("sidepanel", st07, { textRef: txt07, setText() {}, threadBusy: false }).pttLocked,
          false,
          "R59-P1-07: expired promoted press at 500ms MUST enter holding (NOT locked)",
        )
        // Advance to 805ms -> page's authoritative hold timer MUST fire and start recording!
        clock07 += 305 // t=805ms
        runDueTimers07()
        await settle()
        ui07.speechInstances.forEach((s) => s.onstart?.())
        assert.equal(
          ui07.speechInstances.filter((s) => !s.stopped).length,
          1,
          "R59-P1-07: page hold timer at 800ms MUST start active recording before release",
        )
        // 900ms: Release commits recording cleanly!
        clock07 += 95 // t=900ms
        fire07("keyup")
        await settle()
        assert.equal(
          ui07.speechInstances.filter((s) => !s.stopped).length,
          0,
          "R59-P1-07: releasing at 900ms MUST stop/commit the active recording cleanly",
        )
      }

      // R59-P1-08: A delayed promoted page event (`freshStart: true`) arriving while an
      // unrelated local sidepanel double-tap lock (OR another tab/document's lock) is active
      // MUST NOT discard or prematurely commit that active recording!
      {
        let clock08 = 2_100_000
        Date.now = () => clock08
        const resetMsgs08: any[] = []
        const ui08 = harness(undefined, true, {
          acceptReply: () => ({ ok: true }),
          claimReply: () => Promise.resolve({ ok: true }),
        })
        const prevRuntimeSend08 = (globalThis as any).chrome?.runtime?.sendMessage
        const origRuntime08 = (globalThis as any).chrome?.runtime
        if (origRuntime08) {
          origRuntime08.sendMessage = (msg: any, cb?: any) => {
            if (msg?.type === "voice.ptt.page_reset") resetMsgs08.push(msg)
            return prevRuntimeSend08?.(msg, cb)
          }
        }
        try {
          const st08 = makeState("thread-r59-08", {
            dictationHotkeyEnabled: true,
            dictationHotkeyChord: "Control+Shift+Space",
            voiceModel: { sttEngine: "browser" },
          })
          const txt08 = { current: "" }
          ui08.renderComposerAs("sidepanel", st08, { textRef: txt08, setText() {}, threadBusy: false })
          // Start a local sidepanel double-tap lock (`source === "sidepanel"`)
          const keyEv = {
            key: " ", code: "Space", ctrlKey: true, shiftKey: true, altKey: false, metaKey: false,
            repeat: false, preventDefault() {}, stopPropagation() {},
          }
          ui08.dispatchWindow("keydown", keyEv)
          clock08 += 20
          ui08.dispatchWindow("keyup", keyEv)
          clock08 += 80
          ui08.dispatchWindow("keydown", keyEv)
          clock08 += 20
          ui08.dispatchWindow("keyup", keyEv)
          await settle()
          ui08.speechInstances.forEach((s) => s.onstart?.())
          assert.equal(
            ui08.renderComposerAs("sidepanel", st08, { textRef: txt08, setText() {}, threadBusy: false }).pttLocked,
            true,
            "R59-P1-08 setup: local sidepanel double-tap MUST enter locked state",
          )
          assert.equal(
            ui08.speechInstances.filter((s) => !s.stopped).length,
            1,
            "R59-P1-08 setup: local sidepanel recording MUST be active",
          )
          // Now a delayed promoted page event (`freshStart: true`) arrives from an unrelated tab!
          clock08 += 50
          ui08.emit({
            type: "voice.ptt.from_page",
            kind: "down",
            tabId: 77,
            eventAt: clock08,
            pageAuthoritative: true,
            freshStart: true,
            pageTarget: {
              tabId: 77,
              url: "https://example.org/other-tab",
              docId: "doc-77",
              targetToken: "ptt-delayed-77",
              gestureId: "g-77",
            },
          })
          await settle()
          assert.equal(
            ui08.renderComposerAs("sidepanel", st08, { textRef: txt08, setText() {}, threadBusy: false }).pttLocked,
            true,
            "R59-P1-08: delayed promoted page freshStart MUST NOT clear local sidepanel lock",
          )
          assert.equal(
            ui08.speechInstances.filter((s) => !s.stopped).length,
            1,
            "R59-P1-08: delayed promoted page freshStart MUST NOT abort or stop local sidepanel recording",
          )
        } finally {
          if (origRuntime08 && prevRuntimeSend08) {
            origRuntime08.sendMessage = prevRuntimeSend08
          }
        }
      }

      // R59-P2-03: Nested editable promotion replay MUST NOT advance overdue ticks to
      // current wall clock before processing an already-queued physical release!
      {
        let clock23 = 2_200_000
        Date.now = () => clock23
        const sentChords23: any[] = []
        const heldReplies23: Array<(reply: any) => void> = []
        const win23 = new Map<string, Array<(ev: any) => void>>()
        vm.runInNewContext(contentJs, {
          exports: {},
          module: { exports: {} },
          require: loadContentDep54,
          Date,
          Math,
          setTimeout: () => 1,
          clearTimeout: () => {},
          window: {
            location: { href: "https://example.org/r59-23" },
            addEventListener: (ev: string, fn: (e: any) => void) => {
              const list = win23.get(ev) ?? []
              list.push(fn)
              win23.set(ev, list)
            },
            getSelection: () => null,
          },
          document: {
            activeElement: { tagName: "TEXTAREA", isContentEditable: false },
            hidden: false,
            hasFocus: () => true,
            addEventListener: () => {},
          },
          chrome: {
            runtime: {
              onMessage: { addListener: () => {} },
              sendMessage: (msg: any, cb?: any) => {
                sentChords23.push(msg)
                if (msg?.kind === "stop_locked" && msg?.editable === true) {
                  heldReplies23.push((r) => cb?.(r))
                  return
                }
                cb?.({ ok: true })
              },
            },
            storage: {
              local: { get: (_k: any, cb: any) => cb({ dictationHotkeyEnabled: true, dictationHotkeyChord: "Control+Shift+Space" }) },
              onChanged: { addListener() {} },
            },
          },
        })
        const fire23 = (evType: "keydown" | "keyup") => {
          const ev = {
            key: " ", code: "Space", ctrlKey: true, shiftKey: true, altKey: false, metaKey: false,
            repeat: false, preventDefault() {}, stopPropagation() {},
          }
          win23.get(evType)?.forEach((fn) => fn(ev))
        }
        // Enter locked via double-tap
        fire23("keydown"); clock23 += 20; fire23("keyup")
        clock23 += 60
        fire23("keydown"); clock23 += 20; fire23("keyup")
        // Trigger first editable stop_locked (held), release, queue:
        // (1) tap 2 (enters locked on replay), (2) nested editable down + SHORT release (+30ms)!
        clock23 += 80
        fire23("keydown"); clock23 += 20; fire23("keyup")
        clock23 += 40
        fire23("keydown"); clock23 += 20; fire23("keyup")
        clock23 += 40
        fire23("keydown"); clock23 += 30; fire23("keyup")
        // Advance wall clock by 500ms BEFORE resolving both held stop_locked replies!
        clock23 += 500
        assert.equal(heldReplies23.length, 1)
        const ticksBeforeNested = sentChords23.filter((m) => m?.kind === "tick").length
        heldReplies23.shift()!({ ok: true, convertedToDown: true, freshStart: true })
        // Nested editable stop_locked was queued with carryQueued = [{ kind: "up", eventAt: T+30 }]!
        assert.equal(heldReplies23.length, 1)
        heldReplies23.shift()!({ ok: true, convertedToDown: true, freshStart: true })
        const ticksAfterNested = sentChords23.filter((m) => m?.kind === "tick").length
        assert.equal(
          ticksAfterNested,
          ticksBeforeNested,
          `R59-P2-03: short 30ms nested press MUST NOT emit a speculative hold-arming tick when wall clock is +500ms ahead`,
        )
      }

      // 4. R60-F10: Exact 300ms nested press (`down@300`, `up@600`) MUST emit `tick@600`
      //    with monotone timestamp `tick.eventAt <= up.eventAt` (NEVER `tick@601` before `up@600`)!
      const pttModR60 = await import("../src/sidepanel/voice/ptt-reducer")
      {
        let clockF10 = 100
        Date.now = () => clockF10
        const winF10 = new Map<string, Array<(e: any) => void>>()
        const heldF10: Array<(reply: any) => void> = []
        const sentF10: any[] = []
        const inputElF10: any = { tagName: "TEXTAREA", value: "", isContentEditable: false, isConnected: true }
        vm.runInNewContext(contentJs, {
          exports: {},
          module: { exports: {} },
          require: loadContentDep54,
          Date,
          Math,
          setTimeout: () => 1,
          clearTimeout: () => {},
          window: {
            location: { href: "https://example.com/r60-f10" },
            addEventListener: (t: string, fn: any) => {
              const l = winF10.get(t) ?? []
              l.push(fn)
              winF10.set(t, l)
            },
            getSelection: () => null,
          },
          document: {
            activeElement: inputElF10,
            hidden: false,
            hasFocus: () => true,
            addEventListener: () => {},
          },
          chrome: {
            storage: {
              local: {
                get: (_k: any, cb: any) =>
                  cb({ dictationHotkeyEnabled: true, dictationHotkeyChord: "Control+Shift+Space" }),
              },
              onChanged: { addListener: () => {} },
            },
            runtime: {
              sendMessage: (msg: any, cb?: any) => {
                sentF10.push(msg)
                if (msg?.kind === "stop_locked") {
                  heldF10.push((r) => cb?.(r))
                  return undefined
                }
                cb?.({ ok: true })
                return Promise.resolve({ ok: true })
              },
              onMessage: { addListener: () => {} },
            },
          },
        })
        const fireF10 = (evType: "keydown" | "keyup") => {
          const ev = {
            code: "Space", key: " ", ctrlKey: evType === "keydown", shiftKey: evType === "keydown",
            altKey: false, metaKey: false, repeat: false, preventDefault() {}, stopPropagation() {},
          }
          winF10.get(evType)?.forEach((fn) => fn(ev))
        }
        // Double-tap -> locked
        fireF10("keydown"); clockF10 += 20; fireF10("keyup")
        clockF10 += 60
        fireF10("keydown"); clockF10 += 20; fireF10("keyup")
        // First stop_locked (held), tap 2 (enters locked on replay), then exact 300ms nested press!
        clockF10 += 60 // t=260
        fireF10("keydown"); clockF10 += 20; fireF10("keyup") // 260..280
        clockF10 += 10 // t=290
        fireF10("keydown"); clockF10 += 5; fireF10("keyup") // 290..295
        clockF10 += 5 // t=300
        fireF10("keydown"); clockF10 += 300; fireF10("keyup") // EXACT 300ms: down@300, up@600!
        clockF10 += 200 // wall clock ahead at 800
        assert.equal(heldF10.length, 1)
        heldF10.shift()!({ ok: true, convertedToDown: true, freshStart: true })
        assert.equal(heldF10.length, 1)
        const beforeNestedIdx = sentF10.length
        heldF10.shift()!({ ok: true, convertedToDown: true, freshStart: true })
        const nestedMsgs = sentF10.slice(beforeNestedIdx).filter((m) => m?.type === "voice.ptt.page_chord")
        const tickMsg = nestedMsgs.find((m) => m.kind === "tick")
        const upMsg = nestedMsgs.find((m) => m.kind === "up")
        assert.ok(tickMsg && upMsg, `R60-F10: expected tick + up for exact 300ms nested press, got ${JSON.stringify(nestedMsgs)}`)
        assert.equal(tickMsg.eventAt, 600, `R60-F10: holding tick MUST emit at exact deadline 600, got ${tickMsg.eventAt}`)
        assert.equal(upMsg.eventAt, 600)
        assert.ok(
          tickMsg.eventAt <= upMsg.eventAt,
          `R60-F10: tick.eventAt (${tickMsg.eventAt}) MUST be <= up.eventAt (${upMsg.eventAt})`,
        )
      }

      // 5. R60-F07: Modifier releases (Shift@160, Control@180 after Space@100 — in ALL key-release
      //    orderings!) MUST NOT overwrite `rec.lastUpAt` and extend an expired double-tap window!
      {
        const { readFileSync } = await import("node:fs")
        const bgSrc = readFileSync("src/background/index.ts", "utf8")
        const bgStart = bgSrc.indexOf('case "voice.ptt.page_chord":')
        assert.ok(bgStart > 0)
        const bgEnd = bgSrc.indexOf('case "voice.ptt.page_accept":', bgStart)
        const bgSnippet = bgSrc.slice(bgStart, bgEnd > bgStart ? bgEnd : bgStart + 16000)
        assert.ok(
          bgSnippet.includes("if (rec && rec.lastUpAt === undefined)"),
          "R60-F07: background MUST latch first physical release only once (`rec.lastUpAt === undefined`)",
        )
        const orders: Array<Array<{ code: string; key: string }>> = [
          [{ code: "Space", key: " " }, { code: "ShiftLeft", key: "Shift" }, { code: "ControlLeft", key: "Control" }],
          [{ code: "ControlLeft", key: "Control" }, { code: "ShiftLeft", key: "Shift" }, { code: "Space", key: " " }],
          [{ code: "ShiftLeft", key: "Shift" }, { code: "Space", key: " " }, { code: "ControlLeft", key: "Control" }],
        ]
        for (const releaseOrder of orders) {
          let clockF07 = 0
          Date.now = () => clockF07
          const winF07 = new Map<string, Array<(e: any) => void>>()
          const inputF07: any = { tagName: "TEXTAREA", value: "", isContentEditable: false, isConnected: true }
          let timerId = 0
          const timers = new Map<number, { at: number; fn: () => void }>()
          const pagePttTargets = new Map<string, any>()
          const activePagePttByTab = new Map<number, { docId: string; targetToken: string }>()
          let panelState = pttModR60.initialPtt
          const panelEffects: Array<{ effect: string; at: number }> = []
          const applyPanel = (ev: any) => {
            const res = pttModR60.reducePtt(panelState, ev)
            panelState = res.state
            if (res.effect !== "none") panelEffects.push({ effect: res.effect, at: ev.now })
          }
          // Simulated background mirroring exact `lastUpAt === undefined` guard + sidepanel reducer
          const bgHandle = (msg: any, cb?: any) => {
            if (msg?.type !== "voice.ptt.page_chord") {
              cb?.({ ok: true })
              return
            }
            let kind = msg.kind
            let convertedToDown = false
            let convertedFreshStart = false
            let convertedPriorTapUpAt: number | undefined
            if (kind === "stop_locked") {
              const latest = [...pagePttTargets.values()].at(-1)
              kind = "down"
              convertedToDown = true
              const priorDownAt = latest?.downAt
              const priorUpAt = latest?.lastUpAt
              const wasShort = typeof priorDownAt === "number" && typeof priorUpAt === "number" && priorUpAt - priorDownAt < 300
              const within = latest?.accepted === true && wasShort && msg.eventAt >= priorUpAt && msg.eventAt - priorUpAt <= 300
              convertedFreshStart = !within
              if (within) convertedPriorTapUpAt = priorUpAt
            }
            if (kind === "down") {
              const tok = `t-${pagePttTargets.size + 1}`
              // Tap 1 (t=0) busy-rejected (accepted=false), Tap 2 (t=80) accepted (accepted=true)
              const accepted = msg.eventAt >= 80
              pagePttTargets.set(tok, {
                tabId: 7,
                docId: msg.pageDocId,
                downAt: msg.eventAt,
                accepted,
              })
              activePagePttByTab.set(7, { docId: msg.pageDocId, targetToken: tok })
              if (accepted) {
                if (convertedFreshStart) panelState = pttModR60.initialPtt
                applyPanel({ type: "down", now: msg.eventAt })
              }
            } else if (kind === "up") {
              const active = activePagePttByTab.get(7)
              if (active) {
                const rec = pagePttTargets.get(active.targetToken)
                if (rec && rec.lastUpAt === undefined) rec.lastUpAt = msg.eventAt
                if (rec?.accepted) applyPanel({ type: "up", now: msg.eventAt })
              }
            } else if (kind === "tick") {
              applyPanel({ type: "tick", now: msg.eventAt })
            }
            cb?.({
              ok: true,
              ...(convertedToDown
                ? {
                    convertedToDown: true,
                    freshStart: convertedFreshStart,
                    ...(convertedPriorTapUpAt !== undefined ? { priorTapUpAt: convertedPriorTapUpAt } : {}),
                  }
                : {}),
            })
          }
          vm.runInNewContext(contentJs, {
            exports: {},
            module: { exports: {} },
            require: loadContentDep54,
            Date,
            Math,
            setTimeout: (fn: () => void, ms: number) => {
              timerId += 1
              timers.set(timerId, { at: clockF07 + Math.max(0, ms), fn })
              return timerId
            },
            clearTimeout: (id: number) => timers.delete(id),
            window: {
              location: { href: "https://example.com/r60-f07" },
              addEventListener: (t: string, fn: any) => {
                const l = winF07.get(t) ?? []
                l.push(fn)
                winF07.set(t, l)
              },
              getSelection: () => null,
            },
            document: {
              activeElement: inputF07,
              hidden: false,
              hasFocus: () => true,
              addEventListener: () => {},
            },
            chrome: {
              storage: {
                local: {
                  get: (_k: any, cb: any) =>
                    cb({ dictationHotkeyEnabled: true, dictationHotkeyChord: "Control+Shift+Space" }),
                },
                onChanged: { addListener: () => {} },
              },
              runtime: {
                sendMessage: (msg: any, cb?: any) => {
                  bgHandle(msg, cb)
                  return undefined
                },
                onMessage: { addListener: () => {} },
              },
            },
          })
          const advanceTo = (t: number) => {
            while (true) {
              let earliestId: number | null = null
              let earliestAt = Infinity
              for (const [id, entry] of timers.entries()) {
                if (entry.at <= t && entry.at < earliestAt) {
                  earliestAt = entry.at
                  earliestId = id
                }
              }
              if (earliestId == null) break
              const entry = timers.get(earliestId)!
              timers.delete(earliestId)
              clockF07 = entry.at
              entry.fn()
            }
            clockF07 = t
          }
          const fireKey = (type: "keydown" | "keyup", code: string, key: string, ctrl: boolean, shift: boolean) => {
            const ev = {
              code, key, ctrlKey: ctrl, shiftKey: shift, altKey: false, metaKey: false,
              repeat: false, preventDefault() {}, stopPropagation() {},
            }
            winF07.get(type)?.forEach((fn) => fn(ev))
          }
          // 0-20ms: busy first tap (reset undelivered)
          fireKey("keydown", "Space", " ", true, true)
          advanceTo(20)
          fireKey("keyup", "Space", " ", true, true)
          // 80-100ms: accepted second tap, then modifier releases at 160ms & 180ms
          advanceTo(80)
          fireKey("keydown", "Space", " ", true, true)
          advanceTo(100)
          fireKey("keyup", releaseOrder[0]!.code, releaseOrder[0]!.key, true, true)
          advanceTo(160)
          fireKey("keyup", releaseOrder[1]!.code, releaseOrder[1]!.key, true, false)
          advanceTo(180)
          fireKey("keyup", releaseOrder[2]!.code, releaseOrder[2]!.key, false, false)
          // 450-850ms: press chord again (>300ms after 100ms!) -> MUST hold, arm at 750ms, commit at 850ms!
          advanceTo(450)
          fireKey("keydown", "Space", " ", true, true)
          assert.equal(panelState.phase, "holding", `R60-F07 (${releaseOrder[0]!.code} first): MUST enter holding at 450ms`)
          advanceTo(850)
          fireKey("keyup", "Space", " ", true, true)
          assert.ok(
            panelEffects.some((e) => e.effect === "start" && e.at === 750),
            `R60-F07 (${releaseOrder[0]!.code} first): expected start@750, got ${JSON.stringify(panelEffects)}`,
          )
          assert.ok(
            panelEffects.some((e) => e.effect === "commit" && e.at === 850),
            `R60-F07 (${releaseOrder[0]!.code} first): expected commit@850, got ${JSON.stringify(panelEffects)}`,
          )
        }
      }

      // 6. R60-F08: Delayed `stop_locked` promotion reply arriving AFTER `pagehide` OR `beforeunload`
      //    MUST NOT replay queued events or start recording!
      for (const departEvent of ["pagehide", "beforeunload"] as const) {
        let clockF08 = 0
        Date.now = () => clockF08
        const winF08 = new Map<string, Array<(e: any) => void>>()
        const inputF08: any = { tagName: "TEXTAREA", value: "", isContentEditable: false, isConnected: true }
        let timerId = 0
        const timers = new Map<number, { at: number; fn: () => void }>()
        const heldF08: Array<(reply: any) => void> = []
        const sentAfterDepart: any[] = []
        let departed = false
        vm.runInNewContext(contentJs, {
          exports: {},
          module: { exports: {} },
          require: loadContentDep54,
          Date,
          Math,
          setTimeout: (fn: () => void, ms: number) => {
            timerId += 1
            timers.set(timerId, { at: clockF08 + Math.max(0, ms), fn })
            return timerId
          },
          clearTimeout: (id: number) => timers.delete(id),
          window: {
            location: { href: `https://example.com/r60-f08-${departEvent}` },
            addEventListener: (t: string, fn: any) => {
              const l = winF08.get(t) ?? []
              l.push(fn)
              winF08.set(t, l)
            },
            getSelection: () => null,
          },
          document: {
            activeElement: inputF08,
            hidden: false,
            hasFocus: () => true,
            addEventListener: () => {},
          },
          chrome: {
            storage: {
              local: {
                get: (_k: any, cb: any) =>
                  cb({ dictationHotkeyEnabled: true, dictationHotkeyChord: "Control+Shift+Space" }),
              },
              onChanged: { addListener: () => {} },
            },
            runtime: {
              sendMessage: (msg: any, cb?: any) => {
                if (departed) sentAfterDepart.push(msg)
                if (msg?.kind === "stop_locked") {
                  heldF08.push((r) => cb?.(r))
                  return undefined
                }
                cb?.({ ok: true })
                return Promise.resolve({ ok: true })
              },
              onMessage: { addListener: () => {} },
            },
          },
        })
        const fireF08 = (type: "keydown" | "keyup") => {
          const ev = {
            code: "Space", key: " ", ctrlKey: type === "keydown", shiftKey: type === "keydown",
            altKey: false, metaKey: false, repeat: false, preventDefault() {}, stopPropagation() {},
          }
          winF08.get(type)?.forEach((fn) => fn(ev))
        }
        // Step 1: 0-20ms & 80-100ms double-tap -> page enters locked
        fireF08("keydown"); clockF08 = 20; fireF08("keyup")
        clockF08 = 80; fireF08("keydown"); clockF08 = 100; fireF08("keyup")
        // Step 3: 180-200ms press & release, holding stop_locked promotion reply
        clockF08 = 180; fireF08("keydown"); clockF08 = 200; fireF08("keyup")
        assert.equal(heldF08.length, 1)
        // Step 4: 550ms queue another down while promotion reply is still pending
        clockF08 = 550; fireF08("keydown")
        // Step 5: 560ms dispatch pagehide / beforeunload
        clockF08 = 560
        departed = true
        winF08.get(departEvent)?.forEach((fn) => fn({}))
        assert.ok(
          sentAfterDepart.some((m) => m?.kind === "blur" && m?.departing === true),
          `R60-F08 (${departEvent}): departure MUST emit departing blur immediately`,
        )
        // Step 6: 610ms delayed promotion reply arrives
        clockF08 = 610
        heldF08.shift()!({ ok: true, convertedToDown: true, freshStart: true })
        // Step 7: 960ms flush any remaining timers
        clockF08 = 960
        for (const [id, entry] of [...timers.entries()]) {
          if (entry.at <= clockF08) {
            timers.delete(id)
            entry.fn()
          }
        }
        const postDepartStarts = sentAfterDepart.filter(
          (m) => m?.type === "voice.ptt.page_chord" && (m.kind === "down" || m.kind === "tick"),
        )
        assert.equal(
          postDepartStarts.length,
          0,
          `R60-F08 (${departEvent}): delayed promotion reply after departure MUST emit 0 down/tick events, got ${JSON.stringify(postDepartStarts)}`,
        )
      }

      // 7. R59-P1-08 extra coverage: An unrelated OTHER-DOCUMENT page `down` arriving during an
      //    active page-bound locked session MUST NOT disturb the locked session and MUST send
      //    `voice.ptt.page_reset` back to the unrelated document!
      {
        let clockOther = 3_100_000
        Date.now = () => clockOther
        const uiOther = harness(undefined, true)
        const stOther = makeState("thread-r60-other", {
          dictationHotkeyEnabled: true,
          dictationHotkeyChord: "Control+Shift+Space",
          voiceModel: { sttEngine: "browser" },
        })
        const txtOther = { current: "" }
        uiOther.renderComposerAs("sidepanel", stOther, { textRef: txtOther, setText() {}, threadBusy: false })
        const docA1 = { tabId: 301, url: "https://a.example.com/doc", docId: "doc-A", targetToken: "tok-A1", gestureId: "g-A1" }
        const docA2 = { tabId: 301, url: "https://a.example.com/doc", docId: "doc-A", targetToken: "tok-A2", gestureId: "g-A2" }
        const docB = { tabId: 302, url: "https://b.example.com/doc", docId: "doc-B", targetToken: "tok-B", gestureId: "g-B" }
        uiOther.emit({ type: "voice.ptt.from_page", kind: "down", tabId: 301, eventAt: clockOther, pageAuthoritative: true, targetToken: "tok-A1", pageTarget: docA1 })
        await settle()
        clockOther += 20
        uiOther.emit({ type: "voice.ptt.from_page", kind: "up", tabId: 301, eventAt: clockOther, pageAuthoritative: true, targetToken: "tok-A1", pageTarget: docA1 })
        await settle()
        clockOther += 60
        uiOther.emit({ type: "voice.ptt.from_page", kind: "down", tabId: 301, eventAt: clockOther, pageAuthoritative: true, targetToken: "tok-A2", pageTarget: docA2 })
        await settle()
        clockOther += 20
        uiOther.emit({ type: "voice.ptt.from_page", kind: "up", tabId: 301, eventAt: clockOther, pageAuthoritative: true, targetToken: "tok-A2", pageTarget: docA2 })
        await settle()
        uiOther.speechInstances.forEach((s) => s.onstart?.())
        assert.equal(
          uiOther.renderComposerAs("sidepanel", stOther, { textRef: txtOther, setText() {}, threadBusy: false }).pttLocked,
          true,
          "R59-P1-08: docA double-tap MUST enter locked state",
        )
        const speechCountBefore = uiOther.speechInstances.length
        const sentBeforeOther = uiOther.sent.length
        clockOther += 100
        uiOther.emit({ type: "voice.ptt.from_page", kind: "down", tabId: 302, eventAt: clockOther, pageAuthoritative: true, targetToken: "tok-B", pageTarget: docB })
        await settle()
        assert.equal(
          uiOther.renderComposerAs("sidepanel", stOther, { textRef: txtOther, setText() {}, threadBusy: false }).pttLocked,
          true,
          "R59-P1-08: unrelated other-doc down MUST keep docA locked session alive",
        )
        assert.equal(uiOther.speechInstances.length, speechCountBefore)
        assert.ok(
          uiOther.sent
            .slice(sentBeforeOther)
            .some((m: any) => m?.type === "voice.ptt.page_reset" && m?.tabId === 302 && m?.docId === "doc-B"),
          `R59-P1-08: unrelated other-doc down MUST receive voice.ptt.page_reset, got ${JSON.stringify(uiOther.sent.slice(sentBeforeOther))}`,
        )
      }

      // 8. R62-P1-04: Cross-view `page_reset` -> `Space@100` -> `reset@110` -> `page_accept@120`
      //    -> `Shift@160` -> `Control@180` -> `press@450` -> `start@750` -> `commit@850`
      //    replayed through the ACTUAL production `handleRuntimeMessage` (`src/background/index.ts`),
      //    compiled `src/contents/voice-ptt.ts`, and `src/sidepanel/voice/ptt-reducer.ts`!
      {
        const bgFile = path.resolve(process.cwd(), "src/background/index.ts")
        const bgRaw = fs.readFileSync(bgFile, "utf8")
        const bgSource = ts.createSourceFile(bgFile, bgRaw, ts.ScriptTarget.Latest, true)
        const handlerNode = bgSource.statements.find(
          (n) => ts.isFunctionDeclaration(n) && n.name?.text === "handleRuntimeMessage",
        )
        const stripNode = bgSource.statements.find(
          (n) => ts.isFunctionDeclaration(n) && n.name?.text === "stripUrlFragment",
        )
        assert.ok(handlerNode && stripNode, "R62-P1-04: failed to locate production handleRuntimeMessage")
        const bgJs = ts.transpileModule(
          `const pagePttTargets = new Map(); const activePagePttByTab = new Map(); const claimedPagePttGestures = new Map(); const usedPagePttSessions = new Set();\n${stripNode!.getText(bgSource)}\n${handlerNode!.getText(bgSource)}\nreturn handleRuntimeMessage`,
          { compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.CommonJS } },
        ).outputText

        let clock62 = 0
        Date.now = () => clock62
        const extId = "ext-r62-p1-04"
        const tabId = 77
        const pageSender = { tab: { id: tabId, url: "https://docs.example/r62" }, url: "https://docs.example/r62" }
        const extSender = { id: extId, url: `chrome-extension://${extId}/sidepanel.html` }

        const contentRaw = fs.readFileSync(path.resolve(process.cwd(), "src/contents/voice-ptt.ts"), "utf8")
        const contentJs = ts.transpileModule(contentRaw, {
          compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.CommonJS },
        }).outputText
        const hotkeyMod62 = await import("../src/sidepanel/voice/hotkey-chord")
        const insertMod62 = await import("../src/sidepanel/voice/insert-target")
        const pttMod62 = await import("../src/sidepanel/voice/ptt-reducer")

        const tabListeners: Array<(msg: any, sender?: any, sendResponse?: (r?: any) => void) => void> = []
        const delayedTabMsgs: Array<{ deliverAt: number; msg: any }> = []
        let panelState = pttMod62.initialPtt
        let panelActiveTarget: any = null
        const panelEffects: Array<{ effect: string; at: number }> = []
        const bgBroadcasts: any[] = []
        let secondDownToken = ""
        let secondDownMeta: any = null
        const runPanelEvent = (m: any) => {
          if (m?.type !== "voice.ptt.from_page") return
          if (m.kind === "down") {
            // Tap 1 (`t=0`) rejected by busy view; Tap 2 (`t=80`) accepted by idle view at `t=120`!
            if (m.eventAt === 0) return
            if (m.eventAt === 80) {
              secondDownToken = m.pageTarget?.targetToken || ""
              secondDownMeta = m.pageTarget
            }
            if (m.freshStart === true) {
              panelState = pttMod62.initialPtt
            }
            panelActiveTarget = m.pageTarget
            const res = pttMod62.reducePtt(panelState, { type: "down", now: m.eventAt })
            panelState = res.state
            if (res.effect !== "none") panelEffects.push({ effect: res.effect, at: m.eventAt })
            return
          }
          if (m.kind === "up" || m.kind === "tick") {
            if (
              panelActiveTarget &&
              m.targetToken &&
              panelActiveTarget.targetToken &&
              m.targetToken !== panelActiveTarget.targetToken
            ) {
              return
            }
            const res = pttMod62.reducePtt(panelState, { type: m.kind, now: m.eventAt })
            panelState = res.state
            if (res.effect !== "none") panelEffects.push({ effect: res.effect, at: m.eventAt })
          }
        }

        const bgRouter = new Function("chrome", bgJs)({
          runtime: {
            id: extId,
            sendMessage: (m: any) => {
              bgBroadcasts.push(m)
              runPanelEvent(m)
            },
          },
          tabs: {
            sendMessage: (_tid: number, msg: any) => {
              // Simulate Codex's exact delayed reset delivery:
              // Tap 1 reset stays delayed; Tap 2 reset (sent at 95ms) arrives at 110ms;
              // Restore (sent at 120ms) arrives immediately.
              if (msg?.type === "voice.ptt.reset") {
                if (clock62 < 50) {
                  delayedTabMsgs.push({ deliverAt: 9999, msg })
                } else {
                  delayedTabMsgs.push({ deliverAt: 110, msg })
                }
              } else {
                tabListeners.forEach((fn) => fn(msg, {}, () => {}))
              }
              return Promise.resolve()
            },
          },
        })

        const win62 = new Map<string, Array<(e: any) => void>>()
        let timerId62 = 0
        const timers62 = new Map<number, { at: number; fn: () => void }>()
        const input62: any = { tagName: "TEXTAREA", value: "", isContentEditable: false, isConnected: true }
        const FakeDate62 = class extends Date {
          static override now() {
            return clock62
          }
        }
        vm.runInNewContext(contentJs, {
          exports: {},
          module: { exports: {} },
          require: (id: string) => {
            if (id.includes("hotkey-chord")) return hotkeyMod62
            if (id.includes("insert-target")) return insertMod62
            if (id.includes("ptt-reducer")) return pttMod62
            throw new Error(`unexpected require: ${id}`)
          },
          Date: FakeDate62,
          Math,
          Event: class {},
          setTimeout: (fn: () => void, ms?: number) => {
            const id = ++timerId62
            timers62.set(id, { at: clock62 + Math.max(0, ms ?? 0), fn })
            return id
          },
          clearTimeout: (id: number) => {
            timers62.delete(id)
          },
          window: {
            location: { href: "https://docs.example/r62" },
            addEventListener: (t: string, fn: (e: any) => void) => {
              const list = win62.get(t) ?? []
              list.push(fn)
              win62.set(t, list)
            },
            getSelection: () => null,
          },
          document: {
            hidden: false,
            activeElement: input62,
            hasFocus: () => true,
            addEventListener: () => {},
          },
          chrome: {
            storage: {
              local: {
                get: (_k: any, cb: (r: any) => void) =>
                  cb({ dictationHotkeyEnabled: true, dictationHotkeyChord: "Control+Shift+Space" }),
              },
              onChanged: { addListener: () => {} },
            },
            runtime: {
              onMessage: {
                addListener: (fn: (m: any) => void) => tabListeners.push(fn),
              },
              sendMessage: (msg: any, cb?: (r: any) => void) => {
                if (msg?.type === "voice.ptt.get_config") {
                  cb?.({ ok: true, enabled: true, chord: "Control+Shift+Space" })
                  return
                }
                bgRouter(msg, (r: any) => cb?.(r), pageSender)
              },
            },
          },
        })

        const fireKey = (type: "keydown" | "keyup", code: string, key: string, mods = true) => {
          const ev = {
            code,
            key,
            ctrlKey: mods,
            shiftKey: mods,
            altKey: false,
            metaKey: false,
            repeat: false,
            target: input62,
            preventDefault() {},
            stopPropagation() {},
          }
          win62.get(type)?.forEach((fn) => fn(ev))
        }
        const flushAt = (t: number) => {
          clock62 = t
          // Deliver any scheduled tab messages due at `<= t`
          for (let i = delayedTabMsgs.length - 1; i >= 0; i -= 1) {
            if (delayedTabMsgs[i]!.deliverAt <= t) {
              const item = delayedTabMsgs.splice(i, 1)[0]!
              tabListeners.forEach((fn) => fn(item.msg, {}, () => {}))
            }
          }
          // Run any due content-script timers
          let progressed = true
          while (progressed) {
            progressed = false
            for (const [id, entry] of [...timers62.entries()]) {
              if (entry.at <= t) {
                timers62.delete(id)
                entry.fn()
                progressed = true
              }
            }
          }
        }

        // 0-20ms: First tap rejected by busy view, reset delayed
        clock62 = 0
        fireKey("keydown", "Space", " ")
        const firstDownToken = bgBroadcasts.find((m) => m?.kind === "down" && m.eventAt === 0)?.pageTarget?.targetToken
        assert.ok(firstDownToken)
        clock62 = 20
        fireKey("keyup", "Space", " ")
        bgRouter(
          { type: "voice.ptt.page_reset", tabId, targetToken: firstDownToken },
          () => {},
          extSender,
        )
        await Promise.resolve()

        // 80ms: Second down (idle view enters holding)
        flushAt(80)
        fireKey("keydown", "Space", " ")
        assert.ok(secondDownToken && secondDownMeta, "R62-P1-04: expected secondDownToken")

        // 95ms: Busy sibling sends page_reset(t2) -> microtask clears activePagePttByTab
        flushAt(95)
        bgRouter(
          {
            type: "voice.ptt.page_reset",
            tabId,
            docId: secondDownMeta.docId,
            gestureId: secondDownMeta.gestureId,
            targetToken: secondDownToken,
          },
          () => {},
          extSender,
        )
        await Promise.resolve()

        // 100ms: Space released while activePagePttByTab is temporarily absent!
        flushAt(100)
        fireKey("keyup", "Space", " ")

        // 110ms: Reset reaches content script
        flushAt(110)

        // 120ms: Idle view sends page_accept(t2) -> restores activePagePttByTab & sends restore
        flushAt(120)
        bgRouter(
          {
            type: "voice.ptt.page_accept",
            targetToken: secondDownToken,
            docId: secondDownMeta.docId,
            gestureId: secondDownMeta.gestureId,
            locked: false,
          },
          () => {},
          extSender,
        )

        // 160ms: Shift released, 180ms: Control released
        flushAt(160)
        fireKey("keyup", "ShiftLeft", "Shift", false)
        flushAt(180)
        fireKey("keyup", "ControlLeft", "Control", false)

        // 450ms: New press (350ms after Space@100 > 300ms double-tap window -> MUST be freshStart!)
        flushAt(450)
        fireKey("keydown", "Space", " ")

        // 750ms: Hold activation tick -> MUST emit `start@750`
        flushAt(750)

        // 850ms: Physical release -> MUST emit `commit@850` (NOT discard!)
        flushAt(850)
        fireKey("keyup", "Space", " ")

        // Tap 2 (`80..100ms`) is a short tap (`discard@100`), then `450..850ms` MUST be a
        // fresh hold (`start@750` + `commit@850`, NEVER discarded by a Shift@160 extended window)!
        assert.deepEqual(
          panelEffects,
          [
            { effect: "discard", at: 100 },
            { effect: "start", at: 750 },
            { effect: "commit", at: 850 },
          ],
          `R62-P1-04: cross-view reset race MUST preserve Space@100 release and emit start@750 + commit@850, got ${JSON.stringify(panelEffects)}`,
        )

        // 9. R63-P1-04: Exact delayed-restore ordering through the REAL production
        //    `useComposerVoice` hook (`harness(undefined, true)`) + production
        //    `handleRuntimeMessage` (`src/background/index.ts`) + compiled `voice-ptt.ts`:
        //    95ms busy reset -> 97ms reset arrives -> 100ms Space up buffered locally ->
        //    120ms T2 accepted (`locked=false`, restore delayed until 460ms) -> 160/180ms
        //    modifiers -> 450ms new press promotes to fresh T3 -> 460ms old T2 restore
        //    arrives -> 750ms T3 tick MUST start speech recognition -> 850ms T3 release
        //    MUST stop/commit (NOT stay stranded in `holding` on T2)!
        {
          let clock63 = 4_200_000
          Date.now = () => clock63
          const extId63 = "ext-r63-p1-04"
          const tabId63 = 88
          const pageSender63 = { tab: { id: tabId63, url: "https://docs.example/r63" }, url: "https://docs.example/r63" }
          const extSender63 = { id: extId63, url: `chrome-extension://${extId63}/sidepanel.html` }

          const ui63 = harness(undefined, true)
          const st63 = makeState("thread-r63-p1-04", {
            dictationHotkeyEnabled: true,
            dictationHotkeyChord: "Control+Shift+Space",
            voiceModel: { sttEngine: "browser" },
          })
          const txt63 = { current: "" }
          ui63.renderComposerAs("sidepanel", st63, { textRef: txt63, setText() {}, threadBusy: false })
          await settle()

          const tabListeners63: Array<(msg: any, sender?: any, sendResponse?: (r?: any) => void) => void> = []
          const delayedTabMsgs63: Array<{ deliverAt: number; msg: any }> = []
          const bgBroadcasts63: any[] = []
          let t2Meta63: any = null

          const bgRouter63 = new Function("chrome", bgJs)({
            runtime: {
              id: extId63,
              sendMessage: (m: any) => {
                bgBroadcasts63.push(m)
                if (m?.type === "voice.ptt.from_page") {
                  // Tap 1 (offset 0) rejected by busy view only; Tap 2 (offset 80) & T3 (offset 450+) go to real hook!
                  if (m.kind === "down" && m.eventAt === 4_200_000) return
                  if (m.kind === "down" && m.eventAt === 4_200_080) {
                    t2Meta63 = m.pageTarget
                  }
                  ui63.emit(m)
                }
              },
            },
            tabs: {
              sendMessage: (_tid: number, msg: any) => {
                if (msg?.type === "voice.ptt.reset") {
                  if (clock63 < 4_200_050) {
                    delayedTabMsgs63.push({ deliverAt: 4_209_999, msg })
                  } else {
                    delayedTabMsgs63.push({ deliverAt: 4_200_097, msg })
                  }
                } else if (msg?.type === "voice.ptt.restore") {
                  delayedTabMsgs63.push({ deliverAt: 4_200_460, msg })
                } else {
                  tabListeners63.forEach((fn) => fn(msg, {}, () => {}))
                }
                return Promise.resolve()
              },
            },
          })

          const win63 = new Map<string, Array<(e: any) => void>>()
          let timerId63 = 0
          const timers63 = new Map<number, { at: number; fn: () => void }>()
          const input63: any = { tagName: "TEXTAREA", value: "", isContentEditable: false, isConnected: true }
          const FakeDate63 = class extends Date {
            static override now() {
              return clock63
            }
          }
          vm.runInNewContext(contentJs, {
            exports: {},
            module: { exports: {} },
            require: (id: string) => {
              if (id.includes("hotkey-chord")) return hotkeyMod62
              if (id.includes("insert-target")) return insertMod62
              if (id.includes("ptt-reducer")) return pttMod62
              throw new Error(`unexpected require: ${id}`)
            },
            Date: FakeDate63,
            Math,
            Event: class {},
            setTimeout: (fn: () => void, ms?: number) => {
              const id = ++timerId63
              timers63.set(id, { at: clock63 + Math.max(0, ms ?? 0), fn })
              return id
            },
            clearTimeout: (id: number) => {
              timers63.delete(id)
            },
            window: {
              location: { href: "https://docs.example/r63" },
              addEventListener: (t: string, fn: (e: any) => void) => {
                const list = win63.get(t) ?? []
                list.push(fn)
                win63.set(t, list)
              },
              getSelection: () => null,
            },
            document: {
              hidden: false,
              activeElement: input63,
              hasFocus: () => true,
              addEventListener: () => {},
            },
            chrome: {
              storage: {
                local: {
                  get: (_k: any, cb: (r: any) => void) =>
                    cb({ dictationHotkeyEnabled: true, dictationHotkeyChord: "Control+Shift+Space" }),
                },
                onChanged: { addListener: () => {} },
              },
              runtime: {
                onMessage: {
                  addListener: (fn: (m: any, s?: any, cb?: any) => void) => tabListeners63.push(fn),
                },
                sendMessage: (msg: any, cb?: (r: any) => void) => {
                  if (msg?.type === "voice.ptt.get_config") {
                    cb?.({ ok: true, enabled: true, chord: "Control+Shift+Space" })
                    return
                  }
                  bgRouter63(msg, (r: any) => cb?.(r), pageSender63)
                },
              },
            },
          })

          const fire63 = (type: "keydown" | "keyup", code: string, key: string, mods = true) => {
            const ev = {
              code,
              key,
              ctrlKey: mods,
              shiftKey: mods,
              altKey: false,
              metaKey: false,
              repeat: false,
              target: input63,
              preventDefault() {},
              stopPropagation() {},
            }
            win63.get(type)?.forEach((fn) => fn(ev))
          }
          const flush63 = (offsetMs: number) => {
            clock63 = 4_200_000 + offsetMs
            for (let i = delayedTabMsgs63.length - 1; i >= 0; i -= 1) {
              if (delayedTabMsgs63[i]!.deliverAt <= clock63) {
                const item = delayedTabMsgs63.splice(i, 1)[0]!
                tabListeners63.forEach((fn) => fn(item.msg, {}, () => {}))
              }
            }
            let progressed = true
            while (progressed) {
              progressed = false
              for (const [id, entry] of [...timers63.entries()]) {
                if (entry.at <= clock63) {
                  timers63.delete(id)
                  entry.fn()
                  progressed = true
                }
              }
            }
          }

          // 0-20ms: Tap 1 rejected by busy view
          flush63(0)
          fire63("keydown", "Space", " ")
          const t1Tok = bgBroadcasts63.find((m) => m?.kind === "down" && m.eventAt === 4_200_000)?.pageTarget?.targetToken
          assert.ok(t1Tok)
          flush63(20)
          fire63("keyup", "Space", " ")
          bgRouter63({ type: "voice.ptt.page_reset", tabId: tabId63, targetToken: t1Tok }, () => {}, extSender63)
          await Promise.resolve()

          // 80ms: Tap 2 down -> real idle `useComposerVoice` hook enters `holding` on T2
          flush63(80)
          fire63("keydown", "Space", " ")
          assert.ok(t2Meta63, "R63-P1-04: expected T2 metadata")
          await settle()

          // 95ms: Busy sibling sends T2 reset
          flush63(95)
          bgRouter63(
            {
              type: "voice.ptt.page_reset",
              tabId: tabId63,
              docId: t2Meta63.docId,
              gestureId: t2Meta63.gestureId,
              targetToken: t2Meta63.targetToken,
            },
            () => {},
            extSender63,
          )
          await Promise.resolve()

          // 97ms: Reset reaches content script BEFORE Space release
          flush63(97)
          // 100ms: Space released (buffered locally while suspended!)
          flush63(100)
          fire63("keyup", "Space", " ")
          // 120ms: T2 accepted with locked=false; restore delayed until 460ms
          flush63(120)
          bgRouter63(
            {
              type: "voice.ptt.page_accept",
              targetToken: t2Meta63.targetToken,
              docId: t2Meta63.docId,
              gestureId: t2Meta63.gestureId,
              locked: false,
            },
            () => {},
            extSender63,
          )
          // 160/180ms: Modifier releases
          flush63(160)
          fire63("keyup", "ShiftLeft", "Shift", false)
          flush63(180)
          fire63("keyup", "ControlLeft", "Control", false)
          // 450ms: New press promotes to fresh T3 while real hook is still `holding` on T2!
          flush63(450)
          fire63("keydown", "Space", " ")
          await settle()
          // 460ms: Delayed old T2 restore arrives
          flush63(460)
          // 750ms: T3 hold tick MUST start real speech recognition!
          const speechBefore750 = ui63.speechInstances.length
          flush63(750)
          await settle()
          assert.equal(
            ui63.speechInstances.length,
            speechBefore750 + 1,
            "R63-P1-04: real production useComposerVoice hook MUST adopt fresh T3 and start recording at tick@750",
          )
          const activeSpeech63 = ui63.speechInstances.at(-1)!
          activeSpeech63.onstart?.()
          // 850ms: T3 release MUST stop/commit the active speech recognition!
          flush63(850)
          fire63("keyup", "Space", " ")
          await settle()
          assert.equal(
            activeSpeech63.stopped,
            true,
            "R63-P1-04: T3 release at 850ms MUST stop/commit recording instead of being rejected by stale T2 target",
          )
        }
      }
    } finally {
      Date.now = prevNow
    }
  }
})
