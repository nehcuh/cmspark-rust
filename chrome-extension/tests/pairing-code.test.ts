import test from "node:test"
import assert from "node:assert/strict"
import React from "react"
import { pairingCodeKind, pairingFailureMessage, WSClient, type PairingFailureReason } from "../src/background/ws-client"
import { PairingCode, pairingRecovery, needsWorkerReload } from "../src/sidepanel/components/PairingCode"
import { tokens, workspacePalette } from "../src/sidepanel/ui/tokens"

const legacy = "ab".repeat(32)
const code = "cmspark-rust-v1." + legacy

test("cross-version recovery separates first pairing, saved native and Companion connections, and unreadable storage", () => {
  const first = pairingRecovery({ paired: false })
  assert.equal(first.paired, false)
  assert.match(first.hint, /配对并复制.*顶部「配对」.*粘贴一次.*配对新扩展/)
  const saved = pairingRecovery({ paired: true, desktop: "rust", port: 23401 })
  assert.equal(saved.paired, true)
  assert.match(saved.hint, /自动恢复.*未开启时点「重连扩展」.*无需重新粘贴/)
  assert.match(pairingRecovery({ paired: true, desktop: "legacy" }).hint, /启动已配对的旧版桌面端/)
  for (const response of [undefined, {}, { unavailable: true, paired: false }]) {
    const unknown = pairingRecovery(response)
    assert.equal(unknown.paired, null)
    assert.match(unknown.hint, /重新检查/)
  }
  // An extension replaced on disk can be refused before or after WebSocket open.
  for (const reason of ["unreachable", "handshake_rejected"]) {
    assert.match(pairingFailureMessage(reason), /更换扩展.*旧版.*先更新桌面端/)
  }
  assert.match(pairingFailureMessage("unreachable"), /打开桌面端.*配对并复制.*重连扩展.*重装扩展.*配对新扩展.*更换扩展/)
  assert.doesNotMatch(pairingFailureMessage("unreachable"), /端口|127\.0\.0\.1/)
})

test("only a mismatched registration in this extension needs a reload", () => {
  const saved = (globalThis as any).chrome
  ;(globalThis as any).chrome = {runtime:{id:"fixture"}}
  try {
    const expected = "chrome-extension://fixture/index.new.js"
    assert.equal(needsWorkerReload(expected, "chrome-extension://fixture/index.old.js"), true)
    assert.equal(needsWorkerReload(expected, expected), false)
    assert.equal(needsWorkerReload(expected, "chrome-extension://foreign/index.old.js"), false)
    assert.equal(needsWorkerReload(expected), false)
  } finally { (globalThis as any).chrome = saved }
})

test("the password field uses the same complete native and legacy grammar as the socket probe", () => {
  for (const text of [code, code + ".1024", code + ".23401", code + ".65535"]) assert.equal(pairingCodeKind(text), "native")
  assert.equal(pairingCodeKind(legacy), "legacy")
  for (const bad of [code.slice(0,-1), code + ".1023", code + ".65536", code + ".023401", code + "x", code + "\n", code + ".23401/", "other " + code, legacy + ".23401"]) {
    assert.equal(pairingCodeKind(bad), null)
  }
})

function fixture(place: "banner" | "settings", paired = false) {
  const saved = (globalThis as any).chrome
  const react = React as any
  const ref = react.useRef, state = react.useState, effect = react.useEffect
  const field = {value:""}
  const outgoing:any[] = [], effects:any[] = [], feedback:any[] = []
  const runtime = {sendMessage:(message:object,done:Function) => outgoing.push({message,done})}
  ;(globalThis as any).chrome = {runtime}
  react.useRef = (initial:unknown) => ({current:initial === null ? field : initial})
  react.useState = () => [undefined, (value:unknown) => feedback.push(value)]
  react.useEffect = (fn:Function) => effects.push(fn())
  try {
    const node:any = PairingCode({place,paired})
    const [input,button] = node.props.children[0].props.children.map((c:any) => c.props)
    const paste = (text:string) => {
      let prevented = false
      input.onPaste({stopPropagation(){},preventDefault(){prevented=true},
        clipboardData:{getData(type:string){assert.equal(type,"text/plain");return text}}})
      return prevented
    }
    const enter = (composing=false, repeat=false) => input.onKeyDown({
      key:"Enter", nativeEvent:{isComposing:composing},repeat,currentTarget:field,preventDefault(){},stopPropagation(){},
    })
    const restore = () => {for(const stop of effects)stop?.();(globalThis as any).chrome=saved}
    return {input,button,field,outgoing,feedback,paste,enter,restore}
  } finally {
    react.useRef=ref
    react.useState=state
    react.useEffect=effect
  }
}
for (const place of ["banner","settings"] as const) {
  test(place + " keeps a saved pairing until the user confirms the switch, even while offline", () => {
    const f = fixture(place, true)
    try {
      assert.equal(f.paste(code), false)
      assert.equal(f.outgoing.length, 0)
      f.field.value = code
      f.button.onClick()
      assert.equal(f.outgoing.length, 1)
      assert.equal(f.field.value, "")
    } finally { f.restore() }
  })

  test(place + " pastes only a complete native code once, never submits a prefix during typing or exposes diagnostics", () => {
    const f=fixture(place)
    try {
      assert.equal(f.input.type,"password")
      assert.equal(f.input.autoComplete,"off")
      assert.equal(f.input["data-testid"],"pairing-code-"+place)
      assert.equal(f.button["data-testid"],"pairing-submit-"+place)
      f.field.value=code
      f.input.onChange({currentTarget:f.field})
      assert.equal(f.paste(legacy),false)
      assert.equal(f.paste(code+".23401 trailing"),false)
      assert.equal(f.outgoing.length,0)
      const text=code+".23401"
      assert.equal(f.paste(" "+text+"\n"),true)
      assert.equal(f.field.value,"")
      assert.equal(f.paste(text),true)
      f.enter()
      f.button.onClick()
      assert.equal(f.outgoing.length,1)
      assert.deepEqual(f.outgoing[0].message,{type:"ws.setSecret",secret:text})
      f.outgoing[0].done({ok:false,error:text})
      assert.ok(!JSON.stringify(f.feedback).includes(legacy))
      f.field.value=legacy
      f.enter(true)
      f.enter(false,true)
      assert.equal(f.outgoing.length,1)
      f.enter()
      assert.equal(f.outgoing.length,2)
      assert.equal(f.field.value,"")
      f.outgoing[1].done({ok:true})
      f.field.value=legacy
      f.button.onClick()
      assert.equal(f.outgoing.length,3)
      assert.equal(f.field.value,"")
      f.outgoing[2].done({ok:false})
      f.field.value="bad"
      f.button.onClick()
      assert.equal(f.outgoing.length,3)
      assert.equal(f.field.value,"")
      f.field.value=code
    } finally {f.restore()}
    assert.equal(f.field.value,"")
  })
}

test("Phase 3A: PairingCode maps structured failure reasons clearly without ever echoing secrets", () => {
  const f = fixture("settings", true)
  try {
    // Pasting a valid native code while already paired does not auto-submit, and its hint
    // SURVIVES the immediate default paste `onChange` event (`P2-11`).
    assert.equal(f.paste(code + ".23401"), false)
    f.field.value = code + ".23401"
    f.input.onChange({ currentTarget: f.field })
    assert.equal(f.outgoing.length, 0)
    const afterPaste = f.feedback.at(-1)
    assert.equal(afterPaste?.ok, true)
    assert.ok(String(afterPaste?.text).includes("验证并切换"))
    assert.ok(!JSON.stringify(f.feedback).includes(legacy))
    // Subsequent manual edit clears the hint cleanly.
    f.input.onChange({ currentTarget: f.field })
    assert.equal(f.feedback.at(-1), undefined)

    const reasons: Array<[PairingFailureReason, string]> = [
      ["unreachable", "配对新扩展"],
      ["handshake_rejected", "更换扩展"],
      ["storage_read_error", "读取扩展本地存储失败"],
      ["storage_error", "本地存储写入失败"],
      ["busy", "正在处理配对或重连"],
      ["invalid_code", "配对码不完整"],
    ]
    for (const [reason, expected] of reasons) {
      f.field.value = code + ".23401"
      f.button.onClick()
      const call = f.outgoing.at(-1)
      call.done({ ok: false, reason, error: code + ".23401" })
      const latest = f.feedback.at(-1)
      assert.equal(latest.ok, false)
      assert.ok(latest.text.includes(expected), `reason=${reason} text=${latest.text}`)
      assert.ok(!latest.text.includes(legacy), "must never echo secret")
    }
    assert.ok(pairingFailureMessage(undefined).includes("复制配对码"))
  } finally {
    f.restore()
  }
})

test("Phase 3A: WSClient.setSecret distinguishes unreachable, handshake_rejected, storage_error, and invalid_code", async () => {
  const prevWs = (globalThis as any).WebSocket
  const prevChrome = (globalThis as any).chrome
  class ProbeSocket {
    static CONNECTING = 0
    static OPEN = 1
    static CLOSING = 2
    static CLOSED = 3
    static last: ProbeSocket | null = null
    readyState = ProbeSocket.CONNECTING
    onopen: (() => void) | null = null
    onmessage: ((ev: { data: string }) => void) | null = null
    onclose: (() => void) | null = null
    onerror: (() => void) | null = null
    sent: string[] = []
    constructor(public url: string) { ProbeSocket.last = this }
    send(d: string) { this.sent.push(d) }
    close() {
      if (this.readyState === ProbeSocket.CLOSED) return
      this.readyState = ProbeSocket.CLOSED
      queueMicrotask(() => this.onclose?.())
    }
    open() {
      this.readyState = ProbeSocket.OPEN
      this.onopen?.()
    }
  }
  const runtime: { id: string; lastError?: { message: string } } = { id: "ext-test-id" }
  const previous = { wsSharedSecret: code + ".23402" }
  let writes = 0
  ;(globalThis as any).WebSocket = ProbeSocket
  ;(globalThis as any).chrome = {
    runtime,
    storage: {
      local: {
        get(_k: unknown, cb: (r: Record<string, string>) => void) { cb(previous) },
        set(kv: object, cb?: () => void) {
          writes++
          if (!runtime.lastError) Object.assign(previous, kv)
          cb?.()
        },
      },
    },
    alarms: { create() {}, clear() {} },
  }
  try {
    const client = new WSClient({ url: "ws://127.0.0.1:8787/ws", onMessage() {}, onStateChange() {} })
    // 1. invalid_code
    const r1 = await new Promise<[boolean, PairingFailureReason | undefined]>(resolve =>
      client.setSecret("not-a-valid-code", (ok, reason) => resolve([ok, reason])),
    )
    assert.deepEqual(r1, [false, "invalid_code"])

    // 2. unreachable (socket closes before open)
    const p2 = new Promise<[boolean, PairingFailureReason | undefined]>(resolve =>
      client.setSecret(code + ".23401", (ok, reason) => resolve([ok, reason])),
    )
    ProbeSocket.last!.onerror?.()
    assert.deepEqual(await p2, [false, "unreachable"])

    // 3. handshake_rejected (socket opens, then server closes after rejecting enrollment/HMAC)
    const p3 = new Promise<[boolean, PairingFailureReason | undefined]>(resolve =>
      client.setSecret(code + ".23401", (ok, reason) => resolve([ok, reason])),
    )
    ProbeSocket.last!.open()
    ProbeSocket.last!.close()
    assert.deepEqual(await p3, [false, "handshake_rejected"])
    assert.equal(writes, 0)
    assert.deepEqual(await client.pairingStatus(), { paired: true, desktop: "rust", port: 23402 })

    // 4. storage_error (legacy auth succeeds, then chrome.storage.local.set fails with runtime.lastError)
    const p4 = new Promise<[boolean, PairingFailureReason | undefined]>(resolve =>
      client.setSecret(legacy, (ok, reason) => resolve([ok, reason])),
    )
    const sock4 = ProbeSocket.last!
    sock4.open()
    sock4.onmessage?.({ data: JSON.stringify({ type: "auth.challenge", nonce: "cd".repeat(16) }) })
    for (let i = 0; i < 50 && sock4.sent.length === 0; i++) await new Promise(r => setTimeout(r, 0))
    runtime.lastError = { message: "QUOTA_BYTES" }
    sock4.onmessage?.({ data: JSON.stringify({ type: "auth.ok" }) })
    assert.deepEqual(await p4, [false, "storage_error"])
    delete runtime.lastError
    assert.equal(writes, 1)
    assert.deepEqual(await client.pairingStatus(), { paired: true, desktop: "rust", port: 23402 })
  } finally {
    ;(globalThis as any).WebSocket = prevWs
    ;(globalThis as any).chrome = prevChrome
  }
})

test("Phase 3A: Chrome extension tokens match DESIGN.md WCAG 2.2 AA palette while preserving brandRed", () => {
  assert.deepEqual(workspacePalette.bg, ["#ffffff", "#131418"])
  assert.deepEqual(workspacePalette.bgMuted, ["#f4f3ee", "#1a1c23"])
  assert.deepEqual(workspacePalette.bgElevated, ["#ffffff", "#222530"])
  assert.deepEqual(workspacePalette.text, ["#181920", "#f2f3f7"])
  assert.deepEqual(workspacePalette.textSecondary, ["#4e5160", "#a8acbd"])
  assert.deepEqual(workspacePalette.textMuted, ["#565968", "#9fa4b6"])
  assert.deepEqual(workspacePalette.accentText, ["#4338ca", "#8c95ff"])
  assert.deepEqual(workspacePalette.accentSoft, ["#eef0ff", "#282a45"])
  assert.deepEqual(workspacePalette.actionPrimary, ["#4f46e5", "#98a0ff"])
  assert.deepEqual(workspacePalette.actionInk, ["#ffffff", "#111226"])
  assert.deepEqual(workspacePalette.border, ["#e6e4dd", "#2b2e3a"])
  assert.deepEqual(workspacePalette.borderStrong, ["#8b8980", "#6b7085"])
  assert.deepEqual(workspacePalette.focusRing, ["#4f46e5", "#8c95ff"])
  assert.deepEqual(workspacePalette.success, ["#157347", "#4ade80"])
  assert.deepEqual(workspacePalette.warning, ["#9a5b00", "#fbbf24"])
  assert.deepEqual(workspacePalette.danger, ["#c81e3a", "#fb7185"])
  assert.equal(tokens.brandRed, "#d97757", "brandRed must stay pinned for calf-mark accessibility")
})
