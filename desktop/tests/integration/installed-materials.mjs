// Installed desktop + freshChrome only. Use the production side panel UI, the
// disposable model, and the same selected records as the native pilot tests.
// --installed --materials --pilot-ui in an empty isolated profile:
// paste ask manual import-materials review-materials check-conflict
// prepare-s6 review-s6 check-absent supplement-s6 recheck-s6 check-supplement
// prepare-s7 review-s7 check-complete revise check-stale recheck check-mismatch quit
// With --impacts, add delete-conflict after check-conflict and
// edition-test conflict-test trim-test restore-test after check-complete, before revise.
// Use the desktop to confirm each review or recheck. Nothing here grants access.
import assert from "node:assert/strict"
import { mkdtemp, readFile, rmdir, unlink, writeFile } from "node:fs/promises"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { setTimeout as delay } from "node:timers/promises"
import { wait } from "./installed-chrome-pipe.mjs"

const fixture = new URL("../../../docs/design/multi-agent-pilot.json", import.meta.url)
const names = ["change-2", "rule-1", "test-2", "test-conflict"]
const prompt = "核对退款覆盖验收"
const answer = "已收到核对结果，请查看任务板。"
const knowledge = '.cm-context-panel[data-panel="knowledge"]'
const board = '.cm-context-panel[data-panel="board"]'
const sheet = '[role="dialog"][aria-label="确认导入知识"]'
const viewer = '[role="dialog"][aria-label="查看知识"]'
const actions = viewer + " > div > div:last-child"
const boxes = knowledge + ' input[title="勾选后参与本对话"]'
const chatCard = '[aria-label="本轮材料核对记录"][data-testid="material-check"]'
const boardCard = board + ' [aria-label="当前材料核对"][data-testid="material-check"]'
const pass = label => console.log("PASS", label)
const element = s => "document.querySelector(" + JSON.stringify(s) + ")"

export function addMaterialSteps(steps, { panel, pipe, dom, tap, visible, contains, compose, outcomes, idle }) {
  const { send, click } = pipe
  const pilot = process.argv.includes("--materials") && process.argv.includes("--pilot-ui") &&
    !process.argv.some(arg => ["--fleet", "--sequential", "--progress-only", "--visual"].includes(arg))
  const impacts = pilot && process.argv.includes("--impacts")
  const ids = new Map()
  const panelCommand = (method, params = {}) => send(method, params, panel)
  const button = name => click(panel, name)
  const row = name => {
    const id = ids.get(name)
    assert(id && /^[A-Za-z0-9_.:-]+$/.test(id), "expected fixture document")
    return knowledge + ' [data-knowledge-id="' + id + '"]'
  }
  const text = selector => dom(element(selector) + '?.innerText?.replace(/\\s+/g," ") || ""')
  const current = (where, status) => where + '[data-status="' + status + '"]'
  const documents = async () => (JSON.parse(await readFile(fixture, "utf8"))).materials
  let start = -1
  let beforeEdit = -1
  let sentFor = ""
  let phase = ""
  let reviewStarted = 0

  // Read real CSS dimensions. Do not resize the document or emulate a device.
  async function narrowCard(selector, label) {
    const size = await dom(`(() => {
      const card = ${element(selector)}, box = card.getBoundingClientRect()
      return { width: innerWidth, height: innerHeight, layered: !!card.closest('[data-navigation-mode="layered"]'),
        fits: box.width > 0 && box.left >= -1 && box.right <= innerWidth + 1 &&
          card.scrollWidth <= card.clientWidth + 1 }
    })()`)
    console.log("VIEWPORT", label, size.width, size.height, "fits", size.fits)
    assert(size.layered && size.width > 0 && size.width <= 480 && size.fits, "narrow side panel card")
  }
  async function closePanel() {
    const close = '.cm-context-panel button[aria-label="收起面板"]'
    if (await visible(close)) await tap(close)
    await wait("context panel closed", async () => !await visible(".cm-context-panel"))
  }
  async function navigation() {
    if (!await visible(".cm-nav-tools > summary")) await tap('button[aria-label="打开工作区导航"]')
    await wait("side panel navigation", () => visible(".cm-nav-tools > summary"))
  }
  async function open(name) {
    const selector = name === "知识" ? knowledge : board
    if (await visible(selector)) return
    await closePanel()
    await navigation()
    if (!await visible(".cm-nav-tools[open] > summary")) await tap(".cm-nav-tools > summary")
    await tap('.cm-nav-tools button[title^="' + (name === "知识" ? "导入文档" : "跟踪对话") + '"]')
    await wait(name + " panel", () => visible(selector))
  }
  async function replace(selector, value) {
    await tap(selector)
    assert(await dom("document.activeElement === " + element(selector)))
    await panelCommand("Input.dispatchKeyEvent", { type: "rawKeyDown", commands: ["SelectAll"] })
    await panelCommand("Input.insertText", { text: value })
    await wait("edited visible fixture field", () => dom(element(selector) + "?.value === " + JSON.stringify(value)))
  }
  const existing = name => dom(
    '[...document.querySelectorAll(' + JSON.stringify(knowledge + " [data-knowledge-id]") +
    ')].find(r=>r.offsetWidth && r.children[1]?.firstElementChild?.firstChild?.textContent.trim()===' +
    JSON.stringify(name) + ')?.dataset.knowledgeId')
  async function chooseFiles(files) {
    // Intercept the chooser only for the real knowledge-import button. Pass
    // only synthetic files to its own file input, never to the composer.
    const input = knowledge + ' input[type="file"][accept=".txt,.md,.markdown"]'
    assert(await dom("document.querySelectorAll(" + JSON.stringify(input) + ").length === 1"))
    await panelCommand("Page.setInterceptFileChooserDialog", { enabled: true })
    try {
      await button("导入文本")
      const { root } = await panelCommand("DOM.getDocument")
      const { nodeId } = await panelCommand("DOM.querySelector", { nodeId: root.nodeId, selector: input })
      assert(nodeId)
      await panelCommand("DOM.setFileInputFiles", { nodeId, files })
    } finally { await panelCommand("Page.setInterceptFileChooserDialog", { enabled: false }) }
  }
  async function importOne(name, doc) {
    await wait("preview " + name, async () => await visible(sheet) && (await text(sheet + " pre")).includes(doc.revision))
    const title = sheet + " input:first-of-type"
    if (!await dom(element(title) + "?.value === " + JSON.stringify(name))) await replace(title, name)
    assert(!await dom(element(sheet + ' input[type="checkbox"]') + "?.checked"))
    await button("确认导入")
    const id = await wait("imported row " + name, () => existing(name), 12000)
    assert(![...ids.values()].includes(id))
    ids.set(name, id)
    pass("imported " + name + " from visible preview")
  }
  async function select(list) {
    await open("知识")
    if (!await visible(boxes)) await button("按需")
    for (const name of ids.keys()) {
      const selector = row(name) + ' input[title="勾选后参与本对话"]'
      await wait("selectable " + name, () => visible(selector))
      const selected = () => dom(element(selector) + "?.checked")
      if (await selected() !== list.includes(name)) await tap(selector)
      await wait("chosen state " + name, async () => await selected() === list.includes(name))
    }
    await delay(300)
    const selected = await dom('[...document.querySelectorAll(' + JSON.stringify(boxes + ":checked") +
      ')].map(e=>e.closest("[data-knowledge-id]").dataset.knowledgeId)')
    assert.deepEqual(selected.sort(), list.map(name => ids.get(name)).sort())
    await closePanel()
  }
  async function importMaterials() {
    assert(!ids.size)
    await open("知识")
    await panelCommand("Page.enable")
    const docs = await documents()
    if (process.argv.includes("--sequential")) {
      // Distinctive canaries appear only in their own local input. The
      // receiving fixture checks the whole model payload, including tools.
      docs["change-2"] = {revision:"r2",text:"青松春季出行清单。车次 Q-521，午餐素食 2 份。"}
      docs["rule-1"] = {revision:"p1",text:"白帆秋季出行清单。住宿 H-923，标准间 3 间。"}
    }
    const temp = await mkdtemp(join(tmpdir(), "cmspark-selected-materials-"))
    const files = []
    const before = outcomes.length
    try {
      for (const name of names) {
        const file = join(temp, name + ".txt")
        await writeFile(file, JSON.stringify(docs[name]), { flag: "wx", mode: 0o600 })
        files.push(file)
      }
      await chooseFiles(files)
      for (const name of names) {
        await importOne(name, docs[name])
        assert.equal(outcomes.length, before, "preview and import must not call a model")
      }
    } finally {
      for (const file of files) await unlink(file)
      await rmdir(temp)
    }
    await select(process.argv.includes("--sequential") ? ["change-2"] : names)
    assert.equal(outcomes.length, before, "manual selection must not call a model")
    if (process.argv.includes("--sequential")) {
      pass("first task selected only change-2")
      return
    }
    phase = "S5"
    pass("S5 manually selected exactly four materials")
  }

  async function review(expected) {
    assert.equal(phase, expected)
    if (sentFor !== expected) {
      await closePanel()
      if (expected === "supplemented") assert.deepEqual(outcomes.slice(start), ["cooperation_plan", answer])
      start = outcomes.length
      sentFor = expected
      if (pilot) reviewStarted = performance.now()
      await compose(prompt)
    }
    console.log("WAIT", expected, "如桌面端要求确认本轮材料，请核对后手动处理")
    await wait("material tool offered", () => outcomes.length > start, 95000)
    assert.equal(outcomes[start], "cooperation_plan")
    console.log("WAIT desktop confirm", expected, "核对测试覆盖，不启动子任务")
  }
  async function check(expected, status) {
    assert.equal(phase, expected)
    assert(start >= 0)
    const chat = current(chatCard, status)
    await wait(expected + " model receipt", () => outcomes.length >= start + 2, 95000)
    assert.deepEqual(outcomes.slice(start), ["cooperation_plan", answer])
    await wait(expected + " visible chat card", async () => await contains(answer) && await visible(chat), 12000)
    const prove = async where => {
      const receipt = await text(where)
      assert.match(receipt, /不代表已批准发布/)
      if (expected === "S5") {
        assert.match(receipt, /目标 r2.*refund.*结果冲突.*通过.*test-2.*t2.*失败.*test-conflict.*t4/)
      } else if (expected === "S6") {
        assert.match(receipt, /目标 r2.*本次所选资料缺少测试记录.*是否已执行测试仍需确认/)
        for (const name of ["checkout", "refund"]) assert.match(receipt, new RegExp(name + ".*缺少通过记录"))
        assert.doesNotMatch(receipt, /记录为失败|test-2|test-conflict|各项均有通过记录/)
      } else if (expected === "S7" || expected === "supplemented") {
        assert.match(receipt, /目标 r2.*各项均有通过记录/)
        assert(!receipt.includes("test-conflict"))
      } else {
        assert.match(receipt, /目标 r3.*测试版本不匹配.*r2.*不能作为 r3/)
      }
    }
    await prove(chat)
    if (pilot) await narrowCard(chat, expected + " chat")
    const card = current(boardCard, status)
    if (!await visible(card)) {
      // An incoming final message can still move the card under the mouse.
      // Wait for the visible control to settle, then make exactly one click.
      const link = chat + " button"
      let last
      await wait(expected + " stable board link", async () => {
        if (!await idle() || !await visible(link)) return false
        const box = await dom(`(() => {
          const e = ${element(link)}
          if (e?.textContent.trim() !== "查看当前任务板" || e.disabled) return null
          const r = e.getBoundingClientRect()
          return [r.x, r.y, r.width, r.height].join(",")
        })()`)
        const stable = !!box && box === last
        last = box
        return stable
      })
      await tap(link)
    }
    await wait(expected + " current board", () => visible(card))
    await prove(card)
    const sources = card + " > details:last-of-type"
    if (!await visible(sources + "[open]")) await tap(sources + " > summary")
    await wait("visible source list", () => visible(sources + "[open] > div"))
    const evidence = await text(sources)
    assert.match(evidence, /rule-1.*版本 p1/)
    if (expected === "S6") {
      assert.match(evidence, /核对来源（2 份）/)
      assert.doesNotMatch(evidence, /测试构建|test-2|test-conflict/)
      assert.match(await text(board), /待补测试记录/)
      assert.match(await text(card), /选择资料/)
    } else {
      assert.match(evidence, /test-2.*版本 t2.*测试构建 r2/)
    }
    if (expected === "supplemented") {
      assert.match(evidence, /核对来源（3 份）/)
      assert.doesNotMatch(await text(board), /待补测试记录/)
    }
    assert.match(evidence, expected === "revised" ? /change-2.*版本 r3/ : /change-2.*版本 r2/)
    if (expected === "S5") assert.match(evidence, /test-conflict.*版本 t4/)
    else assert.doesNotMatch(evidence, /test-conflict|版本 t4/)
    if (pilot) {
      await narrowCard(card, expected + " board with sources")
      if (expected === "S5" || expected === "revised") {
        const name = expected === "S5" ? "test-conflict" : "test-2"
        const link = card + ' button[aria-label^="查看原件 ' + name + '"]'
        await wait("per-item original link",()=>visible(link))
        await tap(link)
        await wait("matching document body and revision",async()=>await visible(viewer) &&
          (await text(viewer)).includes("读取时正文与核对记录一致") &&
          (await text(viewer)).includes((await documents())[name].text))
        assert(!await visible(viewer + " textarea"))
        await pipe.click(panel,"返回任务板")
        await wait("back to live receipt",()=>visible(card))
        pass(expected + " opened exact original read-only, matched digest, returned to current board without sending")
      }
      console.log("WALL_MS", expected, Math.round(performance.now() - reviewStarted), "compose through board check including desktop approval and operator pauses")
    }
    assert.deepEqual(outcomes.slice(start), ["cooperation_plan", answer])
    pass(expected + " chat and task board " + status + ", no release approval or extra model calls")
  }
  async function freshConversation() {
    await closePanel()
    if (await visible(".cm-header-new")) await tap(".cm-header-new")
    else { await navigation(); await tap(".cm-nav-new") }
    await wait("new conversation without old receipt", async () => await visible("textarea") &&
      !await visible(chatCard) && !await contains(answer))
  }
  async function prepareS7() {
    await freshConversation()
    await select(names.slice(0, 3))
    phase = "S7"
    pass("S7 separately selected only the change, rule and passing test")
  }
  const field = viewer + " textarea"
  const close = actions + " > button:nth-last-child(3)"
  async function openFixture(name, expected) {
    await open("知识")
    await wait("matching imported fixture", async () => await existing(name) === ids.get(name))
    await tap(row(name) + " > div:nth-child(2)")
    await wait("editable original", async () => await visible(field) &&
      await dom(element(viewer + " input") + ".value === " + JSON.stringify(name)))
    assert.deepEqual(JSON.parse(await dom(element(field) + ".value")), expected)
    assert.equal(await text(close), "关闭")
  }
  // Only the fixture editor or that same fixture's delete menu may show this
  // side-panel JS confirm. Never act on desktop permissions or model approvals.
  async function confirmFixture(selector, label) {
    await wait("fixture " + label + " button", () => visible(selector))
    assert.equal(await text(selector), label)
    await Promise.all([
      tap(selector),
      delay(200).then(() => wait("fixture confirmation", () => panelCommand("Page.handleJavaScriptDialog", { accept: true })
        .then(() => true, () => false), 3500)),
    ])
  }
  async function editFixture(name, previous, next) {
    await openFixture(name, previous)
    const revised = JSON.stringify(next)
    await replace(field, revised)
    await confirmFixture(actions + " > button:last-child", "保存")
    await delay(400)
    if (await visible(viewer)) await tap(close)
    await wait("editor closed", async () => !await visible(viewer))
    await tap(row(name) + " > div:nth-child(2)")
    await wait("saved " + name + " original", () => dom(element(field) + "?.value?.trim() === " + JSON.stringify(revised)))
    await tap(close)
    await closePanel()
  }
  async function revise() {
    assert.equal(phase, "S7")
    if (impacts && await visible(current(boardCard, "stale_input")))
      assert.match(await text(boardCard), /各项判断未变/)
    else assert(await visible(current(boardCard, "materials_complete")))
    beforeEdit = outcomes.length
    if (!process.argv.includes("--fleet"))
      assert.deepEqual(outcomes.slice(start), ["cooperation_plan", answer])
    const docs = await documents()
    await editFixture("change-2", docs["change-2"], docs["change-3"])
    phase = "revised"
    pass("S7 edited and reopened the original change document, r2 → r3")
  }
  async function stale() {
    assert.equal(phase, "revised")
    await open("任务板")
    await button("刷新")
    const card = current(boardCard, "stale_input")
    await wait("revised input invalidated", () => visible(card))
    const receipt = await text(card)
    assert.match(receipt, /原目标 r2.*原结论已失效.*A 变更清单、D 汇总.*再次确认/)
    assert.doesNotMatch(receipt, /r3|B 测试记录|C 验收规则|各项均有通过记录/)
    if (impacts) console.log("IMPACT_CARD", JSON.stringify({ case: "whole", text: receipt }))
    assert(beforeEdit >= 0)
    assert.equal(outcomes.length, beforeEdit, "editing an original must not start another model request")
    pass("S7 only A and D invalidated, no automatic recheck or new input disclosed")
  }
  // Work only on the visible board of the current thread. The chat receipt
  // must keep the status that was delivered before the user's edit.
  async function checkImpact(refund, restored = false) {
    const history = current(chatCard, phase === "S5" ? "conflict" : "materials_complete")
    await wait("original receipt still visible in chat", () => visible(history))
    await open("任务板")
    await button("刷新")
    const card = current(boardCard, "stale_input")
    const complete = current(boardCard, "materials_complete")
    const item = name => card + ' [data-item="' + name + '"]'
    await wait("current per-item impact " + refund, async () =>
      (restored && await visible(complete)) || (await visible(card) &&
      await dom(element(item("refund")) + "?.dataset.impact === " + JSON.stringify(refund))))
    if (await visible(card)) {
      const pairs = await dom('[...document.querySelectorAll(' + JSON.stringify(card + " [data-impact]") +
        ')].map(e=>[e.dataset.item,e.dataset.impact]).sort()')
      const edition = refund === "reference"
      const revision = { reference: "t6", conflict: "t5", lost: "t3" }[refund]
      assert.deepEqual(pairs, [["checkout", revision ? "reference" : "unchanged"], ["refund", refund]])
      assert.match(await text(card), /不代表已批准发布/)
      if (edition) {
        assert.match(await text(card), /各项判断未变.*已有记录无需取舍/)
        assert.doesNotMatch(await text(card), /仅需重核|待核实的冲突|需补证/)
        assert.match(await text(item("refund")), /仅更新出处.*原判通过.*t2.*当前通过 · t6/)
      } else if (!restored) {
        assert.match(await text(card), /仅需重核 1 项/)
        if (refund === "conflict") {
          assert.match(await text(card), /待核实的冲突 1 项.*复测/)
          assert.match(await text(item("refund")), /当前通过 · t5.*当前失败 · t5/)
        } else if (refund === "lost") {
          assert.match(await text(card), /已有记录无需取舍.*需补证 1 项/)
          assert.doesNotMatch(await text(item("refund")), /当前通过|当前失败/)
        } else {
          assert.match(await text(card), /已有记录无需取舍.*当前通过 · t2.*不能据此确认修复/)
        }
        assert(await visible(item("refund")), "the affected item should be visible without expanding unchanged items")
        const reason = { changed: "判断已改变", conflict: "出现冲突", lost: "依据已缺失" }[refund]
        const prior = phase === "S5" ? "冲突" : "通过"
        assert.match(await text(item("refund")), new RegExp("refund.*" + reason + ".*原判" + prior + ".*test-2.*t2"))
      }
      // Chrome can lay out a closed <details> subtree while suppressing
      // painting with content-visibility. offsetWidth alone is insufficient.
      const folded = () => dom(`(() => {
        const row = ${element(item("checkout"))}
        return { open: row.closest("details")?.open, painted: row.checkVisibility() }
      })()`)
      const initial = await folded()
      if (revision) {
        assert(initial.painted && await visible(item("checkout")), "replacement references should be visible")
        assert.match(await text(item("checkout")), new RegExp("仅更新出处.*t2.*当前通过 · "+revision))
      } else {
        assert.deepEqual(initial, { open: false, painted: false }, "unchanged item should be folded initially")
        await tap(card + ' details:not([open]):has([data-item="checkout"]) > summary')
        await wait("expand the retained item", async () => {
          const after = await folded()
          return after.open && after.painted && await visible(item("checkout"))
        })
      }
      assert.match(await text(item("checkout")), /checkout.*判断未变.*原判通过.*test-2.*t2/)
      assert.doesNotMatch(await text(card), /各项均有通过记录|test-conflict|复测失败|同时有通过和失败记录|只运行了构建/)
      await narrowCard(card, phase + " " + refund)
      if (!restored && !edition) console.log("IMPACT_CARD", JSON.stringify({ case: refund, text: await text(card) }))
    } else {
      assert(restored && await visible(complete))
      assert.match(await text(complete), /目标 r2.*各项均有通过记录/)
    }
    assert.deepEqual(outcomes.slice(start), ["cooperation_plan", answer], "no model call during local review")
    pass(phase + " checkout unchanged, refund " + refund + ", original chat receipt retained, no model calls")
  }
  async function deleteConflict() {
    assert.equal(phase, "S5")
    assert(await visible(current(boardCard, "conflict")))
    const name = "test-conflict"
    await openFixture(name, (await documents())[name])
    await tap(close)
    await wait("fixture closed before delete", async () => !await visible(viewer))
    const fixtureRow = row(name)
    const menu = fixtureRow + ' button[title="更多操作"]'
    await tap(menu)
    await confirmFixture(menu + " + div > button:last-child", "删除")
    await wait("fixture removed from loaded knowledge list", async () =>
      !await dom("!!" + element(fixtureRow)) && await visible(row("test-2")))
    ids.delete(name)
    await closePanel()
    await checkImpact("changed")
  }
  async function changeTests(previous, next, impact) {
    assert.equal(phase, "S7")
    const docs = await documents()
    docs.edition = { ...docs["test-2"], revision: "t6" }
    docs.mixed = { ...docs["test-2"], revision: "t5", failed: ["refund"],
      text: "构建 r2 的 checkout 通过，refund 同时有通过和失败记录。" }
    await editFixture("test-2", docs[previous], docs[next])
    await checkImpact(impact, next === "test-2")
  }
  steps.set("import-materials", importMaterials)
  if (process.argv.includes("--sequential")) {
    steps.set("material-b", async () => {
      await open("知识")
      await wait("new task with no prior selection", async () =>
        await visible(boxes) && !await dom("document.querySelector(" + JSON.stringify(boxes+":checked") + ")!==null"))
      await select(["rule-1"])
      pass("second task starts empty, only rule-1 chosen explicitly")
    })
    return
  }
  steps.set("review-materials", () => review("S5"))
  steps.set("check-conflict", () => check("S5", "conflict"))
  if (pilot) {
    if (impacts) steps.set("delete-conflict", deleteConflict)
    steps.set("prepare-s6", async () => {
      const before = outcomes.length
      await freshConversation()
      await select(["change-2", "rule-1"])
      assert.equal(outcomes.length, before)
      phase = "S6"
      pass("S6 selected only the change and policy without sending")
    })
    steps.set("review-s6", () => review("S6"))
    steps.set("check-absent", () => check("S6", "records_absent"))
    steps.set("supplement-s6", async () => {
      assert.equal(phase, "S6")
      const before = outcomes.length
      const choose = current(boardCard, "records_absent") + " > button"
      assert.equal(await text(choose), "选择资料")
      await tap(choose)
      await wait("S6 choose original documents", () => visible(boxes))
      // The recovery action must not pick a test, include competing evidence
      // or remove either previously selected original on the user's behalf.
      for (const name of ids.keys()) {
        const selector = row(name) + ' input[title="勾选后参与本对话"]'
        await wait("S6 retained selection " + name, () => visible(selector))
        assert.equal(await dom(element(selector) + ".checked"), name === "change-2" || name === "rule-1")
      }
      await select(["change-2", "rule-1", "test-2"])
      assert.equal(outcomes.length, before)
      assert(await visible(current(chatCard, "records_absent")))
      phase = "supplemented"
      pass("S6 user added only test-2 in the same conversation; no automatic request")
    })
    steps.set("recheck-s6", () => review("supplemented"))
    steps.set("check-supplement", () => check("supplemented", "materials_complete"))
  }
  steps.set("prepare-s7", prepareS7)
  steps.set("review-s7", () => review("S7"))
  steps.set("check-complete", () => check("S7", "materials_complete"))
  if (impacts) {
    steps.set("edition-test", () => changeTests("test-2", "edition", "reference"))
    steps.set("conflict-test", () => changeTests("edition", "mixed", "conflict"))
    steps.set("trim-test", () => changeTests("mixed", "test-some", "lost"))
    steps.set("restore-test", () => changeTests("test-some", "test-2", "unchanged"))
  }
  steps.set("revise", revise)
  steps.set("check-stale", stale)
  steps.set("recheck", () => review("revised"))
  steps.set("check-mismatch", () => check("revised", "version_mismatch"))
  const status = steps.get("status")
  steps.set("status", async () => {
    if (status) await status()
    console.log("MATERIALS", {
      phase, imported: ids.size, knowledge: await visible(knowledge), board: await visible(board),
      rows: await dom('document.querySelectorAll(' + JSON.stringify(knowledge + " [data-knowledge-id]") + ').length'),
      preview: await visible(sheet), editor: await visible(viewer),
      selected: await dom("document.querySelectorAll(" + JSON.stringify(boxes + ":checked") + ").length"),
      chat: await dom("[...document.querySelectorAll(" + JSON.stringify(chatCard) + ")].map(e=>e.dataset.status)"),
      receipt: await dom(element(boardCard) + "?.dataset.status"),
      hints: await dom('["按需","不支持","未确认","需确认","导入失败","授权","未发送","拒绝","导入文本","已保存","暂无知识文档"].filter(t=>document.body.innerText.includes(t))'),
    })
  })
}
