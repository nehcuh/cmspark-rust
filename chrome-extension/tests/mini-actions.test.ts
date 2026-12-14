import test from 'node:test'
import assert from 'node:assert/strict'
import fs from 'node:fs'
import { createMiniRelay, miniPagePath } from '../src/background/mini-actions'
import { MINI_PRIVATE_PORT, requestMini } from '../src/utils/mini-request'
import { requestActivity } from '../src/sidepanel/components/personal-workspace/activity-request'

test('each quick action opens its intended page and only region actions require a ticket', () => {
  const ticket = '93d60098-db73-4ffe-b4ae-e504fbab63a8'
  assert.equal(miniPagePath('mini_search', undefined), 'tabs/mini.html?view=search')
  assert.equal(miniPagePath('mini_translate', undefined), 'tabs/mini.html?view=translate')
  assert.equal(miniPagePath('mini_meeting', undefined), 'tabs/workspace.html?view=meeting')
  const meeting = 'mtg_history_955'
  const page = new URL(miniPagePath('mini_meeting', undefined, meeting)!, 'chrome-extension://test')
  assert.equal(page.pathname, '/tabs/workspace.html')
  assert.equal(page.searchParams.get('view'), 'meeting')
  assert.equal(page.searchParams.get('meeting'), meeting)
  let invalidMeeting: unknown
  try { miniPagePath('mini_meeting', undefined, '../other') } catch (error) { invalidMeeting = error }
  assert.equal((invalidMeeting as Error | undefined)?.message, '会议编号无效')
  const refusesWindow = (path: () => unknown) => {
    let message = ''
    try { path() } catch (error) { message = (error as Error).message }
    assert.match(message, /单窗截图入口无效/)
  }
  for (const action of ['ask', 'ocr', 'capture', 'translate_image']) {
    assert.equal(miniPagePath('mini_' + action, ticket), 'tabs/mini.html?view=' + action + '#' + ticket)
    assert.equal(miniPagePath('mini_' + action, undefined, undefined, true), 'tabs/mini.html?view=' + action + '&source=window')
    refusesWindow(() => miniPagePath('mini_' + action, ticket, undefined, true))
    refusesWindow(() => miniPagePath('mini_' + action, undefined, 'meeting', true))
    refusesWindow(() => miniPagePath('mini_' + action, undefined, undefined, 'true'))
    let invalid = false
    try { miniPagePath('mini_' + action, 'not-a-ticket') } catch { invalid = true }
    assert.equal(invalid, true)
  }
  for (const target of ['mini_ocr&source=other', 'mini_todo', 'mini_meeting', 'mini_search', 'mini_translate', 'screenshot_todo', 'panel']) {
    refusesWindow(() => miniPagePath(target, undefined, undefined, true))
  }
  assert.equal(miniPagePath('mini_todo', ticket), 'tabs/workspace.html?view=todos&capture=todo#todos/capture/mini/' + ticket)
  assert.equal(miniPagePath('screenshot_todo', undefined), undefined)
})

test('private results go back to the requesting extension page and never get forwarded as broadcasts', () => {
  const runtime = { id: 'test', getURL: (path: string) => 'chrome-extension://test/' + path }
  const previous = Object.getOwnPropertyDescriptor(globalThis, 'chrome')
  Object.defineProperty(globalThis, 'chrome', { configurable: true, value: { runtime } })
  try {
    const relay = createMiniRelay()
    const replies: any[] = [], outbound: any[] = []
    const request = (url: string, op: string, action = 'ask', frameId = 0) => relay.request({ type: 'mini.request', op, action }, { id: 'test', url, frameId }, r => replies.push(r), f => { outbound.push(f); return true })
    assert.equal(request('https://outside.test', 'claim'), false)
    assert.equal(request(runtime.getURL('tabs/workspace.html'), 'ask'), false)
    assert.equal(request(runtime.getURL('tabs/mini.html'), 'ask', 'ask', 1), false)
    assert.equal(outbound.length, 0)
    assert.equal(request(runtime.getURL('tabs/mini.html?view=ask'), 'claim'), true)
    const result = { type: 'mini.result', id: outbound[0].id, ok: true, image_base64: 'test-png' }
    assert.equal(relay.receive(result), true)
    assert.deepEqual(replies.at(-1), result)
    assert.equal(relay.receive(result), true)
    assert.equal(replies.length, 4)
    assert.equal(request(runtime.getURL('tabs/workspace.html?view=todos'), 'claim', 'todo'), true)
    relay.disconnect()
    assert.equal(replies.at(-1).ok, false)
  } finally {
    if (previous) Object.defineProperty(globalThis, 'chrome', previous)
    else Reflect.deleteProperty(globalThis, 'chrome')
  }
})

test('Mini PNG and confirmed todo import use only a dedicated request port in both directions', async () => {
  const recorded = JSON.parse(fs.readFileSync('tests/fixtures/activity-752.json', 'utf8')).state
  const relay = createMiniRelay()
  function events() {
    const listeners = new Set<(value?: any) => void>()
    return {
      addListener: (fn: (value?: any) => void) => listeners.add(fn),
      removeListener: (fn: (value?: any) => void) => listeners.delete(fn),
      emit: (value?: any) => { for (const fn of listeners) fn(value) },
    }
  }
  const frames: any[] = []
  let page = 'tabs/mini.html'
  const runtime = {
    id: 'test', getURL: (part: string) => 'chrome-extension://test/' + part,
    sendMessage: () => assert.fail('private image must not enter runtime messaging'),
    connect({ name }: { name: string }) {
      assert.equal(name, MINI_PRIVATE_PORT)
      const upstream = events(), downstream = events(), closed = events()
      const server = { sender: { id: 'test', url: runtime.getURL(page), frameId: 0 }, onDisconnect: closed, onMessage: upstream, postMessage: downstream.emit }
      relay.attach(server as unknown as chrome.runtime.Port, frame => {
        frames.push(frame)
        const result = frame.type === 'activity.import' ? { ...recorded, source_id: 'saved' } : { type: 'mini.result', ok: true, text: 'recognized' }
        queueMicrotask(() => assert.equal(relay.receive({ ...result, id: frame.id }), true))
        return true
      })
      return { onMessage: downstream, onDisconnect: closed, disconnect: () => closed.emit(), postMessage: upstream.emit }
    },
  }
  const previous = Object.getOwnPropertyDescriptor(globalThis, 'chrome')
  Object.defineProperty(globalThis, 'chrome', { configurable: true, value: { runtime } })
  try {
    assert.equal((await requestMini('ocr', { image_base64: 'selected' })).text, 'recognized')
    page = 'tabs/workspace.html'
    const saved = await requestActivity('activity.import', { image_base64: 'selected', expected_model_target: 'confirmed' })
    assert.equal(saved.source_id, 'saved')
    assert.deepEqual(frames.map(f => [f.type, f.image_base64]), [['mini.request', 'selected'], ['activity.import', 'selected']])
  } finally {
    if (previous) Object.defineProperty(globalThis, 'chrome', previous)
    else Reflect.deleteProperty(globalThis, 'chrome')
  }
})

test('a window preview has a private owner, cancellation retires its reply and sends only its ID', () => {
  const saved = globalThis.chrome
  const relay = createMiniRelay()
  const frames: any[] = [], replies: any[] = []
  let close = () => {}
  try {
    const getURL = (path: string) => 'chrome-extension://test/' + path
    ;(globalThis as any).chrome = { runtime: { id: 'test', getURL } }
    const page = { id: 'test', frameId: 0, url: getURL('sidepanel.html') }
    const request = { type: 'activity.preview', user_gesture: true, app_id: 'native.window.picker' }
    relay.request(request, { ...page, url: 'https://invalid.test/' }, r => replies.push(r), m => !!frames.push(m))
    assert.equal(replies[0].ok, false)
    assert.equal(frames.length, 0)
    relay.request(request, page, r => replies.push(r), m => !!frames.push(m), fn => { close = fn })
    assert.equal(frames[0].type, 'activity.preview')
    close()
    assert.equal(frames[1].type, 'activity.preview.cancel')
    assert.equal(frames[1].request_id, frames[0].id)
    assert.equal(relay.receive({ type: 'activity.result', ok: true, id: frames[0].id, preview: { image_data_url: 'private' } }), true)
    assert.equal(replies.length, 1)
    for (const type of ['activity.source','activity.preview_ocr','activity.preview']) {
      relay.request({type}, page, reply => replies.push(reply), message => !!frames.push(message))
      const frame = frames.at(-1)
      assert.equal(frame.type, type)
      assert.equal(relay.receive({ type:'activity.result', id:frame.id, ok:true, recognized_title:'only here' }), true)
      assert.equal(replies.at(-1).recognized_title,'only here')
    }
  } finally { (globalThis as any).chrome = saved }
})
