import test from "node:test"
import assert from "node:assert/strict"
import { createElement as h } from "react"
import { renderToStaticMarkup } from "react-dom/server"
import { MaterialCheckCard, MaterialCheckHelp, openMaterialPanel } from "../src/sidepanel/components/MaterialCheckCard"
import { readBoardView } from "../src/sidepanel/utils/board-view"
import { readMaterialCheck, compareMaterialCopy, toolMaterialCheck, type MaterialCheck } from "../src/sidepanel/utils/material-check"
import { initialState } from "../src/sidepanel/store/agentStore"
import { mountPanel } from "./helpers/mount-sidepanel"

const change = { id: "change-2", kind: "change", revision: "r2" }
const policy = { id: "rule-1", kind: "policy", revision: "p1" }
const passed = { id: "test-2", kind: "test", revision: "t2", tested: "r2", digest: "private-digest" }
const failed = { id: "test-conflict", kind: "test", revision: "t4", tested: "r2" }
const items = ["checkout", "refund"]
const base = { target: "r2", items, release_approved: false }
const claims = items.map(item => ({ item, passed_by: [passed.id], failed_by: [] as string[] }))
const complete = { ...base, status: "materials_complete", sources: [change, policy, passed], claims }
const conflict = { ...complete, status: "conflict", sources: [...complete.sources, failed],
  claims: [claims[0], { ...claims[1], failed_by: [failed.id] }] }
const lookup = { ...base, status: "lookup_only", sources: [change] }
const stale = { status: "stale_input", target: "r2", stale_tasks: ["A", "D"], release_approved: false }
const docs = [{ id: passed.id, title: "首测" }, { id: failed.id, title: "第二轮复测" }, { id: "other", title: "另一对话" }]

function render(check: MaterialCheck, history = false, readOnly = false) {
  const html = renderToStaticMarkup(h(MaterialCheckCard, { check, docs, history, readOnly }))
  const words = (s: string) => s.replace(/<[^>]+>/g, " ").replace(/\s+/g, " ")
  return { visible: words(html.replace(/<\/summary>[\s\S]*?<\/details>/g, "")), all: words(html) }
}

test("material receipt survives live panel frames, is scoped to the current conversation and names both conflicting sources before expansion", () => {
  const panel = mountPanel({ ...initialState, activeThreadId: "A" })
  function receive(thread_id: string, tool_name: string, material_check: object) {
    const tool = { thread_id, tool_name, tool_call_id: thread_id + "-check" }
    panel.receive({ ...tool, type: "tool.start", params: {} })
    panel.receive({ ...tool, type: "tool.result", result: { success: true, data: { material_check } } })
  }
  receive("B", "cooperation_status", complete)
  receive("A", "cooperation_plan", conflict)
  panel.receive({ type: "chat.done", thread_id: "A", message_id: "answer", content: "请核对" })
  const checks = panel.state().messages.flatMap(m => m.tool_calls || []).map(toolMaterialCheck).filter(Boolean)
  assert.equal(checks.length, 1)
  const { visible, all } = render(checks[0]!, true)
  assert.match(visible, /本轮材料核对记录.*目标 r2.*refund.*结果冲突.*通过.*首测.*t2.*失败.*第二轮复测.*t4/)
  assert.match(visible, /不代表已批准发布.*查看当前任务板/)
  assert.doesNotMatch(all, /另一对话|private-digest|选择资料/)
  assert.match(all, /编号 test-conflict/)
  assert.equal(panel.requests.some(r => r.type === "chat.send" || r.type.startsWith("board.")), false)
})

test("board, board_read and cooperation_status show the same check and invalidate only the named steps after an edit", () => {
  const raw = { status: "open", material_check: conflict }
  const current = readBoardView(raw)!.materialCheck!
  const board = { untrusted_board: raw }
  assert.deepEqual(toolMaterialCheck({ tool_name: "board_read", result: { success: true, data: { board } } }), current)
  assert.deepEqual(toolMaterialCheck({ tool_name: "cooperation_status", result: { success: true, data: raw } }), current)
  const changed = readBoardView({ ...raw, material_check: { ...conflict, ...stale } })!.materialCheck!
  const next = render(changed)
  assert.match(next.visible, /原目标 r2.*原结论已失效.*A 变更清单、D 汇总.*再次确认.*选择资料/)
  assert.doesNotMatch(next.all, /首测|复测|refund|B 测试记录|C 验收规则/)
  assert.doesNotMatch(render(changed, false, true).all, /选择资料/)
})

test("stale evidence surfaces only affected claims and never opens an unapproved revision", () => {
  const evidence = [{ id: passed.id, revision: passed.revision, body: "do-not-show" }]
  const stable = { item: "checkout", previous: "passed", state: "unchanged", evidence }
  const changed = { item: "refund", previous: "passed", state: "conflict", evidence }
  const check = (impact: unknown) => readMaterialCheck({ ...stale, stale_tasks: ["B", "D"], impact })!
  const card = render(check([stable, changed]))
  assert.match(card.visible, /仅需重核 1 项.*refund.*出现冲突.*首测.*t2.*判断未变.*原授权不沿用/)
  assert.doesNotMatch(card.visible, /checkout|原结论已失效/)
  assert.match(card.all, /checkout.*判断未变/)
  assert.doesNotMatch(card.all, /查看原件|do-not-show/)
  assert.match(render(check([{ ...changed, state: "lost", evidence: [] }])).visible, /依据已缺失/)
  assert.doesNotMatch(render(check([stable])).all, /选择资料|再次确认/)
  const scope = render(readMaterialCheck({ ...stale, impact: [stable], item_changes: { added: 1, removed: 1 } })!)
  assert.match(scope.visible, /验收范围有变.*新增 1 项，移出 1 项.*判断未变.*再次确认/)
  assert.doesNotMatch(scope.visible, /各项判断未变|仅需重核/)
  assert.match(render(check([{ ...stable, previous: "failed" }])).visible, /未变项中仍有/)
  assert.equal(readMaterialCheck({ ...stale, impact: [stable], item_changes: { added: -1, removed: 0 } })!.status, "unavailable")
  for (const bad of [[], [stable, stable], [{ ...stable, state: "ok" }], [{ ...stable, evidence: [{}] }]]) {
    assert.equal(check(bad).status, "unavailable")
  }
})

test("local edition changes surface both polarities without asking the reader to recheck retained conclusions", () => {
  const evidence = [{ id: passed.id, revision: "t2" }]
  const refs = [{ id: passed.id, revision: "t5", text: "private" }]
  const updated = { item: "checkout", previous: "passed", state: "reference", evidence, current: { passed: refs, failed: [] } }
  const issue = { item: "refund", previous: "passed", state: "conflict", evidence, current: { passed: refs, failed: refs } }
  const check = (...impact: unknown[]) => readMaterialCheck({ ...stale, stale_tasks: ["B", "D"], impact })!
  const fresh = render(check(updated))
  assert.match(fresh.visible, /无需取舍.*checkout.*判断未变，仅更新出处.*t2.*当前通过 · t5/)
  assert.doesNotMatch(fresh.all, /private|查看原件|需重核|重新核对测试覆盖/)
  const both = render(check(updated, issue))
  assert.doesNotMatch(both.visible, /编号 /)
  assert.match(both.visible, /仅需重核 1 项.*待核实的冲突 1 项.*refund.*当前通过 · t5.*当前失败 · t5.*checkout/)
  const outstanding = render(check({ ...issue, previous: "conflict", state: "unchanged", evidence: refs }))
  assert.match(outstanding.visible, /各项判断未变.*待核实的冲突 1 项.*refund.*仍有冲突.*当前通过 · t5.*当前失败 · t5/)
  assert.doesNotMatch(outstanding.visible, /仅需重核|出现冲突|需取舍 1 项/)
  const gap = render(check({ ...issue, previous: "missing", state: "unchanged", evidence: [], current: { passed: [], failed: [] } }))
  assert.match(gap.visible, /需补证 1 项.*refund.*仍需补证/)
  assert.match(render(check({ ...issue, state: "lost", current: { passed: [], failed: [] } })).visible, /无需取舍.*需补证 1 项/)
  assert.equal(check({ ...updated, current: issue.current }).status, "unavailable")
  assert.equal(check({ ...issue, current: updated.current }).status, "unavailable")
  assert.equal(check({ ...updated, current: undefined }).status, "unavailable")
  assert.equal(check({ ...issue, current: { passed: refs, failed: evidence } }).status, "unavailable")
})

test("lookup, complete materials, missing evidence and version mismatch stay distinct from approval", () => {
  const show = (raw: object) => render(readMaterialCheck(raw)!).visible
  const only = render(readMaterialCheck(lookup)!, true).visible
  assert.match(only, /checkout、refund.*未创建协作计划/)
  assert.doesNotMatch(only, /查看当前任务板|选择资料/)
  assert.match(show(complete), /各项均有通过记录.*不代表已批准发布/)
  const missing = items.map(item => ({ item, passed_by: [], failed_by: [] }))
  const absent = readMaterialCheck({ ...complete, status: "records_absent", sources: [change, policy], claims: missing })!
  assert.match(render(absent).visible, /本次所选资料缺少测试记录.*是否已执行测试仍需确认.*checkout.*refund/)
  assert.match(render(absent).visible, /目标版本 r2 的测试记录.*按需.*变更清单和验收规则.*原对话.*再次确认.*接收模型和所选原件.*单独批准.*选择资料/)
  for (const view of [render(absent, true), render(absent, false, true)]) {
    assert.match(view.visible, /本次所选资料缺少测试记录/)
    assert.doesNotMatch(view.all, /勾选|选择资料|请重新核对测试覆盖/)
  }
  assert.match(show({ ...complete, status: "version_mismatch", sources: [change, policy, { ...passed, tested: "r1" }], claims: missing }),
    /现有测试针对 r1.*不能作为 r2.*checkout.*refund/)
  const partial = show({ ...complete, status: "incomplete", claims: [claims[0], missing[1]] })
  assert.match(partial, /refund · 缺少通过记录/)
  assert.doesNotMatch(partial, /checkout · 缺少通过记录/)
})

test("old snapshots are unchanged and invalid or unrelated results cannot manufacture a passing receipt", () => {
  assert.equal(readBoardView({ status: "open" })!.materialCheck, undefined)
  assert.equal(toolMaterialCheck({ tool_name: "read", result: { success: true, data: { material_check: complete } } }), undefined)
  assert.equal(toolMaterialCheck({ tool_name: "cooperation_status", result: { success: false, data: { material_check: complete } } }), undefined)
  for (const raw of [{ ...complete, release_approved: true }, { ...complete, claims: conflict.claims },
    { ...complete, sources: [change, policy, failed] }, { ...conflict, status: "unexpected" }]) {
    assert.equal(readMaterialCheck(raw)?.status, "unavailable")
  }
})

test("live sources open only a matching selected version, exclusions never count as passing",async()=>{
  const body = '{"revision":"t1"}'
  const digest = Array.from(new Uint8Array(await crypto.subtle.digest("SHA-256",new TextEncoder().encode(body))),
    b=>b.toString(16).padStart(2,"0")).join("")
  const old = { ...failed, digest, tested:"r1", revision:"t1" }
  const mixed = {...complete,sources:[...complete.sources,old],
    claims:claims.map(c=>({...c,verdict:"passed",excluded_by:[old.id]}))}
  const view=readMaterialCheck(mixed)!
  if (view.status!=="materials_complete") throw Error("expected a complete check")
  assert.equal(await compareMaterialCopy(view.claims[0].excluded[0],body),true)
  assert.equal(await compareMaterialCopy(view.claims[0].excluded[0],body+" "),false)
  assert.match(render(view).all,/构建不同，已排除.*第二轮复测.*查看原件/)
  assert.doesNotMatch(render(view,true).all,/查看原件/)
  assert.doesNotMatch(render(view,false,true).all,/查看原件/)
  for(const c of [{verdict:"failed"},{excluded_by:[passed.id]},{excluded_by:["other"]},{passed_by:[old.id]}]){
    assert.equal(readMaterialCheck({...mixed,claims:[mixed.claims[0],{...mixed.claims[1],...c}]})?.status,"unavailable")
  }
  assert.equal(readMaterialCheck({...mixed,status:"incomplete"})?.status,"unavailable")
})

test("user shortcuts only open the board or the document picker", () => {
  const help = renderToStaticMarkup(h(MaterialCheckHelp))
  assert.match(help, /导入文本.*按需.*不启动子任务.*选择资料/)
  assert.equal((help.match(/<button\b/g) ?? []).length, 1)
  const previous = (globalThis as any).window
  const events: unknown[] = []
  try {
    ;(globalThis as any).window = { dispatchEvent(event: CustomEvent) { events.push([event.type, event.detail]) } }
    openMaterialPanel("board")
    openMaterialPanel("knowledge")
    assert.deepEqual(events, [["cmspark:open-context-panel", { panel: "board" }], ["cmspark:open-context-panel", { panel: "knowledge" }]])
  } finally { (globalThis as any).window = previous }
})
