// Project the host's receipt only. A document body, model response or tool
// argument is never a receipt. In particular, a stale receipt has no sources.
const statuses = ["materials_complete", "records_absent", "incomplete", "conflict", "version_mismatch"] as const
type Status = (typeof statuses)[number]
export type Source = { id: string; kind: "change" | "test" | "policy"; revision: string; tested?: string; digest?: string }
type Claim = { item: string; passed: Source[]; failed: Source[]; excluded: Source[] }
const verdicts = ["passed", "failed", "missing", "conflict"] as const
const changes = ["unchanged", "reference", "conflict", "lost", "changed", "uncertain"] as const
type LocalRef = Pick<Source, "id" | "revision">
export type Impact = {
  item: string
  previous: (typeof verdicts)[number]
  state: (typeof changes)[number]
  evidence: LocalRef[]
  current?: { passed: LocalRef[]; failed: LocalRef[] }
}
export type MaterialCheck =
  | { status: "unavailable" }
  | { status: "stale_input"; target: string; stale: string[]; impact?: Impact[]; scope?: { added: number; removed: number } }
  | { status: "lookup_only"; target: string; sources: Source[]; items: string[] }
  | { status: Status; target: string; sources: Source[]; claims: Claim[]; observed: string[] }

const record = (v: unknown): v is Record<string, unknown> => !!v && typeof v === "object" && !Array.isArray(v)
const label = (v: unknown): v is string => typeof v === "string" && v.length > 0 && v.length <= 256 && !/[\u0000-\u001f\u202a-\u202e\u2066-\u2069]/.test(v)
const labels = (v: unknown): v is string[] => Array.isArray(v) && v.length <= 32 && v.every(label) && new Set(v).size === v.length
const invalid: MaterialCheck = { status: "unavailable" }

function localRefs(list: unknown): LocalRef[] | undefined {
  if (!Array.isArray(list) || list.length > 16) return
  const result: LocalRef[] = []
  for (const ref of list) {
    if (!record(ref) || !label(ref.id) || !label(ref.revision) || result.some(e => e.id === ref.id)) return
    result.push({ id: ref.id, revision: ref.revision })
  }
  return result
}

// Only display the host's change summary. Never recover old claims from chat
// or turn a historical version label into an action on the current document.
function readImpact(list: unknown): Impact[] | undefined {
  if (!Array.isArray(list) || !list.length || list.length > 32) return
  const result: Impact[] = []
  const revisions = new Map<string, string>()
  for (const entry of list) {
    if (!record(entry) || !label(entry.item) || result.some(r => r.item === entry.item)) return
    const previous = verdicts.find(s => s === entry.previous)
    const state = changes.find(s => s === entry.state)
    const evidence = localRefs(entry.evidence)
    if (!previous || !state || !evidence) return
    if (entry.current === undefined) {
      if (state === "reference") return
      result.push({ item: entry.item, previous, state, evidence })
      continue
    }
    if (!record(entry.current) || state === "uncertain") return
    const passed = localRefs(entry.current.passed), failed = localRefs(entry.current.failed)
    if (!passed || !failed) return
    for (const { id, revision } of [...passed, ...failed]) {
      if (revisions.has(id) && revisions.get(id) !== revision) return
      revisions.set(id, revision)
    }
    const now = passed.length ? failed.length ? "conflict" : "passed" : failed.length ? "failed" : "missing"
    if (now === "conflict") {
      if (state !== "conflict" && !(state === "unchanged" && previous === "conflict")) return
    } else if (now === previous) {
      if (state !== "unchanged" && !(state === "reference" && now !== "missing")) return
    } else if (state !== (now === "missing" ? "lost" : "changed")) return
    result.push({ item: entry.item, previous, state, evidence, current: { passed, failed } })
  }
  return result
}

export function readMaterialCheck(value: unknown): MaterialCheck | undefined {
  if (value == null) return
  if (!record(value) || value.release_approved !== false || !label(value.target)) return invalid
  const { status, target, sources, items, claims, stale_tasks } = value
  if (status === "stale_input") {
    if (!labels(stale_tasks) || !stale_tasks.length || !stale_tasks.every(t => /^[ABCD]$/.test(t))) return invalid
    if (value.impact === undefined) return { status, target, stale: stale_tasks }
    const impact = readImpact(value.impact)
    if (!impact) return invalid
    if (value.item_changes === undefined) return { status, target, stale: stale_tasks, impact }
    if (!record(value.item_changes)) return invalid
    const { added, removed } = value.item_changes
    const count = (v: unknown): v is number => typeof v === "number" && Number.isInteger(v) && v >= 0 && v + impact.length <= 32
    return count(added) && count(removed)
      ? { status, target, stale: stale_tasks, impact, scope: { added, removed } } : invalid
  }
  if (!Array.isArray(sources) || sources.length > 16 || !labels(items) || !items.length) return invalid
  const refs: Source[] = []
  for (const entry of sources) {
    if (!record(entry)) return invalid
    const { kind, id, revision, tested } = entry
    if (!label(id) || refs.some(s => s.id === id) || !label(revision)) return invalid
    const stamp = typeof entry.digest === "string" && /^[0-9a-f]{64}$/.test(entry.digest) ? {digest: entry.digest} : {}
    if (kind === "test" && label(tested)) refs.push({ id, kind, revision, tested, ...stamp })
    else if (kind === "change" || kind === "policy") refs.push({ id, kind, revision, ...stamp })
    else return invalid
  }
  if (refs.filter(s => s.kind === "change").length !== 1 || !refs.some(s => s.kind === "change" && s.revision === target)) return invalid
  if (status === "lookup_only") return refs.length === 1 ? { status, target, sources: refs, items } : invalid
  if (!statuses.some(s => s === status) || !Array.isArray(claims) || claims.length !== items.length ||
      refs.filter(s => s.kind === "policy").length !== 1) return invalid
  const rows: Claim[] = []
  for (const c of claims) {
    if (!record(c) || !label(c.item) || !items.includes(c.item) || rows.some(r => r.item === c.item) ||
        !labels(c.passed_by) || !labels(c.failed_by)) return invalid
    const tests = (ids: string[]) => refs.filter(s => s.kind === "test" && s.tested === target && ids.includes(s.id))
    const passed = tests(c.passed_by), failed = tests(c.failed_by)
    if (passed.length !== c.passed_by.length || failed.length !== c.failed_by.length) return invalid
    const ids = c.excluded_by === undefined ? [] : c.excluded_by
    if (!labels(ids)) return invalid
    const excluded = refs.filter(s => s.kind === "test" && s.tested !== target && ids.includes(s.id))
    if (excluded.length !== ids.length) return invalid
    const verdict = passed.length ? failed.length ? "conflict" : "passed" : failed.length ? "failed" : "missing"
    if (c.verdict !== undefined && c.verdict !== verdict) return invalid
    rows.push({ item: c.item, passed, failed, excluded })
  }
  const observed = [...new Set(refs.flatMap(s => s.tested ? [s.tested] : []))]
  // Never show a reassuring headline if the named evidence doesn't support it.
  const expected = !observed.length ? "records_absent" : !observed.includes(target) ? "version_mismatch"
    : rows.some(c => c.passed.length && c.failed.length) ? "conflict"
    : rows.some(c => !c.passed.length) ? "incomplete" : "materials_complete"
  if (status !== expected) return invalid
  return { status: status as Status, target, sources: refs, claims: rows, observed }
}

export async function compareMaterialCopy(ref: Source, body: string): Promise<boolean> {
  if (!ref.digest) return false
  const bytes = await crypto.subtle.digest("SHA-256", new TextEncoder().encode(body))
  return Array.from(new Uint8Array(bytes), b => b.toString(16).padStart(2,"0")).join("") === ref.digest
}

export function toolMaterialCheck(tool: unknown): MaterialCheck | undefined {
  if (!record(tool) || typeof tool.tool_name !== "string" || !["cooperation_plan", "cooperation_status", "board_read"].includes(tool.tool_name) ||
      tool.error || !record(tool.result) || tool.result.success !== true || !record(tool.result.data) ||
      tool.result.redacted === true || tool.result.data.redacted === true || tool.result.data.truncated === true) return
  const data = tool.result.data
  if (tool.tool_name === "board_read" && record(data.board) && record(data.board.untrusted_board)) {
    return readMaterialCheck(data.board.untrusted_board.material_check)
  }
  return readMaterialCheck(data.material_check)
}
