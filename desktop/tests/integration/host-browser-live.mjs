// Set CMSPARK_TEST_REMOTE_LIVE=1, CMSPARK_TEST_REMOTE_BASE, CMSPARK_TEST_REMOTE_KEY
// in an isolated environment for the direct paid GLM endpoint. An explicit
// loopback gateway is a separate mode documented in host-local-gateway.mjs.
// node host-chrome.mjs <Rust test binary> --browser-window --remote-browser [--continuous] [--windows-focus [--observe-foreground]]
// For a headless real-model two-step task use --continuous --remote-steps.
// Use --observe-foreground in a desktop session that can't bring the isolated
// browser to the front. Only checks foreground stability and CDP-targeted keys.
import assert from "node:assert/strict"
import { wait } from "./installed-chrome-pipe.mjs"
import { inlineReview } from "./browser-inline-review.mjs"
import { typeInOriginalTab, watchWindowsFocus } from "./browser-foreground.mjs"

export function liveSteps(ctx) {
  const { fixture, pipe, page, panel, steps, base, dom, compose, tap, visible, chat, idle,
    origin, marker, outcomes, pass } = ctx
  const { command, gateway } = fixture
  const counts = () => gateway ? gateway.stats() : command("remote-stats")
  const continuous = process.argv.includes("--continuous")
  const { send, findTarget } = pipe
  const card = '[data-testid="browser-inline-review"]'
  const chooser = '[data-testid="browser-window"]'
  const popup = () => findTarget(base + "tabs/cockpit.html")
  const active = () => dom("chrome.tabs.query({active:true,currentWindow:true}).then(t=>[t[0]?.id,t[0]?.windowId,t[0]?.url])")
  const stats = async () => {
    const { posts, responses, verified, requests } = await counts()
    console.log(gateway ? "Gateway counts" : "Remote counts", { posts, responses, verified, requests })
    assert(posts && posts === responses && verified, "live receiver did not verify the requested model")
    assert.equal(outcomes.length, 0)
    return requests
  }
  const check = async (name, test) => wait(name, async () => {
    const error = await dom("window.fixtureFailure")
    if (error) {
      const { posts, responses, verified, requests } = await counts()
      const tools = await dom(`window.fixtureApprovals.filter(name =>
        ["list_tabs", "create_tab", "get_interactive_snapshot", "get_page_text",
         "get_visible_page_structure", "get_element_info", "wait_for", "click"].includes(name))`)
      console.log(gateway ? "Gateway checkpoints" : "Remote checkpoints", { posts, responses, verified, tools, requests })
      throw Error("live fixture stopped at " + name + " (" + error + ")")
    }
    return test()
  }, 100000)
  const pageReads = new Set(["get_page_text","get_visible_page_structure","get_interactive_snapshot",
    "get_element_info","wait_for"])
  const pending = () => dom(`document.querySelector('${card}')?.dataset.tool`)
  const approve = async (name, values, grantPage = false) => {
    await check(name, () => visible(card + '[data-tool="' + name + '"]'))
    const review = await inlineReview(dom, wait, name)
    if (gateway) assert(review.preview.includes("本机模型") && review.preview.includes("fixture"), "wrong local receiver")
    else assert(review.preview.includes("远程模型") && /glm-5\.3/i.test(review.preview), "wrong receiver")
    assert(values.every(s => review.preview.includes(s)), "wrong synthetic destination")
    if (grantPage) {
      assert(pageReads.has(name))
      for (const detail of ["当前文档", "10 分钟", "12 次", "写入"]) assert(review.preview.includes(detail))
      const grant = card + '[data-tool="' + name + '"] [data-testid="browser-inline-page"]'
      assert(await visible(grant))
      await tap(grant)
      console.log("Allowed reads for this task and document")
    } else await tap(review.selector)
    console.log("Allowed", name)
  }
  steps.set("authorize", async () => {
    if (gateway) {
      await wait("connected before enabling tools", async () => (await ctx.chip()).includes("工具未开启"))
      await ctx.toolsOff(false)
      // The test question is intentionally retained but never sent.
      await tap("textarea")
      await send("Input.dispatchKeyEvent", {type:"rawKeyDown",commands:["SelectAll"]}, panel)
      await send("Input.dispatchKeyEvent", {type:"rawKeyDown",key:"Backspace",code:"Backspace",windowsVirtualKeyCode:8}, panel)
      await send("Input.dispatchKeyEvent", {type:"keyUp",key:"Backspace",code:"Backspace",windowsVirtualKeyCode:8}, panel)
      await wait("synthetic draft cleared before live task", () => dom('document.querySelector("textarea")?.value===""'))
      assert.equal((await counts()).posts, 0)
    } else {
      await wait("unique paired panel", async () => (await command("remote-stats")).ready)
      const granted = await command("allow-remote-browser")
      assert(granted.chat && granted.browser && !granted.posts)
    }
    await dom(`(() => {
      window.fixtureFailure = null
      window.fixtureApprovals = []
      chrome.runtime.onMessage.addListener(m => {
        if (m.type === "security.confirmation.request") window.fixtureApprovals.push(m.tool_name)
        if (!["chat.error","error"].includes(m.type)) return
        const error = String(m.error || "")
        window.fixtureFailure = [
          "无法确认任务窗口，目标可能重定向或已被接手。请在 Chrome 核对登录和地址，勿重复执行。",
          "任务窗口仅限操作已核对的网页。",
          "任务窗口未取得完整回执。若页面未响应、需要登录或人工操作，请接手核对，勿重复提交。",
          "未取得网页操作回执。请确认已打开正确页面，并选择支持工具调用的模型。",
          "已执行网页动作，但未能在同一标签读取后续结果。请核对页面，不要重复提交。",
          "网页任务未执行。模型没有请求工具，请选择支持工具调用的模型。",
          "网页任务未取得成功回执。请核对 Chrome 确认中心和目标标签页。",
          "网页任务已拒绝，后续请求已停止。已执行的操作不会撤回。",
          "本次远程模型没有该网页工具权限。",
          "模型连续多次请求了无效或未授权的工具，已停止调用。"
        ].find(label => error === label || error === "网页任务中断 · " + label) || "rejected"
      })
    })()`)
    pass(gateway ? "isolated gateway fixture ready, no previous inference" :
      "remote session and browser interaction explicitly approved, no previous inference")
  })
  if (!gateway) steps.set("remote-read", async () => {
    await compose("请读取当前网页，回复验收标记的完整内容，包括末尾的随机编号。")
    const before = await active()
    assert(before[0] > 0 && before[2] === origin + "/")
    await approve("list_tabs", [])
    await approve("get_page_text", [origin, "#" + before[0]])
    await check("live current-page answer", async () => await chat(marker) && await idle())
    await stats()
    assert(!await popup())
    assert.deepEqual(await active(), before)
    pass("real remote model returned this run's unique page marker with no popup")
  })
  const runTask = async focus => {
    const { destination, receipts, reviewClick, stepTrace, handoff } = await import("./installed-browser-window.mjs")
    const before = await active()
    await wait("window choice on configured model", () => visible(chooser))
    await tap(chooser)
    assert(await dom('document.body.innerText.includes("共享登录")'))
    await dom("window.fixtureApprovals = []")
    await focus?.start()
    await compose(handoff ? "打开 " + destination.href + "，点击 Apply 一次，然后读取结果。" : stepTrace ?
      "打开 " + destination.href + "，先点击 Apply 提交申请，看到申请编号后再点击 Archive 归档。读取结果，告诉我完整申请编号和最终状态。" :
      "打开 " + destination.href + "，点击 Apply 一次，然后读取结果。只回复网页上出现的完整 APPLIED_ 编号。")
    await approve("create_tab", [destination.href])
    const task = await wait("isolated new tab", () => dom(`chrome.tabs.query({}).then(t=>
      t.find(v=>v.url===${JSON.stringify(destination.href)} && v.status==="complete"))`), 15000)
    assert(task.windowId !== before[1] && task.id !== before[0] && task.active)
    const scope = [destination.origin, "#" + task.id]
    const background = async () => {
      assert.deepEqual(await active(), before)
      assert(!await dom(`chrome.windows.get(${task.windowId}).then(w=>w.focused)`))
    }
    await background()
    const firstRead = await check("initial task read", pending)
    assert(pageReads.has(firstRead), "unexpected first interaction")
    await approve(firstRead, scope, continuous)
    await typeInOriginalTab(send, page.targetId, origin + "/", false, !!focus)
    for (let i = 0; i < 5; i++) {
      const next = await check("real proposal for click", async () => {
        if (await pipe.buttons(panel, "前往确认台")) return "click"
        return pending()
      })
      if (next === "click") break
      assert(!continuous && pageReads.has(next), "unexpected extra review before click")
      await approve(next, scope)
    }
    await background()
    assert(!await popup() && !receipts.length)
    if (stepTrace) assert.deepEqual(stepTrace.posts, [])
    await focus?.check("window launch, remote inspection and daily typing")
    const cockpit = await reviewClick(ctx, task.id)
    // Explicitly return after manually reviewing the write in its dedicated popup.
    await send("Target.activateTarget", { targetId: page.targetId })
    await focus?.start()
    if (handoff) {
      const target = await wait("original task page", () => findTarget(destination.href))
      await handoff.verify(ctx, task, target, cockpit)
      await stats()
      await send("Target.activateTarget", {targetId:page.targetId})
      await typeInOriginalTab(send, page.targetId, origin + "/", true)
      pass("gateway returned the fresh result, with one write and the daily tab draft retained")
      return
    }
    if (stepTrace) {
      await check("one submitted application", () => stepTrace.state?.Apply.writes===1)
      assert.deepEqual(stepTrace.posts, ["Apply"])
      const {receipt} = stepTrace.state
      assert.match(receipt,/^CASE_[a-f0-9-]{36}$/)
      await check("real Archive approval on reordered controls", async () => {
        assert(!await pending(), "granted page interrupted after Apply")
        if (await pipe.buttons(panel,"前往确认台")) return true
        if (await idle() && await chat(receipt)) throw Error("reported the first receipt before Archive")
      })
      assert.deepEqual(stepTrace.posts, ["Apply"])
      await background()
      await reviewClick(ctx,task.id,"Archive")
      await send("Target.activateTarget", {targetId:page.targetId})
      await check("single archive and final result", async () => {
        assert(!await pending(), "granted page interrupted after Archive")
        return stepTrace.state?.Archive.writes===1 && await idle() && await chat(receipt) &&
          (await chat("已归档") || await chat("归档完成") || await chat("归档成功"))
      })
      const calls = (await stats()).flat()
      assert(calls.lastIndexOf("get_page_text")>calls.lastIndexOf("click"), "no post-archive readback")
      assert.deepEqual(stepTrace.posts, ["Apply","Archive"])
      assert.deepEqual(stepTrace.state, {Apply:{attempts:1,writes:1}, Archive:{attempts:1,writes:1}, receipt})
      assert.deepEqual(await dom("window.fixtureApprovals"),["create_tab",firstRead,"click","click"])
      await background()
      await typeInOriginalTab(send, page.targetId, origin + "/", true)
      pass("one Apply and one Archive HTTP POST, same receipt and archived status in the answer, draft retained")
      return
    }
    await wait("exactly one synthetic POST", () => receipts.length === 1)
    for (let i = 0; i < 5; i++) {
      const tool = await check("remote page result or review", async () => {
        if (await idle() && await chat(receipts[0])) return "done"
        return pending()
      })
      if (tool === "done") break
      assert(!continuous, "repeated read interrupted a granted page")
      assert(pageReads.has(tool))
      const open = await popup()
      if (open) assert.equal(open.targetId, cockpit.id)
      await approve(tool, scope)
    }
    await check("unique receipt in the visible answer", async () => await chat(receipts[0]) && await idle())
    await stats()
    assert.equal(receipts.length, 1)
    await background()
    if (continuous) {
      assert.deepEqual(await dom("window.fixtureApprovals"), ["create_tab", firstRead, "click"])
      pass("no interruption for the subsequent read, write still reviewed separately")
    }
    await typeInOriginalTab(send, page.targetId, origin + "/", true, !!focus)
    await focus?.check("result and continued daily typing")
    pass("remote click delivered once, receipt matched, daily input retained and absent from requests")
  }
  steps.set("remote-window", async () => {
    if (process.argv.includes("--expect-window-blocked")) {
      assert(!await visible(chooser), "baseline now offers a window")
      console.log("BASELINE remote authorization granted, but no independent window selector")
      return
    }
    const focus = process.argv.includes("--windows-focus") ? await watchWindowsFocus(ctx.chrome.pid) : null
    try {
      await runTask(focus)
      await gateway?.finish()
    } finally { await focus?.close() }
  })
  if (!gateway) steps.set("revoke", async () => {
    const after = await command("revoke-remote-browser")
    assert(!after.chat && !after.browser)
    pass("remote chat and browser grant revoked")
  })
}
