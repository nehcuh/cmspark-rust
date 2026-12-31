// Private text stays in browser session memory. Never put draft text,
// permission choices or local edit generations in ACP history or on the wire.
type Submission = {
  id: string
  text: string
  revision: number
  phase: "waiting" | "accepted" | "unknown" | "rejected" | "failed" | "stopped"
}
export type CodingDraft = {
  threadId: string
  sessionId: string
  text: string
  revision: number
  submission?: Submission
}
export type CodingDrafts = Record<string, CodingDraft>
type Owner = Pick<CodingDraft, "threadId" | "sessionId">
export type DraftOutcome = Submission["phase"] | "completed"
export type DraftAction =
  | ({ type: "ACP_DRAFT_EDIT"; text: string } & Owner)
  | ({ type: "ACP_DRAFT_FORGET" } & Owner)
  | ({ type: "ACP_DRAFT_SUBMIT"; text: string; submissionId: string } & Owner)
  | { type: "ACP_DRAFT_RECEIPT"; threadId: string; submissionId: string; outcome: DraftOutcome }
  | { type: "ACP_DRAFT_RELEASE"; threadId: string; submissionId: string }

const key = (thread: string, session: string) => JSON.stringify([thread, session])
export function codingDraft(drafts: CodingDrafts, thread?: string | null, session = "") {
  return thread ? drafts[key(thread, session)] : undefined
}
export function blocksSend(submission?: Submission): boolean {
  return !!submission && ["waiting","accepted","unknown"].includes(submission.phase)
}
export function pendingDraft(drafts: CodingDrafts, thread?: string | null) {
  return Object.values(drafts).find(d => d.threadId === thread && blocksSend(d.submission))
}

export function editCodingDrafts(drafts: CodingDrafts, action: DraftAction): CodingDrafts {
  if (!action.threadId) return drafts
  if (action.type === "ACP_DRAFT_FORGET") {
    const id = key(action.threadId, action.sessionId)
    if (!drafts[id] || blocksSend(drafts[id].submission)) return drafts
    const next = {...drafts}
    delete next[id]
    return next
  }
  if (action.type === "ACP_DRAFT_EDIT" || action.type === "ACP_DRAFT_SUBMIT") {
    const {threadId, sessionId, text} = action
    const id = key(threadId, sessionId)
    const previous = drafts[id]
    const revision = (previous?.revision ?? 0) + 1
    if (action.type === "ACP_DRAFT_EDIT") {
      return {...drafts, [id]:{...previous, threadId, sessionId, text, revision}}
    }
    if (pendingDraft(drafts, threadId)) return drafts
    return {...drafts, [id]:{threadId, sessionId, text, revision,
      submission:{id:action.submissionId, text, revision, phase:"waiting"}}}
  }
  const draft = Object.values(drafts).find(d =>
    d.threadId === action.threadId && d.submission?.id === action.submissionId)
  if (!draft?.submission) return drafts
  const id = key(draft.threadId, draft.sessionId), sent = draft.submission
  const untouched = draft.revision === sent.revision
  if (action.type === "ACP_DRAFT_RELEASE") {
    if (sent.phase === "waiting" || sent.phase === "accepted") return drafts
    return {...drafts, [id]:{...draft, submission:undefined}}
  }
  // Accepted means the desktop owns this turn. It does not prove completion.
  // Keep the exact original until its own terminal receipt; never clear a
  // subsequent edit, even if the user typed the same characters twice.
  if (!blocksSend(sent) || sent.phase === "unknown" && action.outcome === "accepted") return drafts
  const phase = action.outcome
  if (phase === "completed") return {...drafts, [id]:{...draft, text:untouched ? "" : draft.text, submission:undefined}}
  return {...drafts, [id]:{...draft, text:untouched ? (phase === "accepted" ? "" : sent.text) : draft.text,
    submission:{...sent,phase}}}
}

export function disconnectDrafts(drafts: CodingDrafts): CodingDrafts {
  let result = drafts
  for (const d of Object.values(drafts)) {
    if (d.submission && (d.submission.phase === "waiting" || d.submission.phase === "accepted")) {
      result = editCodingDrafts(result,{type:"ACP_DRAFT_RECEIPT",threadId:d.threadId,submissionId:d.submission.id,outcome:"unknown"})
    }
  }
  return result
}

// Never restore a live route, choice of assistant, permission or completed
// result from session storage. A previous document may have lost its ACK.
export function restoreCodingDrafts(current: CodingDrafts, snapshot: unknown): CodingDrafts {
  if (!Array.isArray(snapshot)) return current
  const result = {...current}
  for (const row of snapshot) {
    if (!row || typeof row.threadId !== "string" || !row.threadId ||
        typeof row.sessionId !== "string" || typeof row.text !== "string") continue
    const {threadId, sessionId, text} = row
    const id = key(threadId,sessionId)
    const previous = result[id]
    const sent = row.submission
    if (!sent || typeof sent.id !== "string" || !sent.id || typeof sent.text !== "string") {
      if (!previous && text) result[id] = {threadId,sessionId,text,revision:1}
      continue
    }
    if (previous?.submission) continue
    const phase = sent.phase === "failed" || sent.phase === "rejected" || sent.phase === "stopped" ? sent.phase : "unknown"
    if (phase === "unknown" && pendingDraft(result,threadId)) continue
    const untouched = !previous && row.revision === sent.revision
    result[id] = {threadId,sessionId,text:previous?.text ?? (untouched ? sent.text : text),revision:untouched ? 1 : 2,
      submission:{id:sent.id,text:sent.text,phase,revision:1}}
  }
  return result
}

export function reconcileDrafts(drafts: CodingDrafts, threadId: string, receipts: unknown): CodingDrafts {
  const pending = pendingDraft(drafts, threadId)?.submission
  if (!pending || pending.phase !== "unknown" || !Array.isArray(receipts) || receipts.length > 64) return drafts
  const matched = receipts.filter(item => item?.submission_id === pending.id)
  if (matched.length !== 1 || !["completed","rejected","failed","stopped"].includes(matched[0].turn_outcome)) return drafts
  return editCodingDrafts(drafts, {type:"ACP_DRAFT_RECEIPT", threadId,
    submissionId:pending.id, outcome:matched[0].turn_outcome})
}
