import test from "node:test"
import assert from "node:assert/strict"
import React from "react"
import { renderToStaticMarkup } from "react-dom/server"
import { createBriefRelay } from "../src/background/brief-relay"
import { DispatchPlan, Results, SplitPreview } from "../src/sidepanel/components/BriefDelivery"
import {
  blank, changeReadingMode, expectedDispatch, readBriefModels, validateBrief, formatBrief, readBriefState, readBriefPlan, readBriefRetry, readBriefStart, readRevisionPlan,
  readRevisionStart, splitCalls, splitCandidates, validateRevision, type Brief, type Run,
} from "../src/sidepanel/utils/brief-delivery"

const sender = { id: "agent", url: "chrome-extension://agent/sidepanel.html" }
function rejects(read: () => unknown) {
  try { read() } catch { return }
  assert.fail("invalid reply was accepted")
}
const frame = { type: "brief.status", thread_id: "T", user_gesture: true }
test("private material commands require a native connected workspace and never survive disconnection", () => {
  const relay = createBriefRelay()
  const sent: any[] = [], replies: any[] = []
  let alive = true
  const client = { getState: () => "connected", isNativeDesktop: () => true, desktopBrowserConnectionCurrent: () => () => alive,
    send: (row: any) => { sent.push(row); return true } }
  const respond = (r: any) => replies.push(r)
  for (const forbidden of [{ ...sender, frameId: 9 }, { ...sender, url: "https://example.com" }, undefined]) {
    assert.equal(relay.forward(frame, forbidden, "agent", client, respond), false)
  }
  for (const invalid of [{ ...client, isNativeDesktop: () => false }, { ...client, getState: () => "connecting" }]) {
    assert.equal(relay.forward(frame, sender, "agent", invalid, respond), false)
  }
  for (const malformed of [{ ...frame, type: "brief.unknown" }, { ...frame, user_gesture: false }, { ...frame, id: "replay" }]) {
    assert.equal(relay.forward(malformed, sender, "agent", client, respond), false)
  }
  assert.equal(sent.length, 0)
  assert.ok(replies.every(r => r.error))
  const forward = (request = frame) => {
    replies.length = 0
    assert.equal(relay.forward(request, sender, "agent", client, respond), true)
    assert.equal(replies.length, 0)
    return { type: "brief.state", id: sent.at(-1).id, thread_id: "T", run: null }
  }
  const good = forward()
  assert.equal(relay.receive(good), true)
  assert.deepEqual(replies, [good])
  assert.equal(relay.receive(good), true)
  assert.equal(replies.length, 1)
  relay.receive({ ...forward(), thread_id: "U" })
  assert.ok(replies[0].error)
  const split = { ...frame, type: "brief.split", run_id: "before", indices: [0, 2] }
  const started = forward(split)
  assert.deepEqual(sent.at(-1), { ...split, id: started.id })
  relay.receive(good)
  assert.equal(replies.length, 0)
  relay.receive(started)
  assert.deepEqual(replies, [started])
  const cancel = { ...frame, type: "brief.cancel", token: "selected-preview" }
  const cancelled = forward(cancel)
  assert.deepEqual(sent.at(-1), { ...cancel, id: cancelled.id })
  relay.receive(cancelled)
  assert.deepEqual(replies, [cancelled])
  const stale = forward()
  alive = false
  relay.receive(stale)
  assert.ok(replies[0].error)
  alive = true
  const pending = forward()
  relay.disconnect()
  assert.ok(replies[0].error)
  assert.equal(relay.receive(pending), true)
  assert.equal(replies.length, 1)
  assert.equal(relay.receive({ type: "board.get", id: "other" }), false)
})

const doc = { title: "商店一", text: "原件第一份", question: "", claim: "" }
const brief: Brief = { mode: "parallel", review: "independent", goal: "查找进度", docs: [doc, { ...doc, title: "商店二", text: "原件第二份", claim: "昨天开业" }] }
test("inputs are independently attributable and checked before preview without truncation", () => {
  assert.equal(validateBrief(brief), "")
  for (const docs of [[], [doc, doc], [doc, {...doc, text: "另一个正文"}], [doc, {...doc, title: "第二项"}],
    [{...doc, text:"甲".repeat(6001)}], Array.from({ length:4 }, (_, i) => ({ ...doc, title: String(i), text: i + "甲".repeat(4500) }))]) {
    assert.ok(validateBrief({ ...brief, docs }))
  }
  assert.equal(validateBrief({ ...brief, docs: [{...doc, text:"👍".repeat(6000)}] }), "")
})

test("review is bound to the original source order and copies visibly incomplete results honestly", () => {
  const tasks = brief.docs.map(d => ({title:d.title, capability:"读取", criteria:"引文"}))
  const preview = { type: "brief.previewed", receiver: "local", token: "nonce", calls: 3, tasks }
  assert.equal(readBriefPlan(preview, brief).token, "nonce")
  rejects(() => readBriefPlan({ ...preview, tasks: [...tasks].reverse() }, brief))
  const item = { status:"done", answer:{answer:"未开业",quote:"暂缓"}, check:null, error:"", elapsed_ms: 102 }
  const run = { brief: { ...brief, docs: [doc, { ...brief.docs[1], text: "昨日暂缓" }] }, receiver: "local", run_id:"one", running:false, elapsed_ms:400,
    items: [{ ...item, status:"failed", answer:null, error:"模型不可用" }, { ...item, check:{verdict:"contradicts",reason:"推迟",quote:"昨日暂缓"} }] }
  const reply = { type:"brief.state",run }
  rejects(() => readBriefState(reply, "other"))
  rejects(() => readBriefState({ ...reply, run:{ ...run, items: [item] }}))
  const summary = formatBrief(readBriefState(reply, "one")!)
  assert.match(summary, /商店一.*\n.*未完成/)
  assert.match(summary, /商店二[\s\S]*未开业[\s\S]*昨天开业[\s\S]*反证[\s\S]*昨日暂缓/)
  assert.doesNotMatch(summary, /原件第一份|模型不可用/)
})

test("a delivered part can be read and copied while only its unfinished sibling can be stopped or retried", () => {
  const item = { answer: null, check: null, error: "", elapsed_ms: 3 }
  const run: Run = { brief, receiver: "local", run_id:"one", running:true, elapsed_ms:4,
    items: [{...item,status:"answering"},{...item,status:"done",answer:{answer:"<b>已延期</b>", quote:"原件第二份"},
      check:{verdict:"unknown",reason:"日期未说明",quote:""}}] }
  const render = (run:Run) => renderToStaticMarkup(React.createElement(Results, {
    run, disabled:false, session:{send:async () => {}}
  }))
  const partial = render(run)
  assert.match(partial,/brief-stop-0/)
  assert.match(partial,/brief-copy/)
  assert.match(partial,/&lt;b&gt;已延期&lt;\/b&gt;/)
  assert.match(partial,/独立核查.*依据不足.*日期未说明/)
  assert.doesNotMatch(partial,/brief-stop-1|brief-retry|brief-clear|<b>已延期/)
  const direct = render({...run,brief:{...brief,mode:"direct"}})
  assert.match(direct,/停止全部/)
  assert.doesNotMatch(direct,/停止这份/)
  const stopped = render({...run, running:false, items:[{...item,status:"stopped"},run.items[1]]})
  assert.match(stopped,/确认补做 1 份/)
  assert.match(stopped,/清空交付/)
  assert.doesNotMatch(stopped,/确认清空|停止这份|停止全部/)
})

const original = "仅导出确认 45 秒后过期。连接不会因此中断。"
const audited: Run = {
  run_id: "test", running: false, receiver: "local", elapsed_ms: 300,
  brief: { ...brief, review: "audit", docs: [{ ...doc, text: original }] },
  items: [{
    status: "done", error: "", elapsed_ms: 300, check: null,
    answer: { answer: "确认有时限。连接 45 秒后过期。 必须续费。", quote: original },
    evidence: [original],
    audit: [
      { claim: "确认有时限。", verdict: "supports", reason: "时限为 45 秒", quote: original },
      { claim: "连接 45 秒后过期。", verdict: "contradicts", reason: "到期的是导出确认", quote: original },
      { claim: " 必须续费。", verdict: "unknown", reason: "未说明费用", quote: "" },
    ],
  }],
}
const renderRun = (run: Run) => renderToStaticMarkup(React.createElement(Results, {
  run, disabled: false, session: { send: async () => {} },
}))
const readAudit = (run: Run) => readBriefState({ type: "brief.state", run }, "test")!

const current: Run = {
  ...audited, brief, versions: [1, 1], separated: false, earlier: false, split_plan: [], retry_plan: [],
  history: [{ action: "start", versions: [1, 1], calls: [
    { step: "answer", ids: [0], outcome: "returned" }, { step: "answer", ids: [1], outcome: "returned" },
    { step: "check", ids: [1], outcome: "returned" },
  ] }],
  items: brief.docs.map((doc, i) => ({
    status: "done", error: "", elapsed_ms: 90, answer: { answer: "已完成" + i, quote: doc.text },
    check: i ? { verdict: "supports", reason: "找到记录", quote: doc.text } : null,
  })),
}
const revision = {
  type: "brief.previewed", receiver: "local", run_id: "test", token: "only-this-preview", index: 1, version: 2,
  tasks: [], action: "replace", calls: 2, dispatch: [{ step: "answer", ids: [1] }, { step: "check", ids: [1] }],
}

test("per-material model choices require a saved safe name, separate reading and matching receipts", () => {
  const list = { type: "brief.state", run: null }
  assert.deepEqual(readBriefModels(list), [])
  assert.deepEqual(readBriefModels({ ...list, models: ["fixture-light", "qwen/local:1.5b"] }), ["fixture-light", "qwen/local:1.5b"])
  for (const models of [[""], [false], ["same", "same"], ["bad\nname"], ["https://example.org"], ["a?key=b"]])
    rejects(() => readBriefModels({ ...list, models }))
  for (const mode of ["serial", "parallel"] as const) {
    const model = "fixture-light"
    const mixed: Brief = { ...brief, mode, docs: [doc, { ...brief.docs[1], model }] }
    assert.equal(validateBrief(mixed), "")
    assert.ok(validateBrief({ ...mixed, mode: "direct" }))
    assert.deepEqual(changeReadingMode(mixed, "direct"), { ...brief, mode: "direct" })
    const receiver = '"fixture" · http://127.0.0.1:8999'
    const dispatch = expectedDispatch(mixed)
    assert.deepEqual(dispatch, [
      { step: "answer", ids: [0] }, { step: "answer", ids: [1], model }, { step: "check", ids: [1], model },
    ])
    const tasks = mixed.docs.map(d => ({ title: d.title, capability: "独立阅读", criteria: "逐字查证" }))
    const plan = { type: "brief.previewed", token: "one", receiver, tasks, calls: 3, dispatch }
    readBriefPlan(plan, mixed)
    for (const wrong of [undefined, expectedDispatch(brief), [{ ...dispatch[0], model }, ...dispatch.slice(1)]])
      rejects(() => readBriefPlan({ ...plan, dispatch: wrong }, mixed))
    const run: Run = { ...current, receiver, brief: mixed, history: [{ action: "start", versions: [1, 1],
      calls: dispatch.map(call => ({ ...call, outcome: "returned" })) }] }
    const msg = { type: "brief.state", run }
    readBriefStart(msg, mixed, plan)
    rejects(() => readBriefStart(msg, brief, plan))
    rejects(() => readAudit({ ...run, history: current.history }))
    rejects(() => readAudit({ ...run, brief }))
    const view = renderRun(run)
    assert.match(view, /brief-receiver-0[^]*?&quot;fixture&quot; · http:\/\/127\.0\.0\.1:8999/)
    assert.match(view, /brief-receiver-1[^]*?&quot;fixture-light&quot; · http:\/\/127\.0\.0\.1:8999/)
    const revised = { index: 1, text: "重新提交" }
    const replan = { ...revision, receiver, dispatch: dispatch.slice(1) }
    readRevisionPlan(replan, run, revised)
    rejects(() => readRevisionPlan({ ...revision, receiver }, run, revised))
    const interrupted: Run = { ...run, items: [run.items[0], { ...run.items[1], check: null, status: "failed" }],
      retry_plan: [dispatch[2]] }
    readAudit(interrupted)
    rejects(() => readAudit({ ...interrupted, retry_plan: [{ step: "check", ids: [1] }] }))
    const retry = renderToStaticMarkup(React.createElement(DispatchPlan, { action: "retry", receiver, brief: mixed,
      dispatch: interrupted.retry_plan, items: interrupted.items }))
    assert.match(retry, /fixture-light/)
    assert.doesNotMatch(retry, /&quot;fixture&quot;|商店一/)
  }
})

test("revision requires a versioned independent item and confirms only its original index, recipient and steps", () => {
  const edit = { index: 1, text: "材料变更后的正文" }
  const render = (run: Run) => renderToStaticMarkup(React.createElement(Results, {
    run, disabled: false, session: { send: async () => {}, revision: { ...edit, plan: readRevisionPlan(revision, run, edit) } },
  }))
  for (const mode of ["parallel", "serial"] as const) {
    const run = readAudit({ ...current, brief: { ...brief, mode } })
    assert.match(renderRun(run), /brief-replace-1[^]*brief-withdraw-1/)
    const preview = render(run).split("brief-revision-plan")[1]
    assert.match(preview, /brief-revision-cancel[^]*第 1 版 → 第 2 版[^]*local[^]*最多 2 次请求/)
    assert.match(preview, /材料变更后的正文[^]*其余各份保持原状[^]*确认只重做这份/)
    assert.doesNotMatch(preview, /原件第一份|商店一|brief-clear|brief-retry/)
  }
  for (const run of [{ ...current, versions: undefined }, { ...current, running: true },
    { ...current, brief: { ...brief, mode: "direct" as const } }]) {
    assert.doesNotMatch(renderRun(run), /brief-replace-1|brief-withdraw-1/)
    rejects(() => readRevisionPlan(revision, run, edit))
  }
  for (const text of ["", "原件第二份", "原件第一份", "文".repeat(6001)]) assert.ok(validateRevision(current, { ...edit, text }))
  for (const change of [{ index: 0 }, { run_id: "older" }, { receiver: "elsewhere" }, { version: 1 }, { calls: 1 },
    { dispatch: [{ step: "answer", ids: [0] }, revision.dispatch[1]] }, { action: "relink", dispatch: [], calls: 0 }])
    rejects(() => readRevisionPlan({ ...revision, ...change }, current, edit))
  const next: Run = {
    ...current, run_id: "second", versions: [1, 2], running: true,
    brief: { ...brief, docs: [doc, { ...brief.docs[1], text: edit.text }] },
    items: [current.items[0], { status: "answering", answer: null, check: null, error: "", elapsed_ms: 0 }],
    history: [...current.history!, { action: "replace", versions: [1, 2], index: 1,
      calls: [{ step: "answer", ids: [1], outcome: "pending" }] }],
  }
  const plan = readRevisionPlan(revision, current, edit)
  const read = (run: Run) => readRevisionStart({ type: "brief.state", run }, current, { ...edit, plan })
  assert.deepEqual(read(next), next)
  for (const change of [{ run_id: "test" }, { receiver: "other" }, { versions: [2, 1] }, { brief },
    { items: [{ ...next.items[0], elapsed_ms: 0 }, next.items[1]] },
    { items: [next.items[0], { ...next.items[1], answer: { answer: "旧答", quote: "" } }] }])
    rejects(() => read({ ...next, ...change }))
})

test("a line ending change preserves a cited result locally, never an uncited answer or a different sentence", () => {
  const edit = { index: 1, text: "原件第二份\n" }
  const local = { ...revision, action: "relink", calls: 0, dispatch: [] }
  const plan = readRevisionPlan(local, current, edit)
  const next: Run = {
    ...current, run_id: "updated", versions: [1, 2],
    brief: { ...brief, docs: [doc, { ...brief.docs[1], text: edit.text }] },
    history: [...current.history!, { action: "relink", versions: [1, 2], index: 1, calls: [] }],
  }
  const read = (run: Run) => readRevisionStart({ type: "brief.state", run }, current, { ...edit, plan })
  assert.deepEqual(read(next), next)
  rejects(() => read({ ...next, items: [next.items[0], { ...next.items[1], elapsed_ms: 33 }] }))
  rejects(() => readRevisionPlan(local, current, { ...edit, text: "原件第 二份\n" }))
  rejects(() => readRevisionPlan(local, { ...current, items: [current.items[0],
    { ...current.items[1], answer: { answer: "无引用", quote: "" } }] }, edit))
  rejects(() => readRevisionPlan(local, { ...current, items: [current.items[0],
    { ...current.items[1], answer: { answer: "一问有答\n材料不足", quote: "原件第二份", sources: [[0], []] } }] }, edit))
})

test("withdrawal keeps the original positions and past request numbers, never a body, answer or retry", () => {
  const edit = { index: 1, text: null }
  const plan = readRevisionPlan({ ...revision, action: "withdraw", calls: 0, dispatch: [] }, current, edit)
  const next: Run = {
    ...current, run_id: "removed", versions: [1, 2], brief: { ...brief, docs: [doc, blank()] },
    items: [current.items[0], { status: "withdrawn", answer: null, check: null, error: "", elapsed_ms: 0 }],
    history: [...current.history!, { action: "withdraw", versions: [1, 2], index: 1, calls: [] }],
  }
  const read = (run: Run) => readRevisionStart({ type: "brief.state", run }, current, { ...edit, plan })
  const view = renderRun(read(next))
  assert.match(view, /已撤回 1 份[^]*第 2 份[^]*第 1 版 → 第 2 版/)
  assert.doesNotMatch(view + formatBrief(next), /商店二|原件第二份|已完成1|昨天开业|找到记录|brief-replace-1|brief-withdraw-1|brief-retry/)
  assert.match(view, /商店一[^]*已完成0/)
  for (const change of [{ brief }, { versions: undefined }, { retry_plan: [{ step: "answer" as const, ids: [1] }] },
    { items: [current.items[0], { ...next.items[1], error: "残余" }] },
    { history: [...next.history!, { action: "retry" as const, versions: [1, 2], calls: current.history![0].calls }] }])
    rejects(() => read({ ...next, ...change }))
  assert.ok(validateRevision(next, edit))
})

test("answers keep the exact source order within each question and reject missing or ambiguous references", () => {
  const withSources = (sources: number[][]) => readAudit({ ...current, items: [{ ...current.items[0],
    answer: { answer: "答一\n答二\n材料不足", quote: "原件\n第一份", sources } }, current.items[1]] })
  const page = renderRun(withSources([[1, 0], [0], []]))
  assert.match(page, /brief-sources-0[^]*逐问核对[^]*brief-source-0-0[^]*答一[^]*第一份[^]*原件[^]*brief-source-0-1[^]*答二[^]*原件/)
  for (const invalid of [[[0]], [[-1], [0], []], [[2], [0], []], [[1, 1], [0], []], [[], [0], []], [[1.5], [0], []], [[1], [0], [0]]])
    rejects(() => withSources(invalid))
})

const incomplete = {
  ...audited, separated: false, brief: { ...brief, mode: "direct" as const },
  items: [
    { answer: null, check: null, status: "failed" as const, error: "缺答", elapsed_ms: 10 },
    { answer: null, check: null, status: "stopped" as const, error: "已停止", elapsed_ms: 10 },
  ],
}

const answer = { step: "answer" as const, ids: [0, 1] }
const check = { step: "check" as const, ids: [1] }
const receipts: Run = {
  ...incomplete,
  retry_plan: [answer, check],
  split_plan: [{ ...answer, ids: [0] }, { ...answer, ids: [1] }, check],
  earlier: false,
  history: [{ action: "start", calls: [{ ...answer, outcome: "invalid" }] }],
}

test("initial dispatch groups the actual requests, cannot omit a source and keeps older hosts readable", () => {
  const { brief, receiver, retry_plan: dispatch } = receipts
  const tasks = brief.docs.map(d => ({ title: d.title, capability: "阅读", criteria: "核对" }))
  const reply = { type: "brief.previewed", receiver, tasks, token: "nonce", calls: 2, dispatch }
  assert.deepEqual(readBriefPlan(reply, brief), reply)
  assert.equal(readBriefPlan({ ...reply, cancelable: true }, brief).cancelable, true)
  rejects(() => readBriefPlan({ ...reply, cancelable: 1 }, brief))
  const start = (run: Run) => readBriefStart({ type: "brief.state", run }, brief, reply)
  assert.deepEqual(start(receipts), receipts)
  for (const changed of [incomplete, { ...receipts, receiver: "其他服务" },
    { ...receipts, brief: { ...brief, docs: [{ ...doc, text: "另一份正文" }, brief.docs[1]] } }]) {
    rejects(() => start(changed))
    rejects(() => readBriefState({ type: "brief.state", run: changed }, receipts))
  }
  for (const wrong of [null, {}, [], [answer], [answer, answer], [check, answer], [{ ...answer, ids: [1] }, check],
    [{ ...answer, ids: [1, 0] }, check], [answer, { ...check, ids: [0] }], receipts.split_plan]) {
    rejects(() => readBriefPlan({ ...reply, dispatch: wrong }, brief))
  }
  rejects(() => readBriefPlan({ ...reply, calls: 3 }, brief))
  const preview = renderToStaticMarkup(React.createElement(DispatchPlan, { action: "start", receiver, brief, dispatch }))
  assert.match(preview, /brief-dispatch"[^]*local[^]*最多 2 次请求/)
  assert.match(preview, /完整正文[^]*独立核查不接收初答/)
  assert.match(preview, /data-step="answer" data-ids="0,1"[^]*商店一[^]*商店二/)
  assert.equal(preview.match(/brief-dispatch-call/g)?.length, 2)
  for (const review of ["self", "independent"] as const) {
    const checkOnly = renderToStaticMarkup(React.createElement(DispatchPlan, {
      action: "retry", receiver, brief: { ...brief, review }, dispatch: [check],
    }))
    assert.match(checkOnly, /核查说法时附上待核说法，不发本份问题和共同要求/)
    assert.doesNotMatch(checkOnly, /作答时附上|取证时附上|标题、问题和完整正文/)
    assert.match(checkOnly, review === "self" ? /自查会收到初答/ : /独立核查不接收初答/)
  }
  assert.match(renderRun(incomplete), /桌面端未提供/)
})

test("host plans must match all remaining steps, including stored evidence and partial independent checks", () => {
  const run: Run = {
    ...receipts, brief: { ...receipts.brief, review: "audit", docs: brief.docs.map(d => ({ ...d, claim: "" })) },
    items: [incomplete.items[0], { ...incomplete.items[1], answer: { answer: "开业", quote: "" }, evidence: [] }],
    retry_plan: [{ step: "answer", ids: [0] }, { step: "evidence", ids: [0] }, { step: "audit", ids: [0] }, { step: "audit", ids: [1] }],
    split_plan: [{ step: "answer", ids: [0] }, { step: "evidence", ids: [0] }, { step: "audit", ids: [0] }],
  }
  const page = renderRun(readAudit(run))
  assert.match(page, /brief-retry-plan[^]*local[^]*最多 4 次请求[^]*再次发送[^]*完整正文/)
  assert.match(page, /独立取证[^]*初答[^]*摘录位置/)
  assert.match(page, /data-step="audit" data-ids="1"[^]*商店二/)
  assert.doesNotMatch(page, /data-step="evidence" data-ids="1"/)
  for (const change of [{ retry_plan: run.split_plan }, { split_plan: run.retry_plan }, { retry_plan: [] },
    { retry_plan: run.retry_plan!.slice(1) }, { split_plan: [] }, { split_plan: undefined }, { history: undefined },
    { running: true }, { earlier: undefined }]) rejects(() => readAudit({ ...run, ...change }))
  const split = renderToStaticMarkup(React.createElement(SplitPreview, {
    run: readAudit(receipts), indices: [0], select: () => {}, cancel: () => {}, confirm: () => {},
  }))
  assert.match(split, /brief-split-plan[^]*local[^]*再次发送[^]*完整正文[^]*商店一[^]*最多 1 次请求/)
  assert.doesNotMatch(split.slice(split.indexOf("brief-split-plan")), /商店二|昨天开业/)
})

test("recent attempts count merged calls once, distinguish uncertain outcomes and reject untrustworthy facts", () => {
  const run: Run = { ...receipts, separated: true, earlier: true,
    history: [...receipts.history!, { action: "split", calls: [{ step: "answer", ids: [1], outcome: "unknown" }] }] }
  const page = renderRun(readAudit(run))
  assert.match(page, /<details data-testid="brief-history"[^]*2 次尝试[^]*2 次请求[^]*local/)
  assert.match(page, /更早[^]*记录/)
  assert.match(page, /桌面版本未知/)
  const versions = (v: string) => ({ ...run, history: run.history!.map(row => ({ ...row, host_version: v })) })
  assert.match(renderRun(readAudit(versions("2.4.1"))), /桌面 2\.4\.1/)
  rejects(() => readAudit(versions("旧版 0 次请求")))
  assert.match(page, /data-outcome="invalid"[^]*结果不完整/)
  assert.match(page, /data-outcome="unknown"[^]*送达未知/)
  assert.equal(page.match(/brief-history-call/g)?.length, 2)
  assert.match(renderRun(readAudit({ ...receipts, history: [], earlier: true })), /没有可核对的请求记录/)
  for (const wrong of [null, {}, [], [{ action: "other", calls: [] }], Array(9).fill(receipts.history![0]),
    ...[null, { ...answer, ids: [] }, { ...answer, ids: [2] }, { ...answer, ids: [0, 0] }, { ...answer, ids: ["0"] },
      { ...answer, step: "audit" }, { ...answer, outcome: "sent" }, { ...answer, outcome: "pending" },
      { ...check, ids: [0] }].map(c => [{ action: "start", calls: [{ outcome: "returned", ...c }] }])]) {
    rejects(() => readAudit({ ...receipts, history: wrong } as Run))
  }
})
test("only supported direct batches with missing drafts offer separate recovery", () => {
  const page = renderRun(incomplete)
  assert.match(page, /brief-split"/)
  assert.match(page, /brief-retry"/)
  assert.doesNotMatch(page, /brief-split-preview|brief-split-confirm/)
  const { separated, ...legacy } = incomplete
  const saved = { ...incomplete.items[1], answer: { answer: "保留", quote: "" } }
  for (const other of [legacy, { ...incomplete, brief }, { ...incomplete, running: true },
    { ...incomplete, brief: { ...incomplete.brief, docs: [doc] }, items: [incomplete.items[0]] },
    { ...incomplete, items: [saved, saved] }]) {
    assert.doesNotMatch(renderRun(other), /brief-split"/)
  }
  const one = renderRun({ ...incomplete, separated: true, items: [incomplete.items[0], saved] })
  assert.match(one, /brief-split"/)
  assert.match(one, /确认补做 2 份/)
  const active: Run = { ...incomplete, separated: true, running: true,
    items: [{ ...incomplete.items[0], status: "answering" }, saved] }
  assert.match(renderRun(readAudit(active)), /brief-stop-0/)
  assert.doesNotMatch(renderRun(active), /brief-stop-1|brief-retry|brief-split"/)
})

test("separate preview limits disclosure and request counts to the selected missing answers", () => {
  const run: Run = { ...incomplete, brief: { ...incomplete.brief, docs: [
    { ...doc, question: "开业了吗？" }, brief.docs[1],
    { ...doc, title: "保留初答", text: "不得重发" }, { ...doc, title: "已交付", text: "已完成的原文" },
  ] }, items: [...incomplete.items, { ...incomplete.items[0], answer: { answer: "有初答", quote: "" } },
    { ...incomplete.items[0], status: "done", answer: { answer: "已交付", quote: "" } }] }
  const preview = (indices: number[]) => renderToStaticMarkup(React.createElement(SplitPreview, {
    run, indices, select: () => {}, cancel: () => {}, confirm: () => {},
  }))
  assert.deepEqual(splitCandidates(run), [0, 1])
  for (const invalid of [[], [0, 0], [1, 0], [-1], [0, 1.5], [2], [3], [4]]) assert.equal(splitCalls(run, invalid), 0)
  const both = preview([0, 1])
  assert.match(both, /brief-split-cancel/)
  assert.match(both, /local[\s\S]*查找进度[\s\S]*开业了吗？[\s\S]*原件第一份[\s\S]*昨天开业[\s\S]*原件第二份/)
  assert.match(both, /独立核查不接收初答[\s\S]*最多 3 次请求/)
  assert.doesNotMatch(both, /brief-split-select-[23]|不得重发|已完成的原文/)
  const first = preview([0])
  assert.match(first, /只作答[\s\S]*最多 1 次请求/)
  assert.doesNotMatch(first, /原件第二份|昨天开业/)
  assert.match(preview([1]), /最多 2 次请求/)
  assert.match(preview([]), /brief-split-confirm" disabled/)
  for (const review of ["audit", "audit_self"] as const) {
    const audit = { ...incomplete, brief: { ...incomplete.brief, review, docs: brief.docs.map(d => ({ ...d, claim: "" })) } }
    assert.equal(splitCalls(audit, [0, 1]), review === "audit" ? 6 : 4)
  }
})

test("recovery rotates attempts and cannot swap recipients, material, or an unselected row", () => {
  const next: Run = { ...incomplete, run_id: "new", separated: true, running: true,
    items: [{ ...incomplete.items[0], status: "answering", error: "" }, incomplete.items[1]] }
  const read = (run: Run) => readBriefRetry({ type: "brief.state", run }, incomplete, [0])
  assert.deepEqual(read(next), next)
  for (const change of [{ run_id: "test" }, { receiver: "other" }, { separated: false }, { separated: undefined },
    { brief: { ...next.brief, goal: "新要求" } }, { items: [next.items[0], next.items[0]] }]) {
    rejects(() => read({ ...next, ...change }))
  }
  rejects(() => readBriefState({ type: "brief.state", run: { ...incomplete, separated: "true" } }))
  rejects(() => readAudit({ ...incomplete, brief, separated: true }))
  const ordinary = { ...next, separated: false, items: [next.items[0], next.items[0]] }
  const previous = { ...incomplete, separated: true }
  assert.deepEqual(readBriefRetry({ type: "brief.state", run: ordinary }, previous), ordinary)
  rejects(() => readBriefRetry({ type: "brief.state", run: next }, previous))
})

test("reviewing initial answers needs no supplied claim and never silently discards one", () => {
  assert.equal(validateBrief(audited.brief), "")
  for (const review of ["audit", "audit_self"] as const) {
    const conflict = { ...brief, review }
    assert.match(validateBrief(conflict), /待核说法/)
    assert.equal(conflict.docs[1].claim, "昨天开业")
  }
  const docs = Array.from({ length: 4 }, (_, i) => ({ ...doc, title: String(i), text: "正文" + i }))
  const plan = { type: "brief.previewed", receiver: "local", token: "revision", calls: 12,
    tasks: docs.map(d => ({ title: d.title, capability: "核查", criteria: "回查原句" })) }
  assert.equal(readBriefPlan(plan, { ...audited.brief, docs }).calls, 12)
  rejects(() => readBriefPlan({ ...plan, calls: 13 }, { ...audited.brief, docs }))
  rejects(() => readBriefPlan(plan, { ...audited.brief, review: "audit_self", docs }))
})

test("lead-in and explanation round-trip together while old split receipts remain readable", () => {
  const item = audited.items[0]
  const row = item.audit![0]
  const read = (answer: string, ...claims: string[]) => readAudit({ ...audited, items: [{
    ...item, answer: { answer, quote: original }, audit: claims.map(claim => ({ ...row, claim })),
  }] })
  const lead = "没有。", fact = "连接不会因此中断。", next = "确认有时限。"
  const text = lead + fact + next
  assert.equal(read(text, lead + fact, next).items[0].audit?.length, 2)
  assert.equal(read(text, lead, fact, next).items[0].audit?.length, 3)
  rejects(() => read(text, lead + fact))
  rejects(() => read(text, lead, fact + next))
  rejects(() => read(text, text))
  rejects(() => read(lead + "第二问另算。", lead + "第二问另算。"))
})

test("audit receipts must cover the whole draft in order and cite only the current document", () => {
  const item = audited.items[0]
  const [a, b, c] = item.audit!
  const replace = (patch: Partial<typeof item>) => readAudit({ ...audited, items: [{ ...item, ...patch }] })
  assert.deepEqual(readAudit(audited), audited)
  assert.deepEqual(replace({ evidence: [] }).items[0].evidence, [])
  for (const audit of [null, undefined, [], [a, b], [a,b,b], [b,a,c], [a, { ...b, quote: "异件原文" }, c],
    [a, { ...b, claim: "连接45秒后过期。" }, c], [a,b,{ ...c, reason: "" }], [{ ...a, quote:"" },b,c]]) {
    rejects(() => replace({ audit }))
  }
  rejects(() => replace({ audit: [{ ...a, claim: item.answer!.answer }] }))
  rejects(() => replace({ audit: [{ ...a, claim: a.claim + b.claim }, c] }))
  rejects(() => replace({ evidence: ["另一份原文"] }))
  rejects(() => replace({ evidence: null }))
  const self: Run = { ...audited, brief: { ...audited.brief, review: "audit_self" } }
  rejects(() => readAudit(self))
  const selfCheck = { ...self, items: [{ ...item, evidence: null }] }
  assert.deepEqual(readAudit(selfCheck), selfCheck)
  assert.doesNotMatch(renderRun(selfCheck), /brief-evidence-0/)
})

test("separate excerpts never become a fabricated continuous quote", () => {
  const item = audited.items[0]
  const make = (quote: string) => readAudit({ ...audited, items: [
    { ...item, answer: { ...item.answer!, quote } }
  ] })
  const run = make("仅导出确认 45 秒后过期。\n连接不会因此中断。")
  assert.match(formatBrief(run), /45 秒后过期。」\n原文「连接/)
  assert.match(renderRun(run), /45 秒后过期。<\/blockquote><blockquote/)
  rejects(() => make("仅导出确认 45 秒后过期。\n另一份材料。"))
  rejects(() => make("仅导出确认\n仅导出确认"))
})

test("doubts are visible before collapsed support and copied alongside the unchanged draft", () => {
  const page = renderRun(audited)
  assert.match(page, /brief-audit-0/)
  assert.match(page, /brief-evidence-0/)
  assert.match(page, /brief-finding-0-1[^>]*data-verdict="contradicts"/)
  assert.match(page, /brief-finding-0-2[^>]*data-verdict="unknown"/)
  assert.match(page, /brief-supported-0[\s\S]*brief-finding-0-0/)
  assert.ok(page.indexOf("brief-finding-0-1") < page.indexOf("brief-supported-0"))
  const body = formatBrief(audited)
  assert.ok(body.includes(audited.items[0].answer!.answer))
  assert.match(body, /未检查漏答/)
  assert.match(body,/找到反证[\s\S]*连接 45 秒后过期[\s\S]*到期的是导出确认[\s\S]*连接不会因此中断/)
  assert.match(body,/依据不足[\s\S]*必须续费[\s\S]*未说明费用/)
})

test("stopping after evidence preserves draft and an explicit incomplete warning until retry", () => {
  const run: Run = { ...audited, items: [{ ...audited.items[0], status: "stopped", audit: null }] }
  assert.deepEqual(readAudit(run), run)
  assert.match(renderRun(run), /brief-evidence-0[\s\S]*确认补做 1 份/)
  assert.match(formatBrief(run), /初答未核完/)
  assert.doesNotMatch(formatBrief(run), /找到支持|已通过|无疑点/)
})
