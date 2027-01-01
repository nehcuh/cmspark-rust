// node host-chrome.mjs --installed [--steps <new temporary file>]
// Only the new test Chrome is driven. Pairing, grants and refusal are made by a
// person in the installed desktop app, running in its own disposable workspace.
import assert from "node:assert/strict"
import { createInterface } from "node:readline"
import { closeSync, openSync, readSync, readFileSync, realpathSync } from "node:fs"
import { dirname, resolve } from "node:path"
import { tmpdir } from "node:os"
import { setTimeout as delay } from "node:timers/promises"
import { freshChrome, pilot } from "./installed-chrome.mjs"
import { chromePipe, extensionId, wait } from "./installed-chrome-pipe.mjs"
import { inlineReview } from "./browser-inline-review.mjs"

// An exclusively created file also works when the test runner has no stdin.
// Keep the original descriptor, ignore unknown steps, never echo its contents.
async function* commands(chrome, phase) {
  const at = process.argv.indexOf("--steps")
  if (at < 0) {
    const input = createInterface({ input: process.stdin })
    chrome.once("exit", () => input.close())
    try { yield* input } finally { input.close() }
    return
  }
  const path = resolve(process.argv[at + 1] + (phase === "upgraded" ? ".new" : ""))
  assert.equal(realpathSync(dirname(path)), realpathSync(tmpdir()), "Use a new file directly under TEMP")
  const file = openSync(path, "wx+", 0o600)
  try {
    const bytes = Buffer.alloc(256)
    let pending = ""
    while (chrome.exitCode === null && !chrome.signalCode) {
      const n = readSync(file, bytes, 0, bytes.length, null)
      if (!n) { await delay(180); continue }
      const lines = (pending + bytes.toString("utf8", 0, n)).split("\n")
      pending = lines.pop()
      if (pending.length > 64) throw new Error("Expected one short step per line")
      yield* lines
    }
  } finally { closeSync(file) }
}

const field = 'input[type=password][data-testid="pairing-code-banner"]'
const control = id => '[data-testid="composer-cruise-' + id + '"]'
const element = selector => "document.querySelector(" + JSON.stringify(selector) + ")"
const pass = label => console.log("PASS", label)

async function testPanel({ chrome, extension, origin, outcomes, phase, marker }, pipe, fixture) {
  const { send, findTarget, attach, read, click, buttons } = pipe
  const base = "chrome-extension://" + extensionId(extension) + "/"
  const entry = JSON.parse(readFileSync(resolve(extension,"manifest.json"),"utf8")).background.service_worker
  // A returning Chrome profile can leave the extension worker asleep until
  // the popup or panel sends its first message. Check the exact build then.
  const page = await wait("synthetic page", () => findTarget(origin + "/"))
  const web = await attach(page.targetId)
  await wait("local HTTPS certificate and page", () => read(web, 'document.body?.innerText.includes("LOOPBACK_VISIBLE_TEXT")'))
  if (process.argv.includes("--visual")) await send("Target.detachFromTarget", { sessionId: web })
  const popup = await attach((await send("Target.createTarget", { url: base + "popup.html" })).targetId)
  await click(popup, "打开侧边栏")
  const target = await wait("actual side panel", () => findTarget(base + "sidepanel.html"))
  const panel = await attach(target.targetId)
  const worker = await wait("production MV3", () => findTarget(base + entry), 15000)
  assert.equal(worker.type, "service_worker")
  const dom = script => read(panel, script)
  const visible = selector => dom("!!" + element(selector) + "?.offsetWidth" +
    (selector === field ? " && !" + element(field) + "?.closest('details:not([open])')" : ""))
  const tap = selector => click(panel, selector, true)
  const menu = () => visible(control("menu"))
  const chip = () => dom(element(control("chip")) + '?.title || ""')
  const use = id => tap(control(id))
  const contains = label => dom("document.body.innerText.includes(" + JSON.stringify(label) + ")")
  const idle = async () => !await visible('button[title="停止本轮"]') &&
    !await dom('document.querySelector("textarea")?.placeholder?.includes("纠偏")')
  const chat = label => dom('document.querySelector(".cm-chat-content")?.innerText.includes(' + JSON.stringify(label) + ')')
  const openMenu = async () => { if (!await menu()) await use("chip") }
  const closeMenu = async () => { if (await menu()) await use("chip") }
  if (phase === "acp-qa" && !fixture)
    await wait("pairing prompt or saved QA binding", async () => await visible(field) || await buttons(panel, "重新连接") ||
      await visible('button.cm-chat-model[aria-label^="设置对话模型"]'), 30000)
  else if (!["upgraded", "intermediate", "reopened"].includes(phase))
    await wait("visible pairing field", () => visible(field), 15000)
  pass(phase + " popup opened the visible side panel in Chrome for Testing")
  if (fixture?.kimi && phase === "upgraded") {
    const { installedAcp } = await import("./installed-acp-manual.mjs")
    await wait("automatically paired production panel", async () =>
      !await visible(field) && await visible('button.cm-chat-model[aria-label^="设置对话模型"]'), 18000)
    assert.equal(await dom("navigator.serviceWorker.getRegistration().then(r => r?.active?.scriptURL)"), base + entry)
    pass("installed Kimi workspace resumed the original test pairing")
    return installedAcp({ pipe, panel, dom, tap, field, input: commands(chrome, "fresh"),
      show: () => send("Page.bringToFront", {}, web), desktop: fixture.desktop })
  }
  if (!fixture && process.argv[2] === "--installed" && process.argv.includes("--acp")) {
    const { installedAcp } = await import("./installed-acp-manual.mjs")
    return installedAcp({ pipe, panel, dom, tap, field, input: commands(chrome, phase) })
  }

  async function paste() {
    // No clipboard API, clipboard event listener, secret argument or simulated
    // system shortcut. Chrome handles its native Paste command in this field.
    await send("Target.activateTarget", { targetId: page.targetId })
    await tap(field)
    assert(await dom('!document.hidden && document.activeElement === ' + element(field) +
      ' && document.activeElement.matches("input:enabled")'), "visible pairing input must have focus")
    if (fixture) await fixture.paste(dom, field)
    else await send("Input.dispatchKeyEvent", { type: "rawKeyDown", commands: ["Paste"] }, panel)
    await wait("single Chrome paste to connect", async () => !await visible(field) && await visible("textarea"), 15000)
    pass((fixture ? "one synthetic Paste" : "one native Paste") + " paired the visible extension without entering an extension ID")
  }
  async function compose(prompt, retry = false) {
    await closeMenu()
    await send("Target.activateTarget", { targetId: page.targetId })
    await tap("textarea")
    const retained = retry && await dom('document.activeElement.matches("textarea") && document.activeElement.value === ' + JSON.stringify(prompt))
    if (!retained) {
      const editor = await dom('({focused:document.activeElement.matches("textarea"), empty:!document.querySelector("textarea")?.value, enabled:!document.querySelector("textarea")?.disabled})')
      assert(editor.empty, "unexpected draft in the composer")
      assert(editor.enabled && editor.focused, "composer did not receive focus")
      await send("Input.insertText", { text: prompt }, panel)
    } else pass("blocked prompt was retained in the composer")
    await delay(200)
    if (await buttons(panel, "开始第一则对话")) {
      await click(panel, "开始第一则对话")
      await wait("conversation created", async () => !await buttons(panel, "开始第一则对话"))
      await tap("textarea")
    }
    assert(await dom("document.activeElement.matches('textarea') && document.activeElement.value === " +
      JSON.stringify(prompt)), "draft survives conversation creation")
    for (const type of ["rawKeyDown", "keyUp"])
      await send("Input.dispatchKeyEvent", { type, key: "Enter", code: "Enter", windowsVirtualKeyCode: 13 }, panel)
  }
  async function ask(prompt, answer) {
    const index = outcomes.length
    await compose(prompt)
    await wait("new local model answer in conversation", async () =>
      outcomes.length > index && await chat(prompt) && await chat(answer) && await idle(), 18000)
    assert.deepEqual(outcomes.slice(index), [answer])
    pass(prompt + " → " + answer)
  }
  async function openDesktopThread() {
    await closeMenu()
    const history = ".cm-history-panel"
    if (!await visible(history)) await tap(".cm-thread-manager-trigger")
    const search = history + ' input[aria-label="搜索线程"]'
    await tap(search)
    if (await dom("!" + element(search) + ".value"))
      await send("Input.insertText", { text: "桌面接力验收" }, panel)
    await delay(700)
    const exact = history + ' .cm-thread-open[title*="桌面接力验收"]'
    const row = history + " .cm-thread-open"
    const selector = await wait("desktop conversation search result", async () =>
      await visible(exact) ? exact : await dom("document.querySelectorAll(" + JSON.stringify(row) + ").length===1") && row)
    await tap(selector)
    await wait("desktop question and answer in side panel", async () =>
      await chat("桌面接力验收") && await chat("桌面对话已建立"), 12000)
  }
  async function resume() {
    await openDesktopThread()
    await ask("继续桌面验收", "已从侧栏接续桌面对话")
  }
  async function approve(slot, label) {
    await openMenu()
    if (["full", "full_protocol"].includes(slot) &&
        await dom("!!" + element(control("more")) + '?.closest("details:not([open])")')) await use("more")
    await wait("visible cruise " + slot, () => visible(control("slot-" + slot)))
    await use("slot-" + slot)
    if (slot === "browser") {
      await use("sites-only")
      assert(await dom(element(control("arm-confirm")) + ".disabled"), "empty sites must stay blocked")
    }
    await use("all")
    assert(!await visible(control("sites")) && !await visible(control("phrase")))
    assert(await dom("!" + element(control("arm-confirm")) + ".disabled"))
    await use("arm-confirm")
    await wait("pending approval", async () => (await chip()).includes("等待桌面批准「" + label + "」"))
    console.log("WAIT desktop approve", label, "不限网站")
    fixture?.approve()
    await wait("desktop approval", async () => (await chip()).startsWith(label + " · 不限网站 · 剩余 300 次"), 93000)
    pass(label + " 不限网站，无需填写站点或短语")
    await closeMenu()
  }
  const readQuestion = "巡航测试，请读取当前网页并告诉我验收标记"
  async function toolsOff(textOnly) {
    const index = outcomes.length
    const prompt = textOnly ? "请总结当前网页，仅对话验收" : readQuestion
    const retained = () => dom(element("textarea") + ".value === " + JSON.stringify(prompt))
    assert((await chip()).includes("工具未开启"))
    await compose(prompt)
    await wait("explicit choice before sending", () => visible('[data-testid="page-confirm-each"]'))
    assert(await retained() && outcomes.length === index)
    if (textOnly) {
      await tap('[data-testid="page-text-only"]')
      const answer = "仅收到文字，未提供工具"
      await wait("text-only answer", async () => outcomes.length > index && await chat(answer), 18000)
      assert.deepEqual(outcomes.slice(index), [answer])
      assert((await chip()).includes("工具未开启"))
      pass("text-only sent once with no page or tools")
      return
    }
    await tap('[data-testid="page-confirm-each"]')
    await wait("pending per-operation confirmation", async () => (await chip()).includes("等待桌面批准"))
    if (process.argv.includes("--paths")) {
      await wait("recheck hint before changing tabs", () => contains("核对当前标签页"))
      const next = await send("Target.createTarget", { url: origin + "/second" })
      const second = await attach(next.targetId)
      await wait("second tab in foreground", () => read(second,
        '!document.hidden && document.body?.innerText.includes("SECOND_VISIBLE_TEXT")'))
      await send("Target.detachFromTarget", { sessionId: second })
      assert(await retained() && outcomes.length === index)
      pass("changed active tab during approval with original draft and no request")
    }
    console.log("WAIT desktop approve 每次确认")
    fixture?.approve()
    await wait("manual tools enabled", async () => (await chip()) === "每次确认", 93000)
    assert(await retained() && outcomes.length === index)
    pass("per-operation confirmation enabled, no cruise, question retained and unsent")
    if (process.argv.includes("--paths")) {
      await tap("textarea")
      assert(await retained())
      for (const type of ["rawKeyDown", "keyUp"])
        await send("Input.dispatchKeyEvent", { type, key: "Enter", code: "Enter", windowsVirtualKeyCode: 13 }, panel)
      console.log("WAIT recheck switched page before allowing tab lookup and text")
      const answer = "仅收到切换后验收页的正文"
      await wait("received only the new page", async () => await chat(answer) && await idle(), 125000)
      assert.deepEqual(outcomes.slice(index), [answer])
      pass("one explicit send, only the switched page body arrived")
    }
  }
  const readResult = "巡航已读取合成页：LOOPBACK_VISIBLE_TEXT"
  const visibleReads = () => dom('(document.querySelector(".cm-chat-content")?.innerText || "").split(' +
    JSON.stringify(readResult) + ').length - 1')
  let readIndex, previousReads
  async function readPage() {
    assert((await chip()).includes("不限网站 · 剩余 300 次"))
    const prior = await findTarget(base + "tabs/cockpit.html")
    readIndex = outcomes.length
    previousReads = await visibleReads()
    await compose(readQuestion, true)
    const { selector } = await inlineReview(dom, wait, "list_tabs")
    assert.equal(outcomes.length, readIndex, "no model request before lookup approval")
    const current = await findTarget(base + "tabs/cockpit.html")
    assert(!current || current.targetId === prior?.targetId, "tab lookup opened another cockpit")
    assert(await dom("chrome.windows.getCurrent().then(w=>w.focused)"), "tab lookup moved focus out of the daily window")
    await tap(selector)
    pass("allowed one tab lookup in the panel without opening the cockpit")
  }
  async function verifyRead() {
    assert(readIndex !== undefined)
    // Earlier manual reads may have the same answer. Wait for a new
    // response and a new visible copy, even if the quota updated first.
    await wait("automatic HTTPS page read", async () =>
      outcomes.length > readIndex && await idle() && await visibleReads() === previousReads + 1 &&
      (await chip()).includes("299 次"), 18000)
    assert.deepEqual(outcomes.slice(readIndex), [readResult])
    readIndex = undefined
    pass("verified this run's page marker in one model request, 300 → 299")
  }
  async function narrow() {
    await openMenu()
    await use("edit-scope")
    await use("sites-only")
    await use("sites")
    await send("Input.insertText", { text: origin + "/one?a=1 " + origin + "/two" }, panel)
    await wait("deduplicated site", () => dom(`Array.from(document.querySelectorAll('button[aria-label^="移除 https://"]'))
      .filter(b=>b.offsetWidth).map(b=>b.ariaLabel).join() === ${JSON.stringify("移除 " + origin)}`))
    await use("arm-confirm")
    await wait("immediate narrowing", async () => await contains("当前仅限 " + origin) && (await chip()).includes("299 次"))
    pass("scope narrowed to a single site with the previous budget")
  }
  async function requestWider(cancel) {
    await openMenu()
    assert(await contains("当前仅限 " + origin))
    await use("edit-scope")
    await use("all")
    await use("arm-confirm")
    await wait("pending wider scope", async () => (await chip()).includes("等待桌面"))
    if (cancel) await click(panel, "取消申请")
    else console.log("WAIT desktop reject 不限网站")
    await wait("existing grant after " + (cancel ? "cancel" : "refusal"), async () =>
      !(await chip()).includes("等待桌面") && (await chip()).includes("299 次") &&
      await contains("当前仅限 " + origin) && (cancel || await contains("未批准本次申请")), cancel ? 6000 : 93000)
    pass((cancel ? "cancel" : "refusal") + " preserved the selected origin and budget")
  }
  async function stop() {
    await openMenu()
    await tap('[data-testid="native-cruise-revoke"]')
    await wait("revocation and menu dismissal", async () => (await chip()).includes("每次确认") && !await menu())
    pass("revoked from composer")
  }
  const steps = new Map([
    ["paste", paste], ["ask", () => ask("侧栏首问验收", "真实侧栏应答")], ["continue", resume],
    ["text-only", () => toolsOff(true)], ["manual", () => toolsOff(false)],
    ["browser", () => approve("browser", "网页巡航")], ["read", readPage], ["verify-read", verifyRead],
    ["narrow", narrow], ["cancel", () => requestWider(true)], ["reject", () => requestWider(false)],
    ["full", () => approve("full", "交互巡航")], ["protocol", () => approve("full_protocol", "巡航+协议")],
    ["stop", stop], ["status", async () => console.log("STATE", {
      pairing: await visible(field), composer: await visible("textarea"), menu: await menu(),
      cruise: await chip(), modelResponses: outcomes.length,
      idle: await idle(), pageChoice: await visible('[data-testid="page-confirm-each"]'),
      draftRetained: await dom('!!document.querySelector("textarea")?.value'),
      guidance: await dom('["授权","标签标题","未开启","外发","已拒绝","请在桌面","未连接","当前页","不可用","未发送","重试","输入权"].filter(t=>document.body.innerText.includes(t))'),
    })],
  ])
  if (fixture && ["legacy", "intermediate", "upgraded", "reopened"].includes(phase)) {
    const { verifyUpgrade } = await import("./upgrade-panel.mjs")
    return verifyUpgrade({ phase, fixture, panel, pipe, base, entry, outcomes, dom, visible,
      field, tap, contains, compose, idle, chat, ask, paste, pass })
  } else if (fixture?.acp) {
    const { acpSteps } = await import("./host-acp-ui.mjs")
    for (const name of steps.keys()) if (!fixture.steps.includes(name)) steps.delete(name)
    acpSteps({ steps, pipe, base, panel, page, dom, visible, tap, pass, compose, idle, chrome,
      chat, outcomes, origin, marker, fixture, chip, toolsOff })
  } else if (fixture?.live || fixture?.gateway) {
    const { liveSteps } = await import("./host-browser-live.mjs")
    for (const name of steps.keys()) if (name !== "paste") steps.delete(name)
    liveSteps({ steps, pipe, base, panel, page, dom, visible, tap, pass, compose, idle, chrome,
      chat, outcomes, origin, marker, fixture, chip, toolsOff })
  } else if (phase === "fresh" && process.argv.includes("--browser-window")) {
    const { browserSteps } = await import("./installed-browser-window.mjs")
    for (const name of steps.keys()) {
      if (!["paste", "ask", "manual", "browser", "read", "verify-read", "stop", "status"].includes(name))
        steps.delete(name)
    }
    browserSteps({ steps, pipe, base, panel, page, dom, visible, tap, pass, compose, idle,
      chat, outcomes, origin, readQuestion })
  } else if (phase === "fresh" && pilot) {
    for (const name of steps.keys()) if (!["paste","status"].includes(name)) steps.delete(name)
    const resume = process.argv.includes("--resume-pilot") ? (await import("./pilot-resume.mjs")).resumeTrial : undefined
    pilot.pilotSteps({ steps, pipe, panel, page, dom, tap, visible, idle, compose, outcomes, pass, chip }, resume)
  } else if (phase === "fresh" && process.argv.includes("--turn-references")) {
    for (const name of steps.keys()) if (!["paste", "status"].includes(name)) steps.delete(name)
    const { referenceSteps } = await import("./installed-turn-references.mjs")
    referenceSteps({ steps, pipe, panel, page, dom, tap, visible, chat, idle, compose, outcomes, pass })
  } else if (phase === "fresh" && process.argv.includes("--history-only")) {
    for (const name of steps.keys()) if (!["paste", "ask", "status"].includes(name)) steps.delete(name)
    const { historySteps } = await import("./installed-history.mjs")
    historySteps({ steps, pipe, panel, dom, visible, tap, chat, outcomes, pass, page })
  } else if (phase === "fresh" && (process.argv.includes("--paths") || process.argv.includes("--share-only"))) {
    for (const name of steps.keys()) if (!["paste","ask","text-only","manual","status"].includes(name)) steps.delete(name)
    const focus = () => send("Target.activateTarget", { targetId: page.targetId })
    const pasteInto = async selector => {
      await tap(selector)
      assert(await dom("document.activeElement === " + element(selector)))
      await send("Input.dispatchKeyEvent", { type: "rawKeyDown", commands: ["Paste"] }, panel)
    }
    steps.set("share", async () => {
      await focus()
      if (!await visible("#tab-code")) await click(panel, "仅连接当前页")
      await pasteInto("#tab-code")
      await click(panel,"连接并核对当前页")
      await wait("review only the selected tab", async () => {
        const note = await dom('document.querySelector(\'[aria-label="仅连接当前页"] [role="status"]\')?.innerText')
        for (const message of ["连接已结束", "页面或标签已变化", "连接未通过验证", "当前页面暂时不能分享", "请粘贴本机独立版"]) {
          if (note?.includes(message)) {
            console.error("Single-page review stopped:", message)
            throw new Error("single-page review")
          }
        }
        return await contains(origin) && await contains("CMspark 本机验收页")
      })
      await delay(700)
      await click(panel,"仅分享一次正文")
      await wait("one snapshot", () => contains("已分享只读快照"))
      assert(await visible(field) && !await visible("textarea"))
      assert.equal(outcomes.length, 0)
      pass("shared one page without workspace or model access")
    })
    steps.set("unshare", async () => {
      await focus()
      await click(panel,"断开并撤销授权")
      await wait("dismissed", async () => !await visible('[aria-label="仅连接当前页"]'))
      assert(await visible(field) && !await visible("textarea"))
      assert.equal(outcomes.length, 0)
      pass("revoked, still unpaired")
    })
    steps.set("move", async () => {
      await focus()
      const details = 'details:has([data-testid="pairing-code-banner"])'
      await wait("old connection offline", () => visible(details))
      if (!await dom(element(details) + "?.open")) await tap(details + " > summary")
      await pasteInto(field)
      await click(panel, "验证并切换")
      await wait("connected to new port", async () => !await visible(field) && await visible("textarea"), 15000)
      await ask("侧栏首问验收","真实侧栏应答")
      pass("explicit switch and next conversation turn")
    })
    steps.set("draft", async () => {
      await focus()
      await tap("textarea")
      assert(await dom("document.activeElement.matches('textarea') && !document.activeElement.value"))
      await send("Input.insertText", {text:"侧栏离线草稿"},panel)
      await delay(700)
      pass("draft typed before disconnect")
    })
    steps.set("recover", async () => {
      await focus()
      await wait("resume original draft", async () => !await visible(field) &&
        await dom('document.querySelector("textarea")?.value==="侧栏离线草稿"'),25000)
      const index = outcomes.length
      await compose("侧栏离线草稿",true)
      await wait("one explicit send", async () => outcomes.length > index && await idle())
      assert.deepEqual(outcomes.slice(index), ["真实侧栏应答"])
      pass("reconnected with original draft and sent once")
    })
    if (process.argv.includes("--share-only")) {
      for (const name of steps.keys()) if (!["share", "unshare", "status"].includes(name)) steps.delete(name)
    }
  } else if (phase === "fresh" && process.argv.includes("--meeting-prep")) {
    const { meetingSteps } = await import("./installed-meeting-preparation.mjs")
    for (const name of steps.keys()) if (name !== "paste") steps.delete(name)
    meetingSteps(steps, { panel, pipe, base, outcomes })
  } else if (phase === "fresh" && process.argv.includes("--workspace")) {
    for (const name of steps.keys()) if (!["paste", "manual", "status"].includes(name)) steps.delete(name)
    let start
    steps.set("before-windows", async () => {
      assert(!remaining.has("manual") && start === undefined)
      start = outcomes.length
      console.log("WAIT send 请总结当前网页 in both windows, deny Mini, allow main")
    })
    steps.set("check-windows", async () => {
      assert(start !== undefined)
      assert.deepEqual(outcomes.slice(start), ["已读取验收页"])
      pass("one approved page read and no model call from the refused window")
      start = outcomes.length
    })
    steps.set("check-ime", async () => {
      assert(!remaining.has("check-windows"))
      assert.deepEqual(outcomes.slice(start), ["中文已上屏", "中文已上屏"])
      start = outcomes.length
      pass("exactly one committed Chinese message from each window")
    })
    steps.set("check-trials", async () => {
      assert(!remaining.has("check-ime"))
      const observed = outcomes.slice(start)
      assert.deepEqual(observed.slice(0, 2).sort(), ["已收到松柏材料", "已收到白桦材料"].sort())
      const results = observed.slice(2).map(label => JSON.parse(label))
      assert.deepEqual(results.map(r => r.items.map(i => i.quote)), [
        ["白桦演练73"], ["白桦演练73"], ["白桦演练73"], ["白桦演练73"], ["松柏计划42"],
      ])
      start = outcomes.length
      pass("comparison used only holdout B, scheduled trial used only selected A")
    })
    steps.set("check-reopen", async () => {
      assert(!remaining.has("check-trials"))
      assert.deepEqual(outcomes.slice(start), ["中断前的半条回复"])
      pass("no replay after reopening the same installation")
    })
  } else if (phase === "fresh" && process.argv.some(a => ["--materials","--fleet","--progress-only","--visual","--sequential"].includes(a))) {
    for (const name of steps.keys()) if (!["paste", "ask", "manual", "status"].includes(name)) steps.delete(name)
    steps.set("manual", async () => {
      await toolsOff(false)
      // Clear only the unsent fixture prompt before starting the materials task.
      await tap("textarea")
      assert(await dom('document.activeElement.matches("textarea") && document.activeElement.value === ' +
        JSON.stringify(readQuestion)))
      await send("Input.dispatchKeyEvent", { type: "rawKeyDown", commands: ["SelectAll"] }, panel)
      for (const type of ["rawKeyDown", "keyUp"])
        await send("Input.dispatchKeyEvent", { type, key: "Backspace", code: "Backspace", windowsVirtualKeyCode: 8 }, panel)
      await wait("discard only the fixture draft", () => dom(element("textarea") + '.value === ""'))
    })
    if (process.argv.includes("--sequential")) {
      const { sequentialSteps } = await import("./installed-sequential.mjs")
      if (!process.argv.includes("--baseline")) {
        const { addMaterialSteps } = await import("./installed-materials.mjs")
        addMaterialSteps(steps, { panel, pipe, dom, tap, visible, contains, compose, outcomes, idle })
      }
      sequentialSteps(steps, { panel, pipe, dom, tap, visible, contains, compose, outcomes, idle, chat, page })
    } else {
      const { addMaterialSteps } = await import("./installed-materials.mjs")
      addMaterialSteps(steps, { panel, pipe, dom, tap, visible, contains, compose, outcomes, idle })
    }
    if (process.argv.includes("--visual")) {
      const { addVisualSteps } = await import("./installed-visual-review.mjs")
      addVisualSteps(steps, { panel, pipe, dom, tap, visible, contains, compose, outcomes })
    }
    if (process.argv.some(a => ["--fleet","--progress-only"].includes(a))) {
      const { addFleetSteps } = await import("./installed-fleet.mjs")
      addFleetSteps(steps, { panel, pipe, dom, tap, visible, contains, compose, outcomes })
    }
  } else if (phase !== "fresh") {
    const allowed = phase === "legacy" ? ["paste","ask","continue","offline","rejoin"] : ["rejoin","retry","text-only"]
    steps.set("offline", async () => {
      await wait("desktop stopped", async () => await visible(field) || await buttons(panel, "重新连接") ||
        await visible('details:has([data-testid="pairing-code-banner"])'), 20000)
      pass("original desktop disconnected")
    })
    steps.set("rejoin", async () => {
      assert(!remaining.has("offline"), "verify the old host stopped first")
      await wait("resume with saved binding", async () =>
        !await visible(field) && !await contains("已保存配对。") && await visible("textarea"), 55000)
      await openDesktopThread()
      pass(phase + " connected to replacement desktop without another paste")
      assert.equal(outcomes.length, 3, "upgrade must not silently resend any message")
      if (phase === "upgraded") {
        assert((await chip()).includes("工具未开启"))
        await compose("继续桌面验收")
        await wait("explain legacy history before any model request", () => contains("旧版记录未标明来源"))
        await wait("restore rejected draft", () => dom(element("textarea") + '.value==="继续桌面验收"'))
        assert.equal(outcomes.length, 3)
        pass("blocked before send and kept question, no model request or inherited tools")
      }
    })
    steps.set("retry", async () => {
      assert(!remaining.has("rejoin"))
      assert.equal(outcomes.length, 3)
      assert(await dom(element("textarea") + '.value==="继续桌面验收"'))
      const copies = () => dom('(document.querySelector(".cm-chat-content")?.innerText||"").split("已从侧栏接续桌面对话").length-1')
      const previous = await copies()
      await compose("继续桌面验收", true)
      await wait("explicit retry with original context", async () =>
        outcomes.length === 4 && await copies() > previous && await idle(), 16000)
      assert.equal(outcomes.at(-1), "已从侧栏接续桌面对话")
      pass("manual retry once, original history verified by receiving model")
    })
    for (const step of steps.keys()) if (step !== "status" && !allowed.includes(step)) steps.delete(step)
  }
  const remaining = new Set([...steps.keys()].filter(name => name !== "status"))
  console.log("WAIT", phase, "STEPS", ...steps.keys(), "quit")
  for await (const line of fixture?.steps ?? commands(chrome, phase)) {
    const step = line.trim()
    if (step === "quit") {
      if (remaining.size || process.exitCode) {
        console.error("INCOMPLETE installed flow; missing successful steps:", ...remaining)
        process.exitCode = 1
      } else pass((fixture ? "test host" : "installed " + phase) + " flow completed")
      return
    }
    if (!steps.has(step)) { console.log("WAIT known step only"); continue }
    try {
      if (step === "paste" && !remaining.has("paste")) throw new Error("already paired")
      await steps.get(step)()
      remaining.delete(step)
    }
    catch (error) {
      process.exitCode = 1
      if (fixture) throw error
      console.error("FAIL", step, error.message.startsWith("timeout ") ? error.message : "step assertion failed",
        error.stack?.match(/installed-[\w-]+\.mjs:\d+/)?.[0])
    }
    console.log("WAIT next step")
  }
  throw new Error("Installed check interrupted before quit")
}

export async function runInstalled() {
  const upgrade = process.argv.indexOf("--upgrade-from")
  if (upgrade >= 0 && !process.argv[upgrade + 1]) throw new Error("Missing prior extension directory")
  await freshChrome(async context => {
    const pipe = chromePipe(context.chrome)
    try { await testPanel(context, pipe) }
    finally {
      if (context.chrome.exitCode === null && !context.chrome.signalCode)
        await pipe.send("Browser.close").catch(() => context.chrome.kill())
    }
  }, upgrade >= 0 ? process.argv[upgrade + 1] : undefined)
}

// GPUI test host with a private clipboard and workspace. Live requests require
// --remote-browser or an explicit --local-steps / --local-handoff gateway.
export async function runWindowFixture(executable) {
  const upgrade = process.argv.indexOf("--upgrade-from")
  if (process.env.CMSPARK_TEST_UPGRADE_KIMI === "1") {
    const { checkInstalledAcp } = await import("./installed-acp-manual.mjs")
    checkInstalledAcp()
  } else if (upgrade >= 0 && (upgrade !== 4 || !process.argv[upgrade + 1] ||
      !(process.argv.length === 6 || (process.argv.length === 7 && process.argv[6] === "--windows-focus"))))
    throw new Error("Use host-chrome.mjs <test-host> --browser-window --upgrade-from <previous build> [--windows-focus]")
  const { withBrowserHost } = await import("./host-window-fixture.mjs")
  await freshChrome(async (context, fixture) => {
    const pipe = chromePipe(context.chrome)
    try {
      await testPanel(context, pipe, fixture)
    } finally {
      await pipe.send("Browser.close").catch(() => context.chrome.kill())
    }
  }, upgrade >= 0 ? process.argv[upgrade + 1] : undefined,
    (model, start, gateway) => withBrowserHost(executable, model, start, gateway))
}
