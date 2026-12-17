import test from "node:test"
import assert from "node:assert/strict"
import { readFileSync } from "node:fs"
import vm from "node:vm"
import ts from "typescript"

test("disconnect notification uses the installed extension icon, including the build hash", () => {
  const file = "src/background/index.ts"
  const worker = ts.createSourceFile(file, readFileSync(file, "utf8"), ts.ScriptTarget.Latest, true)
  const handler = worker.statements.find(n => ts.isFunctionDeclaration(n) && n.name?.text === "showDisconnectedNotification")
  if (!handler) throw Error("missing disconnect notification handler")
  const js = ts.transpileModule(handler.getText(worker), { compilerOptions: { target: ts.ScriptTarget.ES2022 } }).outputText
  const urls: string[] = []
  const origin = "chrome-extension://fixture/"
  const notify = (icons?: chrome.runtime.ManifestIcons) => {
    const chrome = {
      runtime: { getManifest: () => ({ icons }), getURL: (path: string) => origin + path },
      notifications: { create: (_id: string, options: { iconUrl: string }) => urls.push(options.iconUrl) },
    }
    vm.runInNewContext(js + "\nshowDisconnectedNotification(); showDisconnectedNotification()", {
      chrome, NOTIFICATION_ID: "fixture", lastNotifiedState: null,
    })
  }
  notify({ 16: "small.png", 128: "icon128.plasmo.4bf1.png", 256: "large.png" })
  notify({ 16: "small.png", 48: "icon48.plasmo.1ec7.png" })
  notify()
  assert.deepEqual(urls, [origin + "icon128.plasmo.4bf1.png", origin + "icon48.plasmo.1ec7.png"])
})
