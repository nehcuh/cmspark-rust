import assert from "node:assert/strict"
import test from "node:test"
import vm from "node:vm"
import { discardPictures, nativePicture, readPicture } from "../src/background/native-picture"

// Run the production isolated-world probe against a synthetic document. Only
// the browser's screenshot and bitmap APIs are stubbed; no page is captured.
for (const scenario of [
  "debugger notice", "tab switch", "different document", "authorization expired",
  "scrolled", "width changed", "still resizing", "resized after capture",
] as const) {
  test("native screenshot during initial attach: " + scenario, async () => {
    const globals = globalThis as any
    const saved = ["chrome", "createImageBitmap", "OffscreenCanvas", "setTimeout"]
      .map(key => ({key, descriptor: Object.getOwnPropertyDescriptor(globals, key)}))
    const tab = {id: 11, windowId: 7, url: "https://fixture.invalid/", active: true, status: "complete"}
    const runtime = {id: "owned", getURL: (path: string) => "chrome-extension://owned/" + path}
    const samples: number[] = []
    const captures: number[] = []
    let ticks = 0, attachments = 0, decoded = 0
    const scope = {current: () => scenario !== "authorization expired" || ticks < 2, navigationKey: "key"}
    globals.setTimeout = (fn: () => void, ms: number) => {
      // Advance only the short sampling intervals. The private preview is
      // discarded below instead of retaining a real 60-second expiry timer.
      if (ms < 1000) {
        ticks++
        if (scenario === "tab switch" && ticks === 2) tab.active = false
        queueMicrotask(fn)
      }
    }
    globals.chrome = {
      runtime,
      tabs: {get: async () => ({...tab})},
      windows: {getLastFocused: async () => ({id: tab.windowId, type: "normal", state: "normal"})},
      scripting: {executeScript: async ({func, args}: any) => {
        const height = scenario === "still resizing" ? 741 - ticks
          : scenario === "resized after capture" && captures.length ? 703 : ticks ? 704 : 741
        samples.push(height)
        const window: any = {frames: [], innerHeight: height, innerWidth: scenario === "width changed" && ticks ? 886 : 887}
        window.top = window
        const result = vm.runInNewContext("(" + func.toString() + ")(...args)", {
          args, window, visualViewport: {scale: 1, offsetTop: 0, offsetLeft: 0},
          scrollY: scenario === "scrolled" && ticks ? 1 : 0, scrollX: 0,
          document: {visibilityState: "visible", readyState: "complete", contentType: "text/html",
            querySelector: () => null, getElementsByTagName: () => []},
        })
        return [{frameId: 0, documentId: scenario === "different document" && ticks ? "next" : "original", result}]
      }},
      debugger: {sendCommand: async ({tabId}: any, method: string) => {
        captures.push(samples.length)
        assert.equal(tabId, tab.id)
        assert.equal(method, "Page.captureScreenshot")
        return {data: btoa("synthetic")}
      }},
    }
    globals.createImageBitmap = async () => {
      decoded++
      return {width: 887, height: 704, close() {}}
    }
    globals.OffscreenCanvas = class {
      getContext() { return {drawImage() {}} }
      async convertToBlob() { return new Blob(["normalized"]) }
    }
    try {
      const result: any = await nativePicture(scope, "screenshot", {tabId: tab.id},
        async () => true, async () => { attachments++ })
      assert.equal(attachments, 1)
      const success = scenario === "debugger notice"
      const changedAfter = scenario === "resized after capture"
      assert.deepEqual(captures, success || changedAfter ? [4] : [])
      assert.equal(decoded, success ? 1 : 0)
      if (!success) {
        assert.deepEqual(result, {success: false, error: "SITE_TARGET_UNAVAILABLE"})
        if (changedAfter) assert.deepEqual(samples, [741, 704, 704, 704, 703])
        if (scenario === "still resizing") assert.equal(samples.length, 6)
        if (scenario === "tab switch" || scenario === "authorization expired") assert.equal(samples.length, 2)
        return
      }
      assert.deepEqual(samples, [741, 704, 704, 704, 704])
      assert.equal(result.success, true)
      assert.deepEqual(Object.keys(result.data).sort(), ["height", "sha256", "tabId", "ticket", "width"])
      assert.deepEqual([result.data.width, result.data.height], [887, 704])
      const preview = await readPicture({
        require_image_review: true, confirmation_id: "review", tool_name: "screenshot",
        tab_id: tab.id, native_preview: result.data.ticket,
      }, {id: runtime.id, frameId: 0, documentId: "cockpit", url: runtime.getURL("tabs/cockpit.html")})
      assert.deepEqual(preview, {png: btoa("normalized")})
    } finally {
      discardPictures()
      for (const {key, descriptor} of saved) {
        if (descriptor) Object.defineProperty(globals, key, descriptor)
        else delete globals[key]
      }
    }
  })
}
