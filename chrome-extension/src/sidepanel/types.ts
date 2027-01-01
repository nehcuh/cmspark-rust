import type { DocumentNotice } from "../shared/file-formats"
import type { PreviewUnavailableReason } from "./utils/confirmation-preview"
// Shared types for Side Panel

export type ConnectionState = "connected" | "connecting" | "disconnected"

/** UI capability ladder — see docs/superpowers/specs/2026-07-26-ui-three-mode-redesign.md */
export type CapabilityLevel = "chat" | "browser" | "computer"

export type SurfaceLayout = "panel" | "cockpit"

export type SkillSelectionMode = "auto" | "all" | "manual"

export type McpSelectionMode = "auto" | "all" | "manual"

export type McpTrustLevel = "manual" | "first-use" | "trusted"

export type McpTransportKind = "stdio" | "http"

/**
 * User-declarable security capability for an MCP server (mirrors
 * companion/src/security.ts McpDeclaredCapability = Exclude<McpCapability,"unknown">).
 * The 7 values a user may declare; "unknown" is not declarable. Used by the
 * §6.3 capability gate (Phase 2-B): declared caps merge with inferred caps via
 * a fail-safe union — a declaration can only escalate or resolve "unknown",
 * never suppress a positively-inferred critical capability.
 */
export type McpDeclaredCapability =
  | "file-read" | "file-write" | "exec" | "network-egress"
  | "db-read" | "db-mutate" | "read-only"

export type McpConnectionStatus = "disconnected" | "connecting" | "connected" | "error" | "dead"

export interface Thread {
  /** Read-only projection from Companion's canonical ProjectStore. */
  project_id?: string | null
  project_metadata_unavailable?: boolean
  id: string
  alias: string
  created_at: string
  updated_at: string
  /** Last persisted transcript row. List recency; digest must not stamp this. */
  last_message_at?: string | null
  config_override: LLMConfig
  tool_whitelist: string[] | null
  pack_denied_tools?: string[]
  pinned_tabs: number[]
  active_skill_ids: string[]
  /** Knowledge docs selected for this thread (manual / pack apply). */
  active_knowledge_ids?: string[]
  /** Latest closed task for this conversation. Binds scope changes across successive runs. */
  fleet_after_run_id?: string | null
  skill_selection_mode?: SkillSelectionMode
  knowledge_selection_mode?: "auto" | "all" | "manual"
  /** #273 Wave A: 知识「智能匹配」开关（undefined = true）。 */
  knowledge_smart_match?: boolean
  /** #273 Wave B: 知识「按堆选文」开关（undefined = false，默认关）。 */
  knowledge_route_by_group?: boolean
  mcp_selection_mode?: McpSelectionMode
  active_mcp_server_ids?: string[]
  /** Mission Pack currently applied to this thread (null/undefined = none). */
  mission_pack_id?: string | null
  /** DevSec workspace absolute path (set via 场景 → 选择工作区). */
  workspace_root?: string | null
  /** Companion thread execution cap; enforced again by the server. */
  execution_policy?: "default" | "plan_readonly" | null
  /** Persisted union of thread message and derived-title provenance bitmasks (`R58-P0-01`). */
  source_taints?: number
  /** Persisted live parent thread provenance bitmask on worker rows (`R59-P0-01`). */
  parent_source_taints?: number
  /** ADR-015 multi-agent */
  agent_role?: "normal" | "orchestrator" | "worker"
  parent_thread_id?: string | null
  orchestrator_run_id?: string | null
  worker_role_label?: string | null
  paused?: boolean
  /**
   * Thread History IA P0: first user message preview from companion listWithPreviews.
   * Used for unnamed fallback display + local search.
   */
  first_user_preview?: string | null
  message_count?: number
  user_message_count?: number
  acp_list?: {
    outcome?: "ok" | "partial" | "fail" | "cancelled"
    agent_id?: string
    goal_preview?: string
  } | null
  /** Wave 2 话题夹 — not Project */
  topic_folder?: string | null
  user_tags?: string[]
  /** P1: short searchable index from extract_digest */
  digest?: {
    extracted_at?: string
    content_fingerprint?: string
    tldr?: string
    tags?: string[]
    bullets?: string[]
    source?: string
    model?: string
    /** Client-computed when list marks fingerprint mismatch */
    stale?: boolean
  } | null
  /** L0 chat-column RunProgress (slice 6). Seeded from H1 open_todos. */
  run_progress?: {
    items: Array<{
      id: string
      text: string
      done: boolean
      source: "seed" | "model_draft" | "user"
      tool?: string
    }>
  } | null
  /**
   * L-2 (#388) loop kernel state — panel-reopen backfill only. The live status
   * line renders companion task_loop.status frames verbatim (no re-derivation).
   */
  loop_state?: {
    status:
      | "active"
      | "completed"
      | "paused"
      | "stopped_budget"
      | "stopped_user"
      | "halt_security"
      | "stopped_no_checklist"
    pause_reason?: "grant_ttl" | "deny_storm" | "closing_tool_calls" | "declared_blocked" | "no_progress"
    blocked?: { item_id: string; reason: string }
    contract?: {
      exit: number | null
      net: boolean | null
      hwnd_stable: boolean | null
      writes_prefix_count: number | null
    }
    runs_used?: number
    budget_stop?: "runs" | "wall_clock" | "tokens"
  } | null
  /** Runtime context budget meta (M1/M2) — distinct from digest */
  runtime_context_budget?: {
    last_at?: string
    mode?: "m1" | "m2" | "h1"
    dropped_count?: number
    tokens_before?: number
    tokens_after?: number
    rolling_summary?: string
    summary_sha256?: string
    summary_bytes?: number
    phase?: "pre_loop" | "mid_loop"
    /** H1 structured working memory */
    handoff?: {
      updated_at?: string
      goals?: string[]
      decisions?: string[]
      constraints?: string[]
      open_todos?: Array<string | { text: string; tool?: string }>
      artifacts?: string[]
    }
  } | null
  /** P1.5 soft-delete (recycle bin) */
  trashed_at?: string | null
}

export interface McpToolMeta {
  name: string
  namespacedName: string
  description: string
  inputSchema: Record<string, any>
}

export interface McpResourceMeta {
  uri: string
  name: string
  description?: string
  mimeType?: string
}

export interface McpPromptMeta {
  name: string
  description?: string
  arguments?: Array<{ name: string; description?: string; required?: boolean }>
}

export interface McpConnectionState {
  status: McpConnectionStatus
  last_error?: string
  restart_count: number
  last_connected_at?: string
  pid?: number
}

export interface McpServerMeta {
  name: string
  transport: McpTransportKind
  enabled: boolean
  trust_level: McpTrustLevel
  connection: McpConnectionState
  capabilities: { tools: boolean; resources: boolean; prompts: boolean }
  server_info?: { name?: string; version?: string }
  tools: McpToolMeta[]
  resources: McpResourceMeta[]
  prompts: McpPromptMeta[]
  config: McpServerConfig
}

export interface McpStdioServerConfig {
  transport: "stdio"
  command: string
  args?: string[]
  env?: Record<string, string>
  cwd?: string
  enabled: boolean
  trust_level: McpTrustLevel
  startup_timeout_ms?: number
  call_timeout_ms?: number
  /** §6.3 Phase 2-B: user-declared security capabilities. Optional — omit for
   *  pure inference (Phase 1 behavior). */
  security_capabilities?: McpDeclaredCapability[]
}

export interface McpHttpServerConfig {
  transport: "http"
  url: string
  headers?: Record<string, string>
  enabled: boolean
  trust_level: McpTrustLevel
  startup_timeout_ms?: number
  call_timeout_ms?: number
  /** §6.3 Phase 2-B: user-declared security capabilities. Optional — omit for
   *  pure inference (Phase 1 behavior). */
  security_capabilities?: McpDeclaredCapability[]
}

export type McpServerConfig = McpStdioServerConfig | McpHttpServerConfig

export interface LogEntry {
  ts: string
  level: "info" | "warn" | "error" | "debug"
  source: string
  event: string
  data: Record<string, any>
}

export type SendShortcut = "Enter" | "Cmd+Enter" | "Ctrl+Enter"

/** Wire protocol for chat (Anthropic P1). Default openai. */
export type LlmProtocol = "openai" | "anthropic"

/** Coding Plan gateway-compat header profile. */
export type LlmClientHeaderProfile = "none" | "claude_code_compat"

export interface LLMConfig {
  base_url: string
  api_key: string
  // True when companion reports a non-empty api_key (masked as "***"). Lets the
  // settings UI show "已配置 ✓" without ever exposing the real key.
  api_key_set?: boolean
  model_name: string
  reasoning_effort?: import("./utils/reasoning-effort").ReasoningEffort
  /** Minutes, ASR correction and other one-shot tasks. Absent means low. */
  auxiliary_reasoning_effort?: "none" | "low"
  max_tokens?: number
  temperature: number
  context_window: number
  /**
   * Runtime context budget mode. Flattened from companion config.llm.context_compaction.
   * auto = compact over budget; prompt = warn only; off = never.
   */
  context_compaction?: "auto" | "prompt" | "off"
  /** Optional M2 LLM rolling summary after M1 drop (default false). */
  context_compaction_m2?: boolean
  /**
   * Wire protocol; default "openai". Flattened from companion config.llm.protocol.
   */
  protocol?: LlmProtocol
  /**
   * Coding Plan gateway-compat headers (L12). Only meaningful when protocol=anthropic.
   * Flattened from companion config.llm.client_header_profile.
   */
  client_header_profile?: LlmClientHeaderProfile
  /** auto (default) = name heuristic + last connection-test probe. */
  native_vision?: "auto" | "on" | "off"
  native_vision_detected?: boolean
  trusted_domains: string[]
  safety_skills_enabled: string[]
  // Domains whose tool-call confirmations (evaluate, navigate, etc.) are auto-approved.
  // Flattened from companion config top-level `auto_approved_domains`.
  auto_approved_domains?: string[]
  // Global bypass for ALL dangerous tool confirmations. Flattened from companion
  // config `security.auto_approve_dangerous`. Default false.
  auto_approve_dangerous?: boolean
  // Protocol unlock (UI: 协议解锁; audit reason may still say god_mode):
  // bypasses URL-scheme hard-block (L1) AND partial browser L2. Stronger than
  // auto_approve_dangerous for schemes. Flattened from security.allow_all_schemes.
  // Does NOT skip shell/netsec/CU/spawn forceConfirm.
  allow_all_schemes?: boolean
  /**
   * Plan B: skip L2 for shell_exec / netsec_port_scan after scope gates.
   * Flattened from security.auto_approve_enterprise_tools.
   */
  auto_approve_enterprise_tools?: boolean
  /** Read-only availability from an authenticated desktop configuration snapshot. */
  native_approval_policy?: "manual" | "manual_with_app_launch"
  // Vision model fields (flattened for UI convenience)
  vision_protocol?: "openai" | "anthropic"
  vision_use_main_auth?: boolean
  vision_reuse_main_model?: boolean
  vision_enabled?: boolean
  vision_api_key?: string
  // True when companion reports a non-empty vision api_key (masked as "***").
  vision_api_key_set?: boolean
  vision_base_url?: string
  vision_model_name?: string
  vision_timeout_ms?: number
  vision_fallback?: "metadata" | "passthrough" | "error"
  // File upload fields (flattened from config.file_upload)
  file_upload_max_size?: number
  file_upload_max_tokens?: number
  file_upload_vision?: boolean
  // Obsidian export vault path (flattened from companion config.obsidian.vault_path)
  obsidian_vault_path?: string
  // Global MCP kill-switch (flattened from companion config.mcp.enabled).
  // When false, the McpManager refuses to start any client and listServers()
  // synthesizes disconnected metas — UI uses this to render the master toggle.
  mcp_enabled?: boolean
  /**
   * Thread digest lazy extract (Wave B). Flattened from companion config.thread_digest.
   * Default enabled=false.
   */
  thread_digest_enabled?: boolean
  thread_digest_on_idle_hours?: number
  thread_digest_max_per_day?: number
  /**
   * #502 B archive tier (top-level companion config key).
   * false (default) → durable thread JSON keeps tool rows as stubs (tool name +
   * success + payload length/fingerprint); true → the #255 redacted bodies.
   * Cookie / shell / host_* / MCP secrets fold in BOTH modes — this switch never
   * relaxes redaction. Already-compacted history is not restored by turning it on.
   */
  persist_full_tool_history?: boolean
}

/** Image attachment metadata on a transcript row (bytes live on companion disk). */
export interface MessageAttachment {
  kind: "image"
  name: string
  mime: string
  sha256?: string
  bytes?: number
  preview_jpeg_b64?: string
  /** Hostname pixels were sent to (native LLM or vision). */
  dest_host?: string
}

export interface Message {
  id: string
  thread_id: string
  role: "user" | "assistant" | "tool"
  content: string
  tool_calls?: ToolCall[]
  /** Model thinking / DeepSeek reasoning (optional; collapsible in UI). */
  reasoning_content?: string
  created_at: string
  streaming?: boolean
  attachments?: MessageAttachment[]
  /** Local-only notice (e.g. rejected secondary steer/enqueue while primary run continues) with no durable server row (`R29-P2-03`). */
  local_only?: boolean
  /** Parser-generated document notices, separate from message/model content. */
  files?: DocumentNotice[]
  /**
   * Companion chat.user persist echo correlation (F1): the optimistic bubble's
   * temp id from the chat.create/file.upload frame's clientMessageId. Lets the
   * store adopt the persisted id by exact match instead of positional guessing.
   */
  client_message_id?: string
  /** Companion-attached knowledge ledger (Wave 1). Never model-authored. */
  retrieved_sources?: Array<{
    id: string
    title: string
    chunk_index?: number
    chars: number
    group_label?: string
    selection?: "automatic" | "explicit" | "library"
    excerpt?: string
  }>
  /** #273 Wave B（AC-18）：路由元数据——分组概览两态 + 芯片口径 M=|S_pre|。 */
  knowledge_routing?: { groupmap: "injected" | "omitted"; m: number }
  /** Length-stop / truncated-tool-batch honesty (hydrate chip). */
  truncated?: boolean
  incomplete_tools?: boolean
  finish_reason?: string | null
  generation_limit?: "output_budget" | "context_window" | "length"
  /** Persisted interruption / failure / OutcomeUnknown metadata from host hydration (R16-P1-08). */
  interrupted?: boolean
  error?: string
  outcome_unknown?: boolean
  /** Originating browser target bound to an OutcomeUnknown turn (`R44-P1-06`, `R48-P1-10`). */
  outcome_unknown_tab_id?: number
  outcome_unknown_url?: string
  outcome_unknown_navigation_key?: string
  /** Message-level taint / private-material provenance from host or local send (`R42-P1-07`). */
  private_material?: boolean
  source_taints?: number
  /** Present only for the two shell-enable gate errors. Buttons navigate; they do not send. */
  shellEnableNavigation?: { packs: true; settingsSection: "integrations" }
}

export interface SecurityConfirmationRequest {
  /** Only queue metadata is available outside the top-level Cockpit. */
  cockpit_only?: boolean
  browser_task_window?: boolean
  browser_inline_review?: boolean
  browser_page_read_offer?: boolean
  browser_page_tab_id?: number
  browser_requested_url?: boolean
  browser_receiver?: string
  requires_takeover?: boolean
  action_class?: string
  display_url?: string
  atomic_stop?: boolean
  confirmation_id: string
  tool_name: string
  dangerous_apis: string[]
  code_preview: string
  timeout_ms?: number
  requested_at?: string
  risk_score?: number
  risk_category?: string
  risk_level?: "low" | "medium" | "high"
  auto_confirm_eligible?: boolean
  defense_layer?: number
  /**
   * Domains the user may add to auto_approved_domains when approving. Empty or
   * missing when companion couldn't determine the acting domain — UI hides the
   * "add to whitelist" option in that case.
   */
  relevant_domains?: string[]
  /**
   * Phase 1 W7 — bundle ids the user may add to thread-scoped trust when
   * approving. Empty/missing for non-host_use tools. UI shows inline checkbox
   * "信任此 app，本线程内不再询问" only for host_read (writes always biometric).
   */
  relevant_apps?: string[]
  /**
   * Phase 1 W9 — Linux manual nonce for biometric tier. 6-char code shown
   * prominently in dialog; user must TYPE it back in a paste-blocked input.
   * Round 2 §2.3 Kimi加严: 不可复制粘贴. Undefined on darwin (uses Touch ID).
   */
  nonce_challenge?: string
  /**
   * 坐标 computer-use(WP4)—— L2 确认对话框的标注截图(base64 JPEG,凭证区已
   * 黑化)。可选字段,旧 companion 不下发;存在且过 previewImageSafe 守卫时渲染。
   */
  preview_image?: string
  require_image_review?: boolean
  native_preview?: string
  /** 截图说明行(三段式非绑定声明文案,companion 侧已做字符类清洗)。 */
  preview_caption?: string
  /** Fixed operator diagnostic; absent for success, unattempted, and old peers. */
  preview_unavailable_reason?: PreviewUnavailableReason
  /**
   * P1:computer 类确认的完整预览文本独立字段——绕过 code_preview 的
   * CODE_PREVIEW_LIMIT=1200 截断,保证 30 动作 + 2000 语料逐字对人可见。
   * 存在时优先于 code_preview 渲染为可滚动区。
   */
  full_preview?: string
  /**
   * Owning thread of this L2 confirm (#507). Companion may send `thread_id`
   * on the request frame; worker confirms also carry `worker_id` (the worker
   * thread). ChatView correlates live-tool folding by this owner — Confirm
   * Center still reads the global queue.
   */
  thread_id?: string
  /** ADR-015 multi-agent Confirm Center identity */
  worker_id?: string
  parent_thread_id?: string
  orchestrator_run_id?: string
  worker_role_label?: string
  /**
   * Plan A: companion offered enterprise session-trust checkbox for shell/netsec.
   */
  offer_enterprise_session_trust?: boolean
  tab_id?: number
  /**
   * #371 spawn_expert_team Confirm Center card. Full member list + HARD_DENY
   * effective tools + editable task slices. Presence means the sidepanel
   * strip must send the user to 确认台 (slices must be fully visible).
   */
  expert_team?: {
    will_promote_orchestrator: boolean
    will_open_board: boolean
    cap_note: string
    members: Array<{
      pack_id: string
      name: string
      role_label: string
      effective_tools: string[]
      brief: string
    }>
  }
}

/** ADR-015 FleetStrip snapshot from companion fleet.status */
export interface FleetWorkerView {
  single_shot?: boolean
  id: string
  alias: string
  worker_role_label?: string | null
  parent_thread_id?: string | null
  orchestrator_run_id?: string | null
  agent_role?: string
  paused: boolean
  status: "idle" | "paused" | "holding_tabs" | "unknown"
  llm_active?: boolean
  followup?: {
    phase: "choose" | "wait" | "report" | "merge" | "tracking" | "ready" | "stopped" | "claim"
    deferred?: number
    offer_id?: string
    control_id?: string
    retryable_reads?: number
    pending: number
    total?: number
    readonly?: boolean
    receipts?: Array<{ worker_id: string; message_id?: string; label: string; state: "complete" | "interrupted"; excerpt?: string; truncated?: boolean }>
  }
  task_status?: string
  /** A generated report still needs collection, including any remaining pages. Absent on older hosts. */
  pending_handback?: boolean
  external_effect_tools?: string[]
  external_effect_review_id?: string
  parent_wait_timed_out?: boolean
  release_due_at?: number
  /** #502 E: last tool this worker ran (companion reverse-scans the thread). */
  latest_tool?: string
  /** #502 E: task brief — first user message, ≤160 chars (Inspect drawer). */
  brief?: string
  tab_locks: Array<{ tab_id: number; state: string; lease_expires_at: number }>
}

export interface FleetSnapshot {
  at?: string
  workers: FleetWorkerView[]
  locks: Array<{
    tab_id: number
    state: string
    holder_thread_id: string
    lease_expires_at: number
  }>
  worker_count: number
  native_followup?: { thread_id: string; selection_revision: number; view: FleetWorkerView["followup"] | null }
  lock_count: number
  open_intent_count?: number
  /** Open+claimed intents by orchestrator_run_id (run-scoped RunBusy). */
  open_intents_by_run?: Record<string, number>
  worst_status: "idle" | "paused" | "holding_tabs" | "none"
  orchestrator_runs: string[]
  /** Companion abortControllers keys — honest RunBusy signal */
  llm_active_thread_ids?: string[]
}

/** ADR-019 user-env public snapshot (never carries plaintext values). */
export interface UserEnvKeyEntry {
  name: string
  /** Always "***" when the key is configured (presence = set). */
  masked: string
}

export interface UserEnvPublic {
  scope?: "profile_copy" | "storage_only"
  keys: UserEnvKeyEntry[]
  count: number
  updated_at?: string
}

export type UserEnvErrorCode =
  | "DESKTOP_APPROVAL_REQUIRED"
  | "INVALID_KEY"
  | "RESERVED_KEY"
  | "VALUE_TOO_LONG"
  | "TOO_MANY_KEYS"
  | "IO_ERROR"
  | "INVALID_PAYLOAD"

export interface ToolCall {
  id: string
  tool_name: string
  params: Record<string, any>
  result?: ToolResult | null
  status: "pending" | "running" | "success" | "error"
  vision_status?: "analyzing" | "done" | "cached" | "error"
  vision_latency_ms?: number
  vision_model?: string
  vision_error?: string
  /** #au4dch ST-2: live tool.progress fields (not persisted). */
  progress_elapsed_ms?: number
  progress_stdout_tail?: string
  progress_stderr_tail?: string
}

export interface ToolResult {
  success: boolean
  data?: any
  error?: string
}

export interface FileAttachment {
  name: string
  type: string       // MIME type
  size: number
  content: string    // base64 encoded
  /** True when the client resized / re-encoded before upload. */
  compressed?: boolean
}

export interface SkillMeta {
  name: string
  description: string
  type: "prompt_template" | "tool_chain" | "sub_agent" | "site_knowledge" | "domain_knowledge"
  builtin: boolean
  site?: string
  tags?: string[]
  entries?: Array<{
    id: string
    category: "problem" | "success" | "tip" | "rule"
    content: string
    recorded_at: string
    stale: boolean
    stale_reason: string
  }>
}

export interface KnowledgeRelatedHit {
  id: string
  title: string
}

export interface KnowledgeMeta {
  name: string
  id?: string
  title?: string
  description: string
  type: "site_knowledge" | "domain_knowledge" | string
  site?: string
  tags?: string[]
  builtin: boolean
  /** #274: 相对桶根的 posix 文件夹路径（""/缺省 = 桶根）。 */
  folder?: string
  related?: KnowledgeRelatedHit[]
}

/** #274: 桶内一个真实目录（_folder.md 已保存说明 + 可能过期标记）。 */
export interface KnowledgeFolderMeta {
  bucket: "global" | "sites"
  path: string
  title: string
  description: string
  stale: boolean
}

/** #273 Wave B: 派生分布（knowledge.list 顶层；summoner/overlay 两面都剥，panel-only）。 */
export interface KnowledgeDistribution {
  groups: Array<{
    /** 稳定身份键（带命名空间前缀：分组 = `c:<成员 id min>`，「未分组」= `u:ungrouped`）。过滤/React key 用 key，label 仅显示。 */
    key: string
    label: string
    count: number
    ids: string[]
  }>
  /** 不渲染原因（groups 为空时）：over_cap 由面板显示诚实文案。 */
  reason?: "too_few" | "over_cap" | "all_ungrouped"
}

export interface KnowledgeDocView {
  id: string
  name: string
  title: string
  tags?: string[]
  description: string
  type: string
  site?: string
  builtin: boolean
  body: string
  char_count: number
  truncated: boolean
  related?: KnowledgeRelatedHit[]
}

export interface OperationRecord {
  id: number
  thread_id: string
  tool_name: string
  params: string
  result_summary: string
  error: string | null
  success: number
  duration_ms: number
  created_at: string
  /** #944 关联列。旧库行没有这些字段，读取后为 null / 缺省。 */
  tool_call_id?: string | null
  execution_id?: string | null
  run_id?: string | null
  worker_id?: string | null
  error_code?: string | null
  tab_id?: string | null
  /** #944: 面板展开视图只渲染这些安全字段——不渲染 error 原文，未知码也不当明文。 */
  error_fingerprint?: string | null
  error_code_known?: boolean
  error_code_fingerprint?: string | null
}

/** #944: 一次连续失败事件里的一次尝试。不含 params、result 与错误原文。 */
export interface FailureAttempt {
  operation_id: number
  tool_call_id: string | null
  started_at: string
  duration_ms: number
  /** 只有已知诊断码闭集内的码才会导出。 */
  error_code: string | null
  error_code_known: boolean
  error_code_fingerprint: string | null
  error_fingerprint: string | null
  outcome: FailureOutcome
  failure_class: FailureClass
  /** 确认通道（工具未执行）还是其余阶段。 */
  stage: FailureStage
  tab_id: string | null
}

/** #944: 同一 thread/execution/tool 的连续失败聚合成一个事件。 */
export interface FailureEvent {
  event_id: string
  schema_version: 1
  thread_id: string
  worker_id: string | null
  run_id: string | null
  execution_id: string | null
  tool_name: string
  outcome: FailureOutcome
  /** 确认阶段的连续失败不与执行阶段聚成一串。 */
  stage: FailureStage
  attempt_count: number
  first_at: string
  last_at: string
  last_error_code: string | null
  failure_class: FailureClass
  attempts: FailureAttempt[]
  /** `legacy_unattributed`：早于关联列的旧行，不猜归属。 */
  attribution: "correlated" | "legacy_unattributed"
  final_terminal: string | null
  terminal_source: "current_execution" | "execution_superseded" | "unknown"
  auto_retry: false
  evidence: {
    source: "history.db operations"
    params_included: false
    result_summary_included: false
    error_text_included: false
    error_fingerprint_only: true
    retention_days: number
  }
}

export type FailureOutcome = "failed" | "denied" | "cancelled"

/** `confirmation` = 确认通道失败、工具未执行；`execution` = 其余（非确认通道失败）。 */
export type FailureStage = "confirmation" | "execution"

/** #944: 时间范围导出的一行。只含诊断列，不含 params / result_summary / 错误原文。 */
export interface ExportedOperation {
  id: number
  thread_id: string
  tool_name: string
  success: boolean
  duration_ms: number
  created_at: string
  tool_call_id: string | null
  execution_id: string | null
  run_id: string | null
  worker_id: string | null
  tab_id: string | null
  outcome: FailureOutcome | "ok"
  failure_class: FailureClass | null
  stage: FailureStage | null
  error_code: string | null
  error_code_known: boolean
  error_code_fingerprint: string | null
  error_fingerprint: string | null
  attribution: "correlated" | "legacy_unattributed"
}

export interface HistoryExportEvidence {
  source: "history.db operations"
  params_included: false
  result_summary_included: false
  error_text_included: false
  error_fingerprint_only: true
  retention_days: number
}

export type FailureClass =
  | "denied" | "cancelled" | "permission" | "not_found" | "busy"
  | "timeout" | "network" | "rate_limited" | "invalid_input" | "unavailable"
  | "internal" | "mixed" | "unknown"

/** #944: 读取状态——「没有记录」与「读不出来」必须可分辨。 */
export type HistoryReadState = {
  status: "idle" | "loading" | "ready" | "unreadable" | "error"
  error?: string
}

export interface SecurityAuditEntry {
  id: string
  ts: string
  level: "info" | "warn" | "error" | "block"
  tool_name: string
  // "allowed"/"denied"/"blocked" = a tool-gate decision (confirmation dialog).
  // "changed" = a security-setting change (e.g. god-mode armed/disarmed via UI phrase).
  // tool_name discriminates which setting (e.g. "allow_all_schemes" = the
  // design's godmode_enabled_changed event); `source` records the provenance.
  action: "allowed" | "denied" | "blocked" | "changed"
  risk_level: "low" | "medium" | "high"
  risk_score: number
  defense_layer?: number
  message: string
  // Provenance of a security-setting change (design §B godmode_enabled_changed).
  // "ui_phrase_confirmed" = armed/disarmed from this UI's typed-confirmation panel.
  // The other two originate companion-side (future live-bypass broadcast follow-up).
  source?: "ui_phrase_confirmed" | "config.json_manual" | "ws_authenticated"
}

// --- App tab (WP4) — mirrors companion/src/apps/types.ts ---
// The extension is a pure view: entries arrive via apps.list / apps.updated.

export type AppPolicy = "auto" | "ai" | "manual"

export interface AppExeBlock {
  path: string
  sha256?: string
  /** Authenticode signer captured at add-time; absent/empty = unsigned. */
  signer?: string
  user_writable_dir: boolean
}

export interface AppEntry {
  token: string
  kind: "gui" | "cli"
  display_name: string
  source: "preset" | "user"
  policy: AppPolicy
  enabled: boolean
  added_at: string
  exe?: AppExeBlock
  aumid?: string
  /** macOS bundle identifier (e.g. "com.apple.Notes") for coordinate computer-use. */
  bundleId?: string
  /** Policy ceiling attached by the backend (unsigned/user-writable/AUMID → "ai"). */
  max_policy?: "auto" | "ai"
  /** #689 server-owned suspension metadata; hashes are observations, not grants. */
  binary_drift?: { schema_version: 1; status: "suspended" | "invalidated"; approved_sha256: string;
    observed_sha256: string; restore_policy: AppPolicy; subject_digest: string }
  /** #686 display-only owner configuration, never an editor or argv surface. */
  templates?: Array<{ id: string; name: string; profile: string; risk: "state-changing" | "dangerous" }>
  template_unavailable?: string
  /**
   * 坐标 computer-use(WP4)—— UIA 探测能力提示(非权限位,WP3 §K.5):
   * true=支持 UIA 定位 / false=UIA 不可用走 OCR / undefined=未探测。
   * uiaCapable 有值但 uiaProbedAt 缺失 = 人工在 config.json 手设。
   */
  uiaCapable?: boolean
  uiaProbedAt?: string
  /** 坐标操作授权位(apps.set_coordinate_allowed,生物识别门在 companion 侧)。 */
  coordinateAllowed?: boolean
  /** Local view of the Companion's optional coordinate_modes entry for this token. */
  coordinate_mode?: "per_app" | "browser_task" | "protected" | "missing_identity" | "unsupported"
}

/** Preset detection status from apps.list (companion/src/apps/presets.ts). */
export interface AppPresetStatus {
  token: string
  display_name: string
  detected: boolean
  persisted: boolean
  /** Fixed-release witness only; never an installed-file comparison or trust grant. */
  reference?: {
    release: string
    architecture: string
    artifactURL: string
    packageSHA256: string
    referenceEXERelativePath: string
    referenceEXESHA256: string | null
    expectedCertificateSHA256DER: string | null
    observedSubject: string | null
    observedSignatureStatus: string | null
    collectedAtUTC: string | null
    pathEvidence: string[]
    typicalPaths: string[]
    advice: string
  }
}

/** Candidate from apps.enumerate.result, annotated by the backend guards. */
export interface AppEnumerateCandidate {
  name: string
  source: "running" | "startapps" | "installed" | "registry"
  path?: string
  aumid?: string
  /** macOS bundle identifier (e.g. "com.apple.Notes"). */
  bundleId?: string
  /** Hard-denied by the lolbin blocklist — UI shows the row disabled. */
  blocked: boolean
  block_reason?: "lolbin"
  /** Basename maps to a vault-blacklist app — allowed, but UI warns. */
  vault_token?: string
}

/** Warning returned with an apps.add response (D8 — rendered prominently). */
export interface AppAddWarning {
  code: string
  message: string
}

// --- 坐标 computer-use(WP4)— 镜像 companion/src/computer/preview.ts ---
// 扩展是纯视图:事件经 computer.task.event 广播到达,新增字段全部可选(向后兼容)。

/** 定位降级日志中的一条尝试记录(镜像 companion 证据链 locateAttempts 条目)。 */
export interface ComputerLocateAttemptView {
  layer?: string
  outcome?: string
  reason?: string
  durationMs?: number
}

/** computer.task.event 的下行负载(镜像 ComputerTaskEvent,含 WI-2 新增可选字段)。 */
export interface ComputerTaskEventView {
  capture_method?: "printwindow" | "bitblt"
  observation_quality?: "ok" | "occluded" | "partial"
  event: "started" | "step" | "paused" | "finished"
  taskId: string
  /** started:目标应用显示名 + 任务文本。 */
  app?: string
  task?: string
  total?: number
  /** started:动作预算总量。 */
  budget?: number
  /** finished:结果。 */
  ok?: boolean
  completed?: number
  errorCode?: string
  /** finished:证据目录路径(companion 本地;仅用于展示/打开,扩展永不读字节)。 */
  evidenceDir?: string
  /** step/paused:1-based 动作序号。 */
  seq?: number
  action?: string
  x?: number
  y?: number
  budgetLeft?: number
  /** 人读短标签(如 点击「确定」),companion 侧已做字符类清洗。 */
  caption?: string
  /** base64 JPEG(after 帧标注图,凭证区已黑化;>300KB 扩展拒渲染)。 */
  previewImage?: string
  /** paused:re-L2 暂停原因。 */
  reason?: string
  /** step:实际命中的定位层(uia/ocr/…)。 */
  layer?: string
  confidence?: number
  durationMs?: number
  locateAttempts?: ComputerLocateAttemptView[]
  crossverified?: boolean
  crossverifyChannel?: string
}

/** 步骤时间线中的一行(折叠后的 step 事件)。 */
export interface ComputerStepView {
  capture_method?: "printwindow" | "bitblt"
  observation_quality?: "ok" | "occluded" | "partial"
  seq: number
  action?: string
  caption?: string
  x?: number
  y?: number
  budgetLeft?: number
  previewImage?: string
  layer?: string
  confidence?: number
  durationMs?: number
  locateAttempts?: ComputerLocateAttemptView[]
  crossverified?: boolean
  crossverifyChannel?: string
}

/** store 中折叠后的任务状态(computerTask 切片),驱动任务条 + 急停按钮。 */
export interface ComputerTaskState {
  taskId: string
  app?: string
  task?: string
  total?: number
  budget?: number
  status: "running" | "paused" | "finished"
  /**
   * P4:面板迟连(错过 started)时由首个 step/paused 事件懒创建——任务条标
   * 「进行中(恢复同步)」;started 到达后转正常。急停按钮的存在性优先于事件流整洁性。
   */
  resyncing: boolean
  steps: ComputerStepView[]
  pauseReason?: string
  ok?: boolean
  completed?: number
  errorCode?: string
  evidenceDir?: string
  /** 急停 ack(matched>0)已收到——任务条置「已急停,等待任务退出…」态。 */
  abortAcked: boolean
  /** finished 到达时刻(ms 时间戳)——完结态保留 5s 再自动清空,由组件计时。 */
  finishedAt?: number
}

// --- WP5-I4 实验层模型态(镜像 companion model-handlers statePayload,plan:476 全形) ---

/** computer.model.state 下行负载(扩展纯只读镜像,无乐观更新)。 */
export interface ComputerModelState {
  modelEnabled: boolean
  licenseAccepted: boolean
  licenseAcceptedAt?: string
  modelLicenseDeclined: boolean
  /** absent=未下载 / error=半成品或校验失败 / ready=在盘就绪 /
   *  downloading=下载中 / disabled=熔断停用 */
  modelStatus: string
  variant: string
  /** qwen3-vl family metadata (optional for older companions) */
  modelFamily?: string
  resourceTip?: string
  downloadGb?: number
  minRamGb?: number
  minVramGb?: number
  availableVariants?: string[]
  /** auto | huggingface | hf-mirror | modelscope */
  downloadSource?: string
  downloadSourceResolved?: string
  downloadSourceReason?: string
  recommendedVariant?: string
  readinessSummary?: string
  nextSteps?: string[]
  canDownload?: boolean
  canEnable?: boolean
  /** Plain-language why download button is blocked */
  downloadBlockReason?: string
  enableBlockReason?: string
  modelRootDir?: string
  pythonMode?: "isolated" | "system"
  /** Absolute path when user picked a system interpreter */
  pythonPath?: string
  uvAvailable?: boolean
  /** Absolute uv path when Companion discovered it */
  uvPath?: string
  /** Server-driven platform install hint (e.g. winget / brew / curl) */
  uvInstallHint?: string
  /** Server-driven Python install hint (winget + python.org on win32) */
  pythonInstallHint?: string
  /** Base Python available even when isolated venv missing (progressive CTA) */
  basePythonAvailable?: boolean
  pythonResolution?: string
  isolatedEnvExists?: boolean
  preflight?: {
    modelRootDir?: string
    pythonMode?: "isolated" | "system"
    uvAvailable?: boolean
    uvPath?: string
    uvInstallHint?: string
    pythonInstallHint?: string
    basePythonAvailable?: boolean
    pythonResolution?: string
    isolatedEnvExists?: boolean
    readinessSummary?: string
    nextSteps?: string[]
    canDownload?: boolean
    canEnable?: boolean
    recommendedVariant?: string
    downloadSourceResolved?: string
    downloadSourceReason?: string
    installCommands?: string[]
    downloadBlockReason?: string
    enableBlockReason?: string
    requirements?: Array<{
      id: string
      category: "software" | "hardware" | "model"
      label: string
      ok: boolean
      detail?: string
      blocking?: boolean
    }>
    hardware?: {
      totalRamGb?: number
      freeDiskGb?: number | null
      accelerator?: string
      vramGb?: number | null
      notes?: string[]
    }
    deps?: Record<string, boolean | string | undefined>
    variantFit?: string
  }
  sizeBytes?: number
  /** I1 词表 reason(model-file-missing 等;MODEL_STATE_MESSAGES 消费) */
  error?: string
  faults: number
}

/** computer.model.progress 下行负载(单文件下载进度;state 广播到达后由 reducer 清理)。 */
export interface ComputerModelProgress {
  variant: string
  file: string
  receivedBytes: number
  totalBytes: number
}

/** computer.model.license_required 下行负载(许可证门;渲染原文,扩展不复制不私编)。 */
export interface ComputerModelLicenseDoor {
  licenseText: string
  notice: string
}

// --- Path B M0 voice.model.* (镜像 companion whisper-state;扩展纯只读,无乐观更新) ---

/** Per-model probe status from voice.model.state.models[id].status */
export type VoiceModelStatus = "ready" | "absent" | "incomplete" | "downloading"

/** voice.model.state 下行负载(扩展纯只读镜像,无乐观更新)。 */
export interface VoiceExternalState {
  /** Absent on older Companions. Null means a target identity could not be verified. */
  targetIdentity?: string | null
  style: "deepseek" | "openai"
  baseUrl: string
  normalizedUrl: string
  model: string
  keyConfigured: boolean
  maxDurationMs: number | null
  maxBytes: number
  requestTimeoutMs: number
  limitNote: "deepseek-docs" | "openai-file-cap" | "unprobed-local-default"
}

export type VoiceWhisperGpuBackend = "cuda" | "vulkan"
export type VoiceWhisperBackend = "cpu" | VoiceWhisperGpuBackend
export type VoiceWhisperFallbackReason = `${VoiceWhisperGpuBackend}_failed` | `${VoiceWhisperGpuBackend}_unproven`
export type VoiceWhisperAvailabilityReason =
  | "unsupported_platform" | "runtime_missing" | "runtime_incomplete"
  | "inventory_unavailable" | "no_nvidia_adapter" | "no_physical_adapter"
  | "cuda_driver_missing" | "vulkan_loader_missing"

export interface VoiceWhisperAdapter {
  name: string
  vendor: "nvidia" | "amd" | "intel" | "other"
  kind: "physical" | "virtual" | "unknown"
  driverVersion?: string
  driverIssue?: true
  vramMB?: number
}

export interface VoiceWhisperRuntime {
  status: "ready" | "absent" | "incomplete"
  available: boolean
  reason?: VoiceWhisperAvailabilityReason
}

export interface VoiceWhisperExecution {
  backend: VoiceWhisperBackend
  device?: string
  fallbackReason?: VoiceWhisperFallbackReason
  ms: number
  at: number
}

export interface VoiceWhisperAcceleration {
  supported: boolean
  adapters: VoiceWhisperAdapter[]
  runtimes: Record<VoiceWhisperGpuBackend, VoiceWhisperRuntime>
  plannedBackend: VoiceWhisperBackend
  latest?: VoiceWhisperExecution
  downloadingBackend?: VoiceWhisperBackend
}

export interface VoiceBinaryProgress {
  backend: VoiceWhisperBackend
  phase?: "download" | "extract" | "verify" | "cancelling"
  receivedBytes?: number
  totalBytes?: number
  file?: string
}

export interface VoiceBinaryError {
  backend: VoiceWhisperBackend
  message: string
}

export interface VoiceMetalCandidate {
  candidate: true
  published: false
  selected: false
  reason: "unpublished"
}

export interface VoiceModelState {
  desktopVoice?: {
    active: string | null; registered: string[]; dictation: boolean; refine: boolean; session?: string
    preload?: "idle" | "loading" | "ready" | "failed"
    operation?: { modelId: string; status: string; percent: number }
  }
  /** A single desktop-approved macOS meeting. Never enables composer dictation. */
  meetingOnDevice?: boolean
  sttEngine: "browser" | "local" | "system" | "external"
  localModelId: string
  recommendedModelId: string
  hardware?: { cpu: string; logicalCores: number; memoryGB: number }
  acceleration?: VoiceWhisperAcceleration
  /** Unpublished macOS Metal candidate. Absent on older companions. */
  metalCandidate?: VoiceMetalCandidate
  models: Record<string, { status: VoiceModelStatus; bytesOnDisk?: number; error?: string }>
  binary: { status: string; path?: string; message?: string }
  diskBudgetMB: number
  diskUsedMB: number
  whisperRoot?: string
  /** engine=local 且活动模型未就绪时单次会话回退浏览器听写(默认 true;不写 sttEngine)。 */
  autoFallbackToBrowser?: boolean
  /** 模型下载源镜像(""/缺省 = 清单 URL 原样;可填 https://hf-mirror.com)。 */
  modelDownloadEndpoint?: string
  postprocessFillers?: boolean
  postprocessLowercase?: boolean
  postprocessStripPunct?: boolean
  postprocessMap?: Array<[string, string]>
  modelPrewarm?: boolean
  prewarmStatus?: "idle" | "ok" | "fail"
  /** #260 说话人分离（说话人嵌入）模型——未就绪时 UI 显式引导下载。 */
  diarizeModel?: { modelId: string; status: VoiceModelStatus; bytesOnDisk?: number; error?: string }
  /** #260 diarize 模型根目录（与 whisper 共享磁盘预算，sum-of-subtrees）。 */
  diarizeRoot?: string
  /** External chat ASR view. keyConfigured only; the API key never arrives here. */
  external?: VoiceExternalState
}

/**
 * #259 voice.system.state 下行负载（Windows SAPI 兜底探针镜像;只读）。
 * platform=other 时 helper/systemSpeech 均为 fail 形态（reason: not_win32）。
 */
export interface VoiceSystemState {
  v?: number
  platform: "win32" | "other"
  helper:
    | { ok: true; path?: string; pinned: boolean }
    | { ok: false; reason: string; message?: string }
  systemSpeech: { available: boolean; reason?: string }
}

/** voice.model.progress 下行负载(单文件下载进度;非下载中 state 到达后由 reducer 清理)。 */
export interface VoiceModelProgress {
  modelId: string
  file: string
  receivedBytes: number
  totalBytes: number
}

/**
 * L-4 (#390) loop status line view — companion task_loop.status frame body,
 * rendered verbatim (no client re-derivation; tier label is display-tier SoT
 * from companion deriveDisplayTier). phase awaiting_confirm is additionally
 * elevated locally while pendingSecurityConfirmations > 0.
 */
export interface LoopStatusView {
  phase:
    | "advancing"
    | "rerouting"
    | "awaiting_confirm"
    | "blocked"
    | "done"
    | "impossible"
    | "stopped"
    | "halt"
  label: string
  detail: string
  done: number
  total: number
  tier: string
  status: string
}
