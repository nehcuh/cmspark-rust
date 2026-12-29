import test from "node:test"
import assert from "node:assert/strict"
import { createBriefRelay } from "../src/background/brief-relay"
import { retainedRevision } from "../src/sidepanel/hooks/useBriefDelivery"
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
