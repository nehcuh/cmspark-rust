import type { Run } from "./brief-delivery"

// An opt-in record, not a parser for dates in prose. The claim must name
// the same key and project as the complete, uniquely cited source line.
function deadline(line: string) {
  const match = /^唯一期限 *\| *((?:项目|任务)[A-Z0-9]+(?:-[A-Z0-9]+)*) *\| *([1-9]\d{3}-\d{2}-\d{2})$/.exec(line)
  if (!match) return
  const [, project, date] = match
  // Date.parse can roll February 30 into March.
  const time = Date.parse(date + "T00:00:00Z")
  if (Number.isFinite(time) && new Date(time).toISOString().slice(0, 10) === date) return { project, date }
}

function citedDeadline(lines: string[], quote: string, project: string) {
  let date: string | undefined
  for (const line of lines) {
    const text = line.trim()
    if (!text) continue
    const record = deadline(text)
    // Free text may qualify or retract the records. A second entry for
    // this project is ambiguous even if it repeats exactly the same date.
    if (!record) return
    if (record.project !== project) continue
    if (date || text !== quote) return
    date = record.date
  }
  return date
}

const pending = { waiting: "等待中", answering: "作答中", checking: "核查中", failed: "未完成", stopped: "已停止", withdrawn: "已撤回" }

function source(run: Run, index: number, project?: string) {
  const doc = run.brief.docs[index]
  const item = run.items[index]
  const version = run.versions?.[index]
  const lines = doc.text.split(/\r\n?|\n/)
  const check = item.status === "done" ? item.check : null
  const quote = check?.quote.trim() && !/[\r\n\t]/.test(check.quote) && doc.text.includes(check.quote) ? check.quote : ""
  const start = quote ? doc.text.indexOf(quote) : -1
  const unique = start >= 0 && doc.text.indexOf(quote, start + 1) === -1
  const location = unique ? "第 " + (lines.findIndex(line => line.includes(quote)) + 1) + " 行" : "原文多处"
  const label = (index + 1) + ". " + doc.title + (version ? " · 第 " + version + " 版" : " · 版本未记录") +
    (quote ? " · " + location : "")
  const verdict = quote && check?.verdict !== "unknown" ? check?.verdict : undefined
  const status = item.status !== "done" ? pending[item.status] : verdict === "supports" ? "核查支持" :
    verdict === "contradicts" ? "核查反驳" : "尚未查到充分依据"
  const date = project && version && verdict && unique ? citedDeadline(lines, quote, project) : undefined
  return { index, label, status, quote, date, verdict }
}

function compare(claim: string, sources: ReturnType<typeof source>[]) {
  const first = sources.find(s => s.date)
  const other = first && sources.find(s => s.date && s.date !== first.date)
  const missing = sources.some(s => !s.verdict)
  if (first && other) {
    const pair = "第 " + (first.index + 1) + " 份与第 " + (other.index + 1) + " 份"
    return { kind: "conflict", message: "两份依据冲突 · " + pair + "的期限不同，请核实采用哪一天。", claim, sources }
  }
  if (sources.some(s => s.verdict === "supports") && sources.some(s => s.verdict === "contradicts"))
    return { kind: "disagreement", message: "核查有分歧，请核对原文和适用条件。", claim, sources }
  if (missing) return { kind: "incomplete", message: "尚未查到全部依据。", claim, sources }
  return { kind: "compared", message: "请核对各份原文和适用条件。", claim, sources }
}

export function comparisonRows(run: Run) {
  const groups = new Map<string, number[]>()
  run.brief.docs.forEach((doc, index) => {
    const claim = doc.claim.trim()
    if (!claim || run.items[index].status === "withdrawn") return
    if (!groups.has(claim)) groups.set(claim, [])
    groups.get(claim)!.push(index)
  })
  return [...groups].flatMap(([claim, indices]) => {
    if (indices.length < 2) return []
    const project = deadline(claim)?.project
    return [compare(claim, indices.map(i => source(run, i, project)))]
  })
}

export function comparisonText(run: Run): string {
  return comparisonRows(run).map(({ claim, message, sources }) => [
    "同一说法对照 · " + claim, message,
    ...sources.map(s => s.label + " · " + s.status + (s.quote ? "「" + s.quote + "」" : "")),
  ].join("\n")).join("\n\n")
}
