import { isTempUserMessageId, predatesStoredMessage } from "../../utils/temp-message-id"
import type { Message } from "../types"

export function mergeMessageProvenance(
  a?: Pick<Message, "private_material" | "source_taints">,
  b?: Pick<Message, "private_material" | "source_taints">,
): Pick<Message, "private_material" | "source_taints"> {
  const ma =
    typeof a?.source_taints === "number" && Number.isSafeInteger(a.source_taints) && a.source_taints >= 0
      ? a.source_taints
      : undefined
  const mb =
    typeof b?.source_taints === "number" && Number.isSafeInteger(b.source_taints) && b.source_taints >= 0
      ? b.source_taints
      : undefined
  const mergedMask =
    ma !== undefined || mb !== undefined ? (ma ?? 0) | (mb ?? 0) : undefined
  const isPrivate =
    a?.private_material === true ||
    b?.private_material === true ||
    (mergedMask !== undefined && mergedMask > 0)
  const knownClean =
    !isPrivate &&
    (a?.private_material === false || b?.private_material === false || mergedMask === 0)
  return {
    ...(isPrivate ? { private_material: true } : knownClean ? { private_material: false } : {}),
    ...(mergedMask !== undefined ? { source_taints: mergedMask } : {}),
  }
}

function mergeRow(rows: Message[], index: number, incoming: Message, id: string, clientId?: string): Message[] {
  const current = rows[index]!
  const lateEcho = id !== incoming.id
  const [preferred, other] = lateEcho ? [current, incoming] : [incoming, current]
  const attachments = preferred.attachments?.length ? preferred.attachments : other.attachments
  const files = preferred.files ?? other.files
  const alias = clientId ?? current.client_message_id
  const prov = mergeMessageProvenance(current, incoming)
  if (
    id === current.id &&
    alias === current.client_message_id &&
    attachments === current.attachments &&
    files === current.files &&
    prov.private_material === current.private_material &&
    prov.source_taints === current.source_taints
  ) {
    return rows
  }
  const next = rows.slice()
  next[index] = {
    ...current,
    id,
    ...(alias ? { client_message_id: alias } : {}),
    attachments,
    files,
    ...prov,
  }
  return next
}

/**
 * Authoritatively replace a hydrated live assistant row when `chat.done` or
 * `chat.assistant` delivers the updated body and terminal metadata (`R16-P1-07`).
 */
export function upsertAssistantMessage(rows: Message[], incoming: Message): Message[] {
  const same = rows.findIndex(row => row.id === incoming.id && row.role === "assistant")
  if (same < 0) return [...rows, incoming]
  const current = rows[same]!
  const {
    interrupted: _oldInterrupted,
    error: _oldError,
    outcome_unknown: _oldOutcomeUnknown,
    ...base
  } = current
  const next = rows.slice()
  next[same] = {
    ...base,
    ...incoming,
    content: incoming.content,
    ...(incoming.reasoning_content
      ? { reasoning_content: incoming.reasoning_content }
      : current.reasoning_content
        ? { reasoning_content: current.reasoning_content }
        : {}),
    ...(incoming.tool_calls !== undefined
      ? { tool_calls: incoming.tool_calls }
      : current.tool_calls !== undefined
        ? { tool_calls: current.tool_calls }
        : {}),
    ...(incoming.attachments?.length
      ? { attachments: incoming.attachments }
      : current.attachments?.length
        ? { attachments: current.attachments }
        : {}),
    ...(incoming.files !== undefined
      ? { files: incoming.files }
      : current.files !== undefined
        ? { files: current.files }
        : {}),
  }
  return next
}

/**
 * Merge a terminal `chat.error` or `chat.aborted` assistant frame into an already-hydrated
 * assistant row carrying the same durable `message_id` (`R20-P1-05`), so interruption and
 * `outcome_unknown` warnings are never silently dropped on duplicate ID.
 */
export function upsertTerminalAssistantMessage(rows: Message[], incoming: Message): Message[] {
  const same = rows.findIndex(row => row.id === incoming.id && row.role === "assistant")
  if (same < 0) return addTranscriptMessage(rows, incoming)
  const current = rows[same]!
  const keepPartialContent = Boolean(current.content && current.content.trim().length > 0)
  // When keeping partial content replaces the terminal stop/error copy (`incoming.content`),
  // ALWAYS mark `interrupted: true` and preserve a concise stop detail so the UI renders an
  // interruption banner instead of making a partial reply look complete (`R21-P2-03`).
  const mergedInterrupted =
    incoming.interrupted === true || current.interrupted === true || keepPartialContent
  const mergedError =
    incoming.error ||
    current.error ||
    (keepPartialContent ? "已停止生成" : undefined)
  const next = rows.slice()
  next[same] = {
    ...current,
    ...incoming,
    content: keepPartialContent ? current.content : incoming.content,
    ...(current.reasoning_content && !incoming.reasoning_content
      ? { reasoning_content: current.reasoning_content }
      : {}),
    ...(current.tool_calls !== undefined && incoming.tool_calls === undefined
      ? { tool_calls: current.tool_calls }
      : {}),
    ...(current.attachments?.length && !incoming.attachments?.length
      ? { attachments: current.attachments }
      : {}),
    ...(current.files !== undefined && incoming.files === undefined
      ? { files: current.files }
      : {}),
    ...(mergedInterrupted ? { interrupted: true } : {}),
    ...(incoming.outcome_unknown === true || current.outcome_unknown === true
      ? { outcome_unknown: true }
      : {}),
    ...(mergedError ? { error: mergedError } : {}),
  }
  return next
}

/** Local sends, SW echoes and Companion receipts all update the same timeline. */
export function addTranscriptMessage(rows: Message[], incoming: Message, source?: "chat.user"): Message[] {
  const same = rows.findIndex(row => row.id === incoming.id)
  if (same >= 0) {
    const updated = mergeRow(rows, same, incoming, incoming.id, incoming.client_message_id)
    const clientId = incoming.client_message_id
    if (!clientId || clientId === incoming.id || incoming.role !== "user") return updated
    // History may already display the durable row while its differently formatted upload
    // caption is still pending. Only this receipt identifies both as the same turn.
    const pending = updated.find(row => row.id === clientId && row.role === "user" && row.thread_id === incoming.thread_id)
    if (!pending) return updated
    const durable = updated[same]!
    const prov = mergeMessageProvenance(durable, pending)
    const result = updated.slice()
    result[same] = {
      ...durable,
      content: pending.content,
      attachments: durable.attachments?.length ? durable.attachments : pending.attachments,
      files: durable.files ?? pending.files,
      ...prov,
    }
    return result.filter(row => row !== pending)
  }
  if (incoming.role !== "user" || !incoming.thread_id) return [...rows, incoming]
  const owner = incoming.thread_id
  const clientId = incoming.client_message_id
  const temporary = isTempUserMessageId(incoming.id, owner)
  let lastUser = -1
  for (let i = rows.length - 1; i >= 0; i--) {
    const row = rows[i]!
    if (row.role !== "user" || row.thread_id !== owner) continue
    if (lastUser < 0) lastUser = i
    if (clientId && row.id === clientId) return mergeRow(rows, i, incoming, incoming.id, clientId)
    if (temporary && row.client_message_id === incoming.id) return mergeRow(rows, i, incoming, row.id)
  }
  // A receipt naming another surface's send cannot adopt a local bubble by position.
  if (clientId || lastUser < 0) return [...rows, incoming]
  const last = rows[lastUser]!
  if (!temporary) {
    // A legacy receipt may decorate a caption with its uploaded filenames.
    const matches = rows.filter(row => row.role === "user" && row.thread_id === owner &&
      isTempUserMessageId(row.id, owner) && predatesStoredMessage(row.id, incoming.id, owner) &&
      (row.content === incoming.content || incoming.content.startsWith(row.content + "\n📎 ") ||
        row.content.startsWith(incoming.content + "\n📎 ")) &&
      (!row.attachments?.length || !incoming.attachments?.length || attachmentKey(row) === attachmentKey(incoming)))
    if (matches.length === 1) return mergeRow(rows, rows.indexOf(matches[0]!), incoming, incoming.id, matches[0]!.id)
  }
  if (temporary && !last.client_message_id && last.content === incoming.content &&
      (!incoming.attachments?.length || attachmentKey(last) === attachmentKey(incoming)) &&
      (source === "chat.user" || /_\d{10,}$/.test(incoming.id)) &&
      predatesStoredMessage(incoming.id, last.id, owner)) {
    return mergeRow(rows, lastUser, incoming, last.id, incoming.id)
  }
  return [...rows, incoming]
}

function attachmentKey(row: Message): string {
  return JSON.stringify(row.attachments?.map(a => [a.name, a.mime, a.sha256, a.bytes]) ?? [])
}

function payloadKey(row: Message): string {
  return JSON.stringify([row.thread_id, row.content, attachmentKey(row), row.files?.map(file => file.filename) ?? []])
}

/** Adopt confirmed history while preserving pending sends and live client ids omitted on disk. */
export function mergeHydratedMessages(existing: Message[], incoming: Message[]): Message[] {
  const next = Array.isArray(incoming) ? incoming : []
  if (!Array.isArray(existing) || !existing.length) return next
  const existingById = new Map(existing.map(row => [row.id, row]))
  const existingByClientKey = new Map<string, Message>()
  for (const row of existing) {
    if (row.role === "user" && row.client_message_id) {
      existingByClientKey.set(`${row.thread_id}:${row.client_message_id}`, row)
    }
  }
  const known = new Set<string>()
  const knownToolCallIds = new Set<string>()
  const available = new Map<string, number[]>()
  const merged = next.map((row, index) => {
    known.add(row.id)
    if (row.tool_calls?.length) {
      for (const tc of row.tool_calls) {
        if (tc.id) knownToolCallIds.add(tc.id)
      }
    }
    if (row.role !== "user") return row
    const previous = existingById.get(row.id)
    const alias = row.client_message_id ?? previous?.client_message_id
    if (alias) known.add(alias)
    if (!previous && !alias) {
      const key = payloadKey(row)
      const slots = available.get(key)
      if (slots) slots.push(index)
      else available.set(key, [index])
    }
    // Preserve optimistic/temp provenance across history-first hydration (`R53-P0-03`):
    // when a durable row `id: "D", client_message_id: "C"` replaces temporary row `"C"`
    // from legacy history omitting provenance, union provenance from BOTH `"D"` and `"C"`!
    const tempMatch =
      alias && alias !== row.id ? existingById.get(alias) : undefined
    const sameThreadTemp =
      tempMatch && tempMatch.role === "user" && tempMatch.thread_id === row.thread_id
        ? tempMatch
        : undefined
    const sameThreadAlias = alias
      ? existingByClientKey.get(`${row.thread_id}:${alias}`)
      : undefined
    const priorProv = mergeMessageProvenance(
      mergeMessageProvenance(previous, sameThreadTemp),
      sameThreadAlias,
    )
    const prov = mergeMessageProvenance(priorProv, row)
    const provChanged =
      prov.private_material !== row.private_material || prov.source_taints !== row.source_taints
    if ((alias && alias !== row.client_message_id) || provChanged) {
      return { ...row, ...(alias ? { client_message_id: alias } : {}), ...prov }
    }
    return row
  })
  const pending = existing.filter(row => row.role === "user" && !known.has(row.id) && isTempUserMessageId(row.id, row.thread_id))
  const pendingCounts = new Map<string, number>()
  for (const row of pending) {
    const key = payloadKey(row)
    pendingCounts.set(key, (pendingCounts.get(key) ?? 0) + 1)
  }
  for (const row of pending) {
    const key = payloadKey(row)
    const slots = available.get(key)
    const index = slots?.length === 1 && pendingCounts.get(key) === 1 ? slots[0] : undefined
    if (index === undefined || !predatesStoredMessage(row.id, merged[index]!.id, row.thread_id)) merged.push(row)
    else merged[index] = {
      ...merged[index]!,
      client_message_id: row.id,
      ...mergeMessageProvenance(merged[index]!, row),
    }
  }
  // Reconcile locally observed transient tool rows whose owning user turn AND
  // reply identity match hydrated history so switching back + `SET_MESSAGES`
  // preserves live/current-turn tool progress without reattaching stale tools
  // across regenerated replies (`R15-P2-01`, `R16-P2-01`).
  const matchesAnchor = (candidate: Message, anchor: Message): boolean =>
    candidate.role === "user" &&
    candidate.thread_id === anchor.thread_id &&
    (candidate.id === anchor.id ||
      candidate.client_message_id === anchor.id ||
      (!!anchor.client_message_id &&
        (candidate.id === anchor.client_message_id ||
          candidate.client_message_id === anchor.client_message_id)))
  const collectTurnAssistants = (list: Message[], startIdx: number): Message[] => {
    const out: Message[] = []
    for (let k = startIdx; k < list.length; k++) {
      const m = list[k]!
      if (m.role === "user") break
      // Exclude local-only notices (e.g. rejected secondary steer/enqueue errors)
      // from durable turn-identity checks so valid primary tool rows survive reload (`R29-P2-03`).
      if (m.role === "assistant" && m.local_only !== true) out.push(m)
    }
    return out
  }
  for (let i = 0; i < existing.length; i++) {
    const row = existing[i]!
    if (row.role !== "tool" || !row.tool_calls?.length) continue
    if (known.has(row.id) || row.tool_calls.some(tc => tc.id && knownToolCallIds.has(tc.id))) continue
    let anchor: Message | undefined
    let anchorExistingIndex = -1
    for (let j = i - 1; j >= 0; j--) {
      if (existing[j]!.role === "user") {
        anchor = existing[j]
        anchorExistingIndex = j
        break
      }
    }
    if (!anchor || anchorExistingIndex < 0) continue
    const anchorIndex = merged.findIndex(m => matchesAnchor(m, anchor!))
    if (anchorIndex < 0) continue
    // Inspect the ENTIRE turn span after the user anchor (not only rows after `i`)
    // so regenerating `[U, A1, T]` -> `[U, A2]` drops stale `T` just like `[U, T, A1]` -> `[U, A2]` (`R17-P2-01`).
    // Also drop transient tools from an interrupted/errored assistant-less cached turn `[U, T]`
    // when hydration brings a clean regenerated reply `[U, A2]` (`R18-P2-03`).
    const existingAssistants = collectTurnAssistants(existing, anchorExistingIndex + 1)
    const hydratedAssistants = collectTurnAssistants(merged, anchorIndex + 1)
    const hydratedAssistantIds = new Set(hydratedAssistants.map(m => m.id))
    if (existingAssistants.length > 0 && !existingAssistants.every(a => hydratedAssistantIds.has(a.id))) continue
    const toolFromAbortedRun =
      row.interrupted === true ||
      row.tool_calls.some(
        tc =>
          tc.status === "error" &&
          (tc.result?.error === "run_aborted" || tc.result?.error === "run_error"),
      )
    if (
      existingAssistants.length === 0 &&
      toolFromAbortedRun &&
      hydratedAssistants.length > 0 &&
      hydratedAssistants.every(a => a.interrupted !== true)
    ) {
      continue
    }
    let insertAt = anchorIndex + 1
    while (insertAt < merged.length && merged[insertAt]!.role === "tool") {
      insertAt++
    }
    merged.splice(insertAt, 0, row)
    known.add(row.id)
    for (const tc of row.tool_calls) {
      if (tc.id) knownToolCallIds.add(tc.id)
    }
  }
  // Preserve local-only synthetic assistant notices (e.g. async `file.upload_error`,
  // rejected secondary steer/enqueue/regen notices) anchored to their preceding
  // durable turn across history hydration (`R32-P2-02`). Drop notices whose
  // preceding durable reply or user anchor was deleted or regenerated.
  let leadingLocalInsertAt = 0
  for (let i = 0; i < existing.length; i++) {
    const row = existing[i]!
    if (row.role !== "assistant" || row.local_only !== true || known.has(row.id)) continue
    let anchor: Message | undefined
    let anchorExistingIndex = -1
    for (let j = i - 1; j >= 0; j--) {
      const candidate = existing[j]!
      if (candidate.local_only === true) continue
      if (candidate.role === "assistant" || candidate.role === "user") {
        anchor = candidate
        anchorExistingIndex = j
        break
      }
    }
    if (!anchor || anchorExistingIndex < 0) {
      merged.splice(leadingLocalInsertAt, 0, row)
      leadingLocalInsertAt += 1
      known.add(row.id)
      continue
    }
    if (anchor.role === "assistant") {
      const anchorIndex = merged.findIndex(m => m.id === anchor!.id && m.role === "assistant")
      if (anchorIndex < 0) continue
      let insertAt = anchorIndex + 1
      while (insertAt < merged.length && merged[insertAt]!.local_only === true) {
        insertAt++
      }
      merged.splice(insertAt, 0, row)
      known.add(row.id)
      continue
    }
    const anchorIndex = merged.findIndex(m => matchesAnchor(m, anchor!))
    if (anchorIndex < 0) continue
    const existingAssistants = collectTurnAssistants(existing, anchorExistingIndex + 1)
    const hydratedAssistants = collectTurnAssistants(merged, anchorIndex + 1)
    const hydratedAssistantIds = new Set(hydratedAssistants.map(m => m.id))
    if (existingAssistants.length > 0 && !existingAssistants.every(a => hydratedAssistantIds.has(a.id))) continue
    let insertAt = anchorIndex + 1
    while (
      insertAt < merged.length &&
      (merged[insertAt]!.role === "tool" || merged[insertAt]!.local_only === true)
    ) {
      insertAt++
    }
    merged.splice(insertAt, 0, row)
    known.add(row.id)
  }
  return merged
}
