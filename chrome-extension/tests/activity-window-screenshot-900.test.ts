import test from 'node:test'
import assert from 'node:assert/strict'
import { selectWindowFrame } from '../src/sidepanel/components/personal-workspace/WindowScreenshotImport'

test('one-shot import reads only a verified window frame and releases the stream before returning a preview', async () => {
  const navigatorBefore = Object.getOwnPropertyDescriptor(globalThis, 'navigator')
  const documentBefore = Object.getOwnPropertyDescriptor(globalThis, 'document')
  let surface: string | undefined = 'window', stops = 0, draws = 0
  let frame: () => void
  let mutate: () => void = () => {}
  let audio = false, requests = 0
  let payload = 'AA=='
  const track = Object.assign(new EventTarget(), { readyState: 'live', muted: false, getSettings: () => ({ displaySurface: surface }), stop: () => { stops++ } })
  const media = { getDisplayMedia: async (options: DisplayMediaStreamOptions) => {
    requests++
    assert.equal(options.audio, false)
    assert.equal((options.video as MediaTrackConstraints).displaySurface, 'window')
    return { getVideoTracks: () => [track], getTracks: () => audio ? [track, {stop() {stops++}}] : [track] }
  } }
  const video = { videoWidth: 800, videoHeight: 600, srcObject: null, muted: true,
    requestVideoFrameCallback: (fn: () => void) => { frame = fn; return 1 }, cancelVideoFrameCallback() {},
    play: async () => { queueMicrotask(() => { mutate(); frame() }) } }
  const canvas = { getContext: () => ({ drawImage: () => { draws++ } }), toDataURL: () => 'data:image/png;base64,' + payload }
  try {
    Object.defineProperty(globalThis, 'navigator', { configurable: true, value: { mediaDevices: media } })
    Object.defineProperty(globalThis, 'document', { configurable: true, value: { createElement: (type: string) => type === 'video' ? video : canvas } })
    const signal = new AbortController().signal
    assert.match(await selectWindowFrame(signal), /^data:image\/png;base64,/)
    assert.equal(video.srcObject, null)
    for (surface of ['monitor', 'browser', undefined]) assert.match(await selectWindowFrame(signal).then(() => '', e => e.message), /单个窗口/)
    surface = 'window'
    assert.equal(await selectWindowFrame(AbortSignal.abort()).then(() => '', e => e.name), 'AbortError')
    assert.equal(draws, 1)
    assert.equal(stops, 4)
    assert.equal(requests,4)
    audio = true
    assert.match(await selectWindowFrame(signal).then(() => '', e => e.message), /单个窗口/)
    audio = false
    assert.equal(stops,6)
    mutate = () => { surface = 'monitor' }
    assert.match(await selectWindowFrame(signal).then(() => '', e => e.message), /单窗画面/)
    assert.equal(stops,7)
    assert.equal(draws,1)
    surface = 'window'
    const cancel = new AbortController()
    mutate = () => cancel.abort()
    assert.match(await selectWindowFrame(cancel.signal).then(() => '', e => e.message), /取消/)
    assert.equal(stops,8)
    assert.equal(draws,1)
    mutate = () => {}
    const four = 4 * 1024 * 1024
    payload = 'A'.repeat(Math.ceil(four / 3) * 4 - 2) + '=='
    assert.ok(await selectWindowFrame(signal,4))
    payload = payload.slice(0,-2) + 'A='
    assert.match(await selectWindowFrame(signal,4).then(() => '', e => e.message), /4 MiB/)
    assert.ok(await selectWindowFrame(signal))
    assert.equal(stops,11)
  } finally {
    if (navigatorBefore) Object.defineProperty(globalThis, 'navigator', navigatorBefore)
    else Reflect.deleteProperty(globalThis, 'navigator')
    if (documentBefore) Object.defineProperty(globalThis, 'document', documentBefore)
    else Reflect.deleteProperty(globalThis, 'document')
  }
})
