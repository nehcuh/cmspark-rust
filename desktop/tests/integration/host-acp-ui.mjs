// Real production side panel, disposable Rust test host. Only the host fixture
// may approve these exact tasks against its isolated export.py sample.
// Run host-chrome.mjs <test-host> --browser-window --acp. Optional isolated
// reproductions use CMSPARK_TEST_ACP_CASE=conflict|accepted|disconnect.
import assert from "node:assert/strict"
import { setTimeout as delay } from "node:timers/promises"
import { wait } from "./installed-chrome-pipe.mjs"

const review = "请用只读文件工具查看当前目录的 export.py。需求是 discount 应减去 7。只回答首行的完整 QA 编号、原表达式和正确表达式。"
const followup = "请根据刚才的审查再次回答文件首行完整 QA 编号和正确表达式，不再读取文件。"
const draft = "请用只读文件工具查看当前目录的 export.py。目标是让 discount 减去 7。仅为 return 行起草补丁，使用标准统一差异文件头和正确的行号、行数，保留其余内容。"
const next = "这是下一条尚未发送的追问草稿。"

const dialog = '[role="dialog"][aria-label="编程接力 面板"]'
const goal = dialog + ' textarea[placeholder="描述要审查或修改的问题…"]'
const input = dialog + ' input[placeholder^="继续对编程助手说"]'
const consent = dialog + ' input[type=checkbox]'
const agent = dialog + ' select:has(option[value="kimi"])'
const mode = dialog + ' select:has(option[value="propose_diff"])'
const log = dialog + " [data-agent-live-log]"
const delivery = dialog + " [data-acp-delivery]"
const selection = dialog + ' select[aria-label="选择本对话编程提案"]'
const element = selector => "document.querySelector(" + JSON.stringify(selector) + ")"

export function acpSteps({ steps, fixture, pipe, panel, dom, visible, tap, pass, chat, base }) {
  const { click, send, buttons } = pipe
  const scenario = process.env.CMSPARK_TEST_ACP_CASE ?? "full"
  assert(["full", "conflict", "accepted", "disconnect"].includes(scenario), "unknown ACP case")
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
  async function open() {
    await openPanel()
    await wait("Kimi configured for review", async () =>
      await visible(goal) && await value(agent, "kimi") && await value(mode, "review_readonly"))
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
      await shows(delivery, "正在等桌面确认，草稿已保留"))
    await hostReady("ready")
  }
  async function result(field, label) {
    await wait("Kimi " + field, async () => {
      const state = await command("acp-status")
      if (!state.busy && state[field]) return true
      const failure = await dom(element(delivery) + "?.dataset.acpDelivery")
      if (["failed", "stopped", "rejected", "unknown"].includes(failure))
        throw Error(field + " ended with " + failure)
      await delay(300)
    }, 120000)
    await wait("visible completion for " + field, async () =>
      !await visible(delivery) && await shows(log, label))
    assert(await shows(dialog, field === "has_diff" ? "kimi · 起草" : "kimi · 审查"))
    assert(!await shows(dialog, "user_denied") && !await shows(dialog, "已拒绝本次请求"),
      "old refusal remained after successful retry")
    assert(!await shows(log, "QA-") && !await shows(log, "amount"), "private output leaked into side panel")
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
  steps.set("acp", async () => {
    await open()
    await click(panel, "选择…")
    await hostReady("pick")
    await command("acp-pick")
    await wait("bound sample workspace", () => buttons(panel, "更换"))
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
    await result("has_review", "本轮已完成，可继续提问")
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
    await tap(input)
    await key("Enter", 13)
    await pending("审查")
    await command("acp-approve")
    await wait("desktop accepted the follow-up", () => visible(delivery + '[data-acp-delivery="accepted"]'))
    await fill(input, next)
    await result("has_followup", "本轮已完成，可继续提问")
    assert(await value(input, next), "late result erased newer draft text")
    assert(await value(selection, session), "retry started a different review")
    assert(!await shows(dialog, "已拒绝本次追问"), "stale rejection visible after successful follow-up")
    await closePanel()
    await openPanel()
    assert(await value(input, next), "newer follow-up draft lost on reopen")
    assert.equal((await command("acp-status")).requests, 4, "typing the next draft must not send")
    await command("acp-end")
    await wait("ended retained ACP session", () => visible(goal))
    assert(await value(goal, ""), "completed review draft was not cleared")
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
    await result("has_diff", "已收到差异草稿")
    assert(await buttons(panel, "应用 diff"), "no link to request separate approval")
    pass("Kimi returned a reviewable diff; applying it remains a separate action")

    await fill(goal, draft)
    await start("起草")
    await reloadPending(draft, 6, 3)
  })
}
