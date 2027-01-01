import { timeNotices } from "./brief-time"
import { comparisonText } from "./brief-comparison"

export type Material = { title: string; text: string; question: string; claim: string; model?: string }
export type Brief = { mode: "direct" | "serial" | "parallel"; review: "self" | "independent" | "audit" | "audit_self"; goal: string; docs: Material[] }
type Check = { verdict: "supports" | "contradicts" | "unknown"; reason: string; quote: string }
export type Finding = Check & { claim: string }
export type Dispatch = { step: "answer" | "check" | "evidence" | "audit"; ids: number[]; model?: string }
type Call = Dispatch & { outcome: "pending" | "returned" | "invalid" | "unknown" }
type Change = "replace" | "relink" | "withdraw"
export type Attempt = {
  action: "start" | "retry" | "split" | Change; host_version?: string; calls: Call[]
  index?: number; versions?: number[]
}
export type AnswerWindow = { ids: number[]; input: number; output: number; reserve: number }
export type RevisionPlan = {
  windows?: AnswerWindow[]
  token: string; receiver: string; run_id: string; index: number; action: Change
  version: number; calls: number; dispatch: Dispatch[]
}
export type Revision = { index: number; text: string | null; plan?: RevisionPlan }
export type Plan = { windows?: AnswerWindow[]; token: string; receiver: string; calls: number; cancelable?: boolean; dispatch?: Dispatch[]; tasks: { title: string; capability: string; criteria: string }[] }
export type Item = {
  status: "waiting" | "answering" | "checking" | "done" | "failed" | "stopped" | "withdrawn"
  answer: { answer: string; quote: string; sources?: number[][] } | null
  check: Check | null
  evidence?: string[] | null
  audit?: Finding[] | null
  error: string
  elapsed_ms: number
}
export type Run = {
  run_id: string; receiver: string; brief: Brief; running: boolean; separated?: boolean; items: Item[]; elapsed_ms: number
  retry_plan?: Dispatch[]; split_plan?: Dispatch[]; history?: Attempt[]; earlier?: boolean; versions?: number[]
}
export const phases = { waiting: "等待中", answering: "作答中", checking: "核查中", done: "已交付", failed: "未完成", stopped: "已停止", withdrawn: "已撤回" }
export const verdict = { supports: "找到支持依据", contradicts: "找到反证", unknown: "依据不足" }
export const methods = { direct: "单助手 · 一起阅读", serial: "分开阅读 · 逐份处理", parallel: "分开阅读 · 并行处理" }
export const blank = (): Material => ({ title: "", text: "", question: "", claim: "" })
export const emptyBrief = (): Brief => ({ goal: "", docs: [blank()], mode: "direct", review: "independent" })
export function changeReadingMode(brief: Brief, mode: Brief["mode"]): Brief {
  const docs = mode === "direct" ? brief.docs.map(({ model, ...rest }) => rest) : brief.docs
  return { ...brief, mode, docs }
}
export const characters = (s: string) => [...s].length
export const unresolved = (i: Item) => i.status === "stopped" || i.status === "failed"
export const canRevise = (run: Run, index: number) => !!run.versions && !run.running && run.brief.mode !== "direct" &&
  Number.isInteger(index) && !!run.items[index] && run.items[index].status !== "withdrawn"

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
  return plan.map(call => {
    const model = brief.docs[call.ids[0]].model
    return model ? { ...call, model } : call
  })
}

export function validateBrief(brief: Brief, items?: Item[]) {
  if (!brief.goal.trim()) return "请写下需要交付的内容。"
  if (characters(brief.goal) > 500) return "交付要求最多 500 字，请精简后重试。"
  if (!brief.docs.length || brief.docs.length > 4) return "一次可处理 1 到 4 份材料。"
  const titles = new Set<string>(), texts = new Set<string>()
  let total = 0
  for (const [i, d] of brief.docs.entries()) {
    if (items?.[i].status === "withdrawn") continue
    const label = "第 " + (i + 1) + " 份"
    if (d.model !== undefined && (brief.mode === "direct" || !validModel(d.model)))
      return label + "需分开阅读才能指定已保存的本机模型。"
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

function validModel(value: unknown): value is string {
  return string(value) && value.length <= 512 && /^[\p{L}\p{N}._:/+-]+$/u.test(value) && !value.includes("://")
}

export function readBriefModels(msg: any): string[] {
  if (msg?.type !== "brief.state" || msg.run !== null) throw Error(bad)
  const { models } = msg
  if (models === undefined) return []
  if (!Array.isArray(models) || models.length > 32 || !models.every(validModel) ||
      new Set(models).size !== models.length) throw Error(bad)
  return models
}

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

function validateSources({ answer, quote, sources }: NonNullable<Item["answer"]>) {
  if (sources === undefined) return
  const lines = answer.split("\n")
  const count = quote ? quote.split("\n").length : 0
  if (!Array.isArray(sources) || sources.length !== lines.length ||
      sources.some((ids, i) => !Array.isArray(ids) || new Set(ids).size !== ids.length ||
        ((ids.length === 0) !== (lines[i] === "材料不足")) ||
        ids.some(id => !Number.isInteger(id) || id < 0 || id >= count))) throw Error(bad)
}

function validateDispatch(actual: Dispatch[] | undefined, expected: Dispatch[]) {
  if (!Array.isArray(actual) || actual.length !== expected.length || expected.some(({ step, ids, model }, i) =>
    actual[i]?.step !== step || actual[i].model !== model || !Array.isArray(actual[i].ids) || actual[i].ids.length !== ids.length ||
    ids.some((id, j) => actual[i].ids[j] !== id))) throw Error(bad)
}

function sameVersions(a?: number[], b?: number[]) {
  return a === undefined ? b === undefined : Array.isArray(a) && b?.length === a.length && a.every((v, i) => b[i] === v)
}

// Walk back from the persisted versions, including local changes with no calls.
// Old desktop attempts have no version field. They can only predate all edits.
function validateVersions(run: Run, history: Attempt[]) {
  const { versions, items, brief } = run
  if (versions !== undefined && (!Array.isArray(versions) || versions.length !== items.length ||
      versions.some((v, i) => !time(v) || v < 1 || (brief.mode === "direct" && v !== 1) ||
        (items[i].status === "withdrawn" && v === 1)))) throw Error(bad)
  const current = versions?.slice()
  let legacy = false
  for (const row of [...history].reverse()) {
    const change = ["replace", "relink", "withdraw"].includes(row.action)
    if (!change && row.index !== undefined) throw Error(bad)
    if (row.versions === undefined) {
      legacy = true
      if (change || current?.some(v => v !== 1)) throw Error(bad)
      continue
    }
    if (legacy || !current || !sameVersions(row.versions, current) ||
        row.calls.some(call => call.ids.some(i => items[i].status === "withdrawn" && current[i] === versions![i]))) throw Error(bad)
    if (change) {
      const i = row.index
      if (i === undefined || !Number.isInteger(i) || !items[i] || current[i] < 2 ||
          (row.action === "withdraw") !== (items[i].status === "withdrawn" && current[i] === versions![i]) ||
          (row.action !== "replace" && row.calls.length) || row.calls.some(c => c.ids.some(id => id !== i))) throw Error(bad)
      current[i]--
    }
  }
  if (!run.earlier && current?.some(v => v !== 1)) throw Error(bad)
}

function validateReceipts(run: Run) {
  const { brief, items, running, history, earlier, retry_plan, split_plan } = run
  // Legacy desktops omit receipt metadata. Never downgrade a partial record.
  if (brief.docs.some(d => d.model) && (!history?.length || !run.versions)) throw Error(bad)
  if ([history, earlier, retry_plan, split_plan, run.versions].every(v => v === undefined)) return
  if (typeof earlier !== "boolean" || !Array.isArray(history) || history.length > 8 ||
      (!earlier && history[0]?.action !== "start") || typeof run.separated !== "boolean" ||
      (history.length && (history.at(-1)?.action === "split") !== run.separated) ||
      running !== items.some(i => !unresolved(i) && i.status !== "done" && i.status !== "withdrawn")) throw Error(bad)
  validateDispatch(retry_plan, running ? [] : expectedDispatch(brief, items))
  validateDispatch(split_plan, expectedDispatch(brief, items, splitCandidates(run)))
  for (const [n, attempt] of history.entries()) {
    if (!["start", "retry", "split", "replace", "relink", "withdraw"].includes(attempt?.action) || !Array.isArray(attempt.calls) ||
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
      if (call.model !== undefined && (brief.mode === "direct" || !validModel(call.model))) throw Error(bad)
      for (const [j, i] of call.ids.entries()) {
        if (!Number.isInteger(i) || !brief.docs[i] || (j && i <= call.ids[j - 1]) ||
            (items[i].status !== "withdrawn" && call.model !== brief.docs[i].model) ||
            (call.step === "check" && (auditMode(brief.review) || (items[i].status !== "withdrawn" && !brief.docs[i].claim.trim()))) ||
            (call.step === "audit" && !auditMode(brief.review)) ||
            (call.step === "evidence" && brief.review !== "audit")) throw Error(bad)
      }
      const key = merged ? call.step : call.step + call.ids[0]
      if (seen.has(key)) throw Error(bad)
      seen.add(key)
    }
  }
  validateVersions(run, history)
}

function validateWindows(windows: AnswerWindow[] | undefined, expected: Dispatch[]) {
  if (windows === undefined) return
  const rows = expected.filter(d => d.step === "answer")
  if (!Array.isArray(windows) || rows.length !== windows.length || windows.some((w, i) =>
    !w || !Array.isArray(w.ids) || JSON.stringify(w.ids) !== JSON.stringify(rows[i].ids) ||
    [w.input, w.output, w.reserve].some(n => !Number.isSafeInteger(n) || n <= 0 || n > 1_000_000))) throw Error(bad)
}

export function readBriefPlan(msg: any, brief: Brief): Plan {
  const expected = expectedDispatch(brief)
  if (msg?.type !== "brief.previewed" || !filled(msg.token) || !filled(msg.receiver) || !Number.isInteger(msg.calls) ||
      msg.calls !== expected.length || (msg.cancelable !== undefined && typeof msg.cancelable !== "boolean") ||
      !Array.isArray(msg.tasks) || msg.tasks.length !== brief.docs.length ||
      msg.tasks.some((task: any, i: number) => task?.title !== brief.docs[i].title || !filled(task.capability) || !filled(task.criteria))) throw Error(bad)
  if (msg.dispatch !== undefined || brief.docs.some(d => d.model)) validateDispatch(msg.dispatch, expected)
  validateWindows(msg.windows, expected)
  return msg
}

function sameBrief(first: Brief, other: Brief) {
  return first.mode === other.mode && first.review === other.review && first.goal === other.goal &&
    first.docs.length === other.docs.length && first.docs.every((doc, i) => {
      const d = other.docs[i]
      return d.title === doc.title && d.text === doc.text && d.question === doc.question && d.claim === doc.claim && d.model === doc.model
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
      !Array.isArray(b.docs) || !Array.isArray(run.items) || run.items.length !== b.docs.length ||
      b.docs.some((d: any) => !string(d?.title) || !string(d.text) || !string(d.question) || !string(d.claim)) ||
      (run.separated !== undefined && typeof run.separated !== "boolean") ||
      (run.separated && (b.mode !== "direct" || b.docs.length < 2))) throw Error(bad)
  for (const [i, item] of run.items.entries()) {
    const a = item?.answer, c = item?.check
    if (item?.status === "withdrawn") {
      const doc = b.docs[i]
      if (!run.versions || doc.title || doc.text || doc.question || doc.claim || doc.model !== undefined || a !== null || c !== null ||
          item.audit != null || item.evidence != null || item.error !== "" || item.elapsed_ms !== 0) throw Error(bad)
      continue
    }
    if (!Object.hasOwn(phases, item?.status) || !time(item.elapsed_ms) || !string(item.error) ||
        (a !== null && (!filled(a?.answer) || !string(a.quote))) ||
        (c !== null && (!Object.hasOwn(verdict, c?.verdict) || !filled(c.reason) || !string(c.quote))) ||
        (item.status === "done" && (!a || (!!b.docs[i].claim.trim() !== !!c)))) throw Error(bad)
    if (a?.quote && !validQuotes(a.quote, b.docs[i].text)) throw Error(bad)
    if (c && !(c.verdict === "unknown" && c.quote === "") &&
        (!filled(c.quote) || /[\r\n]/.test(c.quote) || !b.docs[i].text.includes(c.quote))) throw Error(bad)
    if (a) validateSources(a)
    validateAudit(item, b.docs[i].text, b.review)
  }
  if (validateBrief(b, run.items)) throw Error(bad)
  validateReceipts(run)
  if (typeof expected === "object" && (run.receiver !== expected.receiver || !sameBrief(b, expected.brief) ||
      run.separated !== expected.separated || !sameVersions(run.versions, expected.versions) || (expected.history && !run.history))) throw Error(bad)
  return run
}

export function readBriefRetry(msg: unknown, before: Run, indices?: number[]) {
  const next = readBriefState(msg)
  if (!next || next.run_id === before.run_id || next.receiver !== before.receiver ||
      !!next.separated !== !!indices || (indices && !splitCalls(before, indices)) ||
      !sameBrief(next.brief, before.brief) || !sameVersions(next.versions, before.versions)) throw Error(bad)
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

const revisedBrief = (run: Run, { index, text }: Revision): Brief => ({
  ...run.brief, docs: run.brief.docs.map((d, i) => i !== index ? d : text === null ? blank() : { ...d, text }),
})

export function validateRevision(run: Run, edit: Revision) {
  if (!canRevise(run, edit.index)) return "请刷新后选择可更换的材料。"
  if (edit.text === null) return ""
  if (edit.text === run.brief.docs[edit.index].text) return "正文未变，无需更新。"
  return validateBrief(revisedBrief(run, edit), run.items)
}

function canRelink(run: Run, index: number, text: string) {
  const item = run.items[index]
  const question = run.brief.docs[index].question
  const slots = question.split(/[？?]/).slice(0, -1).filter(s => s.trim()).length
  if (!auditMode(run.brief.review) && slots >= 2 && slots <= 6 && item.answer?.sources?.length !== slots) return false
  const normalize = (s: string) => s.replaceAll("\r\n", "\n").replace(/\n$/, "")
  const literal = (quote: string) => !!quote && quote.split("\n").every(line => !!line.trim() &&
    run.brief.docs[index].text.includes(line) && text.includes(line))
  return normalize(run.brief.docs[index].text) === normalize(text) && item.status === "done" &&
    !!item.answer && literal(item.answer.quote) &&
    (!item.answer.sources || item.answer.sources.every(row => row.length > 0)) &&
    (!item.check || (item.check.verdict !== "unknown" && literal(item.check.quote))) &&
    (!item.audit || item.audit.every(row => row.verdict === "supports" && literal(row.quote))) &&
    (!item.evidence || (item.evidence.length > 0 && item.evidence.every(literal)))
}

export function readRevisionPlan(msg: any, before: Run, edit: Revision): RevisionPlan {
  const { index, text } = edit
  if (validateRevision(before, edit) || msg?.type !== "brief.previewed" || !filled(msg.token) ||
      msg.run_id !== before.run_id || msg.receiver !== before.receiver || msg.index !== index ||
      msg.version !== before.versions![index] + 1 || !Array.isArray(msg.tasks) || msg.tasks.length) throw Error(bad)
  const action = text === null ? "withdraw" : canRelink(before, index, text) ? "relink" : "replace"
  const calls = action === "replace" ? expectedDispatch(before.brief, undefined, [index]) : []
  if (msg.action !== action || msg.calls !== calls.length || !msg.dispatch) throw Error(bad)
  validateDispatch(msg.dispatch, calls)
  validateWindows(msg.windows, calls)
  return msg
}

export function readRevisionStart(msg: unknown, before: Run, edit: Revision) {
  const next = readBriefState(msg)
  const plan = readRevisionPlan(edit.plan, before, edit)
  const last = next?.history?.at(-1)
  const versions = before.versions!.map((v, i) => i === edit.index ? v + 1 : v)
  if (!next || next.run_id === before.run_id || next.receiver !== before.receiver ||
      !sameVersions(next.versions, versions) || !sameBrief(next.brief, revisedBrief(before, edit)) ||
      last?.action !== plan.action || last.index !== edit.index ||
      before.items.some((item, i) => (i !== edit.index || plan.action === "relink") &&
        JSON.stringify(item) !== JSON.stringify(next.items[i]))) throw Error(bad)
  const changed = next.items[edit.index]
  if ((changed.status === "withdrawn") !== (plan.action === "withdraw") ||
      (plan.action === "replace" && changed.answer && !last.calls.some(c => c.step === "answer" && c.outcome === "returned"))) throw Error(bad)
  return next
}

// Partial results remain usable. Don't lose missing rows, outstanding checks
// or counter-evidence when making a document for the user.
export function formatBrief(run: Run) {
  const note = auditMode(run.brief.review) ? auditScope + "\n\n" : ""
  const comparison = comparisonText(run)
  return note + (comparison ? comparison + "\n\n" : "") + run.items.map((item, i) => {
    if (item.status === "withdrawn") return (i + 1) + ". 已撤回"
    const doc = run.brief.docs[i]
    const lines = [(i + 1) + ". " + doc.title + (run.versions ? " · 第 " + run.versions[i] + " 版" : "")]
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
    for (const note of timeNotices(item, doc.text)) lines.push("时间待核对 · " + note)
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
