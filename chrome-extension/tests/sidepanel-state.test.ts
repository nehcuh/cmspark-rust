import { threadHistoryRequest, threadHistoryFailure } from "../src/utils/thread-history"
import test from "node:test"
import assert from "node:assert/strict"
import { agentReducer, initialState, isTempUserMessageId, mergeHydratedMessages, type AgentState } from "../src/sidepanel/store/agentStore"
import { newTempUserMessageId } from "../src/utils/temp-message-id"
import { normalizeConfig, parseChatUserAttachments, requestInitialSidePanelData, sanitizeHydratedMessages } from "../src/sidepanel/hooks/useWebSocket"
import { truncationHonestyChip } from "../src/sidepanel/chat-shell-copy"
import { readFileSync } from "node:fs"
import { join } from "node:path"
import type { SkillMeta } from "../src/sidepanel/types"

function stateWithThreads(): AgentState {
  return {
    ...initialState,
    activeThreadId: "thread-a",
    threads: [
      {
        id: "thread-a",
        alias: "A",
        created_at: "2026-05-26T00:00:00.000Z",
        updated_at: "2026-05-26T00:00:00.000Z",
        config_override: initialState.config,
        tool_whitelist: null,
        pinned_tabs: [101],
        active_skill_ids: ["browse"],
        skill_selection_mode: "manual",
        knowledge_selection_mode: "manual",
      },
      {
        id: "thread-b",
        alias: "B",
        created_at: "2026-05-26T00:00:00.000Z",
        updated_at: "2026-05-26T00:00:00.000Z",
        config_override: initialState.config,
        tool_whitelist: null,
        pinned_tabs: [202, 303],
        active_skill_ids: ["browse"],
        skill_selection_mode: "all",
        knowledge_selection_mode: "all",
      },
    ],
    pinnedTabIds: [101],
    skillSelectionMode: "manual",
    knowledgeSelectionMode: "manual",
  }
}

test("SET_ACTIVE_THREAD same id keeps in-flight messages and busy", () => {
  const base = stateWithThreads()
  const withMsg = {
    ...base,
    isProcessing: true,
    messages: [
      {
        id: "thread-a_user_1730000000000_abc",
        thread_id: "thread-a",
        role: "user" as const,
        content: "in flight",
        created_at: "2026-08-19T00:00:00.000Z",
      },
    ],
  }
  const next = agentReducer(withMsg, { type: "SET_ACTIVE_THREAD", threadId: "thread-a" })
  assert.equal(next, withMsg)
  assert.equal(next.messages.length, 1)
  assert.equal(next.isProcessing, true)
})

test("SET_ACTIVE_THREAD restores pinned tabs, skillSelectionMode, and knowledgeSelectionMode from thread metadata", () => {
  const next = agentReducer(stateWithThreads(), { type: "SET_ACTIVE_THREAD", threadId: "thread-b" })

  assert.equal(next.activeThreadId, "thread-b")
  assert.deepEqual(next.pinnedTabIds, [202, 303])
  // T-switch-3: empty is ok only as hydrating miss, not settled EmptyState
  assert.deepEqual(next.messages, [])
  assert.equal(next.hydrating, true)
  assert.equal(next.processingStatus, "加载中")
  assert.equal(next.skillSelectionMode, "all")
  assert.equal(next.knowledgeSelectionMode, "all")
})

// #273 NIT: knowledge_smart_match 归一化 = `thread.knowledge_smart_match !== false`，
// 字段省略归一为 true，绝不继承上一线程的 UI 状态（开关漂移窗口）
test("knowledgeSmartMatch: thread B omits the field → normalized to true, no state leak", () => {
  const base = stateWithThreads()
  // 当前线程 A 显式关闭过开关
  const offState: AgentState = { ...base, knowledgeSmartMatch: false }

  // SET_ACTIVE_THREAD：B 省略字段 → true
  const viaSwitch = agentReducer(offState, { type: "SET_ACTIVE_THREAD", threadId: "thread-b" })
  assert.equal(viaSwitch.knowledgeSmartMatch, true, "omitted field must normalize to true")

  // SET_ACTIVE_THREAD：显式 false 必须被尊重
  const withExplicitOff: AgentState = {
    ...offState,
    threads: base.threads.map(t =>
      t.id === "thread-b" ? { ...t, knowledge_smart_match: false } : t),
  }
  const explicitOff = agentReducer(withExplicitOff, { type: "SET_ACTIVE_THREAD", threadId: "thread-b" })
  assert.equal(explicitOff.knowledgeSmartMatch, false, "explicit false must survive")

  // SET_THREADS（thread.list merge）：同样不继承旧 UI 状态
  const viaList = agentReducer(offState, {
    type: "SET_THREADS",
    threads: base.threads,
  })
  assert.equal(viaList.activeThreadId, "thread-a")
  assert.equal(viaList.knowledgeSmartMatch, true, "thread-a omits the field → true, not inherited false")
})

// #273 gate6 NF-1: UPSERT_THREAD 是同线程 patch 合并语义——活跃线程的回显省略字段时
// 保持当前 UI 状态（乐观更新窗口内不得把开关闪回 true），显式值照常生效
test("knowledgeSmartMatch: UPSERT_THREAD on active thread preserves UI state when field omitted", () => {
  const base = stateWithThreads()
  // 用户刚把开关关掉（乐观 false）， companion 回显尚未落地
  const offState: AgentState = { ...base, knowledgeSmartMatch: false }

  const omitted = agentReducer(offState, {
    type: "UPSERT_THREAD",
    thread: { ...base.threads[0] }, // thread-a（active），省略 knowledge_smart_match
  })
  assert.equal(omitted.knowledgeSmartMatch, false, "omitted field in same-thread upsert must preserve UI state")

  const explicitOn = agentReducer(offState, {
    type: "UPSERT_THREAD",
    thread: { ...base.threads[0], knowledge_smart_match: true },
  })
  assert.equal(explicitOn.knowledgeSmartMatch, true, "explicit value must apply")

  // 非活跃线程的 upsert 不动 UI
  const otherThread = agentReducer(offState, {
    type: "UPSERT_THREAD",
    thread: { ...base.threads[1], knowledge_smart_match: true },
  })
  assert.equal(otherThread.knowledgeSmartMatch, false, "non-active upsert must not touch UI state")
})

const msgA = {
  id: "a1",
  thread_id: "thread-a",
  role: "user" as const,
  content: "hello A",
  created_at: "2026-08-31T00:00:00.000Z",
}
const msgB = {
  id: "b1",
  thread_id: "thread-b",
  role: "user" as const,
  content: "hello B",
  created_at: "2026-08-31T01:00:00.000Z",
}

test("T-switch-1: A→B→A delayed hydrate still shows cached A", () => {
  let s: AgentState = { ...stateWithThreads(), messages: [msgA] }
  s = agentReducer(s, { type: "SET_ACTIVE_THREAD", threadId: "thread-b" })
  assert.equal(s.hydrating, true)
  assert.deepEqual(s.messages, [])
  s = agentReducer(s, { type: "SET_MESSAGES", messages: [msgB] })
  assert.equal(s.hydrating, false)
  assert.equal(s.messages[0]?.content, "hello B")
  s = agentReducer(s, { type: "SET_ACTIVE_THREAD", threadId: "thread-a" })
  assert.equal(s.hydrating, false)
  assert.equal(s.messages[0]?.content, "hello A")
  assert.ok(!s.messages.some((m) => m.content === "hello B"))
  // delayed hydrate of A must not wipe the cached transcript
  s = agentReducer(s, { type: "SET_MESSAGES", messages: [msgA] })
  assert.equal(s.messages[0]?.content, "hello A")
  assert.equal(s.hydrating, false)
})

test("T-switch-2: cache miss → hydrating sentinel, not previous thread rows", () => {
  const s0: AgentState = { ...stateWithThreads(), messages: [msgA] }
  const next = agentReducer(s0, { type: "SET_ACTIVE_THREAD", threadId: "thread-b" })
  assert.equal(next.activeThreadId, "thread-b")
  assert.deepEqual(next.messages, [])
  assert.equal(next.hydrating, true)
  assert.equal(next.processingStatus, "加载中")
  assert.ok(!next.messages.some((m) => m.thread_id === "thread-a" || m.content === "hello A"))
})

test("T-switch LRU: A→B→C evicts A; return to A is a hydrating miss", () => {
  let s: AgentState = { ...stateWithThreads(), messages: [msgA] }
  s = agentReducer(s, { type: "SET_ACTIVE_THREAD", threadId: "thread-b" })
  s = agentReducer(s, { type: "SET_MESSAGES", messages: [msgB] })
  s = agentReducer(s, { type: "SET_ACTIVE_THREAD", threadId: "thread-c" })
  assert.equal(s.hydrating, true)
  assert.equal(s.messagesCacheOrder.includes("thread-a"), false)
  s = agentReducer(s, { type: "SET_ACTIVE_THREAD", threadId: "thread-a" })
  assert.equal(s.hydrating, true)
  assert.deepEqual(s.messages, [])
  assert.equal(s.processingStatus, "加载中")
})

test("SET_ACTIVE_THREAD defaults skillSelectionMode to auto when thread has no mode", () => {
  const s = stateWithThreads()
  const threadWithoutMode = { ...s.threads[1], skill_selection_mode: undefined, knowledge_selection_mode: undefined }
  const state = { ...s, threads: [s.threads[0], threadWithoutMode] }
  const next = agentReducer(state, { type: "SET_ACTIVE_THREAD", threadId: "thread-b" })

  assert.equal(next.skillSelectionMode, "auto")
  assert.equal(next.knowledgeSelectionMode, "auto")
})

test("SET_PINNED_TABS updates active thread metadata", () => {
  const next = agentReducer(stateWithThreads(), { type: "SET_PINNED_TABS", tabIds: [404] })

  assert.deepEqual(next.pinnedTabIds, [404])
  assert.deepEqual(next.threads.find(t => t.id === "thread-a")?.pinned_tabs, [404])
  assert.deepEqual(next.threads.find(t => t.id === "thread-b")?.pinned_tabs, [202, 303])
})

test("SET_SKILLS coerces non-array to empty list (skill.list missing skills)", () => {
  const poisoned = agentReducer(initialState, { type: "SET_SKILLS", skills: undefined as any })
  assert.deepEqual(poisoned.skills, [])
  const ok = agentReducer(initialState, {
    type: "SET_SKILLS",
    skills: [{ name: "browse", description: "d", type: "prompt_template", builtin: true }],
  })
  assert.equal(ok.skills.length, 1)
  assert.equal(ok.skills[0].name, "browse")
})

test("normalizeConfig flattens companion config and keeps masked API keys out of UI state", () => {
  assert.deepEqual(normalizeConfig({
    llm: {
      base_url: "https://example.test/v1",
      api_key: "***",
      model_name: "model-x",
      temperature: 0.2,
      context_window: 4096,
    },
    trusted_domains: ["example.com", "*.company.com"],
  }), {
    base_url: "https://example.test/v1",
    // The explicit empty value clears the last desktop's policy after a reconnect.
    native_approval_policy: undefined,
    api_key: "",
    // Masked key still signals "is set" so the UI can show "已配置 ✓"
    // without ever exposing the real key.
    api_key_set: true,
    model_name: "model-x",
    reasoning_effort: "medium",
    temperature: 0.2,
    context_window: 4096,
    protocol: "openai",
    client_header_profile: "none",
    trusted_domains: ["example.com", "*.company.com"],
    vision_enabled: false,
    // #502 B: archive tier is emitted explicitly (absent → false) so the
    // Settings toggle starts off instead of undefined-flipping to on.
    persist_full_tool_history: false,
  })
})

test("normalizeConfig maps anthropic protocol and coding-plan profile", () => {
  const n = normalizeConfig({
    llm: {
      base_url: "https://gateway.example/v1",
      api_key: "",
      model_name: "claude-sonnet-4-6",
      temperature: 0.5,
      context_window: 200000,
      protocol: "anthropic",
      client_header_profile: "claude_code_compat",
    },
  })
  assert.equal(n.protocol, "anthropic")
  assert.equal(n.client_header_profile, "claude_code_compat")
  assert.equal(n.base_url, "https://gateway.example/v1")
})

test("normalizeConfig carries an explicit or automatic chat output budget", () => {
  assert.equal(normalizeConfig({ llm: { max_tokens: 64000 } }).max_tokens, 64000)
  assert.equal(normalizeConfig({ llm: { max_tokens: 0 } }).max_tokens, 0)
  assert.equal(normalizeConfig({ llm: { max_tokens: "64000" } }).max_tokens, undefined)
  assert.equal(normalizeConfig({ llm: { max_tokens: 0.5 } }).max_tokens, undefined)
  assert.equal(normalizeConfig({ llm: { max_tokens: 500000 } }).max_tokens, 393216)
  assert.equal(normalizeConfig({ llm: { max_tokens: 1000.5 } }).max_tokens, 1000)
})

test("normalizeConfig flattens thread_digest (Wave B)", () => {
  const n = normalizeConfig({
    llm: { base_url: "x", model_name: "m", temperature: 0, context_window: 1, api_key: "" },
    thread_digest: { enabled: true, on_idle_hours: 48, max_per_day: 10 },
  })
  assert.equal(n.thread_digest_enabled, true)
  assert.equal(n.thread_digest_on_idle_hours, 48)
  assert.equal(n.thread_digest_max_per_day, 10)
})

test("normalizeConfig carries persist_full_tool_history, defaulting off (#502 B)", () => {
  const base = { llm: { base_url: "x", model_name: "m", temperature: 0, context_window: 1, api_key: "" } }
  // Absent (older companion) → explicit false, so the toggle renders off rather
  // than undefined-flipping to "on" on the first click.
  assert.equal(normalizeConfig(base).persist_full_tool_history, false)
  assert.equal(normalizeConfig({ ...base, persist_full_tool_history: true }).persist_full_tool_history, true)
  assert.equal(normalizeConfig({ ...base, persist_full_tool_history: false }).persist_full_tool_history, false)
  // Non-boolean payloads never arm the switch.
  assert.equal(normalizeConfig({ ...base, persist_full_tool_history: "yes" }).persist_full_tool_history, false)
})

test("Settings copy for the archive switch must not promise restoring old bodies (#502 B)", () => {
  // The switch only affects rows written AFTER it is turned on. Already-compacted
  // bodies are gone from disk, so copy that implies recovery would be a lie.
  const src = readFileSync(
    join(process.cwd(), "src/sidepanel/components/SettingsSlideout.tsx"),
    "utf8",
  )
  const idx = src.indexOf("保存完整操作史")
  assert.ok(idx > 0, "the archive switch is missing from Settings")
  const block = src.slice(idx, idx + 2200)
  assert.match(block, /默认关/)
  assert.match(block, /不会因打开而(恢复|回填)/, "copy must state that omitted bodies are not restored")
  assert.match(block, /脱敏/, "copy must state that secrets stay redacted when on")
  assert.match(block, /EDIT_SETTINGS_DRAFT/, "toggle must remain a draft until 保存")
  const helper = src.slice(src.indexOf("const submitImmediate"), src.indexOf("const handleAutoApproveDangerousChange"))
  assert.match(helper, /submitImmediateConfigSave\(/, "immediate settings delegate to authoritative submitImmediateConfigSave")
  const guardSrc = readFileSync(
    join(process.cwd(), "src/sidepanel/utils/settings-save-guard.ts"),
    "utf8",
  )
  assert.match(guardSrc, /type:\s*["']config\.set["']/, "immediate settings still send config.set instead of waiting for the main save")
  assert.match(block, /操作历史面板与日志/, "copy must disclose history.db / logs are out of scope")
})

test("normalizeConfig flattens context_compaction modes", () => {
  assert.equal(
    normalizeConfig({ llm: { context_compaction: "prompt", base_url: "x", model_name: "m", temperature: 0, context_window: 1, api_key: "" } }).context_compaction,
    "prompt",
  )
  assert.equal(
    normalizeConfig({ llm: { context_compaction: "off", base_url: "x", model_name: "m", temperature: 0, context_window: 1, api_key: "" } }).context_compaction,
    "off",
  )
  assert.equal(
    normalizeConfig({ llm: { context_compaction: "auto", base_url: "x", model_name: "m", temperature: 0, context_window: 1, api_key: "" } }).context_compaction,
    "auto",
  )
})

test("pendingUploads is keyed by thread so concurrent uploads do not overwrite", () => {
  let s = agentReducer(initialState, {
    type: "SET_PENDING_UPLOAD",
    threadId: "thread-a",
    messageId: "thread-a_user_1_abc",
    composerText: "看图 A",
  })
  s = agentReducer(s, {
    type: "SET_PENDING_UPLOAD",
    threadId: "thread-b",
    messageId: "thread-b_user_2_def",
    composerText: "看图 B",
  })
  assert.equal(s.pendingUploads["thread-a"]?.messageId, "thread-a_user_1_abc")
  assert.equal(s.pendingUploads["thread-b"]?.messageId, "thread-b_user_2_def")
  s = agentReducer(s, { type: "CLEAR_PENDING_UPLOAD", threadId: "thread-a" })
  assert.equal(s.pendingUploads["thread-a"], undefined)
  assert.equal(s.pendingUploads["thread-b"]?.messageId, "thread-b_user_2_def")
  s = agentReducer({ ...s, activeThreadId: "thread-b" }, { type: "RECEIVE_THREAD_STREAM", threadId: "thread-b",
    event: { type: "file.upload_error", message: { id: "failed", thread_id: "thread-b", role: "assistant", content: "failed", created_at: "" } } })
  assert.equal(s.composerRestores.length, 1)
  assert.equal(s.composerRestores[0]?.text, "看图 B")
  s = agentReducer(s, { type: "ACK_COMPOSER_RESTORES", ids: [s.composerRestores[0]!.id] })
  assert.deepEqual(s.composerRestores, [])
})

test("REMOVE_MESSAGE after F1 adopt is a no-op on the temp id (landed turn stays)", () => {
  const tempId = "thread-a_user_1730000000999_abc"
  const bubble = {
    id: tempId,
    thread_id: "thread-a",
    role: "user" as const,
    content: "landed",
    created_at: "2026-08-19T00:00:00.000Z",
  }
  let s = agentReducer(initialState, { type: "ADD_MESSAGE", message: bubble })
  s = agentReducer(s, {
    type: "ADD_MESSAGE",
    message: {
      id: "thread-a_persist_1",
      thread_id: "thread-a",
      role: "user",
      content: "landed",
      created_at: "2026-08-19T00:00:01.000Z",
      client_message_id: tempId,
    } as any,
  })
  assert.equal(s.messages[0]!.id, "thread-a_persist_1")
  s = agentReducer(s, { type: "REMOVE_MESSAGE", id: tempId })
  assert.equal(s.messages.length, 1)
  assert.equal(s.messages[0]!.id, "thread-a_persist_1")
})

test("REMOVE_MESSAGE drops the optimistic upload bubble by exact id (post-#197 F2 failure retract)", () => {
  const bubble = {
    id: "thread-a_user_1_abc",
    thread_id: "thread-a",
    role: "user" as const,
    content: "请分析\n📎 shot.png",
    created_at: "2026-08-19T00:00:00.000Z",
  }
  const other = {
    id: "thread-a_user_2_def",
    thread_id: "thread-a",
    role: "user" as const,
    content: "keep me",
    created_at: "2026-08-19T00:00:01.000Z",
  }
  let s = agentReducer(initialState, { type: "ADD_MESSAGE", message: bubble })
  s = agentReducer(s, { type: "ADD_MESSAGE", message: other })
  s = agentReducer(s, { type: "REMOVE_MESSAGE", id: bubble.id })
  assert.equal(s.messages.length, 1)
  assert.equal(s.messages[0]!.id, other.id)
  const noop = agentReducer(s, { type: "REMOVE_MESSAGE", id: "missing" })
  assert.equal(noop.messages.length, 1)
})

test("ADD_MESSAGE dedupes by message id (optimistic panel + SW chat.user echo)", () => {
  const msg = {
    id: "thread-a_user_1",
    thread_id: "thread-a",
    role: "user" as const,
    content: "from cockpit",
    created_at: "2026-07-28T00:00:00.000Z",
  }
  const once = agentReducer(initialState, { type: "ADD_MESSAGE", message: msg })
  assert.equal(once.messages.length, 1)
  const twice = agentReducer(once, { type: "ADD_MESSAGE", message: { ...msg, content: "dup" } })
  assert.equal(twice.messages.length, 1)
  assert.equal(twice.messages[0].content, "from cockpit")
  const other = agentReducer(twice, {
    type: "ADD_MESSAGE",
    message: { ...msg, id: "thread-a_user_2", content: "second" },
  })
  assert.equal(other.messages.length, 2)
})

test("ADD_MESSAGE same id merges attachments without replacing content", () => {
  const msg = {
    id: "thread-a_user_1730000000000",
    thread_id: "thread-a",
    role: "user" as const,
    content: "look",
    created_at: "2026-08-17T00:00:00.000Z",
  }
  const once = agentReducer(initialState, { type: "ADD_MESSAGE", message: msg })
  const att = { kind: "image" as const, name: "shot.png", mime: "image/png", preview_jpeg_b64: "abc" }
  const merged = agentReducer(once, {
    type: "ADD_MESSAGE",
    message: { ...msg, content: "ignored", attachments: [att] },
  })
  assert.equal(merged.messages.length, 1)
  assert.equal(merged.messages[0].content, "look")
  assert.equal(merged.messages[0].attachments?.[0]?.name, "shot.png")
  assert.equal(merged.messages[0].attachments?.[0]?.preview_jpeg_b64, "abc")
})

test("ADD_MESSAGE adopts persisted message_id onto last temp user bubble", () => {
  const optimistic = {
    id: "thread-a_user_1730000000000",
    thread_id: "thread-a",
    role: "user" as const,
    content: "look",
    created_at: "2026-08-17T00:00:00.000Z",
  }
  const once = agentReducer(initialState, { type: "ADD_MESSAGE", message: optimistic })
  const persisted = {
    id: "thread-a_1730000000001_x7k2p1",
    thread_id: "thread-a",
    role: "user" as const,
    content: "look\n📎 shot.png",
    created_at: "2026-08-17T00:00:01.000Z",
    attachments: [{ kind: "image" as const, name: "shot.png", mime: "image/png" }],
  }
  const adopted = agentReducer(once, { type: "ADD_MESSAGE", message: persisted })
  assert.equal(adopted.messages.length, 1)
  assert.equal(adopted.messages[0].id, persisted.id)
  assert.equal(adopted.messages[0].content, "look", "keep optimistic caption")
  assert.equal(adopted.messages[0].attachments?.[0]?.name, "shot.png")
})

test("ADD_MESSAGE late temp echo after adopt does not duplicate", () => {
  const persisted = {
    id: "thread-a_1730000000001_x7k2p1",
    thread_id: "thread-a",
    role: "user" as const,
    content: "look",
    created_at: "2026-08-17T00:00:00.000Z",
    attachments: [{ kind: "image" as const, name: "shot.png", mime: "image/png" }],
  }
  const once = agentReducer(initialState, { type: "ADD_MESSAGE", message: persisted })
  const late = agentReducer(once, {
    type: "ADD_MESSAGE",
    message: {
      id: "thread-a_user_1730000000000",
      thread_id: "thread-a",
      role: "user",
      content: "look",
      created_at: "2026-08-17T00:00:00.000Z",
    },
  })
  assert.equal(late.messages.length, 1)
  assert.equal(late.messages[0].id, persisted.id)
  assert.equal(late.messages[0].attachments?.[0]?.name, "shot.png")
})

test("ADD_MESSAGE client_message_id adopts the matching temp bubble, not the last (F1)", () => {
  // Multi-surface race: panel + Cockpit each optimistic-append into the same
  // thread inside one WS window. The persist echo for the FIRST message must
  // not cross-adopt onto the SECOND bubble.
  const bubbleA = {
    id: "thread-a_user_1730000000001",
    thread_id: "thread-a",
    role: "user" as const,
    content: "from panel",
    created_at: "2026-08-18T00:00:00.000Z",
  }
  const bubbleB = {
    id: "thread-a_user_1730000000002",
    thread_id: "thread-a",
    role: "user" as const,
    content: "from cockpit",
    created_at: "2026-08-18T00:00:01.000Z",
  }
  let s = agentReducer(initialState, { type: "ADD_MESSAGE", message: bubbleA })
  s = agentReducer(s, { type: "ADD_MESSAGE", message: bubbleB })
  s = agentReducer(s, {
    type: "ADD_MESSAGE",
    message: {
      id: "thread-a_1730000000003_persistA",
      thread_id: "thread-a",
      role: "user",
      content: "from panel",
      created_at: "2026-08-18T00:00:02.000Z",
      attachments: [{ kind: "image" as const, name: "shot.png", mime: "image/png" }],
      client_message_id: "thread-a_user_1730000000001",
    },
  })
  assert.equal(s.messages.length, 2)
  assert.equal(s.messages[0].id, "thread-a_1730000000003_persistA")
  assert.equal(s.messages[0].content, "from panel", "keep optimistic caption")
  assert.equal(s.messages[0].attachments?.[0]?.name, "shot.png")
  assert.equal(s.messages[1].id, "thread-a_user_1730000000002", "second bubble untouched")
})

test("ADD_MESSAGE client_message_id out-of-order echoes adopt their own bubbles (F1)", () => {
  const bubbleA = {
    id: "thread-a_user_1730000000001",
    thread_id: "thread-a",
    role: "user" as const,
    content: "first",
    created_at: "2026-08-18T00:00:00.000Z",
  }
  const bubbleB = {
    id: "thread-a_user_1730000000002",
    thread_id: "thread-a",
    role: "user" as const,
    content: "second",
    created_at: "2026-08-18T00:00:01.000Z",
  }
  let s = agentReducer(initialState, { type: "ADD_MESSAGE", message: bubbleA })
  s = agentReducer(s, { type: "ADD_MESSAGE", message: bubbleB })
  // Echo for B lands before echo for A.
  s = agentReducer(s, {
    type: "ADD_MESSAGE",
    message: {
      id: "thread-a_1730000000004_persistB",
      thread_id: "thread-a",
      role: "user",
      content: "second",
      created_at: "2026-08-18T00:00:02.000Z",
      client_message_id: "thread-a_user_1730000000002",
    },
  })
  s = agentReducer(s, {
    type: "ADD_MESSAGE",
    message: {
      id: "thread-a_1730000000003_persistA",
      thread_id: "thread-a",
      role: "user",
      content: "first",
      created_at: "2026-08-18T00:00:03.000Z",
      client_message_id: "thread-a_user_1730000000001",
    },
  })
  assert.deepEqual(
    s.messages.map((m) => m.id),
    ["thread-a_1730000000003_persistA", "thread-a_1730000000004_persistB"],
  )
  assert.equal(s.messages[0].content, "first")
  assert.equal(s.messages[1].content, "second")
})

test("ADD_MESSAGE client_message_id without a matching bubble appends — no position guessing (F1)", () => {
  const bubble = {
    id: "thread-a_user_1730000000001",
    thread_id: "thread-a",
    role: "user" as const,
    content: "still optimistic",
    created_at: "2026-08-18T00:00:00.000Z",
  }
  let s = agentReducer(initialState, { type: "ADD_MESSAGE", message: bubble })
  s = agentReducer(s, {
    type: "ADD_MESSAGE",
    message: {
      id: "thread-a_1730000000009_orphan",
      thread_id: "thread-a",
      role: "user",
      content: "from a closed surface",
      created_at: "2026-08-18T00:00:01.000Z",
      client_message_id: "thread-a_user_9999999999999",
    },
  })
  assert.equal(s.messages.length, 2)
  assert.equal(s.messages[0].id, "thread-a_user_1730000000001", "temp bubble keeps its temp id")
  assert.equal(s.messages[1].id, "thread-a_1730000000009_orphan")
})

test("ADD_MESSAGE without client_message_id keeps legacy last-temp adoption (F1 fallback)", () => {
  // Old companion: no correlation id → last temp bubble takes the persisted id.
  const bubbleA = {
    id: "thread-a_user_1730000000001",
    thread_id: "thread-a",
    role: "user" as const,
    content: "first",
    created_at: "2026-08-18T00:00:00.000Z",
  }
  const bubbleB = {
    id: "thread-a_user_1730000000002",
    thread_id: "thread-a",
    role: "user" as const,
    content: "second",
    created_at: "2026-08-18T00:00:01.000Z",
  }
  let s = agentReducer(initialState, { type: "ADD_MESSAGE", message: bubbleA })
  s = agentReducer(s, { type: "ADD_MESSAGE", message: bubbleB })
  s = agentReducer(s, {
    type: "ADD_MESSAGE",
    message: {
      id: "thread-a_1730000000003_persisted",
      thread_id: "thread-a",
      role: "user",
      content: "second",
      created_at: "2026-08-18T00:00:02.000Z",
    },
  })
  assert.equal(s.messages.length, 2)
  assert.equal(s.messages[0].id, "thread-a_user_1730000000001")
  assert.equal(s.messages[1].id, "thread-a_1730000000003_persisted")
})

test("SET_MESSAGES keeps unmatched optimistic user bubble (stale hydrate)", () => {
  const temp = {
    id: "thread-a_user_1730000000000_abc",
    thread_id: "thread-a",
    role: "user" as const,
    content: "just sent",
    created_at: "2026-08-19T00:00:00.000Z",
  }
  const hist = {
    id: "thread-a_1",
    thread_id: "thread-a",
    role: "assistant" as const,
    content: "old reply",
    created_at: "2026-08-18T00:00:00.000Z",
  }
  let s = agentReducer(initialState, { type: "ADD_MESSAGE", message: temp })
  s = agentReducer(s, { type: "SET_MESSAGES", messages: [hist] })
  assert.equal(s.messages.length, 2)
  assert.equal(s.messages[0].id, hist.id)
  assert.equal(s.messages[1].id, temp.id)
})

test("SET_MESSAGES drops optimistic bubble when persist twin is in hydrate", () => {
  const temp = {
    id: "thread-a_user_1730000000000_abc",
    thread_id: "thread-a",
    role: "user" as const,
    content: "just sent",
    created_at: "2026-08-19T00:00:00.000Z",
  }
  const persist = {
    id: "thread-a_1730000000001_xyz",
    thread_id: "thread-a",
    role: "user" as const,
    content: "just sent",
    created_at: "2026-08-19T00:00:01.000Z",
  }
  let s = agentReducer(initialState, { type: "ADD_MESSAGE", message: temp })
  s = agentReducer(s, { type: "SET_MESSAGES", messages: [persist] })
  assert.equal(s.messages.length, 1)
  assert.equal(s.messages[0].id, persist.id)
})

test("mergeHydratedMessages keeps second identical-content temp when first persist is already accounted", () => {
  const persistHello = {
    id: "thread-a_1",
    thread_id: "thread-a",
    role: "user" as const,
    content: "你好",
    created_at: "2026-08-19T00:00:00.000Z",
  }
  const tempHello = {
    id: "thread-a_user_1730000000002_abc",
    thread_id: "thread-a",
    role: "user" as const,
    content: "你好",
    created_at: "2026-08-19T00:00:01.000Z",
  }
  const merged = mergeHydratedMessages([persistHello, tempHello], [persistHello])
  assert.equal(merged.length, 2)
  assert.equal(merged[1].id, tempHello.id)
})

test("isTempUserMessageId: panel/SW/file-upload vs companion persist", () => {
  assert.equal(isTempUserMessageId("thread-a_user_1730000000000", "thread-a"), true)
  // Random suffix (same-millisecond collision fix) — still a temp id.
  assert.equal(isTempUserMessageId("thread-a_user_1730000000000_x7k2p1", "thread-a"), true)
  assert.equal(isTempUserMessageId("thread-a_1730000000000", "thread-a"), true)
  // Companion persisted id `${threadId}_${ms}_${rand}` must NOT read as temp.
  assert.equal(isTempUserMessageId("thread-a_1730000000000_x7k2p1", "thread-a"), false)
  assert.equal(isTempUserMessageId("thread-b_user_1730000000000", "thread-a"), true)
})

test("newTempUserMessageId: format, temp-id recognition, same-ms uniqueness", () => {
  assert.equal(
    newTempUserMessageId("thread-a", 1730000000000, "x7k2p1"),
    "thread-a_user_1730000000000_x7k2p1",
  )
  assert.equal(
    newTempUserMessageId(undefined, 1730000000000, "x7k2p1"),
    "user_1730000000000_x7k2p1",
  )
  // Two sends in the same thread+millisecond must not share an id (they would
  // sameIdIdx-merge into one bubble in agentStore).
  const a = newTempUserMessageId("thread-a", 1730000000000, "aaaa01")
  const b = newTempUserMessageId("thread-a", 1730000000000, "bbbb02")
  assert.notStrictEqual(a, b)
  assert.equal(isTempUserMessageId(a, "thread-a"), true)
  assert.equal(isTempUserMessageId(b, "thread-a"), true)
})

test("parseChatUserAttachments: image only, skip junk", () => {
  assert.equal(parseChatUserAttachments(undefined), undefined)
  assert.equal(parseChatUserAttachments([]), undefined)
  const parsed = parseChatUserAttachments([
    { kind: "image", name: "a.png", mime: "image/png", sha256: "ab", bytes: 12, preview_jpeg_b64: "qq" },
    { kind: "file", name: "x.pdf", mime: "application/pdf" },
    { kind: "image", name: "", mime: "image/png" },
    null,
  ])
  assert.equal(parsed?.length, 1)
  assert.deepEqual(parsed![0], {
    kind: "image",
    name: "a.png",
    mime: "image/png",
    sha256: "ab",
    bytes: 12,
    preview_jpeg_b64: "qq",
  })
  const withHost = parseChatUserAttachments([
    { kind: "image", name: "shot.png", mime: "image/png", dest_host: "api.openai.com" },
  ])
  assert.equal(withHost?.[0]?.dest_host, "api.openai.com")
})

test("parseChatUserAttachments: preview_jpeg_b64 capped at 400_000 chars (F4)", () => {
  const oversized = "q".repeat(400_001)
  const parsed = parseChatUserAttachments([
    { kind: "image", name: "big.png", mime: "image/png", preview_jpeg_b64: oversized },
  ])
  assert.equal(parsed?.[0]?.preview_jpeg_b64?.length, 400_000)
  assert.equal(parsed?.[0]?.preview_jpeg_b64, oversized.slice(0, 400_000))
  // Boundary: exactly at the cap passes through intact.
  const atCap = "r".repeat(400_000)
  const parsedAtCap = parseChatUserAttachments([
    { kind: "image", name: "cap.png", mime: "image/png", preview_jpeg_b64: atCap },
  ])
  assert.equal(parsedAtCap?.[0]?.preview_jpeg_b64, atCap)
})

test("T-ui-1: hydrate keeps truncated / incomplete_tools / finish_reason", () => {
  const out = sanitizeHydratedMessages([
    {
      id: "m1",
      thread_id: "t",
      role: "assistant",
      content: "",
      reasoning_content: "thought",
      created_at: "x",
      truncated: true,
      incomplete_tools: true,
      finish_reason: "max_tokens",
      generation_limit: "output_budget",
    },
    {
      id: "m2", thread_id: "t", role: "assistant", content: "text", generation_limit: "unknown",
    },
  ])
  assert.equal(out[0]?.generation_limit, "output_budget")
  assert.equal(out[1]?.generation_limit, undefined)
  assert.equal(out[0]?.truncated, true)
  assert.equal(out[0]?.incomplete_tools, true)
  assert.equal(out[0]?.finish_reason, "max_tokens")
  assert.equal(truncationHonestyChip(out[0]!), "思考用尽输出上限")
  assert.equal(
    truncationHonestyChip({ content: "partial answer", truncated: true }),
    "达到长度限制",
  )
  assert.equal(truncationHonestyChip({ content: "ok" }), null)
})

test("chat.done persists truncated flags onto the assistant message", () => {
  const src = readFileSync(join(process.cwd(), "src/sidepanel/hooks/useWebSocket.ts"), "utf8")
  const start = src.indexOf('case "chat.done"')
  assert.ok(start >= 0, "chat.done case missing")
  const nextCase = src.indexOf('case "chat.aborted"', start)
  const body = src.slice(start, nextCase > start ? nextCase : start + 2500)
  assert.match(body, /truncated:\s*true/)
  assert.match(body, /incomplete_tools/)
  assert.match(body, /finish_reason/)
})

test("ChatView hydrates truncated chip and skips EmptyState while hydrating", () => {
  const src = readFileSync(join(process.cwd(), "src/sidepanel/components/ChatView.tsx"), "utf8")
  assert.match(src, /truncationHonestyChip/)
  assert.match(src, /思考耗尽额度|honestyChip/)
  assert.match(src, /!hydrating/)
})

test("sanitizeHydratedMessages: hydrate path runs attachments through the sanitizer (F4)", () => {
  // Non-array input hydrates to an empty history (was `msg.messages || []`).
  assert.deepEqual(sanitizeHydratedMessages(undefined), [])
  assert.deepEqual(sanitizeHydratedMessages(null), [])

  const cleanMsg = { id: "m1", thread_id: "t", role: "user", content: "hi", created_at: "x" }
  const out = sanitizeHydratedMessages([
    cleanMsg,
    null,
    {
      id: "m2",
      thread_id: "t",
      role: "user",
      content: "with image",
      created_at: "x",
      attachments: [
        {
          kind: "image",
          name: `${"n".repeat(250)}.png`,
          mime: "image/png",
          preview_jpeg_b64: "q".repeat(500_000),
        },
        { kind: "file", name: "x.pdf", mime: "application/pdf" },
      ],
    },
    {
      id: "m3",
      thread_id: "t",
      role: "user",
      content: "junk attachments",
      created_at: "x",
      attachments: "not-an-array",
    },
  ])
  assert.equal(out.length, 4)
  // Messages without attachments pass through untouched (same reference).
  assert.equal(out[0], cleanMsg)
  assert.equal(out[1], null)
  // Same bounds as the live echo: name 200 / preview 400_000 / image-only.
  const atts = out[2]?.attachments
  assert.equal(atts?.length, 1)
  assert.equal(atts?.[0]?.name.length, 200)
  assert.equal(atts?.[0]?.preview_jpeg_b64?.length, 400_000)
  // Junk (non-array) attachments fail closed to undefined.
  assert.equal(out[3]?.attachments, undefined)
})

test("security confirmation requests are queued and removable", () => {
  const request = {
    confirmation_id: "confirm-1",
    tool_name: "evaluate",
    dangerous_apis: ["fetch("],
    code_preview: "fetch('/api')",
    risk_score: 80,
    risk_category: "eval",
    risk_level: "high" as const,
    auto_confirm_eligible: false,
  }

  assert.equal(agentReducer(initialState, { type: "ADD_SECURITY_CONFIRMATION", request }), initialState)
  const queued = agentReducer({ ...initialState, connectionState: "connected" }, { type: "ADD_SECURITY_CONFIRMATION", request })
  assert.equal(queued.pendingSecurityConfirmations.length, 1)
  assert.deepEqual(queued.pendingSecurityConfirmations[0], request)

  const removed = agentReducer(queued, { type: "REMOVE_SECURITY_CONFIRMATION", confirmationId: "confirm-1" })
  assert.equal(removed.pendingSecurityConfirmations.length, 0)
})

test("#507 ADD_SECURITY_CONFIRMATION keeps thread owner fields from the frame", () => {
  const request = {
    confirmation_id: "confirm-w",
    tool_name: "click",
    dangerous_apis: [],
    code_preview: "click",
    thread_id: "worker-1",
    worker_id: "worker-1",
    parent_thread_id: "parent-a",
    orchestrator_run_id: "run-9",
  }
  const queued = agentReducer({ ...initialState, connectionState: "connected" }, { type: "ADD_SECURITY_CONFIRMATION", request: request as any })
  const stored = queued.pendingSecurityConfirmations[0]
  assert.equal(stored.thread_id, "worker-1")
  assert.equal(stored.worker_id, "worker-1")
  assert.equal(stored.parent_thread_id, "parent-a")
  assert.equal(stored.orchestrator_run_id, "run-9")
})

test("#505 round_limit is per-thread and clears on a new run", () => {
  const tid = "thread-cap"
  const terminal = (threadId: string) => ({
    type: "RECEIVE_THREAD_STREAM" as const, threadId, event: { type: "chat.done" as const, roundLimit: true,
      message: { id: "cap", thread_id: threadId, role: "assistant" as const, created_at: "" } },
  })
  const set = agentReducer(initialState, terminal(tid))
  assert.equal(set.runTerminalByThreadId[tid], "round_limit")
  const other = agentReducer(set, terminal("other"))
  assert.equal(other.runTerminalByThreadId[tid], "round_limit")

  const busy = agentReducer(set, { type: "SET_THREAD_BUSY", threadId: tid, busy: true })
  assert.equal(busy.runTerminalByThreadId[tid], undefined)
  assert.equal(busy.threadBusyById[tid], true)

  const again = agentReducer(set, {
    type: "ADD_MESSAGE",
    message: {
      id: `${tid}_user_1`,
      thread_id: tid,
      role: "user",
      content: "继续",
      created_at: "2026-09-19T00:00:00.000Z",
    },
  })
  assert.equal(again.runTerminalByThreadId[tid], undefined)

  const assistant = agentReducer(set, {
    type: "ADD_MESSAGE",
    message: {
      id: `${tid}_assistant_1`,
      thread_id: tid,
      role: "assistant",
      content: "ok",
      created_at: "2026-09-19T00:00:00.000Z",
    },
  })
  assert.equal(assistant.runTerminalByThreadId[tid], "round_limit")

  const idleBusyFalse = agentReducer(set, { type: "SET_THREAD_BUSY", threadId: tid, busy: false })
  assert.equal(idleBusyFalse.runTerminalByThreadId[tid], "round_limit")
})

test("initial side panel sync requests threads, skills, knowledge, config, and mcp servers exactly once per connection", () => {
  const sent: object[] = []
  const initializedRef = { current: false }

  // Production requestInitialSidePanelData (useWebSocket.ts) sends 7 messages
  // on connect: threads, skills, knowledge, config, MCP, user_env, unattended status.
  // Keep these in lock-step — a new initial-sync message means updating this
  // expected array. The CI extension `npm test` step now catches such drift.
  const expected = [
    { type: "thread.list" },
    { type: "skill.list" },
    { type: "knowledge.list" },
    { type: "config.get" },
    { type: "mcp.list" },
    { type: "user_env.list" },
    { type: "security.unattended.status" },
  ]

  assert.equal(requestInitialSidePanelData((message) => sent.push(message), initializedRef), true)
  assert.deepEqual(sent, expected)
  assert.equal(initializedRef.current, true)

  assert.equal(requestInitialSidePanelData((message) => sent.push(message), initializedRef), false)
  assert.deepEqual(sent, expected)
})

test("SET_THREADS keeps active thread when it exists in the new list and syncs metadata", () => {
  const s = { ...initialState, threads: [], activeThreadId: "t1" }
  const next = agentReducer(s, {
    type: "SET_THREADS",
    threads: [
      {
        id: "t1",
        alias: "T1",
        created_at: "",
        updated_at: "",
        config_override: initialState.config,
        tool_whitelist: null,
        pinned_tabs: [1],
        active_skill_ids: ["skill-a"],
        skill_selection_mode: "all",
        knowledge_selection_mode: "manual",
      },
    ],
  })

  assert.equal(next.activeThreadId, "t1")
  assert.deepEqual(next.pinnedTabIds, [1])
  assert.deepEqual(next.activeSkillIds, ["skill-a"])
  assert.equal(next.skillSelectionMode, "all")
  assert.equal(next.knowledgeSelectionMode, "manual")
})

test("SET_THREADS preserves active when list is only-trashed mishap (B2 residual)", () => {
  const s = {
    ...initialState,
    activeThreadId: "live1",
    threads: [
      {
        id: "live1",
        alias: "Live",
        created_at: "",
        updated_at: "",
        config_override: initialState.config,
        tool_whitelist: null,
        pinned_tabs: [],
        active_skill_ids: ["browse"],
      },
    ],
  }
  const next = agentReducer(s as any, {
    type: "SET_THREADS",
    threads: [
      {
        id: "trash1",
        alias: "Gone",
        created_at: "",
        updated_at: "",
        config_override: initialState.config,
        tool_whitelist: null,
        pinned_tabs: [],
        active_skill_ids: [],
        trashed_at: "2026-08-01T00:00:00.000Z",
      },
    ] as any,
  })
  // only-trashed incoming: keep active id so open-trash cannot steal chat focus
  assert.equal(next.activeThreadId, "live1")
})

test("SET_THREADS clears active thread when it is not in the new list", () => {
  const s = { ...initialState, threads: [], activeThreadId: null }
  const next = agentReducer(s, {
    type: "SET_THREADS",
    threads: [
      {
        id: "t1",
        alias: "T1",
        created_at: "",
        updated_at: "",
        config_override: initialState.config,
        tool_whitelist: null,
        pinned_tabs: [1],
        active_skill_ids: ["skill-a"],
        skill_selection_mode: "all",
        knowledge_selection_mode: "manual",
      },
    ],
  })

  assert.equal(next.activeThreadId, null)
})

test("SET_THREADS defaults skillSelectionMode to auto when thread has no mode", () => {
  const s = { ...initialState, threads: [], activeThreadId: null }
  const next = agentReducer(s, {
    type: "SET_THREADS",
    threads: [
      {
        id: "t1",
        alias: "T1",
        created_at: "",
        updated_at: "",
        config_override: initialState.config,
        tool_whitelist: null,
        pinned_tabs: [],
        active_skill_ids: [],
      },
    ],
  })

  assert.equal(next.skillSelectionMode, "auto")
  assert.equal(next.knowledgeSelectionMode, "auto")
})

test("SET_SKILL_SELECTION_MODE updates state", () => {
  const next = agentReducer(initialState, { type: "SET_SKILL_SELECTION_MODE", mode: "manual" })
  assert.equal(next.skillSelectionMode, "manual")
})

test("SET_KNOWLEDGE_SELECTION_MODE updates state", () => {
  const next = agentReducer(initialState, { type: "SET_KNOWLEDGE_SELECTION_MODE", mode: "all" })
  assert.equal(next.knowledgeSelectionMode, "all")
})

test("REMOVE_THREADS drops multiple ids, falls back active, clears busy", () => {
  const base = stateWithThreads()
  const withBusy: AgentState = {
    ...base,
    activeThreadId: "thread-a",
    threadBusyById: { "thread-a": true, "thread-b": true, "other": true },
    messages: [{ id: "m1", role: "user", content: "hi" } as any],
  }
  const next = agentReducer(withBusy, {
    type: "REMOVE_THREADS",
    threadIds: ["thread-a", "missing"],
  })
  assert.equal(next.threads.length, 1)
  assert.equal(next.threads[0].id, "thread-b")
  assert.equal(next.activeThreadId, "thread-b")
  assert.deepEqual(next.messages, [])
  assert.equal(next.threadBusyById["thread-a"], undefined)
  assert.equal(next.threadBusyById["thread-b"], true)
  assert.equal(next.threadBusyById["other"], true)
  assert.deepEqual(next.pinnedTabIds, [202, 303])
})

test("reducer handles unknown action type without crashing", () => {
  const next = agentReducer(initialState, { type: "UNKNOWN_ACTION_XYZ" as any })
  assert.equal(next, initialState)
})

test("history load failures retry once for the selected thread until history arrives", () => {
  const selected = agentReducer(initialState, { type: "SET_ACTIVE_THREAD", threadId: "A" })
  const reply = { id: threadHistoryRequest("A").id, error: "Thread not found: A" }
  const failure = threadHistoryFailure(reply)!
  assert.deepEqual(failure, { threadId: "A", retryable: true })
  const action = { type: "HYDRATE_FAILED" as const, ...failure }
  const retry = agentReducer(selected, action)
  assert.equal(retry.historyLoadStatus, "retry")
  const failed = agentReducer(retry, action)
  assert.equal(failed.hydrating, false)
  assert.equal(failed.processingStatus, "加载失败")
  assert.equal(failed.historyLoadStatus, "failed")
  const loaded = agentReducer(retry, { type: "SET_MESSAGES", threadId: "A", messages: [] })
  assert.equal(loaded.historyLoadStatus, "ready")
  const switched = agentReducer(retry, { type: "SET_ACTIVE_THREAD", threadId: "B" })
  assert.equal(switched.historyLoadStatus, "ready")
  assert.equal(agentReducer(switched, action), switched)
  assert.equal(threadHistoryFailure({ request_type: "thread.peek", error: reply.error }), null)
  assert.equal(threadHistoryFailure({ id: "unrelated", error: reply.error }), null)
  assert.deepEqual(threadHistoryFailure({ ...reply, error: "Connection closed" }),
    { threadId: "A", retryable: false })
})

test("startup selection accepts an immediate history response and rejects it after switching", () => {
  const restore = agentReducer(initialState, { type: "COMMIT_NAVIGATION", decision: {
    ignored: false, layer: "session", activeThreadId: "old", selectThread: false, homeCopy: null, remembered: "old" } })
  assert.equal(restore.hydrating, true)
  const reply = { type: "SET_MESSAGES" as const, threadId: "old",
    messages: [{ id: "m1", thread_id: "old", role: "user" as const, content: "remembered body", created_at: "t" }] }
  const loaded = agentReducer(restore, reply)
  assert.equal(loaded.messages[0].content, "remembered body")
  const switched = agentReducer(loaded, { type: "SET_ACTIVE_THREAD", threadId: "new" })
  assert.equal(agentReducer(switched, reply), switched)
})

test("removing the selection skips trashed rows and takes all settings from its replacement", () => {
  const base = stateWithThreads()
  const [a, b] = base.threads
  const trash = { ...b!, id: "trash", trashed_at: "2026-01-01" }
  const state: AgentState = {
    ...base, threads: [trash, a!, b!], activeMcpServerIds: ["A-service"], mcpSelectionMode: "manual",
    knowledgeRouteByGroup: true, overlayStandby: { label: "A" },
  }
  for (const action of [
    { type: "REMOVE_THREAD" as const, threadId: "thread-a" },
    { type: "REMOVE_THREADS" as const, threadIds: ["thread-a"] },
  ]) {
    const changed = agentReducer(state, action)
    assert.equal(changed.activeThreadId, "thread-b")
    assert.equal(changed.activeThreadSelectionRevision, state.activeThreadSelectionRevision + 1)
    assert.equal(changed.knowledgeSelectionMode, "all")
    assert.equal(changed.knowledgeRouteByGroup, false)
    assert.equal(changed.mcpSelectionMode, "auto")
    assert.deepEqual(changed.activeMcpServerIds, [])
    assert.equal(changed.overlayStandby, null)
  }
})

test("a locally created empty thread keeps the last transcript in the previous thread's cache", () => {
  const base = stateWithThreads()
  const body = { id: "last", thread_id: "thread-a", role: "user" as const, content: "last row", created_at: "t" }
  const source = { ...base, messages: [body], activeMcpServerIds: ["A-service"], overlayStandby: { label: "A" } }
  const created = agentReducer(source, { type: "ADD_THREAD", thread: { ...base.threads[1]!, id: "new" } })
  assert.equal(created.activeThreadSelectionRevision, base.activeThreadSelectionRevision + 1)
  assert.equal(created.hydrating, false)
  assert.deepEqual(created.messages, [])
  assert.deepEqual(created.activeMcpServerIds, [])
  assert.equal(created.overlayStandby, null)
  assert.deepEqual(agentReducer(created, { type: "SET_ACTIVE_THREAD", threadId: "thread-a" }).messages, [body])
})

test("an active list that loses the selected thread releases its transcript, stream and settings", () => {
  const base = stateWithThreads()
  const changed = agentReducer({
    ...base, streamingContent: "A tokens", isProcessing: true, activeMcpServerIds: ["A-service"], overlayStandby: { label: "A" },
  }, { type: "SET_THREADS", threads: [base.threads[1]!] })
  assert.equal(changed.activeThreadId, null)
  assert.equal(changed.activeThreadSelectionRevision, base.activeThreadSelectionRevision + 1)
  assert.equal(changed.streamingContent, "")
  assert.equal(changed.isProcessing, false)
  assert.equal(changed.overlayStandby, null)
  assert.deepEqual(changed.activeMcpServerIds, [])
})
