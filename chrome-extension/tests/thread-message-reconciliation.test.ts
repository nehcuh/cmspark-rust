import assert from "node:assert/strict"
import test from "node:test"
import { readFileSync } from "node:fs"
import { join } from "node:path"
import vm from "node:vm"
import ts from "typescript"
import { agentReducer, initialState, mergeHydratedMessages, type AgentState } from "../src/sidepanel/store/agentStore"
import { buildChatAbortedMessage, buildChatErrorMessage, chatAbortedAckText, shouldClearBusyOnChatAborted } from "../src/sidepanel/hooks/useWebSocket"
import type { Message } from "../src/sidepanel/types"
import { newTempUserMessageId } from "../src/utils/temp-message-id"
import { buildChatSendErrorFrame, buildChatWireFrame } from "../src/sidepanel/utils/draft-provenance"

const thread = "thread-a"
const started = 1730000000000
const firstId = newTempUserMessageId(thread, started, "panel")
const secondId = newTempUserMessageId(thread, started + 2, "cockpit")
const storedId = `${thread}_${started + 1}_r1`
const nextStoredId = `${thread}_${started + 3}_r2`

function turn(id: string, content: string, file?: string): Message {
  return {
    id, thread_id: thread, role: "user", content, created_at: new Date(started).toISOString(),
    ...(file ? { attachments: [{ kind: "image", name: file, mime: "image/png" }] } : {}),
  }
}
function add(state: AgentState, message: Message) {
  return agentReducer(state, { type: "ADD_MESSAGE", message })
}

for (const [label, first, second, image] of [
  ["different text", "first", "second", undefined],
  ["repeated text", "repeat", "repeat", undefined],
  ["distinct images with the same caption", "look", "look", "second.png"],
] as const) {
  test(`the next optimistic turn remains visible after a confirmed turn: ${label}`, () => {
    const previous = turn(firstId, first, image && "first.png")
    const current = turn(secondId, second, image)
    let state = add(initialState, previous)
    state = add(state, { ...previous, id: storedId, client_message_id: firstId })
    state = add(state, current)
    assert.deepEqual(state.messages.map(m => [m.id, m.content, m.attachments?.[0]?.name]), [
      [storedId, first, previous.attachments?.[0]?.name], [secondId, second, image],
    ])
    state = agentReducer(state, { type: "REMOVE_MESSAGE", id: secondId })
    assert.deepEqual(state.messages.map(m => [m.id, m.attachments?.[0]?.name]), [[storedId, previous.attachments?.[0]?.name]])
  })
}

test("a late cross-panel echo keeps its original owner after history and a newer confirmation", () => {
  const first = turn(firstId, "same caption", "first.png")
  const second = turn(secondId, "same caption", "second.png")
  let state = add(initialState, { ...first, id: storedId, client_message_id: firstId })
  state = add(state, second)
  state = add(state, { ...second, id: nextStoredId, client_message_id: secondId })
  state = agentReducer(state, { type: "SET_MESSAGES", messages: [
    { ...first, id: storedId }, { ...second, id: nextStoredId },
  ] })
  state = add(state, first)
  assert.deepEqual(state.messages.map(m => [m.id, m.attachments?.[0]?.name]), [
    [storedId, "first.png"], [nextStoredId, "second.png"],
  ])
})

test("an unacknowledged repeated send survives a history containing only the preceding turn", () => {
  const previous = turn(storedId, "again")
  const current = turn(secondId, "again")
  const state = add(add(initialState, previous), current)
  const loaded = agentReducer(state, { type: "SET_MESSAGES", messages: [previous] })
  assert.deepEqual(loaded.messages.map(m => m.id), [storedId, secondId])
})

test("different images survive an uncorrelated same-caption history, then an exact receipt can adopt either id", () => {
  const own = turn(firstId, "image", "mine.png")
  const foreign = turn(storedId, "image", "other.png")
  let state = add(initialState, own)
  state = agentReducer(state, { type: "SET_MESSAGES", messages: [foreign] })
  assert.deepEqual(state.messages.map(m => m.id), [storedId, firstId])
  state = add(state, { ...own, id: nextStoredId, client_message_id: firstId })
  assert.deepEqual(state.messages.map(m => [m.id, m.attachments?.[0]?.name]), [
    [storedId, "other.png"], [nextStoredId, "mine.png"],
  ])
})

test("a receipt after history resolves both the persisted row and its pending upload", () => {
  const pending = turn(firstId, "my caption")
  const stored = turn(storedId, "server caption with document metadata", "scan.png")
  let state = add(initialState, pending)
  state = agentReducer(state, { type: "SET_MESSAGES", messages: [stored] })
  assert.deepEqual(state.messages.map(m => m.id), [storedId, firstId])
  state = add(state, { ...stored, client_message_id: firstId })
  state = add(state, pending)
  assert.deepEqual(state.messages.map(m => [m.id, m.attachments?.[0]?.name]), [[storedId, "scan.png"]])
})

test("ambiguous legacy history cannot pick between two identical unconfirmed sends", () => {
  const otherTemp = newTempUserMessageId(thread, started, "other")
  const first = turn(firstId, "same")
  const second = turn(otherTemp, "same")
  const stored = turn(storedId, "same")
  let state = add(add(initialState, first), second)
  state = agentReducer(state, { type: "SET_MESSAGES", messages: [stored] })
  assert.deepEqual(state.messages.map(m => m.id), [storedId, firstId, otherTemp])
  state = add(state, { ...stored, client_message_id: otherTemp })
  assert.deepEqual(state.messages.map(m => m.id), [storedId, firstId])
})

test("an uncorrelated service-worker echo cannot take a distinct turn sent in the same millisecond", () => {
  const old = turn(storedId, "same")
  const concurrent = turn(newTempUserMessageId(thread, started + 1, "cockpit"), "same")
  const selected = agentReducer(initialState, { type: "SET_ACTIVE_THREAD", threadId: thread })
  const state = agentReducer(add(selected, old), { type: "ADD_MESSAGE", message: concurrent, source: "chat.user" })
  assert.deepEqual(state.messages.map(m => m.id), [storedId, concurrent.id])
})

test("legacy confirmations received in reverse order stay with their original uploads", () => {
  const a = turn(firstId, "look", "a.png")
  const b = turn(secondId, "look", "b.png")
  let state = add(add(agentReducer(initialState, { type: "SET_ACTIVE_THREAD", threadId: thread }), a), b)
  state = add(state, { ...b, id: nextStoredId })
  state = add(state, { ...a, id: storedId })
  state = agentReducer(state, { type: "ADD_MESSAGE", message: a, source: "chat.user" })
  assert.deepEqual(state.messages.map(m => [m.id, m.attachments?.[0]?.name]), [[storedId, "a.png"], [nextStoredId, "b.png"]])
})

test("the service worker echoes regular sends and waits for Companion to apply queued or steered turns", () => {
  const background = readFileSync(join(process.cwd(), "src/background/index.ts"), "utf8")
  const guardStart = background.indexOf('if (["chat.send", "chat.regenerate", "file.upload"].includes(message?.type)')
  const switchStart = background.indexOf('switch (message?.type) {', guardStart)
  const start = background.indexOf('case "chat.send":', switchStart)
  const end = background.indexOf('case "computer.maximum.arm":', start)
  assert.ok(guardStart >= 0 && switchStart > guardStart && start > switchStart && end > start)
  const source = `function receive(message, sendResponse, sender = {}) { ${background.slice(guardStart, switchStart)} switch (message.type) { ${background.slice(start, end)} } }; receive`
  const code = ts.transpileModule(source, { compilerOptions: { target: ts.ScriptTarget.ES2022 } }).outputText
  const broadcasts: any[] = [], sent: any[] = [], replies: any[] = []
  let connected = true
  let supportsCtx = true
  let nativeDesktop = false
  const receive = vm.runInNewContext(code, {
    newTempUserMessageId,
    buildChatSendErrorFrame,
    buildChatWireFrame,
    workspaceSenderAllowed: () => true,
    contextMatches: { claim: () => false },
    refersToCurrentPage: () => false,
    wsClient: {
      supportsChatContext: () => supportsCtx,
      supportsTaskWindows: () => true,
      isNativeDesktop: () => nativeDesktop,
      send(frame: unknown) { sent.push(frame); return connected },
    },
    chrome: { runtime: { id: "ext-id", async sendMessage(frame: unknown) { broadcasts.push(frame) } } },
  })
  function send(text: string, flags = {}) {
    receive({ type: "chat.send", threadId: thread, message: text, chat_context: { include_page: false }, ...flags },
      (response: any) => replies.push(response.ok))
  }
  send("regular", { clientMessageId: firstId })
  send("one", { steer: true })
  send("two", { steer: true })
  send("queued", { enqueue: true })
  connected = false
  send("failed", { steer: true })
  assert.deepEqual(sent.map(frame => [frame.type, frame.message]), [
    ["chat.create", "regular"], ["chat.steer", "one"], ["chat.steer", "two"], ["chat.create", "queued"], ["chat.steer", "failed"],
  ])
  assert.equal(sent[3].enqueue, true)
  assert.deepEqual(replies, [true, true, true, true, false])
  assert.deepEqual(broadcasts.map(frame => [frame.type, frame.message_id]), [["chat.user", firstId], ["chat.error", undefined]])
  assert.equal(broadcasts[1].secondary_request, true)
  assert.equal(broadcasts[1].thread_id, thread)

  // R12-P1-06: supportsChatContext and context_review refusals also mark secondary_request: true
  broadcasts.length = 0
  connected = true
  supportsCtx = false
  send("ctx-unsupported-steer", { steer: true })
  assert.equal(broadcasts[0]?.type, "chat.error")
  assert.equal(broadcasts[0]?.secondary_request, true)
  assert.equal(broadcasts[0]?.thread_id, thread)

  broadcasts.length = 0
  supportsCtx = true
  nativeDesktop = true
  send("review-denied-enqueue", { enqueue: true, context_review: { id: "r1" } })
  assert.equal(broadcasts[0]?.type, "chat.error")
  assert.equal(broadcasts[0]?.secondary_request, true)
  assert.equal(broadcasts[0]?.thread_id, thread)
})

test("R29-P2-03: rejected secondary request error does not cause valid primary tool history to disappear on reload", () => {
  const userMsg: Message = {
    id: "u-primary-1",
    thread_id: thread,
    role: "user",
    content: "查一下官网",
    created_at: new Date(started).toISOString(),
  }
  const toolMsg: Message = {
    id: "tool-row-1",
    thread_id: thread,
    role: "tool",
    content: "",
    created_at: new Date(started + 500).toISOString(),
    tool_calls: [
      {
        id: "call-web-1",
        tool_name: "web_search",
        params: { query: "rust" },
        status: "success",
        result: { success: true },
      },
    ],
  }
  const secondaryNotice = buildChatErrorMessage(
    { error: "queue_full", secondary_request: true } as any,
    thread,
    "sec-err-local-1",
    true,
  )
  assert.equal(secondaryNotice.local_only, true, "R29-P2-03: synthetic secondary error must be marked local_only")
  const primaryAssistant: Message = {
    id: "a-primary-1",
    thread_id: thread,
    role: "assistant",
    content: "这是基于官网查询后的正式回答。",
    created_at: new Date(started + 1500).toISOString(),
  }

  // Existing live transcript has [U, T, local_only secondary notice, A_primary];
  // persistent server history reloads [U, A_primary] (no synthetic secondary notice, no tool row).
  const merged = mergeHydratedMessages([userMsg, toolMsg, secondaryNotice, primaryAssistant], [userMsg, primaryAssistant])
  assert.ok(
    merged.some(m => m.id === "tool-row-1" && m.role === "tool"),
    "R29-P2-03: valid primary tool row MUST survive history reload despite local-only secondary error notice",
  )

  // Negative control: genuine regeneration [U, A_old, T] -> [U, A_new] STILL drops stale T!
  const regeneratedAssistant: Message = {
    id: "a-regen-2",
    thread_id: thread,
    role: "assistant",
    content: "重新生成的回答",
    created_at: new Date(started + 2500).toISOString(),
  }
  const afterRegen = mergeHydratedMessages([userMsg, toolMsg, primaryAssistant], [userMsg, regeneratedAssistant])
  assert.ok(
    !afterRegen.some(m => m.id === "tool-row-1"),
    "R29-P2-03 negative control: genuine regeneration must still drop obsolete tool rows",
  )

  // R30-P2-03: rejected `chat.regenerate` without a durable `message_id` (e.g.
  // `thread_open_in_desktop` while NOT secondary_request) MUST also be marked
  // `local_only: true` so valid primary tool rows survive history reload!
  const rejectedRegenNotice = buildChatErrorMessage(
    {
      request_type: "chat.regenerate",
      error: "thread_open_in_desktop",
    },
    thread,
    "regen-rejected-local-1",
    false,
  )
  assert.equal(
    rejectedRegenNotice.local_only,
    true,
    "R30-P2-03: rejected message_id-less chat.regenerate MUST be marked local_only",
  )
  const afterRejectedRegen = mergeHydratedMessages(
    [userMsg, toolMsg, primaryAssistant, rejectedRegenNotice],
    [userMsg, primaryAssistant],
  )
  assert.ok(
    afterRejectedRegen.some(m => m.id === "tool-row-1" && m.role === "tool"),
    "R30-P2-03: valid primary tool row MUST survive history reload after rejected chat.regenerate",
  )

  // R31-P2-02 & R32-P2-02: asynchronous `file.upload_error` synthetic notice marked `local_only: true`
  // MUST NOT invalidate valid cached primary tool rows AND MUST itself survive history hydration
  // while anchored to an unchanged durable turn (and drop cleanly if the turn is regenerated)!
  const asyncUploadErrNotice: Message = {
    id: `${thread}_upload_err_${started + 2000}`,
    thread_id: thread,
    role: "assistant",
    content: "❌ 上传解析失败",
    local_only: true,
    created_at: new Date(started + 2000).toISOString(),
  }
  const afterAsyncUploadErr = mergeHydratedMessages(
    [userMsg, toolMsg, primaryAssistant, asyncUploadErrNotice],
    [userMsg, primaryAssistant],
  )
  assert.ok(
    afterAsyncUploadErr.some(m => m.id === "tool-row-1" && m.role === "tool"),
    "R31-P2-02: valid primary tool row MUST survive history reload after async file.upload_error notice",
  )
  assert.ok(
    afterAsyncUploadErr.some(m => m.id === asyncUploadErrNotice.id && m.local_only === true),
    "R32-P2-02: local_only async file.upload_error notice MUST survive history hydration",
  )
  const regeneratedUploadAssistant: Message = {
    ...primaryAssistant,
    id: "assistant-regenerated-2",
    content: "重新生成后的回答",
  }
  const afterRegenHydration = mergeHydratedMessages(
    [userMsg, toolMsg, primaryAssistant, asyncUploadErrNotice],
    [userMsg, regeneratedUploadAssistant],
  )
  assert.equal(
    afterRegenHydration.some(m => m.id === asyncUploadErrNotice.id),
    false,
    "R32-P2-02: stale local_only notice anchored to a replaced reply MUST drop on regeneration",
  )
  const afterEmptyHydration = mergeHydratedMessages([asyncUploadErrNotice], [])
  assert.ok(
    afterEmptyHydration.some(m => m.id === asyncUploadErrNotice.id),
    "R32-P2-02: leading local_only notice on an empty thread MUST survive hydration",
  )

  // R33-P2-04 & R34-P2-03: Actual production Rust host upload-parse cancellation returns
  // `{ stopped: false, cancelled: true }` with no durable `message_id`. It MUST:
  // 1) render honest cancellation copy (NOT "未找到运行中的任务"),
  // 2) clear busy (`shouldClearBusyOnChatAborted === true`),
  // 3) be marked `local_only: true` so hydrating `[U, T, A, E, ACK, E2]` against `[U, A]`
  //    preserves the valid tool row `T` AND all anchored local notices (`E`, `ACK`, `E2`)!
  const abortAck = buildChatAbortedMessage(
    { stopped: false, cancelled: true },
    thread,
    "abort-ack-local-1",
  )
  assert.equal(
    abortAck.local_only,
    true,
    "R33-P2-04: message_id-less chat.aborted acknowledgement MUST be marked local_only: true",
  )
  assert.equal(
    abortAck.content,
    "⏹ 已取消等待中的任务",
    "R34-P2-03: { stopped: false, cancelled: true } MUST render honest cancellation copy",
  )
  assert.equal(
    shouldClearBusyOnChatAborted({ stopped: false, cancelled: true }),
    true,
    "R34-P2-03: { stopped: false, cancelled: true } MUST clear busy state",
  )
  assert.equal(
    chatAbortedAckText({ stopped: false, cancelled: false }),
    "⚠️ 未找到运行中的任务（可能已停止或线程不匹配）",
    "R34-P2-03: true no-op { stopped: false, cancelled: false } retains no-running-task warning",
  )
  assert.equal(
    shouldClearBusyOnChatAborted({ stopped: false, cancelled: false }),
    false,
  )
  const secondErrNotice: Message = {
    id: `${thread}_upload_err_${started + 4000}`,
    thread_id: thread,
    role: "assistant",
    content: "❌ 已取消附件解析。",
    local_only: true,
    created_at: new Date(started + 4000).toISOString(),
  }
  const afterAbortHydration = mergeHydratedMessages(
    [userMsg, toolMsg, primaryAssistant, asyncUploadErrNotice, abortAck, secondErrNotice],
    [userMsg, primaryAssistant],
  )
  assert.ok(
    afterAbortHydration.some(m => m.id === "tool-row-1" && m.role === "tool"),
    "R33-P2-04: valid tool row MUST survive hydration after message_id-less chat.aborted ACK",
  )
  assert.ok(
    afterAbortHydration.some(m => m.id === asyncUploadErrNotice.id) &&
      afterAbortHydration.some(m => m.id === abortAck.id) &&
      afterAbortHydration.some(m => m.id === secondErrNotice.id),
    "R33-P2-04: all anchored local_only notices around chat.aborted ACK MUST survive hydration",
  )
})
