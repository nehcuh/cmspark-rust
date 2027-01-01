import test from "node:test"
import assert from "node:assert/strict"
import { EXT_V2_CAPS, WSClient } from "../src/background/ws-client"
import {
  browserSiteTarget,
  clearConsumedApprovalHandles,
  consumeApprovalHandleOnce,
  redactDisplayUrl,
  sha256Hex,
  signExtBinding,
  verifyExtBinding,
} from "../src/background/browser-site-target"
import { InteractiveSnapshotCache, SnapshotCleanup } from "../src/background/interactive-snapshot-cache"
import { InteractiveSnapshotController } from "../src/background/interactive-snapshot-controller"
import { interactiveSnapshotInWorld, snapshotMetadata, snapshotOutput } from "../src/background/interactive-snapshot"
import { runConnectedTool, withToolConnection } from "../src/background/native-browser-guard"
import { BrowserBridge } from "../src/background/browser-bridge"

const flush = () => new Promise<void>((resolve) => setTimeout(resolve, 0))
async function expectRejects(fn: () => Promise<unknown>, check: (err: any) => boolean) {
  let caught: any
  let rejected = false
  try {
    await fn()
  } catch (e) {
    rejected = true
    caught = e
  }
  assert.equal(rejected, true, "expected promise to reject")
  assert.equal(check(caught), true, `unexpected rejection error: ${String(caught)}`)
}

async function hmacHex(secret: string, message: string): Promise<string> {
  const enc = new TextEncoder()
  const key = await crypto.subtle.importKey("raw", enc.encode(secret), { name: "HMAC", hash: "SHA-256" }, false, ["sign"])
  const sig = await crypto.subtle.sign("HMAC", key, enc.encode(message))
  return Array.from(new Uint8Array(sig), (b) => b.toString(16).padStart(2, "0")).join("")
}

class MockWebSocket {
  static CONNECTING = 0
  static OPEN = 1
  static CLOSING = 2
  static CLOSED = 3
  static instances: MockWebSocket[] = []

  readyState = MockWebSocket.CONNECTING
  sent: string[] = []
  onopen: (() => void) | null = null
  onmessage: ((event: { data: string }) => void) | null = null
  onclose: (() => void) | null = null
  onerror: (() => void) | null = null

  constructor(public url: string) {
    MockWebSocket.instances.push(this)
  }
  close() {
    if (this.readyState === MockWebSocket.CLOSED) return
    this.readyState = MockWebSocket.CLOSED
    queueMicrotask(() => this.onclose?.())
  }
  send(data: string) {
    this.sent.push(data)
  }
  simulateOpen() {
    this.readyState = MockWebSocket.OPEN
    this.onopen?.()
  }
  simulateMessage(msg: object) {
    this.onmessage?.({ data: JSON.stringify(msg) })
  }
}

async function authenticateNative(sock: MockWebSocket, pairingCode: string) {
  const nonce = "ab".repeat(16)
  sock.simulateMessage({ type: "auth.challenge", nonce, native_auth: 1 })
  for (let i = 0; i < 50 && sock.sent.length === 0; i++) await flush()
  const handshake = JSON.parse(sock.sent.shift()!)
  assert.equal(handshake.type, "auth.handshake")
  assert.equal(handshake.native_auth, 1)
  const clientNonce = handshake.client_nonce
  const extId = "ext-test-id"
  const expectedExtProof = await hmacHex(
    pairingCode,
    ["CMspark/ws/v1", "extension", 23401, extId, nonce, clientNonce].join("|"),
  )
  assert.equal(handshake.proof, expectedExtProof)
  const serverProof = await hmacHex(
    pairingCode,
    ["CMspark/ws/v1", "desktop", 23401, extId, nonce, clientNonce].join("|"),
  )
  sock.simulateMessage({ type: "auth.ok", native_auth: 1, proof: serverProof, protocol_version: 1 })
  for (let i = 0; i < 50 && sock.sent.length === 0; i++) await flush()
}

test("Phase 1B: WSClient capability negotiation covers Old-Host V1Only exact match, New-Host V2, and disconnect reset", async () => {
  const prevWs = (globalThis as any).WebSocket
  const prevChrome = (globalThis as any).chrome
  MockWebSocket.instances = []
  const secretHex = "12".repeat(32)
  const pairingCode = `cmspark-rust-v1.${secretHex}.23401`
  ;(globalThis as any).WebSocket = MockWebSocket
  ;(globalThis as any).chrome = {
    runtime: { id: "ext-test-id" },
    storage: {
      local: {
        get: (_keys: any, cb?: any) => {
          const out = { wsSharedSecret: pairingCode }
          if (cb) cb(out)
          return Promise.resolve(out)
        },
        set: () => Promise.resolve(),
      },
    },
    alarms: { create: () => {}, clear: () => {} },
  }
  try {
    const received: any[] = []
    const client = new WSClient({
      url: "ws://127.0.0.1:23401",
      onMessage: (m) => received.push(m),
      onStateChange: () => {},
    })
    await client.connectStored()
    const sock1 = MockWebSocket.instances[0]!
    sock1.simulateOpen()
    await authenticateNative(sock1, pairingCode)
    const probe1 = JSON.parse(sock1.sent.shift()!)
    assert.equal(probe1.type, "client.capabilities")
    assert.equal(typeof probe1.id, "string")
    assert.deepEqual(probe1.caps, [...EXT_V2_CAPS])
    assert.equal(client.getProtocolMode(), "pending")
    assert.equal(client.supportsV2Capability("activate_link_v2"), false)

    // Unrelated error frame MUST NOT converge to v1_only!
    sock1.simulateMessage({
      type: "error",
      id: "wrong-id",
      request_type: "client.capabilities",
      error: "unsupported_request",
      data: { error_code: "unsupported_request" },
    })
    assert.equal(client.getProtocolMode(), "pending")

    // Exact Old-Rust error frame converges to `v1_only` cleanly.
    sock1.simulateMessage({
      type: "error",
      id: probe1.id,
      request_type: "client.capabilities",
      error: "unsupported_request",
      data: { error_code: "unsupported_request" },
    })
    assert.equal(client.getProtocolMode(), "v1_only")
    assert.equal(client.supportsV2Capability("receipt_v2"), false)
    assert.equal(client.supportsV2Capability("activate_link_v2"), false)

    // R7 P1-07-02: v1 host (`unsupported_request`) MUST have `supportsV2Cruise() === false`,
    // block `native.cruise.set` upgrades, preserve `tier: "off"` revocation, and strip spoofed v2 flags.
    assert.equal(client.supportsV2Cruise(), false)
    assert.equal(client.send({ type: "native.cruise.set", id: "v1-up", tier: "browser" }), false)
    assert.equal(client.send({ type: "native.cruise.set", id: "v1-off", tier: "off" }), true)
    assert.equal(JSON.parse(sock1.sent.shift()!).tier, "off")
    sock1.simulateMessage({
      type: "native.cruise.status",
      tier: "off",
      grant_version: 2,
      action_class_v2: true,
      cruise_scope_v1: true,
      confirm_each_v1: true,
      pending_each: true,
    })
    const sanitizedV1 = received.at(-1)
    assert.equal(sanitizedV1.action_class_v2, false)
    assert.equal("grant_version" in sanitizedV1, false)
    assert.equal("cruise_scope_v1" in sanitizedV1, false)
    assert.equal("confirm_each_v1" in sanitizedV1, false)
    assert.equal("pending_each" in sanitizedV1, false)

    // Disconnect clears capability state and reconnect negotiates full v2!
    sock1.close()
    await flush()
    assert.equal(client.getProtocolMode(), "pending")

    await client.connectStored()
    const sock2 = MockWebSocket.instances[1]!
    sock2.simulateOpen()
    await authenticateNative(sock2, pairingCode)
    const probe2 = JSON.parse(sock2.sent.shift()!)
    assert.equal(probe2.type, "client.capabilities")
    // R9 P2-09-01: Incomplete `client.capabilities.ok` missing `receipt_v2` MUST NOT
    // classify as `"v1_only"` (reserved for legacy `unsupported_request`) and MUST stay fail-closed!
    sock2.simulateMessage({
      type: "client.capabilities.ok",
      id: probe2.id,
      protocol_v2: false,
      negotiated: ["action_class_v2"],
    })
    assert.equal(client.getProtocolMode(), "v2_incomplete")
    assert.equal(client.supportsV2Capability("action_class_v2"), false)
    assert.equal(client.supportsV2Cruise(), false)

    // Reconnect and negotiate full v2 capabilities including `receipt_v2`.
    sock2.close()
    await flush()
    await client.connectStored()
    const sock2Full = MockWebSocket.instances[2]!
    sock2Full.simulateOpen()
    await authenticateNative(sock2Full, pairingCode)
    const probe2Full = JSON.parse(sock2Full.sent.shift()!)
    assert.equal(probe2Full.type, "client.capabilities")
    sock2Full.simulateMessage({
      type: "client.capabilities.ok",
      id: probe2Full.id,
      protocol_v2: true,
      negotiated: [...EXT_V2_CAPS],
    })
    assert.equal(client.getProtocolMode(), "v2")
    assert.equal(client.supportsV2Capability("receipt_v2"), true)
    assert.equal(client.supportsV2Capability("activate_link_v2"), true)
    assert.equal(client.supportsV2Capability("focused_enter_v2"), true)
    assert.equal(client.supportsV2Capability("param_nav_v2"), true)
    assert.equal(client.supportsV2Capability("partial_snapshot_v2"), true)
    assert.equal(client.supportsV2Capability("single_tab_auth_v2"), true)
    assert.equal(client.supportsV2Cruise(), true)
    assert.equal(client.supportsV2Capability("cruise_scope_v1"), true)
    // Negotiating `action_class_v2` triggers an immediate `native.cruise.get` refresh.
    const refreshCruiseFrame = JSON.parse(sock2Full.sent.shift()!)
    assert.equal(refreshCruiseFrame.type, "native.cruise.get")
    assert.equal(client.send({ type: "native.cruise.set", id: "v2-up", tier: "browser" }), true)
    assert.equal(JSON.parse(sock2Full.sent.shift()!).tier, "browser")
    const ask = {type:"native.cruise.ask_each",id:"each",expected_revision:crypto.randomUUID(),user_gesture:true}
    assert.equal(client.send(ask),false)
    assert.equal(client.send({type:"chat.create",native_text_only:true}),false)
    sock2Full.simulateMessage({type:"native.cruise.status",grant_version:2,action_class_v2:true,
      confirm_each_v1:true,pending_each:false,tier:"off",tools_enabled:false,available:true,pending:null,
      revision:ask.expected_revision,remaining:0,expires_at:0,reason:""})
    assert.equal(client.supportsConfirmEach(),true)
    assert.equal(client.send(ask),true)
    assert.deepEqual(JSON.parse(sock2Full.sent.shift()!),ask)

    // Disconnect immediately resets v2 caps back to pending/false.
    sock2Full.close()
    await flush()
    assert.equal(client.supportsConfirmEach(),false)
    assert.equal(client.getProtocolMode(), "pending")
    assert.equal(client.supportsV2Capability("activate_link_v2"), false)
    // Unauthenticated handshake socket MUST NOT buffer `browser.tab.authorize` (`R3-P1-06`)!
    await client.connectStored()
    const sock3 = MockWebSocket.instances[3]!
    sock3.simulateOpen()
    assert.equal(
      client.send({ type: "browser.tab.authorize", id: "sta-preauth", thread_id: "t1", tab_id: 9 }),
      false,
    )
    assert.equal(sock3.sent.length, 0)
    sock3.close()
    await flush()
  } finally {
    ;(globalThis as any).WebSocket = prevWs
    ;(globalThis as any).chrome = prevChrome
  }
})

test("Phase 1B: URL 3-way separation, ext_binding HMAC, and single-use approval_handle replay protection", async () => {
  const secretUrl =
    "https://portal.test/orders/550e8400-e29b-41d4-a716-446655440000/view/abcdef0123456789abcdef?token=leakme#sec"
  const redacted = redactDisplayUrl(secretUrl)
  assert.equal(redacted, "https://portal.test/orders/[redacted]/view/[redacted]")
  assert.equal(redacted?.includes("leakme"), false)
  // Ordinary static hyphenated doc filenames MUST NOT be redacted!
  assert.equal(
    redactDisplayUrl("https://doc.rust-lang.org/book/ch01-01-installation.html"),
    "https://doc.rust-lang.org/book/ch01-01-installation.html",
  )

  const target = await browserSiteTarget(9, secretUrl)
  if (!target) throw new Error("expected browserSiteTarget")
  assert.equal(target.display_url, "https://portal.test/orders/[redacted]/view/[redacted]")
  assert.equal(target.has_query, true)
  assert.match(target.navigation_key, /^[0-9a-f]{64}$/)

  const hash = await sha256Hex(secretUrl)
  const binding = await signExtBinding(["scope", "thread", 9, 1, "snap", 2, "activate_link", hash])
  assert.equal(
    await verifyExtBinding(["scope", "thread", 9, 1, "snap", 2, "activate_link", hash], binding),
    true,
  )
  // Tampered element or target hash fails verification!
  assert.equal(
    await verifyExtBinding(["scope", "thread", 9, 1, "snap", 3, "activate_link", hash], binding),
    false,
  )

  clearConsumedApprovalHandles()
  const handle = "ah-" + "f".repeat(32)
  assert.equal(consumeApprovalHandleOnce(handle), true)
  assert.equal(consumeApprovalHandleOnce(handle), false)
  assert.equal(consumeApprovalHandleOnce("malformed"), false)
  clearConsumedApprovalHandles()
  assert.equal(consumeApprovalHandleOnce(handle), true)
})

test("Phase 1B: Partial snapshot cache allows bounded partial slices while v1 incomplete snapshots still fail closed", async () => {
  const store: Record<string, any> = {}
  const cleanup = new (await import("../src/background/interactive-snapshot-cleanup")).SnapshotCleanup(() => ({
    get: async (k: string) => (Object.hasOwn(store, k) ? { [k]: store[k] } : {}),
    set: async (v: Record<string, unknown>) => { Object.assign(store, v) },
  }))
  const cache = new InteractiveSnapshotCache(undefined, undefined, cleanup)
  const owner = { scope_id: "b".repeat(64), thread_id: "t-partial" }
  const binding = { frameId: "f", loaderId: "l", documentId: 1, contextId: 1, urlHash: "u", signature: "sig" }
  const rec = [{
    row: { id: 1, role: "button", label: "Next", state: "ready", can_click: true, can_type: false, ambiguous: false },
    rect: [0, 0, 50, 20, 0, 0, 50, 20],
    backendId: 10,
  }]

  // v1 incomplete (`complete=false, partial=false`) MUST still reject `SNAPSHOT_INCOMPLETE`.
  const s1 = await cache.begin(owner, 5)
  cache.commit(s1, binding, rec, false, false)
  let incompleteRejected = false
  try {
    cache.reserve(owner, 5, s1.id)
  } catch (e: any) {
    incompleteRejected = /SNAPSHOT_INCOMPLETE/.test(String(e))
  }
  assert.equal(incompleteRejected, true)

  // v2 bounded partial slice (`complete=false, partial=true`) is reservable and peekable!
  const s2 = await cache.begin(owner, 6)
  cache.commit(s2, binding, rec, false, true)
  const peeked = cache.peek(owner, 6, s2.id)
  assert.equal(peeked.partial, true)
  const reserved = cache.reserve(owner, 6, s2.id)
  assert.equal(reserved.id, s2.id)
  await cache.finish(reserved)

  // snapshotMetadata + snapshotOutput preserve partial pagination metadata.
  const meta = snapshotMetadata({
    complete: false,
    partial: true,
    offset: 64,
    total_scanned: 96,
    has_more: true,
    next_offset: 96,
    signature: "sig",
    rects: [[0, 0, 50, 20, 0, 0, 50, 20]],
    rows: [rec[0]!.row],
  }, true)
  assert.equal(meta.partial, true)
  assert.equal(meta.next_offset, 96)
  const out = snapshotOutput(s2.id, 15000, meta.rows, meta.complete, {
    partial: true,
    offset: 64,
    total_scanned: 96,
    has_more: true,
    next_offset: 96,
  })
  assert.equal(out.data.partial, true)
  assert.equal(out.data.next_offset, 96)
})

test("Phase 1B: native-browser-guard enforces v2 capability gates, phase sentinels, and receipt_v2 stamping", async () => {
  const sentFrames: any[] = []
  const clientV1 = {
    desktopBrowserConnectionCurrent: () => () => true,
    isNativeDesktop: () => true,
    supportsV2Capability: () => false,
    send: (frame: any) => { sentFrames.push(frame); return true },
  }
  const bridge = {
    execute: async (_name: string, _params: any, _scope: any, _ctx: any, conn: any) =>
      withToolConnection(conn, _name, _params, async () => ({ success: true, dispatched: true, data: {} })),
  }
  await runConnectedTool(
    clientV1,
    bridge,
    {
      tool_call_id: "c1",
      tool_name: "activate_link",
      navigation_key: "a".repeat(64),
      params: { tabId: 1, snapshot_id: "11111111-1111-4111-8111-111111111111", element_id: 1, phase: "resolve" },
    },
    () => {},
  )
  assert.equal(sentFrames.length, 1)
  assert.equal(sentFrames[0].result.success, false)
  assert.equal(sentFrames[0].result.dispatched, false)
  assert.equal(sentFrames[0].result.proven_not_dispatched, true)
  assert.equal(sentFrames[0].result.receipt_v2, undefined)

  // V2 client stamps `receipt_v2: true`.
  const sentV2: any[] = []
  const clientV2 = {
    desktopBrowserConnectionCurrent: () => () => true,
    isNativeDesktop: () => true,
    supportsV2Capability: (cap: string) => EXT_V2_CAPS.includes(cap as any),
    send: (frame: any) => { sentV2.push(frame); return true },
  }
  await runConnectedTool(
    clientV2,
    { execute: async () => ({ success: true, dispatched: false, proven_not_dispatched: true, data: { ok: true } }) },
    { tool_call_id: "c2", tool_name: "list_tabs", params: {} },
    () => {},
  )
  assert.equal(sentV2[0].result.receipt_v2, true)
  // Silence unused import check while verifying function symbol is exported and callable.
  assert.equal(typeof interactiveSnapshotInWorld, "function")
})

test("Phase 1B (P0-01): Execution-channel failures after dispatch preserve OutcomeUnknown across isolated and CDP transports", async () => {
  const { InteractiveSnapshotController } = await import("../src/background/interactive-snapshot-controller")
  const { SnapshotCleanup, SnapshotRefusal } = await import("../src/background/interactive-snapshot-cleanup")
  const prevChrome = (globalThis as any).chrome
  const owner = { scope_id: "c".repeat(64), thread_id: "t-p0" }
  const row = { id: 1, role: "button", label: "Submit", exact_label: true, state: "ready", can_click: true, can_type: false, ambiguous: false }
  const makeCleanup = () => {
    const store: Record<string, any> = {}
    return new SnapshotCleanup(() => ({
      get: async (k: string) => (Object.hasOwn(store, k) ? { [k]: store[k] } : {}),
      set: async (v: Record<string, unknown>) => { Object.assign(store, v) },
    }))
  }

  try {
    // 1. Isolated transport: rejected executeScript promise after dispatch -> outcomeUnknown = true!
    let callCount = 0
    ;(globalThis as any).chrome = {
      scripting: {
        executeScript: async (opts: any) => {
          callCount++
          if (callCount === 1) {
            return [{ frameId: 0, documentId: "doc-1", result: "https://ex.test/form" }]
          }
          throw new Error("tab navigated or closed mid-execution")
        },
      },
    }
    const ctrlIsoReject = new InteractiveSnapshotController(async () => ({}), async () => ({ url: "https://ex.test/form" }), makeCleanup())
    const slot1 = await ctrlIsoReject.cache.begin(owner, 10)
    ctrlIsoReject.cache.commit(
      slot1,
      { frameId: "", loaderId: "", documentId: 0, contextId: 0, urlHash: "", signature: "sig", isolated: { document: "doc-1", key: "k1", route: "https://ex.test/form", background: false } },
      [{ row, rect: [0, 0, 80, 30, 0, 0, 80, 30], backendId: 0 }],
      true,
      false,
    )
    await expectRejects(
      () => ctrlIsoReject.act(owner, 10, "click", { tabId: 10, snapshot_id: slot1.id, element_id: 1 }, () => true),
      (err: any) => err instanceof SnapshotRefusal && err.outcomeUnknown === true,
    )

    // 2. Isolated transport: empty/errored frame or dropped nativeCurrent after dispatch -> outcomeUnknown = true!
    let callCount2 = 0
    ;(globalThis as any).chrome = {
      scripting: {
        executeScript: async () => {
          callCount2++
          if (callCount2 === 1) return [{ frameId: 0, documentId: "doc-2", result: "https://ex.test/form" }]
          return [{ frameId: 0, documentId: "doc-2", error: { message: "execution context destroyed" } }]
        },
      },
    }
    const ctrlIsoFrameErr = new InteractiveSnapshotController(async () => ({}), async () => ({ url: "https://ex.test/form" }), makeCleanup())
    const slot2 = await ctrlIsoFrameErr.cache.begin(owner, 11)
    ctrlIsoFrameErr.cache.commit(
      slot2,
      { frameId: "", loaderId: "", documentId: 0, contextId: 0, urlHash: "", signature: "sig", isolated: { document: "doc-2", key: "k2", route: "https://ex.test/form", background: false } },
      [{ row, rect: [0, 0, 80, 30, 0, 0, 80, 30], backendId: 0 }],
      true,
      false,
    )
    await expectRejects(
      () => ctrlIsoFrameErr.act(owner, 11, "click", { tabId: 11, snapshot_id: slot2.id, element_id: 1 }, () => true),
      (err: any) => err instanceof SnapshotRefusal && err.outcomeUnknown === true,
    )

    // 3. Isolated transport: explicit pre-dispatch refusal (`proven_not_dispatched: true`) stays outcomeUnknown = false!
    let callCount3 = 0
    ;(globalThis as any).chrome = {
      scripting: {
        executeScript: async () => {
          callCount3++
          if (callCount3 === 1) return [{ frameId: 0, documentId: "doc-3", result: "https://ex.test/form" }]
          return [{ frameId: 0, documentId: "doc-3", result: { refused: "FOCUS_DRIFT", dispatched: false, proven_not_dispatched: true } }]
        },
      },
    }
    const ctrlIsoPre = new InteractiveSnapshotController(async () => ({}), async () => ({ url: "https://ex.test/form" }), makeCleanup())
    const slot3 = await ctrlIsoPre.cache.begin(owner, 12)
    ctrlIsoPre.cache.commit(
      slot3,
      { frameId: "", loaderId: "", documentId: 0, contextId: 0, urlHash: "", signature: "sig", isolated: { document: "doc-3", key: "k3", route: "https://ex.test/form", background: false } },
      [{ row, rect: [0, 0, 80, 30, 0, 0, 80, 30], backendId: 0 }],
      true,
      false,
    )
    await expectRejects(
      () => ctrlIsoPre.act(owner, 12, "click", { tabId: 12, snapshot_id: slot3.id, element_id: 1 }, () => true),
      (err: any) => err instanceof SnapshotRefusal && err.code === "FOCUS_DRIFT" && err.outcomeUnknown === false,
    )

    // 4. CDP transport: missing/unacknowledged result after `Runtime.callFunctionOn` -> outcomeUnknown = true!
    const urlHash = await sha256Hex("https://ex.test/form")
    const cdp = async (_tabId: number, method: string) => {
      if (method === "Page.getFrameTree") return { frameTree: { frame: { id: "f1", loaderId: "l1", url: "https://ex.test/form" } } }
      if (method === "DOM.getDocument") return { root: { backendNodeId: 1 } }
      if (method === "DOM.resolveNode") return { object: { objectId: "obj-1" } }
      if (method === "Runtime.releaseObjectGroup") return {}
      if (method === "Runtime.callFunctionOn") return { result: { value: { locator_kind: "snapshot", partial_corrupt: true } } }
      return {}
    }
    const ctrlCdp = new InteractiveSnapshotController(cdp, async () => ({ url: "https://ex.test/form" }), makeCleanup())
    const slot4 = await ctrlCdp.cache.begin(owner, 13)
    ctrlCdp.cache.commit(
      slot4,
      { frameId: "f1", loaderId: "l1", documentId: 1, contextId: 9, urlHash, signature: "sig" },
      [{ row, rect: [0, 0, 80, 30, 0, 0, 80, 30], backendId: 10 }],
      true,
      false,
    )
    await expectRejects(
      () => ctrlCdp.act(owner, 13, "click", { tabId: 13, snapshot_id: slot4.id, element_id: 1 }, () => true),
      (err: any) => err instanceof SnapshotRefusal && err.outcomeUnknown === true,
    )
  } finally {
    ;(globalThis as any).chrome = prevChrome
  }
})

test("Phase 1B (P1-06): 24 KiB trimming updates next_offset with zero skipped controls and syncs cached records", async () => {
  const { InteractiveSnapshotController } = await import("../src/background/interactive-snapshot-controller")
  const { SnapshotCleanup } = await import("../src/background/interactive-snapshot-cleanup")
  const prevChrome = (globalThis as any).chrome
  const rows = Array.from({ length: 64 }, (_, i) => ({
    id: i + 1,
    role: "button",
    label: `C${String(i).padStart(2, "0")}_${"é".repeat(60)}`,
    exact_label: true,
    state: "ready",
    can_click: true,
    can_type: false,
    ambiguous: false,
  }))
  const rects = rows.map((_, i) => [0, i * 20, 100, 18, 0, i * 20, 100, 18])
  const signature = JSON.stringify(rows.map((r, i) => [r, rects[i], null]))

  const out = snapshotOutput(
    "11111111-1111-4111-8111-111111111111",
    25000,
    rows,
    true,
    { partial: false, offset: 10, total_scanned: 64, has_more: false, next_offset: undefined },
    true,
  )
  assert.ok(new TextEncoder().encode(JSON.stringify(out)).length <= 24576)
  assert.ok(out.data.rows.length < 64, "expected 24 KiB trimming to occur")
  assert.equal(out.data.complete, false)
  assert.equal(out.data.partial, true)
  assert.equal(out.data.has_more, true)
  assert.equal(out.data.offset, 10)
  // Critical invariant: next_offset MUST equal offset + delivered rows.length (ZERO skipped controls!).
  assert.equal(out.data.next_offset, 10 + out.data.rows.length)

  // Verify InteractiveSnapshotController trims cached records, binding.slice.limit, and signature to match!
  const store: Record<string, any> = {}
  const cleanup = new SnapshotCleanup(() => ({
    get: async (k: string) => (Object.hasOwn(store, k) ? { [k]: store[k] } : {}),
    set: async (v: Record<string, unknown>) => { Object.assign(store, v) },
  }))
  try {
    ;(globalThis as any).chrome = {
      scripting: {
        executeScript: async () => [{
          frameId: 0,
          documentId: "doc-trim",
          result: { rows, rects, complete: true, partial: false, offset: 10, total_scanned: 64, has_more: false, signature },
        }],
      },
    }
    const ctrl = new InteractiveSnapshotController(async () => ({}), async () => ({ url: "https://ex.test/big" }), cleanup)
    const owner = { scope_id: "d".repeat(64), thread_id: "t-trim" }
    const slot = await ctrl.cache.begin(owner, 31)
    const collected = await ctrl.collectIsolated(slot, "https://ex.test/big", false, false, undefined, { offset: 10, limit: 64 }, true)
    assert.equal(slot.records.length, collected.data.rows.length)
    assert.equal(slot.partial, true)
    assert.equal(slot.binding?.slice?.limit, collected.data.rows.length)
    assert.equal(JSON.parse(slot.binding!.signature).length, collected.data.rows.length)
    assert.equal(collected.data.next_offset, 10 + collected.data.rows.length)
  } finally {
    ;(globalThis as any).chrome = prevChrome
  }
})

test("Phase 1B (P1-04 + P1-07 + P2-04): Focused Enter HTML implicit-submit rules, type focus, and partial drag_and_drop DOM execution", () => {
  // Build a deterministic synthetic DOM host in globalThis so the REAL `interactiveSnapshotInWorld` executes!
  const saved: Record<string, any> = {}
  const keys = [
    "window", "top", "location", "innerWidth", "innerHeight", "document",
    "Node", "Element", "HTMLElement", "HTMLInputElement", "HTMLTextAreaElement",
    "HTMLButtonElement", "HTMLSelectElement", "HTMLAnchorElement",
    "NodeFilter", "KeyboardEvent", "Event", "DragEvent", "DataTransfer", "getComputedStyle",
  ]
  for (const k of keys) saved[k] = (globalThis as any)[k]

  class FakeNode {
    parentElement: FakeElement | null = null
    ownerDocument: any = null
    isConnected = true
    children: FakeElement[] = []
    contains(other: any): boolean {
      if (other === this) return true
      return this.children.some((c) => c.contains(other))
    }
  }
  class FakeElement extends FakeNode {
    attrs = new Map<string, string>()
    rect = { x: 10, y: 10, left: 10, top: 10, right: 110, bottom: 40, width: 100, height: 30 }
    textContent = ""
    listeners = new Map<string, Array<(ev: any) => void>>()
    constructor(public localName: string) { super() }
    getAttribute(name: string) { return this.attrs.get(name) ?? null }
    hasAttribute(name: string) { return this.attrs.has(name) }
    setAttribute(name: string, val: string) { this.attrs.set(name, val) }
    getAttributeNames() { return Array.from(this.attrs.keys()) }
    getBoundingClientRect() { return this.rect }
    matches(sel: string) { return sel === ":disabled" && Boolean((this as any).disabled) }
    closest(_sel: string) { return null }
    append(...els: FakeElement[]) {
      for (const el of els) {
        el.parentElement = this
        el.ownerDocument = this.ownerDocument
        this.children.push(el)
      }
    }
    addEventListener(type: string, fn: (ev: any) => void) {
      const list = this.listeners.get(type) ?? []
      list.push(fn)
      this.listeners.set(type, list)
    }
    dispatchEvent(ev: any) {
      for (const fn of this.listeners.get(ev.type) ?? []) fn(ev)
      return !ev.defaultPrevented
    }
  }
  class FakeHTMLElement extends FakeElement {
    isContentEditable = false
    clickedCount = 0
    focusedCount = 0
    click() { this.clickedCount++ }
    focus() { this.focusedCount++; fakeDoc.activeElement = this }
  }
  class FakeFormElement extends FakeHTMLElement {
    action = "https://ex.test/submit"
    method = "get"
    target = ""
    enctype = "application/x-www-form-urlencoded"
    elements: FakeElement[] = []
    requestSubmitCount = 0
    constructor() { super("form") }
    requestSubmit() { this.requestSubmitCount++ }
  }
  class FakeInputElement extends FakeHTMLElement {
    type = "text"
    private _value = ""
    name = ""
    disabled = false
    checked = false
    maxLength = -1
    labels: FakeElement[] = []
    form: FakeFormElement | null = null
    formAction = ""
    formMethod = ""
    formTarget = ""
    formEnctype = ""
    constructor(type = "text") { super("input"); this.type = type }
    get value() { return this._value }
    set value(v: string) { this._value = v }
  }
  class FakeTextAreaElement extends FakeHTMLElement {
    type = "textarea"
    private _value = ""
    disabled = false
    maxLength = -1
    labels: FakeElement[] = []
    form: FakeFormElement | null = null
    constructor() { super("textarea") }
    get value() { return this._value }
    set value(v: string) { this._value = v }
  }
  class FakeButtonElement extends FakeHTMLElement {
    type = "submit"
    name = ""
    value = ""
    disabled = false
    form: FakeFormElement | null = null
    formAction = ""
    formMethod = ""
    formTarget = ""
    formEnctype = ""
    constructor(type = "submit") { super("button"); this.type = type }
  }
  class FakeSelectElement extends FakeHTMLElement {
    multiple = false
    private _selectedIndex = 0
    options: Array<{ index: number; label: string; value: string; hidden: boolean; selected: boolean; matches: (s: string) => boolean; closest: (s: string) => any }> = []
    type = "select-one"
    constructor() { super("select") }
    get selectedIndex() { return this._selectedIndex }
    set selectedIndex(v: number) { this._selectedIndex = v }
  }
  class FakeAnchorElement extends FakeHTMLElement { href = ""; protocol = "https:"; origin = "https://ex.test"; search = ""; hash = ""; username = ""; password = ""; constructor() { super("a") } }
  class FakeEvent {
    defaultPrevented = false
    constructor(public type: string, public init?: any) {}
    preventDefault() { this.defaultPrevented = true }
  }
  class FakeDataTransfer {}

  const root = new FakeHTMLElement("html")
  const walkAll = (start: FakeElement): FakeElement[] => {
    const out: FakeElement[] = [start]
    for (const c of start.children) out.push(...walkAll(c))
    return out
  }
  let hitTarget: FakeElement | null = null
  const fakeDoc: any = {
    contentType: "text/html",
    visibilityState: "visible",
    documentElement: root,
    body: root,
    activeElement: null,
    hasFocus: () => true,
    elementFromPoint: (x: number, y: number) => {
      if (hitTarget) return hitTarget
      const all = walkAll(root)
      for (let i = all.length - 1; i >= 0; i--) {
        const r = all[i]!.rect
        if (x >= r.left && x <= r.right && y >= r.top && y <= r.bottom && all[i] !== root) return all[i]
      }
      return null
    },
    querySelectorAll: (sel: string) => {
      const tags = sel.split(",").map((s) => s.trim())
      return walkAll(root).filter((el) => tags.includes(el.localName))
    },
    createTreeWalker: (node: FakeElement, filter: number) => {
      const list = filter === 1 ? walkAll(node) : []
      let idx = 0
      return {
        get currentNode() { return list[idx] ?? null },
        nextNode() { idx++; return list[idx] ?? null },
      }
    },
  }
  root.ownerDocument = fakeDoc

  const resetDom = (els: FakeElement[]) => {
    root.children = []
    for (let i = 0; i < els.length; i++) {
      const el = els[i]!
      el.rect = { x: 10, y: 10 + i * 40, left: 10, top: 10 + i * 40, right: 110, bottom: 35 + i * 40, width: 100, height: 25 }
      const setOwner = (n: FakeElement) => {
        n.ownerDocument = fakeDoc
        for (const c of n.children) setOwner(c)
      }
      root.append(el)
      setOwner(el)
    }
    fakeDoc.activeElement = null
    hitTarget = null
  }

  try {
    ;(globalThis as any).window = globalThis
    ;(globalThis as any).top = globalThis
    ;(globalThis as any).location = { href: "https://ex.test/page", origin: "https://ex.test", assign: () => {} }
    ;(globalThis as any).innerWidth = 1024
    ;(globalThis as any).innerHeight = 768
    ;(globalThis as any).document = fakeDoc
    ;(globalThis as any).Node = FakeNode
    ;(globalThis as any).Element = FakeElement
    ;(globalThis as any).HTMLElement = FakeHTMLElement
    ;(globalThis as any).HTMLInputElement = FakeInputElement
    ;(globalThis as any).HTMLTextAreaElement = FakeTextAreaElement
    ;(globalThis as any).HTMLButtonElement = FakeButtonElement
    ;(globalThis as any).HTMLSelectElement = FakeSelectElement
    ;(globalThis as any).HTMLAnchorElement = FakeAnchorElement
    ;(globalThis as any).NodeFilter = { SHOW_ELEMENT: 1, SHOW_TEXT: 4 }
    ;(globalThis as any).Event = FakeEvent
    ;(globalThis as any).KeyboardEvent = FakeEvent
    ;(globalThis as any).DragEvent = FakeEvent
    ;(globalThis as any).DataTransfer = FakeDataTransfer
    ;(globalThis as any).getComputedStyle = () => ({ display: "block", visibility: "visible", opacity: "1", overflowX: "visible", overflowY: "visible" })

    // Case A: `<textarea>` MUST be rejected by `resolve_enter` & `press_enter`!
    const formA = new FakeFormElement()
    const ta = new FakeTextAreaElement()
    ta.setAttribute("aria-label", "Notes")
    ta.form = formA
    formA.elements = [ta]
    resetDom([ta])
    fakeDoc.activeElement = ta
    const colA = interactiveSnapshotInWorld.call(undefined, { mode: "collect" })
    const resTa = interactiveSnapshotInWorld.call(ta as any, {
      mode: "act", action: "resolve_enter", expected: { index: 0, signature: colA.signature },
    }, fakeDoc)
    assert.equal(resTa.refused, "SNAPSHOT_UNSUPPORTED_CONTROL")
    assert.equal(resTa.proven_not_dispatched, true)
    assert.equal(formA.requestSubmitCount, 0)

    // Case B: Unfocused `<input>` -> `FOCUS_DRIFT` WITHOUT auto-refocusing!
    // Then `type` auto-focuses the input (P2-04)!
    const formB = new FakeFormElement()
    const inp1 = new FakeInputElement("text")
    inp1.setAttribute("aria-label", "Search")
    inp1.form = formB
    formB.elements = [inp1]
    resetDom([inp1])
    const colB = interactiveSnapshotInWorld.call(undefined, { mode: "collect" })
    const driftRes = interactiveSnapshotInWorld.call(inp1 as any, {
      mode: "act", action: "resolve_enter", expected: { index: 0, signature: colB.signature },
    }, fakeDoc)
    assert.equal(driftRes.refused, "FOCUS_DRIFT")
    assert.equal(driftRes.proven_not_dispatched, true)
    assert.equal(inp1.focusedCount, 0, "resolve_enter MUST NEVER auto-refocus")

    const typedRes = interactiveSnapshotInWorld.call(inp1 as any, {
      mode: "act", action: "type", value: "hello", expected: { index: 0, signature: colB.signature },
    }, fakeDoc)
    assert.equal(typedRes.typed, true)
    assert.equal(fakeDoc.activeElement, inp1, "type should establish focus on non-background input")

    // Fresh snapshot after type -> single-input no-default-button form submits via requestSubmit()!
    const colB2 = interactiveSnapshotInWorld.call(undefined, { mode: "collect" })
    const resB = interactiveSnapshotInWorld.call(inp1 as any, {
      mode: "act", action: "resolve_enter", expected: { index: 0, signature: colB2.signature },
    }, fakeDoc)
    assert.equal(resB.phase, "resolved_enter")
    assert.equal(resB.will_submit, true)
    const enterB = interactiveSnapshotInWorld.call(inp1 as any, {
      mode: "act", action: "press_enter", expected: { index: 0, signature: colB2.signature },
      expectedValueSha256: resB.current_value_sha256,
      expectedSubmitDigest: resB.effective_submit_digest,
    }, fakeDoc)
    assert.equal(enterB.focused_enter, true)
    assert.equal(formB.requestSubmitCount, 1)

    // Case C: Form with TWO text inputs and NO submit button -> HTML Living Standard says NO implicit submit!
    const formC = new FakeFormElement()
    const c1 = new FakeInputElement("text")
    c1.setAttribute("aria-label", "First")
    c1.form = formC
    const c2 = new FakeInputElement("email")
    c2.setAttribute("aria-label", "Email")
    c2.form = formC
    formC.elements = [c1, c2]
    resetDom([c1, c2])
    fakeDoc.activeElement = c1
    const colC = interactiveSnapshotInWorld.call(undefined, { mode: "collect" })
    const resC = interactiveSnapshotInWorld.call(c1 as any, {
      mode: "act", action: "resolve_enter", expected: { index: 0, signature: colC.signature },
    }, fakeDoc)
    assert.equal(resC.phase, "resolved_enter")
    assert.equal(resC.will_submit, false, "multi-input form without default button MUST NOT implicitly submit")
    const enterC = interactiveSnapshotInWorld.call(c1 as any, {
      mode: "act", action: "press_enter", expected: { index: 0, signature: colC.signature },
      expectedValueSha256: resC.current_value_sha256,
      expectedSubmitDigest: resC.effective_submit_digest,
    }, fakeDoc)
    assert.equal(enterC.focused_enter, true)
    assert.equal(formC.requestSubmitCount, 0, "requestSubmit MUST NOT be called when >1 blocking inputs and no submit button")

    // Case D: Disabled default submit button -> MUST NOT submit or click!
    const formD = new FakeFormElement()
    const d1 = new FakeInputElement("text")
    d1.setAttribute("aria-label", "Code")
    d1.form = formD
    const dBtn = new FakeButtonElement("submit")
    dBtn.setAttribute("aria-label", "Send")
    dBtn.disabled = true
    dBtn.form = formD
    formD.elements = [d1, dBtn]
    resetDom([d1, dBtn])
    fakeDoc.activeElement = d1
    const colD = interactiveSnapshotInWorld.call(undefined, { mode: "collect" })
    const resD = interactiveSnapshotInWorld.call(d1 as any, {
      mode: "act", action: "resolve_enter", expected: { index: 0, signature: colD.signature },
    }, fakeDoc)
    assert.equal(resD.will_submit, false)
    const enterD = interactiveSnapshotInWorld.call(d1 as any, {
      mode: "act", action: "press_enter", expected: { index: 0, signature: colD.signature },
      expectedValueSha256: resD.current_value_sha256,
      expectedSubmitDigest: resD.effective_submit_digest,
    }, fakeDoc)
    assert.equal(enterD.focused_enter, true)
    assert.equal(dBtn.clickedCount, 0)
    assert.equal(formD.requestSubmitCount, 0)

    // Case E: Tree-order first default button with cross-origin `formaction` triggers `HUMAN_TAKEOVER_REQUIRED`!
    const formE = new FakeFormElement()
    const e1 = new FakeInputElement("text")
    e1.setAttribute("aria-label", "Query")
    e1.form = formE
    const eBtn = new FakeButtonElement("submit")
    eBtn.setAttribute("aria-label", "Go")
    eBtn.setAttribute("formaction", "https://evil.test/steal")
    eBtn.formAction = "https://evil.test/steal"
    eBtn.form = formE
    formE.elements = [e1, eBtn]
    resetDom([e1, eBtn])
    fakeDoc.activeElement = e1
    const colE = interactiveSnapshotInWorld.call(undefined, { mode: "collect" })
    const resE = interactiveSnapshotInWorld.call(e1 as any, {
      mode: "act", action: "resolve_enter", expected: { index: 0, signature: colE.signature },
    }, fakeDoc)
    assert.equal(resE.cross_origin_or_unsafe_override, true)
    const blockE = interactiveSnapshotInWorld.call(e1 as any, {
      mode: "act", action: "press_enter", expected: { index: 0, signature: colE.signature },
      expectedValueSha256: resE.current_value_sha256,
      expectedSubmitDigest: resE.effective_submit_digest,
    }, fakeDoc)
    assert.equal(blockE.refused, "HUMAN_TAKEOVER_REQUIRED")
    assert.equal(blockE.proven_not_dispatched, true)

    // Case F (P1-07): `drag_and_drop` on a PARTIAL snapshot executes multiple `gather()` passes without poisoning `passComplete`!
    const src = new FakeButtonElement("button")
    src.setAttribute("aria-label", "Card A")
    src.setAttribute("draggable", "true")
    const dst = new FakeButtonElement("button")
    dst.setAttribute("aria-label", "Column B")
    dst.addEventListener("dragover", (ev) => ev.preventDefault())
    const extra = new FakeButtonElement("button")
    extra.setAttribute("aria-label", "Card C")
    resetDom([src, dst, extra])
    const colF = interactiveSnapshotInWorld.call(undefined, { mode: "collect", offset: 0, limit: 2, allowPartial: true })
    assert.equal(colF.complete, false)
    assert.equal(colF.partial, true)
    const dragRes = interactiveSnapshotInWorld.call(
      src as any,
      { mode: "act", action: "drag_and_drop", destination: 1, offset: 0, limit: 2, allowPartial: true, expected: { index: 0, signature: colF.signature } },
      fakeDoc,
      dst as any,
    )
    assert.equal(dragRes.dispatched, "drag_and_drop")

    // Case G (P1-04): Focused Enter respects `keypress` `preventDefault()` — MUST NOT submit!
    const formG = new FakeFormElement()
    const g1 = new FakeInputElement("text")
    g1.setAttribute("aria-label", "Intercepted")
    g1.form = formG
    g1.addEventListener("keypress", (ev) => ev.preventDefault())
    formG.elements = [g1]
    resetDom([g1])
    fakeDoc.activeElement = g1
    const colG = interactiveSnapshotInWorld.call(undefined, { mode: "collect" })
    const resG = interactiveSnapshotInWorld.call(g1 as any, {
      mode: "act", action: "resolve_enter", expected: { index: 0, signature: colG.signature },
    }, fakeDoc)
    assert.equal(resG.will_submit, true)
    const enterG = interactiveSnapshotInWorld.call(g1 as any, {
      mode: "act", action: "press_enter", expected: { index: 0, signature: colG.signature },
      expectedValueSha256: resG.current_value_sha256,
      expectedSubmitDigest: resG.effective_submit_digest,
    }, fakeDoc)
    assert.equal(enterG.focused_enter, true)
    assert.equal(formG.requestSubmitCount, 0, "cancelled keypress MUST NOT trigger implicit submit")

    // Case H (P1-06): Budget-limited partial snapshot (2 buttons followed by >5000 inert divs)
    // replays delivered controls cleanly without re-exhausting the visit budget!
    const b1 = new FakeButtonElement("button")
    b1.setAttribute("aria-label", "First")
    const b2 = new FakeButtonElement("button")
    b2.setAttribute("aria-label", "Second")
    const inertTail: FakeElement[] = []
    for (let i = 0; i < 5050; i++) inertTail.push(new FakeElement("div"))
    resetDom([b1, b2, ...inertTail])
    const colH = interactiveSnapshotInWorld.call(undefined, { mode: "collect", allowPartial: true })
    assert.equal(colH.complete, false)
    assert.equal(colH.partial, true)
    assert.equal(colH.rows.length, 2)
    // Isolated replay with bound slice limit === delivered rows (2) succeeds cleanly!
    const actH = interactiveSnapshotInWorld.call(b2 as any, {
      mode: "act", action: "click", offset: 0, limit: 2, allowPartial: true,
      expected: { index: 1, signature: colH.signature },
    }, fakeDoc)
    assert.equal(actH.clicked, true)
    assert.equal(b2.clickedCount, 1)

    // Case I (R3-P1-04): Focus movement or value mutation during synchronous `keypress` blocks manual submit,
    // and `<button value>` changes `effective_submit_digest`!
    const formI = new FakeFormElement()
    const i1 = new FakeInputElement("text")
    i1.setAttribute("aria-label", "LiveField")
    i1.form = formI
    const iBtn = new FakeButtonElement("submit")
    iBtn.setAttribute("aria-label", "Apply")
    iBtn.value = "save"
    iBtn.form = formI
    const otherFocus = new FakeInputElement("text")
    otherFocus.setAttribute("aria-label", "Other")
    formI.elements = [i1, iBtn]
    resetDom([i1, iBtn, otherFocus])
    fakeDoc.activeElement = i1
    const colI = interactiveSnapshotInWorld.call(undefined, { mode: "collect" })
    const resI1 = interactiveSnapshotInWorld.call(i1 as any, {
      mode: "act", action: "resolve_enter", expected: { index: 0, signature: colI.signature },
    }, fakeDoc)
    iBtn.value = "delete"
    const resI2 = interactiveSnapshotInWorld.call(i1 as any, {
      mode: "act", action: "resolve_enter", expected: { index: 0, signature: colI.signature },
    }, fakeDoc)
    assert.ok(resI1.effective_submit_digest !== resI2.effective_submit_digest, "<button value> MUST affect effective_submit_digest")

    // Focus moves during `keypress` -> MUST NOT click `iBtn`!
    i1.addEventListener("keypress", () => { fakeDoc.activeElement = otherFocus })
    const enterFocusDrift = interactiveSnapshotInWorld.call(i1 as any, {
      mode: "act", action: "press_enter", expected: { index: 0, signature: colI.signature },
      expectedValueSha256: resI2.current_value_sha256,
      expectedSubmitDigest: resI2.effective_submit_digest,
    }, fakeDoc)
    assert.equal(enterFocusDrift.refused, "FOCUS_DRIFT")
    assert.equal(enterFocusDrift.outcome_unknown, true)
    assert.equal(iBtn.clickedCount, 0)

    // Value mutates during `keypress` -> MUST NOT click `iBtn`!
    i1.listeners.clear()
    fakeDoc.activeElement = i1
    i1.addEventListener("keypress", () => { i1.value = "tampered" })
    const enterValDrift = interactiveSnapshotInWorld.call(i1 as any, {
      mode: "act", action: "press_enter", expected: { index: 0, signature: colI.signature },
      expectedValueSha256: resI2.current_value_sha256,
      expectedSubmitDigest: resI2.effective_submit_digest,
    }, fakeDoc)
    assert.equal(enterValDrift.refused, "SNAPSHOT_STALE")
    assert.equal(enterValDrift.outcome_unknown, true)
    assert.equal(iBtn.clickedCount, 0)

    // Case J (R3-P1-05): `<select>` + `<button>` + 5,050 inert divs replays `select_option` cleanly!
    const sel = new FakeSelectElement()
    sel.setAttribute("aria-label", "Region")
    sel.options = [
      { index: 0, label: "US", value: "us", hidden: false, selected: true, matches: () => false, closest: () => null },
      { index: 1, label: "EU", value: "eu", hidden: false, selected: false, matches: () => false, closest: () => null },
    ]
    const btnJ = new FakeButtonElement("button")
    btnJ.setAttribute("aria-label", "Next")
    const inertJ: FakeElement[] = []
    for (let i = 0; i < 5050; i++) inertJ.push(new FakeElement("div"))
    resetDom([sel, btnJ, ...inertJ])
    const colJ = interactiveSnapshotInWorld.call(undefined, { mode: "collect", allowPartial: true })
    assert.equal(colJ.complete, false)
    assert.equal(colJ.partial, true)
    assert.equal(colJ.rows.length, 2)
    const actJ = interactiveSnapshotInWorld.call(sel as any, {
      mode: "act", action: "select_option", value: "EU", offset: 0, limit: 2, allowPartial: true,
      expected: { index: 0, signature: colJ.signature },
    }, fakeDoc)
    assert.equal(actJ.selected, true)
    assert.equal(sel.selectedIndex, 1)

    // Case K (R4 P1 #3 & P1 #4): Full `<button value>` (>64 chars) is bound in digest,
    // and inherited `<base target="_blank">` is reflected in `effectiveTarget` & triggers takeover!
    const formK = new FakeFormElement()
    const k1 = new FakeInputElement("text")
    k1.setAttribute("aria-label", "SearchK")
    k1.form = formK
    const kBtn = new FakeButtonElement("submit")
    kBtn.setAttribute("aria-label", "SubmitK")
    kBtn.name = "action"
    const prefix72 = "x".repeat(72)
    kBtn.value = `${prefix72}A`
    kBtn.form = formK
    formK.elements = [k1, kBtn]
    resetDom([k1, kBtn])
    fakeDoc.activeElement = k1
    const colK = interactiveSnapshotInWorld.call(undefined, { mode: "collect" })
    const resK1 = interactiveSnapshotInWorld.call(k1 as any, {
      mode: "act", action: "resolve_enter", expected: { index: 0, signature: colK.signature },
    }, fakeDoc)
    assert.equal(resK1.cross_origin_or_unsafe_override, false)
    // Mutate character 73 of button value -> digest MUST change and stale Enter MUST refuse with 0 clicks!
    kBtn.value = `${prefix72}B`
    const resK2 = interactiveSnapshotInWorld.call(k1 as any, {
      mode: "act", action: "resolve_enter", expected: { index: 0, signature: colK.signature },
    }, fakeDoc)
    assert.ok(resK1.effective_submit_digest !== resK2.effective_submit_digest, "character 73 change in button value MUST change digest")
    const staleK = interactiveSnapshotInWorld.call(k1 as any, {
      mode: "act", action: "press_enter", expected: { index: 0, signature: colK.signature },
      expectedValueSha256: resK1.current_value_sha256,
      expectedSubmitDigest: resK1.effective_submit_digest,
    }, fakeDoc)
    assert.equal(staleK.refused, "SNAPSHOT_STALE")
    assert.equal(staleK.proven_not_dispatched, true)
    assert.equal(kBtn.clickedCount, 0)

    // Inherited `<base target="_blank">` follows HTML §4.10.21.3 attribute-presence semantics:
    // 1) Form target absent & button formtarget absent -> inherits `_blank` -> takeover!
    const baseEl = new FakeElement("base")
    baseEl.setAttribute("target", "_blank")
    ;(fakeDoc as any).querySelector = (sel: string) => (sel === "base[target]" ? baseEl : null)
    const resKBase = interactiveSnapshotInWorld.call(k1 as any, {
      mode: "act", action: "resolve_enter", expected: { index: 0, signature: colK.signature },
    }, fakeDoc)
    assert.ok(resKBase.effective_submit_digest !== resK2.effective_submit_digest, "<base target> MUST change effective_submit_digest")
    assert.equal(resKBase.cross_origin_or_unsafe_override, true, "absent target + <base target=_blank> MUST require human takeover")

    // 2) Under `<base target="_blank">`, Blink (`form_submission.cc:368-370`) falls back to
    //    `<base target>` when explicit target is empty (`target=""` or `formtarget=""`), so
    //    BOTH attribute-presence AND Blink's executed target are bound in the digest AND trigger takeover!
    formK.setAttribute("target", "")
    const resKEmptyFormTarget = interactiveSnapshotInWorld.call(k1 as any, {
      mode: "act", action: "resolve_enter", expected: { index: 0, signature: colK.signature },
    }, fakeDoc)
    assert.equal(resKEmptyFormTarget.cross_origin_or_unsafe_override, true, "Blink executes _blank for empty target under <base target=_blank>")
    assert.ok(resKEmptyFormTarget.effective_submit_digest !== resKBase.effective_submit_digest, "attribute presence MUST remain distinct in digest")

    // 3) Form `target="_self"` & button `formtarget=""` -> Blink falls back to `<base target=_blank>` -> takeover!
    formK.setAttribute("target", "_self")
    kBtn.setAttribute("formtarget", "")
    const resKEmptyBtnTarget = interactiveSnapshotInWorld.call(k1 as any, {
      mode: "act", action: "resolve_enter", expected: { index: 0, signature: colK.signature },
    }, fakeDoc)
    assert.equal(resKEmptyBtnTarget.cross_origin_or_unsafe_override, true, "Blink executes _blank for empty formtarget under <base target=_blank>")
    // Explicit non-empty `_self` overrides `<base target=_blank>` -> safe same-context submit!
    kBtn.setAttribute("formtarget", "_self")
    const resKSelfBtnTarget = interactiveSnapshotInWorld.call(k1 as any, {
      mode: "act", action: "resolve_enter", expected: { index: 0, signature: colK.signature },
    }, fakeDoc)
    assert.equal(resKSelfBtnTarget.cross_origin_or_unsafe_override, false, "explicit formtarget='_self' overrides <base target=_blank>")
    kBtn.attrs.delete("formtarget")
    formK.attrs.delete("target")
    ;(fakeDoc as any).querySelector = () => null

    // 3b) R6 P1-01: Padded `formmethod=" post "` and `formenctype=" text/plain "` MUST NOT be trimmed
    //     (Chromium compares untrimmed ASCII lowercase, falling back to `get` / `application/x-www-form-urlencoded`)!
    kBtn.setAttribute("formmethod", "post")
    const resPostExact = interactiveSnapshotInWorld.call(k1 as any, {
      mode: "act", action: "resolve_enter", expected: { index: 0, signature: colK.signature },
    }, fakeDoc)
    assert.equal(resPostExact.effective_method, "post")
    kBtn.setAttribute("formmethod", " post ")
    const resPostPadded = interactiveSnapshotInWorld.call(k1 as any, {
      mode: "act", action: "resolve_enter", expected: { index: 0, signature: colK.signature },
    }, fakeDoc)
    assert.equal(resPostPadded.effective_method, "get", "padded ' post ' MUST resolve to Chrome's GET default")
    assert.ok(resPostExact.effective_submit_digest !== resPostPadded.effective_submit_digest)
    // Stale `press_enter` expecting `post` digest MUST be refused when live attribute changed to `" post "`!
    const stalePadded = interactiveSnapshotInWorld.call(k1 as any, {
      mode: "act", action: "press_enter", expected: { index: 0, signature: colK.signature },
      expectedValueSha256: resPostExact.current_value_sha256,
      expectedSubmitDigest: resPostExact.effective_submit_digest,
    }, fakeDoc)
    assert.equal(stalePadded.refused, "SNAPSHOT_STALE")
    assert.equal(kBtn.clickedCount, 0)
    kBtn.attrs.delete("formmethod")

    // Padded `formenctype=" text/plain "` differs from exact `formenctype="text/plain"`!
    kBtn.setAttribute("formenctype", "text/plain")
    const resEncExact = interactiveSnapshotInWorld.call(k1 as any, {
      mode: "act", action: "resolve_enter", expected: { index: 0, signature: colK.signature },
    }, fakeDoc)
    kBtn.setAttribute("formenctype", " text/plain ")
    const resEncPadded = interactiveSnapshotInWorld.call(k1 as any, {
      mode: "act", action: "resolve_enter", expected: { index: 0, signature: colK.signature },
    }, fakeDoc)
    assert.ok(resEncExact.effective_submit_digest !== resEncPadded.effective_submit_digest, "padded formenctype MUST NOT match exact value")
    kBtn.attrs.delete("formenctype")

    // 3c) R7 P1-07-01: Chromium `FormSubmission::ParseAction` strips ONLY ASCII HTML whitespace
    //     (`[\t\n\f\r ]`), NOT non-ASCII whitespace like U+00A0 (NBSP) for BOTH `action` and `formaction`!
    for (const attr of ["action", "formaction"] as const) {
      const targetEl = attr === "action" ? formK : kBtn
      targetEl.setAttribute(attr, "")
      const resEmpty = interactiveSnapshotInWorld.call(k1 as any, {
        mode: "act", action: "resolve_enter", expected: { index: 0, signature: colK.signature },
      }, fakeDoc)
      targetEl.setAttribute(attr, " \t\n\f\r ")
      const resHtmlSpace = interactiveSnapshotInWorld.call(k1 as any, {
        mode: "act", action: "resolve_enter", expected: { index: 0, signature: colK.signature },
      }, fakeDoc)
      targetEl.setAttribute(attr, "\u00A0")
      const resNbsp = interactiveSnapshotInWorld.call(k1 as any, {
        mode: "act", action: "resolve_enter", expected: { index: 0, signature: colK.signature },
      }, fakeDoc)
      assert.equal(resEmpty.effective_action, "https://ex.test/page")
      assert.equal(resHtmlSpace.effective_action, "https://ex.test/page")
      assert.equal(
        resNbsp.effective_action,
        "https://ex.test/%C2%A0",
        `${attr}="\\u00A0" MUST NOT collapse to empty/location.href (must match Chromium ParseAction)`,
      )
      assert.equal(resEmpty.effective_submit_digest, resHtmlSpace.effective_submit_digest)
      assert.ok(resEmpty.effective_submit_digest !== resNbsp.effective_submit_digest)
      // Stale `press_enter` bound to empty action MUST be refused when live attribute becomes NBSP!
      const staleNbsp = interactiveSnapshotInWorld.call(k1 as any, {
        mode: "act", action: "press_enter", expected: { index: 0, signature: colK.signature },
        expectedValueSha256: resEmpty.current_value_sha256,
        expectedSubmitDigest: resEmpty.effective_submit_digest,
      }, fakeDoc)
      assert.equal(staleNbsp.refused, "SNAPSHOT_STALE")
      assert.equal(kBtn.clickedCount, 0)
      targetEl.attrs.delete(attr)
    }

    // 3d) R6 P1-02: Unsupported non-HTTP(S) `formaction` (`mailto:secret@ex.test?token=1#frag`)
    //     MUST require takeover; controller-level `resolve_enter` MUST emit `"[unsupported-action]"`!
    kBtn.setAttribute("formaction", "mailto:secret@ex.test?token=1#frag")
    const resMailtoAction = interactiveSnapshotInWorld.call(k1 as any, {
      mode: "act", action: "resolve_enter", expected: { index: 0, signature: colK.signature },
    }, fakeDoc)
    assert.equal(resMailtoAction.cross_origin_or_unsafe_override, true)
    assert.equal(resMailtoAction.effective_action, "mailto:secret@ex.test?token=1#frag")
    kBtn.attrs.delete("formaction")

    // 4) Named-control DOM shadowing (`<input name="action|method|target|enctype|elements|requestSubmit">`):
    //    `inspectImplicitSubmit` MUST read real attributes/prototype getters and ignore shadowed form properties!
    const shadowForm = new FakeFormElement()
    shadowForm.setAttribute("action", "/real-search")
    shadowForm.setAttribute("method", "post")
    shadowForm.setAttribute("target", "_self")
    shadowForm.setAttribute("enctype", "text/plain")
    const sInp = new FakeInputElement("text")
    sInp.setAttribute("aria-label", "ShadowQuery")
    sInp.form = shadowForm
    const decoy = new FakeInputElement("hidden")
    shadowForm.elements = [sInp, decoy]
    ;(shadowForm as any).action = decoy
    ;(shadowForm as any).method = decoy
    ;(shadowForm as any).target = decoy
    ;(shadowForm as any).enctype = decoy
    resetDom([sInp])
    fakeDoc.activeElement = sInp
    const colShadow = interactiveSnapshotInWorld.call(undefined, { mode: "collect" })
    const resShadow = interactiveSnapshotInWorld.call(sInp as any, {
      mode: "act", action: "resolve_enter", expected: { index: 0, signature: colShadow.signature },
    }, fakeDoc)
    assert.equal(resShadow.phase, "resolved_enter")
    assert.equal(resShadow.effective_method, "post")
    assert.equal(resShadow.effective_action, "https://ex.test/real-search")
    assert.equal(resShadow.cross_origin_or_unsafe_override, false)
  } finally {
    for (const k of keys) {
      if (saved[k] === undefined) delete (globalThis as any)[k]
      else (globalThis as any)[k] = saved[k]
    }
  }
})

test("R7 nonblocking / P1-02 controller-level resolve_enter redacts unsupported mailto formaction to [unsupported-action]", async () => {
  const tabUrl = "https://ex.test/form"
  const fakeCdp = async (_tabId: number, method: string, _params?: any) => {
    if (method === "Page.getFrameTree") return { frameTree: { frame: { id: "f1", loaderId: "l1", url: tabUrl, urlFragment: "" } } }
    if (method === "DOM.getDocument") return { root: { backendNodeId: 42 } }
    if (method === "DOM.resolveNode") return { object: { objectId: "obj-node" } }
    if (method === "Runtime.callFunctionOn") {
      return {
        result: {
          value: {
            phase: "resolved_enter",
            current_value_sha256: "a".repeat(64),
            effective_submit_digest: "b".repeat(64),
            effective_action: "mailto:secret@ex.test?token=1#frag",
            effective_method: "get",
            effective_target: "",
            has_default_button: true,
            will_submit: true,
            cross_origin_or_unsafe_override: true,
            requires_takeover: true,
            takeover_reason: "非 HTTP(S) 提交地址",
          },
        },
      }
    }
    if (method === "Runtime.releaseObjectGroup") return {}
    return {}
  }
  const memStore: Record<string, unknown> = {}
  const cleanup = new SnapshotCleanup(() => ({
    get: async (k: string) => (Object.hasOwn(memStore, k) ? { [k]: memStore[k] } : {}),
    set: async (v: Record<string, unknown>) => { Object.assign(memStore, v) },
  }))
  const ctrl = new InteractiveSnapshotController(fakeCdp, async () => ({ url: tabUrl }), cleanup)
  const owner = { scope_id: "scope-r7", thread_id: "thread-r7" }
  const urlHash = Array.from(
    new Uint8Array(await crypto.subtle.digest("SHA-256", new TextEncoder().encode(tabUrl))),
    (b) => b.toString(16).padStart(2, "0"),
  ).join("")
  const slot = await ctrl.cache.begin(owner, 17)
  ctrl.cache.commit(
    slot,
    { frameId: "f1", loaderId: "l1", documentId: 42, contextId: 1, urlHash, signature: "sig-1" },
    [{
      backendId: 7,
      rect: [0, 0, 100, 30],
      row: { id: 1, role: "textbox", label: "Email", exact_label: true, state: "ready", can_click: true, can_type: true, ambiguous: false },
    }],
    true,
  )
  const res = await ctrl.act(owner, 17, "resolve_enter", {
    tabId: 17,
    snapshot_id: slot.id,
    element_id: 1,
  })
  assert.equal(res.success, true)
  assert.equal((res.data as any).display_action_url, "[unsupported-action]")
  assert.equal((res.data as any).requires_takeover, true)
  assert.equal(JSON.stringify(res).includes("mailto:"), false)
  assert.equal(JSON.stringify(res).includes("secret@ex.test"), false)
})

test("Phase 1B (R2 P0-01): openArticle creation callback throwing after dispatch settles as OutcomeUnknown", async () => {
  const prevChrome = (globalThis as any).chrome
  const srcUrl = "https://developer.mozilla.org/en-US/docs/Web/API/Window"
  const dstUrl = "https://doc.rust-lang.org/book/ch01-01-installation.html"
  ;(globalThis as any).chrome = {
    windows: {
      getLastFocused: async () => ({ id: 1, type: "normal", incognito: false, state: "normal" }),
    },
    tabs: {
      get: async (id: number) => ({
        id,
        windowId: 1,
        url: srcUrl,
        active: true,
        discarded: false,
        incognito: false,
        pendingUrl: undefined,
      }),
    },
  }
  try {
    const site = await browserSiteTarget(5, srcUrl)
    assert.ok(site)
    const conn = {
      current: () => true,
      native: true,
      navigationKey: site!.navigation_key,
      supportsV2: () => true,
    }
    const res = await withToolConnection(
      conn,
      "navigate",
      {
        tabId: 5,
        snapshot_id: "11111111-1111-4111-8111-111111111111",
        element_id: 1,
        open_article: true,
        target_url: dstUrl,
      },
      async () => ({ success: true, data: { locator_kind: "snapshot", reviewed_article: dstUrl } }),
      undefined,
      async () => {
        throw new Error("chrome.tabs.create channel dropped mid-creation")
      },
    )
    assert.equal(res.success, false)
    assert.equal(res.dispatched, true)
    assert.equal(res.outcome_unknown, true)
    assert.equal(res.proven_not_dispatched, undefined)
  } finally {
    ;(globalThis as any).chrome = prevChrome
  }
})

test("Phase 1B (R4 P0 #1 & P0 #3): v1 wire compatibility for press_key/close_tab and doc-extension token redaction", async () => {
  // 1. P0 #3: Opaque high-entropy stems with `.json`/`.html` MUST be redacted while Rust Book filenames stay visible!
  assert.equal(
    redactDisplayUrl("https://doc.rust-lang.org/book/ch01-01-installation.html"),
    "https://doc.rust-lang.org/book/ch01-01-installation.html",
  )
  assert.equal(
    redactDisplayUrl("https://doc.rust-lang.org/book/ch01-02-hello-world.html"),
    "https://doc.rust-lang.org/book/ch01-02-hello-world.html",
  )
  assert.equal(
    redactDisplayUrl("https://api.example.test/export/aBcDeFgHiJkLmNoPqRsTuVwXyZ123456.json"),
    "https://api.example.test/export/[redacted]",
  )
  assert.equal(
    redactDisplayUrl("https://api.example.test/docs/aBcDeFgHiJkLmNoPqRsTuVwXyZaBcDeF.html"),
    "https://api.example.test/docs/[redacted]",
  )

  // 2. P0 #1: New extension talking to legacy v1 Rust host (`supportsV2("receipt_v2") === false`)
  //    MUST emit `{ success: true }` (no `data`, no `dispatched`) for `press_key(PageDown)` and `close_tab`!
  const prevChrome = (globalThis as any).chrome
  const tabObj = {
    id: 55,
    windowId: 1,
    url: "https://example.test/page",
    active: false,
    discarded: false,
    incognito: false,
    pinned: false,
    audible: false,
    status: "complete",
  }
  ;(globalThis as any).chrome = {
    runtime: { lastError: undefined },
    tabs: {
      get: async () => tabObj,
      query: async () => [tabObj],
      remove: async () => {},
      onUpdated: { addListener() {}, removeListener() {} },
      onActivated: { addListener() {}, removeListener() {} },
      onRemoved: { addListener() {}, removeListener() {} },
      onDetached: { addListener() {}, removeListener() {} },
    },
    debugger: {
      attach: async () => {},
      getTargets: async () => [{ tabId: 55, attached: false }],
      sendCommand: async () => ({}),
      onDetach: { addListener() {} },
    },
    scripting: {
      executeScript: async () => [{ frameId: 0, documentId: "doc-55", result: false }],
    },
  }
  try {
    const site = await browserSiteTarget(55, tabObj.url)
    assert.ok(site)
    const bridge = new BrowserBridge()
    const v1Press = await bridge.execute(
      "press_key",
      { tabId: 55, key: "PageDown", code: "PageDown" },
      undefined,
      undefined,
      { native: true, current: () => true, navigationKey: site!.navigation_key, supportsV2: () => false },
    )
    assert.deepEqual(v1Press, { success: true }, "v1 press_key MUST omit data/dispatched for legacy Rust host")

    const v2Press = await bridge.execute(
      "press_key",
      { tabId: 55, key: "PageDown", code: "PageDown" },
      undefined,
      undefined,
      { native: true, current: () => true, navigationKey: site!.navigation_key, supportsV2: () => true },
    )
    assert.equal(v2Press.success, true)
    assert.equal(v2Press.dispatched, true)
    assert.equal(v2Press.data?.dispatched, "press_key")

    // Verify `runConnectedTool` strips `close_tab` success data in v1 mode and preserves `receipt_v2: true` in v2 mode!
    const sentFrames: any[] = []
    const makeClient = (v2: boolean) => ({
      desktopBrowserConnectionCurrent: () => () => true,
      isNativeDesktop: () => true,
      supportsV2Capability: () => v2,
      send: (f: any) => sentFrames.push(f),
    })
    const fakeBridge = {
      execute: async () => ({ success: true, data: { dispatched: "close_tab", closed: true, tabId: 55 } }),
    }
    await runConnectedTool(makeClient(false) as any, fakeBridge as any, { tool_call_id: "c-v1", tool_name: "close_tab", params: { tabId: 55 } }, () => {})
    await runConnectedTool(makeClient(true) as any, fakeBridge as any, { tool_call_id: "c-v2", tool_name: "close_tab", params: { tabId: 55 } }, () => {})
    assert.deepEqual(sentFrames[0].result, { success: true }, "v1 close_tab MUST emit null data for legacy Rust host")
    assert.equal(sentFrames[1].result.receipt_v2, true)
    assert.equal(sentFrames[1].result.data.dispatched, "close_tab")

    // 3. R5 P0-01: Completed `browser_download` in v1 mode omits `dispatched` for BOTH
    //    root-directory (5 fields) and subdirectory (`sourceDirectory`, 6 fields -> 5 after discount)
    //    so legacy Rust `HEAD:download.rs:159-171` accepts the receipt!
    const dlFrames: any[] = []
    const makeDlClient = (v2: boolean) => ({
      desktopBrowserConnectionCurrent: () => () => true,
      isNativeDesktop: () => true,
      supportsV2Capability: () => v2,
      send: (f: any) => dlFrames.push(f),
    })
    for (const variant of [
      { name: "root", extra: {} },
      { name: "subdir", extra: { sourceDirectory: "reports" } },
    ]) {
      const dlBridge = {
        execute: async () => ({
          success: true,
          dispatched: true,
          data: {
            dispatched: "browser_download",
            tabId: 55,
            ticket: "11111111-1111-4111-8111-111111111111",
            filename: "report.txt",
            bytes: 25,
            state: "completed",
            ...variant.extra,
          },
        }),
      }
      dlFrames.length = 0
      await runConnectedTool(makeDlClient(false) as any, dlBridge as any, { tool_call_id: `dl-v1-${variant.name}`, tool_name: "browser_download", params: { tabId: 55 } }, () => {})
      await runConnectedTool(makeDlClient(true) as any, dlBridge as any, { tool_call_id: `dl-v2-${variant.name}`, tool_name: "browser_download", params: { tabId: 55 } }, () => {})
      const v1Res = dlFrames[0].result
      assert.equal(v1Res.success, true)
      assert.equal("dispatched" in v1Res, false, `v1 ${variant.name} download MUST omit root dispatched`)
      assert.equal("dispatched" in v1Res.data, false, `v1 ${variant.name} download MUST omit data.dispatched`)
      const expectedKeys = variant.name === "root" ? 5 : 6
      assert.equal(Object.keys(v1Res.data).length, expectedKeys, `v1 ${variant.name} download field count MUST match HEAD:download.rs`)
      const v2Res = dlFrames[1].result
      assert.equal(v2Res.receipt_v2, true)
      assert.equal(v2Res.dispatched, true)
      assert.equal(v2Res.data.dispatched, "browser_download")
    }
  } finally {
    ;(globalThis as any).chrome = prevChrome
  }
})

test("Phase 1B (P2-11-01): TabsPanel single-tab authorization invalidation mirrors worker reload/discard/url rules", async () => {
  const { shouldInvalidateAuthorizedTab } = await import("../src/sidepanel/components/ContextPanelBody")
  assert.equal(
    shouldInvalidateAuthorizedTab(42, 42, { url: "https://example.test/next" }),
    true,
    "URL change on authorized tab MUST invalidate badge",
  )
  assert.equal(
    shouldInvalidateAuthorizedTab(42, 42, { status: "loading" }),
    true,
    "same-URL reload (status=loading) on authorized tab MUST invalidate badge",
  )
  assert.equal(
    shouldInvalidateAuthorizedTab(42, 42, { discarded: true }),
    true,
    "tab discard on authorized tab MUST invalidate badge",
  )
  assert.equal(
    shouldInvalidateAuthorizedTab(99, 42, { url: "https://other.test/", status: "loading", discarded: true }),
    false,
    "unrelated tab changes MUST NOT invalidate authorized tab",
  )
  assert.equal(
    shouldInvalidateAuthorizedTab(42, 42, { title: "Updated Title", status: "complete" }),
    false,
    "non-navigating title/complete update MUST preserve badge",
  )
})

test("Phase 3A (P2-12-01 & P2-12-02): TabsPanel guards stale authorize callbacks and listens for onDetached", async () => {
  const { shouldApplySingleTabAuthCallback } = await import("../src/sidepanel/components/ContextPanelBody")
  assert.equal(
    shouldApplySingleTabAuthCallback({
      mounted: true,
      requestGen: 3,
      currentGen: 3,
      connectionState: "connected",
      requestThreadId: "thr_1",
      activeThreadId: "thr_1",
      grantedTabId: 42,
      openTabIds: [42, 99],
    }),
    true,
  )
  assert.equal(
    shouldApplySingleTabAuthCallback({
      mounted: false,
      requestGen: 3,
      currentGen: 3,
      connectionState: "connected",
      requestThreadId: "thr_1",
      activeThreadId: "thr_1",
    }),
    false,
    "unmounted callback MUST be ignored",
  )
  assert.equal(
    shouldApplySingleTabAuthCallback({
      mounted: true,
      requestGen: 2,
      currentGen: 3,
      connectionState: "connected",
      requestThreadId: "thr_1",
      activeThreadId: "thr_1",
    }),
    false,
    "superseded request generation MUST be ignored",
  )
  assert.equal(
    shouldApplySingleTabAuthCallback({
      mounted: true,
      requestGen: 3,
      currentGen: 3,
      connectionState: "disconnected",
      requestThreadId: "thr_1",
      activeThreadId: "thr_1",
    }),
    false,
    "disconnected state MUST reject stale callback",
  )
  assert.equal(
    shouldApplySingleTabAuthCallback({
      mounted: true,
      requestGen: 3,
      currentGen: 3,
      connectionState: "connected",
      requestThreadId: "thr_1",
      activeThreadId: "thr_2",
    }),
    false,
    "thread switch MUST reject stale callback",
  )
  assert.equal(
    shouldApplySingleTabAuthCallback({
      mounted: true,
      requestGen: 3,
      currentGen: 3,
      connectionState: "connected",
      requestThreadId: "thr_1",
      activeThreadId: "thr_1",
      grantedTabId: 42,
      openTabIds: [99],
    }),
    false,
    "closed/detached tab MUST reject stale grant callback",
  )
  const fs = await import("node:fs")
  const source = fs.readFileSync(
    `${process.cwd()}/src/sidepanel/components/ContextPanelBody.tsx`,
    "utf8",
  )
  assert.ok(source.includes("tabsApi?.onDetached?.addListener(onDetached)"), "P2-12-02: must subscribe chrome.tabs.onDetached")
  assert.ok(source.includes("tabsApi?.onDetached?.removeListener(onDetached)"), "P2-12-02: must unsubscribe chrome.tabs.onDetached")
  assert.ok(source.includes("if (pendingAuthTabId == null) return"), "P2-01: must watch pendingAuthTabId independently even when another tab holds a grant")
  assert.ok(source.includes("const grantedTabId = authorizedGrant?.tabId"), "P2-01: must watch settled authorizedGrant.tabId independently")
  assert.ok(source.includes("if (justCompleted)"), "P2-E: must invalidate pending request on task completion before authorizedGrant early return")
  assert.ok(source.includes("setPendingAuthTabId(null)"), "P2-10: must clear pendingAuthTabId on lifecycle invalidation, thread switch, or disconnect")
  assert.ok(source.includes("authReqGenRef.current += 1"), "P2-10: must bump authReqGenRef when watched tab is removed/detached/navigated")
  assert.ok(source.includes("tokens.borderStrong"), "P2-12: unselected authorize button must use WCAG >=3:1 borderStrong")
  assert.ok(source.includes("minHeight: 32"), "P2-12: authorize button must enforce >= 32px interactive target height")

  // Runtime event-ordering tests (`P2-10`, `P2-E`):
  // 1) In-flight tab navigation/reload/detach/removal bumps requestGen and rejects delayed callback.
  // 2) Task completion (isProcessing true -> false) while request is STILL pending bumps requestGen
  //    before checking authorizedGrant, rejecting any delayed success callback!
  const { subscribeTabLifecycleInvalidation, shouldInvalidateOnTaskCompletion } = await import(
    "../src/sidepanel/components/ContextPanelBody"
  )
  assert.equal(shouldInvalidateOnTaskCompletion(true, false), true)
  assert.equal(shouldInvalidateOnTaskCompletion(false, false), false)
  assert.equal(shouldInvalidateOnTaskCompletion(true, true), false)
  let completionGen = 10
  const pendingReqGenBeforeCompletion = completionGen
  if (shouldInvalidateOnTaskCompletion(true, false)) {
    completionGen += 1
  }
  assert.equal(
    shouldApplySingleTabAuthCallback({
      mounted: true,
      requestGen: pendingReqGenBeforeCompletion,
      currentGen: completionGen,
      connectionState: "connected",
      requestThreadId: "thr_1",
      activeThreadId: "thr_1",
      grantedTabId: 42,
      openTabIds: [42],
    }),
    false,
    "P2-E: task completion while authorization is pending MUST reject delayed success callback",
  )
  const removedListeners = new Set<(tabId: number) => void>()
  const detachedListeners = new Set<(tabId: number) => void>()
  const updatedListeners = new Set<(tabId: number, info: chrome.tabs.TabChangeInfo) => void>()
  const fakeTabsApi = {
    onRemoved: {
      addListener: (fn: (id: number) => void) => { removedListeners.add(fn) },
      removeListener: (fn: (id: number) => void) => { removedListeners.delete(fn) },
    },
    onDetached: {
      addListener: (fn: (id: number) => void) => { detachedListeners.add(fn) },
      removeListener: (fn: (id: number) => void) => { detachedListeners.delete(fn) },
    },
    onUpdated: {
      addListener: (fn: (id: number, info: chrome.tabs.TabChangeInfo) => void) => { updatedListeners.add(fn) },
      removeListener: (fn: (id: number, info: chrome.tabs.TabChangeInfo) => void) => { updatedListeners.delete(fn) },
    },
  }
  let currentGen = 1
  let pendingTabId: number | null = 42
  const reqGen = currentGen
  const cleanup = subscribeTabLifecycleInvalidation(fakeTabsApi, 42, () => {
    currentGen += 1
    pendingTabId = null
  })
  // Unrelated tab 99 navigating MUST NOT invalidate tab 42!
  for (const fn of updatedListeners) fn(99, { status: "loading" })
  assert.equal(currentGen, 1)
  assert.equal(pendingTabId, 42)
  // Watched tab 42 reloads while request is in flight (tab 42 remains in openTabIds=[42])!
  for (const fn of updatedListeners) fn(42, { status: "loading" })
  assert.equal(currentGen, 2)
  assert.equal(pendingTabId, null)
  assert.equal(
    shouldApplySingleTabAuthCallback({
      mounted: true,
      requestGen: reqGen,
      currentGen,
      connectionState: "connected",
      requestThreadId: "thr_1",
      activeThreadId: "thr_1",
      grantedTabId: 42,
      openTabIds: [42],
    }),
    false,
    "P2-10: delayed callback after in-flight reload/navigation MUST be rejected even if tab stays open",
  )
  cleanup()
  assert.equal(removedListeners.size, 0)
  assert.equal(detachedListeners.size, 0)
  assert.equal(updatedListeners.size, 0)

  // Also test in-flight detach event ordering:
  let detachGen = 5
  const detachCleanup = subscribeTabLifecycleInvalidation(fakeTabsApi, 77, () => {
    detachGen += 1
  })
  for (const fn of detachedListeners) fn(77)
  assert.equal(detachGen, 6)
  detachCleanup()
})
