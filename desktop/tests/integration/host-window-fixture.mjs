// node host-chrome.mjs /path/to/cmspark_native-test.exe --browser-window
import assert from "node:assert/strict"
import { spawn } from "node:child_process"
import { once } from "node:events"
import { existsSync, lstatSync, mkdtempSync, realpathSync, rmSync } from "node:fs"
import { basename, dirname, join } from "node:path"
import { tmpdir } from "node:os"
import { createInterface } from "node:readline"
import { setTimeout as delay } from "node:timers/promises"
import { wait } from "./installed-chrome-pipe.mjs"

export async function withBrowserHost(executable, model, run) {
  assert(existsSync(executable), "expected Rust test executable")
  const root = realpathSync(tmpdir())
  const home = mkdtempSync(join(root, "cm-window-host-"))
  const rust = spawn(executable, ["--exact","host::tests::paired_workspace","--ignored","--nocapture"], {
    env: { PATH: process.env.PATH, SystemRoot: process.env.SystemRoot,
      HOME: home, LOCALAPPDATA: home, APPDATA: home, USERPROFILE: home, TMP: home, TEMP: home, TMPDIR: home,
      XDG_DATA_HOME: home, CMSPARK_HOST_FIXTURE: "isolated", CMSPARK_HOST_MODEL: "http://127.0.0.1:" + model + "/v1" },
    cwd: home, stdio: ["pipe","pipe","inherit"],
  })
  let pairing
  const records = createInterface({ input: rust.stdout })
  records.on("line", line => {
    if (!line.startsWith("NATIVE ")) return
    const event = JSON.parse(line.slice(7))
    if (event.source === "pair-button") pairing = event.key
  })
  try {
    await wait("test desktop Pair button", () => !!pairing)
    const port = Number(pairing.split(".").at(-1))
    assert(Number.isInteger(port) && port > 0 && port <= 65535)
    await run({
      port,
      steps: ["paste", "ask", "manual", "inline-stop", "inline-read", "task-takeover", "task-run",
        "browser", "read", "verify-read", "stop", "quit"],
      paste: async (dom, field) => {
        assert(await dom(`(() => {
          const input = document.querySelector(${JSON.stringify(field)})
          const clipboardData = new DataTransfer()
          clipboardData.setData("text/plain", ${JSON.stringify(pairing)})
          return !input.dispatchEvent(new ClipboardEvent("paste", { clipboardData, bubbles: true, cancelable: true })) && !input.value
        })()`))
        pairing = undefined
        rust.stdin.write("grant-fixture-disclosure\n")
      },
      approve: () => rust.stdin.write("approve-cruise\n"),
    })
  } finally {
    if (rust.exitCode === null) {
      rust.stdin.end("quit\n")
      await Promise.race([once(rust, "exit"), delay(4000, undefined, { ref: false })])
      if (rust.exitCode === null) rust.kill()
    }
    records.close()
    const dir = realpathSync(home)
    assert(dir === home && dirname(dir) === root && /^cm-window-host-[a-zA-Z0-9]{6}$/.test(basename(dir)) &&
      !lstatSync(home).isSymbolicLink(), "refuse unexpected test profile")
    rmSync(dir, { recursive: true, force: true, maxRetries: 4 })
    if (rust.exitCode !== 0) process.exitCode = 1
  }
}
