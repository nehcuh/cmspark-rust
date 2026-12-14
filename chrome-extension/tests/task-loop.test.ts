import assert from "node:assert/strict"
import test from "node:test"
import { createElement } from "react"
import { renderToStaticMarkup } from "react-dom/server"
import { backfillLoopView, contractSummary, loopAction, loopArmMessage, LoopAction, LoopStatusRow } from "../src/sidepanel/components/LoopStatusRow"
import type { Thread } from "../src/sidepanel/types"

function thread(): Thread {
  return {
    id: "local", alias: "", created_at: "", updated_at: "",
    config_override: {} as Thread["config_override"], tool_whitelist: null, pinned_tabs: [], active_skill_ids: [],
    run_progress: { items: [
      { id: "a", text: "检查", source: "seed", done: true },
      { id: "b", text: "选择账户", source: "seed", done: false },
    ] },
    loop_state: { status: "paused", pause_reason: "declared_blocked", blocked: { item_id: "b", reason: "请核对 <input>" } },
  }
}

test("blocked status survives panel reopen without inventing evidence or interpreting HTML", () => {
  const t = thread()
  const view = backfillLoopView(t)!
  assert.equal(view.done, 1)
  assert.equal(view.total, 2)
  assert.equal(view.phase, "blocked")
  const html = renderToStaticMarkup(createElement(LoopStatusRow, { view, threadId: t.id, pendingConfirms: 0 }))
  assert.match(html, /第 2 步受阻/)
  assert.match(html, /请核对 &lt;input&gt;/)
  assert.doesNotMatch(html, /<input>|已完成|停止续跑/)
  t.run_progress!.items[1]!.done = true
  assert.doesNotMatch(backfillLoopView(t)!.detail, /请核对/)
})

test("continuation is an explicit gesture, without a grant, only in supported thread contexts", () => {
  const t = thread()
  const view = backfillLoopView(t)
  assert.equal(loopAction(t, view, "local", true), "resume")
  assert.equal(loopAction(t, view, "profile", true), "resume")
  assert.equal(loopAction(t, view, "local", false), null)
  for (const mode of ["offline", "grant", "remote", "setup", "unknown", "legacy"]) {
    assert.equal(loopAction(t, view, mode, true), null)
  }
  for (const change of [
    { execution_policy: "plan_readonly" as const }, { tool_whitelist: [] },
    { agent_role: "worker" as const }, { pack_denied_tools: ["run_progress_propose"] },
    { loop_state: { status: "active" as const } }, { loop_state: { status: "halt_security" as const } },
  ]) assert.equal(loopAction({ ...t, ...change }, view, "local", true), null)
  assert.equal(loopAction({ ...t, run_progress: undefined, loop_state: undefined }, null, "local", true), "start")
  assert.match(renderToStaticMarkup(createElement(LoopAction, { threadId: t.id, action: "resume" })), /恢复续跑/)
  assert.deepEqual(loopArmMessage(t.id, true), {
    type: "task_loop.arm", thread_id: t.id, source: "suggestion_card", user_gesture: true, resume: true,
  })
  assert.equal(loopArmMessage(t.id, false).resume, undefined)
})

test("contract proposals are optional, unverified, and do not expose private command details", () => {
  const t = thread()
  const render = () => renderToStaticMarkup(createElement(LoopAction, { threadId: t.id, action: "resume", thread: t }))
  assert.match(render(), /执行契约建议/)
  assert.doesNotMatch(render(), /checked/)
  assert.equal(loopArmMessage(t.id, false).execution_contract_shadow, undefined)
  assert.equal(loopArmMessage(t.id, true, true).execution_contract_shadow, true)
  t.pack_denied_tools = ["execution_contract_propose"]
  assert.doesNotMatch(render(), /执行契约建议/)
  assert.equal(contractSummary(t), "")
  t.loop_state!.contract = { net: false, exit: 0, writes_prefix_count: 2, hwnd_stable: null }
  assert.match(contractSummary(t), /退出码 0、不联网、2 个写入路径前缀。仅为预期，未执行或验证命令/)
})
