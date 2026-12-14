/** Where keyboard focus goes after a layer that stole it has gone. */

export type FocusChoice = "opener" | "fallback" | "none"

export function chooseFocusTarget(input: {
  openerVisible: boolean
  fallbackVisible: boolean
}): FocusChoice {
  if (input.openerVisible) return "opener"
  if (input.fallbackVisible) return "fallback"
  return "none"
}

/** A control the user can still tab to. Hidden, inert, or detached nodes are not. */
export function isVisibleFocusTarget(element: HTMLElement | null): element is HTMLElement {
  if (!element || element === document.body || element === document.documentElement) return false
  if (!element.isConnected) return false
  for (let node: HTMLElement | null = element; node; node = node.parentElement) {
    if (node.hidden || node.hasAttribute("inert")) return false
  }
  return element.getClientRects().length > 0
}

export function composerFocusTarget(): HTMLElement | null {
  const fields = document.querySelectorAll<HTMLElement>(".cm-composer-dock textarea")
  for (let index = 0; index < fields.length; index += 1) {
    const field = fields[index]
    if (field && isVisibleFocusTarget(field)) return field
  }
  return null
}

type FocusSlot = { opener: HTMLElement | null; fallback: HTMLElement | null }

let slot: FocusSlot | null = null

export function rememberFocusReturn(opener: HTMLElement | null, fallback: HTMLElement | null) {
  slot = { opener, fallback }
}

/** Focus the opener when it is still on screen, otherwise the fallback. Clears the slot. */
export function restoreFocusReturn(): HTMLElement | null {
  const current = slot
  slot = null
  if (!current) return null
  const choice = chooseFocusTarget({
    openerVisible: isVisibleFocusTarget(current.opener),
    fallbackVisible: isVisibleFocusTarget(current.fallback),
  })
  const target = choice === "opener" ? current.opener : choice === "fallback" ? current.fallback : null
  target?.focus()
  return target
}
