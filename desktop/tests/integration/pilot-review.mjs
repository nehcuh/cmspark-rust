// node pilot-review.mjs <trial directory> <new .html file>
// The reader grades nothing. Only paired final answers and the sources used for
// those answers are public in the UI. Opening the source can reveal identities.
import assert from "node:assert/strict"
import { createHash, randomInt } from "node:crypto"
import { existsSync, readFileSync, writeFileSync } from "node:fs"
import { join } from "node:path"
import * as pilot from "./installed-blind-pilot.mjs"

const [folder, output] = process.argv.slice(2)
assert(folder && output, "请指定试验目录和新 HTML 文件路径。")
const load = name => readFileSync(join(folder, name), "utf8").replace(/^\uFEFF/, "")
const planPath = "sealed/plan.json"
const plan = existsSync(join(folder,planPath)) ? JSON.parse(load(planPath)) : undefined
const digest = data => createHash("sha256").update(data, "utf8")
const withClaims = plan?.claimsHash != null
if (withClaims) {
  assert.equal(plan.claimsHash, digest(pilot.claimsGuide).digest("hex"), "逐项核查指引有变化。")
  assert.equal(plan.recheckHash, digest(pilot.recheck).digest("hex"), "回查指引有变化。")
  assert.equal(plan.scopeHash, digest(pilot.scope).digest("hex"), "来源范围有变化。")
}
if(plan?.study) assert(plan.checkAttribution && ["H","J","K","L"].includes(plan.study),"试验材料有变化，不能混用题组。")
if(plan?.study) assert.equal(plan.answerHash,digest(pilot.answerGuide).digest("hex"),"逐问核对指引有变化。")
const sourceJobs = pilot.cases(!!plan?.recheckHash, withClaims, plan?.recoverNotes === true, plan?.checkAttribution === true, plan?.study)
if (plan) assert.equal(plan.jobsHash, digest(JSON.stringify(sourceJobs)).digest("hex"),"试验材料有变化")
const jobs = new Map(sourceJobs.map(job => [job.id, job]))
const ballots = new Map()
const groups = new Map()
const lookups = []
for (const file of ["synthetic.json", "transfer.json"]) {
  const items = JSON.parse(load(file))
  assert(Array.isArray(items), "答卷应为数组。")
  for (const { id, code, answer } of items) {
    if (id === "S1" && !plan) continue
    assert(jobs.has(id) && typeof code === "string" && code && !ballots.has(code), "未知题目或重复答卷。")
    assert.equal(id.startsWith("S"), file === "synthetic.json", "答卷所属题组有误。")
    assert(typeof answer === "string", "答卷内容应为文字。")
    ballots.set(code, { id, answer })
  }
}

let attempted = 0
for (const line of load("sealed/attempts.jsonl").split(/\r?\n/)) {
  if (!line.trim()) continue
  const { id, code, repeat, method, calls, wallMs, failure, answerHash } = JSON.parse(line)
  if (plan) assert.deepEqual({ id, repeat, method, code }, plan.plan[attempted++], "试验记录与封存计划不一致。")
  if (id === "S1" && method === "lookup" && !plan) continue
  const ballot = ballots.get(code)
  assert(ballot && ballot.id === id, "答卷与试验记录不一致。")
  ballots.delete(code)
  if (plan || answerHash) assert.equal(digest(ballot.answer).digest("hex"), answerHash, "答卷已变化。")
  if (id === "S1") {
    assert.equal(method, "lookup", "直接摘录题不能参与方法对比。")
    lookups.push(repeat)
    continue
  }
  assert([0, 1].includes(repeat) && ["self", "split"].includes(method) && Array.isArray(calls))
  const job = jobs.get(id)
  const key = JSON.stringify([repeat, id])
  if (!groups.has(key)) {
    const docs = (job.originals ?? job.docs).slice()
    if (job.update) {
      assert(Object.hasOwn(docs, job.update.index), "换版材料编号无效。")
      docs[job.update.index] = job.update.original ?? job.update.text
    }
    groups.set(key, { id, repeat, goal: job.goal, sourceLabel:job.sourceLabel, docs, pair: [] })
  }
  const { pair } = groups.get(key)
  assert(!pair.some(item => item.method === method), "同一轮包含重复方法。")
  const tokens = field => calls.length && calls.every(c => Number.isSafeInteger(c[field]) && c[field] >= 0)
    ? calls.reduce((sum, c) => sum + c[field], 0) : null
  pair.push({
    method, answer: ballot.answer, failed: !!failure || !ballot.answer.trim(),
    ms: Number.isFinite(wallMs) && wallMs >= 0 ? wallMs : null,
    calls: calls.length, discardedNotes: calls.filter(c=>c.discarded).length, input: tokens("input"), output: tokens("output")
  })
}
assert(groups.size && !ballots.size, "缺少可复核的配对记录。")
if (plan) {
  assert.equal(attempted, plan.plan.length, "封存计划中的答卷未全部交回。")
  assert.deepEqual(lookups.sort(), plan.recoverNotes ? [] : [0, 1], "直接摘录题缺失或重复。")
  assert.equal(groups.size, (jobs.size - (plan.recoverNotes?0:1)) * 2, "存在整轮缺失的题目。")
}
const cards = [...groups.values()].sort((a, b) =>
  a.repeat - b.repeat || a.id.localeCompare(b.id, "en", { numeric: true }))
for (const card of cards) {
  assert.equal(card.pair.length, 2, "单边缺失，不能制作盲评。")
  if (randomInt(2)) card.pair.reverse()
}

// All user and model text enters text nodes. No storage, network or Markdown rendering.
function review(cards) {
  const el = id => document.getElementById(id)
  const node = (tag, text, kind = "") => {
    const part = document.createElement(tag)
    part.className = kind
    part.textContent = text
    return part
  }
  const labels = ["更认可甲", "更认可乙", "相当", "都需返工"]
  const methods = { self: "单助手自查", split: "小组分工" }
  const number = n => n === null ? "未知" : n.toLocaleString("zh-CN")
  let at = 0
  function draw() {
    const card = cards[at]
    const done = cards.filter(c => c.open).length
    el("done").textContent = "已揭晓 " + done + " / " + cards.length
    el("progress").max = cards.length
    el("progress").value = done
    el("task").textContent = card.goal
    el("counter").textContent = "第 " + (at + 1) + " 组 · " + card.id + " · 第 " + (card.repeat + 1) + " 轮"
    el("sourceTitle").textContent = "核对原始材料（" + card.docs.length + " 份）"
    el("docs").replaceChildren(...card.docs.map((text, i) => {
      const block = node("div", "")
      block.append(node("strong", (card.sourceLabel ?? "M") + (i + 1)), node("p", text))
      return block
    }))
    el("answers").replaceChildren(...card.pair.map((item, i) => {
      const box = node("article", "")
      const title = "结果" + ["甲", "乙"][i] + (card.open ? " · " + methods[item.method] : "")
      box.append(node("h2", title), node("p", item.answer || "未交付完整结果。"))
      if (card.open) {
        const time = item.ms === null ? "耗时未知" : (item.ms / 1000).toFixed(2) + " 秒"
        const stats = node("div", "", "metrics")
        stats.append(
          node("div", (item.failed ? "未完成 · " : "") + time + " · " + item.calls + (item.input == null ? " 次请求尝试，用量未回报" : " 次调用") + (item.discardedNotes ? " · 舍弃 "+item.discardedNotes+" 份中间稿" : "")),
          node("div", "Token　输入 " + number(item.input) + "　输出 " + number(item.output))
        )
        box.append(stats)
      }
      return box
    }))
    el("prev").disabled = at === 0
    const pending = cards.findIndex(c => !c.open)
    el("next").disabled = at === cards.length - 1 && (pending < 0 || pending === at)
    el("next").textContent = at === cards.length - 1 && pending >= 0 && pending !== at ? "回到未评组" : "下一组 →"
    el("status").textContent = card.open ? "本组已揭晓，你的选择是「" + labels[card.vote] + "」。" :
      "核对事实、遗漏、矛盾与出处后再选择。"
    buttons.forEach((button, i) => {
      button.disabled = !!card.open
      button.setAttribute("aria-pressed", String(card.vote === i))
    })
    el("reveal").disabled = card.vote === undefined || !!card.open
    el("reveal").textContent = card.open ? "已揭晓" : "揭晓方法与用量"
    if (done === cards.length) {
      const totals = [0, 0, 0, 0]
      for (const c of cards) totals[c.vote < 2 ? Number(c.pair[c.vote].method === "split") : c.vote]++
      el("summary").hidden = false
      el("summary").textContent = ["偏好单助手", "偏好小组", "相当", "都需返工"]
        .map((name, i) => name + " " + totals[i] + " 组").join("　")
    }
  }
  const buttons = labels.map((label, i) => {
    const b = node("button", label)
    b.onclick = () => {
      cards[at].vote = i
      draw()
    }
    el("votes").append(b)
    return b
  })
  function move(i) {
    at = i
    el("sources").open = false
    draw()
    el("task").focus({ preventScroll: true })
    window.scrollTo(0, 0)
  }
  el("prev").onclick = () => move(at - 1)
  el("next").onclick = () => move(at < cards.length - 1 ? at + 1 : cards.findIndex(c => !c.open))
  el("reveal").onclick = () => {
    cards[at].open = true
    draw()
    el("answers").scrollIntoView({ block: "start" })
  }
  draw()
}

const payload = JSON.stringify(cards).replace(/</g, "\\u003c").replace(/\u2028/g, "\\u2028").replace(/\u2029/g, "\\u2029")
const script = "(" + review.toString() + ")(" + payload + ")"
const scriptHash = digest(script.replace(/\r\n?/g, "\n")).digest("base64")

const html = `<!doctype html>
<html lang="zh-CN"><head><meta charset="utf-8">
<meta http-equiv="Content-Security-Policy" content="default-src 'none'; base-uri 'none'; form-action 'none'; style-src 'unsafe-inline'; script-src 'sha256-${scriptHash}'">
<meta name="viewport" content="width=device-width,initial-scale=1">
<title>交付结果盲评</title>
<style>
:root{font:16px/1.7 system-ui,"Microsoft YaHei",sans-serif;color:#162e33;background:#f5f7f6;accent-color:#07675f}
body{max-width:1120px;margin:auto;padding:24px clamp(14px,4vw,50px)}
header,nav,section,#votes{display:flex;flex-wrap:wrap;gap:10px;align-items:center;justify-content:space-between}
header{font-weight:650}
progress{width:100%;height:7px;display:block;margin:12px 0 28px}
#counter,#done,footer,#status,.metrics{color:#486266;font-size:.9rem}
h1,h2,p{margin:0;overflow-wrap:anywhere;white-space:pre-wrap}
h1{font-size:1.25rem;margin:6px 0 16px;outline:none}
h2{font-size:1.1rem;color:#096b61;margin-bottom:12px}
summary{cursor:pointer;color:#075f57;font-weight:600}
details{padding:12px 16px;background:#e9f1ef;border-radius:12px}
#docs>div,.metrics{border-top:1px solid #cfddda;padding-top:12px;margin-top:12px}
#docs strong{color:#075f57}
#answers{display:grid;grid-template-columns:repeat(2,minmax(0,1fr));gap:16px;margin:22px 0;scroll-margin:16px}
article{padding:22px;border-radius:15px;background:white;border:1px solid #d6e1dd;box-shadow:0 4px 12px #153e3106}
#status{margin-bottom:10px}
button{padding:9px 18px;background:white;border:1px solid #bacbc5;color:inherit;border-radius:10px;cursor:pointer;font:inherit}
button:enabled:hover{box-shadow:0 0 0 2px #85b7ae}
button:disabled{cursor:default;opacity:.56}
button[aria-pressed=true],#reveal{background:#096b61;color:white;border-color:#096b61}
button[aria-pressed=true]:disabled{opacity:1}
button:focus-visible,summary:focus-visible{outline:3px solid #d48735;outline-offset:3px}
nav{margin:20px 0;padding-top:18px;border-top:1px solid #d6e1dd}
#summary{padding:16px;background:#daf0e8;border-radius:12px;font-weight:600;margin-bottom:16px}
@media(max-width:760px){#answers{grid-template-columns:1fr}article{padding:16px}#votes{display:grid;grid-template-columns:1fr 1fr}#votes,#reveal{width:100%}}
</style></head>
<body>
<header>交付结果盲评<span id="done"></span></header>
<progress id="progress" aria-label="已揭晓组数"></progress>
<main>
<div id="counter"></div>
<h1 id="task" tabindex="-1"></h1>
<details id="sources"><summary id="sourceTitle"></summary><div id="docs"></div></details>
<div id="answers"></div>
<p id="status" aria-live="polite"></p>
<section aria-label="本组偏好"><div id="votes"></div><button id="reveal"></button></section>
<nav><button id="prev">← 上一组</button><button id="next"></button></nav>
<div id="summary" aria-live="polite" hidden></div>
</main>
<footer>每组甲乙顺序随机，揭晓后锁定选择。单步摘录不参与对比。全程离线，刷新或关闭页面即清空选择。</footer>
<noscript>请在允许 JavaScript 的浏览器中打开。</noscript>
<script>${script}</script></body></html>
`
writeFileSync(output, html, { encoding: "utf8", flag: "wx" })
