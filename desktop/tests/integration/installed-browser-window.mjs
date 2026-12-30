// --installed --browser-window only. Use an explicit public-looking HTTPS URL
// in the normal composer. The private proxy maps only that host to loopback.
import assert from "node:assert/strict"
import { connect } from "node:net"
import { setTimeout as delay } from "node:timers/promises"
import { wait } from "./installed-chrome-pipe.mjs"
import { inlineReview } from "./browser-inline-review.mjs"
import { typeInOriginalTab } from "./browser-foreground.mjs"

const destination = new URL("https://example.com/cm-window")
const question = "打开 " + destination.href + "，点击 Apply，然后读取结果"
const answer = "已在独立任务窗口读回本次操作结果"
const receipts = []
let opens = 0

export function tunnel(req, socket, head, port) {
  if (req.url !== destination.host + ":443") return socket.destroy()
  const upstream = connect(port, "127.0.0.1", () => {
    socket.write("HTTP/1.1 200 Connection Established\r\n\r\n")
    if (head.length) upstream.write(head)
    socket.pipe(upstream).pipe(socket)
  })
  upstream.on("error", () => socket.destroy())
  socket.on("error", () => upstream.destroy())
  socket.on("close", () => upstream.destroy())
}

export function serve(req, res) {
  if (req.headers.host !== destination.host) return false
  if (req.url === destination.pathname && req.method === "GET") {
    opens++
    res.writeHead(200, { "Content-Type": "text/html;charset=utf-8", "Cache-Control": "no-store",
      "Content-Security-Policy": "default-src 'none'; script-src 'unsafe-inline'; connect-src 'self'" })
    res.end(`<!doctype html><meta charset="utf-8"><title>本机任务验收</title>
      <button type="button" onclick="fetch('/receipt',{method:'POST'}).then(r=>r.text()).then(text=>{
        const main=document.createElement('main'); main.textContent=text; document.body.append(main)
      })">Apply</button>`)
  } else if (req.url === "/receipt" && req.method === "POST") {
    receipts.push("APPLIED_" + crypto.randomUUID())
    res.writeHead(200, { "Content-Type": "text/plain", "Cache-Control": "no-store" }).end(receipts.at(-1))
  } else res.writeHead(404).end()
  return true
}

// Only the current turn's actual tool receipt can prove the click worked.
export function reply(request, prompt, last) {
  if (!prompt.includes(question)) return
  const messages = request.messages
  const guide = messages[0].content
  const tabId = Number(guide.match(/标签编号 (\d+)/)?.[1])
  assert(tabId > 0 && guide.includes("仅使用该任务窗口"))
  const results = messages.slice(last + 1).filter(m => m.role === "tool").map(m => JSON.parse(m.content))
  assert(results.every(r => r.success))
  const tool = (name, args = {}) => {
    assert(request.tools?.some(t => t.function.name === name))
    return { content: null, tool_calls: [{ id: "window-" + results.length, type: "function",
      function: { name, arguments: JSON.stringify({ tabId, ...args }) } }] }
  }
  const data = results.at(-1)?.data
  switch (results.length) {
    case 0: return tool("get_interactive_snapshot")
    case 1: {
      const button = data.rows.find(r => r.label === "Apply")
      assert(button?.can_click && !button.ambiguous && data.snapshot_id)
      return tool("click", { snapshot_id: data.snapshot_id, element_id: button.id })
    }
    case 2: return tool("wait_for", { selector: "main" })
    case 3: return tool("get_page_text")
    case 4:
      assert(data.tab_id === tabId && receipts.length && data.text.includes(receipts.at(-1)))
      return { content: answer }
    default: throw Error("unexpected extra task-window call")
  }
}

async function reviewClick({ base, pipe, panel }, tabId) {
  const { click, read, findTarget, attach, send } = pipe
  await click(panel, "前往确认台")
  const popup = await wait("explicit cockpit", () => findTarget(base + "tabs/cockpit.html"))
  const cockpit = await attach(popup.targetId)
  const code = await wait("click review", () => read(cockpit, `(() => {
    const section = document.querySelector('input[maxlength="6"]')?.closest("section")
    const preview = section?.querySelector("pre")?.innerText
    if (!section?.innerText.includes("确认抬升 · click") || !preview?.includes("Apply") ||
        !preview.includes("#${tabId}") || !preview.includes("${destination.origin}")) return
    return section.innerText.match(/不可粘贴）：([A-F0-9]{6})/)?.[1]
  })()`))
  await click(cockpit, 'input[maxlength="6"]', true)
  for (const key of code) {
    await send("Input.dispatchKeyEvent", { type: "keyDown", key, text: key }, cockpit)
    await send("Input.dispatchKeyEvent", { type: "keyUp", key }, cockpit)
  }
  await click(cockpit, "允许")
  return { id: popup.targetId, session: cockpit }
}

export function browserSteps(ctx) {
  const { compose, steps, pipe, base, panel, page, dom, idle, chat, outcomes,
    visible, tap, pass, origin, readQuestion } = ctx
  const { send, findTarget, read, attach } = pipe
  const cockpit = () => findTarget(base + "tabs/cockpit.html")
  const confirmInBothViews = async (popup, tool, scope, useCockpit) => {
    const card = await inlineReview(dom, wait, tool)
    for (const value of scope) assert(card.preview.includes(value))
    const open = await cockpit()
    if (open) {
      assert.equal(open.targetId, popup.id, "automatic second confirmation popup")
      const mirrored = await inlineReview(expr => read(popup.session, expr), wait, tool)
      assert.equal(mirrored.preview, card.preview, "approval views must agree")
    }
    if (open && useCockpit) await pipe.click(popup.session, card.selector, true)
    else {
      await send("Target.activateTarget", { targetId: page.targetId })
      await tap(card.selector)
    }
    await wait("one decision clears both " + tool + " cards", async () => {
      if (await visible(card.selector)) return false
      const now = await cockpit()
      if (!now) return true
      assert.equal(now.targetId, popup.id)
      return read(popup.session, "!document.querySelector(" + JSON.stringify(card.selector) + ")")
        .catch(() => false)
    })
    pass(tool + (open ? " mirrored in the same cockpit and panel, cleared once" : " reviewed in the panel without reopening the cockpit"))
  }
  const current = () => dom("chrome.tabs.query({active:true,currentWindow:true}).then(t=>[t[0]?.id,t[0]?.windowId,t[0]?.url])")
  const approve = async (tool, expected = [], action = "allow") => {
    const { preview, selector } = await inlineReview(dom, wait, tool, action)
    for (const value of expected) assert(preview.includes(value), "review missing target for " + tool)
    assert(!await cockpit(), "unrequested cockpit for " + tool)
    await tap(selector)
  }
  const card = '[data-testid="browser-inline-review"]'
  const chooser = '[data-testid="browser-window"]'
  const choice = () => dom('document.querySelector(\'[data-testid="browser-window"]\')?.checked')
  const manual = async stop => {
    const index = outcomes.length
    await compose(readQuestion, true)
    const before = await current()
    assert(before[0] > 0 && before[2] === origin + "/")
    await approve("list_tabs", [], stop ? "stop" : "allow")
    const response = "巡航已读取合成页：LOOPBACK_VISIBLE_TEXT"
    if (!stop) {
      await approve("get_page_text", [origin, "#" + before[0]])
      await wait("fresh marker received", async () => outcomes.length > index && await chat(response), 15000)
    }
    await wait("read finished", async () => await idle() && !await visible(card))
    assert.deepEqual(outcomes.slice(index), stop ? [] : [response])
    assert.deepEqual(await current(), before)
    assert(!await cockpit())
    pass(stop ? "stopped from the panel before any inference" : "one click per read and one verified page excerpt, no popup")
  }
  steps.set("inline-stop", () => manual(true))
  steps.set("inline-read", () => manual(false))

  async function run(takeover) {
    const start = outcomes.length, beforeOpen = opens, beforeClick = receipts.length
    await send("Target.activateTarget", { targetId: page.targetId })
    const before = await current()
    assert(before[0] > 0 && before[2] === origin + "/")
    await wait("window choice before typing", () => visible(chooser))
    assert(!await choice() && await dom('!document.querySelector("textarea").value'))
    await tap(chooser)
    assert(await choice() && await dom('document.body.innerText.includes("共享登录")'))
    await compose(question)
    await approve("create_tab", [destination.href])
    const target = await wait("task tab", () => findTarget(destination.href), 15000)
    const task = await wait("separate tab", () => dom(`chrome.tabs.query({}).then(t=>
      t.find(v=>v.url===${JSON.stringify(destination.href)} && v.status==="complete"))`))
    assert(task.id !== before[0] && task.windowId !== before[1] && task.active)
    const focused = () => dom(`chrome.windows.get(${task.windowId}).then(w=>w.focused)`)
    const scope = [destination.origin, "#" + task.id]
    const background = async () => {
      assert.deepEqual(await current(), before)
      assert(!await focused(), "task window grabbed focus")
    }
    await background()
    await approve("get_interactive_snapshot", scope)
    await wait("manual click review", () => pipe.buttons(panel, "前往确认台"), 15000)
    assert(!await visible(card) && !await cockpit())
    assert.equal(opens, beforeOpen + 1)
    assert.equal(receipts.length, beforeClick)
    await background()
    const expected = ["get_interactive_snapshot", "click"]
    if (takeover) {
      await wait("running task", () => pipe.buttons(panel, "停止并接手"))
      await tap('[data-testid="task-takeover"]')
      await wait("task handed to user", async () => await focused() && await idle() &&
        !await pipe.buttons(panel, "前往确认台"))
      await delay(700)
      assert(!await cockpit())
    } else {
      await typeInOriginalTab(send, page.targetId, origin + "/")
      const popup = await reviewClick(ctx, task.id)
      await confirmInBothViews(popup, "wait_for", scope, true)
      await confirmInBothViews(popup, "get_page_text", scope, false)
      await wait("observed page result", async () => await idle() && await chat(answer), 18000)
      await background()
      await typeInOriginalTab(send, page.targetId, origin + "/", true)
      pass("daily search input survives concurrent task, continued typing stays private")
      expected.push("wait_for", "get_page_text", answer)
    }
    assert.deepEqual(outcomes.slice(start), expected)
    assert.equal(receipts.length, beforeClick + Number(!takeover))
    assert.deepEqual(await current(), before)
    // Inspect the retained page only after control has returned to the user.
    const retained = await attach(target.targetId)
    assert.equal(await read(retained, 'document.querySelector("main")?.innerText || ""'),
      takeover ? "" : receipts.at(-1))
    assert(await read(retained, 'document.querySelector("button")?.textContent==="Apply"'))
    await send("Target.detachFromTarget", { sessionId: retained })
    await send("Target.closeTarget", { targetId: target.targetId })
    await send("Target.activateTarget", { targetId: page.targetId })
    pass(takeover ? "handoff retained the page and cancelled the pending write" :
      "one reviewed click, unique receipt read back, daily tab unchanged")
  }
  steps.set("task-takeover", () => run(true))
  steps.set("task-run", () => run(false))
}
