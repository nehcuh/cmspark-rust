import assert from "node:assert/strict"
import { execFileSync } from "node:child_process"
import { createHash } from "node:crypto"
import { copyFileSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { join } from "node:path"
import test from "node:test"
import { runInNewContext } from "node:vm"

const literal = '第一行\n</script><strong>字面原文</strong> & "引号"\u2028甲\u2029乙'
const jobs = [
  { id: "S2", goal: "比较两条记录", docs: [literal, "另一条记录"] },
  { id: "S10", goal: "核对新版", docs: ["旧版材料"], update: { index: 0, text: "修订版 " + literal } },
  { id: "T1", goal: "列出差异", docs: ["虚构材料"] },
]
const groups = [0, 1].flatMap(repeat => jobs.map(job => ({ ...job, repeat })))
const answer = (group, method) => group.id === "T1" && method === "self"
  ? "" : [group.id, group.repeat, method === "self" ? "蓝" : "橙", literal].join(" ")

// Copy only the generator. Its sibling module, sources and every record below
// are local to this test, even if run from a directory containing real files.
function generate(t) {
  const dir = mkdtempSync(join(tmpdir(), "cmspark-review-"))
  t.after(() => rmSync(dir, { recursive: true, force: true }))
  const put = (name, data) => writeFileSync(join(dir, name), data, "utf8")
  copyFileSync(new URL("./pilot-review.mjs", import.meta.url), join(dir, "pilot-review.mjs"))
  put("installed-blind-pilot.mjs", "export const cases = () => " + JSON.stringify(jobs))
  const ballots = [{ id: "S1", code: "skip", answer: "仅摘录的对照题" }]
  const records = [{ id: "S1", code: "skip", method: "lookup" }]
  for (const group of [...groups].reverse()) {
    for (const method of ["self", "split"]) {
      const code = "fixture-" + ballots.length
      ballots.push({ id: group.id, code, answer: answer(group, method) })
      records.push({ id: group.id, repeat: group.repeat, code, method, wallMs: 1250,
        calls: [{ input: 7, output: 3 }, { input: 4, output: 5 }] })
    }
  }
  put("synthetic.json", JSON.stringify(ballots.filter(b => b.id.startsWith("S"))))
  put("transfer.json", JSON.stringify(ballots.filter(b => b.id.startsWith("T"))))
  mkdirSync(join(dir, "sealed"))
  put("sealed/attempts.jsonl", records.map(row => JSON.stringify(row)).join("\n"))
  execFileSync(process.execPath, ["pilot-review.mjs", ".", "review.html"], { cwd: dir })
  return readFileSync(join(dir, "review.html"), "utf8")
}

// Supply only the DOM operations used by the page. Tests drive the actual
// embedded script through rendered controls and never access its card state.
function load(html) {
  const nodes = new Map()
  const el = id => nodes.get(id)
  const page = { el }
  class Element {
    constructor(tag) {
      this.tag = tag
      this.attributes = new Map()
      this.textContent = ""
      this.disabled = this.hidden = this.open = false
    }
    set textContent(text) { this.text = String(text); this.children = [] }
    get textContent() { return this.text + this.children.map(c => c.textContent).join("") }
    set innerHTML(_) { assert.fail("the review must use text nodes") }
    append(...nodes) { this.children.push(...nodes) }
    replaceChildren(...nodes) { this.textContent = ""; this.append(...nodes) }
    setAttribute(name, value) { this.attributes.set(name, String(value)) }
    click() { if (!this.disabled) this.onclick() }
    focus() { page.focused = this }
    scrollIntoView(options) { page.scrolled = [this, options.block] }
  }
  for (const [markup, tag, id] of html.matchAll(/<(\w+)\b[^>]*\bid="([^"]+)"[^>]*>/g)) {
    assert(!nodes.has(id))
    const node = new Element(tag)
    node.hidden = /\shidden\b/.test(markup)
    nodes.set(id, node)
  }
  el("sourceTitle").onclick = () => { el("sources").open = !el("sources").open }
  const scripts = [...html.matchAll(/<script>([\s\S]*?)<\/script>/g)]
  assert.equal(scripts.length, 1)
  const script = scripts[0][1].replace(/\r\n?/g, "\n")
  const hash = createHash("sha256").update(script).digest("base64")
  assert(html.includes("default-src 'none'") && html.includes("script-src 'sha256-" + hash + "'"))
  runInNewContext(script, {
    document: { createElement: tag => new Element(tag), getElementById: el },
    window: { scrollTo(x, y) { page.scrolled = [x, y] } },
  }, { timeout: 2000 })
  return page
}

test("offline review keeps drafts, locks reveals and counts methods in displayed order", t => {
  const html = generate(t)
  assert.doesNotMatch(html, /仅摘录的对照题|旧版材料|<strong>字面原文/)
  const page = load(html)
  const { el } = page
  const votes = el("votes").children
  const selected = () => votes.map(b => b.attributes.get("aria-pressed"))
  const labels = ["更认可甲", "更认可乙", "相当", "都需返工"]
  assert.deepEqual(votes.map(b => b.textContent), labels)
  const totals = [0, 0, 0, 0]
  let done = 0
  function checkProgress() {
    assert.equal(el("done").textContent, "已揭晓 " + done + " / 6")
    assert.equal(el("progress").max, 6)
    assert.equal(el("progress").value, done)
    assert.equal(el("summary").hidden, done < 6)
  }
  function move(direction) {
    assert(!el(direction).disabled)
    page.focused = page.scrolled = null
    el(direction).click()
    assert.equal(page.focused, el("task"))
    assert.deepEqual(page.scrolled, [0, 0])
    assert(!el("sources").open)
  }
  function inspect(index) {
    const group = groups[index]
    assert.equal(el("counter").textContent,
      "第 " + (index + 1) + " 组 · " + group.id + " · 第 " + (group.repeat + 1) + " 轮")
    assert.equal(el("task").textContent, group.goal)
    assert.equal(el("prev").disabled, index === 0)
    el("sourceTitle").click()
    assert(el("sources").open)
    const docs = group.update ? [group.update.text] : group.docs
    assert.deepEqual(el("docs").children.map(block => block.children.map(n => n.textContent)),
      docs.map((text, i) => ["M" + (i + 1), text]))
    const boxes = el("answers").children
    assert.deepEqual(boxes.map(b => b.children[0].textContent), ["结果甲", "结果乙"])
    assert(boxes.every(b => b.children.length === 2))
    const texts = boxes.map(b => b.children[1].textContent)
    const expected = ["self", "split"].map(method => answer(group, method) || "未交付完整结果。")
    assert.deepEqual([...texts].sort(), [...expected].sort())
    return texts.map(text => expected.indexOf(text))
  }
  checkProgress()
  assert(el("reveal").disabled)
  el("reveal").click()
  const first = inspect(0)
  votes[3].click()
  move("next")
  assert(el("reveal").disabled)
  assert.deepEqual(selected(), Array(4).fill("false"))
  move("prev")
  assert.deepEqual(selected(), ["false", "false", "false", "true"])
  move("next")
  for (const index of [1, 2, 3, 4, 5, 0]) {
    const order = inspect(index)
    if (!index) {
      assert.deepEqual(order, first)
      assert.equal(selected()[3], "true")
    }
    const choice = index % 4
    votes[choice].click()
    assert.deepEqual(selected(), votes.map((_, i) => String(i === choice)))
    assert(!el("reveal").disabled)
    checkProgress()
    el("reveal").click()
    done++
    totals[choice < 2 ? order[choice] : choice]++
    checkProgress()
    assert.deepEqual(page.scrolled, [el("answers"), "start"])
    assert(el("reveal").disabled && votes.every(b => b.disabled))
    votes[(choice + 1) % 4].click()
    assert.equal(selected()[choice], "true")
    assert(el("status").textContent.includes("「" + labels[choice] + "」"))
    el("answers").children.forEach((box, i) => {
      const [title, body, metrics] = box.children
      assert.equal(title.textContent, ["结果甲", "结果乙"][i] + " · " + ["单助手自查", "小组分工"][order[i]])
      assert.equal(metrics.textContent.includes("未完成"), body.textContent === "未交付完整结果。")
      assert.match(metrics.textContent, /1\.25 秒 · 2 次调用/)
      assert.match(metrics.textContent, /输入 11\s+输出 8/)
    })
    if (index === 5) assert.equal(el("next").textContent, "回到未评组")
    if (index) move("next")
  }
  assert.equal(el("summary").textContent, ["偏好单助手", "偏好小组", "相当", "都需返工"]
    .map((name, i) => name + " " + totals[i] + " 组").join("　"))
  for (let i = 1; i < groups.length; i++) {
    move("next")
    assert(el("reveal").disabled && votes.every(b => b.disabled))
    assert.equal(selected()[i % 4], "true")
  }
  assert(el("next").disabled)
  checkProgress()
  const fresh = load(html).el
  assert(fresh("summary").hidden && fresh("reveal").disabled)
  assert.equal(fresh("progress").value, 0)
})
