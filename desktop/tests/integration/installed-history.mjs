// --installed --history-only --steps <new file directly under TEMP>.
// Use a disposable desktop workspace with ONE synthetic title starting with
// 归档测试. Move it to Trash in the desktop before paste, ask, history-restore.
// Check the draft in the desktop. Return to a new chat, then history-trash.
// Restore from the desktop recycle bin, then history-return, quit.
// Drives the visible test extension only. No direct RPCs or desktop writes.
import assert from "node:assert/strict"
import { setTimeout as delay } from "node:timers/promises"
import { wait } from "./installed-chrome-pipe.mjs"

export function historySteps({ steps, pipe, panel, dom, visible, tap, chat, outcomes, pass, page }) {
  const history = ".cm-history-panel"
  const row = history + ' .cm-thread-row:has(.cm-thread-open[title^="归档测试"])'
  const search = history + ' input[aria-label="搜索线程"]'
  const menu = history + ' button[aria-label="整理对话与回收站"]'
  const trash = history + " .cm-thread-management-actions"
  const notice = history + " .cm-thread-mutation-notice"
  const focus = () => pipe.send("Target.activateTarget", { targetId: page.targetId })
  const node = selector => "document.querySelector(" + JSON.stringify(selector) + ")"
  const has = (selector, label) => dom(node(selector) + "?.innerText.includes(" + JSON.stringify(label) + ")")
  const matches = () => dom("[...document.querySelectorAll(" + JSON.stringify(row) +
    ")].filter(el=>el.offsetWidth).map(el=>el.dataset.threadId)")
  const firstMessage = "归档测试"
  let id, requests, stage = 0

  async function manager() {
    await focus()
    if (!await visible(history)) {
      if (await visible(".cm-thread-manager-trigger")) await tap(".cm-thread-manager-trigger")
      else {
        if (!await visible("[data-open-thread-manager]")) await tap(".cm-navigation-toggle")
        await tap("[data-open-thread-manager]")
      }
    }
    await wait("visible history manager", () => visible(search))
  }
  async function setView(inTrash) {
    await manager()
    if (await visible(trash) !== inTrash) {
      await tap(menu)
      const option = inTrash ? "回收站" : "返回对话"
      await wait("history view menu", () => has(".cm-history-menu", option))
      await pipe.click(panel, option)
      await wait("requested history view", async () => await visible(trash) === inTrash)
    }
    // A real search expands matching calendar groups even for older items.
    if (await dom(node(search) + '.value === ""')) {
      await tap(search)
      assert(await dom("document.activeElement === " + node(search)))
      await pipe.send("Input.insertText", { text: firstMessage }, panel)
    }
    assert(await dom(node(search) + ".value === " + JSON.stringify(firstMessage)))
    await delay(300)
    await wait("unique synthetic history entry", async () => (await matches()).length > 0, 13000)
    const ids = await matches()
    assert(ids.length === 1 && !!ids[0], "ambiguous synthetic history entry")
    if (id) assert(ids[0] === id, "conversation identity changed")
    else id = ids[0]
    assert(await visible(row + (inTrash ? ' button[aria-label^="恢复 "]:enabled' : " .cm-thread-open:enabled")))
  }
  async function confirmTrash() {
    await setView(false)
    if (!await visible(row + " [data-thread-delete]")) await tap(row + " .cm-thread-more")
    await tap(row + " [data-thread-delete]:enabled")
    await wait("one recoverable removal", () => has("#cm-delete-description", "将 1 个会话移入回收站"))
    assert(await has("#cm-delete-description", firstMessage))
    assert(await has("#cm-delete-description", "#" + id))
    assert(!await has("#cm-delete-description", "永久删除"))
    await pipe.click(panel, "移入回收站")
    await wait("trash receipt", async () => await has(notice, "已移入回收站 1 个对话") &&
      (await matches()).length === 0 && await pipe.buttons(panel, "撤销删除"), 12000)
  }

  steps.set("history-restore", async () => {
    assert(stage === 0 && outcomes.includes("真实侧栏应答") && await chat("侧栏首问验收"))
    requests = outcomes.length
    await setView(true)
    await tap(row + ' button[aria-label^="恢复 "]:enabled')
    await wait("restore receipt and removed trash row", async () =>
      await has(notice, "已恢复 1 个对话") && (await matches()).length === 0, 12000)
    await setView(false)
    assert.equal(outcomes.length, requests)
    stage = 1
    pass("desktop trash restored from Chrome, same conversation in recent history without sending")
    console.log("WAIT 核对桌面原对话和草稿，返回新对话后执行 history-trash")
  })
  steps.set("history-trash", async () => {
    assert(stage === 1)
    await confirmTrash()
    await pipe.click(panel, "撤销删除")
    await wait("undo receipt", () => has(notice, "已恢复 1 个对话"))
    await setView(false)
    pass("Chrome undo restored the same synthetic thread")
    await confirmTrash()
    await setView(true)
    assert.equal(outcomes.length, requests)
    stage = 2
    pass("Chrome moved the same conversation to trash with no model request")
    console.log("WAIT 在桌面回收站点恢复，核对草稿，然后执行 history-return")
  })
  steps.set("history-return", async () => {
    assert(stage === 2)
    await manager()
    await wait("desktop restore removed the Chrome trash entry", async () =>
      await visible(trash) && (await matches()).length === 0, 12000)
    await setView(false)
    await tap(row + " .cm-thread-open:enabled")
    await wait("restored conversation opened with original message", async () =>
      !await visible(history) && await chat(firstMessage), 15000)
    assert.equal(outcomes.length, requests)
    stage = 3
    pass("desktop restore reflected in Chrome, same ID and original message, no model replay")
  })
}
