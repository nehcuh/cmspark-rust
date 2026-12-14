/**
 * Authoritative desktop capture guard shared by sidepanel/voice publishers,
 * the generated meeting capture bundle, and background automatic-close checks.
 *
 * Desktop capture (getDisplayMedia) and automatic task-tab close.
 *
 * MediaTrackSettings exposes displaySurface ("monitor" | "window" | "browser")
 * but not a Chrome tab id. CaptureHandle is an opt-in string from the captured
 * page, not a tab id. chrome.tabCapture.getCapturedTabs is a different API and
 * does not identify a getDisplayMedia share. Do not guess from title, URL or
 * audible state.
 *
 * While a capture is active and its source tab is unknown, automatic close
 * must skip this task's silent background tabs: we cannot prove they are not
 * the shared tab. Prefer closing fewer tabs over closing the share.
 * A real numeric tab id, only if the platform actually reports one, is the
 * only tab skipped. Monitor and window shares are not browser tabs.
 */

export type DesktopCaptureSurface = "monitor" | "window" | "browser" | "unknown"

export type DesktopCaptureGuard =
  | { active: false }
  | { active: true; surface: DesktopCaptureSurface; tabId: number | null }

const STORAGE_KEY = "cmspark.desktop-capture-guard"
let writes: Promise<void> = Promise.resolve()

export function readDesktopCaptureTabId(settings: { tabId?: unknown } | undefined): number | null {
  const tabId = settings?.tabId
  return typeof tabId === "number" && Number.isSafeInteger(tabId) && tabId > 0 ? tabId : null
}

export function desktopCaptureGuardFromTrack(track: { getSettings?: () => { displaySurface?: string; tabId?: unknown } } | undefined): DesktopCaptureGuard {
  const settings = track?.getSettings?.()
  const surface = settings?.displaySurface
  const known: DesktopCaptureSurface = surface === "monitor" || surface === "window" || surface === "browser" ? surface : "unknown"
  return { active: true, surface: known, tabId: readDesktopCaptureTabId(settings) }
}

function sessionStore(): chrome.storage.StorageArea | undefined {
  if (typeof chrome === "undefined") return undefined
  return chrome.storage?.session
}

/** Serialized so a late clear cannot be overwritten by an earlier start. */
export function publishDesktopCaptureGuard(state: DesktopCaptureGuard): void {
  writes = writes.then(async () => {
    const session = sessionStore()
    if (!session) return
    if (state.active) await session.set({ [STORAGE_KEY]: { active: true, surface: state.surface, tabId: state.tabId } })
    else await session.remove(STORAGE_KEY)
  }).catch(() => {})
}

export async function readDesktopCaptureGuard(): Promise<DesktopCaptureGuard> {
  try {
    const session = sessionStore()
    if (!session) return { active: false }
    const stored = await session.get(STORAGE_KEY)
    const value = stored?.[STORAGE_KEY] as { active?: unknown; surface?: unknown; tabId?: unknown } | undefined
    if (!value || value.active !== true) return { active: false }
    const surface: DesktopCaptureSurface = value.surface === "monitor" || value.surface === "window" || value.surface === "browser" ? value.surface : "unknown"
    return { active: true, surface, tabId: readDesktopCaptureTabId(value) }
  } catch {
    // Storage failed open: we cannot prove a silent background tab is not the share.
    return { active: true, surface: "unknown", tabId: null }
  }
}

/**
 * Automatic close only. Explicit release is the caller's choice.
 * Returns a retain reason when this tab might be the shared capture source.
 */
export function captureBlocksAutomaticClose(
  guard: DesktopCaptureGuard | undefined,
  tabId: number,
  tab: { active?: boolean; audible?: boolean; pinned?: boolean },
): "DESKTOP_CAPTURE_SOURCE" | "DESKTOP_CAPTURE_SOURCE_UNPROVEN" | undefined {
  if (!guard?.active) return undefined
  if (guard.tabId != null) return guard.tabId === tabId ? "DESKTOP_CAPTURE_SOURCE" : undefined
  // A monitor or window share is not a browser tab, so these tabs are not the source.
  if (guard.surface === "monitor" || guard.surface === "window") return undefined
  // Browser or unknown surface, and no tab id. Skip silent background tabs
  // opened by this task; pinned, audible and foreground tabs are already retained
  // for their own reasons and are not this rule.
  if (tab.pinned || tab.audible || tab.active) return undefined
  return "DESKTOP_CAPTURE_SOURCE_UNPROVEN"
}
