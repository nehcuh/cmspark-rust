import type { AgentState } from "./agentStore"
import {
  addTranscriptMessage,
  upsertAssistantMessage,
  upsertTerminalAssistantMessage,
} from "./transcript"
import { isTempUserMessageId } from "../../utils/temp-message-id"
import { collectRunningTools } from "../utils/running-tools"
import type { Message } from "../types"

/** Stream updates require an explicit owner matching the receiving view. */
export function shouldApplyStreamEvent(
  threadId: string | undefined | null,
  selectedThreadId: string | undefined | null,
): boolean {
  return !!threadId && threadId === selectedThreadId
}

/** The inspect drawer shows the most recent portion of the worker's answer. */
export function inspectTailSlice(content: unknown, max = 800): string {
  if (typeof content !== "string") return ""
  return content.length > max ? content.slice(-max) : content
}

export type ThreadStreamEvent =
  | { type: "chat.token"; content: string }
  | { type: "chat.reasoning"; content: string; retrying: boolean }
  | { type: "chat.done"; message: Omit<Message, "content"> & { content?: string }; roundLimit: boolean }
  | { type: "chat.assistant"; message: Message }
  | { type: "tool.start"; fallback: Message; tool: Message; browser: boolean }
  | {
      type: "chat.aborted"
      message: Message
      clearBusy: boolean
      cancelledUpload?: boolean
      uploadId?: string
      uploadRequestId?: string
    }
  | {
      type: "chat.error"
      message: Message | null
      standby: string | null
      preserveBusy?: boolean
      idleHint?: boolean
      requestId?: string
      busyReason?: "upload" | "foreign_upload"
      uploadId?: string
      uploadRequestId?: string
    }
  | { type: "file.upload_status"; label: string; requestId?: string; uploadId?: string }
  | { type: "file.uploaded"; requestId?: string; uploadId?: string }
  | { type: "file.upload_error"; message: Message; requestId?: string; uploadId?: string }
  | { type: "error"; message: Message; requestId?: string }

export function withoutRunTerminal(state: AgentState, threadId: string): AgentState {
  if (!threadId || !state.runTerminalByThreadId[threadId]) return state
  const { [threadId]: _dropped, ...rest } = state.runTerminalByThreadId
  return { ...state, runTerminalByThreadId: rest }
}

export function setThreadBusy(state: AgentState, threadId: string, busy: boolean): AgentState {
  if (!threadId) return state
  if (busy) {
    const base = withoutRunTerminal(state, threadId)
    if (base.threadBusyById[threadId]) return base
    return { ...base, threadBusyById: { ...base.threadBusyById, [threadId]: true } }
  }
  if (!state.threadBusyById[threadId]) return state
  const { [threadId]: _dropped, ...rest } = state.threadBusyById
  return { ...state, threadBusyById: rest }
}

function setModelBusy(state: AgentState, threadId: string, busy: boolean): AgentState {
  if (!threadId) return state
  const current = state.modelBusyByThreadId ?? {}
  if (busy) {
    if (current[threadId]) return setThreadBusy(state, threadId, true)
    return setThreadBusy(
      { ...state, modelBusyByThreadId: { ...current, [threadId]: true } },
      threadId,
      true,
    )
  }
  if (!current[threadId]) return state
  const { [threadId]: _dropped, ...rest } = current
  return { ...state, modelBusyByThreadId: rest }
}

function setUploadBusy(
  state: AgentState,
  threadId: string,
  entry: { uploadId?: string; requestId?: string } | null,
): AgentState {
  if (!threadId) return state
  const current = state.uploadBusyByThreadId ?? {}
  if (entry) {
    return setThreadBusy(
      { ...state, uploadBusyByThreadId: { ...current, [threadId]: entry } },
      threadId,
      true,
    )
  }
  if (!current[threadId]) return state
  const { [threadId]: _dropped, ...rest } = current
  return { ...state, uploadBusyByThreadId: rest }
}

export function hasAnyRemainingBusy(state: AgentState, threadId: string, selected: boolean): boolean {
  if (!threadId) return false
  const hasModel = Boolean(state.modelBusyByThreadId?.[threadId])
  const hasTrackedUpload = Boolean(state.uploadBusyByThreadId?.[threadId])
  const pending = state.pendingUploads?.[threadId]
  const hasPendingUpload = Boolean(pending && pending.disconnected !== true)
  const hasPendingPrimarySend = Object.values(state.pendingChatSends ?? {}).some(
    entry =>
      entry.threadId === threadId &&
      entry.primary === true &&
      entry.disconnected !== true &&
      entry.indeterminate !== true &&
      entry.queued !== true,
  )
  const rows = selected ? (state.messages ?? []) : (state.messagesByThreadId?.[threadId] ?? [])
  const hasRunningTools = collectRunningTools(rows).length > 0
  const hasActiveStream = selected && Boolean(state.streamingContent || state.streamingReasoning)
  return (
    hasModel ||
    hasTrackedUpload ||
    hasPendingUpload ||
    hasPendingPrimarySend ||
    hasRunningTools ||
    hasActiveStream
  )
}

export function enqueuePendingThreadNotice(state: AgentState, threadId: string, notice: Message): AgentState {
  if (!threadId) return state
  const prevMap = state.pendingThreadNoticesById ?? {}
  const prevList = prevMap[threadId] ?? []
  if (prevList.some(m => m.id === notice.id)) return state
  const nextList = [...prevList, notice].slice(-5)
  return {
    ...state,
    pendingThreadNoticesById: { ...prevMap, [threadId]: nextList },
  }
}

function append(state: AgentState, message: Message): AgentState {
  const messages = addTranscriptMessage(state.messages, message)
  return messages === state.messages ? state : { ...state, messages }
}

function upsertAssistant(state: AgentState, message: Message): AgentState {
  const messages = upsertAssistantMessage(state.messages, message)
  return messages === state.messages ? state : { ...state, messages }
}

function upsertTerminalAssistant(
  state: AgentState,
  threadId: string,
  selected: boolean,
  message: Message,
): AgentState {
  let next = state
  if (selected) {
    const messages = upsertTerminalAssistantMessage(next.messages, message)
    if (messages !== next.messages) next = { ...next, messages }
  }
  const cached = threadId ? next.messagesByThreadId?.[threadId] : undefined
  if (cached) {
    const updated = upsertTerminalAssistantMessage(cached, message)
    if (updated !== cached) {
      next = {
        ...next,
        messagesByThreadId: { ...(next.messagesByThreadId ?? {}), [threadId]: updated },
      }
    }
  }
  return next
}

function retireToolRows(
  rows: Message[],
  threadId: string,
  reason: string,
): { rows: Message[]; changed: boolean } {
  if (rows.length === 0) return { rows, changed: false }
  const markTurnInterrupted = reason === "run_aborted" || reason === "run_error"
  let lastUserIdx = -1
  if (markTurnInterrupted) {
    for (let i = rows.length - 1; i >= 0; i--) {
      if (rows[i]!.role === "user" && rows[i]!.thread_id === threadId) {
        lastUserIdx = i
        break
      }
    }
  }
  let changed = false
  const next = rows.map((msg, idx) => {
    if (msg.thread_id !== threadId || !msg.tool_calls?.length) return msg
    let msgChanged = false
    const tool_calls = msg.tool_calls.map((tc) => {
      if (tc.status !== "running" && tc.status !== "pending") return tc
      msgChanged = true
      return {
        ...tc,
        status: "error" as const,
        result: tc.result ?? { success: false, error: reason },
      }
    })
    // Stamp transient tool rows in the interrupted turn so if an inactive thread's
    // assistant-less `[U, T]` turn is later regenerated to `[U, A2]`, hydration drops `T` (`R18-P2-03`).
    const shouldFlagInterrupted =
      markTurnInterrupted && idx > lastUserIdx && msg.role === "tool" && msg.interrupted !== true
    if (!msgChanged && !shouldFlagInterrupted) return msg
    changed = true
    return {
      ...msg,
      ...(msgChanged ? { tool_calls } : {}),
      ...(shouldFlagInterrupted ? { interrupted: true } : {}),
    }
  })
  return { rows: changed ? next : rows, changed }
}

/**
 * Reconcile any deferred disconnected pending chat sends for `threadId` once its
 * owning run reaches a terminal event (`chat.done` / `chat.aborted` / `chat.error`),
 * restoring lost queued drafts with provenance without auto-resending (`R18-P1-07`).
 */
function reconcileDeferredDisconnectedSends(state: AgentState, threadId: string): AgentState {
  if (!threadId || !state.pendingChatSends) return state
  let nextPending = state.pendingChatSends
  let nextRestores = state.composerRestores
  let changed = false
  let nextMessages = state.messages
  let nextMessagesByThread = state.messagesByThreadId
  for (const [reqId, entry] of Object.entries(state.pendingChatSends)) {
    // Only disconnected volatile queued follow-ups whose absence has ALREADY been
    // confirmed by authoritative `SET_MESSAGES` hydration while the predecessor still
    // ran (`entry.hydratedAfterDisconnect === true`) reconcile on predecessor terminal
    // frames (`R18-P1-07`, `R46-P1-07`). Before history hydrates after reconnect, a
    // background `chat.done` cannot distinguish a host-promoted persisted queued send
    // from a lost one — deferring to `SET_MESSAGES` prevents premature draft restoration.
    if (
      entry.regen !== true &&
      entry.queued === true &&
      entry.disconnected === true &&
      entry.hydratedAfterDisconnect === true &&
      entry.threadId === threadId
    ) {
      if (!changed) {
        nextPending = { ...state.pendingChatSends }
        changed = true
      }
      delete nextPending[reqId]
      const cleaned = removeMessageFromStore(nextMessages, nextMessagesByThread, entry.id, threadId)
      nextMessages = cleaned.messages
      nextMessagesByThread = cleaned.messagesByThreadId
      const existing = Array.isArray(nextRestores) ? nextRestores : []
      nextRestores = enqueueComposerRestore(existing, {
        id: entry.id,
        threadId: entry.threadId,
        text: entry.text,
        ...(entry.privateMaterial ? { privateMaterial: true } : {}),
        ...(typeof entry.sourceTaints === "number" ? { sourceTaints: entry.sourceTaints } : {}),
        ...(entry.threadRefs?.length ? { threadRefs: entry.threadRefs } : {}),
      })
    }
  }
  if (!changed) return state
  return {
    ...state,
    ...(nextMessages !== state.messages ? { messages: nextMessages } : {}),
    ...(nextMessagesByThread !== state.messagesByThreadId
      ? { messagesByThreadId: nextMessagesByThread }
      : {}),
    pendingChatSends: nextPending,
    composerRestores: nextRestores,
  }
}

export function retireRunningTools(
  state: AgentState,
  threadId: string,
  reason: string,
): AgentState {
  if (!threadId) return state
  const active = retireToolRows(state.messages ?? [], threadId, reason)
  const cachedRows = state.messagesByThreadId?.[threadId]
  const cached = cachedRows ? retireToolRows(cachedRows, threadId, reason) : { rows: cachedRows, changed: false }
  if (!active.changed && !cached.changed) return state
  return {
    ...state,
    ...(active.changed ? { messages: active.rows } : {}),
    ...(cached.changed && cached.rows
      ? { messagesByThreadId: { ...(state.messagesByThreadId ?? {}), [threadId]: cached.rows } }
      : {}),
  }
}

function finish(state: AgentState): AgentState {
  return { ...state, streamingContent: "", streamingReasoning: "", processingStatus: null, isProcessing: false }
}

// A final or intermediate commit consumes only the selected transcript's accumulated stream
// and authoritatively replaces any matching-ID live assistant row from mid-run hydration (`R16-P1-07`).
function commit(state: AgentState, message: Omit<Message, "content"> & { content?: string }, done: boolean): AgentState {
  const existing = state.messages.find(row => row.id === message.id && row.role === "assistant")
  const content = done
    ? (message.content ?? (state.streamingContent || existing?.content || ""))
    : (message.content || state.streamingContent || existing?.content || "")
  const reasoning = message.reasoning_content || state.streamingReasoning
  const next = done ? finish(state) : { ...state, streamingContent: "", streamingReasoning: "" }
  if (!content && !reasoning && !(done && (message.truncated || message.generation_limit ||
      message.incomplete_tools || message.finish_reason !== undefined || message.retrieved_sources?.length ||
      message.interrupted || message.error || message.outcome_unknown))) return next
  return upsertAssistant(next, { ...message, content, ...(reasoning ? { reasoning_content: reasoning } : {}) })
}

export function removeMessageFromStore(
  messages: Message[],
  messagesByThreadId: Record<string, Message[]>,
  id: string,
  threadId?: string,
): { messages: Message[]; messagesByThreadId: Record<string, Message[]> } {
  const nextMessages = messages.filter(m => m.id !== id)
  let nextByThread = messagesByThreadId
  const targetThreads = threadId ? [threadId] : Object.keys(messagesByThreadId)
  for (const tid of targetThreads) {
    const cached = nextByThread[tid]
    if (cached && cached.some(m => m.id === id)) {
      if (nextByThread === messagesByThreadId) {
        nextByThread = { ...messagesByThreadId }
      }
      nextByThread[tid] = cached.filter(m => m.id !== id)
    }
  }
  return { messages: nextMessages, messagesByThreadId: nextByThread }
}

export function enqueueComposerRestore<
  T extends { id: string; threadId?: string; text: string; conflicted?: boolean },
>(restores: T[], entry: T): T[] {
  if (!entry.text) return restores
  const existing = Array.isArray(restores) ? restores : []
  if (existing.some(item => item.id === entry.id)) return existing
  return [...existing, entry]
}

export function ackComposerRestores<T extends { id: string }>(restores: T[], ids: string[]): T[] {
  if (!ids.length || !restores.length) return restores
  const acked = new Set(ids)
  return restores.filter(item => !acked.has(item.id))
}

export function settleComposerRestores<T extends { id: string; conflicted?: boolean }>(
  restores: T[],
  appliedIds: string[],
  conflictedIds: string[],
): T[] {
  if ((!appliedIds.length && !conflictedIds.length) || !restores.length) return restores
  const acked = new Set(appliedIds)
  const conflicted = new Set(conflictedIds)
  const next: T[] = []
  for (const item of restores) {
    if (acked.has(item.id)) continue
    if (conflicted.has(item.id) && !item.conflicted) {
      next.push({ ...item, conflicted: true })
    } else {
      next.push(item)
    }
  }
  return next
}

function patchToolRows(
  rows: Message[],
  messageId: string,
  toolCallId: string,
  updates: Record<string, unknown>,
): { rows: Message[]; changed: boolean } {
  if (rows.length === 0) return { rows, changed: false }
  let changed = false
  const next = rows.map((m) => {
    if (m.id !== messageId || !m.tool_calls?.length) return m
    let msgChanged = false
    const tool_calls = m.tool_calls.map((tc) => {
      if (tc.id !== toolCallId) return tc
      msgChanged = true
      return { ...tc, ...updates }
    })
    if (!msgChanged) return m
    changed = true
    return { ...m, tool_calls }
  })
  return { rows: changed ? next : rows, changed }
}

/**
 * Apply tool-call updates (`tool.result`, `tool.progress`) to the owning thread
 * even when that thread is currently inactive and cached in `messagesByThreadId`
 * so a confirmed `"success"` result is never converted to `"error"` by a later
 * background `chat.done` (`R13-P2-02`).
 */
export function updateToolCallInStore(
  messages: Message[],
  messagesByThreadId: Record<string, Message[]>,
  activeThreadId: string | null | undefined,
  threadId: string | undefined,
  messageId: string,
  toolCallId: string,
  updates: Record<string, unknown>,
): {
  messages: Message[]
  messagesByThreadId: Record<string, Message[]>
  messagesChanged: boolean
  cacheChanged: boolean
  changed: boolean
} {
  const owner = threadId || activeThreadId || ""
  const isActive = !threadId || threadId === activeThreadId
  const active = isActive
    ? patchToolRows(messages ?? [], messageId, toolCallId, updates)
    : { rows: messages ?? [], changed: false }
  const cachedRows = owner ? messagesByThreadId?.[owner] : undefined
  const cached = cachedRows
    ? patchToolRows(cachedRows, messageId, toolCallId, updates)
    : { rows: cachedRows, changed: false }
  const nextByThread =
    cached.changed && cached.rows && owner
      ? { ...(messagesByThreadId ?? {}), [owner]: cached.rows }
      : messagesByThreadId ?? {}
  return {
    messages: active.changed ? active.rows : messages,
    messagesByThreadId: nextByThread,
    messagesChanged: active.changed,
    cacheChanged: cached.changed,
    changed: active.changed || cached.changed,
  }
}

export function reduceThreadStream(state: AgentState, threadId: string, event: ThreadStreamEvent): AgentState {
  const selected = shouldApplyStreamEvent(threadId, state.activeThreadId)
  // Older upload replies and unclassified errors belong to the selection at dispatch time.
  // Ownerless chat terminal frames historically update only its busy/limit marker.
  const legacyOwner = threadId || state.activeThreadId || ""
  switch (event.type) {
    case "chat.token": {
      // Never bulk-clear `pendingChatSends` by thread on stream events: another view's
      // active run must not discard this view's unaccepted delayed primary send (`R16-P1-09`).
      let next = setModelBusy(state, threadId, true)
      if (shouldApplyStreamEvent(threadId, next.inspectedWorkerId)) {
        const tail = inspectTailSlice(event.content)
        if (tail !== next.inspectTokenTail) next = { ...next, inspectTokenTail: tail }
      }
      return selected ? { ...next, streamingContent: event.content, processingStatus: null } : next
    }
    case "chat.reasoning": {
      const next = setModelBusy(state, threadId, true)
      return selected ? { ...next, streamingReasoning: event.content, isProcessing: true,
        processingStatus: event.retrying ? "模型尚未给出答案，正在重试…" : null } : next
    }
    case "chat.done": {
      const cleared = setThreadBusy(setModelBusy(state, legacyOwner, false), legacyOwner, false)
      // Do NOT bulk-clear `entry.regen === true` on `chat.done`: an unrelated previous run's
      // `chat.done` can arrive right before a rejected regeneration's `chat.error` (`R42-P1-06`).
      // Accepted regenerations are retired authoritatively via `thread.messages` (`SET_MESSAGES`)
      // correlated to `regenTargetMessageId`.
      let next = reconcileDeferredDisconnectedSends(
        retireRunningTools(cleared, legacyOwner, "run_completed"),
        legacyOwner,
      )
      if (event.roundLimit && legacyOwner && next.runTerminalByThreadId[legacyOwner] !== "round_limit") {
        next = { ...next, runTerminalByThreadId: { ...next.runTerminalByThreadId, [legacyOwner]: "round_limit" } }
      }
      if (!selected) {
        const cached = legacyOwner ? next.messagesByThreadId?.[legacyOwner] : undefined
        if (cached && (event.message.content !== undefined || event.message.finish_reason !== undefined)) {
          const finalRow: Message = { ...event.message, content: event.message.content ?? "" }
          const updated = upsertAssistantMessage(cached, finalRow)
          if (updated !== cached) {
            next = { ...next, messagesByThreadId: { ...(next.messagesByThreadId ?? {}), [legacyOwner]: updated } }
          }
        }
        return next
      }
      return commit(next, event.message, true)
    }
    case "chat.assistant": {
      const next = setModelBusy(state, legacyOwner, true)
      return selected ? commit(next, event.message, false) : next
    }
    case "tool.start": {
      let next = setModelBusy(state, threadId, true)
      const name = event.tool.tool_calls?.[0]?.tool_name
      if (shouldApplyStreamEvent(threadId, next.inspectedWorkerId) && name && name !== next.inspectLatestTool) {
        next = { ...next, inspectLatestTool: name }
      }
      if (!selected) {
        // Persist background tool rows into an already-cached thread transcript so
        // subsequent `tool.result` updates and switching back never drop the tool (`R14-P2-01`).
        const cached = threadId ? next.messagesByThreadId?.[threadId] : undefined
        if (!cached) return next
        const updated = addTranscriptMessage(cached, event.tool)
        return updated === cached
          ? next
          : { ...next, messagesByThreadId: { ...(next.messagesByThreadId ?? {}), [threadId]: updated } }
      }
      if (next.streamingContent || next.streamingReasoning) next = commit(next, event.fallback, false)
      next = append(next, event.tool)
      return event.browser ? { ...next, lastBrowserToolAt: Date.parse(event.tool.created_at) } : next
    }
    case "chat.aborted": {
      const trackedUpload = state.uploadBusyByThreadId?.[legacyOwner]
      const pendingUpload = state.pendingUploads?.[legacyOwner]
      const hasUploadCorrelation = Boolean(event.uploadId || event.uploadRequestId)
      const matchesTracked = Boolean(
        trackedUpload &&
          (hasUploadCorrelation
            ? (event.uploadId && trackedUpload.uploadId === event.uploadId) ||
              (event.uploadRequestId && trackedUpload.requestId === event.uploadRequestId)
            : event.cancelledUpload !== false),
      )
      const matchesPending = Boolean(
        pendingUpload &&
          (hasUploadCorrelation
            ? (event.uploadId && pendingUpload.uploadId === event.uploadId) ||
              (event.uploadRequestId && pendingUpload.messageId === event.uploadRequestId)
            : event.cancelledUpload !== false),
      )
      let base = state
      if (event.clearBusy) {
        base = setModelBusy(base, legacyOwner, false)
        // Retire ONLY the exact cancelled upload's tracked/pending slot(s) independently
        // so cancelling A clears A's tracked entry even when replacement B is pending (`R39-P1-07`).
        if (event.cancelledUpload !== false) {
          if (matchesTracked) {
            base = setUploadBusy(base, legacyOwner, null)
          }
          if (matchesPending && legacyOwner && base.pendingUploads[legacyOwner]) {
            const droppedUpload = base.pendingUploads[legacyOwner]!
            const { [legacyOwner]: _dropped, ...restPending } = base.pendingUploads
            // Retract the unsent optimistic upload bubble and restore its caption +
            // provenance BEFORE removing ownership so a later transport callback is
            // cleanly idempotent without dropping the user's caption (`R40-P1-08`).
            const cleaned = removeMessageFromStore(
              base.messages,
              base.messagesByThreadId,
              droppedUpload.messageId,
              legacyOwner,
            )
            let nextRestores = base.composerRestores
            if (
              droppedUpload.composerText &&
              !base.settledComposerRestoreIds?.includes(droppedUpload.messageId)
            ) {
              const existingRestores = Array.isArray(nextRestores) ? nextRestores : []
              nextRestores = enqueueComposerRestore(existingRestores, {
                id: droppedUpload.messageId,
                threadId: legacyOwner,
                text: droppedUpload.composerText,
                ...(droppedUpload.privateMaterial ? { privateMaterial: true } : {}),
                ...(typeof droppedUpload.sourceTaints === "number"
                  ? { sourceTaints: droppedUpload.sourceTaints }
                  : {}),
                ...(droppedUpload.threadRefs?.length
                  ? { threadRefs: droppedUpload.threadRefs }
                  : {}),
              })
            }
            base = {
              ...base,
              messages: cleaned.messages,
              messagesByThreadId: cleaned.messagesByThreadId,
              pendingUploads: restPending,
              ...(nextRestores !== base.composerRestores
                ? { composerRestores: nextRestores }
                : {}),
            }
          }
        }
        // Always retire stale model streaming text on a model/turn abort (`R39-P1-07`).
        if (selected) {
          base = { ...base, streamingContent: "", streamingReasoning: "" }
        }
      }
      const retired = event.clearBusy ? retireRunningTools(base, legacyOwner, "run_aborted") : base
      const next = event.clearBusy ? reconcileDeferredDisconnectedSends(retired, legacyOwner) : retired
      const stillBusy = Boolean(
        event.clearBusy && legacyOwner && hasAnyRemainingBusy(next, legacyOwner, selected),
      )
      const busySynced = event.clearBusy ? setThreadBusy(next, legacyOwner, stillBusy) : next
      const settled = selected
        ? stillBusy
          ? { ...busySynced, streamingContent: "", streamingReasoning: "" }
          : finish(busySynced)
        : busySynced
      return upsertTerminalAssistant(settled, legacyOwner, selected, event.message)
    }
    case "chat.error": {
      let base = state
      const reqId = event.requestId
      const pendingSend = reqId ? base.pendingChatSends?.[reqId] : undefined
      const restoreThread = pendingSend?.threadId || legacyOwner
      if (pendingSend && reqId) {
        const { [reqId]: _dropped, ...restPending } = base.pendingChatSends ?? {}
        const existingRestores = Array.isArray(base.composerRestores) ? base.composerRestores : []
        const nextRestores = enqueueComposerRestore(existingRestores, {
          id: pendingSend.id,
          threadId: restoreThread,
          text: pendingSend.text,
          ...(pendingSend.privateMaterial ? { privateMaterial: true } : {}),
          ...(typeof pendingSend.sourceTaints === "number" ? { sourceTaints: pendingSend.sourceTaints } : {}),
          ...(pendingSend.threadRefs?.length ? { threadRefs: pendingSend.threadRefs } : {}),
        })
        base = {
          ...base,
          pendingChatSends: restPending,
          composerRestores: nextRestores,
        }
      }
      // Remove a correlated rejected temporary optimistic user message from EVERY open view
      // (Side Panel, Cockpit, Workspace), while restricting draft restoration to the originating
      // view holding `pendingChatSends[reqId]` (`R15-P2-04`).
      if (
        reqId &&
        (pendingSend?.primary ||
          (restoreThread ? isTempUserMessageId(reqId, restoreThread) : false))
      ) {
        const cleaned = removeMessageFromStore(
          base.messages ?? [],
          base.messagesByThreadId ?? {},
          reqId,
          restoreThread || undefined,
        )
        base = {
          ...base,
          messages: cleaned.messages,
          messagesByThreadId: cleaned.messagesByThreadId,
        }
      }
      // Optimistic `chat.create`/`chat.send` rejected because a same-peer upload is
      // parsing (NOT an active model run): transition busy ownership to upload activity
      // so the subsequent `file.upload_error`/`file.uploaded` cleanly clears busy (`R34-P1-07`).
      if (event.busyReason === "upload" && legacyOwner) {
        let tracked = setUploadBusy(
          setModelBusy(base, legacyOwner, false),
          legacyOwner,
          {
            ...(event.uploadId ? { uploadId: event.uploadId } : {}),
            ...(event.uploadRequestId ? { requestId: event.uploadRequestId } : {}),
          },
        )
        if (selected && !tracked.streamingContent && !tracked.streamingReasoning) {
          tracked = { ...tracked, isProcessing: false, processingStatus: null }
        }
        if (!selected) return tracked
        return event.message ? append(tracked, event.message) : tracked
      }
      if (event.busyReason === "foreign_upload" && legacyOwner) {
        const keep = hasAnyRemainingBusy(base, legacyOwner, selected)
        let cleared = keep ? base : setThreadBusy(base, legacyOwner, false)
        if (selected && !keep) cleared = finish(cleared)
        if (!selected) return cleared
        return event.message ? append(cleared, event.message) : cleared
      }
      if (event.preserveBusy === true) {
        // When the host explicitly reports `idle_enqueue` (no active primary run)
        // and no primary/upload/tool owner remains, retire any stale busy flags
        // without disturbing genuine `queue_full`/`thread_busy` primary runs (`R38-P1-06`).
        let nextSec = base
        if (event.idleHint === true && legacyOwner && !hasAnyRemainingBusy(nextSec, legacyOwner, selected)) {
          nextSec = setThreadBusy(nextSec, legacyOwner, false)
          if (selected && nextSec.isProcessing) {
            nextSec = finish(nextSec)
          }
        }
        if (!selected) return nextSec
        return event.message ? append(nextSec, event.message) : nextSec
      }
      // Defense in depth: an OVERLAY_STANDBY rejection must NEVER clear an active
      // live conversation's busy/streaming state (`R38-P1-05`).
      if (event.standby && legacyOwner && hasAnyRemainingBusy(base, legacyOwner, selected)) {
        return selected ? { ...base, overlayStandby: { label: event.standby } } : base
      }
      // Never bulk-clear unaccepted pending sends on an uncorrelated/ID-less `chat.error`:
      // another view's run error must not consume this view's unaccepted delayed draft (`R16-P1-09`).
      const next = reconcileDeferredDisconnectedSends(
        retireRunningTools(
          setThreadBusy(setModelBusy(base, legacyOwner, false), legacyOwner, false),
          legacyOwner,
          "run_error",
        ),
        legacyOwner,
      )
      if (!selected) {
        return event.message
          ? upsertTerminalAssistant(next, legacyOwner, false, event.message)
          : next
      }
      const stopped = { ...finish(next), overlayStandby: event.standby ? { label: event.standby } : null }
      return event.message
        ? upsertTerminalAssistant(stopped, legacyOwner, true, event.message)
        : stopped
    }
    case "file.upload_status": {
      if (threadId && !selected) return state
      const pending = state.pendingUploads[legacyOwner]
      const hasCorrelation = Boolean(event.requestId || event.uploadId)
      const idMatch = Boolean(event.requestId && pending && pending.messageId === event.requestId)
      const uploadMatch = Boolean(
        event.uploadId && pending?.uploadId && pending.uploadId === event.uploadId,
      )
      const matchesPending = !!pending && (hasCorrelation ? idMatch || uploadMatch : true)
      // Correlated upload progress from another view (not matching this view's
      // pending upload) MUST NOT mark this view busy or overwrite active streaming
      // status, otherwise a subsequent foreign `file.upload_error` leaves this view
      // permanently stuck busy (`R33-P1-05`).
      if (hasCorrelation && !matchesPending) return state
      if (!pending && (state.isProcessing || state.streamingContent || state.streamingReasoning)) {
        return state
      }
      const uploadIdForTracked = event.uploadId ?? pending?.uploadId
      const requestIdForTracked = event.requestId ?? pending?.messageId
      const withUpload = setUploadBusy(state, legacyOwner, {
        ...(uploadIdForTracked ? { uploadId: uploadIdForTracked } : {}),
        ...(requestIdForTracked ? { requestId: requestIdForTracked } : {}),
      })
      return { ...withUpload, isProcessing: true, processingStatus: event.label }
    }
    case "file.uploaded":
    case "file.upload_error": {
      const pending = state.pendingUploads[legacyOwner]
      const trackedUpload = state.uploadBusyByThreadId?.[legacyOwner]
      // Match `requestId` or `uploadId` when either correlation token is present so an
      // unrelated/second-view or foreign multipart error on the same thread cannot consume
      // a different in-flight pending upload (`R17-P2-08`, `R18-P2-01`).
      const hasCorrelation = Boolean(event.requestId || event.uploadId)
      const idMatch = Boolean(event.requestId && pending && pending.messageId === event.requestId)
      const uploadMatch = Boolean(
        event.uploadId && pending?.uploadId && pending.uploadId === event.uploadId,
      )
      const matchesPending = !!pending && (hasCorrelation ? idMatch || uploadMatch : true)
      // Track shared-peer upload activity separately from local pending uploads AND model runs
      // (`R34-P1-07`, `R35-P1-05`):
      // - A correlated upload terminal event ONLY retires `trackedUpload` when `trackedUpload`
      //   has a matching `uploadId` or `requestId` (never retiring an anonymous staging snapshot
      //   or a differently correlated parsing/staging upload!).
      // - An uncorrelated legacy terminal event ONLY retires an uncorrelated `trackedUpload`.
      const trackedHasCorrelation = Boolean(trackedUpload?.uploadId || trackedUpload?.requestId)
      const matchesTrackedUpload = Boolean(
        trackedUpload &&
          (hasCorrelation
            ? trackedHasCorrelation &&
              ((event.uploadId && trackedUpload.uploadId === event.uploadId) ||
                (event.requestId && trackedUpload.requestId === event.requestId))
            : !trackedHasCorrelation),
      )
      const foreignUploadEvent = hasCorrelation && !matchesPending
      let next = state
      if (matchesPending && pending) {
        const { [legacyOwner]: _acknowledged, ...pendingUploads } = next.pendingUploads
        next = { ...next, pendingUploads }
      }
      if (matchesTrackedUpload) {
        next = setUploadBusy(next, legacyOwner, null)
      }
      const stillBusy = hasAnyRemainingBusy(next, legacyOwner, selected)
      if (!foreignUploadEvent || matchesTrackedUpload) {
        if (!stillBusy) {
          next = setThreadBusy(next, legacyOwner, false)
        }
      }
      if (event.type === "file.uploaded") {
        // Only clear this view's selected composer files when THIS view owned the
        // acknowledged upload (`matchesPending`), scoped per thread so background or
        // other-view uploads never wipe another thread's staged files (`R17-P2-08`).
        if (matchesPending && legacyOwner) {
          const byThread = next.composerUploadClearByThread ?? {}
          next = {
            ...next,
            composerUploadClearSeq: next.composerUploadClearSeq + 1,
            composerUploadClearByThread: {
              ...byThread,
              [legacyOwner]: (byThread[legacyOwner] ?? 0) + 1,
            },
          }
        }
        if (foreignUploadEvent && !matchesTrackedUpload) return next
        if (!shouldApplyStreamEvent(legacyOwner, next.activeThreadId)) return next
        if (stillBusy) return next
        return {
          ...next,
          processingStatus: null,
          isProcessing: !!(next.streamingContent || next.streamingReasoning) && next.isProcessing,
        }
      }
      const matchedPending = matchesPending ? pending : undefined
      // Also recognize correlated `file.upload_error` arriving AFTER a negative
      // `sendResponse` callback already retracted `pendingUploads[legacyOwner]` (`R36-P2-02`).
      const refusedIds = legacyOwner ? state.recentlyRefusedUploadIdsByThread?.[legacyOwner] : undefined
      const matchesRecentlyRefused = Boolean(
        !matchedPending &&
          hasCorrelation &&
          refusedIds?.length &&
          ((event.requestId && refusedIds.includes(event.requestId)) ||
            (event.uploadId && refusedIds.includes(event.uploadId))),
      )
      if (matchesRecentlyRefused && legacyOwner && refusedIds) {
        const remainingRefused = refusedIds.filter(
          id => id !== event.requestId && id !== event.uploadId,
        )
        const prevRefused = next.recentlyRefusedUploadIdsByThread ?? {}
        if (remainingRefused.length > 0) {
          next = {
            ...next,
            recentlyRefusedUploadIdsByThread: { ...prevRefused, [legacyOwner]: remainingRefused },
          }
        } else {
          const { [legacyOwner]: _cleared, ...restRefused } = prevRefused
          next = { ...next, recentlyRefusedUploadIdsByThread: restRefused }
        }
      }
      const enqueueRestore = (cur: AgentState): AgentState => {
        if (!matchedPending?.composerText || !legacyOwner) return cur
        const existing = Array.isArray(cur.composerRestores) ? cur.composerRestores : []
        const id = matchedPending.messageId || `${legacyOwner}:${existing.length + 1}`
        if (cur.settledComposerRestoreIds?.includes(id)) return cur
        const nextRestores = enqueueComposerRestore(existing, {
          id,
          threadId: legacyOwner,
          text: matchedPending.composerText,
          ...(matchedPending.privateMaterial ? { privateMaterial: true } : {}),
          ...(typeof matchedPending.sourceTaints === "number" ? { sourceTaints: matchedPending.sourceTaints } : {}),
          ...(matchedPending.threadRefs?.length ? { threadRefs: matchedPending.threadRefs } : {}),
        })
        if (nextRestores === existing) return cur
        return { ...cur, composerRestores: nextRestores }
      }
      if (!legacyOwner || legacyOwner !== next.activeThreadId) {
        next = enqueueRestore(next)
        if (!legacyOwner) return next
        if (!matchedPending && !matchesRecentlyRefused && foreignUploadEvent) return next
        const noticeRow = { ...event.message, thread_id: legacyOwner }
        // Store the local failure notice in `pendingThreadNoticesById` (outside the
        // 2-entry `messagesByThreadId` LRU) so LRU eviction never drops it AND we never
        // insert an untracked 3rd cache key (`R33-P2-05`, `R34-P2-04`).
        next = enqueuePendingThreadNotice(next, legacyOwner, noticeRow)
        if (!Object.hasOwn(next.messagesByThreadId, legacyOwner)) return next
        const cached = next.messagesByThreadId[legacyOwner]!
        const withoutPending = matchedPending
          ? cached.filter(row => row.id !== matchedPending.messageId)
          : cached
        return {
          ...next,
          messagesByThreadId: {
            ...next.messagesByThreadId,
            [legacyOwner]: addTranscriptMessage(withoutPending, noticeRow),
          },
        }
      }
      if (matchedPending) {
        next = { ...next, messages: next.messages.filter(row => row.id !== matchedPending.messageId) }
        next = enqueueRestore(next)
      }
      if (stillBusy || (foreignUploadEvent && !matchesTrackedUpload)) {
        return append(next, { ...event.message, thread_id: legacyOwner })
      }
      return append(finish(next), { ...event.message, thread_id: legacyOwner })
    }
    case "error": {
      // Generic errors must NOT silently retire an active upload/staging/parsing
      // lifecycle while its pending or tracked upload ownership remains live (`R35-P1-05`).
      const hasLiveUpload = Boolean(
        state.uploadBusyByThreadId?.[legacyOwner] ||
          (state.pendingUploads?.[legacyOwner] &&
            state.pendingUploads[legacyOwner]!.disconnected !== true),
      )
      let next = setModelBusy(state, legacyOwner, false)
      const reqId = event.requestId
      const pendingSend = reqId ? next.pendingChatSends?.[reqId] : undefined
      if (pendingSend && reqId) {
        const { [reqId]: _dropped, ...restPending } = next.pendingChatSends ?? {}
        const restoreThread = pendingSend.threadId || legacyOwner
        const existingRestores = Array.isArray(next.composerRestores) ? next.composerRestores : []
        const nextRestores = enqueueComposerRestore(existingRestores, {
          id: pendingSend.id,
          threadId: restoreThread,
          text: pendingSend.text,
          ...(pendingSend.privateMaterial ? { privateMaterial: true } : {}),
          ...(typeof pendingSend.sourceTaints === "number"
            ? { sourceTaints: pendingSend.sourceTaints }
            : {}),
          ...(pendingSend.threadRefs?.length ? { threadRefs: pendingSend.threadRefs } : {}),
        })
        next = { ...next, pendingChatSends: restPending, composerRestores: nextRestores }
      }
      const stillBusy = hasLiveUpload || hasAnyRemainingBusy(next, legacyOwner, false)
      if (!stillBusy) {
        next = setThreadBusy(next, legacyOwner, false)
      }
      if (next.summarizingThreadId && (!threadId || threadId === next.summarizingThreadId)) {
        next = { ...next, summarizingThreadId: null }
      }
      if (threadId && !selected) return next
      const noticed = { ...event.message, thread_id: legacyOwner, local_only: true }
      if (hasLiveUpload) {
        return append(next, noticed)
      }
      return append(finish(next), noticed)
    }
  }
}
