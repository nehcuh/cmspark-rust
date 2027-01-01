import type { Message, Thread } from "../types"
import { decideActiveThreadList } from "../navigation/startup-destination"
import { codingSessionMembership, pruneCodingSessionCache } from "../utils/coding-session-cache"
import { historySelectThreadId, threadHistoryRequestId } from "../../utils/thread-history"
import { addTranscriptMessage } from "./transcript"
import type { AgentState } from "./agentStore"

/** The selected transcript and one previous transcript fit in the panel cache. */
export const MESSAGES_BY_THREAD_LRU = 2

export function cacheThreadMessages(cache: Record<string, Message[]>, order: string[], threadId: string, messages?: Message[]) {
  const nextCache = { ...cache }
  if (messages) nextCache[threadId] = messages
  const nextOrder = order.filter(id => id !== threadId)
  nextOrder.push(threadId)
  while (nextOrder.length > MESSAGES_BY_THREAD_LRU) delete nextCache[nextOrder.shift()!]
  return { cache: nextCache, order: nextOrder }
}

function threadSettings(thread?: Thread, previous?: AgentState) {
  return {
    pinnedTabIds: thread?.pinned_tabs ?? previous?.pinnedTabIds ?? [],
    activeSkillIds: thread?.active_skill_ids ?? previous?.activeSkillIds ?? [],
    activeKnowledgeIds: thread?.active_knowledge_ids ?? previous?.activeKnowledgeIds ?? [],
    skillSelectionMode: thread?.skill_selection_mode || previous?.skillSelectionMode || "auto",
    knowledgeSelectionMode: thread?.knowledge_selection_mode || previous?.knowledgeSelectionMode || "auto",
    knowledgeSmartMatch: thread?.knowledge_smart_match !== false,
    knowledgeRouteByGroup: thread?.knowledge_route_by_group === true,
    mcpSelectionMode: thread?.mcp_selection_mode || previous?.mcpSelectionMode || "auto",
    activeMcpServerIds: thread?.active_mcp_server_ids ?? previous?.activeMcpServerIds ?? [],
  }
}

export function selectThread(
  state: AgentState,
  threadId: string | null,
  reason: "select" | "created" | "removed" = "select",
  historyRequestId?: string,
): AgentState {
  const acceptedRequestId = threadId && historyRequestId && historySelectThreadId(historyRequestId) === threadId
    ? historyRequestId
    : undefined
  // Re-selecting the open thread must not wipe it, but a new fetch has its own receipt.
  if (reason === "select" && threadId && threadId === state.activeThreadId) {
    if (!acceptedRequestId || acceptedRequestId === state.historyRequestId) return state
    return { ...state, historyRequestId: acceptedRequestId }
  }
  const threads = Array.isArray(state.threads) ? state.threads : []
  const thread = threads.find(row => row.id === threadId)
  let cached = { cache: state.messagesByThreadId, order: state.messagesCacheOrder }
  if (reason !== "removed" && state.activeThreadId && state.activeThreadId !== threadId &&
      !(state.hydrating && state.messages.length === 0)) {
    cached = cacheThreadMessages(cached.cache, cached.order, state.activeThreadId, state.messages)
  }
  if (threadId) {
    cached = cacheThreadMessages(cached.cache, cached.order, threadId, reason === "created" ? [] : undefined)
  }
  const hit = !!threadId && Object.hasOwn(cached.cache, threadId)
  const hydrating = !!threadId && !hit
  let displayedMessages = hit && threadId ? cached.cache[threadId]! : []
  let nextPendingNotices = state.pendingThreadNoticesById
  // On cache hit, drain any pending background local notices into the visible transcript
  // (on cache miss, `SET_MESSAGES` drains them right after server hydration, `R34-P2-04`).
  if (hit && threadId && nextPendingNotices && nextPendingNotices[threadId]?.length) {
    for (const notice of nextPendingNotices[threadId]!) {
      displayedMessages = addTranscriptMessage(displayedMessages, notice)
    }
    cached = {
      cache: { ...cached.cache, [threadId]: displayedMessages },
      order: cached.order,
    }
    const { [threadId]: _drained, ...restNotices } = nextPendingNotices
    nextPendingNotices = restNotices
  }
  const revision = state.activeThreadSelectionRevision + 1
  const records = pruneCodingSessionCache(state.codingSessionsById, threadId, state.codingSessionIdByThread)
  return {
    ...state,
    ...threadSettings(thread),
    activeThreadId: threadId,
    codingCreatedThreadId: undefined,
    activeThreadSelectionRevision: revision,
    offlineFleet: undefined,
    historyRequestId: threadId ? (acceptedRequestId ?? threadHistoryRequestId(threadId, String(revision))) : null,
    historyStatusOwner: hydrating ? "加载中" : null,
    messages: displayedMessages,
    messagesByThreadId: cached.cache,
    messagesCacheOrder: cached.order,
    ...(nextPendingNotices !== state.pendingThreadNoticesById
      ? { pendingThreadNoticesById: nextPendingNotices }
      : {}),
    hydrating,
    historyLoadStatus: reason === "removed" && threadId ? "refresh" : "ready",
    streamingContent: "",
    streamingReasoning: "",
    processingStatus: hydrating ? "加载中" : null,
    isProcessing: false,
    lastBrowserToolAt: null,
    modePin: null,
    workspaceHints: null,
    codingWorkspace: undefined,
    overlayStandby: null,
    codingHistory: null,
    codingOperationError: null,
    codingManualEntry: null,
    codingSessionsById: records,
    codingSessionIdsByThread: codingSessionMembership(records, state.codingSessionIdsByThread, state.codingSessionIdByThread),
  }
}

export function removeThreads(
  state: AgentState,
  ids: readonly string[],
  options?: { permanent?: boolean },
): AgentState {
  if (!ids.length) return state
  const removed = new Set(ids)
  const permanent = options?.permanent === true
  const threads = state.threads.filter(row => !removed.has(row.id))
  const messagesByThreadId = { ...state.messagesByThreadId }
  const threadBusyById = { ...state.threadBusyById }
  const modelBusyByThreadId = state.modelBusyByThreadId ? { ...state.modelBusyByThreadId } : undefined
  const uploadBusyByThreadId = state.uploadBusyByThreadId ? { ...state.uploadBusyByThreadId } : undefined
  const pendingThreadNoticesById = state.pendingThreadNoticesById
    ? { ...state.pendingThreadNoticesById }
    : undefined
  // Preserve LRU-independent provenance across recoverable soft-delete/trash/archive so
  // restoring a thread and re-hydrating legacy history NEVER downgrades `VisualFrames`
  // or private-material classification; only purge on confirmed permanent deletion (`R55-P0-01`, `R56-P0-01`).
  const provenanceByThreadId =
    permanent && state.provenanceByThreadId ? { ...state.provenanceByThreadId } : undefined
  // On confirmed permanent deletion, also clean disconnected pending sends, pending uploads,
  // queued composer restores, and invalidate component-owned draft/attachment buckets for
  // those thread IDs so recreating the same public thread ID can never revive an old private
  // caption or staged file (`R56-P2-01`, `R57-P1-11`, `R57-P2-01`).
  let pendingChatSends = state.pendingChatSends
  const purgedRestoreIds: string[] = []
  if (permanent && pendingChatSends) {
    let changed = false
    const kept: NonNullable<AgentState["pendingChatSends"]> = {}
    for (const [key, entry] of Object.entries(pendingChatSends)) {
      if (removed.has(entry.threadId)) {
        changed = true
        purgedRestoreIds.push(key)
      } else {
        kept[key] = entry
      }
    }
    if (changed) pendingChatSends = kept
  }
  const pendingUploads =
    permanent && state.pendingUploads ? { ...state.pendingUploads } : undefined
  let composerRestores = state.composerRestores
  if (permanent && Array.isArray(composerRestores) && composerRestores.length > 0) {
    const filtered = composerRestores.filter(item => !(item.threadId && removed.has(item.threadId)))
    if (filtered.length !== composerRestores.length) composerRestores = filtered
  }
  const composerUploadClearByThread = permanent
    ? { ...(state.composerUploadClearByThread ?? {}) }
    : undefined
  const composerDraftPurgeByThread = permanent
    ? { ...(state.composerDraftPurgeByThread ?? {}) }
    : undefined
  for (const id of removed) {
    delete messagesByThreadId[id]
    delete threadBusyById[id]
    if (modelBusyByThreadId) delete modelBusyByThreadId[id]
    if (uploadBusyByThreadId) delete uploadBusyByThreadId[id]
    if (pendingThreadNoticesById) delete pendingThreadNoticesById[id]
    if (provenanceByThreadId) delete provenanceByThreadId[id]
    if (pendingUploads) {
      const pu = pendingUploads[id]
      if (pu?.messageId) purgedRestoreIds.push(pu.messageId)
      delete pendingUploads[id]
    }
    if (composerUploadClearByThread) {
      composerUploadClearByThread[id] = (composerUploadClearByThread[id] ?? 0) + 1
    }
    if (composerDraftPurgeByThread) {
      composerDraftPurgeByThread[id] = (composerDraftPurgeByThread[id] ?? 0) + 1
    }
  }
  let settledComposerRestoreIds = state.settledComposerRestoreIds
  if (permanent && purgedRestoreIds.length > 0) {
    const prevSettled = settledComposerRestoreIds ?? []
    const added = purgedRestoreIds.filter(id => id && !prevSettled.includes(id))
    if (added.length > 0) {
      settledComposerRestoreIds = [...prevSettled, ...added].slice(-64)
    }
  }
  const next = {
    ...state,
    threads,
    ...(permanent ? {codingDrafts:Object.fromEntries(Object.entries(state.codingDrafts).filter(([,d])=>!removed.has(d.threadId)))} : {}),
    messagesByThreadId,
    threadBusyById,
    ...(modelBusyByThreadId ? { modelBusyByThreadId } : {}),
    ...(uploadBusyByThreadId ? { uploadBusyByThreadId } : {}),
    ...(pendingThreadNoticesById ? { pendingThreadNoticesById } : {}),
    ...(provenanceByThreadId ? { provenanceByThreadId } : {}),
    ...(pendingChatSends !== state.pendingChatSends ? { pendingChatSends } : {}),
    ...(pendingUploads ? { pendingUploads } : {}),
    ...(composerRestores !== state.composerRestores ? { composerRestores } : {}),
    ...(composerUploadClearByThread ? { composerUploadClearByThread } : {}),
    ...(composerDraftPurgeByThread ? { composerDraftPurgeByThread } : {}),
    ...(settledComposerRestoreIds !== state.settledComposerRestoreIds
      ? { settledComposerRestoreIds }
      : {}),
    messagesCacheOrder: state.messagesCacheOrder.filter(id => !removed.has(id)),
  }
  if (!state.activeThreadId || !removed.has(state.activeThreadId)) return next
  return selectThread(next, threads.find(row => !row.trashed_at)?.id ?? null, "removed")
}

// Task transitions are full host snapshots. Do not merge omitted loop/run
// fields from the previous board, or leave its actions on the live transcript.
function retireTask(state: AgentState, next: Thread, previous?: Thread): AgentState {
  if (!next.fleet_after_run_id || !previous || next.fleet_after_run_id === previous.fleet_after_run_id) return state
  const run = previous.orchestrator_run_id ?? next.fleet_after_run_id
  const selected = state.activeThreadId === next.id
  const children = new Set(state.fleet?.workers.filter(w => w.orchestrator_run_id === run).map(w => w.id))
  const loopStatusByThreadId = { ...state.loopStatusByThreadId }
  const runTerminalByThreadId = { ...state.runTerminalByThreadId }
  const contextCompactedByThreadId = { ...state.contextCompactedByThreadId }
  delete loopStatusByThreadId[next.id]
  delete runTerminalByThreadId[next.id]
  delete contextCompactedByThreadId[next.id]
  let fleet = state.fleet
  if (fleet) {
    const workers = fleet.workers.filter(w => !children.has(w.id))
    const locks = fleet.locks.filter(l => !children.has(l.holder_thread_id))
    const counts = { ...fleet.open_intents_by_run }
    const removed = counts[run] ?? 0
    delete counts[run]
    fleet = {
      ...fleet, workers, worker_count: workers.length, locks, lock_count: locks.length,
      orchestrator_runs: fleet.orchestrator_runs.filter(id => id !== run),
      open_intents_by_run: counts, open_intent_count: Math.max(0, (fleet.open_intent_count ?? 0) - removed),
      native_followup: fleet.native_followup?.thread_id === next.id ? undefined : fleet.native_followup,
    }
  }
  return {
    ...state, fleet, loopStatusByThreadId, runTerminalByThreadId, contextCompactedByThreadId,
    loopSuggest: state.loopSuggest?.threadId === next.id ? null : state.loopSuggest,
    pendingSecurityConfirmations: state.pendingSecurityConfirmations.filter(
      r => r.orchestrator_run_id !== run && !(r.worker_id && children.has(r.worker_id))),
    ...(selected && {
      ...threadSettings(next),
      activeThreadSelectionRevision: state.activeThreadSelectionRevision + 1, workspaceHints: null,
      offlineFleet: undefined, fleetListOpen: false, pendingThreadFork: null,
    }),
    ...((selected || state.inspectedWorkerId && children.has(state.inspectedWorkerId)) &&
      { inspectedWorkerId: null, inspectTokenTail: "", inspectLatestTool: "" }),
  }
}

export function upsertThread(state: AgentState, patch: Thread): AgentState {
  const previous = state.threads.find(row => row.id === patch.id)
  const retired = retireTask(state, patch, previous)
  const threads = previous
    ? state.threads.map(row => row.id === patch.id ? (retired === state ? { ...row, ...patch } : patch) : row)
    : [patch, ...state.threads]
  state = retired
  if (patch.id !== state.activeThreadId) return { ...state, threads }
  // A metadata patch may omit an optimistic setting that has not been acknowledged yet.
  return {
    ...state, threads, ...threadSettings(patch, state),
    knowledgeSmartMatch: patch.knowledge_smart_match ?? state.knowledgeSmartMatch,
    knowledgeRouteByGroup: patch.knowledge_route_by_group ?? state.knowledgeRouteByGroup,
  }
}

export function updateThreadList(state: AgentState, threads: Thread[], scope?: "active" | "all" | "trash"): AgentState {
  // The first list after a disconnect can be the only notice that another
  // window advanced a task. Keep the transcript and retire only that run.
  const before = new Map(state.threads.map(row => [row.id, row]))
  for (const thread of threads) state = retireTask(state, thread, before.get(thread.id))
  if (scope === "all" || scope === "trash") return { ...state, threads }
  const signature = threads.map(thread => thread.id).join("\n")
  const next = {
    ...state, threads,
    threadListArrived: true,
    threadListSignature: signature,
    threadListEpoch: signature === state.threadListSignature ? state.threadListEpoch : state.threadListEpoch + 1,
  }
  if (threads.length && threads.every(row => row.trashed_at)) return next
  const selected = threads.find(row => row.id === state.activeThreadId && !row.trashed_at)
  if (selected) return { ...next, ...threadSettings(selected, state) }
  const decision = decideActiveThreadList({
    activeThreadId: state.activeThreadId, rememberedThreadId: state.navigationRemembered,
    incoming: threads, listScope: "active",
  })
  if (decision.selectThread) return { ...selectThread(next, decision.selectThread), historyLoadStatus: "refresh" }
  const home = state.activeThreadId ? selectThread(next, null) : next
  return {
    ...home, navigationLayer: "projects", navigationProjectId: null, navigationRemembered: null,
    navigationHomeCopy: decision.homeCopy, messages: [],
  }
}
