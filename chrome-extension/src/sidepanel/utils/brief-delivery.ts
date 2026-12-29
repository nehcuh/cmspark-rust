export type Material = { title: string; text: string; question: string; claim: string }
export type Brief = { mode: "direct" | "serial" | "parallel"; review: "self" | "independent" | "audit" | "audit_self"; goal: string; docs: Material[] }
type Check = { verdict: "supports" | "contradicts" | "unknown"; reason: string; quote: string }
export type Finding = Check & { claim: string }
export type Dispatch = { step: "answer" | "check" | "evidence" | "audit"; ids: number[] }
type Call = Dispatch & { outcome: "pending" | "returned" | "invalid" | "unknown" }
export type Attempt = { action: "start" | "retry" | "split"; host_version?: string; calls: Call[] }
export type Plan = { token: string; receiver: string; calls: number; dispatch?: Dispatch[]; tasks: { title: string; capability: string; criteria: string }[] }
export type Item = {
  status: "waiting" | "answering" | "checking" | "done" | "failed" | "stopped"
  answer: { answer: string; quote: string } | null
  check: Check | null
  evidence?: string[] | null
  audit?: Finding[] | null
  error: string
  elapsed_ms: number
}
export type Run = {
  run_id: string; receiver: string; brief: Brief; running: boolean; separated?: boolean; items: Item[]; elapsed_ms: number
  retry_plan?: Dispatch[]; split_plan?: Dispatch[]; history?: Attempt[]; earlier?: boolean
}
export const phases = { waiting: "等待中", answering: "作答中", checking: "核查中", done: "已交付", failed: "未完成", stopped: "已停止" }
export const verdict = { supports: "找到支持依据", contradicts: "找到反证", unknown: "依据不足" }
export const methods = { direct: "单助手 · 一起阅读", serial: "分开阅读 · 逐份处理", parallel: "分开阅读 · 并行处理" }
export const blank = (): Material => ({ title: "", text: "", question: "", claim: "" })
export const emptyBrief = (): Brief => ({ goal: "", docs: [blank()], mode: "direct", review: "independent" })
export const characters = (s: string) => [...s].length
export const unresolved = (i: Item) => i.status === "stopped" || i.status === "failed"

export function splitCandidates(run: Run) {
  // Older desktops do not advertise the attempt flag or accept brief.split.
  if (run.separated === undefined || run.running || run.brief.mode !== "direct" || run.items.length < 2) return []
  return run.items.flatMap((item, i) => unresolved(item) && !item.answer && !item.check && !item.audit && !item.evidence ? [i] : [])
}

// Invalid selections authorize no work. Never silently drop, reorder or add a source.
export function splitCalls(run: Run, indices: number[]) {
  const allowed = splitCandidates(run)
  if (indices.some((i, n) => !allowed.includes(i) || (n && i <= indices[n - 1]))) return 0
  return selectedDispatch(run, indices).length
}

export function selectedDispatch(run: Run, indices: number[]) {
  return run.split_plan?.filter(call => indices.includes(call.ids[0])) ?? expectedDispatch(run.brief, run.items, indices)
}

// Independently check every request shown at confirmation. A matching count
// alone would still allow a missing title, a different step or a merged read.
export function expectedDispatch(brief: Brief, items?: Item[], split?: number[]): Dispatch[] {
  const ids = split ?? brief.docs.flatMap((_, i) => !items || unresolved(items[i]) ? [i] : [])
  const together = brief.mode === "direct" && !split
  const plan: Dispatch[] = []
  const missing = ids.filter(i => !items?.[i].answer)
  if (together && missing.length) plan.push({ step: "answer", ids: missing })
  const checks: number[] = []
  for (const i of ids) {
    if (!together && missing.includes(i)) plan.push({ step: "answer", ids: [i] })
    if (auditMode(brief.review)) {
      if (brief.review === "audit" && items?.[i].evidence == null) plan.push({ step: "evidence", ids: [i] })
      plan.push({ step: "audit", ids: [i] })
    } else if (brief.docs[i].claim.trim()) {
      if (together) checks.push(i)
      else plan.push({ step: "check", ids: [i] })
    }
  }
  if (checks.length) plan.push({ step: "check", ids: checks })
  return plan
}

export function validateBrief(brief: Brief) {
  if (!brief.goal.trim()) return "请写下需要交付的内容。"
  if (characters(brief.goal) > 500) return "交付要求最多 500 字，请精简后重试。"
  if (!brief.docs.length || brief.docs.length > 4) return "一次可处理 1 到 4 份材料。"
  const titles = new Set<string>(), texts = new Set<string>()
  let total = 0
  for (const [i, d] of brief.docs.entries()) {
    const label = "第 " + (i + 1) + " 份"
    if (!d.title.trim() || !d.text.trim()) return label + "材料还缺标题或正文。"
    if (titles.has(d.title.trim())) return label + "标题重复，请改成不同的名称。"
    if (texts.has(d.text.trim())) return label + "正文重复，请检查材料。"
    titles.add(d.title.trim()); texts.add(d.text.trim())
    if (characters(d.title) > 80) return label + "标题最多 80 字。"
    if (characters(d.text) > 6000) return label + "正文超过 6,000 字，请分批处理。"
    if (characters(d.question) > 300) return label + "问题最多 300 字。"
    if (characters(d.claim) > 400) return label + "待核说法最多 400 字。"
    if (auditMode(brief.review) && d.claim.trim()) return label + "已填写待核说法。请选择核查指定说法，或自行移除后核查初答。"
    total += characters(d.text)
  }
  return total > 18000 ? "正文合计超过 18,000 字，请分批处理。" : ""
}

const string = (v: unknown): v is string => typeof v === "string"
const filled = (v: unknown) => string(v) && !!v.trim()
const time = (v: unknown) => typeof v === "number" && Number.isSafeInteger(v) && v >= 0
const bad = "任务回执不完整，请刷新核对。"

export function auditMode(review: Brief["review"]) {
  return review === "audit" || review === "audit_self"
}

export function flagged(item: Item) {
  return item.audit?.filter(x => x.verdict !== "supports") ?? []
}

export const auditScope = "按句段核对初答，未检查漏答及初答引文是否恰当。仍可能漏检或误判。"

// Mirror briefs/audit.rs so a merged receipt cannot hide a disputed sentence.
function claimParts(text: string, legacy = false) {
  const parts: string[] = []
  let start = 0, code = false
  for (let i = 0; i < text.length && parts.length < 9; i++) {
    const ch = text[i]
    if (ch === "`") code = !code
    if (code || !"。！？；;\n!?.".includes(ch)) continue
    const head = text.slice(start, i).trim()
    if (!legacy && start === 0 && ch === "。" &&
        /^(有|没有|是|不是|可以|不可以|不能|需要|不需要)$/.test(head) &&
        /^(?!第)\p{Alphabetic}/u.test(text.slice(i + 1))) continue
    if (ch === "." && (!/\s/u.test(text[i+1] ?? "") || /^[0-9]*$/.test(head))) continue
    if (!/[\p{Alphabetic}\p{Number}]/u.test(head) || !text.slice(i+1).trim()) continue
    parts.push(text.slice(start, i+1))
    start = i+1
  }
  return [...parts, text.slice(start)]
}

// A successful receipt must map back to the full, unchanged initial answer.
// A genuine excerpt still does not establish that the conclusion is true.
function validateAudit(item: Item, source: string, review: Brief["review"]) {
  const { evidence, audit, answer } = item
  if (!auditMode(review)) {
    if (evidence != null || audit != null) throw Error(bad)
    return
  }
  const literal = (v: unknown) => string(v) && !!v.trim() && characters(v) >= 2 &&
    characters(v) <= 140 && !/[\r\n\t]/.test(v) && source.includes(v)
  if (item.check != null || (evidence != null && (review !== "audit" || !Array.isArray(evidence) ||
      evidence.length > 6 || !evidence.every(literal)))) throw Error(bad)
  if (item.status !== "done") {
    if (audit != null) throw Error(bad)
    return
  }
  if (!answer || characters(answer.answer) > 280) throw Error(bad)
  // Stored receipts from before short lead-ins were joined must still
  // match exactly. Never accept arbitrary regrouping via concatenation.
  let parts = claimParts(answer.answer)
  if (Array.isArray(audit) && audit.length && audit[0]?.claim !== parts[0])
    parts = claimParts(answer.answer, true)
  if ((review === "audit" && evidence == null) || !Array.isArray(audit) ||
      audit.length !== parts.length || audit.some((row, index) => row?.claim !== parts[index] ||
        !filled(row?.claim) || !Object.hasOwn(verdict, row.verdict) || !filled(row.reason) ||
        characters(row.reason) > 120 || !(row.verdict === "unknown" && row.quote === "") && !validQuotes(row.quote, source)
      )) throw Error(bad)
}

function validQuotes(value: string, source: string) {
  if (!string(value)) return false
  const lines = value.split("\n")
  return lines.length <= 6 && new Set(lines).size === lines.length &&
    lines.every(q => !/[\r\t]/.test(q) && characters(q) <= 140 &&
      (q.match(/[\p{Alphabetic}\p{Number}]/gu)?.length ?? 0) >= 2 && source.includes(q))
}

function validateDispatch(actual: Dispatch[] | undefined, expected: Dispatch[]) {
  if (!Array.isArray(actual) || actual.length !== expected.length || expected.some(({ step, ids }, i) =>
    actual[i]?.step !== step || !Array.isArray(actual[i].ids) || actual[i].ids.length !== ids.length ||
    ids.some((id, j) => actual[i].ids[j] !== id))) throw Error(bad)
}

function validateReceipts(run: Run) {
  const { brief, items, running, history, earlier, retry_plan, split_plan } = run
  // Legacy desktops omit all four fields. Never downgrade partial metadata.
  if ([history, earlier, retry_plan, split_plan].every(v => v === undefined)) return
  if (typeof earlier !== "boolean" || !Array.isArray(history) || history.length > 8 ||
      (!earlier && history[0]?.action !== "start") || typeof run.separated !== "boolean" ||
      (history.length && (history.at(-1)?.action === "split") !== run.separated) ||
      running !== items.some(i => !unresolved(i) && i.status !== "done")) throw Error(bad)
  validateDispatch(retry_plan, running ? [] : expectedDispatch(brief, items))
  validateDispatch(split_plan, expectedDispatch(brief, items, splitCandidates(run)))
  for (const [n, attempt] of history.entries()) {
    if (!["start", "retry", "split"].includes(attempt?.action) || !Array.isArray(attempt.calls) ||
        (attempt.host_version !== undefined && (typeof attempt.host_version !== "string" ||
          !/^\d+\.\d+\.\d+[0-9A-Za-z.+-]{0,60}$/.test(attempt.host_version))) ||
        attempt.calls.length > 12 || (n && attempt.action === "start") ||
        (attempt.action === "split" && (brief.mode !== "direct" || items.length < 2))) throw Error(bad)
    // Calls can interleave across sources. A stopped attempt can have no
    // requests at all, and a retry can begin at a saved draft or excerpt.
    const together = attempt.action !== "split" && brief.mode === "direct"
    const seen = new Set<string>()
    for (const call of attempt.calls) {
      if (!["answer", "check", "evidence", "audit"].includes(call?.step) ||
          !["pending", "returned", "invalid", "unknown"].includes(call.outcome) ||
          (call.outcome === "pending" && (!running || n !== history.length - 1)) ||
          !Array.isArray(call.ids) || !call.ids.length || call.ids.length > items.length) throw Error(bad)
      const merged = together && (call.step === "answer" || call.step === "check")
      if (!merged && call.ids.length !== 1) throw Error(bad)
      for (const [j, i] of call.ids.entries()) {
        if (!Number.isInteger(i) || !brief.docs[i] || (j && i <= call.ids[j - 1]) ||
            (call.step === "check" && !brief.docs[i].claim.trim()) ||
            (call.step === "audit" && !auditMode(brief.review)) ||
            (call.step === "evidence" && brief.review !== "audit")) throw Error(bad)
      }
      const key = merged ? call.step : call.step + call.ids[0]
      if (seen.has(key)) throw Error(bad)
      seen.add(key)
    }
  }
}

export function readBriefPlan(msg: any, brief: Brief): Plan {
  const expected = expectedDispatch(brief)
  if (msg?.type !== "brief.previewed" || !filled(msg.token) || !filled(msg.receiver) || !Number.isInteger(msg.calls) ||
      msg.calls !== expected.length ||
      !Array.isArray(msg.tasks) || msg.tasks.length !== brief.docs.length ||
      msg.tasks.some((task: any, i: number) => task?.title !== brief.docs[i].title || !filled(task.capability) || !filled(task.criteria))) throw Error(bad)
  if (msg.dispatch !== undefined) validateDispatch(msg.dispatch, expected)
  return msg
}

function sameBrief(first: Brief, other: Brief) {
  return first.mode === other.mode && first.review === other.review && first.goal === other.goal &&
    first.docs.length === other.docs.length && first.docs.every((doc, i) => {
      const d = other.docs[i]
      return d.title === doc.title && d.text === doc.text && d.question === doc.question && d.claim === doc.claim
    })
}

export function readBriefStart(msg: unknown, brief: Brief, preview?: Plan) {
  const run = readBriefState(msg)
  if (!run || !preview || run.receiver !== preview.receiver || !sameBrief(brief, run.brief) || run.separated ||
      (preview.dispatch && !run.history) || (run.history && (run.earlier || run.history.length !== 1))) throw Error(bad)
  return run
}

export function readBriefState(msg: any, expected?: string | Run): Run | null {
  if (msg?.type !== "brief.state") throw Error(bad)
  const run = msg.run
  if (run === null && expected === undefined) return null
  const b = run?.brief
  const expectedId = typeof expected === "string" ? expected : expected?.run_id
  if (!filled(run?.run_id) || (expectedId && expectedId !== run.run_id) || !filled(run.receiver) || typeof run.running !== "boolean" ||
      !time(run.elapsed_ms) || !filled(b?.goal) || !Object.hasOwn(methods, b.mode) ||
      !["self","independent","audit","audit_self"].includes(b.review) ||
      !Array.isArray(b.docs) || b.docs.some((d: any) => !filled(d?.title) || !filled(d.text) || !string(d.question) || !string(d.claim)) ||
      validateBrief(b) || !Array.isArray(run.items) || run.items.length !== b.docs.length ||
      (run.separated !== undefined && typeof run.separated !== "boolean") ||
      (run.separated && (b.mode !== "direct" || b.docs.length < 2))) throw Error(bad)
  for (const [i, item] of run.items.entries()) {
    const a = item?.answer, c = item?.check
    if (!Object.hasOwn(phases, item?.status) || !time(item.elapsed_ms) || !string(item.error) ||
        (a !== null && (!filled(a?.answer) || !string(a.quote))) ||
        (c !== null && (!Object.hasOwn(verdict, c?.verdict) || !filled(c.reason) || !string(c.quote))) ||
        (item.status === "done" && (!a || (!!b.docs[i].claim.trim() !== !!c)))) throw Error(bad)
    if (a?.quote && !validQuotes(a.quote, b.docs[i].text)) throw Error(bad)
    validateAudit(item, b.docs[i].text, b.review)
  }
  validateReceipts(run)
  if (typeof expected === "object" && (run.receiver !== expected.receiver || !sameBrief(b, expected.brief) ||
      run.separated !== expected.separated || (expected.history && !run.history))) throw Error(bad)
  return run
}

export function readBriefRetry(msg: unknown, before: Run, indices?: number[]) {
  const next = readBriefState(msg)
  if (!next || next.run_id === before.run_id || next.receiver !== before.receiver ||
      !!next.separated !== !!indices || (indices && !splitCalls(before, indices)) ||
      !sameBrief(next.brief, before.brief)) throw Error(bad)
  if (before.history && !next.history) throw Error(bad)
  if (next.history) {
    const latest = next.history.at(-1)
    if (!latest || latest.action !== (indices ? "split" : "retry") ||
        latest.calls.some(call => call.ids.some(i => indices ? !indices.includes(i) : !unresolved(before.items[i])))) throw Error(bad)
  }
  for (const [i, item] of before.items.entries()) {
    const retrying = indices ? indices.includes(i) : unresolved(item)
    if (!retrying && JSON.stringify(next.items[i]) !== JSON.stringify(item)) throw Error(bad)
  }
  return next
}

// Partial results remain usable. Don't lose missing rows, outstanding checks
// or counter-evidence when making a document for the user.
export function formatBrief(run: Run) {
  const note = auditMode(run.brief.review) ? auditScope + "\n\n" : ""
  return note + run.items.map((item, i) => {
    const doc = run.brief.docs[i]
    const lines = [(i + 1) + ". " + doc.title]
    if (item.status !== "done") lines.push("未完成（" + phases[item.status] + "）")
    if (doc.question) lines.push(doc.question)
    if (item.answer) {
      if (auditMode(run.brief.review)) {
        const n = flagged(item).length
        const status = !item.audit ? "初答未核完" : n ? n + " 项待复核" : "暂未发现疑点"
        lines.push((run.brief.review === "audit" ? "独立取证" : "自查") + " · " + status + " · 保留初答")
      }
      lines.push(item.answer.answer)
      if (item.answer.quote) for (const q of item.answer.quote.split("\n")) lines.push("原文「" + q + "」")
    }
    for (const row of flagged(item)) {
      lines.push(verdict[row.verdict] + " · 「" + row.claim.trim() + "」", row.reason)
      if (row.quote) for (const q of row.quote.split("\n")) lines.push("核查原文「" + q + "」")
    }
    if (doc.claim) lines.push("待核说法「" + doc.claim + "」")
    if (item.check) {
      lines.push(verdict[item.check.verdict] + " · " + item.check.reason)
      if (item.check.quote) lines.push("核查原文「" + item.check.quote + "」")
    }
    return lines.join("\n")
  }).join("\n\n")
}
