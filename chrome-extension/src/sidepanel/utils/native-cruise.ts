import { isDesktopBroadcast } from "../../shared/desktop-broadcast"
import { refersToCurrentPage } from "../../utils/web-request"
import {
  AUTOPILOT_ARM_PHRASE, COMPOSER_CRUISE_SLOTS, type ComposerCruiseSlot,
} from "../components/autopilot-tier"

export type CruiseScope = { kind: "all_supported" } | { kind: "sites"; sites: string[] }

/** A live, socket-scoped grant. Never put it in LLMConfig, the settings draft or extension storage. */
export type NativeCruise = Readonly<{
  tier: ComposerCruiseSlot
  pending: ComposerCruiseSlot | null
  expires_at: number
  revision: string
  reason: string
  available: boolean
  tools_enabled: boolean
  remaining: number
  grant_version?: number
  action_class_v2?: boolean
  cruise_scope_v1?: boolean
  confirm_each_v1?: boolean
  pending_each?: boolean
  scope?: CruiseScope
  pending_scope?: CruiseScope
  /** Site-only desktop versions, before scope negotiation. */
  sites?: string[]
}>

export type PageRecovery = "checking" | "update" | "pending" | "unavailable"

/** An older background worker can relay a new desktop snapshot while silently
 * dropping native_text_only. Require both ends before offering either action. */
export function currentPagePermission(status: NativeCruise | undefined, mode: string, text: string,
  workerSupportsEach: boolean | undefined): NativeCruise | PageRecovery | undefined {
  if ((mode !== "local" && mode !== "unknown") || status?.tools_enabled || !refersToCurrentPage(text)) return
  if (status?.pending) return "pending"
  if (workerSupportsEach === undefined) return "checking"
  if (!workerSupportsEach || !status?.confirm_each_v1 || mode === "unknown") return "update"
  if (!status.available) return "unavailable"
  return status
}

export function isV2CruisePolicy(
  status: Pick<NativeCruise, "grant_version" | "action_class_v2"> | undefined,
): boolean {
  return status?.grant_version === 2 && status?.action_class_v2 === true
}

export function isCruiseSites(sites: unknown): sites is string[] {
  return Array.isArray(sites) && sites.length > 0 && sites.length <= 8 &&
    new Set(sites).size === sites.length && sites.every(site => {
      if (typeof site !== "string" || site.length > 255 || !site.startsWith("https://") || site.includes("*")) return false
      try { return new URL(site).origin === site } catch { return false }
    })
}

/** Accept pasted addresses, but only display and transmit their canonical HTTPS origins. */
export function parseCruiseSites(text: string): string[] | undefined {
  const origins = new Set<string>()
  for (const input of text.split(/[\s,，]+/).filter(Boolean)) {
    if (/^[/?#]|[\\*]/.test(input)) return
    try {
      const url = new URL(input.includes("://") ? input : "https://" + input)
      if (url.protocol !== "https:" || url.username || url.password) return
      origins.add(url.origin)
    } catch { return }
  }
  const sites = [...origins]
  return isCruiseSites(sites) ? sites : undefined
}

export function isCruiseScope(value: unknown): value is CruiseScope {
  if (!value || typeof value !== "object" || Array.isArray(value)) return false
  const count = Object.keys(value).length
  const { kind, sites } = value as Record<string, unknown>
  return kind === "all_supported" ? count === 1 : kind === "sites" && count === 2 && isCruiseSites(sites)
}

function covers(current: CruiseScope | undefined, next: CruiseScope) {
  return current?.kind === "all_supported" ||
    (current?.kind === "sites" && next.kind === "sites" && next.sites.every(site => current.sites.includes(site)))
}

export function scopeMatches(a?: CruiseScope, b?: CruiseScope) {
  return a && b ? covers(a,b) && covers(b,a) : a === b
}

export function requiresCruiseReview(current: NativeCruise, tier: ComposerCruiseSlot, scope?: CruiseScope) {
  return isUpgrade(current.tier,tier) || (!!scope && !covers(current.scope,scope))
}

export function isCruiseTier(value: unknown): value is ComposerCruiseSlot {
  return COMPOSER_CRUISE_SLOTS.some(tier => tier === value)
}
export function isCruiseRevision(value: unknown): value is string {
  return typeof value === "string" && /^[0-9a-f]{8}-(?:[0-9a-f]{4}-){3}[0-9a-f]{12}$/.test(value)
}

export function isUpgrade(current: ComposerCruiseSlot, next: ComposerCruiseSlot) {
  return COMPOSER_CRUISE_SLOTS.indexOf(next) > COMPOSER_CRUISE_SLOTS.indexOf(current)
}

export function readNativeCruise(value: unknown): NativeCruise | undefined {
  if (!value || typeof value !== "object") return
  const {
    tier, pending, expires_at, revision, reason, available: rawAvailable,
    tools_enabled, remaining, sites, grant_version, action_class_v2, cruise_scope_v1, scope, pending_scope,
    confirm_each_v1, pending_each,
  } = value as Partial<NativeCruise>
  if (!isCruiseTier(tier) || !isCruiseRevision(revision) ||
    !(pending === null || (isCruiseTier(pending) && pending !== "off")) ||
    typeof rawAvailable !== "boolean" || typeof tools_enabled !== "boolean" ||
    typeof expires_at !== "number" || !Number.isSafeInteger(expires_at) || expires_at < 0 || expires_at > 8.64e15 ||
    typeof remaining !== "number" || !Number.isSafeInteger(remaining) || remaining < 0 || remaining > 300 ||
    typeof reason !== "string" || reason.length > 512 ||
    (!rawAvailable && pending !== null) ||
    (tier === "off" ? expires_at !== 0 || remaining !== 0 :
      !tools_enabled || !rawAvailable || expires_at <= Date.now() || !remaining)) return
  const v2Policy = grant_version === 2 && action_class_v2 === true
  const each = v2Policy && confirm_each_v1 === true
  if ((confirm_each_v1 !== undefined && typeof confirm_each_v1 !== "boolean") ||
      (pending_each !== undefined && typeof pending_each !== "boolean") ||
      (pending_each && (!each || !rawAvailable || tier !== "off" || pending !== null ||
        tools_enabled || scope !== undefined || pending_scope !== undefined || sites?.length))) return
  const scoped = v2Policy && cruise_scope_v1 === true
  if (scoped) {
    if (sites !== undefined ||
      (tier === "off" ? scope !== undefined : !isCruiseScope(scope)) ||
      (pending === null ? pending_scope !== undefined : !isCruiseScope(pending_scope))) return
    if (pending && pending_scope && !isUpgrade(tier, pending) && covers(scope, pending_scope)) return
  } else if (scope !== undefined || pending_scope !== undefined || (pending && !isUpgrade(tier, pending))) {
    return
  } else if (v2Policy) {
    if (tier === "off") {
      if (sites !== undefined && !(Array.isArray(sites) && sites.length === 0)) return
    } else if (!isCruiseSites(sites)) {
      return
    }
  } else {
    // Legacy v1 desktop: still parse active/pending grants so the user can inspect and revoke
    // (`tier: "off"`), while forcing `available: false` so v2 upgrades are never offered.
    if (sites !== undefined && !(Array.isArray(sites) && sites.length === 0) && !isCruiseSites(sites)) {
      return
    }
  }
  return {
    tier,
    pending,
    expires_at,
    revision,
    reason,
    available: v2Policy ? rawAvailable : false,
    tools_enabled,
    remaining,
    ...(v2Policy ? { grant_version: 2, action_class_v2: true } : { action_class_v2: false }),
    ...(scoped ? { cruise_scope_v1: true } : {}),
    ...(each ? { confirm_each_v1:true, pending_each:pending_each === true } : {}),
    ...(scope ? { scope } : {}),
    ...(pending_scope ? { pending_scope } : {}),
    ...(sites?.length ? { sites } : {}),
  }
}

export function refreshCruise() {
  void chrome.runtime.sendMessage({ type: "native.cruise.get", id: crypto.randomUUID() }).catch(() => {})
}

export function requestCruise(
  current: NativeCruise,
  choice: ComposerCruiseSlot | "ask_each",
  phrase: string,
  signal: AbortSignal,
  input: string | CruiseScope = "",
): Promise<NativeCruise> {
  const ask = choice === "ask_each"
  const tier = ask ? "off" : choice
  if ((ask && (!current.confirm_each_v1 || !isV2CruisePolicy(current) || !current.available ||
      current.tier !== "off" || current.tools_enabled || current.pending || phrase || input)) ||
      (current.pending_each && choice !== "off")) {
    return Promise.reject(new Error("权限状态已变化，请重新核对。"))
  }
  const scope = typeof input === "string" ? undefined : input
  if (scope && (!current.cruise_scope_v1 || !isCruiseScope(scope) || tier === "off")) {
    return Promise.reject(new Error("网站范围无效，或桌面端需要更新。"))
  }
  const review = requiresCruiseReview(current,tier,scope)
  if (tier !== "off" && !isV2CruisePolicy(current)) {
    return Promise.reject(new Error("当前桌面端未协商 ActionClass v2 分级巡航，请升级桌面端后再开启。"))
  }
  const legacy = review && !scope
  const sites = legacy && typeof input === "string" ? parseCruiseSites(input) : undefined
  if (legacy && (current.cruise_scope_v1 || !sites)) {
    return Promise.reject(new Error("请指定 1 至 8 个 HTTPS 站点，或选择不限网站。"))
  }
  if (signal.aborted || (current.tier !== "off" && Date.now() >= current.expires_at)) {
    return Promise.reject(new Error("授权状态已变化，请刷新后再试。"))
  }
  if ((review && (!current.available || current.pending)) || (legacy && phrase.trim() !== AUTOPILOT_ARM_PHRASE)) {
    return Promise.reject(new Error(legacy ? "请核对当前连接和确认短语。" : "请先核对连接和待确认的申请。"))
  }
  return new Promise((resolve, reject) => {
    const id = crypto.randomUUID()
    const frame = ask ? {
      type: "native.cruise.ask_each", id, expected_revision: current.revision, user_gesture: true,
    } : {
      type: "native.cruise.set", id, tier, expected_revision: current.revision, user_gesture: true,
      ...(legacy ? { confirmation_phrase: phrase.trim(), sites } : {}),
      ...(scope ? { scope } : {}),
    }
    let timer: ReturnType<typeof setTimeout> | undefined
    const cleanup = () => {
      clearTimeout(timer)
      signal.removeEventListener("abort", cancel)
      chrome.runtime.onMessage.removeListener(receive)
    }
    const fail = (message: string) => { cleanup(); reject(new Error(message)) }
    const cancel = () => fail("已取消等待。")
    function receive(reply: any, sender: chrome.runtime.MessageSender) {
      if (!isDesktopBroadcast(sender) || reply?.id !== id) return
      if (reply.type === "error" && reply.family === "native.cruise") {
        fail(typeof reply.error === "string" && reply.error || "更改未生效，请重新核对。")
      } else if (reply.type === "native.cruise.status") {
        const receipt = readNativeCruise(reply)
        if (!receipt || receipt.revision === current.revision ||
            !!receipt.pending_each !== ask ||
            (review ? receipt.tier !== current.tier || receipt.pending !== tier : receipt.tier !== tier || receipt.pending !== null) ||
            (current.cruise_scope_v1 && (!receipt.cruise_scope_v1 ||
              !scopeMatches(receipt.pending_scope, review ? scope : undefined) ||
              !scopeMatches(receipt.scope, tier === "off" ? undefined : review ? current.scope : scope ?? current.scope)))) {
          return fail(receipt?.reason || "未确认所选档位，请重新核对。")
        }
        cleanup()
        resolve(receipt)
      }
    }
    signal.addEventListener("abort", cancel, { once: true })
    chrome.runtime.onMessage.addListener(receive)
    timer = setTimeout(() => fail("等待桌面回执超时，请重新核对当前档位。"), 8_000)
    const unavailable = () => fail("未收到桌面端回执，请检查连接。")
    try {
      // A successful worker response means delivery only. The UI renders
      // native.cruise.status, never an optimistic grant or a simulated approval.
      chrome.runtime.sendMessage(frame).then(ack => { if (ack?.ok !== true) unavailable() }, unavailable)
    } catch { unavailable() }
  })
}
