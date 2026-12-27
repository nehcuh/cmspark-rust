import test from "node:test"
import assert from "node:assert/strict"
import React from "react"
import { renderToStaticMarkup } from "react-dom/server"
import { connectionSummary, ConnectionDiagnostics } from "../src/sidepanel/components/ConnectionDiagnostics"
import { LogBar, SettingsLogs } from "../src/sidepanel/components/LogBar"
import { emptyStateCopy } from "../src/sidepanel/empty-state-copy"
import { readFileSync } from "node:fs"

test("diagnostics include only packaged version and two fixed status labels", () => {
  const status = { connection: "disconnected" as const, paired: true, desktop: "private-name", port: 23000,
    secret: "token", path: "C:/data", logs: ["private content"], url: "https://private.example/" }
  assert.equal(connectionSummary(status, "3.0.0"), "CMspark Chrome 扩展 3.0.0\n桌面端连接 · 未连接\n本机配对 · 已保存")
  assert.doesNotMatch(connectionSummary(status, "3.0.0\nprivate-name"), /private-name|3\.0\.0/)
  assert.match(connectionSummary({ connection: "connecting", paired: null }, undefined), /连接中.*\n.*无法读取/)
  assert.match(connectionSummary({ connection: "disconnected", paired: false }, "3.0.0"), /未配对/)
  const panel = readFileSync("src/sidepanel/App.tsx", "utf8")
  assert.doesNotMatch(panel, /sendNativeMessage|\.cmspark-agent\/logs|com\.cmspark\.agent/)
  assert.match(readFileSync("src/sidepanel/components/LogBar.tsx", "utf8"), /本次侧栏暂无日志。/)
})

test("connection settings reveal the existing log without leaving the drawer and return focus on close", () => {
  const react = React as any, state = react.useState, ref = react.useRef
  let open = false, focused = false
  try {
    react.useRef = () => ({ current: { focus() { focused = true } } })
    react.useState = () => [open, (next: boolean) => { open = next }]
    const render = () => (SettingsLogs().props as any).children
    const [trigger] = render()
    assert.equal(trigger.props.children, "查看侧栏日志")
    assert.equal(trigger.props["aria-expanded"], false)
    trigger.props.onClick()
    const [expanded, log] = render()
    assert.equal(expanded.props["aria-expanded"], true)
    assert.equal(expanded.props["aria-controls"], "cm-settings-logs")
    assert.equal(log.type, LogBar)
    assert.equal(log.props.inSettings, true)
    log.props.onClose()
    assert.ok(focused)
    assert.equal(render()[0].props["aria-expanded"], false)
  } finally {
    react.useState = state
    react.useRef = ref
  }
})

test("a refused clipboard leaves the same selectable text, never the exception, and retry works", async () => {
  const react = React as any, savedHook = react.useState
  const navigator = Object.getOwnPropertyDescriptor(globalThis, "navigator")
  const original = (globalThis as any).chrome
  let receipt: unknown, refuse = true
  const writes: string[] = []
  const facts = { connection: "disconnected" as const, paired: true }
  const summary = connectionSummary(facts, "3.0.0")
  try {
    ;(globalThis as any).chrome = { runtime: { getManifest: () => ({ version: "3.0.0" }) } }
    Object.defineProperty(globalThis, "navigator", { configurable: true, value: { clipboard: {
      async writeText(text: string) {
        writes.push(text)
        if (refuse) throw Error("private-name")
      },
    } } })
    react.useState = () => [receipt, (value: unknown) => { receipt = value }]
    const render = () => ConnectionDiagnostics(facts)
    const click = () => (render().props as any).children[0].props.onClick()
    assert.match(renderToStaticMarkup(render()), /复制诊断摘要/)
    assert.equal(writes.length, 0)
    await click()
    const fallback = renderToStaticMarkup(render())
    assert.match(fallback, /手动复制.*<textarea.*readonly/i)
    assert.ok(fallback.includes(summary))
    assert.doesNotMatch(fallback, /private-name|已复制/)
    assert.doesNotMatch(renderToStaticMarkup(ConnectionDiagnostics({ ...facts, connection: "connected" })), /手动复制/)
    refuse = false
    await click()
    assert.deepEqual(writes, [summary, summary])
    assert.match(renderToStaticMarkup(render()), /已复制扩展版本/)
    assert.doesNotMatch(renderToStaticMarkup(render()), /textarea/)
  } finally {
    react.useState = savedHook
    ;(globalThis as any).chrome = original
    if (navigator) Object.defineProperty(globalThis, "navigator", navigator)
    else Reflect.deleteProperty(globalThis, "navigator")
  }
})

test("remote empty-state help distinguishes reading and confirmed browser operations", () => {
  assert.match(emptyStateCopy("browser", null, "remote").hint, /另行允许远程网页阅读或浏览器交互.*每次都需确认/)
})
