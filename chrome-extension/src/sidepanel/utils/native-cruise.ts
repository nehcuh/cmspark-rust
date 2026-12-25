import { isDesktopBroadcast } from "../../shared/desktop-broadcast"
import {
  AUTOPILOT_ARM_PHRASE, COMPOSER_CRUISE_SLOTS, type ComposerCruiseSlot,
} from "../components/autopilot-tier"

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
  sites?: string[]
}>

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
    tools_enabled, remaining, sites, grant_version, action_class_v2,
  } = value as Partial<NativeCruise>
  if (!isCruiseTier(tier) || !isCruiseRevision(revision) ||
    !(pending === null || (isCruiseTier(pending) && isUpgrade(tier, pending))) ||
    typeof rawAvailable !== "boolean" || typeof tools_enabled !== "boolean" ||
    typeof expires_at !== "number" || !Number.isSafeInteger(expires_at) || expires_at < 0 || expires_at > 8.64e15 ||
    typeof remaining !== "number" || !Number.isSafeInteger(remaining) || remaining < 0 || remaining > 300 ||
    typeof reason !== "string" || reason.length > 512 ||
    (!rawAvailable && pending !== null) ||
    (tier === "off" ? expires_at !== 0 || remaining !== 0 :
      !tools_enabled || !rawAvailable || expires_at <= Date.now() || !remaining)) return
  const v2Policy = grant_version === 2 && action_class_v2 === true
  if (v2Policy) {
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
    ...(sites?.length ? { sites } : {}),
  }
}

export function refreshCruise() {
  void chrome.runtime.sendMessage({ type: "native.cruise.get", id: crypto.randomUUID() }).catch(() => {})
}

export function requestCruise(
  current: NativeCruise,
  tier: ComposerCruiseSlot,
  phrase: string,
  signal: AbortSignal,
  siteText = "",
): Promise<NativeCruise> {
  const up = isUpgrade(current.tier, tier)
  if (up && !isV2CruisePolicy(current)) {
    return Promise.reject(new Error("当前桌面端未协商 ActionClass v2 分级巡航，请升级桌面端后再开启。"))
  }
  const sites = up && siteText.trim() ? siteText.trim().split(/\s+/) : []
  if (up && !isCruiseSites(sites)) {
    return Promise.reject(new Error("请填写 1 至 8 个完整 HTTPS 站点，用空格分隔，不含路径、斜线或通配符。"))
  }
  if (signal.aborted || (current.tier !== "off" && Date.now() >= current.expires_at)) {
    return Promise.reject(new Error("授权状态已变化，请刷新后再试。"))
  }
  if (up && (!current.available || current.pending || phrase.trim() !== AUTOPILOT_ARM_PHRASE)) {
    return Promise.reject(new Error("请核对当前连接和确认短语。"))
  }
  return new Promise((resolve, reject) => {
    const id = crypto.randomUUID()
    const frame = {
      type: "native.cruise.set", id, tier, expected_revision: current.revision, user_gesture: true,
      ...(up ? { confirmation_phrase: phrase.trim() } : {}),
      ...(sites.length ? {sites} : {}),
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
            (up ? receipt.tier !== current.tier || receipt.pending !== tier : receipt.tier !== tier || receipt.pending !== null)) {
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
