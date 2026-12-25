// Launched only by host::browser::tests::two_ws_clients. Real WSClient,
// BrowserBridge, page provenance and confirmation builder, synthetic tabs/CDP.
import assert from "node:assert/strict"
import { readFileSync } from "node:fs"
import { createRequire } from "node:module"
import { fileURLToPath } from "node:url"
import { setTimeout as delay } from "node:timers/promises"

const { id, key, port } = JSON.parse(readFileSync(0, "utf8"))
const here = fileURLToPath(import.meta.url)
const req = createRequire(import.meta.url)
const { WebSocket } = req("ws")
const tsx = req("tsx/cjs/api").require
const load = file => tsx(fileURLToPath(new URL("../../../chrome-extension/src/background/" + file, import.meta.url)), here)
const url = "ws://127.0.0.1:" + port
const tab = { id: 4, url: "https://ex.test/doc?private=yes", title: "合成测试文档", active: true, status: "complete" }
let opened, edited = false, large = false
const keyEvents = []
const activationListeners = new Set()
const sockets = []
globalThis.WebSocket = class extends WebSocket {
  constructor(addr) {
    assert.equal(addr, url)
    super(addr, { origin: "chrome-extension://" + id })
    sockets.push(this)
  }
}
globalThis.chrome = {
  runtime: { id },
  alarms: { create() {}, clear() {} },
  storage: { local: {
    get(field, cb) {
      if (field === "enterprise_profile_id") return Promise.resolve({})
      assert.deepEqual(field, ["wsSharedSecret"])
      cb({ wsSharedSecret: key })
    },
    async set() {},
  } },
  tabs: {
    onUpdated: { addListener() {}, removeListener() {} },
    onActivated: {
      addListener(fn) { activationListeners.add(fn) },
      removeListener(fn) { activationListeners.delete(fn) },
    },
    async get(n) { if (n === tab.id) return tab; assert.equal(n, opened?.id); return opened },
    async query() { return [tab] },
    async create(options) {
      assert.deepEqual(options, { active: false, url: "https://ex.test/" })
      assert(!opened)
      return (opened = { id: 5, ...options, status: "complete", title: "合成临时页" })
    },
    async remove(n) { assert.equal(n, opened?.id); assert(!edited); opened = undefined },
  },
  scripting: {
    async executeScript(options) {
      if (options.target.tabId === tab.id) {
        assert.equal(options.world, "ISOLATED")
        if (options.target.frameIds) {
          assert.deepEqual(options.target, { tabId: tab.id, frameIds: [0] })
          assert.equal(options.args, undefined)
          return [{ frameId: 0, documentId: "synthetic-top", result: tab.url }]
        }
        assert.deepEqual(options.target, { tabId: tab.id, documentIds: ["synthetic-top"] })
        assert.equal(options.func, pageReadSnapshot)
        assert.deepEqual(options.args, [{ kind: "text", expectedUrl: tab.url }])
        return [{frameId:0, documentId:"synthetic-top", result:{
          url:tab.url, content:large ? "文".repeat(120000) : "本机合成正文",
        }}]
      }
      assert.deepEqual(options.target, { tabId: opened?.id, allFrames: true })
      return [{ frameId: 0, result: { edited, child_frames: 0 } }]
    },
  },
  debugger: {
    onDetach: { addListener() {} },
    async getTargets() { return [{ tabId: tab.id, attached: false }] },
    async attach() {},
    async sendCommand(target, method, params) {
      assert.equal(target.tabId, tab.id)
      if (method === "Page.enable") return {}
      if (method === "Input.dispatchKeyEvent") {
        assert.equal(params.modifiers, 0)
        assert.equal(params.key, "PageDown")
        keyEvents.push(params.type)
        return {}
      }
      assert.equal(method, "Runtime.evaluate")
      if (params.expression.includes("deltaRequested")) {
        return { result: { type: "object", value: { mode: "window", moved: true, before: 0, after: 420, deltaRequested: 420, windowScrollY: 420 } } }
      }
      assert.fail("An approved native text read must not evaluate code through the debugger")
    },
  },
}

const { WSClient } = load("ws-client.ts")
const { BrowserBridge } = load("browser-bridge.ts")
const { pageReadSnapshot } = load("page-read-snapshot.ts")
const { buildSecurityConfirmationWsPayload: respond } = load("security-confirmation-payload.ts")
const bridge = new BrowserBridge()
async function client() {
  const queue = []
  let connected = false
  const socket = new WSClient({ url, onMessage: m => queue.push(m), onStateChange: s => { connected = s === "connected" } })
  async function wait(predicate, name) {
    const start = Date.now()
    while (!predicate()) {
      assert(Date.now() - start < 3000, "Timed out waiting for " + name)
      await delay(5)
    }
  }
  await socket.connectStored()
  await wait(() => connected, "mutual authentication")
  return {
    send(message) { assert(socket.send(message)) },
    current:socket.desktopBrowserConnectionCurrent(),
    async next(kind) {
      await wait(() => queue.length, kind)
      const m = queue.shift()
      assert.equal(m.type, kind)
      return m
    },
    async barrier() {
      this.send({ type: "fleet.status" })
      return this.next("fleet.status")
    },
  }
}
try {
  const a = await client(), b = await client()
  const claim = { type: "composer.lease.claim", thread_id: "a", holder: "panel", rev: 0 }
  a.send(claim)
  assert.equal((await a.next("composer.lease")).rev, 1)
  assert.equal((await b.next("composer.lease")).rev, 1)
  b.send(claim)
  assert.equal((await b.next("composer.lease.error")).error_code, "LEASE_REV_MISMATCH")
  b.send({ ...claim, holder: "overlay", __cmspark_surface: "summoner", rev: 1 })
  assert.equal((await b.next("error")).error_code, "LEASE_HOLDER_SURFACE_MISMATCH")
  const begin = async name => {
    a.send({ type: "fixture." + name })
    const m = await a.next("security.confirmation.request")
    assert.equal(m.worker_id, "a")
    assert.match(m.nonce_challenge, /^[0-9A-F]{6}$/)
    return respond({ confirmation_id: m.confirmation_id, approved: true, nonce_response: m.nonce_challenge })
  }
  const authorize = async answer => {
    a.send(answer)
    assert.equal((await a.next("security.confirmation.resolved")).approved, true)
    return a.next("tool.execute")
  }
  const receipt = async m => ({
    type: "tool.result", tool_call_id: m.tool_call_id,
    result: await bridge.execute(m.tool_name, m.params, m.locator_scope, m.task_context,
      {current:a.current, native:true, navigationKey:m.navigation_key}),
  })
  a.send({ ...await begin("list"), approved: false })
  assert.equal((await a.next("security.confirmation.resolved")).approved, false)
  assert.deepEqual((await a.next("fixture.answer")).value, {
    success: false,
    error_code: "user_denied",
    proven_not_dispatched: true,
    dispatched: false,
  })
  const allow = await begin("list")
  b.send(allow)
  await b.barrier()
  const list = await authorize(allow)
  const listed = await receipt(list)
  b.send({ ...listed, result: { success: true, data: [] } })
  await b.barrier()
  a.send(listed)
  const shown = (await a.next("fixture.answer")).value
  assert.equal(shown.data[0].origin, "https://ex.test")
  assert(!JSON.stringify(shown).includes("private"))
  b.send({ type: "fixture.read" })
  await b.next("fixture.blocked")
  a.send(await receipt(await authorize(await begin("read"))))
  assert.equal((await a.next("fixture.answer")).value.data.text, "本机合成正文")
  large = true
  const heavy = await receipt(await authorize(await begin("read")))
  assert.equal(heavy.result.data.provenance.channel,"isolated")
  assert(Buffer.byteLength(JSON.stringify(heavy)) > 256 * 1024)
  a.send({ type: "fixture.pause" })
  const { slots } = await a.next("fixture.paused")
  for (let i = 0; i < slots; i++) a.send({ type: "fleet.status" })
  a.send(heavy)
  for (let i = 0; i < slots; i++) await a.next("fleet.status")
  const text = (await a.next("fixture.answer")).value.data
  assert.equal(Buffer.byteLength(text.text), 24 * 1024)
  assert.equal(text.truncated, true)
  large = false

  const sendAction = async name => {
    const call = await authorize(await begin(name))
    assert.equal(call.task_context.thread_id, "a")
    const result = await receipt(call)
    if (name === "create") {
      assert.equal(call.navigation_key, listed.result.data[0].navigation_key)
      assert.equal(result.result.success, true)
      assert.equal(activationListeners.size, 1)
      assert(!JSON.stringify(result).includes(opened.title))
      a.send({ type: "tab.navigated", tabId: opened.id, url: opened.url })
    }
    a.send(result)
    return (await a.next("fixture.answer")).value
  }
  assert.deepEqual((await sendAction("scroll")).data, {
    moved: true,
    deltaRequested: 420,
    content_verified: false,
    mode: "window",
    path: "cdp_runtime",
  })
  assert.equal((await sendAction("key")).data.key_sent, "PageDown")
  assert.deepEqual(keyEvents, ["keyDown", "keyUp"])
  assert.equal((await sendAction("wait")).data.load_verified, false)
  assert.deepEqual((await sendAction("create")).data, { id: 5, origin: "https://ex.test" })
  assert.equal((await sendAction("close")).data.closed, true)
  assert.equal(opened, undefined)
  assert.equal((await sendAction("create")).data.id, 5)
  edited = true
  assert.equal(await sendAction("close"), null)
  assert.equal(opened.id, 5)
  a.send({ type: "fixture.close" })
  await a.next("fixture.blocked")
  const pending = await begin("read")
  assert.equal((await a.barrier()).locks[0].state, "SOFT_RESERVED")
  const release = { type: "tab.force_release", tab_id: 4 }
  b.send(release)
  assert.equal((await b.next("tab.force_release_result")).rejected_pending, 0)
  const late = await receipt(await authorize(pending))
  assert.equal(late.result.data.text, "本机合成正文")
  a.send(release)
  const revoked = await a.next("tab.force_release_result")
  assert.equal(revoked.fleet.locks[0].state, "FORCE_RELEASING")
  assert.equal((await a.next("fixture.answer")).value, null)
  a.send(late)
  a.send(late)
  assert.equal((await a.barrier()).lock_count, 0)
  a.send({ type: "fixture.read" })
  await a.next("fixture.blocked")
  a.send(await receipt(await authorize(await begin("list"))))
  await a.next("fixture.answer")
  const outdated = await begin("read")
  b.send({ type: "tab.navigated", tabId: 4, url: "https://other.test/" })
  assert.equal((await a.next("security.confirmation.expired")).confirmation_id, outdated.confirmation_id)
  assert.equal((await a.next("fixture.answer")).value, null)
  a.send(outdated)
  assert.equal((await a.barrier()).lock_count, 0)
  assert.equal((await b.barrier()).lock_count, 0)
  console.log("PASS two authenticated WSClients, lease CAS, forged reply, >256KiB backpressure, scroll/key/wait, create/guarded close, edited-tab refusal, cross-socket navigation, revocation and late replies")
} finally {
  for (const socket of sockets) socket.terminate()
}
// BrowserBridge's already-settled tab load watchers retain 12s GC timers.
process.exit(0)
