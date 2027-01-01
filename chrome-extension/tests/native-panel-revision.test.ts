import assert from "node:assert/strict"
import test from "node:test"
import { agentReducer, initialState, type AgentState } from "../src/sidepanel/store/agentStore"
import { normalizeConfig } from "../src/sidepanel/utils/normalize-config"
import type { FleetSnapshot } from "../src/sidepanel/types"

test("native hotkey snapshot wins over late storage and stale config", () => {
  let s = agentReducer(initialState, { type: "SET_CONFIG_SNAPSHOT", config: normalizeConfig({
    native_approval_policy: "manual", llm: { model_name: "fixture", max_tokens: 757 }
  }), revision: "epoch:2", sendShortcut: "Ctrl+Enter" })
  assert.equal(s.sendShortcut, "Ctrl+Enter")
  assert.equal(s.config.max_tokens, 757)
  s = agentReducer(s, { type: "SET_SEND_SHORTCUT", shortcut: "Enter", fromStorage: true, persist: false })
  s = agentReducer(s, { type: "SET_CONFIG_SNAPSHOT", config: {}, revision: "epoch:1", sendShortcut: "Enter" })
  assert.equal(s.sendShortcut, "Ctrl+Enter")
  assert.equal(agentReducer(initialState, { type: "SET_SEND_SHORTCUT", shortcut: "Cmd+Enter", fromStorage: true, persist: false }).sendShortcut, "Cmd+Enter")
})

test("late followup does not replace current selection after A-B-A or another panel snapshot", () => {
  const state: AgentState = { ...initialState, connectionState: "connected", activeThreadId: "A", activeThreadSelectionRevision: 5 }
  const base: FleetSnapshot = { workers: [], worker_count: 0, locks: [], lock_count: 0, worst_status: "none", orchestrator_runs: [] }
  const reply = (thread_id: string, selection_revision: number) => ({
    ...base, native_followup: { thread_id, selection_revision, view: null }
  })
  for (const frame of [reply("B", 5), reply("A", 3)]) {
    assert.equal(agentReducer(state, { type: "SET_FLEET", fleet: frame }), state)
  }
  const current = agentReducer(state, { type: "SET_FLEET", fleet: reply("A", 5) })
  assert.equal(agentReducer(current, { type: "SET_FLEET", fleet: base }).fleet?.native_followup?.thread_id, "A")
  const released = agentReducer(current, { type: "INVALIDATE_FLEET_REPORT", threadId: "A" })
  assert.equal(released.fleet?.native_followup, undefined)
  assert.equal(agentReducer(released, { type: "SET_FLEET", fleet: reply("A", 5) }), released)
  assert.equal(agentReducer(current, { type: "SET_CONNECTION", state: "disconnected" }).fleet, null)
  assert.equal(agentReducer({ ...current, activeThreadSelectionRevision: 7 }, { type: "SET_FLEET", fleet: base }).fleet?.native_followup, undefined)
})
