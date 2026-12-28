// Organizer only. prepare <new-dir> <IMPACT_CARD log or JSON>, then score <dir>.
// Operators use pilot-effort.mjs separately. Never send them the plan or log.
import assert from "node:assert/strict"
import { createHash, randomInt, randomUUID } from "node:crypto"
import { mkdirSync, readFileSync, writeFileSync } from "node:fs"
import { join, resolve } from "node:path"
import { fileURLToPath } from "node:url"

const read = path => readFileSync(path, "utf8")
const data = path => read(new URL(path, import.meta.url))
const bytes = obj => JSON.stringify(obj, null, 2)+"\n"
const write = (path, obj) => writeFileSync(path, bytes(obj), {flag:"wx", mode:0o600})
const hash = text => createHash("sha256").update(text).digest("hex")
const fixture = "../../../docs/design/multi-agent-pilot.json"
const ids = ["changed","conflict","lost"]
const methods = comparison => comparison ? ["current","previous"] : ["local","whole"]
const operators = ["a","b"]
const count = n => Number.isSafeInteger(n) && n>=0
// The sealed C trial predates both this scorer and the new installation path.
const stamp = (cards,legacy=false) => hash([hash(bytes(cards)), hash(data(fixture)),
  legacy?"a2e9399a669aa377baf576872f1099a24ff9d445e6006235e17c8064bb7874ce":hash(data("./impact-effort.mjs")),
  hash(data("./pilot-effort.mjs")),
  legacy?"eb1495ddf6c829b3499d5852c31dd4b591f00c66a4f816de8e0d9723508abe3f":hash(data("./installed-materials.mjs")),
  hash(data("../../../docs/design/2026-12-28-p22-impact-protocol.md")),
  ...(cards.current?[hash(data("../../../docs/design/2026-12-29-p22-dispute-protocol.md"))]:[])].join())

// Validate actual installed-board excerpts before redacting. Never forward a
// reason, current answer, old evidence id or recovery prompt from the capture.
export function prompts(cards) {
  assert.deepEqual(Object.keys(cards).sort(), [...ids,"whole"].sort())
  const reasons = {changed:"判断已改变", conflict:"出现冲突", lost:"依据已缺失"}
  const heads = {}
  for (const [id, raw] of Object.entries(cards)) {
    const text = raw.replace(/\s+/gu, " ").replace(/\s+（原判/gu,"（原判")
    assert.match(text, /当前材料核对.*原目标 r2.*不代表已批准发布/u)
    if (id==="whole") {
      assert.match(text,/材料已变化，需重新核对.*原结论已失效/u)
      heads.whole = text.match(/材料已变化，需重新核对/u)[0]
    } else {
      const head = text.match(/(仅需重核 1 项)\s*(refund) · /u)
      assert(head && text.includes("refund · "+reasons[id]+"（原判"+(id==="changed"?"冲突":"通过")+"）"))
      assert.match(text,/checkout · 判断未变（原判通过）/u)
      heads[id] = head[1]+" "+head[2]
    }
  }
  return heads
}

function capture(raw) {
  const text = raw.replace(/^\uFEFF/, "")
  if (text.trimStart().startsWith("{") && !text.includes("IMPACT_CARD")) return JSON.parse(text)
  const cards = {}
  for (const [,s] of text.matchAll(/IMPACT_CARD\s+(\{[^\r\n]+\})/gu)) {
    const row = JSON.parse(s)
    assert([...ids,"whole"].includes(row.case) && !Object.hasOwn(cards,row.case))
    cards[row.case] = row.text
  }
  return cards
}

// Keep the displayed evidence verbatim. Reject captures with missing rows,
// swapped cases or mismatched records rather than reconstructing the view.
function views(cards,current) {
  assert.deepEqual(Object.keys(cards).sort(),[...ids,"whole"].sort())
  if (!current) prompts(cards)
  return Object.fromEntries(ids.map(id=>{
    const text=cards[id].replace(/\s+/gu," ").replace(/\s+（原判/gu,"（原判")
    assert.match(text,/当前材料核对.*原目标 r2.*不代表已批准发布/u)
    const start=text.indexOf("仅需重核 1 项")
    const end=text.indexOf(current?"仅在本机比对":"本机比对")
    assert(start>=0 && end>start)
    const focus=text.slice(start,end).trim().replace(/ · 编号 [0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12}/gu,"")
    assert.doesNotMatch(focus,/编号|[0-9a-f]{8}-|[\r\n]/u)
    const [refund,checkout,...rest]=focus.split("checkout · ")
    assert(checkout && !rest.length && refund.split("refund · ").length===2)
    const reason={changed:"判断已改变（原判冲突）",conflict:"出现冲突（原判通过）",lost:"依据已缺失（原判通过）"}[id]
    assert(refund.includes("refund · "+reason))
    assert(checkout.startsWith("判断未变"+(current && id!=="changed"?"，仅更新出处":"")+"（原判通过）"))
    for (const row of [refund,checkout]) assert(row.includes("原依据 · test-2 · t2"))
    const records=row=>row.match(/当前(?:通过|失败) · \S+/gu)??[]
    const revision={changed:"t2",conflict:"t5",lost:"t3"}[id]
    assert.deepEqual(records(checkout),current?["当前通过 · "+revision]:[])
    assert.deepEqual(records(refund),current?{changed:["当前通过 · t2"],conflict:["当前通过 · t5","当前失败 · t5"],lost:[]}[id]:[])
    return [id,focus]
  }))
}

const goal = [
  "按当前材料修订下面的 r2 验收旧表。只交 checkout 和 refund 两行。",
  "各行格式为 项目=状态:通过记录版本:失败记录版本，空栏填 - 。同份记录可同时支持和反驳。",
  "状态 P 通过、F 失败、C 冲突、M 缺证。仅用当前构建的测试记录，缺证时两栏都填 - 。",
  "原件 1 变更清单、2 验收规则、3 测试记录。旧表如下。"
].join("\n")

// Each case starts with the last approved receipt, including when t5 is
// replaced by t3. The live comparison itself was never a new approval.
function task(id) {
  const {materials:m} = JSON.parse(data(fixture))
  const t2 = m["test-2"]
  const mixed = {...t2, revision:"t5", failed:["refund"],
    text:"构建 r2 的 checkout 通过，refund 同时有通过和失败记录。"}
  const test = {changed:t2, conflict:mixed, lost:m["test-some"]}[id]
  return {
    docs:[m["change-2"],m["rule-1"],test].map(d=>JSON.stringify(d)),
    answer:"checkout=P:t2:-\nrefund="+(id==="changed"?"C:t2:t4":"P:t2:-")
  }
}

const expected = {
  changed:["checkout=P:t2:-","refund=P:t2:-"],
  conflict:["checkout=P:t5:-","refund=C:t5:t5"],
  lost:["checkout=P:t3:-","refund=M:-:-"]
}
export function assess(id,answer) {
  const lines=answer.trim().split(/\r?\n/).map(s=>s.trim())
  const [checkout,refund]=expected[id].map(line=>lines.includes(line))
  return {checkout,refund,pass:lines.length===2 && checkout && refund}
}

function deal({cards,seal,order,coin,codes}) {
  const paired=Object.hasOwn(cards,"current")
  if (paired || stamp(cards,true)!==seal) assert.equal(stamp(cards),seal)
  const heads=paired?{current:views(cards.current,true),previous:views(cards.previous,false)}:prompts(cards)
  assert.deepEqual([...order].sort(),ids)
  assert([0,1].includes(coin) && codes.length===6 && new Set(codes).size===6)
  return operators.map((op,i)=>order.map((id,j)=>{
    const method=methods(paired)[(coin+i+j)%2], code=codes[3*i+j]
    assert.match(code,/^[a-f0-9]{10}$/)
    const focus=paired?heads[method][id]:heads[method==="whole"?"whole":id]
    return {op,id,slot:j+1,method,card:{id:code,code,goal,...task(id),focus}}
  }))
}

export function prepare(dir,raw) {
  const cards=capture(raw)
  prompts(cards)
  save(dir,cards)
}

export function compare(dir,raw,previous) {
  deal(previous)
  save(dir,{current:capture(raw),previous:previous.cards})
}

function save(dir,cards) {
  const order=[...ids]
  for (let i=2;i>0;i--) {
    const j=randomInt(i+1)
    ;[order[i],order[j]]=[order[j],order[i]]
  }
  const plan={cards,seal:stamp(cards),order,coin:randomInt(2),
    codes:Array.from({length:6},()=>randomUUID().replaceAll("-","").slice(0,10))}
  const decks=deal(plan)
  mkdirSync(dir,{mode:0o700})
  write(join(dir,"plan.json"),plan)
  for (const deck of decks) write(join(dir,deck[0].op+".json"),deck.map(x=>x.card))
}

function replay({op,id,slot,method,card}, r, previous, end) {
  assert(r.id===card.id && r.code===card.code && r.original===card.answer)
  for (const t of [r.startedAt,...r.openings.map(x=>x.at),r.verifiedAt,...r.edits.map(x=>x.at),r.finishedAt]) {
    assert(count(t) && previous<=t && t<=end)
    previous=t
  }
  const reads=r.openings.flatMap(x=>{
    assert(x.numbers.length && x.numbers.every(n=>[1,2,3].includes(n)))
    return x.numbers
  })
  assert.deepEqual(reads,r.reads)
  const unique=new Set(reads).size
  assert(reads.length===r.readCount && unique===r.uniqueReads && reads.length-unique===r.repeatReads)
  const verifyMs=r.verifiedAt-r.startedAt, reworkMs=r.finishedAt-r.verifiedAt
  assert(verifyMs===r.verifyMs && reworkMs===r.reworkMs)
  let answer=card.answer
  for (const {before,after} of r.edits) {
    const at=answer.indexOf(before)
    assert(typeof before==="string" && before && typeof after==="string" && before!==after &&
      at>=0 && at===answer.lastIndexOf(before))
    answer=answer.slice(0,at)+after+answer.slice(at+before.length)
  }
  assert(answer===r.answer && r.changed===(answer!==r.original))
  return {op,id,slot,method,verifyMs,reworkMs,effortMs:verifyMs+reworkMs,opens:reads.length,
    reopens:r.repeatReads,readTest:reads.includes(3),edits:r.edits.length,answer,...assess(id,answer)}
}

function stats(rows) {
  assert.equal(rows.length,3)
  const totals={}, medians={}
  for (const key of ["verifyMs","reworkMs","effortMs","opens","reopens","edits"]) {
    const values=rows.map(r=>r[key]).sort((a,b)=>a-b)
    totals[key]=values.reduce((a,b)=>a+b,0)
    medians[key]=values[1]
  }
  return {passed:rows.filter(r=>r.pass).length,unreadTests:rows.filter(r=>!r.readTest).length,totals,medians}
}

export function score(dir) {
  const rows=[]
  for (const deck of deal(JSON.parse(read(join(dir,"plan.json"))))) {
    const op=deck[0].op
    const input=bytes(deck.map(x=>x.card))
    assert.equal(hash(read(join(dir,op+".json"))),hash(input))
    assert.equal(hash(read(join(dir,op,"deck.json"))),hash(input))
    const s=JSON.parse(read(join(dir,op,"effort.json")))
    assert(s.deckHash===hash(input) && s.simulated===true && s.version===1 && s.total===3 &&
      s.current===null && s.results.length===3 && count(s.updatedAt) && s.updatedAt<=Date.now())
    let last=0
    for (const [i,spec] of deck.entries()) {
      const r=s.results[i]
      rows.push(replay(spec,r,last,s.updatedAt))
      last=r.finishedAt
    }
  }
  const [a,b]=methods(rows.some(r=>r.method==="current"))
  const [trial,control]=[a,b].map(m=>stats(rows.filter(r=>r.method===m)))
  const base=control.medians.effortMs
  const meetsThreshold=base>0 && trial.passed>=control.passed && trial.medians.effortMs*5<=base*4
  return {simulated:true,[a]:trial,[b]:control,meetsThreshold,rows}
}

if (process.argv[1] && resolve(process.argv[1])===fileURLToPath(import.meta.url)) {
  const [action,dir,path,previous]=process.argv.slice(2)
  if (action==="prepare" && path) prepare(dir,read(path))
  else if (action==="compare" && previous) compare(dir,read(path),JSON.parse(read(previous)))
  else if (action==="score" && dir && !path) console.log(bytes(score(dir)).trimEnd())
  else throw Error("prepare <new-dir> <capture> | compare <new-dir> <capture> <previous-plan> | score <dir>")
}
