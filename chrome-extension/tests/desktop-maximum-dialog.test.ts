import test from "node:test"
import assert from "node:assert/strict"
import { readFileSync } from "node:fs"
import { resolve } from "node:path"
import React from "react"
import { DesktopMaximumDialog } from "../src/sidepanel/components/DesktopMaximumDialog"
import { AUTOPILOT_ARM_PHRASE } from "../src/sidepanel/components/autopilot-tier"
import * as storeModule from "../src/sidepanel/store/agentStore"

const react = React as any
const store = storeModule as any

type Offer = {
  scope?: "launch_only"
  launch_blockers?: string[]
  review_id: string
  apps: { token: string; name: string }[]
  receiver: { model: string; endpoint: string } | null
}

const VALID_OFFER: Offer = {
  review_id: "review-1",
  apps: [{ token: "mac.app.editor", name: "Editor" }],
  receiver: { model: "vision-model", endpoint: "https://example.test/v1" },
}

type DialogOptions = {
  native?: boolean
  offer?: Offer
  phrase?: string
  images?: boolean
  pending?: boolean
  error?: string
  unattendedArmed?: boolean
  desktopMaximumExpiresAt?: number | null
}

function findElements(node: any, predicate: (element: any) => boolean, found: any[] = []): any[] {
  if (Array.isArray(node)) {
    for (const child of node) findElements(child, predicate, found)
    return found
  }
  if (!React.isValidElement(node)) return found
  if (predicate(node)) found.push(node)
  findElements((node.props as any).children, predicate, found)
  return found
}

function textContent(node: any): string {
  if (Array.isArray(node)) return node.map(textContent).join("")
  if (typeof node === "string" || typeof node === "number") return String(node)
  if (!React.isValidElement(node)) return ""
  return textContent((node.props as any).children)
}

/** Render the real component function with deterministic hook state (no DOM needed). */
function renderDialog(options: DialogOptions = {}) {
  const values = [
    Object.prototype.hasOwnProperty.call(options, "offer") ? options.offer : VALID_OFFER,
    options.images ?? false,
    options.phrase ?? AUTOPILOT_ARM_PHRASE,
    options.pending ?? false,
    options.error ?? "",
  ]
  const writes: { stateIndex: number; value: unknown }[] = []
  const effects: Array<() => any> = []
  const originalUseState = react.useState
  const originalRef = react.useRef
  react.useRef = (current: unknown) => ({ current })
  const originalUseEffect = react.useEffect
  const originalUseAgentStore = store.useAgentStore
  let stateIndex = 0
  react.useState = (initial: unknown) => {
    const currentIndex = stateIndex++
    const value = currentIndex < values.length ? values[currentIndex] : initial
    return [value, (next: unknown) => {
      writes.push({
        stateIndex: currentIndex,
        value: typeof next === "function" ? next(value) : next,
      })
    }]
  }
  react.useEffect = (effect: () => any) => { effects.push(effect) }
  store.useAgentStore = () => ({
    state: {
      ...store.initialState,
      config: options.native ? {native_approval_policy:"manual_with_app_launch"} : store.initialState.config,
      desktopMaximumExpiresAt: options.desktopMaximumExpiresAt ?? null,
      unattended: options.unattendedArmed == null ? store.initialState.unattended : {
        armed: options.unattendedArmed,
        armedAt: null,
        expiresAt: null,
        includeProtocol: false,
      },
    },
    dispatch: () => { throw new Error("dialog render must not dispatch") },
  })
  try {
    const tree = DesktopMaximumDialog({ onClose: () => {} })
    const button = (label: string) => findElements(tree, element =>
      element.type === "button" && element.props.children === label)[0]
    const confirm = () => button("确认授权")
    const phraseInput = () => findElements(tree, element =>
      element.type === "input" && element.props.autoComplete === "off")[0]
    return { tree, button, confirm, phraseInput, writes, effects, text: () => textContent(tree) }
  } finally {
    react.useState = originalUseState
    react.useRef = originalRef
    react.useEffect = originalUseEffect
    store.useAgentStore = originalUseAgentStore
  }
}

async function clickAndCaptureRequest(dialog: ReturnType<typeof renderDialog>, label = "确认授权") {
  const previousChrome = (globalThis as any).chrome
  const messages: any[] = []
  ;(globalThis as any).chrome = {
    runtime: {
      sendMessage: async (message: unknown) => {
        messages.push(message)
        return { ok: true }
      },
    },
  }
  try {
    await dialog.button(label).props.onClick()
  } finally {
    if (previousChrome === undefined) delete (globalThis as any).chrome
    else (globalThis as any).chrome = previousChrome
  }
  return messages
}

test("screenshot regression: a correct phrase still waits for eligible apps and explains actionable app prerequisites", () => {
  const dialog = renderDialog({ offer: { ...VALID_OFFER, apps: [] } })
  assert.equal(dialog.confirm().props.disabled, true, "an empty app scope must stay fail-closed")
  assert.match(dialog.text(), /暂时不能确认授权/)
  assert.match(dialog.text(), /没有符合条件的应用/)
  assert.match(dialog.text(), /全局 App/)
  assert.match(dialog.text(), /坐标操作/)
  assert.match(dialog.text(), /启用/)
  assert.match(dialog.text(), /允许坐标操作/)
  assert.match(dialog.text(), /重新打开此弹窗/)
  assert.match(dialog.confirm().props.title, /没有符合条件的应用/)
})

test("the real disabled gate opens for a matching phrase only after an app scope is available", () => {
  assert.equal(renderDialog().confirm().props.disabled, false)
  assert.equal(renderDialog({ offer: { ...VALID_OFFER, apps: [] } }).confirm().props.disabled, true)
  assert.equal(renderDialog({ phrase: "我了解风" }).confirm().props.disabled, true)
  assert.equal(renderDialog({ phrase: `${AUTOPILOT_ARM_PHRASE}\u200b` }).confirm().props.disabled, true,
    "invisible non-whitespace characters must not weaken the exact confirmation phrase")
  assert.equal(renderDialog({ pending: true }).confirm().props.disabled, true)
})

test("an armed unattended grant blocks arm with a specific reason even when the phrase is correct", async () => {
  const dialog = renderDialog({ unattendedArmed: true })
  assert.equal(dialog.confirm().props.disabled, true)
  assert.equal(dialog.confirm().props["aria-describedby"], "desktop-maximum-arm-reason")
  assert.match(dialog.text(), /无人值守已武装/)
  assert.match(dialog.text(), /解除无人值守/)
  assert.match(dialog.confirm().props.title, /不能同时开启桌面最大权限/)
  assert.deepEqual(await clickAndCaptureRequest(dialog), [], "the blocked submit path must not send an arm request")
  const emptyScope = renderDialog({ offer: { ...VALID_OFFER, apps: [] }, unattendedArmed: true })
  assert.equal(findElements(emptyScope.tree, element => element.props.id === "desktop-maximum-arm-reason").length, 1)
  assert.doesNotMatch(emptyScope.text(), /没有符合条件的应用/)
  assert.equal(renderDialog({ unattendedArmed: false }).confirm().props.disabled, false)
})

test("a live desktop maximum grant uses the revoke path and remains revocable while unattended is armed", async () => {
  const dialog = renderDialog({ desktopMaximumExpiresAt: Date.now() + 60_000, unattendedArmed: true })
  assert.equal(dialog.confirm(), undefined)
  assert.equal(dialog.button("解除桌面最大权限").props.disabled, false)
  assert.match(dialog.text(), /已授权至/)
  const messages = await clickAndCaptureRequest(dialog, "解除桌面最大权限")
  assert.deepEqual(messages, [{ type: "computer.maximum.revoke" }])
})

test("surrounding whitespace normalization agrees between the button and the arm request", async () => {
  const phrase = `\u3000 ${AUTOPILOT_ARM_PHRASE}\r\n`
  const dialog = renderDialog({ phrase })
  assert.equal(dialog.confirm().props.disabled, false)
  const messages = await clickAndCaptureRequest(dialog)
  assert.equal(messages.length, 1)
  assert.equal(messages[0].type, "computer.maximum.arm")
  assert.equal(messages[0].confirmation_phrase, AUTOPILOT_ARM_PHRASE)
  assert.equal(messages[0].review_id, VALID_OFFER.review_id)
})

test("controlled input updates during composition and synchronizes the final composition value", () => {
  const dialog = renderDialog({ phrase: "" })
  dialog.phraseInput().props.onChange({
    target: { value: "我了解" },
    nativeEvent: { isComposing: true },
  })
  assert.deepEqual(dialog.writes.at(-1), { stateIndex: 2, value: "我了解" })
  assert.equal(typeof dialog.phraseInput().props.onCompositionEnd, "function")
  dialog.phraseInput().props.onCompositionEnd({
    currentTarget: { value: ` ${AUTOPILOT_ARM_PHRASE}` },
  })
  assert.deepEqual(dialog.writes.at(-1), { stateIndex: 2, value: ` ${AUTOPILOT_ARM_PHRASE}` })
})

test("window images are optional, but enabling them without a receiver blocks with a specific reason", () => {
  const withoutImages = renderDialog({ offer: { ...VALID_OFFER, receiver: null }, images: false })
  assert.equal(withoutImages.confirm().props.disabled, false)
  const withImages = renderDialog({ images: true })
  assert.equal(withImages.confirm().props.disabled, false)
  const missingReceiver = renderDialog({ offer: { ...VALID_OFFER, receiver: null }, images: true })
  assert.equal(missingReceiver.confirm().props.disabled, true)
  assert.match(missingReceiver.text(), /窗口图/)
  assert.match(missingReceiver.text(), /接收/)
  assert.match(missingReceiver.confirm().props.title, /窗口图/)
})

test("a backend rejection keeps its reason and explains how to refresh an expired or stale review", async () => {
  const dialog = renderDialog()
  const listeners = new Set<(message: any, sender: any) => void>()
  const messages: any[] = []
  const previousChrome = (globalThis as any).chrome
  ;(globalThis as any).chrome = {
    runtime: {
      id: "extension-id",
      onMessage: {
        addListener: (listener: any) => listeners.add(listener),
        removeListener: (listener: any) => listeners.delete(listener),
      },
      sendMessage: async (message: unknown) => {
        messages.push(message)
        return { ok: true }
      },
    },
  }
  let cleanup: any
  try {
    const cleanups = dialog.effects.map(effect => effect())
    cleanup = () => cleanups.forEach(dispose => dispose?.())
    assert.equal(listeners.size, 1)
    assert.deepEqual(messages, [{ type: "computer.maximum.get" }, { type: "computer.maximum.review" }])
    const reason = "授权未生效，请重新查看并确认范围。"
    for (const listener of listeners) {
      listener({ type: "computer.maximum.error", error: reason }, { id: "extension-id" })
    }
    const error = dialog.writes.filter(write => write.stateIndex === 4).at(-1)?.value
    assert.match(String(error), new RegExp(`^${reason}`))
    assert.match(String(error), /关闭并重新打开弹窗/)
    assert.match(String(error), /刷新授权状态和范围/)
  } finally {
    if (typeof cleanup === "function") cleanup()
    await Promise.resolve()
    if (previousChrome === undefined) delete (globalThis as any).chrome
    else (globalThis as any).chrome = previousChrome
  }
})

test("opening Settings refreshes both process grants before the desktop maximum entry is used", () => {
  const source = readFileSync(resolve(process.cwd(), "src/sidepanel/components/SettingsSlideout.tsx"), "utf8")
  const start = source.indexOf("if (!state.settingsOpen) return")
  const end = source.indexOf("}, [state.settingsOpen])", start)
  assert.ok(start >= 0 && end > start, "the Settings-open hydration effect must exist")
  const effect = source.slice(start, end)
  assert.match(effect, /type: "security\.unattended\.status"/)
  assert.match(effect, /type: "computer\.maximum\.get"/)
})

test("native approval only describes launching the selected programs", () => {
  const limited = renderDialog({offer:{...VALID_OFFER, receiver:null, scope:"launch_only"}})
  assert.match(limited.text(),/无参数启动/)
  assert.doesNotMatch(limited.text(),/自动启动、查看、点击和键入|文字识别|接收模型/)
  assert.equal(limited.button("提交桌面确认").props.disabled,false)
  const empty = renderDialog({offer:{...VALID_OFFER, apps:[],receiver:null,scope:"launch_only"}})
  assert.match(empty.text(),/设置 → 浏览器扩展/)
  assert.match(empty.text(),/启用逐次确认/)
  assert.ok(empty.button("重新检查"))
  assert.equal(empty.button("提交桌面确认"), undefined)
  assert.equal(empty.phraseInput(), undefined)
})

test("native launch requires every desktop prerequisite before exposing a phrase or submit", async () => {
  const hints: Record<string, RegExp> = {
    local_model_required: /保存.*本机模型/,
    tools_disabled: /启用逐次确认/,
    no_apps: /选择至少一个应用/,
    apps_ineligible: /允许模型申请启动/,
    busy: /待确认的请求/,
  }
  for (const [blocker, hint] of Object.entries(hints)) {
    const dialog = renderDialog({ native:true, offer: { ...VALID_OFFER, scope:"launch_only", launch_blockers:[blocker] } })
    assert.match(dialog.text(), hint)
    assert.doesNotMatch(dialog.text(), /每次确认.*自动|全局 App|允许坐标操作|桌面最大权限/)
    assert.equal(dialog.phraseInput(), undefined)
    assert.equal(dialog.button("提交桌面确认"), undefined)
    assert.deepEqual(await clickAndCaptureRequest(dialog,"重新检查"), [])
    assert.ok(dialog.writes.some(w => w.stateIndex === 0 && w.value === undefined))
    assert.ok(dialog.writes.some(w => w.stateIndex === 2 && w.value === ""))
  }
  const notScoped = renderDialog({native:true})
  assert.equal(notScoped.button("提交桌面确认"),undefined)
})

test("native launch offers never send image permission or accept an incomplete phrase", async () => {
  const offer:Offer = {...VALID_OFFER, scope:"launch_only",launch_blockers:[]}
  const bad = renderDialog({native:true,offer,phrase:"我知道风险"})
  assert.equal(bad.button("提交桌面确认").props.disabled, true)
  assert.deepEqual(await clickAndCaptureRequest(bad,"提交桌面确认"),[])
  const ready = renderDialog({native:true, offer, images:true,phrase:"  我了解风险 "})
  assert.equal(ready.button("提交桌面确认").props.disabled,false)
  assert.equal(findElements(ready.tree,node => node.type === "input" && node.props.type === "checkbox").length,0)
  assert.deepEqual(await clickAndCaptureRequest(ready,"提交桌面确认"),[
    {type:"computer.maximum.arm", review_id:offer.review_id, images:false, confirmation_phrase:"我了解风险"}
  ])
  assert.deepEqual(await clickAndCaptureRequest(ready,"提交桌面确认"),[])
})

test("a native catalog change discards the review and phrase without granting access", async () => {
  const dialog = renderDialog({native:true, offer:{...VALID_OFFER,scope:"launch_only",receiver:null}})
  const old = (globalThis as any).chrome
  const sent: any[] = []
  let receive: any, cleanup: any
  try {
    ;(globalThis as any).chrome={runtime:{
      id:"test-panel",
      onMessage:{ addListener:(f:any)=>{receive=f},removeListener:()=>{receive=undefined} },
      sendMessage:async (m:unknown)=>{sent.push(m);return {ok:true}}
    }}
    cleanup=dialog.effects[0]()
    dialog.writes.length=0
    receive({type:"apps.updated",scope:"launch_only"},{id:"other"})
    receive({type:"native.approval.pending",scope:"application_catalog"},{id:"test-panel"})
    assert.deepEqual(dialog.writes,[])
    receive({type:"apps.updated",scope:"launch_only"},{id:"test-panel"})
    assert.ok(dialog.writes.some(w=>w.stateIndex===0 && w.value===undefined))
    assert.ok(dialog.writes.some(w=>w.stateIndex===2 && w.value===""))
    assert.ok(dialog.writes.some(w=>w.stateIndex===6 && w.value===1))
    assert.deepEqual(sent,[{type:"computer.maximum.get"},{type:"computer.maximum.review"}])
  }finally{
    cleanup?.()
    if(old===undefined) delete (globalThis as any).chrome
    else (globalThis as any).chrome=old
  }
})
