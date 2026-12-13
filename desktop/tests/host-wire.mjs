// Run after nvm use: uv run --no-project --with cmake -- node rust/desktop/tests/host-wire.mjs
// An optional path points to an already-built Rust unit-test executable.
// No desktop process, developer profile, installed extension, or public network.
import assert from "node:assert/strict"
import { spawn, spawnSync, execFileSync } from "node:child_process"
import { createRequire } from "node:module"
import { createHmac, randomBytes } from "node:crypto"
import { once } from "node:events"
import { mkdtempSync, readFileSync, realpathSync, rmSync } from "node:fs"
import { tmpdir } from "node:os"
import { join, resolve } from "node:path"
import { fileURLToPath } from "node:url"
import { createInterface } from "node:readline"
import { setTimeout as delay } from "node:timers/promises"
import { runInNewContext } from "node:vm"

const desktop = fileURLToPath(new URL("../", import.meta.url))
const chromeRoot = resolve(desktop, "../../chrome-extension")
const req = createRequire(resolve(desktop, "../../companion/package.json"))
const here = fileURLToPath(import.meta.url)
const ID = "abcdefghijklmnopabcdefghijklmnop"
const origin = "chrome-extension://" + ID

function executable() {
  if (process.argv[2]) return resolve(process.argv[2])
  const build = spawnSync("cargo", ["test", "--locked", "--features", "standalone",
    "--bin", "cmspark-native", "--no-run", "--message-format=json-render-diagnostics"],
  { cwd: desktop, encoding: "utf8", maxBuffer: 32 << 20, stdio: ["ignore", "pipe", "inherit"] })
  assert.equal(build.status, 0, "building Rust unit tests")
  const test = build.stdout.trim().split("\n").map(JSON.parse).find(row =>
    row.target?.name === "cmspark-native" && row.profile?.test && row.executable)
  assert(test, "missing Rust test executable")
  return test.executable
}

if (process.argv[2] !== "--isolated") {
  const bin = executable()
  const home = realpathSync(mkdtempSync(join(tmpdir(), "cmspark-ws-")))
  try {
    const env = { PATH: process.env.PATH, HOME: home, TMPDIR: home, TMP: home, TEMP: home,
      USERPROFILE: home, APPDATA: home, LOCALAPPDATA: home, XDG_DATA_HOME: home,
      CMSPARK_DATA_DIR: home, CMSPARK_WIRE_FIXTURE: "isolated", SystemRoot: process.env.SystemRoot }
    execFileSync(process.execPath, [here, "--isolated", bin], { env, cwd: home, stdio: "inherit", timeout: 45000 })
  } finally {
    rmSync(home, { force: true, recursive: true })
  }
} else {
  await probe(process.argv[3])
}

async function wait(predicate, what, timeout = 3500) {
  const until = Date.now() + timeout
  while (!predicate()) {
    assert(Date.now() < until, "Timed out: " + what)
    await delay(8)
  }
}

async function probe(bin) {
  assert.equal(process.env.HOME, process.cwd())
  const { WebSocket, WebSocketServer } = req("ws")
  const { require: tsx } = req("tsx/cjs/api")
  const { issueChallenge, verifyProof } = tsx(resolve(chromeRoot, "../companion/src/ws-auth.ts"), here)
  const { WSClient } = tsx(join(chromeRoot, "src/background/ws-client.ts"), here)
  const { workspaceSenderAllowed } = tsx(join(chromeRoot, "src/background/workspace-sender.ts"), here)
  const { shouldRefuseWsFrame } = tsx(join(chromeRoot, "src/background/ws-frame-budget.ts"), here)
  const { sendComposerUpload } = tsx(join(chromeRoot, "src/sidepanel/utils/upload-send.ts"), here)
  const ts = createRequire(join(chromeRoot, "package.json"))("typescript")
  // Exercise the real SW sender check and storage callback without running
  // unrelated extension startup code such as browser or microphone listeners.
  const source = readFileSync(join(chromeRoot, "src/background/index.ts"), "utf8")
  const file = ts.createSourceFile("index.ts", source, ts.ScriptTarget.Latest, true)
  const handler = file.statements.find(n => ts.isFunctionDeclaration(n) && n.name.text === "handleRuntimeMessage")
  const js = ts.transpileModule(handler.getText(file), { compilerOptions: { target: ts.ScriptTarget.ES2022 } }).outputText
  const endpoints = new Set()
  let unauthorized = false
  const sockets = new Set()
  const track = s => { sockets.add(s); s.on("error", () => {}); return s }
  let stored = {}
  globalThis.chrome = {
    runtime: { id: ID, getURL: page => origin + "/" + page },
    alarms: { create() {}, clear() {} },
    storage: { local: {
      get(_, cb) { queueMicrotask(() => cb({ ...stored })) },
      set(data, cb) { Object.assign(stored, data); queueMicrotask(cb) },
    } },
  }
  globalThis.WebSocket = class extends WebSocket {
    constructor(url) {
      if (!endpoints.has(url)) unauthorized = true
      assert(endpoints.has(url), "client tried an unexpected endpoint")
      super(url, { origin })
      track(this)
    }
  }

  function client(base) {
    const inbox = []
    const c = new WSClient({ url: base, onStateChange() {}, onMessage: m => inbox.push(m) })
    const dispatch = runInNewContext(js + "\nhandleRuntimeMessage", {
      chrome, wsClient: c, logToCompanion() {}, shouldRefuseWsFrame, workspaceSenderAllowed, TextEncoder,
    })
    for(const type of ["chat.send","thread.update","config.set","meeting.start","file.upload","task_loop.arm","mcp.add","composer.lease.get","voice.stt.start","workspace.pick","skill.craft","knowledge_graph.refresh","knowledge.suggest","knowledge.folder_suggest"]){
      for(const sender of [{id:ID,url:"https://example.test/"},{id:ID,url:chrome.runtime.getURL("sidepanel.html"),frameId:1}]){
        let rejected=false
        dispatch({type},r=>{rejected=r.ok===false},sender)
        assert(rejected,type+" must require an extension UI sender")
      }
    }
    const pair = (secret, url = chrome.runtime.getURL("sidepanel.html")) => new Promise(resolve => {
      dispatch({ type: "ws.setSecret", secret }, r => resolve(r.ok), { id: ID, url })
    })
    const upload = msg => new Promise(resolve =>
      dispatch(msg, resolve, { id: ID, url: chrome.runtime.getURL("sidepanel.html") }))
    return { c, inbox, pair, upload, connected: () => c.getState() === "connected" }
  }

  const child = spawn(bin, ["--exact", "host::wire::tests::extension_fixture", "--ignored", "--nocapture"],
    { stdio: ["ignore", "pipe", "inherit"] })
  const exit = once(child, "exit")
  const keys = []
  let enrollments = 0
  createInterface({ input: child.stdout }).on("line", line => {
    if (line.startsWith("WIRE ")) keys.push(JSON.parse(line.slice(5)))
    if (line === "WIRE_ENROLLED") enrollments++
  })

  try {
    await wait(() => keys.length === 1, "isolated Rust server")
    const { key, port } = keys[0]
    assert(/^cmspark-rust-v1\.[a-f0-9]{64}(?:\.[0-9]{4,5})?$/.test(key))
    const url = "ws://127.0.0.1:" + port
    endpoints.add(url)
    const raw = (options = { origin }, path = "/") => {
      const socket = track(new WebSocket(url + path, options))
      const frames = []
      socket.on("message", data => frames.push(JSON.parse(data.toString())))
      return { socket, frames, closed: () => socket.readyState === WebSocket.CLOSED }
    }
    for (const [headers, path] of [
      [{}, "/"], [{ origin: "https://example.invalid" }, "/"],
      [{ origin: "chrome-extension://malformed" }, "/"],
      [{ origin, headers: { Host: "localhost:" + port } }, "/"], [{ origin }, "/?wrong=1"],
    ]) {
      const bad = raw(headers, path)
      await wait(bad.closed, "origin, Host or path rejection")
      assert.equal(bad.frames.length, 0)
    }
    async function challenge() {
      const link = raw()
      await wait(() => link.frames.length, "challenge")
      assert.equal(link.frames[0].native_auth, 1)
      assert.equal(link.frames[0].type, "auth.challenge")
      return link
    }
    const proof = (nonce, client_nonce) => createHmac("sha256", key)
      .update(["CMspark/ws/v1", "extension", port, ID, nonce, client_nonce].join("|")).digest("hex")
    let replay
    for (const test of ["early", "wrong", "replay", "version", "surface", "legacy"]) {
      const link = await challenge()
      const client_nonce = randomBytes(16).toString("hex")
      const valid = { type: "auth.handshake", native_auth: 1, protocol_version: 1, client_nonce,
        proof: proof(link.frames[0].nonce, client_nonce) }
      const frame = {
        early: { type: "config.get" }, wrong: { ...valid, proof: "0".repeat(64) }, replay,
        version: { ...valid, protocol_version: 2 }, surface: { ...valid, surface: "summoner" },
        legacy: { type: "auth.handshake", protocol_version: 1, proof: valid.proof },
      }[test]
      replay = valid
      link.socket.send(JSON.stringify(frame))
      await wait(link.closed, test)
      assert.equal(link.frames.length, 1)
    }
    assert.equal(enrollments, 0)
    console.log("PASS extension origin, Host, path, pre-auth gate, version, nonce replay and forged surface")

    // Keep an authenticated legacy connection live during a first switch.
    // Never use a real Companion port, secret or config directory.
    const legacy = new WebSocketServer({ host: "127.0.0.1", port: 0 })
    await once(legacy, "listening")
    const previous = randomBytes(32).toString("hex")
    const legacyUrl = "ws://127.0.0.1:" + legacy.address().port
    endpoints.add(legacyUrl)
    const a = client(legacyUrl), b = client(legacyUrl)
    try {
      legacy.on("connection", socket => {
        track(socket)
        const nonce = issueChallenge()
        socket.send(JSON.stringify({ type: "auth.challenge", nonce }))
        socket.on("message", data => {
          const msg = JSON.parse(data)
          assert(msg.type === "auth.handshake" && verifyProof(previous, nonce, msg.proof))
          socket.send(JSON.stringify({ type: "auth.ok", negotiated_protocol_version: 1 }))
        })
      })
      assert.equal(await a.pair(key, "https://example.invalid"), false)
      assert.equal(await a.pair(key + ".1"), false)
      assert.equal(Object.keys(stored).length, 0)
      assert(await a.pair(previous))
      const prior = a.c.desktopBrowserConnectionCurrent()
      assert(prior())
      assert.equal(JSON.stringify(await a.upload({ type: "ws.getPairingStatus" })), '{"paired":true,"desktop":"legacy"}')
      const wrong = key.replace(/[a-f0-9]{64}/, randomBytes(32).toString("hex"))
      assert.equal(await a.pair(wrong), false)
      assert(prior() && stored.wsSharedSecret === previous)
      const save = chrome.storage.local.set
      let fail
      chrome.storage.local.set = (_data, callback) => {
        fail = () => {
          chrome.runtime.lastError = { message: "offline test" }
          callback()
          delete chrome.runtime.lastError
        }
      }
      // Start with no ID on the Rust side. The real service-worker path must
      // complete auth.enroll / auth.confirm, then fail its first storage write.
      const first = a.pair(key)
      await wait(() => fail && enrollments === 1, "first enrollment confirmed before storage failure")
      assert.equal(await a.pair(previous), false)
      assert(prior() && stored.wsSharedSecret === previous && a.inbox.length === 0)
      fail()
      assert.equal(await first, false)
      assert(prior() && stored.wsSharedSecret === previous && a.inbox.length === 0)
      chrome.storage.local.set = save
      await wait(() => [...sockets].every(s => ![url, url + "/"].includes(s.url) || s.readyState === WebSocket.CLOSED), "staged socket closed")
      // The confirmed identity remains pinned despite the failed storage
      // write. A different valid extension must not receive a challenge.
      const other = raw({ origin: "chrome-extension://" + "a".repeat(32) })
      await wait(other.closed, "pinned identity after failed first write")
      assert.equal(other.frames.length, 0)
      assert(prior() && stored.wsSharedSecret === previous)
      assert(await a.pair(key))
      assert(!prior() && a.connected() && stored.wsSharedSecret === key)
      assert.equal(enrollments, 1)
      await wait(() => !legacy.clients.size, "legacy peer closed")
      assert.equal(JSON.stringify(await a.upload({ type: "ws.getPairingStatus" })),
        JSON.stringify({ paired: true, desktop: "rust", port }))
      console.log("PASS verified first switch, actual Companion proof, storage rollback, concurrent writer guard and safe status")
      console.log("PASS first enrollment pins the extension and retries the original code after failed browser storage")
    } finally {
      for (const peer of legacy.clients) peer.terminate()
      legacy.close()
    }
    await b.c.connectStored()
    await wait(() => a.inbox.length && b.inbox.length, "both authenticated")
    assert(a.connected() && b.connected() && stored.wsSharedSecret === key)
    assert(a.c.supportsChatContext() && b.c.supportsChatContext())
    const old = a.c.desktopBrowserConnectionCurrent()
    assert(old())
    const previousInbox = a.inbox.length
    assert(await a.pair(key))
    assert(old() && a.connected() && a.inbox.length === previousInbox)
    const storageGet = chrome.storage.local.get
    try {
      chrome.storage.local.get = (_keys, callback) => callback(undefined)
      assert.equal(await a.pair(key), false)
      assert(old() && a.connected() && a.inbox.length === previousInbox)
    } finally { chrome.storage.local.get = storageGet }
    console.log("PASS repeated pairing code retains the authenticated socket even when storage is unavailable")
    const [peerA, peerB] = [a.inbox[0].peer, b.inbox[0].peer]
    assert(peerA !== peerB && a.inbox[0].instance !== b.inbox[0].instance)
    for (const [p, id] of [[a, "a"], [b, "b"]]) {
      assert(p.c.send({ type: "fixture.echo", id, __cmspark_surface: "tray" }))
      assert(p.c.send({ type: "system.ping", id }))
      await wait(() => p.inbox.length === 3, "targeted response and pong")
      assert(p.inbox.slice(1).every(m => m.id === id))
      assert(p.inbox.some(m => m.type === "fixture.reply" && m.peer === p.inbox[0].peer))
      assert(p.inbox.some(m => m.type === "system.pong" && !("meeting_pcm_contract" in m)))
    }
    assert.equal(a.inbox.length, 3)
    console.log("PASS actual WSClient and SW settings sender, persisted custom port, peer isolation and heartbeat")

    // Cross the single-second reader budget with real, bounded Office archives.
    // The oversized filler is never extracted or sent as part of the user text.
    const { zipSync } = req("fflate")
    const archive = Buffer.from(zipSync({
      "word/document.xml": Buffer.from("<w:document><w:p><w:t>待办</w:t></w:p></w:document>"),
      "word/media/unused": new Uint8Array(8 << 20),
    }, { level: 0 }))
    const files = ["甲.docx", "乙.docx"].map(name => ({
      name, type: "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
      size: archive.length, content: archive.toString("base64"),
    }))
    assert(a.c.supportsFileUploadParts())
    const sent = await sendComposerUpload({ type: "file.upload", files, threadId: "local-fixture",
      message: "测试", chat_context: { include_page: false } }, a.upload)
    assert.equal(sent.ok, true)
    await wait(() => a.inbox.length === 4, "accepted multipart upload", 12000)
    assert.deepEqual(a.inbox.pop(), { type: "file.uploaded", thread_id: "local-fixture", files: files.map(f => f.name) })
    assert.equal(b.inbox.length, 3)
    console.log("PASS composer → service worker → WebSocket → native multipart DOCX, owner-only receipt")

    const pending = await challenge()
    assert(a.c.send({ type: "fixture.rotate" }))
    await wait(() => keys.length === 2 && pending.closed() && !a.connected() && !b.connected(), "atomic rotation")
    assert(!old() && keys[1].key !== key && keys[1].port === port)
    b.c.forceReconnect()
    await wait(() => b.c.getState() === "disconnected", "retired code rejected")
    assert.equal(b.inbox.length, 3)
    assert(await a.pair(keys[1].key))
    await wait(() => a.inbox.length === 4, "pair again")
    assert(a.connected() && !old() && a.inbox[3].peer !== peerA)
    assert(a.c.send({ type: "fixture.finish" }))
    assert.equal((await exit)[0], 0)
    await wait(() => !a.connected(), "server stopped")
    console.log("PASS live and pending revocation, failed old-code reconnect, explicit re-pair and shutdown")

    for (const mode of ["unsolicited", "downgrade", "reflected", "legacy"]) {
      const mock = new WebSocketServer({ host: "127.0.0.1", port: 0 })
      try {
        await once(mock, "listening")
        const endpoint = "ws://127.0.0.1:" + mock.address().port
        endpoints.add(endpoint)
        const p = client(endpoint)
        const code = "d".repeat(64)
        const native = "cmspark-rust-v1." + code + "." + mock.address().port
        let proofSeen = false
        const nonce = "a".repeat(32)
        mock.on("connection", ws => {
          track(ws)
          ws.on("message", data => {
            const msg = JSON.parse(data.toString())
            if (msg.type !== "auth.handshake") throw Error("premature client data")
            proofSeen = true
            if (mode === "legacy") {
              assert(msg.proof === createHmac("sha256", code).update(nonce).digest("hex"))
              ws.send(JSON.stringify({ type: "auth.ok", protocol_version: 1 }))
            } else {
              ws.send(JSON.stringify({ type: "auth.ok", native_auth: 1, proof: msg.proof }))
            }
          })
          ws.send(JSON.stringify(mode === "unsolicited" ? { type: "auth.ok" }
            : { type: "auth.challenge", nonce, ...(mode === "reflected" && { native_auth: 1 }) }))
        })
        const original = stored.wsSharedSecret
        assert.equal(await p.pair(mode === "legacy" ? code : native), mode === "legacy")
        if (mode !== "legacy") assert(stored.wsSharedSecret === original)
        if (mode === "legacy") await wait(p.connected, "old companion compatibility")
        else await wait(() => p.c.getState() === "disconnected", "fake server rejected")
        assert.equal(proofSeen, ["legacy", "reflected"].includes(mode))
        assert.equal(p.inbox.length, 0)
      } finally {
        for (const peer of mock.clients) peer.terminate()
        mock.close()
      }
    }
    assert(!unauthorized)
    console.log("PASS server identity, anti-downgrade, role separation and old Companion compatibility")
  } finally {
    for (const ws of sockets) ws.terminate()
    if (child.exitCode === null) child.kill()
    await exit
  }
}
