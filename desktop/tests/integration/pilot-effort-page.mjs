// node pilot-effort-page.mjs <anonymous deck.json> <new page.html>
// The page is one operator's deck. Do not pass a method key or scoring data.
// As with any offline file, the full deck is embedded, not secret from its owner.
import { createHash } from "node:crypto"
import { readFileSync, writeFileSync } from "node:fs"

function readCards(path) {
  const deck = JSON.parse(readFileSync(path, "utf8").replace(/^\uFEFF/, ""))
  const fields = ["id", "code", "goal", "docs", "answer", "focus"]
  const codes = new Set()
  const valid = v => typeof v === "string" && v.trim()
  if (!Array.isArray(deck) || !deck.length) throw Error("请提供至少一份答卷。")
  for (const card of deck) {
    if (!card || !Object.keys(card).every(k => fields.includes(k)) ||
        ![card.id,card.code,card.goal].every(valid) || typeof card.answer !== "string" ||
        (Object.hasOwn(card,"focus") && typeof card.focus!=="string") ||
        !Array.isArray(card.docs) || !card.docs.length || !card.docs.every(valid) || codes.has(card.code))
      throw Error("请检查匿名答卷格式和盲号，移除评分、方法等额外字段。")
    codes.add(card.code)
  }
  return deck
}

function reader(encoded) {
  const cards = JSON.parse(new TextDecoder().decode(Uint8Array.from(atob(encoded), x => x.charCodeAt(0))))
  const $ = id => document.getElementById(id)
  const node = (tag, text) => {
    const e = document.createElement(tag)
    e.textContent = text
    return e
  }
  const results = []
  const lineEnds = s => s.replace(/\r\n?/g, "\n")
  const seconds = n => (n / 1000).toFixed(1) + " 秒"
  let row, last, hidden, editing

  // Settle the previous interval before changing visibility or review phase.
  function settle() {
    if (!row) return
    const now = performance.now()
    const key = editing ? (hidden ? "hiddenReworkMs" : "reworkMs") : (hidden ? "hiddenVerifyMs" : "verifyMs")
    row[key] += now - last
    last = now
    hidden = document.hidden
  }
  document.addEventListener("visibilitychange", settle)

  function progress() {
    $("progress").max = cards.length
    $("progress").value = results.length
    $("count").textContent = "已完成 " + results.length + " / " + cards.length
  }

  function source(doc, number) {
    const container = document.createElement("section")
    const button = document.createElement("button")
    const body = node("p", "")
    body.hidden = true
    body.id = "doc-" + number
    button.setAttribute("data-doc", number)
    button.setAttribute("aria-controls", body.id)
    function render() {
      button.setAttribute("aria-expanded", String(!body.hidden))
      button.textContent = (body.hidden ? "展开原件 " : "收起原件 ") + number
      body.textContent = body.hidden ? "" : doc
    }
    button.onclick = () => {
      body.hidden = !body.hidden
      if (!body.hidden) {
        row.reads.push(number)
        if (editing) row.reworkReads++
      }
      render()
    }
    render()
    container.append(button, body)
    return container
  }

  $("start").onclick = () => {
    const card = cards[results.length]
    if (row || !card) return
    last = performance.now()
    hidden = document.hidden
    editing = false
    row = {id:card.id, code:card.code, verifyMs:0, reworkMs:0, hiddenVerifyMs:0, hiddenReworkMs:0,
      reads:[], reworkReads:0}
    $("intro").hidden = true
    $("card").hidden = false
    $("actions").hidden = false
    $("editor").hidden = true
    $("phase").textContent = "第 " + (results.length + 1) + " 题 · 查证中"
    $("question").textContent = card.goal
    $("focus").textContent = card.focus || ""
    $("focus").hidden = !card.focus
    $("answer").textContent = card.answer.trim() ? card.answer : "未收到答复，可直接补写。"
    $("sources").replaceChildren(...card.docs.map((doc, index) => source(doc, index + 1)))
    $("keep").disabled = !card.answer.trim()
    $("question").focus()
  }

  $("draft").oninput = () => { $("done").disabled = !$("draft").value.trim() }
  $("edit").onclick = () => {
    if (!row || editing) return
    settle()
    editing = true
    $("phase").textContent = "第 " + (results.length + 1) + " 题 · 改稿中"
    $("actions").hidden = true
    $("editor").hidden = false
    $("draft").value = cards[results.length].answer
    $("draft").oninput()
    $("draft").focus()
  }

  function finish(fromEditor) {
    if (!row || editing !== fromEditor) return
    const original = lineEnds(cards[results.length].answer)
    const draft = editing ? lineEnds($("draft").value) : original
    if (!draft.trim()) return
    settle()
    for (const key of ["verifyMs","reworkMs","hiddenVerifyMs","hiddenReworkMs"]) row[key] = Math.round(row[key])
    row.hiddenMs = row.hiddenVerifyMs + row.hiddenReworkMs
    row.uniqueReads = new Set(row.reads).size
    row.readCount = row.reads.length
    row.repeatReads = row.readCount - row.uniqueReads
    row.edited = editing
    row.changed = draft !== original
    if (row.changed) row.answer = draft
    results.push(row)
    row = null
    $("card").hidden = true
    $("question").textContent = $("answer").textContent = $("focus").textContent = $("draft").value = ""
    $("sources").replaceChildren()
    progress()
    if (results.length < cards.length) {
      $("intro").hidden = false
      $("headline").textContent = "下一题准备好了"
      $("instructions").textContent = "现在可以休息。点击开始后再计时。"
      $("start").focus()
    } else summary()
  }
  $("keep").onclick = () => finish(false)
  $("done").onclick = () => finish(true)

  function summary() {
    const sum = key => results.reduce((a, b) => a + Number(b[key]), 0)
    $("summary").hidden = false
    $("timeHint").hidden = true
    $("verifyTime").textContent = seconds(sum("verifyMs"))
    $("reworkTime").textContent = seconds(sum("reworkMs"))
    $("changes").textContent = sum("changed") + " / " + results.length
    $("totals").textContent = "共展开 " + sum("readCount") + " 次原件，含重复展开 " + sum("repeatReads") +
      " 次。另有 " + seconds(sum("hiddenMs")) + " 页面隐藏时间，未计入查证与改稿。"
    for (const [index, result] of results.entries()) {
      const entry = document.createElement("details")
      entry.append(
        node("summary", "第 " + (index + 1) + " 题 · " + (result.changed ? "已改稿" : "原文通过")),
        node("p", "题号 " + result.id + " · 盲号 " + result.code),
        node("p", "查证 " + seconds(result.verifyMs) + " · 改稿 " + seconds(result.reworkMs) + " · 隐藏 " + seconds(result.hiddenMs)),
        node("p", "查过 " + result.uniqueReads + " 份原件，重复展开 " + result.repeatReads + " 次。")
      )
      if (result.changed) entry.append(node("h3", "修改稿"), node("p", result.answer))
      $("records").append(entry)
    }
    $("title").focus()
  }

  $("export").onclick = () => {
    if (results.length !== cards.length) return
    const json = JSON.stringify({version:1, mode:"offline", results}, null, 2)
    const href = URL.createObjectURL(new Blob([json], {type:"application/json"}))
    const a = document.createElement("a")
    a.href = href
    a.download = "cmspark-effort.json"
    a.click()
    setTimeout(() => URL.revokeObjectURL(href), 30000)
  }
  progress()
}

const css = `
:root{font:16px/1.65 system-ui,"Microsoft YaHei",sans-serif;color:#193237;background:#f3f6f5}
*{box-sizing:border-box}
[hidden]{display:none!important}
body{margin:0;overflow-wrap:anywhere}
main{width:min(100% - 32px,800px);margin:30px auto 56px}
header,.actions,.metrics{display:flex;align-items:center;justify-content:space-between;gap:12px;flex-wrap:wrap}
header strong{font-size:18px;letter-spacing:-.3px}
header em{font-size:14px;letter-spacing:0;font-style:normal;color:#09675b}
progress{width:100%;height:8px;accent-color:#0a7463;display:block;margin:14px 0 22px}
article{padding:clamp(18px,4vw,36px);background:white;border:1px solid #dce7e3;border-radius:18px;box-shadow:0 6px 24px #18473c06}
h1{font-size:clamp(21px,4vw,27px);line-height:1.5;margin:0}
h2,h3,label{display:block;font-size:16px;margin:24px 0 8px;font-weight:660}
p{margin:8px 0;white-space:pre-wrap}
small,footer,#count,#phase,#totals,.subtle{font-size:14px;color:#536c6c}
#phase{margin:0 0 8px;color:#09675b;font-weight:650}
#question{font-weight:630;font-size:18px;white-space:pre-wrap;scroll-margin:48px}
#focus{padding:12px 16px;background:#fff4df;color:#60380f;border-left:3px solid #c57a17;white-space:pre-wrap;overflow-wrap:anywhere}
#answer{padding:16px;background:#f4f7f7;border-radius:10px}
button,summary{background:white;color:#0b6258;font:inherit;font-weight:600;border:1px solid #97bcb4;
cursor:pointer;border-radius:10px;min-height:44px;padding:9px 18px}
button:hover,summary:hover{background:#f1faf7}
.primary{color:#fff;background:#09675b;border-color:#09675b}
.primary:hover{background:#075247}
button:disabled{opacity:.5;cursor:default}
:focus-visible{outline:3px solid #da8b2d;outline-offset:2px}
h1:focus{outline:none}
.actions{justify-content:flex-start;margin-top:22px}
#sources button,summary{text-align:left;width:100%;padding:10px 6px;border:0}
#sources button::after{content:"+";float:right;font-size:20px;line-height:1.2}
#sources button[aria-expanded=true]::after{content:"−"}
#sources section,details{border-bottom:1px solid #e1e9e6}
#sources p,details p{padding:0 6px 12px}
textarea{background:#fffcf6;border:1px solid #aabdb7;border-radius:10px;resize:vertical;display:block;width:100%;min-height:245px;
font:inherit;color:inherit;padding:14px;scroll-margin:72px}
footer{padding:12px 2px}
.metrics{align-items:stretch;margin:20px 0}
.metrics div{flex:1 1 120px;font-size:14px;color:#425f60;background:#eef7f4;border-radius:10px;padding:14px}
.metrics b{font-size:20px;display:block;color:#075247;font-variant-numeric:tabular-nums}
.notice{margin:22px 0 12px}
@media(max-width:480px){main{margin-top:16px} .actions button,#export{width:100%} .metrics{gap:6px} .metrics div{flex-basis:100px}}
`

function page(cards) {
  // Base64 avoids putting user text in HTML or in executable expressions.
  // Normalize script and CSS line endings before hashing for Windows browsers.
  const data = Buffer.from(JSON.stringify(cards)).toString("base64")
  const script = "(" + reader.toString().replace(/\r\n?/g,"\n") + ")('" + data + "')"
  const hash = s => createHash("sha256").update(s).digest("base64")
  return `<!doctype html>
<html lang="zh-CN" translate="no"><head>
<meta charset="utf-8">
<meta http-equiv="Content-Security-Policy" content="default-src 'none'; base-uri 'none'; connect-src 'none'; form-action 'none'; script-src 'sha256-${hash(script)}'; style-src 'sha256-${hash(css)}'">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>答复查证与改稿 · CMspark</title>
<style>${css}</style></head>
<body><main>
<header><strong>CMspark　<em>离线查证</em></strong><span id="count" aria-live="polite"></span></header>
<progress id="progress" aria-label="完成进度"></progress>
<noscript>请在允许本地 JavaScript 的浏览器中打开。</noscript>
<article id="intro">
  <h1 id="headline">这份答复能直接用吗？</h1>
  <p id="instructions">点击开始后，每次查看一道题和一份匿名答复。按需展开原件，核对有没有答错、遗漏或混淆条件。可以直接通过，也可以改到你愿意使用为止。</p>
  <p class="subtle">只记录你的操作和用时，不自动评分。每题提交后不能返回。全部完成后可在本机查看或导出。</p>
  <div class="actions"><button id="start" class="primary">开始查证</button></div>
</article>
<article id="card" hidden>
  <p id="phase" aria-live="polite"></p>
  <h1 id="question" tabindex="-1"></h1>
  <h2>待核对的答复</h2><p id="answer"></p>
  <aside id="focus" hidden></aside>
  <h2>对照原件</h2><div id="sources"></div>
  <p class="subtle">每次展开都会记录。开始改稿后仍可回看，时间计入改稿。</p>
  <div class="actions" id="actions">
    <button id="keep" class="primary">原文通过</button>
    <button id="edit">开始改稿</button>
  </div>
  <section id="editor" hidden>
    <label for="draft">修改稿</label>
    <textarea id="draft" autocomplete="off" autocorrect="off" spellcheck="false"></textarea>
    <small>完成后锁定本题。提交原文也会记录已用的改稿时间。</small>
    <div class="actions"><button id="done" class="primary">完成改稿</button></div>
  </section>
</article>
<article id="summary" hidden>
  <h1 id="title" tabindex="-1">查证完成</h1>
  <div class="metrics">
    <div>查证用时<b id="verifyTime"></b></div>
    <div>改稿用时<b id="reworkTime"></b></div>
    <div>有修改的答复<b id="changes"></b></div>
  </div>
  <p id="totals"></p>
  <h2>逐题记录</h2><section id="records"></section>
  <p class="notice">导出文件只含题号、盲号、用时、原件展开记录、修改情况及有变化的修改稿。不会附上原件、题目或原答复。修改稿中的引文也会导出，请先核对。</p>
  <button id="export" class="primary">导出记录</button>
</article>
<footer>
  <p id="timeHint">页面隐藏时暂停计时，单独记录离开时长。题间休息不计时。</p>
  <p>全程离线，内容不会上传。记录仅在当前页面保留，刷新或关闭后清空。</p>
</footer>
</main><script>${script}</script></body></html>
`
}

const [input, output, ...extra] = process.argv.slice(2)
if (!input || !output || extra.length || !/\.html$/i.test(output)) throw Error("请指定匿名 JSON 和新的 HTML 文件路径。")
writeFileSync(output, page(readCards(input)), {flag:"wx", mode:0o600})
