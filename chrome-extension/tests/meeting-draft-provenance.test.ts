import { readFileSync } from "node:fs"
import { resolve } from "node:path"
import assert from "node:assert/strict"
import test from "node:test"
import ts from "typescript"
import {
  adoptDraftStore,
  applyQueuedRestores,
  buildChatSendErrorFrame,
  buildChatWireFrame,
  buildFleetAcceptMessage,
  buildUploadWireFrame,
  createDraftStore,
  deriveEditedRegenProvenance,
  deriveThreadTitleProvenance,
  fillDraftFromEvent,
  forceRestoreDraftStore,
  getDraftThreadRefs,
  isSecondaryChatError,
  reconcileDraftPurges,
  restoreDraftStore,
  setDraftText,
  setDraftThreadRefs,
  shouldAcceptMatchContextReply,
  shouldBumpForegroundRevisionForRestores,
  UNKNOWN_LEGACY_TAINT_MASK,
  type QueuedComposerRestore,
} from "../src/sidepanel/utils/draft-provenance"
import { createMeetingPersistence } from "../src/sidepanel/voice/meeting-close"
import { sendComposerUpload, uploadSendFailureOps } from "../src/sidepanel/utils/upload-send"
import {
  appendFilesForThread,
  attachmentOwnerKey,
  bumpGenerationForThread,
  createThreadAttachmentState,
  filesForThread,
  generationForThread,
  reconcileUploadClears,
  removeFileForThread,
  resolveIngestCompletion,
  setFilesForThread,
} from "../src/sidepanel/utils/composer-attachments"
import { CHAT_MARKED_OPTIONS } from "../src/sidepanel/utils/markdown-gfm"
import { deriveThreadBusy } from "../src/sidepanel/utils/thread-busy"
import { hasAnyRemainingBusy } from "../src/sidepanel/store/conversation-stream"
import {
  normalizeDistillAllDrafts,
  normalizeDistillPreview,
} from "../src/sidepanel/packs-panel-logic"
import {
  ackComposerRestores,
  enqueueComposerRestore,
  reduceThreadStream,
  removeMessageFromStore,
  settleComposerRestores,
  updateToolCallInStore,
} from "../src/sidepanel/store/conversation-stream"
import { collectRunningTools } from "../src/sidepanel/utils/running-tools"
import { selectThread } from "../src/sidepanel/store/thread-selection"
import { agentReducer, initialState, mergeHydratedMessages, type AgentState } from "../src/sidepanel/store/agentStore"
import { areMessageRowPropsEqual, interruptionNotice } from "../src/sidepanel/chat-shell-copy"
import {
  buildChatAbortedMessage,
  buildChatErrorMessage,
  isNonChatManagementErrorVerb,
  sanitizeHydratedMessages,
} from "../src/sidepanel/hooks/useWebSocket"
import { isTempUserMessageId, newTempUserMessageId } from "../src/utils/temp-message-id"

test("P0-A: meeting fill after switching A -> B binds text and private provenance atomically to B without tainting or leaking into A", () => {
  let store = createDraftStore()
  // User starts on thread A with a clean public draft.
  store = setDraftText(store, "thread-A", "今天天气怎么样")
  assert.equal(store.drafts.get("thread-A"), "今天天气怎么样")
  assert.equal(store.privateDrafts.has("thread-A"), false)

  // User switches active thread to B, then MeetingPanel dispatches cmspark:fill-composer
  // with privateMaterial: true. Even when the listener has [] deps, `fillDraftFromEvent`
  // writes BOTH text and private provenance under the single captured owner "thread-B".
  const activeThreadOnFill = "thread-B"
  store = fillDraftFromEvent(store, activeThreadOnFill, {
    text: "请整理这份会议纪要：机密营收目标",
    privateMaterial: true,
  })
  assert.equal(store.drafts.get("thread-A"), "今天天气怎么样")
  assert.equal(store.privateDrafts.has("thread-A"), false)
  assert.equal(store.drafts.get("thread-B"), "请整理这份会议纪要：机密营收目标")
  assert.equal(store.privateDrafts.has("thread-B"), true)

  // Clearing text in textarea (without explicit send/reset) retains private provenance for Ctrl+Z undo.
  store = setDraftText(store, "thread-B", "")
  assert.equal(store.drafts.get("thread-B"), undefined)
  assert.equal(store.privateDrafts.has("thread-B"), true)

  // Undoing restores text; provenance is still present on thread-B.
  store = setDraftText(store, "thread-B", "请整理这份会议纪要：机密营收目标")
  assert.equal(store.privateDrafts.has("thread-B"), true)
})

test("P0-A: adoptDraftStore and restoreDraftStore preserve private provenance across first-thread creation and send failure", () => {
  let store = createDraftStore()
  store = fillDraftFromEvent(store, null, {
    text: "未建对话时的会议纪要",
    privateMaterial: true,
  })
  assert.equal(store.privateDrafts.has(null), true)

  // Adopting null draft into first created thread moves BOTH text and private marker.
  store = adoptDraftStore(store, "thread-1")
  assert.equal(store.drafts.has(null), false)
  assert.equal(store.privateDrafts.has(null), false)
  assert.equal(store.drafts.get("thread-1"), "未建对话时的会议纪要")
  assert.equal(store.privateDrafts.has("thread-1"), true)

  // Clearing on send and restoring on failed response preserves private provenance.
  store = setDraftText(store, "thread-1", "", { clearPrivate: true })
  assert.equal(store.privateDrafts.has("thread-1"), false)
  store = restoreDraftStore(store, "thread-1", "未建对话时的会议纪要", true)
  assert.equal(store.drafts.get("thread-1"), "未建对话时的会议纪要")
  assert.equal(store.privateDrafts.has("thread-1"), true)
})

test("P0-A: buildChatWireFrame preserves private_material across direct send, busy steer, and busy enqueue", () => {
  const steerFrame = buildChatWireFrame(
    {
      steer: true,
      threadId: "thread-B",
      message: "会议纪要补充",
      private_material: true,
    },
    "cid-steer",
  )
  assert.equal(steerFrame.type, "chat.steer")
  assert.equal((steerFrame as Record<string, unknown>).private_material, true)

  const enqueueFrame = buildChatWireFrame(
    {
      enqueue: true,
      threadId: "thread-B",
      message: "会议纪要排队",
      private_material: true,
      chat_context: { include_page: false },
    },
    "cid-enqueue",
  )
  assert.equal(enqueueFrame.type, "chat.create")
  assert.equal((enqueueFrame as Record<string, unknown>).enqueue, true)
  assert.equal((enqueueFrame as Record<string, unknown>).private_material, true)

  const publicSteer = buildChatWireFrame(
    {
      steer: true,
      threadId: "thread-A",
      message: "普通插话",
    },
    "cid-public",
  )
  assert.equal("private_material" in publicSteer, false)
})

test("P0-C: distill normalizers preserve source_taints and source_thread_ids for saved experts", () => {
  const single = normalizeDistillPreview({
    type: "pack.distill_preview",
    thread_id: "chrome-thread-1",
    source: "llm",
    draft: {
      name: "内网研报专家",
      description: "整理内网财报",
      system_prompt_append: "逐项核对内网数据",
      thread_ids: ["chrome-thread-1"],
      source_taints: 3,
      tools: { mode: "allowlist", allow: [] },
      evidence: [{ quote: "逐项核对内网数据" }],
    },
  })
  if (!single) {
    assert.fail("expected normalized single distill preview")
    return
  }
  assert.equal(single.draft.source_taints, 3)
  assert.deepEqual(single.draft.source_thread_ids, ["chrome-thread-1"])

  const batch = normalizeDistillAllDrafts({
    type: "pack.distill_all_result",
    ok: true,
    scanned: 2,
    llm_calls: 2,
    drafts: [
      {
        name: "跨对话专家",
        description: "综合分析",
        system_prompt_append: "按步骤对比",
        thread_ids: ["t1", "t2"],
        source_taints: 3,
        tools: { mode: "allowlist", allow: [] },
        evidence: [{ quote: "按步骤对比", thread_ids: ["t1", "t2"] }],
      },
    ],
  })
  if (!batch) {
    assert.fail("expected normalized batch distill drafts")
    return
  }
  assert.equal(batch.drafts[0].source_taints, 3)
  assert.deepEqual(batch.drafts[0].thread_ids, ["t1", "t2"])
})

test("P0-01: fleet suggestion acceptance preserves private_material, derived_suggestion, and source_taints across direct, steer, and enqueue", () => {
  const direct = buildFleetAcceptMessage(
    "meeting-thread",
    ["整理机密营收目标", "汇总各部门风险"],
    { sourceTaints: 3 },
  )
  assert.equal(direct.private_material, true)
  assert.equal(direct.derived_suggestion, true)
  assert.equal(direct.source_taints, 3)
  const directWire = buildChatWireFrame(direct, "cid-fleet-direct") as Record<string, unknown>
  assert.equal(directWire.type, "chat.create")
  assert.equal(directWire.private_material, true)
  assert.equal(directWire.derived_suggestion, true)
  assert.equal(directWire.source_taints, 3)

  const steered = buildFleetAcceptMessage(
    "meeting-thread",
    ["整理机密营收目标", "汇总各部门风险"],
    { steer: true, sourceTaints: 3 },
  )
  const steeredWire = buildChatWireFrame(steered, "cid-fleet-steer") as Record<string, unknown>
  assert.equal(steeredWire.type, "chat.steer")
  assert.equal(steeredWire.private_material, true)
  assert.equal(steeredWire.derived_suggestion, true)
  assert.equal(steeredWire.source_taints, 3)

  const enqueued = buildFleetAcceptMessage(
    "meeting-thread",
    ["整理机密营收目标", "汇总各部门风险"],
    { enqueue: true, sourceTaints: 9 },
  )
  const enqueuedWire = buildChatWireFrame(enqueued, "cid-fleet-enqueue") as Record<string, unknown>
  assert.equal(enqueuedWire.type, "chat.create")
  assert.equal(enqueuedWire.enqueue, true)
  assert.equal(enqueuedWire.private_material, true)
  assert.equal(enqueuedWire.derived_suggestion, true)
  assert.equal(enqueuedWire.source_taints, 9)
})

test("R7-P0-02: meeting draft sourceTaints propagates through fill, adopt, restore, and wire frames", () => {
  let store = createDraftStore()
  store = fillDraftFromEvent(store, null, {
    text: "带登录 Chrome 纪要草稿",
    privateMaterial: true,
    sourceTaints: 3,
  })
  assert.equal(store.draftTaints.get(null), 3)

  store = adoptDraftStore(store, "meeting-adopted")
  assert.equal(store.draftTaints.has(null), false)
  assert.equal(store.draftTaints.get("meeting-adopted"), 3)

  store = setDraftText(store, "meeting-adopted", "", { clearPrivate: true })
  assert.equal(store.draftTaints.has("meeting-adopted"), false)

  store = restoreDraftStore(store, "meeting-adopted", "带登录 Chrome 纪要草稿", true, 3)
  assert.equal(store.draftTaints.get("meeting-adopted"), 3)

  const wire = buildChatWireFrame(
    {
      threadId: "meeting-adopted",
      message: "带登录 Chrome 纪要草稿",
      private_material: true,
      source_taints: store.draftTaints.get("meeting-adopted"),
    },
    "cid-meeting-taint",
  ) as Record<string, unknown>
  assert.equal(wire.type, "chat.create")
  assert.equal(wire.private_material, true)
  assert.equal(wire.source_taints, 3)
})

test("R8-P0-01: buildUploadWireFrame preserves private_material and source_taints across single and multipart file.upload", () => {
  const single = buildUploadWireFrame({
    threadId: "meeting-upload",
    message: "结合这份纪要分析附件",
    files: [{ name: "note.txt", type: "text/plain", content: "aGVsbG8=" }],
    skillIds: [],
    clientMessageId: "cid-up-1",
    private_material: true,
    source_taints: 3,
  }) as Record<string, unknown>
  assert.equal(single.type, "file.upload")
  assert.equal(single.private_material, true)
  assert.equal(single.source_taints, 3)

  const multipart = buildUploadWireFrame({
    threadId: "meeting-upload",
    uploadId: "11111111-1111-4111-8111-111111111111",
    partCount: 2,
    message: "大附件附带纪要草稿",
    skillIds: [],
    clientMessageId: "cid-up-2",
    private_material: true,
    source_taints: 9,
  }) as Record<string, unknown>
  assert.equal(multipart.type, "file.upload")
  assert.equal(multipart.upload_id, "11111111-1111-4111-8111-111111111111")
  assert.equal(multipart.part_count, 2)
  assert.equal(multipart.private_material, true)
  assert.equal(multipart.source_taints, 9)
})

test("R8-P1-07: terminal chat.done / chat.error / chat.aborted retire unfinished running tool records so threadBusy clears", () => {
  for (const kind of ["chat.done", "chat.error", "chat.aborted"] as const) {
    const initial = {
      activeThreadId: "research-t",
      messages: [
        {
          id: "tool-msg-1",
          thread_id: "research-t",
          role: "assistant",
          content: "",
          created_at: "2026-12-18T00:00:00.000Z",
          tool_calls: [
            {
              id: "call-1",
              tool_name: "web_search",
              params: {},
              status: "running" as const,
            },
          ],
        },
      ],
      streamingContent: "",
      streamingReasoning: "",
      processingStatus: "正在搜索公开资料…",
      isProcessing: true,
      threadBusyById: { "research-t": true },
      runTerminalByThreadId: {},
      inspectedWorkerId: null,
      inspectTokenTail: "",
      inspectLatestTool: null,
      lastBrowserToolAt: 0,
      overlayStandby: null,
      pendingUploads: {},
      composerUploadClearSeq: 0,
    } as unknown as AgentState
    assert.equal(collectRunningTools(initial.messages).length, 1)
    const next =
      kind === "chat.done"
        ? reduceThreadStream(initial, "research-t", {
            type: "chat.done",
            message: {
              id: "done-1",
              thread_id: "research-t",
              role: "assistant",
              content: "完成",
              created_at: "2026-12-18T00:00:01.000Z",
            },
            roundLimit: false,
          })
        : kind === "chat.error"
          ? reduceThreadStream(initial, "research-t", {
              type: "chat.error",
              message: null,
              standby: null,
            })
          : reduceThreadStream(initial, "research-t", {
              type: "chat.aborted",
              message: {
                id: "abort-1",
                thread_id: "research-t",
                role: "assistant",
                content: "已停止",
                created_at: "2026-12-18T00:00:01.000Z",
              },
              clearBusy: true,
            })
    assert.equal(collectRunningTools(next.messages).length, 0, `${kind} must retire running tools`)
    assert.equal(next.threadBusyById["research-t"], undefined, `${kind} must clear threadBusyById`)
  }
})

test("R9-P0-01: delayed companion file.upload_error restores composer text WITH privateMaterial and sourceTaints for resubmission", () => {
  // 1. Fill meeting draft with Chrome classification, clear on upload dispatch, stash in pendingUploads.
  let drafts = createDraftStore()
  drafts = fillDraftFromEvent(drafts, "upload-retry-t", {
    text: "请结合内网纪要分析这份附件",
    privateMaterial: true,
    sourceTaints: 3,
  })
  const uploadPrivate = drafts.privateDrafts.has("upload-retry-t")
  const uploadTaints = drafts.draftTaints.get("upload-retry-t")
  drafts = setDraftText(drafts, "upload-retry-t", "", { clearPrivate: true })
  assert.equal(drafts.drafts.get("upload-retry-t"), undefined)
  assert.equal(drafts.privateDrafts.has("upload-retry-t"), false)

  // 2. Companion parses attachment asynchronously and returns `file.upload_error`.
  const state = {
    activeThreadId: "upload-retry-t",
    messages: [
      {
        id: "temp-up-1",
        thread_id: "upload-retry-t",
        role: "user",
        content: "请结合内网纪要分析这份附件\n📎 bad.pdf",
        created_at: "2026-12-18T00:00:00.000Z",
      },
    ],
    messagesByThreadId: {},
    streamingContent: "",
    streamingReasoning: "",
    processingStatus: "正在解析附件…",
    isProcessing: true,
    threadBusyById: { "upload-retry-t": true },
    runTerminalByThreadId: {},
    inspectedWorkerId: null,
    inspectTokenTail: "",
    inspectLatestTool: null,
    lastBrowserToolAt: 0,
    overlayStandby: null,
    pendingUploads: {
      "upload-retry-t": {
        messageId: "temp-up-1",
        composerText: "请结合内网纪要分析这份附件",
        privateMaterial: uploadPrivate,
        sourceTaints: uploadTaints,
      },
    },
    composerRestores: [],
    composerUploadClearSeq: 0,
  } as unknown as AgentState

  const afterErr = reduceThreadStream(state, "upload-retry-t", {
    type: "file.upload_error",
    message: {
      id: "err-parse-1",
      thread_id: "upload-retry-t",
      role: "assistant",
      content: "附件解析失败",
      created_at: "2026-12-18T00:00:02.000Z",
    },
  })
  assert.equal(
    afterErr.composerRestores.length,
    1,
    "delayed file.upload_error must enqueue a composerRestore entry",
  )
  const restore = afterErr.composerRestores[0]
  assert.equal(restore.threadId, "upload-retry-t")
  assert.equal(restore.text, "请结合内网纪要分析这份附件")
  assert.equal(restore.privateMaterial, true)
  assert.equal(restore.sourceTaints, 3)

  // 3. App.tsx effect restores draft store and user resubmits -> wire frame preserves Chrome taints!
  drafts = restoreDraftStore(
    drafts,
    restore.threadId || "upload-retry-t",
    restore.text,
    restore.privateMaterial === true,
    restore.sourceTaints,
  )
  assert.equal(drafts.privateDrafts.has("upload-retry-t"), true)
  assert.equal(drafts.draftTaints.get("upload-retry-t"), 3)
  const retryWire = buildChatWireFrame(
    {
      threadId: "upload-retry-t",
      message: drafts.drafts.get("upload-retry-t")!,
      private_material: drafts.privateDrafts.has("upload-retry-t"),
      source_taints: drafts.draftTaints.get("upload-retry-t"),
    },
    "cid-retry-after-parse-err",
  ) as Record<string, unknown>
  assert.equal(retryWire.private_material, true)
  assert.equal(retryWire.source_taints, 3)
})

test("R9-P1-07: secondary chat.error (preserveBusy: true) preserves active running tools and threadBusy", () => {
  const active = {
    activeThreadId: "busy-t",
    messages: [
      {
        id: "tool-msg-busy",
        thread_id: "busy-t",
        role: "assistant",
        content: "",
        created_at: "2026-12-18T00:00:00.000Z",
        tool_calls: [
          {
            id: "call-live-1",
            tool_name: "web_search",
            params: {},
            status: "running" as const,
          },
        ],
      },
    ],
    streamingContent: "",
    streamingReasoning: "",
    processingStatus: "正在检索…",
    isProcessing: true,
    threadBusyById: { "busy-t": true },
    runTerminalByThreadId: {},
    inspectedWorkerId: null,
    inspectTokenTail: "",
    inspectLatestTool: null,
    lastBrowserToolAt: 0,
    overlayStandby: null,
    pendingUploads: {},
    composerUploadClearSeq: 0,
  } as unknown as AgentState

  const afterSecondary = reduceThreadStream(active, "busy-t", {
    type: "chat.error",
    preserveBusy: true,
    standby: null,
    message: {
      id: "err-steer-1",
      thread_id: "busy-t",
      role: "assistant",
      content: "queue_full",
      created_at: "2026-12-18T00:00:01.000Z",
    },
  })
  assert.equal(
    collectRunningTools(afterSecondary.messages).length,
    1,
    "R9-P1-07: rejected secondary steer/enqueue error MUST NOT retire active running tools",
  )
  assert.equal(
    afterSecondary.threadBusyById["busy-t"],
    true,
    "R9-P1-07: rejected secondary error MUST preserve threadBusyById",
  )
  assert.equal(afterSecondary.isProcessing, true)
})

test("R10-P1-01 & R10-P1-04: inactive-thread upload error restores originating draft provenance and secondary chat.error preserves task window", () => {
  // 1. R10-P1-01: Delayed `file.upload_error` arriving for thread-a AFTER user switched to thread-b
  //    MUST emit `composerRestore` targeting `thread-a` (with full private/taint provenance)
  //    and NEVER disturb thread-b's active draft or processing state.
  const state = {
    activeThreadId: "thread-b",
    messages: [],
    messagesByThreadId: {
      "thread-a": [
        {
          id: "tmp-upload-a",
          thread_id: "thread-a",
          role: "user",
          content: "整理内网会议附件\n📎 secret.pdf",
          created_at: "2026-12-18T00:00:00.000Z",
        },
      ],
    },
    streamingContent: "",
    streamingReasoning: "",
    processingStatus: null,
    isProcessing: false,
    threadBusyById: { "thread-a": true },
    runTerminalByThreadId: {},
    inspectedWorkerId: null,
    inspectTokenTail: "",
    inspectLatestTool: null,
    lastBrowserToolAt: 0,
    overlayStandby: null,
    pendingUploads: {
      "thread-a": {
        messageId: "tmp-upload-a",
        composerText: "整理内网会议附件",
        privateMaterial: true,
        sourceTaints: 3,
      },
    },
    composerUploadClearSeq: 0,
    composerRestores: [],
  } as unknown as AgentState

  const afterErr = reduceThreadStream(state, "thread-a", {
    type: "file.upload_error",
    message: {
      id: "err-upload-a",
      thread_id: "thread-a",
      role: "assistant",
      content: "❌ 上传失败",
      created_at: "2026-12-18T00:00:01.000Z",
    },
  })
  assert.equal(Boolean(afterErr.threadBusyById["thread-a"]), false)
  assert.equal(afterErr.pendingUploads["thread-a"], undefined)
  assert.equal(afterErr.messagesByThreadId["thread-a"]?.some(m => m.id === "tmp-upload-a"), false)
  assert.deepEqual(afterErr.messagesByThreadId["thread-a"]?.map(m => m.id), ["err-upload-a"])
  assert.equal(
    afterErr.composerRestores.length,
    1,
    "R10-P1-01: inactive-thread file.upload_error MUST enqueue composerRestores",
  )
  const restoredA = afterErr.composerRestores[0]
  assert.equal(restoredA.threadId, "thread-a")
  assert.equal(restoredA.text, "整理内网会议附件")
  assert.equal(restoredA.privateMaterial, true)
  assert.equal(restoredA.sourceTaints, 3)

  let drafts = createDraftStore()
  drafts = setDraftText(drafts, "thread-b", "B线程公开草稿")
  drafts = restoreDraftStore(
    drafts,
    restoredA.threadId!,
    restoredA.text,
    restoredA.privateMaterial === true,
    restoredA.sourceTaints,
  )
  assert.equal(drafts.drafts.get("thread-a"), "整理内网会议附件")
  assert.equal(drafts.privateDrafts.has("thread-a"), true)
  assert.equal(drafts.draftTaints.get("thread-a"), 3)
  assert.equal(drafts.drafts.get("thread-b"), "B线程公开草稿")
  assert.equal(drafts.privateDrafts.has("thread-b"), false)
  assert.equal(drafts.draftTaints.get("thread-b"), undefined)

  // 2. R10-P1-01 send-path helper: `uploadSendFailureOps` with `applyToActivePanel: false`
  //    MUST still emit `restore_composer` without unlocking or posting an error on the new thread.
  const inactiveOps = uploadSendFailureOps({
    clientMessageId: "tmp-upload-a",
    uploadThreadId: "thread-a",
    sendOutcome: "error",
    swErr: "Companion 未连接",
    applyToActivePanel: false,
    composerText: "整理内网会议附件",
  })
  assert.deepEqual(inactiveOps, [
    { op: "retract", id: "tmp-upload-a" },
    { op: "busy_off", threadId: "thread-a" },
    { op: "restore_composer", text: "整理内网会议附件" },
    { op: "background_error_notice", threadId: "thread-a", content: "❌ Companion 未连接" },
  ])

  // 3. R10-P1-04 & R11-P1-04: Shared `isSecondaryChatError` protects BOTH background `taskWindows`
  //    AND sidepanel `reduceThreadStream` on all secondary steer/queue-cancellation frames!
  for (const secondaryFrame of [
    { type: "chat.error", thread_id: "t1", secondary_request: true, error: "empty" },
    { type: "chat.error", thread_id: "t1", secondary_request: true, error: "queued_predecessor_failed" },
    { type: "chat.error", thread_id: "t1", secondary_request: true, error: "board_complete" },
    { type: "chat.error", thread_id: "t1", secondary_request: true, error: "loop_blocked" },
    { type: "chat.error", thread_id: "t1", error: "queued_predecessor_failed" },
    { type: "chat.error", thread_id: "t1", error: "board_complete" },
    { type: "chat.error", thread_id: "t1", request_type: "chat.steer", error: "bad" },
    { type: "chat.error", thread_id: "t1", error: "queue_full" },
    { type: "chat.error", thread_id: "t1", error: "client_message_conflict" },
  ]) {
    assert.equal(
      isSecondaryChatError(secondaryFrame),
      true,
      `R11-P1-04: secondary frame must be classified as non-terminal: ${JSON.stringify(secondaryFrame)}`,
    )
    const activeRun = {
      activeThreadId: "t1",
      messages: [
        {
          id: "m-tool-1",
          thread_id: "t1",
          role: "assistant",
          content: "",
          created_at: "2026-12-18T00:00:00.000Z",
          tool_calls: [{ id: "tc-1", tool_name: "wait_for", params: {}, status: "running" as const }],
        },
      ],
      messagesByThreadId: {},
      streamingContent: "",
      streamingReasoning: "",
      processingStatus: "等待页面变化…",
      isProcessing: true,
      threadBusyById: { t1: true },
      runTerminalByThreadId: {},
      inspectedWorkerId: null,
      inspectTokenTail: "",
      inspectLatestTool: null,
      lastBrowserToolAt: 0,
      overlayStandby: null,
      pendingUploads: {},
      composerRestores: [],
      composerUploadClearSeq: 0,
    } as unknown as AgentState
    const afterSec = reduceThreadStream(activeRun, "t1", {
      type: "chat.error",
      preserveBusy: isSecondaryChatError(secondaryFrame),
      standby: null,
      message: null,
    })
    assert.equal(afterSec.threadBusyById["t1"], true)
    assert.equal(collectRunningTools(afterSec.messages).length, 1)
  }
  assert.equal(
    isSecondaryChatError({ type: "chat.error", thread_id: "t1", error: "model_failed" }),
    false,
  )
})

test("R11-P1-03 & R11-P2-05: back-to-back multi-thread upload failures queue restorations without loss and REMOVE_MESSAGE cleans thread cache", () => {
  // Two pending uploads (A and B) fail back-to-back BEFORE React consumes either effect!
  const initial = {
    activeThreadId: "thread-c",
    messages: [],
    messagesByThreadId: {
      "thread-a": [
        {
          id: "tmp-a",
          thread_id: "thread-a",
          role: "user",
          content: "A 内网草稿\n📎 a.pdf",
          created_at: "2026-12-18T00:00:00.000Z",
        },
      ],
      "thread-b": [
        {
          id: "tmp-b",
          thread_id: "thread-b",
          role: "user",
          content: "B 视觉草稿\n📎 b.png",
          created_at: "2026-12-18T00:00:00.000Z",
        },
      ],
    },
    streamingContent: "",
    streamingReasoning: "",
    processingStatus: null,
    isProcessing: false,
    threadBusyById: { "thread-a": true, "thread-b": true },
    runTerminalByThreadId: {},
    inspectedWorkerId: null,
    inspectTokenTail: "",
    inspectLatestTool: null,
    lastBrowserToolAt: 0,
    overlayStandby: null,
    pendingUploads: {
      "thread-a": {
        messageId: "tmp-a",
        composerText: "A 内网草稿",
        privateMaterial: true,
        sourceTaints: 3,
      },
      "thread-b": {
        messageId: "tmp-b",
        composerText: "B 视觉草稿",
        privateMaterial: true,
        sourceTaints: 9,
      },
    },
    composerRestores: [],
    composerUploadClearSeq: 0,
  } as unknown as AgentState

  const afterA = reduceThreadStream(initial, "thread-a", {
    type: "file.upload_error",
    message: {
      id: "err-a",
      thread_id: "thread-a",
      role: "assistant",
      content: "❌ 上传失败 A",
      created_at: "2026-12-18T00:00:01.000Z",
    },
  })
  const afterAB = reduceThreadStream(afterA, "thread-b", {
    type: "file.upload_error",
    message: {
      id: "err-b",
      thread_id: "thread-b",
      role: "assistant",
      content: "❌ 上传失败 B",
      created_at: "2026-12-18T00:00:02.000Z",
    },
  })
  assert.equal(
    afterAB.composerRestores.length,
    2,
    "R11-P1-03: consecutive upload failures MUST queue BOTH restorations without overwriting the first",
  )
  let drafts = createDraftStore()
  for (const item of afterAB.composerRestores) {
    drafts = restoreDraftStore(
      drafts,
      item.threadId!,
      item.text,
      item.privateMaterial === true,
      item.sourceTaints,
    )
  }
  assert.equal(drafts.drafts.get("thread-a"), "A 内网草稿")
  assert.equal(drafts.draftTaints.get("thread-a"), 3)
  assert.equal(drafts.drafts.get("thread-b"), "B 视觉草稿")
  assert.equal(drafts.draftTaints.get("thread-b"), 9)
  // Acknowledging only A's id leaves B's pending restoration untouched.
  const remaining = ackComposerRestores(afterAB.composerRestores, ["tmp-a"])
  assert.equal(remaining.length, 1)
  assert.equal(remaining[0].threadId, "thread-b")

  // R11-P2-05: Transport-level REMOVE_MESSAGE after switching threads removes the optimistic
  // message from the originating thread's cache as well as the active list.
  const cleaned = removeMessageFromStore(
    [],
    {
      "thread-a": [
        {
          id: "tmp-transport-fail",
          thread_id: "thread-a",
          role: "user",
          content: "失败上传\n📎 c.pdf",
          created_at: "2026-12-18T00:00:03.000Z",
        },
        {
          id: "real-msg-1",
          thread_id: "thread-a",
          role: "assistant",
          content: "保留历史消息",
          created_at: "2026-12-18T00:00:04.000Z",
        },
      ],
    },
    "tmp-transport-fail",
    "thread-a",
  )
  assert.equal(cleaned.messagesByThreadId["thread-a"].length, 1)
  assert.equal(cleaned.messagesByThreadId["thread-a"][0].id, "real-msg-1")
})

test("R12-P1-04 & R13-P2-03: createMeetingPersistence().prepareMinutes handles BOTH unauthorized and authorized responses", async () => {
  const listeners: Array<(m: any) => void> = []
  let authorized = false
  const persistence = createMeetingPersistence({
    send: (msg, cb) => {
      cb({ ok: true })
      setTimeout(() => {
        for (const fn of listeners) {
          fn({
            type: "meeting.minutes_prepared",
            id: msg.id,
            v: 1,
            consent_token: authorized ? "tok-ab-ok" : "tok-ab-deny",
            target: { model_name: "minutes-b", base_url: "http://127.0.0.1:11435/v1" },
            material: { transcript_chars: 120, reference_chars: 20, reference_name: "glossary.md", template_chars: 0 },
            ...(authorized
              ? {}
              : {
                  disclosure_required: true,
                  missing_disclosure_categories: ["已登录 Chrome 外发", "视觉画面外发"],
                }),
          })
        }
      }, 0)
    },
    subscribe: fn => {
      listeners.push(fn)
      return () => {
        const i = listeners.indexOf(fn)
        if (i >= 0) listeners.splice(i, 1)
      }
    },
  })
  const denied = await persistence.prepareMinutes("mtg-1", {
    text: "甲：核对纪要。",
    reference_notes: "术语",
    reference_name: "glossary.md",
    include_visual: false,
    expected_revision: null,
  })
  assert.equal(denied.disclosure_required, true)
  assert.deepEqual(denied.missing_disclosure_categories, ["已登录 Chrome 外发", "视觉画面外发"])
  assert.equal(denied.target.model_name, "minutes-b")

  // Positive control: once authorized, disclosure_required is omitted and ready to confirm!
  authorized = true
  const allowed = await persistence.prepareMinutes("mtg-1", {
    text: "甲：核对纪要。",
    reference_notes: "术语",
    reference_name: "glossary.md",
    include_visual: false,
    expected_revision: null,
  })
  assert.equal(allowed.disclosure_required, undefined)
  assert.equal(allowed.missing_disclosure_categories, undefined)
  assert.equal(allowed.consent_token, "tok-ab-ok")
})

test("R12-P1-05, R13-P1-06 & R13-P2-02: unified restore queue retains recorded conflicts AND background tool success survives chat.done", () => {
  // 1. R12-P1-05 & R13-P1-06: Deduplicated local/companion restore queue keeps recorded conflicts
  //    retained even if the newer draft is later cleared and another thread fails.
  let drafts = createDraftStore()
  drafts = setDraftText(drafts, "thread-a", "A 的新草稿")
  let queue: QueuedComposerRestore[] = enqueueComposerRestore([], {
    id: "tmp-a",
    threadId: "thread-a",
    text: "A 失败的私密草稿",
    privateMaterial: true,
    sourceTaints: 3,
  })
  // Duplicate local + companion callback for same clientMessageId must deduplicate cleanly.
  queue = enqueueComposerRestore(queue, {
    id: "tmp-a",
    threadId: "thread-a",
    text: "A 失败的私密草稿",
    privateMaterial: true,
    sourceTaints: 3,
  })
  assert.equal(queue.length, 1)
  queue = enqueueComposerRestore(queue, {
    id: "tmp-b",
    threadId: "thread-b",
    text: "B 失败的私密草稿",
    privateMaterial: true,
    sourceTaints: 9,
  })
  const applied = applyQueuedRestores(drafts, queue, "thread-b")
  assert.deepEqual(applied.appliedIds, ["tmp-b"], "ONLY non-conflicting thread-b may be auto-acknowledged")
  assert.deepEqual(applied.conflictedIds, ["tmp-a"], "conflicting thread-a must be recorded as conflicted")
  assert.equal(applied.remaining.length, 1)
  assert.equal(applied.remaining[0].id, "tmp-a")
  assert.equal(applied.remaining[0].conflicted, true)
  assert.equal(applied.store.drafts.get("thread-a"), "A 的新草稿")
  assert.equal(applied.store.privateDrafts.has("thread-a"), false)
  assert.equal(applied.store.drafts.get("thread-b"), "B 失败的私密草稿")
  assert.equal(applied.store.draftTaints.get("thread-b"), 9)

  // Settle queue -> tmp-b removed, tmp-a marked conflicted: true.
  queue = settleComposerRestores(queue, applied.appliedIds, applied.conflictedIds)
  assert.equal(queue.length, 1)
  assert.equal(queue[0].conflicted, true)

  // Even if user empties thread-a AND another thread (thread-c) fails, already-conflicted tmp-a
  // MUST NOT silently auto-overwrite thread-a until explicit restore or dismiss!
  const emptiedA = setDraftText(applied.store, "thread-a", "", { clearPrivate: true })
  queue = enqueueComposerRestore(queue, {
    id: "tmp-c",
    threadId: "thread-c",
    text: "C 失败草稿",
  })
  const secondPass = applyQueuedRestores(emptiedA, queue, "thread-a")
  assert.deepEqual(secondPass.appliedIds, ["tmp-c"])
  assert.deepEqual(secondPass.conflictedIds, [])
  assert.equal(secondPass.store.drafts.get("thread-a"), undefined, "recorded conflict must never auto-overwrite")
  assert.equal(secondPass.remaining.length, 1)
  assert.equal(secondPass.remaining[0].id, "tmp-a")

  // Explicit user restore restores tmp-a with full provenance and ack clears the queue.
  const forced = forceRestoreDraftStore(
    secondPass.store,
    "thread-a",
    secondPass.remaining[0].text,
    secondPass.remaining[0].privateMaterial === true,
    secondPass.remaining[0].sourceTaints,
  )
  assert.equal(forced.drafts.get("thread-a"), "A 失败的私密草稿")
  assert.equal(forced.privateDrafts.has("thread-a"), true)
  assert.equal(forced.draftTaints.get("thread-a"), 3)
  assert.deepEqual(ackComposerRestores(secondPass.remaining, ["tmp-a"]), [])

  // 2. R13-P2-02: Background thread receives confirmed `tool.result` success while user is on
  //    thread-b; subsequent `chat.done` MUST preserve confirmed success while retiring any
  //    separate unfinished running tool!
  const cachedRunning = [
    {
      id: "tool-ok",
      thread_id: "thread-a",
      role: "tool" as const,
      content: "",
      created_at: "2026-12-18T00:00:00.000Z",
      tool_calls: [{ id: "tool-ok", tool_name: "get_page_text", params: {}, status: "running" as const }],
    },
    {
      id: "tool-hung",
      thread_id: "thread-a",
      role: "tool" as const,
      content: "",
      created_at: "2026-12-18T00:00:01.000Z",
      tool_calls: [{ id: "tool-hung", tool_name: "wait_for", params: {}, status: "running" as const }],
    },
  ]
  const patched = updateToolCallInStore(
    [],
    { "thread-a": cachedRunning },
    "thread-b",
    "thread-a",
    "tool-ok",
    "tool-ok",
    { result: { success: true, data: "已读取页面" }, status: "success" },
  )
  assert.equal(patched.cacheChanged, true)
  assert.equal(patched.messagesByThreadId["thread-a"]?.[0]?.tool_calls?.[0]?.status, "success")
  const afterDone = reduceThreadStream(
    {
      activeThreadId: "thread-b",
      messages: [],
      messagesByThreadId: patched.messagesByThreadId,
      streamingContent: "",
      streamingReasoning: "",
      processingStatus: null,
      isProcessing: false,
      threadBusyById: { "thread-a": true },
      runTerminalByThreadId: {},
      inspectedWorkerId: null,
      inspectTokenTail: "",
      inspectLatestTool: null,
      lastBrowserToolAt: 0,
      overlayStandby: null,
      pendingUploads: {},
      composerRestores: [],
      composerUploadClearSeq: 0,
    } as unknown as AgentState,
    "thread-a",
    {
      type: "chat.done",
      roundLimit: false,
      message: { id: "done-a", thread_id: "thread-a", role: "assistant", content: "完成", created_at: "2026-12-18T00:01:00.000Z" },
    },
  )
  assert.equal(Boolean(afterDone.threadBusyById["thread-a"]), false)
  assert.equal(
    afterDone.messagesByThreadId["thread-a"]?.[0]?.tool_calls?.[0]?.status,
    "success",
    "R13-P2-02: confirmed background tool success MUST NOT be converted into error on chat.done",
  )
  assert.equal(
    afterDone.messagesByThreadId["thread-a"]?.[1]?.tool_calls?.[0]?.status,
    "error",
    "R12-P2-03: genuinely unfinished cached tool MUST still retire on chat.done",
  )

  // 3. R12-P2-03: Verify chat.done / chat.error / chat.aborted all retire unfinished cached tools.
  for (const terminalEvent of [
    {
      type: "chat.done" as const,
      roundLimit: false,
      message: { id: "done-a", thread_id: "thread-a", role: "assistant" as const, content: "完成", created_at: "2026-12-18T00:01:00.000Z" },
    },
    {
      type: "chat.error" as const,
      standby: null,
      message: { id: "err-a", thread_id: "thread-a", role: "assistant" as const, content: "失败", created_at: "2026-12-18T00:01:00.000Z" },
    },
    {
      type: "chat.aborted" as const,
      clearBusy: true,
      message: { id: "ab-a", thread_id: "thread-a", role: "assistant" as const, content: "已停止", created_at: "2026-12-18T00:01:00.000Z" },
    },
  ]) {
    const switched = {
      activeThreadId: "thread-b",
      messages: [],
      messagesByThreadId: {
        "thread-a": [
          {
            id: "tool-a",
            thread_id: "thread-a",
            role: "assistant",
            content: "",
            created_at: "2026-12-18T00:00:00.000Z",
            tool_calls: [{ id: "tc-a", tool_name: "get_page_text", params: {}, status: "running" as const }],
          },
        ],
      },
      streamingContent: "",
      streamingReasoning: "",
      processingStatus: null,
      isProcessing: false,
      threadBusyById: { "thread-a": true },
      runTerminalByThreadId: {},
      inspectedWorkerId: null,
      inspectTokenTail: "",
      inspectLatestTool: null,
      lastBrowserToolAt: 0,
      overlayStandby: null,
      pendingUploads: {},
      composerRestores: [],
      composerUploadClearSeq: 0,
    } as unknown as AgentState
    const afterTerm = reduceThreadStream(switched, "thread-a", terminalEvent)
    assert.equal(Boolean(afterTerm.threadBusyById["thread-a"]), false)
    assert.equal(
      collectRunningTools(afterTerm.messagesByThreadId["thread-a"] || []).length,
      0,
      `R12-P2-03: cached running tool in inactive thread-a must retire on ${terminalEvent.type}`,
    )
  }
})

test("R12-P1-06: buildChatSendErrorFrame marks secondary steer/enqueue rejections with secondary_request: true", () => {
  const secSteer = buildChatSendErrorFrame({ threadId: "t-sec", steer: true }, "ctx unsupported")
  assert.equal(secSteer.type, "chat.error")
  assert.equal(secSteer.thread_id, "t-sec")
  assert.equal(secSteer.secondary_request, true)
  assert.equal(isSecondaryChatError(secSteer), true)

  const secEnqueue = buildChatSendErrorFrame({ thread_id: "t-sec", enqueue: true }, "disconnected", true)
  assert.equal(secEnqueue.type, "chat.error")
  assert.equal(secEnqueue.thread_id, "t-sec")
  assert.equal(secEnqueue.secondary_request, true)
  assert.equal(isSecondaryChatError(secEnqueue), true)

  const priCtx = buildChatSendErrorFrame({ threadId: "t-pri" }, "ctx unsupported")
  assert.equal(priCtx.type, "chat.error")
  assert.equal(priCtx.secondary_request, undefined)
  assert.equal(isSecondaryChatError(priCtx), false)

  const priDisc = buildChatSendErrorFrame({ threadId: "t-pri" }, "disconnected", true)
  assert.equal(priDisc.type, "error")
  assert.equal(isSecondaryChatError(priDisc), false)
})

test("R14-P1-04: confirmed host-side chat.error (e.g. queue_full) restores pending queued/steered draft with provenance and conflict protection", () => {
  // 1. Wire frames carry correlation `id` (and `client_message_id` for chat.steer)
  const steerFrame = buildChatWireFrame(
    { threadId: "t-q", message: "插队补充", steer: true, private_material: true, source_taints: 3 },
    "req-steer-1",
  ) as Record<string, unknown>
  assert.equal(steerFrame.id, "req-steer-1")
  assert.equal(steerFrame.client_message_id, "req-steer-1")
  const enqueueFrame = buildChatWireFrame(
    { threadId: "t-q", message: "第9条排队消息", enqueue: true, private_material: true, source_taints: 3 },
    "req-enq-9",
  ) as Record<string, unknown>
  assert.equal(enqueueFrame.id, "req-enq-9")
  assert.equal(enqueueFrame.clientMessageId, "req-enq-9")

  // 2. Host rejects queued turn with `queue_full` carrying matching `id` while user is on another thread:
  //    primary run remains busy, pendingChatSends entry is consumed, and draft + provenance queue for restore.
  const baseState = {
    activeThreadId: "t-other",
    messages: [],
    messagesByThreadId: { "t-q": [] },
    streamingContent: "",
    streamingReasoning: "",
    processingStatus: null,
    isProcessing: false,
    threadBusyById: { "t-q": true },
    runTerminalByThreadId: {},
    inspectedWorkerId: null,
    inspectTokenTail: "",
    inspectLatestTool: null,
    lastBrowserToolAt: 0,
    overlayStandby: null,
    pendingUploads: {},
    pendingChatSends: {
      "req-enq-9": {
        id: "req-enq-9",
        threadId: "t-q",
        text: "第9条排队消息",
        privateMaterial: true,
        sourceTaints: 3,
      },
    },
    composerRestores: [],
    composerUploadClearSeq: 0,
  } as unknown as AgentState

  const afterQueueFull = reduceThreadStream(baseState, "t-q", {
    type: "chat.error",
    standby: null,
    preserveBusy: true,
    requestId: "req-enq-9",
    message: {
      id: "err-q9",
      thread_id: "t-q",
      role: "assistant",
      content: "队列已满",
      created_at: "2026-12-19T00:00:00.000Z",
    },
  })
  assert.equal(afterQueueFull.threadBusyById["t-q"], true, "queue_full must not clear active primary run busy state")
  assert.equal(afterQueueFull.pendingChatSends["req-enq-9"], undefined, "pending send must be consumed after host rejection")
  assert.equal(afterQueueFull.composerRestores.length, 1)
  assert.equal(afterQueueFull.composerRestores[0].threadId, "t-q")
  assert.equal(afterQueueFull.composerRestores[0].text, "第9条排队消息")
  assert.equal(afterQueueFull.composerRestores[0].privateMaterial, true)
  assert.equal(afterQueueFull.composerRestores[0].sourceTaints, 3)

  // Empty draft in t-q restores automatically with exact provenance
  const emptyRes = applyQueuedRestores(createDraftStore(), afterQueueFull.composerRestores, "t-other")
  assert.equal(emptyRes.store.drafts.get("t-q"), "第9条排队消息")
  assert.equal(emptyRes.store.privateDrafts.has("t-q"), true)
  assert.equal(emptyRes.store.draftTaints.get("t-q"), 3)
  assert.deepEqual(emptyRes.appliedIds, ["req-enq-9"])

  // Non-empty draft in t-q preserves newer text and marks restore conflicted
  const busyDraft = setDraftText(createDraftStore(), "t-q", "用户已开始输入新草稿")
  const conflictRes = applyQueuedRestores(busyDraft, afterQueueFull.composerRestores, "t-other")
  assert.equal(conflictRes.store.drafts.get("t-q"), "用户已开始输入新草稿")
  assert.deepEqual(conflictRes.conflictedIds, ["req-enq-9"])

  // 3. Positive control: once host accepts (`chat.enqueued` clears pendingChatSends),
  //    a later chat.error with the same id MUST NOT re-restore the already-accepted draft.
  const acceptedState = { ...baseState, pendingChatSends: {} } as unknown as AgentState
  const afterLaterErr = reduceThreadStream(acceptedState, "t-q", {
    type: "chat.error",
    standby: null,
    preserveBusy: true,
    requestId: "req-enq-9",
    message: null,
  })
  assert.equal(afterLaterErr.composerRestores.length, 0)

  // 4. Primary synchronous host rejection restores draft AND removes optimistic user bubble,
  //    while an uncorrelated `chat.token` does NOT clear `pendingChatSends` (another view's run
  //    may be streaming); only durable `chat.user` acceptance carrying `client_message_id` retires it (`R16-P1-09`).
  const primaryState = {
    ...initialState,
    ...baseState,
    activeThreadId: "t-q",
    messages: [{ id: "req-pri-1", thread_id: "t-q", role: "user", content: "主消息", created_at: "2026-12-19T00:00:00.000Z" }],
    pendingChatSends: {
      "req-pri-1": { id: "req-pri-1", threadId: "t-q", text: "主消息", primary: true, privateMaterial: true, sourceTaints: 1 },
    },
  } as unknown as AgentState
  const afterPriReject = reduceThreadStream(primaryState, "t-q", {
    type: "chat.error",
    standby: null,
    preserveBusy: false,
    requestId: "req-pri-1",
    message: null,
  })
  assert.equal(afterPriReject.messages.some(m => m.id === "req-pri-1"), false)
  assert.equal(afterPriReject.composerRestores[0]?.text, "主消息")

  const afterToken = reduceThreadStream(primaryState, "t-q", { type: "chat.token", content: "开始回复" })
  assert.ok(afterToken.pendingChatSends["req-pri-1"], "uncorrelated chat.token must not retire unaccepted primary send")
  const afterDurableAccept = agentReducer(afterToken, {
    type: "ADD_MESSAGE",
    source: "chat.user",
    message: {
      id: "m-durable-pri-1",
      client_message_id: "req-pri-1",
      thread_id: "t-q",
      role: "user",
      content: "主消息",
      created_at: "2026-12-19T00:00:01.000Z",
    },
  })
  assert.equal(afterDurableAccept.pendingChatSends["req-pri-1"], undefined)
})

test("R14-P2-01: background tool.start after switching threads persists in cached transcript through tool.result and chat.done", () => {
  // User starts on thread-a with an existing user turn, then switches to thread-b via real selectThread
  const initialOnA = {
    threads: [
      { id: "thread-a", title: "A" },
      { id: "thread-b", title: "B" },
    ],
    activeThreadId: "thread-a",
    activeThreadSelectionRevision: 1,
    historyRequestId: "h-1",
    historyStatusOwner: null,
    hydrating: false,
    historyLoadStatus: "ready",
    messages: [
      { id: "u-a", thread_id: "thread-a", role: "user", content: "帮我检查页面", created_at: "2026-12-19T00:00:00.000Z" },
    ],
    messagesByThreadId: {},
    messagesCacheOrder: [],
    streamingContent: "",
    streamingReasoning: "",
    processingStatus: null,
    isProcessing: false,
    threadBusyById: { "thread-a": true },
    runTerminalByThreadId: {},
    inspectedWorkerId: null,
    inspectTokenTail: "",
    inspectLatestTool: null,
    lastBrowserToolAt: null,
    modePin: null,
    workspaceHints: null,
    overlayStandby: null,
    codingHistory: null,
    codingOperationError: null,
    codingManualEntry: null,
    codingSessionsById: {},
    codingSessionIdByThread: {},
    codingSessionIdsByThread: {},
    pendingUploads: {},
    pendingChatSends: {},
    composerRestores: [],
    composerUploadClearSeq: 0,
  } as unknown as AgentState

  const onB = selectThread(initialOnA, "thread-b")
  assert.equal(onB.activeThreadId, "thread-b")
  assert.equal(onB.messagesByThreadId["thread-a"]?.length, 1)

  // Background `tool.start` arrives for cached inactive thread-a (NO manual pre-population!)
  const afterStart = reduceThreadStream(onB, "thread-a", {
    type: "tool.start",
    browser: true,
    fallback: {
      id: "mid-a",
      thread_id: "thread-a",
      role: "assistant",
      content: "",
      created_at: "2026-12-19T00:00:01.000Z",
    },
    tool: {
      id: "tc-bg-1",
      thread_id: "thread-a",
      role: "tool",
      content: "",
      created_at: "2026-12-19T00:00:01.000Z",
      tool_calls: [{ id: "tc-bg-1", tool_name: "get_page_text", params: { tabId: 1 }, result: null, status: "running" }],
    },
  })
  assert.equal(afterStart.messages.length, 0, "inactive thread tool.start must not leak into active thread-b")
  assert.equal(afterStart.messagesByThreadId["thread-a"]?.length, 2, "cached thread-a MUST retain background tool.start")
  assert.equal(afterStart.messagesByThreadId["thread-a"]?.[1]?.tool_calls?.[0]?.status, "running")

  // Background `tool.result` updates that exact tool row to success
  const updated = updateToolCallInStore(
    afterStart.messages,
    afterStart.messagesByThreadId,
    afterStart.activeThreadId,
    "thread-a",
    "tc-bg-1",
    "tc-bg-1",
    { result: { success: true, data: "ok" }, status: "success" },
  )
  assert.equal(updated.cacheChanged, true)
  const afterResult: AgentState = {
    ...afterStart,
    messagesByThreadId: updated.messagesByThreadId,
  }
  assert.equal(afterResult.messagesByThreadId["thread-a"]?.[1]?.tool_calls?.[0]?.status, "success")

  // Background `chat.done` completes thread-a without overwriting confirmed success
  const afterDone = reduceThreadStream(afterResult, "thread-a", {
    type: "chat.done",
    roundLimit: false,
    message: { id: "done-a", thread_id: "thread-a", role: "assistant", content: "已完成", created_at: "2026-12-19T00:00:02.000Z" },
  })
  assert.equal(afterDone.messagesByThreadId["thread-a"]?.[1]?.tool_calls?.[0]?.status, "success")

  // Switching back to thread-a renders the tool row with confirmed success!
  const backOnA = selectThread(afterDone, "thread-a")
  assert.equal(backOnA.hydrating, false)
  assert.equal(backOnA.messages.some(m => m.id === "tc-bg-1" && m.tool_calls?.[0]?.status === "success"), true)

  // Isolation control: an uncached background thread MUST NOT get a fabricated partial cache entry
  const afterUncached = reduceThreadStream(onB, "thread-uncached", {
    type: "tool.start",
    browser: false,
    fallback: { id: "mid-u", thread_id: "thread-uncached", role: "assistant", content: "", created_at: "2026-12-19T00:00:03.000Z" },
    tool: {
      id: "tc-u-1",
      thread_id: "thread-uncached",
      role: "tool",
      content: "",
      created_at: "2026-12-19T00:00:03.000Z",
      tool_calls: [{ id: "tc-u-1", tool_name: "read", params: {}, result: null, status: "running" }],
    },
  })
  assert.equal(Object.hasOwn(afterUncached.messagesByThreadId, "thread-uncached"), false)
})

test("R15-P1-05 & R15-P2-04: no-op chat.aborted(clearBusy:false) and idle_enqueue preserve pending primary send; rejected optimistic user row is removed from EVERY open view while only originator restores draft", () => {
  const tempId = newTempUserMessageId("t-interleave")
  const foreignTempId = newTempUserMessageId("t-interleave")
  const optimisticBubble = {
    id: tempId,
    thread_id: "t-interleave",
    role: "user" as const,
    content: "分析当前页涉密内容",
    created_at: "2026-12-19T00:00:00.000Z",
  }

  // Originating Side Panel view holds both optimistic bubble and pendingChatSends[tempId]
  const originatorState = {
    ...initialState,
    activeThreadId: "t-interleave",
    messages: [optimisticBubble],
    messagesByThreadId: { "t-interleave": [optimisticBubble] },
    threadBusyById: { "t-interleave": true },
    pendingChatSends: {
      [tempId]: {
        id: tempId,
        threadId: "t-interleave",
        text: "分析当前页涉密内容",
        privateMaterial: true,
        sourceTaints: 3,
        primary: true,
      },
    },
  } as AgentState

  // Secondary open view (e.g., Cockpit/Workspace) received SW broadcast `chat.user`
  // with `tempId`, but does NOT own `pendingChatSends[tempId]`.
  const observerState = {
    ...initialState,
    activeThreadId: "t-interleave",
    messages: [optimisticBubble],
    messagesByThreadId: { "t-interleave": [optimisticBubble] },
    threadBusyById: { "t-interleave": true },
    pendingChatSends: {},
  } as AgentState

  // 1. No-op `chat.aborted` (`clearBusy: false`) arrives before async page-pin finishes -> MUST keep pending primary!
  const afterNoopAbort = reduceThreadStream(originatorState, "t-interleave", {
    type: "chat.aborted",
    clearBusy: false,
    message: {
      id: "abort-noop",
      thread_id: "t-interleave",
      role: "assistant",
      content: "当前没有进行中的任务",
      created_at: "2026-12-19T00:00:01.000Z",
    },
  })
  assert.ok(afterNoopAbort.pendingChatSends[tempId], "R15-P1-05: no-op abort must NOT discard pending primary send")

  // 2. Interleaved `idle_enqueue` error (secondary_request) MUST also preserve pending primary!
  assert.equal(isSecondaryChatError({ type: "chat.error", error: "idle_enqueue" }), true)
  const afterIdleEnqueueErr = reduceThreadStream(afterNoopAbort, "t-interleave", {
    type: "chat.error",
    standby: null,
    preserveBusy: true,
    requestId: foreignTempId,
    message: null,
  })
  assert.ok(
    afterIdleEnqueueErr.pendingChatSends[tempId],
    "R15-P1-05: foreign/secondary idle_enqueue error must NOT discard pending primary send",
  )

  // 3. Now confirmed correlated rejection arrives for `tempId` on BOTH views!
  const rejEvent = {
    type: "chat.error" as const,
    standby: null,
    preserveBusy: false,
    requestId: tempId,
    message: {
      id: "err-rej",
      thread_id: "t-interleave",
      role: "assistant" as const,
      content: "未授权外发",
      created_at: "2026-12-19T00:00:02.000Z",
    },
  }
  const origRejected = reduceThreadStream(afterIdleEnqueueErr, "t-interleave", rejEvent)
  assert.equal(origRejected.messages.some(m => m.id === tempId), false, "originator must remove rejected optimistic bubble")
  assert.equal(origRejected.composerRestores.length, 1, "originator must restore rejected draft after no-op abort")
  assert.equal(origRejected.composerRestores[0].text, "分析当前页涉密内容")
  assert.equal(origRejected.composerRestores[0].sourceTaints, 3)

  const obsRejected = reduceThreadStream(observerState, "t-interleave", rejEvent)
  assert.equal(
    obsRejected.messages.some(m => m.id === tempId),
    false,
    "R15-P2-04: other open view MUST remove correlated rejected optimistic user message",
  )
  assert.equal(
    obsRejected.messagesByThreadId["t-interleave"]?.some(m => m.id === tempId),
    false,
    "R15-P2-04: other open view cached transcript MUST also drop rejected optimistic user message",
  )
  assert.equal(
    obsRejected.composerRestores.length,
    0,
    "R15-P2-04: non-originating view MUST NOT enqueue composer draft restore",
  )
  // Even after subsequent history hydration, rejected optimistic row stays gone in observer!
  const obsAfterHydrate = mergeHydratedMessages(obsRejected.messages, [])
  assert.equal(obsAfterHydrate.some(m => m.id === tempId), false)
})

test("R15-P2-01: real SET_MESSAGES hydration preserves confirmed AND in-flight background tool rows anchored to their turn", () => {
  // 1. Start on thread-a -> switch to thread-b -> background tool.start -> tool.result(success) ->
  //    chat.done -> switch back -> real host SET_MESSAGES(runStatus: "idle") omitting tool rows!
  let state: AgentState = {
    ...initialState,
    threads: [
      { id: "thread-a", title: "A" } as never,
      { id: "thread-b", title: "B" } as never,
    ],
    activeThreadId: "thread-a",
    messages: [
      { id: "u-a", thread_id: "thread-a", role: "user", content: "检查页面", created_at: "2026-12-19T00:00:00.000Z" },
    ],
    threadBusyById: { "thread-a": true },
  }
  state = selectThread(state, "thread-b")
  state = agentReducer(state, {
    type: "RECEIVE_THREAD_STREAM",
    threadId: "thread-a",
    event: {
      type: "tool.start",
      browser: true,
      fallback: { id: "mid-a", thread_id: "thread-a", role: "assistant", content: "", created_at: "2026-12-19T00:00:01.000Z" },
      tool: {
        id: "tc-bg-1",
        thread_id: "thread-a",
        role: "tool",
        content: "",
        created_at: "2026-12-19T00:00:01.000Z",
        tool_calls: [{ id: "tc-bg-1", tool_name: "get_page_text", params: { tabId: 1 }, result: null, status: "running" }],
      },
    },
  })
  state = agentReducer(state, {
    type: "UPDATE_TOOL_CALL",
    threadId: "thread-a",
    messageId: "tc-bg-1",
    toolCallId: "tc-bg-1",
    updates: { result: { success: true, data: "ok" }, status: "success" },
  })
  state = agentReducer(state, {
    type: "RECEIVE_THREAD_STREAM",
    threadId: "thread-a",
    event: {
      type: "chat.done",
      roundLimit: false,
      message: { id: "done-a", thread_id: "thread-a", role: "assistant", content: "已完成", created_at: "2026-12-19T00:00:02.000Z" },
    },
  })
  // User switches back to thread-a (hits cache `[u-a, tc-bg-1]`), then host responds to `thread.select`
  // with durable SQLite history `[u-a, done-a]` (which omits transient tool rows)!
  state = selectThread(state, "thread-a")
  state = agentReducer(state, {
    type: "SET_MESSAGES",
    threadId: "thread-a",
    runStatus: "idle",
    messages: [
      { id: "u-a", thread_id: "thread-a", role: "user", content: "检查页面", created_at: "2026-12-19T00:00:00.000Z" },
      { id: "done-a", thread_id: "thread-a", role: "assistant", content: "已完成", created_at: "2026-12-19T00:00:02.000Z" },
    ],
  })
  assert.deepEqual(
    state.messages.map(m => m.id),
    ["u-a", "tc-bg-1", "done-a"],
    "R15-P2-01: SET_MESSAGES hydration MUST preserve locally observed confirmed tool row in turn order",
  )
  assert.equal(state.messages[1]?.tool_calls?.[0]?.status, "success")

  // 2. Switching back DURING execution (`runStatus: "llm"`): hydration arrives with `[u-a]` while
  //    `tc-live-1` is still running; `tc-live-1` MUST remain running and accept subsequent `tool.result`!
  let liveState: AgentState = {
    ...initialState,
    threads: [{ id: "thread-live", title: "Live" } as never, { id: "thread-other", title: "Other" } as never],
    activeThreadId: "thread-live",
    messages: [
      { id: "u-live", thread_id: "thread-live", role: "user", content: "读取中", created_at: "2026-12-19T00:01:00.000Z" },
    ],
    threadBusyById: { "thread-live": true },
  }
  liveState = selectThread(liveState, "thread-other")
  liveState = agentReducer(liveState, {
    type: "RECEIVE_THREAD_STREAM",
    threadId: "thread-live",
    event: {
      type: "tool.start",
      browser: true,
      fallback: { id: "mid-l", thread_id: "thread-live", role: "assistant", content: "", created_at: "2026-12-19T00:01:01.000Z" },
      tool: {
        id: "tc-live-1",
        thread_id: "thread-live",
        role: "tool",
        content: "",
        created_at: "2026-12-19T00:01:01.000Z",
        tool_calls: [{ id: "tc-live-1", tool_name: "get_page_text", params: { tabId: 1 }, result: null, status: "running" }],
      },
    },
  })
  liveState = selectThread(liveState, "thread-live")
  liveState = agentReducer(liveState, {
    type: "SET_MESSAGES",
    threadId: "thread-live",
    runStatus: "llm",
    messages: [
      { id: "u-live", thread_id: "thread-live", role: "user", content: "读取中", created_at: "2026-12-19T00:01:00.000Z" },
    ],
  })
  assert.deepEqual(liveState.messages.map(m => m.id), ["u-live", "tc-live-1"])
  assert.equal(liveState.messages[1]?.tool_calls?.[0]?.status, "running")
  liveState = agentReducer(liveState, {
    type: "UPDATE_TOOL_CALL",
    threadId: "thread-live",
    messageId: "tc-live-1",
    toolCallId: "tc-live-1",
    updates: { result: { success: true, data: "done" }, status: "success" },
  })
  assert.equal(liveState.messages[1]?.tool_calls?.[0]?.status, "success")

  // 3. Negative control: if history cleared/regenerated `u-a` away (`messages: []`), orphan tool is dropped!
  const cleared = agentReducer(state, { type: "SET_MESSAGES", threadId: "thread-a", runStatus: "idle", messages: [] })
  assert.equal(cleared.messages.length, 0)
})

test("R16-P1-07: host-shaped mid-run hydration with empty or partial live assistant row lets chat.done commit final answer", () => {
  for (const [label, hydratedBody] of [
    ["empty live assistant row", ""],
    ["partial live assistant row", "part"],
  ] as const) {
    let state: AgentState = {
      ...initialState,
      threads: [{ id: "thread-r16", title: "R16" } as never, { id: "thread-other", title: "Other" } as never],
      activeThreadId: "thread-r16",
      messages: [
        { id: "u-1", thread_id: "thread-r16", role: "user", content: "查询进度", created_at: "2026-12-19T00:00:00.000Z" },
      ],
      threadBusyById: { "thread-r16": true },
    }
    state = selectThread(state, "thread-other")
    state = agentReducer(state, {
      type: "RECEIVE_THREAD_STREAM",
      threadId: "thread-r16",
      event: {
        type: "tool.start",
        browser: true,
        fallback: { id: "mid-1", thread_id: "thread-r16", role: "assistant", content: "", created_at: "2026-12-19T00:00:01.000Z" },
        tool: {
          id: "tc-r16-1",
          thread_id: "thread-r16",
          role: "tool",
          content: "",
          created_at: "2026-12-19T00:00:01.000Z",
          tool_calls: [{ id: "tc-r16-1", tool_name: "get_page_text", params: { tabId: 1 }, result: null, status: "running" }],
        },
      },
    })
    // Switch back mid-run; host `thread.messages` includes the live assistant row with durable ID `"a-live-1"`.
    state = selectThread(state, "thread-r16")
    state = agentReducer(state, {
      type: "SET_MESSAGES",
      threadId: "thread-r16",
      runStatus: "llm",
      messages: [
        { id: "u-1", thread_id: "thread-r16", role: "user", content: "查询进度", created_at: "2026-12-19T00:00:00.000Z" },
        { id: "a-live-1", thread_id: "thread-r16", role: "assistant", content: hydratedBody, created_at: "2026-12-19T00:00:01.000Z" },
      ],
    })
    assert.deepEqual(
      state.messages.map(m => m.id),
      ["u-1", "tc-r16-1", "a-live-1"],
      `R16-P1-07 (${label}): tool row must stay ordered before hydrated live assistant row`,
    )
    // Tool finishes, then `chat.done` arrives with the SAME durable assistant ID `"a-live-1"` and final text!
    state = agentReducer(state, {
      type: "UPDATE_TOOL_CALL",
      threadId: "thread-r16",
      messageId: "tc-r16-1",
      toolCallId: "tc-r16-1",
      updates: { result: { success: true, data: "ok" }, status: "success" },
    })
    state = agentReducer(state, {
      type: "RECEIVE_THREAD_STREAM",
      threadId: "thread-r16",
      event: {
        type: "chat.done",
        roundLimit: false,
        message: {
          id: "a-live-1",
          thread_id: "thread-r16",
          role: "assistant",
          content: "full answer",
          reasoning_content: "final reasoning",
          finish_reason: "stop",
          created_at: "2026-12-19T00:00:03.000Z",
        },
      },
    })
    const finalAssistant = state.messages.find(m => m.id === "a-live-1")
    assert.equal(finalAssistant?.content, "full answer", `R16-P1-07 (${label}): chat.done must replace hydrated live content`)
    assert.equal(finalAssistant?.reasoning_content, "final reasoning")
    assert.equal(finalAssistant?.finish_reason, "stop")
    assert.equal(state.messages.find(m => m.id === "tc-r16-1")?.tool_calls?.[0]?.status, "success")
    assert.equal(state.streamingContent, "")
  }
})

test("R16-P1-08: hydrated interrupted and OutcomeUnknown replies preserve visible warning and suppress auto-retry", () => {
  const hostHistory = sanitizeHydratedMessages([
    {
      id: "a-int-empty",
      thread_id: "t-err",
      role: "assistant",
      content: "",
      created_at: "2026-12-19T00:00:00.000Z",
      interrupted: true,
      error: "已停止生成\u0007\u202e",
    },
    {
      id: "a-unk-partial",
      thread_id: "t-err",
      role: "assistant",
      content: "正在提交表单…",
      created_at: "2026-12-19T00:00:01.000Z",
      interrupted: true,
      outcome_unknown: true,
      error: "操作已发出但未取得可信终态回执，已停止后续动作。请人工检查页面结果，勿自动重试。",
    },
    {
      id: "a-unk-empty",
      thread_id: "t-err",
      role: "assistant",
      content: "",
      created_at: "2026-12-19T00:00:02.000Z",
      interrupted: true,
      error: "操作已发出但未取得可信终态回执，已停止后续动作。请人工检查页面结果，勿自动重试。",
    },
    {
      id: "a-ok",
      thread_id: "t-err",
      role: "assistant",
      content: "正常完成",
      created_at: "2026-12-19T00:00:03.000Z",
      interrupted: "not-a-bool",
      error: 12345,
    },
  ])

  const intNotice = interruptionNotice(hostHistory[0]!)
  assert.ok(intNotice, "empty interrupted reply must still produce visible warning banner")
  assert.equal(intNotice!.kind, "interrupted")
  assert.equal(intNotice!.detail, "已停止生成")
  assert.equal(intNotice!.suppressRetry, false)

  const unkPartial = interruptionNotice(hostHistory[1]!)
  assert.ok(unkPartial, "partial OutcomeUnknown reply must produce danger warning banner")
  assert.equal(unkPartial!.kind, "outcome_unknown")
  assert.equal(unkPartial!.suppressRetry, true)
  assert.match(unkPartial!.detail, /检查页面/)
  assert.match(unkPartial!.detail, /勿自动重试/)

  const unkEmpty = interruptionNotice(hostHistory[2]!)
  assert.ok(unkEmpty, "empty OutcomeUnknown reply without explicit boolean flag must still detect OutcomeUnknown")
  assert.equal(unkEmpty!.kind, "outcome_unknown")
  assert.equal(unkEmpty!.suppressRetry, true)

  assert.equal(hostHistory[3]!.interrupted, undefined)
  assert.equal(hostHistory[3]!.error, undefined)
  assert.equal(interruptionNotice(hostHistory[3]!), null)
})

test("R16-P1-09: unrelated same-thread run events and ID-less errors never consume another view's unaccepted delayed draft", () => {
  const tid = "thread-two-view"
  const idA = newTempUserMessageId(tid)
  const idB = newTempUserMessageId(tid)

  let viewA: AgentState = {
    ...initialState,
    threads: [{ id: tid, title: "TwoView" } as never],
    activeThreadId: tid,
    messages: [],
  }
  // View A registers delayed primary send `idA` with provenance (waiting on async `pinCurrentPage`).
  viewA = agentReducer(viewA, {
    type: "SET_PENDING_CHAT_SEND",
    send: { id: idA, threadId: tid, text: "分析当前页保密草稿", primary: true, privateMaterial: true, sourceTaints: 3 },
  })
  // Even SW optimistic echo (temp id `idA`, NO durable id / NO `client_message_id`) does NOT retire `pendingChatSends[idA]`.
  viewA = agentReducer(viewA, {
    type: "ADD_MESSAGE",
    source: "chat.user",
    message: { id: idA, thread_id: tid, role: "user", content: "分析当前页保密草稿", created_at: "2026-12-19T00:00:00.000Z" },
  })
  assert.ok(viewA.pendingChatSends[idA], "optimistic SW temp echo must not retire unaccepted primary draft")

  // View B starts a separate run on the same thread; View A receives B's durable chat.user, tool.start, chat.token, chat.reasoning, ID-less chat.error!
  viewA = agentReducer(viewA, {
    type: "ADD_MESSAGE",
    source: "chat.user",
    message: { id: "u-durable-b", client_message_id: idB, thread_id: tid, role: "user", content: "View B 问题", created_at: "2026-12-19T00:00:01.000Z" },
  })
  viewA = agentReducer(viewA, {
    type: "RECEIVE_THREAD_STREAM",
    threadId: tid,
    event: {
      type: "tool.start",
      browser: true,
      fallback: { id: "mid-b", thread_id: tid, role: "assistant", content: "", created_at: "2026-12-19T00:00:02.000Z" },
      tool: {
        id: "tc-b-1",
        thread_id: tid,
        role: "tool",
        content: "",
        created_at: "2026-12-19T00:00:02.000Z",
        tool_calls: [{ id: "tc-b-1", tool_name: "list_tabs", params: {}, result: null, status: "running" }],
      },
    },
  })
  viewA = agentReducer(viewA, { type: "RECEIVE_THREAD_STREAM", threadId: tid, event: { type: "chat.token", content: "B 输出中" } })
  viewA = agentReducer(viewA, { type: "RECEIVE_THREAD_STREAM", threadId: tid, event: { type: "chat.reasoning", content: "B 思考中", retrying: false } })
  viewA = agentReducer(viewA, {
    type: "RECEIVE_THREAD_STREAM",
    threadId: tid,
    event: { type: "chat.error", standby: null, message: { id: "err-uncorr", thread_id: tid, role: "assistant", content: "网络波动", created_at: "2026-12-19T00:00:03.000Z" } },
  })
  assert.ok(viewA.pendingChatSends[idA], "R16-P1-09: View B stream events and ID-less error MUST NOT wipe View A's unaccepted draft")

  // View A's delayed request hits host and receives correlated `run_active` error with `requestId: idA`!
  viewA = agentReducer(viewA, {
    type: "RECEIVE_THREAD_STREAM",
    threadId: tid,
    event: { type: "chat.error", requestId: idA, preserveBusy: true, standby: null, message: null },
  })
  assert.equal(viewA.pendingChatSends[idA], undefined)
  assert.equal(viewA.messages.some(m => m.id === idA), false, "rejected temp bubble must be removed")
  assert.equal(viewA.composerRestores.length, 1, "View A MUST restore its rejected delayed draft")
  assert.equal(viewA.composerRestores[0]?.text, "分析当前页保密草稿")
  assert.equal(viewA.composerRestores[0]?.privateMaterial, true)
  assert.equal(viewA.composerRestores[0]?.sourceTaints, 3)

  // Positive control: durable host `chat.user` carrying `client_message_id === idOk` cleanly retires `pendingChatSends[idOk]`.
  const idOk = newTempUserMessageId(tid)
  let okView = agentReducer(viewA, {
    type: "SET_PENDING_CHAT_SEND",
    send: { id: idOk, threadId: tid, text: "可接受草稿", primary: true },
  })
  okView = agentReducer(okView, {
    type: "ADD_MESSAGE",
    source: "chat.user",
    message: { id: "u-durable-ok", client_message_id: idOk, thread_id: tid, role: "user", content: "可接受草稿", created_at: "2026-12-19T00:00:04.000Z" },
  })
  assert.equal(okView.pendingChatSends[idOk], undefined, "durable chat.user acceptance must retire matching pending send")
})

test("R16-P2-01: tool rows drop on reply regeneration and anchor to new background user turns across views", () => {
  // 1. Regeneration: `[U1, T1, A1]` hydrated with `[U1, A2]` (`A2 !== A1`) MUST drop `T1`,
  //    while hydrating with the SAME `[U1, A1]` keeps `T1`!
  const existing = [
    { id: "u1", thread_id: "t-regen", role: "user" as const, content: "查天气", created_at: "2026-12-19T00:00:00.000Z" },
    {
      id: "t1",
      thread_id: "t-regen",
      role: "tool" as const,
      content: "",
      created_at: "2026-12-19T00:00:01.000Z",
      tool_calls: [{ id: "t1", tool_name: "web_search", params: {}, result: { success: true }, status: "success" as const }],
    },
    { id: "a1", thread_id: "t-regen", role: "assistant" as const, content: "旧回答", created_at: "2026-12-19T00:00:02.000Z" },
  ]
  const regenerated = mergeHydratedMessages(existing, [
    { id: "u1", thread_id: "t-regen", role: "user", content: "查天气", created_at: "2026-12-19T00:00:00.000Z" },
    { id: "a2", thread_id: "t-regen", role: "assistant", content: "重新生成的回答", created_at: "2026-12-19T00:00:05.000Z" },
  ])
  assert.deepEqual(
    regenerated.map(m => m.id),
    ["u1", "a2"],
    "R16-P2-01: stale tool row from A1 MUST NOT survive under regenerated reply A2",
  )
  const sameReply = mergeHydratedMessages(existing, [
    { id: "u1", thread_id: "t-regen", role: "user", content: "查天气", created_at: "2026-12-19T00:00:00.000Z" },
    { id: "a1", thread_id: "t-regen", role: "assistant", content: "旧回答", created_at: "2026-12-19T00:00:02.000Z" },
  ])
  assert.deepEqual(
    sameReply.map(m => m.id),
    ["u1", "t1", "a1"],
    "R16-P2-01 positive control: tool row stays anchored when hydrated reply ID matches A1",
  )

  // 2. Two-view background new turn: View A caches `[u1, a1]` on `t-bg`, switches to `t-other`,
  //    then View B starts durable `u2` + `tc-u2` on `t-bg`. Switching back + hydration MUST anchor `tc-u2` to `u2`, NOT `u1`!
  let viewA: AgentState = {
    ...initialState,
    threads: [{ id: "t-bg", title: "BG" } as never, { id: "t-other", title: "Other" } as never],
    activeThreadId: "t-bg",
    messages: [
      { id: "u1", thread_id: "t-bg", role: "user", content: "第一轮", created_at: "2026-12-19T00:00:00.000Z" },
      { id: "a1", thread_id: "t-bg", role: "assistant", content: "第一轮答复", created_at: "2026-12-19T00:00:01.000Z" },
    ],
  }
  viewA = selectThread(viewA, "t-other")
  // Durable `chat.user` for View B's new turn arrives on cached background thread `t-bg`!
  viewA = agentReducer(viewA, {
    type: "ADD_MESSAGE",
    source: "chat.user",
    message: { id: "u2", client_message_id: "tmp-b-2", thread_id: "t-bg", role: "user", content: "第二轮", created_at: "2026-12-19T00:00:10.000Z" },
  })
  viewA = agentReducer(viewA, {
    type: "RECEIVE_THREAD_STREAM",
    threadId: "t-bg",
    event: {
      type: "tool.start",
      browser: true,
      fallback: { id: "mid-bg-2", thread_id: "t-bg", role: "assistant", content: "", created_at: "2026-12-19T00:00:11.000Z" },
      tool: {
        id: "tc-u2",
        thread_id: "t-bg",
        role: "tool",
        content: "",
        created_at: "2026-12-19T00:00:11.000Z",
        tool_calls: [{ id: "tc-u2", tool_name: "list_tabs", params: {}, result: null, status: "running" }],
      },
    },
  })
  viewA = selectThread(viewA, "t-bg")
  viewA = agentReducer(viewA, {
    type: "SET_MESSAGES",
    threadId: "t-bg",
    runStatus: "llm",
    messages: [
      { id: "u1", thread_id: "t-bg", role: "user", content: "第一轮", created_at: "2026-12-19T00:00:00.000Z" },
      { id: "a1", thread_id: "t-bg", role: "assistant", content: "第一轮答复", created_at: "2026-12-19T00:00:01.000Z" },
      { id: "u2", thread_id: "t-bg", role: "user", content: "第二轮", created_at: "2026-12-19T00:00:10.000Z" },
      { id: "a2", thread_id: "t-bg", role: "assistant", content: "", created_at: "2026-12-19T00:00:11.000Z" },
    ],
  })
  assert.deepEqual(
    viewA.messages.map(m => m.id),
    ["u1", "a1", "u2", "tc-u2", "a2"],
    "R16-P2-01: background tool started on another view's new user turn MUST anchor to u2, never u1",
  )
})

test("R17-P1-11: MessageRow memo comparator detects newly hydrated interruption / OutcomeUnknown / honesty changes", () => {
  const baseProps = {
    activeThreadId: "t-memo",
    sendShortcut: "Enter",
    isLast: true,
    reasoningFolded: false,
    showReasoningMode: "auto_live",
    exportIncludeReasoning: false,
  }
  const initialMsg = {
    id: "a-empty",
    thread_id: "t-memo",
    role: "assistant" as const,
    content: "",
    created_at: "2026-12-19T00:00:00.000Z",
  }
  assert.equal(
    areMessageRowPropsEqual(
      { ...baseProps, msg: initialMsg },
      { ...baseProps, msg: { ...initialMsg } },
    ),
    true,
    "identical message props should still short-circuit memo re-render",
  )
  // Hydrated OutcomeUnknown on same ID and same empty content MUST bust React.memo
  assert.equal(
    areMessageRowPropsEqual(
      { ...baseProps, msg: initialMsg },
      {
        ...baseProps,
        msg: {
          ...initialMsg,
          interrupted: true,
          outcome_unknown: true,
          error: "操作未取得可信终态回执，请人工检查页面，勿自动重试",
        },
      },
    ),
    false,
    "R17-P1-11: hydrated interrupted/outcome_unknown/error MUST trigger MessageRow re-render",
  )
  // Individual flags alone must also bust memo
  assert.equal(
    areMessageRowPropsEqual(
      { ...baseProps, msg: initialMsg },
      { ...baseProps, msg: { ...initialMsg, interrupted: true } },
    ),
    false,
  )
  assert.equal(
    areMessageRowPropsEqual(
      { ...baseProps, msg: initialMsg },
      { ...baseProps, msg: { ...initialMsg, error: "upstream_502" } },
    ),
    false,
  )
  assert.equal(
    areMessageRowPropsEqual(
      { ...baseProps, msg: initialMsg },
      { ...baseProps, msg: { ...initialMsg, truncated: true, finish_reason: "length" } },
    ),
    false,
  )
})

test("R17-P1-12: queued/steered ACK and disconnects preserve drafts + taints until durable acceptance or failure", () => {
  // 1. Queued/steered send stays in pendingChatSends through `chat.enqueued` / `chat.steered`,
  //    so predecessor failure (`queued_predecessor_failed`) restores draft + taints!
  const queuedId = newTempUserMessageId("t-q")
  let state: AgentState = {
    ...initialState,
    connectionState: "connected",
    activeThreadId: "t-q",
    threadBusyById: { "t-q": true },
  }
  state = agentReducer(state, {
    type: "SET_PENDING_CHAT_SEND",
    send: {
      id: queuedId,
      threadId: "t-q",
      text: "排队中的机密跟进指令",
      privateMaterial: true,
      sourceTaints: 6,
    },
  })
  // Host sends `chat.enqueued` -> MARK_PENDING_CHAT_SEND_QUEUED (does NOT delete pending entry!)
  state = agentReducer(state, { type: "MARK_PENDING_CHAT_SEND_QUEUED", id: queuedId })
  assert.equal(state.pendingChatSends[queuedId]?.queued, true)
  // Predecessor run fails -> host `cancel_queue` sends correlated `chat.error(queued_predecessor_failed)`
  state = agentReducer(state, {
    type: "RECEIVE_THREAD_STREAM",
    threadId: "t-q",
    event: {
      type: "chat.error",
      requestId: queuedId,
      standby: null,
      preserveBusy: true,
      message: {
        id: "err-q",
        thread_id: "t-q",
        role: "assistant",
        content: "上一轮未完成，排队消息已取消",
        created_at: "2026-12-19T00:00:02.000Z",
      },
    },
  })
  assert.equal(state.pendingChatSends[queuedId], undefined)
  assert.equal(state.composerRestores.length, 1)
  assert.equal(state.composerRestores[0]?.text, "排队中的机密跟进指令")
  assert.equal(state.composerRestores[0]?.privateMaterial, true)
  assert.equal(state.composerRestores[0]?.sourceTaints, 6)

  // 2. Disconnect before durable acceptance: unaccepted send is preserved across disconnect
  //    and reconciled on reconnect `SET_MESSAGES`:
  //    - unpersisted send -> restored with taints AND ghost temp bubble removed
  //    - durably persisted send -> retired cleanly WITHOUT duplicate restore
  const lostId = newTempUserMessageId("t-dc")
  const persistedId = newTempUserMessageId("t-dc")
  let dcState: AgentState = {
    ...initialState,
    connectionState: "connected",
    activeThreadId: "t-dc",
    messages: [
      { id: persistedId, thread_id: "t-dc", role: "user", content: "已落库消息", created_at: "2026-12-19T00:00:01.000Z" },
      { id: lostId, thread_id: "t-dc", role: "user", content: "断连丢失草稿", created_at: "2026-12-19T00:00:02.000Z" },
    ],
  }
  dcState = agentReducer(dcState, {
    type: "SET_PENDING_CHAT_SEND",
    send: { id: persistedId, threadId: "t-dc", text: "已落库消息", primary: true, privateMaterial: true, sourceTaints: 2 },
  })
  dcState = agentReducer(dcState, {
    type: "SET_PENDING_CHAT_SEND",
    send: { id: lostId, threadId: "t-dc", text: "断连丢失草稿", primary: true, privateMaterial: true, sourceTaints: 4 },
  })
  // Disconnect MUST NOT wipe pendingChatSends — it marks them disconnected for reconnect reconciliation.
  dcState = agentReducer(dcState, { type: "SET_CONNECTION", state: "disconnected" })
  assert.equal(dcState.pendingChatSends[persistedId]?.disconnected, true)
  assert.equal(dcState.pendingChatSends[lostId]?.disconnected, true)
  // Reconnect + authoritative history hydration contains ONLY `persistedId`, NOT `lostId`.
  dcState = agentReducer(dcState, { type: "SET_CONNECTION", state: "connected" })
  dcState = agentReducer(dcState, {
    type: "SET_MESSAGES",
    threadId: "t-dc",
    runStatus: "idle",
    messages: [
      {
        id: "srv-user-1",
        client_message_id: persistedId,
        thread_id: "t-dc",
        role: "user",
        content: "已落库消息",
        created_at: "2026-12-19T00:00:01.000Z",
      },
    ],
  })
  assert.deepEqual(Object.keys(dcState.pendingChatSends), [])
  assert.deepEqual(
    dcState.messages.map(m => m.id),
    ["srv-user-1"],
    "R17-P1-12: unpersisted ghost temp bubble must be removed on reconnect reconciliation",
  )
  assert.equal(dcState.composerRestores.length, 1, "only the unpersisted draft should be restored")
  assert.equal(dcState.composerRestores[0]?.id, lostId)
  assert.equal(dcState.composerRestores[0]?.text, "断连丢失草稿")
  assert.equal(dcState.composerRestores[0]?.privateMaterial, true)
  assert.equal(dcState.composerRestores[0]?.sourceTaints, 4)
})

test("R17-P2-01: mergeHydratedMessages drops stale tool T when [U, A1, T] regenerates to [U, A2]", () => {
  // Mid-run hydrated layout `[U, A1, T]` where assistant `A1` precedes tool row `T`!
  const existing = [
    { id: "u1", thread_id: "t-r2", role: "user" as const, content: "帮我查资料", created_at: "2026-12-19T00:00:00.000Z" },
    { id: "a1", thread_id: "t-r2", role: "assistant" as const, content: "旧回复", created_at: "2026-12-19T00:00:01.000Z" },
    {
      id: "t-stale",
      thread_id: "t-r2",
      role: "tool" as const,
      content: "",
      created_at: "2026-12-19T00:00:02.000Z",
      tool_calls: [{ id: "tc-stale", tool_name: "web_search", params: {}, result: { success: true }, status: "success" as const }],
    },
  ]
  const regenerated = mergeHydratedMessages(existing, [
    { id: "u1", thread_id: "t-r2", role: "user", content: "帮我查资料", created_at: "2026-12-19T00:00:00.000Z" },
    { id: "a2", thread_id: "t-r2", role: "assistant", content: "全新回复", created_at: "2026-12-19T00:00:05.000Z" },
  ])
  assert.deepEqual(
    regenerated.map(m => m.id),
    ["u1", "a2"],
    "R17-P2-01: stale tool row after A1 in `[U, A1, T]` MUST be dropped when regenerated to `[U, A2]`",
  )
  // Positive control: same reply `A1` refreshed keeps `t-stale`
  const sameReply = mergeHydratedMessages(existing, [
    { id: "u1", thread_id: "t-r2", role: "user", content: "帮我查资料", created_at: "2026-12-19T00:00:00.000Z" },
    { id: "a1", thread_id: "t-r2", role: "assistant", content: "旧回复", created_at: "2026-12-19T00:00:01.000Z" },
  ])
  assert.deepEqual(
    sameReply.map(m => m.id),
    ["u1", "t-stale", "a1"],
    "R17-P2-01 positive control: tool row stays when hydrated reply still matches A1",
  )
})

test("R17-P2-02: live chat.aborted and chat.error preserve structured outcome_unknown and warning", () => {
  const abortedMsg = buildChatAbortedMessage(
    {
      stopped: true,
      cancelled: 0,
      outcome_unknown: true,
      warning: "操作已发出但未确认终态，请人工检查页面，勿自动重试。",
    },
    "t-live",
    "abort-1",
  )
  assert.equal(abortedMsg.outcome_unknown, true)
  assert.equal(abortedMsg.interrupted, true)
  const abortBanner = interruptionNotice(abortedMsg)
  assert.equal(abortBanner?.kind, "outcome_unknown")
  assert.equal(abortBanner?.suppressRetry, true)

  const errMsg = buildChatErrorMessage(
    {
      error: "network_timeout",
      outcome_unknown: true,
    },
    "t-live",
    "err-1",
  )
  assert.equal(errMsg.outcome_unknown, true)
  assert.equal(errMsg.interrupted, true)
  const errBanner = interruptionNotice(errMsg)
  assert.equal(errBanner?.kind, "outcome_unknown")
  assert.equal(errBanner?.suppressRetry, true)

  // Plain abort without outcome_unknown does not attach spurious outcome_unknown flag
  const plainAbort = buildChatAbortedMessage({ stopped: true }, "t-live", "abort-plain")
  assert.equal(plainAbort.outcome_unknown, undefined)
  assert.equal(plainAbort.interrupted, undefined)
})

test("R17-P2-08: upload clear sequence is thread/owner-scoped and mismatched same-thread errors do not consume wrong pending upload", () => {
  // 1. Background / other-view `file.uploaded` on thread-b must NOT bump thread-a's clear counter
  //    and an upload NOT owned by this view (`pendingUploads["thread-b"]` absent) must NOT clear selected files!
  let state: AgentState = {
    ...initialState,
    activeThreadId: "thread-a",
    pendingUploads: {
      "thread-a": {
        messageId: "up-a-1",
        composerText: "线程A的机密附件说明",
        privateMaterial: true,
        sourceTaints: 2,
      },
    },
    composerUploadClearSeq: 0,
    composerUploadClearByThread: {},
  }
  // Foreign view finishes upload on thread-b (this view has no pendingUpload for thread-b)
  state = reduceThreadStream(state, "thread-b", { type: "file.uploaded", requestId: "up-b-foreign" })
  assert.equal(state.composerUploadClearSeq, 0, "foreign view upload must not increment clear seq")
  assert.equal(state.composerUploadClearByThread?.["thread-a"] ?? 0, 0)
  assert.equal(state.composerUploadClearByThread?.["thread-b"] ?? 0, 0)

  // 2. Same-thread `file.upload_error` with mismatched `requestId` must NOT consume `up-a-1`!
  state = reduceThreadStream(state, "thread-a", {
    type: "file.upload_error",
    requestId: "up-a-other-view",
    message: {
      id: "err-other",
      thread_id: "thread-a",
      role: "assistant",
      content: "❌ 另一视图上传失败",
      created_at: "2026-12-19T00:00:03.000Z",
    },
  })
  assert.equal(
    state.pendingUploads["thread-a"]?.messageId,
    "up-a-1",
    "R17-P2-08: foreign same-thread upload error MUST NOT consume this view's pending upload",
  )
  assert.equal(state.composerRestores.length, 0)

  // 3. Matching `file.uploaded` for `up-a-1` bumps ONLY `thread-a`'s clear counter!
  state = reduceThreadStream(state, "thread-a", { type: "file.uploaded", requestId: "up-a-1" })
  assert.equal(state.pendingUploads["thread-a"], undefined)
  assert.equal(state.composerUploadClearByThread?.["thread-a"], 1)
  assert.equal(state.composerUploadClearByThread?.["thread-b"] ?? 0, 0)

  // 4. `CLEAR_PENDING_UPLOAD` with mismatched `messageId` does NOT erase a newer upload entry!
  state = agentReducer(state, {
    type: "SET_PENDING_UPLOAD",
    threadId: "thread-a",
    messageId: "up-a-2",
    composerText: "新附件",
  })
  state = agentReducer(state, {
    type: "CLEAR_PENDING_UPLOAD",
    threadId: "thread-a",
    messageId: "up-a-1",
  })
  assert.equal(state.pendingUploads["thread-a"]?.messageId, "up-a-2")
})

test("R18-P1-07: fast reconnect via OBSERVE_CODING_HISTORY_CONNECTION clears busy/stream state and reconciles deferred queued drafts", () => {
  // 1. Short disconnect between status polls only dispatches OBSERVE_CODING_HISTORY_CONNECTION
  const lostId = newTempUserMessageId("t-fast")
  let state: AgentState = {
    ...initialState,
    connectionState: "connected",
    activeThreadId: "t-fast",
    isProcessing: true,
    processingStatus: "思考中",
    streamingContent: "半截流式内容",
    streamingReasoning: "半截推理",
    threadBusyById: { "t-fast": true },
    messages: [
      { id: lostId, thread_id: "t-fast", role: "user", content: "快断草稿", created_at: "2026-12-19T00:00:01.000Z" },
    ],
    pendingChatSends: {
      [lostId]: {
        id: lostId,
        threadId: "t-fast",
        text: "快断草稿",
        primary: true,
        privateMaterial: true,
        sourceTaints: 2,
      },
    },
  }
  state = agentReducer(state, { type: "OBSERVE_CODING_HISTORY_CONNECTION", state: "disconnected" })
  assert.equal(state.pendingChatSends[lostId]?.disconnected, true)

  // Fast reconnect between 3s polls: authoritative idle `SET_MESSAGES` clears sticky
  // `isProcessing` / `streamingContent` / `streamingReasoning` / `threadBusyById` AND restores the draft!
  state = agentReducer(state, { type: "OBSERVE_CODING_HISTORY_CONNECTION", state: "connected" })
  state = agentReducer(state, {
    type: "SET_MESSAGES",
    threadId: "t-fast",
    runStatus: "idle",
    messages: [],
  })
  assert.equal(state.isProcessing, false, "R18-P1-07: idle SET_MESSAGES must clear isProcessing")
  assert.equal(state.streamingContent, "")
  assert.equal(state.streamingReasoning, "")
  assert.equal(
    deriveThreadBusy({
      streaming: Boolean(state.streamingContent || state.streamingReasoning),
      isProcessing: state.isProcessing,
      runningToolCount: 0,
      mapBusy: Boolean(state.threadBusyById["t-fast"]),
    }),
    false,
    "R18-P1-07: deriveThreadBusy must be false after fast reconnect + idle hydration",
  )
  assert.equal(state.composerRestores.length, 1)
  assert.equal(state.composerRestores[0]?.text, "快断草稿")
  assert.equal(state.composerRestores[0]?.sourceTaints, 2)

  // 2. Deferred queued draft (kept during `runStatus: "llm"` hydration) MUST reconcile when owning run finishes!
  const qId = newTempUserMessageId("t-defer")
  let qState: AgentState = {
    ...initialState,
    connectionState: "connected",
    activeThreadId: "t-defer",
    threadBusyById: { "t-defer": true },
    pendingChatSends: {
      [qId]: {
        id: qId,
        threadId: "t-defer",
        text: "排队延期恢复草稿",
        queued: true,
        disconnected: true,
        privateMaterial: true,
        sourceTaints: 4,
      },
    },
  }
  qState = agentReducer(qState, {
    type: "SET_MESSAGES",
    threadId: "t-defer",
    runStatus: "llm",
    messages: [],
  })
  assert.equal(qState.pendingChatSends[qId]?.queued, true, "deferred while runStatus === llm")
  // Owning run terminates -> deferred disconnected queued draft MUST be restored!
  qState = agentReducer(qState, {
    type: "RECEIVE_THREAD_STREAM",
    threadId: "t-defer",
    event: {
      type: "chat.done",
      roundLimit: false,
      message: {
        id: "a-done",
        thread_id: "t-defer",
        role: "assistant",
        content: "前序任务完成",
        created_at: "2026-12-19T00:00:10.000Z",
      },
    },
  })
  assert.equal(qState.pendingChatSends[qId], undefined)
  assert.equal(qState.composerRestores.length, 1)
  assert.equal(qState.composerRestores[0]?.text, "排队延期恢复草稿")
  assert.equal(qState.composerRestores[0]?.privateMaterial, true)
  assert.equal(qState.composerRestores[0]?.sourceTaints, 4)
})

test("R18-P1-08: staged attachments are strictly scoped by thread and generation across switches, async ingest, and background clears", () => {
  const fileA = { name: "secret-a.pdf", type: "application/pdf", size: 1200, content: "AAAA" }
  const fileB = { name: "public-b.png", type: "image/png", size: 800, content: "BBBB" }
  let att = createThreadAttachmentState({})

  // 1. Stage fileA in thread-a -> switching to thread-b sees [] (never thread-a's files!)
  att = setFilesForThread(att, attachmentOwnerKey("thread-a"), [fileA])
  assert.deepEqual(filesForThread(att, "thread-a").map(f => f.name), ["secret-a.pdf"])
  assert.deepEqual(filesForThread(att, "thread-b"), [], "R18-P1-08: thread-b must NEVER inherit thread-a's staged files")

  // 2. Async file read started in thread-a completes AFTER user switches to thread-b and stages fileB in thread-b
  const ownerA = attachmentOwnerKey("thread-a")
  const genA = generationForThread(att, "thread-a")
  att = setFilesForThread(att, attachmentOwnerKey("thread-b"), [fileB])
  const lateFileA = { name: "late-a.txt", type: "text/plain", size: 50, content: "TATE" }
  const appended = appendFilesForThread(att, ownerA, genA, [lateFileA])
  assert.ok(appended)
  att = appended!.state
  assert.deepEqual(
    filesForThread(att, "thread-b").map(f => f.name),
    ["public-b.png"],
    "R18-P1-08: late async read from thread-a must NEVER leak into thread-b",
  )
  assert.deepEqual(filesForThread(att, "thread-a").map(f => f.name), ["secret-a.pdf", "late-a.txt"])

  // 3. Background upload ack for thread-a clears ONLY thread-a (never thread-b), AND bumps genA so stale reads drop!
  const staleGenA = generationForThread(att, "thread-a")
  att = reconcileUploadClears(att, { "thread-a": 1 })
  assert.deepEqual(filesForThread(att, "thread-a"), [], "acked thread-a bucket cleared")
  assert.deepEqual(
    filesForThread(att, "thread-b").map(f => f.name),
    ["public-b.png"],
    "R18-P1-08: thread-a ack MUST NOT clear thread-b's staged files",
  )
  assert.equal(
    appendFilesForThread(att, ownerA, staleGenA, [{ name: "stale.txt", type: "text/plain", size: 1, content: "X" }]),
    null,
    "R18-P1-08: async read predating upload ack must be dropped by generation check",
  )
})

test("R18-P1-09 & R18-P2-01: disconnected uploads reconcile caption/provenance on reconnect and multipart upload_id isolates foreign errors", async () => {
  // 1. Disconnect during attachment parsing -> reconnect SET_MESSAGES without durable echo restores caption + provenance
  //    AND retires ghost bubble while preserving staged files (does NOT bump composerUploadClearByThread).
  const upMsgId = newTempUserMessageId("t-up")
  const upUid = "11111111-2222-4333-8444-555555555555"
  let state: AgentState = {
    ...initialState,
    connectionState: "connected",
    activeThreadId: "t-up",
    messages: [
      { id: upMsgId, thread_id: "t-up", role: "user", content: "机密财报附件\n📎 q4.pdf", created_at: "2026-12-19T00:00:01.000Z" },
    ],
  }
  state = agentReducer(state, {
    type: "SET_PENDING_UPLOAD",
    threadId: "t-up",
    messageId: upMsgId,
    uploadId: upUid,
    composerText: "机密财报附件",
    privateMaterial: true,
    sourceTaints: 6,
  })
  // Foreign multipart error with DIFFERENT uploadId and NO requestId MUST NOT consume our pending upload (`R18-P2-01`)!
  state = reduceThreadStream(state, "t-up", {
    type: "file.upload_error",
    uploadId: "99999999-8888-4777-8666-555555555555",
    message: {
      id: "foreign-mp-err",
      thread_id: "t-up",
      role: "assistant",
      content: "❌ 另一视图分片超时",
      created_at: "2026-12-19T00:00:02.000Z",
    },
  })
  assert.equal(state.pendingUploads["t-up"]?.messageId, upMsgId, "R18-P2-01: foreign multipart error must not consume active upload")

  // Disconnect during parsing -> marks pendingUpload disconnected
  state = agentReducer(state, { type: "SET_CONNECTION", state: "disconnected" })
  assert.equal(state.pendingUploads["t-up"]?.disconnected, true)
  // Reconnect + authoritative history without upMsgId -> restores caption + taints & drops ghost bubble!
  state = agentReducer(state, { type: "SET_CONNECTION", state: "connected" })
  state = agentReducer(state, {
    type: "SET_MESSAGES",
    threadId: "t-up",
    runStatus: "idle",
    messages: [],
  })
  assert.equal(state.pendingUploads["t-up"], undefined)
  assert.deepEqual(state.messages, [], "R18-P1-09: ghost optimistic upload bubble must be retired")
  assert.equal(state.composerUploadClearByThread?.["t-up"] ?? 0, 0, "staged files stay preserved for manual retry")
  assert.equal(state.composerRestores.length, 1)
  assert.equal(state.composerRestores[0]?.text, "机密财报附件")
  assert.equal(state.composerRestores[0]?.privateMaterial, true)
  assert.equal(state.composerRestores[0]?.sourceTaints, 6)

  // 2. Verify sendComposerUpload stamps client_message_id + id + upload_id on multipart frames!
  const sentFrames: Array<Record<string, unknown>> = []
  const bigContent = "A".repeat(10 * 1024 * 1024)
  await sendComposerUpload(
    {
      type: "file.upload",
      threadId: "t-mp",
      clientMessageId: "cid-mp-1",
      uploadId: upUid,
      files: [{ content: bigContent }],
    },
    async (frame) => {
      sentFrames.push(frame as Record<string, unknown>)
      return { ok: true }
    },
  )
  const parts = sentFrames.filter(f => f.type === "file.upload.part")
  assert.ok(parts.length > 0, "multipart upload should split >9MiB payload into parts")
  assert.equal(parts[0]?.upload_id, upUid)
  assert.equal(parts[0]?.client_message_id, "cid-mp-1")
  assert.equal(parts[0]?.id, "cid-mp-1")
})

test("R18-P2-02 & R18-P2-03: ARTICLE_UNCONFIRMED triggers outcome_unknown notice and inactive aborted [U,T] drops stale T on regen [U,A2]", () => {
  // R18-P2-02: ARTICLE_UNCONFIRMED wording must map to outcome_unknown + suppressRetry
  const notice = interruptionNotice({
    role: "assistant",
    interrupted: true,
    error: "未确认外站文档是否已打开。请检查 Chrome 后台标签页，手动关闭不需要的页面，勿重复操作。",
  })
  assert.equal(notice?.kind, "outcome_unknown")
  assert.equal(notice?.suppressRetry, true)

  // R18-P2-03: Inactive background thread has cached `[U, T_succeeded]` with NO assistant row,
  // receives `chat.aborted` while inactive, then switches back and hydrates regenerated `[U, A2]`!
  let state: AgentState = {
    ...initialState,
    activeThreadId: "t-other",
    messagesByThreadId: {
      "t-bg": [
        { id: "u1", thread_id: "t-bg", role: "user", content: "查资料", created_at: "2026-12-19T00:00:00.000Z" },
        {
          id: "t-stale-ok",
          thread_id: "t-bg",
          role: "tool",
          content: "",
          created_at: "2026-12-19T00:00:01.000Z",
          tool_calls: [{ id: "tc-1", tool_name: "web_search", params: {}, result: { success: true }, status: "success" }],
        },
      ],
    },
    threadBusyById: { "t-bg": true },
  }
  state = reduceThreadStream(state, "t-bg", {
    type: "chat.aborted",
    clearBusy: true,
    message: { id: "ab-bg", thread_id: "t-bg", role: "assistant", content: "⏹ 已停止生成", created_at: "2026-12-19T00:00:02.000Z" },
  })
  state = selectThread(state, "t-bg")
  state = agentReducer(state, {
    type: "SET_MESSAGES",
    threadId: "t-bg",
    runStatus: "idle",
    messages: [
      { id: "u1", thread_id: "t-bg", role: "user", content: "查资料", created_at: "2026-12-19T00:00:00.000Z" },
      { id: "a2", thread_id: "t-bg", role: "assistant", content: "重新生成的干净回答", created_at: "2026-12-19T00:00:05.000Z" },
    ],
  })
  assert.deepEqual(
    state.messages.map(m => m.id),
    ["u1", "a2"],
    "R18-P2-03: transient tool row from an inactive aborted assistant-less turn MUST NOT attach to regenerated A2",
  )
})

test("R19-P1-01, R19-P1-08, R19-P2-01, R19-P2-02: inline upload omits upload_id, chat.error preserves durable message_id, live upload blocks idle unlock, send bumps ingest gen", async () => {
  // 1. R19-P1-01: Ordinary small inline upload with App-supplied uploadId MUST strip uploadId
  //    at BOTH sendComposerUpload AND buildUploadWireFrame so Rust never sees `files` + `upload_id`!
  const inlineFrames: Array<Record<string, unknown>> = []
  await sendComposerUpload(
    {
      type: "file.upload",
      threadId: "t-inline",
      message: "请看小附件",
      clientMessageId: "cid-inline-1",
      uploadId: "11111111-1111-4111-8111-111111111111",
      files: [{ content: "aGVsbG8=" }],
    },
    async (frame) => {
      inlineFrames.push(frame as Record<string, unknown>)
      return { ok: true }
    },
  )
  assert.equal(inlineFrames.length, 1)
  assert.equal("uploadId" in inlineFrames[0]!, false, "R19-P1-01: sendComposerUpload must strip uploadId on inline path")
  const wireInline = buildUploadWireFrame({
    threadId: "t-inline",
    message: "请看小附件",
    clientMessageId: "cid-inline-1",
    uploadId: "11111111-1111-4111-8111-111111111111",
    files: [{ name: "note.txt", type: "text/plain", size: 5, content: "aGVsbG8=" }],
  }) as Record<string, unknown>
  assert.equal("upload_id" in wireInline, false, "R19-P1-01: buildUploadWireFrame must never emit upload_id alongside files")
  assert.equal(Array.isArray(wireInline.files), true)

  const wireMultipart = buildUploadWireFrame({
    threadId: "t-mp",
    message: "大附件",
    clientMessageId: "cid-mp-2",
    uploadId: "22222222-2222-4222-8222-222222222222",
    partCount: 11,
  }) as Record<string, unknown>
  assert.equal(wireMultipart.upload_id, "22222222-2222-4222-8222-222222222222")
  assert.equal(wireMultipart.part_count, 11)
  assert.equal("files" in wireMultipart, false, "R19-P1-01: multipart completion wire frame must not include files")

  // 2. R19-P1-08: Ordinary chat.error & chat.aborted preserve host durable `message_id` for immediate Regenerate!
  const errRow = buildChatErrorMessage(
    { message_id: "durable-assistant-msg-99", error: "上游超时" },
    "t-regen",
  )
  assert.equal(
    errRow.id,
    "durable-assistant-msg-99",
    "R19-P1-08: buildChatErrorMessage must preserve durable host message_id",
  )
  const abortRow = buildChatAbortedMessage(
    { message_id: "durable-abort-msg-100", stopped: true },
    "t-regen",
  )
  assert.equal(
    abortRow.id,
    "durable-abort-msg-100",
    "R19-P1-08: buildChatAbortedMessage must preserve durable host message_id",
  )

  // 3. R19-P2-01: Reselecting a thread during active connected multipart parsing (history reports idle)
  //    MUST NOT unlock the composer or drop an unacknowledged pending upload's caption!
  let state: AgentState = {
    ...initialState,
    connectionState: "connected",
    activeThreadId: "t-parse",
    isProcessing: true,
    threadBusyById: { "t-parse": true },
  }
  state = agentReducer(state, {
    type: "SET_PENDING_UPLOAD",
    threadId: "t-parse",
    messageId: "temp-up-1",
    uploadId: "33333333-3333-4333-8333-333333333333",
    composerText: "第一份机密文档",
    privateMaterial: true,
    sourceTaints: 2,
  })
  state = agentReducer(state, {
    type: "SET_MESSAGES",
    threadId: "t-parse",
    runStatus: "idle",
    messages: [],
  })
  assert.equal(
    state.threadBusyById["t-parse"],
    true,
    "R19-P2-01: thread must remain busy while a connected pending upload is still parsing",
  )
  assert.equal(
    state.isProcessing,
    true,
    "R19-P2-01: active composer must stay locked while a connected pending upload is still parsing",
  )
  // Even if a second upload overwrites SET_PENDING_UPLOAD, prior caption is preserved in composerRestores!
  state = agentReducer(state, {
    type: "SET_PENDING_UPLOAD",
    threadId: "t-parse",
    messageId: "temp-up-2",
    composerText: "第二份文档",
  })
  assert.equal(state.composerRestores.length, 1)
  assert.equal(state.composerRestores[0]?.text, "第一份机密文档")
  assert.equal(state.composerRestores[0]?.privateMaterial, true)

  // 4. R19-P2-02: Starting async read of file B while A is staged, then dispatching A bumps generation
  //    so B cannot land into the in-flight upload bucket and be wiped by A's ack!
  const fileA = { name: "a.txt", type: "text/plain", size: 1, content: "YQ==" }
  const fileB = { name: "b.txt", type: "text/plain", size: 1, content: "Yg==" }
  let att = createThreadAttachmentState()
  const key = attachmentOwnerKey("t-send")
  att = setFilesForThread(att, key, [fileA])
  const startGenB = generationForThread(att, key)
  // User clicks Send for A before B finishes async FileReader -> bumpGenerationForThread!
  att = bumpGenerationForThread(att, key)
  assert.deepEqual(filesForThread(att, key), [fileA], "staged file A stays available if send fails")
  assert.equal(
    appendFilesForThread(att, key, startGenB, [fileB]),
    null,
    "R19-P2-02: concurrent FileReader for B started before A was sent must be fenced by bumped generation",
  )
  att = reconcileUploadClears(att, { "t-send": 1 })
  assert.deepEqual(filesForThread(att, key), [], "A's ack clears only A cleanly")
})

test("R20-P1-05 & R20-P2-03: durable terminal chat.error/chat.aborted updates hydrated assistant placeholder and replacing unacknowledged upload removes phantom temp row", () => {
  // 1. R20-P1-05: Reselecting a running thread hydrates the live assistant placeholder with durable id `a-live-1`.
  //    Then `chat.error` / `chat.aborted` arrives carrying the SAME durable id + `outcome_unknown: true` ->
  //    MUST merge error/interrupted/outcome_unknown into the existing row so warning shows & Regenerate hides!
  let state: AgentState = {
    ...initialState,
    activeThreadId: "t-term",
    isProcessing: true,
    threadBusyById: { "t-term": true },
    messages: [
      { id: "u-1", thread_id: "t-term", role: "user", content: "点击确认提交", created_at: "2026-12-19T00:00:00.000Z" },
      { id: "a-live-1", thread_id: "t-term", role: "assistant", content: "", created_at: "2026-12-19T00:00:01.000Z" },
    ],
  }
  const terminalErr = buildChatErrorMessage(
    {
      message_id: "a-live-1",
      error: "操作已发出但未取得可信终态回执，请人工检查结果，勿自动重试。",
      interrupted: true,
      outcome_unknown: true,
    },
    "t-term",
  )
  state = reduceThreadStream(state, "t-term", {
    type: "chat.error",
    message: terminalErr,
    standby: null,
  })
  assert.equal(state.messages.length, 2, "must update hydrated placeholder in place without duplicating")
  const updatedErr = state.messages[1]!
  assert.equal(updatedErr.id, "a-live-1")
  assert.equal(updatedErr.interrupted, true, "R20-P1-05: hydrated row must receive interrupted=true")
  assert.equal(updatedErr.outcome_unknown, true, "R20-P1-05: hydrated row must receive outcome_unknown=true")
  assert.ok(updatedErr.content.length > 0, "R20-P1-05: blank hydrated placeholder must receive terminal text")
  const banner = interruptionNotice(updatedErr)
  assert.equal(banner?.kind, "outcome_unknown")
  assert.equal(banner?.suppressRetry, true, "R20-P1-05: Regenerate button must be suppressed")

  // Same for `chat.aborted` when the placeholder already has partial streamed text!
  let stateAbort: AgentState = {
    ...initialState,
    activeThreadId: "t-ab",
    isProcessing: true,
    threadBusyById: { "t-ab": true },
    messages: [
      { id: "u-2", thread_id: "t-ab", role: "user", content: "执行外部写操作", created_at: "2026-12-19T00:00:00.000Z" },
      { id: "a-live-2", thread_id: "t-ab", role: "assistant", content: "已开始处理…", created_at: "2026-12-19T00:00:01.000Z" },
    ],
  }
  const terminalAbort = buildChatAbortedMessage(
    {
      message_id: "a-live-2",
      stopped: true,
      interrupted: true,
      outcome_unknown: true,
      warning: "操作已发出但未取得可信终态回执，请人工检查结果，勿自动重试。",
    },
    "t-ab",
  )
  stateAbort = reduceThreadStream(stateAbort, "t-ab", {
    type: "chat.aborted",
    clearBusy: true,
    message: terminalAbort,
  })
  assert.equal(stateAbort.messages.length, 2)
  assert.equal(stateAbort.messages[1]!.content, "已开始处理…", "partial text stays visible alongside warning")
  assert.equal(stateAbort.messages[1]!.outcome_unknown, true)
  assert.equal(interruptionNotice(stateAbort.messages[1]!)?.suppressRetry, true)

  // R21-P2-03: Normal stop on a hydrated partial streaming reply (no warning/error) MUST still
  // set `interrupted: true` so the interruption banner is shown alongside the partial text!
  let stateNormalStop: AgentState = {
    ...initialState,
    activeThreadId: "t-stop-norm",
    isProcessing: true,
    threadBusyById: { "t-stop-norm": true },
    messages: [
      { id: "u-3", thread_id: "t-stop-norm", role: "user", content: "写一段总结", created_at: "2026-12-19T00:00:00.000Z" },
      { id: "a-live-3", thread_id: "t-stop-norm", role: "assistant", content: "第一部分内容…", created_at: "2026-12-19T00:00:01.000Z" },
    ],
  }
  const normalAbort = buildChatAbortedMessage(
    { message_id: "a-live-3", stopped: true, cancelled: true },
    "t-stop-norm",
  )
  stateNormalStop = reduceThreadStream(stateNormalStop, "t-stop-norm", {
    type: "chat.aborted",
    clearBusy: true,
    message: normalAbort,
  })
  assert.equal(stateNormalStop.messages[1]!.content, "第一部分内容…")
  assert.equal(stateNormalStop.messages[1]!.interrupted, true, "R21-P2-03: normal stop on partial reply must mark interrupted=true")
  assert.equal(
    interruptionNotice(stateNormalStop.messages[1]!)?.kind,
    "interrupted",
    "R21-P2-03: partial reply after normal stop must render an interruption banner",
  )

  // 2. R20-P2-03: Replacing an unacknowledged upload after reconnect MUST remove its unsent temp bubble
  //    so no phantom row survives while preserving its caption in composerRestores!
  const oldTempId = newTempUserMessageId("t-rep")
  const newTempId = newTempUserMessageId("t-rep")
  let upState: AgentState = {
    ...initialState,
    activeThreadId: "t-rep",
    messages: [
      { id: oldTempId, thread_id: "t-rep", role: "user", content: "旧附件\n📎 old.txt", created_at: "2026-12-19T00:00:00.000Z" },
    ],
    messagesByThreadId: {
      "t-rep": [
        { id: oldTempId, thread_id: "t-rep", role: "user", content: "旧附件\n📎 old.txt", created_at: "2026-12-19T00:00:00.000Z" },
      ],
    },
    pendingUploads: {
      "t-rep": {
        messageId: oldTempId,
        composerText: "旧附件",
        disconnected: true,
      },
    },
  }
  upState = agentReducer(upState, {
    type: "SET_PENDING_UPLOAD",
    threadId: "t-rep",
    messageId: newTempId,
    composerText: "新附件",
  })
  assert.equal(
    upState.messages.some(m => m.id === oldTempId),
    false,
    "R20-P2-03: replaced unacknowledged temp upload bubble must be removed from active messages",
  )
  assert.equal(
    (upState.messagesByThreadId["t-rep"] ?? []).some(m => m.id === oldTempId),
    false,
    "R20-P2-03: replaced unacknowledged temp upload bubble must be removed from cached thread messages",
  )
  assert.equal(upState.composerRestores[0]?.text, "旧附件")
})

test("R24-P1-03: rendered public-research citation anchor href equals exact URL without Chinese timestamp suffix", async () => {
  // Dynamically load installed marked 18.0.4 using the exact CHAT_MARKED_OPTIONS
  // shared by ChatView.tsx so GFM autolink behavior is exercised end-to-end.
  const { marked } = await (Function('return import("marked")')() as Promise<{
    marked: { parse: (src: string, opts?: Record<string, unknown>) => string }
  }>)
  const sample =
    "已读取来源\n[1] https://example.com/news （抓取于 2026-12-19 10:00 +08:00） · 页面时间 2026-12-19 09:30 +08:00"
  const html = marked.parse(sample, { ...CHAT_MARKED_OPTIONS, async: false })
  const match = html.match(/<a[^>]+href="([^"]+)"[^>]*>([^<]+)<\/a>/)
  assert.ok(match, `expected rendered anchor in HTML: ${html}`)
  if (!match) return
  assert.equal(match[1], "https://example.com/news")
  assert.equal(match[2], "https://example.com/news")
  assert.equal(match[1].includes("抓取于"), false)
})

test("R24-P2-09: removing a single staged attachment preserves independent concurrent async reads while send/clear still drop stale reads", () => {
  const owner = attachmentOwnerKey("t-ingest")
  let st = createThreadAttachmentState()
  // Stage file A.
  const seeded = appendFilesForThread(st, owner, generationForThread(st, owner), [
    { name: "a.txt", type: "text/plain", size: 10, content: "YQ==" },
  ])
  assert.ok(seeded)
  if (!seeded) return
  st = seeded.state
  // File B starts async FileReader / image compression at `startGen`.
  const startGenB = generationForThread(st, owner)
  // User removes file A while file B is still being read.
  st = removeFileForThread(st, owner, 0)
  assert.deepEqual(filesForThread(st, owner), [])
  // File B finishes reading -> MUST still append cleanly (only A removed, B preserved)!
  const afterB = appendFilesForThread(st, owner, startGenB, [
    { name: "b.png", type: "image/png", size: 2048, content: "Yg==" },
  ])
  assert.ok(afterB, "R24-P2-09: single-file removal must not discard unrelated concurrent read B")
  if (!afterB) return
  st = afterB.state
  assert.deepEqual(
    filesForThread(st, owner).map((f) => f.name),
    ["b.png"],
  )
  // Upload dispatch (`bumpGenerationForThread`) and whole-bucket clear (`setFilesForThread(..., [])`)
  // MUST still reject stale pre-dispatch/pre-clear reads!
  const staleGenBeforeSend = generationForThread(st, owner)
  st = bumpGenerationForThread(st, owner)
  assert.equal(
    appendFilesForThread(st, owner, staleGenBeforeSend, [
      { name: "stale.png", type: "image/png", size: 10, content: "cw==" },
    ]),
    null,
    "upload dispatch generation bump must still drop stale concurrent reads",
  )
  const staleGenBeforeClear = generationForThread(st, owner)
  st = setFilesForThread(st, owner, [])
  assert.equal(
    appendFilesForThread(st, owner, staleGenBeforeClear, [
      { name: "stale2.png", type: "image/png", size: 10, content: "cw==" },
    ]),
    null,
    "whole-bucket clear must still drop stale concurrent reads",
  )
})

test("R25-P1-02: text-only send invalidates pending image read and draft edits prevent delayed gesture auto-submit", () => {
  const owner = attachmentOwnerKey("t-r25-p102")
  let st = createThreadAttachmentState()
  let draftRev = 1
  let draftText = "第一条原草稿"

  // 1. Stage file A.
  const seeded = appendFilesForThread(st, owner, generationForThread(st, owner), [
    { name: "a.txt", type: "text/plain", size: 10, content: "YQ==" },
  ])
  assert.ok(seeded)
  if (!seeded) return
  st = seeded.state

  // 2. Paste image B while its async read/compression remains pending.
  const startGenB = generationForThread(st, owner)
  const startTextB = draftText
  const startRevB = draftRev

  // 3. Remove A (generation stays equal so normal concurrent read would survive if not sent).
  st = removeFileForThread(st, owner, 0)
  assert.deepEqual(filesForThread(st, owner), [])

  // 4. Send the original message as text-only (App.tsx bumps attachment generation & draftRev and clears draft).
  draftRev += 1
  st = bumpGenerationForThread(st, owner)
  draftText = ""

  // 5. Turn finishes and user begins typing an unrelated next draft.
  draftRev += 1
  draftText = "第二条无关新草稿"

  // 6. Delayed image B read completes -> MUST be discarded (`null`), NEVER appended or auto-submitted!
  const lateAfterTextSend = resolveIngestCompletion({
    state: st,
    ownerKey: owner,
    activeOwnerKey: owner,
    startGen: startGenB,
    startDraftText: startTextB,
    currentDraftText: draftText,
    startDraftRevision: startRevB,
    currentDraftRevision: draftRev,
    incoming: [{ name: "b.png", type: "image/png", size: 512, content: "Yg==" }],
    fromGesture: true,
    addedImages: 1,
  })
  assert.equal(
    lateAfterTextSend,
    null,
    "R25-P1-02: text-only submission boundary MUST invalidate pending async image read B",
  )
  assert.deepEqual(filesForThread(st, owner), [])

  // 7. Also verify draft edit/replacement WITHOUT a send: image C starts on draftRev=3 ("第二条无关新草稿"),
  //    user edits draft to draftRev=4 ("已修改草稿") before C finishes -> C may stage into bucket
  //    (gen unchanged), but `shouldAutoSend` MUST be false so edited draft is NEVER auto-submitted!
  const startGenC = generationForThread(st, owner)
  const startTextC = draftText
  const startRevC = draftRev
  draftRev += 1
  draftText = "已修改草稿"
  const afterEdit = resolveIngestCompletion({
    state: st,
    ownerKey: owner,
    activeOwnerKey: owner,
    startGen: startGenC,
    startDraftText: startTextC,
    currentDraftText: draftText,
    startDraftRevision: startRevC,
    currentDraftRevision: draftRev,
    incoming: [{ name: "c.png", type: "image/png", size: 512, content: "Yw==" }],
    fromGesture: true,
    addedImages: 1,
  })
  assert.ok(afterEdit)
  if (!afterEdit) return
  assert.equal(
    afterEdit.shouldAutoSend,
    false,
    "R25-P1-02: delayed gesture read MUST NOT auto-submit when draft revision changed mid-read",
  )
  assert.deepEqual(afterEdit.files.map((f) => f.name), ["c.png"])

  // 8. Positive control: unmodified originating draft on same thread & revision DOES auto-send!
  st = afterEdit.state
  const startGenD = generationForThread(st, owner)
  const exactMatch = resolveIngestCompletion({
    state: st,
    ownerKey: owner,
    activeOwnerKey: owner,
    startGen: startGenD,
    startDraftText: draftText,
    currentDraftText: draftText,
    startDraftRevision: draftRev,
    currentDraftRevision: draftRev,
    incoming: [{ name: "d.png", type: "image/png", size: 512, content: "ZA==" }],
    fromGesture: true,
    addedImages: 1,
  })
  assert.ok(exactMatch)
  if (!exactMatch) return
  assert.equal(exactMatch.shouldAutoSend, true)

  // 9. R25-P1-02 (residual P2): Explicit failed-draft restoration with IDENTICAL text X
  //    but different provenance MUST advance draftRev synchronously so a pending gesture
  //    started before clicking `恢复失败草稿` NEVER auto-submits the restored provenance!
  let ds = createDraftStore()
  const identicalText = "相同文本草稿"
  ds = setDraftText(ds, "t-r25-p102", identicalText)
  const startGenRestore = generationForThread(st, owner)
  const startRevRestore = draftRev
  // User clicks `恢复失败草稿` (App.tsx bumps draftRevisionRef synchronously before forceRestoreDraftStore).
  draftRev += 1
  ds = forceRestoreDraftStore(ds, "t-r25-p102", identicalText, true, 0b10)
  assert.equal(ds.drafts.get("t-r25-p102"), identicalText)
  assert.equal(ds.draftTaints.get("t-r25-p102"), 0b10)
  const afterIdenticalRestore = resolveIngestCompletion({
    state: st,
    ownerKey: owner,
    activeOwnerKey: owner,
    startGen: startGenRestore,
    startDraftText: identicalText,
    currentDraftText: ds.drafts.get("t-r25-p102") || "",
    startDraftRevision: startRevRestore,
    currentDraftRevision: draftRev,
    incoming: [{ name: "e.png", type: "image/png", size: 512, content: "ZQ==" }],
    fromGesture: true,
    addedImages: 1,
  })
  assert.ok(afterIdenticalRestore)
  if (!afterIdenticalRestore) return
  assert.equal(
    afterIdenticalRestore.shouldAutoSend,
    false,
    "R25-P1-02: identical-text forceRestoreDraftStore must advance revision and suppress delayed auto-submit",
  )

  // 10. R27-P2-05: Identical-text restoration during pending `knowledge.match_context`
  //     MUST invalidate matchRevision so empty-choice reply cannot auto-submit replacement draft.
  assert.equal(
    shouldAcceptMatchContextReply({
      matchRevision: startRevRestore,
      currentRevision: draftRev,
      expectedThread: "t-r25-p102",
      reviewerThread: "t-r25-p102",
      expectedText: identicalText,
      reviewerText: identicalText,
    }),
    false,
    "R27-P2-05: pending knowledge.match_context reply must be rejected when draft revision changed",
  )
  assert.equal(
    shouldAcceptMatchContextReply({
      matchRevision: draftRev,
      currentRevision: draftRev,
      expectedThread: "t-r25-p102",
      reviewerThread: "t-r25-p102",
      expectedText: identicalText,
      reviewerText: identicalText,
    }),
    true,
    "R27-P2-05 positive control: unchanged revision accepts matching reply",
  )

  // 11. R27-P2-06: Background thread queued restoration MUST NOT bump foreground draft revision
  //     or suppress a legitimate pending foreground image auto-send!
  let multiStore = createDraftStore()
  multiStore = setDraftText(multiStore, "t-fg", "前台草稿")
  const fgOwner = attachmentOwnerKey("t-fg")
  const fgGen = generationForThread(st, fgOwner)
  let fgRev = 7
  const bgRestore: QueuedComposerRestore = {
    id: "restore-bg-1",
    threadId: "t-bg",
    text: "后台失败草稿",
    privateMaterial: true,
    sourceTaints: 0b01,
  }
  const bgApplied = applyQueuedRestores(multiStore, [bgRestore], "t-fg")
  assert.deepEqual(bgApplied.appliedIds, ["restore-bg-1"])
  assert.deepEqual(bgApplied.appliedOwners, ["t-bg"])
  assert.equal(
    shouldBumpForegroundRevisionForRestores(bgApplied.appliedOwners, "t-fg"),
    false,
    "R27-P2-06: background thread restore must NOT bump foreground draft revision",
  )
  const fgAutoSend = resolveIngestCompletion({
    state: st,
    ownerKey: fgOwner,
    activeOwnerKey: fgOwner,
    startGen: fgGen,
    startDraftText: "前台草稿",
    currentDraftText: bgApplied.store.drafts.get("t-fg") || "",
    startDraftRevision: fgRev,
    currentDraftRevision: fgRev,
    incoming: [{ name: "fg.png", type: "image/png", size: 256, content: "Zmc=" }],
    fromGesture: true,
    addedImages: 1,
  })
  assert.ok(fgAutoSend)
  if (!fgAutoSend) return
  assert.equal(
    fgAutoSend.shouldAutoSend,
    true,
    "R27-P2-06: background restore must not cancel unchanged foreground image auto-send",
  )
  // Positive control: restoring the active foreground thread DOES bump foreground revision.
  const fgApplied = applyQueuedRestores(createDraftStore(), [{ id: "restore-fg-1", threadId: "t-fg", text: "恢复前台" }], "t-fg")
  assert.equal(
    shouldBumpForegroundRevisionForRestores(fgApplied.appliedOwners, "t-fg"),
    true,
    "R27-P2-06 positive control: active foreground restore must bump revision",
  )

  // 12. Verify actual App.tsx production wiring connects both guards and force-restore revision bump.
  const appSource = readFileSync(resolve(process.cwd(), "src/sidepanel/App.tsx"), "utf8")
  assert.ok(
    appSource.includes("shouldBumpForegroundRevisionForRestores(preview.appliedOwners, activeThreadIdRef.current)"),
    "R27-P2-06: App.tsx must scope queued-restore revision bump to active thread",
  )
  assert.ok(
    appSource.includes("shouldAcceptMatchContextReply({"),
    "R27-P2-05: App.tsx must guard async knowledge.match_context callback with draft revision",
  )
  assert.ok(
    appSource.includes("draftRevisionRef.current!==capturedRevision"),
    "R27-P2-05: App.tsx reviewer.submit must verify draft revision",
  )

  // 13. R29-P2-02 & R30-P2-01: Full per-owner `draftThreadRefs` restoration lifecycles!
  //     (a) Immediate `reply.ok === false` clears pending send and queues restore WITH threadRefs;
  //     (b) Background thread restore retains per-owner `draftThreadRefs` inside `DraftStore` even
  //         after `SETTLE_COMPOSER_RESTORES` acknowledges & clears `composerRestores`, so switching
  //         away to Thread B and back to Thread A preserves Thread A's original `@refs`!
  //     (c) `adoptDraftStore` migrates null-owner refs and `forceRestoreDraftStore` replaces/clears refs.
  const refA = [{ id: "ref-project-a", title: "项目A需求" }]
  let storeRefs = createDraftStore()
  storeRefs = setDraftText(storeRefs, "thread-a", "@「项目A需求」帮我总结一下")
  storeRefs = setDraftThreadRefs(storeRefs, "thread-a", refA)
  assert.deepEqual(getDraftThreadRefs(storeRefs, "thread-a"), refA)
  assert.deepEqual(getDraftThreadRefs(storeRefs, "thread-b"), [])

  // Simulate send on thread-a clearing draft + refs (`clearPrivate: true`), user switches to thread-b,
  // and thread-a fails immediately (`reply.ok === false`) -> queues restore WITH `threadRefs`.
  storeRefs = setDraftText(storeRefs, "thread-a", "", { clearPrivate: true })
  assert.deepEqual(getDraftThreadRefs(storeRefs, "thread-a"), [])
  const r30BgRestore: QueuedComposerRestore = {
    id: "r30-bg-restore-1",
    threadId: "thread-a",
    text: "@「项目A需求」帮我总结一下",
    threadRefs: refA,
  }
  const appliedBg = applyQueuedRestores(storeRefs, [r30BgRestore], "thread-b")
  storeRefs = appliedBg.store
  assert.deepEqual(appliedBg.appliedIds, ["r30-bg-restore-1"])
  assert.equal(
    shouldBumpForegroundRevisionForRestores(appliedBg.appliedOwners, "thread-b"),
    false,
    "R30-P2-01: background restore on thread-a must not bump foreground revision on thread-b",
  )
  // Thread B stays untouched, while switching back to Thread A immediately exposes Thread A's refs
  // even after `composerRestores` is emptied by `SETTLE_COMPOSER_RESTORES`!
  assert.deepEqual(getDraftThreadRefs(storeRefs, "thread-b"), [])
  assert.deepEqual(
    getDraftThreadRefs(storeRefs, "thread-a"),
    refA,
    "R30-P2-01: background restore MUST durably retain per-owner threadRefs in DraftStore",
  )

  // Explicit `forceRestoreDraftStore` replaces stale refs on conflict AND clears refs when absent.
  storeRefs = setDraftText(storeRefs, "thread-a", "较新草稿")
  storeRefs = setDraftThreadRefs(storeRefs, "thread-a", [{ id: "ref-newer", title: "无关会话" }])
  storeRefs = forceRestoreDraftStore(storeRefs, "thread-a", "旧失败草稿（无引用）", false)
  assert.deepEqual(
    getDraftThreadRefs(storeRefs, "thread-a"),
    [],
    "R30-P2-01: forceRestoreDraftStore without threadRefs MUST clear unrelated refs",
  )
  storeRefs = forceRestoreDraftStore(storeRefs, "thread-a", "旧失败草稿（带引用）", false, undefined, refA)
  assert.deepEqual(
    getDraftThreadRefs(storeRefs, "thread-a"),
    refA,
    "R30-P2-01: forceRestoreDraftStore with threadRefs MUST restore original refs",
  )

  // `adoptDraftStore` migrates unsaved null-owner threadRefs to newly created firstThreadId.
  let adoptStore = createDraftStore()
  adoptStore = setDraftText(adoptStore, null, "@「项目A需求」首条消息")
  adoptStore = setDraftThreadRefs(adoptStore, null, refA)
  adoptStore = adoptDraftStore(adoptStore, "thread-first")
  assert.deepEqual(getDraftThreadRefs(adoptStore, null), [])
  assert.deepEqual(getDraftThreadRefs(adoptStore, "thread-first"), refA)

  // Verify App.tsx wires `sentThreadRefs` into BOTH `SET_PENDING_CHAT_SEND` and immediate `reply?.ok===false`
  // `QUEUE_COMPOSER_RESTORE`, and derives `threadRefs` from `DraftStore`.
  assert.ok(
    appSource.includes("getDraftThreadRefs(draftStore, draftOwner)"),
    "R30-P2-01: App.tsx must derive per-owner threadRefs from DraftStore",
  )
  assert.ok(
    appSource.includes("const sentThreadRefs = threadRefs.length ? [...threadRefs] : undefined"),
    "R30-P2-01: App.tsx must capture sentThreadRefs before clearing draft",
  )
  const immediateFailIdx = appSource.indexOf("if (reply?.ok===false)")
  assert.ok(immediateFailIdx > 0)
  assert.ok(
    appSource.slice(immediateFailIdx, immediateFailIdx + 1000).includes("...(sentThreadRefs ? { threadRefs: sentThreadRefs } : {})"),
    "R30-P2-01: App.tsx immediate reply.ok===false restore MUST include sentThreadRefs",
  )

  // 14. R31-P1-05: Busy-thread sends (`steer`/`enqueue`), pending upload registration,
  //     async `file.upload_error`, superseding upload, AND disconnect hydration MUST
  //     preserve `threadRefs` through every restore path!
  const busySendIdx = appSource.indexOf("if (threadBusy)")
  assert.ok(busySendIdx > 0)
  const busyBlock = appSource.slice(busySendIdx, busySendIdx + 2400)
  assert.ok(
    busyBlock.includes("const sentThreadRefs = threadRefs.length ? [...threadRefs] : undefined") &&
      busyBlock.includes("...(sentThreadRefs ? { threadRefs: sentThreadRefs } : {})"),
    "R31-P1-05: busy steer/enqueue path MUST preserve sentThreadRefs on SET_PENDING_CHAT_SEND and immediate failure restore",
  )
  const upRegIdx = appSource.indexOf('type: "SET_PENDING_UPLOAD"')
  assert.ok(upRegIdx > 0)
  assert.ok(
    appSource.slice(upRegIdx, upRegIdx + 500).includes("...(uploadThreadRefs ? { threadRefs: uploadThreadRefs } : {})"),
    "R31-P1-05: SET_PENDING_UPLOAD registration MUST record uploadThreadRefs",
  )

  // Exercise actual agentReducer + applyConversationStreamEvent for pending upload threadRefs!
  const uploadRef = [{ id: "ref-secret-title", title: "机密项目方案前30字" }]
  let stUp = agentReducer(initialState, {
    type: "SET_ACTIVE_THREAD",
    threadId: "t-up",
  })
  stUp = agentReducer(stUp, {
    type: "SET_PENDING_UPLOAD",
    threadId: "t-up",
    messageId: "tmp-up-1",
    uploadId: "u-1",
    composerText: "@「机密项目方案前30字」请看附件",
    privateMaterial: true,
    sourceTaints: 2,
    threadRefs: uploadRef,
  })
  assert.deepEqual(stUp.pendingUploads["t-up"]?.threadRefs, uploadRef)

  // 14a. Async `file.upload_error` restores draft WITH threadRefs!
  const afterAsyncErr = agentReducer(stUp, {
    type: "RECEIVE_THREAD_STREAM",
    threadId: "t-up",
    event: {
      type: "file.upload_error",
      requestId: "tmp-up-1",
      uploadId: "u-1",
      message: {
        id: "t-up_upload_err_1",
        thread_id: "t-up",
        role: "assistant",
        content: "❌ 失败",
        local_only: true,
        created_at: new Date().toISOString(),
      },
    },
  })
  assert.equal(afterAsyncErr.composerRestores.length, 1)
  assert.deepEqual(
    afterAsyncErr.composerRestores[0]?.threadRefs,
    uploadRef,
    "R31-P1-05: async file.upload_error restore MUST retain threadRefs",
  )

  // 14b. Superseding `SET_PENDING_UPLOAD` retains prior upload's threadRefs!
  const afterSupersede = agentReducer(stUp, {
    type: "SET_PENDING_UPLOAD",
    threadId: "t-up",
    messageId: "tmp-up-2",
    uploadId: "u-2",
    composerText: "第二个上传",
  })
  assert.deepEqual(
    afterSupersede.composerRestores[0]?.threadRefs,
    uploadRef,
    "R31-P1-05: superseding pending upload MUST preserve prior upload threadRefs",
  )

  // 14c. Disconnected pending upload recovered on `SET_MESSAGES` hydration retains threadRefs!
  const disconnectedUp = agentReducer(stUp, {
    type: "SET_CONNECTION",
    state: "disconnected",
  })
  const hydratedUp = agentReducer(disconnectedUp, {
    type: "SET_MESSAGES",
    threadId: "t-up",
    messages: [],
  })
  assert.deepEqual(
    hydratedUp.composerRestores[0]?.threadRefs,
    uploadRef,
    "R31-P1-05: reconnect hydration recovery of disconnected pending upload MUST retain threadRefs",
  )

  // 15. R31-P0-01: Verify voice hook clears idle rawSnapshot on thread switch and wires atomic provenance restore!
  const voiceInputSrc = readFileSync(resolve(process.cwd(), "src/sidepanel/hooks/useVoiceInput.ts"), "utf8")
  assert.ok(
    voiceInputSrc.includes("sessionRef.current.rawSnapshot != null"),
    "R31-P0-01: useVoiceInput thread-switch effect MUST clear idle rawSnapshot",
  )
  assert.ok(
    voiceInputSrc.includes("cur.rawSnapshotOwner !== currentOwner"),
    "R31-P0-01: restoreRaw MUST verify rawSnapshotOwner matches active thread",
  )
  assert.ok(
    appSource.includes("applyDraftWithProvenance"),
    "R31-P0-01: App.tsx MUST restore full draft provenance atomically on voice restore/refine",
  )
  const wsSrc = readFileSync(resolve(process.cwd(), "src/sidepanel/hooks/useWebSocket.ts"), "utf8")
  const upErrIdx = wsSrc.indexOf('case "file.upload_error"')
  assert.ok(upErrIdx > 0)
  const upErrEnd = wsSrc.indexOf("break", upErrIdx)
  assert.ok(upErrEnd > upErrIdx)
  assert.ok(
    wsSrc.slice(upErrIdx, upErrEnd).includes("local_only: true"),
    "R31-P2-02: async file.upload_error message MUST set local_only: true",
  )

  // 16. R32-P1-04: Compiled wire builders (`steer`, `enqueue`, `file.upload`) MUST preserve `context_refs`!
  const wireRefs = [{ type: "thread", id: "ref-secret-title", mode: "summary_card", title: "机密项目方案前30字" }]
  const steerFrame = buildChatWireFrame(
    {
      threadId: "t-busy",
      message: "@「机密项目方案前30字」补充要求",
      steer: true,
      private_material: true,
      context_refs: wireRefs,
    },
    "tmp-steer-1",
  )
  assert.deepEqual(
    (steerFrame as { context_refs?: unknown }).context_refs,
    wireRefs,
    "R32-P1-04: chat.steer wire frame MUST include context_refs",
  )
  const enqueueFrame = buildChatWireFrame(
    {
      threadId: "t-busy",
      message: "@「机密项目方案前30字」排队消息",
      enqueue: true,
      private_material: true,
      context_refs: wireRefs,
    },
    "tmp-enq-1",
  )
  assert.deepEqual(
    (enqueueFrame as { context_refs?: unknown }).context_refs,
    wireRefs,
    "R32-P1-04: queued chat.create wire frame MUST include context_refs",
  )
  const uploadFrame = buildUploadWireFrame({
    threadId: "t-up",
    files: [{ name: "a.txt", type: "text/plain", content: "YQ==" }],
    message: "@「机密项目方案前30字」请看附件",
    clientMessageId: "tmp-up-refs-1",
    private_material: true,
    context_refs: wireRefs,
  })
  assert.deepEqual(
    (uploadFrame as { context_refs?: unknown }).context_refs,
    wireRefs,
    "R32-P1-04: file.upload wire frame MUST include context_refs",
  )
  assert.ok(
    busyBlock.includes("context_refs: sentContextRefs"),
    "R32-P1-04: App.tsx busy steer/enqueue send MUST forward context_refs",
  )
  const sendUpIdx = appSource.indexOf("sendComposerUpload(")
  assert.ok(sendUpIdx > 0)
  assert.ok(
    appSource.slice(sendUpIdx, sendUpIdx + 700).includes("context_refs: uploadContextRefs"),
    "R32-P1-04: App.tsx file.upload send MUST forward context_refs",
  )

  // 17. R32-P1-05: Unrelated correlated `file.upload_error` / `file.uploaded` when this view
  //     has NO `pendingUploads` MUST NOT clear active `streamingContent`, `isProcessing`, or `busyByThread`!
  const activeStreamingState: AgentState = {
    ...initialState,
    activeThreadId: "t-live",
    streamingContent: "current",
    isProcessing: true,
    threadBusyById: { "t-live": true },
    pendingUploads: {},
  }
  const afterForeignErr = reduceThreadStream(activeStreamingState, "t-live", {
    type: "file.upload_error",
    requestId: "other-view-upload-1",
    message: {
      id: "t-live_upload_err_foreign",
      thread_id: "t-live",
      role: "assistant",
      content: "❌ 另一视图上传失败",
      local_only: true,
      created_at: new Date().toISOString(),
    },
  })
  assert.equal(afterForeignErr.streamingContent, "current", "R32-P1-05: streamingContent MUST survive foreign upload error")
  assert.equal(afterForeignErr.isProcessing, true, "R32-P1-05: isProcessing MUST stay true on foreign upload error")
  assert.equal(afterForeignErr.threadBusyById["t-live"], true, "R32-P1-05: thread busy flag MUST stay true on foreign upload error")
  const afterForeignOk = reduceThreadStream(activeStreamingState, "t-live", {
    type: "file.uploaded",
    requestId: "other-view-upload-2",
  })
  assert.equal(afterForeignOk.streamingContent, "current", "R32-P1-05: streamingContent MUST survive foreign file.uploaded")
  assert.equal(afterForeignOk.isProcessing, true, "R32-P1-05: isProcessing MUST stay true on foreign file.uploaded")
  assert.equal(afterForeignOk.threadBusyById["t-live"], true, "R32-P1-05: thread busy flag MUST stay true on foreign file.uploaded")

  // 18. R33-P1-05: Idle View B receiving View A's correlated `file.upload_status` followed by
  //     View A's correlated `file.upload_error` MUST NOT become permanently stuck busy!
  const idleViewB: AgentState = {
    ...initialState,
    activeThreadId: "t-live",
    isProcessing: false,
    processingStatus: null,
    threadBusyById: {},
    pendingUploads: {},
  }
  const afterForeignStatus = reduceThreadStream(idleViewB, "t-live", {
    type: "file.upload_status",
    label: "正在解析文档…",
    requestId: "view-a-upload-1",
  })
  assert.equal(afterForeignStatus.isProcessing, false, "R33-P1-05: foreign upload_status MUST NOT flip View B isProcessing")
  assert.equal(afterForeignStatus.processingStatus, null, "R33-P1-05: foreign upload_status MUST NOT set View B processingStatus")
  assert.equal(afterForeignStatus.threadBusyById["t-live"], undefined, "R33-P1-05: foreign upload_status MUST NOT mark View B thread busy")
  const afterForeignStatusAndErr = reduceThreadStream(afterForeignStatus, "t-live", {
    type: "file.upload_error",
    requestId: "view-a-upload-1",
    message: {
      id: "t-live_upload_err_foreign_2",
      thread_id: "t-live",
      role: "assistant",
      content: "❌ 附件解析失败",
      local_only: true,
      created_at: new Date().toISOString(),
    },
  })
  assert.equal(afterForeignStatusAndErr.isProcessing, false, "R33-P1-05: View B stays idle after foreign upload_status + upload_error")
  assert.equal(afterForeignStatusAndErr.threadBusyById["t-live"], undefined)

  // 19. R33-P2-05: Background thread upload failure preserves BOTH composer restore AND local notice in cached transcript!
  const bgFailState: AgentState = {
    ...initialState,
    activeThreadId: "thread-b",
    messagesByThreadId: {
      "thread-a": [
        { id: "tmp-up-bg-1", thread_id: "thread-a", role: "user", content: "看附件", created_at: "2026-12-19T00:00:00Z" },
      ],
    },
    pendingUploads: {
      "thread-a": {
        messageId: "tmp-up-bg-1",
        uploadId: "up-bg-1",
        composerText: "看附件",
      },
    },
  }
  const afterBgFail = reduceThreadStream(bgFailState, "thread-a", {
    type: "file.upload_error",
    requestId: "tmp-up-bg-1",
    uploadId: "up-bg-1",
    message: {
      id: "thread-a_upload_err_bg",
      thread_id: "thread-a",
      role: "assistant",
      content: "❌ 后台附件解析失败",
      local_only: true,
      created_at: "2026-12-19T00:00:05Z",
    },
  })
  assert.equal(afterBgFail.composerRestores.length, 1)
  assert.ok(
    afterBgFail.messagesByThreadId["thread-a"]?.some(m => m.id === "thread-a_upload_err_bg" && m.local_only === true),
    "R33-P2-05: background upload failure MUST append local failure notice to messagesByThreadId",
  )

  // 20. R33-P2-06: Local-only rejection notice (e.g. secondary steer `queue_full`) MUST NOT
  //     trigger false interruption banner, and ChatView hides Regenerate/Fork for `local_only` rows!
  const queueFullNotice = buildChatErrorMessage(
    { request_type: "chat.steer", error: "queue_full" },
    "t-live",
    "steer-rej-1",
    true,
  )
  assert.equal(queueFullNotice.local_only, true)
  assert.equal(
    interruptionNotice(queueFullNotice),
    null,
    "R33-P2-06: local-only queue_full rejection MUST NOT produce a false interruption banner",
  )
  const chatViewSrc = readFileSync(resolve(process.cwd(), "src/sidepanel/components/ChatView.tsx"), "utf8")
  assert.ok(
    chatViewSrc.includes("msg.local_only !== true"),
    "R33-P2-06: ChatView MUST gate Regenerate and Fork actions off synthetic local_only notices",
  )
  const exportIdx = chatViewSrc.indexOf('title="导出此条为 Markdown"')
  assert.ok(exportIdx > 0)
  const exportWindow = chatViewSrc.slice(Math.max(0, exportIdx - 220), exportIdx)
  assert.ok(
    exportWindow.includes("msg.local_only !== true"),
    "R34-P2-05: ChatView MUST hide Markdown export button on synthetic local_only notices",
  )

  // 21. R34-P1-07: Separate upload activity from model-run status across shared-peer views!
  //     (a) View B selects Thread T while View A is parsing (`runStatus:"idle"`, `uploadStatus:"parsing"`):
  //         View B shows busy while parsing, and cleanly retires to IDLE when View A's `file.upload_error` arrives!
  let viewB: AgentState = {
    ...initialState,
    activeThreadId: "t-shared",
    threads: [{ id: "t-shared", title: "Shared" } as any],
    messages: [],
    pendingUploads: {},
  }
  viewB = agentReducer(viewB, {
    type: "SET_MESSAGES",
    threadId: "t-shared",
    messages: [],
    runStatus: "idle",
    uploadStatus: "parsing",
    uploadId: "up-view-a",
    uploadRequestId: "req-view-a",
  })
  assert.equal(viewB.threadBusyById["t-shared"], true, "R34-P1-07: View B reflects active shared-peer upload parsing")
  assert.equal(viewB.modelBusyByThreadId?.["t-shared"], undefined, "R34-P1-07: parsing MUST NOT mark modelBusyByThreadId")
  viewB = agentReducer(viewB, {
    type: "RECEIVE_THREAD_STREAM",
    threadId: "t-shared",
    event: {
      type: "file.upload_error",
      uploadId: "up-view-a",
      requestId: "req-view-a",
      message: {
        id: "t-shared_up_err_a",
        thread_id: "t-shared",
        role: "assistant",
        content: "❌ 解析失败",
        local_only: true,
        created_at: "2026-12-19T00:05:00.000Z",
      },
    },
  })
  assert.ok(!viewB.threadBusyById["t-shared"], "R34-P1-07: View B MUST cleanly return to idle when View A's parsing fails")
  assert.equal(viewB.isProcessing, false)

  //     (b) View B sends optimistic `chat.create` while View A is parsing -> rejected `thread_busy` with `busyReason:"upload"`:
  //         View B transitions busy ownership to upload activity, then cleanly returns to IDLE on `file.upload_error`!
  let viewBOpt: AgentState = {
    ...initialState,
    activeThreadId: "t-shared",
    threadBusyById: { "t-shared": true },
    isProcessing: true,
    messages: [],
    pendingUploads: {},
  }
  viewBOpt = agentReducer(viewBOpt, {
    type: "RECEIVE_THREAD_STREAM",
    threadId: "t-shared",
    event: {
      type: "chat.error",
      standby: null,
      preserveBusy: true,
      busyReason: "upload",
      uploadId: "up-view-a2",
      uploadRequestId: "req-view-a2",
      message: {
        id: "err-busy-up",
        thread_id: "t-shared",
        role: "assistant",
        content: "当前对话正在处理中",
        local_only: true,
        created_at: "2026-12-19T00:05:01.000Z",
      },
    },
  })
  assert.equal(viewBOpt.threadBusyById["t-shared"], true)
  viewBOpt = agentReducer(viewBOpt, {
    type: "RECEIVE_THREAD_STREAM",
    threadId: "t-shared",
    event: {
      type: "file.upload_error",
      uploadId: "up-view-a2",
      requestId: "req-view-a2",
      message: {
        id: "t-shared_up_err_a2",
        thread_id: "t-shared",
        role: "assistant",
        content: "❌ 解析失败",
        local_only: true,
        created_at: "2026-12-19T00:05:02.000Z",
      },
    },
  })
  assert.ok(!viewBOpt.threadBusyById["t-shared"], "R34-P1-07: optimistic thread_busy during upload MUST retire cleanly on file.upload_error")
  assert.equal(viewBOpt.isProcessing, false)

  //     (c) Genuine primary stream MUST still be preserved when a foreign upload fails!
  let viewBStream: AgentState = {
    ...initialState,
    activeThreadId: "t-shared",
    messages: [],
    pendingUploads: {},
  }
  viewBStream = agentReducer(viewBStream, {
    type: "RECEIVE_THREAD_STREAM",
    threadId: "t-shared",
    event: { type: "chat.token", content: "Streaming primary answer..." },
  })
  viewBStream = agentReducer(viewBStream, {
    type: "RECEIVE_THREAD_STREAM",
    threadId: "t-shared",
    event: {
      type: "file.upload_error",
      uploadId: "up-foreign",
      requestId: "req-foreign",
      message: {
        id: "t-shared_up_err_f",
        thread_id: "t-shared",
        role: "assistant",
        content: "❌ 另一视图上传失败",
        local_only: true,
        created_at: "2026-12-19T00:05:03.000Z",
      },
    },
  })
  assert.equal(viewBStream.threadBusyById["t-shared"], true, "R34-P1-07: genuine active primary stream MUST stay busy")
  assert.equal(viewBStream.streamingContent, "Streaming primary answer...")

  // 22. R34-P2-04: Background upload failure notices MUST respect the 2-entry `messagesByThreadId`
  //     LRU (never creating an untracked 3rd cache key) AND survive LRU eviction in BOTH orders!
  //     Order 1: A upload -> B -> C (evicts A) -> A fails -> back to A + hydrate!
  {
    let lru: AgentState = {
      ...initialState,
      activeThreadId: "ta",
      threads: [
        { id: "ta", title: "A" } as any,
        { id: "tb", title: "B" } as any,
        { id: "tc", title: "C" } as any,
      ],
      messages: [{ id: "u-a0", thread_id: "ta", role: "user", content: "A0", created_at: "2026-12-19T00:00:00.000Z" }],
      messagesByThreadId: {
        ta: [{ id: "u-a0", thread_id: "ta", role: "user", content: "A0", created_at: "2026-12-19T00:00:00.000Z" }],
      },
      messagesCacheOrder: ["ta"],
      pendingUploads: {
        ta: { messageId: "tmp-a-1", uploadId: "up-a-1", composerText: "draft A" },
      },
    }
    lru = agentReducer(lru, { type: "SET_ACTIVE_THREAD", threadId: "tb" })
    lru = agentReducer(lru, { type: "SET_MESSAGES", threadId: "tb", messages: [] })
    lru = agentReducer(lru, { type: "SET_ACTIVE_THREAD", threadId: "tc" })
    lru = agentReducer(lru, { type: "SET_MESSAGES", threadId: "tc", messages: [] })
    assert.deepEqual(Object.keys(lru.messagesByThreadId).sort(), ["tb", "tc"])
    // Now A fails while evicted from LRU!
    lru = agentReducer(lru, {
      type: "RECEIVE_THREAD_STREAM",
      threadId: "ta",
      event: {
        type: "file.upload_error",
        uploadId: "up-a-1",
        requestId: "tmp-a-1",
        message: {
          id: "ta_err_evicted",
          thread_id: "ta",
          role: "assistant",
          content: "❌ 文件过大",
          local_only: true,
          created_at: "2026-12-19T00:01:00.000Z",
        },
      },
    })
    assert.equal(
      Object.keys(lru.messagesByThreadId).length,
      2,
      "R34-P2-04: background failure on evicted thread MUST NOT insert untracked 3rd key into messagesByThreadId",
    )
    assert.deepEqual(Object.keys(lru.messagesByThreadId).sort(), ["tb", "tc"])
    // Return to A and hydrate server history -> failure notice MUST appear!
    lru = agentReducer(lru, { type: "SET_ACTIVE_THREAD", threadId: "ta" })
    lru = agentReducer(lru, {
      type: "SET_MESSAGES",
      threadId: "ta",
      messages: [{ id: "u-a0", thread_id: "ta", role: "user", content: "A0", created_at: "2026-12-19T00:00:00.000Z" }],
    })
    assert.ok(
      lru.messages.some(m => m.id === "ta_err_evicted"),
      "R34-P2-04 (Order 1): returning to evicted thread A after failure MUST surface the failure notice",
    )
  }
  //     Order 2: A upload -> B -> A fails -> C (evicts A from LRU) -> back to A + hydrate!
  {
    let lru2: AgentState = {
      ...initialState,
      activeThreadId: "ta",
      threads: [
        { id: "ta", title: "A" } as any,
        { id: "tb", title: "B" } as any,
        { id: "tc", title: "C" } as any,
      ],
      messages: [{ id: "u-a0", thread_id: "ta", role: "user", content: "A0", created_at: "2026-12-19T00:00:00.000Z" }],
      messagesByThreadId: {
        ta: [{ id: "u-a0", thread_id: "ta", role: "user", content: "A0", created_at: "2026-12-19T00:00:00.000Z" }],
      },
      messagesCacheOrder: ["ta"],
      pendingUploads: {
        ta: { messageId: "tmp-a-2", uploadId: "up-a-2", composerText: "draft A2" },
      },
    }
    lru2 = agentReducer(lru2, { type: "SET_ACTIVE_THREAD", threadId: "tb" })
    lru2 = agentReducer(lru2, { type: "SET_MESSAGES", threadId: "tb", messages: [] })
    lru2 = agentReducer(lru2, {
      type: "RECEIVE_THREAD_STREAM",
      threadId: "ta",
      event: {
        type: "file.upload_error",
        uploadId: "up-a-2",
        requestId: "tmp-a-2",
        message: {
          id: "ta_err_then_evicted",
          thread_id: "ta",
          role: "assistant",
          content: "❌ 格式不支持",
          local_only: true,
          created_at: "2026-12-19T00:02:00.000Z",
        },
      },
    })
    lru2 = agentReducer(lru2, { type: "SET_ACTIVE_THREAD", threadId: "tc" })
    lru2 = agentReducer(lru2, { type: "SET_MESSAGES", threadId: "tc", messages: [] })
    assert.deepEqual(Object.keys(lru2.messagesByThreadId).sort(), ["tb", "tc"])
    // Return to A and hydrate -> notice MUST STILL survive LRU eviction!
    lru2 = agentReducer(lru2, { type: "SET_ACTIVE_THREAD", threadId: "ta" })
    lru2 = agentReducer(lru2, {
      type: "SET_MESSAGES",
      threadId: "ta",
      messages: [{ id: "u-a0", thread_id: "ta", role: "user", content: "A0", created_at: "2026-12-19T00:00:00.000Z" }],
    })
    assert.ok(
      lru2.messages.some(m => m.id === "ta_err_then_evicted"),
      "R34-P2-04 (Order 2): returning to thread A after post-failure LRU eviction MUST STILL surface the failure notice",
    )
  }
})

test("R35-P1-05 & R35-P2-01..03: independent upload/staging/model busy retirement, multipart abort, background transport notice, and synthetic error local_only", async () => {
  const errMsg = (id: string, threadId: string, content = "❌ 上传失败") => {
    return {
      id,
      thread_id: threadId,
      role: "assistant" as const,
      content,
      local_only: true,
      created_at: "2026-12-19T00:05:00.000Z",
    }
  }

  // 1. R35-P1-05 Row 1: Anonymous staging A snapshot + correlated Upload B fails -> MUST stay busy!
  {
    let st: AgentState = {
      ...initialState,
      activeThreadId: "t1",
      threadBusyById: { t1: true },
      uploadBusyByThreadId: { t1: {} },
    }
    st = agentReducer(st, {
      type: "RECEIVE_THREAD_STREAM",
      threadId: "t1",
      event: {
        type: "file.upload_error",
        uploadId: "upload-b",
        requestId: "req-b",
        message: errMsg("e-b1", "t1"),
      },
    })
    assert.equal(st.threadBusyById.t1, true, "R35-P1-05 Row 1: anonymous staging A MUST stay busy when correlated B fails")
    assert.ok(st.uploadBusyByThreadId?.t1, "R35-P1-05 Row 1: uploadBusyByThreadId for A MUST remain")
  }

  // 2. R35-P1-05 Row 2 & Row 3: Parsing A (correlated) + local pending B -> Upload B fails -> pending B retired, A stays busy!
  {
    let st: AgentState = {
      ...initialState,
      activeThreadId: "t1",
      isProcessing: true,
      threadBusyById: { t1: true },
      uploadBusyByThreadId: { t1: { uploadId: "upload-a", requestId: "req-a" } },
      pendingUploads: { t1: { messageId: "req-b", uploadId: "upload-b", composerText: "draft B" } },
    }
    st = agentReducer(st, {
      type: "RECEIVE_THREAD_STREAM",
      threadId: "t1",
      event: {
        type: "file.upload_error",
        uploadId: "upload-b",
        requestId: "req-b",
        message: errMsg("e-b2", "t1"),
      },
    })
    assert.equal(st.pendingUploads.t1, undefined, "R35-P1-05 Row 3: matching local pending B MUST retire")
    assert.deepEqual(
      st.uploadBusyByThreadId?.t1,
      { uploadId: "upload-a", requestId: "req-a" },
      "R35-P1-05 Row 3: tracked parsing A MUST NOT be retired by B's failure",
    )
    assert.equal(st.threadBusyById.t1, true, "R35-P1-05 Row 3: thread MUST stay busy while A is still parsing")
    // Now A itself finishes -> cleanly retires!
    st = agentReducer(st, {
      type: "RECEIVE_THREAD_STREAM",
      threadId: "t1",
      event: { type: "file.uploaded", uploadId: "upload-a", requestId: "req-a" },
    })
    assert.equal(st.uploadBusyByThreadId?.t1, undefined)
    assert.equal(st.threadBusyById.t1, undefined, "R35-P1-05 Row 3: thread retires once A finishes")
  }

  // 3. R35-P1-05 Row 4: Durable primary `chat.user` before first token -> local upload fails -> MUST stay busy!
  {
    let st: AgentState = {
      ...initialState,
      activeThreadId: "t1",
      pendingUploads: { t1: { messageId: "req-u", uploadId: "upload-u", composerText: "cap" } },
    }
    st = agentReducer(st, {
      type: "ADD_MESSAGE",
      source: "chat.user",
      message: {
        id: "durable-user-101",
        thread_id: "t1",
        role: "user",
        content: "hi",
        created_at: "2026-12-19T00:05:00.000Z",
      },
    })
    assert.equal(st.modelBusyByThreadId?.t1, true, "R35-P1-05 Row 4: durable chat.user MUST set modelBusyByThreadId")
    assert.equal(st.threadBusyById.t1, true)
    st = agentReducer(st, {
      type: "RECEIVE_THREAD_STREAM",
      threadId: "t1",
      event: {
        type: "file.upload_error",
        uploadId: "upload-u",
        requestId: "req-u",
        message: errMsg("e-u1", "t1"),
      },
    })
    assert.equal(st.pendingUploads.t1, undefined)
    assert.equal(st.modelBusyByThreadId?.t1, true, "R35-P1-05 Row 4: pre-token primary model run MUST stay busy")
    assert.equal(st.threadBusyById.t1, true, "R35-P1-05 Row 4: thread Stop control MUST stay reachable")
  }

  // 4. R35-P1-05: Generic `case "error"` MUST NOT retire active upload/staging busy while pending/tracked upload remains!
  {
    let st: AgentState = {
      ...initialState,
      activeThreadId: "t1",
      isProcessing: true,
      threadBusyById: { t1: true },
      uploadBusyByThreadId: { t1: { uploadId: "upload-parse", requestId: "req-parse" } },
      pendingUploads: { t1: { messageId: "req-parse", uploadId: "upload-parse", composerText: "doc" } },
    }
    st = agentReducer(st, {
      type: "RECEIVE_THREAD_STREAM",
      threadId: "t1",
      event: {
        type: "error",
        message: {
          id: "error_123",
          thread_id: "t1",
          role: "assistant",
          content: "❌ thread_busy",
          created_at: "2026-12-19T00:05:00.000Z",
        },
      },
    })
    assert.equal(st.threadBusyById.t1, true, "R35-P1-05: generic error MUST NOT clear active upload busy")
    assert.equal(st.isProcessing, true, "R35-P1-05: active upload processing state MUST survive generic error")
    assert.ok(st.uploadBusyByThreadId?.t1)
    assert.equal(
      st.messages.find(m => m.id === "error_123")?.local_only,
      true,
      "R35-P2-03: generic error row MUST carry local_only: true",
    )
  }

  // 5. R35-P2-01: 10 MiB multipart `sendComposerUpload` cancelled after part 0 sends ZERO further parts or completion!
  {
    const tenMiBPayload = "A".repeat(10 * 1024 * 1024)
    const controller = new AbortController()
    const sentFrames: any[] = []
    const res = await sendComposerUpload(
      {
        type: "file.upload",
        threadId: "t-big",
        clientMessageId: "tmp-big-1",
        uploadId: "11111111-1111-4111-8111-111111111111",
        files: [{ content: tenMiBPayload }],
      },
      async (msg: any) => {
        sentFrames.push(msg)
        if (msg.type === "file.upload.part" && msg.index === 0) {
          controller.abort()
        }
        return { ok: true }
      },
      { signal: controller.signal },
    )
    assert.deepEqual(res, { ok: false, aborted: true }, "R35-P2-01: aborted multipart upload MUST settle as aborted")
    assert.equal(sentFrames.length, 1, "R35-P2-01: cancelling after part 0 MUST send ZERO subsequent parts or completion")
    assert.equal(sentFrames[0].type, "file.upload.part")
    assert.equal(sentFrames[0].index, 0)
  }

  // 6. R35-P2-02: Background transport failure retains durable notice across LRU eviction via ENQUEUE_THREAD_NOTICE!
  {
    const ops = uploadSendFailureOps({
      clientMessageId: "tmp-bg-1",
      uploadThreadId: "ta",
      sendOutcome: "error",
      swErr: "附件传输中断",
      applyToActivePanel: false,
      composerText: "bg caption",
    })
    const bgNotice = ops.find(o => o.op === "background_error_notice")
    if (!bgNotice || bgNotice.op !== "background_error_notice") {
      assert.fail("R35-P2-02: MUST emit background_error_notice")
    }
    assert.equal(ops.some(o => o.op === "unlock_panel" || o.op === "error_bubble"), false)

    let st: AgentState = {
      ...initialState,
      activeThreadId: "tb",
      threads: [{ id: "ta", title: "A" } as any, { id: "tb", title: "B" } as any, { id: "tc", title: "C" } as any],
      messagesByThreadId: { tb: [], tc: [] },
      messagesCacheOrder: ["tb", "tc"],
    }
    st = agentReducer(st, {
      type: "ENQUEUE_THREAD_NOTICE",
      threadId: bgNotice.threadId,
      message: {
        id: "ta_send_err_1",
        thread_id: "ta",
        role: "assistant",
        content: bgNotice.content,
        local_only: true,
        created_at: "2026-12-19T00:06:00.000Z",
      },
    })
    assert.deepEqual(
      Object.keys(st.messagesByThreadId).sort(),
      ["tb", "tc"],
      "R35-P2-02: ENQUEUE_THREAD_NOTICE MUST respect 2-entry transcript LRU",
    )
    st = agentReducer(st, { type: "SET_ACTIVE_THREAD", threadId: "ta" })
    st = agentReducer(st, { type: "SET_MESSAGES", threadId: "ta", messages: [] })
    const landed = st.messages.find(m => m.id === "ta_send_err_1")
    assert.ok(landed, "R35-P2-02: returning to thread A MUST surface background transport failure notice")
    assert.equal(landed?.local_only, true)
  }

  // 7. R35-P2-03: Synthetic `FAIL_THREAD_FORK` marks `local_only: true`, and `useWebSocket.ts` marks fork/generic errors `local_only: true` and handles management `thread.update` errors without killing busy!
  {
    let st: AgentState = {
      ...initialState,
      activeThreadId: "t1",
      activeThreadSelectionRevision: 2,
      pendingThreadFork: { operationId: "op-fork-1", sourceThread: "t1", selectionRevision: 2 },
    }
    st = agentReducer(st, {
      type: "FAIL_THREAD_FORK",
      operationId: "op-fork-1",
      message: {
        id: "error_op-fork-1",
        thread_id: "",
        role: "assistant",
        content: "thread_busy",
        created_at: "2026-12-19T00:06:00.000Z",
      },
    })
    const forkRow = st.messages.find(m => m.id === "error_op-fork-1")
    assert.ok(forkRow)
    assert.equal(forkRow?.local_only, true, "R35-P2-03: FAIL_THREAD_FORK row MUST carry local_only: true")

    const wsSrc = readFileSync(resolve(process.cwd(), "src/sidepanel/hooks/useWebSocket.ts"), "utf8")
    assert.ok(
      wsSrc.includes("isNonChatManagementErrorVerb(msg.request_type)") &&
        wsSrc.includes('id: `error_${msg.operation_id}`') &&
        wsSrc.includes("local_only: true"),
      "R35-P1-05 & R35-P2-03: useWebSocket.ts must route management errors cleanly and mark synthetic errors local_only",
    )
  }
})

test("R36-P1-06, R36-P1-07, R36-P2-01 & R36-P2-02: atomic upload settlement preserves independent busy owners, management error verb coverage, cross-view multipart abort & post-final race, and callback-before-broadcast refusal notice ordering", async () => {
  const errMsg = (id: string, threadId: string, content = "❌ 上传失败") => {
    return {
      id,
      thread_id: threadId,
      role: "assistant" as const,
      content,
      local_only: true,
      created_at: "2026-12-19T00:10:00.000Z",
    }
  }

  // 1. R36-P1-06 Case A: durable primary run A + local upload B fails (`file.upload_error(B)`) +
  //    late `SETTLE_UPLOAD_TRANSPORT` for B (both refusal & aborted) MUST preserve A's busy state!
  for (const aborted of [false, true]) {
    let st: AgentState = {
      ...initialState,
      activeThreadId: "t-busy",
      isProcessing: true,
      processingStatus: "正在回答…",
      threadBusyById: { "t-busy": true },
      modelBusyByThreadId: { "t-busy": true },
      pendingUploads: {
        "t-busy": { messageId: "req-b", uploadId: "up-b", composerText: "draft B" },
      },
      messages: [
        { id: "u-a", thread_id: "t-busy", role: "user", content: "primary A", created_at: "2026-12-19T00:09:00.000Z" },
        { id: "req-b", thread_id: "t-busy", role: "user", content: "draft B\n📎 b.pdf", created_at: "2026-12-19T00:09:01.000Z" },
      ],
    }
    st = agentReducer(st, {
      type: "RECEIVE_THREAD_STREAM",
      threadId: "t-busy",
      event: {
        type: "file.upload_error",
        uploadId: "up-b",
        requestId: "req-b",
        message: errMsg("err-b", "t-busy"),
      },
    })
    assert.equal(st.modelBusyByThreadId?.["t-busy"], true)
    assert.equal(st.threadBusyById["t-busy"], true)
    // Late local upload transport callback settles B atomically -> MUST NOT unlock active primary A!
    st = agentReducer(st, {
      type: "SETTLE_UPLOAD_TRANSPORT",
      threadId: "t-busy",
      messageId: "req-b",
      uploadId: "up-b",
      rememberRefused: !aborted,
    })
    assert.equal(st.modelBusyByThreadId?.["t-busy"], true, `R36-P1-06 (aborted=${aborted}): modelBusy MUST stay true`)
    assert.equal(st.threadBusyById["t-busy"], true, `R36-P1-06 (aborted=${aborted}): threadBusyById MUST stay true`)
    assert.equal(st.isProcessing, true, `R36-P1-06 (aborted=${aborted}): isProcessing MUST stay true for Stop control`)
  }

  // 2. R36-P1-06 Case B: tracked parsing upload A + cancelled local upload B -> A MUST remain busy!
  {
    let st: AgentState = {
      ...initialState,
      activeThreadId: "t-up2",
      isProcessing: true,
      threadBusyById: { "t-up2": true },
      uploadBusyByThreadId: { "t-up2": { uploadId: "up-a", requestId: "req-a" } },
      pendingUploads: {
        "t-up2": { messageId: "req-b", uploadId: "up-b", composerText: "draft B" },
      },
    }
    st = agentReducer(st, {
      type: "SETTLE_UPLOAD_TRANSPORT",
      threadId: "t-up2",
      messageId: "req-b",
      uploadId: "up-b",
    })
    assert.equal(st.pendingUploads["t-up2"], undefined)
    assert.deepEqual(st.uploadBusyByThreadId?.["t-up2"], { uploadId: "up-a", requestId: "req-a" })
    assert.equal(st.threadBusyById["t-up2"], true, "R36-P1-06: settling B MUST preserve tracked upload A busy")
    assert.equal(st.isProcessing, true)
  }

  // 3. R36-P1-07: `isNonChatManagementErrorVerb` covers `thread.generate_title` and entire non-chat management class
  //    while leaving chat/select/fork errors intact!
  for (const verb of [
    "thread.generate_title",
    "thread.update",
    "thread.pin",
    "thread.delete",
    "thread.export_obsidian",
    "thread.cleanup_empty",
    "mcp.list",
    "mcp.toggle",
    "skill.delete",
    "project.create",
    "obsidian.profile",
    "task_loop.cancel",
    "overlay.shell.open",
  ]) {
    assert.equal(
      isNonChatManagementErrorVerb(verb),
      true,
      `R36-P1-07: ${verb} MUST route as non-chat management error without clearing busy`,
    )
  }
  for (const chatVerb of ["thread.select", "thread.fork", "chat.create", "chat.regenerate", "", undefined, null]) {
    assert.equal(
      isNonChatManagementErrorVerb(chatVerb),
      false,
      `R36-P1-07: ${String(chatVerb)} MUST NOT be swallowed as management verb`,
    )
  }

  // 4. R36-P2-01: (a) post-final-frame abort race STILL resolves `{ ok: true }` so `pendingUploads` stays intact
  //    and `file.uploaded` bumps `composerUploadClearSeq` to 1; (b) `useWebSocket` & `App.tsx` wire cross-view abort!
  {
    const controller = new AbortController()
    const res = await sendComposerUpload(
      {
        type: "file.upload",
        threadId: "t-final-race",
        clientMessageId: "tmp-race-1",
        uploadId: "33333333-3333-4333-8333-333333333333",
        files: [{ content: "AAAA" }],
      },
      async () => {
        // Abort fires while awaiting the ACK of the already-transmitted final `file.upload` frame!
        controller.abort()
        return { ok: true }
      },
      { signal: controller.signal },
    )
    assert.deepEqual(
      res,
      { ok: true },
      "R36-P2-01: already-accepted final file.upload MUST resolve ok:true even if AbortSignal flipped mid-ACK",
    )
    let st: AgentState = {
      ...initialState,
      activeThreadId: "t-final-race",
      pendingUploads: {
        "t-final-race": { messageId: "tmp-race-1", uploadId: "33333333-3333-4333-8333-333333333333", composerText: "hi" },
      },
    }
    st = agentReducer(st, {
      type: "RECEIVE_THREAD_STREAM",
      threadId: "t-final-race",
      event: { type: "file.uploaded", uploadId: "33333333-3333-4333-8333-333333333333", requestId: "tmp-race-1" },
    })
    assert.equal(st.composerUploadClearSeq, 1)
    assert.equal(st.composerUploadClearByThread?.["t-final-race"], 1)

    const wsSrc = readFileSync(resolve(process.cwd(), "src/sidepanel/hooks/useWebSocket.ts"), "utf8")
    const appSrc = readFileSync(resolve(process.cwd(), "src/sidepanel/App.tsx"), "utf8")
    assert.ok(wsSrc.includes('"cmspark:abort-thread-upload"'), "R36-P2-01: useWebSocket must broadcast cross-view upload abort")
    assert.ok(appSrc.includes('"cmspark:abort-thread-upload"'), "R36-P2-01: App must abort multipart loop on cross-view chat.aborted")
  }

  // 5. R36-P2-02: Both callback/broadcast orderings on background refusal yield EXACTLY 1 durable notice,
  //    AND `background/index.ts` broadcasts correlated `file.upload_error` on unsupported `chat_context`!
  for (const order of ["broadcast_first", "callback_first"] as const) {
    let st: AgentState = {
      ...initialState,
      activeThreadId: "tb",
      threads: [{ id: "ta", title: "A" } as any, { id: "tb", title: "B" } as any, { id: "tc", title: "C" } as any],
      messagesByThreadId: { tb: [], tc: [] },
      messagesCacheOrder: ["tb", "tc"],
      pendingUploads: {
        ta: { messageId: "req-ref-1", uploadId: "up-ref-1", composerText: "caption A" },
      },
    }
    const broadcastAction = {
      type: "RECEIVE_THREAD_STREAM" as const,
      threadId: "ta",
      event: {
        type: "file.upload_error" as const,
        uploadId: "up-ref-1",
        requestId: "req-ref-1",
        message: errMsg("ta_ref_broadcast", "ta", "❌ 当前桌面版本不支持该功能"),
      },
    }
    const callbackAction = {
      type: "SETTLE_UPLOAD_TRANSPORT" as const,
      threadId: "ta",
      messageId: "req-ref-1",
      uploadId: "up-ref-1",
      rememberRefused: true,
    }
    if (order === "broadcast_first") {
      st = agentReducer(st, broadcastAction)
      st = agentReducer(st, callbackAction)
    } else {
      st = agentReducer(st, callbackAction)
      st = agentReducer(st, broadcastAction)
    }
    // Return to thread A & hydrate -> MUST have EXACTLY 1 durable notice!
    st = agentReducer(st, { type: "SET_ACTIVE_THREAD", threadId: "ta" })
    st = agentReducer(st, { type: "SET_MESSAGES", threadId: "ta", messages: [] })
    const notices = st.messages.filter(m => m.id === "ta_ref_broadcast")
    assert.equal(notices.length, 1, `R36-P2-02 (${order}): MUST deliver exactly 1 durable background refusal notice`)
  }
  const bgSrc = readFileSync(resolve(process.cwd(), "src/background/index.ts"), "utf8")
  const ctxBlockStart = bgSrc.indexOf('["chat.send", "chat.regenerate", "file.upload"]')
  const ctxBlock = bgSrc.slice(ctxBlockStart, ctxBlockStart + 1800)
  assert.ok(
    ctxBlockStart > 0 && ctxBlock.includes('"file.upload_error"') && ctxBlock.includes("upload_id"),
    "R36-P2-02: background/index.ts must broadcast correlated file.upload_error on unsupported chat_context",
  )
})

test("R37-P1-05, R37-P1-06, R37-P2-01 & R37-P2-02: non-chat resource errors preserve Stop, late upload settlement preserves newer unacknowledged primary send & never duplicates acknowledged caption restore, and rejected multipart uploads deduplicate errors & abort matching transport", async () => {
  const errMsg = (id: string, threadId: string, content = "❌ 上传失败") => {
    return {
      id,
      thread_id: threadId,
      role: "assistant" as const,
      content,
      local_only: true,
      created_at: "2026-12-19T00:15:00.000Z",
    }
  }

  // 1. R37-P1-05: `knowledge.get` and all other non-conversation resource/management verbs
  //    route away from conversation termination by default, while `chat.*`/`file.upload*`/`thread.select`/`thread.fork`/untyped do not!
  for (const resourceVerb of [
    "knowledge.get",
    "knowledge.list",
    "knowledge.delete",
    "knowledge.preview",
    "pack.list",
    "schedule.update",
    "todo.create",
    "thread.generate_title",
    "mcp.list",
    "skill.delete",
    "overlay.shell.open",
  ]) {
    assert.equal(
      isNonChatManagementErrorVerb(resourceVerb),
      true,
      `R37-P1-05: ${resourceVerb} MUST NOT terminate active conversation busy/Stop`,
    )
  }
  for (const chatVerb of ["chat.create", "chat.regenerate", "file.upload", "file.upload.part", "thread.select", "thread.fork", "", undefined]) {
    assert.equal(
      isNonChatManagementErrorVerb(chatVerb),
      false,
      `R37-P1-05: ${String(chatVerb)} MUST NOT be swallowed as non-chat management verb`,
    )
  }
  const wsSrc = readFileSync(resolve(process.cwd(), "src/sidepanel/hooks/useWebSocket.ts"), "utf8")
  const historyIdx = wsSrc.indexOf("const historyFailure = threadHistoryFailure(msg)")
  const nonChatIdx = wsSrc.indexOf("if (isNonChatManagementErrorVerb(msg.request_type))")
  const streamErrIdx = wsSrc.indexOf('stream({ type: "error", message:')
  assert.ok(
    historyIdx > 0 && nonChatIdx > historyIdx && streamErrIdx > nonChatIdx,
    "R37-P1-05: non-chat management verb guard MUST run after specialized handlers and before generic stream({ type: 'error' })",
  )

  // 2. R37-P1-06: Exact Codex trace — Upload B settled by `file.upload_error`, user sends new
  //    unacknowledged primary text request C (BEFORE durable `chat.user`), then B's delayed
  //    `SETTLE_UPLOAD_TRANSPORT` fires -> C's busy state & Stop control MUST remain intact!
  {
    let st: AgentState = {
      ...initialState,
      activeThreadId: "t-a",
      isProcessing: true,
      threadBusyById: { "t-a": true },
      pendingUploads: {
        "t-a": { messageId: "req-b", uploadId: "up-b", composerText: "caption B" },
      },
    }
    st = agentReducer(st, {
      type: "RECEIVE_THREAD_STREAM",
      threadId: "t-a",
      event: {
        type: "file.upload_error",
        uploadId: "up-b",
        requestId: "req-b",
        message: errMsg("t-a_upload_err_up-b", "t-a"),
      },
    })
    assert.ok(!st.threadBusyById["t-a"])
    assert.equal(st.isProcessing, false)
    // User immediately sends a new text-only primary request C (before durable chat.user arrives):
    st = agentReducer(st, {
      type: "SET_PENDING_CHAT_SEND",
      send: { id: "req-c", threadId: "t-a", text: "new primary C", primary: true },
    })
    st = agentReducer(st, { type: "SET_THREAD_BUSY", threadId: "t-a", busy: true })
    st = agentReducer(st, { type: "SET_PROCESSING", isProcessing: true })
    // Delayed transport callback for already-settled B arrives:
    st = agentReducer(st, {
      type: "SETTLE_UPLOAD_TRANSPORT",
      threadId: "t-a",
      messageId: "req-b",
      uploadId: "up-b",
      rememberRefused: true,
    })
    assert.equal(st.threadBusyById["t-a"], true, "R37-P1-06: late B settlement MUST NOT clear newer primary C threadBusyById")
    assert.equal(st.isProcessing, true, "R37-P1-06: late B settlement MUST NOT clear newer primary C isProcessing")
    assert.ok(st.pendingChatSends["req-c"], "R37-P1-06: pending primary C MUST remain tracked")
  }

  // 3. R37-P2-01: Exact Codex trace — refusal broadcast restores caption B -> React effect
  //    acknowledges via `SETTLE_COMPOSER_RESTORES` -> delayed callback arrives WITH `restore`
  //    payload -> MUST NOT re-enqueue caption B or trigger a second conflict!
  {
    let st: AgentState = {
      ...initialState,
      activeThreadId: "t-rest",
      pendingUploads: {
        "t-rest": { messageId: "req-b-rest", uploadId: "up-b-rest", composerText: "caption B" },
      },
    }
    st = agentReducer(st, {
      type: "RECEIVE_THREAD_STREAM",
      threadId: "t-rest",
      event: {
        type: "file.upload_error",
        uploadId: "up-b-rest",
        requestId: "req-b-rest",
        message: errMsg("t-rest_upload_err_up-b-rest", "t-rest"),
      },
    })
    assert.equal(st.composerRestores.length, 1)
    assert.equal(st.composerRestores[0]?.id, "req-b-rest")
    // React effect applies & settles the restore:
    st = agentReducer(st, {
      type: "SETTLE_COMPOSER_RESTORES",
      appliedIds: ["req-b-rest"],
      conflictedIds: [],
    })
    assert.equal(st.composerRestores.length, 0)
    // Delayed transport callback fires carrying the exact production `restore` payload:
    st = agentReducer(st, {
      type: "SETTLE_UPLOAD_TRANSPORT",
      threadId: "t-rest",
      messageId: "req-b-rest",
      uploadId: "up-b-rest",
      rememberRefused: true,
      restore: { id: "req-b-rest", threadId: "t-rest", text: "caption B" },
    })
    assert.equal(
      st.composerRestores.length,
      0,
      "R37-P2-01: delayed transport callback MUST NOT re-enqueue an already-settled caption restoration",
    )
  }

  // 4. R37-P2-02: Repeated correlated `file.upload_error` frames for the same upload produce
  //    EXACTLY 1 transcript row (deterministic ID), and `useWebSocket` + `App.tsx` abort ONLY the matching upload!
  {
    let st: AgentState = {
      ...initialState,
      activeThreadId: "t-dup",
      pendingUploads: {
        "t-dup": { messageId: "req-dup", uploadId: "up-dup", composerText: "part B" },
      },
    }
    const corrErr = errMsg("t-dup_upload_err_up-dup", "t-dup", "❌ 附件上传冲突")
    st = agentReducer(st, {
      type: "RECEIVE_THREAD_STREAM",
      threadId: "t-dup",
      event: { type: "file.upload_error", uploadId: "up-dup", requestId: "req-dup", message: corrErr },
    })
    st = agentReducer(st, {
      type: "RECEIVE_THREAD_STREAM",
      threadId: "t-dup",
      event: { type: "file.upload_error", uploadId: "up-dup", requestId: "req-dup", message: corrErr },
    })
    assert.equal(
      st.messages.filter(m => m.id === "t-dup_upload_err_up-dup").length,
      1,
      "R37-P2-02: repeated correlated file.upload_error frames MUST deduplicate to 1 transcript row",
    )
    const appSrc = readFileSync(resolve(process.cwd(), "src/sidepanel/App.tsx"), "utf8")
    assert.ok(
      wsSrc.includes("const corrKey = uploadId || requestId") &&
        wsSrc.includes('new CustomEvent("cmspark:abort-thread-upload"') &&
        appSrc.includes("active.uploadId === detail.uploadId"),
      "R37-P2-02: useWebSocket & App must deduplicate correlated upload errors and abort only the matching rejected multipart transport",
    )
  }
})

test("R38-P1-05, R38-P1-06 & R38-P1-07: overlay standby defense-in-depth preserves live conversation, secondary idle_enqueue clears stale busy without counting non-primary pending sends, and delayed chat.aborted for upload A preserves replacement upload B", async () => {
  const errMsg = (id: string, threadId: string, content = "❌ 错误") => {
    return {
      id,
      thread_id: threadId,
      role: "assistant" as const,
      content,
      local_only: true,
      created_at: "2026-12-20T00:01:00.000Z",
    }
  }

  // 1. R38-P1-05: Even if a legacy companion sends `chat.error` carrying `OVERLAY_STANDBY`,
  //    a live streaming conversation MUST NOT lose `isProcessing`, `threadBusyById`,
  //    `modelBusyByThreadId`, or `streamingContent` — and management verbs (`thread.update`,
  //    `mcp.set_selection`) classify as non-chat management errors!
  {
    let st: AgentState = {
      ...initialState,
      activeThreadId: "t-live",
      isProcessing: true,
      processingStatus: "正在回答…",
      streamingContent: "partial answer",
      threadBusyById: { "t-live": true },
      modelBusyByThreadId: { "t-live": true },
    }
    st = agentReducer(st, {
      type: "RECEIVE_THREAD_STREAM",
      threadId: "t-live",
      event: {
        type: "chat.error",
        standby: "悬浮窗",
        preserveBusy: false,
        message: null,
      },
    })
    assert.equal(st.isProcessing, true, "R38-P1-05: OVERLAY_STANDBY MUST preserve live isProcessing")
    assert.equal(st.threadBusyById["t-live"], true, "R38-P1-05: OVERLAY_STANDBY MUST preserve threadBusyById")
    assert.equal(st.modelBusyByThreadId?.["t-live"], true, "R38-P1-05: OVERLAY_STANDBY MUST preserve modelBusyByThreadId")
    assert.equal(st.streamingContent, "partial answer", "R38-P1-05: OVERLAY_STANDBY MUST preserve streamingContent")
    assert.deepEqual(st.overlayStandby, { label: "悬浮窗" })
    assert.equal(isNonChatManagementErrorVerb("thread.update"), true)
    assert.equal(isNonChatManagementErrorVerb("mcp.set_selection"), true)
  }

  // 2. R38-P1-06: Exact Codex 4-step trace — tracked upload A + secondary steer/enqueue B
  //    (`primary` omitted) -> `file.upload_error(A)` -> secondary `chat.error(B)` (`idle_enqueue`)
  //    MUST clear `threadBusyById` & `isProcessing`, while `use-scoped-run-busy.ts` checks
  //    `entry.primary === true` and includes `state.pendingChatSends` in its memo deps!
  {
    let st: AgentState = {
      ...initialState,
      activeThreadId: "t-a",
      isProcessing: true,
      processingStatus: "正在上传附件…",
      threadBusyById: { "t-a": true },
      uploadBusyByThreadId: { "t-a": { uploadId: "up-a", requestId: "req-a" } },
    }
    // Step 2: Submit secondary steer/enqueue request B (no `primary: true`) while A is busy:
    st = agentReducer(st, {
      type: "SET_PENDING_CHAT_SEND",
      send: { id: "req-b", threadId: "t-a", text: "steer B" },
    })
    // Step 3: Receive `file.upload_error(A)`:
    st = agentReducer(st, {
      type: "RECEIVE_THREAD_STREAM",
      threadId: "t-a",
      event: {
        type: "file.upload_error",
        uploadId: "up-a",
        requestId: "req-a",
        message: errMsg("t-a_upload_err_up-a", "t-a", "❌ 上传失败"),
      },
    })
    // Already cleared cleanly on step 3 because B is secondary (NOT primary)!
    assert.deepEqual(st.uploadBusyByThreadId ?? {}, {})
    assert.deepEqual(st.threadBusyById, {}, "R38-P1-06: secondary pending send MUST NOT keep threadBusyById after upload A fails")
    assert.equal(st.isProcessing, false, "R38-P1-06: secondary pending send MUST NOT strand isProcessing")

    // Step 4: Even if `threadBusyById` was still set when correlated `idle_enqueue` arrives for B,
    // `idleHint: true` MUST reconcile it cleanly back to idle!
    st = { ...st, threadBusyById: { "t-a": true }, isProcessing: true }
    st = agentReducer(st, {
      type: "RECEIVE_THREAD_STREAM",
      threadId: "t-a",
      event: {
        type: "chat.error",
        standby: null,
        preserveBusy: true,
        idleHint: true,
        requestId: "req-b",
        message: errMsg("t-a_idle_enqueue", "t-a", "当前没有进行中的回复"),
      },
    })
    assert.deepEqual(st.threadBusyById, {}, "R38-P1-06: idle_enqueue MUST clear stale threadBusyById when no primary owner exists")
    assert.equal(st.isProcessing, false, "R38-P1-06: idle_enqueue MUST clear stale isProcessing")
    assert.deepEqual(st.modelBusyByThreadId ?? {}, {})
    assert.deepEqual(st.uploadBusyByThreadId ?? {}, {})
    assert.deepEqual(st.pendingChatSends, {})

    const scopedSrc = readFileSync(resolve(process.cwd(), "src/sidepanel/hooks/use-scoped-run-busy.ts"), "utf8")
    assert.ok(
      scopedSrc.includes("entry.primary === true") &&
        scopedSrc.includes("state.pendingChatSends,"),
      "R38-P1-06: use-scoped-run-busy.ts must require entry.primary === true and list state.pendingChatSends in useMemo deps",
    )
  }

  // 3. R38-P1-07: Exact Codex 3-row matrix with compiled `sendComposerUpload` + actual `App.tsx`
  //    abort handler + `useWebSocket` `chat.aborted` correlation + `agentReducer`:
  //    while multipart upload B is in flight:
  //    (1) correlated `file.upload_error(A)` -> B completes!
  //    (2) correlated `file.upload_error(B)` -> B stops immediately!
  //    (3) delayed `chat.aborted` for A (`upload_id: "up-a"` OR `cancelled_upload: false`) -> B completes & stays busy!
  //    (4) matching `chat.aborted` for B (`upload_id: "up-b"`) -> B stops immediately & clears busy!
  {
    type UploadRow =
      | "foreign_error_a"
      | "matching_error_b"
      | "delayed_aborted_a"
      | "delayed_aborted_no_upload"
      | "matching_aborted_b"

    const runMatrixRow = async (row: UploadRow) => {
      const activeUploads = new Map<string, { controller: AbortController; uploadId: string; clientMessageId: string }>()
      const onAbortThreadUpload = (detail: { threadId?: string; uploadId?: string; requestId?: string }) => {
        const tid = detail?.threadId
        if (!tid) return
        const active = activeUploads.get(tid)
        if (!active) return
        const targeted = Boolean(detail?.uploadId || detail?.requestId)
        if (targeted) {
          const matches =
            (detail?.uploadId && active.uploadId === detail.uploadId) ||
            (detail?.requestId && active.clientMessageId === detail.requestId)
          if (!matches) return
        }
        active.controller.abort()
        activeUploads.delete(tid)
      }
      const dispatchWsEvent = (msg: any) => {
        const tid = msg.thread_id
        if (msg.type === "file.upload_error") {
          const uploadId = typeof msg.upload_id === "string" && msg.upload_id ? msg.upload_id : undefined
          const requestId =
            (typeof msg.id === "string" && msg.id) ||
            (typeof msg.request_id === "string" && msg.request_id) ||
            undefined
          if (tid && (uploadId || requestId)) {
            onAbortThreadUpload({ threadId: tid, ...(uploadId ? { uploadId } : {}), ...(requestId ? { requestId } : {}) })
          }
        } else if (msg.type === "chat.aborted") {
          const cancelledUploadId = typeof msg.upload_id === "string" && msg.upload_id ? msg.upload_id : undefined
          const cancelledUploadRequestId =
            typeof msg.upload_request_id === "string" && msg.upload_request_id ? msg.upload_request_id : undefined
          if (tid && (cancelledUploadId || cancelledUploadRequestId)) {
            onAbortThreadUpload({
              threadId: tid,
              ...(cancelledUploadId ? { uploadId: cancelledUploadId } : {}),
              ...(cancelledUploadRequestId ? { requestId: cancelledUploadRequestId } : {}),
            })
          } else if (tid && msg.cancelled_upload !== false) {
            onAbortThreadUpload({ threadId: tid })
          }
        }
      }

      const controller = new AbortController()
      activeUploads.set("t-up", { controller, uploadId: "up-b", clientMessageId: "req-b" })
      let st: AgentState = {
        ...initialState,
        activeThreadId: "t-up",
        isProcessing: true,
        threadBusyById: { "t-up": true },
        uploadBusyByThreadId: { "t-up": { uploadId: "up-b", requestId: "req-b" } },
        pendingUploads: { "t-up": { messageId: "req-b", uploadId: "up-b", composerText: "upload B" } },
      }
      let frameCount = 0
      const res = await sendComposerUpload(
        {
          type: "file.upload",
          threadId: "t-up",
          clientMessageId: "req-b",
          uploadId: "up-b",
          files: [{ content: "A".repeat(10 * 1024 * 1024) }],
        },
        async () => {
          frameCount += 1
          if (frameCount === 1) {
            if (row === "foreign_error_a") {
              dispatchWsEvent({ type: "file.upload_error", thread_id: "t-up", upload_id: "up-a", id: "req-a" })
            } else if (row === "matching_error_b") {
              dispatchWsEvent({ type: "file.upload_error", thread_id: "t-up", upload_id: "up-b", id: "req-b" })
            } else if (row === "delayed_aborted_a") {
              const wire = {
                type: "chat.aborted",
                thread_id: "t-up",
                stopped: false,
                cancelled: true,
                cancelled_upload: true,
                upload_id: "up-a",
                upload_request_id: "req-a",
              }
              dispatchWsEvent(wire)
              st = agentReducer(st, {
                type: "RECEIVE_THREAD_STREAM",
                threadId: "t-up",
                event: {
                  type: "chat.aborted",
                  clearBusy: true,
                  cancelledUpload: true,
                  uploadId: "up-a",
                  uploadRequestId: "req-a",
                  message: errMsg("abort-a", "t-up", "已停止"),
                },
              })
            } else if (row === "delayed_aborted_no_upload") {
              const wire = {
                type: "chat.aborted",
                thread_id: "t-up",
                stopped: true,
                cancelled: true,
                cancelled_upload: false,
              }
              dispatchWsEvent(wire)
              st = agentReducer(st, {
                type: "RECEIVE_THREAD_STREAM",
                threadId: "t-up",
                event: {
                  type: "chat.aborted",
                  clearBusy: true,
                  cancelledUpload: false,
                  message: errMsg("abort-turn", "t-up", "已停止"),
                },
              })
            } else if (row === "matching_aborted_b") {
              const wire = {
                type: "chat.aborted",
                thread_id: "t-up",
                stopped: false,
                cancelled: true,
                cancelled_upload: true,
                upload_id: "up-b",
                upload_request_id: "req-b",
              }
              dispatchWsEvent(wire)
              st = agentReducer(st, {
                type: "RECEIVE_THREAD_STREAM",
                threadId: "t-up",
                event: {
                  type: "chat.aborted",
                  clearBusy: true,
                  cancelledUpload: true,
                  uploadId: "up-b",
                  uploadRequestId: "req-b",
                  message: errMsg("abort-b", "t-up", "已停止"),
                },
              })
            }
          }
          return { ok: true }
        },
        { signal: controller.signal },
      )
      return { res, st, frameCount }
    }

    const r1 = await runMatrixRow("foreign_error_a")
    assert.deepEqual(r1.res, { ok: true }, "R38-P1-07 row 1: correlated error for A MUST let upload B complete")
    assert.ok(r1.frameCount >= 2)

    const r2 = await runMatrixRow("matching_error_b")
    assert.equal(r2.res?.ok, false, "R38-P1-07 row 2: correlated error for B MUST stop upload B immediately")
    assert.equal(r2.frameCount, 1)

    const r3a = await runMatrixRow("delayed_aborted_a")
    assert.deepEqual(r3a.res, { ok: true }, "R38-P1-07 row 3a: delayed chat.aborted for A MUST let upload B complete")
    assert.equal(r3a.st.threadBusyById["t-up"], true, "R38-P1-07 row 3a: delayed chat.aborted for A MUST preserve B busy state")
    assert.equal(r3a.st.isProcessing, true)
    assert.deepEqual(r3a.st.uploadBusyByThreadId?.["t-up"], { uploadId: "up-b", requestId: "req-b" })

    const r3b = await runMatrixRow("delayed_aborted_no_upload")
    assert.deepEqual(r3b.res, { ok: true }, "R38-P1-07 row 3b: chat.aborted with cancelled_upload:false MUST let upload B complete")
    assert.equal(r3b.st.threadBusyById["t-up"], true)
    assert.equal(r3b.st.isProcessing, true)

    const r4 = await runMatrixRow("matching_aborted_b")
    assert.equal(r4.res?.ok, false, "R38-P1-07 row 4: matching chat.aborted for B MUST stop upload B immediately")
    assert.equal(r4.frameCount, 1)
    assert.ok(!r4.st.threadBusyById["t-up"], "R38-P1-07 row 4: matching chat.aborted for B MUST clear busy")
    assert.equal(r4.st.isProcessing, false)
  }
})

test("R39-P1-06 & R39-P1-07: ID-less thread.fork standby error preserves active conversation, correlated upload cancellation retires A independently while keeping B, and model-only abort clears stale streaming text", async () => {
  const errMsg = (id: string, threadId: string, content = "已停止") => {
    return {
      id,
      thread_id: threadId,
      role: "assistant" as const,
      content,
      local_only: true,
      created_at: "2026-12-20T01:00:00.000Z",
    }
  }

  // 1. R39-P1-06: ID-less `thread.fork` standby error (`request_type: "thread.fork"`, NO `operation_id`)
  //    MUST route cleanly to APPLY_COMPOSER_LEASE + toast instead of falling through to `stream({ type: "error" })`!
  {
    const wsSrc = readFileSync(resolve(process.cwd(), "src/sidepanel/hooks/useWebSocket.ts"), "utf8")
    const forkIdx = wsSrc.indexOf('if (msg.request_type === "thread.fork")')
    assert.ok(forkIdx > 0, "R39-P1-06: useWebSocket must handle thread.fork errors even without operation_id")
    const forkBlock = wsSrc.slice(forkIdx, wsSrc.indexOf("break", forkIdx) + 5)
    assert.ok(
      forkBlock.includes('type: "APPLY_COMPOSER_LEASE"') &&
        forkBlock.includes('new CustomEvent("cmspark:toast"'),
      "R39-P1-06: ID-less thread.fork error branch must apply standby lease & toast without terminating conversation",
    )
    let st: AgentState = {
      ...initialState,
      activeThreadId: "t-live",
      isProcessing: true,
      streamingContent: "live tokens",
      threadBusyById: { "t-live": true },
      modelBusyByThreadId: { "t-live": true },
    }
    st = agentReducer(st, { type: "APPLY_COMPOSER_LEASE", threadId: "t-live", holder: "overlay" })
    assert.equal(st.isProcessing, true)
    assert.equal(st.streamingContent, "live tokens")
    assert.equal(st.threadBusyById["t-live"], true)
    assert.equal(st.modelBusyByThreadId?.["t-live"], true)
    assert.ok(st.overlayStandby?.label)
  }

  // 2. R39-P1-07 Case A: Exact Codex phantom-busy trace — tracked upload A + pending replacement B
  //    -> `chat.aborted(A)` retires A's tracked slot while keeping B busy
  //    -> `SETTLE_UPLOAD_TRANSPORT(B)` settles cleanly with ZERO phantom busy!
  {
    let st: AgentState = {
      ...initialState,
      activeThreadId: "t-ph",
      isProcessing: true,
      threadBusyById: { "t-ph": true },
      uploadBusyByThreadId: { "t-ph": { uploadId: "up-a", requestId: "req-a" } },
      pendingUploads: { "t-ph": { messageId: "req-b", uploadId: "up-b", composerText: "upload B" } },
    }
    st = agentReducer(st, {
      type: "RECEIVE_THREAD_STREAM",
      threadId: "t-ph",
      event: {
        type: "chat.aborted",
        clearBusy: true,
        cancelledUpload: true,
        uploadId: "up-a",
        uploadRequestId: "req-a",
        message: errMsg("ab-a", "t-ph"),
      },
    })
    assert.deepEqual(st.uploadBusyByThreadId ?? {}, {}, "R39-P1-07: cancelling A MUST retire A's tracked slot immediately")
    assert.equal(st.pendingUploads["t-ph"]?.uploadId, "up-b", "R39-P1-07: cancelling A MUST preserve replacement B")
    assert.equal(st.threadBusyById["t-ph"], true)
    assert.equal(st.isProcessing, true)

    // Now B settles cleanly -> ZERO phantom busy!
    st = agentReducer(st, {
      type: "SETTLE_UPLOAD_TRANSPORT",
      threadId: "t-ph",
      messageId: "req-b",
      uploadId: "up-b",
    })
    assert.deepEqual(st.uploadBusyByThreadId ?? {}, {})
    assert.deepEqual(st.pendingUploads, {})
    assert.deepEqual(st.threadBusyById, {}, "R39-P1-07: after A and B both settle, threadBusyById MUST be empty")
    assert.equal(st.isProcessing, false, "R39-P1-07: after A and B both settle, isProcessing MUST be false")
  }

  // 3. R39-P1-07 Case B: Model-only `chat.aborted` (`cancelledUpload: false`) while upload B is active
  //    MUST clear stale model `streamingContent` & `modelBusyByThreadId` while keeping upload B busy!
  {
    let st: AgentState = {
      ...initialState,
      activeThreadId: "t-mod",
      isProcessing: true,
      streamingContent: "stale partial output",
      streamingReasoning: "stale thought",
      threadBusyById: { "t-mod": true },
      modelBusyByThreadId: { "t-mod": true },
      pendingUploads: { "t-mod": { messageId: "req-b", uploadId: "up-b", composerText: "upload B" } },
    }
    st = agentReducer(st, {
      type: "RECEIVE_THREAD_STREAM",
      threadId: "t-mod",
      event: {
        type: "chat.aborted",
        clearBusy: true,
        cancelledUpload: false,
        message: errMsg("ab-mod", "t-mod"),
      },
    })
    assert.equal(st.streamingContent, "", "R39-P1-07: model-only abort MUST clear stale streamingContent")
    assert.equal(st.streamingReasoning, "", "R39-P1-07: model-only abort MUST clear stale streamingReasoning")
    assert.deepEqual(st.modelBusyByThreadId ?? {}, {})
    assert.equal(st.pendingUploads["t-mod"]?.uploadId, "up-b")
    assert.equal(st.threadBusyById["t-mod"], true)
    assert.equal(st.isProcessing, true)
  }
})

test("R40-P1-08 & R40-P1-09: cross-view multipart abort restores caption+provenance idempotently and indeterminate send reconciles cleanly", () => {
  const errMsg = (id: string, threadId: string) => {
    return {
      id,
      thread_id: threadId,
      role: "assistant" as const,
      content: "",
      interrupted: true,
      error: "已停止生成",
      created_at: "2026-12-20T00:00:00.000Z",
    }
  }

  // 1. R40-P1-08: Cross-view `chat.aborted` cancels multipart upload A BEFORE transport callback fires.
  //    Original caption + privateMaterial + sourceTaints + threadRefs MUST be restored once,
  //    optimistic bubble retracted, and late `SETTLE_UPLOAD_TRANSPORT` strictly idempotent!
  {
    const refs = [{ id: "ref-1", title: "参考线程" }]
    let st: AgentState = {
      ...initialState,
      activeThreadId: "t-up-r40",
      isProcessing: true,
      messages: [
        {
          id: "temp-up-a",
          thread_id: "t-up-r40",
          role: "user",
          content: "重要附件说明\n📎 report.pdf",
          created_at: "2026-12-20T00:00:00.000Z",
        },
      ],
      threadBusyById: { "t-up-r40": true },
      uploadBusyByThreadId: { "t-up-r40": { uploadId: "up-a", requestId: "temp-up-a" } },
      pendingUploads: {
        "t-up-r40": {
          messageId: "temp-up-a",
          uploadId: "up-a",
          composerText: "重要附件说明",
          privateMaterial: true,
          sourceTaints: 3,
          threadRefs: refs,
        },
      },
    }
    st = agentReducer(st, {
      type: "RECEIVE_THREAD_STREAM",
      threadId: "t-up-r40",
      event: {
        type: "chat.aborted",
        clearBusy: true,
        cancelledUpload: true,
        uploadId: "up-a",
        uploadRequestId: "temp-up-a",
        message: errMsg("ab-up-a", "t-up-r40"),
      },
    })
    assert.deepEqual(st.pendingUploads, {})
    assert.deepEqual(st.uploadBusyByThreadId ?? {}, {})
    assert.equal(st.isProcessing, false)
    assert.equal(st.messages.some(m => m.id === "temp-up-a"), false, "R40-P1-08: unsent optimistic bubble must retract")
    assert.equal(st.composerRestores.length, 1, "R40-P1-08: caption MUST be restored before dropping pendingUploads")
    assert.equal(st.composerRestores[0].text, "重要附件说明")
    assert.equal(st.composerRestores[0].privateMaterial, true)
    assert.equal(st.composerRestores[0].sourceTaints, 3)
    assert.deepEqual(st.composerRestores[0].threadRefs, refs)

    // Late transport callback arrives after `chat.aborted` -> strictly idempotent (still 1 restore)!
    st = agentReducer(st, {
      type: "SETTLE_UPLOAD_TRANSPORT",
      threadId: "t-up-r40",
      messageId: "temp-up-a",
      uploadId: "up-a",
      retractMessage: true,
      restore: {
        id: "temp-up-a",
        threadId: "t-up-r40",
        text: "重要附件说明",
        privateMaterial: true,
        sourceTaints: 3,
        threadRefs: refs,
      },
    })
    assert.equal(st.composerRestores.length, 1, "R40-P1-08: late transport callback MUST NOT duplicate restore")
  }

  // 2. R40-P1-09: Indeterminate `chat.send` (`sendMessage` rejected without WS disconnect)
  //    MUST immediately release busy ownership and reconcile against authoritative idle history!
  {
    let st: AgentState = {
      ...initialState,
      activeThreadId: "t-indet",
      isProcessing: true,
      messages: [
        {
          id: "cid-indet-1",
          thread_id: "t-indet",
          role: "user",
          content: "未确认发送的草稿",
          created_at: "2026-12-20T00:00:00.000Z",
        },
      ],
      threadBusyById: { "t-indet": true },
      pendingChatSends: {
        "cid-indet-1": {
          id: "cid-indet-1",
          threadId: "t-indet",
          text: "未确认发送的草稿",
          primary: true,
          privateMaterial: true,
          sourceTaints: 5,
        },
      },
    }
    st = agentReducer(st, { type: "SET_THREAD_BUSY", threadId: "t-indet", busy: false })
    st = agentReducer(st, { type: "SET_PROCESSING", isProcessing: false })
    st = agentReducer(st, { type: "MARK_PENDING_CHAT_SEND_INDETERMINATE", id: "cid-indet-1" })
    assert.equal(
      hasAnyRemainingBusy(st, "t-indet", true),
      false,
      "R40-P1-09: indeterminate send MUST NOT keep hasAnyRemainingBusy pinned true",
    )
    // Authoritative idle history WITHOUT `cid-indet-1` restores draft + provenance and retires pending entry!
    st = agentReducer(st, {
      type: "SET_MESSAGES",
      threadId: "t-indet",
      runStatus: "idle",
      messages: [],
    })
    assert.deepEqual(st.pendingChatSends, {}, "R40-P1-09: idle history MUST reconcile indeterminate send")
    assert.equal(st.composerRestores.length, 1)
    assert.equal(st.composerRestores[0].text, "未确认发送的草稿")
    assert.equal(st.composerRestores[0].privateMaterial, true)
    assert.equal(st.composerRestores[0].sourceTaints, 5)
    assert.equal(hasAnyRemainingBusy(st, "t-indet", true), false)
  }
})

test("R41-P1-06 & R41-P1-07: indeterminate steer/enqueue reconciles with provenance and rejected attachment-caption regenerate restores edit", () => {
  // 1. R41-P1-06: Indeterminate steer/enqueue follow-up send during active run reconciles
  //    against authoritative idle history (restoring draft + provenance when absent, retiring when present).
  {
    const refs = [{ id: "ref-r41", title: "内部参考" }]
    let st: AgentState = {
      ...initialState,
      activeThreadId: "t-steer-r41",
      threadBusyById: { "t-steer-r41": true },
      modelBusyByThreadId: { "t-steer-r41": true },
      pendingChatSends: {
        "steer-r41-1": {
          id: "steer-r41-1",
          threadId: "t-steer-r41",
          text: "补充一条带隐私来源的指令",
          privateMaterial: true,
          sourceTaints: 6,
          threadRefs: refs,
        },
      },
    }
    st = agentReducer(st, { type: "MARK_PENDING_CHAT_SEND_INDETERMINATE", id: "steer-r41-1" })
    // While original run is still `"llm"`, history hydration MUST NOT prematurely restore!
    st = agentReducer(st, {
      type: "SET_MESSAGES",
      threadId: "t-steer-r41",
      runStatus: "llm",
      messages: [],
    })
    assert.equal(st.composerRestores.length, 0)
    assert.ok(st.pendingChatSends["steer-r41-1"])
    // Once run finishes and authoritative idle history lacks `"steer-r41-1"`, restore once with provenance!
    st = agentReducer(st, {
      type: "SET_MESSAGES",
      threadId: "t-steer-r41",
      runStatus: "idle",
      messages: [],
    })
    assert.deepEqual(st.pendingChatSends, {})
    assert.equal(st.composerRestores.length, 1)
    assert.equal(st.composerRestores[0].text, "补充一条带隐私来源的指令")
    assert.equal(st.composerRestores[0].privateMaterial, true)
    assert.equal(st.composerRestores[0].sourceTaints, 6)
    assert.deepEqual(st.composerRestores[0].threadRefs, refs)
  }

  // 2. R41-P1-07: Edited attachment-caption `chat.regenerate` rejected by host `chat.error`
  //    or generic `error` restores the edited caption into `composerRestores`; accepted `chat.done` retires it!
  {
    for (const kind of ["chat.error", "error"] as const) {
      let st: AgentState = {
        ...initialState,
        activeThreadId: "t-regen-r41",
        isProcessing: true,
      }
      st = agentReducer(st, {
        type: "SET_PENDING_CHAT_SEND",
        send: {
          id: "regen-r41-1",
          threadId: "t-regen-r41",
          text: "修改后的附件说明文案",
          regen: true,
        },
      })
      st = agentReducer(st, {
        type: "RECEIVE_THREAD_STREAM",
        threadId: "t-regen-r41",
        event:
          kind === "chat.error"
            ? {
                type: "chat.error",
                requestId: "regen-r41-1",
                standby: null,
                message: {
                  id: "err-regen-1",
                  thread_id: "t-regen-r41",
                  role: "assistant",
                  content: "请重新附上原始文件后发送",
                  local_only: true,
                  created_at: "2026-12-20T00:00:00.000Z",
                },
              }
            : {
                type: "error",
                requestId: "regen-r41-1",
                message: {
                  id: "err-regen-2",
                  thread_id: "t-regen-r41",
                  role: "assistant",
                  content: "❌ 请重新附上原始文件后发送",
                  local_only: true,
                  created_at: "2026-12-20T00:00:00.000Z",
                },
              },
      })
      assert.deepEqual(st.pendingChatSends, {}, `R41-P1-07 (${kind}): pending regen send must clear on rejection`)
      assert.equal(st.composerRestores.length, 1, `R41-P1-07 (${kind}): edited caption MUST restore on rejection`)
      assert.equal(st.composerRestores[0].text, "修改后的附件说明文案")
    }

    // Accepted regeneration retired ONLY by correlated `SET_MESSAGES` matching `regenTargetMessageId`!
    let stOk: AgentState = {
      ...initialState,
      activeThreadId: "t-regen-ok",
      isProcessing: true,
    }
    stOk = agentReducer(stOk, {
      type: "SET_PENDING_CHAT_SEND",
      send: {
        id: "regen-r41-ok",
        threadId: "t-regen-ok",
        text: "普通改写",
        regen: true,
        regenTargetMessageId: "u-regen-target",
        regenPriorText: "原文",
      },
    })
    stOk = agentReducer(stOk, {
      type: "SET_MESSAGES",
      threadId: "t-regen-ok",
      runStatus: "llm",
      messages: [
        {
          id: "u-regen-target",
          thread_id: "t-regen-ok",
          role: "user",
          content: "普通改写",
          created_at: "2026-12-20T00:00:01.000Z",
        },
      ],
    })
    assert.deepEqual(stOk.pendingChatSends, {})
    assert.equal(stOk.composerRestores.length, 0)
  }
})

test("R42-P1-05, R42-P1-06 & R42-P1-07: queued follow-up survives predecessor chat.done, unrelated completion/older text never discard regen, and rejected regen preserves provenance", async () => {
  // 1. R42-P1-05: Both MARK_QUEUED -> MARK_INDETERMINATE and MARK_INDETERMINATE -> MARK_QUEUED
  //    MUST NOT prematurely restore queued message on predecessor `chat.done`, and durable `chat.user` settles cleanly!
  for (const order of ["queued_first", "indeterminate_first"] as const) {
    const reqId = "T_user_1760000000000_abcdef"
    let st: AgentState = {
      ...initialState,
      activeThreadId: "T",
      isProcessing: true,
      threadBusyById: { T: true },
      modelBusyByThreadId: { T: true },
    }
    st = agentReducer(st, {
      type: "SET_PENDING_CHAT_SEND",
      send: {
        id: reqId,
        threadId: "T",
        text: "caption",
        privateMaterial: true,
        sourceTaints: 1,
      },
    })
    if (order === "queued_first") {
      st = agentReducer(st, { type: "MARK_PENDING_CHAT_SEND_QUEUED", id: reqId })
      st = agentReducer(st, { type: "MARK_PENDING_CHAT_SEND_INDETERMINATE", id: reqId })
    } else {
      st = agentReducer(st, { type: "MARK_PENDING_CHAT_SEND_INDETERMINATE", id: reqId })
      st = agentReducer(st, { type: "MARK_PENDING_CHAT_SEND_QUEUED", id: reqId })
    }
    assert.equal(st.pendingChatSends[reqId]?.queued, true, `R42-P1-05 (${order}): must stay queued`)
    assert.equal(st.pendingChatSends[reqId]?.indeterminate, false, `R42-P1-05 (${order}): queued clears indeterminate`)

    // Predecessor run finishes (`chat.done`) -> MUST NOT restore queued request as unsent draft!
    st = agentReducer(st, {
      type: "RECEIVE_THREAD_STREAM",
      threadId: "T",
      event: {
        type: "chat.done",
        roundLimit: false,
        message: {
          id: "prev-a",
          thread_id: "T",
          role: "assistant",
          content: "previous run done",
          created_at: "2026-12-20T00:00:01.000Z",
        },
      },
    })
    assert.equal(st.composerRestores.length, 0, `R42-P1-05 (${order}): predecessor chat.done MUST NOT restore queued message`)
    assert.ok(st.pendingChatSends[reqId], `R42-P1-05 (${order}): queued send stays pending until durable chat.user`)

    // Durable `chat.user` acceptance of the queued request retires pending entry with zero restores!
    st = agentReducer(st, {
      type: "ADD_MESSAGE",
      source: "chat.user",
      message: {
        id: "durable-queued-1",
        thread_id: "T",
        role: "user",
        content: "caption",
        client_message_id: reqId,
        created_at: "2026-12-20T00:00:02.000Z",
      },
    })
    assert.deepEqual(st.pendingChatSends, {}, `R42-P1-05 (${order}): durable chat.user retires pending entry`)
    assert.equal(st.composerRestores.length, 0, `R42-P1-05 (${order}): zero stale restores after durable acceptance`)
    // Provenance from pending entry is preserved onto the durable message!
    const durableMsg = st.messages.find((m) => m.id === "durable-queued-1")
    assert.equal(durableMsg?.private_material, true)
    assert.equal(durableMsg?.source_taints, 1)
  }

  // 2. R42-P1-06 Case A: Unrelated `chat.done` (previous run A) before `chat.error(requestId: "B")`
  //    MUST NOT discard pending regen `"B"`!
  {
    let st: AgentState = {
      ...initialState,
      activeThreadId: "T",
      isProcessing: true,
    }
    st = agentReducer(st, {
      type: "SET_PENDING_CHAT_SEND",
      send: {
        id: "B",
        threadId: "T",
        text: "caption",
        regen: true,
        regenTargetMessageId: "u-edit-2",
        regenPriorText: "original",
      },
    })
    st = agentReducer(st, {
      type: "RECEIVE_THREAD_STREAM",
      threadId: "T",
      event: {
        type: "chat.done",
        roundLimit: false,
        message: {
          id: "run-A-done",
          thread_id: "T",
          role: "assistant",
          content: "previous run A finished",
          created_at: "2026-12-20T00:00:01.000Z",
        },
      },
    })
    assert.ok(st.pendingChatSends["B"], "R42-P1-06 Case A: unrelated chat.done MUST keep pending regen B")
    st = agentReducer(st, {
      type: "RECEIVE_THREAD_STREAM",
      threadId: "T",
      event: {
        type: "chat.error",
        requestId: "B",
        standby: null,
        message: {
          id: "err-B",
          thread_id: "T",
          role: "assistant",
          content: "请重新附上原始文件后发送",
          local_only: true,
          created_at: "2026-12-20T00:00:02.000Z",
        },
      },
    })
    assert.deepEqual(st.pendingChatSends, {})
    assert.equal(st.composerRestores.length, 1, "R42-P1-06 Case A: edited caption MUST restore on correlated chat.error")
    assert.equal(st.composerRestores[0].text, "caption")
  }

  // 3. R42-P1-06 Case B: Historical text collision (`older` already has text `"caption"`)
  //    MUST NOT falsely retire indeterminate regen `"B"` on idle `SET_MESSAGES`!
  {
    const olderHistory = [
      {
        id: "older",
        thread_id: "T",
        role: "user" as const,
        content: "caption",
        created_at: "2026-12-20T00:00:00.000Z",
      },
      {
        id: "u-target-2",
        thread_id: "T",
        role: "user" as const,
        content: "different text",
        created_at: "2026-12-20T00:00:01.000Z",
      },
    ]
    for (const targetId of [undefined, "u-target-2"]) {
      let st: AgentState = {
        ...initialState,
        activeThreadId: "T",
        messages: olderHistory,
      }
      st = agentReducer(st, {
        type: "SET_PENDING_CHAT_SEND",
        send: {
          id: "B",
          threadId: "T",
          text: "caption",
          regen: true,
          ...(targetId ? { regenTargetMessageId: targetId, regenPriorText: "different text" } : {}),
        },
      })
      st = agentReducer(st, { type: "MARK_PENDING_CHAT_SEND_INDETERMINATE", id: "B" })
      st = agentReducer(st, {
        type: "SET_MESSAGES",
        threadId: "T",
        runStatus: "idle",
        messages: olderHistory,
      })
      assert.deepEqual(st.pendingChatSends, {}, "R42-P1-06 Case B: indeterminate regen reconciled on idle history")
      assert.equal(st.composerRestores.length, 1, "R42-P1-06 Case B: older matching text MUST NOT discard regen caption")
      assert.equal(st.composerRestores[0].text, "caption")
    }
  }

  // 4. R42-P1-07: Meeting-derived message provenance (`privateMaterial: true, sourceTaints: 1`)
  //    AND unavailable provenance (`UnknownLegacy = 4`) survive edited regeneration rejection ->
  //    composer restore -> subsequent wire frame!
  {
    // 4a. Meeting-derived draft -> sent -> edited -> rejected with `thread_open_in_desktop`
    let draftStore = createDraftStore()
    draftStore = fillDraftFromEvent(draftStore, "T-meet", {
      text: "minutes",
      privateMaterial: true,
      sourceTaints: 1,
    })
    assert.equal(draftStore.privateDrafts.has("T-meet"), true)
    assert.equal(draftStore.draftTaints.get("T-meet"), 1)

    let st: AgentState = { ...initialState, activeThreadId: "T-meet" }
    const sendCid = "T-meet_user_1760000000001_meet01"
    st = agentReducer(st, {
      type: "SET_PENDING_CHAT_SEND",
      send: {
        id: sendCid,
        threadId: "T-meet",
        text: "minutes",
        primary: true,
        privateMaterial: true,
        sourceTaints: 1,
      },
    })
    st = agentReducer(st, {
      type: "ADD_MESSAGE",
      source: "chat.user",
      message: {
        id: "m-meet-1",
        thread_id: "T-meet",
        role: "user",
        content: "minutes",
        client_message_id: sendCid,
        created_at: "2026-12-20T00:00:01.000Z",
      },
    })
    const storedMsg = st.messages.find((m) => m.id === "m-meet-1")
    const prov = deriveEditedRegenProvenance(storedMsg)
    assert.equal(prov.privateMaterial, true)
    assert.equal(prov.sourceTaints, 1)

    // Clear composer after initial send, submit edited regen, reject with `thread_open_in_desktop`!
    draftStore = setDraftText(draftStore, "T-meet", "", { clearPrivate: true })
    st = agentReducer(st, {
      type: "SET_PENDING_CHAT_SEND",
      send: {
        id: "regen-meet-1",
        threadId: "T-meet",
        text: "edited minutes",
        regen: true,
        regenTargetMessageId: "m-meet-1",
        regenPriorText: "minutes",
        privateMaterial: prov.privateMaterial,
        sourceTaints: prov.sourceTaints,
      },
    })
    st = agentReducer(st, {
      type: "RECEIVE_THREAD_STREAM",
      threadId: "T-meet",
      event: {
        type: "chat.error",
        requestId: "regen-meet-1",
        standby: null,
        message: {
          id: "err-desktop-open",
          thread_id: "T-meet",
          role: "assistant",
          content: "thread_open_in_desktop",
          local_only: true,
          created_at: "2026-12-20T00:00:02.000Z",
        },
      },
    })
    assert.equal(st.composerRestores.length, 1)
    const applied = applyQueuedRestores(draftStore, st.composerRestores, "T-meet")
    assert.equal(applied.store.drafts.get("T-meet"), "edited minutes")
    assert.equal(applied.store.privateDrafts.has("T-meet"), true, "R42-P1-07: restored edit MUST retain privateMaterial")
    assert.equal(applied.store.draftTaints.get("T-meet"), 1, "R42-P1-07: restored edit MUST retain sourceTaints=1")
    const wire = buildChatWireFrame(
      {
        threadId: "T-meet",
        message: applied.store.drafts.get("T-meet")!,
        private_material: applied.store.privateDrafts.has("T-meet"),
        source_taints: applied.store.draftTaints.get("T-meet"),
      },
      "cid-meet-resend-1",
    )
    assert.equal(wire.private_material, true, "R42-P1-07: subsequent wire frame MUST emit private_material:true")
    assert.equal(wire.source_taints, 1, "R42-P1-07: subsequent wire frame MUST emit source_taints:1")

    // 4b. Unavailable classification fails closed conservatively (`UnknownLegacy = 4`)
    const unknownProv = deriveEditedRegenProvenance({ private_material: undefined, source_taints: undefined })
    assert.equal(unknownProv.privateMaterial, true)
    assert.equal(unknownProv.sourceTaints, UNKNOWN_LEGACY_TAINT_MASK)

    // 4c. Explicitly clean message (`private_material: false, source_taints: 0`) stays clean
    const cleanProv = deriveEditedRegenProvenance({ private_material: false, source_taints: 0 })
    assert.equal(cleanProv.privateMaterial, false)
    assert.equal(cleanProv.sourceTaints, undefined)
  }

  // 5. R43-P1-04: Accepted edited regeneration with Rust `public_id` rotation (`U -> U2`)
  //    carrying durable `client_message_id: "B"` MUST retire `pendingChatSends["B"]` AND
  //    MUST NOT restore `"new"` as an unsent draft after disconnect + reconnect idle hydration!
  {
    let st: AgentState = {
      ...initialState,
      activeThreadId: "T-rot",
      messages: [
        {
          id: "U",
          thread_id: "T-rot",
          role: "user",
          content: "old",
          created_at: "2026-12-20T00:00:00.000Z",
        },
      ],
    }
    st = agentReducer(st, {
      type: "SET_PENDING_CHAT_SEND",
      send: {
        id: "B",
        threadId: "T-rot",
        text: "new",
        regen: true,
        regenTargetMessageId: "U",
        regenPriorText: "old",
      },
    })
    // Host accepts edited regen: rotates `public_id` from `U` -> `U2` and persists `client_message_id: "B"`.
    const rotatedHistory = [
      {
        id: "U2",
        thread_id: "T-rot",
        role: "user" as const,
        content: "new",
        client_message_id: "B",
        created_at: "2026-12-20T00:00:00.000Z",
      },
      {
        id: "A2",
        thread_id: "T-rot",
        role: "assistant" as const,
        content: "reply to new",
        created_at: "2026-12-20T00:00:02.000Z",
      },
    ]
    st = agentReducer(st, {
      type: "SET_MESSAGES",
      threadId: "T-rot",
      runStatus: "llm",
      messages: [rotatedHistory[0]!],
    })
    assert.deepEqual(
      st.pendingChatSends,
      {},
      "R43-P1-04: rotated U2 with durable client_message_id 'B' MUST retire pendingChatSends['B']",
    )
    st = agentReducer(st, {
      type: "RECEIVE_THREAD_STREAM",
      threadId: "T-rot",
      event: {
        type: "chat.done",
        roundLimit: false,
        message: rotatedHistory[1]!,
      },
    })
    // Disconnect -> reconnect -> hydrate idle thread
    st = agentReducer(st, { type: "SET_CONNECTION", state: "disconnected" })
    st = agentReducer(st, { type: "SET_CONNECTION", state: "connected" })
    st = agentReducer(st, {
      type: "SET_MESSAGES",
      threadId: "T-rot",
      runStatus: "idle",
      messages: rotatedHistory,
    })
    assert.deepEqual(st.pendingChatSends, {})
    assert.equal(
      st.composerRestores.length,
      0,
      "R43-P1-04: reconnect after accepted edited regen MUST NOT restore 'new' as unsent draft",
    )

    // Also test disconnect BEFORE initial `SET_MESSAGES`: reconnect idle history with rotated U2
    // carrying `client_message_id: "B"` still retires `"B"` with 0 restores!
    let stDrop: AgentState = {
      ...initialState,
      activeThreadId: "T-rot2",
    }
    stDrop = agentReducer(stDrop, {
      type: "SET_PENDING_CHAT_SEND",
      send: {
        id: "B2",
        threadId: "T-rot2",
        text: "new",
        regen: true,
        regenTargetMessageId: "U",
        regenPriorText: "old",
      },
    })
    stDrop = agentReducer(stDrop, { type: "SET_CONNECTION", state: "disconnected" })
    stDrop = agentReducer(stDrop, { type: "SET_CONNECTION", state: "connected" })
    stDrop = agentReducer(stDrop, {
      type: "SET_MESSAGES",
      threadId: "T-rot2",
      runStatus: "idle",
      messages: [
        {
          id: "U2",
          thread_id: "T-rot2",
          role: "user",
          content: "new",
          client_message_id: "B2",
          created_at: "2026-12-20T00:00:00.000Z",
        },
      ],
    })
    assert.deepEqual(stDrop.pendingChatSends, {})
    assert.equal(stDrop.composerRestores.length, 0)

    // R44-P1-04: Terminal-before-history reconnect on a switched-away thread MUST NOT
    // prematurely restore an accepted edited regeneration when `chat.done` arrives before
    // the user switches back and hydrates `SET_MESSAGES` (even with an intervening turn)!
    let stSwitch: AgentState = {
      ...initialState,
      activeThreadId: "T-orig",
      messages: [
        {
          id: "U",
          thread_id: "T-orig",
          role: "user",
          content: "old",
          created_at: "2026-12-20T00:00:00.000Z",
        },
      ],
    }
    stSwitch = agentReducer(stSwitch, {
      type: "SET_PENDING_CHAT_SEND",
      send: {
        id: "B-switch",
        threadId: "T-orig",
        text: "new",
        regen: true,
        regenTargetMessageId: "U",
        regenPriorText: "old",
      },
    })
    // Switch to another thread BEFORE receiving authoritative history for `T-orig`
    stSwitch = agentReducer(stSwitch, { type: "SET_ACTIVE_THREAD", threadId: "T-other" })
    // Disconnect and reconnect while on `T-other`
    stSwitch = agentReducer(stSwitch, { type: "SET_CONNECTION", state: "disconnected" })
    stSwitch = agentReducer(stSwitch, { type: "SET_CONNECTION", state: "connected" })
    // Receive a subsequent `chat.done` for `T-orig` BEFORE reselecting `T-orig`!
    stSwitch = agentReducer(stSwitch, {
      type: "RECEIVE_THREAD_STREAM",
      threadId: "T-orig",
      event: {
        type: "chat.done",
        roundLimit: false,
        message: {
          id: "A-later",
          thread_id: "T-orig",
          role: "assistant",
          content: "reply after edit",
          created_at: "2026-12-20T00:00:05.000Z",
        },
      },
    })
    assert.equal(
      stSwitch.composerRestores.length,
      0,
      "R44-P1-04: background chat.done before history MUST NOT prematurely restore edited regen",
    )
    // Reselect `T-orig` and hydrate idle history containing rotated `U2` with `client_message_id: "B-switch"`
    // plus an intervening unrelated durable user turn `U3`!
    stSwitch = agentReducer(stSwitch, { type: "SET_ACTIVE_THREAD", threadId: "T-orig" })
    stSwitch = agentReducer(stSwitch, {
      type: "SET_MESSAGES",
      threadId: "T-orig",
      runStatus: "idle",
      messages: [
        {
          id: "U2",
          thread_id: "T-orig",
          role: "user",
          content: "new",
          client_message_id: "B-switch",
          created_at: "2026-12-20T00:00:01.000Z",
        },
        {
          id: "A2",
          thread_id: "T-orig",
          role: "assistant",
          content: "reply to new",
          created_at: "2026-12-20T00:00:02.000Z",
        },
        {
          id: "U3",
          thread_id: "T-orig",
          role: "user",
          content: "intervening turn",
          created_at: "2026-12-20T00:00:03.000Z",
        },
        {
          id: "A-later",
          thread_id: "T-orig",
          role: "assistant",
          content: "reply after edit",
          created_at: "2026-12-20T00:00:05.000Z",
        },
      ],
    })
    assert.deepEqual(stSwitch.pendingChatSends, {})
    assert.equal(
      stSwitch.composerRestores.length,
      0,
      "R44-P1-04: authoritative history with rotated U2 + client_message_id MUST leave 0 restored drafts",
    )
  }

  // 6. R43-P1-07 & R44-P1-06: OutcomeUnknown recovery uses amber `warning` tone (`DESIGN.md:135`),
  //    preserves unsent composer drafts on `只读复查页面` via strictly read-only re-observation
  //    (NEVER dispatching `cmspark:fill-composer` or triggering an LLM turn), and focuses ONLY
  //    the originating Tab A on `打开并核对页面` (NEVER silently reactivating unrelated Tab B)!
  {
    const { extractOutcomeUnknownTarget } = await import("../src/sidepanel/chat-shell-copy")
    const { focusOutcomeUnknownTab, reobserveOutcomeUnknownTab } = await import(
      "../src/background/native-browser-guard"
    )

    const chatViewSrc = readFileSync(
      resolve(__dirname, "../../src/sidepanel/components/ChatView.tsx"),
      "utf8",
    )
    const noticeIdx = chatViewSrc.indexOf('testId={interruptBanner.kind === "outcome_unknown"')
    assert.ok(noticeIdx > 0, "R43-P1-07: outcome-unknown-notice must exist in ChatView")
    const noticeSlice = chatViewSrc.slice(Math.max(0, noticeIdx - 120), noticeIdx + 4200)
    assert.ok(
      noticeSlice.includes('tone="warning"') && !noticeSlice.includes('"danger"'),
      "R43-P1-07: OutcomeUnknown notice MUST use amber warning tone per DESIGN.md:135",
    )
    assert.ok(
      noticeSlice.includes('data-testid="outcome-unknown-reobserve"') &&
        noticeSlice.includes("browser.reobserve_readonly") &&
        !noticeSlice.includes("cmspark:fill-composer"),
      "R44-P1-06: `只读复查页面` MUST perform direct read-only re-observation without clobbering composer draft",
    )
    assert.ok(
      noticeSlice.includes('data-testid="outcome-unknown-open-page"') &&
        noticeSlice.includes("browser.focus_origin_tab") &&
        !noticeSlice.includes("browser.focus_active_tab"),
      "R44-P1-06: `打开并核对页面` MUST target originating tab via browser.focus_origin_tab",
    )

    // Extract originating target from the uncertain turn's tool call (Tab A = 31)
    const turnMsgs: AgentState["messages"] = [
      {
        id: "u1",
        thread_id: "t1",
        role: "user",
        content: "提交表单",
        created_at: "2026-12-20T00:00:00.000Z",
      },
      {
        id: "a1-tools",
        thread_id: "t1",
        role: "assistant",
        content: "",
        tool_calls: [
          {
            id: "tc-scroll",
            tool_name: "click",
            params: { tabId: 31 },
            status: "error",
            result: {
              success: false,
              outcome_unknown: true,
              tab_id: 31,
              data: { url: "https://origin-a.example/checkout" },
            },
          } as any,
        ],
        created_at: "2026-12-20T00:00:01.000Z",
      },
      {
        id: "a1-final",
        thread_id: "t1",
        role: "assistant",
        content: "",
        outcome_unknown: true,
        error: "操作已发出但未取得可信终态回执，请人工检查页面结果，勿自动重试。",
        created_at: "2026-12-20T00:00:02.000Z",
      },
    ]
    const target = extractOutcomeUnknownTarget(turnMsgs, "a1-final")
    assert.deepEqual(target, { tabId: 31, url: "https://origin-a.example/checkout" })

    // Repro A & B: User typed `"keep my unsent text"` in composer and switched active tab to Tab B (42).
    let drafts = createDraftStore()
    drafts = setDraftText(drafts, "t1", "keep my unsent text")

    const prevChrome = (globalThis as any).chrome
    const focusedTabs: number[] = []
    const focusedWindows: number[] = []
    const bridgeCalls: Array<{ name: string; params: Record<string, any> }> = []
    const tabsById = new Map<number, any>([
      [31, { id: 31, windowId: 7, url: "https://origin-a.example/checkout", title: "Checkout A", active: false, incognito: false }],
      [42, { id: 42, windowId: 7, url: "https://other-b.example/inbox", title: "Inbox B", active: true, incognito: false }],
    ])
    ;(globalThis as any).chrome = {
      tabs: {
        get: async (id: number) => {
          const t = tabsById.get(id)
          if (!t) throw new Error("No tab")
          return t
        },
        query: async () => Array.from(tabsById.values()),
        update: async (id: number, props: any) => {
          if (props?.active) focusedTabs.push(id)
          return tabsById.get(id)
        },
      },
      windows: {
        update: async (wid: number) => {
          focusedWindows.push(wid)
        },
      },
    }
    try {
      // Repro A: Strictly read-only re-observation calls ONLY `get_page_text` on originating Tab A (31),
      // never runs any write tool, never overwrites `"keep my unsent text"`!
      const reobs = await reobserveOutcomeUnknownTab(
        {
          execute: async (name, params) => {
            bridgeCalls.push({ name, params })
            return { success: true, data: { title: "Checkout A", text: "Order #1024 already submitted." } }
          },
        },
        target!,
      )
      assert.equal(reobs.ok, true)
      assert.equal(reobs.readonly, true)
      assert.equal(reobs.tabId, 31)
      assert.ok(reobs.snippet?.includes("Order #1024"))
      assert.deepEqual(bridgeCalls, [{ name: "get_page_text", params: { tabId: 31 } }])
      assert.equal(
        drafts.drafts.get("t1"),
        "keep my unsent text",
        "R44-P1-06 Repro A: `只读复查页面` MUST preserve unsent composer draft verbatim",
      )

      // Repro B: `打开并核对页面` focuses originating Tab A (31), NEVER active Tab B (42)!
      const focusRes = await focusOutcomeUnknownTab(target!)
      assert.equal(focusRes.ok, true)
      assert.equal(focusRes.tabId, 31)
      assert.deepEqual(focusedTabs, [31], "R44-P1-06 Repro B: MUST focus originating Tab A (31), NEVER Tab B (42)")
      assert.deepEqual(focusedWindows, [7])

      // Missing originating target MUST NOT hijack active Tab B (42)!
      const missingRes = await focusOutcomeUnknownTab({})
      assert.equal(missingRes.ok, false)
      assert.equal(missingRes.error, "origin_target_missing")
      assert.deepEqual(focusedTabs, [31], "R44-P1-06 Repro B: missing origin target MUST NOT activate Tab B")

      // R45-P1-07: Closed origin Tab 31 (`https://shop.example/order?id=31`) MUST NOT redirect
      // recovery to open Tab 42 (`https://shop.example/order?id=42`)!
      tabsById.delete(31)
      tabsById.set(42, {
        id: 42,
        windowId: 7,
        url: "https://shop.example/order?id=42",
        title: "Order 42",
        active: true,
        incognito: false,
      })
      const order31Target = { tabId: 31, url: "https://shop.example/order?id=31" }
      const closedFocus = await focusOutcomeUnknownTab(order31Target)
      assert.equal(closedFocus.ok, false)
      assert.equal(closedFocus.error, "origin_tab_closed")
      assert.deepEqual(focusedTabs, [31], "R45-P1-07: closed Tab 31 MUST NOT focus Tab 42 (order?id=42)")
      const closedReobs = await reobserveOutcomeUnknownTab(
        {
          execute: async (name, params) => {
            bridgeCalls.push({ name, params })
            return { success: true, data: { text: "Order 42" } }
          },
        },
        order31Target,
      )
      assert.equal(closedReobs.ok, false)
      assert.equal(closedReobs.error, "origin_tab_closed")
      assert.equal(bridgeCalls.length, 1, "R45-P1-07: closed Tab 31 MUST NOT call get_page_text on Tab 42")
    } finally {
      ;(globalThis as any).chrome = prevChrome
    }
  }

  // 7. R45-P1-04, R45-P1-06 & R45-P1-08:
  //    - Consecutive accepted regenerations (`B` retired by `C`) restore 0 drafts via `retiredClientMessageIds`
  //    - Native `chat.error`, `chat.aborted`, and `sanitizeHydratedMessages` preserve `outcome_unknown_tab_id: 31`
  //    - Ordinary primary send accepted by host (missed `chat.user`) + switch + disconnect + background `chat.done`
  //      before history MUST NOT restore `"new"` into App's draft store before authoritative `SET_MESSAGES`!
  {
    const { buildChatAbortedMessage, buildChatErrorMessage, sanitizeHydratedMessages } = await import(
      "../src/sidepanel/hooks/useWebSocket"
    )
    const { extractOutcomeUnknownTarget } = await import("../src/sidepanel/chat-shell-copy")

    // R45-P1-06: All three actual native OutcomeUnknown message shapes preserve `outcome_unknown_tab_id: 31`
    const errMsg = buildChatErrorMessage(
      {
        message_id: "m-err-31",
        error: "操作已发出但未取得可信终态回执，已停止后续动作。请人工检查页面结果，勿自动重试。",
        interrupted: true,
        outcome_unknown: true,
        outcome_unknown_tab_id: 31,
      },
      "T-native",
    )
    const abortMsg = buildChatAbortedMessage(
      {
        message_id: "m-abort-31",
        stopped: true,
        cancelled: true,
        interrupted: true,
        outcome_unknown: true,
        outcome_unknown_tab_id: 31,
        warning: "操作已发出但未取得可信终态回执，已停止后续动作。请人工检查页面结果，勿自动重试。",
      },
      "T-native",
    )
    const [histMsg] = sanitizeHydratedMessages([
      {
        id: "m-hist-31",
        thread_id: "T-native",
        role: "assistant",
        content: "",
        created_at: "2026-12-20T00:00:00.000Z",
        interrupted: true,
        outcome_unknown: true,
        outcome_unknown_tab_id: 31,
        error: "操作已发出但未取得可信终态回执，已停止后续动作。请人工检查页面结果，勿自动重试。",
      },
    ])
    assert.deepEqual(extractOutcomeUnknownTarget([errMsg], errMsg.id), { tabId: 31 })
    assert.deepEqual(extractOutcomeUnknownTarget([abortMsg], abortMsg.id), { tabId: 31 })
    assert.deepEqual(extractOutcomeUnknownTarget([histMsg!], histMsg!.id), { tabId: 31 })

    // R45-P1-04: Consecutive accepted regenerations (`B` accepted & rotated U->U2, then View 2 runs
    // same-text regen `C` retiring `B` into SQLite `retired_submissions` -> `retiredClientMessageIds: ["B"]`)
    let stCons: AgentState = {
      ...initialState,
      activeThreadId: "T-cons",
    }
    stCons = agentReducer(stCons, {
      type: "SET_PENDING_CHAT_SEND",
      send: {
        id: "B-retired",
        threadId: "T-cons",
        text: "new",
        regen: true,
        regenTargetMessageId: "U",
        regenPriorText: "old",
      },
    })
    stCons = agentReducer(stCons, { type: "SET_CONNECTION", state: "disconnected" })
    stCons = agentReducer(stCons, { type: "SET_CONNECTION", state: "connected" })
    stCons = agentReducer(stCons, {
      type: "SET_MESSAGES",
      threadId: "T-cons",
      runStatus: "idle",
      retiredClientMessageIds: ["B-retired", "orig-A"],
      messages: [
        {
          id: "U2",
          thread_id: "T-cons",
          role: "user",
          content: "new",
          client_message_id: "C-latest",
          created_at: "2026-12-20T00:00:01.000Z",
        },
      ],
    })
    assert.deepEqual(stCons.pendingChatSends, {})
    assert.equal(
      stCons.composerRestores.length,
      0,
      "R45-P1-04: consecutive regen with retired B exposed in retiredClientMessageIds MUST restore 0 drafts",
    )

    // R45-P1-08: Ordinary primary send accepted by host (client missed `chat.user`), switched threads,
    // disconnected/reconnected, received background `chat.done` before history -> 0 restores committed!
    let stPrim: AgentState = {
      ...initialState,
      activeThreadId: "T-prim",
    }
    stPrim = agentReducer(stPrim, {
      type: "SET_PENDING_CHAT_SEND",
      send: {
        id: "B-primary",
        threadId: "T-prim",
        text: "ordinary accepted send",
        primary: true,
      },
    })
    stPrim = agentReducer(stPrim, { type: "SET_ACTIVE_THREAD", threadId: "T-other" })
    stPrim = agentReducer(stPrim, { type: "SET_CONNECTION", state: "disconnected" })
    stPrim = agentReducer(stPrim, { type: "SET_CONNECTION", state: "connected" })
    stPrim = agentReducer(stPrim, {
      type: "RECEIVE_THREAD_STREAM",
      threadId: "T-prim",
      event: {
        type: "chat.done",
        roundLimit: false,
        message: {
          id: "A-prim-done",
          thread_id: "T-prim",
          role: "assistant",
          content: "done reply",
          created_at: "2026-12-20T00:00:05.000Z",
        },
      },
    })
    // Simulate App.tsx effect applying any queued composer restores right after background `chat.done`!
    const draftBeforeHydrate = applyQueuedRestores(createDraftStore(), stPrim.composerRestores, "T-other")
    assert.deepEqual(
      draftBeforeHydrate.appliedIds,
      [],
      "R45-P1-08: background chat.done before history MUST NOT queue/apply ordinary primary send restore",
    )
    assert.equal(draftBeforeHydrate.store.drafts.get("T-prim"), undefined)
    stPrim = agentReducer(stPrim, { type: "SET_ACTIVE_THREAD", threadId: "T-prim" })
    stPrim = agentReducer(stPrim, {
      type: "SET_MESSAGES",
      threadId: "T-prim",
      runStatus: "idle",
      messages: [
        {
          id: "U-prim",
          thread_id: "T-prim",
          role: "user",
          content: "ordinary accepted send",
          client_message_id: "B-primary",
          created_at: "2026-12-20T00:00:01.000Z",
        },
      ],
    })
    assert.deepEqual(stPrim.pendingChatSends, {})
    assert.equal(stPrim.composerRestores.length, 0)
  }

  // 8. R46-P1-07, R46-P1-10 & R46-P1-11:
  //    - Queued follow-up Q promoted & persisted by host across disconnect (missed `chat.user`) +
  //      background `chat.done` before `SET_MESSAGES` MUST NOT prematurely restore Q into App's draft store!
  //    - `reobserveOutcomeUnknownTab` MUST reject `TARGET_CHANGED` / mid-read navigation from Order 31 -> Order 42!
  //    - URL-only hash-routed origin `https://shop.example/#/order/31` MUST NOT collapse onto `/#/order/42`!
  {
    // R46-P1-07 (a): Queued Q accepted by host -> switch to T-other -> disconnect/reconnect ->
    // background chat.done BEFORE SET_MESSAGES -> 0 restores applied!
    let stQ: AgentState = {
      ...initialState,
      activeThreadId: "T-q46",
    }
    stQ = agentReducer(stQ, {
      type: "SET_PENDING_CHAT_SEND",
      send: {
        id: "Q-queued-r46",
        threadId: "T-q46",
        text: "queued accepted follow-up",
        privateMaterial: true,
      },
    })
    stQ = agentReducer(stQ, { type: "MARK_PENDING_CHAT_SEND_QUEUED", id: "Q-queued-r46" })
    stQ = agentReducer(stQ, { type: "SET_ACTIVE_THREAD", threadId: "T-other-r46" })
    stQ = agentReducer(stQ, { type: "SET_CONNECTION", state: "disconnected" })
    stQ = agentReducer(stQ, { type: "SET_CONNECTION", state: "connected" })
    stQ = agentReducer(stQ, {
      type: "RECEIVE_THREAD_STREAM",
      threadId: "T-q46",
      event: {
        type: "chat.done",
        roundLimit: false,
        message: {
          id: "A-q46-done",
          thread_id: "T-q46",
          role: "assistant",
          content: "completed reply",
          created_at: "2026-12-20T00:00:05.000Z",
        },
      },
    })
    const draftBeforeQHydrate = applyQueuedRestores(createDraftStore(), stQ.composerRestores, "T-other-r46")
    assert.deepEqual(
      draftBeforeQHydrate.appliedIds,
      [],
      "R46-P1-07: background chat.done before SET_MESSAGES MUST NOT apply queued send restore",
    )
    assert.equal(draftBeforeQHydrate.store.drafts.get("T-q46"), undefined)
    // Authoritative history hydration arrives containing persisted Q -> retires cleanly with 0 restores!
    stQ = agentReducer(stQ, { type: "SET_ACTIVE_THREAD", threadId: "T-q46" })
    stQ = agentReducer(stQ, {
      type: "SET_MESSAGES",
      threadId: "T-q46",
      runStatus: "idle",
      messages: [
        {
          id: "U-q46-persisted",
          thread_id: "T-q46",
          role: "user",
          content: "queued accepted follow-up",
          client_message_id: "Q-queued-r46",
          created_at: "2026-12-20T00:00:02.000Z",
        },
      ],
    })
    assert.deepEqual(stQ.pendingChatSends, {})
    assert.equal(stQ.composerRestores.length, 0)

    // R46-P1-07 (b) control: If Q was actually LOST, returning to T-q46 and hydrating idle history STILL restores Q!
    let stQLost: AgentState = { ...initialState, activeThreadId: "T-q46-lost" }
    stQLost = agentReducer(stQLost, {
      type: "SET_PENDING_CHAT_SEND",
      send: {
        id: "Q-lost-r46",
        threadId: "T-q46-lost",
        text: "lost queued text",
        privateMaterial: true,
      },
    })
    stQLost = agentReducer(stQLost, { type: "MARK_PENDING_CHAT_SEND_QUEUED", id: "Q-lost-r46" })
    stQLost = agentReducer(stQLost, { type: "SET_ACTIVE_THREAD", threadId: "T-other-r46" })
    stQLost = agentReducer(stQLost, { type: "SET_CONNECTION", state: "disconnected" })
    stQLost = agentReducer(stQLost, { type: "SET_CONNECTION", state: "connected" })
    stQLost = agentReducer(stQLost, {
      type: "RECEIVE_THREAD_STREAM",
      threadId: "T-q46-lost",
      event: {
        type: "chat.done",
        roundLimit: false,
        message: {
          id: "A-q46-lost-done",
          thread_id: "T-q46-lost",
          role: "assistant",
          content: "pred done",
          created_at: "2026-12-20T00:00:05.000Z",
        },
      },
    })
    assert.equal(stQLost.composerRestores.length, 0, "R46-P1-07: defer until authoritative history")
    stQLost = agentReducer(stQLost, { type: "SET_ACTIVE_THREAD", threadId: "T-q46-lost" })
    stQLost = agentReducer(stQLost, {
      type: "SET_MESSAGES",
      threadId: "T-q46-lost",
      runStatus: "idle",
      messages: [],
    })
    assert.equal(stQLost.composerRestores.length, 1)
    assert.equal(stQLost.composerRestores[0]?.text, "lost queued text")
    assert.equal(stQLost.composerRestores[0]?.privateMaterial, true)

    // R46-P1-10: Mid-read navigation Order 31 -> Order 42 inside compiled `readPageText` ->
    // `reobserveOutcomeUnknownTab` MUST reject with `error: "target_changed"`!
    const { focusOutcomeUnknownTab, reobserveOutcomeUnknownTab } = await import(
      "../src/background/native-browser-guard"
    )
    const { readPageText } = await import("../src/background/page-read-tools")
    const { sanitizeOutcomeUnknownUrl } = await import("../src/sidepanel/chat-shell-copy")

    const prevChrome = (globalThis as any).chrome
    try {
      let currentUrl = "https://shop.example/order/31"
      ;(globalThis as any).chrome = {
        tabs: {
          get: async (id: number) => ({
            id,
            windowId: 1,
            url: currentUrl,
            title: currentUrl.endsWith("/31") ? "Order 31" : "Order 42",
            incognito: false,
          }),
          query: async () => [
            { id: 42, windowId: 1, url: "https://shop.example/#/order/42", title: "Order 42", incognito: false },
          ],
          update: async () => { throw new Error("should not focus tab 42") },
        },
        windows: {
          update: async () => { throw new Error("should not focus window for tab 42") },
        },
      }
      const reobsNav = await reobserveOutcomeUnknownTab(
        {
          execute: async (_name, params) => {
            return await readPageText(params.tabId, {
              tab: async (id) => ({
                url: currentUrl,
                title: currentUrl.endsWith("/31") ? "Order 31" : "Order 42",
              }),
              evaluate: async () => {
                // Simulate navigation from Order 31 -> Order 42 DURING read!
                currentUrl = "https://shop.example/order/42"
                return { result: { value: { content: "Order 42 confirmed", url: currentUrl } } }
              },
              outerHtml: async () => { throw new Error("unused") },
              sanitizer: {
                sanitize: (s: string) => ({ sanitized: s, threatsRemoved: [] }),
                sanitizeText: (s: string) => ({ sanitized: s, threatsRemoved: [] }),
              },
            })
          },
        },
        { tabId: 31, url: "https://shop.example/order/31" },
      )
      assert.equal(reobsNav.ok, false, "R46-P1-10: TARGET_CHANGED read MUST fail closed")
      assert.equal(reobsNav.error, "target_changed")
      assert.equal(reobsNav.snippet, undefined, "R46-P1-10: MUST NOT return Order 42 snippet under Order 31 URL")

      // R46-P1-11: URL-only SPA hash route `https://shop.example/#/order/31` with only `/#/order/42` open!
      assert.equal(
        sanitizeOutcomeUnknownUrl("https://shop.example/#/order/31"),
        "https://shop.example/#/order/31",
        "R46-P1-11: sanitizeOutcomeUnknownUrl MUST preserve SPA hash routes",
      )
      const hashFocus = await focusOutcomeUnknownTab({ url: "https://shop.example/#/order/31" })
      assert.equal(hashFocus.ok, false, "R46-P1-11: hash route /#/order/31 MUST NOT focus /#/order/42")
      assert.equal(hashFocus.error, "origin_tab_closed")
      let hashReadCalls = 0
      const hashReobs = await reobserveOutcomeUnknownTab(
        {
          execute: async () => {
            hashReadCalls += 1
            return { success: true, data: { text: "Order 42" } }
          },
        },
        { url: "https://shop.example/#/order/31" },
      )
      assert.equal(hashReobs.ok, false, "R46-P1-11: hash route /#/order/31 MUST NOT reobserve /#/order/42")
      assert.equal(hashReobs.error, "origin_tab_closed")
      assert.equal(hashReadCalls, 0)

      // R47-P1-08 (sidepanel extraction): Succeeded `press_key` on tab 31 followed by uncertain
      // tab-less `create_tab` with URL MUST NOT inherit tabId 31 from the succeeded operation!
      const { extractOutcomeUnknownTarget } = await import("../src/sidepanel/chat-shell-copy")
      const mixedTarget = extractOutcomeUnknownTarget(
        [
          {
            id: "a-mixed-r47",
            thread_id: "T-r47-mixed",
            role: "assistant",
            content: "",
            created_at: "2026-12-20T00:00:00.000Z",
            outcome_unknown: true,
            tool_calls: [
              {
                id: "tc-pk-ok",
                name: "press_key",
                params: { tabId: 31, key: "PageDown" },
                result: { success: true, dispatched: true, data: { dispatched: "press_key", key_sent: "PageDown" } },
              } as any,
              {
                id: "tc-ct-unk",
                name: "create_tab",
                params: { url: "https://shop.example/" },
                result: { success: false, dispatched: true, outcome_unknown: true, error: "UNKNOWN" },
              } as any,
            ],
          },
        ],
        "a-mixed-r47",
      )
      assert.deepEqual(
        mixedTarget,
        { url: "https://shop.example/" },
        "R47-P1-08: uncertain tab-less create_tab MUST NOT inherit tabId 31 from earlier succeeded press_key",
      )

      // R47-P1-10 (a): Pre-read navigation (tab 31 already moved from Order 31 -> Order 42 before recovery)
      // MUST fail closed with `error: "target_changed"` for BOTH focus and re-observe!
      currentUrl = "https://shop.example/order/42"
      const preNavFocus = await focusOutcomeUnknownTab({ tabId: 31, url: "https://shop.example/order/31" })
      assert.equal(preNavFocus.ok, false, "R47-P1-10: pre-read navigated tab MUST fail focus closed")
      assert.equal(preNavFocus.error, "target_changed")
      let preNavReadCalls = 0
      const preNavReobs = await reobserveOutcomeUnknownTab(
        {
          execute: async () => {
            preNavReadCalls += 1
            return { success: true, data: { text: "Order 42 confirmed" } }
          },
        },
        { tabId: 31, url: "https://shop.example/order/31" },
      )
      assert.equal(preNavReobs.ok, false, "R47-P1-10: pre-read navigated tab MUST fail re-observe closed")
      assert.equal(preNavReobs.error, "target_changed")
      assert.equal(preNavReadCalls, 0)

      // R47-P1-10 (b): Same-URL document replacement (`forgetBrowserDocument(31)`) after `readPageText`
      // completes and before final verification MUST fail closed with `error: "target_changed"`!
      const { forgetBrowserDocument } = await import("../src/background/browser-site-target")
      currentUrl = "https://shop.example/order/31"
      const sameUrlReloadReobs = await reobserveOutcomeUnknownTab(
        {
          execute: async (_name, params) => {
            const readRes = await readPageText(params.tabId, {
              tab: async () => ({ url: currentUrl, title: "Order 31" }),
              evaluate: async () => ({
                result: { value: { content: "Order 31 stale text", url: currentUrl } },
              }),
              outerHtml: async () => { throw new Error("unused") },
              sanitizer: {
                sanitize: (s: string) => ({ sanitized: s, threatsRemoved: [] }),
                sanitizeText: (s: string) => ({ sanitized: s, threatsRemoved: [] }),
              },
            })
            // Simulate same-URL document reload/replacement AFTER readPageText finished!
            forgetBrowserDocument(params.tabId)
            return readRes
          },
        },
        { tabId: 31, url: "https://shop.example/order/31" },
      )
      assert.equal(
        sameUrlReloadReobs.ok,
        false,
        "R47-P1-10: same-URL document replacement after read MUST fail closed",
      )
      assert.equal(sameUrlReloadReobs.error, "target_changed")

      // R48-P1-10: Real URL-less native OutcomeUnknown message carrying opaque
      // `outcome_unknown_navigation_key` from Order 31 -> tab 31 navigates to Order 42
      // BEFORE recovery -> BOTH focus and re-observe MUST reject with `error: "target_changed"`!
      const { browserSiteTarget } = await import("../src/background/browser-site-target")
      const { buildChatErrorMessage } = await import("../src/sidepanel/hooks/useWebSocket")
      const origSite31 = await browserSiteTarget(31, "https://shop.example/order/31")
      assert.ok(origSite31?.navigation_key)
      const nativeErrOrder31 = buildChatErrorMessage(
        {
          message_id: "m-r48-navkey",
          error: "操作已发出但未取得可信终态回执，已停止后续动作。请人工检查页面结果，勿自动重试。",
          interrupted: true,
          outcome_unknown: true,
          outcome_unknown_tab_id: 31,
          outcome_unknown_navigation_key: origSite31!.navigation_key,
        },
        "T-r48-navkey",
      )
      const extractedNativeTarget = extractOutcomeUnknownTarget([nativeErrOrder31], nativeErrOrder31.id)
      assert.deepEqual(extractedNativeTarget, {
        tabId: 31,
        navigationKey: origSite31!.navigation_key,
      })
      // Navigate tab 31 to Order 42 BEFORE invoking recovery (no raw URL on native message!)
      currentUrl = "https://shop.example/order/42"
      const nativeNavFocus = await focusOutcomeUnknownTab(extractedNativeTarget!)
      assert.equal(
        nativeNavFocus.ok,
        false,
        "R48-P1-10: real native tab+navigationKey recovery MUST reject pre-read navigation to Order 42",
      )
      assert.equal(nativeNavFocus.error, "target_changed")
      let nativeNavReads = 0
      const nativeNavReobs = await reobserveOutcomeUnknownTab(
        {
          execute: async () => {
            nativeNavReads += 1
            return { success: true, data: { text: "Order 42 confirmed" } }
          },
        },
        extractedNativeTarget!,
      )
      assert.equal(
        nativeNavReobs.ok,
        false,
        "R48-P1-10: real native tab+navigationKey re-observe MUST reject pre-read navigation to Order 42",
      )
      assert.equal(nativeNavReobs.error, "target_changed")
      assert.equal(nativeNavReads, 0)

      // R48-P1-10 queued-tabQueue & windows.update TOCTOU closure:
      // 1) If Tab 31 navigates Order 31 -> Order 42 while `reobserveOutcomeUnknownTab` is queued
      //    behind `BrowserBridge.tabQueue`, `withToolConnection` MUST fail closed BEFORE `Runtime.evaluate` runs!
      // 2) If Tab 31 navigates during `chrome.windows.update`, `focusOutcomeUnknownTab` MUST NOT call `tabs.update`!
      currentUrl = "https://shop.example/order/31"
      forgetBrowserDocument(31)
      const queuedSite31 = await browserSiteTarget(31, currentUrl)
      assert.ok(queuedSite31?.navigation_key)
      const queuedTarget = { tabId: 31, navigationKey: queuedSite31!.navigation_key }
      let activatedAfterNav = 0
      ;(globalThis as any).chrome.tabs.update = async () => {
        activatedAfterNav += 1
        return { id: 31, url: currentUrl }
      }
      ;(globalThis as any).chrome.windows = {
        update: async () => {
          currentUrl = "https://shop.example/order/42"
          forgetBrowserDocument(31)
        },
      }
      const focusDuringWindowNav = await focusOutcomeUnknownTab(queuedTarget)
      assert.equal(focusDuringWindowNav.ok, false)
      assert.equal(focusDuringWindowNav.error, "target_changed")
      assert.equal(
        activatedAfterNav,
        0,
        "R48-P1-10: focusOutcomeUnknownTab MUST NOT call tabs.update when tab navigates during windows.update",
      )

      currentUrl = "https://shop.example/order/31"
      forgetBrowserDocument(31)
      const queuedSite31B = await browserSiteTarget(31, currentUrl)
      assert.ok(queuedSite31B?.navigation_key)
      const { BrowserBridge } = await import("../src/background/browser-bridge")
      let queuedEvalCalls = 0
      ;(globalThis as any).chrome.debugger = {
        attach: async () => {},
        getTargets: async () => [{ tabId: 31, attached: false }],
        sendCommand: async (_t: any, method: string) => {
          if (method === "Runtime.evaluate") {
            queuedEvalCalls += 1
            return { result: { type: "object", value: { content: "Order 42 confirmed", url: currentUrl } } }
          }
          return {}
        },
        onDetach: { addListener() {} },
        onEvent: { addListener() {} },
      }
      ;(globalThis as any).chrome.tabs.onActivated = { addListener() {} }
      ;(globalThis as any).chrome.tabs.onRemoved = { addListener() {} }
      const realBridge = new BrowserBridge()
      let enteredQueue!: () => void
      let releaseQueue!: () => void
      const queuedReady = new Promise<void>((r) => {
        enteredQueue = r
      })
      const queueHold = new Promise<void>((r) => {
        releaseQueue = r
      })
      const gatePromise = (realBridge as any).tabQueue.run(31, async () => {
        await queueHold
      })
      const origRun = (realBridge as any).tabQueue.run.bind((realBridge as any).tabQueue)
      ;(realBridge as any).tabQueue.run = (id: number, fn: any) => {
        const p = origRun(id, fn)
        enteredQueue()
        return p
      }
      const pendingQueuedReobs = reobserveOutcomeUnknownTab(realBridge, {
        tabId: 31,
        navigationKey: queuedSite31B!.navigation_key,
      })
      await queuedReady
      currentUrl = "https://shop.example/order/42"
      forgetBrowserDocument(31)
      releaseQueue()
      await gatePromise
      const queuedReobsResult = await pendingQueuedReobs
      assert.equal(queuedReobsResult.ok, false)
      assert.equal(queuedReobsResult.error, "target_changed")
      assert.equal(
        queuedEvalCalls,
        0,
        "R48-P1-10: queued reobserveOutcomeUnknownTab MUST NOT execute Runtime.evaluate on Order 42",
      )

      // R49-P1-10: Navigation during delayed `debugger.attach` AND delayed `Page.enable`
      // MUST fail closed with `target_changed`, 0 `Runtime.evaluate` calls, AND 0 scripting reads!
      for (const delayStage of ["attach", "page_enable"] as const) {
        currentUrl = "https://shop.example/order/31"
        forgetBrowserDocument(31)
        const stageSite = await browserSiteTarget(31, currentUrl)
        assert.ok(stageSite?.navigation_key)
        let evalOnReplacement = 0
        let scriptingReadsOnReplacement = 0
        ;(globalThis as any).chrome.scripting = {
          executeScript: async (details: any) => {
            if (currentUrl !== "https://shop.example/order/31") {
              scriptingReadsOnReplacement += 1
            }
            // Force CDP path by returning no isolated snapshot result on initial probe
            if (details?.target?.documentIds) return []
            return []
          },
        }
        ;(globalThis as any).chrome.debugger = {
          attach: async () => {
            if (delayStage === "attach") {
              currentUrl = "https://shop.example/order/42"
              forgetBrowserDocument(31)
            }
          },
          getTargets: async () => [{ tabId: 31, attached: false }],
          sendCommand: async (_t: any, method: string) => {
            if (method === "Page.enable" && delayStage === "page_enable") {
              currentUrl = "https://shop.example/order/42"
              forgetBrowserDocument(31)
              return {}
            }
            if (method === "Runtime.evaluate") {
              evalOnReplacement += 1
              return { result: { type: "object", value: { content: "Order 42 confirmed", url: currentUrl } } }
            }
            return {}
          },
          onDetach: { addListener() {} },
          onEvent: { addListener() {} },
        }
        const delayedBridge = new BrowserBridge()
        const delayedRes = await reobserveOutcomeUnknownTab(delayedBridge, {
          tabId: 31,
          navigationKey: stageSite!.navigation_key,
        })
        assert.equal(delayedRes.ok, false, `R49-P1-10 (${delayStage}): MUST reject navigated target`)
        assert.equal(delayedRes.error, "target_changed")
        assert.equal(evalOnReplacement, 0, `R49-P1-10 (${delayStage}): 0 Runtime.evaluate on Order 42`)
        assert.equal(
          scriptingReadsOnReplacement,
          0,
          `R49-P1-10 (${delayStage}): 0 scripting reads on Order 42`,
        )
      }

      // R49-P1-11 (a): Legacy tab-only recovery frame `{ tabId: 31 }` with NEITHER url NOR
      // navigationKey MUST fail closed (`origin_identity_insufficient`) with 0 focus & 0 reads!
      currentUrl = "https://shop.example/order/42"
      let tabOnlyFocusCalls = 0
      let tabOnlyReadCalls = 0
      ;(globalThis as any).chrome.tabs.update = async () => {
        tabOnlyFocusCalls += 1
        return { id: 31, url: currentUrl }
      }
      const tabOnlyFocus = await focusOutcomeUnknownTab({ tabId: 31 })
      assert.equal(tabOnlyFocus.ok, false)
      assert.equal(tabOnlyFocus.error, "origin_identity_insufficient")
      assert.equal(tabOnlyFocusCalls, 0)
      const tabOnlyReobs = await reobserveOutcomeUnknownTab(
        {
          execute: async () => {
            tabOnlyReadCalls += 1
            return { success: true, data: { text: "Order 42" } }
          },
        },
        { tabId: 31 },
      )
      assert.equal(tabOnlyReobs.ok, false)
      assert.equal(tabOnlyReobs.error, "origin_identity_insufficient")
      assert.equal(tabOnlyReadCalls, 0)

      // R49-P1-11 (b): URL-only focus where the unique matching URL moves from tab 31 to tab 42
      // during `windows.update` MUST NOT activate stale tab 31 (`error: "target_changed"`, 0 `tabs.update`)!
      let urlTabList = [
        { id: 31, windowId: 7, url: "https://shop.example/order/31", active: false, incognito: false },
        { id: 42, windowId: 7, url: "https://shop.example/other", active: true, incognito: false },
      ]
      let urlOnlyActivated: number[] = []
      ;(globalThis as any).chrome.tabs.query = async () => urlTabList
      ;(globalThis as any).chrome.tabs.update = async (id: number) => {
        urlOnlyActivated.push(id)
        return { id }
      }
      ;(globalThis as any).chrome.windows = {
        update: async () => {
          urlTabList = [
            { id: 31, windowId: 7, url: "https://shop.example/other", active: false, incognito: false },
            { id: 42, windowId: 7, url: "https://shop.example/order/31", active: true, incognito: false },
          ]
        },
      }
      const urlMigratedFocus = await focusOutcomeUnknownTab({ url: "https://shop.example/order/31" })
      assert.equal(urlMigratedFocus.ok, false)
      assert.equal(urlMigratedFocus.error, "target_changed")
      assert.deepEqual(
        urlOnlyActivated,
        [],
        "R49-P1-11: URL migration from tab 31 -> tab 42 during windows.update MUST NOT call tabs.update(31)",
      )

      // R50-P1-06 (a): Document-bound ISOLATED `pageReadSnapshot` MUST verify `expectedUrl`
      // synchronously BEFORE reading `document.body.innerText` on a same-document SPA route shift!
      {
        const { pageReadSnapshot } = await import("../src/background/page-read-snapshot")
        let spaInnerTextReads = 0
        const prevWindow = (globalThis as any).window
        const prevTop = (globalThis as any).top
        const prevLocation = (globalThis as any).location
        const prevDocument = (globalThis as any).document
        const fakeWin = {}
        ;(globalThis as any).window = fakeWin
        ;(globalThis as any).top = fakeWin
        ;(globalThis as any).location = { href: "https://shop.example/order/42" }
        ;(globalThis as any).document = {
          body: {
            get innerText() {
              spaInnerTextReads += 1
              return "Order 42 confidential"
            },
          },
        }
        try {
          currentUrl = "https://shop.example/order/31"
          forgetBrowserDocument(31)
          const spaSite = await browserSiteTarget(31, currentUrl)
          assert.ok(spaSite?.navigation_key)
          let cdpCalls = 0
          ;(globalThis as any).chrome.tabs.get = async () => ({
            id: 31,
            windowId: 7,
            url: "https://shop.example/order/31",
            title: "Order 31",
            active: true,
            incognito: false,
          })
          ;(globalThis as any).chrome.scripting = {
            executeScript: async (details: any) => {
              if (details?.target?.frameIds) {
                return [{ frameId: 0, documentId: "doc-spa-1", result: "https://shop.example/order/31" }]
              }
              if (details?.target?.documentIds?.[0] === "doc-spa-1") {
                // Execute real `pageReadSnapshot` while location.href has already SPA-shifted to Order 42!
                const snap = pageReadSnapshot(details.args[0])
                return [{ frameId: 0, documentId: "doc-spa-1", result: snap }]
              }
              return []
            },
          }
          ;(globalThis as any).chrome.debugger = {
            attach: async () => { cdpCalls += 1 },
            getTargets: async () => [{ tabId: 31, attached: false }],
            sendCommand: async () => { cdpCalls += 1; return {} },
            onDetach: { addListener() {} },
            onEvent: { addListener() {} },
          }
          const spaBridge = new BrowserBridge()
          const spaRes = await reobserveOutcomeUnknownTab(spaBridge, {
            tabId: 31,
            navigationKey: spaSite!.navigation_key,
          })
          assert.equal(spaRes.ok, false)
          assert.equal(spaRes.error, "target_changed")
          assert.equal(
            spaInnerTextReads,
            0,
            "R50-P1-06: same-document SPA route shift BEFORE pageReadSnapshot MUST read 0 innerText bytes",
          )
          assert.equal(cdpCalls, 0, "R50-P1-06: TARGET_CHANGED from isolated snapshot MUST NOT fall back to CDP")
        } finally {
          ;(globalThis as any).window = prevWindow
          ;(globalThis as any).top = prevTop
          ;(globalThis as any).location = prevLocation
          ;(globalThis as any).document = prevDocument
        }
      }

      // R50-P1-06 (b): Guarded CDP `Runtime.evaluate` expression MUST check `location.href`
      // synchronously BEFORE invoking `pageReadSnapshot` on a same-document SPA route shift!
      {
        currentUrl = "https://shop.example/order/31"
        forgetBrowserDocument(31)
        const cdpSpaSite = await browserSiteTarget(31, currentUrl)
        assert.ok(cdpSpaSite?.navigation_key)
        let cdpDomReads = 0
        ;(globalThis as any).chrome.tabs.get = async () => ({
          id: 31,
          windowId: 7,
          url: "https://shop.example/order/31",
          title: "Order 31",
          active: true,
          incognito: false,
        })
        ;(globalThis as any).chrome.scripting = { executeScript: async () => [] }
        ;(globalThis as any).chrome.debugger = {
          attach: async () => {},
          getTargets: async () => [{ tabId: 31, attached: false }],
          sendCommand: async (_t: any, method: string, params: any) => {
            if (method === "Runtime.evaluate") {
              const fakeW = {}
              const val = new Function("window", "top", "location", "document", `return (${params.expression})`)(
                fakeW,
                fakeW,
                { href: "https://shop.example/order/42" },
                {
                  body: {
                    get innerText() {
                      cdpDomReads += 1
                      return "Order 42 secret"
                    },
                  },
                },
              )
              return { result: { type: "object", value: val } }
            }
            return {}
          },
          onDetach: { addListener() {} },
          onEvent: { addListener() {} },
        }
        const cdpSpaBridge = new BrowserBridge()
        const cdpSpaRes = await reobserveOutcomeUnknownTab(cdpSpaBridge, {
          tabId: 31,
          navigationKey: cdpSpaSite!.navigation_key,
        })
        assert.equal(cdpSpaRes.ok, false)
        assert.equal(cdpSpaRes.error, "target_changed")
        assert.equal(
          cdpDomReads,
          0,
          "R50-P1-06: guarded CDP expression MUST NOT read DOM content after same-document SPA route shift",
        )
      }

      // R50-P1-07 (a): URL-only focus when tab 31 starts navigating (`pendingUrl` set) during
      // `windows.update` MUST fail closed (`target_changed`, 0 `tabs.update`)!
      {
        let pendingTabList: any[] = [
          { id: 31, windowId: 7, url: "https://shop.example/order/31", active: false, incognito: false },
        ]
        const pendingFocusCalls: number[] = []
        ;(globalThis as any).chrome.tabs.query = async () => pendingTabList
        ;(globalThis as any).chrome.tabs.update = async (id: number) => {
          pendingFocusCalls.push(id)
          return { id }
        }
        ;(globalThis as any).chrome.windows = {
          update: async () => {
            pendingTabList = [
              {
                id: 31,
                windowId: 7,
                url: "https://shop.example/order/31",
                pendingUrl: "https://shop.example/order/42",
                active: false,
                incognito: false,
              },
            ]
          },
        }
        const pendingNavFocus = await focusOutcomeUnknownTab({ url: "https://shop.example/order/31" })
        assert.equal(pendingNavFocus.ok, false)
        assert.equal(pendingNavFocus.error, "target_changed")
        assert.deepEqual(
          pendingFocusCalls,
          [],
          "R50-P1-07: URL-only focus MUST NOT activate a tab with pendingUrl set during windows.update",
        )
      }

      // R50-P1-07 (b): Recovery supplying BOTH `url` + `navigationKey` without `tabId` MUST
      // enforce `navigationKey` and reject a different tab with the same URL (`target_changed`, 0 focus/reads)!
      {
        forgetBrowserDocument(31)
        forgetBrowserDocument(42)
        const tab31Site = await browserSiteTarget(31, "https://shop.example/order/31")
        assert.ok(tab31Site?.navigation_key)
        // Tab 31 closed; Tab 42 holds the same URL but a DIFFERENT document/tab navigationKey!
        const urlKeyTabs = [
          { id: 42, windowId: 7, url: "https://shop.example/order/31", active: false, incognito: false },
        ]
        let urlKeyFocusCalls = 0
        let urlKeyReadCalls = 0
        ;(globalThis as any).chrome.tabs.query = async () => urlKeyTabs
        ;(globalThis as any).chrome.tabs.update = async () => {
          urlKeyFocusCalls += 1
          return { id: 42 }
        }
        const urlKeyFocus = await focusOutcomeUnknownTab({
          url: "https://shop.example/order/31",
          navigationKey: tab31Site!.navigation_key,
        })
        assert.equal(urlKeyFocus.ok, false)
        assert.equal(urlKeyFocus.error, "target_changed")
        assert.equal(urlKeyFocusCalls, 0)
        const urlKeyReobs = await reobserveOutcomeUnknownTab(
          {
            execute: async () => {
              urlKeyReadCalls += 1
              return { success: true, data: { text: "Wrong tab" } }
            },
          },
          { url: "https://shop.example/order/31", navigationKey: tab31Site!.navigation_key },
        )
        assert.equal(urlKeyReobs.ok, false)
        assert.equal(urlKeyReobs.error, "target_changed")
        assert.equal(urlKeyReadCalls, 0)
      }

      // R51-P1-06: Ordinary native `get_page_text` (`connection.native === true`) MUST apply
      // the verified URL + document-bound isolated execution + synchronous `expectedUrl` check
      // so an SPA shift Order 31 -> Order 42 right before `pageReadSnapshot` triggers 0 DOM reads!
      {
        const { pageReadSnapshot } = await import("../src/background/page-read-snapshot")
        let nativeHref = "https://shop.example/order/31"
        let nativeDomReads = 0
        forgetBrowserDocument(31)
        const nativeSite31 = await browserSiteTarget(31, nativeHref)
        assert.ok(nativeSite31?.navigation_key)
        ;(globalThis as any).chrome.tabs.get = async (id: number) => ({
          id,
          windowId: 7,
          url: nativeHref,
          title: "Order 31",
          active: true,
          incognito: false,
        })
        ;(globalThis as any).chrome.scripting = {
          executeScript: async (details: any) => {
            if (details?.target?.frameIds?.[0] === 0) {
              return [{ frameId: 0, documentId: "doc-native-31", result: nativeHref }]
            }
            if (details?.target?.documentIds?.[0] === "doc-native-31") {
              // Simulate SPA shift to Order 42 immediately before `pageReadSnapshot` executes!
              nativeHref = "https://shop.example/order/42"
              const prevWin = (globalThis as any).window
              const prevTop = (globalThis as any).top
              const prevLoc = (globalThis as any).location
              const prevDoc = (globalThis as any).document
              try {
                const fakeW = {}
                ;(globalThis as any).window = fakeW
                ;(globalThis as any).top = fakeW
                ;(globalThis as any).location = { href: nativeHref }
                ;(globalThis as any).document = {
                  title: "Order 42",
                  body: {
                    get innerText() {
                      nativeDomReads += 1
                      return "Order 42 secret"
                    },
                  },
                  querySelector: () => null,
                }
                const snap = details.func(...(details.args ?? []))
                assert.equal(details.func, pageReadSnapshot)
                return [{ frameId: 0, documentId: "doc-native-31", result: snap }]
              } finally {
                ;(globalThis as any).window = prevWin
                ;(globalThis as any).top = prevTop
                ;(globalThis as any).location = prevLoc
                ;(globalThis as any).document = prevDoc
              }
            }
            return []
          },
        }
        const nativeReadBridge = new BrowserBridge()
        const nativeReadRes = await nativeReadBridge.execute(
          "get_page_text",
          { tabId: 31 },
          undefined,
          undefined,
          {
            native: true,
            current: () => true,
            navigationKey: nativeSite31!.navigation_key,
          },
        )
        assert.equal(nativeReadRes.success, false, "R51-P1-06: native get_page_text MUST fail closed on SPA shift")
        assert.equal(
          nativeDomReads,
          0,
          "R51-P1-06: native get_page_text MUST perform 0 DOM reads on replacement SPA route",
        )
      }

      // R51-P1-07: URL-only recovery when original Tab 31 has `pendingUrl` (migrating to Order 42)
      // AND duplicate Tab 72 is stable at Order 31 MUST fail closed (`target_changed`) and NEVER
      // substitute Tab 72!
      {
        const mixedTabs = [
          {
            id: 31,
            windowId: 7,
            url: "https://shop.example/order/31",
            pendingUrl: "https://shop.example/order/42",
            active: false,
            incognito: false,
          },
          {
            id: 72,
            windowId: 7,
            url: "https://shop.example/order/31",
            active: false,
            incognito: false,
          },
        ]
        const substitutedFocusIds: number[] = []
        let substitutedReads = 0
        ;(globalThis as any).chrome.tabs.query = async () => mixedTabs
        ;(globalThis as any).chrome.tabs.update = async (id: number) => {
          substitutedFocusIds.push(id)
          return { id }
        }
        const mixedFocus = await focusOutcomeUnknownTab({ url: "https://shop.example/order/31" })
        assert.equal(mixedFocus.ok, false, "R51-P1-07: migrating tab + duplicate tab MUST fail focus closed")
        assert.equal(mixedFocus.error, "target_changed")
        assert.deepEqual(substitutedFocusIds, [], "R51-P1-07: MUST NOT focus duplicate tab 72")
        const mixedReobs = await reobserveOutcomeUnknownTab(
          {
            execute: async () => {
              substitutedReads += 1
              return { success: true, data: { text: "Tab 72 wrong context" } }
            },
          },
          { url: "https://shop.example/order/31" },
        )
        assert.equal(mixedReobs.ok, false, "R51-P1-07: migrating tab + duplicate tab MUST fail reobserve closed")
        assert.equal(mixedReobs.error, "target_changed")
        assert.equal(substitutedReads, 0, "R51-P1-07: MUST NOT read duplicate tab 72")
      }

      // R52-P0-04: Optimistic upload bubble MUST carry exact draft taint provenance (mask 17
      // PrivateLocal | VisualFrames) so `deriveEditedRegenProvenance` NEVER downgrades 17 -> 4!
      {
        const { buildOptimisticUploadBubble } = await import("../src/sidepanel/utils/upload-send")
        const { deriveEditedRegenProvenance } = await import("../src/sidepanel/utils/draft-provenance")
        const { message: optimisticBubble } = buildOptimisticUploadBubble({
          threadId: "t-r52-upload",
          userMessage: "总结这份会议视觉纪要",
          fileNames: ["notes.txt"],
          privateMaterial: true,
          sourceTaints: 17,
        })
        assert.equal(optimisticBubble.private_material, true)
        assert.equal(optimisticBubble.source_taints, 17)
        const regenProv = deriveEditedRegenProvenance(optimisticBubble)
        assert.deepEqual(
          regenProv,
          { privateMaterial: true, sourceTaints: 17 },
          "R52-P0-04: editing optimistic upload bubble MUST preserve exact taint mask 17 (NEVER downgrade to 4)",
        )
      }

      // R52-P1-09: URL-only recovery when Tab 31 has `url: "about:blank"` and `pendingUrl` equal
      // to target Order 31 while Tab 72 already shows Order 31 MUST fail closed (`target_changed`)
      // and NEVER substitute Tab 72!
      {
        const incomingTabs = [
          {
            id: 31,
            windowId: 7,
            url: "about:blank",
            pendingUrl: "https://shop.example/order/31",
            active: false,
            incognito: false,
          },
          {
            id: 72,
            windowId: 7,
            url: "https://shop.example/order/31",
            active: false,
            incognito: false,
          },
        ]
        const incomingFocusIds: number[] = []
        let incomingReads = 0
        ;(globalThis as any).chrome.tabs.query = async () => incomingTabs
        ;(globalThis as any).chrome.tabs.update = async (id: number) => {
          incomingFocusIds.push(id)
          return { id }
        }
        const incomingFocus = await focusOutcomeUnknownTab({ url: "https://shop.example/order/31" })
        assert.equal(incomingFocus.ok, false, "R52-P1-09: incoming pendingUrl + duplicate tab MUST fail focus closed")
        assert.equal(incomingFocus.error, "target_changed")
        assert.deepEqual(incomingFocusIds, [], "R52-P1-09: MUST NOT focus duplicate tab 72")
        const incomingReobs = await reobserveOutcomeUnknownTab(
          {
            execute: async () => {
              incomingReads += 1
              return { success: true, data: { text: "Tab 72" } }
            },
          },
          { url: "https://shop.example/order/31" },
        )
        assert.equal(incomingReobs.ok, false, "R52-P1-09: incoming pendingUrl + duplicate tab MUST fail reobserve closed")
        assert.equal(incomingReobs.error, "target_changed")
        assert.equal(incomingReads, 0, "R52-P1-09: MUST NOT read duplicate tab 72")
      }

      // R53-P0-03: History-first upload reconciliation MUST preserve mask 17 (`PrivateLocal | VisualFrames`)
      // when disconnecting before `chat.user` and hydrating a legacy durable row `{ id: "D", client_message_id: "C" }`
      // omitting provenance — BOTH when optimistic bubble `"C"` is still in `state.messages` AND when cache-evicted!
      for (const cacheEvicted of [false, true]) {
        const { buildOptimisticUploadBubble } = await import("../src/sidepanel/utils/upload-send")
        const tid = `t-r53-hist-${cacheEvicted ? "evict" : "live"}`
        const { message: optimisticBubble, clientMessageId: tempId } = buildOptimisticUploadBubble({
          threadId: tid,
          userMessage: "总结视觉会议纪要",
          fileNames: ["capture.png"],
          privateMaterial: true,
          sourceTaints: 17,
        })
        let st: AgentState = {
          ...initialState,
          activeThreadId: tid,
          messages: cacheEvicted ? [] : [optimisticBubble],
          pendingUploads: {
            [tid]: {
              messageId: tempId,
              composerText: "总结视觉会议纪要",
              privateMaterial: true,
              sourceTaints: 17,
              disconnected: true,
            },
          },
        }
        // Reconnect and hydrate legacy history row (`id: "D", client_message_id: tempId`, NO provenance fields!)
        st = agentReducer(st, {
          type: "SET_MESSAGES",
          threadId: tid,
          runStatus: "idle",
          messages: [
            {
              id: "durable-D",
              thread_id: tid,
              role: "user",
              content: "总结视觉会议纪要",
              client_message_id: tempId,
              created_at: new Date().toISOString(),
            },
          ],
        })
        const hydratedRow = st.messages.find((m) => m.id === "durable-D")
        assert.ok(hydratedRow, `R53-P0-03 (cacheEvicted=${cacheEvicted}): hydrated durable row D must exist`)
        assert.equal(hydratedRow!.private_material, true)
        assert.equal(
          hydratedRow!.source_taints,
          17,
          `R53-P0-03 (cacheEvicted=${cacheEvicted}): history-first reconciliation MUST preserve mask 17`,
        )
        assert.equal(
          st.pendingUploads[tid],
          undefined,
          `R53-P0-03 (cacheEvicted=${cacheEvicted}): pending upload should retire once durable row D is hydrated`,
        )
        const editedProv = deriveEditedRegenProvenance(hydratedRow!)
        assert.deepEqual(
          editedProv,
          { privateMaterial: true, sourceTaints: 17 },
          `R53-P0-03 (cacheEvicted=${cacheEvicted}): editing hydrated durable row D MUST preserve mask 17 (NEVER 4)`,
        )

        // R54-P0-02: Switch to and hydrate TWO other threads (evicting `tid` from the 2-entry
        // `messagesByThreadId` LRU cache!), return to `tid`, and hydrate the IDENTICAL legacy
        // durable row `"durable-D"` a SECOND time -> MUST STILL preserve mask 17!
        const tB = `${tid}-evict-B`
        const tC = `${tid}-evict-C`
        st = agentReducer(st, { type: "SET_ACTIVE_THREAD", threadId: tB })
        st = agentReducer(st, { type: "SET_MESSAGES", threadId: tB, runStatus: "idle", messages: [] })
        st = agentReducer(st, { type: "SET_ACTIVE_THREAD", threadId: tC })
        st = agentReducer(st, { type: "SET_MESSAGES", threadId: tC, runStatus: "idle", messages: [] })
        assert.equal(
          Object.hasOwn(st.messagesByThreadId, tid),
          false,
          `R54-P0-02 (cacheEvicted=${cacheEvicted}): original thread must be evicted from 2-entry LRU`,
        )
        st = agentReducer(st, { type: "SET_ACTIVE_THREAD", threadId: tid })
        st = agentReducer(st, {
          type: "SET_MESSAGES",
          threadId: tid,
          runStatus: "idle",
          messages: [
            {
              id: "durable-D",
              thread_id: tid,
              role: "user",
              content: "总结视觉会议纪要",
              client_message_id: tempId,
              created_at: new Date().toISOString(),
            },
          ],
        })
        const secondHydrated = st.messages.find((m) => m.id === "durable-D")
        assert.ok(secondHydrated)
        assert.equal(
          secondHydrated!.source_taints,
          17,
          `R54-P0-02 (cacheEvicted=${cacheEvicted}): 2nd legacy hydration after LRU eviction MUST retain mask 17`,
        )
        assert.deepEqual(
          deriveEditedRegenProvenance(secondHydrated!),
          { privateMaterial: true, sourceTaints: 17 },
          `R54-P0-02 (cacheEvicted=${cacheEvicted}): editing after 2nd hydration MUST preserve mask 17 (NEVER 4)`,
        )
        // R55-P0-01: Recoverable soft-delete (trash, `permanent: false`/omitted) MUST preserve
        // stored provenance so restoring & re-hydrating legacy history keeps mask 17, while
        // confirmed permanent deletion (`permanent: true`) cleans up stored provenance!
        st = agentReducer(st, { type: "REMOVE_THREAD", threadId: tid })
        assert.ok(
          st.provenanceByThreadId?.[tid],
          `R55-P0-01 (cacheEvicted=${cacheEvicted}): soft-delete REMOVE_THREAD must preserve provenanceByThreadId`,
        )
        // Restore thread & re-hydrate legacy durable row omitting provenance -> MUST still yield mask 17!
        st = agentReducer(st, { type: "SET_ACTIVE_THREAD", threadId: tid })
        st = agentReducer(st, {
          type: "SET_MESSAGES",
          threadId: tid,
          runStatus: "idle",
          messages: [
            {
              id: "durable-D",
              thread_id: tid,
              role: "user",
              content: "总结视觉会议纪要",
              client_message_id: tempId,
              created_at: new Date().toISOString(),
            },
          ],
        })
        const restoredRow = st.messages.find((m) => m.id === "durable-D")
        assert.equal(
          restoredRow?.source_taints,
          17,
          `R55-P0-01 (cacheEvicted=${cacheEvicted}): restored thread legacy hydration MUST preserve mask 17`,
        )
        assert.deepEqual(
          deriveEditedRegenProvenance(restoredRow!),
          { privateMaterial: true, sourceTaints: 17 },
          `R55-P0-01 (cacheEvicted=${cacheEvicted}): editing after soft-delete + restore MUST preserve mask 17`,
        )
        // Permanent thread retirement must clean up stored provenance
        st = agentReducer(st, { type: "REMOVE_THREAD", threadId: tid, permanent: true })
        assert.equal(
          st.provenanceByThreadId?.[tid],
          undefined,
          `R55-P0-01 (cacheEvicted=${cacheEvicted}): permanent REMOVE_THREAD must clean provenanceByThreadId`,
        )
      }

      // R55-P0-01: Background `chat.user` acceptance (both BEFORE and AFTER LRU eviction)
      // MUST commit `provenanceByThreadId` before retiring `pendingChatSends`, so queued
      // Shift+Enter drafts with `source_taints: 17` retain mask 17 across eviction & legacy hydration!
      for (const ackAfterEviction of [false, true] as const) {
        const tidA = `t-r55-bg-${ackAfterEviction ? "evicted" : "cached"}`
        const tidB = `${tidA}-B`
        const tidC = `${tidA}-C`
        const tidD = `${tidA}-D`
        const clientId = `${tidA}_user_queued_1`
        let stBg: AgentState = {
          ...initialState,
          activeThreadId: tidA,
          threads: [
            { id: tidA, alias: "A", created_at: "2026-12-20T00:00:00Z", updated_at: "2026-12-20T00:00:00Z", message_count: 1, config_override: initialState.config, tool_whitelist: [], pinned_tabs: [], active_skill_ids: [] },
            { id: tidB, alias: "B", created_at: "2026-12-20T00:00:00Z", updated_at: "2026-12-20T00:00:00Z", message_count: 0, config_override: initialState.config, tool_whitelist: [], pinned_tabs: [], active_skill_ids: [] },
            { id: tidC, alias: "C", created_at: "2026-12-20T00:00:00Z", updated_at: "2026-12-20T00:00:00Z", message_count: 0, config_override: initialState.config, tool_whitelist: [], pinned_tabs: [], active_skill_ids: [] },
            { id: tidD, alias: "D", created_at: "2026-12-20T00:00:00Z", updated_at: "2026-12-20T00:00:00Z", message_count: 0, config_override: initialState.config, tool_whitelist: [], pinned_tabs: [], active_skill_ids: [] },
          ],
          messages: [
            { id: "seed-1", thread_id: tidA, role: "user", content: "初始问题", created_at: "2026-12-20T00:00:00Z" },
          ],
          threadBusyById: { [tidA]: true },
          modelBusyByThreadId: { [tidA]: true },
        }
        // 1. Busy thread A enqueues a Shift+Enter draft with `source_taints: 17` (no optimistic row)
        stBg = agentReducer(stBg, {
          type: "SET_PENDING_CHAT_SEND",
          send: {
            id: clientId,
            threadId: tidA,
            text: "请结合刚才的视觉截屏继续总结",
            privateMaterial: true,
            sourceTaints: 17,
          },
        })
        stBg = agentReducer(stBg, { type: "MARK_PENDING_CHAT_SEND_QUEUED", id: clientId })
        // 2. Switch to B (A cached) or B then C (A evicted from 2-entry LRU)
        stBg = agentReducer(stBg, { type: "SET_ACTIVE_THREAD", threadId: tidB })
        stBg = agentReducer(stBg, { type: "SET_MESSAGES", threadId: tidB, runStatus: "idle", messages: [] })
        if (ackAfterEviction) {
          stBg = agentReducer(stBg, { type: "SET_ACTIVE_THREAD", threadId: tidC })
          stBg = agentReducer(stBg, { type: "SET_MESSAGES", threadId: tidC, runStatus: "idle", messages: [] })
          assert.equal(Object.hasOwn(stBg.messagesByThreadId, tidA), false)
        } else {
          assert.equal(Object.hasOwn(stBg.messagesByThreadId, tidA), true)
        }
        // 3. Deliver durable background `chat.user` omitting legacy provenance fields
        stBg = agentReducer(stBg, {
          type: "ADD_MESSAGE",
          source: "chat.user",
          message: {
            id: "durable-bg-1",
            thread_id: tidA,
            role: "user",
            content: "请结合刚才的视觉截屏继续总结",
            client_message_id: clientId,
            created_at: "2026-12-20T00:01:00Z",
          },
        })
        assert.equal(stBg.pendingChatSends?.[clientId], undefined, "pending send must retire on durable chat.user")
        assert.equal(
          stBg.provenanceByThreadId?.[tidA]?.["durable-bg-1"]?.source_taints,
          17,
          `R55-P0-01 (ackAfterEviction=${ackAfterEviction}): background ADD_MESSAGE MUST commit provenanceByThreadId`,
        )
        // Evict A even in the cached-before-ack case so we verify survival purely via provenanceByThreadId
        if (!ackAfterEviction) {
          stBg = agentReducer(stBg, { type: "SET_ACTIVE_THREAD", threadId: tidC })
          stBg = agentReducer(stBg, { type: "SET_MESSAGES", threadId: tidC, runStatus: "idle", messages: [] })
          stBg = agentReducer(stBg, { type: "SET_ACTIVE_THREAD", threadId: tidD })
          stBg = agentReducer(stBg, { type: "SET_MESSAGES", threadId: tidD, runStatus: "idle", messages: [] })
        }
        // 4. Return to A and hydrate legacy message omitting provenance fields
        stBg = agentReducer(stBg, { type: "SET_ACTIVE_THREAD", threadId: tidA })
        stBg = agentReducer(stBg, {
          type: "SET_MESSAGES",
          threadId: tidA,
          runStatus: "idle",
          messages: [
            {
              id: "durable-bg-1",
              thread_id: tidA,
              role: "user",
              content: "请结合刚才的视觉截屏继续总结",
              client_message_id: clientId,
              created_at: "2026-12-20T00:01:00Z",
            },
          ],
        })
        const hydratedBg = stBg.messages.find((m) => m.id === "durable-bg-1")
        assert.ok(hydratedBg)
        assert.equal(
          hydratedBg!.source_taints,
          17,
          `R55-P0-01 (ackAfterEviction=${ackAfterEviction}): hydrated row MUST preserve mask 17 (NEVER 4)`,
        )
        assert.deepEqual(
          deriveEditedRegenProvenance(hydratedBg!),
          { privateMaterial: true, sourceTaints: 17 },
          `R55-P0-01 (ackAfterEviction=${ackAfterEviction}): edited regen MUST preserve mask 17 (NEVER 4)`,
        )
        // Verify batch soft-delete preserves while batch permanent delete clears
        stBg = agentReducer(stBg, { type: "REMOVE_THREADS", threadIds: [tidA], permanent: false })
        assert.equal(stBg.provenanceByThreadId?.[tidA]?.["durable-bg-1"]?.source_taints, 17)
        stBg = agentReducer(stBg, { type: "REMOVE_THREADS", threadIds: [tidA], permanent: true })
        assert.equal(stBg.provenanceByThreadId?.[tidA], undefined)
      }

      // R56-P0-01 & R56-P2-01: Test ACTUAL `useWebSocket.ts` `thread.deleted` dispatch
      // semantics across `mode: "archive"`, omitted `mode`, `mode: "trash"`, `mode: "hard"`,
      // and `mode: "released"`:
      // - Archive / trash / omitted mode MUST preserve `provenanceByThreadId` (mask 17 after restore + legacy hydration!)
      // - Confirmed permanent deletion (`"hard"` / `"released"`) MUST purge `provenanceByThreadId`,
      //   `pendingChatSends`, `pendingUploads`, and `composerRestores` so recreating the same thread ID
      //   cannot revive an old private caption!
      {
        const wsSrc = readFileSync(
          resolve(process.cwd(), "src/sidepanel/hooks/useWebSocket.ts"),
          "utf8",
        )
        const delMatch = wsSrc.match(
          /case\s+"thread\.deleted":\s*\{([\s\S]*?)break\s*\}/,
        )
        assert.ok(delMatch, "R56-P0-01: thread.deleted handler must exist in useWebSocket.ts")
        const dispatchDeleted = (stIn: AgentState, msg: Record<string, unknown>): AgentState => {
          let next = stIn
          const dispatch = (action: any) => {
            next = agentReducer(next, action)
          }
          new Function("msg", "dispatch", delMatch![1])(msg, dispatch)
          return next
        }

        for (const modeCase of ["archive", "trash", undefined] as const) {
          const tidR56 = `t-r56-del-${String(modeCase)}`
          let stDel: AgentState = {
            ...initialState,
            activeThreadId: tidR56,
            threads: [
              { id: tidR56, alias: "R56", created_at: "2026-12-20T00:00:00Z", updated_at: "2026-12-20T00:00:00Z", message_count: 1, config_override: initialState.config, tool_whitelist: [], pinned_tabs: [], active_skill_ids: [] },
            ],
          }
          stDel = agentReducer(stDel, {
            type: "SET_MESSAGES",
            threadId: tidR56,
            runStatus: "idle",
            messages: [
              {
                id: "m-r56-vis",
                thread_id: tidR56,
                role: "user",
                content: "归档测试视觉纪要",
                private_material: true,
                source_taints: 17,
                created_at: "2026-12-20T00:00:00Z",
              },
            ],
          })
          // Deliver actual `useWebSocket.ts` `thread.deleted` frame!
          stDel = dispatchDeleted(stDel, {
            type: "thread.deleted",
            thread_id: tidR56,
            ...(modeCase !== undefined ? { mode: modeCase } : {}),
          })
          assert.equal(
            stDel.provenanceByThreadId?.[tidR56]?.["m-r56-vis"]?.source_taints,
            17,
            `R56-P0-01 (mode=${String(modeCase)}): recoverable/ambiguous thread.deleted MUST preserve provenance`,
          )
          // Restore & hydrate legacy history omitting provenance -> edit MUST retain mask 17!
          stDel = agentReducer(stDel, { type: "SET_ACTIVE_THREAD", threadId: tidR56 })
          stDel = agentReducer(stDel, {
            type: "SET_MESSAGES",
            threadId: tidR56,
            runStatus: "idle",
            messages: [
              {
                id: "m-r56-vis",
                thread_id: tidR56,
                role: "user",
                content: "归档测试视觉纪要",
                created_at: "2026-12-20T00:00:00Z",
              },
            ],
          })
          const restoredVis = stDel.messages.find((m) => m.id === "m-r56-vis")
          assert.equal(
            restoredVis?.source_taints,
            17,
            `R56-P0-01 (mode=${String(modeCase)}): legacy hydration after restore MUST keep mask 17 (NEVER 4)`,
          )
          assert.deepEqual(deriveEditedRegenProvenance(restoredVis!), {
            privateMaterial: true,
            sourceTaints: 17,
          })
        }

        // R56-P0-01, R56-P2-01, R57-P1-11 & R57-P2-01: Permanent `"hard"` AND `"released"` deletion
        // purges provenance, disconnected pendingChatSends, pendingUploads, composerRestores, AND
        // bumps component-owned draft/attachment purge counters so recreating the same thread ID
        // or receiving a late send rejection can NEVER revive old private captions or files!
        for (const permMode of ["hard", "released"] as const) {
          const tidHard = `t-r56-${permMode}-reuse`
          let stHard: AgentState = {
            ...initialState,
            activeThreadId: tidHard,
            threads: [
              { id: tidHard, alias: "Hard", created_at: "2026-12-20T00:00:00Z", updated_at: "2026-12-20T00:00:00Z", message_count: 1, config_override: initialState.config, tool_whitelist: [], pinned_tabs: [], active_skill_ids: [] },
            ],
            provenanceByThreadId: {
              [tidHard]: { "m-hard": { private_material: true, source_taints: 17 } },
            },
          }
          stHard = agentReducer(stHard, {
            type: "SET_PENDING_CHAT_SEND",
            send: { id: "p-hard-1", threadId: tidHard, text: "old private caption", privateMaterial: true, sourceTaints: 17 },
          })
          stHard = agentReducer(stHard, {
            type: "SET_PENDING_UPLOAD",
            threadId: tidHard,
            messageId: "u-hard-1",
            composerText: "old upload caption",
            privateMaterial: true,
            sourceTaints: 17,
          })
          stHard = agentReducer(stHard, {
            type: "QUEUE_COMPOSER_RESTORE",
            restore: { id: "r-hard-1", threadId: tidHard, text: "queued private restore", privateMaterial: true, sourceTaints: 17 },
          })
          let draftStorePerm = setDraftText(createDraftStore(), tidHard, "meeting caption!", {
            privateMaterial: true,
            sourceTaints: 17,
          })
          let seenPurgePerm: Record<string, number> = {}
          let attachStatePerm = createThreadAttachmentState(stHard.composerUploadClearByThread)
          attachStatePerm = setFilesForThread(attachStatePerm, tidHard, [
            { name: "caption.pdf", type: "application/pdf", size: 128, content: "YWJj" },
          ])
          const genBeforeDelete = generationForThread(attachStatePerm, tidHard)

          stHard = agentReducer(stHard, { type: "SET_CONNECTION", state: "disconnected" })
          stHard = dispatchDeleted(stHard, { type: "thread.deleted", thread_id: tidHard, mode: permMode })
          assert.equal(stHard.provenanceByThreadId?.[tidHard], undefined, `R56-P0-01 (${permMode}): permanent delete clears provenance`)
          assert.equal(stHard.pendingChatSends?.["p-hard-1"], undefined, `R56-P2-01 (${permMode}): permanent delete clears pendingChatSends`)
          assert.equal(stHard.pendingUploads?.[tidHard], undefined, `R56-P2-01 (${permMode}): permanent delete clears pendingUploads`)
          assert.equal(stHard.composerRestores.length, 0, `R56-P2-01 (${permMode}): permanent delete clears composerRestores`)
          // R57-P2-01: component-owned draft store + attachment bucket clear & generation bump
          const purgeOut = reconcileDraftPurges(draftStorePerm, seenPurgePerm, stHard.composerDraftPurgeByThread)
          draftStorePerm = purgeOut.store
          seenPurgePerm = purgeOut.seenPurgeSeq
          attachStatePerm = reconcileUploadClears(attachStatePerm, stHard.composerUploadClearByThread)
          assert.equal(draftStorePerm.drafts.get(tidHard) ?? "", "", `R57-P2-01 (${permMode}): MUST clear component draft text`)
          assert.equal(draftStorePerm.privateDrafts.has(tidHard), false, `R57-P2-01 (${permMode}): MUST clear component draft provenance`)
          assert.deepEqual(filesForThread(attachStatePerm, tidHard), [], `R57-P2-01 (${permMode}): MUST clear staged files`)
          assert.ok(
            generationForThread(attachStatePerm, tidHard) > genBeforeDelete,
            `R57-P2-01 (${permMode}): MUST bump attachment generation to invalidate in-flight reads`,
          )
          // R57-P1-11: late rejection callback for the purged pending send MUST NOT revive composerRestores!
          stHard = agentReducer(stHard, {
            type: "QUEUE_COMPOSER_RESTORE",
            requirePending: true,
            restore: { id: "p-hard-1", threadId: tidHard, text: "old private caption", privateMaterial: true, sourceTaints: 17 },
          })
          assert.equal(stHard.composerRestores.length, 0, `R57-P1-11 (${permMode}): late rejection after permanent delete MUST NOT re-queue composerRestores`)
          // Recreate & hydrate the same public thread ID -> 0 stale private captions restored!
          stHard = agentReducer(stHard, { type: "SET_ACTIVE_THREAD", threadId: tidHard })
          stHard = agentReducer(stHard, { type: "SET_MESSAGES", threadId: tidHard, runStatus: "idle", messages: [] })
          assert.equal(stHard.composerRestores.length, 0, `R56-P2-01 (${permMode}): recreating same thread ID MUST NOT revive old private caption`)
        }
      }

      // R57-P0-01 & R58-P2-06: Cross-view optimistic `chat.user` echo from `background/index.ts`
      // `echoUser()` MUST forward complete `private_material` & `source_taints` using a real
      // production temporary message ID (`newTempUserMessageId` / `isTempUserMessageId === true`)
      // and exercising the ACTUAL `ChatView.tsx` edit/regenerate failure callback:
      // - VisualFrames mask 17 survives disconnect -> edit -> `{ok:false}` -> restore -> resubmit
      //   (NEVER downgrades to UnknownLegacy mask 4);
      // - Explicitly clean messages (`private_material: false, source_taints: 0`) stay clean in
      //   sibling views (NEVER falsely upgraded to UnknownLegacy mask 4, `R58-P2-06`)!
      {
        const bgSrc57 = readFileSync(resolve(process.cwd(), "src/background/index.ts"), "utf8")
        const echoMatch = bgSrc57.match(
          /const echoUser = \(sent: boolean\) => \{([\s\S]*?)^\s{8}\}/m,
        )
        assert.ok(echoMatch, "R57-P0-01: echoUser helper must exist in background/index.ts")
        const wsSrc57 = readFileSync(
          resolve(process.cwd(), "src/sidepanel/hooks/useWebSocket.ts"),
          "utf8",
        )
        const chatUserMatch = wsSrc57.match(/case\s+"chat\.user":\s*\{([\s\S]*?)\n\s{8}\}/)
        assert.ok(chatUserMatch, "R57-P0-01: chat.user handler must exist in useWebSocket.ts")
        const chatViewSrc58 = readFileSync(
          resolve(process.cwd(), "src/sidepanel/components/ChatView.tsx"),
          "utf8",
        )
        const regenFailMatch = chatViewSrc58.match(
          /if \(reply\?\.ok === false\) \{([\s\S]*?)dispatch\(\{ type: "CLEAR_PENDING_CHAT_SEND", id: regenId \}\)/,
        )
        assert.ok(
          regenFailMatch && regenFailMatch[1].includes("requirePending: true"),
          "R58-P2-03: ChatView edit/regenerate failure callback MUST queue restore with requirePending: true BEFORE CLEAR_PENDING_CHAT_SEND",
        )

        const tidEcho = "t-r57-p0-echo"
        const tempVisId = newTempUserMessageId(tidEcho, 1_766_200_000_001, "vis001")
        assert.equal(
          isTempUserMessageId(tempVisId, tidEcho),
          true,
          "R57-P0-01: regression MUST use a real production temporary message ID",
        )
        const echoedMessages: any[] = []
        const echoMessage = {
          type: "chat.send",
          threadId: tidEcho,
          message: "视觉会议画面纪要",
          private_material: true,
          source_taints: 17,
          clientMessageId: tempVisId,
        }
        // Execute ACTUAL `echoUser` body from `background/index.ts`!
        new Function(
          "sent",
          "threadId",
          "userText",
          "clientMessageId",
          "message",
          "chrome",
          echoMatch![1],
        )(true, tidEcho, echoMessage.message, echoMessage.clientMessageId, echoMessage, {
          runtime: {
            sendMessage: (m: any) => {
              echoedMessages.push(m)
              return Promise.resolve({ ok: true })
            },
          },
        })
        assert.equal(echoedMessages.length, 1, "R57-P0-01: echoUser must broadcast chat.user")
        assert.equal(echoedMessages[0].private_material, true, "R57-P0-01: echoUser MUST forward private_material")
        assert.equal(echoedMessages[0].source_taints, 17, "R57-P0-01: echoUser MUST forward source_taints mask 17")

        // Deliver optimistic `chat.user` echo to independent sibling View B store!
        let stViewB: AgentState = {
          ...initialState,
          activeThreadId: tidEcho,
          threads: [
            { id: tidEcho, alias: "SiblingB", created_at: "2026-12-20T00:00:00Z", updated_at: "2026-12-20T00:00:00Z", message_count: 0, config_override: initialState.config, tool_whitelist: [], pinned_tabs: [], active_skill_ids: [] },
          ],
        }
        new Function(
          "msg",
          "dispatch",
          "parseChatUserAttachments",
          "parseDocumentNotices",
          "newTempUserMessageId",
          `switch ("chat.user") { case "chat.user": { ${chatUserMatch![1]} } }`,
        )(
          echoedMessages[0],
          (action: any) => {
            stViewB = agentReducer(stViewB, action)
          },
          () => undefined,
          () => undefined,
          () => "fallback-id",
        )
        // Disconnect BEFORE authoritative server persistence arrives!
        stViewB = agentReducer(stViewB, { type: "SET_CONNECTION", state: "disconnected" })
        const siblingTempMsg = stViewB.messages.find((m) => m.id === tempVisId)
        assert.ok(siblingTempMsg, "R57-P0-01: sibling View B must hold real temporary user message")
        assert.equal(siblingTempMsg!.source_taints, 17, "R57-P0-01: sibling temporary message MUST carry mask 17")
        // Sibling View B edits & regenerates -> register pending send -> run ACTUAL ChatView `{ok:false}` callback!
        const editedProv = deriveEditedRegenProvenance(siblingTempMsg)
        assert.equal(editedProv.privateMaterial, true)
        assert.equal(editedProv.sourceTaints, 17, "R57-P0-01: edited regeneration MUST preserve mask 17 (not 4!)")
        const regenId = "regen-r57-1"
        const editedMessage = "视觉会议画面纪要（已编辑）"
        stViewB = agentReducer(stViewB, {
          type: "SET_PENDING_CHAT_SEND",
          send: {
            id: regenId,
            threadId: tidEcho,
            text: editedMessage,
            primary: true,
            privateMaterial: editedProv.privateMaterial,
            sourceTaints: editedProv.sourceTaints,
          },
        })
        const regenFailJs = regenFailMatch![1].replace(/editedMessage!/g, "editedMessage")
        new Function(
          "dispatch",
          "regenId",
          "tid",
          "editedMessage",
          "regenProv",
          `${regenFailJs} dispatch({ type: "CLEAR_PENDING_CHAT_SEND", id: regenId });`,
        )(
          (action: any) => {
            stViewB = agentReducer(stViewB, action)
          },
          regenId,
          tidEcho,
          editedMessage,
          editedProv,
        )
        const restoredB = applyQueuedRestores(createDraftStore(), stViewB.composerRestores, tidEcho)
        assert.equal(restoredB.store.draftTaints.get(tidEcho), 17, "R57-P0-01: restored composer MUST keep mask 17")
        const resubmittedFrame = buildChatWireFrame(
          {
            threadId: tidEcho,
            message: restoredB.store.drafts.get(tidEcho) ?? "",
            private_material: restoredB.store.privateDrafts.has(tidEcho),
            source_taints: restoredB.store.draftTaints.get(tidEcho),
          },
          "resubmit-r57-1",
        )
        assert.equal(resubmittedFrame.source_taints, 17, "R57-P0-01: resubmitted chat.create MUST keep VisualFrames mask 17")

        // R58-P2-06: Explicitly clean optimistic send (`private_material: false, source_taints: 0`)
        // echoed to sibling View B MUST stay clean (`privateMaterial: false`), NOT mask 4!
        const tempCleanId = newTempUserMessageId(tidEcho, 1_766_200_000_002, "cln001")
        const cleanEchoed: any[] = []
        new Function(
          "sent",
          "threadId",
          "userText",
          "clientMessageId",
          "message",
          "chrome",
          echoMatch![1],
        )(
          true,
          tidEcho,
          "普通公开提问",
          tempCleanId,
          { type: "chat.send", threadId: tidEcho, message: "普通公开提问", private_material: false, source_taints: 0, clientMessageId: tempCleanId },
          { runtime: { sendMessage: (m: any) => { cleanEchoed.push(m); return Promise.resolve({ ok: true }) } } },
        )
        assert.equal(cleanEchoed[0]?.private_material, false)
        assert.equal(cleanEchoed[0]?.source_taints, 0)
        new Function(
          "msg",
          "dispatch",
          "parseChatUserAttachments",
          "parseDocumentNotices",
          "newTempUserMessageId",
          `switch ("chat.user") { case "chat.user": { ${chatUserMatch![1]} } }`,
        )(
          cleanEchoed[0],
          (action: any) => { stViewB = agentReducer(stViewB, action) },
          () => undefined,
          () => undefined,
          () => "fallback-id",
        )
        const siblingClean = stViewB.messages.find((m) => m.id === tempCleanId)
        assert.ok(siblingClean)
        const cleanEditedProv = deriveEditedRegenProvenance(siblingClean)
        assert.equal(cleanEditedProv.privateMaterial, false, "R58-P2-06: explicitly clean sibling message MUST stay clean")
        assert.equal(cleanEditedProv.sourceTaints, undefined, "R58-P2-06: clean sibling message MUST NOT downgrade to UnknownLegacy 4")
      }

      // R57-P1-11 & R58-P1-09: Execute the REAL `activeDeferredOpsByThread` /
      // `registerDeferredThreadOp` / `abortDeferredThreadOps` logic from `src/background/index.ts`
      // and delete 300+ unrelated threads while `pinCurrentPage` is suspended — live abort
      // identity MUST NEVER be evicted and MUST emit 0 `chat.create` frames!
      {
        const bgSrc11 = readFileSync(resolve(process.cwd(), "src/background/index.ts"), "utf8")
        const deferredRegistryMatch = bgSrc11.match(
          /(const activeDeferredOpsByThread = new Map[\s\S]*?function abortDeferredThreadOps[\s\S]*?\n\})/,
        )
        assert.ok(
          deferredRegistryMatch,
          "R58-P1-09: non-evicting live activeDeferredOpsByThread registry must exist in background/index.ts",
        )
        assert.match(
          bgSrc11,
          /if \(msg\.type === "thread\.deleted"\)\s*\{\s*abortDeferredThreadOps\(msg\.thread_id\)/,
          "R58-P1-09: background thread.deleted handler MUST call abortDeferredThreadOps",
        )
        const registryJs = ts.transpileModule(
          `${deferredRegistryMatch![1]}\nreturn { activeDeferredOpsByThread, registerDeferredThreadOp, abortDeferredThreadOps };`,
          { compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.CommonJS } },
        ).outputText
        const registry = new Function(registryJs)()
        let releasePin!: (pin: string) => void
        const pinPromise = new Promise<string>((r) => {
          releasePin = r
        })
        const sentWireFrames: any[] = []
        const replies: any[] = []
        const tidDefer = "t-r58-defer-del"
        const deferredOp = registry.registerDeferredThreadOp(tidDefer)
        const deferTask = pinPromise
          .then((pin) => {
            if (deferredOp.aborted) {
              replies.push({ ok: false, aborted: true, error: "已停止发送。" })
              return
            }
            sentWireFrames.push({ type: "chat.create", thread_id: tidDefer, pin })
            replies.push({ ok: true })
          })
          .finally(() => deferredOp.release())
        // Permanently delete target thread AND then delete 350 unrelated threads (exceeding old 256 cap)!
        registry.abortDeferredThreadOps(tidDefer)
        for (let i = 0; i < 350; i += 1) {
          registry.abortDeferredThreadOps(`t-unrelated-${i}`)
        }
        releasePin("pinned-page-token")
        await deferTask
        assert.equal(sentWireFrames.length, 0, "R58-P1-09: 350 unrelated deletions MUST NOT evict live abort token")
        assert.equal(replies[0]?.ok, false)
        assert.equal(replies[0]?.aborted, true)
        assert.equal(
          registry.activeDeferredOpsByThread.size,
          0,
          "R58-P1-09: settled deferred op MUST clean up its map entry",
        )
      }

      // R58-P0-01: Editing an inserted cross-thread title (`@「Private Title」`) after the exact-match
      // chip disappears MUST retain the source thread's provenance independently of `threadRefs`
      // through edit, optimistic echo, disconnect, restore, and resubmission!
      {
        const tidPublicB = "t-r58-public-b"
        // Case 1: Thread A carries explicit VisualFrames mask 17
        const choiceVis = { id: "t-r58-priv-a", title: "机密会议视觉纪要标题", sourceTaints: 17 }
        const provVis = deriveThreadTitleProvenance(choiceVis)
        assert.equal(provVis.privateMaterial, true)
        assert.equal(provVis.sourceTaints, 17)
        let ds58 = createDraftStore()
        ds58 = setDraftText(ds58, tidPublicB, `@「${choiceVis.title}」 `, {
          privateMaterial: provVis.privateMaterial,
          sourceTaints: provVis.sourceTaints,
        })
        ds58 = setDraftThreadRefs(ds58, tidPublicB, [choiceVis])
        // User slightly edits the inserted title -> chip no longer matches and is dropped!
        const editedText = "机密会议视觉纪要标 帮我查下公开资料"
        ds58 = setDraftText(ds58, tidPublicB, editedText)
        ds58 = setDraftThreadRefs(ds58, tidPublicB, (prev) =>
          prev.filter((r) => editedText.includes(`@「${r.title}」`) || editedText.includes(`@${r.id}`)),
        )
        assert.deepEqual(getDraftThreadRefs(ds58, tidPublicB), [], "R58-P0-01: chip drops after editing title")
        assert.equal(
          ds58.privateDrafts.has(tidPublicB),
          true,
          "R58-P0-01: sticky draft provenance MUST survive editing after chip disappears",
        )
        assert.equal(
          ds58.draftTaints.get(tidPublicB),
          17,
          "R58-P0-01: VisualFrames mask 17 MUST survive editing after chip disappears",
        )
        const wire58 = buildChatWireFrame(
          {
            threadId: tidPublicB,
            message: editedText,
            private_material: ds58.privateDrafts.has(tidPublicB),
            source_taints: ds58.draftTaints.get(tidPublicB),
          },
          newTempUserMessageId(tidPublicB, 1_766_200_000_003, "ref001"),
        )
        assert.equal(wire58.private_material, true)
        assert.equal(wire58.source_taints, 17)

        // Case 2: Legacy/missing `sourceTaints` MUST fail closed to UnknownLegacy (4), while explicit `0` stays clean!
        const provMissing = deriveThreadTitleProvenance({ sourceTaints: undefined })
        assert.equal(provMissing.privateMaterial, true)
        assert.equal(provMissing.sourceTaints, UNKNOWN_LEGACY_TAINT_MASK)
        const provClean = deriveThreadTitleProvenance({ sourceTaints: 0 })
        assert.equal(provClean.privateMaterial, false)
        assert.equal(provClean.sourceTaints, undefined)
      }

      // R58-P2-02 & R58-P2-03:
      // 1. Cockpit uses a thread-keyed DraftStore + reconcileDraftPurges so unsent Thread A text
      //    is purged on permanent deletion and NEVER leaks into newly selected Thread B;
      // 2. Late edited-regeneration rejection AFTER permanent deletion + >64 settled IDs eviction
      //    is still blocked by `requirePending: true`!
      {
        const cockpitSrc = readFileSync(resolve(process.cwd(), "src/cockpit/CockpitApp.tsx"), "utf8")
        assert.match(
          cockpitSrc,
          /reconcileDraftPurges/,
          "R58-P2-02: CockpitApp MUST reconcile component-owned drafts against permanent thread purges",
        )
        let cockpitDrafts = createDraftStore()
        cockpitDrafts = setDraftText(cockpitDrafts, "t-cockpit-a", "秘密指令A")
        let stCockpit: AgentState = {
          ...initialState,
          activeThreadId: "t-cockpit-a",
          threads: [
            { id: "t-cockpit-a", alias: "A", created_at: "2026-12-20T00:00:00Z", updated_at: "2026-12-20T00:00:00Z", message_count: 0, config_override: initialState.config, tool_whitelist: [], pinned_tabs: [], active_skill_ids: [] },
            { id: "t-cockpit-b", alias: "B", created_at: "2026-12-20T00:00:00Z", updated_at: "2026-12-20T00:00:00Z", message_count: 0, config_override: initialState.config, tool_whitelist: [], pinned_tabs: [], active_skill_ids: [] },
          ],
          pendingChatSends: {
            "regen-r58-late": {
              id: "regen-r58-late",
              threadId: "t-cockpit-a",
              text: "已删私密重发文本",
              primary: true,
              privateMaterial: true,
              sourceTaints: 17,
            },
          },
        }
        stCockpit = agentReducer(stCockpit, {
          type: "REMOVE_THREADS",
          threadIds: ["t-cockpit-a"],
          permanent: true,
        })
        assert.equal(stCockpit.activeThreadId, "t-cockpit-b")
        const purgedCockpit = reconcileDraftPurges(
          cockpitDrafts,
          {},
          stCockpit.composerDraftPurgeByThread,
        )
        assert.equal(purgedCockpit.store.drafts.get("t-cockpit-a"), undefined)
        assert.equal(purgedCockpit.store.drafts.get("t-cockpit-b"), undefined)
        // Rotate `settledComposerRestoreIds` past its 64-entry cap, then deliver a late
        // `QUEUE_COMPOSER_RESTORE { requirePending: true }` for `regen-r58-late` -> MUST reject!
        for (let k = 0; k < 70; k += 1) {
          stCockpit = agentReducer(stCockpit, {
            type: "ACK_COMPOSER_RESTORES",
            ids: [`other-settled-${k}`],
          })
        }
        stCockpit = agentReducer(stCockpit, {
          type: "QUEUE_COMPOSER_RESTORE",
          requirePending: true,
          restore: {
            id: "regen-r58-late",
            threadId: "t-cockpit-a",
            text: "已删私密重发文本",
            privateMaterial: true,
            sourceTaints: 17,
          },
        })
        assert.equal(
          stCockpit.composerRestores.length,
          0,
          "R58-P2-03: late regen rejection MUST NOT revive deleted text even after 70 settled ID evictions",
        )
      }

      // R52-P1-10, R53-P1-06 & R54-P1-08: URL+navigationKey recovery without tabId MUST keep
      // supplied Key A authoritative when Tab 31 matches Key A FIRST and then reloads to
      // Generation B on the **5th** access to Tab 73's `url` (the true candidate-loop access
      // after `allUrlMatches` & `stableUrlMatches` filters!) — tested on BOTH query #1 (BEFORE
      // `windows.update`, asserting 0 `windows.update` AND 0 `tabs.update`!) AND query #2!
      {
        for (const mode of ["reobserve", "focus_query1", "focus_query2"] as const) {
          forgetBrowserDocument(31)
          forgetBrowserDocument(73)
          const genA = await browserSiteTarget(31, "https://shop.example/order/31")
          assert.ok(genA?.navigation_key)
          const keyA = genA!.navigation_key

          let reloadedAfterTab31Match = false
          let tab31CandidateLoopReads = 0
          let queryCallNum = 0
          const windowUpdateCalls: number[] = []
          const focusUpdateCalls: number[] = []
          let bridgeCallsGenB = 0

          ;(globalThis as any).chrome.windows = {
            update: async (wid: number) => {
              windowUpdateCalls.push(wid)
              return { id: wid }
            },
          }
          ;(globalThis as any).chrome.tabs.update = async (id: number) => {
            focusUpdateCalls.push(id)
            return { id }
          }
          ;(globalThis as any).chrome.tabs.get = async (id: number) => ({
            id,
            windowId: 7,
            url: "https://shop.example/order/31",
            active: true,
            incognito: false,
          })
          ;(globalThis as any).chrome.tabs.query = async () => {
            queryCallNum += 1
            let tab31UrlReads = 0
            let tab73UrlReads = 0
            const triggerQuery = mode === "focus_query2" ? 2 : 1
            return [
              {
                id: 31,
                windowId: 7,
                get url() {
                  tab31UrlReads += 1
                  // Accesses 1..4 are `allUrlMatches` + `stableUrlMatches`; access 5 is candidate loop!
                  if (queryCallNum === triggerQuery && tab31UrlReads >= 5) {
                    tab31CandidateLoopReads += 1
                  }
                  return "https://shop.example/order/31"
                },
                active: true,
                incognito: false,
              },
              {
                id: 73,
                windowId: 7,
                get url() {
                  tab73UrlReads += 1
                  if (queryCallNum === triggerQuery && tab73UrlReads === 5 && !reloadedAfterTab31Match) {
                    reloadedAfterTab31Match = true
                    forgetBrowserDocument(31)
                  }
                  return "https://shop.example/order/31"
                },
                active: false,
                incognito: false,
              },
            ]
          }

          if (mode === "reobserve") {
            const genBRes = await reobserveOutcomeUnknownTab(
              {
                execute: async () => {
                  bridgeCallsGenB += 1
                  return { success: true, data: { text: "Generation B text" } }
                },
              },
              { url: "https://shop.example/order/31", navigationKey: keyA },
            )
            assert.ok(tab31CandidateLoopReads >= 1, "R54-P1-08(reobserve): Tab 31 must match Key A in candidate loop BEFORE reload")
            assert.equal(reloadedAfterTab31Match, true, "R54-P1-08(reobserve): reload must fire on 5th access of Tab 73 url")
            assert.equal(genBRes.ok, false)
            assert.equal(genBRes.error, "target_changed")
            assert.equal(bridgeCallsGenB, 0, "R52-P1-10: MUST NOT read Generation B")
          } else {
            const focusRes = await focusOutcomeUnknownTab({
              url: "https://shop.example/order/31",
              navigationKey: keyA,
            })
            assert.ok(tab31CandidateLoopReads >= 1, `R54-P1-08(${mode}): Tab 31 must match Key A in candidate loop BEFORE reload`)
            assert.equal(reloadedAfterTab31Match, true, `R54-P1-08(${mode}): reload must fire on 5th access of Tab 73 url`)
            assert.equal(focusRes.ok, false, `R54-P1-08(${mode}): focusOutcomeUnknownTab MUST reject reloaded Generation B`)
            assert.equal(focusRes.error, "target_changed")
            assert.deepEqual(focusUpdateCalls, [], `R54-P1-08(${mode}): MUST NOT call chrome.tabs.update(31) on Generation B`)
            if (mode === "focus_query1") {
              assert.deepEqual(
                windowUpdateCalls,
                [],
                "R54-P1-08(focus_query1): first-scan reload MUST block BEFORE chrome.windows.update!",
              )
            }
          }
        }
      }

      // R54-P1-09: Same-URL document reload during `windows.update` MUST fail closed with 0
      // tab activations across ALL THREE recovery identity modes (URL+key, URL-only, tabId+URL)!
      for (const idMode of ["url_and_key", "url_only", "tabId_and_url"] as const) {
        forgetBrowserDocument(31)
        const genA = await browserSiteTarget(31, "https://shop.example/order/31")
        assert.ok(genA?.navigation_key)
        const tab31 = {
          id: 31,
          windowId: 9,
          url: "https://shop.example/order/31",
          active: false,
          incognito: false,
        }
        const tabUpdates: number[] = []
        ;(globalThis as any).chrome.tabs.query = async () => [tab31]
        ;(globalThis as any).chrome.tabs.get = async (id: number) => (id === 31 ? tab31 : undefined)
        ;(globalThis as any).chrome.windows = {
          update: async () => {
            // Simulate same-URL document reload while window focus is in flight!
            forgetBrowserDocument(31)
            return {}
          },
        }
        ;(globalThis as any).chrome.tabs.update = async (id: number) => {
          tabUpdates.push(id)
          return { id }
        }
        const focusParams =
          idMode === "url_and_key"
            ? { url: "https://shop.example/order/31", navigationKey: genA!.navigation_key }
            : idMode === "url_only"
              ? { url: "https://shop.example/order/31" }
              : { tabId: 31, url: "https://shop.example/order/31" }
        const r54Focus = await focusOutcomeUnknownTab(focusParams)
        assert.equal(
          r54Focus.ok,
          false,
          `R54-P1-09 (${idMode}): same-URL document replacement during windows.update MUST fail closed`,
        )
        assert.equal(r54Focus.error, "target_changed")
        assert.deepEqual(
          tabUpdates,
          [],
          `R54-P1-09 (${idMode}): MUST NOT activate replacement document (0 tabs.update calls)`,
        )
      }

      // R55-P1-08: Generation pinning MUST happen during initial `resolveOriginRecoveryTab`
      // so a reload occurring on the FIRST pre-window `tabs.get` after initial resolution
      // rejects with 0 `windows.update` AND 0 `tabs.update` across ALL 3 identity modes!
      for (const idMode of ["url_and_key", "url_only", "tabId_and_url"] as const) {
        forgetBrowserDocument(31)
        const genA = await browserSiteTarget(31, "https://shop.example/order/31")
        assert.ok(genA?.navigation_key)
        const tab31 = {
          id: 31,
          windowId: 9,
          url: "https://shop.example/order/31",
          active: false,
          incognito: false,
          discarded: false,
        }
        let getCount = 0
        const winUpdates: number[] = []
        const tabUpdates: number[] = []
        ;(globalThis as any).chrome.tabs.query = async () => [tab31]
        ;(globalThis as any).chrome.tabs.get = async (id: number) => {
          getCount += 1
          // For `url_only`/`url_and_key`, `getCount === 1` IS the first pre-window lookup;
          // for `tabId_and_url`, `getCount === 1` is initial resolution and `getCount === 2`
          // is the first pre-window lookup!
          const preWindowCall = idMode === "tabId_and_url" ? 2 : 1
          if (getCount === preWindowCall) {
            forgetBrowserDocument(31)
          }
          return id === 31 ? tab31 : undefined
        }
        ;(globalThis as any).chrome.windows = {
          update: async (wid: number) => {
            winUpdates.push(wid)
            return {}
          },
        }
        ;(globalThis as any).chrome.tabs.update = async (id: number) => {
          tabUpdates.push(id)
          return { id }
        }
        const focusParams =
          idMode === "url_and_key"
            ? { url: "https://shop.example/order/31", navigationKey: genA!.navigation_key }
            : idMode === "url_only"
              ? { url: "https://shop.example/order/31" }
              : { tabId: 31, url: "https://shop.example/order/31" }
        const preReloadRes = await focusOutcomeUnknownTab(focusParams)
        assert.equal(
          preReloadRes.ok,
          false,
          `R55-P1-08 (${idMode}): reload on first pre-window lookup MUST reject`,
        )
        assert.equal(preReloadRes.error, "target_changed")
        assert.deepEqual(
          winUpdates,
          [],
          `R55-P1-08 (${idMode}): MUST NOT call windows.update (0 calls)`,
        )
        assert.deepEqual(
          tabUpdates,
          [],
          `R55-P1-08 (${idMode}): MUST NOT call tabs.update (0 calls)`,
        )
      }

      // R55-P1-09: Discarded tabs (`tab.discarded === true`) MUST fail closed across ALL 3
      // identity modes — BOTH before resolution AND during `windows.update`, plus duplicate-tab
      // URL-only recovery MUST NOT silently substitute another tab when one matching tab is discarded!
      for (const stage of ["before_resolution", "during_window_focus"] as const) {
        for (const idMode of ["url_and_key", "url_only", "tabId_and_url"] as const) {
          forgetBrowserDocument(31)
          const genA = await browserSiteTarget(31, "https://shop.example/order/31")
          assert.ok(genA?.navigation_key)
          let isDiscarded = stage === "before_resolution"
          const makeTab31 = () => ({
            id: 31,
            windowId: 11,
            url: "https://shop.example/order/31",
            active: false,
            incognito: false,
            discarded: isDiscarded,
          })
          const winUpdates: number[] = []
          const tabUpdates: number[] = []
          let bridgeReads = 0
          ;(globalThis as any).chrome.tabs.query = async () => [makeTab31()]
          ;(globalThis as any).chrome.tabs.get = async (id: number) =>
            id === 31 ? makeTab31() : undefined
          ;(globalThis as any).chrome.windows = {
            update: async (wid: number) => {
              winUpdates.push(wid)
              if (stage === "during_window_focus") {
                isDiscarded = true
              }
              return {}
            },
          }
          ;(globalThis as any).chrome.tabs.update = async (id: number) => {
            tabUpdates.push(id)
            return { id }
          }
          const params =
            idMode === "url_and_key"
              ? { url: "https://shop.example/order/31", navigationKey: genA!.navigation_key }
              : idMode === "url_only"
                ? { url: "https://shop.example/order/31" }
                : { tabId: 31, url: "https://shop.example/order/31" }
          const focusDisc = await focusOutcomeUnknownTab(params)
          assert.equal(
            focusDisc.ok,
            false,
            `R55-P1-09 (${stage}/${idMode}): discarded tab MUST NOT be auto-focused`,
          )
          assert.equal(focusDisc.error, "target_changed")
          assert.deepEqual(tabUpdates, [], `R55-P1-09 (${stage}/${idMode}): 0 tabs.update calls`)
          if (stage === "before_resolution") {
            assert.deepEqual(winUpdates, [], `R55-P1-09 (before/${idMode}): 0 windows.update calls`)
            const reobsDisc = await reobserveOutcomeUnknownTab(
              {
                execute: async () => {
                  bridgeReads += 1
                  return { success: true, data: { text: "discarded reload" } }
                },
              },
              params,
            )
            assert.equal(reobsDisc.ok, false)
            assert.equal(reobsDisc.error, "target_changed")
            assert.equal(bridgeReads, 0, `R55-P1-09 (before/${idMode}): 0 bridge reads`)
          }
        }
      }
      // Duplicate URL-only trap: Tab 31 discarded + Tab 73 live at same URL MUST fail closed!
      {
        const dupTabUpdates: number[] = []
        ;(globalThis as any).chrome.tabs.query = async () => [
          { id: 31, windowId: 11, url: "https://shop.example/order/31", active: false, incognito: false, discarded: true },
          { id: 73, windowId: 11, url: "https://shop.example/order/31", active: false, incognito: false, discarded: false },
        ]
        ;(globalThis as any).chrome.tabs.update = async (id: number) => {
          dupTabUpdates.push(id)
          return { id }
        }
        const dupDisc = await focusOutcomeUnknownTab({ url: "https://shop.example/order/31" })
        assert.equal(dupDisc.ok, false)
        assert.equal(dupDisc.error, "target_changed")
        assert.deepEqual(dupTabUpdates, [])
      }
      // Verify `background/index.ts` `chrome.tabs.onUpdated` invalidates document generation on `changeInfo.discarded === true`
      {
        const bgIndexSrc = readFileSync(
          resolve(process.cwd(), "src/background/index.ts"),
          "utf8",
        )
        const updatedBlockMatch = bgIndexSrc.match(
          /chrome\.tabs\.onUpdated\.addListener\([\s\S]*?\n\}\)/,
        )
        assert.ok(updatedBlockMatch, "R55-P1-09: tabs.onUpdated listener must exist")
        const block = updatedBlockMatch![0]
        assert.ok(
          block.includes("changeInfo.discarded === true") && block.includes("forgetBrowserDocument(tabId)"),
          "R55-P1-09: standalone changeInfo.discarded === true MUST call forgetBrowserDocument(tabId)",
        )
      }

      // R56-P1-08: Queued & post-probe & CDP-fallback re-observation MUST reject a tab
      // discarded with delayed navigation invalidation with ZERO `pageReadSnapshot` AND
      // ZERO `Runtime.evaluate` attempts across ALL 3 identity modes!
      {
        const { BrowserBridge } = await import("../src/background/browser-bridge")
        for (const discardStage of ["while_queued", "after_probe", "before_cdp_eval"] as const) {
          for (const idMode of ["url_and_key", "url_only", "tabId_and_url"] as const) {
            forgetBrowserDocument(31)
            const siteA = await browserSiteTarget(31, "https://shop.example/order/31")
            assert.ok(siteA?.navigation_key)
            let isDiscarded = false
            let snapshotCalls = 0
            let cdpEvalCalls = 0
            const tabObj = () => ({
              id: 31,
              windowId: 12,
              url: "https://shop.example/order/31",
              active: false,
              incognito: false,
              discarded: isDiscarded,
            })
            ;(globalThis as any).chrome.tabs.query = async () => [tabObj()]
            ;(globalThis as any).chrome.tabs.get = async (id: number) =>
              id === 31 ? tabObj() : undefined
            ;(globalThis as any).chrome.scripting = {
              executeScript: async (details: any) => {
                if (details?.target?.documentIds) {
                  snapshotCalls += 1
                  return [
                    {
                      frameId: 0,
                      documentId: "doc-31",
                      result: { content: "should not run", title: "Order 31", url: "https://shop.example/order/31" },
                    },
                  ]
                }
                if (discardStage === "after_probe") {
                  // Discard tab AFTER document probe WITHOUT firing onUpdated!
                  isDiscarded = true
                  return [{ frameId: 0, documentId: "doc-31", result: "https://shop.example/order/31" }]
                }
                if (discardStage === "before_cdp_eval") {
                  // Force CDP fallback by returning empty probe result
                  return []
                }
                return [{ frameId: 0, documentId: "doc-31", result: "https://shop.example/order/31" }]
              },
            }
            ;(globalThis as any).chrome.debugger = {
              attach: async () => {
                if (discardStage === "before_cdp_eval") {
                  isDiscarded = true
                }
              },
              getTargets: async () => [{ tabId: 31, attached: false }],
              sendCommand: async (_t: any, method: string) => {
                if (method === "Runtime.evaluate") {
                  cdpEvalCalls += 1
                  return { result: { value: { content: "should not run", title: "Order 31", url: "https://shop.example/order/31" } } }
                }
                return {}
              },
              onDetach: { addListener() {} },
            }

            const bridgeR56 = new BrowserBridge()
            let releaseGate!: () => void
            let enteredGate!: () => void
            let gateReady: Promise<void> | undefined
            let gatePromise: Promise<void> | undefined
            if (discardStage === "while_queued") {
              gateReady = new Promise<void>((r) => { enteredGate = r })
              const gate = new Promise<void>((r) => { releaseGate = r })
              gatePromise = (bridgeR56 as any).tabQueue.run(31, async () => {
                await gate
              })
              const origRun56 = (bridgeR56 as any).tabQueue.run.bind((bridgeR56 as any).tabQueue)
              ;(bridgeR56 as any).tabQueue.run = (id: number, fn: any) => {
                const p = origRun56(id, fn)
                enteredGate()
                return p
              }
            }
            const params =
              idMode === "url_and_key"
                ? { url: "https://shop.example/order/31", navigationKey: siteA!.navigation_key }
                : idMode === "url_only"
                  ? { url: "https://shop.example/order/31" }
                  : { tabId: 31, url: "https://shop.example/order/31" }
            const pendingReobs = reobserveOutcomeUnknownTab(bridgeR56, params)
            if (discardStage === "while_queued") {
              await gateReady
              isDiscarded = true
              releaseGate()
              await gatePromise
            }
            const res = await pendingReobs
            assert.equal(
              res.ok,
              false,
              `R56-P1-08 (${discardStage}/${idMode}): discarded tab MUST reject`,
            )
            assert.equal(res.error, "target_changed")
            assert.equal(
              snapshotCalls,
              0,
              `R56-P1-08 (${discardStage}/${idMode}): MUST NOT attempt pageReadSnapshot on discarded tab`,
            )
            assert.equal(
              cdpEvalCalls,
              0,
              `R56-P1-08 (${discardStage}/${idMode}): MUST NOT attempt CDP Runtime.evaluate on discarded tab`,
            )
          }
        }
      }

      // R56-P2-04: Rejected `chrome.windows.update` MUST surface `focus_failed` with 0 `tabs.update` calls!
      {
        forgetBrowserDocument(31)
        const genWinFail = await browserSiteTarget(31, "https://shop.example/order/31")
        assert.ok(genWinFail?.navigation_key)
        const liveTab = {
          id: 31,
          windowId: 19,
          url: "https://shop.example/order/31",
          active: false,
          incognito: false,
          discarded: false,
        }
        const failTabUpdates: number[] = []
        ;(globalThis as any).chrome.tabs.query = async () => [liveTab]
        ;(globalThis as any).chrome.tabs.get = async (id: number) => (id === 31 ? liveTab : undefined)
        ;(globalThis as any).chrome.windows = {
          update: async () => {
            throw new Error("window focus rejected")
          },
        }
        ;(globalThis as any).chrome.tabs.update = async (id: number) => {
          failTabUpdates.push(id)
          return { id }
        }
        const resWinFail = await focusOutcomeUnknownTab({
          tabId: 31,
          url: "https://shop.example/order/31",
          navigationKey: genWinFail!.navigation_key,
        })
        assert.equal(resWinFail.ok, false, "R56-P2-04: rejected windows.update MUST NOT return ok: true")
        assert.equal(resWinFail.error, "focus_failed")
        assert.deepEqual(failTabUpdates, [], "R56-P2-04: rejected windows.update MUST NOT call tabs.update")
      }

      // R57-P1-14: Tab discarded DURING ANY asynchronous `browserSiteTarget()` (`crypto.subtle.sign`)
      // call with delayed `onUpdated` (navigation generation unchanged) MUST still fail closed with
      // 0 snapshot attempts, 0 CDP attempts, and 0 `tabs.update` calls across ALL 3 identity modes!
      {
        const origSign = crypto.subtle.sign.bind(crypto.subtle)
        try {
          for (const scenario of ["final_snapshot", "final_cdp", "final_focus"] as const) {
            const triggerCalls = scenario === "final_focus" ? [1, 2, 3, 4] : [1, 2, 3, 4, 5, 6]
            for (const idMode of ["url_and_key", "url_only", "tabId_and_url"] as const) {
              for (const triggerSignCall of triggerCalls) {
                forgetBrowserDocument(31)
                const siteA57 = await browserSiteTarget(31, "https://shop.example/order/31")
                assert.ok(siteA57?.navigation_key)
                let isDiscarded57 = false
                let signCount = 0
                ;(crypto.subtle as any).sign = async (...args: Parameters<typeof origSign>) => {
                  signCount += 1
                  const res = await origSign(...args)
                  if (signCount === triggerSignCall) {
                    isDiscarded57 = true
                  }
                  return res
                }
                const makeTab57 = () => ({
                  id: 31,
                  windowId: 23,
                  url: "https://shop.example/order/31",
                  active: false,
                  incognito: false,
                  discarded: isDiscarded57,
                })
                let snapshotCalls57 = 0
                let cdpEvalCalls57 = 0
                const tabUpdates57: number[] = []
                ;(globalThis as any).chrome.tabs.query = async () => [makeTab57()]
                ;(globalThis as any).chrome.tabs.get = async (id: number) =>
                  id === 31 ? makeTab57() : undefined
                ;(globalThis as any).chrome.tabs.update = async (id: number) => {
                  tabUpdates57.push(id)
                  return { id }
                }
                ;(globalThis as any).chrome.windows = {
                  update: async () => ({}),
                }
                ;(globalThis as any).chrome.scripting = {
                  executeScript: async (opts: any) => {
                    if (opts?.func && String(opts.func).includes("location.href")) {
                      if (scenario === "final_cdp") {
                        throw new Error("isolated script unavailable")
                      }
                      return [{ result: "https://shop.example/order/31" }]
                    }
                    snapshotCalls57 += 1
                    return [{ result: { ok: true, text: "SHOULD NOT READ" } }]
                  },
                }
                ;(globalThis as any).chrome.debugger = {
                  attach: async () => {},
                  detach: async () => {},
                  sendCommand: async (_t: any, method: string) => {
                    if (method === "Runtime.evaluate") cdpEvalCalls57 += 1
                    return { result: { value: { ok: true, text: "SHOULD NOT CDP" } } }
                  },
                  onDetach: { addListener() {} },
                }
                const params57 =
                  idMode === "url_and_key"
                    ? { url: "https://shop.example/order/31", navigationKey: siteA57!.navigation_key }
                    : idMode === "url_only"
                      ? { url: "https://shop.example/order/31" }
                      : { tabId: 31, url: "https://shop.example/order/31" }
                if (scenario === "final_focus") {
                  const focusRes57 = await focusOutcomeUnknownTab(params57)
                  assert.equal(
                    focusRes57.ok,
                    false,
                    `R57-P1-14 (${scenario}/${idMode}/sign#${triggerSignCall}): discard during signing MUST reject`,
                  )
                  assert.equal(focusRes57.error, "target_changed")
                  assert.deepEqual(
                    tabUpdates57,
                    [],
                    `R57-P1-14 (${scenario}/${idMode}/sign#${triggerSignCall}): MUST NOT activate discarded tab`,
                  )
                } else {
                  const bridge57 = new BrowserBridge()
                  const reobsRes57 = await reobserveOutcomeUnknownTab(bridge57, params57)
                  assert.equal(
                    reobsRes57.ok,
                    false,
                    `R57-P1-14 (${scenario}/${idMode}/sign#${triggerSignCall}): discard during signing MUST reject`,
                  )
                  assert.equal(reobsRes57.error, "target_changed")
                  assert.equal(
                    snapshotCalls57,
                    0,
                    `R57-P1-14 (${scenario}/${idMode}/sign#${triggerSignCall}): MUST NOT attempt pageReadSnapshot`,
                  )
                  assert.equal(
                    cdpEvalCalls57,
                    0,
                    `R57-P1-14 (${scenario}/${idMode}/sign#${triggerSignCall}): MUST NOT attempt CDP Runtime.evaluate`,
                  )
                }
              }
            }
          }
        } finally {
          ;(crypto.subtle as any).sign = origSign
        }
      }

      // R58-P1-12 / R59-P2-07: Same-URL document generation replacement (`forgetBrowserDocument(31)`)
      // occurring DURING EVERY post-signing `chrome.tabs.get(31)` (returning a non-discarded tab
      // with identical URL and no `pendingUrl`) MUST fail closed across ALL 3 recovery identity
      // modes AND `focusOutcomeUnknownTab` / `reobserveOutcomeUnknownTab` (snapshot & CDP),
      // with exact URL-probe vs `pageReadSnapshot` separation (`!opts?.args?.length`) and ZERO
      // silently skipped mutation points!
      {
        for (const idMode of ["url_and_key", "url_only", "tabId_and_url"] as const) {
          for (const scenario of ["final_focus", "final_snapshot", "final_cdp"] as const) {
            const tab31Static = {
              id: 31,
              windowId: 24,
              url: "https://shop.example/order/31",
              active: false,
              incognito: false,
              discarded: false,
            }
            // Measure exact baseline `tabs.get` call count for this `(scenario, idMode)` first
            // so every scheduled mutation point is guaranteed reachable (ZERO silent skips!).
            forgetBrowserDocument(31)
            const siteBase59 = await browserSiteTarget(31, "https://shop.example/order/31")
            assert.ok(siteBase59?.navigation_key)
            let baselineGets = 0
            let baselineGetsBeforeRead = 0
            let baselineSnapshots = 0
            let baselineCdp = 0
            ;(globalThis as any).chrome.tabs.query = async () => [tab31Static]
            ;(globalThis as any).chrome.tabs.get = async (id: number) => {
              baselineGets += 1
              return id === 31 ? tab31Static : undefined
            }
            ;(globalThis as any).chrome.tabs.update = async (id: number) => ({ id })
            ;(globalThis as any).chrome.windows = { update: async () => ({}) }
            ;(globalThis as any).chrome.scripting = {
              executeScript: async (opts: any) => {
                // `browser-site-target.ts` URL probe invokes executeScript with NO args,
                // whereas `pageReadSnapshot` passes explicit args (`R59-P2-07`)!
                const isUrlProbe = !Array.isArray(opts?.args) || opts.args.length === 0
                if (isUrlProbe) {
                  if (scenario === "final_cdp") throw new Error("isolated script unavailable")
                  return [{ frameId: 0, documentId: "doc-58", result: "https://shop.example/order/31" }]
                }
                if (baselineSnapshots === 0) baselineGetsBeforeRead = baselineGets
                baselineSnapshots += 1
                return [{ frameId: 0, documentId: "doc-58", result: { content: "ok", url: "https://shop.example/order/31" } }]
              },
            }
            ;(globalThis as any).chrome.debugger = {
              getTargets: async () => [{ tabId: 31, attached: false }],
              attach: async () => {},
              detach: async () => {},
              sendCommand: async (_t: any, method: string) => {
                if (method === "Runtime.evaluate") {
                  if (baselineCdp === 0) baselineGetsBeforeRead = baselineGets
                  baselineCdp += 1
                }
                return { result: { value: { content: "ok", url: "https://shop.example/order/31" } } }
              },
              onDetach: { addListener() {} },
            }
            const baseParams59 =
              idMode === "url_and_key"
                ? { url: "https://shop.example/order/31", navigationKey: siteBase59!.navigation_key }
                : idMode === "url_only"
                  ? { url: "https://shop.example/order/31" }
                  : { tabId: 31, url: "https://shop.example/order/31" }
            if (scenario === "final_focus") {
              const bRes = await focusOutcomeUnknownTab(baseParams59)
              assert.equal(bRes.ok, true, `R59-P2-07 baseline (${scenario}/${idMode}) must succeed`)
            } else {
              const bRes = await reobserveOutcomeUnknownTab(new BrowserBridge(), baseParams59)
              assert.equal(bRes.ok, true, `R59-P2-07 baseline (${scenario}/${idMode}) must succeed`)
              if (scenario === "final_snapshot") assert.equal(baselineSnapshots, 1)
              if (scenario === "final_cdp") assert.equal(baselineCdp, 1)
            }
            const startGetCall = idMode === "tabId_and_url" ? 2 : 1
            assert.ok(
              baselineGets >= startGetCall,
              `R59-P2-07 (${scenario}/${idMode}): baselineGets=${baselineGets} must be >= ${startGetCall}`,
            )

            for (let triggerGetCall = startGetCall; triggerGetCall <= baselineGets; triggerGetCall += 1) {
              forgetBrowserDocument(31)
              const siteA58 = await browserSiteTarget(31, "https://shop.example/order/31")
              assert.ok(siteA58?.navigation_key)
              let getCallCount58 = 0
              let snapshotCalls58 = 0
              let cdpEvalCalls58 = 0
              let triggered = false
              const tabUpdates58: number[] = []
              ;(globalThis as any).chrome.tabs.query = async () => [tab31Static]
              ;(globalThis as any).chrome.tabs.get = async (id: number) => {
                getCallCount58 += 1
                if (getCallCount58 === triggerGetCall) {
                  triggered = true
                  forgetBrowserDocument(31)
                }
                return id === 31 ? tab31Static : undefined
              }
              ;(globalThis as any).chrome.tabs.update = async (id: number) => {
                tabUpdates58.push(id)
                return { id }
              }
              ;(globalThis as any).chrome.windows = { update: async () => ({}) }
              ;(globalThis as any).chrome.scripting = {
                executeScript: async (opts: any) => {
                  const isUrlProbe = !Array.isArray(opts?.args) || opts.args.length === 0
                  if (isUrlProbe) {
                    if (scenario === "final_cdp") throw new Error("isolated script unavailable")
                    return [{ frameId: 0, documentId: "doc-58", result: "https://shop.example/order/31" }]
                  }
                  snapshotCalls58 += 1
                  return [{ frameId: 0, documentId: "doc-58", result: { content: "SHOULD NOT READ", url: "https://shop.example/order/31" } }]
                },
              }
              ;(globalThis as any).chrome.debugger = {
                getTargets: async () => [{ tabId: 31, attached: false }],
                attach: async () => {},
                detach: async () => {},
                sendCommand: async (_t: any, method: string) => {
                  if (method === "Runtime.evaluate") cdpEvalCalls58 += 1
                  return { result: { value: { content: "SHOULD NOT CDP", url: "https://shop.example/order/31" } } }
                },
                onDetach: { addListener() {} },
              }
              const params58 =
                idMode === "url_and_key"
                  ? { url: "https://shop.example/order/31", navigationKey: siteA58!.navigation_key }
                  : idMode === "url_only"
                    ? { url: "https://shop.example/order/31" }
                    : { tabId: 31, url: "https://shop.example/order/31" }
              if (scenario === "final_focus") {
                const res58 = await focusOutcomeUnknownTab(params58)
                assert.equal(triggered, true, `R59-P2-07 (${scenario}/${idMode}/get#${triggerGetCall}): mutation MUST execute`)
                assert.equal(res58.ok, false)
                assert.equal(res58.error, "target_changed")
                assert.deepEqual(tabUpdates58, [])
              } else {
                const bridge58 = new BrowserBridge()
                const res58 = await reobserveOutcomeUnknownTab(bridge58, params58)
                assert.equal(triggered, true, `R59-P2-07 (${scenario}/${idMode}/get#${triggerGetCall}): mutation MUST execute`)
                assert.equal(res58.ok, false)
                assert.equal(res58.error, "target_changed")
                if (triggerGetCall <= baselineGetsBeforeRead) {
                  assert.equal(
                    snapshotCalls58,
                    0,
                    `R59-P2-07 (${scenario}/${idMode}/get#${triggerGetCall}): pre-read mutation MUST block pageReadSnapshot`,
                  )
                  assert.equal(
                    cdpEvalCalls58,
                    0,
                    `R59-P2-07 (${scenario}/${idMode}/get#${triggerGetCall}): pre-read mutation MUST block CDP Runtime.evaluate`,
                  )
                }
              }
            }
          }
        }
      }
    } finally {
      ;(globalThis as any).chrome = prevChrome
    }
  }
})

test("R59-P0-01 / R59-P1-04 / R59-P2-01 / R59-P2-02 / Section 6: worker provenance, marked footer parity, cockpit & edit stability, and real deferred handler", async () => {
  const { readFileSync } = await import("node:fs")
  const ts = await import("typescript")
  const { marked } = await import("marked")
  const {
    adoptDraftStore,
    buildChatWireFrame,
    buildChatSendErrorFrame,
    combineThreadTitleProvenance,
    createDraftStore,
    deriveThreadTitleProvenance,
    reconcileDraftPurges,
    resolveThreadMentionProvenance,
    restoreDraftStore,
    setDraftText,
    UNKNOWN_LEGACY_TAINT_MASK,
  } = await import("../src/sidepanel/utils/draft-provenance")
  const { buildAtThreadChoice } = await import("../src/sidepanel/components/AtThreadPopover")
  const { addTranscriptMessage, mergeHydratedMessages } = await import(
    "../src/sidepanel/store/transcript"
  )
  const { newTempUserMessageId } = await import("../src/utils/temp-message-id")
  const { refersToCurrentPage } = await import("../src/utils/web-request")
  const { withHostnameBudget } = await import("../src/background/active-tab-hostname")
  const { workspaceSenderAllowed } = await import("../src/background/workspace-sender")

  // 1. R59-P0-01: Composite worker `@` mention MUST union worker AND parent provenance
  //    (and apply conservative UnknownLegacy fallback `4` independently to missing masks)
  //    across BOTH keyboard Enter and mouse click, subsequent editing, restore, and resubmission!
  {
    const popoverSrc = readFileSync("src/sidepanel/components/AtThreadPopover.tsx", "utf8")
    assert.ok(
      popoverSrc.includes("onSelect(buildAtThreadChoice(t, threads))"),
      "R59-P0-01: AtThreadPopover MUST invoke buildAtThreadChoice on BOTH Enter and click",
    )
    const enterAndClickMatches = popoverSrc.match(/onSelect\(buildAtThreadChoice\(t, threads\)\)/g) ?? []
    assert.equal(
      enterAndClickMatches.length,
      2,
      "R59-P0-01: BOTH keyboard Enter and mouse click handlers MUST use buildAtThreadChoice",
    )
    const parentThread: any = {
      id: "parent-vis-17",
      alias: "机密视觉会议纪要",
      created_at: "2026-12-20T09:00:00Z",
      updated_at: "2026-12-20T09:10:00Z",
      source_taints: 17, // PrivateLocal (1) | VisualFrames (16)
    }
    const workerThread: any = {
      id: "worker-priv-1",
      alias: "子任务",
      agent_role: "worker",
      parent_thread_id: "parent-vis-17",
      worker_role_label: "研究员",
      created_at: "2026-12-20T09:01:00Z",
      updated_at: "2026-12-20T09:05:00Z",
      source_taints: 1, // Worker only captured PrivateLocal at spawn time!
    }
    const choice = buildAtThreadChoice(workerThread, [parentThread, workerThread])
    assert.equal(choice.title, "子任务 · 研究员 · 属于「机密视觉会议纪要」")
    assert.equal(
      choice.sourceTaints,
      17,
      "R59-P0-01: composite worker title MUST union worker (1) + parent (17) => 17",
    )
    // Missing parent mask MUST independently fail closed to UnknownLegacy (4): 1 | 4 = 5!
    const parentMissingMask: any = { ...parentThread, source_taints: undefined }
    const choiceMissingParent = buildAtThreadChoice(workerThread, [parentMissingMask, workerThread])
    assert.equal(
      choiceMissingParent.sourceTaints,
      1 | UNKNOWN_LEGACY_TAINT_MASK,
      "R59-P0-01: missing parent mask MUST fail closed independently to 1 | 4 = 5",
    )
    // Host-provided `parent_source_taints` fallback when parent row is absent from filtered list
    const workerWithParentField: any = { ...workerThread, parent_source_taints: 17 }
    assert.equal(
      resolveThreadMentionProvenance(workerWithParentField, undefined),
      17,
      "R59-P0-01: worker row's host parent_source_taints MUST propagate even when parent is absent",
    )
    assert.equal(combineThreadTitleProvenance([0, 0]), 0)
    assert.equal(combineThreadTitleProvenance([0, undefined]), UNKNOWN_LEGACY_TAINT_MASK)
    // Full lifecycle: insert worker mention -> edit text until ref chip removed -> failed send restore -> resubmit!
    const prov = deriveThreadTitleProvenance(choice)
    let store = createDraftStore()
    store = setDraftText(store, "other-thread", `@「${choice.title}」 请帮我总结`, {
      privateMaterial: prov.privateMaterial,
      sourceTaints: prov.sourceTaints,
      threadRefs: [{ id: choice.id, title: choice.title, sourceTaints: choice.sourceTaints }],
    })
    // User edits away the `@「...」` chip leaving plain text derived from the parent title
    store = setDraftText(store, "other-thread", "关于机密视觉会议纪要的公开调研", {
      clearThreadRefs: true,
    })
    assert.equal(store.draftTaints.get("other-thread"), 17)
    assert.equal(store.privateDrafts.has("other-thread"), true)
    // Simulate failed send + restore into empty draft -> resubmitted frame MUST carry source_taints: 17!
    const cleared = setDraftText(store, "other-thread", "", { clearPrivate: true })
    const restored = restoreDraftStore(
      cleared,
      "other-thread",
      "关于机密视觉会议纪要的公开调研",
      store.privateDrafts.has("other-thread"),
      store.draftTaints.get("other-thread"),
    )
    const wire = buildChatWireFrame(
      {
        threadId: "other-thread",
        message: restored.drafts.get("other-thread")!,
        private_material: restored.privateDrafts.has("other-thread"),
        source_taints: restored.draftTaints.get("other-thread"),
      },
      newTempUserMessageId("other-thread"),
    ) as Record<string, unknown>
    assert.equal(wire.private_material, true)
    assert.equal(wire.source_taints, 17)
  }

  // 2. R59-P1-04: Extension's actual `marked` renderer produces exact `/x&amp;y` after HTML
  //    entity decoding ONLY for the escaped footer `[https://example.org/x&amp;amp;y](<https://example.org/x&amp;amp;y>)`!
  {
    const decodeHtmlEntitiesOnce = (s: string) =>
      s.replace(/&amp;/g, "&").replace(/&lt;/g, "<").replace(/&gt;/g, ">").replace(/&quot;/g, '"')
    const safeHtml = marked.parse(
      "[1] [https://example.org/x&amp;amp;y](<https://example.org/x&amp;amp;y>)",
      { async: false, gfm: true, breaks: true },
    ) as string
    const safeMatch = /<a href="([^"]+)">([^<]+)<\/a>/.exec(safeHtml)
    assert.ok(safeMatch, `marked must emit anchor for safe footer, got: ${safeHtml}`)
    assert.equal(decodeHtmlEntitiesOnce(safeMatch![1]!), "https://example.org/x&amp;y")
    assert.equal(decodeHtmlEntitiesOnce(safeMatch![2]!), "https://example.org/x&amp;y")
    const unsafeHtml = marked.parse(
      "[1] [https://example.org/x&amp;y](<https://example.org/x&amp;y>)",
      { async: false, gfm: true, breaks: true },
    ) as string
    const unsafeMatch = /<a href="([^"]+)">([^<]+)<\/a>/.exec(unsafeHtml)
    assert.ok(unsafeMatch)
    assert.equal(
      decodeHtmlEntitiesOnce(unsafeMatch![1]!),
      "https://example.org/x&y",
      "R59-P1-04 negative control: unescaped &amp; in Markdown collapses to & in browser HTML",
    )
    // R60-F04: Complete `marked` `encodeURI` renderer parity across `|`, `^`, `[redacted]`, `&amp;`.
    const parityCases: Array<{ md: string; expectedHref: string; expectedLabel: string }> = [
      {
        md: "[https://example.org/a%7Cb](<https://example.org/a%7Cb>)",
        expectedHref: "https://example.org/a%7Cb",
        expectedLabel: "https://example.org/a%7Cb",
      },
      {
        md: "[https://example.org/a%5Eb](<https://example.org/a%5Eb>)",
        expectedHref: "https://example.org/a%5Eb",
        expectedLabel: "https://example.org/a%5Eb",
      },
      {
        md: "[https://example.org/secret/\\[redacted\\]](<https://example.org/secret/%5Bredacted%5D>)",
        expectedHref: "https://example.org/secret/%5Bredacted%5D",
        expectedLabel: "https://example.org/secret/[redacted]",
      },
      {
        md: "[https://example.org/x&amp;amp;y](<https://example.org/x&amp;amp;y>)",
        expectedHref: "https://example.org/x&amp;y",
        expectedLabel: "https://example.org/x&amp;y",
      },
    ]
    for (const tc of parityCases) {
      const rendered = marked.parse(tc.md) as string
      const m = /<a href="([^"]+)">([^<]+)<\/a>/.exec(rendered)
      assert.ok(m, `R60-F04: expected anchor for ${tc.md}, got ${rendered}`)
      assert.equal(decodeHtmlEntitiesOnce(m![1]!), tc.expectedHref, `R60-F04 href parity for ${tc.md}`)
      assert.equal(decodeHtmlEntitiesOnce(m![2]!), tc.expectedLabel, `R60-F04 label parity for ${tc.md}`)
    }
    // Negative control: raw literal pipe in Markdown diverges in `marked` (`%7C` vs `|`).
    const rawPipeHtml = marked.parse("[https://example.org/a|b](<https://example.org/a|b>)") as string
    const rawPipeMatch = /<a href="([^"]+)">([^<]+)<\/a>/.exec(rawPipeHtml)
    assert.ok(rawPipeMatch)
    assert.equal(decodeHtmlEntitiesOnce(rawPipeMatch![1]!), "https://example.org/a%7Cb")
    assert.equal(decodeHtmlEntitiesOnce(rawPipeMatch![2]!), "https://example.org/a|b")
  }

  // 3. R59-P2-01 + R60-F09: Cockpit adopts pre-sync `null`-owner draft on first thread activation,
  //    registers `SET_PENDING_CHAT_SEND` by `clientMessageId`, AND restores BOTH immediate transport
  //    failures AND asynchronous host rejections (`chat.error` / `thread_busy`) via `applyQueuedRestores`
  //    + `SETTLE_COMPOSER_RESTORES` (unless permanently purged in flight)!
  {
    const cockpitSrc = readFileSync("src/cockpit/CockpitApp.tsx", "utf8")
    assert.ok(cockpitSrc.includes("adoptDraftStore(prev, state.activeThreadId!)"))
    assert.ok(cockpitSrc.includes('type: "SET_PENDING_CHAT_SEND"'))
    assert.ok(cockpitSrc.includes('type: "QUEUE_COMPOSER_RESTORE"'))
    assert.ok(cockpitSrc.includes("applyQueuedRestores("))
    assert.ok(cockpitSrc.includes('type: "SETTLE_COMPOSER_RESTORES"'))

    const { agentReducer, initialState } = await import("../src/sidepanel/store/agentStore")
    let store = createDraftStore()
    store = setDraftText(store, null, "启动前先输入的任务指令")
    store = adoptDraftStore(store, "thread-first")
    assert.equal(store.drafts.get(null), undefined)
    assert.equal(store.drafts.get("thread-first"), "启动前先输入的任务指令")

    // Asynchronous host rejection (`chat.error` / `thread_busy` while file is parsing):
    // transport succeeded (`{ok:true}`), pending send stays owned by Cockpit in `agentStore`,
    // then correlated `chat.error` removes the optimistic message and queues `composerRestores`!
    const cid = newTempUserMessageId("thread-first")
    let agentState: any = {
      ...initialState,
      activeThreadId: "thread-first",
    }
    agentState = agentReducer(agentState, {
      type: "ADD_MESSAGE",
      message: {
        id: cid,
        thread_id: "thread-first",
        role: "user",
        content: "启动前先输入的任务指令",
        created_at: new Date().toISOString(),
        private_material: false,
        source_taints: 0,
      },
    })
    agentState = agentReducer(agentState, {
      type: "SET_PENDING_CHAT_SEND",
      send: {
        id: cid,
        threadId: "thread-first",
        text: "启动前先输入的任务指令",
        primary: true,
        privateMaterial: false,
        sourceTaints: 0,
      },
    })
    const cleared = setDraftText(store, "thread-first", "", { clearPrivate: true })
    assert.equal(cleared.drafts.get("thread-first"), undefined)
    agentState = agentReducer(agentState, {
      type: "RECEIVE_THREAD_STREAM",
      threadId: "thread-first",
      event: {
        type: "chat.error",
        message: null,
        standby: null,
        requestId: cid,
        busyReason: "upload",
      },
    })
    assert.equal(
      agentState.messages.some((m: { id: string }) => m.id === cid),
      false,
      "R60-F09: correlated chat.error MUST remove rejected optimistic Cockpit message",
    )
    assert.equal(agentState.composerRestores.length, 1)
    const applied = applyQueuedRestores(cleared, agentState.composerRestores, "thread-first")
    assert.equal(
      applied.store.drafts.get("thread-first"),
      "启动前先输入的任务指令",
      "R60-F09: Cockpit MUST restore host-rejected draft via composerRestores",
    )
    agentState = agentReducer(agentState, {
      type: "SETTLE_COMPOSER_RESTORES",
      appliedIds: applied.appliedIds,
      conflictedIds: applied.conflictedIds,
    })
    assert.equal(agentState.composerRestores.length, 0)

    // Permanent deletion during in-flight send -> purges BOTH `pendingChatSends` AND `composerRestores`!
    const cid2 = newTempUserMessageId("thread-first")
    agentState = agentReducer(agentState, {
      type: "SET_PENDING_CHAT_SEND",
      send: {
        id: cid2,
        threadId: "thread-first",
        text: "待删除线程草稿",
        primary: true,
        privateMaterial: false,
        sourceTaints: 0,
      },
    })
    agentState = agentReducer(agentState, {
      type: "REMOVE_THREAD",
      threadId: "thread-first",
      permanent: true,
    })
    // Late `chat.error` OR late `QUEUE_COMPOSER_RESTORE` (`requirePending: true`) MUST NOT resurrect!
    agentState = agentReducer(agentState, {
      type: "RECEIVE_THREAD_STREAM",
      threadId: "thread-first",
      event: {
        type: "chat.error",
        message: null,
        standby: null,
        requestId: cid2,
      },
    })
    agentState = agentReducer(agentState, {
      type: "QUEUE_COMPOSER_RESTORE",
      requirePending: true,
      restore: { id: cid2, threadId: "thread-first", text: "待删除线程草稿" },
    })
    assert.equal(
      agentState.composerRestores.length,
      0,
      "R60-F09: permanent purge during in-flight Cockpit send MUST block late draft resurrection",
    )
  }

  // 4. R59-P2-02: `ChatView.tsx` uses stable `msg.client_message_id || msg.id` React key AND
  //    BOTH `addTranscriptMessage` (durable receipt) AND `mergeHydratedMessages` (history
  //    hydration) preserve `client_message_id` when replacing a temporary ID!
  {
    const chatSrc = readFileSync("src/sidepanel/components/ChatView.tsx", "utf8")
    assert.ok(
      chatSrc.includes("key={msg.client_message_id || msg.id}"),
      "R59-P2-02: MessageRow MUST be keyed by `msg.client_message_id || msg.id`",
    )
    const tempId = newTempUserMessageId("thread-edit")
    const optimistic: any[] = [
      {
        id: tempId,
        thread_id: "thread-edit",
        role: "user",
        content: "原始消息",
        created_at: "2026-12-20T09:00:00Z",
      },
    ]
    const keyBefore = optimistic[0]!.client_message_id || optimistic[0]!.id
    const receiptMsg: any = {
      id: "msg-durable-42",
      client_message_id: tempId,
      thread_id: "thread-edit",
      role: "user",
      content: "原始消息",
      created_at: "2026-12-20T09:00:01Z",
    }
    const afterReceipt = addTranscriptMessage(optimistic, receiptMsg)
    assert.equal(afterReceipt.length, 1)
    assert.equal(afterReceipt[0]!.id, "msg-durable-42")
    assert.equal(
      afterReceipt[0]!.client_message_id || afterReceipt[0]!.id,
      keyBefore,
      "R59-P2-02: React key MUST remain invariant when durable receipt replaces temporary ID",
    )
    const afterHydrate = mergeHydratedMessages(optimistic, [receiptMsg])
    assert.equal(afterHydrate.length, 1)
    assert.equal(afterHydrate[0]!.id, "msg-durable-42")
    assert.equal(
      afterHydrate[0]!.client_message_id || afterHydrate[0]!.id,
      keyBefore,
      "R59-P2-02: React key MUST remain invariant when history hydration replaces temporary ID",
    )
    const legacyDurableId = `thread-edit_${Date.now() + 1000}_durable`
    const afterLegacyHydrate = mergeHydratedMessages(optimistic, [
      {
        id: legacyDurableId,
        thread_id: "thread-edit",
        role: "user",
        content: "原始消息",
        created_at: "2026-12-20T09:00:02Z",
      },
    ])
    assert.equal(afterLegacyHydrate.length, 1)
    assert.equal(afterLegacyHydrate[0]!.id, legacyDurableId)
    assert.equal(
      afterLegacyHydrate[0]!.client_message_id || afterLegacyHydrate[0]!.id,
      keyBefore,
      "R59-P2-02: React key MUST remain invariant even on disk history lacking client_message_id",
    )
  }

  // 5. Section 6 regression quality: Execute the ACTUAL `handleRuntimeMessage` (`chat.send`) AND
  //    `handleCompanionMessage` (`thread.deleted`) from `src/background/index.ts` under 350 unrelated
  //    thread deletions while `pinCurrentPage` is suspended -> ZERO `chat.create` wire frames!
  {
    const file = "src/background/index.ts"
    const raw = readFileSync(file, "utf8")
    const source = ts.createSourceFile(file, raw, ts.ScriptTarget.Latest, true)
    const rtFn = source.statements.find(
      (n) => ts.isFunctionDeclaration(n) && n.name?.text === "handleRuntimeMessage",
    )
    const wsFn = source.statements.find(
      (n) => ts.isFunctionDeclaration(n) && n.name?.text === "handleCompanionMessage",
    )
    const regFn = source.statements.find(
      (n) => ts.isFunctionDeclaration(n) && n.name?.text === "registerDeferredThreadOp",
    )
    const abortFn = source.statements.find(
      (n) => ts.isFunctionDeclaration(n) && n.name?.text === "abortDeferredThreadOps",
    )
    if (!rtFn || !wsFn || !regFn || !abortFn) {
      throw new Error("missing production background deferred/ws handlers")
    }
    const js = ts.transpileModule(
      `const activeDeferredOpsByThread = new Map();\n` +
        `${regFn.getText(source)}\n${abortFn.getText(source)}\n` +
        `${rtFn.getText(source)}\n${wsFn.getText(source)}\n` +
        `return { handleRuntimeMessage, handleCompanionMessage, activeDeferredOpsByThread };`,
      { compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.CommonJS } },
    ).outputText
    const sentFrames: any[] = []
    let resolvePin!: (v: string | undefined) => void
    const pinPromise = new Promise<string | undefined>((r) => {
      resolvePin = r
    })
    const extId = "ext-r60-deferred"
    const sender = { id: extId, url: `chrome-extension://${extId}/sidepanel.html`, frameId: 0 }
    const noopRelay = { receive: () => false }
    const env = new Function(
      "wsClient",
      "chrome",
      "workspaceSenderAllowed",
      "taskWindows",
      "browserBridge",
      "buildChatWireFrame",
      "buildChatSendErrorFrame",
      "newTempUserMessageId",
      "refersToCurrentPage",
      "withHostnameBudget",
      "pinCurrentPage",
      "isSecondaryChatError",
      "cockpitFocusEventFromMessage",
      "decideCockpitFocus",
      "confirmationNotice",
      "shouldReportForwardFailureToCompanion",
      "forwardFailureConsoleLevel",
      "knowledgeGraphErrorById",
      "knowledgeGraphErrorPayload",
      "unattendedArmedFromStatus",
      "terminalRelay",
      "sidepanelForwardFailedWarned",
      "contextMatches",
      "miniRelay",
      "recordingReader",
      "meetingVisualRelay",
      "cockpitNativeRelay",
      js,
    )(
      {
        isNativeDesktop: () => true,
        supportsChatContext: () => true,
        supportsTaskWindows: () => true,
        getState: () => "connected",
        desktopBrowserConnectionCurrent: () => () => true,
        send: (frame: any) => {
          sentFrames.push(frame)
          return true
        },
      },
      { runtime: { id: extId, sendMessage: () => Promise.resolve() } },
      workspaceSenderAllowed,
      { finish: () => {}, state: () => "idle" },
      { invalidateInteractiveSnapshotThread: () => {} },
      buildChatWireFrame,
      buildChatSendErrorFrame,
      newTempUserMessageId,
      refersToCurrentPage,
      withHostnameBudget,
      () => pinPromise,
      () => false,
      () => null,
      () => "none",
      (m: any) => m,
      () => false,
      () => ({ level: "debug", nextWarned: true }),
      () => null,
      () => null,
      () => null,
      null,
      false,
      noopRelay,
      noopRelay,
      noopRelay,
      noopRelay,
      noopRelay,
    )
    let sendReply: any = null
    env.handleRuntimeMessage(
      {
        type: "chat.send",
        threadId: "thread-target-60",
        message: "帮我看看当前页面内容",
      },
      (r: any) => {
        sendReply = r
      },
      sender,
    )
    assert.equal(env.activeDeferredOpsByThread.get("thread-target-60")?.size, 1)
    // Delete the target thread via ACTUAL `handleCompanionMessage`
    await env.handleCompanionMessage({ type: "thread.deleted", thread_id: "thread-target-60" })
    // Flood 350 unrelated thread deletions through ACTUAL `handleCompanionMessage`
    for (let i = 0; i < 350; i += 1) {
      await env.handleCompanionMessage({ type: "thread.deleted", thread_id: `thread-unrelated-${i}` })
    }
    // Now resolve `pinCurrentPage` -> MUST abort cleanly with ZERO `chat.create` frames!
    resolvePin("pin-site-60")
    await new Promise((r) => setTimeout(r, 20))
    assert.equal(
      sentFrames.filter((f) => f?.type === "chat.create").length,
      0,
      "Section 6 / R58-P1-09: real deferred chat.send handler MUST emit 0 chat.create frames after target + 350 unrelated thread.deleted events",
    )
    assert.equal(sendReply?.ok, false)
    assert.equal(sendReply?.aborted, true)
    assert.equal(
      env.activeDeferredOpsByThread.size,
      0,
      "Section 6 / R58-P1-09: settled deferred registry MUST release all entries",
    )
  }

  // 7. R62-P2-01 & R62-P2-02: Cockpit conflicted draft recovery (preserving draft B
  //    until explicit restore/dismiss via `cockpit-restore-conflict` + `forceRestoreDraftStore`
  //    + `ACK_COMPOSER_RESTORES`) AND indeterminate delivery visible reconciliation banner
  //    (`cockpit-delivery-unknown` + `thread.select` reconciliation without auto-resend)!
  {
    const cockpitSrc = readFileSync("src/cockpit/CockpitApp.tsx", "utf8")
    assert.ok(
      cockpitSrc.includes('data-testid="cockpit-restore-conflict"') &&
        cockpitSrc.includes("forceRestoreDraftStore(") &&
        cockpitSrc.includes('type: "ACK_COMPOSER_RESTORES"'),
      "R62-P2-01: Cockpit MUST expose explicit conflicted draft restore & dismiss controls",
    )
    assert.ok(
      cockpitSrc.includes('data-testid="cockpit-delivery-unknown"') &&
        cockpitSrc.includes('type: "thread.select"') &&
        cockpitSrc.includes("id: correlatedId") &&
        cockpitSrc.includes("entry.disconnected === true") &&
        cockpitSrc.includes("reconcileThreadHistory("),
      "R62-P2-02 / R63-P2-01: Cockpit MUST display indeterminate/disconnected delivery state and reconcile via correlated thread.select id without resending",
    )

    const { agentReducer, initialState } = await import("../src/sidepanel/store/agentStore")
    const { forceRestoreDraftStore } = await import("../src/sidepanel/utils/draft-provenance")
    const { historySelectThreadId, threadHistoryRequest, threadHistoryRequestId } = await import(
      "../src/utils/thread-history"
    )

    // 7a. R62-P2-01 exact reproduction:
    //     1. Send draft A from Cockpit.
    //     2. Type draft B before host responds.
    //     3. Receive correlated rejection for A.
    //     4. Clear draft B -> A remains queued as conflicted (`conflicted=true`), never silently overwrites;
    //        explicit restore applies A and ACKs; dismiss preserves B and ACKs!
    const cidA = newTempUserMessageId("thread-cockpit-r62")
    let st: any = { ...initialState, activeThreadId: "thread-cockpit-r62" }
    st = agentReducer(st, {
      type: "SET_PENDING_CHAT_SEND",
      send: {
        id: cidA,
        threadId: "thread-cockpit-r62",
        text: "草稿 A（发送失败）",
        primary: true,
        privateMaterial: false,
        sourceTaints: 0,
      },
    })
    let cockpitDrafts = createDraftStore()
    cockpitDrafts = setDraftText(cockpitDrafts, "thread-cockpit-r62", "草稿 B（用户新输入）")
    st = agentReducer(st, {
      type: "RECEIVE_THREAD_STREAM",
      threadId: "thread-cockpit-r62",
      event: {
        type: "chat.error",
        message: null,
        standby: null,
        requestId: cidA,
      },
    })
    const conflictedPass = applyQueuedRestores(cockpitDrafts, st.composerRestores, "thread-cockpit-r62")
    assert.deepEqual(conflictedPass.appliedIds, [])
    assert.deepEqual(conflictedPass.conflictedIds, [cidA])
    assert.equal(cockpitDrafts.drafts.get("thread-cockpit-r62"), "草稿 B（用户新输入）")
    st = agentReducer(st, {
      type: "SETTLE_COMPOSER_RESTORES",
      appliedIds: conflictedPass.appliedIds,
      conflictedIds: conflictedPass.conflictedIds,
    })
    assert.equal(st.composerRestores.length, 1)
    assert.equal(st.composerRestores[0].conflicted, true)

    // Even after user clears draft B, conflicted A stays queued for explicit choice:
    const clearedB = setDraftText(cockpitDrafts, "thread-cockpit-r62", "")
    const afterClearB = applyQueuedRestores(clearedB, st.composerRestores, "thread-cockpit-r62")
    assert.deepEqual(afterClearB.appliedIds, [])
    assert.equal(afterClearB.store.drafts.get("thread-cockpit-r62"), undefined)
    const pendingRestore = st.composerRestores.find(
      (item: any) => (item.threadId || st.activeThreadId) === st.activeThreadId && item.text,
    )
    assert.ok(pendingRestore, "R62-P2-01: conflicted restore MUST remain accessible in Cockpit banner")

    // Branch 1: Explicit "恢复失败草稿" restores A & retires entry via ACK_COMPOSER_RESTORES
    const restoredA = forceRestoreDraftStore(
      cockpitDrafts,
      "thread-cockpit-r62",
      pendingRestore.text,
      pendingRestore.privateMaterial === true,
      pendingRestore.sourceTaints,
      pendingRestore.threadRefs,
    )
    assert.equal(restoredA.drafts.get("thread-cockpit-r62"), "草稿 A（发送失败）")
    const stRestored = agentReducer(st, { type: "ACK_COMPOSER_RESTORES", ids: [pendingRestore.id] })
    assert.equal(stRestored.composerRestores.length, 0)

    // Branch 2: Explicit "忽略" preserves draft B & retires entry via ACK_COMPOSER_RESTORES
    const stDismissed = agentReducer(st, { type: "ACK_COMPOSER_RESTORES", ids: [pendingRestore.id] })
    assert.equal(stDismissed.composerRestores.length, 0)
    assert.equal(cockpitDrafts.drafts.get("thread-cockpit-r62"), "草稿 B（用户新输入）")

    // 7b. R62-P2-02 & R63-P2-01: Select thread normally (establishing `historyRequestId = "thread-select:t:1"`),
    //     verify Cockpit sends correlated `id` via `threadHistoryRequest(t, correlatedId)` (NOT bare
    //     `"thread-select:t"`), and verify BOTH `indeterminate` AND `disconnected` pending sends
    //     pass the production `agentStore.tsx:1708` `requestId` guard and settle without resending!
    const cidIndet = newTempUserMessageId("thread-cockpit-r62")
    let stInd: any = agentReducer(initialState, {
      type: "SET_ACTIVE_THREAD",
      threadId: "thread-cockpit-r62",
    })
    assert.equal(
      stInd.historyRequestId,
      "thread-select:thread-cockpit-r62:1",
      "R63-P2-01: normal thread selection MUST establish versioned historyRequestId",
    )
    stInd = agentReducer(stInd, {
      type: "ADD_MESSAGE",
      message: {
        id: cidIndet,
        thread_id: "thread-cockpit-r62",
        role: "user",
        content: "待核对的 Cockpit 消息",
        created_at: "2026-12-21T09:00:00Z",
        private_material: false,
        source_taints: 0,
      },
    })
    stInd = agentReducer(stInd, {
      type: "SET_PENDING_CHAT_SEND",
      send: {
        id: cidIndet,
        threadId: "thread-cockpit-r62",
        text: "待核对的 Cockpit 消息",
        primary: true,
        privateMaterial: false,
        sourceTaints: 0,
      },
    })
    stInd = agentReducer(stInd, {
      type: "MARK_PENDING_CHAT_SEND_INDETERMINATE",
      id: cidIndet,
    })
    const activeUnconfirmed = Object.values(stInd.pendingChatSends ?? {}).filter(
      (e: any) =>
        (e.indeterminate === true || e.disconnected === true) && e.threadId === stInd.activeThreadId,
    )
    assert.equal(
      activeUnconfirmed.length,
      1,
      "R62-P2-02: indeterminate Cockpit send MUST drive visible cockpit-delivery-unknown state",
    )
    const correlatedId =
      stInd.historyRequestId && historySelectThreadId(stInd.historyRequestId) === "thread-cockpit-r62"
        ? stInd.historyRequestId
        : threadHistoryRequestId("thread-cockpit-r62")
    const wireSelectReq = threadHistoryRequest("thread-cockpit-r62", correlatedId)
    assert.equal(
      wireSelectReq.id,
      "thread-select:thread-cockpit-r62:1",
      "R63-P2-01: Cockpit reconciliation MUST preserve versioned historyRequestId across threadHistoryRequest",
    )
    // Negative check: an uncorrelated bare `"thread-select:thread-cockpit-r62"` reply would be rejected:
    const stUncorrelated = agentReducer(stInd, {
      type: "SET_MESSAGES",
      threadId: "thread-cockpit-r62",
      requestId: "thread-select:thread-cockpit-r62",
      messages: [],
      runStatus: "idle",
    })
    assert.equal(Object.keys(stUncorrelated.pendingChatSends ?? {}).length, 1)

    // Case 1: Correlated authoritative history confirms message did NOT land (idle) -> removes bubble & queues restore!
    const stReconciledMissing = agentReducer(stInd, {
      type: "SET_MESSAGES",
      threadId: "thread-cockpit-r62",
      requestId: wireSelectReq.id,
      messages: [],
      runStatus: "idle",
    })
    assert.equal(Object.keys(stReconciledMissing.pendingChatSends ?? {}).length, 0)
    assert.equal(stReconciledMissing.composerRestores.length, 1)
    assert.equal(stReconciledMissing.composerRestores[0].text, "待核对的 Cockpit 消息")

    // Case 2: Correlated authoritative history confirms message DID land -> clears indeterminate without restoring or resending!
    const stReconciledLanded = agentReducer(stInd, {
      type: "SET_MESSAGES",
      threadId: "thread-cockpit-r62",
      requestId: wireSelectReq.id,
      messages: [
        {
          id: "durable-99",
          client_message_id: cidIndet,
          thread_id: "thread-cockpit-r62",
          role: "user",
          content: "待核对的 Cockpit 消息",
          created_at: "2026-12-21T09:00:01Z",
        },
      ],
      runStatus: "idle",
    })
    assert.equal(Object.keys(stReconciledLanded.pendingChatSends ?? {}).length, 0)
    assert.equal(stReconciledLanded.composerRestores.length, 0)

    // Case 3: Transport callback succeeded (`ok: true`), then WS disconnected (`disconnected: true`) before durable ack:
    // Cockpit filter MUST surface it AND correlated idle history on reconnect MUST reconcile it!
    const cidDisc = newTempUserMessageId("thread-cockpit-r62")
    let stDisc: any = agentReducer(initialState, {
      type: "SET_ACTIVE_THREAD",
      threadId: "thread-cockpit-r62",
    })
    stDisc = agentReducer(stDisc, {
      type: "SET_PENDING_CHAT_SEND",
      send: {
        id: cidDisc,
        threadId: "thread-cockpit-r62",
        text: "断线待核对消息",
        primary: true,
        privateMaterial: false,
        sourceTaints: 0,
      },
    })
    stDisc = agentReducer(stDisc, { type: "SET_CONNECTION", state: "disconnected" })
    const discUnconfirmed = Object.values(stDisc.pendingChatSends ?? {}).filter(
      (e: any) =>
        (e.indeterminate === true || e.disconnected === true) && e.threadId === stDisc.activeThreadId,
    )
    assert.equal(
      discUnconfirmed.length,
      1,
      "R63-P2-01: disconnected Cockpit pending send MUST ALSO surface & reconcile on reconnect",
    )
    const discReq = threadHistoryRequest("thread-cockpit-r62", stDisc.historyRequestId)
    const stDiscReconciled = agentReducer(stDisc, {
      type: "SET_MESSAGES",
      threadId: "thread-cockpit-r62",
      requestId: discReq.id,
      messages: [],
      runStatus: "idle",
    })
    assert.equal(Object.keys(stDiscReconciled.pendingChatSends ?? {}).length, 0)
    assert.equal(stDiscReconciled.composerRestores.length, 1)
    assert.equal(stDiscReconciled.composerRestores[0].text, "断线待核对消息")
  }
})
