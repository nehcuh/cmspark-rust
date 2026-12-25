import type { FileAttachment } from "../types"

export interface ThreadAttachmentBucket {
  files: FileAttachment[]
  gen: number
}

export interface ThreadAttachmentState {
  buckets: Record<string, ThreadAttachmentBucket>
  seenClearSeq: Record<string, number>
}

export const DRAFT_ATTACHMENT_OWNER = "__draft__"

export function attachmentOwnerKey(threadId: string | null | undefined): string {
  return threadId && threadId.trim() ? threadId : DRAFT_ATTACHMENT_OWNER
}

export function createThreadAttachmentState(
  initialClearByThread?: Record<string, number>,
): ThreadAttachmentState {
  return {
    buckets: {},
    seenClearSeq: initialClearByThread ? { ...initialClearByThread } : {},
  }
}

export function filesForThread(
  state: ThreadAttachmentState,
  threadId: string | null | undefined,
): FileAttachment[] {
  return state.buckets[attachmentOwnerKey(threadId)]?.files ?? []
}

export function generationForThread(
  state: ThreadAttachmentState,
  threadId: string | null | undefined,
): number {
  return state.buckets[attachmentOwnerKey(threadId)]?.gen ?? 0
}

/**
 * Append asynchronously-ingested files into the originating thread bucket ONLY if its
 * generation has not changed since ingest started (e.g. not cleared/sent/removed mid-read, `R18-P1-08`).
 */
export function appendFilesForThread(
  state: ThreadAttachmentState,
  ownerKey: string,
  expectedGen: number,
  incoming: readonly FileAttachment[],
): { state: ThreadAttachmentState; files: FileAttachment[] } | null {
  const bucket = state.buckets[ownerKey] ?? { files: [], gen: 0 }
  if (bucket.gen !== expectedGen) return null
  const files = [...bucket.files, ...incoming]
  return {
    files,
    state: {
      ...state,
      buckets: {
        ...state.buckets,
        [ownerKey]: { files, gen: bucket.gen },
      },
    },
  }
}

export function setFilesForThread(
  state: ThreadAttachmentState,
  ownerKey: string,
  updater: FileAttachment[] | ((prev: FileAttachment[]) => FileAttachment[]),
): ThreadAttachmentState {
  const bucket = state.buckets[ownerKey] ?? { files: [], gen: 0 }
  const nextFiles = typeof updater === "function" ? updater(bucket.files) : updater
  return {
    ...state,
    buckets: {
      ...state.buckets,
      [ownerKey]: { files: nextFiles, gen: bucket.gen + 1 },
    },
  }
}

export function removeFileForThread(
  state: ThreadAttachmentState,
  ownerKey: string,
  index: number,
): ThreadAttachmentState {
  const bucket = state.buckets[ownerKey] ?? { files: [], gen: 0 }
  return {
    ...state,
    buckets: {
      ...state.buckets,
      [ownerKey]: {
        files: bucket.files.filter((_, i) => i !== index),
        // Preserve bucket generation on single-file removal so an unrelated file
        // currently being read/compressed asynchronously is not dropped (`R24-P2-09`).
        // Upload dispatch (`bumpGenerationForThread`) and whole-bucket clears
        // (`setFilesForThread` / `reconcileUploadClears`) still increment `gen`.
        gen: bucket.gen,
      },
    },
  }
}

/**
 * Bump the generation counter for a thread bucket without clearing its staged files
 * when dispatching an upload, so any concurrent async FileReader started before send
 * cannot append into the in-flight upload bucket and later be wiped by the upload's ack (`R19-P2-02`).
 */
export function bumpGenerationForThread(
  state: ThreadAttachmentState,
  ownerKey: string,
): ThreadAttachmentState {
  const bucket = state.buckets[ownerKey] ?? { files: [], gen: 0 }
  return {
    ...state,
    buckets: {
      ...state.buckets,
      [ownerKey]: { files: bucket.files, gen: bucket.gen + 1 },
    },
  }
}

/**
 * Finalize an asynchronous attachment ingest against the originating thread bucket
 * and originating draft revision (`R18-P1-08`, `R24-P2-09`, `R25-P1-02`).
 *
 * - Returns `null` when the bucket generation advanced mid-read (upload dispatch,
 *   text-only submission, steer/enqueue submission, or whole-bucket clear).
 * - Permits `shouldAutoSend` ONLY when the user is still on the owning thread AND
 *   the draft text & revision are unchanged from when the gesture began.
 */
export function resolveIngestCompletion(args: {
  state: ThreadAttachmentState
  ownerKey: string
  activeOwnerKey: string
  startGen: number
  startDraftText: string
  currentDraftText: string
  startDraftRevision: number
  currentDraftRevision: number
  incoming: readonly FileAttachment[]
  fromGesture: boolean
  addedImages: number
}): { state: ThreadAttachmentState; files: FileAttachment[]; shouldAutoSend: boolean } | null {
  const appended = appendFilesForThread(args.state, args.ownerKey, args.startGen, args.incoming)
  if (!appended) return null
  const sameDraft =
    args.activeOwnerKey === args.ownerKey &&
    args.startDraftText.trim().length > 0 &&
    args.currentDraftText === args.startDraftText &&
    args.currentDraftRevision === args.startDraftRevision
  return {
    state: appended.state,
    files: appended.files,
    shouldAutoSend: sameDraft && args.fromGesture && args.addedImages > 0,
  }
}

/**
 * Apply every advanced per-thread upload clear counter strictly to its owning thread's
 * attachment bucket so background or other-view acknowledgments never clear another
 * thread's staged files (`R18-P1-08`).
 */
export function reconcileUploadClears(
  state: ThreadAttachmentState,
  clearByThread: Record<string, number> | undefined,
): ThreadAttachmentState {
  if (!clearByThread) return state
  let nextBuckets = state.buckets
  let nextSeen = state.seenClearSeq
  let changed = false
  for (const [tid, seq] of Object.entries(clearByThread)) {
    const prevSeen = nextSeen[tid] ?? 0
    if (seq > prevSeen) {
      if (!changed) {
        nextBuckets = { ...state.buckets }
        nextSeen = { ...state.seenClearSeq }
        changed = true
      }
      nextSeen[tid] = seq
      const prevBucket = nextBuckets[tid]
      nextBuckets[tid] = { files: [], gen: (prevBucket?.gen ?? 0) + 1 }
    }
  }
  return changed ? { buckets: nextBuckets, seenClearSeq: nextSeen } : state
}
