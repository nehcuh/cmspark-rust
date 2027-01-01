import test from "node:test"
import assert from "node:assert/strict"
import React from "react"
import { renderToStaticMarkup } from "react-dom/server"
import * as store from "../src/sidepanel/store/agentStore"
import { BoardPanel } from "../src/sidepanel/components/BoardPanel"
import { boardCommand, readBoardSnapshot } from "../src/sidepanel/utils/board-runs"
import { taskSelection } from "../src/sidepanel/utils/task-scope"
import { sameKnowledgeScope } from "../src/sidepanel/utils/semantic-settings"
import { nativeMcpSelection } from "../src/sidepanel/components/useMcpChange"
import type { Thread } from "../src/sidepanel/types"

const revision = "a".repeat(64)
const done = { run_id: "one", goal: "核对库存", status: "completed", hints: [{ id: "h", text: "门店库存" }],
  intents: [{ id: "a", description: "盘点", status: "done" }],
  workers: [{ worker_id: "first", label: "库存助手", status: "completed", collected: true }],
  material_check: { status: "stale_input", target: "v1", stale_tasks: ["D"], release_approved: false } }
const next = { run_id: "two", status: "open", goal: "审核价格", intents: [
  { id: "a", description: "对比定价", status: "open", next_action: "spawn_worker_after_confirmation" }] }
const reply = { type: "board.get", thread_id: "A", host_thread_id: "A", writable: true, run_id: "one",
  raw_board: done, history: [], next_revision: revision }

test("only a correlated, current, writable and terminal board allows a new task", () => {
  const valid = { ...reply, id: "read" }
  assert.equal(boardCommand("next", readBoardSnapshot(valid, "A"), "A")?.run_id, "one")
  for (const frame of [reply, { ...valid, writable: false }, { ...valid, host_thread_id: "other" },
      { ...valid, next_revision: "missing" }, { ...valid, raw_board: null },
      { ...valid, run_id: "two", raw_board: next }]) {
    assert.equal(boardCommand("next", readBoardSnapshot(frame, "A"), "A"), undefined)
  }
  for (const read of [
    () => readBoardSnapshot({ ...valid, history: [done] }, "A"),
    () => readBoardSnapshot({ ...valid, run_id: "two", raw_board: next }, "A", "two"),
    () => readBoardSnapshot(valid, "other"),
    () => readBoardSnapshot(valid, "A", "two"),
    () => readBoardSnapshot({ ...valid, run_id: "two" }, "A", "two"),
  ]) {
    let rejected = false
    try { read() } catch { rejected = true }
    assert.equal(rejected, true)
  }
  const historical = readBoardSnapshot({ ...valid, stop_revision: revision, release_key: "f".repeat(36) }, "A", "one")
  assert.ok(historical.readOnly)
  for (const action of ["next", "release", "stop"] as const) assert.equal(boardCommand(action, historical, "A"), undefined)
})

// Exercise the compiled component, hook and handlers with asynchronous host
// replies. A forwarding ACK alone must never switch the visible board.
test("next increments once, historical reads stay read-only and an interrupted reply cannot resurrect controls", async () => {
  type Frame = Record<string, any>
  const sent: Frame[] = [], listeners = new Set<(message: Frame) => void>()
  const receive = (message: Frame) => [...listeners].forEach(fn => fn(message))
  const runtime = {
    sendMessage(frame: Frame, ack: (message: Frame) => void) { sent.push(frame); ack({ ok: true }) },
    onMessage: {
      addListener(fn: (message: Frame) => void) { listeners.add(fn) },
      removeListener(fn: (message: Frame) => void) { listeners.delete(fn) },
    },
  }
  let state: store.AgentState = { ...store.initialState, activeThreadId: "A", connectionState: "connected" }
  const refs: any[] = [], effects = new Map<number, { deps: any[]; cleanup?: () => void }>()
  const hooks = { useState: React.useState, useCallback: React.useCallback, useRef: React.useRef, useEffect: React.useEffect }
  const original = { chrome: (globalThis as any).chrome, useAgentStore: store.useAgentStore }
  let cursor = 0
  function render() {
    cursor = 0
    const tree = BoardPanel()
    const find = (node: any): any[] => Array.isArray(node) ? node.flatMap(find)
      : !node?.props ? [] : typeof node.type === "function" ? find(node.type(node.props)) : [node, ...find(node.props.children)]
    const rows = find(tree)
    const button = (name: string) => {
      const found = rows.find(n => n.type === "button" && (n.props.children === name || n.props["data-testid"] === name))
      assert.ok(found && !found.props.disabled, name)
      return found.props.onClick
    }
    return { html: renderToStaticMarkup(tree), button, input: rows.find(n => n.type === "input")?.props }
  }
  function last() { return sent.at(-1)! }
  try {
    Object.assign(globalThis, { chrome: { runtime } })
    Object.assign(store, { useAgentStore: () => ({ state }) })
    Object.assign(React, {
      useState(value: any) {
        const i = cursor++
        if (!(i in refs)) refs[i] = value
        return [refs[i], (v: any) => { refs[i] = typeof v === "function" ? v(refs[i]) : v }]
      },
      useRef(value: any) { return refs[cursor++] ??= { current: value } },
      useCallback(fn: any, deps: unknown[]) {
        const i = cursor++
        if (!refs[i] || deps.some((v, j) => refs[i].deps[j] !== v)) refs[i] = { fn, deps }
        return refs[i].fn
      },
      useEffect(fn: () => any, deps: unknown[]) {
        const i = cursor++, old = effects.get(i)
        if (!old || deps.some((v, j) => v !== old.deps[j])) {
          old?.cleanup?.()
          effects.set(i, { deps, cleanup: fn() })
        }
      },
    })
    render()
    const originalRead = last().id
    receive({ ...reply, id: originalRead, raw_board: { ...done, status: "open" } })
    render().input.onChange({ target: { value: "未发送库存补充" } })
    render().button("刷新")()
    receive({ ...reply, id: last().id })
    const advance = render().button("开始下一项任务")
    advance()
    advance()
    assert.equal(sent.filter(m => m.type === "board.next").length, 1)
    assert.deepEqual(last(), { type: "board.next", id: last().id, thread_id: "A", run_id: "one",
      expected_revision: revision, user_gesture: true })
    assert.match(render().html, /正在切换/)
    receive({ type: "board.started", thread_id: "A", id: last().id })
    assert.equal(last().type, "board.get")
    receive({ ...reply, id: originalRead })
    assert.doesNotMatch(render().html, /开始下一项任务|门店库存/)
    const second = { ...reply, run_id: "two", raw_board: next, history: [done], fleet_after_run_id: "one", stop_revision: revision }
    receive({ ...second, id: last().id })
    const current = render()
    assert.match(current.html, /审核价格.*分派前.*对比定价/)
    assert.doesNotMatch(current.html, /库存助手|门店库存|未发送库存补充/)
    assert.equal(current.input.value, "")
    current.button("board-history-item")()
    render()
    assert.equal(last().run_id, "one")
    const archiveRequest = last().id
    receive({ ...reply, id: archiveRequest })
    const history = render()
    assert.match(history.html, /历史任务 · 只读.*当时的材料核对记录.*库存助手.*已收取.*门店库存.*未发送库存补充/)
    assert.doesNotMatch(history.html, /停止任务板|开始下一项任务|添加|选择资料|对比定价/)
    history.button("返回当前任务")()
    render()
    assert.equal(last().run_id, undefined)
    receive({ ...reply, id: archiveRequest })
    receive({ ...second, id: last().id })
    assert.equal(render().input.value, "")
    render().input.onChange({ target: { value: "第二项补充" } })
    const save = render().button("添加")()
    assert.equal(last().run_id, "two")
    assert.equal(last().fleet_after_run_id, "one")
    receive({ id: last().id, type: "board.add_hint_result", thread_id: "A" })
    await save
    render()
    assert.equal(render().input.value, "")
    const before = last().id
    state = { ...state, connectionState: "disconnected", codingHistoryConnectionRevision: 1 }
    assert.doesNotMatch(render().html, /<button/)
    state = { ...state, connectionState: "connected" }
    render()
    receive({ ...reply, id: before })
    assert.doesNotMatch(render().html, /开始下一项任务|核对库存/)
    const interrupted = { ...next, intents: [
      { id: "prior", description: "已核对标价", status: "done" },
      { ...next.intents[0], runtime_status: "interrupted" },
    ] }
    receive({ ...second, id: last().id, raw_board: interrupted })
    const recovered = render()
    assert.match(recovered.html, /有步骤可单独重做.*材料和工具权限.*已中断.*对比定价.*只重做第 2 步，保留其他结果.*确认后才会重做/)
    assert.doesNotMatch(recovered.html, /只重做第 1 步/)
    recovered.button("刷新")()
    receive({ ...second, id: last().id, raw_board: interrupted, writable: false })
    assert.doesNotMatch(render().html, /只重做第|每次分派前|有步骤可单独重做/)
    assert.ok(sent.every(m => ["board.get", "board.next", "board.add_hint"].includes(m.type)))
  } finally {
    for (const effect of effects.values()) effect.cleanup?.()
    Object.assign(React, hooks)
    Object.assign(store, { useAgentStore: original.useAgentStore })
    Object.assign(globalThis, { chrome: original.chrome })
  }
})

test("a new run rotates only the prior task's metadata, approvals and receipts, including on list resync", () => {
  const old = { id: "A", orchestrator_run_id: "one", loop_state: { status: "completed" }, active_knowledge_ids: ["old"] } as Thread
  const fresh = { id: "A", fleet_after_run_id: "one", active_knowledge_ids: [], knowledge_selection_mode: "manual",
    pinned_tabs: [], active_mcp_server_ids: [], active_skill_ids: [] } as unknown as Thread
  const transcript = [{ id: "m", content: "保留历史" }] as store.AgentState["messages"]
  const worker = { id: "old", alias: "库存助手", paused: false, status: "idle" as const, tab_locks: [],
    parent_thread_id: "A", orchestrator_run_id: "one" }
  const state: store.AgentState = { ...store.initialState, activeThreadId: "A", threads: [old], messages: transcript,
    activeKnowledgeIds: ["old"], pinnedTabIds: [23], connectionState: "connected",
    fleet: { workers: [worker, { ...worker, id: "other", parent_thread_id: "B", orchestrator_run_id: "another" }],
      locks: [], orchestrator_runs: ["one", "another"], native_followup: { thread_id: "A", view: null, selection_revision: 0 },
      worker_count: 2, lock_count: 0, worst_status: "idle" },
    pendingSecurityConfirmations: [{ confirmation_id: "old", orchestrator_run_id: "one" },
      { confirmation_id: "keep", thread_id: "B" }] as store.AgentState["pendingSecurityConfirmations"],
  }
  const updates: store.AgentAction[] = [{ type: "UPSERT_THREAD", thread: fresh }, { type: "SET_THREADS", threads: [fresh] }]
  for (const action of updates) {
    const now = store.agentReducer(state, action)
    assert.equal(now.messages, transcript)
    assert.equal(now.threads[0].loop_state, undefined)
    assert.equal(now.threads[0].orchestrator_run_id, undefined)
    assert.equal(now.fleet?.native_followup, undefined)
    assert.deepEqual(now.fleet?.workers.map(w => w.id), ["other"])
    assert.deepEqual(now.pendingSecurityConfirmations.map(c => c.confirmation_id), ["keep"])
    assert.deepEqual(now.activeKnowledgeIds, [])
    assert.deepEqual(now.pinnedTabIds, [])
    assert.equal(now.knowledgeSelectionMode, "manual")
    assert.equal(taskSelection(now).fleet_after_run_id, "one")
    assert.ok(now.activeThreadSelectionRevision > state.activeThreadSelectionRevision)
    assert.equal(store.agentReducer(now, { type: "UPSERT_THREAD", thread: fresh }).activeThreadSelectionRevision,
      now.activeThreadSelectionRevision)
    const mcp = nativeMcpSelection({ ...now, mcpServers: [{ name: "A", enabled: true, transport: "stdio" }] as store.AgentState["mcpServers"] }, "A")
    assert.equal(mcp?.fleet_after_run_id, "one")
  }
  const scope = { id: "A", mode: "manual" as const, selected: [] }
  assert.equal(sameKnowledgeScope(scope, { ...scope, afterRun: "one" }), false)
})
