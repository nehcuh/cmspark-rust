import test from "node:test"
import assert from "node:assert/strict"
import React from "react"
import { renderToStaticMarkup } from "react-dom/server"
import { createBriefRelay } from "../src/background/brief-relay"
import { Results } from "../src/sidepanel/components/BriefDelivery"
import { validateBrief, formatBrief, readBriefState, readBriefPlan, type Brief, type Run } from "../src/sidepanel/utils/brief-delivery"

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
  const forward = () => {
    replies.length = 0
    assert.equal(relay.forward(frame, sender, "agent", client, respond), true)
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
  const run = { brief, receiver: "local", run_id:"one", running:false, elapsed_ms:400,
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
