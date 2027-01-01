import assert from "node:assert/strict"
import { spawn } from "node:child_process"
import { once } from "node:events"
import { createInterface } from "node:readline"
import { fileURLToPath } from "node:url"
import { wait } from "./installed-chrome-pipe.mjs"

export const localSearch = '<input type="search" aria-label="Search" autocomplete="off" data-daily-fixture>'
const draft = "local-" + crypto.randomUUID()
export const dailyDraftGuard = draft
export const containsDailyDraft = request => JSON.stringify(request).includes(draft)
const observe = process.argv.includes("--observe-foreground")

// Attach only to our synthetic everyday page, never to a task window. Click and
// type through Chrome, then detach before checking browser debugger ownership.
export async function typeInOriginalTab(send, targetId, originalURL, resume = false, keyboard = false) {
  const { sessionId } = await send("Target.attachToTarget", { targetId, flatten: true })
  const call = (method, params) => send(method, params, sessionId)
  try {
    const before = resume ? draft : ""
    const text = resume ? "-continued" : draft
    const point = (await call("Runtime.evaluate", { returnByValue: true, expression: `(() => {
      const input = document.querySelector('input[data-daily-fixture]')
      if (location.href !== ${JSON.stringify(originalURL)} || document.hidden ||
          input?.value !== ${JSON.stringify(before)}) return
      const r = input.getBoundingClientRect()
      const x = r.left + r.width / 2, y = r.top + r.height / 2
      if (document.elementFromPoint(x, y) === input) return {x, y}
    })()` })).result.value
    assert(point, "daily page, search box or existing input changed")
    for (const type of ["mousePressed", "mouseReleased"])
      await call("Input.dispatchMouseEvent", { type, ...point, button: "left", clickCount: 1 })
    if (resume) {
      for (const type of ["rawKeyDown", "keyUp"])
        await call("Input.dispatchKeyEvent", { type, key: "End", code: "End", windowsVirtualKeyCode: 35 })
    }
    if (keyboard) {
      const focused = (await call("Runtime.evaluate", { expression: `(() => {
        const input = document.activeElement
        if (!input.matches("input[data-daily-fixture]")) return
        window.fixtureKeys = 0
        input.onkeydown = e => { if (e.isTrusted) window.fixtureKeys++ }
        return document.hasFocus()
      })()` })).result.value
      assert(typeof focused === "boolean" && (focused || observe), "daily page does not have actual input focus")
      // Address only this CDP target. Never send global keystrokes.
      for (const key of text) {
        const code = key === "-" ? "Minus" : /[0-9]/.test(key) ? "Digit" + key : "Key" + key.toUpperCase()
        const windowsVirtualKeyCode = key === "-" ? 189 : key.toUpperCase().charCodeAt(0)
        for (const type of ["keyDown", "keyUp"]) {
          await call("Input.dispatchKeyEvent", { type, key, code, windowsVirtualKeyCode,
            ...(type === "keyDown" && { text: key }) })
        }
      }
      assert((await call("Runtime.evaluate", {
        expression: "document.hasFocus()===" + focused + " && window.fixtureKeys===" + text.length,
      })).result.value, "daily tab lost keyboard focus")
      console.log("Daily tab trusted keydown count", text.length, "document.hasFocus()", focused)
    } else await call("Input.insertText", { text })
    assert((await call("Runtime.evaluate", { expression: `
      document.activeElement.matches('input[data-daily-fixture]') &&
      document.activeElement.value === ${JSON.stringify(before + text)}
    ` })).result.value, "the original tab must still accept typing")
  } finally {
    await send("Target.detachFromTarget", { sessionId })
  }
}

export async function watchWindowsFocus(browserPid) {
  assert.equal(process.platform, "win32")
  const script = fileURLToPath(new URL("./browser-focus.ps1", import.meta.url))
  const monitor = spawn("powershell.exe", ["-NoProfile", "-NonInteractive", "-File", script, "-BrowserPid", String(browserPid)],
    { windowsHide: true, stdio: ["ignore","pipe","ignore"], env: {
      PATH: process.env.PATH, SystemRoot: process.env.SystemRoot, TEMP: process.env.TEMP, TMP: process.env.TMP,
    } })
  const records = createInterface({ input: monitor.stdout })
  const samples = []
  records.on("line", raw => { if (/^\d+:(browser|other)$|^unknown$/.test(raw)) samples.push(raw) })
  let original, start
  return {
    async start() {
      const n = samples.length
      await wait("foreground test browser", () => samples.length >= n + 2 &&
        (observe ? samples.at(-1) !== "unknown" : samples.at(-1).endsWith(":browser")) &&
        samples.at(-1) === samples.at(-2), 8000)
        .catch(error => {
          console.error("Windows foreground samples", samples.length, "test browser samples",
            samples.filter(id => id.endsWith(":browser")).length, "monitor exit", monitor.exitCode)
          throw error
        })
      // A deliberate click into the approval popup may foreground another
      // window in between. Compare only within automatic intervals.
      original = samples.at(-1)
      if (original.endsWith(":other"))
        console.log("OBSERVE foreground outside isolated Chrome, only HWND stability measured")
      start = samples.length
    },
    async check(label) {
      const n = samples.length
      await wait("foreground sample", () => samples.length > n)
      const interval = samples.slice(start)
      assert(interval.length && interval.every(id => id === original), "foreground changed during " + label)
      console.log("PASS stable Windows foreground HWND during", label, "samples", interval.length)
    },
    async close() {
      records.close()
      if (monitor.exitCode === null && !monitor.signalCode) {
        const stopped = once(monitor, "exit")
        monitor.kill()
        await stopped
      }
    },
  }
}
