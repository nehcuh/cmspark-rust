// A simulated operator, not a human usability study. Wall time includes reading,
// deciding, typing and CLI overhead. Between-card pauses do not count.
// node pilot-effort.mjs <new-folder> begin <UTF-8 deck.json>
// Repeat with the same folder and one command per invocation:
//   status | read CODE 1 2 4 | verify CODE [keep] | fix CODE OLD NEW ...
//   fix CODE --stdin   (one literal OLD => NEW per line; split on " => ")
//   fix CODE --rewrite (entire UTF-8 replacement on stdin) | done CODE
//   begin              (next card, only after completion)
// Use a separate folder per reviewer. Only the organizer handles raw files.
import { createHash } from "node:crypto"
import { closeSync, lstatSync, mkdirSync, openSync, readFileSync, renameSync, unlinkSync, writeFileSync } from "node:fs"
import { join } from "node:path"

const [folder, command, ...args] = process.argv.slice(2)
const check = (ok, why) => { if (!ok) throw Error(why) }
const hash = raw => createHash("sha256").update(raw).digest("hex")
const parse = raw => {
  try { return JSON.parse(raw.toString("utf8").replace(/^\uFEFF/, "")) }
  catch { throw Error("无法解析 UTF-8 JSON。") }
}

function loadDeck(raw) {
  const deck = parse(raw)
  check(Array.isArray(deck) && deck.length, "答卷为空。")
  const seen = new Set()
  const fields = ["id", "code", "goal", "answer", "docs", "focus"]
  for (const card of deck) {
    check(card && Object.keys(card).every(key => fields.includes(key)) &&
      [card.id, card.code, card.goal].every(v => typeof v === "string" && v.trim()) &&
      (!Object.hasOwn(card,"focus") || typeof card.focus==="string") &&
      typeof card.answer === "string" && Array.isArray(card.docs) && card.docs.length &&
      card.docs.every(v => typeof v === "string" && v.trim()), "答卷字段不符合匿名格式。")
    check(!seen.has(card.code), "盲号重复。")
    seen.add(card.code)
  }
  return deck
}

function changes(answer, parts) {
  if (parts.length === 1 && ["--stdin", "--rewrite"].includes(parts[0])) {
    const text = readFileSync(0, "utf8").replace(/^\uFEFF/, "").replace(/\r\n/g, "\n").replace(/\n$/, "")
    if (parts[0] === "--rewrite") return [[answer, text]]
    return text.split("\n").map(line => {
      const cut = line.indexOf(" => ")
      check(cut > 0, "逐行填写 原串 => 新串，箭头两侧各有一个空格。")
      return [line.slice(0, cut), line.slice(cut + 4)]
    })
  }
  check(parts.length && parts.length % 2 === 0, "请成对填写原串、新串，或使用 --stdin 或 --rewrite。")
  const pairs = []
  for (let i = 0; i < parts.length; i += 2) pairs.push([parts[i], parts[i+1]])
  return pairs
}

// Count inserted + removed Unicode code points after trimming common edges
// in each replacement. This is edit volume, not keystrokes or edit distance.
function editSize(before, after) {
  const a = [...before], b = [...after]
  let left = 0, right = 0
  const limit = Math.min(a.length, b.length)
  while (left < limit && a[left] === b[left]) left++
  while (left + right < limit && a.at(-1-right) === b.at(-1-right)) right++
  return a.length + b.length - 2 * (left + right)
}

function edit(row, parts) {
  for (const [before, after] of changes(row.answer, parts)) {
    const start = row.answer.indexOf(before)
    check(start >= 0 && (before || row.answer === "") && start === row.answer.lastIndexOf(before),
      "原串未找到或不唯一。请提供更多上下文，整批更改均未保存。")
    check(before !== after, "修改前后相同。")
    const chars = editSize(before, after)
    row.edits.push({before, after, chars, at: Date.now()})
    row.editChars += chars
    row.answer = row.answer.slice(0, start) + after + row.answer.slice(start + before.length)
  }
  check(row.answer.trim(), "修改后不得留空。")
}

function show(row, card) {
  if (!row) return card ? "请用 begin 打开下一题。" : "全部已交付。"
  return [
    "盲号 " + row.code + (row.verifiedAt == null ? "　查证中" : "　改稿中"),
    card.goal, row.answer || "（未交付）",
    ...(row.verifiedAt==null && card.focus ? [card.focus] : []),
    "原件共 " + card.docs.length + " 份，已展开 " + (row.reads.join("、") || "0") + "。"
  ].join("\n")
}

function step(state, deck) {
  const row = state.current, card = deck[state.results.length]
  const now = Date.now()
  if (command === "status") {
    check(!args.length, "status 无需参数。")
    return show(row, card)
  }
  if (command === "begin") {
    check(!row && card, "当前还有未完成题目或已经全部交付。")
    const {id, code, answer} = card
    state.current = {id, code, original: answer, answer, startedAt: now, reads: [], openings: [], edits: [], editChars: 0}
    return show(state.current, card)
  }
  const [code, ...params] = args
  check(row && code === row.code && code === card.code, "请使用当前题的盲号。")
  const verifying = row.verifiedAt == null
  if (command === "read") {
    check(verifying, "查证已锁定。")
    check(params.length && params.every(n => /^[1-9]\d*$/.test(n) && Number(n) <= card.docs.length),
      "请列出有效原件编号，以空格分隔。")
    const numbers = params.map(Number)
    row.reads.push(...numbers)
    row.openings.push({at: now, numbers})
    return numbers.map(n => "【原件" + n + "】\n" + card.docs[n-1]).join("\n\n")
  }
  if (command === "verify") {
    check(verifying && (!params.length || (params.length === 1 && params[0] === "keep")),
      "请在查证阶段使用 verify 盲号 或 verify 盲号 keep。")
    row.verifiedAt = now
    if (!params.length) return show(row, card)
  } else if (command === "fix") {
    check(!verifying, "请先 verify 锁定查证。")
    edit(row, params)
    return show(row, card)
  } else {
    check(command === "done" && !params.length && !verifying, "请先 verify，再用 done 盲号 交付。")
  }
  const uniqueReads = new Set(row.reads).size
  state.results.push({
    ...row, finishedAt: now, verifyMs: row.verifiedAt - row.startedAt,
    reworkMs: now - row.verifiedAt, readCount: row.reads.length, uniqueReads,
    repeatReads: row.reads.length - uniqueReads, changed: row.original !== row.answer
  })
  state.current = null
  return "已交 " + code + "。" + show(null, deck[state.results.length])
}

function run() {
  check(folder && command, "请指定独立目录和命令。")
  const path = join(folder, "effort.json"), staging = join(folder, ".saving")
  const first = command === "begin" && args.length === 1
  check(command !== "begin" || first || args.length === 0, "首次 begin 指定一个答卷文件，以后 begin 不带参数。")
  let state
  if (first) {
    const input = readFileSync(args[0])
    const deck = loadDeck(input)
    mkdirSync(folder, {mode: 0o700})
    state = {version: 1, simulated: true, deckHash: hash(input), total: deck.length, current: null, results: []}
    writeFileSync(join(folder, "deck.json"), input, {mode: 0o600, flag: "wx"})
  } else {
    check(lstatSync(folder).isDirectory() && lstatSync(path).isFile(), "请先创建独立查证目录。")
  }

  // Serialize updates, re-read inside the lock, and publish only a complete
  // snapshot. Errors (including the last of several edits) keep the old draft.
  let fd = openSync(staging, "wx", 0o600)
  let saved = false
  try {
    if (!first) state = parse(readFileSync(path))
    const input = readFileSync(join(folder, "deck.json"))
    check(state.version === 1 && state.simulated && state.deckHash === hash(input), "答卷已变动。")
    const deck = loadDeck(input)
    check(Date.now() >= (state.updatedAt ?? 0), "系统时间倒退，请核对时钟。")
    const output = step(state, deck)
    if (command !== "status") {
      state.updatedAt = Date.now()
      writeFileSync(fd, JSON.stringify(state, null, 2) + "\n", "utf8")
    }
    closeSync(fd)
    fd = null
    if (command !== "status") {
      renameSync(staging, path)
      saved = true
    }
    console.log(output)
  } finally {
    if (fd != null) closeSync(fd)
    if (!saved) unlinkSync(staging)
  }
}

try { run() }
catch (error) {
  console.error(error.code === "EEXIST" ? "目录已存在或正在保存，未覆盖数据。" : error.message)
  process.exitCode = 1
}
