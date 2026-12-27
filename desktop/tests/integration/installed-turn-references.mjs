// --installed --turn-references [--expire] --steps <new TEMP file>.
// Uses the isolated seq3 workspace (change-2 and rule-1) and fixture on 19733.
// One command per line: paste, init, review, both, edit, [expire], send, next, quit.
// With --remove-material, run prepareRemoval after next, remove rule-1 in
// this test workspace's desktop knowledge list, then run removed before quit.
// --guide instead uses an empty test workspace and the README's recommended
// skill. Run diagnose BEFORE clicking Pair in the desktop (it copies a safe
// summary), then paste, init, review, clear, blocked. Allow local files for
// this receiver on desktop → granted, send, next, logs. Close the connection
// on desktop → offline, reopen → reconnect, revoke and rotate → revoked, quit.
// Only visible side panel controls. Never inject records, read storage or log prompts.
import assert from "node:assert/strict"
import { readFileSync } from "node:fs"
import { setTimeout as delay } from "node:timers/promises"
import { wait } from "./installed-chrome-pipe.mjs"

const guide = process.argv.includes("--guide")
const title = guide ? "会议决议与行动项" : "change-2"
const markers = guide ? JSON.parse(readFileSync(new URL("../../assets/catalog/v1.json", import.meta.url), "utf8"))
  .skills.find(s => s.name === title).steps : ["Q-521"]
const question = guide ? "用会议决议与行动项整理这次安排，周五前由小林交初稿" : "请概括 change-2 和 rule-1 的重点"
const edited = guide ? question : question + "，用一句话回答"
const follow = "请回复一声你好"
const selected = guide ? "行动项：小林在周五前交初稿。" : "仅收到所选出行清单"
const ordinary = "你好，本轮没有附加资料"
const greeting = "只回复一句『已连接』"

// Check the actual reference array, not the titles in the user's question.
// The fixed answer contains no excerpt, so a later marker means a real leak.
export function referenceReply(request, messages) {
  const body = JSON.stringify(request)
  const separator = "\n\n本轮用户请求\n"
  const frames = messages.filter(s => s.includes("以下是本轮选中的本机资料"))
  const hasOther = ["H-923", "白帆秋季", "test-conflict", "checkout", "refund", "LOOPBACK_VISIBLE_TEXT"]
    .some(marker => body.includes(marker))
  const user = s => messages.some((text, i) => request.messages[i].role === "user" &&
    text.split(separator).at(-1).trim() === s)
  if (guide && !hasOther && user(greeting) && !user(edited) && !frames.length &&
      !markers.some(marker => body.includes(marker))) return { content: "已连接" }
  if (!hasOther && user(edited) && (!guide || !body.includes(greeting))) {
    if (user(follow) && !frames.length && !markers.some(marker => body.includes(marker)) &&
        messages.some((text, i) => request.messages[i].role === "assistant" && text.includes(selected))) {
      return { content: ordinary }
    }
    if (!user(follow) && frames.length === 1 && frames[0].endsWith(separator + edited)) {
      let docs
      try { docs = JSON.parse(frames[0].slice(frames[0].indexOf("\n") + 1, frames[0].indexOf(separator))) } catch {}
      if (Array.isArray(docs) && docs.length === 1 && docs[0]?.kind === (guide ? "skill" : "knowledge") &&
          docs[0].title === title && markers.length > 0 &&
          markers.every(marker => docs[0].body?.includes(marker) && body.split(marker).length === 2)) {
        return { content: selected }
      }
    }
  }
  process.exitCode = 1
  return { content: "问题、对话历史或本次引用范围不符" }
}

export function referenceSteps({ steps, pipe, panel, page, dom, tap, visible, chat, idle, compose, outcomes, pass }) {
  const before = []
  const check = (...expected) => assert.deepEqual(outcomes, [...before, ...expected])
  const toggle = 'button[aria-label="对话上下文"]'
  const menu = '[role="dialog"][aria-label="对话上下文"]'
  const control = name => menu + ' [data-testid="context-' + name + '"]'
  const node = selector => "document.querySelector(" + JSON.stringify(selector) + ")"
  const submit = control("submit")
  const reason = control("reason")
  const focus = () => pipe.send("Target.activateTarget", { targetId: page.targetId })
  const draft = text => dom(node("textarea") + "?.value === " + JSON.stringify(text))
  const rows = () => dom("[...document.querySelectorAll(" +
    JSON.stringify(menu + ' input[data-testid^="context-choice-"]') +
    ")].map(e=>({label:e.closest('label').innerText,id:e.dataset.testid,checked:e.checked}))")
  const open = async () => {
    if (!await visible(menu)) await tap(toggle)
    await wait("current turn controls", () => visible(control("match")))
  }
  const close = async () => {
    await tap(toggle)
    await wait("closed context menu", async () => !await visible(menu))
  }
  let choice
  async function verifySelection() {
    await wait("only checked " + title, async () => {
      const items = await rows()
      return items.filter(r => r.checked).length === 1 &&
        items.some(r => r.id === choice && r.checked && r.label.includes(title)) &&
        (guide || items.some(r => !r.checked && r.label.includes("rule-1")))
    })
    check()
  }
  async function type(previous, value) {
    await focus()
    await tap("textarea")
    assert(await draft(previous))
    assert(await dom("document.activeElement === " + node("textarea")))
    if (previous) await pipe.send("Input.dispatchKeyEvent", { type: "rawKeyDown", commands: ["SelectAll"] }, panel)
    await pipe.send("Input.insertText", { text: value }, panel)
    await wait("visible question", () => draft(value))
    await delay(300)
  }
  async function recheck(label) {
    await focus()
    await verifySelection()
    await wait("stale review blocks send", () => dom(node(submit) + "?.disabled"))
    console.log("REVIEW blocked",await dom(node(reason)+"?.innerText"))
    await tap(control("match"))
    await delay(550)
    console.log("REVIEW rechecked",await dom(node(reason)+"?.innerText"),"disabled",await dom(node(submit)+"?.disabled"))
    await wait("new confirmation needed for " + label, () => dom(
      node(submit) + "?.disabled === false && " + node(reason) + "?.innerText.includes(" + JSON.stringify(label) + ")"))
    await verifySelection()
    assert(await draft(edited))
  }

  steps.set("init", async () => {
    if (guide && outcomes.length) {
      assert.deepEqual(outcomes, ["已连接"])
      before.push("已连接")
      pass("the separate desktop README greeting received its expected response")
    }
    await focus()
    await wait("paired composer", () => visible("textarea"))
    if (await pipe.buttons(panel, "开始第一则对话")) await pipe.click(panel, "开始第一则对话")
    else {
      if (await visible(".cm-thread-manager-trigger")) await tap(".cm-thread-manager-trigger")
      else {
        if (!await visible("[data-open-thread-manager]")) await tap(".cm-navigation-toggle")
        await tap("[data-open-thread-manager]")
      }
      await tap('.cm-history-panel button[title="新建对话"]')
    }
    await wait("blank conversation", async () => !await visible(".cm-history-panel") &&
      !await pipe.buttons(panel, "开始第一则对话") && await visible(toggle) &&
      await dom(node(toggle) + '?.title.startsWith("对话上下文")') && await draft(""))
    await type("", question)
    pass("started a new conversation and drafted a question")
  })
  steps.set("review", async () => {
    assert(await draft(question))
    await open()
    await tap(control("match"))
    const items = await wait("recommended references", async () => {
      const list = await rows()
      const names = guide ? [title] : ["change-2", "rule-1"]
      return names.every(name => list.some(r => r.label.includes(name))) && list
    })
    assert(items.every(r => !r.checked))
    choice = items.find(r => r.label.includes(title)).id
    assert(/^context-choice-\d+$/.test(choice))
    await tap(menu + ' [data-testid="' + choice + '"]')
    await verifySelection()
    await close()
    await open()
    await verifySelection()
    pass("closing and reopening retained only " + title + " at " + choice)
  })
  steps.set("both", async () => {
    await close()
    await tap('[data-testid="context-resume"]')
    const summary = '[data-testid="context-summary"]'
    await wait("inline review", () => visible(summary))
    await open()
    await verifySelection()
    const other = (await rows()).find(r=>r.label.includes("rule-1"))
    await tap(menu + ' [data-testid="' + other.id + '"]')
    await tap(menu + ' [data-testid="' + choice + '"]')
    await close()
    await wait("inline removed old choice", () => dom(node(summary) + '?.innerText.includes("rule-1") && !' +
      node(summary) + '?.innerText.includes("change-2")'))
    await open()
    await tap(control("clear"))
    await close()
    await wait("inline dropped cleared selection", async () => !await visible(summary) && !await visible('[data-testid="context-submit"]'))
    assert.equal(outcomes.length,0)
    pass("inline review followed changes and clearing in popover")
    await steps.get("review")()
  })
  steps.set("edit", async () => {
    await close()
    await type(question, edited)
    await open()
    await recheck("问题已修改")
    pass("edited question rechecked with choice intact and no send")
  })
  if (process.argv.includes("--expire")) steps.set("expire", async () => {
    console.log("WAIT real 92-second expiry")
    await delay(92000)
    await recheck("90 秒")
    pass("expired review required confirmation and preserved the same selection")
  })
  steps.set("send", async () => {
    await verifySelection()
    assert(await draft(edited))
    if (guide) {
      assert(await dom(node(submit) + "?.closest('fieldset').innerText.includes('本机 · fixture · http://127.0.0.1:19733')"))
    }
    await tap(submit)
    await wait("reference answer", async () => outcomes.length > before.length && await idle() && await chat(selected), 18000)
    check(selected)
    await open()
    assert(!await visible(control("summary")) && !await visible(submit))
    await close()
    pass("one request with just " + title + ", one-turn selection cleared")
  })
  steps.set("next", async () => {
    check(selected)
    await compose(follow)
    await wait("ordinary reply", async () => outcomes.length >= before.length + 2 && await idle() && await chat(ordinary), 18000)
    check(selected, ordinary)
    pass("same conversation retained history without carrying over material")
  })
  if (guide) {
    steps.delete("both")
    steps.delete("edit")
    steps.delete("expire")
    const contains = text => dom("document.body.innerText.includes(" + JSON.stringify(text) + ")")
    const connected = () => visible(".cm-rail-connected")
    const button = text => pipe.buttons(panel, text)
    async function diagnostics(paired) {
      await focus()
      await wait("offline pairing and diagnostics", async () => !await connected() &&
        await button("复制诊断摘要") && (paired ? await button("重新连接") && await contains("已保存配对") :
          await visible('[data-testid="pairing-code-banner"]') && !await button("重新连接")), 18000)
      assert(!await contains("查看日志") && !await contains("Companion"))
      await pipe.click(panel, "复制诊断摘要")
      await wait("visible copy receipt", () => contains("已复制扩展版本、连接和配对状态。"))
      pass("diagnostic copy receipt with " + (paired ? "a saved pairing" : "no pairing"))
    }
    steps.set("diagnose", () => diagnostics(false))
    steps.set("clear", async () => {
      await verifySelection()
      await tap(control("clear"))
      await wait("cleared reference", async () => !await visible(submit) && !await visible(control("summary")))
      assert(await draft(question))
      check()
      await close()
      pass("clear this turn kept the full README question and sent nothing")
      await steps.get("review")()
    })
    steps.set("blocked", async () => {
      await focus()
      await open()
      await verifySelection()
      const warning = control("disclosure")
      await wait("local-file permission and recheck instructions", async () =>
        await visible(warning) && await dom(node(warning) + "?.innerText.includes('本机文件') && " +
          node(warning) + "?.innerText.includes('重新核对') && " +
          node(submit) + "?.disabled === true && " + node(control("match")) + "?.disabled === false && " +
          node(control("clear")) + "?.disabled === false"))
      assert(await draft(question))
      check()
      pass("unapproved local files blocked send but kept the question and selected skill")
    })
    steps.set("granted", async () => {
      await focus()
      await open()
      await verifySelection()
      assert(await draft(question))
      assert(await dom(node(submit) + "?.disabled === true"))
      await tap(control("match"))
      await wait("approved receiver ready for explicit confirmation", async () =>
        !await visible(control("disclosure")) && await dom(node(submit) + "?.disabled === false"))
      await delay(550)
      await verifySelection()
      assert(await draft(question))
      check()
      pass("rechecking after approval preserved the question and selection without sending")
    })
    steps.set("logs", async () => {
      await focus()
      check(selected, ordinary)
      const section = 'section[data-settings-destination="connection-maintenance"]:not([hidden])'
      const toggleLogs = section + ' button.cm-settings-text-link[aria-expanded]'
      const logBar = '#cm-settings-logs[role="region"][aria-label="侧栏日志"]'
      const closeLogs = logBar + ' button[aria-label="关闭日志"]'
      const closeSettings = '.cm-settings-panel button[aria-label="关闭设置"]'
      await tap('button.cm-open-settings[aria-label="设置"]')
      await tap('button[data-settings-open-category="connection"]')
      await tap('button[data-settings-open-destination="connection-maintenance"]')
      await wait("log control in connection settings", () => visible(toggleLogs))
      // Check the panel and focus only. Never read any log text.
      await tap(toggleLogs)
      await wait("visible log region and focused close button", async () => await visible(logBar) &&
        await dom("document.activeElement === " + node(closeLogs)))
      await tap(closeLogs)
      await wait("log control refocused", async () => !await visible(logBar) &&
        await dom("document.activeElement === " + node(toggleLogs)))
      await tap(closeSettings)
      await wait("return to the same conversation", async () => !await visible(closeSettings) &&
        await visible("textarea") && await chat(ordinary))
      check(selected, ordinary)
      pass("opened and closed the log region from connection settings, focus restored, same conversation")
    })
    steps.set("offline", async () => {
      await diagnostics(true)
      check(selected, ordinary)
    })
    steps.set("reconnect", async () => {
      await focus()
      if (!await connected() && await button("重新连接")) await pipe.click(panel, "重新连接")
      await wait("saved pairing resumed without another paste", async () => await connected() &&
        !await button("复制诊断摘要") && await visible("textarea"), 25000)
      check(selected, ordinary)
      pass("saved pairing reconnected with no paste or duplicate model request")
    })
    steps.set("revoked", async () => {
      await focus()
      await wait("offline after desktop key rotation", async () => !await connected() && await button("复制诊断摘要"), 18000)
      if (await button("重新连接")) await pipe.click(panel, "重新连接")
      await delay(1800)
      await wait("old pairing could not reconnect", async () => !await connected() && await button("复制诊断摘要") &&
        (await button("重新连接") || await visible('[data-testid="pairing-code-banner"]')), 18000)
      check(selected, ordinary)
      pass("after desktop revocation the old pairing remained offline with diagnostics and no new requests")
    })
    return
  }
  if (process.argv.includes("--remove-material")) {
    steps.set("prepareRemoval", async () => {
      await type("",question)
      await open()
      await tap(control("match"))
      const item = await wait("choose rule-1", async () => (await rows()).find(r=>r.label.includes("rule-1")))
      await tap(menu + ' [data-testid="' + item.id + '"]')
      await wait("one chosen", () => dom(node(submit) + '?.disabled === false'))
      await close()
      pass("ready to remove rule-1 from desktop")
    })
    steps.set("removed", async () => {
      await focus()
      await open()
      await wait("retained choice", () => visible(control("summary")))
      await tap(submit)
      await wait("the removed item is named and sending is blocked", () => dom(
        node(reason) + '?.innerText.includes("rule-1") && ' + node(reason) + '?.innerText.includes("移除") && ' +
        node(submit) + '?.disabled === true'))
      assert(!(await rows()).some(item=>item.checked))
      assert(await draft(question))
      await delay(900)
      assert.deepEqual(outcomes,[selected,ordinary])
      pass("removed rule-1 named, draft preserved and no third request")
    })
  }
}
