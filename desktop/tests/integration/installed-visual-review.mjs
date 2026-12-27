// --installed --visual, fresh profile and the standard loopback fixture only.
// paste ask manual visual-start visual-deny quit
// On the desktop, authorize tab metadata, Chrome content and visual frames
// for fixture. In a new conversation use 当前页 and the printed question.
// Approve only the tab lookup and the first, Chrome-local capture. Wait for
// "收起" before clicking 在 Chrome 看图. Never approve sending the picture.
import assert from "node:assert/strict"
import { setTimeout as delay } from "node:timers/promises"
import { wait } from "./installed-chrome-pipe.mjs"

const question = "使用浏览器截图查看本机验收页的标题"
const purpose = "核对本机验收页标题"
const follow = "拒绝后继续普通对话"
const answer = "仍可在原侧栏继续交流"
const text = m => Array.isArray(m.content) ? m.content.map(part => part.text || "").join("") : m.content
let reviewedTab, site, stage = "pairing"

export function visualReply(request, origin) {
  try {
    // Inspect every actual request, including the previous history on the
    // next turn. Never log the request, any image, or any confirmation code.
    assert(!/data:image|iVBORw0KGgo|image_url|reviewed_png|native_preview|base64,/.test(JSON.stringify(request.messages)))
    const last = request.messages.findLastIndex(m => m.role === "user")
    const prompt = last >= 0 ? text(request.messages[last]) : ""
    if (prompt === follow) {
      assert.equal(stage, "denied")
      assert(request.messages.slice(0, last).some(m => m.role === "assistant" && text(m).includes("真实侧栏应答")))
      assert(!JSON.stringify(request.messages).includes(purpose))
      return { content: answer }
    }
    if (prompt !== question) return
    assert(!request.stream)
    const results = request.messages.slice(last + 1).filter(m => m.role === "tool")
    const name = results.length ? "screenshot" : "list_tabs"
    if (!request.tools?.some(t => t.function?.name === name)) {
      console.error("MISSING", name, "请核对本机测试模型的标签、Chrome 和视觉画面授权")
      assert.fail()
    }
    let args = {}
    if (name === "list_tabs") {
      assert.equal(stage, "ready")
      stage = "listing"
      console.log("WAIT desktop 仅允许核对本机验收标签")
    } else {
      assert.equal(stage, "listing")
      assert.equal(results.length, 1)
      const receipt = JSON.parse(text(results[0]))
      assert(receipt.success && Array.isArray(receipt.data))
      // A current-tab grant may omit the title. The random TLS origin and
      // sole active match are required either way.
      const selected = receipt.data.filter(tab => tab.active && tab.origin === origin &&
        (!tab.title || tab.title === "CMspark 本机验收页"))
      assert.equal(selected.length, 1)
      reviewedTab = selected[0].id
      site = origin
      args = { tabId: reviewedTab, prompt: purpose }
      stage = "capturing"
      console.log("WAIT desktop 只批准第 1 步在 Chrome 内截图，先不要点看图")
    }
    return { content: null, tool_calls: [{ id: "visual-" + name, type: "function",
      function: { name, arguments: JSON.stringify(args) } }] }
  } catch (error) {
    console.error("FAIL visual request", stage, error.stack?.match(/installed-visual-review\.mjs:\d+/)?.[0])
    process.exitCode = 1
    return { content: "截图验收请求不符" }
  }
}

export function addVisualSteps(steps, { panel, pipe, dom, visible, contains, compose, outcomes }) {
  for (const name of steps.keys()) if (!["paste", "ask", "manual", "status"].includes(name)) steps.delete(name)
  const { findTarget, attach, read, click } = pipe
  const notice = "[data-minimal-confirm]"
  const privateOnly = async () => await visible(notice) && await pipe.buttons(panel, "前往确认台") &&
    !await visible('img[alt="标注截图"]') && !await contains(purpose)
  let start, initial, initialDigest, cockpitUrl, current

  // Only check the displayed image and its associated preview. Retain an
  // in-memory digest across closing and reopening, never transfer image bytes
  // to the harness or read the confirmation challenge.
  async function picture(previous) {
    // The tab-list and capture prompts may reuse or close the previous
    // popup. Attach just once per live popup and wait for the image step.
    const session = await wait("confirmation center with original screenshot", async () => {
      const found = await findTarget(cockpitUrl)
      if (!found || found.targetId === previous) return
      try {
        if (current?.target !== found.targetId)
          current = { target: found.targetId, session: await attach(found.targetId) }
        if (await read(current.session, '!!document.querySelector(\'section img[alt="标注截图"]\')')) return current.session
      } catch { current = undefined }
    }, previous ? 55000 : 95000)
    const frame = await wait("visible screenshot and recipient", () => read(session, `(async()=>{
      const img = document.querySelector('section img[alt="标注截图"]')
      if (!img?.complete || !img.naturalWidth || !img.offsetWidth || !img.offsetHeight ||
          document.hidden || !img.src.startsWith("data:image/png;base64,")) return
      const section = img.closest("section")
      const preview = section.querySelector("pre")?.innerText
      const controls = [...section.querySelectorAll("button")]
      const disabled = controls.some(b=>b.innerText.trim()==="允许" && b.disabled)
      const deny = controls.some(b=>b.innerText.trim()==="拒绝" && b.offsetWidth && !b.disabled)
      const bytes = Uint8Array.from(atob(img.src.split(",")[1]), c=>c.charCodeAt(0))
      const digest = await crypto.subtle.digest("SHA-256",bytes)
      return { width: img.naturalWidth, height: img.naturalHeight, preview, disabled, deny,
        size: bytes.length, digest: Array.from(new Uint8Array(digest)) }
    })()`), 12000)
    assert(frame.width >= 140 && frame.height >= 80 && frame.size <= 200 * 1024)
    assert(frame.preview.includes("第 2 步") && frame.preview.includes("#" + reviewedTab + " · " + site))
    assert(frame.preview.includes(purpose) && frame.preview.includes(frame.width + " × " + frame.height))
    assert(frame.preview.includes('本机模型 "fixture"') && frame.preview.includes("http://127.0.0.1:19733/v1"))
    assert(frame.disabled && frame.deny)
    assert(await privateOnly())
    assert.deepEqual(outcomes.slice(start), ["list_tabs", "screenshot"])
    console.log("PASS Chrome-only preview", frame.width, "×", frame.height, "recipient, source, no image sent")
    return { session, digest: frame.digest, target: current.target }
  }
  async function diagnose() {
    console.log("VISUAL", { stage, notice: await visible(notice), privateOnly: await privateOnly(),
      cockpit: !!(cockpitUrl && await findTarget(cockpitUrl)), calls: outcomes.length - (start ?? outcomes.length) })
  }
  const status = steps.get("status")
  steps.set("status", async () => {
    await status()
    await diagnose()
  })
  function command(name, fn) {
    steps.set(name, async () => {
      const heartbeat = setInterval(() => diagnose().catch(() => {}), 15000)
      try { await fn() }
      catch (error) {
        console.error("FAIL visual step", stage, error.stack?.match(/installed-visual-review\.mjs:\d+/)?.[0])
        await diagnose().catch(() => {})
        throw error
      } finally { clearInterval(heartbeat) }
    })
  }
  command("visual-start", async () => {
    if (stage === "pairing") {
      assert(await contains("真实侧栏应答") && await visible("textarea"))
      assert(await dom('!document.querySelector("textarea").value'))
      cockpitUrl = await dom('new URL("tabs/cockpit.html",location.href).href')
      start = outcomes.length
      stage = "ready"
      console.log("WAIT desktop 新对话选「当前页」，发送「" + question + "」")
    }
    await wait("desktop requested screenshot", () => stage === "capturing", 150000)
    const review = await picture()
    initial = review.target
    initialDigest = review.digest
    await click(review.session, 'button[title="关闭窗口不会停止任务"]', true).catch(async error => {
      // Closing can destroy the target before its mouse-up acknowledgement.
      if (await findTarget(cockpitUrl)) throw error
    })
    await wait("review closed without resolving", async () => !await findTarget(cockpitUrl))
    assert(await privateOnly())
    stage = "collapsed"
    console.log("WAIT 已收起确认台，立即点击主窗「在 Chrome 看图」。请勿批准外发")
  })
  command("visual-deny", async () => {
    assert.equal(stage, "collapsed")
    const review = await picture(initial)
    assert.deepEqual(review.digest, initialDigest)
    assert.equal(await read(review.session,
      '[...document.querySelectorAll("button")].filter(b=>b.offsetWidth && b.innerText.trim()==="拒绝").length'), 1)
    await click(review.session, "拒绝").catch(async error => {
      if (await findTarget(cockpitUrl)) throw error
    })
    await wait("review removed on both extension surfaces", async () => {
      if (await visible(notice)) return false
      if (!await findTarget(cockpitUrl)) return true
      return read(review.session, '!document.querySelector(\'section img[alt="标注截图"]\')').catch(() => false)
    })
    await delay(600)
    assert.deepEqual(outcomes.slice(start), ["list_tabs", "screenshot"])
    stage = "denied"
    console.log("PASS desktop reopened the same screenshot, denial cleared both surfaces and stopped model calls")
    await compose(follow)
    await wait("clean continuation in original side panel", () => contains(answer), 12000)
    assert.deepEqual(outcomes.slice(start), ["list_tabs", "screenshot", answer])
    stage = "complete"
    console.log("PASS original side panel follow-up sent once, no picture or review metadata")
  })
}
