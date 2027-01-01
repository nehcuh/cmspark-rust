// --installed --browser-window only. Use an explicit public-looking HTTPS URL
// in the normal composer. The private proxy maps only that host to loopback.
import assert from "node:assert/strict"
import { connect } from "node:net"
import { setTimeout as delay } from "node:timers/promises"
import { wait } from "./installed-chrome-pipe.mjs"
import { inlineReview } from "./browser-inline-review.mjs"
import { typeInOriginalTab } from "./browser-foreground.mjs"

const localHandoff = process.argv.includes("--local-handoff")
const localSteps = process.argv.includes("--local-steps")
const dual = localSteps || process.argv.includes("--remote-steps")
if (dual && ((!localSteps && !process.argv.includes("--remote-browser")) || !process.argv.includes("--continuous") ||
    process.argv.includes("--expect-window-blocked") || process.argv.includes("--windows-focus") ||
    process.argv.includes("--installed") || process.argv[3] !== "--browser-window"))
  throw Error("Use a headless Rust test host with --browser-window --remote-browser --continuous --remote-steps")
export const destination = new URL(dual ? "https://example.com/cm-steps" : "https://example.com/cm-window")
// Count actual incoming POSTs independently from the manual site's write
// counters. A successful idempotent response cannot hide a replay.
export const stepTrace = dual ? {posts:[], state:null} : null
const dualSite = dual && (await import("./installed-manual-browser.mjs")).newManualSite((kind,path,state)=>{
  if (kind==="CHECK" && path===destination.pathname) {
    stepTrace.state = state
    console.log("Task site writes", {Apply:state.Apply,Archive:state.Archive})
  }
})
const question = "打开 " + destination.href + "，点击 Apply，然后读取结果"
const answer = "已在独立任务窗口读回本次操作结果"
export const receipts = []
let opens = 0
if (process.argv.includes("--browser-handoff") &&
    (process.argv.includes("--remote-browser") || process.argv.includes("--installed")))
  throw Error("The authentication fixture uses only the isolated browser-window test host")
export const handoff = (localHandoff || process.argv.includes("--browser-handoff")) ?
  (await import("./installed-browser-handoff.mjs")).createHandoffFixture(destination,receipts) : null
const multi = process.argv.includes("--multi-step") ?
  (await import("./installed-browser-steps.mjs")).multiStepFixture(destination) : null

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
  if (dualSite) {
    if (req.method==="POST") {
      const action = ["Apply","Archive"].find(name=>req.url===destination.pathname+"/"+name)
      stepTrace.posts.push(action ?? "other")
    }
    dualSite.serve(req,res)
    return true
  }
  if (req.url === destination.pathname && req.method === "GET") {
    opens++
    if (handoff) return handoff.start(res)
    if (multi) return multi.start(res)
    res.writeHead(200, { "Content-Type": "text/html;charset=utf-8", "Cache-Control": "no-store",
      "Content-Security-Policy": "default-src 'none'; script-src 'unsafe-inline'; connect-src 'self'" })
    res.end(`<!doctype html><meta charset="utf-8"><title>本机任务验收</title>
      <button type="button" onclick="fetch('/receipt',{method:'POST'}).then(r=>r.text()).then(text=>{
        const main=document.createElement('main'); main.textContent=text; document.body.append(main)
      })">Apply</button>`)
  } else if (multi) return multi.serve(req,res)
  else if (handoff) return handoff.serve(req,res)
  else if (req.url === "/receipt" && req.method === "POST") {
    receipts.push("APPLIED_" + crypto.randomUUID())
    res.writeHead(200, { "Content-Type": "text/plain", "Cache-Control": "no-store" }).end(receipts.at(-1))
  } else res.writeHead(404).end()
  return true
}

// Only the current turn's actual tool receipt can prove the click worked.
let early = false
const premature = "未核实的提前结论"
export function reply(request, prompt, last) {
  if (multi) return multi.reply(request, prompt, last)
  const verification = handoff?.reply(request,prompt)
  if (verification) return verification
  const messages = request.messages
  const checkpoint = early && prompt.startsWith("宿主核对：")
  if (checkpoint) last = messages.findLastIndex(m => m.role==="user" && typeof m.content==="string" && m.content.includes(question))
  if (last < 0 || !checkpoint && !prompt.includes(question)) return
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
  if (early && (results.length===0 || results.length===3)) {
    if (!checkpoint || messages.at(-1)?.role!=="user") return {content:premature}
    assert(prompt.includes("tabId="+tabId))
    assert(prompt.includes(results.length===0 ? "get_interactive_snapshot" : "只可调用 get_page_text"))
  }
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
      // Show the exact new receipt in the conversation. A previous answer
      // with the same wording must not satisfy a later turn's UI check.
      return { content: answer + " " + receipts.at(-1), fixtureLabel: answer }
    default: throw Error("unexpected extra task-window call")
  }
}

export async function reviewClick({ base, pipe, panel, fixture }, tabId, label = "Apply") {
  const { click, read, findTarget, attach, send } = pipe
  await click(panel, "前往确认台")
  const popup = await wait("explicit cockpit", () => findTarget(base + "tabs/cockpit.html"))
  const cockpit = await attach(popup.targetId)
  const code = await wait("click review", () => read(cockpit, `(() => {
    const section = document.querySelector('input[maxlength="6"]')?.closest("section")
    const preview = section?.querySelector("pre")?.innerText
    if (!section?.innerText.includes("确认抬升 · click") || !preview?.includes(${JSON.stringify(label)}) ||
        !preview.includes("#${tabId}") || !preview.includes("${destination.origin}")) return
    if (${fixture?.live === true} && (!/远程模型/.test(preview) || !/glm-5\\.3/i.test(preview))) return
    if (${!!fixture?.gateway} && !["本机模型", "fixture", "127.0.0.1", "可能转发到远程"].every(s=>preview.includes(s))) return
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
    if (action === "page") {
      assert.equal(tool, "get_interactive_snapshot")
      for (const detail of ["本次任务连续读取此页", "当前文档", "10 分钟", "12 次", "刷新", "停止任务", "写入"]) {
        assert(preview.includes(detail), "page grant missing scope or limit: " + detail)
      }
      const grant = card + '[data-tool="get_interactive_snapshot"] [data-testid="browser-inline-page"]'
      assert(await visible(grant))
      await tap(grant)
      return
    }
    if (tool === "create_tab" || tool === "list_tabs")
      assert(!await visible('[data-testid="browser-inline-page"]'), "page grant on unrelated tool")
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

  async function run(mode) {
    const takeover = mode === "takeover", continuous = mode === "continuous" || handoff?.automatic || mode === "multi"
    early = mode==="continuous" && !handoff
    const start = outcomes.length, beforeOpen = opens, beforeClick = receipts.length
    await send("Target.activateTarget", { targetId: page.targetId })
    const before = await current()
    assert(before[0] > 0 && before[2] === origin + "/")
    await wait("window choice before typing", () => visible(chooser))
    assert(!await choice() && await dom('!document.querySelector("textarea").value'))
    await tap(chooser)
    assert(await choice() && await dom('document.body.innerText.includes("共享登录")'))
    if (multi) await multi.watch(dom)
    await compose(multi?.question ?? question)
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
    await approve("get_interactive_snapshot", scope, continuous ? "page" : "allow")
    await wait("manual click review", () => pipe.buttons(panel, "前往确认台"), 15000)
    assert(!await visible(card) && !await cockpit())
    assert.equal(opens, beforeOpen + 1)
    assert.equal(receipts.length, beforeClick)
    await background()
    const expected = [...(early ? [premature] : []), "get_interactive_snapshot", "click"]
    if (takeover) {
      await wait("running task", () => pipe.buttons(panel, "停止并接手"))
      await tap('[data-testid="task-takeover"]')
      await wait("task handed to user", async () => await focused() && await idle() &&
        !await pipe.buttons(panel, "前往确认台"))
      await delay(700)
      assert(!await cockpit())
    } else if (multi) {
      await multi.verify(ctx, task, reviewClick, start)
      await background()
      assert.equal(opens, beforeOpen + 1)
      await send("Target.closeTarget", { targetId: target.targetId })
      await send("Target.activateTarget", { targetId: page.targetId })
      return
    } else if (handoff) {
      const popup = await reviewClick(ctx,task.id)
      await handoff.verify(ctx,task,target,popup)
      assert.equal(opens,beforeOpen+1)
      assert.equal(receipts.length,beforeClick+1)
      if (!handoff.automatic) expected.push("wait_for")
      assert.deepEqual(outcomes.slice(start),[...expected,handoff.answer])
      assert.deepEqual(await current(),before)
      await send("Target.closeTarget",{targetId:target.targetId})
      await send("Target.activateTarget",{targetId:page.targetId})
      pass("one site write, one verified read, no replay or changes to the daily tab")
      return
    } else {
      if (!continuous) await typeInOriginalTab(send, page.targetId, origin + "/")
      const popup = await reviewClick(ctx, task.id)
      if (!continuous) {
        await confirmInBothViews(popup, "wait_for", scope, true)
        await confirmInBothViews(popup, "get_page_text", scope, false)
      }
      await wait("new receipt in conversation", async () => {
        if (continuous) {
          assert(!await visible(card), "repeat page read requested confirmation")
          const open = await cockpit()
          assert(!open || open.targetId === popup.id, "repeat page read opened a new cockpit")
          if (outcomes.length > start + 2)
            assert(!await pipe.buttons(panel, "前往确认台"), "repeat page read requested a manual challenge")
        }
        return receipts.length === beforeClick + 1 && outcomes.length === start + (early ? 7 : 5) &&
          await idle() && await chat(answer + " " + receipts.at(-1))
      }, 18000)
      await background()
      if (continuous) {
        pass("task-scoped observation allowed wait and text once each, click still needed a manual code")
      } else {
        await typeInOriginalTab(send, page.targetId, origin + "/", true)
        pass("daily search input survives concurrent task, continued typing stays private")
      }
      expected.push("wait_for", ...(early ? [premature] : []), "get_page_text", answer)
      if (early) {
        assert(!await chat(premature))
        pass("early answer after open and after click recovered with one readback and no second write")
      }
      // Chrome may retain the explicitly opened confirmation window if its
      // idle probe ran while the model was still answering. Close only the
      // empty window we opened, so the next run can detect unexpected popups.
      const remaining = await cockpit()
      if (remaining) {
        assert.equal(remaining.targetId, popup.id)
        assert(await read(popup.session, `!document.querySelector('input[maxlength="6"], [data-testid="browser-inline-review"]')`))
        await send("Target.closeTarget", { targetId: popup.id })
      }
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
    await wait("previous task and confirmation windows closed", async () =>
      !await findTarget(destination.href) && !await cockpit())
    pass(takeover ? "handoff retained the page and cancelled the pending write" :
      "one reviewed click, unique receipt read back, daily tab unchanged")
  }
  if (handoff) {
    for (const key of ["browser","read","verify-read","stop"]) steps.delete(key)
    steps.set("task-handoff", () => run("handoff"))
    return
  }
  steps.set("task-takeover", () => run("takeover"))
  if (multi) {
    steps.set("task-run", () => run("multi"))
    return
  }
  steps.set("task-run", async () => {
    await run("once")
    await run("continuous")
    // Revisit the identical URL in a new task. A fresh snapshot approval is
    // mandatory before the user takes over at the still-protected click.
    await run("takeover")
    pass("same URL in the next turn required new permission before reading")
  })
}
