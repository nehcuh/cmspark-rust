import { AUTOPILOT_ARM_PHRASE } from "../sidepanel/components/autopilot-tier"
import { isCruiseRevision, isCruiseSites, isCruiseTier } from "../sidepanel/utils/native-cruise"
import { workspaceSenderAllowed } from "./workspace-sender"

/** Only the two top-level workspace entry points may request a cruise change.
 * The desktop validates the expected revision and performs the actual grant. */
export function forwardNativeCruise(
  message: Record<string, unknown>,
  sender: chrome.runtime.MessageSender | undefined,
  extensionId: string,
  client?: {
    isNativeDesktop(): boolean
    supportsV2Cruise?(): boolean
    supportsV2Capability?(cap: string): boolean
    send(frame: object): boolean
  },
): { ok: boolean } {
  if (!workspaceSenderAllowed(sender, extensionId) || !client?.isNativeDesktop()) return { ok: false }
  const { type, id, tier, expected_revision, confirmation_phrase } = message
  if (typeof id !== "string" || !/^[A-Za-z0-9:_-]{1,100}$/.test(id)) return { ok: false }
  if (type === "native.cruise.get" && Object.keys(message).length === 2) return { ok: client.send({ type, id }) }
  const phrase = Object.hasOwn(message, "confirmation_phrase")
  const scoped = Object.hasOwn(message, "sites")
  if (phrase ? (!scoped || !isCruiseSites(message.sites)) : scoped) return { ok: false }
  if (type !== "native.cruise.set" || message.user_gesture !== true || !isCruiseTier(tier) ||
      !isCruiseRevision(expected_revision) || (phrase && (tier === "off" || confirmation_phrase !== AUTOPILOT_ARM_PHRASE)) ||
      Object.keys(message).length !== (phrase ? 7 : 5)) return { ok: false }
  // Preserve revocation (`tier === "off"`) on v1 hosts, but refuse forwarding any
  // non-off cruise request unless BOTH `action_class_v2` and `receipt_v2` were negotiated.
  if (tier !== "off") {
    const v2Cruise = typeof client.supportsV2Cruise === "function"
      ? client.supportsV2Cruise()
      : (typeof client.supportsV2Capability === "function" ? client.supportsV2Capability("action_class_v2") : false)
    if (!v2Cruise) return { ok: false }
  }
  return { ok: client.send({
    type, id, tier, expected_revision, user_gesture: true,
    ...(phrase ? { confirmation_phrase } : {}),
    ...(scoped ? { sites: message.sites } : {}),
  }) }
}
