// 场景与专家 panel (Mission Packs + #369 expert segment) — product rename from「任务包」.
// SoT: docs/superpowers/specs/2026-07-31-mission-pack-ux-redesign.md
// Zones: 本对话状态 · 场景模板（含用户可配 system prompt/skills/MCP）· 本机能力
// #369: 分段「场景 | 专家」；专家 = kind:expert 的 pack（builtin 只读，用户专家 CRUD）。

import { useEffect, useRef, useState } from "react"
import { useAgentStore } from "../store/agentStore"
import { issueModulesListId, modulesListGeneration, observeProfileMessage, profileSwitchRetired } from "../utils/modules-list-epoch"
import { tokens } from "../ui/tokens"
import { useContextPanelHostOptional } from "./ContextPanelHost"
import { ShellFailureNavigation } from "./ShellEnableActions"
import { ShellProvisionRow, type ShellProvisionRowView } from "./ShellProvisionRow"
import { NativeWorkspaceSwitch } from "./NativeWorkspaceSwitch"
import {
  DISTILL_ALL_ENTRY_LABEL,
  DISTILL_DISARM_LABEL,
  DISTILL_DRAIN_LABEL,
  DISTILL_ENTRY_LABEL,
  DISTILL_LLM_NOTICE,
  DISTILL_RESTART_LOSS_NOTE,
  DISTILL_SUGGESTED_TOOLS_LABEL,
  EXPERT_EMPTY_COPY,
  EXPERT_SEGMENT_HINT,
  distillAllConfirmBody,
  distillAllProgressLine,
  distillAllQueueLine,
  distillAllQueueStep,
  distillSourceLabel,
  distillStatusLine,
  expertCardActions,
  formatEffectiveToolsLine,
  formatUsageLine,
  isExpertPack,
  isUserPack,
  normalizeDistillAllDrafts,
  normalizeDistillAllProgress,
  normalizeDistillPreview,
  segmentPacks,
  type DistillAllDraftView,
  type DistillAllProgressView,
  type DistillMeta,
  type DistillStatusView,
  type PackSegment,
} from "../packs-panel-logic"

// Lock-step with companion/src/security-arm.ts SECURITY_ARM_CONFIRM_PHRASE (C5 multi-adv).
// Pack Trust skip_l2 / auto_approve writes durable cruise flags — NOT 无人值守 arm —
// but still requires the same phrase step-up as Settings.
const SECURITY_ARM_CONFIRM_PHRASE = "我了解风险"

export type PackListItem = {
  pack_revision?: string
  id: string
  name: string
  description?: string
  version: string
  channel: string
  /** #367: mission|expert (companion always sends it; absent = mission). */
  kind?: "mission" | "expert"
  /** #369: operator-disabled — propose/apply/spawn refuse; editor read-only. */
  disabled?: boolean
  min_capability?: string
  requires_modules?: string[]
  apply_blocked?: string | null
  suitable_for?: string
  unsuitable_for?: string
  tools_summary_zh?: string
  origin?: "builtin" | "installed" | "user"
  skill_refs?: string[]
  mcp_servers?: string[]
  editable?: boolean
  /** Pack writes global security on apply (Trust B) */
  has_trust?: boolean
  trust_skip_l2?: boolean
}

/** C5: client-side gate — server also rejects missing phrase when cruise flags write. */
function packNeedsTrustPhrase(p: Pick<PackListItem, "has_trust" | "trust_skip_l2"> | null): boolean {
  return !!(p?.trust_skip_l2 || p?.has_trust)
}

function moduleEnableErrorAttributable(error: unknown): boolean {
  const text = typeof error === "string" ? error : ""
  return /enterprise_profile_required\b/.test(text)
    || text.includes("module not available")
    || text.includes("module required")
    || text.includes("enabled boolean required")
}

type ModuleStateView = {
  available?: boolean
  enabled?: boolean
  target_allowlist?: string[]
  require_task_auth?: boolean
}

type SkillOption = { name: string; description?: string }
type McpOption = { name: string; status?: string; enabled?: boolean }

type ToolsModeUi = "unchanged" | "allowlist"

/** Trust single-holder conflict — offer one-click unlock + apply. */
type TrustHolderInfo = {
  id: string
  pack_id: string | null
  alias: string | null
}

type TrustConflictState = {
  packId: string
  packName: string
  threadId: string
  holders: TrustHolderInfo[]
  error: string
}

/** Curated native tools for scene allowlist UI (P0 static groups). */
const SCENE_TOOL_GROUPS: Array<{ title: string; highRisk?: boolean; tools: string[] }> = [
  {
    title: "浏览 / 页面",
    tools: [
      "list_tabs",
      "create_tab",
      "switch_tab",
      "close_tab",
      "navigate",
      "get_page_text",
      "get_page_html",
      "screenshot",
      "click",
      "type_text",
      "use_skill",
    ],
  },
  {
    title: "高危 / 企业（需本机模块；默认每次确认；若场景勾选 Trust 跳过 L2 则应用后可免确认）",
    highRisk: true,
    tools: [
      "shell_exec",
      "evaluate",
      "osascript_eval",
      "host_computer",
      "host_cli",
      "host_app",
      "netsec_port_scan",
      "workspace_list_dir",
      "workspace_read_file",
    ],
  },
]

type SceneEditorState = {
  pack_revision?: string
  copiedFrom?: { pack_id: string; pack_revision: string }
  /** null = create; string = edit existing user pack id */
  id: string | null
  /** #369: expert saves write kind=expert via pack.save_user */
  kind: "mission" | "expert"
  /** #369: builtin 查看 / 停用包 — 只读打开，不出保存按钮 */
  readOnly: boolean
  name: string
  description: string
  system_prompt_append: string
  skill_ids: string[]
  /** Wave A: global knowledge doc names for apply */
  knowledge_ids: string[]
  mcp_server_ids: string[]
  tools_mode: ToolsModeUi
  tools_allow: string[]
  /** Clone: copy source pack tools into save payload */
  preserve_tools: boolean
  /** Product B: global Trust on apply */
  trust_skip_l2: boolean
  trust_enable_modules: boolean
  trust_auto_approve_dangerous: boolean
  trust_auto_approve_enterprise: boolean
  trust_allow_all_schemes: boolean
  source_taints?: number
  source_thread_ids?: string[]
}

const emptyEditor = (): SceneEditorState => ({
  id: null,
  kind: "mission",
  readOnly: false,
  name: "",
  description: "",
  system_prompt_append: "",
  skill_ids: [],
  knowledge_ids: [],
  mcp_server_ids: [],
  tools_mode: "unchanged",
  tools_allow: [],
  preserve_tools: false,
  trust_skip_l2: false,
  trust_enable_modules: false,
  trust_auto_approve_dangerous: false,
  trust_auto_approve_enterprise: false,
  trust_allow_all_schemes: false,
})

/** Prefer pack.yaml ui.*; AppSec hardcopy fallback if installed pack lacks ui. */
function sceneCopy(p: PackListItem): { suitable: string; unsuitable: string; tools: string } | null {
  if (p.suitable_for || p.unsuitable_for || p.tools_summary_zh) {
    return {
      suitable: p.suitable_for || p.description || "",
      unsuitable: p.unsuitable_for || "",
      tools: p.tools_summary_zh || "",
    }
  }
  if (p.id !== "appsec-prd-review") return null
  return {
    suitable: "对当前网页/PRD 做威胁建模与安全 checklist；只读浏览与截图。",
    unsuitable: "安装技能、读写本机项目、需要全部浏览器工具或脚本执行。",
    tools: "列出标签、打开页面、读取页面文字/HTML、截图、使用技能",
  }
}

export function PacksPanel() {
  const { state, dispatch } = useAgentStore()
  const host = useContextPanelHostOptional()
  const hostRef = useRef(host)
  hostRef.current = host
  const [packs, setPacks] = useState<PackListItem[]>([])
  const [loaded, setLoaded] = useState(false)
  const [modules, setModules] = useState<Record<string, ModuleStateView>>({})
  const [moduleRevision, setModuleRevision] = useState<string>()
  const nativePolicy = state.config?.native_approval_policy
  const [shellProvision, setShellProvision] = useState<ShellProvisionRowView>("missing")
  const [status, setStatus] = useState("")
  const [busy, setBusyState] = useState<string | null>(null)
  const busyRef = useRef<string | null>(null)
  const appliedList = useRef(0)
  const setBusy = (value: string | null) => {
    busyRef.current = value
    setBusyState(value)
  }
  const [confirmation, setConfirmPack] = useState<{
    pack: PackListItem; threadId: string; revision: number; previous: string | null
  } | null>(null)
  const [trustPhrase, setTrustPhrase] = useState("")
  const [trustConflict, setTrustConflict] = useState<TrustConflictState | null>(null)
  const [editor, setEditor] = useState<SceneEditorState | null>(null)
  /** Phrase for save+apply path when editor Trust writes cruise flags. */
  const [editorTrustPhrase, setEditorTrustPhrase] = useState("")
  const [skillOptions, setSkillOptions] = useState<SkillOption[]>([])
  const [mcpOptions, setMcpOptions] = useState<McpOption[]>([])
  // All extension windows receive the same replies. Only the requester owns follow-up UI.
  const action = useRef<{ id: string; type: string; packId?: string; revision: number } | null>(null)
  const receiptTimer = useRef<ReturnType<typeof setTimeout> | undefined>(undefined)
  const statusTimer = useRef<ReturnType<typeof setTimeout> | undefined>(undefined)
  const retireAction = (cancel = false) => {
    const pending = action.current
    if (cancel && pending && ["pack.distill_all_scan", "pack.distill_expert", "pack.distill_drain"].includes(pending.type)) {
      void chrome.runtime.sendMessage({type:"pack.distill_cancel", user_gesture:true, id:crypto.randomUUID(), target_id:pending.id}).catch(() => {})
    }
    action.current = null
    clearTimeout(receiptTimer.current)
    receiptTimer.current = undefined
  }
  const selection = useRef(state.activeThreadSelectionRevision)
  selection.current = state.activeThreadSelectionRevision
  /** Last pack.apply target — used to open Trust conflict dialog with names. */
  const pendingApplyRef = useRef<{ packId: string; packName: string; threadId: string } | null>(
    null,
  )
  /** pack.get mode: edit existing user pack vs clone builtin into new user scene. */
  const packGetModeRef = useRef<"edit" | "clone" | "view" | "toggle-disabled">("edit")
  /** #369: 分段（场景 | 专家）与专家面板数据（有效工具面 + 用量）。 */
  const [filter, setFilter] = useState<PackSegment | null>(null)
  const [query, setQuery] = useState("")
  const expertRequest = useRef<string | null>(null)
  const [expertInfo, setExpertInfo] = useState<
    Record<string, { effective_tools: string[]; spawn_count: number; last_spawn_at: string | null }>
  >({})
  /** Source tools when cloning (for「保留原场景工具限制」). */
  const cloneToolsRef = useRef<{ mode: ToolsModeUi; allow: string[] } | null>(null)
  const [suggestNote, setSuggestNote] = useState<string>("")
  /** #370: 本对话归纳草稿的来源横幅（AI / 启发式）+ 证据 + 建议工具（不预勾）。 */
  const [distillMeta, setDistillMeta] = useState<DistillMeta | null>(null)
  /** #370: armed 队列状态（默认 off；重启丢未审草稿的提示常驻）。 */
  const [distillStatus, setDistillStatus] = useState<DistillStatusView | null>(null)
  const [distillRestartNote, setDistillRestartNote] = useState<string>(DISTILL_RESTART_LOSS_NOTE)
  /**
   * #411 全历史归纳：count → 一次性确认弹窗（N + 排除项）→ 扫描 → 草稿队列
   * （上一份/下一份逐份进同一编辑器；草稿只在内存，保存仍走手动 pack.save_user）。
   */
  const [distillAllConfirm, setDistillAllConfirm] = useState<{
    eligible: number
    with_digest: number
    capped: boolean
    /** "all" | 天数（ISO 截止 = now - N 天）。 */
    since: string
    keyword: string
    review?: {
      count_id: string
      selected: number
      duplicate: boolean
      estimated_calls: number
      output_tokens: number
      omit: number[]
      page: number
      pages: number
      items: {index: number; title: string; indexed: boolean}[]
    }
  } | null>(null)
  const confirmedFilter = useRef<{since?: string; exclude_keyword?: string} | undefined>(undefined)
  const [distillAllQueue, setDistillAllQueue] = useState<{
    drafts: DistillAllDraftView[]
    index: number
    scanned: number
  } | null>(null)
  /** #418: 扫描期 per-batch 进度（companion 推送；回包/失败即清）。 */
  const [distillAllProgress, setDistillAllProgress] = useState<DistillAllProgressView | null>(null)
  const activeThreadRef = useRef(state.activeThreadId)
  activeThreadRef.current = state.activeThreadId

  const openTrustConflict = (
    packId: string,
    packName: string,
    threadId: string,
    holders: TrustHolderInfo[],
    error: string,
  ) => {
    setTrustConflict({ packId, packName, threadId, holders, error })
    setBusy(null)
    setConfirmPack(null)
  }

  const activeThread = state.threads?.find(t => t.id === state.activeThreadId)
  const packScope = activeThread?.fleet_after_run_id ? { fleet_after_run_id: activeThread.fleet_after_run_id } : {}
  const workspaceRoot = activeThread?.workspace_root
  const activePackId = activeThread?.mission_pack_id || null
  const activePack = packs.find(p => p.id === activePackId)
  const confirmPack = confirmation && confirmation.threadId === state.activeThreadId &&
    confirmation.revision === state.activeThreadSelectionRevision && confirmation.previous === activePackId
    ? packs.find(p => p.id === confirmation.pack.id && p.version === confirmation.pack.version &&
        p.pack_revision === confirmation.pack.pack_revision &&
        p.has_trust === confirmation.pack.has_trust && p.trust_skip_l2 === confirmation.pack.trust_skip_l2 &&
        !p.disabled && !p.apply_blocked)
    : undefined

  const flash = (msg: string, ms = 3500) => {
    setStatus(msg)
    clearTimeout(statusTimer.current)
    statusTimer.current = setTimeout(() => setStatus(""), ms)
  }

  const sendAction = (message: { type: string; [key: string]: unknown }) => {
    const id = message.type === "workspace.pick" ? `packs-picker:${crypto.randomUUID()}` : crypto.randomUUID()
    const save = message.type === "pack.save_user"
    const target = save ? message.id : message.type === "pack.suggest_config" ? undefined : message.pack_id
    const owner = { id, type: message.type, packId: typeof target === "string" ? target : undefined, revision: selection.current }
    retireAction(true)
    action.current = owner
    const failed = () => {
      if (action.current !== owner) return
      retireAction(true)
      if (owner.type.startsWith("pack.distill_")) setDistillAllConfirm(null)
      pendingApplyRef.current = null
      setBusy(null)
      setDistillAllProgress(null)
      flash("请求未确认，请先刷新核对。")
    }
    // A transport ACK alone does not mean the action completed. Never replay a write.
    const interactive = message.type === "workspace.pick" || message.type === "pack.suggest_config" || message.type === "modules.set_enabled" || message.type === "pack.install" || message.type === "pack.uninstall"
    const distilling = message.type.startsWith("pack.distill_")
    receiptTimer.current = setTimeout(failed, message.count_only ? 65_000 : distilling ? 970_000 : interactive ? 120_000 : 20_000)
    // Save uses id for the template itself. Other actions use the standard WS echo.
    void chrome.runtime.sendMessage({ ...message, ...(save ? { request_id: id } : { id }) })
      .then((receipt: any) => { if (receipt?.ok === false) failed() }, failed)
  }

  const requestExpertInfo = () => {
    const id = crypto.randomUUID()
    expertRequest.current = id
    chrome.runtime.sendMessage({ type: "pack.expert_panel", id, thread_id: activeThreadRef.current || undefined })
  }

  const refresh = () => {
    chrome.runtime.sendMessage({ type: "pack.list" })
    chrome.runtime.sendMessage({ type: "modules.list", id: issueModulesListId() })
    chrome.runtime.sendMessage({ type: "skill.list" })
    chrome.runtime.sendMessage({ type: "mcp.list" })
    // #370: 队列状态只读拉取（无 gesture 要求；armed 默认 off 由服务端保证）
    chrome.runtime.sendMessage({ type: "pack.distill_status" })
  }

  useEffect(() => {
    const handler = (msg: any) => {
      const pending = action.current
      const owned = pending && pending.revision === selection.current &&
        (pending.type === "pack.save_user" ? msg?.request_id : msg?.id) === pending.id
      const consume = (type: string, packId?: string) => {
        if (!owned || pending.type !== type || (pending.packId && packId !== pending.packId)) return false
        retireAction()
        return true
      }
      if (pending?.type === "pack.save_user" && (msg?.type === "pack.saved_user" || msg?.type === "error") &&
          !msg.request_id && msg.id === pending.packId) {
        retireAction()
        pendingApplyRef.current = null
        setBusy(null)
        flash("未能确认保存来源，请刷新核对模板。", 5000)
      }
      if (msg?.type === "pack.list" && Array.isArray(msg.packs)) {
        setLoaded(true)
        setPacks(msg.packs)
      }
      if (msg?.type === "pack.expert_panel" && msg.id === expertRequest.current && Array.isArray(msg.experts)) {
        const next: Record<
          string,
          { effective_tools: string[]; spawn_count: number; last_spawn_at: string | null }
        > = {}
        for (const e of msg.experts) {
          if (!e || typeof e.id !== "string") continue
          next[e.id] = {
            effective_tools: Array.isArray(e.effective_tools) ? e.effective_tools : [],
            spawn_count: typeof e.spawn_count === "number" ? e.spawn_count : 0,
            last_spawn_at: typeof e.last_spawn_at === "string" ? e.last_spawn_at : null,
          }
        }
        setExpertInfo(next)
      }
      if (msg?.type === "pack.installed" || msg?.type === "pack.uninstalled" || msg?.type === "pack.saved_user" || msg?.type === "pack.deleted_user") {
        if (Array.isArray(msg.packs)) setPacks(msg.packs)
        else refresh()
        if (msg?.type === "pack.saved_user") {
          if (msg.applied && msg.thread?.id) dispatch({ type: "UPSERT_THREAD", thread: msg.thread })
          if (!consume("pack.save_user", msg.pack_id)) return
          const original = pendingApplyRef.current
          pendingApplyRef.current = null
          setBusy(null)
          setEditor(null)
          setSuggestNote("")
          setDistillMeta(null)
          if (!original) flash("模板已保存")
          else if (msg.applied && msg.thread?.id === original.threadId && original.threadId === activeThreadRef.current) {
            flash("已保存并用于本对话")
          } else if (msg.apply_code === "trust_holder_conflict" && Array.isArray(msg.holders) &&
              msg.holders.length && msg.pack_id && original.threadId === activeThreadRef.current) {
            openTrustConflict(msg.pack_id, original.packName, original.threadId, msg.holders, String(msg.apply_error))
          } else {
            flash(msg.apply_error ? `模板已保存，但应用失败：${msg.apply_error}` : "已保存，请刷新核对应用结果。", 5000)
          }
        }
        if (msg.type === "pack.installed" && consume("pack.install", msg.pack_id)) {
          setBusy(null)
          setQuery("")
          setFilter(msg.kind === "expert" ? "expert" : "scene")
          flash("已安装只读文本模板，当前对话没有变化。")
        }
        if (msg.type === "pack.uninstalled" && consume("pack.uninstall", msg.pack_id)) {
          setBusy(null)
          flash("已卸载本机副本，原文件保留。")
        }
        if (msg?.type === "pack.deleted_user" && consume("pack.delete_user", msg.pack_id)) {
          flash("已删除模板", 2500)
          setBusy(null)
        }
      }
      if (msg?.type === "pack.get" && msg.pack) {
        const p = msg.pack
        if (!consume("pack.get", p.id)) return
        const mode = packGetModeRef.current
        packGetModeRef.current = "edit"
        if (mode === "toggle-disabled") {
          // #369: 停用/启用 = pack.save_user 只翻转 disabled（其余字段原样回写；
          // save_user 对省略字段保留，但 name/prompt 必填故带上原值）。
          const t = p.tools || { mode: "unchanged", allow: [], deny: [] }
          sendAction({
            type: "pack.save_user",
            user_gesture: true,
            id: p.id,
            ...(p.pack_revision ? { pack_revision: p.pack_revision } : {}),
            name: p.name || p.id,
            description: p.description || undefined,
            system_prompt_append: p.system_prompt_append || "",
            kind: p.kind === "expert" ? "expert" : "mission",
            disabled: p.disabled !== true,
            skill_ids: Array.isArray(p.skill_refs) ? p.skill_refs : [],
            knowledge_ids: Array.isArray(p.knowledge_refs) ? p.knowledge_refs : [],
            mcp_server_ids: Array.isArray(p.mcp_servers) ? p.mcp_servers : [],
            tools: {
              mode: t.mode === "allowlist" || t.mode === "intersect" ? t.mode : "unchanged",
              allow: Array.isArray(t.allow) ? t.allow : [],
              deny: Array.isArray(t.deny) ? t.deny : [],
            },
            trust: p.trust === null || p.trust === undefined ? undefined : p.trust,
          })
          flash(p.disabled === true ? "正在启用…" : "正在停用…", 2000)
          return
        } else if (mode === "clone") {
          // An installed text-only template must not gain tools when duplicated.
          const refs = Array.isArray(p.skill_refs) ? p.skill_refs : []
          const installed = Array.isArray(p.installed_skill_ids) ? p.installed_skill_ids : []
          const kRefs = Array.isArray(p.knowledge_refs) ? p.knowledge_refs : []
          const kInstalled = Array.isArray(p.installed_knowledge_ids) ? p.installed_knowledge_ids : []
          const srcTools = p.tools || { mode: "unchanged", allow: [], deny: [] }
          const srcMode: ToolsModeUi = srcTools.mode === "allowlist" ? "allowlist" : "unchanged"
          const srcAllow = Array.isArray(srcTools.allow) ? [...srcTools.allow] : []
          const textOnly = p.origin === "installed" && typeof p.installation === "string" && !!p.pack_revision
          cloneToolsRef.current = { mode: srcMode, allow: srcAllow }
          setEditor({
            ...emptyEditor(),
            id: null,
            kind: p.kind === "expert" ? "expert" : "mission",
            name: `${p.name || "场景"}（我的）`,
            description: p.description || "",
            system_prompt_append: p.system_prompt_append || "",
            skill_ids: [...new Set([...refs, ...installed])],
            knowledge_ids: [...new Set([...kRefs, ...kInstalled])],
            mcp_server_ids: Array.isArray(p.mcp_servers) ? p.mcp_servers : [],
            ...(textOnly ? { copiedFrom: { pack_id:p.id, pack_revision:p.pack_revision } } : {}),
            tools_mode: textOnly ? "allowlist" : "unchanged",
            tools_allow: srcAllow,
            preserve_tools: textOnly,
          })
          setSuggestNote(
            textOnly
              ? "已复制文本模板，工具保持关闭。新增工具或关联资料需另行确认。"
              : "已从模板复制。默认不额外限制工具（可勾「保留原场景工具限制」）。可改 prompt / 技能 / 知识库 / Trust 后保存。",
          )
        } else {
          cloneToolsRef.current = null
          const t = p.tools || { mode: "unchanged", allow: [] }
          const tr = p.trust || {}
          const kRefs = Array.isArray(p.knowledge_refs) ? p.knowledge_refs : []
          const kInstalled = Array.isArray(p.installed_knowledge_ids) ? p.installed_knowledge_ids : []
          setEditor({
            ...emptyEditor(),
            id: p.id,
            pack_revision: p.pack_revision,
            kind: p.kind === "expert" ? "expert" : "mission",
            // #369: 查看模式（builtin 只读）与停用包都只读打开
            readOnly: mode === "view" || p.disabled === true,
            name: p.name || "",
            description: p.description || "",
            system_prompt_append: p.system_prompt_append || "",
            skill_ids: Array.isArray(p.skill_refs) ? p.skill_refs : [],
            knowledge_ids: [...new Set([...kRefs, ...kInstalled])],
            mcp_server_ids: Array.isArray(p.mcp_servers) ? p.mcp_servers : [],
            tools_mode: t.mode === "allowlist" ? "allowlist" : "unchanged",
            tools_allow: Array.isArray(t.allow) ? [...t.allow] : [],
            preserve_tools: false,
            trust_skip_l2: tr.skip_l2 === true,
            trust_enable_modules: Array.isArray(tr.enable_modules) && tr.enable_modules.length > 0,
            trust_auto_approve_dangerous: tr.auto_approve_dangerous === true,
            trust_auto_approve_enterprise: tr.auto_approve_enterprise_tools === true,
            trust_allow_all_schemes: tr.allow_all_schemes === true,
          })
          setSuggestNote("")
        }
        setBusy(null)
      }
      if (msg?.type === "pack.suggest_config" && msg.suggestion && consume("pack.suggest_config")) {
        const s = msg.suggestion
        const smode = s.mode || "recommend"
        setEditor((prev) => {
          if (!prev) return prev
          if (smode === "optimize") {
            const nextPrompt =
              typeof s.system_prompt_append === "string" && s.system_prompt_append.trim()
                ? s.system_prompt_append
                : prev.system_prompt_append
            return { ...prev, system_prompt_append: nextPrompt }
          }
          const nextSkills = Array.isArray(s.skill_ids) ? s.skill_ids : []
          const nextMcp = Array.isArray(s.mcp_server_ids) ? s.mcp_server_ids : []
          const skill_ids = [...new Set([...prev.skill_ids, ...nextSkills])]
          const mcp_server_ids = [...new Set([...prev.mcp_server_ids, ...nextMcp])]
          let system_prompt_append = prev.system_prompt_append
          if (typeof s.system_prompt_append === "string" && s.system_prompt_append.trim()) {
            if (smode === "generate") {
              if (!prev.system_prompt_append.trim() || window.confirm("用 AI 生成的 system prompt 覆盖当前内容？")) {
                system_prompt_append = s.system_prompt_append
              }
            } else if (!system_prompt_append.trim()) {
              system_prompt_append = s.system_prompt_append
            }
          }
          return { ...prev, skill_ids, mcp_server_ids, system_prompt_append }
        })
        const src = s.source === "llm" ? "AI" : "关键词"
        const rationale = typeof s.rationale_zh === "string" ? s.rationale_zh : ""
        const label =
          smode === "generate" ? "生成" : smode === "optimize" ? "优化" : "推荐"
        setSuggestNote(
          `${src}${label}完成（可再改）${rationale ? `：${rationale}` : ""}`.slice(0, 220),
        )
        setBusy(null)
      }
      if (msg?.type === "pack.distill_preview" &&
          consume(msg.drained === true ? "pack.distill_drain" : "pack.distill_expert")) {
        // #370: 草稿只进编辑器（用户改后手动 pack.save_user）——绝不自动保存。
        const norm = normalizeDistillPreview(msg)
        setBusy(null)
        if (!norm) {
          flash("归纳失败：回包格式异常", 5000)
          return
        }
        if (msg.drained === true) {
          const remaining = typeof msg.remaining === "number" ? msg.remaining : 0
          flash(
            typeof msg.skip === "string"
              ? `队列一条被跳过（${msg.skip}），剩 ${remaining} 条`
              : `已续跑归纳 1 条，剩 ${remaining} 条`,
            4000,
          )
        }
        cloneToolsRef.current = null
        setDistillMeta(norm.meta)
        setSuggestNote("")
        setEditor({
          ...emptyEditor(),
          kind: "expert",
          name: norm.draft.name,
          description: norm.draft.description,
          system_prompt_append: norm.draft.system_prompt_append,
          // 保守 allowlist 姿态 + 不预勾：建议工具在 meta.suggested_tools 里展示
          tools_mode: "allowlist",
          tools_allow: [],
          ...(norm.draft.source_taints !== undefined ? { source_taints: norm.draft.source_taints } : {}),
          ...(norm.draft.source_thread_ids ? { source_thread_ids: norm.draft.source_thread_ids } : {}),
        })
      }
      if (msg?.type === "pack.distill_all_count" && (consume("pack.distill_all_scan") || consume("pack.distill_page"))) {
        // #411: 预点数回包（零 LLM）→ 打开一次性确认弹窗。
        setBusy(null)
        const eligible = typeof msg.eligible === "number" ? msg.eligible : 0
        if (eligible <= 0) {
          setDistillAllConfirm(null)
          flash("没有可归纳的历史对话（跳过规则/排除条件过滤后为空）", 5000)
          return
        }
        const next = {
          eligible,
          with_digest: typeof msg.with_digest === "number" ? msg.with_digest : 0,
          capped: msg.capped === true,
          review: typeof msg.count_id === "string" && Array.isArray(msg.items) && Array.isArray(msg.omit) ? msg : undefined,
        }
        setDistillAllConfirm((prev) =>
          prev ? { ...prev, ...next } : { ...next, since: "all", keyword: "" },
        )
      }
      if (msg?.type === "pack.distill_all_progress" && owned && pending.type === "pack.distill_all_scan") {
        // #418: per-batch 进度推送（薄实现：一行文字，坏形状直接丢弃）。
        setDistillAllProgress(normalizeDistillAllProgress(msg))
        return
      }
      if (msg?.type === "pack.distill_all_result" && consume("pack.distill_all_scan")) {
        // #411: K≤5 份草稿 → 内存队列，第 1 份进同一编辑器（逐份审阅）。
        setBusy(null)
        setDistillAllProgress(null)
        const norm = normalizeDistillAllDrafts(msg)
        if (!norm) {
          flash("全历史归纳失败：回包格式异常", 5000)
          return
        }
        if (norm.drafts.length === 0) {
          flash(
            `未归纳出草稿（${norm.fallback_reason || "历史里没有跨对话反复出现的角色"}）`,
            6000,
          )
          return
        }
        setDistillAllQueue({ drafts: norm.drafts, index: 0, scanned: norm.scanned })
        const first = norm.drafts[0]
        cloneToolsRef.current = null
        setSuggestNote("")
        setDistillMeta(distillAllMeta(first))
        setEditor({
          ...emptyEditor(),
          kind: "expert",
          name: first.name,
          description: first.description,
          system_prompt_append: first.system_prompt_append,
          tools_mode: "allowlist",
          tools_allow: [],
          ...(first.source_taints !== undefined ? { source_taints: first.source_taints } : {}),
          ...(first.thread_ids.length > 0 ? { source_thread_ids: first.thread_ids } : {}),
        })
        flash(
          `已归纳 ${norm.drafts.length} 份草稿（扫描 ${norm.scanned} 条 · ${norm.llm_calls} 次 LLM 调用），逐份审阅后手动保存`,
          7000,
        )
      }
      if (msg?.type === "pack.distill_armed" || msg?.type === "pack.distill_status") {
        const queue = Array.isArray(msg.queue) ? msg.queue : []
        const pending = Array.isArray(msg.pending) ? msg.pending : []
        setDistillStatus({
          armed: msg.armed === true,
          queue_len: queue.length,
          pending_len: pending.length,
        })
        if (typeof msg.restart_note === "string" && msg.restart_note) {
          setDistillRestartNote(msg.restart_note)
        }
        if (msg?.type === "pack.distill_armed" && (consume("pack.distill_arm") || consume("pack.distill_disarm"))) {
          setBusy(null)
          flash(
            msg.armed === true
              ? `空闲续跑队列已${queue.length > 0 ? `开启（待归纳 ${queue.length}）` : "开启"}`
              : "空闲续跑队列已关闭并清空",
            3500,
          )
        }
      }
      if (msg?.type === "skill.list" && Array.isArray(msg.skills)) {
        setSkillOptions(
          msg.skills.map((s: any) => ({
            name: s.name,
            description: s.description,
          })),
        )
      }
      if (msg?.type === "mcp.list" && Array.isArray(msg.servers)) {
        setMcpOptions(
          msg.servers.map((s: any) => ({
            name: s.name || s.id,
            status: s.connection?.status || s.status,
            enabled: s.enabled !== false,
          })),
        )
      }
      if (msg?.type === "pack.applied") {
        const appliedId =
          typeof msg.pack_id === "string"
            ? msg.pack_id
            : typeof msg.packId === "string"
              ? msg.packId
              : typeof msg.thread?.mission_pack_id === "string"
                ? msg.thread.mission_pack_id
                : pendingApplyRef.current?.packId || null
        const ownApply = pendingApplyRef.current
        if (msg.thread?.id) dispatch({ type: "UPSERT_THREAD", thread: msg.thread })
        if (!ownApply || msg.thread?.id !== activeThreadRef.current || ownApply.threadId !== msg.thread?.id ||
            appliedId !== ownApply.packId || !consume("pack.apply", appliedId ?? undefined)) return
        flash(
          appliedId === "meeting-minutes"
            ? "已应用会议场景，正在打开会议工作台…"
            : "已用于本对话",
          2500,
        )
        setBusy(null)
        setConfirmPack(null)
        setTrustConflict(null)
        pendingApplyRef.current = null
        // Holder thread may have been unapplied on force_takeover — refresh list meta.
        chrome.runtime.sendMessage({ type: "thread.list" })
        // Hierarchy: 装配 › 场景 › 会议 — surface workbench after apply.
        if (appliedId === "meeting-minutes") {
          queueMicrotask(() => hostRef.current?.openPanelForce("meeting"))
        }
      }
      if (msg?.type === "pack.unapplied") {
        if (msg.thread?.id) dispatch({ type: "UPSERT_THREAD", thread: msg.thread })
        if (msg.thread?.id !== activeThreadRef.current || !consume("pack.unapply")) return
        flash("已退出模板，回到通用助手", 2500)
        setBusy(null)
      }
      if (msg && typeof msg === "object") observeProfileMessage(msg)
      if (msg?.type === "modules.updated" && profileSwitchRetired(msg.id)) return
      if (msg?.type === "modules.list" || msg?.type === "modules.updated") {
        if (msg.type === "modules.list") {
          const generation = modulesListGeneration(msg.id)
          if (generation == null || generation <= appliedList.current) return
          appliedList.current = generation
        }
        if (msg.modules) {
          setModules(msg.modules)
          setModuleRevision(typeof msg.config_revision === "string" ? msg.config_revision : undefined)
        }
        if (msg.shell_provision === "provided" || msg.shell_provision === "community" || msg.shell_provision === "unavailable") setShellProvision(msg.shell_provision)
        else setShellProvision("unknown")
        if (busyRef.current === "modules" && pending?.type === "modules.set_enabled") {
          if (msg.type === "modules.updated" && consume("modules.set_enabled")) {
            setBusy(null)
            const enabled = msg.modules?.["devsec-workspace"]?.enabled
            flash(enabled === true ? "已恢复工作区请求，请重新选择目录。" :
              enabled === false ? "已停用工作区请求。" : "状态未确认，请刷新本机能力。")
          }
        } else if (busyRef.current === "modules") setBusy(null)
      }
      if (msg?.type === "workspace.pick_result" && consume("workspace.pick")) {
        setBusy(null)
        if (msg.error) flash(msg.error)
        else if (msg.cancelled) flash("未选择工作目录")
        else if (msg.bound && msg.thread?.id === activeThreadRef.current) {
          dispatch({ type: "UPSERT_THREAD", thread: msg.thread })
          flash("已绑定工作目录")
        }
      }
      if (msg?.type === "workspace.clear_result" && consume("workspace.clear")) {
        setBusy(null)
        if (msg.thread?.id === activeThreadRef.current) {
          dispatch({ type: "UPSERT_THREAD", thread: msg.thread })
          flash("已解除目录绑定")
        }
      }
      if (msg?.type === "error") {
        if (pending && !owned) return
        if (owned) {
          retireAction()
          if (pending.type.startsWith("pack.distill_")) setDistillAllConfirm(null)
        }
        const holders = Array.isArray(msg.holders) ? (msg.holders as TrustHolderInfo[]) : []
        if (msg.code === "trust_holder_conflict" && holders.length > 0 && pendingApplyRef.current) {
          const pend = pendingApplyRef.current
          pendingApplyRef.current = null
          openTrustConflict(pend.packId, pend.packName, pend.threadId, holders, msg.error || "")
        } else if (msg.error === "SHELL_PROVISION_RESULT_UNKNOWN") {
          setShellProvision("unknown")
          setBusy(null)
        } else if (busyRef.current === "modules") {
          if ((owned && pending.type === "modules.set_enabled") || moduleEnableErrorAttributable(msg.error)) {
            flash(msg.error || "操作失败", 5000)
            setBusy(null)
          }
        } else {
          flash(msg.error || "操作失败", 5000)
          setBusy(null)
          setDistillAllProgress(null)
          pendingApplyRef.current = null
        }
      }
    }
    chrome.runtime.onMessage.addListener(handler)
    refresh()
    return () => {
      retireAction(true)
      clearTimeout(statusTimer.current)
      chrome.runtime.onMessage.removeListener(handler)
    }
  }, [dispatch])

  // Recalculate the subtask ceiling when the parent, its allowlist or the catalogue changes.
  const whitelistKey = JSON.stringify(activeThread?.tool_whitelist)
  useEffect(() => {
    setExpertInfo({})
    requestExpertInfo()
    return () => { expertRequest.current = null }
  }, [state.activeThreadId, state.activeThreadSelectionRevision, whitelistKey, packs])

  useEffect(() => {
    setFilter(hostRef.current?.packSegment ?? null)
    setStatus("")
    setConfirmPack(null)
    setTrustPhrase("")
    setTrustConflict(null)
    if (action.current || pendingApplyRef.current) setBusy(null)
    setDistillAllProgress(null)
    setDistillAllConfirm(null)
    retireAction(true)
    pendingApplyRef.current = null
  }, [state.activeThreadId, state.activeThreadSelectionRevision])

  useEffect(() => {
    if (host?.packSegment) { setFilter(host.packSegment); setQuery("") }
  }, [host?.packSegment])

  const readModules = () => { chrome.runtime.sendMessage({type:"modules.list",id:issueModulesListId()}) }
  useEffect(() => {
    if (!nativePolicy) return
    setModuleRevision(undefined)
    if (state.connectionState === "connected") readModules()
  }, [nativePolicy, state.configRevision, state.connectionState])

  const enableModule = (mod: string) => {
    setBusy("modules")
    chrome.runtime.sendMessage({ type: "modules.set_enabled", module: mod, enabled: true }, (resp?: { ok?: boolean; error?: string }) => {
      const channel = chrome.runtime.lastError?.message
      if (channel || resp?.ok === false) {
        flash(channel || resp?.error || "本机能力请求没有发出", 5000)
        setBusy(null)
      }
    })
    setTimeout(refresh, 400)
    flash(`已请求开启本机能力：${mod}`, 2500)
  }

  const pickWorkspace = () => {
    if (!state.activeThreadId) {
      flash("请先选择对话")
      return
    }
    setBusy("ws-pick")
    sendAction({
      type: "workspace.pick",
      thread_id: state.activeThreadId,
    })
  }

  const requestApply = (p: PackListItem) => {
    if (!state.activeThreadId) {
      flash("请先选择或创建对话")
      return
    }
    setStatus("")
    setTrustPhrase("")
    setConfirmPack({ pack: p, threadId: state.activeThreadId, revision: state.activeThreadSelectionRevision, previous: activePackId })
  }

  const confirmApply = () => {
    if (!confirmPack || !state.activeThreadId || confirmPack.disabled || confirmPack.apply_blocked) return
    if (packNeedsTrustPhrase(confirmPack)) {
      if (trustPhrase.trim() !== SECURITY_ARM_CONFIRM_PHRASE) {
        flash(`Trust 写入巡航旗需输入「${SECURITY_ARM_CONFIRM_PHRASE}」（≠ 无人值守武装）`)
        return
      }
    }
    setBusy(confirmPack.id)
    pendingApplyRef.current = {
      packId: confirmPack.id,
      packName: confirmPack.name,
      threadId: state.activeThreadId,
    }
    sendAction({
      type: "pack.apply",
      ...packScope,
      pack_id: confirmPack.id,
      ...(confirmPack.pack_revision ? { pack_revision: confirmPack.pack_revision } : {}),
      thread_id: state.activeThreadId,
      user_gesture: true,
      ...(packNeedsTrustPhrase(confirmPack)
        ? { confirmation_phrase: trustPhrase.trim() }
        : {}),
    })
    setConfirmPack(null)
    setTrustPhrase("")
  }

  /** After Trust conflict: release other holders' scenes and apply here. */
  const confirmTrustTakeover = () => {
    if (!trustConflict || trustConflict.threadId !== state.activeThreadId) return
    // Re-use apply confirm flow when phrase needed — force_takeover still requires phrase on server.
    const phrase =
      trustPhrase.trim() === SECURITY_ARM_CONFIRM_PHRASE
        ? trustPhrase.trim()
        : window.prompt(
            `Trust 写入全局巡航旗（≠ 无人值守）。请输入「${SECURITY_ARM_CONFIRM_PHRASE}」以确认：`,
            "",
          )
    if (phrase == null) return
    if (phrase.trim() !== SECURITY_ARM_CONFIRM_PHRASE) {
      flash(`需输入「${SECURITY_ARM_CONFIRM_PHRASE}」`)
      return
    }
    setBusy(trustConflict.packId)
    pendingApplyRef.current = {
      packId: trustConflict.packId,
      packName: trustConflict.packName,
      threadId: trustConflict.threadId,
    }
    sendAction({
      type: "pack.apply",
      ...packScope,
      pack_id: trustConflict.packId,
      thread_id: trustConflict.threadId,
      user_gesture: true,
      force_takeover: true,
      confirmation_phrase: phrase.trim(),
    })
    setTrustConflict(null)
    setTrustPhrase("")
  }

  const unapply = () => {
    if (!state.activeThreadId) {
      flash("请先选择对话")
      return
    }
    setBusy("unapply")
    sendAction({
      type: "pack.unapply",
      ...packScope,
      thread_id: state.activeThreadId,
      user_gesture: true,
    })
  }

  const clearWorkspace = () => {
    if (!state.activeThreadId) {
      flash("请先选择对话")
      return
    }
    if (!workspaceRoot) {
      flash("当前未绑定工作区")
      return
    }
    setBusy("ws-clear")
    sendAction({
      type: "workspace.clear",
      thread_id: state.activeThreadId,
      user_gesture: true,
    })
  }

  const openSkills = () => {
    host?.openPanelForce("skills")
  }

  /** 装配 › 场景 › 会议 — open dedicated meeting workbench (not only /meeting). */
  const openMeetingWorkbench = () => {
    host?.openPanelForce("meeting")
  }

  const openSettings = () => {
    dispatch({ type: "OPEN_SETTINGS_SECTION", section: "tools-network" })
  }

  const meetingPack = packs.find((p) => p.id === "meeting-minutes") || null

  const openCreateEditor = (kind: "mission" | "expert" = "mission") => {
    chrome.runtime.sendMessage({ type: "skill.list" })
    chrome.runtime.sendMessage({ type: "knowledge.list" })
    chrome.runtime.sendMessage({ type: "mcp.list" })
    setSuggestNote("")
    setDistillMeta(null)
    setEditor({ ...emptyEditor(), kind })
  }

  const openEditEditor = (p: PackListItem) => {
    if (!p.editable && p.origin !== "user") {
      flash("内置/已安装场景不可直接编辑；请用「另存为我的」")
      return
    }
    packGetModeRef.current = "edit"
    setBusy("edit")
    setDistillMeta(null)
    chrome.runtime.sendMessage({ type: "skill.list" })
    chrome.runtime.sendMessage({ type: "knowledge.list" })
    chrome.runtime.sendMessage({ type: "mcp.list" })
    sendAction({ type: "pack.get", pack_id: p.id })
  }

  const openCloneEditor = (p: PackListItem) => {
    packGetModeRef.current = "clone"
    setBusy("clone")
    setDistillMeta(null)
    chrome.runtime.sendMessage({ type: "skill.list" })
    chrome.runtime.sendMessage({ type: "knowledge.list" })
    chrome.runtime.sendMessage({ type: "mcp.list" })
    sendAction({ type: "pack.get", pack_id: p.id })
  }

  /** #369: builtin/停用包 — 只读查看（明文 prompt 完整可见）。 */
  const openViewEditor = (p: PackListItem) => {
    packGetModeRef.current = "view"
    setBusy("view")
    setDistillMeta(null)
    sendAction({ type: "pack.get", pack_id: p.id })
  }

  /** #369: 停用/启用 — pack.get 原样回写并翻转 disabled（详见 toggle-disabled 分支）。 */
  const togglePackDisabled = (p: PackListItem) => {
    if (!isUserPack(p)) return
    if (p.disabled !== true && !window.confirm(`停用「${p.name}」？停用后不能再派出/套用，但可随时启用。`)) {
      return
    }
    packGetModeRef.current = "toggle-disabled"
    setBusy("toggle-disabled")
    sendAction({ type: "pack.get", pack_id: p.id })
  }

  const toggleSkill = (name: string) => {
    setEditor((prev) => {
      if (!prev) return prev
      const has = prev.skill_ids.includes(name)
      return {
        ...prev,
        skill_ids: has ? prev.skill_ids.filter((s) => s !== name) : [...prev.skill_ids, name],
      }
    })
  }

  const toggleKnowledge = (name: string) => {
    setEditor((prev) => {
      if (!prev) return prev
      const has = prev.knowledge_ids.includes(name)
      return {
        ...prev,
        knowledge_ids: has
          ? prev.knowledge_ids.filter((s) => s !== name)
          : [...prev.knowledge_ids, name],
      }
    })
  }

  const toggleMcp = (name: string) => {
    setEditor((prev) => {
      if (!prev) return prev
      const has = prev.mcp_server_ids.includes(name)
      return {
        ...prev,
        mcp_server_ids: has
          ? prev.mcp_server_ids.filter((s) => s !== name)
          : [...prev.mcp_server_ids, name],
      }
    })
  }

  const requestAiSuggest = (mode: "recommend" | "generate" | "optimize" = "recommend") => {
    if (!editor) return
    if (mode === "optimize") {
      if (!editor.system_prompt_append.trim()) {
        flash("请先填写 system prompt，再请求优化")
        return
      }
    } else {
      const brief = editor.description.trim() || editor.name.trim()
      if (!brief && !editor.system_prompt_append.trim()) {
        flash("请先填写名称、简介或描述，再请求 AI")
        return
      }
    }
    setBusy("suggest")
    setSuggestNote(
      mode === "generate" ? "正在生成场景…" : mode === "optimize" ? "正在优化 prompt…" : "正在推荐…",
    )
    sendAction({
      type: "pack.suggest_config",
      user_gesture: true,
      mode,
      name: editor.name.trim() || undefined,
      brief: editor.description.trim() || editor.name.trim(),
      system_prompt_append: editor.system_prompt_append.trim() || undefined,
    })
  }

  /** #370: 手点「从本对话归纳专家」— 发送前明示摘要去向（issue 验收）。 */
  const requestDistill = () => {
    const tid = activeThreadRef.current
    if (!tid) {
      flash("请先选择或创建对话")
      return
    }
    if (
      !window.confirm(
        `${DISTILL_ENTRY_LABEL}？\n\n${DISTILL_LLM_NOTICE}。\n` +
          "正文会先自动脱敏（密钥/令牌类内容打码）；草稿只保存在面板内存，不会自动保存为专家。",
      )
    ) {
      return
    }
    setBusy("distill")
    flash("正在归纳本对话…", 2500)
    sendAction({
      type: "pack.distill_expert",
      thread_id: tid,
      user_gesture: true,
    })
  }

  /** #370: 把当前对话加入 armed 队列（默认 off；仅指针+语料 id 落盘）。 */
  const armDistill = () => {
    const tid = activeThreadRef.current
    if (!tid) {
      flash("请先选择或创建对话")
      return
    }
    if (
      !window.confirm(
        `加入空闲续跑队列？\n\n${DISTILL_LLM_NOTICE}。\n` +
          `${DISTILL_RESTART_LOSS_NOTE}。队列只保存任务指针与消息 id，不保存任何 LLM 产出。`,
      )
    ) {
      return
    }
    setBusy("distill-arm")
    sendAction({
      type: "pack.distill_arm",
      thread_id: tid,
      user_gesture: true,
    })
  }

  const disarmDistill = () => {
    if (!window.confirm("关闭空闲续跑队列？将清空待归纳指针（不影响已保存的专家）。")) return
    setBusy("distill-disarm")
    sendAction({ type: "pack.distill_disarm", user_gesture: true })
  }

  /** #370: 续跑 = 一次手点一条（无定时器/批量）。 */
  const drainDistill = () => {
    if (
      !window.confirm(
        `续跑归纳队列中的 1 条？\n\n${DISTILL_LLM_NOTICE}。\n归纳出的草稿只保存在面板内存，请审阅后手动保存。`,
      )
    ) {
      return
    }
    setBusy("distill-drain")
    sendAction({ type: "pack.distill_drain", user_gesture: true })
  }

  // --- #411: 全历史归纳（方案 A 两级聚类；一次性手点，无定时器） ---

  /** 全历史草稿 → 编辑器横幅 meta（from_all_history 标记 + 多 thread 出处 + 冲突）。 */
  const distillAllMeta = (d: DistillAllDraftView): DistillMeta => ({
    source: "llm",
    notice: DISTILL_LLM_NOTICE,
    used_digest: false,
    // #418 NIT-1：AI 建议工具走 suggested 通道（tools_allow 恒空 = 不预勾红线不变）
    suggested_tools: [...new Set(d.suggested_tools)],
    evidence: d.evidence.map((e) => ({ quote: e.quote, ...(e.hint ? { hint: e.hint } : {}) })),
    suitable_for: d.suitable_for,
    unsuitable_for: d.unsuitable_for,
    from_all_history: true,
    ...(d.conflicts_with ? { conflicts_with: d.conflicts_with } : {}),
    ...(d.thread_ids.length > 0 ? { thread_ids: d.thread_ids } : {}),
  })

  /** 弹窗时间窗 → since ISO（"all" 或天数字符串）。 */
  const distillAllSinceIso = (since: string): string | undefined => {
    const days = Number(since)
    if (!Number.isFinite(days) || days <= 0) return undefined
    return new Date(Date.now() - days * 86400_000).toISOString()
  }

  const distillAllExclude = (since: string, keyword: string) => ({
    ...(distillAllSinceIso(since) ? { since: distillAllSinceIso(since) } : {}),
    ...(keyword.trim() ? { exclude_keyword: keyword.trim().slice(0, 80) } : {}),
  })

  /** 入口：先点数（零 LLM）→ 一次性确认弹窗。 */
  const requestDistillAll = () => {
    if (busy) return
    confirmedFilter.current = undefined
    setBusy("distill-all")
    sendAction({
      type: "pack.distill_all_scan",
      count_only: true,
      user_gesture: true,
    })
  }

  /** 弹窗里改排除项 → 重新点数（仍零 LLM；N 实时更新）。 */
  const recountDistillAll = (since: string, keyword: string) => {
    if (busyRef.current) return
    confirmedFilter.current = distillAllExclude(since, keyword)
    setDistillAllConfirm((prev) => (prev ? { ...prev, since, keyword } : prev))
    setBusy("distill-all")
    sendAction({
      type: "pack.distill_all_scan",
      count_only: true,
      user_gesture: true,
      exclude: confirmedFilter.current,
    })
  }

  const changeSelection = (page: number, omit: number[]) => {
    if (busyRef.current || !distillAllConfirm?.review) return
    setBusy("distill-all")
    sendAction({type:"pack.distill_page", count_id:distillAllConfirm.review.count_id, page, omit, user_gesture:true})
  }
  const cancelDistill = () => {
    retireAction(true)
    setDistillAllConfirm(null)
    setDistillAllProgress(null)
    setBusy(null)
  }
  const review = distillAllConfirm?.review
  /** Review is scoped to the exact date boundary used by the count. */
  const startDistillAll = () => {
    const c = distillAllConfirm
    if (!c || busyRef.current || (review && review.selected < 2)) return
    setDistillAllConfirm(null)
    setBusy("distill-all")
    setDistillAllProgress(null)
    flash("正在分批归纳，请保持面板打开。", 4000)
    sendAction({
      type: "pack.distill_all_scan",
      user_gesture: true,
      ...(confirmedFilter.current ? {exclude:confirmedFilter.current} : {}),
      ...(review ? {count_id:review.count_id, repeat:review.duplicate} : {}),
    })
  }

  /** 队列导航：上一份/下一份直接装进同一编辑器（草稿仍未保存）。 */
  const gotoDistillAllDraft = (dir: -1 | 1) => {
    if (!distillAllQueue) return
    const index = distillAllQueueStep(
      distillAllQueue.index,
      distillAllQueue.drafts.length,
      dir,
    )
    if (index === distillAllQueue.index) return
    const d = distillAllQueue.drafts[index]
    if (!d) return
    setDistillAllQueue({ ...distillAllQueue, index })
    cloneToolsRef.current = null
    setSuggestNote("")
    setDistillMeta(distillAllMeta(d))
    setEditor({
      ...emptyEditor(),
      kind: "expert",
      name: d.name,
      description: d.description,
      system_prompt_append: d.system_prompt_append,
      tools_mode: "allowlist",
      tools_allow: [],
      ...(d.source_taints !== undefined ? { source_taints: d.source_taints } : {}),
      ...(d.thread_ids.length > 0 ? { source_thread_ids: d.thread_ids } : {}),
    })
  }

  const toggleToolAllow = (name: string) => {
    setEditor((prev) => {
      if (!prev) return prev
      const has = prev.tools_allow.includes(name)
      if (!has) {
        const high = SCENE_TOOL_GROUPS.find((g) => g.highRisk)?.tools.includes(name)
        if (
          high &&
          !window.confirm(
            `将「${name}」加入本场景工具面？\n仍需本机对应模块开启。\n` +
              `默认每次调用需安全确认；若同时勾选 Trust「跳过 L2 / 三旗巡航」，应用场景后可能免确认。`,
          )
        ) {
          return prev
        }
      }
      return {
        ...prev,
        tools_allow: has ? prev.tools_allow.filter((t) => t !== name) : [...prev.tools_allow, name],
        tools_mode: "allowlist",
      }
    })
  }

  const saveEditor = (andApply: boolean) => {
    if (!editor || editor.readOnly) return
    const noun = editor.kind === "expert" ? "专家" : "场景"
    if (!editor.name.trim()) {
      flash(`请填写${noun}名称`)
      return
    }
    if (!editor.system_prompt_append.trim()) {
      flash(`请填写该${noun}的 system prompt`)
      return
    }
    if (andApply && !state.activeThreadId) {
      flash("请先选择或创建对话，再保存并用于本对话")
      return
    }
    // Resolve tools: preserve_tools on clone uses source allowlist
    let toolsPayload:
      | { mode: "unchanged" | "allowlist"; allow: string[]; deny: string[] }
      | undefined
    if (editor.preserve_tools && cloneToolsRef.current?.mode === "allowlist") {
      toolsPayload = {
        mode: "allowlist",
        allow: [...cloneToolsRef.current.allow],
        deny: [],
      }
    } else if (editor.tools_mode === "allowlist") {
      const allow = [...editor.tools_allow]
      if (editor.skill_ids.length > 0 && !allow.includes("use_skill")) allow.push("use_skill")
      if (allow.length === 0 && !nativeTemplates) {
        flash("「仅允许勾选工具」时请至少勾选一个工具")
        return
      }
      toolsPayload = { mode: "allowlist", allow, deny: [] }
    } else {
      toolsPayload = { mode: "unchanged", allow: [], deny: [] }
    }
    const enableMods: string[] = []
    if (editor.trust_enable_modules || editor.trust_skip_l2) {
      if (toolsPayload?.allow?.includes("shell_exec") || editor.tools_allow.includes("shell_exec")) {
        enableMods.push("shell")
      }
      if (toolsPayload?.allow?.includes("netsec_port_scan") || editor.tools_allow.includes("netsec_port_scan")) {
        enableMods.push("netsec")
      }
      if (
        toolsPayload?.allow?.some((t) => t.startsWith("workspace_")) ||
        editor.tools_allow.some((t) => t.startsWith("workspace_"))
      ) {
        enableMods.push("devsec-workspace")
      }
      // If user asked enable modules without tools, still enable shell when skip_l2
      if (editor.trust_skip_l2 && enableMods.length === 0) {
        enableMods.push("shell", "netsec")
      }
    }
    const trustPayload =
      editor.trust_skip_l2 ||
      editor.trust_enable_modules ||
      editor.trust_auto_approve_dangerous ||
      editor.trust_auto_approve_enterprise ||
      editor.trust_allow_all_schemes
        ? {
            skip_l2: editor.trust_skip_l2,
            set_enterprise_profile:
              editor.trust_skip_l2 ||
              enableMods.includes("shell") ||
              enableMods.includes("netsec"),
            enable_modules: enableMods,
            auto_approve_dangerous: editor.trust_auto_approve_dangerous || editor.trust_skip_l2,
            auto_approve_enterprise_tools: editor.trust_auto_approve_enterprise || editor.trust_skip_l2,
            allow_all_schemes: editor.trust_allow_all_schemes || editor.trust_skip_l2,
          }
        : null

    const trustWritesCruise =
      !!trustPayload &&
      (trustPayload.skip_l2 ||
        trustPayload.auto_approve_dangerous ||
        trustPayload.auto_approve_enterprise_tools ||
        trustPayload.allow_all_schemes)

    if (trustPayload && andApply) {
      if (
        !window.confirm(
          "此场景将在「用于本对话」时写入全局安全配置（可能跳过 L2 / 开启模块 / auto_approve）。\n" +
            "Trust ≠ 无人值守武装；会持久写入 auto_approve_*，不能替代「我了解风险」值守短语流程。\n" +
            "退出场景会尽量恢复应用前的配置。确定继续？",
        )
      ) {
        return
      }
    }

    let phraseForApply: string | undefined
    if (andApply && trustWritesCruise) {
      const p =
        editorTrustPhrase.trim() ||
        window.prompt(
          `Trust 写入巡航旗需输入「${SECURITY_ARM_CONFIRM_PHRASE}」（≠ 无人值守武装）：`,
          "",
        )
      if (p == null) return
      if (p.trim() !== SECURITY_ARM_CONFIRM_PHRASE) {
        flash(`需输入「${SECURITY_ARM_CONFIRM_PHRASE}」`)
        return
      }
      phraseForApply = p.trim()
    }

    const changingScope = !!editor.copiedFrom && (toolsPayload.mode !== "allowlist" || toolsPayload.allow.length > 0 ||
      editor.skill_ids.length > 0 || editor.knowledge_ids.length > 0 || editor.mcp_server_ids.length > 0)
    if (changingScope && !window.confirm(
      "原模板没有可用工具和关联资料。此副本将" +
      (toolsPayload.mode === "allowlist" ? "允许 " + toolsPayload.allow.length + " 个工具" : "使用对话当前的全部可用工具") +
      "，并关联 " + editor.skill_ids.length + " 个技能、" + editor.knowledge_ids.length + " 篇资料和 " + editor.mcp_server_ids.length + " 个 MCP 连接。确认保存此范围？"
    )) return
    setBusy(andApply ? "save-apply" : "save")
    if (andApply && state.activeThreadId) {
      pendingApplyRef.current = {
        packId: editor.id || "",
        packName: editor.name.trim(),
        threadId: state.activeThreadId,
      }
    } else {
      pendingApplyRef.current = null
    }
    sendAction({
      type: "pack.save_user",
      user_gesture: true,
      id: editor.id || undefined,
      ...(editor.copiedFrom ? { copy_source: {...editor.copiedFrom, scope_confirmed: changingScope} } : {}),
      ...(editor.pack_revision ? { pack_revision: editor.pack_revision } : {}),
      // #369: 专家保存写 kind=expert（复用 pack.save_user 既有路径）
      kind: editor.kind,
      name: editor.name.trim(),
      description: editor.description.trim() || undefined,
      system_prompt_append: editor.system_prompt_append.trim(),
      skill_ids: editor.skill_ids,
      knowledge_ids: editor.knowledge_ids,
      mcp_server_ids: editor.mcp_server_ids,
      tools: toolsPayload,
      trust: trustPayload,
      ...(editor.source_taints !== undefined ? { source_taints: editor.source_taints } : {}),
      ...(editor.source_thread_ids && editor.source_thread_ids.length > 0
        ? { source_thread_ids: editor.source_thread_ids }
        : {}),
      apply_thread_id: andApply ? state.activeThreadId || undefined : undefined,
      ...(andApply ? packScope : {}),
      ...(phraseForApply ? { confirmation_phrase: phraseForApply } : {}),
    })
    setEditorTrustPhrase("")
  }

  const deleteUserPack = (p: PackListItem) => {
    if (!p.editable && p.origin !== "user") return
    if (!window.confirm(`删除${isExpertPack(p) ? "专家" : "场景"}「${p.name}」？所有正在使用它的对话都会退出此模板。`)) return
    setBusy("delete")
    sendAction({
      type: "pack.delete_user",
      pack_id: p.id,
      ...(p.pack_revision ? { pack_revision: p.pack_revision } : {}),
      user_gesture: true,
    })
  }

  const nativeTemplates = !!state.config?.native_approval_policy
  const installText = (selection: "file" | "folder") => {
    setBusy("install")
    flash("请到桌面选择并核对模板。")
    sendAction({type:"pack.install",selection,user_gesture:true})
  }
  const uninstallText = (p: PackListItem) => {
    if (!nativeTemplates || p.origin !== "installed" || !p.pack_revision) return
    setBusy("uninstall")
    flash("请在桌面确认卸载本机副本。")
    sendAction({type:"pack.uninstall",pack_id:p.id,pack_revision:p.pack_revision,user_gesture:true})
  }

  const segment = filter ?? (activePack && isExpertPack(activePack) ? "expert" : "scene")
  const term = query.trim().toLocaleLowerCase()
  const { scenes, experts } = segmentPacks(packs.filter(p =>
    !term || [p.name, p.description, p.suitable_for, p.id].some(value => value?.toLocaleLowerCase().includes(term))))
  const results = segment === "scene" ? scenes : experts
  const currentName = activePack?.name || activePackId || "通用助手"
  const noun = segment === "scene" ? "场景" : "专家"

  const moduleLabel: Record<string, string> = {
    appsec: "应用安全场景",
    "devsec-workspace": "工作区读写",
    shell: "本机命令",
    netsec: "网络扫描",
  }

  return (
    <div style={styles.wrap}>
      <div style={styles.header}>
        <span style={styles.current} data-testid="pack-current">
          <span style={styles.meta}>{!state.activeThreadId ? "未选择对话" : activePack ? (isExpertPack(activePack) ? "当前专家" : "当前场景") : "当前对话"}</span>
          {state.activeThreadId && <strong>{currentName}</strong>}
        </span>
        {activePackId && <button type="button" style={styles.linkBtn} onClick={unapply} disabled={!!busy}>
          {busy === "unapply" ? "退出中…" : "退出模板"}
        </button>}
        <button type="button" style={styles.linkBtn} onClick={refresh}>刷新</button>
      </div>
      <details style={styles.directory}>
        <summary style={styles.summary}>工作目录 · {workspaceRoot || "使用默认目录"}</summary>
        {state.nativeDocuments && <p>此处只绑定资料目录，路径会显示在面板上。请到桌面的工作资源中读取资料。运行编程代理需要单独授权。</p>}
        <div style={styles.actions}>
          <button type="button" style={styles.secondaryBtn} onClick={pickWorkspace} disabled={!!busy}>
            {workspaceRoot ? "更换工作区" : "选择工作区"}
          </button>
          {workspaceRoot && <button type="button" style={styles.secondaryBtn} onClick={clearWorkspace}
            disabled={!!busy} title="仅解除绑定，不删除磁盘文件">
            {busy === "ws-clear" ? "清除中…" : "解除目录绑定"}
          </button>}
        </div>
      </details>
      {status && <div style={styles.status} role="status">{status}<ShellFailureNavigation text={status} /></div>}
      <div className="cm-template-controls">
      <div style={styles.segmentBar} role="group" aria-label="选择模板类型">
        {(["scene", "expert"] as const).map(seg => (
          <button key={seg} type="button" aria-pressed={segment === seg} className="cm-template-filter"
            style={{ ...styles.segmentBtn, ...(segment === seg ? styles.segmentBtnActive : null) }}
            onClick={() => setFilter(seg)}>
            {seg === "scene" ? `场景 · ${scenes.length}` : `专家 · ${experts.length}`}
          </button>
        ))}
      </div>
      <div style={styles.search}>
        <input type="search" aria-label="搜索场景与专家" placeholder="搜索场景与专家" value={query}
          onChange={e => setQuery(e.target.value)} style={{ ...styles.input, flex: 1, minWidth: 0 }} />
        <button type="button" style={styles.linkBtn} onClick={() => openCreateEditor(segment === "scene" ? "mission" : "expert")} disabled={!!busy}>
          + 新建{noun}
        </button>
      </div>
      </div>
      <div style={styles.hint}>
        {segment === "scene" ? "按任务预设步骤和工具。每段对话只用一个场景或专家。" : EXPERT_SEGMENT_HINT}
      </div>
      {nativeTemplates && <details>
        <summary style={styles.summary}>从本机安装文本模板</summary>
        <div style={styles.hint}>
          选择 pack.yaml、只含这份清单的 ZIP 或模板文件夹。恢复旧版个人模板时，选择 packs/installed 下对应的文件夹。仅保留文本，工具全部关闭，已有授权和对话保持不变。
        </div>
        <div style={styles.actions}>
          <button type="button" style={styles.secondaryBtn} disabled={!!busy} onClick={()=>installText("file")}>选择清单或 ZIP</button>
          <button type="button" style={styles.secondaryBtn} disabled={!!busy} onClick={()=>installText("folder")}>选择模板文件夹</button>
        </div>
      </details>}
      <section aria-label={`${noun}列表`} data-testid={segment === "expert" ? "expert-zone" : "scene-zone"}>
        {!loaded && <div role="status" style={styles.empty}>{state.connectionState === "connected" ? "正在读取模板…" : "连接本机服务后可查看模板。"}</div>}
        {loaded && results.length === 0 && <div style={styles.empty} role="status">
          {term ? <>没有匹配的{noun}。{(segment === "scene" ? experts : scenes).length > 0 &&
            <button type="button" style={styles.linkBtn} onClick={() => setFilter(segment === "scene" ? "expert" : "scene")}>
              查看匹配的{segment === "scene" ? "专家" : "场景"}
            </button>}
          </> : segment === "expert" ? <span data-testid="expert-empty">{EXPERT_EMPTY_COPY}</span> : "暂无场景，可以新建一个。"}
        </div>}
        <ul style={styles.list}>
          {results.map(p => {
            const isActive = activePackId === p.id
            const copy = sceneCopy(p)
            const user = isUserPack(p)
            const expert = isExpertPack(p)
            const actions = expert ? expertCardActions(p) : null
            const info = expert && expertInfo[p.id]
            const usageLine = info ? formatUsageLine(info.spawn_count, info.last_spawn_at) : null
            const meeting = p.id === "meeting-minutes"
            return (
              <li key={p.id} style={{
                ...styles.item,
                ...(meeting ? styles.meetingCard : null),
                ...(isActive ? styles.itemActive : null),
              }}>
                <div style={styles.row}>
                  <strong style={styles.name}>{p.name}</strong>
                  <span style={styles.meta}>{user ? "我的" : p.origin === "installed" ? "已安装" : "内置"}{isActive && " · 使用中"}</span>
                </div>
                {(p.description || copy?.suitable) && <div style={styles.desc}>{p.description || copy?.suitable}</div>}
                {meeting && <div style={styles.hint}>应用后打开会议工作台，录音需手动开始。</div>}
                {packNeedsTrustPhrase(p) && <div style={styles.blocked}>
                  将持久写入全局安全配置{p.trust_skip_l2 ? "（含跳过 L2 / 三旗巡航）" : ""}。退出、切换或删除模板时会尝试恢复。
                </div>}
                {p.disabled && <div style={styles.blocked}>已停用，无法应用或派出。</div>}
                {p.apply_blocked && <div style={styles.blocked}>{p.apply_blocked}</div>}
                <div style={styles.actions}>
                  {isActive ? null
                    : (!expert || actions?.includes("apply")) && <button type="button" style={styles.primaryBtn}
                      disabled={!!busy || !!p.apply_blocked || !!p.disabled || !state.activeThreadId}
                      onClick={() => requestApply(p)}>
                      {busy === p.id ? "应用中…" : "用于本对话"}
                    </button>}
                  {meeting && <button type="button" style={styles.secondaryBtn} onClick={openMeetingWorkbench}>打开会议工作台</button>}
                  {actions?.includes("view") && <button type="button" style={styles.secondaryBtn} onClick={() => openViewEditor(p)} disabled={!!busy}>查看</button>}
                  {(!expert ? user : actions?.includes("edit")) && <button type="button" style={styles.secondaryBtn} onClick={() => openEditEditor(p)} disabled={!!busy}>编辑</button>}
                  {(!expert ? !user : actions?.includes("clone")) && <button type="button" style={styles.secondaryBtn} onClick={() => openCloneEditor(p)} disabled={!!busy}>另存为我的</button>}
                  {actions?.includes("enable") && <button type="button" style={styles.primaryBtn} onClick={() => togglePackDisabled(p)} disabled={!!busy}>
                    {busy === "toggle-disabled" ? "处理中…" : "启用"}
                  </button>}
                </div>
                <details>
                  <summary style={styles.summary}>{user ? "详情与管理" : "使用范围"}</summary>
                  {copy?.suitable && <div style={styles.desc}>适合 · {copy.suitable}</div>}
                  {copy?.unsuitable && <div style={styles.desc}>不适合 · {copy.unsuitable}</div>}
                  {copy?.tools && <div style={styles.toolsLine}>模板工具 · {copy.tools}</div>}
                  {!!(p.skill_refs?.length || p.mcp_servers?.length) &&
                    <div style={styles.toolsLine}>技能 {p.skill_refs?.length || 0} · MCP {p.mcp_servers?.length || 0}</div>}
                  {expert && <div style={styles.toolsLine} data-testid={`expert-effective-${p.id}`}>
                    {info ? formatEffectiveToolsLine(info.effective_tools) : "子任务工具范围尚未确认"}
                  </div>}
                  {usageLine && <div style={styles.toolsLine} title="按子任务角色名称匹配，可能存在误差">{usageLine}</div>}
                  {nativeTemplates && p.origin === "installed" && <div style={styles.actions}>
                    {!actions?.includes("view") && <button type="button" style={styles.secondaryBtn}
                      onClick={() => openViewEditor(p)} disabled={!!busy}>查看提示词</button>}
                    <button type="button" style={styles.secondaryBtn} onClick={()=>uninstallText(p)}
                      disabled={!!busy || !p.pack_revision || isActive}>{isActive ? "使用中，退出后可卸载" : "卸载本机副本"}</button>
                  </div>}
                  <div style={styles.meta}>{p.channel} · v{p.version}</div>
                  {user && <div style={styles.actions}>
                    {actions?.includes("disable") && <button type="button" style={styles.secondaryBtn} onClick={() => togglePackDisabled(p)} disabled={!!busy}>
                      {busy === "toggle-disabled" ? "处理中…" : "停用"}
                    </button>}
                    {(!expert || actions?.includes("delete")) && <button type="button" style={{ ...styles.secondaryBtn, color: tokens.danger }} onClick={() => deleteUserPack(p)} disabled={!!busy}>删除</button>}
                  </div>}
                </details>
              </li>
            )
          })}
        </ul>
      </section>
      {segment === "expert" && (
        <details style={styles.distillCard} data-testid="distill-card">
          <summary style={styles.summary}>从对话归纳专家{distillStatus?.armed ? " · 已开启队列" : ""}</summary>
          <div style={styles.hint}>
            从当前对话归纳一份专家草稿（名称 / 提示词 / 保守工具建议 / 对话证据）。
            正文先自动脱敏；{DISTILL_LLM_NOTICE}。草稿只在面板里等你看，不会自动保存。
          </div>
          <div style={{ display: "flex", gap: 6, flexWrap: "wrap", marginTop: 4 }}>
            <button
              type="button"
              style={styles.primaryBtn}
              onClick={requestDistill}
              disabled={!!busy}
              data-testid="distill-entry-btn"
            >
              {busy === "distill" ? "归纳中…" : DISTILL_ENTRY_LABEL}
            </button>
            <button
              type="button"
              style={styles.secondaryBtn}
              onClick={armDistill}
              disabled={!!busy || !state.activeThreadId}
              title="加入空闲续跑队列（默认关闭；仅存任务指针与消息 id）"
            >
              {busy === "distill-arm" ? "加入中…" : "排队空闲续跑"}
            </button>
            <button
              type="button"
              style={styles.secondaryBtn}
              onClick={requestDistillAll}
              disabled={!!busy}
              title="先核对对话范围，再分批归纳专家"
              data-testid="distill-all-entry-btn"
            >
              {busy === "distill-all" ? "归纳中…" : DISTILL_ALL_ENTRY_LABEL}
            </button>
          </div>
          {nativePolicy && !distillAllConfirm && (busy === "distill" || busy === "distill-drain" || busy === "distill-all") &&
            <button type="button" style={styles.linkBtn} onClick={cancelDistill}>停止归纳</button>}
          {/* #418: 扫描期 per-batch 进度 — 一行文字，回包/失败即清 */}
          {distillAllProgress ? (
            <div style={styles.toolsLine} data-testid="distill-all-progress">
              {distillAllProgressLine(distillAllProgress)}
            </div>
          ) : null}
          {/* #411: 全历史草稿队列 — 极薄上一份/下一份，逐份审阅；保存仍手动 */}
          {distillAllQueue && distillAllQueue.drafts.length > 0 ? (
            <div style={styles.toolsLine} data-testid="distill-all-queue">
              <div>
                {distillAllQueueLine({
                  index: distillAllQueue.index,
                  total: distillAllQueue.drafts.length,
                  conflicts_with: distillAllQueue.drafts[distillAllQueue.index]?.conflicts_with,
                })}
              </div>
              <div style={{ display: "flex", gap: 6, flexWrap: "wrap", marginTop: 4 }}>
                <button
                  type="button"
                  style={styles.linkBtn}
                  onClick={() => gotoDistillAllDraft(-1)}
                  disabled={distillAllQueue.index <= 0}
                >
                  ← 上一份
                </button>
                <button
                  type="button"
                  style={styles.linkBtn}
                  onClick={() => gotoDistillAllDraft(1)}
                  disabled={distillAllQueue.index >= distillAllQueue.drafts.length - 1}
                >
                  下一份 →
                </button>
                <button
                  type="button"
                  style={styles.linkBtn}
                  onClick={() => setDistillAllQueue(null)}
                  title="关闭队列（已保存的专家不受影响；未审草稿本就重启即丢）"
                >
                  关闭队列
                </button>
              </div>
            </div>
          ) : null}
          {/* armed 队列状态行：默认 off 可见；续跑=一次手点一条 */}
          <div style={styles.toolsLine} data-testid="distill-status-line">
            {distillStatus ? distillStatusLine(distillStatus) : "空闲续跑队列：读取中…"}
          </div>
          <div style={{ display: "flex", gap: 6, flexWrap: "wrap", marginTop: 2 }}>
            <button
              type="button"
              style={styles.secondaryBtn}
              onClick={drainDistill}
              disabled={!!busy || !distillStatus?.armed || distillStatus.queue_len <= 0}
              title="归纳队列中的 1 条（不会批量）"
            >
              {busy === "distill-drain" ? "续跑中…" : DISTILL_DRAIN_LABEL}
            </button>
            {distillStatus?.armed ? (
              <button
                type="button"
                style={styles.secondaryBtn}
                onClick={disarmDistill}
                disabled={!!busy}
              >
                {DISTILL_DISARM_LABEL}
              </button>
            ) : null}
          </div>
          <div style={{ ...styles.hint, marginBottom: 0, marginTop: 4 }}>{distillRestartNote}</div>
        </details>
      )}
      <div style={styles.actions}>
        <button type="button" style={styles.linkBtn} onClick={openSkills}>管理技能</button>
        {!meetingPack && <button type="button" style={styles.linkBtn} onClick={openMeetingWorkbench}>打开会议工作台</button>}
        {!nativePolicy && <button type="button" style={styles.linkBtn} onClick={openSettings}>网络扫描目标 / 本对话授权 → 设置</button>}
      </div>
      <details style={styles.directory}>
        <summary style={styles.summary}>本机能力 · 影响所有对话</summary>
        {nativePolicy ? <NativeWorkspaceSwitch
          workspace={modules["devsec-workspace"]}
          revision={state.connectionState === "connected" && state.configRevision === moduleRevision ? moduleRevision : undefined}
          busy={!!busy}
          request={(enabled, revision) => {
            if (busyRef.current || state.connectionState !== "connected" || revision !== state.configRevision) return
            setBusy("modules")
            sendAction({type:"modules.set_enabled",module:"devsec-workspace",enabled,config_revision:revision})
            flash(enabled ? "请在桌面「工作资源 → 程序与工具」核对恢复请求。" : "正在停用工作区请求…")
          }}
          refresh={readModules}
        /> : <>
        <div style={styles.hint}>开启后仍需满足对话的工具限制与授权要求。</div>
        <ShellProvisionRow view={shellProvision} onOpenProfile={() => dispatch({ type: "OPEN_SETTINGS_SECTION", section: "integrations" })} />
        {(["appsec", "devsec-workspace", "netsec"] as const).map((mod) =>
          modules[mod] && modules[mod].enabled !== true ? (
            <div key={mod} style={styles.banner}>
              未开启：{moduleLabel[mod] || mod}
              <button type="button" style={styles.primaryBtn} onClick={() => enableModule(mod)}>
                开启
              </button>
            </div>
          ) : modules[mod]?.enabled === true ? (
            <div key={mod} style={styles.modOn}>
              ✓ {moduleLabel[mod] || mod}
            </div>
          ) : null,
        )}
        </>}
      </details>

      {/* #411: 全历史归纳一次性确认（N 条摘要发 LLM 必须写明 + 排除项） */}
      {distillAllConfirm && (
        <div
          style={styles.modalOverlay}
          role="dialog"
          aria-modal="true"
          aria-label={DISTILL_ALL_ENTRY_LABEL}
        >
          <div style={styles.modal}>
            <div style={styles.modalTitle}>{DISTILL_ALL_ENTRY_LABEL}？</div>
            {review ? (
              <div style={styles.modalP}>
                <strong>已选 {review.selected} / {distillAllConfirm.eligible} 条对话</strong>
                <p>发送给本机模型的材料包括 {distillAllConfirm.with_digest} 条脱敏摘要，其余取最近消息的脱敏摘录。最多生成 5 份草稿，请逐份核对引文后手动保存。</p>
                <div>预计调用 {review.estimated_calls} 次，输出上限 {review.output_tokens.toLocaleString()} tokens。最多运行 15 分钟。</div>
                {review.duplicate && <p role="alert">已归纳过相同内容。重新生成会再次调用模型。</p>}
                <div style={{display:"flex",alignItems:"center",gap:8,marginTop:8}}>
                  <button style={styles.linkBtn} disabled={!!busy || !review.omit.length} onClick={() => changeSelection(review.page, [])}>全选所有页</button>
                  <button style={styles.linkBtn} disabled={!!busy || !review.selected} onClick={() => changeSelection(review.page, Array.from({length:distillAllConfirm.eligible},(_,i)=>i))}>清空选择</button>
                </div>
                <div style={{display:"grid", gap:6, maxHeight:166,overflowY:"auto", margin:"6px 0"}}>
                  {review.items.map(({index,title,indexed}) => (
                    <label key={index} style={{display:"flex", gap:6, alignItems:"center"}}>
                      <input type="checkbox" checked={!review.omit.includes(index)} disabled={!!busy} onChange={e=>changeSelection(review.page, e.target.checked ? review.omit.filter(i=>i!==index) : [...review.omit,index])}/>
                      <span style={{flex:1,overflow:"hidden",textOverflow:"ellipsis",whiteSpace:"nowrap"}}>{title || "未命名对话"}</span>
                      <span>{indexed?"摘要":"摘录"}</span>
                    </label>
                  ))}
                </div>
                {review.pages > 1 && <div style={{display:"flex",gap:8,alignItems:"center"}}>
                  <button style={styles.linkBtn} disabled={!!busy || !review.page} onClick={()=>changeSelection(review.page-1, review.omit)}>上一页</button>
                  {review.page + 1} / {review.pages}
                  <button style={styles.linkBtn} disabled={!!busy || review.page+1>=review.pages} onClick={()=>changeSelection(review.page+1, review.omit)}>下一页</button>
                </div>}
                {review.selected<2 && <p>至少选择两条对话，或改从当前对话归纳。</p>}
              </div>
            ) : <p style={styles.modalP}>{distillAllConfirmBody(distillAllConfirm)}</p>}
            <div style={{ ...styles.modalP, display: "grid", gap: 8, margin: "8px 0" }}>
              <label style={{ fontSize: 12 }}>
                只看最近：
                <select
                  value={distillAllConfirm.since}
                  onChange={(e) => recountDistillAll(e.target.value, distillAllConfirm.keyword)}
                  disabled={busy === "distill-all"}
                  style={{ marginLeft: 6 }}
                >
                  <option value="all">全部历史</option>
                  <option value="7">近 7 天</option>
                  <option value="30">近 30 天</option>
                  <option value="90">近 90 天</option>
                </select>
              </label>
              <label style={{ fontSize: 12 }}>
                排除关键词（命中标题或{review?"消息":"首末问"}的对话不参与）：
                <input
                  style={styles.input}
                  value={distillAllConfirm.keyword}
                  onChange={(e) =>
                    setDistillAllConfirm({ ...distillAllConfirm, keyword: e.target.value })
                  }
                  onBlur={() =>
                    recountDistillAll(distillAllConfirm.since, distillAllConfirm.keyword)
                  }
                  placeholder="如：会议、测试"
                  disabled={busy === "distill-all"}
                />
              </label>
            </div>
            <div style={styles.modalActions}>
              <button
                type="button"
                style={styles.secondaryBtn}
                onClick={cancelDistill}
              >
                取消
              </button>
              <button
                type="button"
                style={styles.primaryBtn}
                onClick={startDistillAll}
                disabled={busy === "distill-all" || distillAllConfirm.eligible <= 0 || (review && review.selected < 2)}
                data-testid="distill-all-start-btn"
              >
                {busy === "distill-all" ? "统计中…" : review?.duplicate ? "确认再次归纳" : "开始归纳"}
              </button>
            </div>
          </div>
        </div>
      )}

      {/* Trust single-holder conflict: one-click unlock + apply */}
      {trustConflict && (
        <div
          style={styles.modalOverlay}
          role="dialog"
          aria-modal="true"
          aria-label="Trust 已被其他对话占用"
        >
          <div style={styles.modal}>
            <div style={styles.modalTitle}>Trust 已被其他对话占用</div>
            <p style={styles.modalP}>
              全局 Trust 同时只能由一个对话持有。下列对话仍挂着 Trust 场景（对话结束不会自动释放）：
            </p>
            <ul style={{ ...styles.modalP, margin: "8px 0", paddingLeft: 18 }}>
              {trustConflict.holders.map((h) => (
                <li key={h.id}>
                  <strong>{h.alias || h.id}</strong>
                  {h.pack_id ? (
                    <span style={{ color: tokens.textMuted, fontSize: 11 }}> · {h.pack_id}</span>
                  ) : null}
                </li>
              ))}
            </ul>
            <p style={styles.modalP}>
              选择「解锁并用于本对话」将<strong>退出占用方场景</strong>（尽量恢复其应用前配置），再将「
              {trustConflict.packName}」应用到当前对话。
            </p>
            <p style={{ ...styles.modalP, color: tokens.warning, fontWeight: 600 }}>
              ⚠️ 这会移动全局安全配置的占用权；请确认占用方对话可以退出场景。
            </p>
            <div style={styles.modalActions}>
              <button
                type="button"
                style={styles.secondaryBtn}
                onClick={() => setTrustConflict(null)}
                disabled={!!busy}
              >
                取消
              </button>
              <button
                type="button"
                style={styles.primaryBtn}
                onClick={confirmTrustTakeover}
                disabled={!!busy}
              >
                {busy === trustConflict.packId ? "处理中…" : "解锁并用于本对话"}
              </button>
            </div>
          </div>
        </div>
      )}

      {/* Apply confirm modal */}
      {confirmPack && (
        <div style={styles.modalOverlay} role="dialog" aria-modal="true" aria-label="确认用于本对话">
          <div style={styles.modal}>
            <div style={styles.modalTitle}>将「{confirmPack.name}」用于本对话？</div>
            <p style={styles.modalP}>将{activePackId ? `替换「${currentName}」` : "切换通用助手的工作方式"}，可能改变本对话的提示词、技能、知识和可用工具。工作目录保持不变。</p>
            {confirmPack.kind === "expert" && <p style={styles.modalP}>专家将在本对话中回答，不会派出子任务。</p>}
            {confirmPack.id === "meeting-minutes" && <p style={styles.modalP}>随后打开会议工作台，录音需手动开始。</p>}
            {sceneCopy(confirmPack) ? (
              <>
                <p style={styles.modalP}>
                  <strong>适合：</strong>
                  {sceneCopy(confirmPack)!.suitable}
                </p>
                <p style={styles.modalP}>
                  <strong>不适合：</strong>
                  {sceneCopy(confirmPack)!.unsuitable}
                </p>
                <p style={styles.modalP}>
                  <strong>将会：</strong>
                  {sceneCopy(confirmPack)!.tools || "可随时退出模板。"}
                </p>
              </>
            ) : (
              <p style={styles.modalP}>
                {confirmPack.description || "可随时退出模板。"}
              </p>
            )}
            {packNeedsTrustPhrase(confirmPack) ? (
              <p style={{ ...styles.modalP, color: tokens.warning, fontWeight: 600 }}>
                ⚠️ Trust：此场景应用后会<strong>持久写入</strong>全局安全配置
                {confirmPack.trust_skip_l2
                  ? "（skip_l2 / 三旗 auto_approve_dangerous + enterprise + allow_all_schemes）"
                  : "（可能开启模块或 auto_approve）"}
                。
                <br />
                <strong>Trust ≠ 无人值守武装</strong>：不会开启桌面值守 grant；不能替代设置里「我了解风险」值守流程。
                退出场景会尽量恢复巡航旗。
              </p>
            ) : null}
            {packNeedsTrustPhrase(confirmPack) ? (
              <div style={{ marginTop: 10 }}>
                <label style={{ fontSize: 12, color: tokens.warning, fontWeight: 600, display: "block" }}>
                  请输入「{SECURITY_ARM_CONFIRM_PHRASE}」以确认写入巡航旗：
                </label>
                <input
                  type="text"
                  value={trustPhrase}
                  onChange={(e) => setTrustPhrase(e.target.value)}
                  placeholder={SECURITY_ARM_CONFIRM_PHRASE}
                  style={{
                    width: "100%",
                    marginTop: 6,
                    padding: "6px 8px",
                    fontSize: 13,
                    borderRadius: tokens.radiusSm,
                    border: `1px solid ${tokens.warning}`,
                    boxSizing: "border-box",
                  }}
                  autoComplete="off"
                />
              </div>
            ) : null}
            <div style={styles.modalActions}>
              <button
                type="button"
                style={styles.secondaryBtn}
                onClick={() => {
                  setConfirmPack(null)
                  setTrustPhrase("")
                  setStatus("")
                }}
              >
                取消
              </button>
              <button type="button" style={styles.primaryBtn} onClick={confirmApply} disabled={!!busy || (packNeedsTrustPhrase(confirmPack) && trustPhrase.trim() !== SECURITY_ARM_CONFIRM_PHRASE)}>
                用于本对话
              </button>
            </div>
          </div>
        </div>
      )}

      {/* Create / edit / view user scene or expert */}
      {editor && (
        <div
          style={styles.modalOverlay}
          role="dialog"
          aria-modal="true"
          aria-label={editor.readOnly ? "查看（只读）" : editor.id ? "编辑" : "新建"}
        >
          <div style={{ ...styles.modal, maxWidth: 360, maxHeight: "90vh", overflow: "auto" }}>
            <div style={styles.modalTitle}>
              {editor.readOnly
                ? `查看${editor.kind === "expert" ? "专家" : "场景"}（只读）`
                : editor.id
                  ? `编辑${editor.kind === "expert" ? "专家" : "场景"}`
                  : `新建${editor.kind === "expert" ? "专家" : "场景"}`}
            </div>
            {editor.readOnly ? (
              <div style={{ ...styles.hint, color: tokens.warning }}>
                只读：{editor.kind === "expert" ? "内置/已停用专家" : "内置/已停用场景"}
                不可直接修改；可「另存为我的」定制，或先在卡片上「启用」。
              </div>
            ) : null}
            {distillMeta ? (
              <div style={styles.distillBanner} data-testid="distill-banner">
                <div style={{ fontWeight: 650, fontSize: 11, marginBottom: 4 }}>
                  {distillSourceLabel(distillMeta)}
                </div>
                {distillMeta.source === "llm" ? null : (
                  <div style={styles.hint}>LLM 不可用或输出不可解析时给空草稿——本面板仍可手动创建专家。</div>
                )}
                {/* #411: 与已装专家重叠 — 覆盖/另存由用户裁决，不是静默去重 */}
                {distillMeta.conflicts_with ? (
                  <div style={{ ...styles.hint, color: tokens.warning, fontWeight: 600 }}>
                    与已装专家「{distillMeta.conflicts_with}」名字或工具面重叠——保存前请改名另存，或确认要覆盖心智。
                  </div>
                ) : null}
                {distillMeta.thread_ids && distillMeta.thread_ids.length > 0 ? (
                  <div style={styles.distillEvidenceLine}>
                    <span style={styles.copyLabel}>出处</span>
                    {distillMeta.thread_ids.map((id, i) => {
                      const name = state.threads?.find(t => t.id === id)?.alias
                      return <div key={id} title={id}>{i + 1} · {name || id}</div>
                    })}
                  </div>
                ) : null}
                {distillMeta.suitable_for.length > 0 ? (
                  <div style={styles.distillEvidenceLine}>
                    <span style={styles.copyLabel}>适合</span>
                    {distillMeta.suitable_for.join("；")}
                  </div>
                ) : null}
                {distillMeta.unsuitable_for.length > 0 ? (
                  <div style={styles.distillEvidenceLine}>
                    <span style={styles.copyLabelBad}>不适合</span>
                    {distillMeta.unsuitable_for.join("；")}
                  </div>
                ) : null}
                {distillMeta.evidence.length > 0 ? (
                  <div style={{ marginTop: 4 }}>
                    <div style={styles.distillEvidenceHead}>{distillMeta.from_all_history ? "各来源引文" : distillMeta.used_digest ? "对话摘要引文" : "对话摘录"}</div>
                    <ul style={{ margin: 0, paddingLeft: 16 }}>
                      {distillMeta.evidence.map((e, i) => (
                        <li key={i} style={styles.distillEvidenceLine}>
                          「{e.quote}」{e.hint ? <span style={{ color: tokens.textMuted }}> — {e.hint}</span> : null}
                        </li>
                      ))}
                    </ul>
                  </div>
                ) : null}
                <div style={{ ...styles.hint, marginBottom: 0, marginTop: 4 }}>
                  {distillMeta.notice}；{DISTILL_SUGGESTED_TOOLS_LABEL.split("（")[0]}见工具策略区（未预勾）。
                </div>
              </div>
            ) : null}
            <fieldset disabled={editor.readOnly} style={{ border: "none", margin: 0, padding: 0, minWidth: 0 }}>
            <label style={styles.fieldLabel}>{editor.kind === "expert" ? "专家" : "场景"}描述（可先写一句话，再 AI 生成）</label>
            <input
              style={styles.input}
              value={editor.description}
              onChange={(e) => setEditor({ ...editor, description: e.target.value })}
              placeholder="例如：授权渗透、确认 root，用 redteam 技能与 shell"
            />
            <div style={{ display: "flex", gap: 6, flexWrap: "wrap", marginTop: 6 }}>
              <button
                type="button"
                style={styles.linkBtn}
                onClick={() => requestAiSuggest("generate")}
                disabled={!!busy}
                title="根据描述生成 prompt 并推荐技能/MCP"
              >
                {busy === "suggest" ? "生成中…" : "AI 生成模板"}
              </button>
              <button
                type="button"
                style={styles.linkBtn}
                onClick={() => requestAiSuggest("recommend")}
                disabled={!!busy}
              >
                推荐技能/MCP
              </button>
              <button
                type="button"
                style={styles.linkBtn}
                onClick={() => requestAiSuggest("optimize")}
                disabled={!!busy}
                title="在已有 prompt 与勾选基础上优化文案"
              >
                优化 Prompt
              </button>
            </div>
            <label style={styles.fieldLabel}>名称</label>
            <input
              style={styles.input}
              value={editor.name}
              onChange={(e) => setEditor({ ...editor, name: e.target.value })}
              placeholder="例如：投研助手"
            />
            <label style={styles.fieldLabel}>System prompt</label>
            <textarea
              style={styles.textarea}
              value={editor.system_prompt_append}
              onChange={(e) => setEditor({ ...editor, system_prompt_append: e.target.value })}
              placeholder="助手的角色与输出要求…"
              rows={5}
            />
            {!editor.id && cloneToolsRef.current?.mode === "allowlist" ? (
              <label style={{ ...styles.checkRow, marginTop: 8 }}>
                <input
                  type="checkbox"
                  checked={editor.preserve_tools}
                  onChange={(e) => {
                    const on = e.target.checked
                    setEditor({
                      ...editor,
                      preserve_tools: on,
                      tools_mode: on ? "allowlist" : "unchanged",
                      tools_allow: on
                        ? [...(cloneToolsRef.current?.allow || [])]
                        : editor.tools_allow,
                    })
                  }}
                />
                <span>
                  <strong>保留原场景的工具限制</strong>
                  <span style={{ display: "block", fontSize: 10, color: tokens.textMuted }}>
                    不勾选则默认不额外限制工具（全工具面，仍受模块与 L2 约束）
                  </span>
                </span>
              </label>
            ) : null}
            <label style={styles.fieldLabel}>可用技能（应用时优先启用）</label>
            <div style={styles.checkList}>
              {skillOptions.length === 0 && <div style={styles.empty}>暂无技能，可先到 Skills 安装</div>}
              {skillOptions.map((s) => (
                <label key={s.name} style={styles.checkRow}>
                  <input
                    type="checkbox"
                    checked={editor.skill_ids.includes(s.name)}
                    onChange={() => toggleSkill(s.name)}
                  />
                  <span>
                    <strong>{s.name}</strong>
                    {s.description ? (
                      <span style={{ color: tokens.textMuted, display: "block", fontSize: 10 }}>
                        {s.description.slice(0, 80)}
                      </span>
                    ) : null}
                  </span>
                </label>
              ))}
            </div>
            <label style={styles.fieldLabel}>知识库（应用时写入本对话；manual 模式）</label>
            <div style={styles.checkList}>
              {(state.knowledgeDocs || []).length === 0 && (
                <div style={styles.empty}>暂无知识文档，可到「知识」面板导入</div>
              )}
              {(state.knowledgeDocs || []).map((d: { name: string; title?: string; description?: string }) => (
                <label key={d.name} style={styles.checkRow}>
                  <input
                    type="checkbox"
                    checked={editor.knowledge_ids.includes(d.name)}
                    onChange={() => toggleKnowledge(d.name)}
                  />
                  <span>
                    <strong>{d.title || d.name}</strong>
                    {d.description ? (
                      <span style={{ color: tokens.textMuted, display: "block", fontSize: 10 }}>
                        {d.description.slice(0, 80)}
                      </span>
                    ) : null}
                  </span>
                </label>
              ))}
            </div>
            <label style={styles.fieldLabel}>可用 MCP（应用时仅暴露这些；与工具白名单正交）</label>
            <div style={styles.checkList}>
              {mcpOptions.length === 0 && <div style={styles.empty}>暂无已配置 MCP，可到设置添加</div>}
              {mcpOptions.map((s) => (
                <label key={s.name} style={styles.checkRow}>
                  <input
                    type="checkbox"
                    checked={editor.mcp_server_ids.includes(s.name)}
                    onChange={() => toggleMcp(s.name)}
                  />
                  <span>
                    <strong>{s.name}</strong>
                    <span style={{ color: tokens.textMuted, fontSize: 10, marginLeft: 6 }}>
                      {s.status || (s.enabled === false ? "disabled" : "")}
                    </span>
                  </span>
                </label>
              ))}
            </div>
            <label style={styles.fieldLabel}>工具策略</label>
            <label style={styles.checkRow}>
              <input
                type="radio"
                name="tools_mode"
                checked={editor.tools_mode === "unchanged" && !editor.preserve_tools}
                onChange={() =>
                  setEditor({ ...editor, tools_mode: "unchanged", preserve_tools: false })
                }
              />
              <span>不额外限制（默认；模型仍可见本机已暴露的工具）</span>
            </label>
            <label style={styles.checkRow}>
              <input
                type="radio"
                name="tools_mode"
                checked={editor.tools_mode === "allowlist" || editor.preserve_tools}
                onChange={() => setEditor({ ...editor, tools_mode: "allowlist" })}
              />
              <span>{nativeTemplates ? "仅允许勾选的工具，留空则全部关闭" : "仅允许勾选的工具（可收窄专业面）"}</span>
            </label>
            {(editor.tools_mode === "allowlist" || editor.preserve_tools) && (
              <div style={styles.checkList}>
                {distillMeta && distillMeta.suggested_tools.length > 0 ? (
                  <div style={{ marginBottom: 6 }}>
                    <div style={{ fontSize: 10, fontWeight: 600, color: tokens.accent, marginBottom: 2 }}>
                      {DISTILL_SUGGESTED_TOOLS_LABEL}
                    </div>
                    {distillMeta.suggested_tools.map((tn) => (
                      <label key={tn} style={styles.checkRow}>
                        <input
                          type="checkbox"
                          checked={editor.tools_allow.includes(tn)}
                          onChange={() => toggleToolAllow(tn)}
                          disabled={editor.preserve_tools}
                        />
                        <span style={{ fontFamily: tokens.fontMono, fontSize: 11 }}>{tn}</span>
                      </label>
                    ))}
                  </div>
                ) : null}
                {SCENE_TOOL_GROUPS.map((g) => (
                  <div key={g.title} style={{ marginBottom: 6 }}>
                    <div
                      style={{
                        fontSize: 10,
                        fontWeight: 600,
                        color: g.highRisk ? tokens.warning : tokens.textMuted,
                        marginBottom: 2,
                      }}
                    >
                      {g.title}
                    </div>
                    {g.tools.map((tn) => (
                      <label key={tn} style={styles.checkRow}>
                        <input
                          type="checkbox"
                          checked={editor.tools_allow.includes(tn)}
                          onChange={() => toggleToolAllow(tn)}
                          disabled={editor.preserve_tools}
                        />
                        <span style={{ fontFamily: tokens.fontMono, fontSize: 11 }}>{tn}</span>
                      </label>
                    ))}
                  </div>
                ))}
              </div>
            )}
            <label style={{ ...styles.fieldLabel, color: tokens.warning }}>Trust（应用场景时写全局配置 · 选项 B）</label>
            <div style={{ ...styles.hint, marginBottom: 4 }}>
              仅「我的」场景。应用时<strong>持久写入</strong> 桌面端配置（auto_approve_*）；
              退出场景会尝试恢复。
              <strong> Trust skip_l2 / 三旗 ≠ 无人值守武装</strong>——不能替代设置里的值守短语与双勾选。
            </div>
            <label style={styles.checkRow}>
              <input
                type="checkbox"
                checked={editor.trust_skip_l2}
                onChange={(e) =>
                  setEditor({
                    ...editor,
                    trust_skip_l2: e.target.checked,
                    // skip_l2 implies full cruise flags
                    trust_auto_approve_dangerous: e.target.checked || editor.trust_auto_approve_dangerous,
                    trust_auto_approve_enterprise: e.target.checked || editor.trust_auto_approve_enterprise,
                    trust_allow_all_schemes: e.target.checked || editor.trust_allow_all_schemes,
                    trust_enable_modules: e.target.checked || editor.trust_enable_modules,
                  })
                }
              />
              <span>
                <strong>跳过 L2</strong>
                <span style={{ display: "block", fontSize: 10, color: tokens.textMuted }}>
                  写入三旗巡航（≠ 桌面值守）。应用时需输入「{SECURITY_ARM_CONFIRM_PHRASE}」
                </span>
              </span>
            </label>
            <label style={styles.checkRow}>
              <input
                type="checkbox"
                checked={editor.trust_enable_modules}
                onChange={(e) => setEditor({ ...editor, trust_enable_modules: e.target.checked })}
              />
              <span>
                <strong>自动开启模块</strong>
                <span style={{ display: "block", fontSize: 10, color: tokens.textMuted }}>
                  按工具面推导 shell / netsec / workspace，并切 enterprise profile
                </span>
              </span>
            </label>
            <label style={styles.checkRow}>
              <input
                type="checkbox"
                checked={editor.trust_auto_approve_dangerous}
                onChange={(e) =>
                  setEditor({ ...editor, trust_auto_approve_dangerous: e.target.checked })
                }
              />
              <span>写 auto_approve_dangerous</span>
            </label>
            <label style={styles.checkRow}>
              <input
                type="checkbox"
                checked={editor.trust_auto_approve_enterprise}
                onChange={(e) =>
                  setEditor({ ...editor, trust_auto_approve_enterprise: e.target.checked })
                }
              />
              <span>写 auto_approve_enterprise_tools</span>
            </label>
            <label style={styles.checkRow}>
              <input
                type="checkbox"
                checked={editor.trust_allow_all_schemes}
                onChange={(e) => setEditor({ ...editor, trust_allow_all_schemes: e.target.checked })}
              />
              <span>写 allow_all_schemes（协议解锁 / god-mode）</span>
            </label>
            {suggestNote ? <div style={{ ...styles.hint, marginTop: 8, color: tokens.accent }}>{suggestNote}</div> : null}
            {(editor.trust_skip_l2 ||
              editor.trust_auto_approve_dangerous ||
              editor.trust_auto_approve_enterprise ||
              editor.trust_allow_all_schemes) && (
              <div style={{ marginTop: 10 }}>
                <label style={{ fontSize: 12, color: tokens.warning, fontWeight: 600, display: "block" }}>
                  「保存并用于本对话」时输入「{SECURITY_ARM_CONFIRM_PHRASE}」：
                </label>
                <input
                  type="text"
                  value={editorTrustPhrase}
                  onChange={(e) => setEditorTrustPhrase(e.target.value)}
                  placeholder={SECURITY_ARM_CONFIRM_PHRASE}
                  style={{
                    width: "100%",
                    marginTop: 6,
                    padding: "6px 8px",
                    fontSize: 13,
                    borderRadius: tokens.radiusSm,
                    border: `1px solid ${tokens.warning}`,
                    boxSizing: "border-box",
                  }}
                  autoComplete="off"
                />
              </div>
            )}
            <div style={{ ...styles.hint, marginTop: 8 }}>
              AI 只预填，不会自动保存。启用 Trust 后，保存并应用会改动全局安全配置，需要输入确认短语。
            </div>
            </fieldset>
            {!editor.readOnly && activePackId && <p style={styles.modalP}>保存并应用将替换本对话中的「{currentName}」。</p>}
            {status && <div role="status" style={styles.status}>{status}</div>}
            <div style={{ ...styles.modalActions, flexWrap: "wrap" }}>
              <button
                type="button"
                style={styles.secondaryBtn}
                onClick={() => {
                  setEditor(null)
                  setSuggestNote("")
                  setDistillMeta(null)
                  cloneToolsRef.current = null
                }}
                disabled={busy === "save" || busy === "save-apply"}
              >
                {editor.readOnly ? "关闭" : "取消"}
              </button>
              {!editor.readOnly && (
                <>
                  <button type="button" style={styles.secondaryBtn} onClick={() => saveEditor(false)} disabled={!!busy}>
                    {busy === "save" ? "保存中…" : "保存"}
                  </button>
                  <button type="button" style={styles.primaryBtn} onClick={() => saveEditor(true)} disabled={!!busy}>
                    {busy === "save-apply" ? "保存并应用…" : "保存并用于本对话"}
                  </button>
                </>
              )}
            </div>
          </div>
        </div>
      )}
    </div>
  )
}

const styles: Record<string, import("react").CSSProperties> = {
  wrap: { padding: "10px 14px 14px", fontSize: 13, fontFamily: tokens.font, color: tokens.text, lineHeight: 1.5, overflowWrap: "anywhere" },
  header: { display: "flex", alignItems: "center", flexWrap: "wrap", gap: 8 },
  current: { display: "flex", alignItems: "baseline", gap: 8, flex: "1 1 126px", minWidth: 0 },
  directory: { marginBottom: 8 },
  actions: { display: "flex", flexWrap: "wrap", gap: 6, alignItems: "center", marginBlock: 6 },
  search: { display: "flex", minWidth: 0, gap: 10, alignItems: "center" },
  summary: { cursor: "pointer", paddingBlock: 4, fontSize: 12, color: tokens.textSecondary },
  meetingCard: { background: tokens.bg },
  itemActive: { background: tokens.accentSoft, borderColor: tokens.accent },
  linkBtn: { border: "none", background: "transparent", color: tokens.accentText, cursor: "pointer", fontFamily: tokens.font, fontSize: 12, padding: "5px 2px", fontWeight: 500 },
  status: { fontSize: 12, color: tokens.accentText, marginBottom: 6 },
  segmentBar: { display: "flex", gap: 3, borderRadius: 11, padding: 3, background: tokens.bgMuted },
  segmentBtn: { flex: 1, fontSize: 13, fontWeight: 550, padding: "6px 0", border: "1px solid transparent", borderRadius: 9, background: "transparent", color: tokens.textSecondary, cursor: "pointer", fontFamily: tokens.font },
  segmentBtnActive: { background: tokens.bgElevated, borderColor: tokens.border, boxShadow: tokens.shadowSm, color: tokens.accentText },
  banner: {
    display: "flex",
    justifyContent: "space-between",
    alignItems: "center",
    gap: 8,
    padding: "6px 8px",
    background: tokens.warningSoft,
    borderRadius: 6,
    marginBottom: 6,
    fontSize: 11,
  },
  modOn: { fontSize: 11, color: tokens.textSecondary, marginBottom: 4 },
  hint: { fontSize: 12, color: tokens.textSecondary, marginBottom: 6, lineHeight: 1.5 },
  empty: { color: tokens.textSecondary, fontSize: 13, padding: "12px 0" },
  list: { listStyle: "none", margin: "12px 0 0", padding: 0, display: "grid", gridTemplateColumns: "repeat(auto-fit,minmax(min(265px,100%),1fr))", gap: 10, alignItems: "start" },
  item: { border: `1px solid ${tokens.border}`, borderRadius: 13, padding: "12px 13px 7px", background: tokens.bgElevated },
  row: { display: "flex", alignItems: "baseline", justifyContent: "space-between", gap: 8, marginBottom: 4 },
  name: { fontSize: 14, fontWeight: 600 },
  meta: { fontSize: 12, color: tokens.textMuted, flexShrink: 0 },
  desc: { fontSize: 13, color: tokens.textSecondary, marginBottom: 8 },
  copyLabel: { color: tokens.success, fontWeight: 700, marginRight: 4 },
  copyLabelBad: { color: tokens.warningText, fontWeight: 700, marginRight: 4 },
  toolsLine: { marginBlock: 6, fontSize: 12, color: tokens.textSecondary },
  blocked: { fontSize: 12, color: tokens.warningText, padding: 8, background: tokens.warningSoft, borderRadius: 8, marginBottom: 8 },
  primaryBtn: {
    fontSize: 12, fontWeight: 550, padding: "6px 10px", borderRadius: 9, border: "1px solid transparent",
    background: tokens.actionPrimary, color: tokens.actionInk, cursor: "pointer", fontFamily: tokens.font,
  },
  secondaryBtn: {
    fontSize: 12, padding: "6px 10px", borderRadius: 9, border: `1px solid ${tokens.border}`,
    background: tokens.bgElevated, color: tokens.text, cursor: "pointer", fontFamily: tokens.font,
  },
  modalOverlay: {
    position: "fixed",
    inset: 0,
    background: tokens.scrim,
    zIndex: 400,
    display: "flex",
    alignItems: "center",
    justifyContent: "center",
    padding: 16,
  },
  modal: {
    background: tokens.bgElevated,
    borderRadius: tokens.radiusLg,
    boxShadow: tokens.shadowLg,
    padding: 14,
    maxWidth: 390,
    maxHeight: "90dvh",
    boxSizing: "border-box",
    overflowY: "auto",
    width: "100%",
    fontFamily: tokens.font,
  },
  modalTitle: { fontWeight: 650, fontSize: 15, marginBottom: 8 },
  modalP: { fontSize: 13, color: tokens.textSecondary, lineHeight: 1.45, margin: "0 0 8px" },
  modalActions: { display: "flex", justifyContent: "flex-end", gap: 8, marginTop: 8 },
  fieldLabel: {
    display: "block",
    fontSize: 12,
    fontWeight: 600,
    color: tokens.textMuted,
    margin: "8px 0 4px",
  },
  input: {
    width: "100%",
    boxSizing: "border-box",
    fontSize: 12,
    padding: "6px 8px",
    borderRadius: 9,
    border: `1px solid ${tokens.border}`,
    fontFamily: tokens.font,
    background: tokens.bg,
    color: tokens.text,
  },
  textarea: {
    width: "100%",
    boxSizing: "border-box",
    fontSize: 12,
    padding: "6px 8px",
    borderRadius: 9,
    border: `1px solid ${tokens.border}`,
    fontFamily: tokens.font,
    background: tokens.bg,
    color: tokens.text,
    resize: "vertical" as const,
    minHeight: 88,
  },
  checkList: {
    maxHeight: 140,
    overflow: "auto",
    border: `1px solid ${tokens.border}`,
    borderRadius: 6,
    padding: 6,
    background: tokens.bg,
  },
  distillCard: {
    marginTop: 10,
    border: `1px solid ${tokens.border}`,
    borderRadius: tokens.radiusMd,
    padding: 8,
    background: tokens.bg,
    marginBottom: 8,
  },
  distillBanner: {
    border: `1px solid ${tokens.accent}`,
    borderRadius: 6,
    padding: 8,
    background: tokens.accentSoft,
    marginBottom: 8,
    fontSize: 10,
    lineHeight: 1.4,
  },
  distillEvidenceHead: { fontSize: 10, fontWeight: 650, color: tokens.textMuted },
  distillEvidenceLine: { fontSize: 10, color: tokens.textSecondary, lineHeight: 1.45 },
  checkRow: {
    display: "flex",
    gap: 8,
    alignItems: "flex-start",
    fontSize: 11,
    marginBottom: 6,
    cursor: "pointer",
  },
}
