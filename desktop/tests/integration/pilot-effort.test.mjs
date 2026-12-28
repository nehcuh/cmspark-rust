import assert from "node:assert/strict"
import { spawnSync } from "node:child_process"
import { existsSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { test } from "node:test"
import { fileURLToPath } from "node:url"

const program = fileURLToPath(new URL("./pilot-effort.mjs", import.meta.url))
const cards = [
  {id:"A", code:"h1", goal:"第一题", docs:["资料甲","资料乙"], answer:"保留“彩色”🌲，一张。"},
  {id:"A", code:"h2", goal:"第二题", docs:["资料丙"], answer:"另一个答案"},
  {id:"B", code:"h3", goal:"第三题", docs:["资料丁"], answer:""}
]

function fixture(t) {
  const dir = mkdtempSync(join(tmpdir(), "effort-test-"))
  t.after(() => rmSync(dir, {recursive:true, force:true}))
  const input = join(dir, "输入.json"), folder = join(dir, "review folder")
  writeFileSync(input, "\uFEFF" + JSON.stringify(cards))
  const run = (args, input, ok = true) => {
    const {stdout, stderr, status} = spawnSync(process.execPath, [program, folder, ...args], {encoding:"utf8", input})
    assert.equal(status, ok ? 0 : 1, stdout + stderr)
    if (ok) return stdout.trim()
    assert.equal(stdout, "")
    return stderr
  }
  const get = () => JSON.parse(readFileSync(join(folder, "effort.json")))
  return {folder, input, run, get, fail: (...args) => run(args, "", false)}
}

test("each card stays hidden until opened, reads are explicit and a keep has zero rework", t => {
  const {input, run, get, fail} = fixture(t)
  const start = Date.now()
  const first = run(["begin", input])
  assert.match(first, /第一题/)
  assert.doesNotMatch(first, /资料|另一个答案|第二题/)
  assert.equal(run(["status"]), first)
  fail("begin", input)
  fail("begin")
  fail("read", "h2", "1")
  fail("read", "h1", "1", "3")
  assert.deepEqual(get().current.reads, [])
  assert.doesNotMatch(run(["read", "h1", "2"]), /资料甲|资料丙/)
  assert.match(run(["read", "h1", "1", "2"]), /资料甲[\s\S]+资料乙/)
  assert.doesNotMatch(run(["verify", "h1", "keep"]), /第二题|资料|另一个答案/)
  assert.equal(get().current, null)
  const [r] = get().results
  assert.equal(r.readCount, 3)
  assert.equal(r.uniqueReads, 2)
  assert.equal(r.repeatReads, 1)
  assert.deepEqual(r.reads, [2,1,2])
  assert.equal(r.openings.length, 2)
  assert.equal(r.verifyMs, r.verifiedAt - r.startedAt)
  assert.ok(start <= r.startedAt && r.startedAt <= r.verifiedAt && r.verifiedAt <= Date.now())
  assert.equal(r.reworkMs, 0)
  assert.equal(r.changed, false)
  assert.equal(r.editChars, 0)
  assert.match(run(["begin"]), /第二题/)
  fail("verify", "h1", "keep")
})

test("require the current code, lock the phases, apply edits atomically and preserve empty submissions", t => {
  const {input, run, get, fail} = fixture(t)
  run(["begin", input])
  fail("verify")
  fail("verify", "h2")
  fail("verify", "h1", "1000")
  fail("fix", "h1", "一张", "两张")
  fail("done", "h1")
  run(["verify", "h1"])
  fail("read", "h1", "1")
  fail("verify", "h1", "keep")
  fail("fix", "h2", "一张", "两张")
  fail("fix", "h1", "一张", "两张", "不存在", "错误")
  assert.deepEqual(get().current.edits, [])
  run(["fix", "h1", "--stdin"], "\uFEFF“彩色”🌲 => “彩色”🌺\r\n一张 => 两张\r\n")
  fail("done", "h2")
  fail("done", "h1", "0")
  run(["done", "h1"])
  fail("done", "h1")
  const [r] = get().results
  assert.equal(r.original, cards[0].answer)
  assert.equal(r.answer, "保留“彩色”🌺，两张。")
  assert.equal(r.editChars, 4)
  assert.equal(r.changed, true)
  assert.equal(r.edits.length, 2)
  assert.equal(r.verifyMs + r.reworkMs, r.finishedAt - r.startedAt)
  assert.ok(r.reworkMs > 0)
  run(["begin"])
  run(["verify", "h2"])
  run(["fix", "h2", "答案", "结果"])
  run(["done", "h2"])
  run(["begin"])
  run(["verify", "h3"])
  run(["fix", "h3", "--rewrite"], "原文“甲”\r\n第一行\r\n")
  assert.match(run(["done", "h3"]), /全部已交付/)
  assert.equal(get().results[2].original, "")
  assert.equal(get().results[2].answer, "原文“甲”\n第一行")
  fail("begin")
})

test("reject identity leaks and duplicate codes; fail closed if the saved deck changed", t => {
  const {folder, input, run, fail} = fixture(t)
  for (const invalid of [[{...cards[0], method:"split"}], [cards[0], cards[0]]]) {
    writeFileSync(input, JSON.stringify(invalid))
    fail("begin", input)
    assert.equal(existsSync(folder), false)
  }
  writeFileSync(input, JSON.stringify(cards))
  run(["begin", input])
  writeFileSync(join(folder, "deck.json"), "[]")
  fail("status")
  fail("verify", "h1", "keep")
})

test("local prompts do not become answers or count as deliberate source opens", t => {
  const {input,run,get}=fixture(t)
  writeFileSync(input,JSON.stringify([{...cards[0],focus:"候选提示"}]))
  assert.match(run(["begin",input]),/候选提示/)
  run(["verify","h1","keep"])
  const [r]=get().results
  assert.equal(r.answer,cards[0].answer)
  assert.equal(r.readCount,0)
  assert.equal(r.changed,false)
})
