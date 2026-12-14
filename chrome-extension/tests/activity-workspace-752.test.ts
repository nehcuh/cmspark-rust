import { privateActivityPort } from './helpers/activity-private-port'
import test from 'node:test'
import assert from 'node:assert/strict'
import fs from 'node:fs'
import { createElement } from 'react'
import { renderToStaticMarkup } from 'react-dom/server'
import { RecentActivitySources } from '../src/sidepanel/components/personal-workspace/RecentActivitySources'
import { matchingActivityReply, requestActivity, dueToday, taskComplete, taskDatePatch, datetimeInput, datetimeISO } from '../src/sidepanel/components/personal-workspace/activity-request'

// Serialized from the actual injected ActivityService handler, not a hand-authored wire shape.
const recorded = JSON.parse(fs.readFileSync('tests/fixtures/activity-752.json', 'utf8'))
function runtime() {
  const listeners = new Set<(message: any) => void>()
  const sent: any[] = []
  ;(globalThis as any).chrome = { runtime: { connect: privateActivityPort(listeners, sent), onMessage: { addListener: (fn: any) => listeners.add(fn), removeListener: (fn: any) => listeners.delete(fn) }, sendMessage: (message: any) => { sent.push(message); return Promise.resolve({ ok: true }) } } }
  return { listeners, sent, emit: (message: any) => { for (const fn of listeners) fn(message) } }
}
test('actual handler state and exact source reply satisfy the workspace wire projection', () => {
  assert.equal(matchingActivityReply(recorded.state, 'activity.state', {}), true)
  assert.equal(matchingActivityReply(recorded.source, 'activity.source', { source_id: recorded.source.source.id }), true)
  assert.equal(matchingActivityReply(recorded.source, 'activity.source', { source_id: 'another-source' }), false)
  assert.equal(matchingActivityReply({ ...recorded.state, state: { ...recorded.state.state, revision: -1 } }, 'activity.state', {}), false)
  assert.equal(matchingActivityReply({ ...recorded.state, state: undefined }, 'todo.confirm', {}), false)
  assert.equal('ocr_text' in recorded.state.state.sources[0], false)
})
test('transport ACK, old request and wrong source cannot complete source lookup', async () => {
  const env = runtime(); let resolved = false
  const request = requestActivity('activity.source', { source_id: recorded.source.source.id }).then(value => { resolved = true; return value })
  await Promise.resolve(); assert.equal(resolved, false)
  env.emit({ ...recorded.source, id: 'old-request' })
  await Promise.resolve(); assert.equal(resolved, false)
  env.emit({ ...recorded.source, id: env.sent[0].id })
  assert.deepEqual((await request).source, recorded.source.source)
  const wrong = requestActivity('activity.source', { source_id: recorded.source.source.id })
  env.emit({ ...recorded.source, id: env.sent[1].id, source: { ...recorded.source.source, id: 'wrong-source' } })
  const problem = await wrong.then(() => '', error => String(error))
  assert.match(problem, /未收到有效/)
  assert.equal(env.listeners.size, 0)
})
test('abandoning source A rejects and removes its waiter; late A cannot fill source B', async () => {
  const env = runtime(), abort = new AbortController()
  const old = requestActivity('activity.source', { source_id: recorded.source.source.id }, abort.signal).then(() => null, error => error)
  abort.abort()
  assert.match((await old).message, /刷新核实/)
  assert.equal(env.listeners.size, 0)
  let resolved = false
  const current = requestActivity('activity.source', { source_id: recorded.source.source.id }).then(value => { resolved = true; return value })
  env.emit({ ...recorded.source, id: env.sent[0].id })
  await Promise.resolve(); assert.equal(resolved, false)
  env.emit({ ...recorded.source, id: env.sent[1].id })
  assert.equal((await current).source!.id, recorded.source.source.id)
  assert.equal(env.sent.length, 2); assert.equal(env.listeners.size, 0)
})
test('explicit backend failure preserves unknown outcome and never retries a mutation', async () => {
  const env = runtime()
  const waiting = requestActivity('todo.update', { todo_id: 'owned', expected_revision: 2, patch: {} }).then(() => null, error => error)
  env.emit({ type: 'activity.result', id: env.sent[0].id, ok: false, error: '事项已变化，请刷新核实' })
  assert.match((await waiting).message, /已变化/)
  assert.equal(env.sent.length, 1); assert.equal(env.listeners.size, 0)
})
test('Today excludes future and fully complete tasks while retaining handled-but-unreported obligations', () => {
  const existing = recorded.confirmed.state.todos[0]
  assert.ok(existing)
  const todo = { ...existing, due_at: '2026-10-21T09:00:00+08:00', handling_status: 'done' as const, feedback_status: 'pending' as const }
  const now = new Date('2026-10-21T10:00:00+08:00')
  assert.equal(taskComplete(todo), false)
  assert.equal(dueToday(todo, now), true)
  assert.equal(dueToday({ ...todo, feedback_status: 'done' }, now), false)
  assert.equal(dueToday({ ...todo, due_at: '2026-10-24T09:00:00+08:00' }, now), false)
  assert.equal(dueToday({ ...todo, due_at: null }, now), false)
})


test('explicit running-app reply uses the actual adapter projection and refuses duplicates or hidden window fields', () => {
  assert.equal(matchingActivityReply(recorded.apps, 'activity.apps', {}), true)
  assert.ok(recorded.apps.apps.every((app: any) => Object.keys(app).sort().join(',') === 'app_id,app_name'))
  assert.equal(matchingActivityReply({ ...recorded.apps, apps: [...recorded.apps.apps, recorded.apps.apps[0]] }, 'activity.apps', {}), false)
  assert.equal(matchingActivityReply({ ...recorded.apps, apps: [{ ...recorded.apps.apps[0], window_title: 'private' }] }, 'activity.apps', {}), false)
  assert.equal(matchingActivityReply({ ...recorded.apps, apps: [{ ...recorded.apps.apps[0], app_name: '' }] }, 'activity.apps', {}), false)
})


test('ordinary TaskEditor date patch leaves original sub-minute instants untouched; deliberate changes stay explicit', () => {
  const todo = { ...recorded.confirmed.state.todos[0], due_at: '2026-10-21T10:00:43.987Z', remind_at: '2026-10-21T09:00:12.345Z' }
  const initial = { due: datetimeInput(todo.due_at), remind: datetimeInput(todo.remind_at) }
  const untouched = taskDatePatch(false, initial, { ...initial })
  assert.deepEqual(untouched, {})
  assert.equal({ ...todo, ...untouched, title: 'updated title', handling_status: 'done' }.due_at, todo.due_at)
  assert.equal({ ...todo, ...untouched }.remind_at, todo.remind_at)
  assert.deepEqual(taskDatePatch(false, initial, { ...initial, remind: '' }), { remind_at: null })
  const changedDue = initial.due.slice(0, -2) + '01'
  assert.deepEqual(taskDatePatch(false, initial, { ...initial, due: changedDue }), { due_at: datetimeISO(changedDue) })
  assert.deepEqual(taskDatePatch(true, initial, { ...initial }), { remind_at: datetimeISO(initial.remind) })
  assert.deepEqual(taskDatePatch(true, initial, { ...initial, due: '' }), { due_at: null, remind_at: datetimeISO(initial.remind) })
})
test('actual recent-source component exposes newest source and its manual-review action beyond thirty captures', () => {
  const original = recorded.state.state.sources[0]
  const sources: any[] = []
  for (let index = 0; index < 31; index++) sources.unshift({ ...original, id: original.id.slice(0, 24) + String(index).padStart(12, '0'), window_title: `source-${index}`, captured_at: new Date(Date.parse(original.captured_at) + index * 1000).toISOString() })
  let selected = ''
  const props = { sources, candidates: [], onSelect: (id: string) => { selected = id } }
  const html = renderToStaticMarkup(createElement(RecentActivitySources, props))
  assert.equal((html.match(/data-source-id=/g) || []).length, 30)
  assert.ok(html.includes('source-30'))
  assert.equal(html.includes(' · source-0<'), false)
  assert.ok(html.indexOf(' · source-30<') < html.indexOf(' · source-29<'))
  const buttons: any[] = []
  function visit(node: any) { if (Array.isArray(node)) node.forEach(visit); else if (node && typeof node === 'object') { if (node.props?.['data-source-id']) buttons.push(node); visit(node.props?.children) } }
  visit(RecentActivitySources(props))
  assert.equal(buttons[0].props['data-source-id'], sources[0].id)
  buttons[0].props.onClick()
  assert.equal(selected, sources[0].id)
  assert.equal(buttons.some(button => button.props['data-source-id'] === sources[30].id), false)
})

test('failed, pending, zero-candidate and historical captures have distinct receipts and a targeted retry', () => {
  const source = recorded.state.state.sources[0], failed = { ...source, recognition: { status: 'failed', reason: '输出超限', completed_at: source.captured_at } }
  const sources = [failed, { ...source, id: 'pending', recognition: { status: 'queued' } }, { ...source, id: 'zero', recognition: { status: 'complete', completed_at: source.captured_at, candidates: 0 } }, { ...source, id: 'legacy' }]
  let retry
  const props = { sources, candidates: [], onSelect: () => {}, onAnalyze: (id: string) => { retry = id } }
  const text = renderToStaticMarkup(createElement(RecentActivitySources, props))
  for (const expected of ['识别失败 · 输出超限', '等待识别', '0 项行动', '历史来源']) assert.ok(text.includes(expected), expected)
  function visit(node: any) {
    if (Array.isArray(node)) node.forEach(visit)
    else if (node?.props) {
      if (node.type === 'button' && node.props.children === '重试识别') node.props.onClick()
      else visit(node.props.children)
    }
  }
  visit(RecentActivitySources(props))
  assert.equal(retry, failed.id)
})

test('#900 each source shows current pending candidates through decisions and later recognition states', () => {
  const source = { ...recorded.state.state.sources[0], recognition: { status: 'complete' as const, completed_at: recorded.state.state.sources[0].captured_at, candidates: 3 } }
  const candidate = (id: string, status: 'pending' | 'confirmed' | 'dismissed', sourceId = source.id) => ({
    id, revision: 0, created_at: source.captured_at, title: `虚构行动 ${id}`, owner: '虚构负责人', due_at: null,
    feedback_to: '', feedback_required: false, status,
    evidence: { source_id: sourceId, app_id: source.app_id, group: '虚构群', sender: '虚构发送人', message_time: '', quote: '虚构原句' },
  })
  const render = (candidates: any[]) => renderToStaticMarkup(createElement(RecentActivitySources, { sources: [source], candidates, onSelect: () => {} }))
  const initial = [candidate('one', 'pending'), candidate('two', 'pending'), candidate('three', 'confirmed'), candidate('other', 'pending', 'another-source')]
  const first = render(initial)
  assert.ok(first.includes('已识别 · 3 项行动 · 2 项待确认'), first)
  assert.equal(first.includes('累计'), false)
  const confirmed = render([candidate('one', 'confirmed'), candidate('two', 'pending'), candidate('three', 'confirmed'), candidate('other', 'pending', 'another-source')])
  assert.ok(confirmed.includes('已识别 · 3 项行动 · 1 项待确认'), confirmed)
  const dismissed = render([candidate('one', 'confirmed'), candidate('two', 'dismissed'), candidate('three', 'confirmed'), candidate('other', 'pending', 'another-source')])
  assert.ok(dismissed.includes('已识别 · 3 项行动 · 0 项待确认'), dismissed)
  const reanalyzed = renderToStaticMarkup(createElement(RecentActivitySources, {
    sources: [{ ...source, recognition: { ...source.recognition, candidates: 1 } }], candidates: initial, onSelect: () => {},
  }))
  assert.ok(reanalyzed.includes('已识别 · 1 项行动 · 2 项待确认'), reanalyzed)
  assert.equal(reanalyzed.includes('累计'), false)
  const legacy = { ...candidate('legacy', 'pending'), evidence: undefined }
  const nullLegacy = { ...candidate('null-legacy', 'pending'), evidence: null }
  assert.ok(render([legacy, nullLegacy, ...initial]).includes('已识别 · 3 项行动 · 2 项待确认'))
  const otherSource = { ...source, id: 'another-source' }
  const duplicate = candidate('duplicate', 'pending')
  const duplicateElsewhere = { ...candidate('duplicate-elsewhere', 'pending', otherSource.id), title: duplicate.title }
  const duplicated = renderToStaticMarkup(createElement(RecentActivitySources, {
    sources: [source, otherSource], candidates: [duplicate, duplicateElsewhere], onSelect: () => {},
  }))
  assert.equal((duplicated.match(/已识别 · 3 项行动 · 1 项待确认/g) || []).length, 2, duplicated)
  for (const [recognition, expected] of [
    [{ status: 'saved', reason: '仅本机保存' }, '仅本机保存 · 2 项待确认'],
    [{ status: 'queued', target: 'ocr' }, '等待识别 · 2 项待确认'],
    [{ status: 'running', target: 'ocr' }, '正在识别 · 2 项待确认'],
    [{ status: 'failed', reason: '输出超限', code: 'LIMIT', completed_at: source.captured_at }, '输出超限 · 2 项待确认'],
    [undefined, '历史来源 · 识别结果未记录 · 2 项待确认'],
  ] as const) {
    const text = renderToStaticMarkup(createElement(RecentActivitySources, {
      sources: [{ ...source, recognition }], candidates: initial, onSelect: () => {},
    }))
    assert.ok(text.includes(expected), expected)
  }
})
