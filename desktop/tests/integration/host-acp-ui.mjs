// Real production side panel, disposable Rust test host. Only the host fixture
// may approve these exact tasks against its isolated export.py sample.
// Run host-chrome.mjs <test-host> --browser-window --acp. Optional isolated
// reproductions use CMSPARK_TEST_ACP_CASE=conflict|accepted|disconnect or
// permission-allow|permission-deny|permission-stop with the controlled fixture.
import assert from "node:assert/strict"
import { setTimeout as delay } from "node:timers/promises"
import { wait } from "./installed-chrome-pipe.mjs"

const review = "请用只读文件工具查看当前目录的 export.py。需求是 discount 应减去 7。只回答首行的完整 QA 编号、原表达式和正确表达式。"
const followup = "请根据刚才的审查再次回答文件首行完整 QA 编号和正确表达式，不再读取文件。"
const draft = "请用只读文件工具查看当前目录的 export.py。目标是让 discount 减去 7。仅为 return 行起草补丁，使用标准统一差异文件头和正确的行号、行数，保留其余内容。"
const next = "这是下一条尚未发送的追问草稿。"
const readTask = "请读取 export.py 并核对折扣的计算方法。"
const permissionCases = new Map([
  ["permission-allow", { decision: "acp-allow-read", terminal: "completed", title: "本轮已完成" }],
  ["permission-deny", { decision: "acp-deny-read", terminal: "denied", title: "本次操作未获授权" }],
  ["permission-stop", { terminal: "stopped", title: "本轮已停止" }],
])

const dialog = '[role="dialog"][aria-label="编程接力 面板"]'
const goal = dialog + ' textarea[placeholder="描述要审查或修改的问题…"]'
const input = dialog + ' input[placeholder^="继续对编程助手说"]'
const consent = dialog + ' input[type=checkbox]'
const mode = dialog + ' select:has(option[value="propose_diff"])'
const log = dialog + " [data-acp-phase]"
const progress = log + " [data-acp-progress]"
const phase = name => log + '[data-acp-phase="' + name + '"]'
const delivery = dialog + " [data-acp-delivery]"
const selection = dialog + ' select[aria-label="选择本对话编程提案"]'
const element = selector => "document.querySelector(" + JSON.stringify(selector) + ")"

export function acpSteps({ steps, fixture, pipe, panel, dom, visible, tap, pass, chat, base }) {
  const { click, send, buttons } = pipe
  const scenario = process.env.CMSPARK_TEST_ACP_CASE ?? "full"
  const permission = permissionCases.get(scenario)
  assert(permission || ["full", "conflict", "accepted", "disconnect"].includes(scenario), "unknown ACP case")
  const agentId = permission ? "fixture" : "kimi"
  const agent = dialog + ' select:has(option[value="' + agentId + '"])'
  const command = async name => {
    const status = await fixture.command(name)
    assert(status.action === name && status.ok, name + " refused by isolated test host")
    return status
  }
  const hostReady = async field => wait("test host " + field, async () => {
    const status = await command("acp-status")
    return status[field]
  })
  const shows = (selector, label) => dom(element(selector) + "?.innerText.includes(" + JSON.stringify(label) + ")")
  const value = (selector, text) => dom(element(selector) + "?.value === " + JSON.stringify(text))
  async function key(key, windowsVirtualKeyCode) {
    for (const type of ["rawKeyDown", "keyUp"])
      await send("Input.dispatchKeyEvent", { type, key, code: key, windowsVirtualKeyCode }, panel)
  }
  async function fill(selector, text) {
    await tap(selector)
    assert(await dom("document.activeElement === " + element(selector)), "composer has focus")
    await send("Input.dispatchKeyEvent", { type: "rawKeyDown", commands: ["SelectAll"] }, panel)
    await send("Input.insertText", { text }, panel)
    await wait("visible draft", () => value(selector, text))
  }
  async function openPanel() {
    await tap('button[aria-label="更多工具与设置"]')
    await click(panel, "编程接力")
    await wait("coding panel", () => visible(dialog))
  }
  async function closePanel() {
    await tap(dialog + ' button[aria-label="关闭"]')
    await wait("return to chat", async () => !await visible(dialog))
  }
  async function open(blank = false) {
    await openPanel()
    if (blank) {
      await wait("no prior chat", () => buttons(panel, "新建对话并继续"))
      await fill(goal, readTask)
      await click(panel, "新建对话并继续")
    }
    await wait("configured ACP review", async () =>
      await visible(goal) && await value(agent, agentId) && await value(mode, "review_readonly"))
    if (blank) {
      assert(await value(goal, readTask) && await buttons(panel, "选择…"), "new thread lost the draft or inherited a workspace")
      const state = await command("acp-status")
      assert(!state.ready && !state.busy && state.requests === 0 && state.approved === 0)
      pass("created a standalone conversation from the ACP draft without sending a task")
    }
    assert(await shows(dialog, "不附网页或历史对话"))
    assert(!await visible(consent + ":checked"), "approval must not survive reopening")
  }
  async function start(label) {
    await tap(consent)
    await click(panel, "在本面板启动 · " + label)
    await pending(label)
  }
  async function pending(label) {
    // The selected previous session may stay visible until the new start is
    // accepted. Check the new submission's own receipt, not the old live log.
    await wait("desktop confirmation for " + label, async () =>
      await visible(delivery + '[data-acp-delivery="waiting"]') &&
      await shows(delivery, "正在等桌面确认，草稿已保留")).catch(async error => {
        const state = await command("acp-status")
        console.log("ACP missing confirmation", JSON.stringify({
          phase:await dom(element(log)+"?.dataset.acpPhase"),
          delivery:await dom(element(delivery)+"?.dataset.acpDelivery"),
          choose:await buttons(panel, "选择…"), reselect:await buttons(panel, "更换"),
          disclosure:await visible(consent + ":checked"),
          scopeMismatch:await shows(dialog, "失效"), localConflict:await shows(dialog, "起草只生成差异"),
          requests:state.requests, approved:state.approved, busy:state.busy, held:state.held, pick:state.pick, ready:state.ready,
        }))
        throw error
      })
    await hostReady("ready")
  }
  async function result(field) {
    await wait("Kimi " + field, async () => {
      const state = await command("acp-status")
      if (!state.busy && state[field]) return true
      const failure = await dom(element(delivery) + "?.dataset.acpDelivery")
      if (["failed", "stopped", "rejected", "unknown"].includes(failure))
        throw Error(field + " ended with " + failure)
      await delay(300)
    }, 120000)
    await wait("visible completion for " + field, async () =>
      !await visible(delivery) && await shows(phase("completed"), "本轮已完成"))
    if (field !== "has_diff") {
      assert(await visible(log + '[data-acp-follow-up="true"]') && await shows(log, "可继续追问"))
      assert(!await shows(log, "运行中"))
    }
    assert(await shows(dialog, field === "has_diff" ? "kimi · 起草" : "kimi · 审查"))
    assert(!await shows(dialog, "user_denied") && !await shows(dialog, "已拒绝本次请求"),
      "old refusal remained after successful retry")
    await privateProgress()
  }
  async function reload() {
    const original = await dom("performance.timeOrigin")
    await send("Page.reload", {}, panel)
    await wait("new side panel document in the original conversation", async () =>
      (await dom("performance.timeOrigin")) !== original && await chat("侧栏首问验收"), 15000)
    await openPanel()
  }
  async function reloadPending(text, requests, approved) {
    // Destroy the entire document during approval, including React state.
    // Never approve this last task; a reload cannot establish its outcome.
    const before = await command("acp-status")
    assert(before.ready && before.requests === requests && before.approved === approved)
    await reload()
    await wait("recovered pending draft", async () =>
      await value(goal, text) && await visible(delivery + '[data-acp-delivery="unknown"]'))
    assert(await shows(delivery, "不会自动重发"))
    assert(!await visible(consent + ":checked"), "reloading restored an old grant")
    await delay(1000)
    const after = await command("acp-status")
    assert(!after.busy && after.requests === requests && after.approved === approved)
    pass("reloading during desktop confirmation recovered the uncertain draft without retrying")
  }
  async function reloadAccepted() {
    await command("acp-retain")
    await wait("review accepted", () => visible(delivery + '[data-acp-delivery="accepted"]'))
    const before = await command("acp-status")
    assert(before.busy && before.requests === 2 && before.approved === 1)
    if (scenario === "disconnect") {
      // Only the disposable Chrome for Testing instance has this pipe. Stop
      // its extension worker to remove the live native WebSocket as well.
      const workers = (await pipe.targets()).filter(t => t.type === "service_worker" && t.url.startsWith(base))
      assert.equal(workers.length, 1)
      await send("Target.closeTarget", { targetId: workers[0].targetId })
      await wait("worker stopped", async () =>
        !(await pipe.targets()).some(t => t.targetId === workers[0].targetId))
    }
    await reload()
    if (scenario === "disconnect") {
      await wait("extension reconnected to the native host", async () =>
        (await pipe.targets()).some(t => t.type === "service_worker" && t.url.startsWith(base)) &&
        await value(agent, "kimi") && await shows(dialog, "不附网页或历史对话"), 15000)
    }
    await wait("desktop execution settled", async () => {
      const state = await command("acp-status")
      if (!state.busy) return true
      await delay(300)
    }, 120000)
    await delay(1000)
    const after = await command("acp-status")
    const phase = await dom(element(delivery) + "?.dataset.acpDelivery")
    const restored = await value(goal, review)
    console.log("ACP after accepted document reload", { phase, restored, held: after.held,
      completed: after.has_review, requests: after.requests, approved: after.approved })
    assert(after.requests === 2 && after.approved === 1 && !after.ready, "unexpected replay")
    if (after.has_review) {
      assert(!phase && !restored, "completed task did not settle in reloaded document")
      assert(await shows(log, "本轮已完成") && await visible(input),
        "reloaded panel lost the result or the retained follow-up composer")
      await command("acp-end")
    } else {
      assert(["unknown", "stopped", "failed"].includes(phase) && restored, "interrupted task lost its draft")
      if (phase === "unknown") assert(await shows(delivery, "不会自动重发"))
    }
    pass("reloaded an accepted ACP task without resending")
  }
  async function conflict() {
    const request = "请审查 export.py，再帮我直接修。"
    await fill(goal, request)
    await tap(consent)
    await click(panel, "在本面板启动 · 审查")
    await wait("conflicting write rejected", () => visible(delivery + '[data-acp-delivery="rejected"]'))
    assert(await shows(delivery, "当前请求仅审查") && await shows(delivery, "请删去操作要求"),
      "the rejection itself must explain the scope conflict immediately")
    const state = await command("acp-status")
    assert(state.requests === 1 && !state.ready && !state.busy && !state.approved)
    assert(await value(goal, request), "lost original request")
    pass("review blocked an explicit write before approval and explained how to revise the task")
  }
  // Inspect only the status region. The task composer and workspace picker
  // intentionally show user input. Never copy private strings into test logs.
  async function privateProgress() {
    const summary = await dom(element(log) + "?.textContent")
    assert(summary && !/export\.py|QA-|amount|discount|ACP-READ-VERIFIED|[a-z]:[\\/]|[\\/]\w+[\\/]/i.test(summary),
      "file name, path or private response appeared in ACP progress")
  }
  async function readPermission({decision, terminal, title}) {
    await fill(goal, readTask)
    await start("审查")
    await wait("first task approval", () => visible(phase("approval")))
    const before = await command("acp-status")
    assert(before.ready && !before.permission && before.requests === 1 && before.approved === 0)
    await command("acp-approve")
    let last
    const pending = await wait("separate desktop permission", async () => {
      const state = await command("acp-status")
      const current = [state.busy,state.permission,await dom(element(log)+"?.dataset.acpPhase"),await visible(progress)].join(" ")
      if (current !== last) console.log("ACP busy / read requested / phase / visible progress", last = current)
      if (!state.busy && !state.ready) {
        const reason = ["已失效","已拒绝","已受理过","请先在桌面","存储","用户拒绝","未获授权"]
        for (const label of reason) if (await shows(delivery, label)) throw Error("fixture launch failed: " + label)
        throw Error("fixture stopped before the permission was decided")
      }
      if (state.permission && await visible(phase("permission")) &&
          await shows(progress, "桌面") && await shows(progress, "读取文件")) return state
    }, 20000)
    assert(pending.permission && pending.busy && !pending.read_ok && pending.requests === 1 && pending.approved === 1)
    if (terminal === "stopped") {
      const original = await dom("performance.timeOrigin")
      await send("Page.reload", {}, panel)
      await wait("new document during read approval", async () =>
        await dom("performance.timeOrigin") !== original && await visible('button[aria-label="更多工具与设置"]'), 15000)
      await openPanel()
      await wait("read permission after document reload", async () =>
        await visible(phase("permission")) && await shows(progress, "读取文件") && await buttons(panel, "停止本轮"), 10000)
      pass("restored a pending read and stop button in a new panel document")
    }
    await privateProgress()
    assert(!await visible(dialog + " [data-acp-confirm]"), "desktop-only permission became a side-panel approval")
    assert(await buttons(panel, "停止本轮"))
    assert(await dom(element(log) + ".querySelectorAll('button').length === 1"),
      "the side panel offered an action besides stopping the task")
    if (decision) await command(decision)
    else {
      await tap(log + " button")
      await wait("stop accepted or already settled", async () =>
        await visible(phase("stopping")) || await visible(phase("stopped")))
      if (await visible(phase("stopping"))) {
        assert(!await shows(log, "已完成"), "stop acknowledgement looked like a completed task")
      }
    }
    await wait("permission outcome " + terminal, async () => {
      const status = await command("acp-status")
      return !status.permission && !status.busy && !status.ready && await shows(phase(terminal), title)
    }, 30000)
    await privateProgress()
    const success = terminal === "completed"
    if (success) {
      assert(!await visible(delivery) && await value(goal, ""), "completed task left a pending submission")
    } else {
      assert(!await shows(log, "本轮已完成"), "failure reported success")
      const expected = terminal === "denied" ? "failed" : "stopped"
      assert(await visible(delivery + '[data-acp-delivery="' + expected + '"]') && await value(goal, readTask),
        "failure or stop lost the original draft")
      await closePanel()
      await open()
      assert(await value(goal, readTask), "reopening lost the interrupted task")
    }
    await delay(500)
    const after = await command("acp-status")
    assert(!after.permission && !after.busy && !after.ready && after.read_ok === success,
      "desktop permission did not settle with the expected read result")
    assert(after.requests === 1 && after.approved === 1, "the original task was replayed")
    pass(scenario + " settled without replay or disclosing the file in side-panel progress")
  }
  steps.set("acp", async () => {
    await open(!!permission)
    await click(panel, "选择…")
    await hostReady("pick").catch(async error => {
      const scope = await dom(`(async()=>{
        const active=await chrome.windows.getCurrent()
        const panels=(await chrome.runtime.getContexts({contextTypes:["SIDE_PANEL"]}))
        return {hasWindow:!!active?.id, contexts:panels.length,
          contextMatches:panels.some(c=>c.windowId===active.id),
          doc:panels.some(c=>!!c.documentId), frame:panels.map(c=>c.frameId===0)}
      })()`)
      console.log("picker not reached",scope,await shows(dialog,"未确认工作目录"))
      throw error
    })
    await command("acp-pick")
    await wait("bound sample workspace", () => buttons(panel, "更换"))
    if (permission) return readPermission(permission)
    if (scenario === "conflict") return conflict()
    await fill(goal, review)
    await start("审查")
    await wait("first review awaiting desktop approval", () => shows(log, "确认本次运行"))
    // Optional focused reproduction with no model invocation or approval.
    if (process.env.CMSPARK_TEST_ACP_PENDING_ONLY === "1") return reloadPending(review, 1, 0)
    await command("acp-deny")
    await wait("rejected review kept in composer", async () =>
      await visible(delivery + '[data-acp-delivery="rejected"]') && await value(goal, review))
    assert(!await shows(dialog, "user_denied"), "raw protocol error shown for a normal refusal")
    await closePanel()
    await open()
    assert(await value(goal, review), "reopened composer lost the rejected task")
    const denied = await command("acp-status")
    assert(!denied.ready && !denied.busy && !denied.has_review && denied.requests === 1 &&
      denied.approved === 0, "reopening must not replay a task")
    pass("ACP refusal kept the review draft across closing and reopening without resending")

    await start("审查")
    if (scenario === "accepted" || scenario === "disconnect") return reloadAccepted()
    await command("acp-retain")
    await result("has_review")
    assert(await shows(log, "结果仅在桌面显示"))
    const session = await dom(element(selection) + "?.value")
    assert(session && (await command("acp-status")).held, "missing retained review")
    await fill(input, followup)
    await key("Enter", 13)
    await pending("审查")
    assert(await value(input, followup), "follow-up cleared before desktop approval")
    await command("acp-deny")
    await wait("rejected follow-up", () => visible(delivery + '[data-acp-delivery="rejected"]'))
    await closePanel()
    await openPanel()
    await wait("recovered follow-up in its composer", () => value(input, followup))
    const retry = await command("acp-status")
    assert(!retry.busy && !retry.ready && retry.approved === 1 && retry.requests === 3)
    assert(retry.held, "refusing just the follow-up discarded the retained ACP process")
    assert(await value(selection, session) && await shows(dialog, "原会话仍可继续"))
    pass("rejected follow-up restored in the same retained session")
    await reload()
    await wait("live retained conversation after rejected follow-up", async () =>
      await value(input, followup) && await value(selection, session) && await visible(phase("completed")), 12000)
    assert.equal((await command("acp-status")).requests, 3)
    pass("reloaded a rejected follow-up without replaying it or losing the retained session")
    await tap(input)
    await key("Enter", 13)
    await pending("审查")
    await command("acp-approve")
    await wait("desktop accepted the follow-up", () => visible(delivery + '[data-acp-delivery="accepted"]'))
    await fill(input, next)
    await result("has_followup")
    assert(await value(input, next), "late result erased newer draft text")
    assert(await value(selection, session), "retry started a different review")
    assert(!await shows(dialog, "已拒绝本次追问"), "stale rejection visible after successful follow-up")
    await closePanel()
    await openPanel()
    assert(await value(input, next), "newer follow-up draft lost on reopen")
    assert.equal((await command("acp-status")).requests, 4, "typing the next draft must not send")
    await command("acp-end")
    await wait("ended retained ACP session", () => visible(goal))
    const restored = await dom(element(goal) + "?.value")
    const content = restored === review ? "review" : restored === followup ? "follow-up" :
      restored === next ? "next" : restored == null ? "missing" : "other"
    assert(restored === "", "draft after ending a retained review: " + content)
    pass("Kimi review and separately approved follow-up completed in the retained session")

    await fill(goal, draft)
    await tap(consent)
    await tap(goal)
    await key("Tab", 9)
    await key("Tab", 9)
    assert(await dom("document.activeElement === " + element(mode)), "mode selector has focus")
    await key("End", 35)
    await wait("draft mode", () => value(mode, "propose_diff"))
    assert(!await visible(consent + ":checked"), "review disclosure leaked into draft mode")
    assert(await value(goal, draft) && await shows(dialog, "应用差异需要另行确认"))
    await start("起草")
    await command("acp-approve")
    await result("has_diff")
    assert(await buttons(panel, "应用 diff"), "no link to request separate approval")
    pass("Kimi returned a reviewable diff; applying it remains a separate action")

    await fill(goal, draft)
    await start("起草")
    await reloadPending(draft, 6, 3)
  })
}
