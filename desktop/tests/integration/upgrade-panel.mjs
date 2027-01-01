import assert from "node:assert/strict"
import { setTimeout as delay } from "node:timers/promises"
import { wait } from "./installed-chrome-pipe.mjs"

// Distinct replies prove what the local provider actually received after
// each interruption. An earlier visible reply cannot count as a new receipt.
const turns = [
  ["侧栏首问验收", "收到升级后的首问"],
  ["断线前写好的下一问", "收到恢复的草稿"],
  ["浏览器重启后再问", "收到重启后的问题"],
  ["手动重连后再问", "收到手动重连后的问题"],
]

export function upgradeReply(prompt) {
  if (process.env.CMSPARK_TEST_UPGRADE_KIMI === "1") {
    const sample = new Map([
      ["核对编号表格", "| 编号 | 用途 |\n| --- | --- |\n| CM-9214 | 本次核对编号 |\n| QA-8041 | 文件首行编号 |\n\n**折扣**应使用 `return amount - 7`。"],
      ["分支前第二问", "这条回答只在原对话中。"],
      ["分支中修改后的问题", "新分支已单独收到编辑后的问题。"],
    ])
    if (sample.has(prompt.trim())) return { content: sample.get(prompt.trim()), fixtureLabel: "branch-fixture" }
  }
  const turn = turns.find(([question]) => prompt.trim() === question)
  return { content: turn?.[1] ?? "非预期的请求" }
}

export async function verifyUpgrade({ phase, fixture, panel, pipe, base, entry, outcomes, dom, visible,
  field, tap, contains, compose, idle, chat, ask, paste, pass }) {
  const { buttons, click, send } = pipe
  const { desktop } = fixture
  const receipts = count => assert.deepEqual(outcomes, turns.slice(0, count).map(t => t[1]))
  const connected = async () => {
    await wait("saved pairing reconnected", async () => !await visible(field) &&
      await visible('button.cm-chat-model[aria-label^="设置对话模型"]') && await visible("textarea:enabled"), 18000)
    assert.equal(await dom("navigator.serviceWorker.getRegistration().then(r => r?.active?.scriptURL)"), base + entry)
    assert(!await contains("完成扩展更新"))
    console.log("PASS active worker matches production", entry, await dom("chrome.runtime.getManifest().version"))
  }
  // Chrome can report a nonzero offsetWidth for inputs inside closed details.
  const offline = () => wait("offline with saved pairing", async () => await buttons(panel, "重新连接") &&
    await contains("已保存配对") && await dom("!!document.querySelector(" + JSON.stringify(field) + ")?.closest('details:not([open])')"), 16000)
  if (phase === "legacy") {
    await paste()
    if (desktop) {
      await desktop.ready()
      assert((await fixture.command("upgrade-close")).ready)
      await wait("saved pairing available after desktop close", () => buttons(panel, "重新连接"), 16000)
      assert((await fixture.command("upgrade-reopen")).ready)
      await connected()
      await desktop.ready()
      receipts(0)
      pass("GPUI close and reconnect kept the private clipboard untouched")
    }
    return
  }
  await connected()
  if (phase === "intermediate") {
    receipts(0)
    pass("in-place upgrade with the previous worker file still present")
    return
  }
  if (phase === "reopened") {
    // A live socket can precede restoration of the selected conversation.
    // Confirm the actual transcript before interacting with its composer.
    await wait("prior exchange visible after browser restart", async () =>
      await chat(turns[1][0]) && await chat(turns[1][1]) && await idle(), 12000)
    pass("previous question and answer restored after browser restart")
    receipts(2)
    await ask(...turns[2])
    pass("daily browser restart, no new paste or replay")
    await desktop.stop()
    await offline()
    await click(panel, "重新连接")
    await delay(3500)
    await offline()
    receipts(3)
    await desktop.start()
    if (await buttons(panel, "重新连接")) await click(panel, "重新连接")
    await connected()
    await ask(...turns[3])
    receipts(4)
    pass("reconnect with desktop offline, recover and send once")
    return
  }
  receipts(0)
  await ask(...turns[0])
  pass("reopened Chrome with upgraded extension and used the original pairing without a second paste")
  if (!desktop) return
  const [next, answer] = turns[1]
  await tap("textarea")
  await send("Input.insertText", { text: next }, panel)
  const retained = () => dom('document.querySelector("textarea")?.value === ' + JSON.stringify(next))
  await wait("new unsent draft", retained)
  await desktop.stop()
  await offline()
  assert(await retained())
  const start = Date.now()
  await desktop.start()
  await connected()
  console.log("PASS desktop reconnect in", Date.now() - start, "ms")
  assert(await retained())
  receipts(1)
  await compose(next, true)
  await wait("only the next question was sent", async () => await chat(answer) && await chat(next) && await idle(), 16000)
  receipts(2)
  pass("installed app interruption and automatic reconnect kept the unsent draft without resending")
}
