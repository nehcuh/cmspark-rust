import test from "node:test"
import assert from "node:assert/strict"
import { setImmediate } from "node:timers"
import React from "react"
import { createBriefRelay } from "../src/background/brief-relay"
import { retainedRevision, useBriefDelivery } from "../src/sidepanel/hooks/useBriefDelivery"
import { blank, type Run } from "../src/sidepanel/utils/brief-delivery"

test("the relay invalidates other windows after a committed withdrawal even if the initiating panel closed", async () => {
  const relay = createBriefRelay()
  const thread = "T-" + crypto.randomUUID()
  const channel = new BroadcastChannel("brief-status-" + thread)
  const messages: unknown[] = []
  let id = ""
  const client = {
    getState: () => "connected", isNativeDesktop: () => true, desktopBrowserConnectionCurrent: () => () => true,
    send: (frame: any) => { id = frame.id; return true },
  }
  const send = (type: string) => {
    assert.ok(relay.forward({ type, thread_id: thread, run_id: "before", token: "secret", index: 1, text: null, user_gesture: true },
      { id: "agent", url: "chrome-extension://agent/sidepanel.html" }, "agent", client, () => { throw Error("panel closed") }))
    return { id, type: "brief.state", thread_id: thread }
  }
  let timer: ReturnType<typeof setTimeout> | undefined
  try {
    const complete = new Promise<void>((resolve, reject) => {
      timer = setTimeout(() => reject(Error("missing change notification")), 2000)
      channel.onmessage = e => {
        messages.push(e.data)
        if (e.data.next_id === null) resolve()
      }
    })
    relay.receive({ ...send("brief.start"), type: "error", error: "rejected" })
    relay.receive({ ...send("brief.start"), thread_id: "other", run: { run_id: "reject" } })
    relay.receive({ ...send("brief.start"), run: { run_id: "before" } })
    relay.receive({ ...send("brief.status"), run: { run_id: "after" } })
    const confirmed = { ...send("brief.start"), run: { run_id: "after", brief: { text: "not public" } } }
    relay.receive(confirmed)
    relay.receive(confirmed)
    relay.receive({ ...send("brief.clear"), run: null })
    await complete
    assert.deepEqual(messages, [
      { thread_id: thread, run_id: "before", next_id: "after" },
      { thread_id: thread, run_id: "before", next_id: null },
    ])
  } finally {
    clearTimeout(timer)
    channel.close()
    relay.disconnect()
  }
})

test("a sibling change or reopened panel keeps only an unchanged slot's draft and never its approval", () => {
  const before: Run = {
    run_id: "before", receiver: "local", running: false, elapsed_ms: 0, versions: [1, 1],
    brief: { mode: "serial", review: "independent", goal: "compare",
      docs: ["first", "second"].map(title => ({ ...blank(), title, text: title })) },
    items: [0, 1].map(() => ({ status: "stopped", check: null, answer: null, error: "", elapsed_ms: 0 })),
  }
  const draft = { index: 1, text: "pending edit" }
  const edit = { ...draft, plan: { token: "expired", receiver: "local", run_id: "before", index: 1, version: 2,
    action: "replace" as const, calls: 1, dispatch: [] } }
  const notice = { thread_id: "T", run_id: "before", next_id: "after" }
  const next: Run = { ...before, run_id: "after", versions: [2, 1], running: true,
    brief: { ...before.brief, docs: [{ ...before.brief.docs[0], text: "changed" }, before.brief.docs[1]] } }
  assert.deepEqual(retainedRevision(before, before, edit), draft)
  assert.deepEqual(retainedRevision(before, next, edit, notice), draft)
  assert.equal(retainedRevision(before, next, edit), undefined)
  assert.equal(retainedRevision(before, next, { ...edit, text: null }, notice), undefined)
  for (const invalid of [null, { ...next, receiver: "different" }, { ...next, run_id: "unrelated" },
    { ...next, versions: [2, 2] }, { ...next, brief: { ...next.brief, goal: "different" } },
    { ...next, items: [next.items[0], { ...next.items[1], status: "withdrawn" as const }] }])
    assert.equal(retainedRevision(before, invalid, edit, notice), undefined)
})

// Render the hook with manual reads and channel delivery. No browser timing
// assumption about which of two independent message pipes wins the race.
async function pendingReads(run: (panel: {
  render: () => ReturnType<typeof useBriefDelivery>
  change: (from: string, next: string | null) => void
  reply: (index: number, id: string | null, model?: string) => Promise<void>
  respond: (index: number, frame: unknown) => Promise<void>
  requests: string[]
}) => Promise<void>) {
  const react = React as any, global = globalThis as any
  const { useState, useRef, useEffect } = react
  const { chrome, BroadcastChannel } = global
  const slots: any[] = [], requests: string[] = [], pending: ((value: unknown) => void)[] = []
  let channel: any, pos = 0, mounted = false
  try {
    react.useState = (initial: any) => {
      const i = pos++
      if (!mounted) slots[i] = typeof initial === "function" ? initial() : initial
      return [slots[i], (next: any) => { slots[i] = typeof next === "function" ? next(slots[i]) : next }]
    }
    react.useRef = (current: unknown) => slots[pos++] ??= { current }
    react.useEffect = (fn: () => void) => { if (!mounted) fn() }
    global.BroadcastChannel = class { constructor() { channel = this } }
    global.chrome = { runtime: { sendMessage: ({ type }: { type: string }) => {
      requests.push(type)
      return new Promise(resolve => pending.push(resolve))
    } } }
    function render() {
      pos = 0
      const view = useBriefDelivery("T")
      mounted = true
      return view
    }
    function change(run_id: string, next_id: string | null) {
      channel.onmessage({ data: { thread_id: "T", run_id, next_id } })
    }
    async function respond(index: number, frame: unknown) {
      pending[index](frame)
      await new Promise<void>(resolve => setImmediate(resolve))
    }
    async function reply(index: number, id: string | null, model?: string) {
      const run: Run | null = id === null ? null : { run_id: id, receiver: "local", running: false, elapsed_ms: 1,
        brief: { mode: "serial", review: "independent", goal: "read", docs: [{ ...blank(), title: "source", text: id, model }] },
        items: [{ status: "done", error: "", elapsed_ms: 1, answer: { answer: id, quote: id }, check: null }],
        versions: [1], separated: false, earlier: false, retry_plan: [], split_plan: [],
        history: [{ action: "start", versions: [1], calls: [{ step: "answer", ids: [0], outcome: "returned", model }] }] }
      await respond(index, { type: "brief.state", run, ...(run ? {} : { models: ["light", "full"] }) })
    }
    render().toggle()
    render()
    await run({ render, change, reply, respond, requests })
  } finally {
    Object.assign(react, { useState, useRef, useEffect })
    Object.assign(global, { chrome, BroadcastChannel })
  }
}

test("a committed removal during the first status read retires the late original", () =>
  pendingReads(async ({ render, change, reply, requests }) => {
    change("initial", null)
    await reply(0, "initial")
    assert.equal(render().run, undefined)
    assert.deepEqual(requests, ["brief.status", "brief.status"])
    await reply(1, null)
    assert.equal(render().run, null)
    assert.equal(render().draft.docs[0].text, "")
  }))

test("a second commit during cross-window refresh prevents the intermediate result from resurfacing", () =>
  pendingReads(async ({ render, change, reply, requests }) => {
    await reply(0, "initial")
    assert.equal(render().run?.run_id, "initial")
    change("initial", "revised")
    change("revised", null)
    assert.deepEqual(requests, ["brief.status", "brief.status", "brief.status"])
    await reply(2, null)
    await reply(1, "revised")
    assert.equal(render().run, null)
    assert.equal(render().draft.docs[0].text, "")
  }))

test("clearing the local delivery keeps the form text but does not authorize its model for another job", () =>
  pendingReads(async ({ render, change, reply, requests }) => {
    await reply(0, "initial", "light")
    assert.equal(render().draft.docs[0].model, "light")
    const clear = render().send("clear")
    change("initial", null)
    await reply(1, null)
    await clear
    assert.deepEqual(requests, ["brief.status", "brief.clear"])
    assert.deepEqual(render().models, ["light", "full"])
    assert.deepEqual(render().draft.docs, [{ ...blank(), title: "source", text: "initial" }])
    assert.equal(render().draft.mode, "serial")
  }))

for (const successor of ["clear", "withdraw", "none"]) {
  test("a late local withdrawal receipt followed by " + successor + " only exposes the latest state", () =>
    pendingReads(async ({ render, change, respond, requests }) => {
      const docs = ["one", "two"].map(text => ({ ...blank(), title: text, text }))
      const original: Run = {
        run_id: "R", receiver: "local", running: false, elapsed_ms: 1,
        brief: { mode: "serial", review: "independent", goal: "read", docs },
        items: docs.map(({ text }) => ({ status: "done", error: "", elapsed_ms: 1,
          answer: { answer: text, quote: text }, check: null })),
        versions: [1, 1], separated: false, earlier: false, retry_plan: [], split_plan: [],
        history: [{ action: "start", versions: [1, 1],
          calls: docs.map((_, i) => ({ step: "answer", ids: [i], outcome: "returned" })) }],
      }
      function withdraw(before: Run, index: number, run_id: string): Run {
        const versions = before.versions!.map((v, i) => i === index ? v + 1 : v)
        return { ...before, run_id, versions,
          brief: { ...before.brief, docs: before.brief.docs.map((d, i) => i === index ? blank() : d) },
          items: before.items.map((item, i) => i === index
            ? { status: "withdrawn", error: "", elapsed_ms: 0, answer: null, check: null } : item),
          history: [...before.history!, { action: "withdraw", index, versions, calls: [] }] }
      }
      const local = withdraw(original, 0, "S")
      await respond(0, { type: "brief.state", run: original })
      const preview = render().send("reviewChange", 0)
      await respond(1, { type: "brief.previewed", receiver: "local", token: "ok", run_id: "R",
        index: 0, action: "withdraw", version: 2, tasks: [], dispatch: [], calls: 0 })
      await preview
      const confirmation = render().send("applyChange")
      change("R", "S")
      if (successor !== "none") change("S", successor === "clear" ? null : "T")
      await respond(2, { type: "brief.state", run: local })
      const calls = ["brief.status", "brief.preview", "brief.start"]
      if (successor === "none") {
        assert.deepEqual(requests, calls)
        assert.deepEqual(render().run, local)
      } else {
        assert.deepEqual(requests, [...calls, "brief.status"])
        assert.equal(render().uncertain, true)
        assert.equal(render().revision, undefined)
        const run = successor === "clear" ? null : withdraw(local, 1, "T")
        await respond(3, { type: "brief.state", run })
        assert.deepEqual(render().run, run)
        assert.deepEqual(render().draft.docs, [blank()])
      }
      await confirmation
      assert.equal(render().uncertain, false)
      assert.equal(render().error, "")
    }))
}
