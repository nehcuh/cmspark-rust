export type Material = { title: string; text: string; question: string; claim: string }
export type Brief = { mode: "direct" | "serial" | "parallel"; review: "self" | "independent"; goal: string; docs: Material[] }
export type Plan = { token: string; receiver: string; calls: number; tasks: { title: string; capability: string; criteria: string }[] }
export type Item = {
  status: "waiting" | "answering" | "checking" | "done" | "failed" | "stopped"
  answer: { answer: string; quote: string } | null
  check: { verdict: "supports" | "contradicts" | "unknown"; reason: string; quote: string } | null
  error: string
  elapsed_ms: number
}
export type Run = { run_id: string; receiver: string; brief: Brief; running: boolean; items: Item[]; elapsed_ms: number }
export const phases = { waiting: "等待中", answering: "作答中", checking: "核查中", done: "已交付", failed: "未完成", stopped: "已停止" }
export const verdict = { supports: "找到支持依据", contradicts: "找到反证", unknown: "依据不足" }
export const methods = { direct: "单助手 · 一起阅读", serial: "分开阅读 · 逐份处理", parallel: "分开阅读 · 并行处理" }
export const blank = (): Material => ({ title: "", text: "", question: "", claim: "" })
export const emptyBrief = (): Brief => ({ goal: "", docs: [blank()], mode: "direct", review: "independent" })
export const characters = (s: string) => [...s].length
export const unresolved = (i: Item) => i.status === "stopped" || i.status === "failed"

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
    total += characters(d.text)
  }
  return total > 18000 ? "正文合计超过 18,000 字，请分批处理。" : ""
}

const string = (v: unknown): v is string => typeof v === "string"
const filled = (v: unknown) => string(v) && !!v.trim()
const time = (v: unknown) => typeof v === "number" && Number.isSafeInteger(v) && v >= 0
const bad = "任务回执不完整，请刷新核对。"

export function readBriefPlan(msg: any, brief: Brief): Plan {
  if (msg?.type !== "brief.previewed" || !filled(msg.token) || !filled(msg.receiver) || !Number.isInteger(msg.calls) ||
      msg.calls < 1 || msg.calls > 8 || !Array.isArray(msg.tasks) || msg.tasks.length !== brief.docs.length ||
      msg.tasks.some((task: any, i: number) => task?.title !== brief.docs[i].title || !filled(task.capability) || !filled(task.criteria))) throw Error(bad)
  return msg
}

export function readBriefState(msg: any, expected?: string): Run | null {
  if (msg?.type !== "brief.state") throw Error(bad)
  const run = msg.run
  if (run === null && expected === undefined) return null
  const b = run?.brief
  if (!filled(run?.run_id) || (expected && expected !== run.run_id) || !filled(run.receiver) || typeof run.running !== "boolean" ||
      !time(run.elapsed_ms) || !filled(b?.goal) || !Object.hasOwn(methods, b.mode) || !["self","independent"].includes(b.review) ||
      !Array.isArray(b.docs) || b.docs.some((d: any) => !filled(d?.title) || !filled(d.text) || !string(d.question) || !string(d.claim)) ||
      validateBrief(b) || !Array.isArray(run.items) || run.items.length !== b.docs.length) throw Error(bad)
  for (const [i, item] of run.items.entries()) {
    const a = item?.answer, c = item?.check
    if (!Object.hasOwn(phases, item?.status) || !time(item.elapsed_ms) || !string(item.error) ||
        (a !== null && (!filled(a?.answer) || !string(a.quote))) ||
        (c !== null && (!Object.hasOwn(verdict, c?.verdict) || !filled(c.reason) || !string(c.quote))) ||
        (item.status === "done" && (!a || (!!b.docs[i].claim.trim() !== !!c)))) throw Error(bad)
  }
  return run
}

// Partial results remain usable. Don't lose missing rows, outstanding checks
// or counter-evidence when making a document for the user.
export function formatBrief(run: Run) {
  return run.items.map((item, i) => {
    const doc = run.brief.docs[i]
    const lines = [(i + 1) + ". " + doc.title]
    if (item.status !== "done") lines.push("未完成（" + phases[item.status] + "）")
    if (doc.question) lines.push(doc.question)
    if (item.answer) {
      lines.push(item.answer.answer)
      if (item.answer.quote) lines.push("原文「" + item.answer.quote + "」")
    }
    if (doc.claim) lines.push("待核说法「" + doc.claim + "」")
    if (item.check) {
      lines.push(verdict[item.check.verdict] + " · " + item.check.reason)
      if (item.check.quote) lines.push("核查原文「" + item.check.quote + "」")
    }
    return lines.join("\n")
  }).join("\n\n")
}
