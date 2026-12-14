import test from "node:test"
import assert from "node:assert/strict"
import { readBoardView } from "../src/sidepanel/utils/board-view"

test("board steps distinguish dependencies, receipt, review and final human sign-off", () => {
  const intents = [
    { id: "a", description: "核对原稿", status: "open", runtime_status: "awaiting_collection" },
    { id: "b", description: "检查引用", status: "open", next_action: "review_result" },
    { id: "c", description: "拟写结论", status: "open", depends_on_intent_ids: ["a", "b"] },
  ]
  const open = readBoardView({ status: "open", intents })
  assert.deepEqual(open?.tasks.map(t => t.label), ["待读取结果", "待复核", "等待第 1 步、第 2 步"])
  const final = readBoardView({
    status: "completed", intents: intents.map(i => ({ ...i, status: "done" })),
    facts: [{ id: "u", trust: "user_confirmed", claim: "两份资料" }, { id: "m", claim: "未验证" }],
    completion: { supporting_fact_ids: ["u"], residual_risks: ["未收到附件三"], goal_summary: "已结束" },
  })
  assert.ok(final?.tasks.every(t => t.done))
  assert.deepEqual(final?.facts.map(f => f.used), [true, false])
  assert.deepEqual(final?.risks, ["未收到附件三"])
})

test("a stale claim does not present an active worker as completed or ready for a duplicate", () => {
  const step = { description: "核对原稿", runtime_status: "running", heartbeat_at: "2026-01-01T00:00:10Z" }
  const items = readBoardView({ status: "open", intents: [
    { ...step, id: "a", status: "claimed" },
    { ...step, id: "b", status: "open", renewal_required: true },
    { ...step, id: "c", status: "claimed", heartbeat_at: "invalid" },
  ] })!.tasks
  assert.match(items[0].label, /^进行中 · 上次核对 /)
  assert.match(items[1].label, /领取已过期，需重新核对/)
  assert.equal(items[2].label, "进行中")
  assert.ok(items.every(item => !item.done))
})

test("empty and corrupt board replies cannot be confused with a writable snapshot", () => {
  assert.equal(readBoardView(null), null)
  for (const raw of [{}, { status: "wrong" }, { status: "open", facts: {} },
    { status: "open", hints: [null] }, { status: "open", intents: [{ id: "a", description: {} }] },
    { status: "open", hints: [{ id: "b", text: "1" }, { id: "b", text: "2" }] }]) {
    let failed = false
    try { readBoardView(raw) } catch { failed = true }
    assert.equal(failed, true)
  }
})
