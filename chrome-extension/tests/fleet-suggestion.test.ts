import assert from "node:assert/strict"
import test from "node:test"
import { observeSuggestion, type SuggestionView } from "../src/sidepanel/utils/fleet-suggestion"
import { buildChatWireFrame, buildUploadWireFrame } from "../src/sidepanel/utils/draft-provenance"
import { contextForRun, draftSources } from "../src/sidepanel/utils/chat-context"
import { sendComposerUpload } from "../src/sidepanel/utils/upload-send"
import { loopArmMessage } from "../src/sidepanel/components/LoopStatusRow"

const thread_id = "meeting-thread"
const proposal = {
  type: "fleet.suggest", thread_id, proposal_id: crypto.randomUUID(), version: 1,
  status: "pending", reason: "两个独立来源", subtasks: ["整理机密营收目标", "汇总部门风险"],
  private_material: true, derived_suggestion: true, source_taints: 3,
}
const accepted = {
  ...proposal, status: "accepted", plan_id: "plan-a", request_id: crypto.randomUUID(),
}

function panel() {
  const frames: Record<string, unknown>[] = []
  const failed: (() => void)[] = []
  let view: SuggestionView = { phase: "none" }
  let refreshes = 0
  const client = observeSuggestion(thread_id, (frame, fail) => {
    frames.push(frame)
    failed.push(fail)
  }, next => { view = next }, () => refreshes++)
  client.refresh()
  return {
    ...client, frames, failed, view: () => view, refreshes: () => refreshes,
    snapshot: (data: unknown, id = frames.at(-1)?.id) =>
      client.receive({ type: "fleet.suggest.snapshot", id, thread_id, proposal: data }),
  }
}

test("MA07: closing a board removes the old invitation to dispatch", () => {
  const p = panel()
  p.snapshot(accepted)
  p.receive({ type: "chat.done", thread_id })
  assert.equal(p.frames.at(-1)?.type, "fleet.suggest.status")
  p.snapshot(null)
  assert.equal(p.view().phase, "none")
  p.dispose()
})

test("MA07: private steps keep their provenance, only identity and a user decision cross the wire", () => {
  const p = panel()
  p.receive(proposal)
  const card = p.view().proposal!
  assert.equal(card.source_taints, 3)
  assert.equal(card.private_material, true)
  assert.equal(card.derived_suggestion, true)
  p.choose(card, "accept")
  p.choose(card, "accept")
  p.choose(card, "dismiss")
  assert.equal(p.frames.length, 2)
  const { request_id } = p.frames[1]
  assert.match(String(request_id), /^[a-f0-9-]{36}$/)
  assert.deepEqual(p.frames[1], {
    type: "fleet.suggest.decide", thread_id, proposal_id: proposal.proposal_id, version: 1,
    id: "fleet-decide:" + request_id, request_id, choice: "accept", user_gesture: true,
  })
  assert.equal(p.view().phase, "deciding")
  assert.equal(p.view().proposal, card)
  p.snapshot(null, p.frames[0].id)
  p.receive({ ...accepted, type: "fleet.suggest.receipt", request_id, thread_id: "wrong" })
  p.receive({ ...accepted, type: "fleet.suggest.receipt", request_id, version: 2 })
  p.receive({ ...accepted, type: "fleet.suggest.receipt", request_id, plan_id: undefined })
  assert.equal(p.view().phase, "deciding")
  const receipt = { ...accepted, type: "fleet.suggest.receipt", request_id }
  p.receive(receipt)
  p.failed[1]()
  p.receive(receipt)
  p.receive(proposal)
  assert.equal(p.view().phase, "accepted")
  assert.equal(p.refreshes(), 1)
  p.dispose()
})

test("MA07: lost receipt, window replacement and reconnect only query the host, never replay a decision", () => {
  const first = panel()
  first.snapshot(proposal)
  first.choose(first.view().proposal!, "accept")
  first.failed[1]()
  assert.equal(first.view().phase, "checking")
  assert.equal(first.frames[2].type, "fleet.suggest.status")
  first.failed[2]()
  assert.equal(first.view().phase, "unknown")
  first.dispose()
  first.snapshot(proposal)
  const reopened = panel()
  reopened.snapshot(proposal, first.frames[0].id)
  assert.equal(reopened.view().phase, "none")
  reopened.snapshot(accepted)
  assert.equal(reopened.view().phase, "accepted")
  assert.equal(reopened.frames.length, 1)
  assert.equal(reopened.frames[0].type, "fleet.suggest.status")
  reopened.receive({ type: "board.started", thread_id })
  reopened.snapshot(null)
  assert.equal(reopened.view().phase, "none")
  reopened.receive({ ...accepted, type: "fleet.suggest.receipt" })
  assert.equal(reopened.view().phase, "none")
  reopened.dispose()
})

test("MA07: only matching read can re-enable a pending card, explicit retry preserves request ID", () => {
  const p = panel()
  p.snapshot(proposal)
  p.choose(p.view().proposal!, "dismiss")
  const decision = p.frames[1]
  p.receive({ type: "error", id: decision.id, request_type: decision.type, error: "BOARD_NOT_OWNED" })
  assert.equal(p.view().phase, "checking")
  p.snapshot(proposal, p.frames[0].id)
  assert.equal(p.view().phase, "checking")
  p.snapshot(proposal)
  assert.match(p.view().note!, /交还/)
  p.choose(p.view().proposal!, "dismiss")
  assert.deepEqual(p.frames[3], decision)
  p.receive({ ...proposal, type: "fleet.suggest.receipt", request_id: decision.request_id, status: "dismissed" })
  assert.equal(p.view().phase, "none")
  assert.equal(p.frames.some(frame => frame.type === "chat.send"), false)
  p.dispose()
})

test("MA07: two windows observe the winning decision and late replies cannot close the next proposal", () => {
  const p = panel()
  p.snapshot(proposal)
  const previous = p.view().proposal!
  p.choose(previous, "dismiss")
  p.receive({ ...accepted, type: "fleet.suggest.receipt" })
  assert.equal(p.view().phase, "checking")
  p.snapshot(accepted)
  assert.equal(p.view().phase, "accepted")
  p.receive({ ...proposal, version: 2, proposal_id: crypto.randomUUID() })
  p.choose(previous, "dismiss")
  p.receive({ ...accepted, type: "fleet.suggest.receipt" })
  p.receive(proposal)
  assert.equal(p.view().phase, "ready")
  assert.equal(p.view().proposal?.version, 2)
  assert.equal(p.frames.length, 3)
  p.dispose()
})

test("MA07: unversioned, incomplete and misattributed proposals cannot become actionable", () => {
  for (const bad of [{ proposal_id: undefined }, { version: 0 }, { source_taints: null },
    { private_material: false }, { derived_suggestion: false }, { subtasks: ["A", "B", null] }]) {
    const p = panel()
    p.receive({ ...proposal, ...bad })
    assert.equal(p.view().phase, "incompatible")
    assert.equal(p.view().proposal, undefined)
    p.dispose()
  }
})

test("MA08: advancing within a conversation drops old knowledge and skills, never re-enables disabled preferences", () => {
  const options = { include_page: false, automatic_knowledge: false, knowledge_ids: ["A"], skill_ids: ["plan-A"] }
  const first = JSON.stringify(options)
  assert.deepEqual(contextForRun(first), options)
  assert.deepEqual(contextForRun(first, "first"), { include_page: false, automatic_knowledge: false })
  const second = JSON.stringify({ knowledge_ids: ["B"], skill_ids: [], fleet_after_run_id: "first" })
  assert.deepEqual(contextForRun(second, "first"), { knowledge_ids: ["B"], skill_ids: [] })
  assert.deepEqual(contextForRun(second, "second"), { skill_ids: [] })
  assert.deepEqual(contextForRun(second), { skill_ids: [] })
})

test("MA08: a late file and an unsent reference survive a task change but require explicit reuse", () => {
  const sources = draftSources()
  const firstFile = { name: "same" }, nextFile = { name: "same" }, reference = { title: "draft" }
  sources.select([reference], null)
  sources.select([nextFile], "first")
  sources.select([firstFile], null)
  assert.equal(sources.needsReview([nextFile], "first"), false)
  assert.equal(sources.needsReview([reference, nextFile], "first"), true)
  assert.equal(sources.needsReview([firstFile], "first"), true)
  sources.select([reference, nextFile], "first")
  assert.equal(sources.needsReview([reference, nextFile], "first"), false)
  assert.equal(sources.needsReview([firstFile], "first"), true)
  assert.equal(sources.needsReview([reference, nextFile], "second"), true)
})

test("MA08: task ownership travels with direct, queued, steered, reviewed and multipart sends and loop starts", async () => {
  const first = { threadId: thread_id, message: "test" }
  const next = { ...first, fleet_after_run_id: "first" }
  assert.equal("fleet_after_run_id" in buildChatWireFrame(first, "a"), false)
  for (const option of [{}, { steer: true }, { enqueue: true }, { context_review: { token: "x" } }]) {
    assert.equal(buildChatWireFrame({ ...next, ...option }, "b").fleet_after_run_id, "first")
  }
  assert.equal(loopArmMessage(thread_id, false, false, "first").fleet_after_run_id, "first")
  assert.equal(buildUploadWireFrame({ ...next, files: [] }).fleet_after_run_id, "first")
  const frames: any[] = []
  await sendComposerUpload({ ...next, type: "file.upload", files: [{ content: "x".repeat(10 * 1024 * 1024) }] },
    async frame => { frames.push(frame); return { ok: true } })
  assert.ok(frames.length > 2)
  assert.ok(frames.every(frame => frame.fleet_after_run_id === "first"))
  assert.equal(buildUploadWireFrame(frames.at(-1)).fleet_after_run_id, "first")
})
