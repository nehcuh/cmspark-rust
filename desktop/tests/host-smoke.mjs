// macOS acceptance: real DesktopHostLauncher, auth, channel and GPUI process.
// Run from the repository with the pinned Node and Companion deps installed.
// node rust/desktop/tests/host-smoke.mjs [host-binary] [--launcher]
// node rust/desktop/tests/host-smoke.mjs --dialog [Rust test binary]
import assert from "node:assert/strict"
import { spawn, execFileSync } from "node:child_process"
import { once } from "node:events"
import { constants, closeSync, copyFileSync, mkdtempSync, openSync, readFileSync, rmSync, unlinkSync, writeFileSync } from "node:fs"
import { createServer } from "node:http"
import { createRequire } from "node:module"
import { tmpdir } from "node:os"
import { dirname, join, resolve } from "node:path"
import { fileURLToPath } from "node:url"

if (process.platform !== "darwin") throw Error("Requires a macOS graphical session")
const desktop = dirname(dirname(fileURLToPath(import.meta.url)))
const companion = resolve(desktop, "../../companion")
const args = process.argv.slice(2)
const dialog = args.includes("--dialog")
if (dialog && args.includes("--launcher")) throw Error("Rust's test runner requires arguments. Use --dialog alone.")
function buildDialogTest() {
  execFileSync(process.execPath, ["scripts/version-lockstep.mjs", "--check"], { cwd: dirname(companion), stdio: "inherit" })
  const output = execFileSync("cargo", ["test", "--locked", "--bin", "cmspark-native", "--no-run", "--message-format=json-render-diagnostics"], {
    cwd: desktop, encoding: "utf8", stdio: ["ignore", "pipe", "inherit"], maxBuffer: 32 * 1024 * 1024,
  })
  const binary = output.trim().split("\n").map(line => JSON.parse(line)).find(item =>
    item.reason === "compiler-artifact" && item.profile.test && item.target.name === "cmspark-native" && item.executable)
  if (!binary) throw Error("Rust test executable missing")
  return binary.executable
}
const binary = resolve(args.find(a => !a.startsWith("--")) ?? (dialog ? buildDialogTest() : join(desktop, "target/release/cmspark-native")))
const work = mkdtempSync(join(tmpdir(), "cmspark-native-test-"))
// Isolate Companion's module initialization, settings and renderer storage.
process.env.HOME = work
process.env.CMSPARK_DATA_DIR = join(work, "fixture")
const require = createRequire(join(companion, "package.json"))

// Node's stdio "pipe" is a socketpair on macOS. Use an unlinked FIFO to
// exercise the exact fd type required by the --companion entry point.
function launchFixture(host, capability, secret, url, exit, version) {
  const name = join(work, "bootstrap")
  execFileSync("/usr/bin/mkfifo", ["-m", "600", name])
  const temp = openSync(name, constants.O_RDONLY | constants.O_NONBLOCK)
  const writer = openSync(name, "w")
  const stdin = openSync(name, "r")
  unlinkSync(name)
  closeSync(temp)
  let child
  try {
    child = spawn(host, dialog ? ["--ignored", "--exact", "bridge::tests::companion_dialog", "--nocapture"] : ["--companion"], {
      cwd: work,
      env: { PATH: "/usr/bin:/bin", LANG: "en_US.UTF-8", HOME: work, CMSPARK_DATA_DIR: process.env.CMSPARK_DATA_DIR },
      stdio: [stdin, "ignore", dialog ? "inherit" : "ignore"],
    })
    child.on("error", () => exit(-1))
    child.on("exit", code => exit(code ?? -1))
    writeFileSync(writer, JSON.stringify({
      capability_id: capability, secret, url, protocol_version: 1, issued_method_set_version: version,
    }) + "\n")
  } finally {
    closeSync(stdin)
    closeSync(writer)
  }
  return { terminate() { if (child.exitCode === null && !child.signalCode) child.kill() } }
}

// Use the real desktop/dialog.ts actor and channel. Only model execution and
// history storage are synthetic. Finishing the second turn requires a real stop.
function dialogFixture() {
  const messages = [], sent = []
  let stops = 0
  return {
    history: id => ({ thread_id: id, title: "原生窗口验收", messages, hidden_messages: 0 }),
    runtime: () => ({
      async start({ threadId, message, messageId, started, event }) {
        sent.push(message)
        let finish, active = true
        const stopped = new Promise(resolve => { finish = resolve })
        started({
          id: messageId,
          current: () => active,
          stop() { active = false; stops++; finish(); return true },
        })
        const emit = (type, payload) => event({ type, thread_id: threadId, ...payload })
        const user = "user_" + sent.length
        messages.push({ id: user, role: "user", content: message })
        emit("chat.user", { message_id: user, client_message_id: messageId, content: message })
        if (sent.length === 1) {
          emit("chat.token", { content: "示" })
          emit("chat.token", { content: "示例" })
          messages.push({ id: "reply", role: "assistant", content: "示例回复" })
          emit("chat.assistant", { message_id: "reply", content: "示例回复" })
          emit("chat.done", { message_id: "reply" })
        } else {
          emit("chat.token", { content: "等待停止" })
          await stopped
          emit("chat.token", { content: "不能泄漏的晚到回复" })
        }
      },
    }),
    check() {
      assert.deepEqual(sent, ["第一轮", "第二轮"])
      assert.equal(stops, 1)
    },
  }
}

async function run() {
  const { WebSocketServer } = require("ws")
  const { require: tsx } = require("tsx/cjs/api")
  const load = name => tsx(join(companion, "src/desktop", name + ".ts"), import.meta.url)
  const { DesktopIdentityRegistry } = load("identity")
  const { DesktopHostLauncher } = load("host-launcher")
  const { attachDesktopUpgrade, createDesktopChannel } = load("channel")
  const { DESKTOP_METHOD_SET_VERSION } = load("capabilities")
  let host = binary
  let launch = (...params) => launchFixture(...params, DESKTOP_METHOD_SET_VERSION)
  if (args.includes("--launcher")) {
    // Native launcher.c supplies no arguments. Use the packaged executable name
    // and a verified addon in this private fixture, never the installed daemon.
    const { verifyDesktopArtifacts } = load("native-artifacts")
    const root = join(companion, "dist/desktop-native")
    const verified = verifyDesktopArtifacts(root, JSON.parse(readFileSync(join(root, "integrity.json"), "utf8")))
    const binding = require(verified.addon)
    host = join(work, "cmspark-desktop")
    copyFileSync(binary, host)
    launch = (...params) => binding.launch(...params)
  }
  for (const mismatch of [false, true]) {
    const conversation = dialogFixture()
    const registry = new DesktopIdentityRegistry()
    const server = createServer()
    const legacy = new WebSocketServer({ noServer: true })
    let owner, launcher, complete
    const exited = new Promise(resolve => { complete = resolve })
    const requests = []
    let challenged = false, shown = false, listed = false, closed = false
    const channel = createDesktopChannel({
      registry, maxPayload: 10 * 1024 * 1024,
      services: {
        threads: {
          desktopMetadataSnapshot: () => [{ id: "fixture", alias: "原生窗口验收", updated_at: "2026-01-01T00:00:00.000Z" }],
          readDesktopDialog: conversation.history,
        },
        skills: { list: () => [], listKnowledge: () => [] },
        mcp: { listServers: () => [] },
      },
      dialogRuntime: dialog ? conversation.runtime : undefined,
      onAuthenticated(id) { owner = id; launcher.authenticated(id) },
    })
    attachDesktopUpgrade(server, legacy, channel.wss, () => false)
    channel.wss.on("connection", ws => {
      const send = ws.send.bind(ws)
      ws.send = (data, ...rest) => {
        const frame = JSON.parse(data)
        if (frame.type === "desktop.challenge") {
          challenged = true
          if (mismatch) {
            frame.capability_id = (frame.capability_id[0] === "0" ? "1" : "0") + frame.capability_id.slice(1)
            data = JSON.stringify(frame)
          }
        }
        if (frame.type === "desktop.window" && frame.view === "workspace") shown = true
        if (frame.type === "thread.list" && frame.threads?.[0]?.id === "fixture") listed = true
        if (frame.type === "desktop.close") closed = true
        return send(data, ...rest)
      }
      ws.on("message", raw => {
        const { type } = JSON.parse(raw.toString())
        requests.push(type)
        if (type === (dialog ? "system.ping" : "thread.list") && owner) setImmediate(() => channel.revokeHost(owner))
      })
    })
    server.listen(0, "127.0.0.1")
    await once(server, "listening")
    launcher = new DesktopHostLauncher(registry, `ws://127.0.0.1:${server.address().port}/desktop`,
      (id, view) => channel.window(id, view), () => ({
        binary: host,
        binding: {
          launch(path, capability, secret, url, callback) {
            return launch(path, capability, secret, url, code => { complete(code); callback(code) })
          },
        },
      }))
    let timer
    try {
      const timeout = new Promise((_, reject) => {
        timer = setTimeout(() => reject(Error("Timed out waiting for the owned GPUI process to exit")), 30_000)
      })
      const [opened, code] = await Promise.race([Promise.all([launcher.open("workspace"), exited]), timeout])
      assert.equal(challenged, true)
      assert.equal(opened.ok, !mismatch)
      assert.equal(shown, !mismatch)
      assert.equal(listed, !mismatch)
      assert.equal(closed, !mismatch)
      if (mismatch) {
        assert.equal(owner, undefined)
        assert.deepEqual(requests, ["desktop.hello"])
        assert.equal(code, 0, "The host should retire cleanly on authentication failure")
      } else {
        assert.equal(code, 0)
        assert.deepEqual(requests.slice(0, 2), ["desktop.hello", "desktop.authenticate"])
        assert.ok(requests.includes("thread.list"))
        if (dialog) {
          conversation.check()
          assert.deepEqual(requests.filter(t => t.startsWith("desktop.chat.")),
            ["desktop.chat.send", "desktop.chat.send", "desktop.chat.stop"])
          console.log("PASS  cumulative snapshots, persisted history, stop once, discard late content")
        }
      }
      console.log(mismatch ? "PASS  wrong capability refused before proof" : "PASS  desktop.window, thread.list, revoke, clean exit")
    } finally {
      clearTimeout(timer)
      launcher.close()
      for (const client of channel.wss.clients) client.terminate()
      channel.wss.close()
      legacy.close()
      server.close()
    }
  }
}

try { await run() } finally { rmSync(work, { recursive: true, force: true }) }
