// node host-chrome.mjs <Rust test host> --browser-window --multi-step [--step-outage | --step-offline]
// Only this process's isolated HTTPS page accepts writes. It deliberately
// performs every requested write, so a duplicate cannot be hidden by the site.
import assert from "node:assert/strict"
import { wait } from "./installed-chrome-pipe.mjs"

export function multiStepFixture(destination) {
  assert(!["--installed","--remote-browser","--browser-handoff"].some(flag => process.argv.includes(flag)))
  const question = "打开 " + destination.href + "，先点击 Apply，再点击 Archive，然后读取两份回执。"
  const writes = []
  const offline = process.argv.includes("--step-offline")
  assert(!offline || !process.argv.includes("--step-outage"), "choose one outage mode")
  const outage = offline || process.argv.includes("--step-outage")
  const answer = "已从网页核对两份回执"
  let failure, blocked = false, interrupted, resumed = false
  let interruptions = 0

  function start(res) {
    res.writeHead(200, { "Content-Type":"text/html;charset=utf-8", "Cache-Control":"no-store",
      "Content-Security-Policy":"default-src 'none'; script-src 'unsafe-inline'; connect-src 'self'" })
    res.end(`<!doctype html><meta charset="utf-8"><title>申请归档验收</title>
      <button type="button" onclick="submitStep('Apply')">Apply</button>
      <main></main>
      <script>
        const original = document.querySelector("button")
        async function submitStep(action) {
          const main = document.querySelector("main")
          const response = await fetch("/step/" + action, {method:"POST"})
          main.append(await response.text(), " ")
          if (action === "Apply" && original.textContent === "Apply") {
            // Both buttons can still POST. Only one keeps the original DOM
            // identity, only the clone keeps its label, and both change row.
            const clone = original.cloneNode(true)
            original.textContent = "Send again"
            original.after(clone)
            const archive = document.createElement("button")
            archive.type = "button"
            archive.textContent = "Archive"
            archive.onclick = () => submitStep("Archive")
            document.body.prepend(archive)
          }
        }
      </script>`)
    return true
  }

  function serve(req, res) {
    const name = req.url.match(/^\/step\/(Apply|Archive)$/)?.[1]
    if (name && req.method === "POST") {
      const receipt = name + "_" + crypto.randomUUID()
      writes.push({name,receipt})
      res.writeHead(200, {"Content-Type":"text/plain","Cache-Control":"no-store"}).end(receipt)
    } else res.writeHead(404).end()
    return true
  }

  const action = (snapshot, name) => {
    const button = snapshot.rows.find(row => row.label === name)
    assert(button?.can_click && !button.ambiguous && snapshot.snapshot_id)
    return {snapshot_id:snapshot.snapshot_id, element_id:button.id}
  }

  function reply(request, prompt, last) {
    if (!prompt.includes(question)) return
    try {
      const guide = request.messages[0].content
      const tabId = Number(guide.match(/标签编号 (\d+)/)?.[1])
      assert(tabId > 0 && guide.includes("仅使用该任务窗口"))
      const results = request.messages.slice(last + 1).filter(m => m.role === "tool").map(m => JSON.parse(m.content))
      if (interrupted && !resumed) {
        // Compare the actual model input including the active page, snapshot
        // and dispatched click receipt. A new turn must not silently restart.
        assert.equal(request.model, interrupted.model)
        assert.deepEqual(request.messages, interrupted.messages)
        assert.deepEqual(request.tools, interrupted.tools)
        assert.deepEqual(writes.map(w => w.name), ["Apply"])
        resumed = true
      }
      const tool = (name, args = {}) => {
        assert(request.tools?.some(t => t.function.name === name))
        return {content:null, tool_calls:[{id:"step-" + results.length, type:"function",
          function:{name,arguments:JSON.stringify({tabId,...args})}}]}
      }
      const lastResult = results.at(-1)
      switch (results.length) {
        case 0: return tool("get_interactive_snapshot")
        case 1: return tool("click", action(lastResult.data,"Apply"))
        case 2:
          assert.equal(lastResult.data?.clicked, true)
          assert.deepEqual(writes.map(w => w.name), ["Apply"])
          if (outage && (!interrupted || offline)) {
            assert(++interruptions <= 2, "a second 504 must end the automatic retry")
            interrupted ??= request
            return {interrupt:504}
          }
          return tool("get_interactive_snapshot")
        case 3: {
          const first = action(results[0].data, "Apply")
          const original = lastResult.data.rows.find(r => r.label === "Send again")
          assert.equal(original?.can_click, false, "the renamed original must no longer be clickable")
          const repeated = action(lastResult.data, "Apply")
          const remaining = action(lastResult.data, "Archive")
          assert.notEqual(first.snapshot_id,repeated.snapshot_id)
          assert.notEqual(first.element_id,repeated.element_id)
          assert.notEqual(original.id, repeated.element_id)
          assert.notEqual(remaining.element_id, repeated.element_id)
          return tool("click", repeated)
        }
        case 4:
          assert(lastResult.success === false && lastResult.dispatched === false &&
            lastResult.proven_not_dispatched === true && lastResult.retryable === true,
            "duplicate write was not blocked at preflight")
          assert.equal(lastResult.error_code, "invalid_arguments")
          assert.match(lastResult.message, /已有操作回执.*不要重复.*未执行的步骤/)
          blocked = true
          return tool("click", action(results[2].data, "Archive"))
        case 5:
          assert.equal(lastResult.data?.clicked, true)
          return tool("get_page_text")
        case 6:
          assert.equal(lastResult.data?.tab_id,tabId)
          assert.deepEqual(writes.map(w => w.name), ["Apply", "Archive"])
          assert(writes.every(w => lastResult.data.text.includes(w.receipt)))
          return {content:answer+" "+writes.map(w => w.receipt).join(" "), fixtureLabel:answer}
        default: throw Error("unexpected extra step")
      }
    } catch (error) {
      failure = error
      throw error
    }
  }

  async function watch(dom) {
    await dom(`(() => {
      if (!window.stepApprovals) chrome.runtime.onMessage.addListener(m => {
        if (m.type === "security.confirmation.request") window.stepApprovals.push(m.tool_name)
        if (m.type === "chat.error" && typeof m.error === "string")
          window.stepError = m.error.includes("连接中断或超时") && m.error.includes("未重放网页操作")
      })
      window.stepApprovals = []
      window.stepError = false
    })()`)
  }

  async function verify(ctx, task, reviewClick, start) {
    const {panel, page, pipe, dom, idle, chat, outcomes, pass} = ctx
    assert.equal(writes.length, 0)
    await reviewClick(ctx,task.id,"Apply")
    await pipe.send("Target.activateTarget", {targetId:page.targetId})
    if (offline) {
      await wait("two 504s stop safely with a visible no-replay notice", async () => {
        if (failure) throw failure
        if (!await idle()) return false
        assert.equal(interruptions, 2)
        return dom(`window.stepError || ["连接中断或超时","未重放网页操作"].every(s=>document.body.innerText.includes(s))`)
      }, 15000)
      assert(resumed)
      assert.deepEqual(writes.map(w => w.name), ["Apply"])
      assert.deepEqual(await dom("window.stepApprovals"), ["create_tab","get_interactive_snapshot","click"])
      assert.deepEqual(outcomes.slice(start), ["get_interactive_snapshot","click"])
      pass("two 504s ended the task with a no-replay notice, one Apply POST and no Archive")
      return
    }
    await wait("only the independent second step needs review", async () => {
      if (failure) throw failure
      if (interrupted && !resumed && await idle())
        throw Error("model stopped on the first 504 after Apply without continuing the task")
      if (outcomes.length < start + 4) return
      const approvals = await dom("window.stepApprovals")
      if (!blocked && approvals.filter(name => name === "click").length > 1)
        throw Error("duplicate Apply reached a second approval after the site had already recorded one write")
      return blocked && await pipe.buttons(panel,"前往确认台")
    }, 15000)
    assert.deepEqual(writes.map(w => w.name), ["Apply"])
    if (outage) {
      assert(interrupted && resumed)
      assert.equal(interruptions, 1)
      pass("504 retry preserved model, tools and all receipts after Apply")
    }
    pass("renamed original button is no longer actionable, a separate Archive button is still available")
    pass("fresh snapshot and changed button number did not trigger another Apply approval")
    await reviewClick(ctx,task.id,"Archive")
    await pipe.send("Target.activateTarget", {targetId:page.targetId})
    await wait("read back both receipts", async () => {
      if (failure) throw failure
      return writes.length === 2 && await idle() && await chat(answer + " " + writes.map(w => w.receipt).join(" "))
    }, 15000)
    assert.deepEqual(await dom("window.stepApprovals"), ["create_tab","get_interactive_snapshot","click","click"])
    assert.deepEqual(outcomes.slice(start), ["get_interactive_snapshot","click","get_interactive_snapshot",
      "click","click","get_page_text",answer])
    assert.deepEqual(writes.map(w => w.name), ["Apply", "Archive"])
    pass("one Apply and one Archive POST, both site receipts visible in the conversation")
  }
  return {question,start,serve,reply,verify,watch}
}
