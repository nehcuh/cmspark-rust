import { exportObsidian } from "../utils/obsidian-export"
// Thread list — Timeline IA: today/yesterday + month→day, multi-select, tags view (P1).
// Wave A: untagged batch extract, tldr row, portal menu, tag cloud fold, N/M progress.

import { useCallback, useEffect, useId, useMemo, useRef, useState } from "react"
import { createPortal } from "react-dom"
import { useAgentStore } from "../store/agentStore"
import { threadHistoryRequestId } from "../../utils/thread-history"
import { tokens } from "../ui/tokens"
import { ThreadIdButton } from "./ThreadIdButton"
import { ThreadMetadataEditor } from "./ThreadMetadataEditor"
import { aiThreadGroup, threadTags } from "../utils/thread-management"
import { mutateThreads } from "../utils/thread-mutations"
import { IconHistory, IconMore, IconSearch } from "../ui/icons"
import { popupMenuStyles } from "../ui/popupMenuStyles"
import type { Thread } from "../types"
import { projectCopy } from "../navigation/project-copy"
import { PROJECT_FILTER_ALL, PROJECT_FILTER_OUTSIDE, threadMatchesProjectFilter } from "../navigation/project-list-model"
import {
  batchNeedsForceExtract,
  buildTagIndex,
  collapseTagKeys,
  digestQuotaDayKey,
  acpOutcomeChip,
  countAliases,
  displayThreadEvidence,
  displayThreadTitle,
  EXTRACT_DIGEST_MAX,
  threadAccessibleName,
  filterConversationEnum,
  partitionThreadQuery,
  threadListQuery,
  childWorkerCountsByParent,
  workerBelongTitle,
  isFleetWorkerThread,
  formatThreadListTime,
  groupThreadsByCalendar,
  isMonthGroupOpen,
  isPinnedGroupOpen,
  LS_DIGEST_QUOTA,
  LS_THREAD_LIST_EXPAND,
  LS_THREAD_LIST_EXPAND_MONTHS_LEGACY,
  parseDigestQuota,
  parseThreadListExpand,
  remainingDigestQuota,
  roleBadge,
  selectLazyDigestCandidates,
  selectUntaggedForExtract,
  selectionState,
  showDigestStaleBadge,
  TAG_CLOUD_MAX_VISIBLE,
  threadIdsInDay,
  threadIdsInMonth,
  toggleGroupSelection,
  selectAllIds,
  allSelectableSelected,
  type MonthGroup,
  type DayGroup,
  type ThreadListExpandState,
} from "../utils/thread-timeline"
import {
  digestLintStats,
  findRelatedThreads,
} from "../utils/thread-related"
import type { ThreadGraphSlim } from "../../background/thread-graph"

export function createBlankThread(dispatch: (action: { type: "ADD_THREAD"; thread: Thread }) => void) {
  const id = generateShortId()
  const now = new Date().toISOString()
  const thread = {
    id,
    alias: "",
    created_at: now,
    updated_at: now,
    // Inherit live companion config — do not stamp DeepSeek / empty trust.
    config_override: {} as Thread["config_override"],
    tool_whitelist: null as string[] | null,
    pinned_tabs: [] as number[],
    active_skill_ids: [] as string[],
  }
  dispatch({ type: "ADD_THREAD", thread: thread as Thread })
  // Internal deduplication hint only; not proof of a user or authorization.
  chrome.runtime.sendMessage({ type: "thread.create", alias: "", id, user_gesture: true })
  return id
}

function generateShortId(): string {
  const chars = "abcdefghijklmnopqrstuvwxyz0123456789"
  let id = ""
  for (let i = 0; i < 6; i++) {
    id += chars[Math.floor(Math.random() * chars.length)]
  }
  return id
}

function loadExpandState(): ThreadListExpandState {
  try {
    const raw = localStorage.getItem(LS_THREAD_LIST_EXPAND)
    if (raw) return parseThreadListExpand(raw)
    // One-shot migrate legacy months array
    const legacy = localStorage.getItem(LS_THREAD_LIST_EXPAND_MONTHS_LEGACY)
    if (legacy) {
      const migrated = parseThreadListExpand(legacy)
      saveExpandState(migrated)
      try {
        localStorage.removeItem(LS_THREAD_LIST_EXPAND_MONTHS_LEGACY)
      } catch {
        /* ignore */
      }
      return migrated
    }
  } catch {
    /* ignore */
  }
  return parseThreadListExpand(null)
}

function saveExpandState(state: ThreadListExpandState) {
  try {
    localStorage.setItem(LS_THREAD_LIST_EXPAND, JSON.stringify(state))
  } catch {
    /* ignore quota */
  }
}

type ListView = "time" | "tags" | "topics" | "ai"

export function ThreadList({ onSelectHistory }: { onSelectHistory?: () => void }) {
  const { state, dispatch } = useAgentStore()
  const [open, setOpen] = useState(false)
  const managerReturnFocus = useRef<HTMLElement | null>(null)
  const [confirmExtract, setConfirmExtract] = useState(false)
  const extractTrigger = useRef<HTMLElement | null>(null)
  function closeExtractConfirmation() {
    setConfirmExtract(false)
    const trigger = extractTrigger.current
    const target = trigger?.isConnected ? trigger : menuBtnRef.current
    target?.focus()
  }
  function returnManagerFocus() {
    const target = managerReturnFocus.current || triggerRef.current
    managerReturnFocus.current = null
    const visible = target?.getClientRects().length ? target : document.querySelector<HTMLElement>(".cm-navigation-toggle")
    visible?.focus({ focusVisible: true } as FocusOptions)
  }
  const [editingThread, setEditingThread] = useState<Thread | null>(null)
  const [metadataNotice, setMetadataNotice] = useState("")
  const [mutationNotice, setMutationNotice] = useState("")
  const [undoTrash, setUndoTrash] = useState<string[]>([])
  const [mutating, setMutating] = useState(false)
  const mutationRef = useRef<AbortController | null>(null)
  useEffect(() => () => mutationRef.current?.abort(), [])
  useEffect(() => { if (!open) { setEditingThread(null); setMetadataNotice(""); setPendingDelete(null); setConfirmExtract(false) } }, [open])
  useEffect(() => {
    const show = (event: Event) => {
      if (state.pendingSecurityConfirmations.length) return
      const trigger = (event as CustomEvent<unknown>).detail
      managerReturnFocus.current = trigger instanceof HTMLElement ? trigger : document.querySelector<HTMLElement>(".cm-navigation-toggle")
      setOpen(true)
    }
    window.addEventListener("cmspark:open-thread-manager", show)
    return () => window.removeEventListener("cmspark:open-thread-manager", show)
  }, [state.pendingSecurityConfirmations.length])
  useEffect(() => { if (state.pendingSecurityConfirmations.length) setOpen(false) }, [state.pendingSecurityConfirmations.length])
  const [query, setQuery] = useState("")
  const searchTerm = threadListQuery(query)
  const [projectFilter, setProjectFilter] = useState(PROJECT_FILTER_ALL)
  const [view, setView] = useState<ListView>("time")
  const [selectMode, setSelectMode] = useState(false)
  const [selected, setSelected] = useState<Set<string>>(() => new Set())
  const [expandState, setExpandState] = useState<ThreadListExpandState>(loadExpandState)
  const [expandedDays, setExpandedDays] = useState<Set<string>>(() => new Set())
  const [menuOpen, setMenuOpen] = useState(false)
  const [actionsThreadId, setActionsThreadId] = useState<string | null>(null)
  const rowActionsId = useId()
  const menuOpenRef = useRef(menuOpen)
  useEffect(() => { menuOpenRef.current = menuOpen }, [menuOpen])
  const [menuPos, setMenuPos] = useState<{ top: number; right: number } | null>(null)
  const menuBtnRef = useRef<HTMLButtonElement | null>(null)
  const triggerRef = useRef<HTMLButtonElement | null>(null)
  const historyMenuRef = useRef<HTMLDivElement>(null)
  const historyRef = useRef<HTMLDivElement>(null)
  const [panelBox, setPanelBox] = useState<{ top: number; maxHeight: number } | null>(null)
  const [activeTag, setActiveTag] = useState<string | null>(null)
  const [extractingIds, setExtractingIds] = useState<Set<string>>(() => new Set())
  /** A-7 batch progress: done/total while untagged or multi extract runs. */
  const [extractProgress, setExtractProgress] = useState<{
    done: number
    total: number
  } | null>(null)
  /** Fingerprint/extracted_at snapshot at batch start — progress via UPSERT (S5). */
  const extractBatchRef = useRef<{
    /** Monotonic id so a late completed event cannot corrupt a newer batch. */
    batchId: number
    remaining: Set<string>
    total: number
    startMark: Map<string, string>
    /** Charge daily lazy quota only after successful ok[] (Wave B nit). */
    countTowardQuota: boolean
  } | null>(null)
  const extractBatchSeqRef = useRef(0)
  /** Clear N/M bar after complete; cancelled when a new batch starts (Claude N3). */
  const extractProgressClearTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null)
  const [tagCloudExpanded, setTagCloudExpanded] = useState(false)
  const [trashView, setTrashView] = useState(false)
  const [cleanupOpen, setCleanupOpen] = useState(false)
  const [cleanupSuggestions, setCleanupSuggestions] = useState<
    Array<{
      thread_id: string
      reason: string
      detail: string
      confidence: number
      precheck?: boolean
    }>
  >([])
  const [cleanupSelected, setCleanupSelected] = useState<Set<string>>(() => new Set())
  /** 0 = 全部（含近期） */
  const [cleanupDays, setCleanupDays] = useState(0)
  /** In-panel confirm: Side Panel often swallows window.confirm (delete looks dead). */
  const [pendingDelete, setPendingDelete] = useState<{
    ids: string[]
    hard: boolean
    source: "row" | "batch" | "cleanup" | "empty"
  } | null>(null)
  useEffect(() => {
    if (!pendingDelete) return
    historyRef.current?.querySelector("[role='alertdialog']")?.scrollIntoView({ block: "nearest" })
    historyRef.current?.querySelector<HTMLButtonElement>("[data-delete-cancel]")?.focus()
  }, [pendingDelete])
  /** Wave C: seed for related list; graph focus */
  const [relatedSeedId, setRelatedSeedId] = useState<string | null>(null)
  /** Companion thread.related override (local mirror first; WS may refine). */
  const [relatedFromServer, setRelatedFromServer] = useState<
    Array<{ thread_id: string; score: number; shared_tags?: string[] }> | null
  >(null)
  const { threads, activeThreadId, threadBusyById, config } = state
  // An undo belongs to the connected workspace. A different connection
  // must never apply an earlier workspace's IDs.
  useEffect(() => {
    if (state.connectionState !== "connected") {
      setUndoTrash([])
      setPendingDelete(null)
    }
  }, [state.connectionState])
  // An active-only list broadcast replaces the shared history projection.
  // Rehydrate the trash view on desktop mutations without changing selection.
  useEffect(() => {
    if (!open || !trashView || state.connectionState !== "connected") return
    const refresh = () => chrome.runtime.sendMessage({ type: "thread.list", include_trashed: true })
    const onMessage = (message: { type?: string; threads?: unknown; list_scope?: string }) => {
      if (message.type === "thread.list" && message.list_scope === "active" && Array.isArray(message.threads)) refresh()
    }
    chrome.runtime.onMessage.addListener(onMessage)
    refresh()
    return () => chrome.runtime.onMessage.removeListener(onMessage)
  }, [open, trashView, state.connectionState])
  /** Graph tab → open session (TG-3): keep graph open, switch active thread here. */
  useEffect(() => {
    const onMsg = (msg: { type?: string; thread_id?: string; history_request_id?: string }) => {
      if (msg?.type !== "thread_graph.thread_selected" || !msg.thread_id) return
      // P1 H-UI-2: same thread → no-op (do not wipe messages)
      if (msg.thread_id === activeThreadId) return
      const thr = threads.find((t) => t.id === msg.thread_id)
      if (thr?.trashed_at) return
      const historyRequestId = typeof msg.history_request_id === "string" ? msg.history_request_id : undefined
      dispatch({ type: "SET_ACTIVE_THREAD", threadId: msg.thread_id, ...(historyRequestId ? { historyRequestId } : {}) })
    }
    chrome.runtime.onMessage.addListener(onMsg)
    return () => chrome.runtime.onMessage.removeListener(onMsg)
  }, [dispatch, threads, activeThreadId])
  /** One-shot lazy extract per panel open when settings enabled (B-2). */
  const lazyDigestRanRef = useRef(false)

  const now = useMemo(() => new Date(), [open, threads.length])

  useEffect(() => {
    const onSug = (e: Event) => {
      const detail = (e as CustomEvent).detail
      const list = Array.isArray(detail?.suggestions) ? detail.suggestions : []
      setCleanupSuggestions(list)
      setCleanupSelected(
        new Set(
          list
            .filter((s: { precheck?: boolean }) => s.precheck === true)
            .map((s: { thread_id: string }) => s.thread_id),
        ),
      )
      setCleanupOpen(true)
    }
    window.addEventListener("cmspark:cleanup_suggestions", onSug as EventListener)
    return () =>
      window.removeEventListener("cmspark:cleanup_suggestions", onSug as EventListener)
  }, [])

  /** Position ⋯ menu for body portal (A-4 / GAP-14); clamp to viewport bottom. */
  useEffect(() => {
    if (!menuOpen) {
      setMenuPos(null)
      return
    }
    const MENU_EST_H = 280 // ~7 items
    const update = () => {
      const el = menuBtnRef.current
      if (!el) return
      const r = el.getBoundingClientRect()
      let top = r.bottom + 4
      if (top + MENU_EST_H > window.innerHeight - 8) {
        // Flip above the button when near bottom
        top = Math.max(8, r.top - MENU_EST_H - 4)
      }
      setMenuPos({
        top,
        right: Math.max(8, window.innerWidth - r.right),
      })
    }
    update()
    window.addEventListener("resize", update)
    window.addEventListener("scroll", update, true)
    return () => {
      window.removeEventListener("resize", update)
      window.removeEventListener("scroll", update, true)
    }
  }, [menuOpen])

  const scheduleProgressClear = useCallback(() => {
    if (extractProgressClearTimerRef.current) {
      clearTimeout(extractProgressClearTimerRef.current)
      extractProgressClearTimerRef.current = null
    }
    extractProgressClearTimerRef.current = setTimeout(() => {
      extractProgressClearTimerRef.current = null
      setExtractProgress(null)
    }, 1600)
  }, [])

  /** A-7 / S5: advance progress when thread digests change (digest_updated → UPSERT). */
  useEffect(() => {
    const batch = extractBatchRef.current
    if (!batch || batch.remaining.size === 0) return
    let changed = false
    for (const id of [...batch.remaining]) {
      const t = threads.find((x) => x.id === id) as Thread | undefined
      if (!t) {
        batch.remaining.delete(id)
        changed = true
        continue
      }
      const mark =
        (t.digest?.extracted_at || "") +
        "|" +
        (t.digest?.content_fingerprint || "") +
        "|" +
        (t.digest?.tags || []).join(",")
      const start = batch.startMark.get(id) || ""
      // Only mark done when digest fingerprint actually changed (not mere hasTags).
      if (mark !== start && (t.digest?.extracted_at || t.digest?.tags)) {
        batch.remaining.delete(id)
        changed = true
      }
    }
    if (!changed) return
    setExtractingIds(new Set(batch.remaining))
    const done = batch.total - batch.remaining.size
    setExtractProgress({ done, total: batch.total })
    if (batch.remaining.size === 0) {
      extractBatchRef.current = null
      scheduleProgressClear()
    }
  }, [threads, scheduleProgressClear])

  /** Clear remaining spinners when companion reports batch complete (ok + failed). */
  useEffect(() => {
    const onDone = (e: Event) => {
      const detail = (e as CustomEvent).detail as {
        ok?: string[]
        failed?: Array<{ id?: string } | string>
        batch_id?: string
      } | null
      const batch = extractBatchRef.current
      if (!batch) return
      // Ignore completions that belong to a superseded batch (no shared remaining mutation).
      if (
        detail?.batch_id != null &&
        detail.batch_id !== "" &&
        detail.batch_id !== String(batch.batchId)
      ) {
        return
      }
      // If another batch already replaced us, drop this late event.
      if (extractBatchRef.current !== batch) return

      const doneIds = new Set<string>()
      for (const id of detail?.ok || []) if (typeof id === "string") doneIds.add(id)
      for (const f of detail?.failed || []) {
        if (typeof f === "string") doneIds.add(f)
        else if (f && typeof f.id === "string") doneIds.add(f.id)
      }
      // Charge daily quota only for successful ok[] (Wave B nit — not at send time).
      if (batch.countTowardQuota && Array.isArray(detail?.ok) && detail!.ok!.length > 0) {
        const charge = detail!.ok!.filter((id) => typeof id === "string").length
        if (charge > 0) {
          try {
            const day = digestQuotaDayKey(new Date())
            const prev = parseDigestQuota(localStorage.getItem(LS_DIGEST_QUOTA), new Date())
            const count = (prev.day === day ? prev.count : 0) + charge
            localStorage.setItem(LS_DIGEST_QUOTA, JSON.stringify({ day, count }))
          } catch {
            /* ignore quota */
          }
        }
        batch.countTowardQuota = false // once per batch completion
      }
      if (doneIds.size === 0) {
        // Completed without lists — clear whole tracked batch
        batch.remaining.clear()
      } else {
        for (const id of doneIds) batch.remaining.delete(id)
      }
      if (extractBatchRef.current !== batch) return
      setExtractingIds(new Set(batch.remaining))
      setExtractProgress({
        done: batch.total - batch.remaining.size,
        total: batch.total,
      })
      if (batch.remaining.size === 0) {
        if (extractBatchRef.current === batch) extractBatchRef.current = null
        scheduleProgressClear()
      }
    }
    window.addEventListener("cmspark:extract_digest_completed", onDone as EventListener)
    return () =>
      window.removeEventListener(
        "cmspark:extract_digest_completed",
        onDone as EventListener,
      )
  }, [scheduleProgressClear])

  const threadsById = useMemo(() => new Map(threads.map(t => [t.id, t])), [threads])
  // Both Chrome history views filter thread.list locally. Preserve all ID
  // hits outside the calendar/topic sort, including older exact-case IDs.
  const { idMatches, remaining } = useMemo(() => {
    const base = (threads as Thread[]).filter((t) =>
      trashView ? !!t.trashed_at : !t.trashed_at,
    )
    // Trash is recovery, not a conversation enum — keep every trashed row (#516).
    const enumerated = trashView
      ? base
      : filterConversationEnum(base, {
          activeThreadId,
          query: searchTerm,
        })
    const scoped = enumerated.filter(t => threadMatchesProjectFilter(t.project_id, projectFilter))
    return partitionThreadQuery(scoped, searchTerm, threadsById)
  }, [threads, searchTerm, trashView, activeThreadId, projectFilter, threadsById])
  const filtered = useMemo(
    () => idMatches.length ? idMatches.concat(remaining) : remaining,
    [idMatches, remaining],
  )

  const aliasDupCount = useMemo(() => countAliases(filtered as Thread[]), [filtered])
  const kidCounts = useMemo(
    () => childWorkerCountsByParent(threads as Thread[]),
    [threads],
  )

  const timeline = useMemo(
    () => groupThreadsByCalendar(remaining, now),
    [remaining, now],
  )

  const tagIndex = useMemo(() => buildTagIndex(filtered as Thread[]), [filtered])

  const tagKeys = useMemo(() => {
    return [...tagIndex.keys()]
      .filter((k) => k !== "__untagged__")
      .sort((a, b) => {
        const ca = tagIndex.get(a)?.length || 0
        const cb = tagIndex.get(b)?.length || 0
        return cb - ca || a.localeCompare(b)
      })
  }, [tagIndex])

  const tagCloudCollapsed = useMemo(
    () => collapseTagKeys(tagKeys, tagCloudExpanded, TAG_CLOUD_MAX_VISIBLE),
    [tagKeys, tagCloudExpanded],
  )

  /** A-1/A-2: untagged batch targets (≤20, skip busy+worker, force empty-tags). Trash: no extract. */
  const untaggedExtract = useMemo(() => {
    if (trashView) return { ids: [] as string[], force: false }
    return selectUntaggedForExtract(filtered as Thread[], {
      max: EXTRACT_DIGEST_MAX,
      busyIds: threadBusyById,
      excludeWorkers: true,
    })
  }, [filtered, threadBusyById, trashView])

  /** Wave C-2: related hits — local instant, optional companion refine. */
  const relatedHitsLocal = useMemo(() => {
    if (!relatedSeedId) return []
    return findRelatedThreads(relatedSeedId, filtered as Thread[], 3)
  }, [relatedSeedId, filtered])

  const relatedHits = useMemo(() => {
    if (!relatedSeedId) return []
    if (relatedFromServer && relatedFromServer.length > 0) {
      return relatedFromServer.slice(0, 3).map((h) => ({
        thread_id: h.thread_id,
        score: h.score,
        signals: { co_tag: 0, tf: 0, time: 0 },
        shared_tags: h.shared_tags || [],
      }))
    }
    return relatedHitsLocal
  }, [relatedSeedId, relatedFromServer, relatedHitsLocal])

  // Request companion related when seed changes (background bridge + local fallback).
  useEffect(() => {
    if (!relatedSeedId) {
      setRelatedFromServer(null)
      return
    }
    setRelatedFromServer(null)
    chrome.runtime.sendMessage({
      type: "thread.related",
      thread_id: relatedSeedId,
      limit: 3,
    })
    const onRel = (e: Event) => {
      const d = (e as CustomEvent).detail as {
        thread_id?: string
        related?: Array<{ thread_id: string; score: number; shared_tags?: string[] }>
      }
      if (d?.thread_id !== relatedSeedId) return
      if (Array.isArray(d.related)) setRelatedFromServer(d.related)
    }
    window.addEventListener("cmspark:thread_related", onRel as EventListener)
    return () => window.removeEventListener("cmspark:thread_related", onRel as EventListener)
  }, [relatedSeedId])

  /** Open Obsidian-style full-page graph (TG-1/TG-4 — replaces side-panel edge list). */
  const openThreadGraph = useCallback(() => {
    const slim: ThreadGraphSlim[] = (threads as Thread[]).map((t) => ({
      id: t.id,
      alias: t.alias,
      updated_at: t.updated_at,
      created_at: t.created_at,
      last_message_at: t.last_message_at ?? null,
      agent_role: t.agent_role,
      trashed_at: t.trashed_at ?? null,
      user_tags: t.user_tags,
      digest: t.digest
        ? {
            tldr: t.digest?.tldr || "",
            tags: t.digest.tags,
            bullets: t.digest?.bullets || [],
            stale: t.digest?.stale,
          }
        : null,
    }))
    chrome.runtime.sendMessage(
      {
        type: "thread_graph.open",
        threads: slim,
        focus_id: relatedSeedId || activeThreadId || null,
      },
      () => {
        void chrome.runtime.lastError
      },
    )
    setMenuOpen(false)
  }, [threads, relatedSeedId, activeThreadId])

  /** Wave C-4: lint stats for cleanup helper. */
  const lintStats = useMemo(
    () => digestLintStats(filtered as Thread[]),
    [filtered],
  )

  const selectableIds = useMemo(() => {
    const s = new Set<string>()
    const visible = view === "tags" && activeTag !== null ? tagIndex.get(activeTag) || [] : filtered
    for (const t of visible) {
      if (!threadBusyById[t.id]) s.add(t.id)
    }
    return s
  }, [filtered, threadBusyById, view, activeTag, tagIndex])
  useEffect(() => {
    setSelected(previous => {
      const next = new Set([...previous].filter(id => selectableIds.has(id)))
      return next.size === previous.size ? previous : next
    })
  }, [selectableIds])
  useEffect(() => { setPendingDelete(null) }, [view, activeTag, query, trashView])
  useEffect(() => { setActionsThreadId(null) }, [open, view, activeTag, query, projectFilter, trashView, selectMode])

  const cleanupSelectableIds = useMemo(() => new Set(cleanupSuggestions
    .map(s => s.thread_id)
    .filter(id => threads.some(t => t.id === id && !t.trashed_at) && !threadBusyById[id])), [cleanupSuggestions, threads, threadBusyById])
  useEffect(() => {
    setCleanupSelected(previous => {
      const next = new Set([...previous].filter(id => cleanupSelectableIds.has(id)))
      return next.size === previous.size ? previous : next
    })
  }, [cleanupSelectableIds])

  const searchActive = Boolean(searchTerm)

  const toggleMonth = (monthKey: string) => {
    setExpandState((prev) => {
      const months = prev.months.includes(monthKey)
        ? prev.months.filter((k) => k !== monthKey)
        : [...prev.months, monthKey]
      const next = { ...prev, months }
      saveExpandState(next)
      return next
    })
  }

  const togglePinned = (key: "today" | "yesterday") => {
    setExpandState((prev) => {
      const next = { ...prev, [key]: !prev[key] }
      saveExpandState(next)
      return next
    })
  }

  const toggleDay = (dayKey: string) => {
    setExpandedDays((prev) => {
      const next = new Set(prev)
      if (next.has(dayKey)) next.delete(dayKey)
      else next.add(dayKey)
      return next
    })
  }

  const exitSelectMode = useCallback(() => {
    setSelectMode(false)
    setSelected(new Set())
  }, [])

  const handleNewThread = () => {
    createBlankThread(dispatch)
    setOpen(false)
    exitSelectMode()
  }

  const handleCleanupEmpty = () => {
    if (mutationRef.current) return
    const ids = threads.filter(t => t.message_count === 0 && t.id !== activeThreadId && !t.trashed_at && !threadBusyById[t.id]).map(t => t.id)
    setMenuOpen(false)
    if (!ids.length) { setMutationNotice("没有可清理的空白对话；可刷新列表后再次检查。"); return }
    setPendingDelete({ ids, hard: true, source: "empty" })
  }

  const handleEmptyTrash = () => {
    if (mutationRef.current || !trashView) return
    const ids = (filtered as Thread[])
      .filter((t) => t.trashed_at && !threadBusyById[t.id])
      .map((t) => t.id)
    if (!ids.length) {
      setMutationNotice("回收站没有可永久删除的对话（运行中的会跳过）。")
      return
    }
    setPendingDelete({ ids, hard: true, source: "batch" })
  }

  const handleGenerateTitle = () => {
    const targetThreadId = activeThreadId || threads[0]?.id
    if (!targetThreadId) {
      alert("暂无线程可生成标题")
      return
    }
    chrome.runtime.sendMessage({ type: "thread.generate_title", thread_id: targetThreadId })
    setMenuOpen(false)
  }

  const handleBatchAutoTitle = (ids?: string[]) => {
    const payload: Record<string, unknown> = {
      type: "thread.batch_auto_title",
      only_empty: true,
    }
    if (ids && ids.length > 0) payload.thread_ids = ids
    chrome.runtime.sendMessage(payload)
    setMenuOpen(false)
  }

  const beginExtractBatch = useCallback(
    (ids: string[], force: boolean, opts?: { countTowardQuota?: boolean }) => {
      const capped = ids.slice(0, EXTRACT_DIGEST_MAX)
      if (capped.length === 0) return
      // Serialize: refuse starting a second batch while one is in flight (A dual-review nit).
      if (extractBatchRef.current && extractBatchRef.current.remaining.size > 0) {
        // In-flight batch already shows N/M progress bar; ignore overlapping click.
        return
      }
      if (extractProgressClearTimerRef.current) {
        clearTimeout(extractProgressClearTimerRef.current)
        extractProgressClearTimerRef.current = null
      }
      const startMark = new Map<string, string>()
      for (const id of capped) {
        const t = threads.find((x) => x.id === id) as Thread | undefined
        const mark =
          (t?.digest?.extracted_at || "") +
          "|" +
          (t?.digest?.content_fingerprint || "") +
          "|" +
          (t?.digest?.tags || []).join(",")
        startMark.set(id, mark)
      }
      const batchId = ++extractBatchSeqRef.current
      extractBatchRef.current = {
        batchId,
        remaining: new Set(capped),
        total: capped.length,
        startMark,
        // Quota charged on extract_digest.completed ok[] only (not at send).
        countTowardQuota: opts?.countTowardQuota === true,
      }
      setExtractingIds(new Set(capped))
      setExtractProgress({ done: 0, total: capped.length })
      chrome.runtime.sendMessage({
        type: "thread.extract_digest",
        thread_ids: capped,
        force: force === true,
        batch_id: String(batchId),
      })
      // No fixed 60s full clear (S5/GAP-15) — progress from digest UPSERT / completed.
    },
    [threads],
  )

  // Wave B-2: when list opens and settings enable lazy digest, fill coverage once.
  useEffect(() => {
    if (!open) {
      lazyDigestRanRef.current = false
      return
    }
    if (lazyDigestRanRef.current || trashView) return
    if (config?.thread_digest_enabled !== true) return
    if (extractBatchRef.current) return
    const maxPerDay = config.thread_digest_max_per_day ?? 20
    const idleH = config.thread_digest_on_idle_hours ?? 24
    let quota = { day: digestQuotaDayKey(now), count: 0 }
    try {
      quota = parseDigestQuota(localStorage.getItem(LS_DIGEST_QUOTA), now)
    } catch {
      /* ignore */
    }
    const remain = remainingDigestQuota(quota, maxPerDay)
    if (remain <= 0) return
    const live = (threads as Thread[]).filter((t) => !t.trashed_at)
    const sel = selectLazyDigestCandidates(live, {
      now,
      onIdleHours: idleH,
      max: Math.min(EXTRACT_DIGEST_MAX, remain),
      busyIds: threadBusyById,
      excludeWorkers: true,
    })
    if (sel.ids.length === 0) return
    lazyDigestRanRef.current = true
    beginExtractBatch(sel.ids, sel.force, { countTowardQuota: true })
  }, [
    open,
    trashView,
    config?.thread_digest_enabled,
    config?.thread_digest_max_per_day,
    config?.thread_digest_on_idle_hours,
    threads,
    threadBusyById,
    now,
    beginExtractBatch,
  ])

  const handleExtractDigest = (ids: string[]) => {
    if (ids.length === 0) return
    const capped = ids.slice(0, EXTRACT_DIGEST_MAX)
    const force = batchNeedsForceExtract(filtered as Thread[], capped)
    beginExtractBatch(capped, force)
  }

  function requestExtractUntagged(event: React.MouseEvent<HTMLButtonElement>) {
    extractTrigger.current = event.currentTarget
    setMenuOpen(false)
    setConfirmExtract(true)
  }
  useEffect(() => {
    if (confirmExtract) historyRef.current?.querySelector<HTMLButtonElement>("[data-extract-cancel]")?.focus()
  }, [confirmExtract])

  /** A-1 menu / A-2 CTA: extract untagged (uses selection.force — S1). */
  const handleExtractUntagged = () => {
    if (untaggedExtract.ids.length === 0) return
    beginExtractBatch(untaggedExtract.ids, untaggedExtract.force)
    setMenuOpen(false)
  }

  const handleSelect = (threadId: string) => {
    if (selectMode) {
      if (threadBusyById[threadId]) return
      setSelected((prev) => {
        const next = new Set(prev)
        if (next.has(threadId)) next.delete(threadId)
        else next.add(threadId)
        return next
      })
      return
    }
    // Dual-review residual: do not activate soft-deleted threads into main chat
    if (trashView) return
    const thr = threads.find((t) => t.id === threadId)
    if (thr?.trashed_at) return
    const id = threadHistoryRequestId(threadId)
    dispatch({ type: "SET_ACTIVE_THREAD", threadId, historyRequestId: id })
    chrome.runtime.sendMessage({ type: "thread.select", threadId, id })
    setOpen(false)
    onSelectHistory?.()
  }

  const handleDeleteOne = (threadId: string, e: React.MouseEvent) => {
    e.stopPropagation()
    if (mutationRef.current) return
    if (threadBusyById[threadId]) {
      alert("该线程正在运行，无法删除")
      return
    }
    setPendingDelete({ ids: [threadId], hard: trashView, source: "row" })
  }

  const handleBatchDelete = () => {
    if (mutationRef.current) return
    const ids = [...selected].filter((id) => selectableIds.has(id))
    if (ids.length === 0) return
    setPendingDelete({ ids, hard: trashView, source: "batch" })
  }

  const runMutation = async (ids: string[], mode: "trash" | "hard" | "restore" | "empty", source: "row" | "batch" | "cleanup" | "empty") => {
    if (!ids.length || mutationRef.current) return
    const controller = new AbortController()
    mutationRef.current = controller
    setUndoTrash([])
    setMutating(true)
    setMutationNotice(`正在${mode === "restore" ? "恢复" : "处理"} ${ids.length} 个对话，请等待服务端确认…`)
    setPendingDelete(null)
    try {
      const result = await mutateThreads(ids, mode, controller.signal)
      if (controller.signal.aborted) return
      if (mode !== "restore" && result.ok.length) {
        dispatch({
          type: "REMOVE_THREADS",
          threadIds: result.ok,
          permanent: mode === "hard" || mode === "empty",
        })
      }
      if (mode === "restore") chrome.runtime.sendMessage({ type: "thread.list", include_trashed: true })
      if (mode === "trash") setUndoTrash(result.ok)
      const failedIds = new Set(result.failed.map(item => item.id))
      const uncertain = result.failed.some(item => item.reason.startsWith("unknown"))
      const failures = result.failed.slice(0, 3).map(item => {
        const title = displayThreadTitle(threads.find(t => t.id === item.id) || { id: item.id })
        const reason = item.reason === "thread_busy" ? "运行中"
          : item.reason === "not_trashed" ? "已不在回收站，未删除"
          : item.reason === "not_empty" ? "已有内容，已跳过"
          : item.reason === "not_sent_unsupported" ? "未发送，请更新桌面端后重试"
          : item.reason.startsWith("not_sent") ? "未发送"
          : item.reason.startsWith("unknown") ? "结果未确认" : item.reason
        return `${title}：${reason}`
      }).join("；")
      setMutationNotice(`${mode === "restore" ? "已恢复" : mode === "hard" || mode === "empty" ? "已永久删除" : "已移入回收站"} ${result.ok.length} 个对话。${result.failed.length ? `另有 ${result.failed.length} 个未完成确认。${failures}${uncertain ? "；部分操作可能已完成，请刷新列表核对后重试。" : ""}` : ""}`)
      if (source === "batch") {
        setSelected(failedIds)
        setSelectMode(failedIds.size > 0)
      }
      if (source === "cleanup") {
        setCleanupSuggestions(previous => previous.filter(s => !result.ok.includes(s.thread_id)))
        setCleanupSelected(failedIds)
      }
    } catch (error) {
      if (!controller.signal.aborted) setMutationNotice(`未收到完整结果，部分操作可能已完成；请刷新列表核对。${error instanceof Error ? error.message : ""}`)
    } finally {
      if (mutationRef.current === controller) mutationRef.current = null
      if (!controller.signal.aborted) setMutating(false)
    }
  }

  const executePendingDelete = () => {
    if (!pendingDelete || mutationRef.current) return
    const { hard, source } = pendingDelete
    const ids = pendingDelete.ids.filter(id => {
      const thread = threads.find(t => t.id === id)
      return thread && !threadBusyById[id] && (source === "empty" ? !thread.trashed_at && thread.message_count === 0 && id !== activeThreadId : !!thread.trashed_at === hard)
    })
    if (ids.length !== pendingDelete.ids.length) {
      setPendingDelete(null)
      setMutationNotice("部分对话状态已变化，请重新核对选择后操作。")
      return
    }
    void runMutation(ids, source === "empty" ? "empty" : hard ? "hard" : "trash", source)
  }

  const handleSelectAllVisible = () => {
    const ids = selectAllIds(selectableIds)
    setSelectMode(true)
    setSelected(ids)
    const months = timeline.months.map((m) => m.monthKey)
    const days = new Set<string>()
    for (const m of timeline.months) {
      for (const d of m.days) days.add(d.dayKey)
    }
    const nextExpand = { months, today: true, yesterday: true }
    setExpandState(nextExpand)
    saveExpandState(nextExpand)
    setExpandedDays(days)
  }

  const handleClearVisibleSelection = () => {
    setSelected(new Set())
  }

  const handleRestore = (ids: string[]) => {
    const targets = ids.filter(id => selectableIds.has(id) && threads.some(t => t.id === id && t.trashed_at))
    void runMutation(targets, "restore", "batch")
  }

  const openTrashView = () => {
    exitSelectMode()
    setQuery("")
    setProjectFilter(PROJECT_FILTER_ALL)
    setTrashView(true)
    setView("time")
    setMenuOpen(false)
  }

  const closeTrashView = () => {
    exitSelectMode()
    setMenuOpen(false)
    setTrashView(false)
    chrome.runtime.sendMessage({ type: "thread.list" })
  }

  const runCleanupScan = () => {
    const payload: Record<string, unknown> = {
      type: "thread.suggest_cleanup",
      include_workers: false,
      except_thread_id: activeThreadId || undefined,
    }
    if (cleanupDays > 0) {
      const to = new Date()
      const from = new Date(to.getTime() - cleanupDays * 86400_000)
      payload.to = from.toISOString()
    }
    chrome.runtime.sendMessage(payload)
    setMenuOpen(false)
  }

  const applyCleanupTrash = () => {
    if (mutationRef.current) return
    const ids = [...cleanupSelected].filter(id => cleanupSelectableIds.has(id))
    if (!ids.length) return
    setPendingDelete({ ids, hard: false, source: "cleanup" })
  }

  /** B-4: extract digests for cleanup-selected threads only (no delete). */
  const applyCleanupExtractOnly = () => {
    const ids = [...cleanupSelected].slice(0, EXTRACT_DIGEST_MAX)
    if (ids.length === 0) return
    const force = batchNeedsForceExtract(filtered as Thread[], ids)
    beginExtractBatch(ids, force)
  }

  const panelMaxHeight = 480

  useEffect(() => {
    if (!open) {
      setPanelBox(null)
      return
    }
    const place = () => {
      const r = document.querySelector(".cm-status-rail")?.getBoundingClientRect() || triggerRef.current?.getBoundingClientRect()
      const top = Math.round((r?.bottom ?? 48) + 6)
      const dock = document.querySelector<HTMLElement>(".cm-composer-dock")?.getBoundingClientRect()
      const bottom = dock?.height ? dock.top - 8 : window.innerHeight - 12
      setPanelBox({
        top,
        maxHeight: Math.max(0, Math.min(window.innerHeight - 12, bottom) - top),
      })
    }
    place()
    window.addEventListener("resize", place)
    const observer = new ResizeObserver(place)
    const dock = document.querySelector(".cm-composer-dock")
    const rail = document.querySelector(".cm-status-rail")
    if (dock) observer.observe(dock)
    if (rail) observer.observe(rail)
    return () => { window.removeEventListener("resize", place); observer.disconnect() }
  }, [open, selectMode, view])

  useEffect(() => {
    if (menuOpen && menuPos) historyMenuRef.current?.querySelector<HTMLButtonElement>("button:enabled")?.focus({ preventScroll: true })
  }, [menuOpen, !!menuPos])

  // Outside actions remain directly usable (not intercepted by a transparent backdrop).
  useEffect(() => {
    if (!open) return
    const outside = (event: MouseEvent) => {
      const target = event.target as Node
      if (!menuBtnRef.current?.contains(target) && !historyMenuRef.current?.contains(target)) setMenuOpen(false)
      if (!historyRef.current?.contains(target) && !triggerRef.current?.contains(target) && !historyMenuRef.current?.contains(target)) {
        setOpen(false); exitSelectMode()
      }
    }
    document.addEventListener("mousedown", outside)
    return () => document.removeEventListener("mousedown", outside)
  }, [open, exitSelectMode])

  // Nonmodal history popover: focus search, Escape dismisses and returns to trigger.
  // Its existing overflow menu uses a separate portal, so do not claim aria-modal.
  useEffect(() => {
    if (!open || !panelBox) return
    historyRef.current?.querySelector<HTMLInputElement>('input[type="search"]')?.focus()
  }, [open, !!panelBox])
  useEffect(() => {
    if (!open || !panelBox) return
    const key = (event: KeyboardEvent) => {
      if (event.key !== "Escape" || event.defaultPrevented) return
      if (!historyRef.current?.contains(event.target as Node) && event.target !== triggerRef.current && !historyMenuRef.current?.contains(event.target as Node)) return
      event.preventDefault()
      event.stopPropagation()
      if (menuOpenRef.current) { setMenuOpen(false); menuBtnRef.current?.focus(); return }
      if (confirmExtract) { closeExtractConfirmation(); return }
      setOpen(false); returnManagerFocus()
    }
    document.addEventListener("keydown", key)
    return () => document.removeEventListener("keydown", key)
  }, [open, !!panelBox, confirmExtract])

  const returnRowFocus = (threadId: string | undefined, selector: string) => {
    requestAnimationFrame(() => {
      const row = threadId ? historyRef.current?.querySelector(`[data-thread-id="${CSS.escape(threadId)}"]`) : null
      const target = row?.querySelector<HTMLElement>(selector) || row?.querySelector<HTMLElement>(".cm-thread-more") || historyRef.current?.querySelector<HTMLElement>('input[type="search"]')
      target?.focus()
    })
  }
  const closeMetadataEditor = (threadId = editingThread?.id) => {
    setEditingThread(null)
    returnRowFocus(threadId, 'button[title="编辑标签与分组"]')
  }
  const cancelDelete = () => {
    setPendingDelete(null)
    if (pendingDelete?.source === "row") returnRowFocus(pendingDelete.ids[0], "[data-thread-delete]:enabled")
  }

  const renderThreadRow = (t: Thread) => {
    const busy = !!threadBusyById[t.id]
    const isActive = t.id === activeThreadId
    const badge = roleBadge(t.agent_role)
    const parent = threadsById.get(t.parent_thread_id || "")
    const title =
      searchActive && isFleetWorkerThread(t)
        ? workerBelongTitle(t, parent)
        : displayThreadTitle(t)
    const kidCount = isFleetWorkerThread(t) ? 0 : kidCounts.get(t.id) || 0
    const accessibleName = threadAccessibleName(t)
    const rel = formatThreadListTime(t, now, aliasDupCount)
    const tags = threadTags(t)
    const extracting = extractingIds.has(t.id)
    const evidence = displayThreadEvidence(t)
    const chip = acpOutcomeChip(t)
    const actionsOpen = !selectMode && !trashView && actionsThreadId === t.id

    return (
      <div
        key={t.id}
        className={selectMode ? "cm-thread-row cm-thread-selecting" : "cm-thread-row"}
        data-thread-id={t.id}
        style={{
          ...styles.threadItem,
          gridTemplateColumns: selectMode ? "auto minmax(0, 1fr)" : "minmax(0, 1fr) auto",
          background: isActive ? tokens.navSelected : "transparent",
          opacity: selectMode && busy ? 0.45 : 1,
        }}
        aria-label={accessibleName}
        onKeyDown={event => {
          if (!actionsOpen || event.key !== "Escape") return
          event.preventDefault()
          event.stopPropagation()
          setActionsThreadId(null)
          event.currentTarget.querySelector<HTMLButtonElement>(".cm-thread-more")?.focus()
        }}
      >
        {selectMode && (
          <input
            type="checkbox"
            checked={selected.has(t.id)}
            disabled={busy}
            onChange={() => handleSelect(t.id)}
            onClick={(e) => e.stopPropagation()}
            title={busy ? "运行中，不可选" : undefined}
            style={styles.checkbox}
            aria-label={`选择 ${accessibleName}`}
          />
        )}
        <div className="cm-thread-row-content" style={{ minWidth: 0 }}>
          <div style={styles.threadAliasRow}>
            <button type="button" className="cm-thread-open" style={styles.threadAlias} disabled={trashView}
              title={title} aria-current={isActive ? "page" : undefined}
              aria-label={`${selectMode ? "选择" : trashView ? "已删除" : "打开"} ${accessibleName}`}
              onClick={e => { e.stopPropagation(); handleSelect(t.id) }}>{title}</button>
            {chip ? <span style={styles.badge}>{chip}</span> : null}
            <ThreadIdButton id={t.id} />
            {badge && !(searchActive && isFleetWorkerThread(t)) && (
              <span style={styles.badge}>{badge}</span>
            )}
            {kidCount > 0 ? (
              <button
                type="button"
                style={styles.badge}
                disabled={trashView || selectMode}
                title={
                  trashView
                    ? "回收站内不可打开子任务列表"
                    : selectMode
                      ? "批量选择时请用左侧勾选"
                      : "打开本任务的子任务列表"
                }
                aria-label={`${kidCount} 个子任务`}
                onClick={(e) => {
                  e.stopPropagation()
                  if (trashView || selectMode) return
                  const id = threadHistoryRequestId(t.id)
                  dispatch({ type: "SET_ACTIVE_THREAD", threadId: t.id, historyRequestId: id })
                  chrome.runtime.sendMessage({ type: "thread.select", threadId: t.id, id })
                  dispatch({ type: "SET_FLEET_LIST_OPEN", open: true })
                }}
              >
                {kidCount} 子任务
              </button>
            ) : null}
            {extracting && <span style={styles.badgeMuted}>抽取中</span>}
            {showDigestStaleBadge(t, view, now) && (
              <span style={styles.badgeMuted} title="要点可能过期">
                过期
              </span>
            )}
            {rel && <span style={styles.relTime}>{rel}</span>}
          </div>
          {evidence && (
            <div style={styles.tldr} title={evidence}>
              {evidence}
            </div>
          )}
          {tags.length > 0 && (
            <div style={styles.tagRow}>
              {tags.slice(0, 4).map((tag) => (
                <button
                  key={tag}
                  type="button"
                  style={styles.tagPill}
                  onClick={(e) => {
                    e.stopPropagation()
                    setView("tags")
                    setActiveTag(tag)
                  }}
                >
                  #{tag} <span className="cm-thread-tag-origin">{(t.user_tags || []).some(value => value.toLowerCase() === tag) ? "人工" : "AI"}</span>
                </button>
              ))}
            </div>
          )}
          {t.topic_folder ? (
            <div style={styles.relTime} title="话题夹">
              分组 · {t.topic_folder}
            </div>
          ) : null}
        </div>
        {!selectMode && trashView && (
          <div style={{ display: "grid", gap: 4 }}>
            <button type="button" style={styles.selectBtn} disabled={mutating || busy}
              aria-label={`恢复 ${accessibleName}`}
              onClick={() => void runMutation([t.id], "restore", "row")}>恢复</button>
            <button type="button" style={{ ...styles.selectBtn, color: tokens.danger }}
              data-thread-delete disabled={mutating || busy} aria-label={`永久删除 ${accessibleName}`}
              onClick={event => handleDeleteOne(t.id, event)}>永久删除</button>
          </div>
        )}
        {!selectMode && !trashView && (
          <button type="button" className="cm-icon-button cm-thread-more"
            title="更多操作" aria-label={`${accessibleName} 的更多操作`}
            aria-expanded={actionsOpen} aria-controls={actionsOpen ? rowActionsId : undefined}
            style={actionsOpen ? styles.moreActive : styles.more}
            onClick={() => setActionsThreadId(actionsOpen ? null : t.id)}>
            <IconMore size={19} />
          </button>
        )}
        {actionsOpen && (
          <div className="cm-thread-row-actions" role="group" id={rowActionsId}
            aria-label={`${accessibleName} 的对话操作`} style={styles.rowActions}>
            <button
              type="button"
              className="cm-icon-button"
              aria-pressed={relatedSeedId === t.id}
              style={styles.iconBtn}
              onClick={(e) => {
                e.stopPropagation()
                setRelatedSeedId((prev) => (prev === t.id ? null : t.id))
              }}
              title="列表内相关"
            >
              相关
            </button>
            <button
              type="button"
              className="cm-icon-button"
              style={styles.iconBtn}
              onClick={(e) => {
                e.stopPropagation()
                handleExtractDigest([t.id])
              }}
              title="提取要点 / 标签"
            >
              AI 标签
            </button>
            <button
              type="button"
              className="cm-icon-button"
              style={styles.iconBtn}
              onClick={(e) => {
                e.stopPropagation()
                setOpen(false)
                chrome.runtime.sendMessage({ type: "thread.distill_preview", thread_id: t.id })
              }}
              title="提炼为知识（需确认）"
            >
              知识
            </button>
            <button
              type="button"
              className="cm-icon-button"
              style={styles.iconBtn}
              onClick={(e) => {
                e.stopPropagation()
                setEditingThread(t)
                setMetadataNotice("")
              }}
              title="编辑标签与分组"
            >
              分类
            </button>
            <button
              type="button"
              className="cm-icon-button"
              style={styles.iconBtn}
              onClick={(e) => {
                e.stopPropagation()
                dispatch({ type: "SET_SUMMARIZING_THREAD", threadId: t.id })
                exportObsidian(dispatch, {
                  type: "thread.export_obsidian",
                  thread_id: t.id,
                  scope: "summary",
                  // Wave D/E: honor Settings exportIncludeReasoning (P0-2)
                  include_reasoning: state.exportIncludeReasoning === true,
                })
              }}
              disabled={state.summarizingThreadId === t.id}
              title="导出此线程摘要为 Markdown"
            >
              {state.summarizingThreadId === t.id ? "导出中" : "导出"}
            </button>
            <button
              type="button"
              className="cm-icon-button"
              data-thread-delete
              style={{ ...styles.iconBtn, color: tokens.danger }}
              onClick={(e) => handleDeleteOne(t.id, e)}
              disabled={mutating || busy}
              title="删除线程"
              aria-label={`删除 ${accessibleName}`}
            >
              删除
            </button>
          </div>
        )}
      </div>
    )
  }

  const renderGroupCheckbox = (ids: string[], label: string) => {
    if (!selectMode) return null
    const eligible = ids.filter((id) => selectableIds.has(id))
    const st = selectionState(eligible, selected)
    return (
      <input
        type="checkbox"
        checked={st === "all" && eligible.length > 0}
        ref={(el) => {
          if (el) el.indeterminate = st === "some"
        }}
        disabled={eligible.length === 0}
        onChange={() => {
          setSelected((prev) => toggleGroupSelection(ids, prev, selectableIds))
        }}
        onClick={(e) => e.stopPropagation()}
        aria-label={`选择 ${label}`}
        style={styles.checkbox}
      />
    )
  }

  const renderMonth = (month: MonthGroup) => {
    const openMonth = isMonthGroupOpen(month.monthKey, expandState, {
      searchActive,
      hasMatches: searchActive && month.count > 0,
    })
    const ids = threadIdsInMonth(month)
    return (
      <div key={month.monthKey}>
        <div style={styles.groupHeader}>
          {renderGroupCheckbox(ids, month.label)}
          <button type="button" className="cm-history-group" aria-expanded={openMonth} onClick={() => toggleMonth(month.monthKey)}><span aria-hidden="true" style={styles.groupChevron}>{openMonth ? "▼" : "▶"}</span> {month.label} · {month.count}</button>
        </div>
        {openMonth && month.days.map((day) => renderDay(day))}
      </div>
    )
  }

  const renderDay = (day: DayGroup) => {
    // Search: force-open days that still have matches (parity with month groups).
    const openDay =
      expandedDays.has(day.dayKey) || (searchActive && day.threads.length > 0)
    const ids = threadIdsInDay(day)
    return (
      <div key={day.dayKey}>
        <div
          style={{ ...styles.groupHeader, paddingLeft: 20 }}
        >
          {renderGroupCheckbox(ids, day.label)}
          <button type="button" className="cm-history-group" aria-expanded={openDay} onClick={() => toggleDay(day.dayKey)}><span aria-hidden="true" style={styles.groupChevron}>{openDay ? "▼" : "▶"}</span> {day.label} · {day.threads.length}</button>
        </div>
        {openDay && day.threads.map((t) => renderThreadRow(t as Thread))}
      </div>
    )
  }

  const renderTimeline = () => {
    const todayOpen = isPinnedGroupOpen("today", expandState, {
      searchActive,
      hasMatches: searchActive && timeline.today.length > 0,
    })
    const yesterdayOpen = isPinnedGroupOpen("yesterday", expandState, {
      searchActive,
      hasMatches: searchActive && timeline.yesterday.length > 0,
    })
    return (
      <>
        {timeline.today.length > 0 && (
          <div>
            <div style={styles.groupHeader}>
              {renderGroupCheckbox(
                timeline.today.map((t) => t.id),
                "今天",
              )}
              <button type="button" className="cm-history-group" aria-expanded={todayOpen} onClick={() => togglePinned("today")}><span aria-hidden="true" style={styles.groupChevron}>{todayOpen ? "▼" : "▶"}</span> 今天 · {timeline.today.length}</button>
            </div>
            {todayOpen && timeline.today.map((t) => renderThreadRow(t as Thread))}
          </div>
        )}

        {timeline.yesterday.length > 0 && (
          <div>
            <div style={styles.groupHeader}>
              {renderGroupCheckbox(
                timeline.yesterday.map((t) => t.id),
                "昨天",
              )}
              <button type="button" className="cm-history-group" aria-expanded={yesterdayOpen} onClick={() => togglePinned("yesterday")}><span aria-hidden="true" style={styles.groupChevron}>{yesterdayOpen ? "▼" : "▶"}</span> 昨天 · {timeline.yesterday.length}</button>
            </div>
            {yesterdayOpen && timeline.yesterday.map((t) => renderThreadRow(t as Thread))}
          </div>
        )}

        {timeline.months.map(renderMonth)}

        {filtered.length === 0 && (
          <div style={{ color: tokens.textSecondary, fontSize: 12, padding: 12, textAlign: "center" }}>
            {threads.length === 0 ? "暂无线程，可从导航创建新对话" : "无匹配线程"}
          </div>
        )}
      </>
    )
  }

  const renderTagsView = () => {
    const untagged = tagIndex.get("__untagged__") || []
    const listForTag =
      activeTag === null
        ? filtered
        : activeTag === "__untagged__"
          ? untagged
          : tagIndex.get(activeTag) || []
    const extractDisabled = untaggedExtract.ids.length === 0
    const extractLabel = `为未标注提取要点（最多${EXTRACT_DIGEST_MAX}）`
    // Primary CTA only when extractable targets exist (no dead disabled empty-library CTA).
    const showPrimaryCta = untaggedExtract.ids.length > 0

    return (
      <div>
        {/* A-5: count-fold only; 更多/收起 OUTSIDE pills so they are never clipped (Pi blocking). */}
        <div style={styles.tagCloudSection}>
          <div style={styles.tagCloud}>
            {tagKeys.length === 0 && untagged.length === 0 && (
              <div style={{ color: tokens.textSecondary, fontSize: 12, padding: 8 }}>
                暂无标签。使用下方按钮为会话提取要点与标签。
              </div>
            )}
            {tagCloudCollapsed.visible.map((tag) => {
              const n = tagIndex.get(tag)?.length || 0
              const active = activeTag === tag
              return (
                <button
                  key={tag}
                  type="button"
                  style={active ? styles.tagPillActive : styles.tagPill}
                  onClick={() => setActiveTag(active ? null : tag)}
                >
                  #{tag} {n}
                </button>
              )
            })}
            {untagged.length > 0 && (
              <button
                type="button"
                style={
                  activeTag === "__untagged__" ? styles.tagPillActive : styles.tagPill
                }
                onClick={() =>
                  setActiveTag(activeTag === "__untagged__" ? null : "__untagged__")
                }
              >
                #未标注 {untagged.length}
              </button>
            )}
          </div>
          {tagCloudCollapsed.hiddenCount > 0 && !tagCloudExpanded && (
            <div style={styles.tagCloudFoldRow}>
              <button
                type="button"
                style={styles.tagPill}
                onClick={() => setTagCloudExpanded(true)}
                title={`还有 ${tagCloudCollapsed.hiddenCount} 个标签`}
              >
                更多 · {tagCloudCollapsed.hiddenCount}
              </button>
            </div>
          )}
          {tagCloudExpanded && tagKeys.length > TAG_CLOUD_MAX_VISIBLE && (
            <div style={styles.tagCloudFoldRow}>
              <button
                type="button"
                style={styles.tagPill}
                onClick={() => setTagCloudExpanded(false)}
              >
                收起
              </button>
            </div>
          )}
        </div>

        {showPrimaryCta && untaggedExtract.ids.length > 0 && (
          <div style={styles.untaggedCtaRow}>
            <button
              type="button"
              style={{
                ...styles.primaryCta,
                opacity: extractDisabled ? 0.45 : 1,
                cursor: extractDisabled ? "not-allowed" : "pointer",
              }}
              disabled={extractDisabled}
              onClick={requestExtractUntagged}
              title={
                extractDisabled
                  ? "没有可提取的未标注会话（已跳过运行中与 worker）"
                  : `将提取最多 ${untaggedExtract.ids.length} 个未标注会话`
              }
            >
              🏷 {extractLabel}
            </button>
            {!extractDisabled && (
              <span style={styles.ctaHint}>
                本批 {untaggedExtract.ids.length} 个
                {untagged.length > untaggedExtract.ids.length
                  ? `（共 ${untagged.length} 未标注）`
                  : ""}
              </span>
            )}
          </div>
        )}

        {listForTag && (
          <div>
            <div style={styles.groupHeader}>
              {renderGroupCheckbox(listForTag.map((t) => t.id), activeTag === null ? "全部对话" : activeTag === "__untagged__" ? "未标注" : `#${activeTag}`)}
              <span style={styles.groupLabel}>
                {activeTag === null ? "全部对话" : activeTag === "__untagged__" ? "未标注" : `#${activeTag}`} ·{" "}
                {listForTag.length}
              </span>
            </div>
            {listForTag.map((t) => renderThreadRow(t as Thread))}
          </div>
        )}
        {!listForTag && tagKeys.length > 0 && (
          <div style={{ color: tokens.textMuted, fontSize: 12, padding: 10 }}>
            选择上方标签查看会话
          </div>
        )}
      </div>
    )
  }

  const renderTopicsView = (ai = false) => {
    const groups = new Map<string, Thread[]>()
    for (const t of remaining) {
      const key = ai ? aiThreadGroup(t) || "待 AI 整理" : t.topic_folder || "未分组"
      const arr = groups.get(key) || []
      arr.push(t)
      groups.set(key, arr)
    }
    const keys = [...groups.keys()].sort((a, b) => {
      const ungrouped = ai ? "待 AI 整理" : "未分组"
      if (a === ungrouped) return 1
      if (b === ungrouped) return -1
      return a.localeCompare(b, "zh")
    })
    return (
      <>
        {keys.map((key) => (
          <div key={key}>
            <div style={styles.groupHeader}>
              {renderGroupCheckbox(groups.get(key)!.map((t) => t.id), key)}
              <span style={styles.groupLabel}>
                {key} · {groups.get(key)!.length}
              </span>
            </div>
            {groups.get(key)!.map((t) => renderThreadRow(t))}
          </div>
        ))}
        {keys.length === 1 && keys[0] === "未分组" && filtered.length > 0 && (
          <div style={{ color: tokens.textMuted, fontSize: 11, padding: "8px 12px" }}>
            在对话右侧的「更多操作」中选择「分类」，即可编辑标签和分组。
          </div>
        )}
        {filtered.length === 0 && (
          <div style={{ color: tokens.textSecondary, fontSize: 12, padding: 12, textAlign: "center" }}>
            无匹配线程
          </div>
        )}
      </>
    )
  }

  return (
    <div style={{ position: "relative" }}>
      <button
        ref={triggerRef}
        type="button"
        className="cm-thread-manager-trigger"
        style={{
          ...styles.hamburger,
          ...(open ? { color: tokens.text } : null),
        }}
        disabled={state.pendingSecurityConfirmations.length > 0}
        onClick={event => {
          managerReturnFocus.current = event.currentTarget
          setOpen(!open)
        }}
        title="历史对话、会话管理与 AI 提取标签"
        aria-label="对话管理（历史对话）"
        aria-expanded={open}
      >
        <IconHistory size={17} /><span>对话管理</span>
      </button>

      {open && !state.pendingSecurityConfirmations.length &&
        panelBox &&
        typeof document !== "undefined" &&
        createPortal(
        <>
          <div
            ref={historyRef} className="cm-history-panel" role="dialog" aria-label="对话管理" aria-modal="false"
            style={{
              ...styles.panel,
              position: "fixed",
              top: panelBox.top,
              left: 8,
              right: 8,
              width: "auto",
              maxHeight: Math.min(panelMaxHeight, panelBox.maxHeight),
              zIndex: 10050,
            }}
          >
            <div className="cm-thread-management-title" style={{ display: "flex", alignItems: "center", gap: 6, flexWrap: "wrap", padding: "8px 12px" }}>
              <strong style={{ flex: 1, fontSize: 15 }}>对话管理</strong>
              <div style={{ display: "flex", gap: 6, flexShrink: 0, alignItems: "center" }}>
                <button
                  type="button"
                  style={selectMode ? styles.selectBtnActive : styles.selectBtn}
                  onClick={() => {
                    if (selectMode) exitSelectMode()
                    else {
                      setSelectMode(true)
                      setSelected(new Set())
                    }
                  }}
                  title="多选"
                >
                  {selectMode ? "取消选择" : "选择"}
                </button>
                {selectMode && <button
                  type="button"
                  style={styles.selectBtn}
                  disabled={selectableIds.size === 0}
                  onClick={() =>
                    allSelectableSelected(selected, selectableIds)
                      ? handleClearVisibleSelection()
                      : handleSelectAllVisible()
                  }
                  title="全选当前列表中可删除的会话"
                >
                  {allSelectableSelected(selected, selectableIds) ? "取消全选" : "全选"}
                </button>}
                {!selectMode && !trashView && <button style={styles.newBtn} onClick={handleNewThread} title="新建对话">
                  + 新建
                </button>}
                <div style={{ position: "relative" }}>
                  <button
                    ref={menuBtnRef}
                    type="button"
                    style={styles.menuBtn}
                    onClick={() => setMenuOpen((v) => !v)}
                    title="整理对话与回收站" aria-label="整理对话与回收站"
                    aria-haspopup="menu"
                    aria-expanded={menuOpen}
                  >
                    ⋯
                  </button>
                  {menuOpen &&
                    menuPos &&
                    typeof document !== "undefined" &&
                    createPortal(
                      <div
                        style={{
                          ...styles.menuPortal,
                          top: menuPos.top,
                          right: menuPos.right,
                          // This portal is mounted on body. The history view hides
                          // the composer, so its bounding rect can have zero height.
                          maxHeight: Math.max(0, window.innerHeight - menuPos.top - 8),
                          boxSizing: "border-box",
                          overflowY: "auto",
                        }}
                        ref={historyMenuRef} role="menu" className="cm-history-menu" aria-label="整理对话与回收站"
                        onKeyDown={event => {
                          if (!["ArrowUp", "ArrowDown", "Home", "End"].includes(event.key)) return
                          event.preventDefault()
                          const items = Array.from(event.currentTarget.querySelectorAll<HTMLButtonElement>("button:enabled"))
                          const index = items.indexOf(document.activeElement as HTMLButtonElement)
                          const step = event.key === "ArrowUp" ? -1 : 1
                          const next = event.key === "Home" ? 0 : event.key === "End" ? items.length - 1 : (index + step + items.length) % items.length
                          items[next]?.focus()
                        }}
                        onBlur={event => {
                          if (event.relatedTarget && !event.currentTarget.contains(event.relatedTarget as Node) && event.relatedTarget !== menuBtnRef.current) setMenuOpen(false)
                        }}
                      >
                        <button
                          type="button" role="menuitem"
                          style={styles.menuItem}
                          onClick={handleGenerateTitle}
                        >
                          AI 生成标题
                        </button>
                        <button
                          type="button" role="menuitem"
                          style={styles.menuItem}
                          onClick={() => handleBatchAutoTitle()}
                        >
                          用首条消息为未命名对话起名
                        </button>
                        <button
                          type="button" role="menuitem"
                          style={styles.menuItem}
                          onClick={handleCleanupEmpty}
                        >
                          清理空白对话
                        </button>
                        <button
                          type="button" role="menuitem"
                          style={styles.menuItem}
                          onClick={() => {
                            setCleanupOpen(true)
                            setMenuOpen(false)
                            runCleanupScan()
                          }}
                        >
                          整理助手
                        </button>
                        <button
                          type="button" role="menuitem"
                          style={{
                            ...styles.menuItem,
                            opacity: untaggedExtract.ids.length === 0 ? 0.45 : 1,
                            cursor:
                              untaggedExtract.ids.length === 0
                                ? "not-allowed"
                                : "pointer",
                          }}
                          disabled={untaggedExtract.ids.length === 0 || !!extractProgress}
                          onClick={requestExtractUntagged}
                          title={
                            untaggedExtract.ids.length === 0
                              ? "没有可提取的未标注会话"
                              : `为最多 ${untaggedExtract.ids.length} 个未标注会话提取要点`
                          }
                        >
                          AI 提取标签与要点
                        </button>
                        <button
                          type="button" role="menuitem"
                          style={styles.menuItem}
                          onClick={openThreadGraph}
                          title="在新标签页打开会话关系图"
                        >
                          会话关系图
                        </button>
                        <button
                          type="button" role="menuitem"
                          style={styles.menuItem}
                          onClick={() =>
                            trashView ? closeTrashView() : openTrashView()
                          }
                        >
                          {trashView ? "返回对话" : "回收站"}
                        </button>
                      </div>,
                      document.body,
                    )}
                </div>
              </div>
              <button type="button" className="cm-icon-button" aria-label="关闭历史对话" onClick={() => { setOpen(false); returnManagerFocus() }}>×</button>
            </div>
            {confirmExtract && <div role="alertdialog" aria-label="确认提取标签" style={styles.pendingDelete}>
              <p>最多处理 20 条还没有要点的对话，写入要点和标签，保留手动分组和原有对话。</p>
              <button type="button" data-extract-cancel onClick={closeExtractConfirmation}>取消</button>
              <button type="button" onClick={() => { closeExtractConfirmation(); handleExtractUntagged() }}>开始提取</button>
            </div>}
            {pendingDelete && (
              <div
                role="alertdialog"
                aria-label="确认删除会话"
                aria-describedby="cm-delete-description"
                onKeyDown={event => {
                  if (pendingDelete.source !== "row" || event.key !== "Escape") return
                  event.preventDefault()
                  event.stopPropagation()
                  cancelDelete()
                }}
                style={styles.pendingDelete}
              >
                <div id="cm-delete-description"><p style={{ margin: 0, fontSize: 12, lineHeight: 1.5 }}>
                  {pendingDelete.source === "empty" ? `永久清理 ${pendingDelete.ids.length} 个空白对话？不可恢复，服务端会再次检查是否仍为空白。` : pendingDelete.hard
                    ? `永久删除 ${pendingDelete.ids.length} 个会话、草稿和关联子任务？删除后无法恢复。`
                    : `将 ${pendingDelete.ids.length} 个会话移入回收站？可在回收站恢复。`}
                  {pendingDelete.source === "cleanup" &&
                  cleanupSuggestions.some(
                    (s) => pendingDelete.ids.includes(s.thread_id) && s.reason === "acp_husk",
                  )
                    ? " 含编程接力记录，请再核对。"
                    : ""}
                </p>
                <ul className="cm-delete-preview">{pendingDelete.ids.slice(0, 5).map(id => <li key={id}>{displayThreadTitle(threads.find(t => t.id === id) || { id })} <span>#{id}</span></li>)}</ul>
                {pendingDelete.ids.length > 5 && <p className="cm-thread-management-help">另有 {pendingDelete.ids.length - 5} 个已选对话</p>}
                </div>
                <div style={{ display: "flex", gap: 6, flexShrink: 0 }}>
                  <button type="button" style={styles.dangerBtn} disabled={mutating} onClick={executePendingDelete}>
                    {pendingDelete.hard ? "永久删除" : "移入回收站"}
                  </button>
                  <button type="button" data-delete-cancel style={styles.selectBtn} onClick={cancelDelete}>
                    取消
                  </button>
                </div>
              </div>
            )}
            {mutationNotice && <div className="cm-thread-mutation-notice" role="status" aria-live="polite">
              <span>{mutationNotice}</span>
              {!mutating && <div style={{ display: "flex", gap: 6 }}>
                {undoTrash.length > 0 && <button type="button" onClick={() => void runMutation(undoTrash, "restore", "row")}>撤销删除</button>}
                <button type="button" onClick={() => chrome.runtime.sendMessage({ type: "thread.list", include_trashed: trashView })}>刷新列表</button>
              </div>}
            </div>}
            <div className="cm-thread-management-header" style={styles.panelHeader}>
              <div className="cm-thread-management-views" style={styles.viewToggle}>
                <button
                  type="button"
                  aria-pressed={view === "time"}
                  style={view === "time" ? styles.viewBtnActive : styles.viewBtn}
                  onClick={() => setView("time")}
                >
                  时间
                </button>
                <button
                  type="button"
                  aria-pressed={view === "tags"}
                  style={view === "tags" ? styles.viewBtnActive : styles.viewBtn}
                  onClick={() => setView("tags")}
                >
                  标签
                </button>
                <button
                  type="button"
                  aria-pressed={view === "topics"}
                  style={view === "topics" ? styles.viewBtnActive : styles.viewBtn}
                  onClick={() => setView("topics")}
                >
                  手动分组
                </button>
                <button type="button" aria-pressed={view === "ai"} style={view === "ai" ? styles.viewBtnActive : styles.viewBtn} onClick={() => setView("ai")}>AI 分组</button>
              </div>

            </div>

            {trashView && <div className="cm-thread-management-actions" aria-label="回收站操作">
                <button
                  type="button"
                  onClick={handleEmptyTrash}
                  disabled={filtered.length === 0 || mutating}
                  title="永久删除回收站中当前列出的对话"
                >
                  清空回收站
                </button>
            </div>}
            {cleanupOpen && (
                <div className="cm-thread-cleanup" style={styles.cleanupPanel} role="region" aria-label="整理建议">
                <div style={{ fontWeight: 600, fontSize: 12, marginBottom: 8 }}>整理助手（规则）</div>
                <div style={{ display: "flex", gap: 6, alignItems: "center", marginBottom: 8, flexWrap: "wrap" }}>
                  <span style={{ fontSize: 11, color: tokens.textSecondary }}>扫描</span>
                  <select
                    value={cleanupDays}
                    onChange={(e) => setCleanupDays(Number(e.target.value))}
                    style={{ fontSize: 11, padding: "2px 4px" }}
                  >
                    <option value={0}>全部（含近期）</option>
                    <option value={30}>30 天前以前</option>
                    <option value={90}>90 天前以前</option>
                  </select>
                  <button type="button" style={styles.selectBtn} onClick={runCleanupScan}>
                    扫描
                  </button>
                  <button
                    type="button"
                    style={styles.selectBtn}
                    onClick={() => {
                      setCleanupOpen(false)
                      setCleanupSuggestions([])
                    }}
                  >
                    关闭
                  </button>
                </div>
                <div
                  style={{
                    fontSize: 10,
                    color: tokens.textMuted,
                    marginBottom: 6,
                  }}
                >
                  索引健康：未标注 {lintStats.untagged} · 过期 {lintStats.stale} · 孤立{" "}
                  {lintStats.isolated}
                </div>
                {cleanupSuggestions.length === 0 ? (
                  <div style={{ fontSize: 11, color: tokens.textMuted }}>
                    空会话 / 无用户消息 / 极短孤消息 / 过久且少 / 同名薄会话（不含簇主）
                  </div>
                ) : (
                  <>
                    <div style={{ maxHeight: 160, overflowY: "auto" }}>
                      {cleanupSuggestions.map((s) => {
                        const thr = threads.find((t) => t.id === s.thread_id)
                        const title = thr
                          ? displayThreadTitle(thr as Thread)
                          : s.thread_id
                        return (
                          <label
                            key={`${s.thread_id}-${s.reason}`}
                            style={{
                              display: "flex",
                              gap: 6,
                              alignItems: "flex-start",
                              fontSize: 11,
                              padding: "4px 0",
                              borderBottom: `1px solid ${tokens.border}`,
                            }}
                          >
                            <input
                              type="checkbox"
                              checked={cleanupSelected.has(s.thread_id)}
                              disabled={!cleanupSelectableIds.has(s.thread_id) || mutating}
                              onChange={() => {
                                setCleanupSelected((prev) => {
                                  const next = new Set(prev)
                                  if (next.has(s.thread_id)) next.delete(s.thread_id)
                                  else next.add(s.thread_id)
                                  return next
                                })
                              }}
                            />
                            <span>
                              <strong>{title}</strong>
                              <span style={{ color: tokens.textMuted }}>
                                {" "}
                                · {s.reason} · {s.detail}
                              </span>
                            </span>
                          </label>
                        )
                      })}
                    </div>
                    <div
                      style={{
                        display: "flex",
                        gap: 6,
                        marginTop: 8,
                        flexWrap: "wrap",
                      }}
                    >
                      <button
                        type="button"
                        style={styles.selectBtn}
                        disabled={cleanupSelected.size === 0}
                        onClick={applyCleanupExtractOnly}
                        title="仅提取要点/标签，不删除"
                      >
                        仅提取要点（{Math.min(cleanupSelected.size, EXTRACT_DIGEST_MAX)}）
                      </button>
                      <button
                        type="button"
                        style={styles.selectBtn}
                        onClick={() => {
                          setCleanupSelected(new Set(cleanupSelectableIds))
                        }}
                      >
                        全选建议
                      </button>
                      <button
                        type="button"
                        style={styles.selectBtn}
                        onClick={() => setCleanupSelected(new Set())}
                      >
                        清空建议选择
                      </button>
                      <button
                        type="button"
                        style={styles.dangerBtn}
                        disabled={cleanupSelected.size === 0 || mutating}
                        onClick={applyCleanupTrash}
                      >
                        移入回收站（{cleanupSelected.size}）
                      </button>
                    </div>
                  </>
                )}
              </div>
            )}
            {view === "ai" && <p className="cm-thread-management-help">按 AI 提取的首个主题标签自动分组；重新提取可能调整 AI 分组，不改变手动分组。打开上方的「⋯」菜单，可为最多 20 个未标注对话提取标签。</p>}
            {view === "tags" && <p className="cm-thread-management-help">这里汇总人工和 AI 标签。打开对话的「更多操作」，选择「分类」管理人工标签。</p>}
            {metadataNotice && <p className="cm-thread-management-help" role="status">{metadataNotice}</p>}
            {editingThread && <ThreadMetadataEditor key={editingThread.id} thread={editingThread} folders={[...new Set(threads.map(t => t.topic_folder).filter((name): name is string => !!name))]} onClose={() => closeMetadataEditor()} onSaved={thread => { dispatch({ type: "UPSERT_THREAD", thread }); closeMetadataEditor(thread.id); setMetadataNotice("分类已保存") }} />}
            {extractProgress && extractProgress.total > 0 && (
              <div style={styles.progressBar} role="status" aria-live="polite">
                提取要点 {extractProgress.done}/{extractProgress.total}
                {extractProgress.done >= extractProgress.total ? " · 完成" : "…"}
              </div>
            )}

            {relatedSeedId && (
              <div style={styles.relatedPanel}>
                <div
                  style={{
                    display: "flex",
                    justifyContent: "space-between",
                    alignItems: "center",
                    marginBottom: 4,
                  }}
                >
                  <span style={{ fontSize: 11, fontWeight: 600, color: tokens.textSecondary }}>
                    相关 · {displayThreadTitle(
                      (threads.find((x) => x.id === relatedSeedId) as Thread) || {
                        id: relatedSeedId,
                      },
                    )}
                  </span>
                  <button
                    type="button"
                    style={styles.selectBtn}
                    onClick={() => setRelatedSeedId(null)}
                  >
                    关闭
                  </button>
                </div>
                {relatedHits.length === 0 ? (
                  <div style={{ fontSize: 11, color: tokens.textSecondary }}>
                    暂无相关会话（需更多标签/要点）
                  </div>
                ) : (
                  relatedHits.map((h) => {
                    const thr = threads.find((x) => x.id === h.thread_id) as Thread | undefined
                    const title = thr ? displayThreadTitle(thr) : h.thread_id
                    return (
                      <button
                        key={h.thread_id}
                        type="button"
                        style={styles.relatedItem}
                        onClick={() => handleSelect(h.thread_id)}
                        title={
                          h.shared_tags.length
                            ? `共标签: ${h.shared_tags.join(", ")}`
                            : `score ${h.score.toFixed(2)}`
                        }
                      >
                        {title}
                        {h.shared_tags.length > 0 && (
                          <span style={{ color: tokens.textMuted, marginLeft: 4 }}>
                            #{h.shared_tags.slice(0, 2).join(" #")}
                          </span>
                        )}
                      </button>
                    )
                  })
                )}
              </div>
            )}

            {trashView && (
              <div
                style={{
                  padding: "6px 10px",
                  background: tokens.warningSoft,
                  color: tokens.warning,
                  fontSize: 11,
                  display: "flex",
                  justifyContent: "space-between",
                  alignItems: "center",
                }}
              >
                <span>回收站 · {filtered.length}</span>
                <button type="button" style={styles.selectBtn} onClick={closeTrashView}>
                  返回
                </button>
              </div>
            )}

            <div style={styles.searchRow}>
              <div className="cm-nav-project-filter" role="group" aria-label="对话的项目筛选">
                <button type="button" aria-pressed={projectFilter === PROJECT_FILTER_ALL} onClick={() => setProjectFilter(PROJECT_FILTER_ALL)}>{projectCopy.filterAll}</button>
                <button type="button" aria-pressed={projectFilter === PROJECT_FILTER_OUTSIDE} onClick={() => setProjectFilter(PROJECT_FILTER_OUTSIDE)}>{projectCopy.outside}</button>
              </div>
              {projectFilter === PROJECT_FILTER_OUTSIDE && <p role="status">{projectCopy.outsideOnly}</p>}
              <div style={styles.searchField}>
                <IconSearch size={16} style={{ position: "absolute", left: 10, color: tokens.textMuted, pointerEvents: "none" }} />
                <input
                  type="search"
                  value={query}
                  onChange={(e) => setQuery(e.target.value)}
                  placeholder="搜索标题、#ID、消息、要点或标签"
                  style={styles.searchInput}
                  aria-label="搜索线程"
                />
              </div>
            </div>

            <div className="cm-thread-management-list" style={styles.list}>
              {/* Tags already preserve input order and may restrict the visible set. */}
              {view !== "tags" && idMatches.length > 0 && (
                <div>
                  <div style={styles.groupHeader}>
                    {renderGroupCheckbox(idMatches.map(t => t.id), "ID 匹配")}
                    <span style={styles.groupLabel}>ID 匹配 · {idMatches.length}</span>
                  </div>
                  {idMatches.map(renderThreadRow)}
                </div>
              )}
              {view === "time" ? renderTimeline() : view === "tags" ? renderTagsView() : renderTopicsView(view === "ai")}
            </div>

            {selectMode && (
              <div className="cm-thread-selection-bar" style={styles.bottomBar}>
                <span style={{ fontSize: 12, color: tokens.textSecondary }}>
                  已选 {selected.size}
                </span>
                <div style={{ display: "flex", gap: 6, flexWrap: "wrap", justifyContent: "flex-end" }}>
                  {trashView ? (
                    <button
                      type="button"
                      style={styles.selectBtn}
                      disabled={selected.size === 0 || mutating}
                      onClick={() => handleRestore([...selected])}
                    >
                      恢复
                    </button>
                  ) : (
                    <>
                      <button
                        type="button"
                        style={styles.selectBtn}
                        disabled={selected.size === 0}
                        onClick={() => {
                          handleBatchAutoTitle([...selected])
                          exitSelectMode()
                        }}
                        title="用首条消息为选中未命名会话起名"
                      >
                        起名
                      </button>
                      <button
                        type="button"
                        style={styles.selectBtn}
                        disabled={selected.size === 0}
                        onClick={() => {
                          handleExtractDigest([...selected])
                          exitSelectMode()
                        }}
                      >
                        提取要点
                      </button>
                    </>
                  )}
                  <button
                    type="button"
                    style={styles.dangerBtn}
                    disabled={selected.size === 0 || mutating}
                    onClick={handleBatchDelete}
                  >
                    {trashView ? "永久删除" : "移入回收站"}
                  </button>
                  <button type="button" style={styles.selectBtn} onClick={exitSelectMode}>
                    取消
                  </button>
                </div>
              </div>
            )}
          </div>

        </>,
        document.querySelector(".cm-thread-manager-mount") || document.body,
      )}
    </div>
  )
}

const styles: Record<string, React.CSSProperties> = {
  hamburger: {
    width: 32,
    height: 32,
    display: "inline-flex",
    alignItems: "center",
    justifyContent: "center",
    background: "transparent",
    border: "none",
    borderRadius: tokens.radiusMd,
    cursor: "pointer",
    padding: 0,
    color: tokens.text,
    flexShrink: 0,
    fontFamily: tokens.font,
  },
  panel: {
    position: "fixed",
    left: 8,
    right: 8,
    width: "auto",
    maxHeight: 360,
    background: tokens.bgElevated,
    border: `1px solid ${tokens.borderStrong}`,
    borderRadius: tokens.radiusMd,
    boxShadow: tokens.shadowMd,
    zIndex: 10050,
    overflow: "hidden",
    display: "flex",
    flexDirection: "column",
  },
  panelHeader: {
    display: "flex",
    justifyContent: "space-between",
    alignItems: "center",
    padding: "8px 10px",
    borderBottom: `1px solid ${tokens.border}`,
    gap: 6,
  },
  viewToggle: {
    display: "flex",
    gap: 2,
    background: tokens.bgMuted,
    borderRadius: 6,
    padding: 2,
  },
  viewBtn: {
    border: "none",
    background: "transparent",
    fontSize: 11,
    padding: "3px 8px",
    borderRadius: 4,
    cursor: "pointer",
    color: tokens.textSecondary,
    fontFamily: tokens.font,
  },
  viewBtnActive: {
    border: "none",
    background: tokens.bgElevated,
    fontSize: 11,
    padding: "3px 8px",
    borderRadius: 4,
    cursor: "pointer",
    color: tokens.accentText,
    fontWeight: 600,
    fontFamily: tokens.font,
    boxShadow: tokens.shadowSm,
  },
  searchRow: {
    padding: "6px 12px 10px",
    borderBottom: `1px solid ${tokens.border}`,
  },
  searchField: {
    position: "relative",
    display: "flex",
    alignItems: "center",
  },
  searchInput: {
    width: "100%",
    minWidth: 0,
    height: 36,
    boxSizing: "border-box",
    border: `1px solid ${tokens.border}`,
    borderRadius: tokens.radiusMd,
    padding: "0 10px 0 34px",
    background: tokens.bgMuted,
    color: tokens.text,
    fontSize: 13,
    fontFamily: tokens.font,
  },
  newBtn: {
    background: tokens.accent,
    color: tokens.userBubbleText,
    border: "none",
    borderRadius: 4,
    padding: "3px 10px",
    fontSize: 11,
    cursor: "pointer",
    whiteSpace: "nowrap",
    flexShrink: 0,
  },
  selectBtn: {
    background: tokens.bgElevated,
    color: tokens.textSecondary,
    border: `1px solid ${tokens.borderStrong}`,
    borderRadius: 4,
    padding: "3px 8px",
    fontSize: 11,
    cursor: "pointer",
    whiteSpace: "nowrap",
    flexShrink: 0,
  },
  selectBtnActive: {
    background: tokens.accentSoft,
    color: tokens.accentText,
    border: `1px solid ${tokens.accent}`,
    borderRadius: 4,
    padding: "3px 8px",
    fontSize: 11,
    cursor: "pointer",
    whiteSpace: "nowrap",
    flexShrink: 0,
  },
  // Phase 2b: same density as StatusRail ⋯ (popupMenuStyles)
  menuBtn: popupMenuStyles.menuTrigger,
  /** A-4 portal menu — fixed to body, above panel(51) / backdrop(50). */
  menuPortal: {
    ...popupMenuStyles.menu,
    position: "fixed" as const,
    zIndex: 10060,
  },
  menuItem: popupMenuStyles.menuItem,
  progressBar: {
    padding: "5px 10px",
    fontSize: 11,
    color: tokens.accentText,
    background: tokens.accentSoft,
    borderBottom: `1px solid ${tokens.border}`,
    fontFamily: tokens.font,
  },
  relatedPanel: {
    padding: "6px 10px",
    borderBottom: `1px solid ${tokens.border}`,
    background: tokens.bgMuted,
  },
  relatedItem: {
    display: "block",
    width: "100%",
    textAlign: "left" as const,
    background: "none",
    border: "none",
    padding: "4px 0",
    fontSize: 11,
    cursor: "pointer",
    fontFamily: tokens.font,
    color: tokens.accentText,
  },
  tagCloudSection: {
    borderBottom: `1px solid ${tokens.border}`,
  },
  tagCloudFoldRow: {
    display: "flex",
    flexWrap: "wrap" as const,
    gap: 6,
    padding: "0 10px 8px",
  },
  untaggedCtaRow: {
    display: "flex",
    flexDirection: "column" as const,
    gap: 4,
    padding: "8px 10px",
    borderBottom: `1px solid ${tokens.border}`,
    background: tokens.bgMuted,
  },
  primaryCta: {
    background: tokens.accent,
    color: tokens.userBubbleText,
    border: "none",
    borderRadius: tokens.radiusSm,
    padding: "7px 10px",
    fontSize: 12,
    fontWeight: 600,
    cursor: "pointer",
    fontFamily: tokens.font,
    textAlign: "center" as const,
  },
  ctaHint: {
    fontSize: 10,
    color: tokens.textMuted,
    fontFamily: tokens.font,
  },
  tldr: {
    fontSize: 11,
    color: tokens.textSecondary,
    overflow: "hidden",
    textOverflow: "ellipsis",
    whiteSpace: "nowrap" as const,
    marginTop: 2,
    lineHeight: 1.35,
    fontFamily: tokens.font,
  },
  list: {
    overflowY: "auto",
    flex: 1,
    minHeight: 80,
  },
  groupHeader: {
    display: "flex",
    alignItems: "center",
    gap: 6,
    padding: "6px 10px",
    background: tokens.bgMuted,
    borderBottom: `1px solid ${tokens.border}`,
    cursor: "pointer",
    userSelect: "none",
  },
  groupChevron: {
    fontSize: 10,
    color: tokens.textMuted,
    width: 12,
    flexShrink: 0,
  },
  groupLabel: {
    fontSize: 12,
    fontWeight: 600,
    color: tokens.textSecondary,
  },
  threadItem: {
    padding: "5px 12px",
    borderBottom: `1px solid ${tokens.border}`,
    display: "grid",
    alignItems: "center",
    gap: 6,
    userSelect: "text",
    WebkitUserSelect: "text",
  },
  checkbox: {
    flexShrink: 0,
    width: 14,
    height: 14,
    cursor: "pointer",
  },
  more: { alignSelf: "start" },
  moreActive: { alignSelf: "start", background: tokens.accentSoft, color: tokens.accentText },
  rowActions: {
    gridColumn: "1 / -1",
    display: "flex",
    gap: 4,
    flexWrap: "wrap",
    marginBottom: 3,
    padding: 3,
    borderRadius: tokens.radiusMd,
    background: tokens.bgMuted,
  },
  iconBtn: {
    flex: "1 0 auto",
    fontSize: 12,
    fontFamily: tokens.font,
    padding: "2px 4px",
    whiteSpace: "nowrap",
  },
  threadAliasRow: {
    display: "flex",
    alignItems: "center",
    flexWrap: "wrap",
    gap: "2px 6px",
    minWidth: 0,
  },
  threadAlias: {
    flex: "1 1 90px",
    minWidth: 0,
    minHeight: 32,
    padding: "4px 0",
    border: 0,
    background: "transparent",
    color: tokens.text,
    textAlign: "left",
    cursor: "pointer",
    fontFamily: tokens.font,
    fontSize: 14,
    fontWeight: 500,
    overflow: "hidden",
    textOverflow: "ellipsis",
    whiteSpace: "nowrap",
  },
  badge: {
    fontSize: 10,
    fontWeight: 600,
    color: tokens.accentText,
    background: tokens.accentSoft,
    borderRadius: 3,
    padding: "1px 4px",
    flexShrink: 0,
    textTransform: "uppercase" as const,
  },
  badgeMuted: {
    fontSize: 10,
    fontWeight: 500,
    color: tokens.textMuted,
    background: tokens.bgMuted,
    borderRadius: 3,
    padding: "1px 4px",
    flexShrink: 0,
  },
  tagRow: {
    display: "flex",
    flexWrap: "wrap",
    gap: 4,
    marginTop: 3,
  },
  tagCloud: {
    display: "flex",
    flexWrap: "wrap",
    gap: 6,
    padding: "8px 10px",
    // border lives on tagCloudSection so fold row stays outside any clip
  },
  tagPill: {
    border: `1px solid ${tokens.border}`,
    background: tokens.bgMuted,
    color: tokens.textSecondary,
    borderRadius: 999,
    padding: "2px 8px",
    fontSize: 11,
    cursor: "pointer",
    fontFamily: tokens.font,
  },
  tagPillActive: {
    border: `1px solid ${tokens.accent}`,
    background: tokens.accentSoft,
    color: tokens.accentText,
    borderRadius: 999,
    padding: "2px 8px",
    fontSize: 11,
    cursor: "pointer",
    fontFamily: tokens.font,
    fontWeight: 600,
  },
  preview: {
    fontSize: 11,
    color: tokens.textMuted,
    overflow: "hidden",
    textOverflow: "ellipsis",
    whiteSpace: "nowrap",
    marginTop: 2,
  },
  relTime: {
    fontSize: 11,
    fontWeight: 400,
    fontFamily: tokens.font,
    color: tokens.textMuted,
    overflowWrap: "anywhere",
  },
  pendingDelete: {
    display: "flex",
    flexWrap: "wrap",
    gap: 8,
    alignItems: "center",
    justifyContent: "space-between",
    padding: "10px 12px",
    background: tokens.warningSoft,
    borderBottom: `1px solid ${tokens.border}`,
    color: tokens.text,
    flexShrink: 0,
  },
  bottomBar: {
    display: "flex",
    justifyContent: "space-between",
    alignItems: "center",
    padding: "8px 10px",
    borderTop: `1px solid ${tokens.border}`,
    background: tokens.bgMuted,
    gap: 8,
  },
  dangerBtn: {
    background: tokens.danger,
    color: tokens.userBubbleText,
    border: "none",
    borderRadius: 4,
    padding: "4px 10px",
    fontSize: 11,
    cursor: "pointer",
  },
  cleanupPanel: {
    borderBottom: `1px solid ${tokens.border}`,
    padding: "10px 12px",
    background: tokens.bgMuted,
    maxHeight: "min(42%, 280px)",
    overflowY: "auto",
    flexShrink: 0,
  },
}
