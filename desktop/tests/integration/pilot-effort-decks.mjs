// Organizer only: node pilot-effort-decks.mjs <trial directory> <task JSON>
// Hand just one deck to each operator for use with pilot-effort.mjs.
import { createHash, randomInt } from "node:crypto"
import { closeSync, openSync, readFileSync, unlinkSync, writeFileSync } from "node:fs"
import { join } from "node:path"
import { spawnSync } from "node:child_process"

const check = (ok, why) => { if (!ok) throw Error(why) }
const text = value => typeof value === "string" && value.trim()
const methods = ["self", "split"]
function read(path) {
  const raw = readFileSync(path, "utf8").replace(/^\uFEFF/, "")
  try { return JSON.parse(raw) }
  catch { throw Error("无法解析 UTF-8 JSON。") }
}

function shuffle(items) {
  for (let i = items.length - 1; i > 0; i--) {
    const j = randomInt(i + 1)
    ;[items[i], items[j]] = [items[j], items[i]]
  }
  return items
}

function prepare({study, jobsHash, plan}, transfer, {jobs}) {
  check(["H", "J","K","L"].includes(study) && Array.isArray(jobs) && jobs.length === 4, "题组无效。")
  // Reproduce the sealed job representation from installed-blind-pilot.cases.
  const source = jobs.map(({id, goal, docs}, i) => {
    check(id === study + (i + 1) && text(goal) && Array.isArray(docs) &&
      docs.length === 4 && docs.every(text), "题目或原件无效。")
    return {id, goal, docs, originals:docs, partitions:[[0,2],[1,3],[]], sourceLabel:"原件", perQuestion:true}
  })
  check(createHash("sha256").update(JSON.stringify(source)).digest("hex") === jobsHash, "题目与封存材料不一致。")
  check(Array.isArray(plan) && plan.length === 16 && Array.isArray(transfer) && transfer.length === 16,
    "计划和答卷应各有十六项。")
  const answers = new Map()
  for (const card of transfer) {
    check(card && Object.keys(card).length === 3 && text(card.id) && text(card.code) &&
      typeof card.answer === "string" && !answers.has(card.code), "匿名答卷字段无效或盲号重复。")
    answers.set(card.code, card)
  }
  const cards = new Map(source.map(job => [job.id, []]))
  for (const {id, code, repeat, method} of plan) {
    const row = cards.get(id), ballot = answers.get(code)
    check(row && ballot?.id === id && [0,1].includes(repeat) && methods.includes(method),
      "封存计划与匿名答卷不匹配。")
    answers.delete(code)
    const slot = 2 * repeat + methods.indexOf(method)
    check(!row[slot], "同题同轮的方法重复。")
    const {goal, docs} = source.find(job => job.id === id)
    row[slot] = {id, code, goal, docs, answer:ballot.answer}
  }
  // Sixteen distinct slots fill the four tasks x two repeats x two methods.
  // Rotate tasks left and repeat pairs right. Each operator sees all four
  // repeat/method combinations, and each task occupies each position once.
  const tasks = shuffle([...cards.values()])
  const first = randomInt(2)
  return shuffle(tasks.map((_, row) => tasks.map((_, col) => {
    const task = tasks[(col + row) % 4]
    const repeat = (col - row + 4) % 4 < 2 ? 0 : 1
    const method = (first + Math.floor(row / 2) + col) % 2
    return task[2 * repeat + method]
  })))
}

function save(folder, decks) {
  const created = []
  try {
    for (const [index, deck] of decks.entries()) {
      const path = join(folder, "deck-" + "abcd"[index] + ".json")
      const fd = openSync(path, "wx", 0o600)
      created.push(path)
      try { writeFileSync(fd, JSON.stringify(deck, null, 2) + "\n") }
      finally { closeSync(fd) }
    }
  } catch (error) {
    for (const path of created) unlinkSync(path)
    throw error
  }
}

try {
  const [folder, tasks, mode, program] = process.argv.slice(2)
  const withFocus=mode==="--focus" && program && process.argv.length===6
  check(folder && tasks && (process.argv.length===4 || withFocus), "请指定试验目录、任务 JSON 文件，可选 --focus 和本地核对程序。")
  const decks = prepare(read(join(folder, "sealed", "plan.json")), read(join(folder, "transfer.json")), read(tasks))
  if (withFocus) {
    // Only send the anonymous inputs to the local research adapter. A second,
    // raw copy lets another reviewer inspect exactly the same original answers.
    const rows=decks.flat()
    const run=spawnSync(program,[],{input:JSON.stringify(rows),encoding:"utf8",windowsHide:true})
    check(run.status===0,"生成核查提示失败，未使用其他提示代替。")
    const hints=JSON.parse(run.stdout)
    check(Array.isArray(hints) && hints.length===rows.length &&
      hints.every(h=>typeof h==="string"), "核查提示与答卷不匹配。")
    rows.forEach((row,i)=>{row.focus=hints[i]})
  }
  save(folder, decks)
  console.log("已生成四份匿名试卷。")
} catch (error) {
  console.error(error.code === "EEXIST" ? "试卷已存在，未覆盖数据。" : error.message)
  process.exitCode = 1
}
