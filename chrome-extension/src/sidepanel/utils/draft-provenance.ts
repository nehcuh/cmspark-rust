export type DraftOwner = string | null

export type RestorableThreadRef = {
  id: string
  title: string
  sourceTaints?: number
}

const EMPTY_THREAD_REFS: RestorableThreadRef[] = []

export interface DraftStore {
  drafts: Map<DraftOwner, string>
  privateDrafts: Set<DraftOwner>
  draftTaints: Map<DraftOwner, number>
  draftThreadRefs: Map<DraftOwner, RestorableThreadRef[]>
}

export function createDraftStore(): DraftStore {
  return {
    drafts: new Map(),
    privateDrafts: new Set(),
    draftTaints: new Map(),
    draftThreadRefs: new Map(),
  }
}

export function getDraftThreadRefs(store: DraftStore, owner: DraftOwner): RestorableThreadRef[] {
  return store.draftThreadRefs.get(owner) ?? EMPTY_THREAD_REFS
}

export function setDraftThreadRefs(
  store: DraftStore,
  owner: DraftOwner,
  change: RestorableThreadRef[] | ((previous: RestorableThreadRef[]) => RestorableThreadRef[]),
): DraftStore {
  const before = store.draftThreadRefs.get(owner) ?? EMPTY_THREAD_REFS
  const nextList = typeof change === "function" ? change(before) : change
  if (nextList.length === 0 && !store.draftThreadRefs.has(owner)) return store
  if (
    nextList.length === before.length &&
    nextList.every((item, idx) => item.id === before[idx]?.id && item.title === before[idx]?.title)
  ) {
    return store
  }
  const draftThreadRefs = new Map(store.draftThreadRefs)
  if (nextList.length > 0) draftThreadRefs.set(owner, [...nextList])
  else draftThreadRefs.delete(owner)
  return { ...store, draftThreadRefs }
}

/** UnknownLegacy taint bitmask (`1 << 2`, matching `desktop/src/store/taints.rs:10`). */
export const UNKNOWN_LEGACY_TAINT_MASK = 1 << 2

/**
 * Derive conservative sticky draft provenance when inserting a cross-thread
 * title (`@「title」`) into the composer (`R58-P0-01`):
 * - Explicit `sourceTaints > 0` propagates the exact bitmask (e.g. `17` for `VisualFrames`).
 * - Explicit `sourceTaints === 0` stays clean.
 * - Missing/unavailable `sourceTaints` fails closed conservatively as `UnknownLegacy` (`4`)
 *   so editing a derived thread title after dropping its chip can never leak into public research.
 */
export function deriveThreadTitleProvenance(choice?: {
  sourceTaints?: number
}): { privateMaterial: boolean; sourceTaints?: number } {
  const rawMask =
    typeof choice?.sourceTaints === "number" &&
    Number.isSafeInteger(choice.sourceTaints) &&
    choice.sourceTaints >= 0
      ? choice.sourceTaints
      : undefined
  if (rawMask !== undefined && rawMask > 0) {
    return { privateMaterial: true, sourceTaints: rawMask }
  }
  if (rawMask === 0) {
    return { privateMaterial: false }
  }
  return { privateMaterial: true, sourceTaints: UNKNOWN_LEGACY_TAINT_MASK }
}

function validTaintMask(mask: unknown): number | undefined {
  return typeof mask === "number" && Number.isSafeInteger(mask) && mask >= 0
    ? mask
    : undefined
}

/**
 * Union provenance masks across every thread contributing text to a displayed
 * `@` mention title (`R59-P0-01`). Any missing/unavailable contributor fails
 * closed independently to `UNKNOWN_LEGACY_TAINT_MASK` (`4`).
 */
export function combineThreadTitleProvenance(masks: ReadonlyArray<number | undefined>): number {
  if (masks.length === 0) return UNKNOWN_LEGACY_TAINT_MASK
  let combined = 0
  for (const m of masks) {
    const valid = validTaintMask(m)
    combined |= valid !== undefined ? valid : UNKNOWN_LEGACY_TAINT_MASK
  }
  return combined
}

/**
 * Compute the complete provenance mask for an `@` thread mention, covering BOTH
 * the worker thread and its parent thread whenever a worker mention displays
 * `子任务 · <worker role> · 属于「<current parent title>」` (`R59-P0-01`).
 */
export function resolveThreadMentionProvenance(
  thread: {
    agent_role?: string
    parent_thread_id?: string | null
    source_taints?: number
    parent_source_taints?: number
  },
  parent?: { source_taints?: number } | null,
): number {
  const isWorker = thread.agent_role === "worker" && Boolean(thread.parent_thread_id)
  if (!isWorker) {
    return combineThreadTitleProvenance([thread.source_taints])
  }
  const rowParentMask = validTaintMask(thread.parent_source_taints)
  if (parent) {
    const liveParentMask = validTaintMask(parent.source_taints)
    const parentMask =
      liveParentMask !== undefined && rowParentMask !== undefined
        ? liveParentMask | rowParentMask
        : (liveParentMask ?? rowParentMask)
    return combineThreadTitleProvenance([thread.source_taints, parentMask])
  }
  if (rowParentMask !== undefined) {
    return combineThreadTitleProvenance([thread.source_taints, rowParentMask])
  }
  return combineThreadTitleProvenance([thread.source_taints])
}

/**
 * Derive monotonic provenance for an edited `chat.regenerate` caption from the
 * original message row (`R42-P1-07`).
 * - Explicitly clean (`private_material === false` with `source_taints === 0` or omitted,
 *   or `source_taints === 0` with `private_material !== true`) stays clean.
 * - Explicitly private or tainted preserves exact `sourceTaints`.
 * - Missing/unavailable classification fails closed conservatively as `UnknownLegacy` (`4`).
 */
export function deriveEditedRegenProvenance(
  msg?: { private_material?: boolean; source_taints?: number },
): { privateMaterial: boolean; sourceTaints?: number } {
  const rawMask =
    typeof msg?.source_taints === "number" &&
    Number.isSafeInteger(msg.source_taints) &&
    msg.source_taints >= 0
      ? msg.source_taints
      : undefined
  if (rawMask !== undefined && rawMask > 0) {
    return { privateMaterial: true, sourceTaints: rawMask }
  }
  if (msg?.private_material === true) {
    return { privateMaterial: true, sourceTaints: 1 }
  }
  if (msg?.private_material === false || rawMask === 0) {
    return { privateMaterial: false }
  }
  return { privateMaterial: true, sourceTaints: UNKNOWN_LEGACY_TAINT_MASK }
}

function mergeTaintMask(existing: number | undefined, incoming: number | undefined): number | undefined {
  const a = typeof existing === "number" && Number.isSafeInteger(existing) && existing > 0 ? existing : 0
  const b = typeof incoming === "number" && Number.isSafeInteger(incoming) && incoming > 0 ? incoming : 0
  const combined = a | b
  return combined > 0 ? combined : undefined
}

export function setDraftText(
  store: DraftStore,
  owner: DraftOwner,
  change: string | ((previous: string) => string),
  options?: {
    privateMaterial?: boolean
    sourceTaints?: number
    clearPrivate?: boolean
    threadRefs?: RestorableThreadRef[]
    clearThreadRefs?: boolean
  },
): DraftStore {
  const before = store.drafts.get(owner) || ""
  const value = typeof change === "function" ? change(before) : change
  const wasPrivate = store.privateDrafts.has(owner)
  const prevTaints = store.draftTaints.get(owner)
  const prevRefs = store.draftThreadRefs.get(owner)
  const nextPrivate =
    options?.clearPrivate === true
      ? false
      : options?.privateMaterial === true ||
          (typeof options?.sourceTaints === "number" &&
            Number.isSafeInteger(options.sourceTaints) &&
            options.sourceTaints > 0)
        ? true
        : wasPrivate
  const nextTaints =
    options?.clearPrivate === true ? undefined : mergeTaintMask(prevTaints, options?.sourceTaints)
  const shouldUpdateRefs =
    options?.threadRefs !== undefined ||
    options?.clearThreadRefs === true ||
    options?.clearPrivate === true
  const nextRefs = shouldUpdateRefs
    ? options?.threadRefs && options.threadRefs.length > 0
      ? [...options.threadRefs]
      : undefined
    : prevRefs
  const refsUnchanged =
    !shouldUpdateRefs ||
    (prevRefs === undefined && nextRefs === undefined) ||
    (prevRefs !== undefined &&
      nextRefs !== undefined &&
      prevRefs.length === nextRefs.length &&
      prevRefs.every((r, i) => r.id === nextRefs[i]?.id && r.title === nextRefs[i]?.title))
  if (before === value && wasPrivate === nextPrivate && prevTaints === nextTaints && refsUnchanged) {
    return store
  }
  const drafts = new Map(store.drafts)
  if (value) drafts.set(owner, value)
  else drafts.delete(owner)
  const privateDrafts = new Set(store.privateDrafts)
  if (nextPrivate) privateDrafts.add(owner)
  else privateDrafts.delete(owner)
  const draftTaints = new Map(store.draftTaints)
  if (nextTaints !== undefined) draftTaints.set(owner, nextTaints)
  else draftTaints.delete(owner)
  const draftThreadRefs = shouldUpdateRefs ? new Map(store.draftThreadRefs) : store.draftThreadRefs
  if (shouldUpdateRefs) {
    if (nextRefs && nextRefs.length > 0) draftThreadRefs.set(owner, nextRefs)
    else draftThreadRefs.delete(owner)
  }
  return { drafts, privateDrafts, draftTaints, draftThreadRefs }
}

export function fillDraftFromEvent(
  store: DraftStore,
  owner: DraftOwner,
  detail: { text?: string; privateMaterial?: boolean; sourceTaints?: number } | null | undefined,
): DraftStore {
  if (!detail?.text) return store
  return setDraftText(store, owner, detail.text, {
    privateMaterial: detail.privateMaterial === true,
    sourceTaints: detail.sourceTaints,
  })
}

export function adoptDraftStore(store: DraftStore, threadId: string): DraftStore {
  const hadPendingDraft = store.drafts.has(null)
  const hadPendingPrivate = store.privateDrafts.has(null)
  const pendingTaints = store.draftTaints.get(null)
  const pendingRefs = store.draftThreadRefs.get(null)
  if (!hadPendingDraft && !hadPendingPrivate && pendingTaints === undefined && !pendingRefs?.length) {
    return store
  }
  const hadExistingTarget = store.drafts.has(threadId)
  const drafts = new Map(store.drafts)
  const pendingText = drafts.get(null)
  if (pendingText !== undefined) {
    drafts.delete(null)
    if (!drafts.has(threadId)) drafts.set(threadId, pendingText)
  }
  const privateDrafts = new Set(store.privateDrafts)
  if (hadPendingPrivate) {
    privateDrafts.delete(null)
    if (!hadExistingTarget) {
      privateDrafts.add(threadId)
    }
  }
  const draftTaints = new Map(store.draftTaints)
  if (pendingTaints !== undefined) {
    draftTaints.delete(null)
    if (!hadExistingTarget) {
      const merged = mergeTaintMask(draftTaints.get(threadId), pendingTaints)
      if (merged !== undefined) draftTaints.set(threadId, merged)
    }
  }
  const draftThreadRefs = new Map(store.draftThreadRefs)
  if (pendingRefs !== undefined) {
    draftThreadRefs.delete(null)
    if (!hadExistingTarget && pendingRefs.length > 0 && !draftThreadRefs.has(threadId)) {
      draftThreadRefs.set(threadId, [...pendingRefs])
    }
  }
  return { drafts, privateDrafts, draftTaints, draftThreadRefs }
}

export function restoreDraftStore(
  store: DraftStore,
  threadId: DraftOwner,
  text: string,
  privateMaterial: boolean,
  sourceTaints?: number,
  threadRefs?: RestorableThreadRef[],
): DraftStore {
  const hadExisting = store.drafts.has(threadId)
  if (hadExisting) return store
  const drafts = new Map(store.drafts).set(threadId, text)
  const mergedTaints = mergeTaintMask(store.draftTaints.get(threadId), sourceTaints)
  const privateDrafts = new Set(store.privateDrafts)
  if (privateMaterial || mergedTaints !== undefined) privateDrafts.add(threadId)
  const draftTaints = new Map(store.draftTaints)
  if (mergedTaints !== undefined) draftTaints.set(threadId, mergedTaints)
  const draftThreadRefs = new Map(store.draftThreadRefs)
  if (threadRefs && threadRefs.length > 0) draftThreadRefs.set(threadId, [...threadRefs])
  else draftThreadRefs.delete(threadId)
  return { drafts, privateDrafts, draftTaints, draftThreadRefs }
}

export interface QueuedComposerRestore {
  id: string
  threadId?: string
  text: string
  privateMaterial?: boolean
  sourceTaints?: number
  threadRefs?: RestorableThreadRef[]
  conflicted?: boolean
}

/**
 * Apply queued restorations ONLY for non-conflicted threads whose composer draft is
 * currently empty. Once a conflict is recorded (newer draft exists in the same thread),
 * it is marked `conflicted` and retained until an explicit user restore or dismissal
 * — never silently auto-applied later if the draft happens to become empty (R12-P1-05, R13-P1-06).
 */
export function applyQueuedRestores(
  store: DraftStore,
  restores: readonly QueuedComposerRestore[],
  fallbackOwner: DraftOwner,
): {
  store: DraftStore
  appliedIds: string[]
  appliedOwners: DraftOwner[]
  appliedThreadRefs: Map<DraftOwner, RestorableThreadRef[]>
  conflictedIds: string[]
  remaining: QueuedComposerRestore[]
} {
  let next = store
  const appliedIds: string[] = []
  const appliedOwners: DraftOwner[] = []
  const appliedThreadRefs = new Map<DraftOwner, RestorableThreadRef[]>()
  const conflictedIds: string[] = []
  const remaining: QueuedComposerRestore[] = []
  for (const restore of restores) {
    if (!restore.text) {
      appliedIds.push(restore.id)
      continue
    }
    if (restore.conflicted) {
      remaining.push(restore)
      continue
    }
    const owner = restore.threadId || fallbackOwner
    if (next.drafts.has(owner)) {
      conflictedIds.push(restore.id)
      remaining.push({ ...restore, conflicted: true })
      continue
    }
    next = restoreDraftStore(
      next,
      owner,
      restore.text,
      restore.privateMaterial === true,
      restore.sourceTaints,
      restore.threadRefs,
    )
    appliedIds.push(restore.id)
    appliedOwners.push(owner)
    appliedThreadRefs.set(owner, restore.threadRefs ? [...restore.threadRefs] : [])
  }
  return { store: next, appliedIds, appliedOwners, appliedThreadRefs, conflictedIds, remaining }
}

/** Explicitly replace a thread's draft with a recovered failed-upload draft and its provenance. */
export function forceRestoreDraftStore(
  store: DraftStore,
  threadId: DraftOwner,
  text: string,
  privateMaterial: boolean,
  sourceTaints?: number,
  threadRefs?: RestorableThreadRef[],
): DraftStore {
  return setDraftText(store, threadId, text, {
    privateMaterial,
    sourceTaints,
    threadRefs: threadRefs ?? [],
    clearThreadRefs: !threadRefs?.length,
  })
}

/** Foreground draft revision advances ONLY when the active thread's own draft changed (`R27-P2-06`). */
export function shouldBumpForegroundRevisionForRestores(
  appliedOwners: readonly DraftOwner[],
  activeOwner: DraftOwner,
): boolean {
  return appliedOwners.includes(activeOwner)
}

/** Asynchronous `knowledge.match_context` reply is accepted ONLY if thread, text, AND draft revision still match (`R27-P2-05`). */
export function shouldAcceptMatchContextReply(params: {
  matchRevision: number
  currentRevision: number
  expectedThread: string
  reviewerThread?: string | null
  expectedText: string
  reviewerText?: string | null
}): boolean {
  return (
    params.currentRevision === params.matchRevision &&
    params.reviewerThread === params.expectedThread &&
    params.reviewerText === params.expectedText
  )
}

export interface ChatSendInput {
  steer?: boolean
  enqueue?: boolean
  threadId: string | null | undefined
  message: string
  skillIds?: unknown
  chat_context?: unknown
  taskWindow?: boolean
  context_review?: unknown
  private_material?: boolean
  derived_suggestion?: boolean
  source_taints?: number
  context_refs?: unknown
}

export interface ChatSendRejectMessage {
  threadId?: unknown
  thread_id?: unknown
  steer?: unknown
  enqueue?: unknown
}

/**
 * Build the runtime broadcast frame for extension-local `chat.send` rejections
 * (`supportsChatContext`, `context_review`, or disconnected WS send) so secondary
 * steer/enqueue failures always emit `type: "chat.error"` with `secondary_request: true`
 * and never clear primary run busy/task-window state (`R12-P1-06`).
 */
export function buildChatSendErrorFrame(
  message: ChatSendRejectMessage,
  error: string,
  disconnectedPrimary = false,
): Record<string, unknown> {
  const secondary = message.steer === true || message.enqueue === true
  const rawThread =
    typeof message.threadId === "string" && message.threadId
      ? message.threadId
      : typeof message.thread_id === "string" && message.thread_id
        ? message.thread_id
        : undefined
  if (disconnectedPrimary && !secondary) {
    return { type: "error", error }
  }
  return {
    type: "chat.error",
    ...(rawThread ? { thread_id: rawThread } : {}),
    ...(secondary ? { secondary_request: true } : {}),
    error,
  }
}

export function buildChatWireFrame(
  message: ChatSendInput,
  clientMessageId: string,
  context?: object,
  pin?: string,
) {
  const derivedProvenance = {
    ...(message.private_material === true || message.derived_suggestion === true
      ? { private_material: true }
      : {}),
    ...(message.derived_suggestion === true ? { derived_suggestion: true } : {}),
    ...(typeof message.source_taints === "number" && Number.isSafeInteger(message.source_taints)
      ? { source_taints: message.source_taints }
      : {}),
  }
  if (message.steer === true) {
    return {
      type: "chat.steer" as const,
      ...(clientMessageId ? { id: clientMessageId, client_message_id: clientMessageId } : {}),
      thread_id: message.threadId,
      message: message.message,
      ...derivedProvenance,
      ...(Array.isArray(message.context_refs) && message.context_refs.length > 0
        ? { context_refs: message.context_refs }
        : {}),
    }
  }
  return {
    type: "chat.create" as const,
    ...(clientMessageId ? { id: clientMessageId } : {}),
    thread_id: message.threadId,
    message: message.message,
    skill_ids: message.skillIds,
    clientMessageId,
    chat_context: message.chat_context,
    ...(message.taskWindow === true ? { browser_task_window: true } : {}),
    ...(pin !== undefined ? { browser_source: pin } : {}),
    ...(message.context_review !== undefined ? { context_review: message.context_review } : {}),
    ...(message.enqueue === true ? { enqueue: true } : {}),
    ...derivedProvenance,
    ...(context || {}),
    ...(Array.isArray(message.context_refs) ? { context_refs: message.context_refs } : {}),
  }
}

export function sanitizeFleetSubtask(s: string): string {
  return s.replace(/[\x00-\x1F\x7F]+/g, " ").replace(/\s+/g, " ").trim().slice(0, 160)
}

export function buildFleetAcceptText(subtasks: string[]): string {
  const list = subtasks
    .map((s) => sanitizeFleetSubtask(s))
    .filter(Boolean)
    .map((s, i) => `${i + 1}) ${s}`)
    .join("\n")
  return [
    "同意多路并行。请将以下子任务分派给 worker 执行（用 spawn_worker，每次仍需我在确认中心批准）：",
    list,
    "全部完成后把各 worker 的结果汇总给我。",
  ].join("\n")
}

export function buildFleetAcceptMessage(
  threadId: string,
  subtasks: string[],
  opts?: { steer?: boolean; enqueue?: boolean; privateMaterial?: boolean; sourceTaints?: number },
) {
  return {
    type: "chat.send" as const,
    threadId,
    message: buildFleetAcceptText(subtasks),
    private_material: opts?.privateMaterial !== false,
    derived_suggestion: true as const,
    ...(typeof opts?.sourceTaints === "number" && Number.isSafeInteger(opts.sourceTaints)
      ? { source_taints: opts.sourceTaints }
      : {}),
    ...(opts?.steer ? { steer: true } : {}),
    ...(opts?.enqueue ? { enqueue: true } : {}),
  }
}

export interface FileUploadInput {
  threadId: string | null | undefined
  files?: unknown
  uploadId?: string
  partCount?: number
  message?: string
  skillIds?: unknown
  chat_context?: unknown
  clientMessageId?: string
  private_material?: boolean
  derived_suggestion?: boolean
  source_taints?: number
  context_refs?: unknown
}

export function buildUploadWireFrame(
  message: FileUploadInput,
  context?: object,
) {
  const derivedProvenance = {
    ...(message.private_material === true || message.derived_suggestion === true
      ? { private_material: true }
      : {}),
    ...(message.derived_suggestion === true ? { derived_suggestion: true } : {}),
    ...(typeof message.source_taints === "number" && Number.isSafeInteger(message.source_taints)
      ? { source_taints: message.source_taints }
      : {}),
  }
  return {
    type: "file.upload" as const,
    thread_id: message.threadId,
    // Inline `files` and multipart `upload_id`/`part_count` are mutually exclusive on the wire (`R19-P1-01`).
    ...(message.files !== undefined
      ? { files: message.files }
      : message.uploadId
        ? { upload_id: message.uploadId, part_count: message.partCount }
        : {}),
    message: message.message || "",
    skill_ids: message.skillIds || [],
    chat_context: message.chat_context,
    ...(typeof message.clientMessageId === "string" && message.clientMessageId
      ? { id: message.clientMessageId, clientMessageId: message.clientMessageId }
      : {}),
    ...derivedProvenance,
    ...(context || {}),
    ...(Array.isArray(message.context_refs) && message.context_refs.length > 0
      ? { context_refs: message.context_refs }
      : {}),
  }
}

export function reconcileDraftPurges(
  store: DraftStore,
  seenPurgeSeq: Record<string, number>,
  purgeByThread: Record<string, number> | undefined,
): { store: DraftStore; seenPurgeSeq: Record<string, number>; purgedIds: string[] } {
  if (!purgeByThread) {
    return { store, seenPurgeSeq, purgedIds: [] }
  }
  let nextStore = store
  let nextSeen = seenPurgeSeq
  const purgedIds: string[] = []
  for (const [tid, seq] of Object.entries(purgeByThread)) {
    const prevSeen = nextSeen[tid] ?? 0
    if (seq > prevSeen) {
      if (nextSeen === seenPurgeSeq) {
        nextSeen = { ...seenPurgeSeq }
      }
      nextSeen[tid] = seq
      purgedIds.push(tid)
      nextStore = setDraftText(nextStore, tid, "", { clearPrivate: true, clearThreadRefs: true })
    }
  }
  return { store: nextStore, seenPurgeSeq: nextSeen, purgedIds }
}

export function isSecondaryChatError(msg: Record<string, unknown> | null | undefined): boolean {
  if (!msg || typeof msg !== "object") return false
  if (msg.secondary_request === true) return true
  if (msg.request_type === "chat.steer") return true
  const raw = typeof msg.error === "string" ? msg.error : ""
  return (
    raw === "queue_full" ||
    raw === "client_message_conflict" ||
    raw === "queued_message_too_large" ||
    raw === "thread_busy" ||
    raw === "queued_predecessor_failed" ||
    raw === "board_complete" ||
    raw === "loop_blocked" ||
    raw === "idle_enqueue"
  )
}
