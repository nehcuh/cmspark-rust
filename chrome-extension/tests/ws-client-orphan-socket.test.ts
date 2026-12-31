// #290: orphan CONNECTING socket must never be dropped without close(), and
// stale socket handlers (onclose/onmessage/challenge reply) must never
// crosstalk with the new connection after a reconnect.

import { readFileSync } from "node:fs"
import test from "node:test"
import assert from "node:assert/strict"
import { WSClient } from "../src/background/ws-client"
import { attachTerminalPort } from "../src/background/terminal"

class MockWebSocket {
  static CONNECTING = 0
  static OPEN = 1
  static CLOSING = 2
  static CLOSED = 3

  static instances: MockWebSocket[] = []

  readyState = MockWebSocket.CONNECTING
  sent: string[] = []
  closeCalls = 0
  onopen: (() => void) | null = null
  onmessage: ((event: { data: string }) => void) | null = null
  onclose: (() => void) | null = null
  onerror: (() => void) | null = null

  constructor(public url: string) {
    MockWebSocket.instances.push(this)
  }

  close() {
    this.closeCalls++
    if (this.readyState === MockWebSocket.CLOSED) return
    this.readyState = MockWebSocket.CLOSED
    // Real sockets deliver onclose asynchronously.
    queueMicrotask(() => this.onclose?.())
  }

  send(data: string) {
    this.sent.push(data)
  }

  simulateOpen() {
    this.readyState = MockWebSocket.OPEN
    this.onopen?.()
  }

  async authenticate() {
    this.simulateMessage({ type: "auth.challenge", nonce: "ab".repeat(16) })
    for (let i = 0; i < 100 && !this.sent.length; i++) await flush()
    assert.equal(JSON.parse(this.sent.shift()!).type, "auth.handshake")
    this.simulateMessage({ type: "auth.ok" })
  }

  simulateMessage(msg: object) {
    this.onmessage?.({ data: JSON.stringify(msg) })
  }
}

function installGlobals(secret: string | null = "de".repeat(32)) {
  MockWebSocket.instances = []
  ;(globalThis as any).WebSocket = MockWebSocket
  ;(globalThis as any).chrome = {
    storage: {
      local: {
        get(_keys: string[], cb: (result: Record<string, string>) => void) {
          cb(secret ? { wsSharedSecret: secret } : {})
        },
        set(_kv: object, cb?: () => void) {
          cb?.()
        },
      },
    },
    alarms: {
      create() {},
      clear() {},
    },
  }
}

function makeClient() {
  const states: string[] = []
  const client = new WSClient({
    url: "ws://127.0.0.1:8787/ws",
    onMessage: () => {},
    onStateChange: (s) => states.push(s),
  })
  return { client, states }
}

const flush = () => new Promise((r) => setTimeout(r, 0))

test("paired desktop approvals, meeting edits and model requests cannot queue during a workspace handshake", async () => {
  installGlobals()
  const { client } = makeClient()
  client.connect()
  const socket = MockWebSocket.instances[0]!
  socket.simulateOpen()
  const requests = ["meeting.save_minutes", "meeting.prepare_assist", "meeting.assist",
    "pack.save_user", "pack.apply", "pack.distill_arm", "history.export", "apps.remove", "computer.task.abort",
    "board.add_hint", "worker.resume", "fleet.stop_all", "workspace.pick", "workspace.clear",
    "knowledge.import_directory", "knowledge.import_local_file", "skill.import-path", "skill.import-folder",
    "project_directory.pick", "project_directory.migration.confirm", "obsidian.status", "obsidian.refresh_profile",
    "obsidian.pick_vault_folder", "obsidian.forget", "thread.export_obsidian",
    "settings.assistant.propose","settings.assistant.apply"].map(type => ({ type, id: "editing" }))
  for (const frame of requests) assert.equal(client.send(frame), false)
  assert.equal(client.getDiag().pending, 0)
  await socket.authenticate()
  assert.equal(socket.sent.length, 0)
  for (const frame of requests) assert.equal(client.send(frame), true)
  assert.deepEqual(socket.sent.map(data => JSON.parse(data)), requests)
})

test("ACP draft sends require a live authenticated socket and cannot replay after reconnect", async () => {
  installGlobals()
  const { client } = makeClient()
  client.connect()
  const socket = MockWebSocket.instances[0]!
  socket.simulateOpen()
  const frames = ["acp.ui_start","acp.session.prompt","acp.session.followup"].map(type => ({type, submission_id:"request"}))
  for (const frame of frames) assert.equal(client.send(frame),false)
  assert.equal(client.getDiag().pending,0)
  await socket.authenticate()
  for (const frame of frames) assert.equal(client.send(frame),false)
  ;(client as any).native = true
  for (const frame of frames) assert.equal(client.send(frame),true)
  assert.equal(client.send({...frames[0],toJSON(){client.forceReconnect();return frames[0]}}),false)
  assert.deepEqual(socket.sent.map(s => JSON.parse(s)),frames)
  const next = MockWebSocket.instances[1]!
  next.simulateOpen()
  await next.authenticate()
  assert.deepEqual(next.sent,[])
})

test("cruise never queues, crosses an authentication change or appears on a legacy connection", async () => {
  installGlobals()
  const incoming: any[] = []
  const client = new WSClient({ url:"ws://127.0.0.1:8787/ws", onMessage: m => incoming.push(m), onStateChange() {} })
  client.connect()
  const socket = MockWebSocket.instances[0]
  socket.simulateOpen()
  const getFrame = { type:"native.cruise.get", id:"request" }
  const stopFrame = { type:"native.cruise.set", id:"request", tier:"off" }
  const upgradeFrame = { type:"native.cruise.set", id:"request", tier:"browser" }
  const frames = [getFrame, stopFrame, upgradeFrame]
  for (const frame of frames) assert.equal(client.send(frame), false)
  await socket.authenticate()
  for (const frame of frames) assert.equal(client.send(frame), false)
  socket.simulateMessage({ type:"native.cruise.status", tier:"full" })
  socket.simulateMessage({ type:"config.updated", config:{ keep:1, native_cruise:{tier:"full"} } })
  assert.deepEqual(incoming, [{ type:"config.updated", config:{keep:1} }])
  ;(client as any).native = true
  // Unnegotiated/v1 native desktop permits status reads and `tier: "off"` revocation,
  // while blocking non-off cruise upgrades (`P1-07-02`).
  assert.equal(client.send(getFrame), true)
  assert.equal(client.send(stopFrame), true)
  assert.equal(client.send(upgradeFrame), false)
  socket.simulateMessage({ type:"native.cruise.status", tier:"off", grant_version:2, action_class_v2:true })
  assert.equal(incoming.at(-1).action_class_v2, false)
  assert.equal("grant_version" in incoming.at(-1), false)
  // Once `receipt_v2` and `action_class_v2` are negotiated, v2 upgrades are allowed.
  ;(client as any).protocolMode = "v2"
  ;(client as any).negotiatedCaps.add("receipt_v2")
  ;(client as any).negotiatedCaps.add("action_class_v2")
  assert.equal(client.send(upgradeFrame), true)
  assert.equal(client.send({ ...upgradeFrame, toJSON() { client.forceReconnect(); return upgradeFrame } }), false)
  assert.deepEqual(socket.sent.map(s => JSON.parse(s)), [getFrame, stopFrame, upgradeFrame])
  assert.equal(client.getDiag().pending, 0)
  const next = MockWebSocket.instances[1]
  next.simulateOpen()
  await next.authenticate()
  assert.equal(next.sent.length, 0)
})

test("an approval or denial cannot enter a handshake queue or cross a replaced socket", async () => {
  installGlobals()
  const {client}=makeClient()
  client.connect()
  const first=MockWebSocket.instances[0]
  first.simulateOpen()
  const response={type:"security.confirmation.response",confirmation_id:"pending", approved:true}
  assert.equal(client.send(response),false)
  assert.equal(client.getDiag().pending,0)
  await first.authenticate()
  assert.equal(client.send({...response,toJSON(){client.forceReconnect();return response}}),false)
  const second=MockWebSocket.instances[1]
  second.simulateOpen()
  await second.authenticate()
  assert.deepEqual(first.sent,[])
  assert.deepEqual(second.sent,[])
  assert.equal(client.send({...response,approved:false}),true)
})

test("socket replacement ends the old terminal even on silent wake/reconnect paths", async () => {
  for (const cause of ["close", "wake", "send", "force", "pairing"] as const) {
    installGlobals()
    Object.assign((globalThis as any).chrome.runtime = {}, {
      id: "test", getURL: () => "chrome-extension://test/tabs/embedded-terminal.html",
    })
    let onPortMessage: (message: unknown) => void = () => {}
    const delivered: any[] = []
    let relay: ReturnType<typeof attachTerminalPort>
    const options = {
      url: "ws://127.0.0.1:8787/ws", onStateChange() {}, onMessage: (msg: unknown) => relay?.handleWsFrame(msg),
      onConnectionLost: () => relay?.handleConnectionLost(),
    }
    const client = new WSClient(options)
    const port = {
      sender: { id: "test", url: "chrome-extension://test/tabs/embedded-terminal.html" },
      postMessage: (msg: unknown) => delivered.push(msg),
      onMessage: { addListener: (fn: typeof onPortMessage) => { onPortMessage = fn } },
      onDisconnect: { addListener() {} },
    }
    relay = attachTerminalPort(port as never, frame => client.send(frame), () => {})!
    client.connect()
    const old = MockWebSocket.instances[0]
    old.simulateOpen()
    await old.authenticate()
    onPortMessage({ type: "terminal.open", id: "old-pty", user_gesture: true })
    old.simulateMessage({ type: "terminal.opened", id: "old-pty", pid: 1, platform: "darwin" })
    if (cause === "close") { old.readyState = MockWebSocket.CLOSED; old.onclose?.() }
    if (cause === "wake") { old.readyState = MockWebSocket.CLOSING; client.checkAndReconnect() }
    if (cause === "send") { old.readyState = MockWebSocket.CLOSING; client.send({ type: "system.ping" }) }
    if (cause === "force") client.forceReconnect()
    if (cause === "pairing") {
      client.setSecret("de".repeat(32))
      const staged = MockWebSocket.instances.at(-1)!
      staged.simulateOpen()
      assert.equal(old.closeCalls, 0, "retain the working connection until proof")
      await staged.authenticate()
    }
    await flush()
    assert.equal(delivered.at(-1)?.code, "disconnected", cause)
    assert.equal(delivered.filter(frame => frame.code === "disconnected").length, 1, "notify once")
    if (cause === "close") client.connect()
    const current = MockWebSocket.instances.at(-1)!
    if (cause !== "pairing") {
      current.simulateOpen()
      await current.authenticate()
    }
    onPortMessage({ type: "terminal.input", id: "old-pty", b64: "eA==" })
    onPortMessage({ type: "terminal.ping", id: "old-pty" })
    current.simulateMessage({ type: "terminal.heartbeat", id: "old-pty" })
    assert.deepEqual(current.sent, [], "old terminal must never send into replacement socket")
  }
})

test("storage failure on wake does not fall back to the old Companion or park forever", async () => {
  installGlobals("cmspark-rust-v1." + "cd".repeat(32) + ".31249")
  const { client } = makeClient()
  const runtime: { lastError?: object } = { lastError: { message: "temporarily unavailable" } }
  ;(globalThis as any).chrome.runtime = runtime
  await client.connectStored()
  assert.equal(MockWebSocket.instances.length, 0)
  assert.deepEqual(await client.pairingStatus(), { unavailable: true })
  delete runtime.lastError
  client.checkAndReconnect()
  await flush()
  assert.equal(MockWebSocket.instances.length, 1)
  assert.equal(MockWebSocket.instances[0].url, "ws://127.0.0.1:31249")
  assert.deepEqual(await client.pairingStatus(), { paired: true, desktop: "rust", port: 31249 })
})

test("a stalled handshake expires on wake and never replays its application queue", async () => {
  installGlobals("cmspark-rust-v1." + "cd".repeat(32) + ".31249")
  const { client } = makeClient()
  const now = Date.now
  await client.connectStored()
  const first = MockWebSocket.instances[0]
  first.simulateOpen()
  client.checkAndReconnect()
  assert.equal(client.getDiag().pending, 0, "no heartbeat queued before auth")
  assert.equal(client.send({ type: "config.get" }), true)
  try {
    Date.now = () => now() + 30_000
    client.checkAndReconnect()
  } finally { Date.now = now }
  assert.equal(first.closeCalls, 1)
  assert.equal(client.getDiag().pending, 0)
  assert.equal(MockWebSocket.instances[1].url, first.url)
  await flush()
  assert.equal(client.getState(), "connecting")
})

test("stored legacy credentials cannot answer a former native port after a storage change", async () => {
  installGlobals("cmspark-rust-v1." + "cd".repeat(32) + ".31249")
  const { client } = makeClient()
  await client.connectStored()
  const first = MockWebSocket.instances[0]
  first.simulateOpen()
  ;(globalThis as any).chrome.storage.local.get = (_k: unknown, cb: Function) => cb({ wsSharedSecret: "ab".repeat(32) })
  first.simulateMessage({ type: "auth.challenge", nonce: "ab".repeat(16) })
  await flush()
  assert.equal(first.closeCalls, 1)
  assert.deepEqual(first.sent, [])
})

test("a rejected pairing cannot claim meeting state or close the previous socket", async () => {
  installGlobals()
  const { client } = makeClient()
  await client.connectStored()
  const before = MockWebSocket.instances[0]
  before.simulateOpen()
  await before.authenticate()
  const same = client.desktopBrowserConnectionCurrent()
  const paired = new Promise<boolean>(resolve => client.setSecret("cmspark-rust-v1." + "cd".repeat(32) + ".31249", resolve))
  const staged = MockWebSocket.instances[1]
  assert.equal(client.forceReconnect(), "busy", "a second panel must not interrupt the original session")
  client.checkAndReconnect()
  assert.equal(MockWebSocket.instances.length, 2)
  assert.equal(same(), true)
  staged.simulateOpen()
  staged.simulateMessage({ type: "auth.ok" })
  assert.equal(await paired, false)
  assert.deepEqual(await client.pairingStatus(), { paired: true, desktop: "legacy" })
  assert.equal(same() && client.getState() === "connected", true)
  assert.equal(before.closeCalls, 0)
  assert.equal(client.getDiag().pending, 0)
})

test("checkAndReconnect treats a CONNECTING socket as alive: no close, no new socket", () => {
  installGlobals()
  const { client } = makeClient()
  client.connect()
  const s1 = MockWebSocket.instances[0]
  assert.equal(s1.readyState, MockWebSocket.CONNECTING)

  client.checkAndReconnect()

  // The CONNECTING socket is a live connection-in-progress. It must NOT be
  // discarded — and if it ever is discarded, it must be closed first. What is
  // forbidden is "null it out without close()".
  assert.equal(s1.closeCalls, 0, "live CONNECTING socket must not be closed")
  assert.equal(
    MockWebSocket.instances.length,
    1,
    "live CONNECTING socket must not be replaced by a new socket",
  )
  assert.equal(client.getDiag().readyState, MockWebSocket.CONNECTING)
})

test("stale onclose from a replaced socket does not tear down the new connection", async () => {
  installGlobals()
  const { client } = makeClient()
  client.connect()
  const s1 = MockWebSocket.instances[0]
  s1.simulateOpen()

  client.forceReconnect()
  assert.equal(MockWebSocket.instances.length, 2)
  const s2 = MockWebSocket.instances[1]

  // s1's queued onclose now fires — it is stale and must be ignored.
  await flush()

  assert.equal(s1.closeCalls, 1, "forceReconnect closes before discarding")
  assert.equal(
    client.getDiag().readyState,
    s2.readyState,
    "new socket must survive the stale onclose",
  )
  assert.notStrictEqual(client.getState(), "disconnected")
})

test("challenge reply is never sent after the challenged socket was replaced", async () => {
  installGlobals()
  const { client } = makeClient()
  client.connect()
  const s1 = MockWebSocket.instances[0]
  s1.simulateOpen()
  s1.simulateMessage({ type: "auth.challenge", nonce: "cd".repeat(16) })

  // Worker suspends mid-handshake; user (or wake path) forces a new socket
  // before the async HMAC continuation runs.
  client.forceReconnect()
  const s2 = MockWebSocket.instances[1]
  s2.simulateOpen()

  await flush()
  await flush()

  assert.deepEqual(s1.sent, [], "orphan socket must not receive the proof")
  assert.deepEqual(
    s2.sent,
    [],
    "new socket must not receive a proof for the orphan's nonce",
  )
})

test("checkAndReconnect closes a dead socket before discarding it", async () => {
  installGlobals()
  const { client } = makeClient()
  client.connect()
  const s1 = MockWebSocket.instances[0]
  s1.simulateOpen()
  // Server-initiated close while the worker was suspended: readyState moved
  // on but the onclose event never fired.
  s1.readyState = MockWebSocket.CLOSING

  client.checkAndReconnect()

  assert.equal(s1.closeCalls, 1, "discard path must close() before null (#290)")
  assert.equal(MockWebSocket.instances.length, 2, "dead socket is replaced")
  await flush()
  // The late onclose from s1 is stale: it must not kill the new socket.
  assert.equal(client.getDiag().readyState, MockWebSocket.instances[1].readyState)
})

test("q1 uses the actual backend response fixture, clears on auth reset, and never enters legacy pending/flush", async () => {
  installGlobals()
  const received: any[] = []
  const client = new WSClient({ url: "ws://OWNED_NO_NETWORK", onStateChange() {}, onMessage: message => received.push(message) })
  client.connect(); const first = MockWebSocket.instances[0]; first.simulateOpen()
  const fixture = JSON.parse(readFileSync(`${process.cwd()}/tests/fixtures/meeting-pcm-responses.json`, "utf8")).responses
  const status = fixture["meeting.start"].continuous_capture, capture = status.capture_id
  const begin = { type: "meeting.start", v: 1, id: "owned-begin", meeting_id: status.meeting_id,
    queue_contract: 1, capture_id: capture, expected_capture_epoch: status.capture_epoch - 1, privacy_ack_v1: true, privacy_ack_v2: true }
  assert.equal(client.send(begin), false, "preauth q1 must not enqueue")
  assert.equal(client.getDiag().pending, 0)
  await first.authenticate()
  assert.equal(first.sent.length, 0, "auth cannot flush a q1 Begin")
  assert.equal(client.observeMeetingPcm("observed-current"), true)
  first.simulateMessage({ ...fixture.pong, id: "observed-current" })
  assert.equal(client.send(begin), true)
  first.simulateMessage({ ...fixture["meeting.start"], id: "owned-begin" })
  assert.equal(client.send({ type: "voice.stt.chunk", v: 1, id: "owned-chunk", queue_contract: 1, sessionId: capture, capture_epoch: status.capture_epoch,
    credit_id: 1, sample_offset: 0, frame_count: 1, data: "AAA=" }), true)
  first.simulateMessage({ type: "auth.failed" })
  assert.equal(received.filter(m => m.type === "thread.mutation.connection" && m.state === "disconnected").length, 1)
  assert.equal(client.send(begin), false); assert.equal(client.getDiag().pending, 0)
  first.readyState = MockWebSocket.CLOSED; client.connect()
  const replacement = MockWebSocket.instances.at(-1)!; replacement.simulateOpen(); await replacement.authenticate()
  assert.equal(replacement.sent.length, 0)
  client.observeMeetingPcm("new-current"); replacement.simulateMessage({ ...fixture.pong, id: "new-current" })
  assert.equal(client.send({ type: "voice.stt.abort", v: 1, queue_contract: 1, sessionId: capture, capture_epoch: status.capture_epoch }), false,
    "new capability does not transfer the accepted old owner")
})

test("q1 serialization completes before the final actual-socket fence", async () => {
  installGlobals()
  const client = new WSClient({ url: "ws://OWNED_NO_NETWORK", onStateChange() {}, onMessage() {} })
  client.connect(); const first = MockWebSocket.instances[0]; first.simulateOpen(); await first.authenticate()
  const fixture = JSON.parse(readFileSync(`${process.cwd()}/tests/fixtures/meeting-pcm-responses.json`, "utf8")).responses
  client.observeMeetingPcm("old-pong"); first.simulateMessage({ ...fixture.pong, id: "old-pong" })
  const before = first.sent.length
  const begin = { type: "meeting.start", queue_contract: 1, id: "owned-begin", capture_id: fixture["meeting.start"].continuous_capture.capture_id,
    get meeting_id() { client.forceReconnect(); return "mtg_owned" } }
  assert.equal(client.send(begin), false)
  assert.equal(first.sent.length, before, "replacement during serialization must cause zero q1 send")
  assert.equal(client.getDiag().pending, 0)
  const replacement = MockWebSocket.instances.at(-1)!; replacement.simulateOpen(); await replacement.authenticate()
  assert.equal(replacement.sent.length, 0, "reconnect cannot replay the refused operation")
})

test("meeting imports pin the authorized socket and never enter the pre-auth queue", async () => {
  installGlobals()
  const client = new WSClient({ url: "ws://OWNED_NO_NETWORK", onStateChange() {}, onMessage() {} })
  client.connect()
  const first = MockWebSocket.instances[0]
  first.simulateOpen()
  const nonce = "00000000-0000-4000-8000-000000000001"
  const packet = { type: "voice.stt.chunk", sessionId: "mtg-imp-native-meeting-0-" + nonce, seq: 0, data: "AA==" }
  assert.equal(client.send(packet), false)
  assert.equal(client.send({ ...packet, sessionId: "mtg-imp-legacy" }), false)
  assert.equal(client.send({ type: "meeting.import_text", text: "owned temporary text" }), false)
  assert.equal(client.getDiag().pending, 0)
  await first.authenticate()
  assert.equal(client.send(packet), false)
  first.simulateMessage({ type: "meeting.asr.state", state: { desktop_file: true, desktop_file_nonce: nonce } })
  assert.equal(client.send({ ...packet, sessionId: packet.sessionId + "changed" }), false)
  assert.equal(client.send(packet), true)
  const count = first.sent.length
  assert.equal(client.send({ ...packet, get data() { client.forceReconnect(); return "AAA=" } }), false)
  assert.equal(first.sent.length, count)
  const next = MockWebSocket.instances.at(-1)!
  next.simulateOpen()
  await next.authenticate()
  assert.equal(client.send(packet), false)
  assert.equal(client.getDiag().pending, 0)
  assert.equal(next.sent.length, 0)
})
