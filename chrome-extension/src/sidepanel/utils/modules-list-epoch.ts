/** Orders modules.list replies from scene, settings, and manual refresh. */

let issued = 0
let floor = 0
let retireEpoch = 0
const retiredAt = new Map<string, number>()
let currentMessage: object | null = null
let epochAtMessage = 0

function parseModulesListId(id: unknown): number | null {
  if (typeof id !== "string") return null
  const match = /^modules-list-(\d+)$/.exec(id)
  if (!match) return null
  const generation = Number(match[1])
  if (!Number.isSafeInteger(generation) || generation < 1) return null
  return generation
}

export function issueModulesListId(): string {
  issued += 1
  return `modules-list-${issued}`
}

/** Lists issued at or before this moment cannot paint over a newer profile. */
export function retireIssuedModulesLists(): void {
  floor = issued
}

/** Remember the retirement epoch before either listener settles this object. */
export function observeProfileMessage(message: object): void {
  if (currentMessage === message) return
  currentMessage = message
  epochAtMessage = retireEpoch
}

export function retireProfileSwitch(id: string): void {
  if (!id || retiredAt.has(id)) return
  retireEpoch += 1
  retiredAt.set(id, retireEpoch)
}

/** True only when this id was retired by an earlier message, not by the other listener of this one. */
export function profileSwitchRetired(id: unknown): boolean {
  if (typeof id !== "string" || !id) return false
  const at = retiredAt.get(id)
  return at != null && at <= epochAtMessage
}

/** Null for a missing id, a foreign id, or one already retired. */
export function modulesListGeneration(id: unknown): number | null {
  const generation = parseModulesListId(id)
  if (generation == null || generation <= floor) return null
  return generation
}
