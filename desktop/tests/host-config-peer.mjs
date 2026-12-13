import assert from "node:assert/strict"
import { execFileSync, spawn } from "node:child_process"
import { once } from "node:events"
import { createRequire } from "node:module"
import { join, resolve } from "node:path"
import { createInterface } from "node:readline"
import { fileURLToPath } from "node:url"

const desktop = fileURLToPath(new URL("../", import.meta.url))
const root = resolve(desktop, "../..")
const extension = join(root, "chrome-extension")
const { require: ts } = createRequire(join(root, "companion/package.json"))("tsx/cjs/api")
export const load = path => ts(join(extension, "src", path), import.meta.url)
const { agentReducer, initialState } = load("sidepanel/store/agentStore.tsx")
const { forwardWorkspaceRequest } = load("background/workspace-sender.ts")

function build() {
  execFileSync(process.execPath, ["scripts/version-lockstep.mjs", "--check"], { cwd: root, stdio: "inherit" })
  const output = execFileSync("cargo", ["test", "--locked", "--bin", "cmspark-native",
    "--no-run", "--message-format=json-render-diagnostics"], {
    cwd: desktop, encoding: "utf8", stdio: ["ignore", "pipe", "inherit"], maxBuffer: 32 * 1024 * 1024,
  })
  const artifact = output.trim().split("\n").map(line => JSON.parse(line)).find(entry =>
    entry.reason === "compiler-artifact" && entry.profile.test && entry.target.name === "cmspark-native" && entry.executable)
  assert.ok(artifact, "Rust test executable missing")
  return artifact.executable
}

export let state = { ...initialState, connectionState: "connected" }
export const dispatch = action => { state = agentReducer(state, action) }
const listeners = new Set()
export const emit = message => { for (const fn of [...listeners]) fn(message) }
const cleanups = []
export function disposePanel() {
  for (const dispose of cleanups.splice(0)) dispose()
}
const react = createRequire(join(extension, "package.json"))("react")
react.useContext = () => ({ state, dispatch })
react.useRef = current => ({ current })
react.useEffect = mount => { const dispose = mount(); if (dispose) cleanups.push(dispose) }
globalThis.window = {}
globalThis.document = new EventTarget()
let send

globalThis.chrome = {
  storage: { local: { get(_keys, done) { done({}) } } },
  runtime: {
    onMessage: { addListener: fn => listeners.add(fn), removeListener: fn => listeners.delete(fn) },
    connect() { return { disconnect() {} } },
    async sendMessage(message) {
      if (message.type === "getStatus") return
      const id = "a".repeat(32)
      let frame
      const accepted = forwardWorkspaceRequest(message, { id, url: "chrome-extension://" + id + "/sidepanel.html" }, id,
        { getState: () => "connected", send(value) { frame = value; return true } })
      if (!accepted.ok) return accepted
      const { response, broadcast } = await send(frame)
      emit(response)
      if (Array.isArray(broadcast)) broadcast.forEach(emit)
      else if (broadcast) emit(broadcast)
      return accepted
    },
  },
}

export function connect(name) {
  const child = spawn(process.argv[2] ? resolve(process.argv[2]) : build(),
    ["--ignored", "--exact", "store::host_" + name + "::tests::sidepanel", "--nocapture"],
    { env: { ...process.env, CMSPARK_HOST_CONFIG_FIXTURE: "1" }, stdio: ["pipe", "pipe", "inherit"] })
  const exited = once(child, "exit")
  const lines = createInterface({ input: child.stdout })[Symbol.asyncIterator]()
  const timeout = setTimeout(() => child.kill(), 30000)
  async function exchange(frame) {
    child.stdin.write(JSON.stringify(frame) + "\n")
    for (;;) {
      const { value, done } = await lines.next()
      assert.ok(!done, "Missing Rust test peer")
      if (value.startsWith("HOST_CONFIG ")) return JSON.parse(value.slice(12))
    }
  }
  let tail = Promise.resolve()
  send = request => {
    const result = tail.then(() => exchange(request))
    tail = result.catch(() => {})
    return result
  }
  return {
    exchange: send,
    close: async () => {
      disposePanel()
      await tail
      child.stdin.end()
      const [code] = await exited
      clearTimeout(timeout)
      assert.equal(code, 0)
    },
  }
}
