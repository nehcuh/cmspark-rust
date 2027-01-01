import assert from "node:assert/strict"
import { spawnSync } from "node:child_process"
import { createHash } from "node:crypto"
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { test } from "node:test"
import { fileURLToPath } from "node:url"
import { runInNewContext } from "node:vm"

const literal = "</script><img src=x onerror=alert(1)>\n“甲”\u2028字面量"
const cards = [
  {id:"A", code:"one", goal:"核对第一题", docs:[literal, "标记乙"], answer:"初稿"},
  {id:"A", code:"two", goal:"尚未展示的题目", docs:["标记丙"], answer:"保留原文"},
  {id:"B", code:"three", goal:"补答", docs:["标记丁"], answer:""}
]

function fixture(t) {
  const dir = mkdtempSync(join(tmpdir(), "offline-effort-"))
  t.after(() => rmSync(dir, {recursive:true, force:true}))
  const input = join(dir, "输入.json"), file = join(dir, "页面.html")
  const generate = deck => {
    writeFileSync(input, "\uFEFF" + JSON.stringify(deck))
    return spawnSync(process.execPath,
      [fileURLToPath(new URL("./pilot-effort-page.mjs", import.meta.url)), input, file], {encoding:"utf8"})
  }
  return {generate, read: () => readFileSync(file,"utf8")}
}

// Run the real embedded reader without a browser, network or storage.
function load(html) {
  let clock = 0, onVisibility, blob
  const nodes = new Map(), get = id => nodes.get(id)
  class Node {
    constructor() { this.children = [] }
    set innerHTML(_) { assert.fail("raw markup") }
    append(...children) { this.children.push(...children) }
    replaceChildren(...children) { this.children = children }
    setAttribute(key, value) { this[key] = String(value) }
    click() { if (!this.disabled) this.onclick?.() }
    focus() {}
  }
  for (const [tag,id] of html.matchAll(/<\w+[^>]*\bid="([^"]+)"[^>]*>/g)) {
    const n = new Node()
    n.hidden = tag.includes("hidden")
    nodes.set(id,n)
  }
  const document = {
    hidden:false, getElementById:get, createElement: () => new Node(),
    addEventListener: (name,fn) => { if (name === "visibilitychange") onVisibility = fn }
  }
  function source(tag) {
    const parts = html.split("<"+tag+">")
    assert.equal(parts.length, 2)
    const text = parts[1].split("</"+tag+">")[0].replace(/\r\n?/g,"\n")
    const hash = createHash("sha256").update(text).digest("base64")
    assert(html.includes(tag+"-src 'sha256-"+hash+"'"))
    return text
  }
  source("style")
  runInNewContext(source("script"), {
    document, atob, TextDecoder, Blob, setTimeout: () => {}, performance:{now:() => clock},
    URL:{createObjectURL:b => {blob=b;return "blob:test"}}
  })
  return {get, step:(now, hidden = document.hidden) => {
    clock = now
    if (document.hidden !== hidden) { document.hidden = hidden; onVisibility() }
  }, download:() => blob}
}

test("one card, optional originals, visibility accounting, and local export without input excerpts", async t => {
  const {generate,read} = fixture(t)
  const out = generate(cards)
  assert.equal(out.status, 0, out.stderr)
  const html = read()
  assert.match(html,/default-src 'none'/)
  assert.match(html,/connect-src 'none'/)
  assert.doesNotMatch(html,/onerror|尚未展示|sessionStorage|localStorage|fetch\(/)
  const {get,step,download} = load(html)
  get("export").click()
  assert.equal(download(), undefined)
  assert(get("card").hidden)
  get("start").click()
  assert.equal(get("question").textContent, cards[0].goal)
  const [button,body] = get("sources").children[0].children
  assert.equal(body.textContent,"")
  button.click()
  assert.equal(body.textContent,literal)
  button.click()
  assert.equal(body.textContent,"")
  step(100,true)
  step(210,false)
  step(250)
  get("edit").click()
  button.click()
  get("draft").value = "已改稿"
  step(280,true)
  step(420,false)
  step(540)
  get("done").click()
  assert(get("card").hidden)
  assert.equal(get("question").textContent, "")
  assert.equal(get("sources").children.length, 0)
  step(2000)
  get("start").click()
  step(2061)
  get("keep").click()
  get("start").click()
  assert(get("keep").disabled)
  get("edit").click()
  assert(get("done").disabled)
  get("draft").value = "补写"
  get("draft").oninput()
  get("done").click()
  assert(!get("summary").hidden)
  assert.equal(get("records").children.length,3)
  get("export").click()
  const raw = await download().text()
  assert.doesNotMatch(raw,/字面量|标记|初稿|保留原文|核对第一题|尚未展示/)
  const [a,b,c] = JSON.parse(raw).results
  assert.deepEqual([a.verifyMs,a.hiddenVerifyMs,a.reworkMs,a.hiddenReworkMs,a.hiddenMs], [140,110,150,140,250])
  assert.deepEqual([a.readCount,a.uniqueReads,a.repeatReads,a.reworkReads], [2,1,1,1])
  assert.deepEqual([a.id,a.code,a.answer,b.answer,c.answer], ["A","one","已改稿",undefined,"补写"])
  assert.deepEqual([b.verifyMs,b.reworkMs,b.changed], [61,0,false])
})

test("reject method metadata, duplicate codes and overwrites", t => {
  const {generate, read} = fixture(t)
  assert.notEqual(generate([{...cards[0], method:"split"}]).status, 0)
  assert.notEqual(generate([cards[0],cards[0]]).status, 0)
  assert.equal(generate(cards).status, 0)
  const first = read()
  assert.notEqual(generate([cards[1]]).status, 0)
  assert.equal(read(),first)
})
