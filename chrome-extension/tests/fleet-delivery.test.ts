import assert from "node:assert/strict"
import test from "node:test"
import { createElement as h } from "react"
import { renderToStaticMarkup } from "react-dom/server"
import { FleetFollowupChoice } from "../src/sidepanel/components/FleetFollowupChoice"
import { FleetWorkerList } from "../src/sidepanel/components/FleetWorkerList"
import { FleetStrip } from "../src/sidepanel/components/FleetStrip"
import { FocusBand } from "../src/sidepanel/components/FocusBand"
import { BoardPanel } from "../src/sidepanel/components/BoardPanel"
import { fleetProcessingLabel } from "../src/sidepanel/components/focus-band-priority"
import { AgentStoreProvider, initialState, agentReducer } from "../src/sidepanel/store/agentStore"
import { readBoardView } from "../src/sidepanel/utils/board-view"
import type { FleetWorkerView } from "../src/sidepanel/types"
import { mountPanel } from "./helpers/mount-sidepanel"

type Followup = NonNullable<FleetWorkerView["followup"]>
const worker: FleetWorkerView = {
  id: "w1", parent_thread_id: "A", alias: "核对原稿", agent_role: "worker", paused: false,
  status: "idle", single_shot: true, llm_active: false, task_status: "completed", tab_locks: [],
}
const good = { worker_id: "w1", label: "核对原稿", state: "complete" as const, excerpt: "已找到原文" }
const missing = { worker_id: "w2", label: "检查记录", state: "interrupted" as const }
const words = (html: string) => html.replace(/<[^>]+>/g, " ").replace(/\s+/g, " ").trim()
const connected = { ...initialState, connectionState: "connected" as const, activeThreadId: "A" }

test("disconnect immediately retires approvals and keeps only dated, read-only counts for this conversation", () => {
  const at = "2026-12-27T01:23:45Z"
  const panel = mountPanel({ ...connected, fleetListOpen: true, inspectedWorkerId: "w1", inspectTokenTail: "未核实的内容" })
  const frame = {
    type: "fleet.status", at,
    workers: [
      { ...worker, pending_handback: true, brief: "未核实的内容" },
      { ...worker, id: "w2", task_status: "interrupted" },
      { ...worker, id: "other", parent_thread_id: "B", task_status: "running" },
    ],
    native_followup: { thread_id: "A", selection_revision: connected.activeThreadSelectionRevision,
      view: { phase: "ready", control_id: "old", pending: 0, receipts: [good, missing] } },
  }
  const challenge = { type: "security.confirmation.request", confirmation_id: "pending", thread_id: "A" }
  panel.receive(frame)
  panel.receive(challenge)
  assert.equal(panel.state().pendingSecurityConfirmations.length, 1)
  assert.equal(panel.state().fleet?.native_followup?.view?.control_id, "old")
  panel.receive({ type: "thread.mutation.connection", state: "connecting" })
  const offline = panel.state()
  assert.equal(offline.fleetListOpen, false)
  assert.equal(offline.inspectedWorkerId, null)
  assert.equal(offline.inspectTokenTail, "")
  assert.equal(offline.fleet, null)
  assert.equal(offline.pendingSecurityConfirmations.length, 0)
  assert.deepEqual(offline.offlineFleet, { at: Date.parse(at), summary: "1 项已中断 · 1 项待读取结果" })
  const polled = agentReducer(offline, { type: "SET_CONNECTION", state: "disconnected" })
  assert.deepEqual(polled.offlineFleet, offline.offlineFleet)
  const band = renderToStaticMarkup(h(AgentStoreProvider, { initialState: polled, children: h(FocusBand, { capabilityLevel: "chat" }) }))
  assert.match(words(band), /只读.*上次同步.*已中断.*待读取结果/)
  assert.doesNotMatch(band, /<button|运行中|核对原稿|已找到原文|未核实的内容/)
  const board = renderToStaticMarkup(h(AgentStoreProvider, { initialState: polled, children: h(BoardPanel) }))
  assert.match(words(board), /重连后将重新核对/)
  assert.doesNotMatch(board, /<button/)
  panel.receive(frame)
  panel.receive(challenge)
  assert.equal(panel.state().fleet, null)
  assert.equal(panel.state().pendingSecurityConfirmations.length, 0)
  panel.receive({ type: "thread.mutation.connection", state: "connected" })
  assert.equal(panel.state().offlineFleet, undefined)
  assert.equal(panel.state().fleet, null)
  panel.receive(frame)
  assert.equal(panel.state().fleet, null, "delayed controls from the previous connection stay retired")
  panel.receive({ ...frame, workers: [], native_followup: { thread_id: "A", selection_revision: 1, view: null } })
  assert.equal(panel.state().fleet?.native_followup?.view, null)
  assert.equal(panel.state().fleet?.workers.length, 0)
  assert.equal(panel.state().pendingSecurityConfirmations.length, 0)
})

test("switching away and back cannot revive the last progress, even across repeated offline polls", () => {
  const panel = mountPanel(connected)
  panel.receive({ type: "fleet.status", workers: [worker] })
  panel.receive({ type: "thread.mutation.connection", state: "disconnected" })
  assert.ok(panel.state().offlineFleet)
  panel.select("B")
  assert.equal(panel.state().offlineFleet, undefined)
  panel.select("A")
  panel.receive({ type: "thread.mutation.connection", state: "disconnected" })
  assert.equal(panel.state().offlineFleet, undefined)
})

test("the worker list and collapsed strip follow the board through paged collection, not just generation", () => {
  const panel = mountPanel(connected)
  const foreign = { ...worker, id: "other", parent_thread_id: "B", alias: "别的任务", task_status: "running", llm_active: true }
  function snapshot(fields: Record<string, unknown>) {
    panel.receive({ type: "fleet.status", workers: [{ ...worker, ...fields }, foreign] })
    function render(children: ReturnType<typeof h>) {
      return renderToStaticMarkup(h(AgentStoreProvider, { initialState: panel.state(), children }))
    }
    return { list: render(h(FleetWorkerList)), strip: render(h<{ focusBand?: boolean }>(FleetStrip, { focusBand: true })) }
  }
  const board = readBoardView({ status: "open", intents: [
    { id: "a", description: worker.alias, status: "open", runtime_status: "awaiting_collection" },
  ] })!
  const pending = snapshot({ pending_handback: true })
  assert.ok(words(pending.list).includes(board.tasks[0].label), words(pending.list))
  assert.match(words(pending.strip), /待读取/)
  assert.doesNotMatch(words(pending.list + pending.strip), /已交还|已完成|别的任务|运行中/)
  assert.match(pending.strip, /<button[^>]*disabled[^>]*>停止本组子任务/)
  const received = snapshot({ pending_handback: false })
  assert.match(words(received.list), /已收齐/)
  assert.doesNotMatch(words(received.list + received.strip), /待读取|复核通过|已完成/)
  const oldHost = snapshot({})
  assert.match(words(oldHost.list), /已生成/)
  assert.doesNotMatch(words(oldHost.list), /已收齐|已交还/)
})

test("interruptions remain visible when a single-shot worker is also paused", () => {
  const panel = mountPanel(connected)
  panel.receive({ type: "fleet.status", workers: [
    { ...worker, paused: true, status: "paused", task_status: "interrupted" },
  ] })
  const list = renderToStaticMarkup(h(AgentStoreProvider, { initialState: panel.state(), children: h(FleetWorkerList) }))
  assert.match(words(list), /已中断/)
  assert.match(words(list), /解除暂停/)
})

test("one paused child cannot suppress its sibling's uncollected report or make it appear busy", () => {
  const panel = mountPanel(connected)
  panel.receive({ type: "fleet.status", workers: [
    { ...worker, pending_handback: true },
    { ...worker, id: "w2", paused: true, status: "paused", task_status: "interrupted" },
  ] })
  const strip = renderToStaticMarkup(h(AgentStoreProvider, {
    initialState: panel.state(), children: h<{ focusBand?: boolean }>(FleetStrip, { focusBand: true }),
  }))
  assert.match(words(strip), /1 项已中断.*1 项待读取结果/)
  const current = fleetProcessingLabel({ workerCount: 2, openIntents: 1, lockCount: 0, llmActive: false })
  assert.match(current!, /1 步待处理/)
  assert.doesNotMatch(current!, /运行中|worker/)
})

function report(view: Followup) {
  const html = renderToStaticMarkup(h(FleetFollowupChoice, { threadId: "A", selectionRevision: 17, followup: view }))
  // A closed <details> hides every child except the summary.
  return { visible: words(html.replace(/<\/summary>[\s\S]*?<\/details>/g, "")), expanded: words(html) }
}

test("one complete and one interrupted receipt are distinguishable before opening details", () => {
  const mixed = report({ phase: "ready", pending: 0, total: 2, receipts: [good, missing] })
  assert.match(mixed.visible, /1 份可读/)
  assert.match(mixed.visible, /1 项中断/)
  assert.match(mixed.visible, /需复核/)
  assert.doesNotMatch(mixed.visible, /2 \/ 2|报告已整理|已找到原文/)
  assert.match(mixed.expanded, /核对原稿 已找到原文/)
  assert.match(mixed.expanded, /检查记录 任务已中断/)
  const failed = report({ phase: "ready", pending: 0, total: 1, receipts: [missing] })
  assert.match(failed.visible, /1 项中断/)
  assert.doesNotMatch(failed.visible, /可读|需复核|报告已整理/)
})

test("late work is excluded until merged, absent excerpts are not counted as readable", () => {
  const staged = report({ phase: "tracking", pending: 0, total: 2, deferred: 1, receipts: [good], offer_id: "F" })
  assert.match(staged.visible, /1 份可读/)
  assert.match(staged.visible, /1 份结果暂未合并/)
  assert.match(staged.visible, /合并暂存结果/)
  assert.doesNotMatch(staged.visible, /项中断|2 份可读/)
  const omitted = report({ phase: "ready", pending: 0, receipts: [{ ...good, excerpt: undefined, truncated: true }] })
  assert.match(omitted.visible, /1 项需查看原文/)
  assert.doesNotMatch(omitted.visible, /可读/)
  const empty = report({ phase: "tracking", pending: 2, total: 2, receipts: [] })
  assert.match(empty.visible, /跟踪 2 个子任务/)
  assert.doesNotMatch(empty.visible, /0 \/ 2|可读|阶段报告/)
})
